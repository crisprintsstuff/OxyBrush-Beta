//! Per-project SDF modeling draft and its background mesh preview.

use crate::document::Document;
use crate::editor::{Editor, JobResult};
use egui::{Button, DragValue, Rect, Stroke, Ui, pos2, vec2};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_doc::sdf::SdfModel;
use oxy_history::Step;
use oxy_mesh::Mesh;
use oxy_topo::sdf_model::{self, Operation, Primitive, Shape};
use std::sync::atomic::{AtomicU64, Ordering};

const PREVIEW_JOB: &str = "SDF preview";
static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Draft {
    id: u64,
    target: Option<(u64, u64)>,
    copy: bool,
    shapes: Vec<Primitive>,
    anchor: Vec3,
    selected: usize,
    resolution: u32,
    revision: u64,
    requested: Option<u64>,
    completed: Option<u64>,
    pub(crate) mesh: Option<Mesh>,
    error: Option<&'static str>,
}

pub struct Preview {
    draft: u64,
    revision: u64,
    result: Result<Option<Mesh>, &'static str>,
}

impl Draft {
    fn new(sphere: Primitive) -> Self {
        Self {
            id: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
            target: None,
            copy: false,
            shapes: vec![sphere],
            anchor: sphere.center,
            selected: 0,
            resolution: 64,
            revision: 0,
            requested: None,
            completed: None,
            mesh: None,
            error: None,
        }
    }

    fn add(&mut self, shape: Shape) {
        let center =
            self.shapes.get(self.selected).map_or(self.anchor, |p| p.center + Vec3::X * (p.bounds().extent().x * 0.4));
        let center = center.clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
        self.selected = self.shapes.len();
        self.shapes.push(Primitive { shape, center, operation: Operation::Add });
    }

    fn ready(&self) -> bool {
        self.completed == Some(self.revision) && self.mesh.is_some()
    }

    pub(crate) fn preview_target(&self) -> Option<u64> {
        self.target.map(|(id, _)| id)
    }
}

pub(crate) fn open(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        return;
    }
    if !ed.scene.try_active().is_some_and(|piece| piece.sdf_model.is_some()) {
        open_new(ed);
        return;
    }
    ed.pointer_up();
    ed.show_welcome = false;
    let piece = ed.scene.active();
    let model = piece.sdf_model.as_ref().expect("checked above");
    let Some(first) = model.primitives.first().copied() else {
        open_new(ed);
        return;
    };
    let mut draft = Draft::new(first);
    draft.shapes.clone_from(&model.primitives);
    draft.resolution = model.resolution;
    let bounds = piece.mesh.bounds();
    if can_update(ed, piece) {
        draft.target = Some((piece.id, piece.mesh.topology_version()));
        draft.requested = Some(0);
        draft.completed = Some(0);
        draft.mesh = Some(piece.mesh.clone());
    } else {
        draft.copy = true;
    }
    ed.orbit_pivot = None;
    ed.camera.frame(bounds.union(&draft.shapes[0].bounds()));
    ed.sdf_draft = Some(draft);
    schedule(ed);
}

pub(crate) fn open_new(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        return;
    }
    ed.pointer_up();
    ed.show_welcome = false;
    let mut sphere = Primitive { shape: Shape::Sphere { radius: 1.0 }, center: Vec3::ZERO, operation: Operation::Add };
    let bounds = ed.scene.bounds();
    if !bounds.is_empty() && bounds.min.is_finite() && bounds.max.is_finite() {
        let radius = (bounds.extent().max_element() * 0.35).clamp(0.25, 4.0);
        sphere.shape = Shape::Sphere { radius };
        let center = bounds.center().with_x(bounds.max.x + radius * 1.4);
        sphere.center = center.clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
    }
    ed.orbit_pivot = None;
    ed.camera.frame(sphere.bounds());
    ed.sdf_draft = Some(Draft::new(sphere));
    schedule(ed);
}

// Updating a recipe replaces topology. Keep sculpt and paint data, rigging,
// and other topology-bound edits safe by opening a copy in those cases.
fn can_update(ed: &Editor, piece: &Piece) -> bool {
    let mesh = &piece.mesh;
    piece.multires.is_none()
        && piece.rig.is_none()
        && piece.link.is_none()
        && piece.parent_joint.is_none()
        && piece.fur.is_none()
        && piece.cage.is_none()
        && piece.tubes.is_empty()
        && piece.curve.is_none()
        && piece.strokes.is_none()
        && piece.sculpt_checkpoint.is_none()
        && piece.instancers.is_empty()
        && piece.render_textures.is_empty()
        && piece.render_textures.base_color_layers.is_none()
        && !ed.living.strokes.iter().any(|s| s.piece == piece.id && s.listed())
        && !ed.scene.pieces.iter().any(|p| p.link.is_some_and(|link| link.source == piece.id))
        && !ed
            .scene
            .splat_reference
            .as_ref()
            .and_then(|scan| scan.binding.as_ref())
            .is_some_and(|b| b.target == piece.id)
        && !mesh.is_painted()
        && !mesh.has_uvs()
        && mesh.uv_seams().is_empty()
        && !mesh.any_hidden()
        && piece.sdf_model.as_ref().is_some_and(|model| model.matches(mesh))
        && mesh.mask.iter().all(|&m| m == 0.0)
        && mesh.groups().iter().all(|&group| group == 0)
}

fn schedule(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let Some(draft) = &mut ed.sdf_draft else { return };
    if draft.requested == Some(draft.revision) {
        return;
    }
    let (id, revision, resolution, shapes) = (draft.id, draft.revision, draft.resolution, draft.shapes.clone());
    draft.requested = Some(revision);
    ed.start_job(PREVIEW_JOB.into(), Vec::new(), move || {
        let result = sdf_model::mesh(&shapes, resolution);
        Ok(JobResult::SdfPreview(Box::new(Preview { draft: id, revision, result })))
    });
}

pub(crate) fn finish(doc: &mut Document, preview: Preview) -> String {
    let Some(draft) = doc.sdf_draft.as_mut().filter(|d| d.id == preview.draft && d.revision == preview.revision) else {
        return "SDF preview superseded".into();
    };
    draft.completed = Some(preview.revision);
    let (mesh, error) = match preview.result {
        Ok(mesh) => (mesh, None),
        Err(error) => (None, Some(error)),
    };
    draft.mesh = mesh;
    draft.error = error;
    match (&draft.mesh, error) {
        (Some(mesh), _) => format!("SDF preview ready ({} triangles)", mesh.triangle_count()),
        (None, Some(error)) => error.into(),
        (None, None) => "No surface. Add a shape or move a cutter.".into(),
    }
}

fn ready_count(ed: &mut Editor) -> Option<usize> {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return None;
    }
    let draft = ed.sdf_draft.as_ref().filter(|draft| draft.ready())?;
    let count = draft.mesh.as_ref()?.triangle_count();
    if ed.max_triangles > 0 && count > ed.max_triangles {
        ed.status = "The SDF mesh exceeds the triangle limit. Lower the preview resolution.".into();
        return None;
    }
    Some(count)
}

pub(crate) fn bake(ed: &mut Editor) {
    let Some(count) = ready_count(ed) else { return };
    let mesh = ed.sdf_draft.take().unwrap().mesh.unwrap();
    let name = ed.scene.unique_name("SDF mesh");
    ed.add_piece(Piece::new(name, mesh), "Bake SDF model");
    ed.status = format!("Baked one SDF mesh with {count} triangles");
}

pub(crate) fn save_model(ed: &mut Editor) {
    if ready_count(ed).is_none() {
        return;
    }
    ed.pointer_up();
    let draft = ed.sdf_draft.as_ref().unwrap();
    let target = draft.target;
    if let Some((id, topology)) = target {
        if draft.revision == 0 {
            return;
        }
        if !ed.scene.get(id).is_some_and(|p| p.mesh.topology_version() == topology && can_update(ed, p)) {
            let draft = ed.sdf_draft.as_mut().unwrap();
            draft.target = None;
            draft.copy = true;
            return;
        }
    }
    let draft = ed.sdf_draft.take().unwrap();
    let mesh = draft.mesh.unwrap();
    let model = Box::new(SdfModel::new(draft.shapes, draft.resolution, &mesh));
    if let Some((id, _)) = target {
        let piece = ed.scene.get_mut(id).expect("target checked above");
        let previous = piece.replace_mesh(mesh);
        let previous_model = piece.sdf_model.replace(model);
        ed.history.record_compound(
            "Update SDF model",
            vec![
                Step::Topology { piece: id, previous, previous_multires: None },
                Step::SdfModel { piece: id, previous: previous_model },
            ],
        );
        ed.status = "Updated SDF model".into();
    } else {
        let name = ed.scene.unique_name("SDF model");
        ed.add_piece(Piece { sdf_model: Some(model), ..Piece::new(name, mesh) }, "Save SDF model");
        ed.status = "Saved editable SDF model".into();
    }
}

fn xyz(ui: &mut Ui, label: &str, value: &mut Vec3, range: std::ops::RangeInclusive<f32>) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(value.as_mut()) {
            changed |= ui.add(DragValue::new(value).prefix(axis).speed(0.01).range(range.clone())).changed();
        }
    });
    changed
}

fn shape_controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_enabled_ui(draft.shapes.len() < sdf_model::MAX_SHAPES, |ui| {
            if ui.button("Add sphere").clicked() {
                draft.add(Shape::Sphere { radius: 0.65 });
                changed = true;
            }
            if ui.button("Add box").clicked() {
                draft.add(Shape::Box { size: Vec3::splat(1.2) });
                changed = true;
            }
        });
    });
    egui::ScrollArea::vertical().max_height(104.0).show(ui, |ui| {
        for (index, shape) in draft.shapes.iter().enumerate() {
            let operation = match shape.operation {
                Operation::Add => "Add",
                Operation::Subtract => "Subtract",
            };
            let name = match shape.shape {
                Shape::Sphere { .. } => "sphere",
                Shape::Box { .. } => "box",
            };
            ui.selectable_value(&mut draft.selected, index, format!("{}. {operation} {name}", index + 1));
        }
    });
    if let Some(p) = draft.shapes.get_mut(draft.selected) {
        ui.horizontal(|ui| {
            changed |= ui.selectable_value(&mut p.operation, Operation::Add, "Add").changed();
            changed |= ui.selectable_value(&mut p.operation, Operation::Subtract, "Subtract").changed();
        });
        changed |= xyz(ui, "Position", &mut p.center, -sdf_model::MAX_POSITION..=sdf_model::MAX_POSITION);
        let sizes = sdf_model::MIN_SIZE..=sdf_model::MAX_SIZE;
        match &mut p.shape {
            Shape::Sphere { radius } => {
                ui.horizontal(|ui| {
                    ui.label("Radius");
                    changed |= ui.add(DragValue::new(radius).speed(0.01).range(sizes)).changed();
                });
            }
            Shape::Box { size } => changed |= xyz(ui, "Size", size, sizes),
        }
    }
    if !draft.shapes.is_empty() {
        ui.horizontal(|ui| {
            let selected = draft.selected;
            if ui.add_enabled(selected > 0, Button::new("Move earlier")).clicked() {
                draft.shapes.swap(selected, selected - 1);
                draft.selected -= 1;
                changed = true;
            }
            if ui.add_enabled(selected + 1 < draft.shapes.len(), Button::new("Move later")).clicked() {
                draft.shapes.swap(selected, selected + 1);
                draft.selected += 1;
                changed = true;
            }
            if ui.button("Remove shape").clicked() {
                draft.shapes.remove(draft.selected);
                draft.selected = draft.selected.min(draft.shapes.len().saturating_sub(1));
                changed = true;
            }
        });
    }
    changed
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let busy = ed.documents.iter().any(|doc| doc.job.is_some());
    let Some(draft) = &mut ed.sdf_draft else { return };
    let mut open_window = true;
    let mut frame = false;
    let mut save = false;
    let mut bake_mesh = false;
    let mut cancel = false;
    egui::Window::new("SDF modeling")
        .default_pos(ctx.content_rect().min + vec2(16.0, 116.0))
        .open(&mut open_window)
        .default_width(330.0)
        .show(ctx, |ui| {
            let mut changed = shape_controls(ui, draft);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Cells along longest side");
                changed |= ui
                    .add(
                        DragValue::new(&mut draft.resolution)
                            .range(sdf_model::MIN_RESOLUTION..=sdf_model::MAX_RESOLUTION),
                    )
                    .changed();
            });
            if changed {
                draft.revision += 1;
                draft.error = None;
            }
            if draft.completed != Some(draft.revision) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Building preview…");
                });
            } else if let Some(error) = draft.error {
                ui.label(error);
            } else if let Some(mesh) = &draft.mesh {
                ui.label(format!("{} triangles", mesh.triangle_count()));
            } else {
                ui.label("No surface. Add a shape or move a cutter.");
            }
            if draft.copy {
                ui.label("The original has surface edits or is unavailable. Save this as a new model.");
            }
            ui.horizontal(|ui| {
                frame = ui
                    .add_enabled(draft.mesh.is_some() || !draft.shapes.is_empty(), Button::new("Frame preview"))
                    .clicked();
                let label = if draft.target.is_some() { "Update model" } else { "Save model" };
                save = ui
                    .add_enabled(
                        !busy && draft.ready() && (draft.target.is_none() || draft.revision > 0),
                        Button::new(label).fill(ui.visuals().selection.bg_fill),
                    )
                    .clicked();
                bake_mesh = ui.add_enabled(!busy && draft.ready(), Button::new("Bake mesh")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if frame {
        let preview = draft.mesh.as_ref().map_or(oxy_mesh::Aabb::EMPTY, Mesh::bounds);
        let bounds = draft.shapes.get(draft.selected).map_or(preview, |shape| preview.union(&shape.bounds()));
        if bounds.min.is_finite() && bounds.max.is_finite() {
            ed.orbit_pivot = None;
            ed.camera.frame(bounds);
        }
    }
    if !open_window || cancel {
        ed.sdf_draft = None;
    } else if save {
        save_model(ed);
    } else if bake_mesh {
        bake(ed);
    } else {
        schedule(ed);
    }
}

/// Retain a visible position and size guide even when the selected cutter
/// doesn't intersect the current result.
pub(crate) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect) {
    let Some(shape) = ed.sdf_draft.as_ref().and_then(|draft| draft.shapes.get(draft.selected)) else {
        return;
    };
    if ed.patch_comparing() || ed.oxymorph_comparison().is_some() {
        return;
    }
    let oxy_mesh::Aabb { min, max } = shape.bounds();
    if !min.is_finite() || !max.is_finite() {
        return;
    }
    let corners: [Vec3; 8] = std::array::from_fn(|i| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    });
    let ppp = ed.pixels_per_point;
    let full = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    let panes = crate::split_view::pane_rects(ed.split, full, ed.split_ratio);
    let count = if ed.split.is_split() { 2 } else { 1 };
    let stroke = Stroke::new(1.0, ui.visuals().selection.stroke.color);
    for (camera, [x, y, width, height]) in ed.pane_cameras().into_iter().zip(panes).take(count) {
        let pane = Rect::from_min_size(pos2(x, y) / ppp, vec2(width, height) / ppp);
        let painter = ui.painter_at(canvas.intersect(pane));
        let points = corners.map(|p| camera.project(p, Vec2::new(width, height)).map(|p| pos2(p.x + x, p.y + y) / ppp));
        for (i, a) in points.iter().enumerate() {
            for axis in [1, 2, 4] {
                if i & axis == 0
                    && let (Some(a), Some(b)) = (*a, points[i | axis])
                {
                    painter.line_segment([a, b], stroke);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_preview(ed: &mut Editor) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while ed.job.is_some() {
            assert!(std::time::Instant::now() < end, "timed out building SDF preview");
            ed.poll_job();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn editing_updates_the_same_piece_and_undo_swaps_its_mesh_and_recipe() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let id = ed.scene.active().id;
        let before = ed.scene.active().mesh.to_data();
        let old_recipe = ed.scene.active().sdf_model.clone();

        open(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.shapes[0].shape = Shape::Sphere { radius: 0.25 };
        draft.resolution = 40;
        draft.revision += 1;
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert_eq!(ed.scene.active().id, id);
        let after = ed.scene.active().mesh.to_data();
        let new_recipe = ed.scene.active().sdf_model.clone();
        assert_ne!(after, before);
        assert_ne!(old_recipe, new_recipe);
        ed.undo();
        assert_eq!(ed.scene.active().id, id);
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        assert_eq!(ed.scene.active().sdf_model, old_recipe);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), after);
        assert_eq!(ed.scene.active().sdf_model, new_recipe);
    }

    #[test]
    fn saving_after_surface_edits_can_only_add_a_copy() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let id = ed.scene.active().id;
        let piece_count = ed.scene.pieces.len();
        open(&mut ed);
        ed.sdf_draft.as_mut().unwrap().revision += 1;
        schedule(&mut ed);
        wait_preview(&mut ed);
        ed.scene.active_mut().mesh.mask[0] = 1.0;
        save_model(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().copy);
        assert_eq!(ed.scene.pieces.len(), piece_count);
        save_model(&mut ed);
        assert_eq!(ed.scene.get(id).unwrap().mesh.mask[0], 1.0);
        assert_eq!(ed.scene.pieces.len(), piece_count + 1);
        assert!(ed.scene.active().sdf_model.is_some());
    }

    #[test]
    fn an_old_sdf_revision_cannot_replace_the_preview_or_be_baked() {
        let mut ed = Editor::for_tests();
        let shape = Primitive { shape: Shape::Sphere { radius: 1.0 }, center: Vec3::ZERO, operation: Operation::Add };
        let mut draft = Draft::new(shape);
        let old = Preview {
            draft: draft.id,
            revision: draft.revision,
            result: Ok(Some(oxy_mesh::primitives::icosphere(1, 1.0))),
        };
        draft.shapes[0].center = Vec3::X;
        draft.revision += 1;
        ed.sdf_draft = Some(draft);
        assert_eq!(finish(ed.active_doc_mut(), old), "SDF preview superseded");
        assert!(ed.sdf_draft.as_ref().unwrap().mesh.is_none());
        bake(&mut ed);
        assert!(!ed.history.can_undo());
    }
}
