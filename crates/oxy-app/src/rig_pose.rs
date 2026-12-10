//! Bind and re-pose sculpt rigs while preserving sculpt edits.

mod hierarchy;
pub(crate) mod library;
pub(crate) mod weights;

use crate::{
    document::Document,
    editor::{Drag, Editor, JobResult},
    living::StrokeProjection,
    pose::{self, DragInput, GizmoMode, Handle, Layout},
};
use egui::{ComboBox, Ui};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec2, Vec3};
use oxy_doc::{Piece, PieceLink, Scene};
use oxy_history::Step;
use oxy_mesh::{
    Mesh, MeshData,
    armature::Armature,
    multires::Multires,
    rig::{MAX_ANGLE, MAX_BONES, MAX_JOINT_NAME_BYTES, MAX_VERTICES, Rig, RigPose},
};
use std::collections::HashMap;

fn source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

fn armature_for_rebind<'a>(scene: &'a Scene, skin: &'a Piece) -> Option<&'a Rig> {
    if skin.parent_joint.is_some() {
        return None;
    }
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
    rig: Option<Rig>,
    link: Option<PieceLink>,
    strokes: Vec<(u64, StrokeProjection)>,
}

impl PosePart {
    fn new(piece: &Piece, strokes: Vec<(u64, StrokeProjection)>) -> Self {
        Self {
            id: piece.id,
            source: source(&piece.mesh),
            mesh: piece.mesh.clone(),
            stack: piece.multires.clone(),
            rig: piece.rig.clone(),
            link: piece.link,
            strokes,
        }
    }

    fn skin(&mut self, pose: &RigPose, use_mask: bool) -> Result<(), &'static str> {
        let rig = self.rig.as_ref().expect("skin rig");
        let mut next = rig.clone();
        if !next.set_pose(pose.clone()) {
            return Err("Invalid rig pose angles");
        }
        let adds_bones = pose.has_bone_offsets() && !rig.pose().has_bone_offsets();
        let adds_root_offset = pose.root_offset != Vec3::ZERO && rig.pose().root_offset == Vec3::ZERO;
        if (adds_bones || adds_root_offset) && !next.weights_fit_file() {
            return Err("The pose offsets would exceed the project's skin weight storage limit");
        }
        self.repose(next, use_mask)
    }

    fn repose(&mut self, next: Rig, use_mask: bool) -> Result<(), &'static str> {
        let rig = self.rig.as_ref().expect("skin rig");
        let masked = use_mask && self.mesh.mask.iter().any(|&amount| amount > 0.0);
        if let Some(stack) = &mut self.stack {
            let frames = if self.strokes.is_empty() {
                rig.fits_surface(&self.mesh, Some(stack))
                    .then(|| rig.pose_transforms(&next).map(|base| vec![base]))
                    .flatten()
            } else {
                let through = self
                    .strokes
                    .iter()
                    .map(|(_, stroke)| stroke.pose_level(stack.active()))
                    .max()
                    .unwrap_or(stack.active());
                rig.level_pose_transforms_through(&next, stack, through)
            }
            .ok_or("This pose collapses part of the subdivision skin. Try a smaller rotation.")?;
            let mask = if masked {
                Some(stack.capture_pose_mask(&self.mesh).ok_or("Couldn't capture the subdivision pose mask")?)
            } else {
                None
            };
            crate::living::repose_stack(stack, &mut self.mesh, &frames, mask.as_ref(), &mut self.strokes)
                .ok_or("Couldn't pose the subdivision mesh and its layers")?;
        } else {
            let mut frames =
                rig.pose_transforms(&next).ok_or("This pose collapses part of the skin. Try a smaller rotation.")?;
            if masked {
                for (frame, &mask) in frames.iter_mut().zip(&self.mesh.mask) {
                    if mask >= 1.0 {
                        *frame = Mat4::IDENTITY;
                    } else if mask > 0.0 {
                        *frame = Mat4::IDENTITY + (*frame - Mat4::IDENTITY) * (1.0 - mask);
                    }
                }
            }
            self.move_points(frames.iter().copied())?;
            for (_, stroke) in &mut self.strokes {
                stroke.repose(&frames).ok_or("Couldn't move an editable stroke with the rig")?;
            }
        }
        self.rig = Some(next);
        Ok(())
    }

    fn move_rigid(&mut self, transform: Mat4, motions: &HashMap<u64, Mat4>) -> Result<(), &'static str> {
        if let Some(stack) = &mut self.stack {
            stack.transform_rigid(&mut self.mesh, transform).ok_or("Couldn't move the attached subdivision mesh")?;
        } else {
            self.move_points(std::iter::repeat(transform))?;
        }
        for (_, stroke) in &mut self.strokes {
            stroke.transform_rigid(transform).ok_or("Couldn't move an editable stroke on the attached piece")?;
        }
        if let Some(rig) = &mut self.rig
            && !rig.transform(transform)
        {
            return Err("Couldn't move the attached rig");
        }
        if let Some(link) = &mut self.link {
            let source = motions.get(&link.source).map_or(Mat4::IDENTITY, |motion| motion.inverse());
            link.transform = transform * link.transform * source;
        }
        Ok(())
    }

    fn refresh_mesh(&mut self) {
        self.mesh.refresh_positions();
    }

    fn move_points(&mut self, frames: impl Iterator<Item = Mat4>) -> Result<(), &'static str> {
        for (point, frame) in self.mesh.positions.iter_mut().zip(frames) {
            *point = frame.transform_point3(*point);
            if !point.is_finite() {
                return Err("This pose produced invalid mesh coordinates");
            }
        }
        Ok(())
    }
}

pub(crate) struct RigGuide {
    piece: u64,
    source: [u64; 3],
    revision: u64,
    armature: Armature,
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
    quiet: bool,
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
            && ed.weight_owner().is_some_and(|p| p.id == self.owner)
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
    if piece.parent_joint.is_some() {
        return Some("Detach this piece from its joint before binding.".into());
    }
    if piece.follows_parent_pose || piece.rig.is_some() {
        return Some("This piece already has a rig.".into());
    }
    None
}

fn guide_unavailable(piece: &Piece) -> Option<&'static str> {
    if piece.mesh.vertex_count() > MAX_VERTICES || piece.mesh.triangle_count() > 2 * MAX_VERTICES {
        return Some("Switch to a lower level or a simpler mesh to suggest a guide.");
    }
    None
}

pub(crate) fn finish_guide(doc: &mut Document, guide: RigGuide) -> String {
    if doc.history.revision() != guide.revision
        || !doc.scene.try_active().is_some_and(|piece| {
            piece.id == guide.piece && source(&piece.mesh) == guide.source && bind_unavailable(piece).is_none()
        })
    {
        return "Guide discarded because the selected mesh changed.".into();
    }
    let name = doc.scene.unique_name("Humanoid guide");
    let piece = Piece::spheres_piece(name.clone(), oxy_doc::ArmatureRecipe::spheres(guide.armature, 160, 0.3));
    let index = doc.scene.pieces.len();
    doc.rig_guide = Some(piece.id);
    doc.scene.pieces.push(piece);
    doc.history.record("Suggest humanoid guide", Step::Inserted { index });
    format!("{name} added. Check Edit guide before binding the mesh.")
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
    let previous = Step::parent(piece);
    piece.parent = Some(armature_id);
    piece.rig = Some(binding.rig);
    let status = format!("Bound {} to {armature_name}", piece.name);
    doc.history.record_compound(
        "Bind pose rig",
        vec![Step::Inserted { index }, previous, Step::Rig { piece: binding.piece, previous: None }],
    );
    status
}

impl Editor {
    pub(crate) fn open_pose_rig(&mut self) {
        self.show_rig_tools = true;
    }

    pub(crate) fn attach_piece_to_joint(&mut self, child: u64, parent: u64, joint: u32) {
        self.pointer_up();
        let Some(piece) = self.scene.get(child) else { return };
        if piece.parent == Some(parent) && piece.parent_joint == Some(joint) {
            return;
        }
        let previous = Step::parent(piece);
        if !self.scene.set_joint_parent(child, parent, joint) {
            self.status = "Choose a joint on an armature outside this piece’s hierarchy.".into();
            return;
        }
        self.folded_pieces.remove(&parent);
        self.history.record("Attach piece to joint", previous);
        let name =
            self.scene.joint_parent_of(child).and_then(|(armature, index)| armature.rig.as_ref()?.names().nth(index));
        self.status = format!("Piece attached to {}", name.unwrap_or("joint"));
    }

    pub(crate) fn suggest_pose_guide(&mut self) {
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            self.status = "Wait for the running operation before suggesting a guide.".into();
            return;
        }
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        if let Some(reason) = bind_unavailable(piece).or_else(|| guide_unavailable(piece).map(str::to_owned)) {
            self.status = reason;
            return;
        }
        let id = piece.id;
        let revision = self.history.revision();
        let source = source(&piece.mesh);
        let mesh = piece.mesh.clone();
        self.start_job("Suggest humanoid guide".into(), vec![id], move || {
            let armature = oxy_mesh::rig::suggest_humanoid_guide(&mesh)?;
            Ok(JobResult::RigGuide(Box::new(RigGuide { piece: id, source, revision, armature })))
        });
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

    pub(crate) fn copy_pose_weights(&mut self) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        let Some(weights) = piece.rig.as_ref().and_then(|rig| rig.copy_weights(&piece.mesh, piece.multires.as_ref()))
        else {
            self.status = "Select a bound mesh with matching skin weights.".into();
            return;
        };
        self.status = format!("Copied skin weights from {}", piece.name);
        self.weight_clipboard = Some(weights);
    }

    pub(crate) fn paste_pose_weights(&mut self) {
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            return;
        }
        self.pointer_up();
        let Some(piece) = self.scene.try_active().filter(|piece| piece.link.is_none()) else { return };
        let Some(copied) = self.weight_clipboard.as_ref() else { return };
        let source_rig = piece.rig.as_ref().or_else(|| armature_for_rebind(&self.scene, piece));
        let Some(rig) =
            source_rig.and_then(|rig| rig.with_copied_weights(&piece.mesh, piece.multires.as_ref(), copied))
        else {
            self.status = "Paste needs the same ordered base topology and a matching armature.".into();
            return;
        };
        self.install_skin_weights("Paste skin weights", rig, None);
    }

    pub(crate) fn bind_empty_pose_weights(&mut self, parent: Option<u64>) {
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            return;
        }
        self.pointer_up();
        let Some(piece) = self.scene.try_active().filter(|piece| piece.link.is_none() && !piece.is_armature()) else {
            return;
        };
        let source_rig = if let Some(parent) = parent {
            if !piece.can_attach_to_joint() || !self.scene.can_parent(piece.id, parent) {
                return;
            }
            self.scene.get(parent).filter(|p| p.is_armature()).and_then(|p| p.rig.as_ref())
        } else {
            armature_for_rebind(&self.scene, piece)
        };
        let Some(rig) = source_rig.and_then(|rig| rig.with_empty_weights(&piece.mesh, piece.multires.as_ref())) else {
            self.status = "Choose an armature and an editable mesh with at most 100,000 base vertices.".into();
            return;
        };
        let label = if parent.is_some() { "Bind with empty weights" } else { "Clear skin weights" };
        self.install_skin_weights(label, rig, parent);
    }

    fn install_skin_weights(&mut self, label: &str, rig: Rig, parent: Option<u64>) {
        let piece = self.scene.active_mut();
        let id = piece.id;
        let mut steps = Vec::new();
        if let Some(parent) = parent {
            steps.push(Step::parent(piece));
            piece.parent = Some(parent);
            piece.parent_joint = None;
        }
        let weight_bytes = rig.weight_memory_bytes();
        let previous = piece.rig.replace(rig);
        steps.push(match previous {
            Some(previous) => Step::SkinWeights {
                piece: id,
                weight_bytes: weight_bytes.max(previous.weight_memory_bytes()),
                previous,
            },
            None => Step::Rig { piece: id, previous: None },
        });
        self.history.record_compound(label, steps);
        self.rig_weights = None;
        self.status = format!("{label}: {}", self.scene.active().name);
    }

    pub(crate) fn inspect_rig_weights(&mut self) {
        self.request_weight_preview(false);
    }

    fn request_weight_preview(&mut self, quiet: bool) {
        let Some(active) = self.scene.try_active() else { return };
        let Some(owner) = self.weight_owner() else { return };
        let piece = if active.is_armature() {
            let Some(skin) = followers(&self.scene, owner.id).find(|p| p.visible) else { return };
            skin
        } else {
            active
        };
        let Some(rig) = piece.rig.clone() else { return };
        let joint = self.pose_joint.filter(|&(id, i)| id == owner.id && i < rig.angles().len()).map_or(0, |(_, i)| i);
        let owner = owner.id;
        let piece_id = piece.id;
        let revision = self.history.revision();
        let source = source(&piece.mesh);
        let doc = self.id;
        let mut mesh = piece.mesh.clone();
        let stack = piece.multires.clone();
        let status = quiet.then(|| self.status.clone());
        self.pose_joint = Some((owner, joint));
        self.start_job("Inspect joint weights".into(), vec![piece_id], move || {
            let weights =
                rig.joint_weights(joint, &mesh, stack.as_ref()).ok_or("Rebind the skin to preview its weights")?;
            mesh.color = weights.into_iter().map(weights::color).collect();
            mesh.mark_all_dirty();
            Ok(JobResult::RigInspection(Box::new(RigInspection::Weights(RigWeightPreview {
                doc,
                piece: piece_id,
                owner,
                joint,
                revision,
                source,
                mesh: Box::new(mesh),
                quiet,
            }))))
        });
        if let Some(status) = status {
            self.status = status;
        }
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
                let quiet = preview.quiet;
                self.rig_weights = Some(preview);
                if quiet { self.status.clone() } else { "Selected joint weights shown on the skin".into() }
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
        let armature_parent = armature_parent(&self.scene, piece).map(|parent| parent.parent);
        if let Some(previous) = self.scene.active_mut().rig.take() {
            let mut steps = vec![Step::Rig { piece: id, previous: Some(previous) }];
            if let Some(next_parent) = armature_parent {
                steps.push(Step::parent(self.scene.active()));
                self.scene.set_parent(id, next_parent);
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

    fn pinned_joint(&self, owner: u64, rig: &Rig) -> Option<usize> {
        let (id, joint) = self.pose_pin?;
        (id == owner && joint < rig.angles().len()).then_some(joint)
    }

    pub(crate) fn set_pose_pin(&mut self, joint: Option<usize>) {
        if self.job.is_some() {
            return;
        }
        let Some(owner) = self.pose_owner() else { return };
        let Some(rig) = &owner.rig else { return };
        if let Some(joint) = joint {
            let Some(name) = rig.names().nth(joint) else { return };
            let status = format!("Pinned {name}");
            self.pose_pin = Some((owner.id, joint));
            self.status = status;
        } else if self.pinned_joint(owner.id, rig).is_some() {
            self.pose_pin = None;
            self.status = "Joint unpinned".into();
        }
    }

    #[cfg(test)]
    pub(crate) fn pose_rig(&mut self, angles: Vec<Vec3>) {
        let Some(rig) = self.pose_owner().and_then(|piece| piece.rig.as_ref()) else { return };
        let mut pose = rig.pose().clone();
        pose.joint_angles = angles;
        self.apply_rig_pose(pose);
    }

    pub(crate) fn apply_rig_pose(&mut self, pose: RigPose) {
        self.pointer_up();
        self.living_end_drag();
        let Some(body) = self.pose_owner() else { return };
        let Some(rig) = &body.rig else { return };
        if let Some(reason) = self.pose_unavailable(body, rig) {
            self.status = reason;
            return;
        }
        let mut next = rig.clone();
        if !next.set_pose(pose) {
            self.status = "Invalid rig pose offsets".into();
            return;
        }
        if let Some(joint) = self.pinned_joint(body.id, rig)
            && next.keep_joint_position(rig, joint).is_none()
        {
            self.status = "Couldn't hold the pinned joint".into();
            return;
        }
        let pose = next.pose().clone();
        let mut motions = HashMap::new();
        if rig.pose() != &pose {
            for id in self.scene.children_of(body.id) {
                let Some((_, joint)) = self.scene.joint_parent_of(id) else { continue };
                let Some(transform) = joint_motion(rig, &next, joint) else {
                    self.status = "Couldn't move a piece attached to this joint".into();
                    return;
                };
                if transform != Mat4::IDENTITY {
                    motions.insert(id, transform);
                    for child in self.scene.descendants_of(id) {
                        motions.insert(child, transform);
                    }
                }
            }
        }
        let parts: Vec<_> = std::iter::once(body)
            .chain(followers(&self.scene, body.id))
            .filter(|piece| piece.rig.as_ref().is_some_and(|rig| rig.pose() != &pose))
            .chain(self.scene.pieces.iter().filter(|piece| motions.contains_key(&piece.id)))
            .map(|piece| PosePart::new(piece, self.living.pose_records(piece)))
            .collect();
        if parts.is_empty() {
            return;
        }
        let revision = self.history.revision();
        let consumed = parts.iter().map(|part| part.id).collect();
        let use_mask = self.pose_use_mask;
        self.start_job("Pose rig".into(), consumed, move || {
            let parts = parts
                .into_iter()
                .map(|mut part| {
                    if let Some(&transform) = motions.get(&part.id) {
                        part.move_rigid(transform, &motions)?;
                    } else {
                        part.skin(&pose, use_mask)?;
                    }
                    part.refresh_mesh();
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
            !doc.scene
                .get(part.id)
                .is_some_and(|piece| piece.rig.is_some() == part.rig.is_some() && source(&piece.mesh) == part.source)
        })
    {
        return "Pose discarded because the rigged pieces changed".into();
    }
    let painted = label == weights::LABEL;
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
        if let Some(rig) = part.rig {
            let weight_bytes = if painted { rig.weight_memory_bytes() } else { 0 };
            let previous = piece.rig.replace(rig);
            steps.push(match previous {
                Some(previous) if painted => Step::SkinWeights {
                    piece: part.id,
                    weight_bytes: weight_bytes.max(previous.weight_memory_bytes()),
                    previous,
                },
                previous => Step::Rig { piece: part.id, previous },
            });
        }
        if piece.link != part.link {
            let previous = std::mem::replace(&mut piece.link, part.link);
            steps.push(Step::Link { piece: part.id, previous });
        }
    }
    doc.history.record_compound(label, steps);
    if let Some(entry) = doc.history.newest_id() {
        doc.living.install_pose_records(entry, strokes);
    }
    if painted { "Skin weights painted" } else { "Rig pose applied" }.into()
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
    pose: RigPose,
    bone: usize,
    rename: Option<JointNameDraft>,
}

#[derive(Clone)]
struct JointNameDraft {
    joint: usize,
    text: String,
    focus: bool,
}

fn attachment_controls(ui: &mut Ui, ed: &mut Editor, busy: bool) -> bool {
    let Some(piece) = ed.scene.try_active().filter(|piece| piece.can_attach_to_joint()) else { return false };
    let id = piece.id;
    let armatures: Vec<_> =
        ed.scene.pieces.iter().filter(|parent| parent.is_armature() && ed.scene.can_parent(id, parent.id)).collect();
    if armatures.is_empty() && piece.parent_joint.is_none() {
        return false;
    }
    let applied = ed.scene.joint_parent_of(id).map(|(parent, joint)| (parent.id, joint as u32));
    let mut attach = None;
    let mut bind_empty = None;
    let mut detach = false;
    ui.add_enabled_ui(!busy, |ui| {
        ui.strong("Joint attachment");
        let attached = ed
            .scene
            .joint_parent_of(id)
            .and_then(|(armature, index)| Some((armature, armature.rig.as_ref()?.names().nth(index)?)));
        if let Some((armature, name)) = attached {
            ui.small(format!("Attached to {} / {name}", armature.name));
        } else if piece.parent_joint.is_some() {
            ui.small("The attached joint is missing.");
        }
        if let Some(first) = armatures.first() {
            let key = ui.make_persistent_id(("joint_attachment", ed.id, id));
            let mut draft = ui
                .data(|data| data.get_temp::<(u64, u32)>(key))
                .filter(|(parent, _)| armatures.iter().any(|p| p.id == *parent))
                .or(applied)
                .unwrap_or((first.id, 0));
            let armature = armatures.iter().find(|p| p.id == draft.0).unwrap_or(first);
            ui.horizontal_wrapped(|ui| {
                ui.label("Armature");
                let old = draft.0;
                ComboBox::from_id_salt("attach_armature").selected_text(&armature.name).truncate().show_ui(ui, |ui| {
                    for p in &armatures {
                        ui.selectable_value(&mut draft.0, p.id, &p.name);
                    }
                });
                if draft.0 != old {
                    draft.1 = 0;
                }
            });
            let rig = ed.scene.get(draft.0).and_then(|p| p.rig.as_ref()).expect("listed armature");
            if draft.1 as usize >= rig.angles().len() {
                draft.1 = 0;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Joint");
                if let Some(index) = hierarchy::joint_picker(ui, ("attach_joint", draft.0), rig, draft.1 as usize) {
                    draft.1 = index as u32;
                }
            });
            if ui
                .add_enabled(applied != Some(draft), egui::Button::new("Attach to joint"))
                .on_hover_text("Keep the piece where it is and make it follow this joint")
                .clicked()
            {
                attach = Some(draft);
            }
            if ui
                .button("Bind with empty weights")
                .on_hover_text("Skin this mesh so you can paint or paste weights")
                .clicked()
            {
                bind_empty = Some(draft.0);
            }
            ui.data_mut(|data| data.insert_temp(key, draft));
        }
        if piece.parent_joint.is_some() {
            detach = ui.button("Detach from joint").on_hover_text("Keep the current placement").clicked();
        }
    });
    ui.separator();
    if let Some((parent, joint)) = attach {
        ed.attach_piece_to_joint(id, parent, joint);
    } else if let Some(parent) = bind_empty {
        ed.bind_empty_pose_weights(Some(parent));
    } else if detach {
        ed.unparent_pieces(&[id]);
    }
    true
}

pub(crate) fn controls(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    if attachment_controls(ui, ed, busy) {
        return;
    }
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
    let unavailable = ed.pose_unavailable(piece, rig);
    let pinned = ed.pinned_joint(piece.id, rig);
    let mut pin_change = None;
    let mut apply = None;
    let mut rename = None;
    let mut selected = ed.pose_joint.filter(|&(id, _)| id == piece.id).map(|(_, index)| index);
    let mut rotate_bone = selected.is_some() && ed.pose_bone_rotation;
    egui::CollapsingHeader::new("Applied rig").default_open(ed.show_rig_tools).show(ui, |ui| {
        ui.strong(&piece.name);
        let attached = followers(&ed.scene, piece.id).count();
        if attached > 0 {
            let noun = if attached == 1 { "mesh" } else { "meshes" };
            ui.small(format!("{attached} bound {noun}"));
        }
        let key = ui.make_persistent_id(("applied_body_angles", ed.id, piece.id));
        let mut draft: PoseDraft = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| PoseDraft {
            rig: rig.clone(),
            pose: rig.pose().clone(),
            bone: 0,
            rename: None,
        });
        let same_skeleton = draft.rig.shares_skeleton(rig);
        if !same_skeleton {
            draft.rename = None;
        }
        if draft.rig.pose() != rig.pose() || !same_skeleton {
            draft.rig = rig.clone();
            draft.pose.clone_from(rig.pose());
        }
        let last_joint = rig.angles().len() - 1;
        selected = selected.filter(|&index| index <= last_joint);
        draft.bone = selected.unwrap_or(draft.bone.min(last_joint));
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Joint");
                if let Some(index) = hierarchy::joint_picker(ui, ("rig_bone", piece.id), rig, draft.bone) {
                    draft.bone = index;
                    selected = Some(index);
                    rotate_bone = false;
                }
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
            ui.horizontal_wrapped(|ui| {
                if let Some(joint) = pinned {
                    ui.small(format!("Pinned {}", rig.names().nth(joint).unwrap_or("joint")));
                    if ui.button("Unpin").clicked() {
                        pin_change = Some(None);
                    }
                }
                let label = if pinned.is_some() { "Move pin" } else { "Pin joint" };
                if ui
                    .add_enabled(
                        selected.is_some() && selected != pinned && unavailable.is_none(),
                        egui::Button::new(label),
                    )
                    .on_hover_text("Hold the selected joint in place while posing")
                    .on_disabled_hover_text("Select a joint in the viewport or the Joint picker")
                    .clicked()
                {
                    pin_change = Some(selected);
                }
            });
            if let Some(reason) = &unavailable {
                ui.label(reason);
                return;
            }
            rotate_bone &= rig.has_bone(draft.bone);
            ui.horizontal(|ui| {
                ui.label("Rotate");
                if ui.selectable_label(!rotate_bone, "Joint").clicked() {
                    selected = Some(draft.bone);
                    rotate_bone = false;
                }
                if ui
                    .add_enabled(rig.has_bone(draft.bone), egui::Button::selectable(rotate_bone, "Bone"))
                    .on_hover_text("Rotate this bone and its descendants about the parent joint")
                    .clicked()
                {
                    selected = Some(draft.bone);
                    rotate_bone = true;
                }
            });
            let offsets = if rotate_bone { &mut draft.pose.bone_angles } else { &mut draft.pose.joint_angles };
            let offset = &mut offsets[draft.bone];
            for (name, value) in [("Local X", &mut offset.x), ("Local Y", &mut offset.y), ("Local Z", &mut offset.z)] {
                ui.add(egui::Slider::new(value, -MAX_ANGLE..=MAX_ANGLE).text(name).suffix("°"));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(&draft.pose != rig.pose(), egui::Button::new("Apply pose")).clicked() {
                    apply = Some(draft.pose.clone());
                }
                if ui.button("Reset offsets").clicked() {
                    draft.pose = RigPose::rest(rig.angles().len());
                }
            });
        });
        ui.data_mut(|data| data.insert_temp(key, draft));
    });
    ed.pose_joint = selected.map(|index| (piece.id, index));
    ed.pose_bone_rotation = rotate_bone;
    ui.separator();
    if let Some((joint, name)) = rename {
        ed.rename_pose_joint(joint, &name);
    }
    if let Some(joint) = pin_change {
        ed.set_pose_pin(joint);
    }
    if let Some(pose) = apply {
        ed.apply_rig_pose(pose);
    }
    library::controls(ui, ed, busy, unavailable.as_deref());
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
            if ed.scene.try_active().is_none() {
                ui.label("Select a mesh to bind or pose.");
                return;
            }
            let show_attachment = attachment_controls(ui, ed, busy);
            let piece = ed.scene.active();
            if piece.rig.is_some() || piece.follows_parent_pose || armature_for_rebind(&ed.scene, piece).is_some() {
                let can_rebind = !piece.is_armature() && armature_for_rebind(&ed.scene, piece).is_some();
                let can_inspect = piece.rig.is_some() && !piece.follows_parent_pose;
                let can_copy = can_rebind
                    && piece.rig.as_ref().is_some_and(|rig| rig.fits_surface(&piece.mesh, piece.multires.as_ref()));
                let can_remove = can_inspect && !piece.is_armature() && followers(&ed.scene, piece.id).next().is_none();
                if !piece.follows_parent_pose {
                    if can_inspect {
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut ed.pose_use_mask, "Use mask")).on_hover_text(
                            "Protect masked skin when applying a pose. Partial masks soften the movement.",
                        );
                    }
                    ui.checkbox(&mut ed.show_rig_joints, "Show joints");
                    if ed.viewport_rig().is_some() && !ed.weight_paint_active() {
                        ui.small("Drag a joint to pull the limb. Click a bone to rotate its branch.");
                    }
                }
                if !show_attachment {
                    controls(ui, ed, busy);
                }
                ui.horizontal_wrapped(|ui| {
                    if !ed.weight_paint_active() {
                        if ed.rig_weights.as_ref().is_some_and(|preview| preview.matches(ed)) {
                            if ui.button("Hide weights").clicked() {
                                ed.rig_weights = None;
                            }
                        } else if ui
                            .add_enabled(can_inspect && !busy, egui::Button::new("Preview joint weights"))
                            .clicked()
                        {
                            ed.inspect_rig_weights();
                        }
                    }
                    if ui
                        .add_enabled(can_rebind && !busy, egui::Button::new("Rebind mesh"))
                        .on_hover_text("Recalculate this mesh’s weights in the current pose")
                        .clicked()
                    {
                        ed.rebind_pose_rig();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(can_copy && !busy, egui::Button::new("Copy weights")).clicked() {
                        ed.copy_pose_weights();
                    }
                    if ui
                        .add_enabled(
                            can_rebind && !busy && ed.weight_clipboard.is_some(),
                            egui::Button::new("Paste weights"),
                        )
                        .on_hover_text("Paste onto the same ordered base topology and armature")
                        .clicked()
                    {
                        ed.paste_pose_weights();
                    }
                    if ui
                        .add_enabled(can_rebind && !busy, egui::Button::new("Clear weights"))
                        .on_hover_text("Keep the armature and shape, and remove every joint influence")
                        .clicked()
                    {
                        ed.bind_empty_pose_weights(None);
                    }
                });
                weights::panel(ui, ed, busy);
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
                if !show_attachment || piece.parent_joint.is_none() {
                    ui.label(reason);
                }
                return;
            }
            ui.strong(&piece.name);
            let unavailable = guide_unavailable(piece);
            let suggest = ui.add_enabled(!busy && unavailable.is_none(), egui::Button::new("Suggest humanoid guide"));
            if let Some(reason) = unavailable {
                suggest.on_disabled_hover_text(reason);
            } else if suggest.on_hover_text("Fit an editable OxySpheres guide to an upright A-pose or T-pose").clicked()
            {
                ed.suggest_pose_guide();
            }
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
                if show_attachment {
                    return;
                }
                ui.label("Build a joint layout with OxySpheres and click Keep spheres. Then select the mesh to bind.");
                return;
            }
            let mut selected =
                ed.rig_guide.filter(|id| guides.iter().any(|&(guide, _)| guide == *id)).unwrap_or(guides[0].0);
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
            ed.rig_guide = Some(selected);
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("Edit guide")).clicked()
                    && let Some(index) = ed.scene.index_of(selected)
                {
                    ed.scene.set_active(index);
                    ed.edit_spheres();
                }
                if ui.add_enabled(!busy, egui::Button::new("Bind mesh")).clicked() {
                    ed.bind_pose_rig(selected);
                }
            });
        });
    if open {
        ed.refresh_weight_overlay();
    } else {
        ed.set_weight_paint(None);
    }
    ed.show_rig_tools = open;
}

#[derive(Clone, Copy)]
enum RotationTarget {
    Joint(usize),
    Bone(usize),
}

impl RotationTarget {
    fn frame(self, rig: &Rig) -> Option<Mat4> {
        match self {
            Self::Joint(joint) => rig.joint_frame(joint),
            Self::Bone(joint) => rig.bone_frame(joint),
        }
    }

    fn offset_mut(self, pose: &mut RigPose) -> &mut Vec3 {
        match self {
            Self::Joint(joint) => &mut pose.joint_angles[joint],
            Self::Bone(joint) => &mut pose.bone_angles[joint],
        }
    }

    fn offset(self, rig: &Rig) -> Vec3 {
        match self {
            Self::Joint(joint) => rig.angles()[joint],
            Self::Bone(joint) => rig.pose().bone_angles[joint],
        }
    }
}

pub struct RigJointDrag {
    owner: u64,
    pin: Option<usize>,
    target: RotationTarget,
    start: Vec2,
    rotation: Quat,
    rig: Rig,
    revision: u64,
    input: DragInput,
    angle: Vec3,
}

pub struct RigPointDrag {
    owner: u64,
    pin: Option<usize>,
    joint: usize,
    start: Vec2,
    point: Vec3,
    right: Vec3,
    up: Vec3,
    world_per_pixel: f32,
    rig: Rig,
    revision: u64,
    preview: Option<Rig>,
}

impl RigJointDrag {
    fn preview_rig(&self) -> Rig {
        let mut rig = self.rig.clone();
        let mut pose = rig.pose().clone();
        *self.target.offset_mut(&mut pose) = self.angle;
        if !rig.set_pose(pose) {
            return self.rig.clone();
        }
        if let Some(joint) = self.pin
            && rig.keep_joint_position(&self.rig, joint).is_none()
        {
            return self.rig.clone();
        }
        rig
    }
}

/// Joint frames may include an object-level scale. Keep the gizmo orthonormal.
fn joint_axes(frame: Mat4) -> Option<Mat3> {
    let x = frame.x_axis.truncate().try_normalize()?;
    let z = x.cross(frame.y_axis.truncate()).try_normalize()?;
    Some(Mat3::from_cols(x, z.cross(x), z))
}

fn joint_motion(before: &Rig, after: &Rig, joint: usize) -> Option<Mat4> {
    let old = before.joint_frame(joint)?;
    let new = after.joint_frame(joint)?;
    if new == old {
        return Some(Mat4::IDENTITY);
    }
    let rotation = joint_axes(new)? * joint_axes(old)?.transpose();
    let rotation = Quat::from_mat3(&rotation).normalize();
    let shift = new.w_axis.truncate() - rotation * old.w_axis.truncate();
    Some(Mat4::from_rotation_translation(rotation, shift))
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
        if self.weight_paint_active() {
            return None;
        }
        let (owner, rig) = self.viewport_rig()?;
        let (id, joint) = self.pose_joint?;
        (owner.id == id).then_some(())?;
        rig.names().nth(joint)
    }

    fn pose_rotation_target(&self, owner: u64, rig: &Rig) -> Option<RotationTarget> {
        let (id, joint) = self.pose_joint?;
        if owner != id || joint >= rig.angles().len() {
            return None;
        }
        Some(if self.pose_bone_rotation && rig.has_bone(joint) {
            RotationTarget::Bone(joint)
        } else {
            RotationTarget::Joint(joint)
        })
    }

    pub(crate) fn rig_gizmo_layout(&self) -> Option<Layout> {
        if self.weight_paint_active() || matches!(&self.drag, Drag::RigPoint(drag) if drag.preview.is_some()) {
            return None;
        }
        let (owner, rig) = self.viewport_rig()?;
        let target = self.pose_rotation_target(owner.id, rig)?;
        let preview;
        let rig = if let Drag::RigJoint(drag) = &self.drag {
            preview = drag.preview_rig();
            &preview
        } else {
            rig
        };
        let frame = match target {
            RotationTarget::Joint(joint) => rig.joint_gizmo_frame(joint)?,
            RotationTarget::Bone(joint) => rig.bone_frame(joint)?,
        };
        let axes = if self.pose_world_axes {
            Mat3::IDENTITY
        } else {
            // Keep Y along the displayed bone after a nonuniform piece scale.
            let y = frame.y_axis.truncate().try_normalize()?;
            let z = frame.x_axis.truncate().cross(y).try_normalize()?;
            Mat3::from_cols(y.cross(z), y, z)
        };
        self.gizmo_layout_at(GizmoMode::Rotate, frame.w_axis.truncate(), axes)
    }

    pub(crate) fn rig_pointer_down(&mut self, p: Vec2) -> bool {
        let Some((owner, rig)) = self.viewport_rig() else { return false };
        if self.keymap.nav_action(crate::keymap::NavButton::Left, self.active_modifiers()).is_some() {
            return false;
        }
        let id = owner.id;
        let pin = self.pinned_joint(id, rig);
        let reach = (8.0 * self.pixels_per_point).powi(2);
        let joints = rig.joints();
        let joint = joints
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(joint, (pos, parent))| Some((joint, pos, parent, self.tube_screen(pos)?.distance_squared(p))))
            .filter(|&(_, _, _, distance)| distance <= reach)
            .min_by(|left, right| left.3.total_cmp(&right.3));
        if let Some((joint, point, parent, _)) = joint {
            let name = rig.names().nth(joint).unwrap_or("Joint");
            let status = if pin == Some(joint) {
                format!("{name} · Pinned in place")
            } else if parent.is_none() {
                format!("{name} · Use the rings to rotate the root")
            } else {
                format!("{name} · Drag the joint or a rotation ring")
            };
            let drag = if parent.is_none() || pin == Some(joint) {
                None
            } else if self.job.is_some() {
                self.status = "Wait for the rig operation to finish".into();
                return true;
            } else if let Some(reason) = self.pose_unavailable(owner, rig) {
                self.status = reason;
                return true;
            } else {
                Some(RigPointDrag {
                    owner: id,
                    pin,
                    joint,
                    start: p,
                    point,
                    right: self.camera.forward().cross(self.camera.up()).normalize_or(Vec3::X),
                    up: self.camera.up(),
                    world_per_pixel: self.camera.world_per_pixel(point, self.canvas_size().y),
                    rig: rig.clone(),
                    revision: self.history.revision(),
                    preview: None,
                })
            };
            self.status = status;
            self.pose_joint = Some((id, joint));
            self.pose_bone_rotation = false;
            if let Some(drag) = drag {
                self.drag = Drag::RigPoint(Box::new(drag));
            }
            return true;
        }

        let local = self.canvas_local(p);
        let picked = self.rig_gizmo_layout().and_then(|layout| {
            layout.pick(local, pose::PICK_PT * self.pixels_per_point).map(|handle| (layout, handle))
        });
        let bone = joints
            .iter()
            .enumerate()
            .filter_map(|(joint, &(end, parent))| {
                let start = joints[parent?].0;
                let distance = pose::segment_distance(p, self.tube_screen(start)?, self.tube_screen(end)?);
                (distance <= 6.0 * self.pixels_per_point && rig.has_bone(joint)).then_some((joint, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((joint, distance)) = bone {
            // At a shared pivot a ring can cross the next bone. A precise
            // click on that line switches branches while the rings stay open.
            let selected = self.pose_bone_rotation && self.pose_joint == Some((id, joint));
            if picked.is_none() || (!selected && distance <= 3.0 * self.pixels_per_point) {
                let name = rig.names().nth(joint).unwrap_or("Joint");
                self.status = format!("Bone to {name} · Drag a rotation ring");
                self.pose_joint = Some((id, joint));
                self.pose_bone_rotation = true;
                return true;
            }
        }
        let Some((layout, handle)) = picked else { return false };
        if self.job.is_some() {
            self.status = "Wait for the rig operation to finish".into();
            return true;
        }
        if let Some(reason) = self.pose_unavailable(owner, rig) {
            self.status = reason;
            return true;
        }
        let Some(target) = self.pose_rotation_target(id, rig) else { return false };
        let Some(axes) = target.frame(rig).and_then(joint_axes) else { return false };
        // The drawn rings can use world axes. Convert their rotation back
        // through the actual pose frame before changing the stored offset.
        let rotation = Quat::from_mat3(&axes);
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
            pin,
            target,
            start: p,
            rotation,
            rig: rig.clone(),
            revision: self.history.revision(),
            input,
            angle: target.offset(rig),
        }));
        true
    }

    pub(crate) fn rig_pointer_moved(&mut self, p: Vec2) -> bool {
        let snap = (self.gizmo_snap || self.modifiers.shift).then_some(self.gizmo_snap_steps);
        let Drag::RigJoint(drag) = &mut self.drag else { return false };
        drag.input.delta = p - drag.start;
        drag.input.snap = snap;
        let motion = pose::drag_transform(&drag.input);
        let original = drag.target.offset(&drag.rig);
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

    pub(crate) fn rig_point_moved(&mut self, p: Vec2) -> bool {
        let limit = 3.0 * self.pixels_per_point.max(0.1);
        let Drag::RigPoint(drag) = &mut self.drag else { return false };
        let delta = p - drag.start;
        if delta.length_squared() < limit * limit {
            drag.preview = None;
        } else {
            let target = drag.point + (drag.right * delta.x - drag.up * delta.y) * drag.world_per_pixel;
            drag.preview = drag.rig.pull_joint(drag.joint, target, drag.up).and_then(|mut preview| {
                if let Some(joint) = drag.pin {
                    preview.keep_joint_position(&drag.rig, joint)?;
                }
                Some(preview)
            });
        }
        true
    }

    pub(crate) fn rig_pointer_up(&mut self) {
        let (owner, revision, rig) = match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::RigJoint(drag) => (drag.owner, drag.revision, drag.preview_rig()),
            Drag::RigPoint(drag) => {
                let Some(preview) = drag.preview else { return };
                (drag.owner, drag.revision, preview)
            }
            _ => return,
        };
        if self.history.revision() == revision && self.pose_owner().is_some_and(|piece| piece.id == owner) {
            self.apply_rig_pose(rig.pose().clone());
        }
    }
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &Editor, canvas: egui::Rect) {
    let Some((piece, rig)) = ed.viewport_rig() else { return };
    let preview;
    let rig = match &ed.drag {
        Drag::RigJoint(drag) if drag.owner == piece.id => {
            preview = drag.preview_rig();
            &preview
        }
        Drag::RigPoint(drag) if drag.owner == piece.id => drag.preview.as_ref().unwrap_or(rig),
        _ => rig,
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
    let bone_selected = ed.pose_bone_rotation && !ed.weight_paint_active();
    let pinned = ed.pinned_joint(piece.id, rig);
    for (index, &(position, parent)) in joints.iter().enumerate() {
        if let Some(ends) = position.zip(parent.and_then(|p| joints[p].0)) {
            let stroke = if bone_selected && selected == Some(index) {
                egui::Stroke::new(3.0, accent)
            } else {
                egui::Stroke::new(1.5, color)
            };
            painter.line_segment([ends.0, ends.1], stroke);
        }
    }
    for (index, (position, _)) in joints.into_iter().enumerate() {
        if let Some(position) = position {
            if pinned == Some(index) {
                let outline = egui::Stroke::new(1.0, color);
                let marker = egui::Rect::from_center_size(position, egui::vec2(11.0, 11.0));
                painter.rect(marker, 2.0, accent, outline, egui::StrokeKind::Outside);
            } else if !bone_selected && selected == Some(index) {
                painter.circle_filled(position, 5.5, accent);
                painter.circle_stroke(position, 5.5, egui::Stroke::new(1.0, color));
            } else {
                painter.circle_filled(position, 3.5, color);
            }
        }
    }
}
