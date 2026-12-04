//! Bind and re-pose sculpt rigs while preserving sculpt edits.

use crate::{
    document::Document,
    editor::{Drag, Editor, JobResult},
    living::StrokeProjection,
    pose::{self, DragInput, GizmoMode, Handle, Layout},
};
use egui::{ComboBox, Ui};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3};
use oxy_doc::{Piece, Scene};
use oxy_history::Step;
use oxy_mesh::{
    Mesh, MeshData,
    armature::Armature,
    multires::Multires,
    rig::{MAX_ANGLE, MAX_BONES, MAX_JOINT_NAME_BYTES, MAX_VERTICES, Rig},
};

fn source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

fn armature_for_rebind<'a>(scene: &'a Scene, skin: &'a Piece) -> Option<&'a Rig> {
    skin.parent
        .and_then(|id| scene.get(id))
        .filter(|piece| piece.is_armature() || skin.follows_parent_pose)
        .and_then(|piece| piece.rig.as_ref())
        .or(skin.rig.as_ref())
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
    stack: Option<Multires>,
    rig: Rig,
    strokes: Vec<(u64, StrokeProjection)>,
}

pub(crate) struct RigBinding {
    piece: u64,
    source: [u64; 3],
    guide: u64,
    armature: Armature,
    revision: u64,
    rig: Rig,
}

pub(crate) struct RigWeightPreview {
    doc: u64,
    piece: u64,
    owner: u64,
    joint: usize,
    revision: u64,
    source: [u64; 3],
    mesh: Box<Mesh>,
}

pub(crate) enum RigInspection {
    Rebound { piece: u64, revision: u64, source: [u64; 3], rig: Rig },
    Weights(RigWeightPreview),
}

impl RigWeightPreview {
    fn matches(&self, ed: &Editor) -> bool {
        ed.show_rig_tools
            && self.doc == ed.id
            && self.revision == ed.history.revision()
            && ed.pose_joint == Some((self.owner, self.joint))
            && ed.pose_owner().is_some_and(|p| p.id == self.owner)
            && ed.scene.get(self.piece).is_some_and(|p| p.visible && source(&p.mesh) == self.source)
    }
}

fn bind_unavailable(piece: &Piece) -> Option<String> {
    if piece.is_spheres() || piece.mesh.triangle_count() == 0 || piece.link.is_some() {
        return Some("Select an editable mesh to bind.".into());
    }
    let points = match &piece.multires {
        Some(stack) if !stack.is_bound_to(&piece.mesh) => {
            return Some("Restore the subdivision stack before binding.".into());
        }
        Some(stack) => stack.base_positions().len(),
        None => piece.mesh.vertex_count(),
    };
    if points > MAX_VERTICES {
        return Some(format!("Rig binding supports up to {MAX_VERTICES} vertices on the base mesh."));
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
        let stack = piece.multires.clone();
        self.start_job("Bind pose rig".into(), vec![id, guide], move || {
            let rig = match stack {
                Some(mut stack) => {
                    stack.sync_from(&mesh);
                    Rig::from_level_armature(&armature, &stack)
                }
                None => Rig::from_armature(&armature, &mesh),
            }
            .ok_or("Couldn't bind this armature. Check the joints and mesh.")?;
            Ok(JobResult::RigBinding(Box::new(RigBinding { piece: id, source, guide, armature, revision, rig })))
        });
    }

    fn pose_owner(&self) -> Option<&Piece> {
        let piece = self.scene.try_active().filter(|piece| !piece.follows_parent_pose)?;
        Some(armature_parent(&self.scene, piece).unwrap_or(piece))
    }

    /// Rename the joint on the armature and every bound skin in one history edit.
    pub(crate) fn rename_pose_joint(&mut self, joint: usize, name: &str) {
        let Some(owner) = self.pose_owner() else { return };
        let Some(rig) = &owner.rig else { return };
        let mut renamed = rig.clone();
        match renamed.rename_joint(joint, name) {
            Ok(true) => {}
            Ok(false) => return,
            Err(reason) => {
                self.status = reason.into();
                return;
            }
        }
        let mut updated = vec![(owner.id, renamed)];
        updated.extend(followers(&self.scene, owner.id).filter_map(|piece| {
            let mut skin = piece.rig.as_ref()?.clone();
            if !skin.shares_skeleton(rig) || !skin.rename_joint(joint, name).ok()? {
                return None;
            }
            Some((piece.id, skin))
        }));

        let steps = updated
            .into_iter()
            .map(|(id, rig)| {
                let piece = self.scene.get_mut(id).expect("attached rig still present");
                Step::Rig { piece: id, previous: piece.rig.replace(rig) }
            })
            .collect();
        self.history.record_compound("Rename joint", steps);
        self.status = format!("Renamed joint to {}", name.trim());
    }

    pub(crate) fn rebind_pose_rig(&mut self) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active().filter(|p| !p.is_armature()) else { return };
        let Some(rig) = armature_for_rebind(&self.scene, piece).cloned() else { return };
        let id = piece.id;
        let revision = self.history.revision();
        let source = source(&piece.mesh);
        let mesh = piece.mesh.clone();
        let stack = piece.multires.clone();
        self.start_job("Rebind mesh to rig".into(), vec![id], move || {
            let mut stack = stack;
            if let Some(levels) = &mut stack {
                if !levels.is_bound_to(&mesh) {
                    return Err("Restore the subdivision stack before rebinding".into());
                }
                levels.sync_from(&mesh);
            }
            let rig = rig.rebind(&mesh, stack.as_ref()).ok_or("Couldn't rebind this mesh to the current pose")?;
            Ok(JobResult::RigInspection(Box::new(RigInspection::Rebound { piece: id, revision, source, rig })))
        });
    }

    pub(crate) fn inspect_rig_weights(&mut self) {
        let Some(active) = self.scene.try_active() else { return };
        let Some(owner) = self.pose_owner() else { return };
        let piece = if active.is_armature() {
            let Some(skin) = followers(&self.scene, owner.id).find(|p| p.visible) else { return };
            skin
        } else {
            active
        };
        let Some(rig) = piece.rig.clone() else { return };
        let joint = self.pose_joint.filter(|&(id, _)| id == owner.id).map_or(0, |(_, i)| i);
        let owner = owner.id;
        let piece_id = piece.id;
        let revision = self.history.revision();
        let source = source(&piece.mesh);
        let doc = self.id;
        let mut mesh = piece.mesh.clone();
        let stack = piece.multires.clone();
        self.pose_joint = Some((owner, joint));
        self.start_job("Inspect joint weights".into(), vec![piece_id], move || {
            let weights =
                rig.joint_weights(joint, &mesh, stack.as_ref()).ok_or("Rebind the skin to preview its weights")?;
            mesh.color = weights
                .into_iter()
                .map(|weight| Vec3::new(0.12, 0.13, 0.18).lerp(Vec3::new(0.98, 0.55, 0.08), weight.clamp(0.0, 1.0)))
                .collect();
            mesh.mark_all_dirty();
            Ok(JobResult::RigInspection(Box::new(RigInspection::Weights(RigWeightPreview {
                doc,
                piece: piece_id,
                owner,
                joint,
                revision,
                source,
                mesh: Box::new(mesh),
            }))))
        });
    }

    pub(crate) fn finish_rig_inspection(&mut self, doc_idx: usize, inspection: RigInspection) -> String {
        match inspection {
            RigInspection::Rebound { piece, revision, source: expected, rig } => {
                let doc = &mut self.documents[doc_idx];
                if doc.history.revision() != revision {
                    return "Rebind discarded because the project changed".into();
                }
                let Some(target) = doc.scene.get_mut(piece).filter(|p| source(&p.mesh) == expected) else {
                    return "Rebind discarded because the skin changed".into();
                };
                let previous = target.rig.replace(rig);
                doc.history.record("Rebind mesh to rig", Step::Rig { piece, previous });
                "Mesh rebound to the rig in its current pose".into()
            }
            RigInspection::Weights(preview) => {
                if self.active_document != doc_idx || !preview.matches(self) {
                    return "Weight preview expired because the selection or mesh changed".into();
                }
                self.rig_weights = Some(preview);
                "Selected joint weights shown on the skin".into()
            }
        }
    }

    pub(crate) fn rig_weight_mesh(&mut self) -> Option<(u64, &mut Mesh)> {
        if self.rig_weights.as_ref().is_some_and(|preview| !preview.matches(self)) {
            self.rig_weights = None;
        }
        self.rig_weights.as_mut().map(|preview| (preview.piece, preview.mesh.as_mut()))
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
        if !rig.fits_surface(&body.mesh, body.multires.as_ref()) {
            return Some("Re-posing needs the original topology. Select the mesh and choose Rebind mesh.".into());
        }
        for piece in followers(&self.scene, body.id) {
            if !piece.rig.as_ref().is_some_and(|part| {
                part.fits_surface(&piece.mesh, piece.multires.as_ref()) && part.shares_skeleton(rig)
            }) {
                return Some(format!(
                    "{} needs matching skin weights. Select that mesh in Pieces and choose Rebind mesh.",
                    piece.name
                ));
            }
        }
        None
    }

    pub(crate) fn pose_rig(&mut self, angles: Vec<Vec3>) {
        self.pointer_up();
        self.living_end_drag();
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
                    stack: piece.multires.clone(),
                    rig: rig.clone(),
                    strokes: self.living.pose_records(piece),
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
                    if let Some(stack) = &mut part.stack {
                        let frames = part
                            .rig
                            .level_pose_transforms(&next, stack)
                            .ok_or("This pose collapses part of the subdivision skin. Try a smaller rotation.")?;
                        crate::living::repose_stack(stack, &mut part.mesh, &frames, &mut part.strokes)
                            .ok_or("Couldn't pose the subdivision mesh and its layers")?;
                    } else {
                        let frames = part
                            .rig
                            .pose_transforms(&next)
                            .ok_or("This pose collapses part of the skin. Try a smaller rotation.")?;
                        for (point, &frame) in part.mesh.positions.iter_mut().zip(&frames) {
                            *point = frame.transform_point3(*point);
                            if !point.is_finite() {
                                return Err("This pose produced invalid mesh coordinates");
                            }
                        }
                        for (_, stroke) in &mut part.strokes {
                            stroke.repose(&frames).ok_or("Couldn't move an editable stroke with the rig")?;
                        }
                    }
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
    let mut strokes = Vec::new();
    for part in parts {
        strokes.extend(part.strokes);
        let piece = doc.scene.get_mut(part.id).expect("validated part");
        if !piece.is_armature() {
            let previous = std::mem::replace(&mut piece.mesh, part.mesh);
            let previous_multires = std::mem::replace(&mut piece.multires, part.stack);
            steps.push(Step::Topology { piece: part.id, previous, previous_multires });
        }
        let previous_rig = piece.rig.replace(part.rig).expect("validated rig");
        steps.push(Step::Rig { piece: part.id, previous: Some(previous_rig) });
    }
    doc.history.record_compound(label, steps);
    if let Some(entry) = doc.history.newest_id() {
        doc.living.install_pose_records(entry, strokes);
    }
    "Rig pose applied".into()
}

/// A rigid whole-piece gizmo edit moves the rig along with the body.
/// Masked, hidden, and mirrored brush-style transforms act on the sculpt.
pub(crate) fn move_rig(piece: &mut Piece, pivot: Vec3, motion: &crate::pose::Transform) -> Option<Rig> {
    if *motion == crate::pose::Transform::IDENTITY {
        return None;
    }
    let rig = piece.rig.as_mut().filter(|rig| rig.fits_surface(&piece.mesh, piece.multires.as_ref()))?;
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
    rename: Option<JointNameDraft>,
}

#[derive(Clone)]
struct JointNameDraft {
    joint: usize,
    text: String,
    focus: bool,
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
    let mut rename = None;
    let mut selected = ed.pose_joint.filter(|&(id, _)| id == piece.id).map(|(_, index)| index);
    egui::CollapsingHeader::new("Applied rig").default_open(ed.show_rig_tools).show(ui, |ui| {
        ui.strong(&piece.name);
        let unavailable = ed.pose_unavailable(piece, rig);
        let attached = followers(&ed.scene, piece.id).count();
        if attached > 0 {
            let noun = if attached == 1 { "mesh" } else { "meshes" };
            ui.small(format!("{attached} bound {noun}"));
        }
        let key = ui.make_persistent_id(("applied_body_angles", ed.id, piece.id));
        let mut draft: PoseDraft = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| PoseDraft {
            rig: rig.clone(),
            applied: rig.angles().to_vec(),
            angles: rig.angles().to_vec(),
            bone: 0,
            rename: None,
        });
        let same_skeleton = draft.rig.shares_skeleton(rig);
        if !same_skeleton {
            draft.rename = None;
        }
        if draft.applied != rig.angles() || !same_skeleton {
            draft.rig = rig.clone();
            draft.applied = rig.angles().to_vec();
            draft.angles.clone_from(&draft.applied);
            draft.bone = draft.bone.min(draft.angles.len().saturating_sub(1));
        }
        if let Some(index) = selected {
            draft.bone = index;
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Joint");
                ComboBox::from_id_salt("rig_bone")
                    .selected_text(rig.names().nth(draft.bone).unwrap_or_default())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, name) in rig.names().enumerate() {
                            if ui.selectable_value(&mut draft.bone, index, name).clicked() {
                                selected = Some(index);
                            }
                        }
                    });
                if ui.button("Rename…").on_hover_text("Rename the selected joint").clicked() {
                    draft.rename = Some(JointNameDraft {
                        joint: draft.bone,
                        text: rig.names().nth(draft.bone).unwrap_or_default().to_owned(),
                        focus: true,
                    });
                }
            });
            if draft.rename.as_ref().is_some_and(|edit| edit.joint != draft.bone) {
                draft.rename = None;
            }
            if let Some(edit) = &mut draft.rename {
                let mut close = false;
                ui.horizontal_wrapped(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut edit.text)
                            .id_salt((ed.id, piece.id, edit.joint))
                            .hint_text("Joint name")
                            .desired_width(150.0),
                    );
                    if edit.focus {
                        response.request_focus();
                        edit.focus = false;
                    }
                    let name = edit.text.trim();
                    let valid = !name.is_empty() && name.len() <= MAX_JOINT_NAME_BYTES;
                    let enter = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if ui.add_enabled(valid, egui::Button::new("Rename")).clicked() || (valid && enter) {
                        rename = Some((edit.joint, name.to_owned()));
                        close = true;
                    }
                    close |= ui.button("Cancel").clicked()
                        || (response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape)));
                    if name.len() > MAX_JOINT_NAME_BYTES {
                        ui.label("This joint name is too long");
                    }
                });
                if close {
                    draft.rename = None;
                }
            }
            if let Some(reason) = unavailable {
                ui.label(reason);
                return;
            }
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
    if let Some((joint, name)) = rename {
        ed.rename_pose_joint(joint, &name);
    }
    if let Some(angles) = apply {
        ed.pose_rig(angles);
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_rig_tools {
        return;
    }
    let mut open = true;
    egui::Window::new("OxyPose (Beta)")
        .id(egui::Id::unique(Some("Pose rig (Beta)")))
        .open(&mut open)
        .default_pos(ctx.content_rect().min + egui::vec2(16.0, 116.0))
        .default_width(280.0)
        .show(ctx, |ui| {
            let busy = ed.documents.iter().any(|doc| doc.job.is_some());
            let Some(piece) = ed.scene.try_active() else {
                ui.label("Select a mesh to bind or pose.");
                return;
            };
            if piece.rig.is_some() || piece.follows_parent_pose || armature_for_rebind(&ed.scene, piece).is_some() {
                let can_rebind = !piece.is_armature() && armature_for_rebind(&ed.scene, piece).is_some();
                let can_inspect = piece.rig.is_some() && !piece.follows_parent_pose;
                let can_remove = can_inspect && !piece.is_armature() && followers(&ed.scene, piece.id).next().is_none();
                if !piece.follows_parent_pose {
                    ui.checkbox(&mut ed.show_rig_joints, "Show joints");
                    if ed.viewport_rig().is_some() {
                        ui.small("Click a joint in the viewport, then drag a rotation ring.");
                    }
                }
                controls(ui, ed, busy);
                ui.horizontal_wrapped(|ui| {
                    if ed.rig_weights.as_ref().is_some_and(|preview| preview.matches(ed)) {
                        if ui.button("Hide weights").clicked() {
                            ed.rig_weights = None;
                        }
                    } else if ui.add_enabled(can_inspect && !busy, egui::Button::new("Preview joint weights")).clicked()
                    {
                        ed.inspect_rig_weights();
                    }
                    if ui
                        .add_enabled(can_rebind && !busy, egui::Button::new("Rebind mesh"))
                        .on_hover_text("Recalculate this mesh’s weights in the current pose")
                        .clicked()
                    {
                        ed.rebind_pose_rig();
                    }
                });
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
        let rig = owner.rig.as_ref().filter(|rig| rig.fits_surface(&owner.mesh, owner.multires.as_ref()))?;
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
