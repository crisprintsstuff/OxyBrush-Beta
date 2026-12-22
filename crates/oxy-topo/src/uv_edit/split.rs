//! Detach selected UV patches by translation, keeping the other side fixed.

use super::{Bounds, GUTTER, Tile, Topology, UvEditError, place_detached};
use crate::unwrap::{check_overlaps, clear_of_unselected_uvs};
use glam::{DVec2, Vec2};
use std::collections::HashSet;

pub struct SplitFaces {
    pub corners: Vec<[Vec2; 3]>,
    /// Welded edges opened by the split, in source vertex order.
    pub borders: Vec<[u32; 2]>,
    pub patches: usize,
    pub outside_base_tile: bool,
}

/// Supply source triangle indices for complete UV polygons. Only selected
/// components touching a welded selection boundary move. Pins index corners.
pub fn split_selected_faces(
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    faces: &[usize],
    pins: &[u32],
) -> Result<SplitFaces, UvEditError> {
    let topology = Topology::new(triangles, uvs)?;
    let mut selected = vec![false; uvs.len()];
    for &i in faces {
        if i >= uvs.len() || !topology.mapped[i] || std::mem::replace(&mut selected[i], true) {
            return Err(UvEditError::InvalidLayout);
        }
    }

    let mut cuts = HashSet::new();
    let mut seeds = Vec::new();
    for (&edge, &(a, other)) in &topology.edges {
        let Some(b) = other else { continue };
        if selected[a.face] != selected[b.face]
            && topology.mapped[a.face]
            && topology.mapped[b.face]
            && a.endpoints(uvs) == b.endpoints(uvs)
        {
            cuts.insert(edge);
            seeds.push(if selected[a.face] { a.face } else { b.face });
        }
    }
    if cuts.is_empty() {
        return Err(UvEditError::SplitSelection);
    }

    let parts = topology.islands(uvs, &cuts);
    // A complete shell in a mixed selection has no new boundary. Leave
    // it in place, including its pins, and reserve its space like any neighbor.
    let mut detached = vec![false; uvs.len()];
    for i in seeds {
        detached[parts[i]] = true;
    }
    let moving: Vec<_> = parts.iter().map(|&part| detached[part]).collect();
    for &pin in pins {
        if *moving.get(pin as usize / 3).ok_or(UvEditError::InvalidLayout)? {
            return Err(UvEditError::SplitPins);
        }
    }

    let mut tile = Tile::default();
    let mut right = 1.0_f64;
    let mut bounds = vec![Bounds::EMPTY; uvs.len()];
    let mut counts = vec![0usize; uvs.len()];
    for (i, &part) in parts.iter().enumerate() {
        let mut obstacle = Bounds::EMPTY;
        for p in uvs[i].map(|p| p.as_dvec2()) {
            right = right.max(p.x);
            if moving[i] {
                bounds[part].include(p);
            } else {
                obstacle.include(p.clamp(DVec2::ZERO, DVec2::ONE));
            }
        }
        if moving[i] {
            counts[part] += 1;
        } else {
            tile.mark(obstacle);
        }
    }
    let patches: Vec<_> = counts.into_iter().enumerate().filter(|&(_, n)| n > 0).collect();
    let count = patches.len();
    // When the base tile is full, keep small patches together instead
    // of zooming out to a separate tile for every disconnected selection.
    let mut outside_base_tile = false;
    let mut spill: Option<(DVec2, Tile)> = None;
    let mut next_u = right.ceil();
    let corners = place_detached(uvs, &parts, patches, &bounds, |extent| {
        if let Some(p) = tile.place(extent) {
            return p;
        }
        outside_base_tile = true;
        if let Some((origin, grid)) = &mut spill
            && let Some(p) = grid.place(extent)
        {
            return *origin + p;
        }
        let origin = DVec2::X * next_u;
        let mut empty = Tile::default();
        if let Some(p) = empty.place(extent) {
            spill = Some((origin, empty));
            next_u += 1.;
            origin + p
        } else {
            next_u += (extent.x + 2.0 * GUTTER).ceil();
            origin + GUTTER
        }
    })?;

    // Check the rounded coordinates too. A narrow slit can disappear
    // in f32 even if every triangle still has the correct winding.
    for (edge, (a, other)) in topology.edges {
        let Some(b) = other else { continue };
        if !moving[a.face] && !moving[b.face] {
            continue;
        }
        let welded = !cuts.contains(&edge) && a.endpoints(uvs) == b.endpoints(uvs);
        if welded != (a.endpoints(&corners) == b.endpoints(&corners)) {
            return Err(UvEditError::SplitPlacement);
        }
    }
    let placed: Vec<_> = faces.iter().filter(|&&i| moving[i]).map(|&i| corners[i]).collect();
    let (overlap, complete) = check_overlaps(&placed);
    if !complete || !overlap.is_empty() || !clear_of_unselected_uvs(uvs, &moving, &placed) {
        return Err(UvEditError::SplitPlacement);
    }
    let mut borders: Vec<_> = cuts.into_iter().collect();
    borders.sort_unstable();
    Ok(SplitFaces { corners, borders, patches: count, outside_base_tile })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn larger_selected_side_moves_rigidly_and_existing_separate_shell_stays_fixed() {
        let triangles = [[0, 1, 2], [2, 1, 3], [2, 3, 4], [4, 3, 5]];
        let a = Vec2::new(-0., 0.);
        let b = Vec2::X * 0.25;
        let c = Vec2::Y * 0.25;
        let d = b + c;
        let e = c * 2.;
        let uvs = [[a, b, c], [c, b, d], [c, d, e], [e + b, d + b, e + b * 2.]];
        let result = split_selected_faces(&triangles, &uvs, &[3, 2, 1], &[0, 9]).unwrap();
        assert_eq!(result.borders, [[1, 2]]);
        assert_eq!(result.patches, 1);
        assert!(!result.outside_base_tile);
        let moved = result.corners;
        let delta = moved[1][0] - c;
        assert_ne!(delta, Vec2::ZERO);
        for i in [1, 2] {
            assert_eq!(moved[i], uvs[i].map(|p| p + delta));
        }
        for i in [0, 3] {
            let bits = |tri: [Vec2; 3]| tri.map(|p| p.to_array().map(f32::to_bits));
            assert_eq!(bits(moved[i]), bits(uvs[i]));
        }
        assert_eq!(split_selected_faces(&triangles, &moved, &[1, 2], &[]).err(), Some(UvEditError::SplitSelection));
    }

    #[test]
    fn disconnected_patches_share_overflow_space_and_keep_pin_conflicts_atomic() {
        let triangles = [[0, 1, 2], [2, 1, 3], [2, 3, 4], [4, 3, 5], [6, 7, 8]];
        let pts = [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE, 2. * Vec2::Y, Vec2::ONE + Vec2::Y];
        let mut uvs = [[Vec2::ZERO; 3]; 5];
        for i in 0..4 {
            uvs[i] = triangles[i].map(|v| pts[v as usize] * 0.25 + 2. * Vec2::X);
        }
        uvs[4] = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let split = |faces: &[usize], pins: &[u32]| split_selected_faces(&triangles, &uvs, faces, pins);
        assert_eq!(split(&[0, 3], &[10]).err(), Some(UvEditError::SplitPins));
        assert_eq!(split(&[0, 0], &[]).err(), Some(UvEditError::InvalidLayout));
        assert_eq!(split(&[5], &[]).err(), Some(UvEditError::InvalidLayout));
        assert_eq!(split(&[0], &[15]).err(), Some(UvEditError::InvalidLayout));
        assert_eq!(split(&[0, 1, 2, 3], &[]).err(), Some(UvEditError::SplitSelection));
        let result = split(&[0, 3], &[3]).unwrap();
        assert!(result.outside_base_tile);
        assert_eq!(result.patches, 2);
        assert_eq!(result.borders, [[1, 2], [3, 4]]);
        assert_eq!(result.corners, split(&[3, 0], &[]).unwrap().corners);
        for i in [0, 3] {
            assert!(result.corners[i].iter().all(|p| p.x > 3. && p.x < 4.));
        }
        for i in [1, 2, 4] {
            assert_eq!(result.corners[i], uvs[i]);
        }
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
    }
}
