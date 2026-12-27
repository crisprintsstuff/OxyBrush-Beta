//! Translate the selection as a unit. Resolve a target from the committed
//! layout each time, never from the last rounded drag position.
use std::collections::HashSet;

use egui::{Button, DragValue, Ui};
use glam::{DAffine2, DVec2, Vec2};

use super::{Layout, edges::UvCanvas};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Corners,
    Centers,
    Grid,
    Cursor,
    Point,
}

pub(super) struct Snap {
    mode: Mode,
    pub(super) texture: [u32; 2],
    divisions: u32,
}

impl Default for Snap {
    fn default() -> Self {
        Self { mode: Mode::Off, texture: [2048; 2], divisions: 10 }
    }
}

pub(super) struct Selection<'a> {
    pub layout: &'a Layout,
    pub fans: &'a HashSet<u32>,
    pub shells: &'a [u32],
    pub pins: &'a [u32],
    pub cursor: Vec2,
}

pub(super) fn inside(p: Vec2) -> bool {
    p.cmpge(Vec2::ZERO).all() && p.cmple(Vec2::ONE).all()
}

impl Selection<'_> {
    pub(super) fn limit(&self, transform: DAffine2, enabled: bool) -> DAffine2 {
        if !enabled || transform == DAffine2::IDENTITY {
            return transform;
        }
        if self.pinned() {
            return DAffine2::IDENTITY;
        }
        let points = self.fans.iter().map(|&i| self.layout.corners.as_flattened()[i as usize]);
        let shells = self.shells.iter().filter_map(|id| self.layout.island_bounds.get(id)).flatten().copied();
        let Some([lo, hi]) = points.chain(shells).map(|p| [p, p]).reduce(|[lo, hi], [a, b]| [lo.min(a), hi.max(b)])
        else {
            return DAffine2::IDENTITY;
        };
        if !inside(lo) || !inside(hi) {
            return DAffine2::IDENTITY;
        }
        if transform.matrix2 == glam::DMat2::IDENTITY {
            return DAffine2::from_translation(transform.translation.clamp(-lo.as_dvec2(), DVec2::ONE - hi.as_dvec2()));
        }
        // Test actual selected points. Empty bounding-box corners can swing
        // outside the tile even when a rotated shell still fits.
        let fits = |p: Vec2| inside(transform.transform_point2(p.as_dvec2()).as_vec2());
        if self.shells.is_empty() {
            if self.fans.iter().all(|&i| fits(self.layout.corners.as_flattened()[i as usize])) {
                return transform;
            }
        } else {
            let ids: HashSet<_> = self.shells.iter().copied().collect();
            if self
                .layout
                .corners
                .iter()
                .zip(&self.layout.islands)
                .all(|(uv, id)| !ids.contains(id) || uv.iter().copied().all(fits))
            {
                return transform;
            }
        }
        DAffine2::IDENTITY
    }

    pub(super) fn pinned(&self) -> bool {
        self.pins.iter().any(|&pin| {
            let i = pin as usize;
            self.layout
                .fans
                .get(i)
                .is_some_and(|fan| self.fans.contains(fan) || self.shells.contains(&self.layout.islands[i / 3]))
        })
    }

    fn nearest(&self, center: DVec2, radius: f64) -> Option<DVec2> {
        let shells: HashSet<_> = self.shells.iter().copied().collect();
        let mut best = None;
        let mut limit = radius * radius;
        // Visit each connected UV point once in stable corner order. Only
        // check membership for candidates within the current best radius.
        for (i, &fan) in self.layout.fans.iter().enumerate() {
            if fan as usize != i || self.layout.islands[i / 3] == 0 {
                continue;
            }
            let p = self.layout.corners.as_flattened()[i].as_dvec2();
            let distance = p.distance_squared(center);
            if distance > limit || (distance == limit && best.is_some()) {
                continue;
            }
            if self.fans.contains(&fan) || shells.contains(&self.layout.islands[i / 3]) {
                continue;
            }
            best = Some(p);
            limit = distance;
        }
        best
    }
}

impl Snap {
    pub(super) fn cursor(&self) -> bool {
        self.mode == Mode::Cursor
    }

    pub(super) fn enabled(&self) -> bool {
        self.mode != Mode::Off
    }

    pub(super) fn blocked(&self, selection: &Selection<'_>) -> bool {
        self.enabled() && selection.pinned()
    }

    pub(super) fn translation(
        &self,
        selection: &Selection<'_>,
        pivot: Vec2,
        delta: DVec2,
        radius: f64,
    ) -> Option<DVec2> {
        if self.blocked(selection) {
            return None;
        }
        let pivot = pivot.as_dvec2();
        let p = pivot + delta;
        let target = match self.mode {
            Mode::Off => return None,
            Mode::Grid => {
                let n = f64::from(self.divisions);
                (p * n).round() / n
            }
            Mode::Corners | Mode::Centers => {
                let pixels = DVec2::from_array(self.texture.map(f64::from));
                if self.mode == Mode::Corners {
                    (p * pixels).round() / pixels
                } else {
                    ((p * pixels).floor() + DVec2::splat(0.5)) / pixels
                }
            }
            Mode::Cursor => {
                let cursor = selection.cursor.as_dvec2();
                if p.distance_squared(cursor) > radius * radius {
                    return None;
                }
                cursor
            }
            Mode::Point => selection.nearest(p, radius)?,
        };
        if !target.is_finite() {
            return None;
        }
        let delta = target - pivot;
        if selection.shells.is_empty() {
            return Some(delta);
        }
        // As in 1:1 packing, translate a shell by whole f32 steps at
        // unit-tile precision. Otherwise ties can round adjacent corners
        // in opposite directions and invert a thin face. Never quantize
        // an individual point, which must land exactly on its target.
        let step = 0.5 * f64::from(f32::EPSILON);
        Some(DVec2::from_array((delta / step).to_array().map(f64::round_ties_even)) * step)
    }

    // Draw only visible grid lines and suppress subpixel clutter. Pixel
    // centers lie between the same boundaries as pixel corners.
    pub(super) fn paint_grid(&self, painter: &egui::Painter, view: &UvCanvas) {
        let cells = match self.mode {
            Mode::Grid => [self.divisions; 2],
            Mode::Corners | Mode::Centers => self.texture,
            _ => return,
        };
        let rect = painter.clip_rect();
        let [lo, hi] = view.uv_rect(rect);
        let stroke = egui::Stroke::new(1., egui::Color32::from_white_alpha(38));
        for axis in 0..2 {
            let n = cells[axis] as f32;
            if view.scale / n < 6. {
                continue;
            }
            let first = (lo[axis] * n).ceil() as i64;
            let last = (hi[axis] * n).floor() as i64;
            for i in (first..=last).take(2048) {
                let mut p = lo;
                p[axis] = i as f32 / n;
                let pos = view.screen(p);
                if axis == 0 {
                    painter.vline(pos.x, rect.y_range(), stroke);
                } else {
                    painter.hline(rect.x_range(), pos.y, stroke);
                }
            }
        }
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, selection: &Selection<'_>, pivot: Option<Vec2>) -> Option<DAffine2> {
        let mut result = None;
        let label = match self.mode {
            Mode::Off => "Snap…",
            Mode::Corners => "Snap · Corners…",
            Mode::Centers => "Snap · Centers…",
            Mode::Grid => "Snap · Grid…",
            Mode::Cursor => "Snap · Cursor…",
            Mode::Point => "Snap · Point…",
        };
        let button = ui
            .add(Button::selectable(self.enabled(), label))
            .on_hover_text("Snap the selection center while moving. Pinned selections stay fixed.");
        egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            for (mode, label) in [
                (Mode::Off, "Off"),
                (Mode::Corners, "Pixel corners"),
                (Mode::Centers, "Pixel centers"),
                (Mode::Grid, "Grid"),
                (Mode::Cursor, "Cursor"),
                (Mode::Point, "UV point"),
            ] {
                ui.radio_value(&mut self.mode, mode, label);
            }
            ui.separator();
            match self.mode {
                Mode::Off => return,
                Mode::Corners | Mode::Centers => {
                    ui.label("Texture size");
                    for (value, prefix) in self.texture.iter_mut().zip(["Width ", "Height "]) {
                        ui.add(DragValue::new(value).range(1..=65536).prefix(prefix).suffix(" px"));
                    }
                }
                Mode::Grid => {
                    ui.add(DragValue::new(&mut self.divisions).range(1..=4096).suffix(" divisions per tile"));
                }
                Mode::Cursor => {
                    ui.small("Right-click to set the UV cursor.");
                }
                Mode::Point => {
                    ui.small("Nearest unselected UV point");
                }
            }
            ui.small("Drag to snap the selection center.");
            let blocked = self.blocked(selection);
            if blocked {
                ui.colored_label(ui.visuals().warn_fg_color, "Deselect or unpin pinned UVs.");
            }
            if ui
                .add_enabled(!blocked && pivot.is_some(), Button::new("Snap now"))
                .on_hover_text("Snap the center directly, even to a distant target")
                .clicked()
                && let Some(pivot) = pivot
            {
                match self.translation(selection, pivot, DVec2::ZERO, f64::INFINITY) {
                    Some(delta) => {
                        if delta != DVec2::ZERO {
                            result = Some(DAffine2::from_translation(delta));
                        }
                        ui.close();
                    }
                    None => {
                        ui.small("No unselected UV point.");
                    }
                }
            }
        });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> Layout {
        Layout::build(
            vec![[0, 1, 2], [0, 2, 3], [1, 4, 2]],
            vec![
                [Vec2::ZERO, Vec2::new(0.4, 0.), Vec2::new(0.4, 1.)],
                [Vec2::ZERO, Vec2::new(0.4, 1.), Vec2::Y],
                [Vec2::new(0.6, 0.), Vec2::X, Vec2::new(0.6, 1.)],
            ],
        )
    }

    #[test]
    fn snap_shell_avoids_a_rounding_flip_on_a_thin_triangle() {
        let uv =
            [Vec2::new(0.5803097, 0.19004108), Vec2::new(0.57890797, 0.18375766), Vec2::new(0.57828563, 0.18096787)];
        let layout = Layout::build(vec![[0, 1, 2]], vec![uv]);
        let pivot = Vec2::new(0.33281407, 0.14181179);
        let cursor = pivot + Vec2::new(0.0001, -0.0003);
        let sel = Selection { layout: &layout, fans: &HashSet::new(), shells: &[1], pins: &[], cursor };
        let snap = Snap { mode: Mode::Cursor, ..Default::default() };
        let delta = snap.translation(&sel, pivot, DVec2::ZERO, 0.01).unwrap();
        let result = oxy_topo::uv_edit::transform_corners_affine(
            &layout.corners,
            [(0, [true; 3])],
            DAffine2::from_translation(delta),
        )
        .unwrap();
        assert_eq!(result.flipped_faces, 0);
        assert!((pivot.as_dvec2() + delta).abs_diff_eq(cursor.as_dvec2(), 3e-8));
    }

    #[test]
    fn snap_uses_absolute_uv_coordinates_and_independent_pixel_dimensions() {
        let layout = card();
        let fans = HashSet::from([0]);
        let selection = Selection { layout: &layout, fans: &fans, shells: &[], pins: &[], cursor: Vec2::ZERO };
        let pivot = Vec2::new(-0.12, 1.12);
        let resolve = |mode| {
            let snap = Snap { mode, texture: [4, 8], divisions: 5 };
            snap.translation(&selection, pivot, DVec2::new(-0.02, 0.01), 0.01).map(|delta| pivot.as_dvec2() + delta)
        };
        assert_eq!(resolve(Mode::Off), None);
        assert_eq!(resolve(Mode::Corners), Some(DVec2::new(-0.25, 1.125)));
        assert_eq!(resolve(Mode::Centers), Some(DVec2::new(-0.125, 1.1875)));
        assert_eq!(resolve(Mode::Grid), Some(DVec2::new(-0.2, 1.2)));
    }

    #[test]
    fn point_snap_skips_all_moving_corners_but_can_target_a_pinned_seam_copy() {
        let layout = card();
        let fans = HashSet::from([0, 1, 2, 5]);
        let mut sel = Selection { layout: &layout, fans: &fans, shells: &[], pins: &[6], cursor: Vec2::splat(0.5) };
        let mut snap = Snap { mode: Mode::Point, ..Default::default() };
        let p = layout.corners[0][1];
        let q = layout.corners[2][0];
        assert!(snap.translation(&sel, p, DVec2::ZERO, 0.02).is_none());
        let near = DVec2::new(0.19, 0.);
        assert_eq!(snap.translation(&sel, p, near, 0.02), Some(q.as_dvec2() - p.as_dvec2()));
        sel.pins = &[3]; // Another corner of UV point 0.
        assert!(snap.blocked(&sel));
        assert_eq!(snap.translation(&sel, p, near, 0.02), None);
        let empty = HashSet::new();
        sel.fans = &empty;
        sel.shells = &[1];
        assert!(snap.blocked(&sel));
        sel.pins = &[6];
        let snapped = snap.translation(&sel, p, DVec2::ZERO, f64::INFINITY).unwrap();
        assert!((p.as_dvec2() + snapped).abs_diff_eq(q.as_dvec2(), f64::from(f32::EPSILON)));
        sel.shells = &[1, 3];
        sel.pins = &[];
        assert_eq!(snap.translation(&sel, p, DVec2::ZERO, f64::INFINITY), None);
        sel.shells = &[];
        sel.fans = &fans;
        snap.mode = Mode::Cursor;
        assert_eq!(snap.translation(&sel, p, near, 0.02), None);
        assert_eq!(snap.translation(&sel, p, near, f64::INFINITY), Some(sel.cursor.as_dvec2() - p.as_dvec2()));
    }
}
