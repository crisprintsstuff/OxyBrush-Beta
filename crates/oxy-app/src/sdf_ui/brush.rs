//! Surface-guided volume brush gestures on an SDF draft.

mod curve;

use super::{Draft, Editor};
use curve::Curve;
use egui::{Color32, DragValue, Rect, Slider, Stroke, Ui, pos2, vec2};
use glam::{Vec2, Vec3};
use oxy_mesh::{Mesh, RayHit};
use oxy_render::Camera;
use oxy_topo::sdf_model::{
    BrushOperation, BrushStroke, ChiselProfile, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES, MAX_GRAB_RADIUS_FRACTION,
    MAX_SIZE, MAX_STROKE_POINTS, MIN_SIZE,
};

pub(super) struct Brushes {
    pub(super) tool: Option<BrushOperation>,
    pub(super) voxel_tool: VoxelTool,
    radius: f32,
    blend: f32,
    strength: f32,
    height_controlled: bool,
    height: f32,
    depth_controlled: bool,
    chisel: Option<ChiselProfile>,
    erase_mask: bool,
    depth: f32,
    draw_curve: bool,
    curve: Option<Curve>,
    pub(super) strokes: Vec<BrushStroke>,
    undone: Vec<BrushStroke>,
    pub(super) drag: Option<BrushDrag>,
}

pub(super) struct BrushDrag {
    pub(super) stroke: BrushStroke,
    // The initial surface stays under the stroke, even after a cheaper
    // preview replaces the mesh on screen. Move it here only when replaced.
    pub(super) source: Option<Mesh>,
    curve_track: Option<CurveTrack>,
    grab_axes: Option<[Vec3; 2]>,
    bore: Option<BoreDrag>,
    path: Option<PathDrag>,
    last_pixel: Vec2,
    last_hit: Vec3,
    ended: bool,
    point_limit: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VoxelTool {
    Bore,
    CarvePath,
    AddClay,
    Smooth,
}

impl VoxelTool {
    pub(super) fn operation(self) -> BrushOperation {
        match self {
            Self::Bore | Self::CarvePath => BrushOperation::Subtract,
            Self::AddClay => BrushOperation::AddClay,
            Self::Smooth => BrushOperation::Smooth,
        }
    }

    fn adjusts_depth(self) -> bool {
        matches!(self, Self::CarvePath | Self::AddClay)
    }
}

struct BoreDrag {
    axis: Vec3,
    reach: f32,
    travel_pixels: f32,
}

#[derive(Clone, Copy)]
struct PathDrag {
    camera: Camera,
    viewport: Vec2,
    pixel: Vec2,
    depth: f32,
    min_depth: f32,
    depth_per_pixel: f32,
}

impl PathDrag {
    fn new(camera: Camera, viewport: Vec2, pixel: Vec2, hit: Vec3, near: Vec3) -> Self {
        Self {
            camera,
            viewport,
            pixel,
            depth: 0.0,
            min_depth: ((near - hit).dot(camera.forward()) * 0.95).min(0.0),
            depth_per_pixel: 2.0 * camera.world_per_pixel(hit, viewport.y),
        }
    }

    fn advance(&mut self, delta: Vec2, adjust_depth: bool, anchor: Vec3) -> Option<Vec3> {
        let mut next = *self;
        // Keep a virtual pointer while Shift controls depth so releasing
        // Shift resumes from the visible brush tip without a lateral jump.
        if adjust_depth {
            next.depth = (self.depth - delta.y * self.depth_per_pixel).max(self.min_depth);
        } else {
            next.pixel = (self.pixel + delta).clamp(Vec2::ZERO, self.viewport);
        }
        let normal = self.camera.forward();
        let (origin, ray) = self.camera.ray(next.pixel, self.viewport);
        let travel = ((anchor - origin).dot(normal) + next.depth) / ray.dot(normal);
        let point = origin + ray * travel;
        if !BrushStroke::valid_point(point) {
            return None;
        }
        *self = next;
        Some(point)
    }
}

struct CurveTrack {
    camera: Camera,
    size: Vec2,
    path: Vec<Vec3>,
}

impl Brushes {
    pub(super) fn new(span: f32) -> Self {
        let radius = (span * 0.12).clamp(MIN_SIZE, MAX_SIZE);
        Self {
            tool: None,
            voxel_tool: VoxelTool::Bore,
            radius,
            blend: 0.35,
            strength: 0.7,
            height_controlled: false,
            height: radius * 0.35,
            depth_controlled: false,
            chisel: None,
            erase_mask: false,
            depth: radius * 0.35,
            draw_curve: false,
            curve: None,
            strokes: Vec::new(),
            undone: Vec::new(),
            drag: None,
        }
    }

    fn surface_limit(&self) -> Option<(BrushOperation, f32)> {
        match self.tool? {
            BrushOperation::Add if self.height_controlled => Some((BrushOperation::HeightAdd, self.height)),
            BrushOperation::Subtract if self.depth_controlled || self.chisel.is_some() => {
                Some((self.chisel.map_or(BrushOperation::DepthCarve, BrushOperation::Chisel), self.depth))
            }
            _ => None,
        }
        .map(|(operation, limit)| (operation, limit.min(self.radius)))
    }

    fn points_remaining(&self) -> usize {
        MAX_BRUSH_POINTS.saturating_sub(self.strokes.iter().map(|s| s.points.len()).sum())
    }

    pub(super) fn has_mask(&self) -> bool {
        self.strokes
            .iter()
            .rev()
            .take_while(|s| s.operation != BrushOperation::ClearMask)
            .any(|s| s.operation == BrushOperation::PaintMask)
    }

    pub(super) fn editing_curve(&self) -> bool {
        self.curve.is_some()
    }

    pub(super) fn holding_curve(&self) -> bool {
        self.curve.as_ref().is_some_and(|curve| curve.held.is_some())
    }

    pub(super) fn pending(&self) -> Option<BrushStroke> {
        self.drag
            .as_ref()
            .filter(|drag| drag.bore.is_none() || drag.stroke.points.len() > 1)
            .map(|drag| &drag.stroke)
            .or_else(|| self.curve.as_ref()?.pending())
            .cloned()
    }

    pub(super) fn can_step(&self, redo: bool) -> bool {
        if redo {
            self.drag.is_none() && self.curve.is_none() && !self.undone.is_empty()
        } else {
            self.drag.is_some() || self.editing_curve() || !self.strokes.is_empty()
        }
    }
}

fn surface(draft: &Draft) -> Option<&Mesh> {
    draft.brushes.drag.as_ref().and_then(|drag| drag.source.as_ref()).or(draft.mesh.as_ref())
}

fn footprint(radius: f32, limit: Option<f32>) -> f32 {
    limit.map_or(radius, |limit| (limit * (2.0 * radius - limit)).sqrt())
}

fn stroke_footprint(stroke: &BrushStroke) -> f32 {
    if matches!(stroke.operation, BrushOperation::DepthCarve | BrushOperation::HeightAdd) {
        footprint(stroke.radius, stroke.surface_limit())
    } else {
        stroke.radius
    }
}

fn brush_sample(mesh: &Mesh, hit: RayHit, stroke: &BrushStroke) -> (Vec3, Option<Vec3>) {
    let Some(limit) = stroke.surface_limit() else { return (hit.point, None) };
    let normal = mesh.averaged_normal(hit.triangle, hit.point, 0.0, hit.normal);
    match stroke.operation {
        BrushOperation::Chisel(_) => (hit.point, Some(normal)),
        BrushOperation::HeightAdd => (hit.point - normal * (stroke.radius - limit), None),
        _ => (hit.point + normal * (stroke.radius - limit), None),
    }
}

fn profile_name(profile: Option<ChiselProfile>) -> &'static str {
    match profile {
        None => "Round",
        Some(ChiselProfile::Flat) => "Flat",
        Some(ChiselProfile::VGroove) => "V groove",
    }
}

fn supports_curve(operation: BrushOperation) -> bool {
    !operation.is_mask()
        && !matches!(operation, BrushOperation::Smooth | BrushOperation::Grab | BrushOperation::AddClay)
}

pub(super) fn controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    if draft.voxel_sculpt {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut draft.brushes.voxel_tool, VoxelTool::Bore, "Bore");
            ui.selectable_value(&mut draft.brushes.voxel_tool, VoxelTool::CarvePath, "Carve Path");
            ui.selectable_value(&mut draft.brushes.voxel_tool, VoxelTool::AddClay, "Add Clay");
            ui.selectable_value(&mut draft.brushes.voxel_tool, VoxelTool::Smooth, "Smooth Volume");
        });
        let tool = draft.brushes.voxel_tool;
        ui.label(match tool {
            VoxelTool::Bore => "Press the surface and drag away to bore along the view ray.",
            VoxelTool::CarvePath => "Start on the surface and drag to cut a path.",
            VoxelTool::AddClay => "Drag from the surface into empty space to build clay.",
            VoxelTool::Smooth => "Brush over clay joins or cut edges to soften them.",
        });
        if tool.adjusts_depth() {
            ui.label("While dragging, hold Shift. Move up to push deeper or down to pull closer.");
        }
        ui.horizontal(|ui| {
            ui.label("Radius");
            ui.add(DragValue::new(&mut draft.brushes.radius).range(MIN_SIZE..=MAX_SIZE).speed(0.01));
            if tool == VoxelTool::Smooth {
                return;
            }
            let depth = draft.brushes.drag.as_ref().map_or(0.0, |drag| {
                let points = &drag.stroke.points;
                let offset = points[points.len() - 1] - points[0];
                if let Some(path) = &drag.path { offset.dot(path.camera.forward()) } else { offset.length() }
            });
            let label =
                if tool == VoxelTool::Bore { format!("Depth {depth:.3}") } else { format!("Depth {depth:+.3}") };
            ui.label(label).on_hover_text("Distance from the first hit in model units. Positive goes away from you.");
        });
        if tool == VoxelTool::Smooth {
            smooth_strength(ui, &mut draft.brushes.strength);
        }
        return history_controls(ui, draft);
    }
    if let Some(curve) = &draft.brushes.curve {
        ui.label(if curve.pending().is_some() {
            "Drag the control points to shape the sweep."
        } else {
            "Move the points to keep the curve on the surface and within the stroke limit."
        });
        let (apply, cancel) = ui
            .horizontal(|ui| {
                let apply = ui.add_enabled(curve.pending().is_some(), egui::Button::new("Apply curve")).clicked();
                (apply, ui.button("Cancel curve").clicked())
            })
            .inner;
        if apply || cancel {
            finish_curve(draft, apply);
            return true;
        }
        return false;
    }
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut draft.brushes.tool, None, "Shapes");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Add), "Add Volume");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Subtract), "Carve Volume");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Smooth), "Smooth Volume");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::Grab), "Grab Volume")
            .on_hover_text("Drag a soft region in the view plane. Each pull moves up to half the radius.");
        ui.selectable_value(&mut draft.brushes.tool, Some(BrushOperation::PaintMask), "Volume Mask")
            .on_hover_text("Paint areas to protect from volume brushes.");
    });
    let Some(operation) = draft.brushes.tool else { return false };
    if operation == BrushOperation::Subtract {
        ui.horizontal(|ui| {
            ui.label("Profile");
            egui::ComboBox::from_id_salt("sdf_carve_profile")
                .selected_text(profile_name(draft.brushes.chisel))
                .show_ui(ui, |ui| {
                    for profile in [None, Some(ChiselProfile::Flat), Some(ChiselProfile::VGroove)] {
                        ui.selectable_value(&mut draft.brushes.chisel, profile, profile_name(profile));
                    }
                });
        });
    }
    let chisel = operation == BrushOperation::Subtract && draft.brushes.chisel.is_some();
    ui.horizontal(|ui| {
        ui.label(if chisel { "Half width" } else { "Radius" });
        ui.add(DragValue::new(&mut draft.brushes.radius).range(MIN_SIZE..=MAX_SIZE).speed(0.01));
        ui.label(format!("{} / {MAX_BRUSH_STROKES} strokes", draft.brushes.strokes.len()));
    });
    if operation == BrushOperation::Add {
        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.brushes.height_controlled, "Limit height")
                .on_hover_text("Raise a rounded ridge up to a set height above the starting surface.");
            if draft.brushes.height_controlled {
                ui.label("Height");
                ui.add(DragValue::new(&mut draft.brushes.height).range(0.0..=draft.brushes.radius).speed(0.005))
                    .on_hover_text("Height in model units. Increase the grid resolution for shallow ridges.");
            }
        });
    } else if operation == BrushOperation::Subtract {
        ui.horizontal(|ui| {
            if !chisel {
                ui.checkbox(&mut draft.brushes.depth_controlled, "Limit depth")
                    .on_hover_text("Use a round cutter guided by the surface at the start of each stroke.");
            }
            if draft.brushes.surface_limit().is_some() {
                ui.label("Depth");
                ui.add(DragValue::new(&mut draft.brushes.depth).range(0.0..=draft.brushes.radius).speed(0.005))
                    .on_hover_text("Depth in model units. Increase the grid resolution for shallow grooves.");
            }
        });
    }
    let mut changed = false;
    if operation.is_mask() {
        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.brushes.erase_mask, "Erase").on_hover_text("Remove protection under the brush.");
            let can_clear = draft.brushes.has_mask() && draft.brushes.strokes.len() < MAX_BRUSH_STROKES;
            if ui.add_enabled(can_clear, egui::Button::new("Clear mask")).clicked() {
                draft.brushes.strokes.push(BrushStroke::clear_mask());
                draft.brushes.undone.clear();
                changed = true;
            }
        });
    } else if operation != BrushOperation::Grab && draft.brushes.surface_limit().is_none() {
        if operation == BrushOperation::Smooth {
            smooth_strength(ui, &mut draft.brushes.strength);
        } else {
            ui.add(crate::widgets::Bar(Slider::new(&mut draft.brushes.blend, 0.0..=1.0).text("Blend")))
                .on_hover_text("Round the join with the existing volume. Zero makes a sharp join.");
        }
    }
    if supports_curve(operation) {
        ui.checkbox(&mut draft.brushes.draw_curve, "Draw curve")
            .on_hover_text("Draw a path, drag its control points, then apply it as one volume stroke.");
    }
    changed | history_controls(ui, draft)
}

fn smooth_strength(ui: &mut Ui, strength: &mut f32) {
    ui.add(crate::widgets::Bar(Slider::new(strength, 0.0..=1.0).text("Strength")))
        .on_hover_text("Smooth surface detail inside the brush radius.");
}

fn history_controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui.add_enabled(!draft.brushes.strokes.is_empty(), egui::Button::new("Undo stroke")).clicked() {
            changed |= history(draft, false);
        }
        if ui.add_enabled(!draft.brushes.undone.is_empty(), egui::Button::new("Redo stroke")).clicked() {
            changed |= history(draft, true);
        }
    });
    let required_points = if draft.voxel_sculpt && draft.brushes.voxel_tool == VoxelTool::Bore { 2 } else { 1 };
    if draft.brushes.strokes.len() >= MAX_BRUSH_STROKES || draft.brushes.points_remaining() < required_points {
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
    let camera = ed.camera;
    let size = ed.canvas_size();
    let local = ed.canvas_local(pixel);
    let dpi = ed.pixels_per_point;
    if let Some(curve) = ed.sdf_draft.as_mut().and_then(|d| d.brushes.curve.as_mut()) {
        return curve.pick(&camera, size, local, dpi);
    }
    let Some(draft) = ed.sdf_draft.as_ref() else { return false };
    let Some(operation) = draft.brush_operation() else { return false };
    let Some(mesh) = draft.mesh.as_ref() else { return false };
    let (origin, dir) = camera.ray(local, size);
    let Some(hit) = mesh.raycast(origin, dir) else { return false };
    if !draft.ready() || draft.brushes.strokes.len() >= MAX_BRUSH_STROKES {
        return true;
    }
    let point_limit = draft.brushes.points_remaining().min(MAX_STROKE_POINTS);
    let radius = draft.brushes.radius;
    let is_bore = draft.voxel_sculpt && draft.brushes.voxel_tool == VoxelTool::Bore;
    if is_bore && point_limit < 2 {
        return true;
    }
    let bore = is_bore.then(|| {
        let bounds = mesh.bounds();
        // Extend the path beyond the last possible surface on this ray.
        let depth = (bounds.center() - hit.point).dot(dir) + 0.5 * bounds.extent().dot(dir.abs());
        BoreDrag {
            axis: dir,
            reach: (depth + radius).min(2.0 * radius * (point_limit - 1) as f32),
            travel_pixels: (size.y * 0.28).max(1.0),
        }
    });
    let (operation, amount) = if operation == BrushOperation::Smooth {
        (operation, draft.brushes.strength)
    } else if draft.voxel_sculpt {
        (operation, 0.0)
    } else if let Some((limited, limit)) = draft.brushes.surface_limit() {
        (limited, limit / radius)
    } else if operation == BrushOperation::PaintMask {
        (if draft.brushes.erase_mask { BrushOperation::EraseMask } else { operation }, 0.0)
    } else if operation == BrushOperation::Grab {
        (operation, 0.0)
    } else {
        (operation, draft.brushes.blend)
    };
    let mut stroke = BrushStroke::new(operation, radius, amount, Vec::new());
    let (center, normal) = brush_sample(mesh, hit, &stroke);
    stroke.points.push(center);
    stroke.normals.extend(normal);
    let grab_axes = (operation == BrushOperation::Grab).then(|| {
        stroke.points.push(center);
        let up = camera.up();
        let scale = camera.world_per_pixel(center, size.y);
        [camera.forward().cross(up) * scale, -up * scale]
    });
    if point_limit < stroke.points.len() || !stroke.valid() {
        return true;
    }

    let path = (draft.voxel_sculpt && draft.brushes.voxel_tool.adjusts_depth())
        .then(|| PathDrag::new(camera, size, local, hit.point, origin));
    let curve_track = (!draft.voxel_sculpt && draft.brushes.draw_curve && supports_curve(operation))
        .then(|| CurveTrack { camera, size, path: vec![hit.point] });
    let draft = ed.sdf_draft.as_mut().expect("brush started on a draft");
    draft.live_page_slot = None;
    draft.brushes.drag = Some(BrushDrag {
        stroke,
        source: None,
        curve_track,
        grab_axes,
        bore,
        path,
        last_pixel: pixel,
        last_hit: hit.point,
        ended: false,
        point_limit,
    });
    if !is_bore && operation != BrushOperation::Grab {
        draft.changed();
    }
    true
}

pub(super) fn move_to(ed: &mut Editor, pixel: Vec2) -> bool {
    let Some(brushes) = ed.sdf_draft.as_ref().map(|draft| &draft.brushes) else { return false };
    if !brushes.holding_curve() && brushes.drag.is_none() {
        return false;
    }
    let camera = ed.camera;
    let size = ed.canvas_size();
    let local = ed.canvas_local(pixel);
    if let Some(draft) = &mut ed.sdf_draft
        && let Some(curve) = &mut draft.brushes.curve
        && let Some(held) = curve.held
    {
        if curve.move_handle(&camera, size, local, held) {
            draft.changed();
        }
        return true;
    }
    let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
    let dpi = ed.pixels_per_point;
    let adjust_depth = ed.active_modifiers().shift;
    let Some(draft) = ed.sdf_draft.as_mut() else { return false };
    let Some(drag) = draft.brushes.drag.as_mut() else { return false };
    if let Some(bore) = &drag.bore {
        // Rebuild the preview path from the first hit. Retracting the drag
        // restores material until the stroke is released.
        let depth = ((pixel - drag.last_pixel).length() / bore.travel_pixels).min(1.0) * bore.reach;
        let anchor = drag.stroke.points[0];
        let target = anchor + bore.axis * depth;
        if Some(&target) != drag.stroke.points.last() && BrushStroke::valid_point(target) {
            let segments = ((depth / (2.0 * drag.stroke.radius)).ceil() as usize).min(drag.point_limit - 1);
            drag.stroke.points.truncate(1);
            if target != anchor {
                drag.stroke.points.extend((1..segments).map(|i| anchor.lerp(target, i as f32 / segments as f32)));
                drag.stroke.points.push(target);
            }
            draft.changed();
        }
        return true;
    }
    if let Some([right, down]) = drag.grab_axes {
        let delta = pixel - drag.last_pixel;
        let offset = (right * delta.x + down * delta.y).clamp_length_max(MAX_GRAB_RADIUS_FRACTION * drag.stroke.radius);
        let target = drag.stroke.points[0] + offset;
        if target != drag.stroke.points[1] {
            let previous = std::mem::replace(&mut drag.stroke.points[1], target);
            if drag.stroke.valid() {
                draft.changed();
            } else {
                drag.stroke.points[1] = previous;
            }
        }
        return true;
    }
    if drag.ended || drag.stroke.points.len() >= drag.point_limit {
        return true;
    }
    if let Some(path) = &mut drag.path {
        if local.cmplt(Vec2::ZERO).any() || local.cmpge(size).any() {
            drag.ended = true;
            return true;
        }
        let last_pixel = std::mem::replace(&mut drag.last_pixel, pixel);
        let Some(target) = path.advance(pixel - last_pixel, adjust_depth, drag.stroke.points[0]) else {
            return true;
        };
        let last = *drag.stroke.points.last().unwrap();
        let distance = last.distance(target);
        if distance >= 0.15 * drag.stroke.radius {
            let segments = (distance / (1.9 * drag.stroke.radius)).ceil() as usize;
            let count = segments.min(drag.point_limit - drag.stroke.points.len());
            drag.stroke.points.extend((1..=count).map(|step| last.lerp(target, step as f32 / segments as f32)));
            draft.changed();
        }
        return true;
    }
    let Some(mesh) = drag.source.as_ref().or(draft.mesh.as_ref()) else { return true };
    let radius = drag.stroke.radius;
    let limited = drag.stroke.surface_limit().is_some();
    let width = stroke_footprint(&drag.stroke);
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
        let (center, normal) = brush_sample(mesh, hit, &drag.stroke);
        let distance_sq = drag.last_hit.distance_squared(hit.point);
        let max_span_sq = (radius * 2.0).powi(2);
        if distance_sq > max_span_sq
            || (limited && last.distance_squared(center) > max_span_sq)
            || !BrushStroke::valid_point(center)
            || normal.is_some_and(|n| !drag.stroke.accepts_normal(n))
        {
            // Do not bridge silhouettes or jump to a different surface behind one.
            drag.ended = true;
            break;
        }
        if distance_sq > (width * 0.15).powi(2) {
            drag.stroke.points.push(center);
            drag.stroke.normals.extend(normal);
            drag.last_hit = hit.point;
            if let Some(track) = &mut drag.curve_track {
                track.path.push(hit.point);
            }
        }
    }
    if drag.stroke.points.len() != before {
        draft.changed();
    }
    true
}

fn finish_curve(draft: &mut Draft, apply: bool) {
    let Some(curve) = draft.brushes.curve.take() else { return };
    if apply {
        draft.brushes.strokes.push(curve.stroke);
        draft.brushes.undone.clear();
    } else {
        draft.mesh = Some(curve.source);
    }
}

/// Restore the frozen mesh when dismissing either kind of brush preview.
pub(super) fn cancel(draft: &mut Draft) -> bool {
    if draft.brushes.editing_curve() {
        finish_curve(draft, false);
    } else if let Some(drag) = draft.brushes.drag.take() {
        if let Some(mesh) = drag.source {
            draft.mesh = Some(mesh);
        }
    } else {
        return false;
    }
    draft.changed();
    true
}

pub(super) fn end(draft: &mut Draft, dpi: f32) -> bool {
    if let Some(curve) = &mut draft.brushes.curve {
        if curve.held.take().is_none() {
            return false;
        }
        // Rebuild at the chosen resolution after releasing a handle.
        draft.changed();
        return true;
    }
    let Some(drag) = draft.brushes.drag.take() else { return false };
    if (drag.grab_axes.is_some() && drag.stroke.points[0] == drag.stroke.points[1])
        || (drag.bore.is_some() && drag.stroke.points.len() == 1)
    {
        if let Some(mesh) = drag.source {
            draft.mesh = Some(mesh);
        }
        if draft.completed == Some(draft.revision) {
            return true;
        }
    } else if let Some(track) = drag.curve_track {
        if let Some(pixels) = Curve::fit(&track.camera, track.size, &track.path, dpi) {
            if let Some(source) = drag.source.or_else(|| draft.mesh.clone()) {
                draft.brushes.curve =
                    Some(Curve::new(source, track.camera, track.size, pixels, drag.stroke, drag.point_limit));
            }
        } else if let Some(source) = drag.source {
            draft.mesh = Some(source);
        }
    } else {
        draft.brushes.strokes.push(drag.stroke);
        draft.brushes.undone.clear();
    }
    draft.changed();
    true
}

pub(super) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect, draft: &Draft, operation: BrushOperation) {
    if let Some(curve) = &draft.brushes.curve {
        curve.overlay(ui, canvas, &ed.camera, ed.canvas, ed.pixels_per_point);
        return;
    }
    let Some(pointer) = ed.pointer.filter(|_| ed.pointer_in_canvas()) else { return };
    let ppp = ed.pixels_per_point;
    let point = pos2(pointer.x / ppp, pointer.y / ppp);
    if !canvas.contains(point) || !matches!(ed.drag, crate::editor::Drag::None) {
        return;
    }
    let [x, y, w, h] = ed.canvas;
    let pane = Rect::from_min_size(pos2(x, y) / ppp, vec2(w, h) / ppp);
    let painter = ui.painter_at(canvas.intersect(pane));
    let carve_color = Color32::from_rgb(237, 112, 104);
    if let Some(drag) = draft.brushes.drag.as_ref().filter(|drag| drag.bore.is_some()) {
        let anchor = drag.stroke.points[0];
        if let Some(at) = ed.camera.project(anchor, ed.canvas_size()) {
            let center = pos2(at.x + x, at.y + y) / ppp;
            let radius = drag.stroke.radius / (ed.camera.world_per_pixel(anchor, h) * ppp);
            let stroke = Stroke::new(1.2, carve_color);
            painter.line_segment([center, point], stroke);
            painter.circle_stroke(center, radius, stroke);
        }
        return;
    }
    if let Some(drag) = draft.brushes.drag.as_ref().filter(|drag| drag.grab_axes.is_some()) {
        let [start, target] = [drag.stroke.points[0], drag.stroke.points[1]];
        let project = |p| ed.camera.project(p, ed.canvas_size()).map(|p| pos2(p.x + x, p.y + y) / ppp);
        if let (Some(start), Some(end)) = (project(start), project(target)) {
            let radius = drag.stroke.radius / (ed.camera.world_per_pixel(target, h) * ppp);
            let stroke = Stroke::new(1.2, ui.visuals().selection.stroke.color);
            painter.line_segment([start, end], stroke);
            painter.circle_stroke(end, radius, stroke);
        }
        return;
    }
    if let Some(drag) = draft.brushes.drag.as_ref().filter(|drag| drag.path.is_some()) {
        let tip = *drag.stroke.points.last().unwrap();
        if let Some(at) = ed.camera.project(tip, ed.canvas_size()) {
            let center = pos2(at.x + x, at.y + y) / ppp;
            let radius = drag.stroke.radius / (ed.camera.world_per_pixel(tip, h) * ppp);
            let color =
                if operation == BrushOperation::Subtract { carve_color } else { ui.visuals().selection.stroke.color };
            if center.distance(point) > 3.0 {
                painter.line_segment([center, point], Stroke::new(1.0, color.gamma_multiply(0.55)));
            }
            painter.circle_stroke(center, radius, Stroke::new(1.2, color));
        }
        return;
    }
    let (origin, dir) = ed.camera.ray(ed.canvas_local(pointer), ed.canvas_size());
    let Some(hit) = surface(draft).and_then(|mesh| mesh.raycast(origin, dir)) else { return };
    let round_limit = draft
        .brushes
        .surface_limit()
        .and_then(|(operation, limit)| (!matches!(operation, BrushOperation::Chisel(_))).then_some(limit));
    let radius = footprint(draft.brushes.radius, round_limit) / (ed.camera.world_per_pixel(hit.point, h) * ppp);
    if !radius.is_finite() || radius <= 0.0 {
        return;
    }
    let color = match operation {
        BrushOperation::Add | BrushOperation::HeightAdd | BrushOperation::Grab | BrushOperation::AddClay => {
            ui.visuals().selection.stroke.color
        }
        BrushOperation::Subtract | BrushOperation::DepthCarve | BrushOperation::Chisel(_) => carve_color,
        BrushOperation::Smooth => ui.visuals().hyperlink_color,
        _ => ui.visuals().text_color(),
    };
    painter.circle_stroke(point, radius, Stroke::new(2.5, Color32::from_black_alpha(150)));
    painter.circle_stroke(point, radius, Stroke::new(1.2, color));
}

#[cfg(test)]
mod tests {
    use super::super::{open_new, open_voxel, schedule, tests::wait_preview};
    use super::*;
    use crate::editor::PointerButton;

    #[test]
    fn voxel_depth_modifier_keeps_the_tip_anchored_in_both_projections() {
        for orthographic in [false, true] {
            let camera = Camera { orthographic, ..Camera::default() };
            let size = Vec2::new(800.0, 600.0);
            let anchor = Vec3::new(0.4, 0.2, 0.8);
            let start = camera.project(anchor, size).unwrap();
            let near = camera.ray(start, size).0;
            let mut path = PathDrag::new(camera, size, start, anchor, near);

            let pushed = path.advance(Vec2::new(25.0, -70.0), true, anchor).unwrap();
            assert!((pushed - anchor).dot(camera.forward()) > 0.25);
            assert!(camera.project(pushed, size).unwrap().distance(start) < 0.01);
            let held = path.advance(Vec2::ZERO, false, anchor).unwrap();
            assert_eq!(held, pushed);
            let sideways = path.advance(Vec2::X * 40.0, false, anchor).unwrap();
            assert!((sideways - pushed).dot(camera.forward()).abs() < 1e-4);
            assert!(camera.project(sideways, size).unwrap().distance(start + Vec2::X * 40.0) < 0.01);
            let pulled = path.advance(Vec2::Y * 70.0, true, anchor).unwrap();
            assert!((pulled - anchor).dot(camera.forward()).abs() < 1e-4);
        }
    }

    #[test]
    fn voxel_depth_carves_a_bent_tunnel_in_one_stroke() {
        let mut ed = Editor::for_tests();
        ed.scene = oxy_doc::Scene::empty();
        open_voxel(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let size = ed.canvas_size();
        let start = size * 0.5;
        let (origin, forward) = ed.camera.ray(start, size);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.brushes.voxel_tool = VoxelTool::CarvePath;
        draft.brushes.radius = 0.18;
        draft.enable_viewport_pages = true;
        let solid = draft.mesh.as_ref().unwrap();
        let hit = solid.raycast(origin, forward).unwrap().point;
        let corner = hit + forward * 0.95;
        assert!(solid.raycast(corner, Vec3::X).is_some());
        let deeper = start - Vec2::Y * (0.95 / (2.0 * ed.camera.world_per_pixel(hit, size.y)));
        let exit = ed.camera.project(corner + Vec3::X * 1.45, size).unwrap();
        let refresh = |ed: &mut Editor| {
            schedule(ed);
            wait_preview(ed);
        };
        ed.pointer_moved(start);
        ed.pointer_down(PointerButton::Primary);
        ed.modifiers.shift = true;
        assert!(ed.pointer_moved(deeper));
        let leg = ed.sdf_draft.as_ref().unwrap().brushes.pending().unwrap();
        assert!(leg.points.last().unwrap().distance(corner) < 1e-4);
        ed.modifiers.shift = false;
        ed.pointer_moved(deeper);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.pending(), Some(leg));
        assert!(ed.pointer_moved(deeper + (exit - start)));
        refresh(&mut ed);
        let two_openings = |mesh: &Mesh| {
            assert!(mesh.raycast(corner, -forward).is_none(), "the entrance should be open");
            assert!(mesh.raycast(corner, Vec3::X).is_none(), "the tunnel should turn and exit the side");
            assert!(mesh.raycast(corner, forward).is_some(), "the rear wall should remain");
        };
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.brushes.strokes.is_empty());
        let pages = draft.live_pages().unwrap();
        assert!(!pages.is_empty());
        assert!(pages.values().all(|(_, mesh)| mesh.raycast(corner, -forward).is_none()));
        assert!(pages.values().all(|(_, mesh)| mesh.raycast(corner, Vec3::X).is_none()));
        assert!(pages.values().any(|(_, mesh)| mesh.raycast(corner, forward).is_some()));
        ed.pointer_released();
        refresh(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert_eq!(draft.brushes.strokes.len(), 1);
        assert_eq!(draft.brushes.strokes[0].operation, BrushOperation::Subtract);
        two_openings(draft.mesh.as_ref().unwrap());

        ed.undo();
        refresh(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().raycast(corner, Vec3::X).is_some());
        ed.redo();
        refresh(&mut ed);
        two_openings(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
        super::super::save_model(&mut ed);
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        ed.scene = oxy_doc::Scene::from_data(saved).unwrap();
        let model = ed.scene.active().sdf_model.as_ref().unwrap();
        let rebuilt = oxy_topo::sdf_model::sculpted_mesh(&model.primitives, &model.brush_strokes, model.resolution)
            .unwrap()
            .unwrap();
        two_openings(&rebuilt);
        open_voxel(&mut ed);
        refresh(&mut ed);
        two_openings(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
    }

    #[test]
    fn voxel_add_clay_draws_off_the_surface_and_reopens_with_the_tunnel() {
        let mut ed = Editor::for_tests();
        ed.scene = oxy_doc::Scene::empty();
        open_voxel(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let size = ed.canvas_size();
        let center = size * 0.5;
        let (front, direction) = ed.camera.ray(center, size);
        let back = front + direction * 10.0;
        let refresh = |ed: &mut Editor| {
            schedule(ed);
            wait_preview(ed);
        };

        ed.pointer_moved(center);
        ed.pointer_down(PointerButton::Primary);
        ed.pointer_moved(center + Vec2::Y * size.y * 0.30);
        ed.pointer_released();
        refresh(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        let base = draft.mesh.as_ref().unwrap().to_data();
        draft.brushes.voxel_tool = VoxelTool::AddClay;
        draft.brushes.radius = 0.19;
        let start = ed.camera.project(Vec3::new(0.70, 0.0, 0.71), size).unwrap();
        let end = Vec2::new(size.x * 0.94, size.y * 0.46);
        let (air, air_ray) = ed.camera.ray(end, size);
        let original = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        assert!(original.raycast(air, air_ray).is_none());
        assert!(original.raycast(front, direction).is_none());
        let grow = |ed: &mut Editor| {
            ed.pointer_moved(start);
            ed.pointer_down(PointerButton::Primary);
            assert!(ed.pointer_moved(end));
            let in_plane = ed.sdf_draft.as_ref().unwrap().brushes.pending().unwrap();
            ed.modifiers.shift = true;
            assert!(ed.pointer_moved(end + Vec2::Y * 60.0));
            ed.modifiers.shift = false;
            refresh(ed);
            let draft = ed.sdf_draft.as_ref().unwrap();
            assert_eq!(draft.brushes.strokes.len(), 1);
            let bent = draft.brushes.pending().unwrap();
            assert_eq!(bent.operation, BrushOperation::AddClay);
            assert!((*bent.points.last().unwrap() - *in_plane.points.last().unwrap()).dot(direction) < -0.25);
            assert!(draft.mesh.as_ref().unwrap().raycast(air, air_ray).is_some());
        };
        grow(&mut ed);
        ed.cancel_drag();
        refresh(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), base);
        // Orbit is still the empty-space action when a stroke has yet to start.
        ed.pointer_moved(end);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.drag.is_none());
        ed.pointer_released();

        grow(&mut ed);
        ed.pointer_released();
        refresh(&mut ed);
        let check = |mesh: &Mesh| {
            assert!(mesh.raycast(front, direction).is_none());
            assert!(mesh.raycast(back, -direction).is_none());
            assert!(mesh.raycast(air, air_ray).is_some());
            assert!(mesh.bounds().max.x > 1.2);
        };
        check(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
        ed.undo();
        refresh(&mut ed);
        let undone = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        assert_eq!(undone.triangle_count(), base.triangles.len());
        assert!(undone.raycast(front, direction).is_none());
        assert!(undone.raycast(air, air_ray).is_none());
        ed.redo();
        refresh(&mut ed);
        check(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
        super::super::save_model(&mut ed);
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        ed.scene = oxy_doc::Scene::from_data(saved).unwrap();
        let model = ed.scene.active().sdf_model.as_ref().unwrap();
        assert_eq!(model.brush_strokes.len(), 2);
        assert_eq!(model.brush_strokes[1].operation, BrushOperation::AddClay);
        let rebuilt = oxy_topo::sdf_model::sculpted_mesh(&model.primitives, &model.brush_strokes, model.resolution)
            .unwrap()
            .unwrap();
        check(&rebuilt);
        open_voxel(&mut ed);
        refresh(&mut ed);
        check(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
    }

    #[test]
    fn voxel_smooth_follows_clay_and_tunnel_rims_and_saves_the_result() {
        let mut ed = Editor::for_tests();
        ed.scene = oxy_doc::Scene::empty();
        open_voxel(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let refresh = |ed: &mut Editor| {
            schedule(ed);
            wait_preview(ed);
        };
        let sweep = |operation, radius, start: Vec3, end| {
            BrushStroke::new(operation, radius, 0.0, (0..=8).map(|i| start.lerp(end, i as f32 / 8.0)).collect())
        };
        let strength = 0.85;
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.brushes.strokes = vec![
            sweep(BrushOperation::Subtract, 0.25, Vec3::Z * 1.25, Vec3::NEG_Z * 1.25),
            sweep(BrushOperation::AddClay, 0.24, Vec3::new(0.76, 0.0, 0.52), Vec3::new(1.65, 0.0, 0.52)),
        ];
        draft.brushes.voxel_tool = VoxelTool::Smooth;
        draft.brushes.radius = 0.22;
        draft.brushes.strength = strength;
        draft.enable_viewport_pages = true;
        draft.changed();
        refresh(&mut ed);

        let depth = |mesh: &Mesh, x| mesh.raycast(Vec3::new(x, 0.0, 5.0), Vec3::NEG_Z).map(|hit| hit.point.z);
        let original = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        let tip = depth(original, 1.55).unwrap();
        let seam = depth(original, 0.67).unwrap();
        let rim = depth(original, 0.28).unwrap();
        let baseline = original.to_data();
        let verify_openings = |mesh: &Mesh| {
            assert!(depth(mesh, 0.0).is_none());
            assert!(mesh.raycast(Vec3::NEG_Z * 5.0, Vec3::Z).is_none());
            assert!((depth(mesh, 1.55).unwrap() - tip).abs() < 1e-4);
        };

        let smooth_at = |ed: &mut Editor, x, z| {
            let size = ed.canvas_size();
            let start = ed.camera.project(Vec3::new(x, -0.09, z), size).unwrap();
            let end = ed.camera.project(Vec3::new(x, 0.09, z), size).unwrap();
            ed.pointer_moved(start);
            ed.pointer_down(PointerButton::Primary);
            assert!(ed.pointer_moved(end));
            refresh(ed);
            let draft = ed.sdf_draft.as_mut().unwrap();
            let pending = draft.brushes.pending().unwrap();
            assert_eq!(pending.operation, BrushOperation::Smooth);
            assert_eq!(pending.amount, strength);
            assert!(pending.points.len() > 1);
            assert!(draft.brushes.drag.as_ref().unwrap().path.is_none());
            assert!(draft.live_pages().is_some_and(|pages| !pages.is_empty()));
        };

        smooth_at(&mut ed, 0.67, seam);
        ed.cancel_drag();
        refresh(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), baseline);

        smooth_at(&mut ed, 0.67, seam);
        ed.pointer_released();
        refresh(&mut ed);
        let joined = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        assert!((depth(joined, 0.67).unwrap() - seam).abs() > 1e-4);
        verify_openings(joined);
        let joined_rim = depth(joined, 0.28).unwrap();
        let joined_seam = depth(joined, 0.67).unwrap();

        smooth_at(&mut ed, 0.28, rim);
        ed.pointer_released();
        refresh(&mut ed);
        let smoothed = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        let smoothed_rim = depth(smoothed, 0.28).unwrap();
        assert!((smoothed_rim - joined_rim).abs() > 1e-4);
        verify_openings(smoothed);
        let verify_smoothed = |mesh: &Mesh| {
            assert!((depth(mesh, 0.28).unwrap() - smoothed_rim).abs() < 1e-5);
            assert!((depth(mesh, 0.67).unwrap() - joined_seam).abs() < 1e-5);
            verify_openings(mesh);
        };

        ed.undo();
        refresh(&mut ed);
        let undone = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        assert!((depth(undone, 0.28).unwrap() - joined_rim).abs() < 1e-5);
        assert!((depth(undone, 0.67).unwrap() - joined_seam).abs() < 1e-5);
        verify_openings(undone);
        ed.redo();
        refresh(&mut ed);
        verify_smoothed(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
        super::super::save_model(&mut ed);
        let save = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = oxy_doc::Scene::from_data(oxy_doc::format::decode(&save).unwrap()).unwrap();
        let model = ed.scene.active().sdf_model.as_ref().unwrap();
        assert_eq!(model.brush_strokes.len(), 4);
        assert!(model.brush_strokes[2..].iter().all(|stroke| stroke.operation == BrushOperation::Smooth));
        let rebuilt = oxy_topo::sdf_model::sculpted_mesh(&model.primitives, &model.brush_strokes, model.resolution)
            .unwrap()
            .unwrap();
        verify_smoothed(&rebuilt);
        open_voxel(&mut ed);
        refresh(&mut ed);
        verify_smoothed(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap());
    }

    #[test]
    fn grab_volume_uses_one_drag_and_saves_the_field_edit() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let start = ed.canvas_size() * 0.5;
        let draft = ed.sdf_draft.as_mut().unwrap();
        let original = draft.mesh.as_ref().unwrap().to_data();
        draft.brushes.tool = Some(BrushOperation::Grab);
        draft.brushes.radius = 0.48;

        let redraw = |ed: &mut Editor| {
            schedule(ed);
            wait_preview(ed);
        };
        let pull = |ed: &mut Editor| {
            ed.pointer_moved(start);
            ed.pointer_down(PointerButton::Primary);
            assert!(ed.pointer_moved(start + Vec2::X * 900.0));
            redraw(ed);
            let draft = ed.sdf_draft.as_ref().unwrap();
            assert!(draft.brushes.strokes.is_empty());
            let pending = draft.brushes.pending().unwrap();
            assert_eq!(pending.operation, BrushOperation::Grab);
            assert!(pending.valid());
            assert!((pending.points[1].distance(pending.points[0]) - 0.24).abs() < 1e-5);
            assert_ne!(draft.mesh.as_ref().unwrap().to_data(), original);
        };
        pull(&mut ed);
        ed.cancel_drag();
        redraw(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), original);

        pull(&mut ed);
        ed.pointer_moved(start);
        ed.pointer_released();
        redraw(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.strokes.is_empty());

        pull(&mut ed);
        ed.pointer_released();
        redraw(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.strokes.len(), 1);
        ed.undo();
        redraw(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), original);
        ed.redo();
        redraw(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        let stroke = draft.brushes.strokes[0].clone();
        assert_ne!(draft.mesh.as_ref().unwrap().to_data(), original);
        super::super::save_model(&mut ed);
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        ed.scene = oxy_doc::Scene::from_data(saved).unwrap();
        super::super::open(&mut ed);
        redraw(&mut ed);
        let reopened = ed.sdf_draft.as_ref().unwrap();
        assert_eq!(reopened.brushes.strokes, [stroke]);
        assert_ne!(reopened.mesh.as_ref().unwrap().to_data(), original);
    }

    #[test]
    fn volume_mask_uses_draft_history_and_reopens_without_baking_mesh_weights() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let center = ed.canvas_size() * 0.5;
        let base = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        ed.sdf_draft.as_mut().unwrap().brushes.tool = Some(BrushOperation::PaintMask);
        let repaint = |ed: &mut Editor| {
            ed.pointer_moved(center);
            ed.pointer_down(PointerButton::Primary);
            ed.pointer_released();
            schedule(ed);
            wait_preview(ed);
        };
        repaint(&mut ed);
        let painted = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        assert_eq!(painted.positions, base.positions);
        assert_eq!(painted.triangles, base.triangles);
        assert!(painted.mask.contains(&1.0));

        ed.sdf_draft.as_mut().unwrap().brushes.erase_mask = true;
        repaint(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().mask.iter().all(|&weight| weight == 0.0));
        ed.undo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), painted);

        super::super::save_model(&mut ed);
        assert!(ed.scene.active().mesh.mask.iter().all(|&weight| weight == 0.0));
        let encoded = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = oxy_doc::Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap();
        super::super::open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert!(draft.target.is_some());
        assert_eq!(draft.mesh.as_ref().unwrap().to_data(), painted);
        super::super::bake(&mut ed);
        assert!(ed.scene.active().mesh.mask.iter().all(|&weight| weight == 0.0));
        assert!(ed.scene.active().sdf_model.is_none());
    }

    #[test]
    fn volume_curve_edits_remain_previews_until_applied_and_undo_as_one_stroke() {
        exercise_limited_curve(BrushOperation::DepthCarve);
    }

    #[test]
    fn chisel_curve_rebuilds_surface_frames_and_commits_as_one_stroke() {
        exercise_limited_curve(BrushOperation::Chisel(ChiselProfile::VGroove));
    }

    #[test]
    fn height_limited_curve_keeps_its_height_when_repositioned() {
        exercise_limited_curve(BrushOperation::HeightAdd);
    }

    fn exercise_limited_curve(operation: BrushOperation) {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let start = ed.canvas_size() * 0.5 - Vec2::X * 56.0;
        let draft = ed.sdf_draft.as_mut().unwrap();
        let original = draft.mesh.as_ref().unwrap().to_data();
        draft.brushes.tool = Some(if operation.is_additive() { BrushOperation::Add } else { BrushOperation::Subtract });
        draft.brushes.height_controlled = true;
        draft.brushes.depth_controlled = true;
        if let BrushOperation::Chisel(profile) = operation {
            draft.brushes.chisel = Some(profile);
        }
        draft.brushes.draw_curve = true;

        let draw = |ed: &mut Editor| {
            ed.pointer_moved(start);
            ed.pointer_down(PointerButton::Primary);
            assert!(ed.pointer_moved(start + Vec2::X * 108.0));
            ed.pointer_released();
            schedule(ed);
            wait_preview(ed);
            let draft = ed.sdf_draft.as_ref().unwrap();
            let pending = draft.brushes.pending().unwrap();
            assert_eq!(pending.operation, operation);
            assert!(pending.valid());
            assert!(draft.brushes.strokes.is_empty());
            assert!(!draft.ready());
            assert_ne!(draft.mesh.as_ref().unwrap().to_data(), original);
            pending
        };

        let before = draw(&mut ed);
        ed.pointer_moved(start);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.holding_curve());
        assert!(ed.pointer_moved(start + Vec2::Y * 32.0));
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        let edited = draft.brushes.pending().unwrap();
        assert_ne!(before.points, edited.points);
        assert_eq!(before.surface_limit(), edited.surface_limit());
        assert!(edited.valid());
        if matches!(operation, BrushOperation::Chisel(_)) {
            assert_ne!(before.normals, edited.normals);
        }
        super::super::save_model(&mut ed);
        assert!(!ed.history.can_undo(), "save waits for the user to apply the curve");
        ed.cancel_drag();
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), original);
        schedule(&mut ed);
        wait_preview(&mut ed);

        let accepted = draw(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        finish_curve(draft, true);
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().ready());
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.strokes, std::slice::from_ref(&accepted));
        ed.undo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert!(draft.brushes.strokes.is_empty());
        assert_eq!(draft.mesh.as_ref().unwrap().to_data(), original);
        ed.redo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.strokes, [accepted]);
    }

    #[test]
    fn limited_carve_keeps_the_starting_surface_and_serializes_with_the_draft() {
        exercise_limited_stroke(BrushOperation::DepthCarve);
    }

    #[test]
    fn limited_add_uses_the_starting_surface_and_serializes_with_the_draft() {
        exercise_limited_stroke(BrushOperation::HeightAdd);
    }

    fn exercise_limited_stroke(operation: BrushOperation) {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let pixel = ed.canvas_size() * 0.5;
        let (origin, dir) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
        let draft = ed.sdf_draft.as_mut().unwrap();
        let hit = draft.mesh.as_ref().unwrap().raycast(origin, dir).unwrap();
        let base = draft.mesh.as_ref().unwrap().positions.clone();
        draft.brushes.tool = Some(if operation.is_additive() { BrushOperation::Add } else { BrushOperation::Subtract });
        draft.brushes.height_controlled = true;
        draft.brushes.depth_controlled = true;
        draft.brushes.radius = 0.32;
        draft.brushes.depth = 0.12;
        draft.brushes.height = 0.12;
        let draw = |ed: &mut Editor| {
            ed.pointer_moved(pixel);
            ed.pointer_down(PointerButton::Primary);
            let drag = ed.sdf_draft.as_ref().unwrap().brushes.drag.as_ref().unwrap();
            assert_eq!(drag.stroke.operation, operation);
            let offset = drag.stroke.points[0] - hit.point;
            assert!((offset.length() - 0.20).abs() < 1e-5);
            assert_eq!(offset.dot(hit.normal) < 0.0, operation.is_additive());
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
        assert!((stroke.surface_limit().unwrap() - 0.12).abs() < 1e-6);
        let edited = draft.mesh.as_ref().unwrap().raycast(origin, dir).unwrap();
        let expected = if operation.is_additive() { -0.12 } else { 0.12 };
        assert!((edited.t - hit.t - expected).abs() < 0.04);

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
