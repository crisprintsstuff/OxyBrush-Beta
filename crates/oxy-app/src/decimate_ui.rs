//! Non-destructive preview of the existing quadric decimator.
use crate::document::Document;
use crate::editor::{Editor, JobResult};
use egui::{Button, DragValue};
use oxy_doc::Piece;
use oxy_mesh::Mesh;
use std::sync::atomic::{AtomicU64, Ordering};

const MIN_TARGET: usize = 4;
const PREVIEW_JOB: &str = "Decimation preview";
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    piece: u64,
    topology: u64,
    edits: u64,
    faces: u64,
    uvs: u64,
    seams: u64,
}

impl Source {
    fn capture(piece: &Piece) -> Self {
        let mesh = &piece.mesh;
        Self {
            piece: piece.id,
            topology: mesh.topology_version(),
            edits: mesh.edit_version(),
            faces: mesh.face_version(),
            uvs: mesh.uv_version(),
            seams: mesh.uv_seam_version(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetMode {
    Triangles,
    Reduction,
}

pub(crate) struct Draft {
    id: u64,
    source: Source,
    original: usize,
    target: usize,
    mode: TargetMode,
    reduced: bool,
    result: Option<Preview>,
}

pub struct Preview {
    draft: u64,
    source: Source,
    target: usize,
    mesh: Mesh,
}

impl Draft {
    fn new(piece: &Piece, keep_percent: f32) -> Self {
        let original = piece.mesh.triangle_count();
        let target = (original as f64 * f64::from(keep_percent) / 100.0).round() as usize;
        Self {
            id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            source: Source::capture(piece),
            original,
            target: target.clamp(MIN_TARGET, original - 1),
            mode: TargetMode::Reduction,
            reduced: true,
            result: None,
        }
    }

    fn current(&self, piece: &Piece) -> bool {
        self.source == Source::capture(piece)
    }

    fn result(&self) -> Option<&Preview> {
        self.result.as_ref().filter(|preview| preview.target == self.target && preview.source == self.source)
    }

    fn reduction(&self, triangles: usize) -> f64 {
        100.0 * (1.0 - triangles as f64 / self.original as f64)
    }

    fn set_reduction(&mut self, percent: f64) {
        let target = (self.original as f64 * (1.0 - percent / 100.0)).round() as usize;
        self.target = target.clamp(MIN_TARGET, self.original - 1);
    }
}

pub(crate) fn open(ed: &mut Editor) {
    if !ed.need_piece() || ed.job_blocks_active() {
        return;
    }
    ed.pointer_up();
    let piece = ed.scene.active();
    if piece.mesh.triangle_count() <= MIN_TARGET {
        ed.status = "Select a piece with more than four triangles to decimate".into();
        return;
    }
    ed.decimate_draft = Some(Draft::new(piece, ed.decimate_percent));
}

fn calculate(ed: &mut Editor) {
    ed.pointer_up();
    let (Some(draft), Some(piece)) = (ed.decimate_draft.as_ref(), ed.scene.try_active()) else { return };
    if !draft.current(piece) {
        ed.status = "The source changed. Refresh the source before making a preview.".into();
        return;
    }
    let (session, source, target) = (draft.id, draft.source, draft.target);
    let mesh = piece.mesh.clone();
    ed.start_job(PREVIEW_JOB.into(), Vec::new(), move || {
        let mesh = oxy_topo::decimate(&mesh, target);
        Ok(JobResult::DecimationPreview(Box::new(Preview { draft: session, source, target, mesh })))
    });
}

pub(crate) fn finish(doc: &mut Document, preview: Preview) -> String {
    let Some(draft) = &mut doc.decimate_draft else { return "Decimation preview discarded".into() };
    if draft.id != preview.draft
        || draft.target != preview.target
        || doc.scene.get(preview.source.piece).is_none_or(|piece| Source::capture(piece) != preview.source)
    {
        return "Decimation preview discarded because the source or target changed".into();
    }
    let count = preview.mesh.triangle_count();
    draft.reduced = true;
    draft.result = Some(preview);
    format!("Decimation preview ready ({count} triangles)")
}

pub(crate) fn preview_piece(doc: &Document) -> Option<u64> {
    let draft = doc.decimate_draft.as_ref()?;
    let piece = doc.scene.try_active()?;
    (piece.visible && draft.reduced && draft.current(piece) && draft.result().is_some()).then_some(piece.id)
}

pub(crate) fn preview_mesh(doc: &mut Document) -> Option<&mut Mesh> {
    preview_piece(doc)?;
    let preview = doc.decimate_draft.as_mut()?.result.as_mut()?;
    Some(&mut preview.mesh)
}

fn apply(ed: &mut Editor) {
    if ed.job_blocks_active() {
        return;
    }
    ed.pointer_up();
    let (Some(draft), Some(piece)) = (ed.decimate_draft.as_ref(), ed.scene.try_active()) else { return };
    if !draft.current(piece) || draft.result().is_none_or(|preview| preview.mesh.triangle_count() >= draft.original) {
        return;
    }
    let draft = ed.decimate_draft.take().unwrap();
    let preview = draft.result.unwrap();
    let actual = preview.mesh.triangle_count();
    ed.decimate_percent = (100.0 * draft.target as f64 / draft.original as f64) as f32;
    ed.replace_active_mesh("Decimate", preview.mesh);
    ed.status = format!("Decimated {} → {actual} triangles", draft.original);
}

fn count_text(count: usize) -> String {
    let digits = count.to_string();
    let mut count = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            count.push(',');
        }
        count.push(ch);
    }
    count
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let Some(draft) = ed.decimate_draft.as_ref() else { return };
    let blocked = ed.job_blocks_active();
    let calculating = ed.job.as_ref().is_some_and(|job| job.label == PREVIEW_JOB);
    let piece = ed.scene.try_active();
    let current = piece.is_some_and(|piece| draft.current(piece));
    let levels = piece.is_some_and(|piece| piece.multires.is_some());
    let uvs = piece.is_some_and(|piece| !piece.mesh.uvs().is_empty() || !piece.mesh.uv_seams().is_empty());
    let mut open_window = true;
    let mut requested = false;
    let mut accepted = false;
    let mut cancelled = false;
    let mut refresh = false;
    egui::Window::new("Decimate").open(&mut open_window).resizable(false).show(ctx, |ui| {
        let draft = ed.decimate_draft.as_mut().unwrap();
        if !current {
            ui.label("Reselect the original piece, or refresh from the active mesh.");
            refresh = ui.add_enabled(!blocked, Button::new("Use active mesh")).clicked();
        }
        ui.label(format!("Original: {} triangles", count_text(draft.original)));
        ui.add_enabled_ui(current && !blocked, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut draft.mode, TargetMode::Reduction, "Reduction");
                ui.selectable_value(&mut draft.mode, TargetMode::Triangles, "Target triangles");
            });
            ui.horizontal(|ui| match draft.mode {
                TargetMode::Reduction => {
                    let mut percent = draft.reduction(draft.target);
                    ui.label("Remove");
                    if ui
                        .add(DragValue::new(&mut percent).range(0.0..=100.0).speed(0.25).fixed_decimals(2).suffix("%"))
                        .changed()
                    {
                        draft.set_reduction(percent);
                    }
                    ui.label(format!("Target: {}", count_text(draft.target)));
                }
                TargetMode::Triangles => {
                    ui.label("Target");
                    ui.add(DragValue::new(&mut draft.target).range(MIN_TARGET..=draft.original - 1));
                }
            });
            if draft.result().is_some() {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut draft.reduced, false, "Original");
                    ui.selectable_value(&mut draft.reduced, true, "Reduced");
                });
            }
        });
        let result = draft.result().map(|preview| preview.mesh.triangle_count());
        if calculating {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Calculating preview…");
            });
        }
        if let Some(actual) = result {
            ui.label(format!("Reduced: {} triangles · {:.2}% removed", count_text(actual), draft.reduction(actual)));
            if actual > draft.target {
                ui.label("Mesh constraints limit further reduction.");
            }
        }
        if current && (levels || uvs) {
            let removed = match (levels, uvs) {
                (true, true) => "subdivision levels and UVs",
                (true, false) => "subdivision levels",
                (false, true) => "UVs",
                _ => unreachable!(),
            };
            ui.label(format!("Apply removes {removed}. Undo restores them."));
        }
        ui.horizontal(|ui| {
            requested = ui.add_enabled(current && !blocked && result.is_none(), Button::new("Preview")).clicked();
            accepted = ui
                .add_enabled(current && !blocked && result.is_some_and(|n| n < draft.original), Button::new("Apply"))
                .clicked();
            cancelled = ui.button("Cancel").clicked();
        });
    });
    if cancelled
        || !open_window
        || (!ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)))
    {
        ed.decimate_draft = None;
    } else if refresh {
        open(ed);
    } else if requested {
        calculate(ed);
    } else if accepted {
        apply(ed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn editor() -> Editor {
        let mut ed = Editor::default();
        ed.scene = oxy_doc::Scene::new(Piece::new("Sphere", oxy_mesh::primitives::icosphere(2, 1.0)));
        ed
    }

    fn wait(ed: &mut Editor) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while ed.job.is_some() && Instant::now() < deadline {
            ed.poll_job();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(ed.job.is_none(), "worker did not complete");
    }

    #[test]
    fn preview_compare_and_apply_use_the_same_mesh() {
        let mut ed = editor();
        ed.add_level();
        wait(&mut ed);
        let mesh = &mut ed.scene.active_mut().mesh;
        assert!(mesh.swap_uvs(&mut vec![[glam::Vec2::ZERO, glam::Vec2::X, glam::Vec2::Y]; mesh.triangle_count()]));
        let levels = ed.multires_level();
        assert!(levels.is_some());
        let original = ed.scene.active().mesh.to_data();
        let triangles = original.triangles.len();
        let history = ed.history.undo_labels().count();
        open(&mut ed);
        let draft = ed.decimate_draft.as_mut().unwrap();
        draft.set_reduction(65.0);
        assert_eq!(draft.target, (triangles as f64 * 0.35).round() as usize);
        calculate(&mut ed);
        wait(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.history.undo_labels().count(), history);
        assert_eq!(ed.preview_in_place(), Some(ed.scene.active().id));
        let reduced = ed.preview_mesh_mut().unwrap().to_data();
        assert!(reduced.triangles.len() < triangles / 2);
        ed.decimate_draft.as_mut().unwrap().reduced = false;
        assert!(ed.preview_in_place().is_none());
        assert!(ed.preview_mesh_mut().is_none());
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), reduced);
        assert_eq!(ed.history.undo_labels().count(), history + 1);
        assert!(ed.multires_level().is_none());
        assert!(ed.scene.active().mesh.uvs().is_empty());
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.multires_level(), levels);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), reduced);
    }

    #[test]
    fn source_changes_and_cancelled_workers_cannot_install_a_result() {
        let mut ed = editor();
        let original = ed.scene.active().mesh.to_data();
        let history = ed.history.undo_labels().count();
        open(&mut ed);
        calculate(&mut ed);
        ed.decimate_draft = None;
        wait(&mut ed);
        assert!(ed.preview_in_place().is_none());
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        open(&mut ed);
        calculate(&mut ed);
        wait(&mut ed);
        let count = ed.scene.active().mesh.triangle_count();
        let mask_before = ed.scene.active().mesh.mask[0];
        let vertex = ed.scene.active().mesh.positions[0];
        let mut positions = ed.scene.active().mesh.positions.clone();
        positions[0] += glam::Vec3::Y * 0.1;
        ed.scene.active_mut().mesh.replace_positions(positions);
        assert!(ed.preview_in_place().is_none());
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.triangle_count(), count);
        assert_ne!(ed.scene.active().mesh.positions[0], vertex);
        assert_eq!(ed.scene.active().mesh.mask[0], mask_before);
        assert_eq!(ed.history.undo_labels().count(), history);
    }
}
