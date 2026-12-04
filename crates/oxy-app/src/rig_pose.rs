//! Bind and re-pose sculpt rigs while preserving sculpt edits.

use crate::{
    document::Document,
    editor::{Drag, Editor, JobResult},
    pose::{self, DragInput, GizmoMode, Handle, Layout},
};
use egui::{ComboBox, Ui};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3};
use oxy_doc::{Piece, Scene};
use oxy_history::Step;
use oxy_mesh::{
    Mesh, MeshData,
    armature::Armature,
    rig::{MAX_ANGLE, MAX_BONES, MAX_VERTICES, Rig},
};

fn source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

fn armature_parent<'a>(scene: &'a Scene, skin: &Piece) -> Option<&'a Piece> {
    let parent = scene.get(skin.parent?)?;
    let rig = skin.rig.as_ref()?;
    (parent.is_armature() && parent.rig.as_ref()?.shares_skeleton(rig)).then_some(parent)
}

fn followers(scene: &Scene, parent: u64) -> impl Iterator<Item = &Piece> {
    scene.pieces.iter().filter(move |piece| {
        piece.parent == Some(parent) && (piece.follows_parent_pose || armature_parent(scene, piece).is_some())
    })
}

pub(crate) struct PosePart {
    id: u64,
    source: [u64; 3],
    mesh: Mesh,
    rig: Rig,
}

pub(crate) struct RigBinding {
    piece: u64,
    source: [u64; 3],
    guide: u64,
    armature: Armature,
    revision: u64,
    rig: Rig,
}

fn bind_unavailable(piece: &Piece) -> Option<String> {
    if piece.is_spheres() || piece.mesh.triangle_count() == 0 || piece.link.is_some() {
        return Some("Select an editable mesh to bind.".into());
    }
    if piece.multires.is_some() {
        return Some("Bind a mesh with one subdivision level.".into());
    }
    if piece.mesh.vertex_count() > MAX_VERTICES {
        return Some(format!("Rig binding supports up to {MAX_VERTICES} vertices."));
    }
    if piece.follows_parent_pose || piece.rig.is_some() {
        return Some("This piece already has a rig.".into());
    }
    None
}

pub(crate) fn finish_bind(doc: &mut Document, binding: RigBinding) -> String {
    let guide_matches = doc
        .scene
        .get(binding.guide)
        .and_then(|piece| piece.spheres.as_deref())
        .is_some_and(|recipe| recipe.armature == binding.armature);
    if doc.history.revision() != binding.revision
        || !guide_matches
        || !doc
            .scene
            .get(binding.piece)
            .is_some_and(|piece| bind_unavailable(piece).is_none() && source(&piece.mesh) == binding.source)
    {
        return "Rig discarded because the mesh or OxySpheres changed".into();
    }

    let index = doc.scene.pieces.len();
    let previous_parent = doc.scene.parent_of(binding.piece);
    let armature_name = doc.scene.unique_name("Armature");
    let mut armature = Piece::new(armature_name.clone(), Mesh::from_data(MeshData::default()));
    armature.rig = binding.rig.unweighted().bind(&armature.mesh);
    armature.parent = previous_parent;
    let armature_id = armature.id;
    doc.scene.pieces.push(armature);
    let piece = doc.scene.get_mut(binding.piece).expect("validated mesh");
    piece.parent = Some(armature_id);
    piece.rig = Some(binding.rig);
    let status = format!("Bound {} to {armature_name}", piece.name);
    doc.history.record_compound(
        "Bind pose rig",
        vec![
            Step::Inserted { index },
            Step::Parent { piece: binding.piece, previous: previous_parent },
            Step::Rig { piece: binding.piece, previous: None },
        ],
    );
    status
}

impl Editor {
    pub(crate) fn open_pose_rig(&mut self) {
        self.show_rig_tools = true;
    }

    pub(crate) fn bind_pose_rig(&mut self, guide: u64) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        if let Some(reason) = bind_unavailable(piece) {
            self.status = reason;
            return;
        }
        if !self.living.listed(piece.id).is_empty() {
            self.status = "Bake the piece's editable strokes in Layers before binding.".into();
            return;
        }
        let Some(recipe) = self.scene.get(guide).and_then(|piece| piece.spheres.as_deref()) else { return };
        let armature = recipe.armature.clone();
        if !(2..=MAX_BONES).contains(&armature.len()) {
            self.status = format!("Choose an OxySpheres piece with 2 to {MAX_BONES} joints.");
            return;
        }
        let id = piece.id;
        let revision = self.history.revision();
        let source = source(&piece.mesh);
        let mesh = piece.mesh.clone();
        self.start_job("Bind pose rig".into(), vec![id, guide], move || {
            let rig = Rig::from_armature(&armature, &mesh)
                .ok_or("Couldn't bind this armature. Check the joints and mesh.")?;
            Ok(JobResult::RigBinding(Box::new(RigBinding { piece: id, source, guide, armature, revision, rig })))
        });
    }

    fn pose_owner(&self) -> Option<&Piece> {
        let piece = self.scene.try_active().filter(|piece| !piece.follows_parent_pose)?;
        Some(armature_parent(&self.scene, piece).unwrap_or(piece))
    }

    fn remove_pose_rig(&mut self) {
        let Some(piece) = self.scene.try_active() else { return };
        let id = piece.id;
        if piece.follows_parent_pose || followers(&self.scene, id).next().is_some() {
            self.status = "Unparent pose followers in Pieces before removing a shared rig.".into();
            return;
        }
        let armature = armature_parent(&self.scene, piece).map(|parent| (parent.id, parent.parent));
        if let Some(previous) = self.scene.active_mut().rig.take() {
            let mut steps = vec![Step::Rig { piece: id, previous: Some(previous) }];
            if let Some((parent, next_parent)) = armature {
                self.scene.set_parent(id, next_parent);
                steps.push(Step::Parent { piece: id, previous: Some(parent) });
            }
            self.history.record_compound("Remove pose rig", steps);
            self.status = "Rig removed. The current shape is kept.".into();
        }
    }

    fn pose_unavailable(&self, body: &Piece, rig: &Rig) -> Option<String> {
        if !rig.fits(&body.mesh) || body.multires.is_some() {
            return Some("Re-posing needs the original topology and subdivision level.".into());
        }
        if !self.living.listed(body.id).is_empty() {
            return Some("Bake the rigged piece's editable strokes in Layers before re-posing.".into());
        }
        for piece in followers(&self.scene, body.id) {
            if piece.multires.is_some()
                || !piece.rig.as_ref().is_some_and(|part| part.fits(&piece.mesh) && part.shares_skeleton(rig))
            {
                return Some(format!(
                    "{} needs its original rig and topology. Undo the topology edit or unparent it in Pieces.",
                    piece.name
                ));
            }
            if !self.living.listed(piece.id).is_empty() {
                return Some(format!("Bake {}'s editable strokes in Layers before re-posing.", piece.name));
            }
        }
        None
    }

    pub(crate) fn pose_rig(&mut self, angles: Vec<Vec3>) {
        self.pointer_up();
        let Some(body) = self.pose_owner() else { return };
        let Some(rig) = &body.rig else { return };
        if let Some(reason) = self.pose_unavailable(body, rig) {
            self.status = reason;
            return;
        }
        let pieces = std::iter::once(body).chain(followers(&self.scene, body.id));
        let parts: Vec<_> = pieces
            .filter_map(|piece| {
                let rig = piece.rig.as_ref()?;
                (rig.angles() != angles).then(|| PosePart {
                    id: piece.id,
                    source: source(&piece.mesh),
                    mesh: piece.mesh.clone(),
                    rig: rig.clone(),
                })
            })
            .collect();
        if parts.is_empty() {
            return;
        }
        let revision = self.history.revision();
        let consumed = parts.iter().map(|part| part.id).collect();
        self.start_job("Pose rig".into(), consumed, move || {
            let parts = parts
                .into_iter()
                .map(|mut part| {
                    let mut next = part.rig.clone();
                    if !next.set_angles(angles.clone()) {
                        return Err("Invalid rig pose angles");
                    }
                    part.mesh.positions = part
                        .rig
                        .reposed(&next, &part.mesh.positions)
                        .ok_or("This pose collapses part of the skin. Try a smaller rotation.")?;
                    let vertices: Vec<u32> = (0..part.mesh.vertex_count() as u32).collect();
                    part.mesh.update_after_move(&vertices);
                    part.mesh.tighten_bounds();
                    part.rig = next;
                    Ok(part)
                })
                .collect::<Result<Vec<_>, &str>>()?;
            Ok(JobResult::RigPose { parts, revision })
        });
    }
}

pub(crate) fn finish_pose(doc: &mut Document, parts: Vec<PosePart>, revision: u64, label: &str) -> String {
    // A changed attachment, deleted piece, or edit invalidates the entire pose.
    if doc.history.revision() != revision
        || parts.iter().any(|part| {
            !doc.scene.get(part.id).is_some_and(|piece| piece.rig.is_some() && source(&piece.mesh) == part.source)
        })
    {
        return "Pose discarded because the rigged pieces changed".into();
    }
    let mut steps = Vec::with_capacity(2 * parts.len());
    for part in parts {
        let piece = doc.scene.get_mut(part.id).expect("validated part");
        if !piece.is_armature() {
            let previous = std::mem::replace(&mut piece.mesh, part.mesh);
            steps.push(Step::Topology { piece: part.id, previous, previous_multires: None });
        }
        let previous_rig = piece.rig.replace(part.rig).expect("validated rig");
        steps.push(Step::Rig { piece: part.id, previous: Some(previous_rig) });
    }
    doc.history.record_compound(label, steps);
    "Rig pose applied".into()
}

/// A rigid whole-piece gizmo edit moves the rig along with the body.
/// Masked, hidden, and mirrored brush-style transforms act on the sculpt.
pub(crate) fn move_rig(piece: &mut Piece, pivot: Vec3, motion: &crate::pose::Transform) -> Option<Rig> {
    if *motion == crate::pose::Transform::IDENTITY {
        return None;
    }
    let rig = piece.rig.as_mut().filter(|rig| rig.fits(&piece.mesh))?;
    let previous = rig.clone();
    let shift = pivot + motion.translate - motion.linear * pivot;
    let transform = Mat4::from_translation(shift) * Mat4::from_mat3(motion.linear);
    rig.transform(transform).then_some(previous)
}

#[derive(Clone)]
struct PoseDraft {
    rig: Rig,
    applied: Vec<Vec3>,
    angles: Vec<Vec3>,
    bone: usize,
}

pub(crate) fn controls(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    let Some(piece) = ed.scene.try_active() else { return };
    if piece.follows_parent_pose {
        let owner =
            piece.parent.and_then(|id| ed.scene.get(id)).filter(|body| body.rig.is_some() && !body.follows_parent_pose);
        ui.small(match owner {
            Some(body) => format!("Select {} to pose the attached pieces.", body.name),
            None => "This piece is detached from its rigged parent.".into(),
        });
        ui.separator();
        return;
    }
    let Some(piece) = ed.pose_owner() else { return };
    let Some(rig) = &piece.rig else { return };
    let mut apply = None;
    let mut selected = ed.pose_joint.filter(|&(id, _)| id == piece.id).map(|(_, index)| index);
    egui::CollapsingHeader::new("Applied rig").default_open(ed.show_rig_tools).show(ui, |ui| {
        ui.strong(&piece.name);
        if let Some(reason) = ed.pose_unavailable(piece, rig) {
            ui.label(reason);
            return;
        }
        let attached = followers(&ed.scene, piece.id).count();
        if attached > 0 {
            let noun = if attached == 1 { "mesh" } else { "meshes" };
            ui.small(format!("{attached} bound {noun}"));
        }
        let key = ui.make_persistent_id(("applied_body_angles", piece.id));
        let mut draft: PoseDraft = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| PoseDraft {
            rig: rig.clone(),
            applied: rig.angles().to_vec(),
            angles: rig.angles().to_vec(),
            bone: 0,
        });
        if draft.applied != rig.angles() || !draft.rig.shares_skeleton(rig) {
            draft.rig = rig.clone();
            draft.applied = rig.angles().to_vec();
            draft.angles.clone_from(&draft.applied);
            draft.bone = draft.bone.min(draft.angles.len().saturating_sub(1));
        }
        if let Some(index) = selected {
            draft.bone = index;
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Joint");
                ComboBox::from_id_salt("rig_bone")
                    .selected_text(rig.names().nth(draft.bone).unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for (index, name) in rig.names().enumerate() {
                            if ui.selectable_value(&mut draft.bone, index, name).clicked() {
                                selected = Some(index);
                            }
                        }
                    });
            });
            let offset = &mut draft.angles[draft.bone];
            for (name, value) in [("Local X", &mut offset.x), ("Local Y", &mut offset.y), ("Local Z", &mut offset.z)] {
                ui.add(egui::Slider::new(value, -MAX_ANGLE..=MAX_ANGLE).text(name).suffix("°"));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(draft.angles != draft.applied, egui::Button::new("Apply pose")).clicked() {
                    apply = Some(draft.angles.clone());
                }
                if ui.button("Reset offsets").clicked() {
                    draft.angles.fill(Vec3::ZERO);
                }
            });
        });
        ui.data_mut(|data| data.insert_temp(key, draft));
    });
    ed.pose_joint = selected.map(|index| (piece.id, index));
    ui.separator();
    if let Some(angles) = apply {
        ed.pose_rig(angles);
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_rig_tools {
        return;
    }
    let mut open = true;
    egui::Window::new("Pose rig (Beta)")
        .open(&mut open)
        .default_pos(ctx.content_rect().min + egui::vec2(16.0, 116.0))
        .default_width(280.0)
        .show(ctx, |ui| {
            let busy = ed.documents.iter().any(|doc| doc.job.is_some());
            let Some(piece) = ed.scene.try_active() else {
                ui.label("Select a mesh to bind or pose.");
                return;
            };
            if piece.rig.is_some() || piece.follows_parent_pose {
                let can_remove = !piece.is_armature()
                    && !piece.follows_parent_pose
                    && followers(&ed.scene, piece.id).next().is_none();
                if !piece.follows_parent_pose {
                    ui.checkbox(&mut ed.show_rig_joints, "Show joints");
                    if ed.viewport_rig().is_some() {
                        ui.small("Click a joint in the viewport, then drag a rotation ring.");
                    }
                }
                controls(ui, ed, busy);
                if ui
                    .add_enabled(can_remove && !busy, egui::Button::new("Remove rig"))
                    .on_hover_text("Keep the current shape and detach its rig")
                    .clicked()
                {
                    ed.remove_pose_rig();
                }
                return;
            }
            if let Some(reason) = bind_unavailable(piece) {
                ui.label(reason);
                return;
            }
            ui.strong(&piece.name);
            let guides: Vec<_> = ed
                .scene
                .pieces
                .iter()
                .filter(|guide| {
                    guide.spheres.as_deref().is_some_and(|recipe| (2..=MAX_BONES).contains(&recipe.armature.len()))
                })
                .map(|guide| (guide.id, guide.name.clone()))
                .collect();
            if guides.is_empty() {
                ui.label("Build a joint layout with OxySpheres and click Keep spheres. Then select the mesh to bind.");
                return;
            }
            let key = ui.make_persistent_id((ed.id, "pose_rig_guide"));
            let mut selected = ui
                .data(|data| data.get_temp::<u64>(key))
                .filter(|id| guides.iter().any(|&(guide, _)| guide == *id))
                .unwrap_or(guides[0].0);
            ui.horizontal(|ui| {
                ui.label("Armature");
                ComboBox::from_id_salt("pose_rig_guide_combo")
                    .selected_text(guides.iter().find(|(id, _)| *id == selected).map_or("", |(_, name)| name))
                    .show_ui(ui, |ui| {
                        for (id, name) in &guides {
                            ui.selectable_value(&mut selected, *id, name);
                        }
                    });
            });
            ui.data_mut(|data| data.insert_temp(key, selected));
            if ui.add_enabled(!busy, egui::Button::new("Bind mesh")).clicked() {
                ed.bind_pose_rig(selected);
            }
        });
    ed.show_rig_tools = open;
}

pub struct RigJointDrag {
    owner: u64,
    joint: usize,
    start: Vec2,
    rotation: Quat,
    rig: Rig,
    revision: u64,
    input: DragInput,
    angle: Vec3,
}

impl RigJointDrag {
    fn preview_rig(&self) -> Rig {
        let mut rig = self.rig.clone();
        let mut angles = rig.angles().to_vec();
        angles[self.joint] = self.angle;
        rig.set_angles(angles);
        rig
    }
}

/// Joint frames may include an object-level scale. Keep the gizmo orthonormal.
fn joint_axes(frame: Mat4) -> Option<Mat3> {
    let x = frame.x_axis.truncate().try_normalize()?;
    let z = x.cross(frame.y_axis.truncate()).try_normalize()?;
    Some(Mat3::from_cols(x, z.cross(x), z))
}

impl Editor {
    fn viewport_rig(&self) -> Option<(&Piece, &Rig)> {
        if !self.show_rig_joints || self.poly_edit.is_some() || self.oxymorph_comparison().is_some() {
            return None;
        }
        let active = self.scene.try_active()?;
        if !self.show_rig_tools && !active.is_armature() {
            return None;
        }
        let owner = self.pose_owner().filter(|owner| owner.visible)?;
        let rig = owner.rig.as_ref().filter(|rig| rig.fits(&owner.mesh))?;
        Some((owner, rig))
    }

    pub(crate) fn rig_joint_name(&self) -> Option<&str> {
        let (owner, rig) = self.viewport_rig()?;
        let (id, joint) = self.pose_joint?;
        (owner.id == id).then_some(())?;
        rig.names().nth(joint)
    }

    pub(crate) fn rig_gizmo_layout(&self) -> Option<Layout> {
        let (owner, rig) = self.viewport_rig()?;
        let (id, joint) = self.pose_joint?;
        if owner.id != id {
            return None;
        }
        let frame = match &self.drag {
            Drag::RigJoint(drag) => drag.preview_rig().joint_frame(joint)?,
            _ => rig.joint_frame(joint)?,
        };
        self.gizmo_layout_at(GizmoMode::Rotate, frame.w_axis.truncate(), joint_axes(frame)?)
    }

    pub(crate) fn rig_pointer_down(&mut self, p: Vec2) -> bool {
        let Some((owner, rig)) = self.viewport_rig() else { return false };
        if self.keymap.nav_action(crate::keymap::NavButton::Left, self.active_modifiers()).is_some() {
            return false;
        }
        let id = owner.id;
        let reach = (8.0 * self.pixels_per_point).powi(2);
        let joint = rig
            .joints()
            .into_iter()
            .enumerate()
            .filter_map(|(joint, (pos, _))| Some((joint, self.tube_screen(pos)?.distance_squared(p))))
            .filter(|&(_, distance)| distance <= reach)
            .min_by(|left, right| left.1.total_cmp(&right.1));
        if let Some((joint, _)) = joint {
            let name = rig.names().nth(joint).unwrap_or("Joint");
            self.status = format!("{name} · Drag a rotation ring to pose");
            self.pose_joint = Some((id, joint));
            return true;
        }

        let Some(layout) = self.rig_gizmo_layout() else { return false };
        let local = self.canvas_local(p);
        let Some(handle) = layout.pick(local, pose::PICK_PT * self.pixels_per_point) else { return false };
        if self.job.is_some() {
            self.status = "Wait for the rig operation to finish".into();
            return true;
        }
        if let Some(reason) = self.pose_unavailable(owner, rig) {
            self.status = reason;
            return true;
        }
        let Some((_, joint)) = self.pose_joint else { return false };
        let rotation = Quat::from_mat3(&Mat3::from_cols(layout.axis_dirs[0], layout.axis_dirs[1], layout.axis_dirs[2]));
        let screen_axis = match handle {
            Handle::Axis(axis) => layout.rings.as_ref().and_then(|rings| rings.tangent_at(axis, local)),
            Handle::Center => Some(local - layout.center),
            _ => None,
        };
        let input = DragInput {
            mode: GizmoMode::Rotate,
            handle,
            delta: Vec2::ZERO,
            screen_axis,
            screen_plane: None,
            axis_dirs: layout.axis_dirs,
            length: layout.length,
            right: self.camera.forward().cross(self.camera.up()).normalize_or(Vec3::X),
            up: self.camera.up(),
            forward: self.camera.forward(),
            world_per_px: self.camera.world_per_pixel(layout.pivot, self.canvas_size().y),
            snap: None,
        };
        self.drag = Drag::RigJoint(Box::new(RigJointDrag {
            owner: id,
            joint,
            start: p,
            rotation,
            rig: rig.clone(),
            revision: self.history.revision(),
            input,
            angle: rig.angles()[joint],
        }));
        true
    }

    pub(crate) fn rig_pointer_moved(&mut self, p: Vec2) -> bool {
        let snap = (self.gizmo_snap || self.modifiers.shift).then_some(self.gizmo_snap_steps);
        let Drag::RigJoint(drag) = &mut self.drag else { return false };
        drag.input.delta = p - drag.start;
        drag.input.snap = snap;
        let motion = pose::drag_transform(&drag.input);
        let original = drag.rig.angles()[drag.joint];
        drag.angle = if motion.linear == Mat3::IDENTITY {
            original
        } else {
            let world = Quat::from_mat3(&motion.linear);
            let local = drag.rotation.inverse() * world * drag.rotation;
            let [x, y, z] = original.to_array().map(f32::to_radians);
            let offset = (Quat::from_euler(EulerRot::XYZ, x, y, z) * local).normalize();
            let (x, y, z) = offset.to_euler(EulerRot::XYZ);
            Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees())
                .clamp(Vec3::splat(-MAX_ANGLE), Vec3::splat(MAX_ANGLE))
        };
        true
    }

    pub(crate) fn rig_pointer_up(&mut self) {
        let Drag::RigJoint(drag) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        if self.history.revision() == drag.revision && self.pose_owner().is_some_and(|piece| piece.id == drag.owner) {
            self.pose_rig(drag.preview_rig().angles().to_vec());
        }
    }
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &Editor, canvas: egui::Rect) {
    let Some((piece, rig)) = ed.viewport_rig() else { return };
    let preview;
    let rig = if let Drag::RigJoint(drag) = &ed.drag {
        preview = drag.preview_rig();
        &preview
    } else {
        rig
    };
    let scale = ed.pixels_per_point.max(0.1);
    let joints: Vec<_> = rig
        .joints()
        .into_iter()
        .map(|(point, parent)| (ed.tube_screen(point).map(|p| egui::pos2(p.x / scale, p.y / scale)), parent))
        .collect();
    let painter = ui.painter_at(canvas);
    let accent = ed.accent_color();
    let color = egui::Color32::from_white_alpha(175);
    let selected = ed.pose_joint.filter(|&(id, _)| id == piece.id).map(|(_, index)| index);
    for &(position, parent) in &joints {
        if let Some(ends) = position.zip(parent.and_then(|p| joints[p].0)) {
            painter.line_segment([ends.0, ends.1], egui::Stroke::new(1.5, color));
        }
    }
    for (index, (position, _)) in joints.into_iter().enumerate() {
        if let Some(position) = position {
            if selected == Some(index) {
                painter.circle_filled(position, 5.5, accent);
                painter.circle_stroke(position, 5.5, egui::Stroke::new(1.0, color));
            } else {
                painter.circle_filled(position, 3.5, color);
            }
        }
    }
}
