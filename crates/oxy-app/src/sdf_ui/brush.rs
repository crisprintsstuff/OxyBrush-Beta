//! Surface-guided volume brush gestures on an SDF draft.

use super::{Draft, Editor};
use egui::{Color32, DragValue, Rect, Slider, Stroke, Ui, pos2, vec2};
use glam::Vec2;
use oxy_mesh::Mesh;
use oxy_topo::sdf_model::{
    BrushOperation, BrushStroke, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES, MAX_SIZE, MAX_STROKE_POINTS, MIN_SIZE,
};

pub(super) struct Brushes {
    pub(super) tool: Option<BrushOperation>,
    radius: f32,
    blend: f32,
    strength: f32,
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
    ended: bool,
    point_limit: usize,
}

impl Brushes {
    pub(super) fn new(span: f32) -> Self {
        Self {
            tool: None,
            radius: (span * 0.12).clamp(MIN_SIZE, MAX_SIZE),
            blend: 0.35,
            strength: 0.7,
            strokes: Vec::new(),
            undone: Vec::new(),
            drag: None,
        }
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
    let (value, label, help) = if operation == BrushOperation::Smooth {
        (&mut draft.brushes.strength, "Strength", "Smooth surface detail inside the brush radius.")
    } else {
        (&mut draft.brushes.blend, "Blend", "Round the join with the existing volume. Zero makes a sharp join.")
    };
    ui.add(crate::widgets::Bar(Slider::new(value, 0.0..=1.0).text(label))).on_hover_text(help);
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
    let amount = if operation == BrushOperation::Smooth { draft.brushes.strength } else { draft.brushes.blend };
    let stroke = BrushStroke { operation, radius: draft.brushes.radius, amount, points: vec![hit.point] };
    if point_limit == 0 || !stroke.valid() {
        return true;
    }

    let draft = ed.sdf_draft.as_mut().expect("brush started on a draft");
    draft.brushes.drag = Some(BrushDrag { stroke, source: None, last_pixel: pixel, ended: false, point_limit });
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
    let last = *drag.stroke.points.last().expect("brush stroke starts with a dab");
    let spacing = (radius * 0.4 / camera.world_per_pixel(last, size.y)).clamp(dpi, 18.0 * dpi);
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
        let distance = last.distance(hit.point);
        if distance > radius * 2.0 || !BrushStroke::valid_point(hit.point) {
            // Do not bridge silhouettes or jump to a different surface behind one.
            drag.ended = true;
            break;
        }
        if distance > radius * 0.15 {
            drag.stroke.points.push(hit.point);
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
    let radius = draft.brushes.radius / (ed.camera.world_per_pixel(hit.point, h) * ppp);
    if !radius.is_finite() || radius <= 0.0 {
        return;
    }
    let color = match operation {
        BrushOperation::Add => ui.visuals().selection.stroke.color,
        BrushOperation::Subtract => Color32::from_rgb(237, 112, 104),
        BrushOperation::Smooth => ui.visuals().hyperlink_color,
    };
    let painter = ui.painter_at(canvas.intersect(pane));
    painter.circle_stroke(point, radius, Stroke::new(2.5, Color32::from_black_alpha(150)));
    painter.circle_stroke(point, radius, Stroke::new(1.2, color));
}
