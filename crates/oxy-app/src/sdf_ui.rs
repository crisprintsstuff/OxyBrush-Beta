//! Per-project SDF modeling draft and its background mesh preview.

use crate::document::Document;
use crate::editor::{Editor, JobResult};
use egui::{Button, DragValue, Rect, Stroke, Ui, pos2, vec2};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::Mesh;
use oxy_topo::sdf_model::{self, Operation, Primitive, Shape};
use std::sync::atomic::{AtomicU64, Ordering};

const PREVIEW_JOB: &str = "SDF preview";
static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Draft {
    id: u64,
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
}

pub(crate) fn open(ed: &mut Editor) {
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

pub(crate) fn bake(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let Some(draft) = ed.sdf_draft.as_mut().filter(|draft| draft.ready()) else {
        return;
    };
    let count = draft.mesh.as_ref().unwrap().triangle_count();
    if ed.max_triangles > 0 && count > ed.max_triangles {
        ed.status = "The SDF mesh exceeds the triangle limit. Lower the preview resolution.".into();
        return;
    }
    let mesh = ed.sdf_draft.take().unwrap().mesh.unwrap();
    let name = ed.scene.unique_name("SDF model");
    ed.add_piece(Piece::new(name, mesh), "Bake SDF model");
    ed.status = format!("Baked one SDF mesh with {count} triangles");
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
    let mut accepted = false;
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
            ui.horizontal(|ui| {
                frame = ui
                    .add_enabled(draft.mesh.is_some() || !draft.shapes.is_empty(), Button::new("Frame preview"))
                    .clicked();
                accepted = ui
                    .add_enabled(!busy && draft.ready(), Button::new("Bake mesh").fill(ui.visuals().selection.bg_fill))
                    .clicked();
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
    } else if accepted {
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
