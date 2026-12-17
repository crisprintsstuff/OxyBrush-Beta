//! Flatten just the faces of a selected UV island.

use glam::{DVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

use super::pins::fit_pinned_charts;
use super::{Bounds, GUTTER, Tile, UvEditError, valid_edit};
use crate::unwrap::{check_overlaps, clear_of_unselected_uvs, stretch_count, unwrap_and_pack};
use crate::uv_cut::UvCutTopology;

pub struct ReunwrappedIsland {
    pub corners: Vec<[Vec2; 3]>,
    pub proposed_seams: Vec<[u32; 2]>,
    pub outside_base_tile: bool,
    pub previous_stretch: usize,
}

/// Rebuild one island from its source triangles. `selection` contains its
/// original triangle indices. The other corners are copied without arithmetic.
pub fn reunwrap_island(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    seams: &[[u32; 2]],
    selection: &[usize],
) -> Result<ReunwrappedIsland, UvEditError> {
    reunwrap_island_with_pins(positions, triangles, uvs, seams, selection, &[])
}

/// Rebuild a selection while holding its marked corners in atlas space.
pub fn reunwrap_island_with_pins(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    seams: &[[u32; 2]],
    selection: &[usize],
    pins: &[u32],
) -> Result<ReunwrappedIsland, UvEditError> {
    if triangles.len() != uvs.len() || uvs.iter().flatten().any(|uv| !uv.is_finite()) {
        return Err(UvEditError::InvalidLayout);
    }
    if pins.iter().any(|pin| (pin / 3) as usize >= uvs.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    if selection.is_empty() {
        return Err(UvEditError::IslandSelection);
    }

    let mut selected = vec![false; uvs.len()];
    let mut island_triangles = Vec::with_capacity(selection.len());
    let mut island_uvs = Vec::with_capacity(selection.len());
    let mut island_pins = Vec::new();
    let pins: HashSet<_> = pins.iter().map(|&pin| pin as usize).collect();
    for (local, &face) in selection.iter().enumerate() {
        let Some(flag) = selected.get_mut(face) else { return Err(UvEditError::IslandSelection) };
        if std::mem::replace(flag, true) {
            return Err(UvEditError::IslandSelection);
        }
        island_triangles.push(triangles[face]);
        island_uvs.push(uvs[face]);
        island_pins
            .extend((0..3).filter(|&corner| pins.contains(&(face * 3 + corner))).map(|corner| local * 3 + corner));
    }

    let marks: HashSet<_> = seams.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    let mut seam_uses = HashMap::<_, usize>::new();
    for &[a, b, c] in &island_triangles {
        for (a, b) in [(a, b), (b, c), (c, a)] {
            let edge = [a.min(b), a.max(b)];
            if marks.contains(&edge) {
                *seam_uses.entry(edge).or_default() += 1;
            }
        }
    }
    // A seam along the selection boundary is already an open mesh edge.
    let interior_marks: Vec<_> =
        seam_uses.into_iter().filter_map(|(edge, count)| (count == 2).then_some(edge)).collect();
    let rebuilt = unwrap_and_pack(positions, &island_triangles, &interior_marks).map_err(UvEditError::IslandUnwrap)?;
    let new_bounds = uv_bounds(rebuilt.corners.iter().flatten());
    let old_bounds = uv_bounds(island_uvs.iter().flatten());
    let extent = new_bounds.hi - new_bounds.lo;
    let scale = 0.98 * ((old_bounds.hi - old_bounds.lo) / extent).min_element();
    if !scale.is_finite() || scale <= 0.0 {
        return Err(UvEditError::IslandPlacement);
    }
    let extent = extent * scale;
    let place = |origin: DVec2| -> Option<Vec<_>> {
        rebuilt
            .corners
            .iter()
            .map(|&before| {
                let after = before.map(|p| (origin + (p.as_dvec2() - new_bounds.lo) * scale).as_vec2());
                valid_edit(before, after).then_some(after)
            })
            .collect()
    };

    let centered = (old_bounds.lo + old_bounds.hi - extent) * 0.5;
    let initial = place(centered);
    let constrained = !island_pins.is_empty();
    let placed = if constrained {
        let cut = UvCutTopology::from_seams(&island_triangles, &rebuilt.cut_edges).ok_or(UvEditError::PinConflict)?;
        let initial = initial.ok_or(UvEditError::PinConflict)?;
        let placed = fit_pinned_charts(&cut, &initial, &island_uvs, &island_pins).ok_or(UvEditError::PinConflict)?;
        if placed == island_uvs || !clear_of_unselected_uvs(uvs, &selected, &placed) {
            return Err(UvEditError::PinConflict);
        }
        placed
    } else if let Some(placed) = initial.filter(|proposed| clear_of_unselected_uvs(uvs, &selected, proposed)) {
        placed
    } else {
        let mut tile = Tile::default();
        let mut atlas_right = 1.0f64;
        for (uv, &selected) in uvs.iter().zip(&selected) {
            if selected {
                continue;
            }
            let bounds = uv_bounds(uv.iter());
            atlas_right = atlas_right.max(bounds.hi.x);
            let clipped = Bounds { lo: bounds.lo.max(DVec2::ZERO), hi: bounds.hi.min(DVec2::ONE) };
            if clipped.lo.cmplt(clipped.hi).all() {
                tile.mark(clipped);
            }
        }
        let origin = tile.place(extent).unwrap_or_else(|| DVec2::new(atlas_right.ceil() + GUTTER, GUTTER));
        place(origin).ok_or(UvEditError::IslandPlacement)?
    };

    let (overlapping, complete) = check_overlaps(&placed);
    if !complete || !overlapping.is_empty() {
        return Err(if constrained { UvEditError::PinConflict } else { UvEditError::IslandPlacement });
    }
    let bounds = uv_bounds(placed.iter().flatten());
    let outside_base_tile = !bounds.lo.cmpge(DVec2::ZERO).all() || !bounds.hi.cmple(DVec2::ONE).all();
    let mut corners = uvs.to_vec();
    for (&face, uv) in selection.iter().zip(placed) {
        corners[face] = uv;
    }
    let proposed_seams = rebuilt.cut_edges.into_iter().filter(|edge| !marks.contains(edge)).collect();
    let previous_stretch = stretch_count(positions, &island_triangles, &island_uvs);
    Ok(ReunwrappedIsland { corners, proposed_seams, outside_base_tile, previous_stretch })
}

fn uv_bounds<'a>(uvs: impl Iterator<Item = &'a Vec2>) -> Bounds {
    uvs.fold(Bounds::EMPTY, |mut bounds, uv| {
        bounds.include(uv.as_dvec2());
        bounds
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::review_layout;

    #[test]
    fn reunwrap_fits_three_pins_including_an_interior_pin_on_a_mirrored_island() {
        let positions = [Vec3::ZERO, Vec3::X, Vec2::ONE.extend(0.0), Vec3::Y, Vec2::splat(0.5).extend(0.0)];
        let faces = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
        let points = [
            Vec2::new(0.85, -0.0),
            Vec2::new(0.1, 0.05),
            Vec2::new(0.13, 0.9),
            Vec2::new(0.88, 0.82),
            Vec2::new(0.34, 0.48),
        ];
        let uv = faces.map(|tri| tri.map(|v| points[v as usize]));
        let selection = [0, 1, 2, 3];
        let pins = [0, 1, 2];
        let after = reunwrap_island_with_pins(&positions, &faces, &uv, &[], &selection, &pins).unwrap();
        assert_ne!(after.corners, uv);
        for (&pin, vertex) in pins.iter().zip([0, 1, 4]) {
            let at = after.corners[pin as usize / 3][pin as usize % 3];
            assert_eq!(at.to_array().map(f32::to_bits), points[vertex].to_array().map(f32::to_bits));
        }
        assert!(faces.iter().flatten().zip(after.corners.iter().flatten()).all(|(&v, &uv)| v != 4 || uv == points[4]));
        let review = review_layout(&positions, &faces, &after.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(matches!(
            reunwrap_island_with_pins(&positions, &faces, &uv, &[], &selection, &(0..12).collect::<Vec<_>>()),
            Err(UvEditError::PinConflict)
        ));
    }

    #[test]
    fn reunwrap_changes_only_selected_corners_even_when_the_rest_overlaps() {
        let positions = [
            Vec3::ZERO,
            Vec3::X,
            Vec3::ONE.truncate().extend(0.0),
            Vec3::Y,
            Vec3::new(0.5, 0.5, 0.0),
            2.0 * Vec3::X,
            2.0 * Vec3::X + Vec3::Y,
            3.0 * Vec3::X,
        ];
        let faces = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4], [5, 6, 7], [5, 6, 7]];
        let points = [Vec2::ZERO, Vec2::X * 0.35, Vec2::splat(0.35), Vec2::Y * 0.35, Vec2::new(0.32, 0.08)];
        let mut before = faces.map(|tri| tri.map(|v| points.get(v as usize).copied().unwrap_or_default()));
        before[4] = [Vec2::new(0.6, -0.0), Vec2::new(0.9, 0.1), Vec2::new(0.6, 0.4)];
        before[5] = before[4];
        let after = reunwrap_island(&positions, &faces, &before, &[[5, 6]], &[0, 1, 2, 3]).unwrap();
        assert!(after.previous_stretch > 0);
        assert!(!after.outside_base_tile);
        assert!(!after.corners[..4].eq(&before[..4]));
        let bits = |uv: Vec2| uv.to_array().map(f32::to_bits);
        for (a, b) in before[4..].iter().flatten().zip(after.corners[4..].iter().flatten()) {
            assert_eq!(bits(*a), bits(*b));
        }
        let review = review_layout(&positions, &faces, &after.corners);
        assert!(review.stretched.iter().all(|&face| face >= 4));
        assert!(review.overlap_complete);
        assert_eq!(review.overlapping, [4, 5]);
    }

    #[test]
    fn reunwrap_leaves_a_full_base_tile_and_its_existing_uvs_in_place() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)];
        let faces = [[0, 1, 2], [0, 1, 2], [2, 1, 3]];
        let before = [
            [Vec2::splat(0.2), Vec2::new(0.4, 0.2), Vec2::new(0.2, 0.3)],
            [Vec2::ZERO, Vec2::X, Vec2::Y],
            [Vec2::Y, Vec2::X, Vec2::ONE],
        ];
        let after = reunwrap_island(&positions, &faces, &before, &[], &[0]).unwrap();
        assert!(after.outside_base_tile);
        assert_eq!(after.corners[1..], before[1..]);
        assert!(after.corners[0].iter().all(|uv| uv.x > 1.0));
        let review = review_layout(&positions, &faces, &after.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
    }
}
