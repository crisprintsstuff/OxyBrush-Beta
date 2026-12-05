//! Edit a draft rig while painting and commit it with the existing pose worker.

use super::{PosePart, source};
use crate::editor::{Drag, Editor, JobResult};
use egui::{ComboBox, Ui};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::rig::{Rig, WeightPaintMode};
use oxy_sculpt::Falloff;

pub(super) const LABEL: &str = "Paint skin weights";

#[derive(Clone, Copy)]
pub(crate) struct WeightSession {
    doc: u64,
    piece: u64,
    mode: WeightPaintMode,
    strength: f32,
    hide_fur: bool,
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
            Some(WeightSession { doc: self.id, piece: piece.id, mode, strength: 0.5, hide_fur: true })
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
        if self.job.is_some() || !self.weight_paint_active() || self.surface_hit_at(point).is_none() {
            return false;
        }
        let session = self.rig_weight_paint.expect("active weight painter");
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
        });
        self.weight_dab(&mut stroke, point);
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
        let Drag::RigWeight(stroke) = std::mem::replace(&mut self.drag, Drag::None) else { unreachable!() };
        if !stroke.changed {
            return;
        }
        self.rig_weights = None;
        if cancel || !self.valid_weight_stroke(&stroke) || self.job.is_some() {
            self.status = "Weight stroke cancelled".into();
            return;
        }
        let id = stroke.session.piece;
        let revision = stroke.revision;
        let piece = self.scene.active();
        let mut part = PosePart::new(piece, self.living.pose_records(piece));
        self.start_job(LABEL.into(), vec![id], move || {
            if !stroke.draft.weights_fit_file() {
                return Err("This stroke exceeds the project's skin weight storage limit".into());
            }
            part.repose(stroke.draft).map_err(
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
            ui.add(egui::Slider::new(&mut settings.strength, 0.0..=1.0).text("Weight strength"));
            if has_fur {
                ui.checkbox(&mut settings.hide_fur, "Hide fur");
            }
            ui.small(if !valid {
                "Show the mesh and rebind it if necessary."
            } else if fine {
                "Switch to the base subdivision level to paint."
            } else {
                "Drag on the mesh with the current brush size. Esc cancels a stroke."
            });
        }
    });

    if toggle {
        ed.set_weight_paint((!active).then_some(WeightPaintMode::Add));
    } else if session.is_some() {
        ed.rig_weight_paint = session;
        ed.pose_joint = Some((owner_id, joint));
    }
}
