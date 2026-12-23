use std::collections::BTreeMap;

use egui::{PointerButton, Pos2, Rect, Response, Ui};
use glam::Vec2;
use oxy_topo::uv_edit::UvEdge;

pub(super) enum EdgeEdit {
    Cut(Vec<UvEdge>),
    Stitch(UvEdge),
    Preview(StitchRequest),
}

pub(super) enum StitchRequest {
    Pair([UvEdge; 2]),
    Chain(Vec<UvEdge>),
}

#[derive(Default)]
pub(super) struct EdgeEditor {
    // The value records whether the edge is shared by two UV faces.
    pub(super) selection: BTreeMap<UvEdge, bool>,
    pan: Vec2,
    zoom: f32,
    fitted_bounds: Option<[Vec2; 2]>,
}

impl EdgeEditor {
    pub(super) fn controls(&mut self, ui: &mut Ui, enabled: bool) -> Option<EdgeEdit> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let can_cut = !self.selection.is_empty() && self.selection.values().all(|&shared| shared);
            if ui
                .add_enabled(enabled && can_cut, egui::Button::new("Cut"))
                .on_disabled_hover_text("Select interior edges that divide a UV island")
                .clicked()
            {
                action = Some(EdgeEdit::Cut(self.selection.keys().copied().collect()));
            }
            let mut borders = self.selection.iter();
            let stitch = match (borders.next(), borders.next(), borders.next()) {
                (Some((&edge, false)), None, None) => Some(EdgeEdit::Stitch(edge)),
                (Some((&a, false)), Some((&b, false)), None) if a.vertices == b.vertices => {
                    Some(EdgeEdit::Preview(StitchRequest::Pair([a, b])))
                }
                _ => None,
            };
            let paired = matches!(stitch, Some(EdgeEdit::Preview(_)));
            if ui
                .add_enabled(enabled && stitch.is_some(), egui::Button::new(if paired { "Stitch…" } else { "Stitch" }))
                .on_hover_text(if paired {
                    "Preview joining just this edge. Prefer keeping the pinned or larger shell fixed."
                } else {
                    "Bring the matching island to the selected border"
                })
                .on_disabled_hover_text("Select one seam edge on the model or one UV border edge")
                .clicked()
            {
                action = stitch;
            }
            let can_join = !self.selection.is_empty() && self.selection.values().all(|&shared| !shared);
            if ui
                .add_enabled(enabled && can_join, egui::Button::new("Stitch chain…"))
                .on_hover_text("Pick a seam on the model or one side in UVs. One edge follows the border. Select several to limit the join. Pins stay fixed.")
                .on_disabled_hover_text("Select a seam on the model or a continuous border in UVs")
                .clicked()
            {
                action = Some(EdgeEdit::Preview(StitchRequest::Chain(self.selection.keys().copied().collect())));
            }
            ui.small(format!("{} selected", self.selection.len()));
        });
        action
    }

    pub(super) fn selected(&self, edge: UvEdge) -> bool {
        self.selection.contains_key(&edge)
    }

    pub(super) fn clear(&mut self) {
        self.selection.clear();
    }

    pub(super) fn selection(&self) -> impl Iterator<Item = UvEdge> + '_ {
        self.selection.keys().copied()
    }

    pub(super) fn fit(&mut self) {
        self.pan = Vec2::ZERO;
        self.zoom = 0.0;
        self.fitted_bounds = None;
    }

    pub(super) fn view(&mut self, response: &Response, bounds: [Vec2; 2], navigate: bool) -> Option<UvCanvas> {
        // Moving a shell into another tile must not reframe the canvas under the pointer.
        let [lo, hi] = *self.fitted_bounds.get_or_insert(bounds);
        let span = hi - lo;
        let fitted = response.rect.shrink(10.0);
        let base_scale = (fitted.width() / span.x).min(fitted.height() / span.y);
        if !base_scale.is_finite() || base_scale <= 0.0 {
            return None;
        }
        let mut view = UvCanvas {
            origin: fitted.center(),
            center: lo + span * 0.5 + self.pan,
            scale: base_scale * self.zoom.exp2(),
        };
        if navigate && response.hovered() {
            let zoom = response.ctx.input(|i| i.smooth_scroll_delta.y / 180.0 + i.zoom_delta().log2());
            if zoom != 0.0
                && let Some(pointer) = response.hover_pos()
            {
                let anchor = view.uv(pointer);
                self.zoom = (self.zoom + zoom).clamp(0.0, 7.0);
                view.scale = base_scale * self.zoom.exp2();
                self.pan += anchor - view.uv(pointer);
            }
        }
        if navigate && response.dragged_by(PointerButton::Middle) {
            let delta = response.drag_delta();
            self.pan -= Vec2::new(delta.x, -delta.y) / view.scale;
        }
        view.center = lo + span * 0.5 + self.pan;
        Some(view)
    }
}

pub(super) struct UvCanvas {
    origin: Pos2,
    center: Vec2,
    pub scale: f32,
}

impl UvCanvas {
    pub(super) fn screen(&self, p: Vec2) -> Pos2 {
        let delta = p - self.center;
        self.origin + egui::vec2(delta.x, -delta.y) * self.scale
    }

    pub(super) fn uv(&self, p: Pos2) -> Vec2 {
        let delta = (p - self.origin) / self.scale;
        self.center + Vec2::new(delta.x, -delta.y)
    }

    pub(super) fn uv_rect(&self, rect: Rect) -> [Vec2; 2] {
        [self.uv(rect.left_bottom()), self.uv(rect.right_top())]
    }
}

pub(super) fn edge_distance_sq([a, b]: [Pos2; 2], pointer: Pos2) -> f32 {
    let ab = b - a;
    let t = ((pointer - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (pointer - (a + ab * t)).length_sq()
}
