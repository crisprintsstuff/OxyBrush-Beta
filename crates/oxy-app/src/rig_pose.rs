//! Re-pose a rigged piece and its attached pieces while preserving sculpt edits.

use crate::{
    document::Document,
    editor::{Editor, JobResult},
};
use egui::{ComboBox, Ui};
use glam::{Mat4, Vec3};
use oxy_doc::{Piece, Scene};
use oxy_history::Step;
use oxy_mesh::{
    Mesh,
    rig::{MAX_ANGLE, Rig},
};

fn source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

fn followers(scene: &Scene, parent: u64) -> impl Iterator<Item = &Piece> {
    scene.pieces.iter().filter(move |piece| piece.follows_parent_pose && piece.parent == Some(parent))
}

pub(crate) struct PosePart {
    id: u64,
    source: [u64; 3],
    mesh: Mesh,
    rig: Rig,
}

impl Editor {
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
        let Some(body) = self.scene.try_active().filter(|piece| !piece.follows_parent_pose) else { return };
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
        let previous_rig = piece.rig.replace(part.rig).expect("validated rig");
        let previous = std::mem::replace(&mut piece.mesh, part.mesh);
        steps.push(Step::Topology { piece: part.id, previous, previous_multires: None });
        steps.push(Step::Rig { piece: part.id, previous: previous_rig });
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
    let Some(rig) = &piece.rig else { return };
    let mut apply = None;
    ui.collapsing("Applied rig", |ui| {
        ui.strong(&piece.name);
        if let Some(reason) = ed.pose_unavailable(piece, rig) {
            ui.label(reason);
            return;
        }
        let attached = followers(&ed.scene, piece.id).count();
        if attached > 0 {
            ui.small(format!("Attached pieces: {attached}"));
        }
        let key = ui.make_persistent_id(("applied_body_angles", piece.id));
        let mut draft: PoseDraft = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| PoseDraft {
            applied: rig.angles().to_vec(),
            angles: rig.angles().to_vec(),
            bone: 0,
        });
        if draft.applied != rig.angles() {
            draft.applied = rig.angles().to_vec();
            draft.angles.clone_from(&draft.applied);
            draft.bone = draft.bone.min(draft.angles.len().saturating_sub(1));
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Bone");
                ComboBox::from_id_salt("rig_bone")
                    .selected_text(rig.names().nth(draft.bone).unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for (index, name) in rig.names().enumerate() {
                            ui.selectable_value(&mut draft.bone, index, name);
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
    ui.separator();
    if let Some(angles) = apply {
        ed.pose_rig(angles);
    }
}
