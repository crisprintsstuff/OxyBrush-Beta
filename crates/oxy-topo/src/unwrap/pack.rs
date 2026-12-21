//! Place UV shells in disjoint padded rectangles.

mod existing;
pub use existing::pack_islands;

use super::FlatChart;
use glam::{DVec2, Vec2};

const MAX_COMPACT_CHARTS: usize = 4096;

#[derive(Clone, Copy, Default)]
struct Placement {
    origin: DVec2,
    quarter_turn: bool,
}

#[derive(Clone, Copy)]
struct Rect {
    origin: DVec2,
    size: DVec2,
}

impl Rect {
    const TILE: Self = Self { origin: DVec2::ZERO, size: DVec2::ONE };
}

pub(super) fn pack(charts: &mut [FlatChart], vertices: usize) -> Option<Vec<Vec2>> {
    let (scale, placements) = arrange(charts, &[Rect::TILE], f64::INFINITY)?;
    let mut output = vec![Vec2::ZERO; vertices];
    for (chart, placement) in charts.iter().zip(placements) {
        placement.write(chart, scale, &mut output);
    }
    Some(output)
}

fn arrange(charts: &mut [FlatChart], regions: &[Rect], max_scale: f64) -> Option<(f64, Vec<Placement>)> {
    let largest_region = *regions.first()?;
    // Leave four pixels of padding per side at 1024 by default. Reduce
    // it for unusually fragmented surfaces so the padding itself fits.
    let pad = (4.0 / 1024.0_f64).min(0.2 / (charts.len() as f64).sqrt().ceil());
    charts.sort_by(|a, b| b.size.y.total_cmp(&a.size.y));
    let largest = charts.iter().map(|chart| chart.size.max_element()).fold(0.0, f64::max);
    let limit = ((1.0 - 2.0 * pad) / largest).min(max_scale);
    let mut placements = vec![Placement::default(); charts.len()];

    // Shelves are linear in the chart count and provide a fallback for
    // surfaces with many thousands of islands.
    let mut fit_shelves = |scale| shelves(charts, scale, pad, largest_region, &mut placements);
    let mut scale =
        if limit == max_scale && fit_shelves(limit) { limit } else { search_scale(0.0, limit, &mut fit_shelves) };
    if scale > 0.0 && !fit_shelves(scale) {
        return None;
    }
    if charts.len() <= MAX_COMPACT_CHARTS {
        let mut order: Vec<_> = (0..charts.len()).collect();
        order.sort_unstable_by(|&a, &b| {
            let size = |i: usize| charts[i].size.x * charts[i].size.y;
            size(b).total_cmp(&size(a)).then_with(|| a.cmp(&b))
        });
        let mut candidate = placements.clone();
        let mut free = Vec::with_capacity(charts.len() + 1);
        let mut fit = |scale| {
            free.clear();
            free.extend_from_slice(regions);
            compact(charts, &order, scale, pad, &mut free, &mut candidate)
        };
        let compact_scale = if limit == max_scale && fit(limit) { limit } else { search_scale(scale, limit, &mut fit) };
        if compact_scale > scale && fit(compact_scale) {
            scale = compact_scale;
            placements = candidate;
        }
    }

    (scale > 0.0).then_some((scale, placements))
}

impl Placement {
    fn write(self, chart: &FlatChart, scale: f64, output: &mut [Vec2]) {
        for (&vertex, &point) in chart.vertices.iter().zip(&chart.coordinates) {
            let point = if self.quarter_turn { DVec2::new(chart.size.y - point.y, point.x) } else { point };
            output[vertex] = (self.origin + point * scale).as_vec2();
        }
    }
}

fn search_scale(mut lo: f64, mut hi: f64, mut fit: impl FnMut(f64) -> bool) -> f64 {
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if fit(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

fn shelves(charts: &[FlatChart], scale: f64, pad: f64, region: Rect, placements: &mut [Placement]) -> bool {
    let (mut x, mut y, mut height) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (chart, placement) in charts.iter().zip(placements) {
        let size = chart.size * scale + DVec2::splat(2.0 * pad);
        if x + size.x > region.size.x {
            y += height;
            x = 0.0;
            height = 0.0;
        }
        if size.x > region.size.x || y + size.y > region.size.y {
            return false;
        }
        *placement = Placement { origin: region.origin + DVec2::new(x + pad, y + pad), quarter_turn: false };
        x += size.x;
        height = height.max(size.y);
    }
    true
}

fn compact(
    charts: &[FlatChart],
    order: &[usize],
    scale: f64,
    pad: f64,
    free: &mut Vec<Rect>,
    placements: &mut [Placement],
) -> bool {
    for &chart in order {
        let size = charts[chart].size * scale + DVec2::splat(2.0 * pad);
        let mut best = None;
        for (index, rect) in free.iter().enumerate() {
            for (quarter_turn, extent) in [(false, size), (true, DVec2::new(size.y, size.x))] {
                let gap = rect.size - extent;
                if gap.min_element() >= 0.0 {
                    let score = (gap.min_element(), gap.max_element());
                    if best.is_none_or(|(old, _, _, _)| score < old) {
                        best = Some((score, index, extent, quarter_turn));
                    }
                }
            }
        }
        let Some((_, index, extent, quarter_turn)) = best else { return false };
        let rect = free.swap_remove(index);
        placements[chart] = Placement { origin: rect.origin + DVec2::splat(pad), quarter_turn };
        let gap = rect.size - extent;
        // Split the leftover space into two disjoint rectangles. Give the
        // longer remainder the full span so larger shells can still fit.
        let mut right = DVec2::new(gap.x, extent.y);
        let mut top = DVec2::new(extent.x, gap.y);
        if gap.x > gap.y {
            right.y = rect.size.y;
        } else {
            top.x = rect.size.x;
        }
        for (offset, size) in [(DVec2::X * extent.x, right), (DVec2::Y * extent.y, top)] {
            if size.min_element() > 0.0 {
                free.push(Rect { origin: rect.origin + offset, size });
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_placement_can_rotate_a_shell_into_the_remaining_space() {
        let charts = [DVec2::new(0.68, 0.95), DVec2::new(0.5, 0.15)].map(|size| FlatChart {
            vertices: Vec::new(),
            coordinates: Vec::new(),
            size,
        });
        let pad = 0.01;
        let mut free = vec![Rect::TILE];
        let mut placements = [Placement::default(); 2];
        assert!(compact(&charts, &[0, 1], 1.0, pad, &mut free, &mut placements));
        assert_ne!(placements[0].quarter_turn, placements[1].quarter_turn);
    }
}
