//! Place UV shells in disjoint padded rectangles.

mod existing;
pub(crate) use existing::pack_with_margin;
pub use existing::{PackOptions, PackedIslands, pack_islands, pack_islands_with_options};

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

pub(super) fn pack(charts: &mut [FlatChart], vertices: usize, triangles: &[[usize; 3]]) -> Option<Vec<Vec2>> {
    let (scale, placements) = arrange(charts, &[Rect::TILE], f64::INFINITY)?;
    let mut output = vec![Vec2::ZERO; vertices];
    for (chart, placement) in charts.iter().zip(&placements) {
        placement.write(chart, scale, &mut output);
    }
    if triangles.iter().any(|t| !positive(t.map(|i| output[i]))) {
        retry_rounding(charts, &placements, scale, triangles, &mut output)?;
    }
    Some(output)
}

fn positive([a, b, c]: [Vec2; 3]) -> bool {
    // Picking uses f32, while the overlap test promotes the stored UVs to f64.
    (b - a).perp_dot(c - a) > 0.0 && (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2()) > 0.0
}

// A thin triangle can collapse when the packed coordinates round to f32.
// Rotate the entire affected chart about its placement origin, always from
// its f64 coordinates. This keeps shared corners welded and seams unchanged.
fn retry_rounding(
    charts: &[FlatChart],
    placements: &[Placement],
    scale: f64,
    triangles: &[[usize; 3]],
    output: &mut [Vec2],
) -> Option<()> {
    let mut owner = vec![(0, 0); output.len()];
    for (id, chart) in charts.iter().enumerate() {
        for (local, &v) in chart.vertices.iter().enumerate() {
            owner[v] = (id, local);
        }
    }
    let mut faces = vec![Vec::new(); charts.len()];
    for &face in triangles {
        let id = owner[face[0]].0;
        if face.iter().any(|&v| owner[v].0 != id) {
            return None;
        }
        // Never let a lucky rounding hide a fold in the original chart.
        let [a, b, c] = face.map(|v| charts[id].coordinates[owner[v].1]);
        if (b - a).perp_dot(c - a) <= 0.0 {
            return None;
        }
        faces[id].push(face);
    }

    // A point in a unit tile is at most sqrt(2) from the origin. Even the
    // last trial moves it by less than half the available padding.
    const TRIALS: u32 = 512;
    let step = (8.0 * f64::from(f32::EPSILON)).min(padding(charts.len()) / (4.0 * f64::from(TRIALS)));
    // Bound work across the entire atlas. Overlap checks build a search
    // tree, so spend them only on candidates with valid winding.
    let mut rotation_budget = triangles.len().saturating_mul(64).max(1_000_000);
    let mut review_budget = triangles.len().saturating_mul(4).max(100_000);
    let mut shell = Vec::new();
    'charts: for ((chart, placement), faces) in charts.iter().zip(placements).zip(faces) {
        for attempt in 0..=TRIALS {
            if attempt > 0 {
                rotation_budget = rotation_budget.checked_sub(faces.len())?;
                let rotation = DVec2::from_angle(step * f64::from(attempt));
                placement.write_rotated(chart, scale, rotation, output);
            }
            if faces.iter().any(|t| !positive(t.map(|i| output[i]))) {
                continue;
            }
            review_budget = review_budget.checked_sub(faces.len())?;
            shell.clear();
            shell.extend(faces.iter().map(|t| t.map(|i| output[i])));
            let (overlap, complete) = super::check_overlaps(&shell);
            if complete && overlap.is_empty() {
                continue 'charts;
            }
        }
        return None;
    }
    Some(())
}

fn padding(count: usize) -> f64 {
    // Leave four pixels of padding per side at 1024 by default. Reduce
    // it for unusually fragmented surfaces so the padding itself fits.
    (4.0 / 1024.0_f64).min(0.2 / (count as f64).sqrt().ceil())
}

fn arrange(charts: &mut [FlatChart], regions: &[Rect], max_scale: f64) -> Option<(f64, Vec<Placement>)> {
    arrange_padded(charts, regions, max_scale, padding(charts.len()), None)
}

fn arrange_padded(
    charts: &mut [FlatChart],
    regions: &[Rect],
    max_scale: f64,
    pad: f64,
    advanced: Option<PackOptions>,
) -> Option<(f64, Vec<Placement>)> {
    let keep_scale = advanced.is_some_and(|p| p.keep_scale);
    let lock_orientation = advanced.is_some_and(|p| p.lock_orientation);
    // Dense selections skip compact placement. Use all disjoint free
    // rectangles so a fixed island cannot strand the remaining gutters.
    let shelf_regions = if charts.len() > MAX_COMPACT_CHARTS { regions } else { regions.get(..1)? };
    charts.sort_by(|a, b| b.size.y.total_cmp(&a.size.y));
    let largest = charts.iter().map(|chart| chart.size.max_element()).fold(0.0, f64::max);
    let limit = ((1.0 - 2.0 * pad) / largest).min(max_scale);
    let mut placements = vec![Placement::default(); charts.len()];

    // Shelves are linear in the chart count and provide a fallback for
    // surfaces with many thousands of islands.
    let mut fit_shelves = |scale| shelves(charts, scale, pad, shelf_regions, &mut placements);
    // At fixed density try exactly one scale for each strategy. Never
    // spend the search budget fitting a smaller layout we have to reject.
    if keep_scale && fit_shelves(1.) {
        return Some((1., placements));
    }
    let mut scale = if keep_scale {
        0.
    } else if limit == max_scale && fit_shelves(limit) {
        limit
    } else {
        search_scale(0.0, limit, &mut fit_shelves)
    };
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
            compact(charts, &order, scale, pad, lock_orientation, &mut free, &mut candidate)
        };
        if keep_scale {
            return fit(1.).then_some((1., candidate));
        }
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
        self.write_rotated(chart, scale, DVec2::X, output);
    }

    fn write_rotated(self, chart: &FlatChart, scale: f64, rotation: DVec2, output: &mut [Vec2]) {
        for (&vertex, &point) in chart.vertices.iter().zip(&chart.coordinates) {
            let point = if self.quarter_turn { DVec2::new(chart.size.y - point.y, point.x) } else { point };
            output[vertex] = (self.origin + rotation.rotate(point) * scale).as_vec2();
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

fn shelves(charts: &[FlatChart], scale: f64, pad: f64, regions: &[Rect], placements: &mut [Placement]) -> bool {
    let mut remaining = regions.iter();
    let Some(mut region) = remaining.next() else {
        return false;
    };
    let (mut x, mut y, mut height) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (chart, placement) in charts.iter().zip(placements) {
        let size = chart.size * scale + DVec2::splat(2.0 * pad);
        if x + size.x > region.size.x {
            y += height;
            x = 0.0;
            height = 0.0;
        }
        while size.x > region.size.x || y + size.y > region.size.y {
            let Some(next) = remaining.next() else {
                return false;
            };
            region = next;
            (x, y, height) = (0., 0., 0.);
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
    lock_orientation: bool,
    free: &mut Vec<Rect>,
    placements: &mut [Placement],
) -> bool {
    for &chart in order {
        let size = charts[chart].size * scale + DVec2::splat(2.0 * pad);
        let mut best = None;
        for (index, rect) in free.iter().enumerate() {
            for (quarter_turn, extent) in [(false, size), (true, DVec2::new(size.y, size.x))] {
                if lock_orientation && quarter_turn {
                    continue;
                }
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
    fn dense_gutters_can_span_multiple_free_rectangles() {
        let mut charts: Vec<_> =
            (0..4100).map(|_| FlatChart { vertices: vec![], coordinates: vec![], size: DVec2::splat(0.001) }).collect();
        let regions = [0., 0.55].map(|x| Rect { origin: DVec2::new(x, 0.), size: DVec2::new(0.45, 1.) });
        let (_, placements) = arrange_padded(&mut charts, &regions, 1., 0.006, None).unwrap();
        assert!(placements.iter().any(|p| p.origin.x > 0.55));
        assert!(placements.iter().all(|p| p.origin.x < 0.45 || p.origin.x > 0.55));
        assert!(arrange_padded(&mut charts, &regions[..1], 1., 0.006, None).is_none());
    }

    #[test]
    fn a_rounded_sliver_recovers_without_splitting_its_shell_or_moving_its_neighbor() {
        let mut charts = [
            FlatChart {
                vertices: (0..5).collect(),
                coordinates: vec![
                    DVec2::ZERO,
                    DVec2::new(0.8, 0.0),
                    DVec2::new(0.8, 0.75),
                    DVec2::new(0.0, 0.75),
                    DVec2::new(0.3, 0.75 + 1e-10),
                ],
                size: DVec2::new(0.8, 0.75 + 1e-10),
            },
            FlatChart {
                vertices: vec![5, 6, 7],
                coordinates: vec![DVec2::ZERO, DVec2::X * 0.2, DVec2::Y * 0.2],
                size: DVec2::splat(0.2),
            },
        ];
        let triangles = [[0, 1, 2], [0, 2, 3], [3, 2, 4], [5, 6, 7]];
        let (scale, placements) = arrange(&mut charts, &[Rect::TILE], f64::INFINITY).unwrap();
        let mut first = vec![Vec2::ZERO; 8];
        for (chart, placement) in charts.iter().zip(placements) {
            placement.write(chart, scale, &mut first);
        }
        assert!(!positive(triangles[2].map(|i| first[i])));
        let packed = pack(&mut charts, 8, &triangles).unwrap();
        assert_eq!(&packed[5..], &first[5..]);
        assert!(packed.iter().all(|p| p.min_element() > 0.0 && p.max_element() < 1.0));
        let corners = triangles.map(|t| t.map(|i| packed[i]));
        assert!(corners.into_iter().all(positive));
        assert_eq!(crate::unwrap::check_overlaps(&corners), (vec![], true));
        for i in 0..5 {
            let expected = charts[0].coordinates[i].distance(charts[0].coordinates[0]) * scale;
            assert!((f64::from(packed[i].distance(packed[0])) - expected).abs() < 2e-7);
        }

        // A genuinely collapsed source face cannot be fixed by changing placement.
        charts[0].coordinates[4].y = 0.75;
        assert!(pack(&mut charts, 8, &triangles).is_none());
    }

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
        assert!(compact(&charts, &[0, 1], 1.0, pad, false, &mut free, &mut placements));
        assert_ne!(placements[0].quarter_turn, placements[1].quarter_turn);
    }
}
