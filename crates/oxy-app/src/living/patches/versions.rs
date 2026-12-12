//! Named checkpoint snapshots. Forking opens a separate project with the
//! original piece, checkpoint correspondence, and editable stroke prefix.
use super::*;
use crate::editor::JobResult;
use oxy_doc::format;
use oxy_doc::sculpt_patch::{MAX_VERSION_BYTES, MAX_VERSIONS, NamedVersion};

pub(crate) struct CheckpointCapture {
    piece: u64,
    revision: u64,
    checkpoint: Checkpoint,
}

pub(crate) struct CheckpointFork {
    piece: u64,
    revision: u64,
    name: String,
    project: oxy_doc::SceneData,
}

impl Editor {
    pub(crate) fn create_named_checkpoint(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 256 {
            return Err("Enter a checkpoint name of up to 256 bytes".into());
        }
        let piece = self.patch_piece()?;
        let parent = piece.sculpt_checkpoint.as_ref().map_or([0; 32], |c| c.id);
        if piece.sculpt_checkpoint.as_ref().is_some_and(|c| c.versions.iter().any(|v| v.name == name)) {
            return Err("A sculpt checkpoint already uses that name".into());
        }
        let mut checkpoint = self.capture_checkpoint(piece)?;
        if checkpoint.versions.len() >= MAX_VERSIONS {
            return Err("This piece has reached the limit of 64 named checkpoints".into());
        }
        let mut snapshot = piece.to_data();
        let mut baseline = checkpoint.clone();
        baseline.versions.clear();
        snapshot.sculpt_checkpoint = Some(Arc::new(baseline));
        snapshot.strokes = self.living.saved(piece);
        let project = oxy_doc::SceneData {
            pieces: vec![snapshot],
            alphas: Editor::doc_saved_alphas(self.active_doc()),
            ..Default::default()
        };
        let piece = piece.id;
        let revision = self.history.revision();
        let name = name.to_string();
        self.start_job("Capture sculpt checkpoint".into(), Vec::new(), move || {
            let project = format::encode(&project);
            let version = NamedVersion {
                id: checkpoint.id,
                parent,
                name,
                topology: checkpoint.topology,
                prefix: checkpoint.prefix,
                prefix_len: checkpoint.prefix_len,
                project: project.into(),
            };
            let bytes = 4 + checkpoint.versions.iter().map(NamedVersion::bytes).sum::<usize>() + version.bytes();
            if bytes > MAX_VERSION_BYTES {
                return Err("Named checkpoints for one piece can hold up to 128 MiB".into());
            }
            checkpoint.versions.push(version);
            Ok(JobResult::NamedCheckpoint(Box::new(CheckpointCapture { piece, revision, checkpoint })))
        });
        Ok(())
    }

    pub(crate) fn finish_named_checkpoint(&mut self, capture: CheckpointCapture) -> Result<String, String> {
        if self.history.revision() != capture.revision || self.scene.try_active().is_none_or(|p| p.id != capture.piece)
        {
            return Err("The piece changed before its checkpoint was captured".into());
        }
        let name = capture.checkpoint.versions.last().expect("captured version").name.clone();
        self.install_sculpt_checkpoint(capture.checkpoint);
        self.patches.checkpoint_name.clear();
        Ok(format!("Created sculpt checkpoint {name}"))
    }

    pub(crate) fn fork_named_checkpoint(&mut self, id: [u8; 32]) -> Result<(), String> {
        let piece = self.patch_piece()?;
        let checkpoint = piece.sculpt_checkpoint.as_ref().ok_or("This piece has no checkpoint")?;
        let version = checkpoint.versions.iter().find(|v| v.id == id).ok_or("No named checkpoint with that ID")?;
        let project = version.project.clone();
        let name = version.name.clone();
        let piece = piece.id;
        let revision = self.history.revision();
        let ancestry = lineage(checkpoint, id).into_iter().cloned().collect();
        self.start_job("Fork sculpt checkpoint".into(), Vec::new(), move || {
            let mut project =
                format::decode_with_budget(&project, (2 * MAX_VERSION_BYTES) as u64).map_err(|err| err.to_string())?;
            let [piece_data] = project.pieces.as_mut_slice() else {
                return Err("The checkpoint does not contain a single sculpt piece".into());
            };
            let checkpoint = piece_data
                .sculpt_checkpoint
                .as_mut()
                .filter(|c| c.id == id && c.valid())
                .ok_or("The saved piece does not match the named checkpoint")?;
            Arc::make_mut(checkpoint).versions = ancestry;
            Ok(JobResult::CheckpointFork(Box::new(CheckpointFork { piece, revision, name, project })))
        });
        Ok(())
    }

    pub(crate) fn finish_checkpoint_fork(&mut self, fork: CheckpointFork) -> Result<String, String> {
        if self.history.revision() != fork.revision || self.scene.try_active().is_none_or(|p| p.id != fork.piece) {
            return Err("The active piece changed before the checkpoint could open".into());
        }
        let mut project = fork.project;
        let alphas = std::mem::take(&mut project.alphas);
        let scene = oxy_doc::Scene::from_data(project).ok_or("The checkpoint could not be opened")?;
        let (enabled, save) = (self.living.enabled, self.living.save);
        self.add_tab("empty");
        (self.living.enabled, self.living.save) = (enabled, save);
        self.adopt_alphas(alphas);
        self.replace_document(scene, None);
        self.pieces_unsaved = true;
        self.patches.open = true;
        Ok(format!("Forked {} into a new project. Save it to share this copy.", fork.name))
    }
}

pub(super) fn lineage(checkpoint: &Checkpoint, id: [u8; 32]) -> Vec<&NamedVersion> {
    let mut ancestry = Vec::new();
    let mut current = id;
    for entry in checkpoint.versions.iter().rev() {
        if entry.id == current {
            ancestry.push(entry);
            current = entry.parent;
        }
    }
    ancestry.reverse();
    ancestry
}

pub(super) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    ui.collapsing("Named checkpoints", |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut ed.patches.checkpoint_name).char_limit(60).hint_text("Checkpoint name"),
            );
            if ui.button("Capture").clicked() {
                let name = ed.patches.checkpoint_name.clone();
                if let Err(err) = ed.create_named_checkpoint(&name) {
                    ed.status = err;
                }
            }
        });
        let Some(checkpoint) = ed.scene.try_active().and_then(|p| p.sculpt_checkpoint.clone()) else { return };
        let mut fork = None;
        egui::ScrollArea::vertical().id_salt("named_checkpoints").max_height(156.0).show(ui, |ui| {
            for version in checkpoint.versions.iter().rev() {
                ui.horizontal(|ui| {
                    ui.label(&version.name);
                    if version.id == checkpoint.id {
                        ui.small("Active checkpoint");
                    }
                    if ui.small_button("Fork piece here").clicked() {
                        fork = Some(version.id);
                    }
                });
                if let Some(parent) = checkpoint.versions.iter().find(|v| v.id == version.parent) {
                    ui.small(format!("From {}", parent.name));
                }
            }
        });
        if let Some(id) = fork
            && let Err(err) = ed.fork_named_checkpoint(id)
        {
            ed.status = err;
        }
    });
}
