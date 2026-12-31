use std::{collections::BTreeMap, sync::Arc};

use egui::{PointerButton, Pos2, Rect, Response, Ui};
use glam::Vec2;
use oxy_topo::uv_edit::{StitchPreview, UvEdge};

pub(super) enum EdgeEdit {
    Cut(Vec<UvEdge>),
    Split(Vec<UvEdge>),
    Preview(StitchRequest),
}

pub(super) enum StitchRequest {
    Pair([UvEdge; 2]),
    Chain(Vec<UvEdge>),
    Shorter(Vec<UvEdge>),
    Hold { border: Vec<UvEdge>, side: usize },
    Relax { fit: Arc<StitchPreview>, settings: JoinSettings },
}

#[derive(Default)]
pub(super) struct EdgeEditor {
    // The value records whether the edge is shared by two UV faces.
    pub(super) selection: BTreeMap<UvEdge, bool>,
    pan: Vec2,
    zoom: f32,
    fitted_bounds: Option<[Vec2; 2]>,
    pending_frame: Option<[Vec2; 2]>,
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
            if ui
                .add_enabled(enabled && can_cut, egui::Button::new("Split edges…"))
                .on_hover_text("Preview a narrow opening along the selected edges. A lone interior edge may need one adjoining edge.")
                .on_disabled_hover_text("Select welded edges inside a UV shell")
                .clicked()
            {
                action = Some(EdgeEdit::Split(self.selection.keys().copied().collect()));
            }
            let mut borders = self.selection.iter();
            let stitch = match (borders.next(), borders.next(), borders.next()) {
                (Some((&edge, false)), None, None) => Some((edge, None)),
                (Some((&a, false)), Some((&b, false)), None) if a.vertices == b.vertices => {
                    Some((a, Some(b)))
                }
                _ => None,
            };
            if ui
                .add_enabled(enabled && stitch.is_some(), egui::Button::new("Stitch…"))
                .on_hover_text("Preview just this edge. Choose which side stays fixed before applying.")
                .on_disabled_hover_text("Select one seam edge on the model or one UV border edge")
                .clicked()
            {
                action = stitch.map(|(edge, other)| EdgeEdit::Preview(match other {
                    Some(other) => StitchRequest::Pair([edge, other]),
                    None => StitchRequest::Hold {border: vec![edge], side: 0},
                }));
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
        self.pending_frame = None;
    }

    pub(super) fn frame(&mut self, selection: [Vec2; 2]) {
        self.fit();
        self.pending_frame = Some(selection);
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
        // Resolve once against the actual drawing area, after toolbar layout.
        // Keep the whole layout as the base so scrolling can zoom back out.
        if let Some([a, b]) = self.pending_frame.take() {
            let extent = b - a;
            let scale = (fitted.width() / extent.x).min(fitted.height() / extent.y);
            self.zoom = if extent == Vec2::ZERO { 5.0 } else { (scale / (base_scale * 1.15)).log2().clamp(0., 7.) };
            self.pan = (a + extent * 0.5) - (lo + span * 0.5);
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

#[derive(Clone, Copy, Default)]
pub(super) struct JoinSettings {
    // Which original label corresponds to the first border of the fit?
    pub reference: usize,
    pub passes: u8,
    pub both: bool,
}

/// Labels follow the original shells even when the fit direction changes.
pub(super) struct StitchSides {
    // All strengths, including Off, start from this immutable fit.
    pub fit: Arc<StitchPreview>,
    settings: JoinSettings,
    fitted_stretch: Option<usize>,
    pub held: Option<usize>,
    pub same_shell: bool,
    markers: [Vec2; 2],
    pub last_stretch: Option<usize>,
    pub original_count: Option<usize>,
    pub error: Option<String>,
}

impl StitchSides {
    pub fn new(
        fit: Arc<StitchPreview>,
        settings: JoinSettings,
        islands: &[u32],
        corners: &[[Vec2; 3]],
        fitted_stretch: Option<usize>,
    ) -> Self {
        let mut borders = fit.borders.each_ref();
        if settings.reference == 1 {
            borders.swap(0, 1);
        }
        let same_shell = islands[borders[0][0].face] == islands[borders[1][0].face];
        // Place each badge inside a real triangle near its shell's center.
        // A bounding-box center alone can land in a hole or on another shell.
        let markers = borders.map(|border| {
            if same_shell {
                // Both sides have the same shell center. Use the faces on
                // opposite sides of one stitched edge to identify A and B.
                let [a, b, c] = corners[border[0].face];
                return (a + b + c) / 3.;
            }
            let id = islands[border[0].face];
            let centers = islands
                .iter()
                .zip(corners)
                .filter(|(island, _)| **island == id)
                .map(|(_, &[a, b, c])| (a + b + c) / 3.);
            let center = centers.clone().sum::<Vec2>() / centers.clone().count() as f32;
            centers.min_by(|a, b| a.distance_squared(center).total_cmp(&b.distance_squared(center))).unwrap()
        });
        let held = (!fit.relocated && !settings.both).then_some(settings.reference);
        Self {
            same_shell,
            original_count: fit.original_count,
            fit,
            settings,
            fitted_stretch,
            held,
            markers,
            last_stretch: None,
            error: None,
        }
    }

    pub fn controls(&self, ui: &mut Ui, enabled: bool, stretch: usize) -> Option<EdgeEdit> {
        let mut request = None;
        if let Some(total) = self.original_count {
            let count = self.fit.joined.edges.len();
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("Partial stitch · {count} of {total} edges · {} left open", total - count),
            );
        }
        ui.horizontal_wrapped(|ui| {
            for (side, label) in ["Hold A", "Hold B"].into_iter().enumerate() {
                let active = self.held == Some(side);
                if ui
                    .add_enabled(enabled, egui::Button::selectable(active, label))
                    .on_hover_text("Keep this side at its original UVs. Fit only the opposite side.")
                    .clicked()
                    && !active
                {
                    let index = usize::from(side != self.settings.reference);
                    let border = self.fit.borders[index].clone();
                    request = Some(EdgeEdit::Preview(StitchRequest::Hold { border, side }));
                }
            }
            if !self.fit.relocated
                && ui
                    .add_enabled(enabled, egui::Button::selectable(self.settings.both, "Both sides"))
                    .on_hover_text(
                        "Release the held side and relax across the weld. Starts at Medium if relaxation is off.",
                    )
                    .clicked()
                && !self.settings.both
            {
                let passes = if self.settings.passes == 0 { 16 } else { self.settings.passes };
                request = Some(EdgeEdit::Preview(StitchRequest::Relax {
                    fit: self.fit.clone(),
                    settings: JoinSettings { both: true, passes, ..self.settings },
                }));
            }
            if let Some(count) = self.fitted_stretch {
                ui.small(format!("Join stretch {count} → {stretch}"))
                    .on_hover_text("Stretch warnings across the layout before and after relaxing this join.");
            } else if let Some(count) = self.last_stretch {
                ui.small(format!("Previous stretch {count}"));
            }
        });
        if self.same_shell {
            ui.small(if self.settings.passes == 0 {
                "Same shell · Only split points move"
            } else if self.settings.both {
                "Same shell · Relaxing both sides"
            } else {
                "Same shell · Relaxing the moving side"
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Relax join").on_hover_text("Ease stretch near the weld. Pins and the held side stay fixed.");
            for (label, passes) in [("Off", 0), ("Light", 4), ("Medium", 16), ("Strong", 64)] {
                let active = self.settings.passes == passes;
                if ui.add_enabled(enabled, egui::Button::selectable(active, label)).clicked() && !active {
                    request = Some(EdgeEdit::Preview(StitchRequest::Relax {
                        fit: self.fit.clone(),
                        settings: JoinSettings { passes, both: passes != 0 && self.settings.both, ..self.settings },
                    }));
                }
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        request
    }

    pub fn paint(&self, painter: &egui::Painter, view: &UvCanvas) {
        let mut points = self.markers.map(|p| view.screen(p));
        if points[0].distance(points[1]) < 24. {
            let middle = points[0].lerp(points[1], 0.5);
            let axis = if points[0] == points[1] { egui::Vec2::X } else { (points[1] - points[0]).normalized() };
            points = [middle - axis * 13., middle + axis * 13.];
            for (p, anchor) in points.into_iter().zip(self.markers) {
                painter.line_segment([p, view.screen(anchor)], egui::Stroke::new(1., super::PROPOSED_COLOR));
            }
        }
        for (side, point) in points.into_iter().enumerate() {
            let color = if self.held == Some(side) { super::SEAM_COLOR } else { super::PROPOSED_COLOR };
            painter.circle(point, 10., egui::Color32::BLACK, egui::Stroke::new(1.5, color));
            painter.text(point, egui::Align2::CENTER_CENTER, ["A", "B"][side], egui::FontId::proportional(12.), color);
        }
    }
}
