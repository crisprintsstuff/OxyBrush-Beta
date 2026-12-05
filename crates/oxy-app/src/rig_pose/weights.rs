//! Edit a draft rig while painting and commit it with the existing pose worker.

use super::{PosePart, source};
use crate::editor::{Drag, Editor, JobResult, SelectShape, point_in_polygon};
use crate::select_shapes::select_outline;
use egui::{ComboBox, Ui};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::Mesh;
use oxy_mesh::rig::{Rig, WeightPaintMode};
use oxy_render::Camera;
use oxy_sculpt::Falloff;
use rayon::prelude::*;

pub(super) const LABEL: &str = "Paint skin weights";

#[derive(Clone, Copy)]
pub(crate) struct WeightSession {
    doc: u64,
    piece: u64,
    mode: WeightPaintMode,
    transfer_to: Option<usize>,
    strength: f32,
    hide_fur: bool,
    shape: Option<SelectShape>,
    front_only: bool,
}

pub struct WeightStroke {
    session: WeightSession,
    owner: u64,
    joint: usize,
    revision: u64,
    source: [u64; 3],
    order: Vec<u32>,
    draft: Rig,
    changed: bool,
    last: Vec2,
    region: Option<WeightRegion>,
}

struct WeightRegion {
    shape: SelectShape,
    points: Vec<Vec2>,
    camera: Camera,
    origin: Vec2,
    size: Vec2,
}

impl WeightStroke {
    pub(crate) fn region_outline(&self) -> Option<Vec<Vec2>> {
        let region = self.region.as_ref()?;
        Some(select_outline(region.shape, &region.points))
    }
}

impl WeightRegion {
    fn extend(&mut self, point: Vec2, pixels_per_point: f32) {
        if self.shape == SelectShape::Lasso {
            if self.points.last().is_none_or(|p| p.distance(point) >= 3.0 * pixels_per_point) {
                self.points.push(point);
            }
        } else if self.points.len() == 1 {
            self.points.push(point);
        } else {
            self.points[1] = point;
        }
    }

    fn coverage(&self, mesh: &Mesh, session: WeightSession) -> Vec<(u32, f32)> {
        let local: Vec<_> = self.points.iter().map(|point| *point - self.origin).collect();
        let outline = select_outline(self.shape, &local);
        let min = outline.iter().copied().reduce(Vec2::min).unwrap_or_default().max(Vec2::ZERO);
        let max = outline.iter().copied().reduce(Vec2::max).unwrap_or_default().min(self.size);
        let forward = self.camera.forward();
        let eye = self.camera.eye();
        let view_projection = self.camera.view_projection(self.size.x / self.size.y);
        mesh.positions
            .par_iter()
            .enumerate()
            .filter_map(|(i, &point)| {
                let vertex = i as u32;
                if mesh.is_vertex_hidden(vertex) || mesh.mask[i] >= 1.0 {
                    return None;
                }
                let clip = view_projection * point.extend(1.0);
                if clip.w <= 0.0 || clip.z < 0.0 || clip.z > clip.w {
                    return None;
                }
                let ndc = clip.truncate() / clip.w;
                let pixel = Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * self.size * 0.5;
                if !pixel.cmpge(min).all() || !pixel.cmple(max).all() || !point_in_polygon(pixel, &outline) {
                    return None;
                }
                let toward = if self.camera.orthographic { forward } else { point - eye };
                (!session.front_only || mesh.normals[i].dot(toward) < 0.0).then_some((vertex, session.strength))
            })
            .collect()
    }
}

pub(super) fn color(weight: f32) -> Vec3 {
    Vec3::new(0.12, 0.13, 0.18).lerp(Vec3::new(0.98, 0.55, 0.08), weight.clamp(0.0, 1.0))
}

impl Editor {
    pub(super) fn weight_owner(&self) -> Option<&Piece> {
        let piece = self.scene.try_active()?;
        if piece.follows_parent_pose {
            return self.scene.get(piece.parent?).filter(|owner| owner.rig.is_some() && !owner.follows_parent_pose);
        }
        self.pose_owner()
    }

    pub(crate) fn set_weight_paint(&mut self, mode: Option<WeightPaintMode>) {
        self.finish_weight_stroke(true);
        self.rig_weights = None;
        self.rig_weight_paint = mode.and_then(|mode| {
            let piece = self.scene.try_active()?;
            Some(WeightSession {
                doc: self.id,
                piece: piece.id,
                mode,
                transfer_to: None,
                strength: 0.5,
                hide_fur: true,
                shape: None,
                front_only: true,
            })
        });
        if mode.is_some() {
            self.refresh_weight_overlay();
        }
    }

    pub(crate) fn weight_paint_active(&self) -> bool {
        self.show_rig_tools
            && self.poly_edit.is_none()
            && self.oxymorph_comparison().is_none()
            && self.rig_weight_paint.is_some_and(|session| {
                session.doc == self.id
                    && self.scene.try_active().is_some_and(|piece| {
                        piece.id == session.piece && piece.rig.as_ref().is_some_and(|rig| !rig.is_unweighted())
                    })
            })
    }

    pub(crate) fn weight_gesture_active(&self) -> bool {
        self.rig_weight_paint.is_some_and(|session| session.shape.is_some()) && self.weight_paint_active()
    }

    pub(crate) fn weight_paint_fur_hidden(&self) -> Option<u64> {
        self.rig_weight_paint
            .filter(|session| session.hide_fur && self.weight_paint_active())
            .map(|session| session.piece)
    }

    pub(super) fn refresh_weight_overlay(&mut self) {
        if !self.weight_paint_active()
            || self.documents.iter().any(|doc| doc.job.is_some())
            || matches!(self.drag, Drag::RigWeight(_))
        {
            return;
        }
        let piece = self.scene.active();
        if piece.visible
            && piece.link.is_none()
            && self.weight_owner().and_then(|p| p.rig.as_ref()).is_some_and(|owner| {
                piece.rig.as_ref().is_some_and(|rig| {
                    !rig.is_unweighted()
                        && rig.shares_skeleton(owner)
                        && rig.fits_surface(&piece.mesh, piece.multires.as_ref())
                })
            })
            && !self.rig_weights.as_ref().is_some_and(|preview| preview.piece == piece.id && preview.matches(self))
        {
            self.request_weight_preview(true);
        }
    }

    pub(crate) fn begin_weight_stroke(&mut self, point: Vec2) -> bool {
        if self.job.is_some() || !self.weight_paint_active() {
            return false;
        }
        let mut session = self.rig_weight_paint.expect("active weight painter");
        if session.shape.is_none() && self.surface_hit_at(point).is_none() {
            return false;
        }
        let piece = self.scene.active();
        let Some(rig) = &piece.rig else { return false };
        let Some(order) = rig.weight_paint_order(&piece.mesh, piece.multires.as_ref()) else {
            self.status = if piece.multires.as_ref().is_some_and(|stack| stack.active() != 0) {
                "Switch to the base subdivision level to paint weights".into()
            } else {
                "Rebind the skin before painting weights".into()
            };
            return false;
        };
        let Some(preview) = self.rig_weights.as_ref().filter(|p| p.piece == piece.id && p.matches(self)) else {
            return false;
        };
        if session.mode == WeightPaintMode::Subtract
            && let Some(to) = session.transfer_to
        {
            if to == preview.joint {
                self.status = "Choose a different destination joint for the removed weight".into();
                return false;
            }
            session.mode = WeightPaintMode::TransferTo(to);
        }
        let mut stroke = Box::new(WeightStroke {
            session,
            owner: preview.owner,
            joint: preview.joint,
            revision: self.history.revision(),
            source: source(&piece.mesh),
            order,
            draft: rig.clone(),
            changed: false,
            last: point,
            region: session.shape.map(|shape| WeightRegion {
                shape,
                points: vec![point],
                camera: self.camera,
                origin: -self.canvas_local(Vec2::ZERO),
                size: self.canvas_size(),
            }),
        });
        if stroke.region.is_none() {
            self.weight_dab(&mut stroke, point);
        }
        self.drag = Drag::RigWeight(stroke);
        true
    }

    fn valid_weight_stroke(&self, stroke: &WeightStroke) -> bool {
        self.weight_paint_active()
            && self.id == stroke.session.doc
            && self.history.revision() == stroke.revision
            && self.pose_joint == Some((stroke.owner, stroke.joint))
            && self.scene.try_active().is_some_and(|piece| {
                piece.id == stroke.session.piece && piece.visible && source(&piece.mesh) == stroke.source
            })
    }

    fn weight_dab(&mut self, stroke: &mut WeightStroke, point: Vec2) {
        if !self.valid_weight_stroke(stroke) {
            return;
        }
        let Some(hit) = self.surface_hit_at(point) else { return };
        let viewport = self.canvas_size();
        let (_, toward) = self.camera.ray(self.canvas_local(point), viewport);
        let radius = if self.radius_on_model && self.brush_radius_world > 0.0 {
            self.brush_radius_world
        } else {
            self.brush_radius_pt * self.pixels_per_point * self.camera.world_per_pixel(hit.point, viewport.y)
        };
        if !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let strength = stroke.session.strength * self.stroke_pressure();
        let mesh = &self.scene.active().mesh;
        let mut dab = Vec::new();
        for chunk in mesh.chunks_in_sphere(hit.point, radius) {
            for v in mesh.chunks[chunk as usize].vertices.clone() {
                let i = v as usize;
                let distance = mesh.positions[i].distance(hit.point) / radius;
                if distance < 1.0 && mesh.normals[i].dot(toward) <= 0.0 {
                    dab.push((v, strength * Falloff::Smooth.eval(distance)));
                }
            }
        }
        let changed = stroke.draft.paint_joint_weights(mesh, &stroke.order, stroke.joint, stroke.session.mode, &dab);
        stroke.changed |= !changed.is_empty();
        if let Some(preview) = &mut self.rig_weights {
            let mut last_chunk = None;
            for (vertex, value) in changed {
                preview.mesh.color[vertex as usize] = color(value);
                let chunk = preview.mesh.vertex_chunk(vertex);
                if last_chunk != Some(chunk) {
                    preview.mesh.mark_dirty(chunk);
                    last_chunk = Some(chunk);
                }
            }
        }
    }

    pub(crate) fn move_weight_stroke(&mut self, point: Vec2) -> bool {
        let Drag::RigWeight(mut stroke) = std::mem::replace(&mut self.drag, Drag::None) else { unreachable!() };
        if let Some(region) = &mut stroke.region {
            region.extend(point, self.pixels_per_point);
            self.drag = Drag::RigWeight(stroke);
            return true;
        }
        let distance = stroke.last.distance(point);
        let spacing = (self.brush_radius_pt * self.pixels_per_point * 0.24).max(2.0);
        if distance >= spacing {
            let steps = (distance / spacing).floor() as usize;
            let start = stroke.last;
            for i in 1..=steps {
                stroke.last = start.lerp(point, i as f32 * spacing / distance);
                let sample = stroke.last;
                self.weight_dab(&mut stroke, sample);
            }
        }
        self.drag = Drag::RigWeight(stroke);
        true
    }

    pub(crate) fn finish_weight_stroke(&mut self, cancel: bool) {
        if !matches!(self.drag, Drag::RigWeight(_)) {
            return;
        }
        let Drag::RigWeight(mut stroke) = std::mem::replace(&mut self.drag, Drag::None) else { unreachable!() };
        if stroke.changed {
            self.rig_weights = None;
        }
        if cancel || !self.valid_weight_stroke(&stroke) || self.job.is_some() {
            if stroke.changed || stroke.region.is_some() {
                self.status = "Weight edit cancelled".into();
            }
            return;
        }
        if let Some(region) = &mut stroke.region {
            if let Some(point) = self.pointer {
                region.extend(point, self.pixels_per_point);
            }
            let min_points = if region.shape == SelectShape::Lasso { 3 } else { 2 };
            if region.points.len() < min_points
                || !region.points.iter().any(|p| p.distance(region.points[0]) >= 4.0 * self.pixels_per_point)
            {
                return;
            }
        } else if !stroke.changed {
            return;
        }
        let id = stroke.session.piece;
        let revision = stroke.revision;
        let piece = self.scene.active();
        let mut part = PosePart::new(piece, self.living.pose_records(piece));
        self.start_job(LABEL.into(), vec![id], move || {
            if let Some(region) = &stroke.region {
                let dab = region.coverage(&part.mesh, stroke.session);
                if stroke
                    .draft
                    .paint_joint_weights(&part.mesh, &stroke.order, stroke.joint, stroke.session.mode, &dab)
                    .is_empty()
                {
                    return Err("No skin weights changed in the selection".into());
                }
            }
            if !stroke.draft.weights_fit_file() {
                return Err("This stroke exceeds the project's skin weight storage limit".into());
            }
            part.repose(stroke.draft, false).map_err(
                |_| "Couldn't update the skin in this pose. Try a smaller weight change or return to the rest pose.",
            )?;
            part.refresh_mesh();
            Ok(JobResult::RigPose { parts: vec![part], revision })
        });
    }
}

pub(super) fn panel(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    let Some(piece) = ed.scene.try_active() else { return };
    let Some(rig) = piece.rig.as_ref().filter(|rig| !rig.is_unweighted()) else { return };
    let Some(owner) = ed.weight_owner() else { return };
    let Some(owner_rig) = &owner.rig else { return };
    let owner_id = owner.id;
    let active = ed.weight_paint_active();
    let mut toggle = false;
    let mut session = ed.rig_weight_paint.filter(|_| active);
    let mut joint = ed.pose_joint.filter(|&(id, _)| id == owner_id).map_or(0, |(_, index)| index);
    let valid = piece.link.is_none()
        && piece.visible
        && rig.fits_surface(&piece.mesh, piece.multires.as_ref())
        && rig.shares_skeleton(owner_rig);
    let fine = piece.multires.as_ref().is_some_and(|stack| stack.active() > 0);
    let has_fur = piece.fur.is_some();

    ui.add_enabled_ui(!busy && !matches!(ed.drag, Drag::RigWeight(_)), |ui| {
        toggle = ui
            .add_enabled(active || valid, egui::Button::new(if active { "Done painting" } else { "Paint weights" }))
            .on_disabled_hover_text("Show the mesh and rebind it if its topology changed")
            .clicked();
        if let Some(settings) = &mut session {
            ui.horizontal_wrapped(|ui| {
                ui.label("Paint joint");
                ComboBox::from_id_salt("paint_weight_joint")
                    .selected_text(owner_rig.names().nth(joint).unwrap_or_default())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, name) in owner_rig.names().enumerate() {
                            ui.selectable_value(&mut joint, index, name);
                        }
                    });
            });
            ui.horizontal_wrapped(|ui| {
                for (mode, name) in [
                    (WeightPaintMode::Add, "Add"),
                    (WeightPaintMode::Subtract, "Subtract"),
                    (WeightPaintMode::Smooth, "Smooth"),
                ] {
                    ui.selectable_value(&mut settings.mode, mode, name);
                }
            });
            if settings.mode == WeightPaintMode::Subtract {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Transfer to").on_hover_text(
                        "Choose which joint receives removed weight. Automatic uses the other current influences.",
                    );
                    ComboBox::from_id_salt("weight_transfer_joint")
                        .selected_text(
                            settings.transfer_to.and_then(|to| owner_rig.names().nth(to)).unwrap_or("Automatic"),
                        )
                        .truncate()
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut settings.transfer_to, None, "Automatic");
                            for (index, name) in owner_rig.names().enumerate() {
                                if index != joint {
                                    ui.selectable_value(&mut settings.transfer_to, Some(index), name);
                                }
                            }
                        });
                });
                if settings.transfer_to == Some(joint) {
                    ui.small("Choose a different destination joint.");
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Shape");
                ComboBox::from_id_salt("weight_paint_shape")
                    .selected_text(settings.shape.map_or("Brush", SelectShape::label))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut settings.shape, None, "Brush");
                        for shape in
                            [SelectShape::Rectangle, SelectShape::Lasso, SelectShape::Circle, SelectShape::Ellipse]
                        {
                            ui.selectable_value(&mut settings.shape, Some(shape), shape.label());
                        }
                    });
                if settings.shape.is_some() {
                    ui.checkbox(&mut settings.front_only, "Front faces only");
                }
            });
            ui.add(egui::Slider::new(&mut settings.strength, 0.0..=1.0).text("Weight strength"));
            if has_fur {
                ui.checkbox(&mut settings.hide_fur, "Hide fur");
            }
            ui.small(if !valid {
                "Show the mesh and rebind it if necessary."
            } else if fine {
                "Switch to the base subdivision level to paint."
            } else if settings.shape.is_some() {
                "Drag to select vertices, then release to apply. Esc cancels."
            } else {
                "Drag on the mesh with the current brush size. Esc cancels a stroke."
            });
        }
    });

    if toggle {
        ed.pose_bone_rotation = false;
        ed.set_weight_paint((!active).then_some(WeightPaintMode::Add));
    } else if session.is_some() {
        ed.rig_weight_paint = session;
        ed.pose_joint = Some((owner_id, joint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::PointerButton;
    use oxy_doc::Scene;
    use oxy_mesh::{armature::Armature, primitives};
    use std::time::{Duration, Instant};

    #[test]
    fn transferring_weights_from_two_joints_survives_switching_joints_and_finishing_paint() {
        let mut ed = Editor::default();
        ed.canvas = [30.0, 20.0, 800.0, 600.0];
        let mut piece = Piece::new("Skin", primitives::icosphere(2, 1.0));
        let mut guide = Armature::new(Vec3::NEG_Y * 0.6, 0.4, None);
        guide.add_child(0, Vec3::new(-0.65, 0.55, 0.0), 0.3);
        guide.add_child(0, Vec3::new(0.65, 0.55, 0.0), 0.3);
        piece.rig = Some(Rig::from_armature(&guide, &piece.mesh).unwrap());
        let id = piece.id;
        ed.scene = Scene::new(piece);
        let bounds = ed.scene.bounds();
        ed.camera.frame(bounds);
        let weights = |ed: &Editor, joint| {
            let piece = ed.scene.active();
            piece.rig.as_ref().unwrap().joint_weights(joint, &piece.mesh, None).unwrap()
        };
        let wait = |ed: &mut Editor| {
            let until = Instant::now() + Duration::from_secs(5);
            while !ed.poll_job() {
                assert!(Instant::now() < until, "{}", ed.status);
                std::thread::sleep(Duration::from_millis(4));
            }
        };
        let a = -ed.canvas_local(Vec2::ZERO) + Vec2::splat(2.0);
        let b = a + ed.canvas_size() - Vec2::splat(4.0);
        let clear = |ed: &mut Editor, joint| {
            ed.pose_joint = Some((id, joint));
            ed.refresh_weight_overlay();
            wait(ed);
            ed.pointer = Some(a);
            ed.pointer_down(PointerButton::Primary);
            assert!(matches!(&ed.drag, Drag::RigWeight(_)), "{}", ed.status);
            ed.pointer_moved(b);
            ed.pointer_released();
            wait(ed);
        };
        assert!(weights(&ed, 1).iter().any(|&weight| weight > 0.0));
        assert!(weights(&ed, 2).iter().any(|&weight| weight > 0.0));
        ed.open_pose_rig();
        ed.set_weight_paint(Some(WeightPaintMode::Subtract));
        wait(&mut ed);
        let session = ed.rig_weight_paint.as_mut().unwrap();
        session.transfer_to = Some(0);
        session.shape = Some(SelectShape::Rectangle);
        session.front_only = false;
        session.strength = 1.0;
        clear(&mut ed, 1);
        let second_before = weights(&ed, 2);
        clear(&mut ed, 2);
        ed.set_weight_paint(None);
        ed.set_weight_paint(Some(WeightPaintMode::Subtract));
        wait(&mut ed);
        assert!(weights(&ed, 1).iter().chain(weights(&ed, 2).iter()).all(|&weight| weight == 0.0));
        assert!(weights(&ed, 0).iter().all(|&weight| (weight - 1.0).abs() < 1e-6));
        ed.undo_scene();
        assert_eq!(weights(&ed, 2), second_before);
        assert!(weights(&ed, 1).iter().all(|&weight| weight == 0.0));
    }

    #[test]
    fn lasso_and_box_change_weights_on_release_as_one_undo_step() {
        let mut ed = Editor::default();
        ed.canvas = [30.0, 20.0, 800.0, 600.0];
        ed.scene = Scene::new(Piece::new("Skin", primitives::icosphere(3, 1.0)));
        let bounds = ed.scene.bounds();
        ed.camera.frame(bounds);
        let mut guide = Armature::new(Vec3::NEG_Y * 0.6, 0.4, None);
        guide.add_child(0, Vec3::Y * 0.6, 0.3);
        let source = Piece::spheres_piece("Guide", oxy_doc::ArmatureRecipe::spheres(guide, 160, 0.3));
        let guide_id = source.id;
        ed.scene.pieces.push(source);
        let wait = |ed: &mut Editor| {
            let until = Instant::now() + Duration::from_secs(5);
            while !ed.poll_job() {
                assert!(Instant::now() < until, "{}", ed.status);
                std::thread::sleep(Duration::from_millis(4));
            }
        };
        ed.bind_pose_rig(guide_id);
        wait(&mut ed);
        ed.open_pose_rig();
        ed.set_weight_paint(Some(WeightPaintMode::Subtract));
        wait(&mut ed);
        let weights = |ed: &Editor| {
            let piece = ed.scene.active();
            piece.rig.as_ref().unwrap().joint_weights(0, &piece.mesh, None).unwrap()
        };
        let before = weights(&ed);
        let revision = ed.history.revision();
        let mid = -ed.canvas_local(Vec2::ZERO) + ed.canvas_size() * 0.5;
        let a = mid + Vec2::new(-160.0, -20.0);
        let b = mid + Vec2::new(-12.0, 180.0);
        let outline = [a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)];
        let lasso = |ed: &mut Editor| {
            ed.pointer = Some(a);
            ed.pointer_down(PointerButton::Primary);
            for &point in outline.iter().skip(1) {
                ed.pointer_moved(point);
            }
            assert!(matches!(&ed.drag, Drag::RigWeight(stroke) if stroke.region_outline().is_some()));
        };
        ed.rig_weight_paint.as_mut().unwrap().shape = Some(SelectShape::Lasso);
        lasso(&mut ed);
        assert_eq!(weights(&ed), before);
        ed.cancel_drag();
        assert_eq!(ed.history.revision(), revision);
        lasso(&mut ed);
        ed.pointer_released();
        wait(&mut ed);
        let subtracted = weights(&ed);
        assert!(before.iter().zip(&subtracted).any(|(a, b)| a > b));
        assert!(before.iter().zip(&subtracted).all(|(a, b)| a >= b));
        let mesh = &ed.scene.active().mesh;
        for (i, (&original, &edited)) in before.iter().zip(&subtracted).enumerate() {
            if original != edited {
                assert!(mesh.normals[i].dot(mesh.positions[i] - ed.camera.eye()) < 0.0);
            }
        }
        ed.undo_scene();
        assert_eq!(weights(&ed), before);
        ed.redo_scene();
        assert_eq!(weights(&ed), subtracted);

        ed.set_weight_paint(Some(WeightPaintMode::Add));
        wait(&mut ed);
        let session = ed.rig_weight_paint.as_mut().unwrap();
        session.shape = Some(SelectShape::Rectangle);
        session.front_only = false;
        ed.pointer = Some(a);
        ed.pointer_down(PointerButton::Primary);
        ed.pointer_moved(b);
        ed.pointer_released();
        wait(&mut ed);
        let added = weights(&ed);
        assert!(added.iter().zip(&subtracted).any(|(a, b)| a > b));
        assert!(added.iter().zip(&subtracted).all(|(a, b)| a >= b));
        ed.undo_scene();
        assert_eq!(weights(&ed), subtracted);
    }
}
