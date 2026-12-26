//! Place existing islands without flattening or inferring new chart boundaries.

use super::{DVec2, FlatChart, Placement, Rect, Vec2, arrange};
use crate::uv_edit::UvEditError;
use std::collections::{HashMap, HashSet};

/// Pack the current UV shells into tile 0–1. Supply one island ID per triangle
/// (zero for unmapped faces). None moves all shells, Some moves only the given
/// IDs, without enlarging them relative to stationary shells.
pub fn pack_islands(
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    pack_with_margin(uvs, islands, selected, None)
}

pub(crate) fn pack_with_margin(
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    margin: Option<f32>,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let mode = margin.map_or(Mode::Quick, Mode::Margin);
    pack_existing(uvs, islands, selected, &[], mode).map(|result| result.corners)
}

/// Packing in a square texture. Spacing is the minimum gap between moved
/// shells and from each moved shell to fixed UVs and the tile boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackOptions {
    pub resolution: u32,
    pub spacing_px: u32,
    pub lock_orientation: bool,
    pub keep_scale: bool,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self { resolution: 2048, spacing_px: 8, lock_orientation: false, keep_scale: false }
    }
}

pub struct PackedIslands {
    pub corners: Vec<[Vec2; 3]>,
    pub scale: f64,
    pub rotated: usize,
    pub packed: usize,
    pub pinned: usize,
}

enum Mode {
    Quick,
    Margin(f32),
    Advanced(PackOptions),
}

/// Like pack_islands, but a pin (flat corner index) fixes its entire shell.
/// Keeping scale requires a fit at exactly 1:1. No constraint is relaxed on failure.
pub fn pack_islands_with_options(
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    pins: &[u32],
    options: PackOptions,
) -> Result<PackedIslands, UvEditError> {
    if !(64..=16384).contains(&options.resolution) || options.spacing_px > (options.resolution - 1) / 2 {
        return Err(UvEditError::InvalidLayout);
    }
    pack_existing(uvs, islands, selected, pins, Mode::Advanced(options))
}

fn pack_existing(
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    pins: &[u32],
    mode: Mode,
) -> Result<PackedIslands, UvEditError> {
    if islands.len() != uvs.len() || uvs.iter().flatten().any(|p| !p.is_finite()) {
        return Err(UvEditError::InvalidLayout);
    }
    let selected = selected.map(|ids| ids.iter().copied().collect::<HashSet<_>>());
    let mut locked = HashSet::new();
    for &pin in pins {
        let &id = islands.get(pin as usize / 3).ok_or(UvEditError::InvalidLayout)?;
        if id != 0 && selected.as_ref().is_none_or(|ids| ids.contains(&id)) {
            locked.insert(id);
        }
    }
    let mut indices = HashMap::new();
    let mut charts = Vec::new();
    let mut occupied = [0u128; GRID];
    let mut fixed = false;
    for (face, (&id, &triangle)) in islands.iter().zip(uvs).enumerate() {
        if id == 0 {
            continue;
        }
        if locked.contains(&id) || selected.as_ref().is_some_and(|ids| !ids.contains(&id)) {
            fixed = true;
            mark_triangle(&mut occupied, triangle);
            continue;
        }
        let index = *indices.entry(id).or_insert_with(|| {
            charts.push(FlatChart { vertices: Vec::new(), coordinates: Vec::new(), size: DVec2::ZERO });
            charts.len() - 1
        });
        let chart = &mut charts[index];
        chart.vertices.extend(face * 3..face * 3 + 3);
        chart.coordinates.extend(triangle.map(|p| p.as_dvec2()));
    }
    if selected.is_some_and(|ids| ids.len() != charts.len() + locked.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    if charts.is_empty() && !locked.is_empty() {
        return Err(UvEditError::PinConflict);
    }
    if charts.is_empty() {
        return Err(UvEditError::InvalidLayout);
    }
    for chart in &mut charts {
        let lo = chart.coordinates.iter().copied().reduce(DVec2::min).unwrap();
        for point in &mut chart.coordinates {
            *point -= lo;
            chart.size = chart.size.max(*point);
        }
    }
    let mut regions = if fixed { free_regions(occupied) } else { vec![Rect::TILE] };
    let mut output = uvs.to_vec();
    let max_scale = if fixed { 1.0 } else { f64::INFINITY };
    // Leave room for f32 rounding retries even at zero visible margin.
    let guard = 8. * f64::from(f32::EPSILON);
    let (scale, placements) = match mode {
        Mode::Quick => arrange(&mut charts, &regions, max_scale),
        Mode::Margin(m) => super::arrange_padded(&mut charts, &regions, max_scale, f64::from(m) + guard, None),
        Mode::Advanced(options) => {
            // Each moving shell contributes half the gap. Supply the other
            // half at the tile boundary and around stationary triangles.
            let gap = f64::from(options.spacing_px) / f64::from(options.resolution);
            for region in &mut regions {
                region.origin += DVec2::splat(gap * 0.5);
                region.size -= DVec2::splat(gap);
            }
            regions.retain(|region| region.size.min_element() > 0.);
            super::arrange_padded(&mut charts, &regions, max_scale, gap * 0.5 + guard, Some(options))
        }
    }
    .ok_or(UvEditError::PackFailed)?;
    let rotated = placements.iter().filter(|p| p.quarter_turn).count();
    for (chart, mut placement) in charts.iter().zip(placements) {
        if scale == 1. && matches!(mode, Mode::Advanced(_)) {
            // Quantize the translation, never the individual corners. Moving
            // by whole f32 steps in the tile avoids needless distortion of
            // short edges at 1:1, within the rounding guard above.
            let lo = uvs.as_flattened()[chart.vertices[0]].as_dvec2() - chart.coordinates[0];
            let anchor = if placement.quarter_turn { DVec2::new(-lo.y - chart.size.y, lo.x) } else { lo };
            let step = 0.5 * f64::from(f32::EPSILON);
            let delta = placement.origin - anchor;
            placement.origin += (delta / step).round() * step - delta;
        }
        place_shell(chart, placement, scale, uvs, &mut output)?;
    }
    if fixed {
        // Validate the final f32 positions independently of grid resolution.
        let moved: Vec<_> = islands.iter().map(|id| indices.contains_key(id)).collect();
        let placed: Vec<_> = output.iter().zip(&moved).filter_map(|(&uv, &moving)| moving.then_some(uv)).collect();
        if !crate::unwrap::clear_of_unselected_uvs(uvs, &moved, &placed) {
            return Err(UvEditError::PackFailed);
        }
    }
    Ok(PackedIslands { corners: output, scale, rotated, packed: charts.len(), pinned: locked.len() })
}

// Rounding to f32 can close a slit or collapse a tiny face. Retry just
// that shell at subpixel offsets within its padding, always from the
// original f64 coordinates. Existing self-overlaps may remain.
fn place_shell(
    chart: &FlatChart,
    placement: Placement,
    scale: f64,
    uvs: &[[Vec2; 3]],
    output: &mut [[Vec2; 3]],
) -> Result<(), UvEditError> {
    let faces = chart.vertices.as_chunks::<3>().0.iter().map(|corners| corners[0] / 3);
    let area = |[a, b, c]: [Vec2; 3]| (b - a).perp_dot(c - a);
    let overlaps = |layout: &[[Vec2; 3]]| {
        let shell: Vec<_> = faces.clone().map(|i| layout[i]).collect();
        let (overlap, complete) = crate::unwrap::check_overlaps(&shell);
        complete.then_some(overlap).ok_or(UvEditError::PackFailed)
    };
    let mut existing = None;
    for attempt in 0..8 {
        let offset = DVec2::new(0.37, 0.61) * (f64::from(attempt) * f64::from(f32::EPSILON));
        let candidate = Placement { origin: placement.origin + offset, ..placement };
        candidate.write(chart, scale, output.as_flattened_mut());
        if faces.clone().any(|face| {
            let after = area(output[face]);
            after == 0.0 || !after.is_finite() || after.signum() != area(uvs[face]).signum()
        }) {
            continue;
        }
        if faces.len() == 1 {
            return Ok(());
        }
        let after = overlaps(output)?;
        if after.is_empty() {
            return Ok(());
        }
        let before = existing.get_or_insert_with(|| overlaps(uvs));
        if before.as_ref().is_ok_and(|prior| after.iter().all(|i| prior.binary_search(i).is_ok())) {
            return Ok(());
        }
    }
    Err(UvEditError::PackFailed)
}

// A row fits in a single word. Scan each stationary triangle by horizontal
// strips so a long diagonal shell doesn't reserve its entire bounding box.
const GRID: usize = u128::BITS as usize;

fn cells(lo: usize, hi: usize) -> u128 {
    (u128::MAX << lo) & (u128::MAX >> (GRID - hi))
}

fn mark_triangle(occupied: &mut [u128; GRID], triangle: [Vec2; 3]) {
    let tri = triangle.map(|p| p.as_dvec2() * GRID as f64);
    let start = tri.iter().map(|p| p.y.floor() as usize).min().unwrap();
    let end = tri.iter().map(|p| p.y.ceil() as usize).max().unwrap().min(GRID);
    for (y, row) in occupied.iter_mut().enumerate().take(end).skip(start) {
        if *row == u128::MAX {
            continue;
        }
        let (mut left, mut right) = (GRID as f64, 0.0f64);
        for i in 0..3 {
            let (a, b) = (tri[i], tri[(i + 1) % 3]);
            if a.y.max(b.y) < y as f64 || a.y.min(b.y) > (y + 1) as f64 {
                continue;
            }
            let x = |height: f64| {
                let t = ((height - a.y) / (b.y - a.y)).clamp(0.0, 1.0);
                a.x + (b.x - a.x) * t
            };
            let (u, v) = if a.y == b.y { (a.x, b.x) } else { (x(y as f64), x((y + 1) as f64)) };
            left = left.min(u.min(v));
            right = right.max(u.max(v));
        }
        left = left.max(0.0);
        right = right.min(GRID as f64);
        if left < right {
            *row |= cells(left.floor() as usize, right.ceil() as usize);
        }
    }
}

// Repeated largest empty rectangles. Bound the number of regions so the
// compact packer's placement search stays cheap even on dense layouts.
fn free_regions(mut occupied: [u128; GRID]) -> Vec<Rect> {
    let mut regions = Vec::new();
    for _ in 0..32 {
        let mut heights = [0usize; GRID + 1];
        let mut stack = Vec::<(usize, usize)>::with_capacity(GRID);
        let mut best = (0, 0, 0, 0, 0);
        for (y, row) in occupied.iter().enumerate() {
            for (x, height) in heights[..GRID].iter_mut().enumerate() {
                *height = if row & (1 << x) == 0 { *height + 1 } else { 0 };
            }
            // Each bar represents consecutive free cells ending on this row.
            // The trailing zero closes every open rectangle.
            for (x, &height) in heights.iter().enumerate() {
                let mut start = x;
                while let Some(&(left, h)) = stack.last()
                    && h > height
                {
                    stack.pop();
                    start = left;
                    let area = (x - left) * h;
                    if area > best.0 {
                        best = (area, left, x, y + 1 - h, y + 1);
                    }
                }
                if height > 0 && stack.last().is_none_or(|&(_, h)| h < height) {
                    stack.push((start, height));
                }
            }
        }
        let (area, left, right, bottom, top) = best;
        if area == 0 {
            break;
        }
        for row in &mut occupied[bottom..top] {
            *row |= cells(left, right);
        }
        regions.push(Rect {
            origin: DVec2::new(left as f64, bottom as f64) / GRID as f64,
            size: DVec2::new((right - left) as f64, (top - bottom) as f64) / GRID as f64,
        });
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::check_overlaps;

    #[test]
    fn advanced_pack_measures_pixels_between_shells_and_at_tile_edges() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]; 2];
        for (resolution, spacing_px) in [(1024, 16), (4096, 16), (2048, 0)] {
            let options = PackOptions { resolution, spacing_px, lock_orientation: true, ..Default::default() };
            let result = pack_islands_with_options(&uv, &[1, 2], None, &[], options).unwrap();
            let gap = spacing_px as f32 / resolution as f32;
            let [a, b] = [result.corners[0], result.corners[1]];
            assert!(result.corners.iter().flatten().all(|p| p.min_element() >= gap && p.max_element() <= 1. - gap));
            let separation = (b[0].x - a[1].x).max(b[0].y - a[2].y);
            assert!(separation >= gap && separation <= gap + 1e-5);
            assert!((2. * result.scale + 3. * f64::from(gap) - 1.).abs() < 1e-5);
            assert_eq!((result.packed, result.rotated, result.pinned), (2, 0, 0));
        }
    }

    #[test]
    fn advanced_pack_respects_both_locks_and_whole_pinned_shells() {
        let x = Vec2::X * 0.5;
        let uv = [
            [x, Vec2::X, Vec2::ONE],
            [x, Vec2::ONE, x + Vec2::Y],
            [Vec2::ZERO, Vec2::X * 0.7, Vec2::Y * 0.2],
            [Vec2::new(-0., -1.), -Vec2::ONE, -Vec2::Y * 2.],
        ];
        let pack = |keep_scale, lock_orientation| {
            let options = PackOptions { keep_scale, lock_orientation, resolution: 1024, spacing_px: 16 };
            pack_islands_with_options(&uv, &[8, 8, 3, 4], Some(&[3, 8]), &[4], options)
        };
        let result = pack(true, false).unwrap();
        assert_eq!((result.packed, result.rotated, result.pinned), (1, 1, 1));
        assert_eq!(result.scale, 1.);
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        for i in [0, 1, 3] {
            assert_eq!(result.corners[i].map(bits), uv[i].map(bits));
        }
        assert!(result.corners[2].iter().all(|p| p.x <= 0.5 - 16. / 1024.));
        assert!((result.corners[2][1].distance(result.corners[2][0]) - 0.7).abs() < 1e-6);
        assert!(matches!(pack(true, true), Err(UvEditError::PackFailed)));
        let locked = pack(false, true).unwrap();
        assert!(locked.scale < 1.);
        assert_eq!(locked.rotated, 0);
        assert_eq!(locked.corners[2][0].y, locked.corners[2][1].y);
    }

    #[test]
    fn advanced_pack_translates_at_one_to_one_without_rounding_each_corner_differently() {
        let origin = Vec2::splat(0.25);
        let tri = [origin, origin + Vec2::X * 0.375, origin + Vec2::Y * 0.375];
        // A non-binary margin places the corners in different f32 exponents.
        let options = PackOptions { resolution: 1000, spacing_px: 16, lock_orientation: true, keep_scale: true };
        let result = pack_islands_with_options(&[tri], &[1], None, &[], options).unwrap();
        let after = result.corners[0].map(|p| p.as_dvec2());
        assert_eq!(after[1] - after[0], DVec2::X * 0.375);
        assert_eq!(after[2] - after[0], DVec2::Y * 0.375);
    }

    #[test]
    fn advanced_pack_rejects_impossible_spacing_stale_ids_and_missing_movable_shells() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]; 2];
        let pack = |ids: &[u32], pins: &[u32], resolution, spacing_px| {
            pack_islands_with_options(
                &uv,
                &[1, 2],
                Some(ids),
                pins,
                PackOptions { resolution, spacing_px, ..Default::default() },
            )
            .err()
        };
        assert_eq!(pack(&[1, 2], &[], 100, 40), Some(UvEditError::PackFailed));
        assert_eq!(pack(&[1, 2], &[], 0, 0), Some(UvEditError::InvalidLayout));
        assert_eq!(pack(&[1, 2], &[], 2048, u32::MAX), Some(UvEditError::InvalidLayout));
        assert_eq!(pack(&[1, 3], &[0], 2048, 8), Some(UvEditError::InvalidLayout));
        assert_eq!(pack(&[1], &[6], 2048, 8), Some(UvEditError::InvalidLayout));
        assert_eq!(pack(&[1], &[0], 2048, 8), Some(UvEditError::PinConflict));
    }

    #[test]
    fn pack_all_separates_stacked_shells_without_changing_winding_or_relative_size() {
        let a = Vec2::new(-2.0, 3.0);
        let b = a + Vec2::X;
        let c = a + Vec2::Y;
        let uv = [[a, b, c], [b, b + Vec2::Y, c], [a, a + Vec2::Y * 0.5, a + Vec2::X * 0.25], [Vec2::ZERO; 3]];
        let packed = pack_islands(&uv, &[2, 2, 9, 0], None).unwrap();
        assert_eq!(packed[3], uv[3]);
        assert_eq!(packed[0][1], packed[1][0]);
        assert_eq!(packed[0][2], packed[1][2]);
        assert!(packed[..3].iter().flatten().all(|p| p.min_element() > 0.0 && p.max_element() < 1.0));
        assert_eq!(check_overlaps(&packed[..3]), (vec![], true));
        let scale = packed[0][1].distance(packed[0][0]);
        for (before, after) in uv[..3].iter().zip(&packed) {
            let area = |[a, b, c]: [Vec2; 3]| (b - a).perp_dot(c - a);
            assert_eq!(area(*before).signum(), area(*after).signum());
            for i in 0..3 {
                let j = (i + 1) % 3;
                assert!((before[i].distance(before[j]) * scale - after[i].distance(after[j])).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn pack_selected_uses_free_space_beside_a_diagonal_and_preserves_fixed_bits() {
        let small = [Vec2::ZERO, Vec2::X * 0.2, Vec2::Y * 0.2];
        let uv = [
            [Vec2::new(-0.0, 0.0), Vec2::X, Vec2::Y],
            small.map(|p| p - Vec2::X * 2.0),
            small.map(|p| p + Vec2::X * 2.0),
            small,
            small,
        ];
        let packed = pack_islands(&uv, &[1, 2, 3, 4, 5], Some(&[4, 5])).unwrap();
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        for (before, after) in uv[..3].iter().zip(&packed) {
            assert_eq!(before.map(bits), after.map(bits));
        }
        assert_eq!(check_overlaps(&packed), (vec![], true));
        for tri in &packed[3..] {
            assert!(tri.iter().all(|p| p.x + p.y > 1.0 && p.max_element() < 1.0));
            assert!((tri[0].distance(tri[1]) - 0.2).abs() < 1e-6);
        }
    }

    #[test]
    fn retry_when_rounding_closes_a_narrow_gap() {
        let uv = [
            [Vec2::ZERO, Vec2::new(0.2, 0.25), Vec2::new(0.0, 0.25)],
            [Vec2::new(0.14, 0.175), Vec2::new(0.2, 0.0), Vec2::new(0.2, 0.12)],
        ];
        let chart = FlatChart {
            vertices: (0..6).collect(),
            coordinates: uv.iter().flatten().map(|p| p.as_dvec2()).collect(),
            size: DVec2::new(0.2, 0.25),
        };
        let placement = Placement { origin: DVec2::splat(0.5), quarter_turn: false };
        let mut output = uv;
        placement.write(&chart, 1.0, output.as_flattened_mut());
        assert_eq!(check_overlaps(&uv), (vec![], true));
        assert_eq!(check_overlaps(&output), (vec![0, 1], true));
        place_shell(&chart, placement, 1.0, &uv, &mut output).unwrap();
        assert_eq!(check_overlaps(&output), (vec![], true));
    }

    #[test]
    fn pack_selected_rejects_full_tiles_and_stale_or_empty_selections() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X, Vec2::ONE, Vec2::Y], [Vec2::ZERO, Vec2::Y, Vec2::X]];
        let pack = |ids: &[u32]| pack_islands(&uv, &[1, 1, 3], Some(ids));
        assert_eq!(pack(&[3]), Err(UvEditError::PackFailed));
        assert_eq!(pack(&[1, 2]), Err(UvEditError::InvalidLayout));
        assert_eq!(pack(&[]), Err(UvEditError::InvalidLayout));
    }
}
