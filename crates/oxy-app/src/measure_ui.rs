//! Read-only viewport measurements on editable meshes.
use crate::editor::{Drag, Editor, PointerButton};
use crate::keymap::{NavAction, NavButton};
use crate::settings::Units;
use egui::{Color32, FontId, Pos2, Rect, Stroke, Ui, pos2, vec2};
use glam::{Vec2, Vec3};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Distance,
    Angle,
}

impl Mode {
    fn point_count(self) -> usize {
        match self {
            Self::Distance => 2,
            Self::Angle => 3,
        }
    }
}

#[derive(Default)]
pub(crate) struct Measure {
    mode: Mode,
    pub(crate) points: Vec<Vec3>,
    pub(crate) snap_vertex: bool,
}

impl Measure {
    fn add(&mut self, point: Vec3) {
        if self.points.len() == self.mode.point_count() {
            self.points.clear();
        }
        self.points.push(point);
    }

    fn reading(&self, units: Units, mm_per_unit: f32) -> Option<(String, String)> {
        match (self.mode, self.points.as_slice()) {
            (Mode::Distance, [a, b]) => {
                let (factor, suffix) = match units {
                    Units::Metric => (1.0, "mm"),
                    Units::Imperial => (1.0 / 25.4, "in"),
                };
                let offset = (b.as_dvec3() - a.as_dvec3()) * f64::from(mm_per_unit) * factor;
                let length = format!("{:.3} {suffix}", offset.length());
                let axes = format!("X {:+.3}  Y {:+.3}  Z {:+.3} {suffix}", offset.x, offset.y, offset.z);
                Some((length, axes))
            }
            (Mode::Angle, [a, b, c]) => {
                let from = (a.as_dvec3() - b.as_dvec3()).try_normalize()?;
                let to = (c.as_dvec3() - b.as_dvec3()).try_normalize()?;
                let angle = from.cross(to).length().atan2(from.dot(to)).to_degrees();
                Some((format!("{angle:.2}°"), "Angle at B".into()))
            }
            _ => None,
        }
    }

    fn prompt(&self) -> &'static str {
        match (self.mode, self.points.len()) {
            (_, 0) => "Click the starting point A.",
            (Mode::Distance, 1) => "Click the endpoint B.",
            (Mode::Angle, 1) => "Click B at the corner of the angle.",
            (Mode::Angle, 2) => "Click the endpoint C.",
            _ => "Click another point to start a new measurement.",
        }
    }
}

pub(crate) fn open(ed: &mut Editor) {
    ed.pointer_up();
    ed.measure.get_or_insert_with(Measure::default);
}

fn available(ed: &Editor) -> bool {
    !ed.show_welcome
        && ed.viewing_shot().is_none()
        && ed.oxymorph_comparison().is_none()
        && ed.preview_in_place().is_none()
        && ed.svg_draft.is_none()
        && ed.primitive_edit.is_none()
        && ed.insert_preview.is_none()
        && ed.extract_preview.is_none()
        && ed.spheres.is_none()
        && ed.tube.is_none()
        && ed.part_placement.is_none()
}

pub(crate) fn active(ed: &Editor) -> bool {
    ed.measure.is_some() && available(ed)
}

pub(crate) fn pointer_down(ed: &mut Editor, pixel: Vec2, button: PointerButton) -> bool {
    if button != PointerButton::Primary || !active(ed) || !ed.pointer_in_canvas() {
        return false;
    }
    if let Some(nav) = ed.keymap.nav_action(NavButton::Left, ed.active_modifiers()) {
        ed.drag = ed.drag_for_nav(Some(nav), button);
        return true;
    }
    let (origin, direction) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
    let Some((piece, hit)) = ed.pick_piece(origin, direction) else {
        ed.drag = ed.drag_for_nav(Some(NavAction::Orbit), button);
        return true;
    };
    let measure = ed.measure.as_ref().unwrap();
    let point = if measure.snap_vertex {
        let mesh = &ed.scene.pieces[piece].mesh;
        mesh.triangles[hit.triangle as usize]
            .map(|vertex| mesh.positions[vertex as usize])
            .into_iter()
            .min_by(|a, b| a.distance_squared(hit.point).total_cmp(&b.distance_squared(hit.point)))
            .unwrap()
    } else {
        hit.point
    };
    ed.drag = Drag::None;
    ed.measure.as_mut().unwrap().add(point);
    true
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if ed.measure.is_none() {
        return;
    }
    let is_available = available(ed);
    let (units, scale) = (ed.units, ed.print_scale_mm_per_unit);
    let state = ed.measure.as_mut().unwrap();
    let mut open = true;
    egui::Window::new("Measure")
        .open(&mut open)
        .default_pos(pos2(104.0, 148.0))
        .default_width(264.0)
        .resizable(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let previous = state.mode;
                ui.selectable_value(&mut state.mode, Mode::Distance, "Distance");
                ui.selectable_value(&mut state.mode, Mode::Angle, "Angle");
                if previous != state.mode {
                    state.points.clear();
                }
            });
            ui.checkbox(&mut state.snap_vertex, "Snap to vertex")
                .on_hover_text("Pick the nearest vertex of the clicked triangle.");
            ui.separator();
            let reading = state.reading(units, scale);
            if let Some((value, detail)) = &reading {
                ui.heading(value);
                ui.monospace(detail);
            }
            if !is_available {
                ui.label("Return to the editable mesh to pick points.");
            } else if state.points.len() == state.mode.point_count() && reading.is_none() {
                ui.label("Pick angle endpoints away from B.");
            } else {
                ui.label(state.prompt());
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!state.points.is_empty(), egui::Button::new("Remove last")).clicked() {
                    state.points.pop();
                }
                if ui.add_enabled(!state.points.is_empty(), egui::Button::new("Clear")).clicked() {
                    state.points.clear();
                }
                if let Some((value, detail)) = reading
                    && ui.button("Copy").clicked()
                {
                    ctx.copy_text(format!("{value}\n{detail}"));
                }
            });
        });
    if !open {
        ed.measure = None;
    }
}

pub(crate) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect) {
    let Some(state) = ed.measure.as_ref().filter(|_| available(ed)) else { return };
    let ppp = ed.pixels_per_point;
    let full = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    if let Some(pos) = ed.pointer
        && canvas.contains(pos2(pos.x / ppp, pos.y / ppp))
        && !ui.ctx().is_pointer_over_egui()
        && matches!(ed.drag, Drag::None)
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    let reading = state.reading(ed.units, ed.print_scale_mm_per_unit);
    let panes = crate::split_view::pane_rects(ed.split, full, ed.split_ratio);
    let count = if ed.split.is_split() { 2 } else { 1 };
    for (camera, [x, y, width, height]) in ed.pane_cameras().into_iter().zip(panes).take(count) {
        let pane = Rect::from_min_size(pos2(x, y) / ppp, vec2(width, height) / ppp);
        let painter = ui.painter_at(canvas.intersect(pane));
        let points: Vec<Option<Pos2>> = state
            .points
            .iter()
            .map(|&point| camera.project(point, Vec2::new(width, height)).map(|p| pos2(p.x + x, p.y + y) / ppp))
            .collect();
        let accent = ui.visuals().selection.stroke.color;
        let shadow = Color32::from_black_alpha(200);
        for segment in points.windows(2) {
            if let [Some(a), Some(b)] = segment {
                painter.line_segment([*a, *b], Stroke::new(5.0, shadow));
                painter.line_segment([*a, *b], Stroke::new(2.0, accent));
            }
        }
        for (point, letter) in points.iter().zip(["A", "B", "C"]) {
            if let Some(point) = point.filter(|point| pane.contains(*point)) {
                painter.circle_filled(point, 5.0, shadow);
                painter.circle_filled(point, 3.0, accent);
                badge(&painter, point + vec2(7.0, -20.0), letter);
            }
        }
        let label_at = match points.as_slice() {
            [Some(a), Some(b)] if state.mode == Mode::Distance => Some(a.lerp(*b, 0.5)),
            [_, Some(b), _] => Some(*b),
            _ => None,
        };
        if let (Some(at), Some((value, _))) = (label_at, &reading)
            && pane.contains(at)
        {
            badge(&painter, at + vec2(8.0, 8.0), value);
        }
    }
}

fn badge(painter: &egui::Painter, at: Pos2, text: &str) {
    let label = painter.layout_no_wrap(text.into(), FontId::monospace(12.0), Color32::WHITE);
    let pad = vec2(4.0, 2.0);
    let size = label.size() + 2.0 * pad;
    let clip = painter.clip_rect();
    let limit = clip.max - size;
    let pos = pos2(at.x.min(limit.x).max(clip.min.x), at.y.min(limit.y).max(clip.min.y));
    painter.rect_filled(Rect::from_min_size(pos, size), 3.0, Color32::from_black_alpha(225));
    painter.galley(pos + pad, label, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_reads_project_scale_and_signed_axes() {
        let mut state = Measure::default();
        state.add(Vec3::ZERO);
        state.add(Vec3::new(3.0, -4.0, 0.0));
        assert_eq!(
            state.reading(Units::Metric, 2.54),
            Some(("12.700 mm".into(), "X +7.620  Y -10.160  Z +0.000 mm".into()))
        );
        assert_eq!(state.reading(Units::Imperial, 2.54).unwrap().0, "0.500 in");
        state.add(Vec3::X);
        assert_eq!(state.points, [Vec3::X]);
        assert!(state.reading(Units::Imperial, 2.54).is_none());
    }

    #[test]
    fn angle_uses_middle_point_and_rejects_zero_length_arms() {
        let mut state = Measure { mode: Mode::Angle, ..Default::default() };
        state.add(Vec3::X);
        state.add(Vec3::ZERO);
        state.add(Vec3::Y);
        assert_eq!(state.reading(Units::Metric, 1.0).unwrap().0, "90.00°");
        state.points[2] = -Vec3::X;
        assert_eq!(state.reading(Units::Imperial, 1.0).unwrap().0, "180.00°");
        state.points[2] = Vec3::ZERO;
        assert!(state.reading(Units::Metric, 1.0).is_none());
    }
}
