use egui::{Color32, CursorIcon, DragValue, Event, Painter, PointerButton, Pos2, Rect, Response, Stroke, Ui, vec2};
use glam::{DAffine2, Vec2};
use oxy_topo::uv_edit::IslandTransform;

use super::{
    edges::UvCanvas,
    snapping::{Selection, Snap},
};
use crate::widgets::{self, Icon};

pub(super) fn primary_release(response: &Response) -> Option<(Pos2, egui::Modifiers)> {
    // Capture the drop point and modifiers even if the mouse or a modifier key
    // changed again before egui processed this frame.
    response.ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => {
                Some((*pos, *modifiers))
            }
            _ => None,
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Move,
    Rotate,
    Scale,
}

const ARM: f32 = 52.;
const RADIUS: f32 = 40.;
const GRIP: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    Center,
    U,
    V,
    Ring,
}

#[derive(Clone, Copy)]
struct Gizmo {
    center: Pos2,
    // Turn handles inward near the canvas edges. Keep that choice during a drag.
    u: egui::Vec2,
    v: egui::Vec2,
}

impl Gizmo {
    fn new(center: Pos2, rect: Rect) -> Self {
        let u = if rect.right() - center.x < ARM + GRIP { -ARM } else { ARM };
        let v = if center.y - rect.top() < ARM + GRIP { ARM } else { -ARM };
        Self { center, u: vec2(u, 0.), v: vec2(0., v) }
    }

    fn hit(self, tool: Tool, pos: Pos2) -> Option<Handle> {
        let d = pos - self.center;
        if tool == Tool::Rotate {
            return ((d.length() - RADIUS).abs() <= 6.).then_some(Handle::Ring);
        }
        if d.x.abs().max(d.y.abs()) <= GRIP {
            return Some(Handle::Center);
        }
        for (axis, handle) in [(self.u, Handle::U), (self.v, Handle::V)] {
            let distance = super::edges::edge_distance_sq([self.center, self.center + axis], pos);
            if distance <= 25. || (d - axis).length_sq() <= GRIP * GRIP {
                return Some(handle);
            }
        }
        None
    }

    fn paint(self, painter: &Painter, tool: Tool, hot: Option<Handle>) {
        let dark = Color32::from_black_alpha(220);
        let color = |handle, normal| if hot == Some(handle) { Color32::WHITE } else { normal };
        let accent = Color32::from_rgb(255, 187, 66);
        let tip = |end: Pos2, direction: egui::Vec2, fill| {
            let base = end - 11. * direction;
            let side = 5.5 * direction.rot90();
            painter.add(egui::Shape::convex_polygon(vec![end, base + side, base - side], fill, Stroke::new(1., dark)));
        };
        let square = |p, size, fill| {
            painter.rect(
                Rect::from_center_size(p, egui::Vec2::splat(size)),
                1.5,
                fill,
                Stroke::new(1.5, dark),
                egui::StrokeKind::Outside,
            );
        };
        if tool == Tool::Rotate {
            let ring = color(Handle::Ring, accent);
            painter.circle_stroke(self.center, RADIUS, Stroke::new(4.5, dark));
            painter.circle_stroke(self.center, RADIUS, Stroke::new(2.5, ring));
            for sign in [-1., 1.] {
                tip(self.center + sign * vec2(5., -RADIUS), vec2(sign, 0.), ring);
            }
            painter.circle(self.center, 2.5, ring, Stroke::new(1., dark));
            return;
        }
        for (handle, axis, tint) in [
            (Handle::U, self.u, Color32::from_rgb(255, 103, 92)),
            (Handle::V, self.v, Color32::from_rgb(108, 222, 132)),
        ] {
            let end = self.center + axis;
            let fill = color(handle, tint);
            let line = [self.center, end];
            painter.line_segment(line, Stroke::new(4.5, dark));
            painter.line_segment(line, Stroke::new(2.5, fill));
            if tool == Tool::Move {
                tip(end + axis.normalized() * 4., axis.normalized(), fill);
            } else {
                square(end, 11., fill);
            }
        }
        let fill = color(Handle::Center, accent);
        if tool == Tool::Move {
            painter.circle(self.center, 6., fill, Stroke::new(1.5, dark));
        } else {
            square(self.center, 12., fill);
        }
    }
}

struct Drag {
    start: Pos2,
    gizmo: Gizmo,
    handle: Handle,
    preview: DAffine2,
}

impl Drag {
    fn update(&mut self, tool: Tool, point: Pos2, pivot: Vec2, view_scale: f32) {
        let d = point - self.start;
        let mut transform = IslandTransform { pivot, ..Default::default() };
        match tool {
            Tool::Move => {
                let delta = Vec2::new(d.x, -d.y) / view_scale;
                transform.translation = match self.handle {
                    Handle::U => Vec2::X * delta.x,
                    Handle::V => Vec2::Y * delta.y,
                    _ => delta,
                };
            }
            Tool::Rotate => {
                let uv = |p: Pos2| Vec2::new(p.x - self.gizmo.center.x, self.gizmo.center.y - p.y);
                let (a, b) = (uv(self.start), uv(point));
                if b.length_squared() < 1. {
                    return;
                }
                transform.angle = a.perp_dot(b).atan2(a.dot(b));
            }
            Tool::Scale => {
                let factor = |ratio: f32| (1. + ratio).clamp(0.001, 1_000.);
                let scale = match self.handle {
                    Handle::U => Vec2::new(factor(d.x / self.gizmo.u.x), 1.),
                    Handle::V => Vec2::new(1., factor(d.y / self.gizmo.v.y)),
                    _ => Vec2::splat(factor((d.x - d.y) / ARM)),
                };
                let pivot = pivot.as_dvec2();
                let scale = scale.as_dvec2();
                self.preview = DAffine2::from_scale_angle_translation(scale, 0., pivot - scale * pivot);
                return;
            }
        }
        self.preview = transform.affine();
    }
}

#[derive(Default)]
pub(super) struct IslandEditor {
    tool: Option<Tool>,
    values: IslandTransform,
    drag: Option<Drag>,
    snap: Snap,
    acquired: bool,
    pub(super) live_unwrap: bool,
    pub(super) proportional: super::proportional::Settings,
    pub(super) bounds: bool,
    pub(super) pivot: super::pivot::Mode,
    pub(super) command: Option<super::remap::Command>,
}

impl IslandEditor {
    pub(super) fn neighbors(&self) -> bool {
        self.live_unwrap || self.proportional.enabled
    }

    pub(super) fn shortcut(&mut self, key: char) -> bool {
        let tool = match key {
            'w' => Tool::Move,
            'e' => Tool::Scale,
            'r' => Tool::Rotate,
            _ => return false,
        };
        if self.drag.is_none() && self.tool != Some(tool) {
            self.cancel();
            self.tool = Some(tool);
        }
        true
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.acquired = false;
        self.values = IslandTransform::default();
    }

    pub(super) fn active(&self) -> bool {
        self.tool.is_some()
    }

    pub(super) fn snapping(&self) -> bool {
        self.tool == Some(Tool::Move) && self.snap.enabled()
    }

    pub(super) fn paint_grid(&self, painter: &Painter, view: &UvCanvas) {
        if self.tool == Some(Tool::Move) {
            self.snap.paint_grid(painter, view);
        }
    }

    pub(super) fn show_cursor(&self) -> bool {
        self.pivot == super::pivot::Mode::Cursor || (self.tool == Some(Tool::Move) && self.snap.cursor())
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, pivot: Option<Vec2>, selection: &Selection<'_>) -> Option<DAffine2> {
        let mut snapped = None;
        ui.horizontal_wrapped(|ui| {
            ui.menu_button("Transform…", |ui| {
                self.pivot.controls(ui);
                self.proportional.controls(ui, &mut self.live_unwrap);
                for (label, axis) in [("Flip U", 0), ("Flip V", 1)] {
                    if ui
                        .add_enabled(pivot.is_some() && !selection.pinned(), egui::Button::new(label))
                        .on_disabled_hover_text("Select unpinned UVs to mirror")
                        .clicked()
                    {
                        self.command = Some(super::remap::Command::Flip(axis));
                        ui.close();
                    }
                }
                ui.separator();
                ui.label("Round to pixels");
                ui.horizontal(|ui| {
                    for (n, label) in self.snap.texture.iter_mut().zip(["W ", "H "]) {
                        ui.add(DragValue::new(n).range(1..=65536).prefix(label).suffix(" px"));
                    }
                });
                ui.horizontal(|ui| {
                    for (centers, label) in [(false, "To corners"), (true, "To centers")] {
                        if ui
                            .add_enabled(pivot.is_some() && !selection.pinned(), egui::Button::new(label))
                            .on_disabled_hover_text("Select unpinned UVs")
                            .clicked()
                        {
                            self.command = Some(super::remap::Command::Pixels {
                                size: self.snap.texture,
                                centers,
                                bounds: self.bounds,
                            });
                            ui.close();
                        }
                    }
                });
                ui.separator();
                ui.checkbox(&mut self.bounds, "Constrain to Image Bounds")
                    .on_hover_text("Keep transforms in the 0–1 tile. Deselect pinned points to move.");
            });
            for (tool, icon, hint) in [
                (Tool::Move, Icon::Pan, "Move UVs (W) · Drag an arrow or the center"),
                (Tool::Scale, Icon::Frame, "Scale UVs (E) · Drag an axis box or the center for uniform scale"),
                (Tool::Rotate, Icon::Orbit, "Rotate UVs (R) · Drag the ring"),
            ] {
                if widgets::icon_button(ui, icon, self.tool == Some(tool), true, hint).clicked() {
                    self.tool = (self.tool != Some(tool)).then_some(tool);
                    self.cancel();
                }
            }
            if self.tool == Some(Tool::Move) {
                snapped = self.snap.controls(ui, selection, pivot);
            }
            if ui.checkbox(&mut self.live_unwrap, "Live Unwrap").on_hover_text(
                "Relax nearby UVs as you transform points, edges or faces. Pins stay fixed. Pinned shells cannot move.",
            ).changed() && self.live_unwrap{self.proportional.enabled=false;}
        });

        let tool = self.tool?;
        // Keep the canvas stationary between the first and second click.
        if pivot.is_none() {
            self.cancel();
        }
        let mut preview = false;
        ui.horizontal_wrapped(|ui| {
            if pivot.is_none() || (tool == Tool::Move && self.snap.blocked(selection)) {
                ui.disable();
            }
            match tool {
                Tool::Move => {
                    ui.add(DragValue::new(&mut self.values.translation.x).speed(0.005).prefix("U ").max_decimals(5));
                    ui.add(DragValue::new(&mut self.values.translation.y).speed(0.005).prefix("V ").max_decimals(5));
                }
                Tool::Rotate => {
                    let mut degrees = self.values.angle.to_degrees();
                    if ui.add(DragValue::new(&mut degrees).speed(0.5).suffix("°").max_decimals(2)).changed() {
                        self.values.angle = (degrees % 360.0).to_radians();
                    }
                }
                Tool::Scale => {
                    ui.add(
                        DragValue::new(&mut self.values.scale)
                            .speed(0.01)
                            .range(0.001..=1_000.0)
                            .suffix("×")
                            .max_decimals(4),
                    );
                }
            }
            preview = ui.add_enabled(!self.values.is_identity(), egui::Button::new("Transform")).clicked();
        });
        if snapped.is_some() {
            return snapped.map(|t| selection.limit(t, self.bounds));
        }
        let pivot = pivot?;
        preview.then(|| {
            let mut transform = std::mem::take(&mut self.values);
            transform.pivot = pivot;
            selection.limit(
                transform.affine(),
                self.bounds && (self.pivot != super::pivot::Mode::Individual || tool == Tool::Move),
            )
        })
    }

    // Capture on press, before the pointer can cross a handle. The caller
    // must also suppress selection on the release frame of a captured drag.
    pub(super) fn gesture(
        &mut self,
        response: &Response,
        view: &UvCanvas,
        pivot: Vec2,
        release: Option<Pos2>,
        selection: &Selection<'_>,
    ) -> (bool, Option<DAffine2>) {
        let Some(tool) = self.tool else { return (false, None) };
        let gizmo = Gizmo::new(view.screen(pivot), response.rect);
        self.acquired = false;
        let blocked = tool == Tool::Move && self.snap.blocked(selection);
        if blocked && response.hover_pos().is_some_and(|p| gizmo.hit(tool, p).is_some()) {
            response.clone().on_hover_text("Snapping holds pinned UVs fixed. Deselect or unpin them to move.");
        }
        if response.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.cancel();
            return (true, None);
        }
        if (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
            && let Some((start, keys)) = response.ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers } => {
                        Some((*pos, *modifiers))
                    }
                    _ => None,
                })
            })
            && !keys.shift
            && !keys.ctrl
            && !keys.command
            && let Some(handle) = gizmo.hit(tool, start)
        {
            self.drag = Some(Drag { start, gizmo, handle, preview: DAffine2::IDENTITY });
        }
        let Some(drag) = &mut self.drag else { return (false, None) };
        let stopped = response.drag_stopped_by(PointerButton::Primary);
        if (response.dragged_by(PointerButton::Primary) || stopped)
            && let Some(pos) = release.filter(|_| stopped).or_else(|| response.interact_pointer_pos())
        {
            if blocked {
                drag.preview = DAffine2::IDENTITY;
            } else {
                drag.update(tool, pos, pivot, view.scale);
                if tool == Tool::Move
                    && let Some(mut delta) =
                        self.snap.translation(selection, pivot, drag.preview.translation, 12. / f64::from(view.scale))
                {
                    match drag.handle {
                        Handle::U => delta.y = 0.,
                        Handle::V => delta.x = 0.,
                        _ => {}
                    }
                    drag.preview = DAffine2::from_translation(delta);
                    self.acquired = true;
                }
            }
        }
        drag.preview = selection
            .limit(drag.preview, self.bounds && (self.pivot != super::pivot::Mode::Individual || tool == Tool::Move));
        if stopped || !response.is_pointer_button_down_on() || release.is_some() {
            let preview = drag.preview;
            self.drag = None;
            return (true, (stopped && preview != DAffine2::IDENTITY).then_some(preview));
        }
        (true, None)
    }

    pub(super) fn paint(&self, painter: &Painter, response: &Response, center: Pos2) {
        let Some(tool) = self.tool else { return };
        let mut gizmo = Gizmo::new(center, response.rect);
        let hot = if let Some(drag) = &self.drag {
            gizmo = Gizmo { center, ..drag.gizmo };
            Some(drag.handle)
        } else {
            response.hover_pos().and_then(|pos| gizmo.hit(tool, pos))
        };
        if hot.is_some() {
            response.ctx.set_cursor_icon(CursorIcon::Grab);
        }
        gizmo.paint(painter, tool, hot);
        if self.acquired {
            painter.circle_stroke(center, 10., Stroke::new(2., super::PROPOSED_COLOR));
        }
    }

    pub(super) fn live_transform(&self) -> Option<DAffine2> {
        self.drag.as_ref().map(|drag| drag.preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gizmo() -> Gizmo {
        Gizmo::new(Pos2::new(100., 100.), Rect::from_min_max(Pos2::ZERO, Pos2::new(200., 200.)))
    }

    #[test]
    fn only_visible_handles_capture_the_press() {
        let g = gizmo();
        for tool in [Tool::Move, Tool::Scale] {
            assert_eq!(g.hit(tool, g.center), Some(Handle::Center));
            assert_eq!(g.hit(tool, g.center + g.u), Some(Handle::U));
            assert_eq!(g.hit(tool, g.center + g.v), Some(Handle::V));
            assert_eq!(g.hit(tool, g.center + vec2(20., -20.)), None);
            assert_eq!(g.hit(tool, g.center - g.u), None);
        }
        assert_eq!(g.hit(Tool::Rotate, g.center), None);
        assert_eq!(g.hit(Tool::Rotate, g.center - vec2(RADIUS, 0.)), Some(Handle::Ring));
        let corner = Gizmo::new(Pos2::new(190., 15.), Rect::from_min_max(Pos2::ZERO, Pos2::new(200., 200.)));
        assert_eq!(corner.hit(Tool::Scale, corner.center + vec2(-ARM, 0.)), Some(Handle::U));
        assert_eq!(corner.hit(Tool::Move, corner.center + vec2(0., ARM)), Some(Handle::V));
    }

    #[test]
    fn axes_ignore_perpendicular_motion_and_center_grips_use_both_axes() {
        let g = gizmo();
        let pivot = Vec2::splat(0.5);
        let uv = pivot + Vec2::new(0.25, 0.125);
        let apply = |tool, handle, delta| {
            let start = g.center
                + match handle {
                    Handle::Center => egui::Vec2::ZERO,
                    Handle::U => g.u,
                    Handle::V => g.v,
                    Handle::Ring => vec2(RADIUS, 0.),
                };
            let mut drag = Drag { start, gizmo: g, handle, preview: DAffine2::IDENTITY };
            drag.update(tool, start + delta, pivot, 200.);
            drag.preview.transform_point2(uv.as_dvec2()).as_vec2()
        };
        let delta = vec2(50., 25.);
        assert_eq!(apply(Tool::Move, Handle::Center, delta), uv + Vec2::new(0.25, -0.125));
        assert_eq!(apply(Tool::Move, Handle::U, delta), uv + Vec2::X * 0.25);
        assert_eq!(apply(Tool::Move, Handle::V, delta), uv - Vec2::Y * 0.125);
        assert_eq!(apply(Tool::Scale, Handle::Center, g.u), pivot + (uv - pivot) * 2.);
        assert_eq!(apply(Tool::Scale, Handle::U, g.u + g.v), uv + Vec2::X * 0.25);
        assert_eq!(apply(Tool::Scale, Handle::V, g.u + g.v), uv + Vec2::Y * 0.125);
        assert_eq!(apply(Tool::Rotate, Handle::Ring, vec2(-RADIUS, -RADIUS)), pivot + Vec2::new(-0.125, 0.25));
    }
}
