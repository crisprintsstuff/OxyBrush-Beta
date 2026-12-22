use std::collections::BTreeMap;

use egui::{PointerButton, Pos2, Rect, Response, Ui};
use glam::Vec2;
use oxy_topo::uv_edit::UvEdge;

pub(super) enum EdgeEdit {
    Cut(Vec<UvEdge>),
    Stitch(UvEdge),
    StitchChain(Vec<UvEdge>),
}

#[derive(Default)]
pub(super) struct EdgeEditor {
    // The value records whether the edge is shared by two UV faces.
    selection: BTreeMap<UvEdge, bool>,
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
            let selected_border = self
                .selection
                .first_key_value()
                .and_then(|(&edge, &shared)| (self.selection.len() == 1 && !shared).then_some(edge));
            if ui
                .add_enabled(enabled && selected_border.is_some(), egui::Button::new("Stitch"))
                .on_hover_text("Bring the matching island to the selected border")
                .on_disabled_hover_text("Select one UV border edge to hold in place")
                .clicked()
                && let Some(edge) = selected_border
            {
                action = Some(EdgeEdit::Stitch(edge));
            }
            let can_join = !self.selection.is_empty() && self.selection.values().all(|&shared| !shared);
            if ui
                .add_enabled(enabled && can_join, egui::Button::new("Stitch chain…"))
                .on_hover_text("One edge follows the matching border. Select several to limit the join. The selected side and pins stay fixed.")
                .on_disabled_hover_text("Select one border edge or a continuous run on one shell")
                .clicked()
            {
                action = Some(EdgeEdit::StitchChain(self.selection.keys().copied().collect()));
            }
            if !self.selection.is_empty() {
                ui.small(format!("{} selected", self.selection.len()));
            }
        });
        action
    }

    pub(super) fn selected(&self, edge: UvEdge) -> bool {
        self.selection.contains_key(&edge)
    }

    pub(super) fn select(&mut self, hit: Option<(UvEdge, bool)>, extend: bool) {
        if !extend {
            self.clear();
        }
        if let Some((edge, shared)) = hit
            && self.selection.remove(&edge).is_none()
        {
            self.selection.insert(edge, shared);
        }
    }

    pub(super) fn clear(&mut self) {
        self.selection.clear();
    }

    pub(super) fn extend(&mut self, edges: impl IntoIterator<Item = (UvEdge, bool)>) {
        self.selection.extend(edges);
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
