//! Preview an extruded SVG before inserting it into the owning project.
use crate::editor::Editor;
use egui::{Button, DragValue};
use glam::{EulerRot, Quat, Vec3};
use oxy_doc::Piece;
use oxy_mesh::Mesh;
use std::path::Path;

#[derive(Debug)]
pub(crate) struct Draft {
    name: String,
    original: Vec<Vec3>,
    pub(crate) mesh: Mesh,
    size: f32,
    depth: f32,
    center: Vec3,
    offset: Vec3,
    rotation: Vec3,
}

impl Draft {
    pub(crate) fn read(path: &Path) -> Result<Box<Self>, String> {
        let mesh = oxy_io::svg::read(path).map_err(|e| format!("Could not import SVG: {e}"))?;
        let name = path.file_stem().map_or_else(|| "SVG".into(), |s| s.to_string_lossy().into_owned());
        Ok(Box::new(Self::new(name, mesh)))
    }

    fn new(name: String, mesh: Mesh) -> Self {
        Self {
            name,
            original: mesh.positions.clone(),
            mesh,
            size: 2.0,
            depth: 0.15,
            center: Vec3::ZERO,
            offset: Vec3::ZERO,
            rotation: Vec3::ZERO,
        }
    }

    fn rebuild(&mut self) {
        let [x, y, z] = self.rotation.to_array().map(f32::to_radians);
        let rotation = Quat::from_euler(EulerRot::XYZ, x, y, z);
        let scale = Vec3::new(self.size, self.size, self.depth);
        let center = self.center + self.offset;
        let positions = self.original.iter().map(|&p| center + rotation * (p * scale)).collect();
        self.mesh.replace_positions(positions);
    }
}

pub(crate) fn imported(ed: &mut Editor, doc_id: u64, result: Result<Box<Draft>, String>) {
    let active = ed.id == doc_id;
    let Some(document) = ed.documents.iter_mut().find(|doc| doc.id == doc_id) else { return };
    match result {
        Ok(mut draft) => {
            let bounds = document.scene.bounds();
            if !bounds.is_empty() {
                draft.center = Vec3::new(bounds.center().x, bounds.center().y, bounds.max.z + draft.depth * 0.5 + 0.1);
            }
            draft.rebuild();
            document.svg_draft = Some(draft);
            if active {
                ed.status = "Adjust the SVG preview, then apply it as a new piece".into();
            }
        }
        Err(error) if active => ed.status = error,
        Err(_) => {}
    }
}

fn apply(ed: &mut Editor) {
    if ed.job_blocks_active() {
        return;
    }
    let Some(draft) = ed.svg_draft.take() else { return };
    let name = ed.scene.unique_name(&draft.name);
    ed.add_piece(Piece::new(name.clone(), draft.mesh), "Extrude SVG");
    ed.status = format!("Added {name}");
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if ed.svg_draft.is_none() {
        return;
    }
    let can_apply = !ed.job_blocks_active();
    let mut open = true;
    let mut accepted = false;
    let mut cancelled = false;
    egui::Window::new("Extrude SVG").open(&mut open).resizable(false).show(ctx, |ui| {
        let draft = ed.svg_draft.as_mut().unwrap();
        ui.label(&draft.name);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Size");
            changed |= ui.add(DragValue::new(&mut draft.size).range(0.05..=100.0).speed(0.02)).changed();
            ui.label("Depth");
            changed |= ui.add(DragValue::new(&mut draft.depth).range(0.005..=100.0).speed(0.01)).changed();
        });
        for (label, values, range, speed) in [
            ("Offset", &mut draft.offset, -1000.0..=1000.0, 0.02),
            ("Rotation", &mut draft.rotation, -360.0..=360.0, 0.5),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                for (axis, name) in ["X ", "Y ", "Z "].into_iter().enumerate() {
                    changed |= ui
                        .add(DragValue::new(&mut values[axis]).range(range.clone()).speed(speed).prefix(name))
                        .changed();
                }
            });
        }
        if changed {
            draft.rebuild();
            ctx.request_repaint();
        }
        ui.horizontal(|ui| {
            accepted = ui.add_enabled(can_apply, Button::new("Apply")).clicked();
            cancelled = ui.button("Cancel").clicked();
        });
    });
    if accepted {
        apply(ed);
    } else if cancelled
        || !open
        || (!ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
    {
        cancel(ed);
        ctx.request_repaint();
    }
}

fn cancel(ed: &mut Editor) {
    ed.svg_draft = None;
    ed.status = "SVG draft discarded".into();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_draft() -> Box<Draft> {
        let mesh = oxy_io::svg::parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="8"/></svg>"#,
        )
        .unwrap();
        Box::new(Draft::new("Vector plaque".into(), mesh))
    }

    #[test]
    fn svg_preview_applies_the_exact_mesh_in_one_undo_step() {
        let mut ed = Editor::default();
        let pieces = ed.scene.pieces.len();
        let history = ed.history.undo_labels().count();
        let document = ed.id;
        imported(&mut ed, document, Ok(ready_draft()));
        let draft = ed.svg_draft.as_mut().unwrap();
        draft.size = 1.25;
        draft.depth = 0.4;
        draft.rotation.z = 30.0;
        draft.rebuild();
        let preview = ed.preview_mesh_mut().unwrap().to_data();
        assert_eq!(ed.scene.pieces.len(), pieces);
        assert_eq!(ed.history.undo_labels().count(), history);

        apply(&mut ed);
        assert_eq!(ed.scene.pieces.len(), pieces + 1);
        assert_eq!(ed.history.undo_labels().count(), history + 1);
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
        assert!(ed.svg_draft.is_none());
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), pieces);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
    }

    #[test]
    fn svg_cancel_and_project_round_trip() {
        let mut ed = Editor::default();
        let count = ed.scene.pieces.len();
        let history = ed.history.undo_labels().count();
        let doc = ed.id;
        imported(&mut ed, doc, Ok(ready_draft()));
        cancel(&mut ed);
        assert!(ed.svg_draft.is_none());
        assert_eq!(ed.scene.pieces.len(), count);
        assert_eq!(ed.history.undo_labels().count(), history);

        imported(&mut ed, doc, Ok(ready_draft()));
        apply(&mut ed);
        let path = std::env::temp_dir().join(format!("oxybrush-svg-round-trip-{}.oxb", std::process::id()));
        assert!(ed.save(&path));
        let saved = oxy_doc::format::load(&path);
        std::fs::remove_file(path).unwrap();
        let saved = saved.unwrap();
        assert_eq!(saved.pieces.len(), count + 1);
        let piece = &saved.pieces[saved.active];
        assert_eq!(piece.name, "Vector plaque");
        assert_eq!(piece.mesh, ed.scene.active().mesh.to_data());
    }

    #[test]
    fn svg_import_resolves_to_the_owning_tab_and_errors_preserve_the_draft() {
        let mut ed = Editor::default();
        ed.add_primitive("cube");
        let original = ed.id;
        ed.new_tab("empty");
        let other = ed.id;
        assert_ne!(original, other);
        imported(&mut ed, original, Ok(ready_draft()));
        assert!(ed.svg_draft.is_none());
        assert!(ed.documents.iter().find(|doc| doc.id == original).unwrap().svg_draft.is_some());

        imported(&mut ed, other, Ok(ready_draft()));
        let preview = ed.svg_draft.as_ref().unwrap().mesh.positions.clone();
        imported(&mut ed, other, Err("Invalid SVG".into()));
        assert_eq!(ed.status, "Invalid SVG");
        assert_eq!(ed.svg_draft.as_ref().unwrap().mesh.positions, preview);
    }
}
