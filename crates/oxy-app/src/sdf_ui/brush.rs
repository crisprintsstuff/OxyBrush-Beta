//! Surface-guided volume brush gestures on an SDF draft.

use super::{Draft, Editor};
use egui::{Color32, DragValue, Rect, Slider, Stroke, Ui, pos2, vec2};
use glam::{Vec2, Vec3};
use oxy_mesh::{Mesh, RayHit};
use oxy_topo::sdf_model::{
    BrushOperation, BrushStroke, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES, MAX_SIZE, MAX_STROKE_POINTS, MIN_SIZE,
};

pub(super) struct Brushes {
    pub(super) tool: Option<BrushOperation>,
    radius: f32,
    blend: f32,
    strength: f32,
    depth_controlled: bool,
    depth: f32,
    pub(super) strokes: Vec<BrushStroke>,
    undone: Vec<BrushStroke>,
    pub(super) drag: Option<BrushDrag>,
}

pub(super) struct BrushDrag {
    pub(super) stroke: BrushStroke,
    // The initial surface stays under the stroke, even after a cheaper
    // preview replaces the mesh on screen. Move it here only when replaced.
    pub(super) source: Option<Mesh>,
    last_pixel: Vec2,
    last_hit: Vec3,
    ended: bool,
    point_limit: usize,
}

impl Brushes {
    pub(super) fn new(span: f32) -> Self {
        let radius = (span * 0.12).clamp(MIN_SIZE, MAX_SIZE);
        Self {
            tool: None,
            radius,
            blend: 0.35,
            strength: 0.7,
            depth_controlled: false,
            depth: radius * 0.35,
            strokes: Vec::new(),
            undone: Vec::new(),
            drag: None,
        }
    }

    fn depth(&self) -> Option<f32> {
        (self.tool == Some(BrushOperation::Subtract) && self.depth_controlled).then_some(self.depth.min(self.radius))
    }

    fn points_remaining(&self) -> usize {
        MAX_BRUSH_POINTS.saturating_sub(self.strokes.iter().map(|s| s.points.len()).sum())
    }

    pub(super) fn can_step(&self, redo: bool) -> bool {
        if redo {
            self.drag.is_none() && !self.undone.is_empty()
        } else {
            self.drag.is_some() || !self.strokes.is_empty()
        }
    }
}

fn surface(draft: &Draft) -> Option<&Mesh> {
    draft.brushes.drag.as_ref().and_then(|drag| drag.source.as_ref()).or(draft.mesh.as_ref())
}

fn footprint(radius: f32, depth: Option<f32>) -> f32 {
    depth.map_or(radius, |depth| (depth * (2.0 * radius - depth)).sqrt())
}

fn cutter_center(mesh: &Mesh, hit: RayHit, stroke: &BrushStroke) -> Vec3 {
    stroke.carve_depth().map_or(hit.point, |depth| {
        let normal = mesh.averaged_normal(hit.triangle, hit.point, 0.0, hit.normal);
        hit.point + normal * (stroke.radius - depth)
    })
}

pub(super) fn controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut draft.brushes.tool, None, "Shapes");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Add), "Add Volume");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Subtract), "Carve Volume");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Smooth), "Smooth Volume");
    });
    let Some(operation) = draft.brushes.tool else { return false };
    ui.horizontal(|ui| {
        ui.label("Radius");
        ui.add(DragValue::new(&mut draft.brushes.radius).range(MIN_SIZE..=MAX_SIZE).speed(0.01));
        ui.label(format!("{} / {MAX_BRUSH_STROKES} strokes", draft.brushes.strokes.len()));
    });
    if operation == BrushOperation::Subtract {
        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.brushes.depth_controlled, "Limit depth")
                .on_hover_text("Use a round cutter guided by the surface at the start of each stroke.");
            if draft.brushes.depth_controlled {
                ui.label("Depth");
                ui.add(DragValue::new(&mut draft.brushes.depth).range(0.0..=draft.brushes.radius).speed(0.005))
                    .on_hover_text("Depth in model units. Increase the grid resolution for shallow grooves.");
            }
        });
    }
    if draft.brushes.depth().is_none() {
        let (value, label, help) = if operation == BrushOperation::Smooth {
            (&mut draft.brushes.strength, "Strength", "Smooth surface detail inside the brush radius.")
        } else {
            (&mut draft.brushes.blend, "Blend", "Round the join with the existing volume. Zero makes a sharp join.")
        };
        ui.add(crate::widgets::Bar(Slider::new(value, 0.0..=1.0).text(label))).on_hover_text(help);
    }
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui.add_enabled(!draft.brushes.strokes.is_empty(), egui::Button::new("Undo stroke")).clicked() {
            changed = history(draft, false);
        }
        if ui.add_enabled(!draft.brushes.undone.is_empty(), egui::Button::new("Redo stroke")).clicked() {
            changed = history(draft, true);
        }
    });
    if draft.brushes.strokes.len() >= MAX_BRUSH_STROKES || draft.brushes.points_remaining() == 0 {
        ui.label("Brush stroke limit reached. Undo a stroke to continue.");
    } else if draft.brushes.drag.as_ref().is_some_and(|drag| drag.stroke.points.len() == drag.point_limit) {
        ui.label("Stroke length limit reached. Release to start another stroke.");
    }
    changed
}

pub(super) fn history(draft: &mut Draft, redo: bool) -> bool {
    let brushes = &mut draft.brushes;
    let (from, to) =
        if redo { (&mut brushes.undone, &mut brushes.strokes) } else { (&mut brushes.strokes, &mut brushes.undone) };
    let Some(stroke) = from.pop() else { return false };
    to.push(stroke);
    true
}

pub(super) fn start(ed: &mut Editor, pixel: Vec2) -> bool {
    let Some(draft) = ed.sdf_draft.as_ref() else { return false };
    let Some(operation) = draft.brushes.tool else { return false };
    let Some(mesh) = draft.mesh.as_ref() else { return false };
    let (origin, dir) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
    let Some(hit) = mesh.raycast(origin, dir) else { return false };
    if !draft.ready() || draft.brushes.strokes.len() >= MAX_BRUSH_STROKES {
        return true;
    }
    let point_limit = draft.brushes.points_remaining().min(MAX_STROKE_POINTS);
    let radius = draft.brushes.radius;
    let (operation, amount) = if let Some(depth) = draft.brushes.depth() {
        (BrushOperation::DepthCarve, depth / radius)
    } else if operation == BrushOperation::Smooth {
        (operation, draft.brushes.strength)
    } else {
        (operation, draft.brushes.blend)
    };
    let mut stroke = BrushStroke { operation, radius, amount, points: Vec::new() };
    let center = cutter_center(mesh, hit, &stroke);
    stroke.points.push(center);
    if point_limit == 0 || !stroke.valid() {
        return true;
    }

    let draft = ed.sdf_draft.as_mut().expect("brush started on a draft");
    draft.brushes.drag =
        Some(BrushDrag { stroke, source: None, last_pixel: pixel, last_hit: hit.point, ended: false, point_limit });
    draft.changed();
    true
}

pub(super) fn move_to(ed: &mut Editor, pixel: Vec2) -> bool {
    let Some(drag) = ed.sdf_draft.as_ref().and_then(|draft| draft.brushes.drag.as_ref()) else { return false };
    if drag.ended || drag.stroke.points.len() >= drag.point_limit {
        return true;
    }
    let camera = ed.camera;
    let size = ed.canvas_size();
    let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
    let dpi = ed.pixels_per_point;
    let draft = ed.sdf_draft.as_mut().expect("brush drag belongs to a draft");
    let drag = draft.brushes.drag.as_mut().expect("checked drag above");
    let Some(mesh) = drag.source.as_ref().or(draft.mesh.as_ref()) else { return true };
    let radius = drag.stroke.radius;
    let depth = drag.stroke.carve_depth();
    let width = footprint(radius, depth);
    let spacing = (width * 0.4 / camera.world_per_pixel(drag.last_hit, size.y)).clamp(dpi, 18.0 * dpi);
    let delta = pixel - drag.last_pixel;
    let length = delta.length();
    let steps = ((length / spacing) as usize).min(32);
    if steps == 0 {
        return true;
    }
    let step = delta * (spacing / length).max(1.0 / 32.0);
    let before = drag.stroke.points.len();
    for _ in 0..steps.min(drag.point_limit - before) {
        drag.last_pixel += step;
        let local = drag.last_pixel - origin;
        if local.cmplt(Vec2::ZERO).any() || local.cmpge(size).any() {
            drag.ended = true;
            break;
        }
        let (origin, dir) = camera.ray(local, size);
        let Some(hit) = mesh.raycast(origin, dir) else {
            drag.ended = true;
            break;
        };
        let last = *drag.stroke.points.last().expect("brush stroke starts with a dab");
        let center = cutter_center(mesh, hit, &drag.stroke);
        let distance_sq = drag.last_hit.distance_squared(hit.point);
        let max_span_sq = (radius * 2.0).powi(2);
        if distance_sq > max_span_sq
            || (depth.is_some() && last.distance_squared(center) > max_span_sq)
            || !BrushStroke::valid_point(center)
        {
            // Do not bridge silhouettes or jump to a different surface behind one.
            drag.ended = true;
            break;
        }
        if distance_sq > (width * 0.15).powi(2) {
            drag.stroke.points.push(center);
            drag.last_hit = hit.point;
        }
    }
    if drag.stroke.points.len() != before {
        draft.changed();
    }
    true
}

pub(super) fn end(draft: &mut Draft, cancel: bool) -> bool {
    let Some(drag) = draft.brushes.drag.take() else { return false };
    if cancel {
        if let Some(mesh) = drag.source {
            draft.mesh = Some(mesh);
        }
    } else {
        draft.brushes.strokes.push(drag.stroke);
        draft.brushes.undone.clear();
    }
    draft.changed();
    true
}

pub(super) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect, draft: &Draft, operation: BrushOperation) {
    let Some(pointer) = ed.pointer.filter(|_| ed.pointer_in_canvas()) else { return };
    let ppp = ed.pixels_per_point;
    let point = pos2(pointer.x / ppp, pointer.y / ppp);
    if !canvas.contains(point) || !matches!(ed.drag, crate::editor::Drag::None) {
        return;
    }
    let [x, y, w, h] = ed.canvas;
    let pane = Rect::from_min_size(pos2(x, y) / ppp, vec2(w, h) / ppp);
    let (origin, dir) = ed.camera.ray(ed.canvas_local(pointer), ed.canvas_size());
    let Some(hit) = surface(draft).and_then(|mesh| mesh.raycast(origin, dir)) else { return };
    let radius =
        footprint(draft.brushes.radius, draft.brushes.depth()) / (ed.camera.world_per_pixel(hit.point, h) * ppp);
    if !radius.is_finite() || radius <= 0.0 {
        return;
    }
    let color = match operation {
        BrushOperation::Add => ui.visuals().selection.stroke.color,
        BrushOperation::Subtract | BrushOperation::DepthCarve => Color32::from_rgb(237, 112, 104),
        BrushOperation::Smooth => ui.visuals().hyperlink_color,
    };
    let painter = ui.painter_at(canvas.intersect(pane));
    painter.circle_stroke(point, radius, Stroke::new(2.5, Color32::from_black_alpha(150)));
    painter.circle_stroke(point, radius, Stroke::new(1.2, color));
}

#[cfg(test)]
mod tests {
    use super::super::{open_new, schedule, tests::wait_preview};
    use super::*;
    use crate::editor::PointerButton;

    #[test]
    fn limited_carve_keeps_the_starting_surface_and_serializes_with_the_draft() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let pixel = ed.canvas_size() * 0.5;
        let (origin, dir) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
        let draft = ed.sdf_draft.as_mut().unwrap();
        let hit = draft.mesh.as_ref().unwrap().raycast(origin, dir).unwrap();
        let base = draft.mesh.as_ref().unwrap().positions.clone();
        draft.brushes.tool = Some(BrushOperation::Subtract);
        draft.brushes.depth_controlled = true;
        draft.brushes.radius = 0.32;
        draft.brushes.depth = 0.12;
        let draw = |ed: &mut Editor| {
            ed.pointer_moved(pixel);
            ed.pointer_down(PointerButton::Primary);
            let drag = ed.sdf_draft.as_ref().unwrap().brushes.drag.as_ref().unwrap();
            assert_eq!(drag.stroke.operation, BrushOperation::DepthCarve);
            assert!((drag.stroke.points[0].distance(hit.point) - 0.20).abs() < 1e-5);
            assert!(ed.pointer_moved(pixel + Vec2::X * 52.0));
            schedule(ed);
            wait_preview(ed);
            assert!(ed.sdf_draft.as_ref().unwrap().brushes.drag.as_ref().unwrap().source.is_some());
        };
        draw(&mut ed);
        ed.cancel_drag();
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().positions, base);
        schedule(&mut ed);
        wait_preview(&mut ed);

        draw(&mut ed);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        let stroke = draft.brushes.strokes[0].clone();
        assert!(stroke.points.len() > 2);
        assert!((stroke.carve_depth().unwrap() - 0.12).abs() < 1e-6);
        let carved = draft.mesh.as_ref().unwrap().raycast(origin, dir).unwrap();
        assert!((carved.t - hit.t - 0.12).abs() < 0.04);

        ed.undo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.strokes.is_empty());
        ed.redo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.strokes, std::slice::from_ref(&stroke));
        super::super::save_model(&mut ed);
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        assert_eq!(saved.pieces.last().unwrap().sdf_model.as_ref().unwrap().brush_strokes, [stroke]);
    }
}
