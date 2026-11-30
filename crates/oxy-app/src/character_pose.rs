//! Re-pose an applied character with its sculpted surface intact.

use crate::editor::{Editor, JobResult};
use egui::{ComboBox, Ui};
use glam::{Mat4, Vec3};
use oxy_doc::Piece;
use oxy_mesh::{
    Mesh,
    rig::{MAX_ANGLE, Rig},
};

pub(crate) fn source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

impl Editor {
    fn pose_unavailable(&self, piece: &Piece, rig: &Rig) -> Option<&'static str> {
        if !rig.fits(&piece.mesh) || piece.multires.is_some() {
            Some("Re-posing needs the original body topology and subdivision level.")
        } else if !self.living.listed(piece.id).is_empty() {
            Some("Bake the body's editable strokes in Layers before re-posing.")
        } else {
            None
        }
    }

    pub(crate) fn pose_character(&mut self, angles: Vec<Vec3>) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        let Some(rig) = &piece.rig else { return };
        if let Some(reason) = self.pose_unavailable(piece, rig) {
            self.status = reason.into();
            return;
        }
        if rig.angles() == angles {
            return;
        }
        let mut next = rig.clone();
        if !next.set_angles(angles) {
            self.status = "Invalid character pose angles".into();
            return;
        }
        let rig = rig.clone();
        let piece_id = piece.id;
        let source = source(&piece.mesh);
        let mut mesh = piece.mesh.clone();
        self.start_job("Pose character".into(), vec![piece_id], move || {
            mesh.positions = rig
                .reposed(&next, &mesh.positions)
                .ok_or("This pose collapses part of the skin. Try a smaller rotation.")?;
            let vertices: Vec<u32> = (0..mesh.vertex_count() as u32).collect();
            mesh.update_after_move(&vertices);
            mesh.tighten_bounds();
            Ok(JobResult::CharacterPose { mesh, rig: next, source })
        });
    }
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
    let Some(rig) = &piece.rig else { return };
    let mut apply = None;
    ui.collapsing("Applied body rig", |ui| {
        ui.strong(&piece.name);
        if let Some(reason) = ed.pose_unavailable(piece, rig) {
            ui.label(reason);
            return;
        }
        ui.small("Pose the selected body with its sculpted detail.");
        let key = ui.make_persistent_id(("applied_body_angles", piece.id));
        let mut draft: PoseDraft = ui.data(|data| data.get_temp(key)).unwrap_or_else(|| PoseDraft {
            applied: rig.angles().to_vec(),
            angles: rig.angles().to_vec(),
            bone: rig.names().position(|name| name == "upperarm01.L").unwrap_or(0),
        });
        if draft.applied != rig.angles() {
            draft.applied = rig.angles().to_vec();
            draft.angles.clone_from(&draft.applied);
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
        ed.pose_character(angles);
    }
}
