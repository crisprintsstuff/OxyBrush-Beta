//! Point merge controls and a UV-space cursor independent of the mouse.
use egui::{Color32, DragValue, Painter, PointerButton, Response, Stroke, Ui, vec2};
use glam::Vec2;
use oxy_topo::uv_edit::MergeMode;

use super::edges::UvCanvas;

pub(super) struct MergeTools {
    pub(super) cursor: Vec2,
    distance: f32,
}

impl Default for MergeTools {
    fn default() -> Self {
        Self { cursor: Vec2::splat(0.5), distance: 0.001 }
    }
}

impl MergeTools {
    pub(super) fn controls(&mut self, ui: &mut Ui, count: usize) -> Option<MergeMode> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Merge");
            for (label, mode, hint) in [
                ("At center", MergeMode::AtCenter, "Merge selected points at their mean or a pinned point"),
                (
                    "At cursor",
                    MergeMode::AtCursor(self.cursor),
                    "Right-click in the UV pane to place the cursor, then merge here",
                ),
                (
                    "By distance",
                    MergeMode::ByDistance(self.distance),
                    "Merge nearby selected points in groups. Distance is in UV units.",
                ),
            ] {
                if ui
                    .add_enabled(count >= 2, egui::Button::new(label))
                    .on_hover_text(hint)
                    .on_disabled_hover_text("Select two or more UV points")
                    .clicked()
                {
                    action = Some(mode);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Cursor").on_hover_text("Right-click in the UV pane or enter U and V");
            for (value, prefix) in [(&mut self.cursor.x, "U "), (&mut self.cursor.y, "V ")] {
                ui.add(DragValue::new(value).speed(0.001).prefix(prefix).max_decimals(6));
            }
            ui.add(
                DragValue::new(&mut self.distance)
                    .speed(0.0001)
                    .range(0.000001..=f32::MAX)
                    .prefix("Distance ")
                    .max_decimals(6),
            )
            .on_hover_text("Maximum distance to a group’s first point in UV units");
        });
        action
    }

    pub(super) fn canvas(&mut self, response: &Response, painter: &Painter, view: &UvCanvas) {
        if response.clicked_by(PointerButton::Secondary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.cursor = view.uv(pos);
            response.ctx.request_repaint();
        }
        let p = view.screen(self.cursor);
        if !response.rect.expand(9.).contains(p) {
            return;
        }
        for stroke in [Stroke::new(3., Color32::BLACK), Stroke::new(1., Color32::WHITE)] {
            painter.circle_stroke(p, 5., stroke);
            for axis in [vec2(9., 0.), vec2(0., 9.)] {
                for dir in [-axis, axis] {
                    painter.line_segment([p + dir * 0.55, p + dir], stroke);
                }
            }
        }
    }
}
