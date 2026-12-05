//! Capture the applied pose on the armature and recall it through the pose worker.

use crate::editor::Editor;
use egui::{ComboBox, Ui};
use oxy_history::Step;
use oxy_mesh::rig::{MAX_POSE_NAME_BYTES, MAX_SAVED_POSES};

pub(crate) enum PoseLibraryEdit {
    Save(String),
    Rename(usize, String),
    Update(usize),
    Remove(usize),
}

impl Editor {
    pub(crate) fn edit_pose_library(&mut self, edit: PoseLibraryEdit) -> bool {
        if self.job.is_some() {
            return false;
        }
        let Some(piece) = self.pose_owner().filter(|piece| piece.is_armature()) else { return false };
        let id = piece.id;
        let mut next = piece.rig.as_ref().expect("scene armature").clone();
        let (label, status, result) = match edit {
            PoseLibraryEdit::Save(name) => ("Save pose", "Pose saved", next.save_pose(&name).map(|()| true)),
            PoseLibraryEdit::Rename(index, name) => {
                ("Rename saved pose", "Saved pose renamed", next.rename_saved_pose(index, &name))
            }
            PoseLibraryEdit::Update(index) => {
                ("Update saved pose", "Saved pose updated", Ok(next.update_saved_pose(index)))
            }
            PoseLibraryEdit::Remove(index) => {
                ("Remove saved pose", "Saved pose removed", Ok(next.remove_saved_pose(index)))
            }
        };
        match result {
            Ok(true) => {
                let previous = self.scene.get_mut(id).expect("scene armature").rig.replace(next);
                self.history.record(label, Step::Rig { piece: id, previous });
                self.status = status.into();
                true
            }
            Ok(false) => false,
            Err(reason) => {
                self.status = reason.into();
                false
            }
        }
    }

    pub(crate) fn apply_saved_pose(&mut self, index: usize) {
        if self.job.is_some() {
            return;
        }
        let saved = self
            .pose_owner()
            .filter(|piece| piece.is_armature())
            .and_then(|piece| piece.rig.as_ref()?.saved_poses().get(index))
            .map(|pose| pose.angles.to_vec());
        if let Some(angles) = saved {
            self.pose_rig(angles);
        }
    }
}

#[derive(Clone, Default)]
struct LibraryUi {
    query: String,
    selected: Option<String>,
    name: Option<NameEdit>,
}

#[derive(Clone)]
struct NameEdit {
    original: Option<String>,
    text: String,
    focus: bool,
}

pub(super) fn controls(ui: &mut Ui, ed: &mut Editor, busy: bool, unavailable: Option<&str>) {
    let Some(piece) = ed.pose_owner().filter(|piece| piece.is_armature()) else { return };
    let rig = piece.rig.as_ref().expect("scene armature");
    let poses = rig.saved_poses();
    let key = ui.make_persistent_id(("saved_poses", ed.id, piece.id));
    let mut state = ui.data(|data| data.get_temp::<LibraryUi>(key)).unwrap_or_default();
    let mut edit = None;
    let mut apply = None;
    egui::CollapsingHeader::new("Pose library").show(ui, |ui| {
        ui.add_enabled_ui(!(busy || ed.job.is_some()), |ui| {
            let save = ui
                .add_enabled(poses.len() < MAX_SAVED_POSES, egui::Button::new("Save pose…"))
                .on_hover_text("Save the currently applied joint angles");
            if save.clicked() {
                state.name = Some(NameEdit { original: None, text: String::new(), focus: true });
            }
            if !poses.is_empty() {
                ui.add(egui::TextEdit::singleline(&mut state.query).hint_text("Find a saved pose"));
                let query = state.query.trim().to_lowercase();
                let matches: Vec<_> = poses
                    .iter()
                    .enumerate()
                    .filter(|(_, pose)| query.is_empty() || pose.name.to_lowercase().contains(&query))
                    .collect();
                if let Some((first, _)) = matches.first() {
                    let mut index = matches
                        .iter()
                        .find_map(|(i, pose)| (state.selected.as_deref() == Some(pose.name.as_str())).then_some(*i))
                        .unwrap_or(*first);
                    ComboBox::from_id_salt("saved_pose").selected_text(&poses[index].name).truncate().show_ui(
                        ui,
                        |ui| {
                            for (i, pose) in matches {
                                ui.selectable_value(&mut index, i, &pose.name);
                            }
                        },
                    );
                    let pose = &poses[index];
                    state.selected = Some(pose.name.clone());
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                unavailable.is_none() && pose.angles.as_ref() != rig.angles(),
                                egui::Button::new("Apply saved pose"),
                            )
                            .on_disabled_hover_text(unavailable.unwrap_or("This pose is already applied"))
                            .clicked()
                        {
                            apply = Some(index);
                        }
                        if ui.button("Rename…").clicked() {
                            state.name = Some(NameEdit {
                                original: Some(pose.name.clone()),
                                text: pose.name.clone(),
                                focus: true,
                            });
                        }
                        if ui
                            .add_enabled(pose.angles.as_ref() != rig.angles(), egui::Button::new("Update from current"))
                            .on_hover_text("Replace this preset with the currently applied joint angles")
                            .clicked()
                        {
                            edit = Some(PoseLibraryEdit::Update(index));
                        }
                        if ui.button("Remove").on_hover_text("Remove this saved pose").clicked() {
                            edit = Some(PoseLibraryEdit::Remove(index));
                        }
                    });
                } else {
                    ui.small("No matching poses");
                }
            }
            if let Some(name) = &mut state.name {
                let mut close = false;
                ui.horizontal_wrapped(|ui| {
                    let field =
                        ui.add(egui::TextEdit::singleline(&mut name.text).hint_text("Pose name").desired_width(150.0));
                    if name.focus {
                        field.request_focus();
                        name.focus = false;
                    }
                    let target = name.original.as_ref().map(|original| poses.iter().position(|p| p.name == *original));
                    let trimmed = name.text.trim();
                    let duplicate = poses
                        .iter()
                        .any(|p| name.original.as_ref() != Some(&p.name) && p.name.eq_ignore_ascii_case(trimmed));
                    let valid = !trimmed.is_empty()
                        && trimmed.len() <= MAX_POSE_NAME_BYTES
                        && !duplicate
                        && !trimmed.chars().any(char::is_control)
                        && target != Some(None);
                    let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let label = if target.is_some() { "Rename pose" } else { "Save pose" };
                    if ui.add_enabled(valid, egui::Button::new(label)).clicked() || (valid && enter) {
                        edit = Some(match target.flatten() {
                            Some(index) => PoseLibraryEdit::Rename(index, trimmed.to_owned()),
                            None => PoseLibraryEdit::Save(trimmed.to_owned()),
                        });
                        close = true;
                    }
                    close |= ui.button("Cancel").clicked()
                        || (field.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape)));
                    if duplicate {
                        ui.small("That pose name is in use");
                    } else if trimmed.len() > MAX_POSE_NAME_BYTES {
                        ui.small("This pose name is too long");
                    }
                });
                if close {
                    state.name = None;
                }
            }
        });
    });
    if let Some(edit) = edit {
        let selection = match &edit {
            PoseLibraryEdit::Save(name) | PoseLibraryEdit::Rename(_, name) => Some(name.clone()),
            _ => None,
        };
        if ed.edit_pose_library(edit) && selection.is_some() {
            state.selected = selection;
            state.query.clear();
        }
    } else if let Some(index) = apply {
        ed.apply_saved_pose(index);
    }
    ui.data_mut(|data| data.insert_temp(key, state));
}
