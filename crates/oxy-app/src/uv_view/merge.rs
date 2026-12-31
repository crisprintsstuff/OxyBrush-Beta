//! Point merge controls and a UV-space cursor independent of the mouse.
use egui::{Color32, DragValue, Painter, PointerButton, Response, Stroke, Ui, vec2};
use glam::Vec2;
use oxy_topo::uv_edit::{self, MergeMode, UvEditError};

use super::edges::UvCanvas;

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Standard(MergeMode),
    Matching,
}

impl Mode {
    pub(super) fn apply(
        self,
        triangles: &[[u32; 3]],
        uvs: &[[Vec2; 3]],
        fans: &[u32],
        selection: &[u32],
        pins: &[u32],
    ) -> Result<Vec<[Vec2; 3]>, String> {
        match self {
            Self::Standard(mode) => uv_edit::merge_points(uvs, fans, selection, pins, mode).map_err(|e| e.to_string()),
            Self::Matching => uv_edit::merge_matching_points(triangles, uvs, fans, selection, pins).map_err(|e| match e {
                UvEditError::NoMerge => "No separated copies selected. Try Select… > Select matching seam.".into(),
                UvEditError::MergeFold => "Merging these copies would collapse or flip a UV triangle. Try fewer points or align the borders with Stitch.".into(),
                _ => e.to_string(),
            }),
        }
    }
}

pub(super) struct Preview {
    mode: Mode,
    pub targets: Vec<Vec2>,
    pub outside_base_tile: bool,
}

impl Preview {
    // The selection contains one corner per UV fan. Several fans may land
    // together without becoming welded, so mark each destination only once.
    pub(super) fn new(mode: Mode, selection: &[u32], before: &[[Vec2; 3]], after: &[[Vec2; 3]]) -> Self {
        let mut targets: Vec<_> = selection
            .iter()
            .filter_map(|&id| {
                let i = id as usize;
                let point = after.as_flattened()[i];
                (point != before.as_flattened()[i]).then_some(point)
            })
            .collect();
        targets.sort_unstable_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
        targets.dedup();
        let outside_base_tile = targets.iter().any(|p| !p.cmpge(Vec2::ZERO).all() || !p.cmple(Vec2::ONE).all());
        Self { mode, targets, outside_base_tile }
    }

    pub(super) fn summary(&self, ui: &mut Ui) {
        let count = self.targets.len();
        let label = match self.mode {
            Mode::Matching => "Merge matching points",
            Mode::Standard(MergeMode::AtCenter) => "Merge at center",
            Mode::Standard(MergeMode::AtCursor(_)) => "Merge at cursor",
            Mode::Standard(MergeMode::ByDistance(_)) => "Merge by distance",
        };
        let noun = if count == 1 { "target" } else { "targets" };
        ui.horizontal_wrapped(|ui| {
            ui.label(label);
            ui.colored_label(super::PROPOSED_COLOR, format!("{count} {noun}"))
                .on_hover_text("Cyan dots mark where selected points will move. Pins stay fixed.");
        });
        if self.outside_base_tile {
            ui.colored_label(ui.visuals().warn_fg_color, "A merge target is outside the base tile.");
        }
    }
}

pub(super) fn overlap_label(before: Option<usize>, after: usize, complete: bool) -> String {
    let before = before.map_or_else(|| "?".to_owned(), |n| n.to_string());
    let after = if complete { after.to_string() } else { "?".to_owned() };
    format!("Overlap ({before} to {after})")
}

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
    pub(super) fn controls(&mut self, ui: &mut Ui, count: usize) -> Option<Mode> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Merge");
            for (label, mode, hint) in [
                (
                    "At center",
                    Mode::Standard(MergeMode::AtCenter),
                    "Merge selected points at their mean or a pinned point",
                ),
                (
                    "At cursor",
                    Mode::Standard(MergeMode::AtCursor(self.cursor)),
                    "Right-click in the UV pane to place the cursor, then merge here",
                ),
                (
                    "By distance",
                    Mode::Standard(MergeMode::ByDistance(self.distance)),
                    "Merge nearby selected points in groups. Distance is in UV units.",
                ),
                (
                    "Merge matching",
                    Mode::Matching,
                    "Merge selected copies of each mesh vertex at their own center or pinned point",
                ),
            ] {
                if ui
                    .add_enabled(count >= 2, egui::Button::new(format!("{label}…")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_view::{
        Component, DraftOperation, LayoutRequest,
        tests::{frame, paint_editor, preview},
    };

    #[test]
    fn uv_merge_preview_warns_before_a_pinned_merge_and_rejects_stale_pins() {
        // The first triangle would stretch across the small third triangle
        // to reach the pinned corner of the second one.
        let a = Vec2::new(0.4, 0.4);
        let pin = Vec2::new(0.8, 0.4);
        let positions = [
            Vec2::ZERO,
            Vec2::new(0.4, 0.),
            a,
            pin,
            Vec2::new(1., 0.4),
            Vec2::new(1., 0.9),
            Vec2::new(0.64, 0.3),
            Vec2::new(0.66, 0.3),
            Vec2::new(0.64, 0.31),
        ]
        .into_iter()
        .map(|p| p.extend(0.))
        .collect();
        let mut data = oxy_mesh::Mesh::new(positions, vec![[0, 1, 2], [3, 4, 5], [6, 7, 8]]).to_data();
        data.uv = data.triangles.iter().map(|face| face.map(|i| data.positions[i as usize].truncate())).collect();
        let id = |p| data.uv.as_flattened().iter().position(|&v| v == p).unwrap() as u32;
        let selection = vec![id(a), id(pin)];
        data.uv_pins = vec![id(pin)];
        let mut ed = paint_editor(oxy_mesh::Mesh::from_data(data));
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_test_layout(ed.uv_target().unwrap());
        ed.uv_view.set_component(Component::Point);
        ed.uv_view.points.extend(&selection);
        let before = ed.scene.active().mesh.to_data();
        let fans = ed.uv_view.layout.as_ref().unwrap().fans.clone();
        preview(
            &mut ed,
            &ctx,
            LayoutRequest::Merge { mode: Mode::Standard(MergeMode::AtCenter), selection: selection.clone(), fans },
        );
        let draft = ed.uv_view.draft.as_ref().unwrap();
        let DraftOperation::Merge { previous_stretch, previous_overlap, preview, .. } = &draft.operation else {
            unreachable!()
        };
        assert_eq!((*previous_stretch, *previous_overlap), (0, Some(0)));
        assert_eq!(preview.targets, [pin]);
        assert_eq!(draft.review.stretched.len(), 1);
        assert!(draft.review.overlap_complete);
        assert_eq!(draft.review.overlapping.len(), 2);
        for (i, (&old, &new)) in before.uv.iter().flatten().zip(draft.layout.corners.iter().flatten()).enumerate() {
            let expected = if i == selection[0] as usize { pin } else { old };
            assert_eq!(new.to_array().map(f32::to_bits), expected.to_array().map(f32::to_bits));
        }
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        assert!(ed.scene.active_mut().mesh.swap_uv_pins(&mut vec![]));
        assert!(!ed.apply_unwrap());
        frame(&mut ed, &ctx);
        assert!(!ed.uv_draft_active());
        assert!(!ed.can_undo());
        assert_eq!(ed.scene.active().mesh.uvs(), before.uv);
    }

    #[test]
    fn uv_merge_incomplete_overlap_counts_are_not_reported_as_clear() {
        assert_eq!(overlap_label(None, 2, true), "Overlap (? to 2)");
        assert_eq!(overlap_label(Some(1), 0, false), "Overlap (1 to ?)");
    }
}
