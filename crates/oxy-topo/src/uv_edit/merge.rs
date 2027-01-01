//! Merge selected UV points without changing the source mesh.
use std::collections::{HashMap, HashSet};

use glam::{DVec2, Vec2};

use super::{UvEditError, valid_edit};

#[derive(Clone, Copy, Debug)]
pub enum MergeMode {
    AtCenter,
    AtCursor(Vec2),
    ByDistance(f32),
}

#[derive(Default)]
struct Group {
    sum: DVec2,
    count: usize,
    pin: Option<Vec2>,
}

/// Each corner has a fan ID (its representative corner in face * 3 + corner
/// order). Select any corner in a fan to move all its occurrences together.
/// Distance is measured in UV units. A pinned group keeps the pinned position.
pub fn merge_points(
    uvs: &[[Vec2; 3]],
    fans: &[u32],
    selection: &[u32],
    pins: &[u32],
    mode: MergeMode,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    merge_groups(uvs, fans, selection, pins, mode, None)
}

/// Merge selected UV fans independently at each source vertex. Unselected
/// copies and vertices with only one selected fan stay fixed. Each group
/// uses its own center or pinned position, regardless of UV distance.
pub fn merge_matching_points(
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    fans: &[u32],
    selection: &[u32],
    pins: &[u32],
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    if triangles.len() != uvs.len() {
        return Err(UvEditError::InvalidLayout);
    }
    merge_groups(uvs, fans, selection, pins, MergeMode::AtCenter, Some(triangles.as_flattened()))
}

fn merge_groups(
    uvs: &[[Vec2; 3]],
    fans: &[u32],
    selection: &[u32],
    pins: &[u32],
    mode: MergeMode,
    vertices: Option<&[u32]>,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let points = uvs.as_flattened();
    if fans.len() != points.len() {
        return Err(UvEditError::InvalidLayout);
    }
    let fan = |&i: &u32| fans.get(i as usize).copied().ok_or(UvEditError::InvalidLayout);
    let mut ids = selection.iter().map(fan).collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return Err(UvEditError::MergeSelection);
    }
    let pinned = pins.iter().map(fan).collect::<Result<HashSet<_>, _>>()?;
    let cursor = match mode {
        MergeMode::AtCursor(p) if p.is_finite() => Some(p),
        MergeMode::AtCursor(_) => return Err(UvEditError::MergeTarget),
        _ => None,
    };
    let mut cells = HashMap::new();
    let mut vertex_groups = HashMap::new();
    let mut groups = vec![];
    let mut membership = HashMap::with_capacity(ids.len());
    for id in ids {
        let &point = points.get(id as usize).ok_or(UvEditError::InvalidLayout)?;
        if !point.is_finite() || fans[id as usize] != id {
            return Err(UvEditError::InvalidLayout);
        }
        let index = match (mode, vertices) {
            (MergeMode::AtCenter, Some(vertices)) => {
                *vertex_groups.entry(vertices[id as usize]).or_insert(groups.len())
            }
            (MergeMode::ByDistance(d), _) if d.is_finite() && d > 0. => {
                nearest_seed(&mut cells, point.as_dvec2(), f64::from(d), groups.len())
            }
            (MergeMode::ByDistance(_), _) => return Err(UvEditError::MergeTarget),
            _ => 0,
        };
        if index == groups.len() {
            groups.push(Group::default());
        }
        let group = &mut groups[index];
        if pinned.contains(&id) && group.pin.replace(point).or(cursor).is_some_and(|p| p != point) {
            return Err(UvEditError::MergePins);
        }
        group.sum += point.as_dvec2();
        group.count += 1;
        membership.insert(id, index);
    }

    let mut corners = uvs.to_vec();
    let mut changed = false;
    for (face, tri) in corners.iter_mut().enumerate() {
        for (corner, p) in tri.iter_mut().enumerate() {
            let id = fans[3 * face + corner];
            let Some(&index) = membership.get(&id) else { continue };
            if *p != points[id as usize] || vertices.is_some_and(|v| v[3 * face + corner] != v[id as usize]) {
                return Err(UvEditError::InvalidLayout);
            }
            let group = &groups[index];
            if group.count > 1 && !pinned.contains(&id) {
                let target = cursor.or(group.pin).unwrap_or_else(|| (group.sum / group.count as f64).as_vec2());
                if *p != target {
                    *p = target;
                    changed = true;
                }
            }
        }
        if *tri != uvs[face] && !valid_edit(uvs[face], *tri) {
            return Err(UvEditError::MergeFold);
        }
    }
    changed.then_some(corners).ok_or(UvEditError::NoMerge)
}

// Only seeds enter the grid. Even a stack of coincident points takes
// linear work. Tie-break by group number, independent of hash iteration.
fn nearest_seed(cells: &mut HashMap<[u64; 2], Vec<(DVec2, usize)>>, p: DVec2, distance: f64, next: usize) -> usize {
    let cell = (p / distance).floor();
    // Floating cell coordinates also cover tiny distances and distant tiles.
    let key = |cell: DVec2| cell.to_array().map(|v| if v == 0. { 0 } else { v.to_bits() });
    let mut best = (distance * distance, next);
    for x in -1..=1 {
        for y in -1..=1 {
            let neighbor = cell + DVec2::new(f64::from(x), f64::from(y));
            if let Some(seeds) = cells.get(&key(neighbor)) {
                for &(seed, id) in seeds {
                    let candidate = (seed.distance_squared(p), id);
                    if candidate < best {
                        best = candidate;
                    }
                }
            }
        }
    }
    if best.1 == next {
        cells.entry(key(cell)).or_default().push((p, next));
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    // The middle border has two UV copies. Each endpoint is shared
    // between two triangles on just one side.
    fn card() -> ([[Vec2; 3]; 4], [u32; 12]) {
        let (a, b) = (Vec2::X * 0.375, Vec2::X * 0.625);
        let (c, d) = (a + Vec2::Y, b + Vec2::Y);
        (
            [[Vec2::ZERO, a, c], [Vec2::ZERO, c, Vec2::Y], [b, Vec2::X, Vec2::ONE], [b, Vec2::ONE, d]],
            [0, 1, 2, 0, 2, 5, 6, 7, 8, 6, 8, 11],
        )
    }

    const TRIANGLES: [[u32; 3]; 4] = [[0, 1, 2], [0, 2, 3], [1, 4, 5], [1, 5, 2]];

    #[test]
    fn matching_merges_each_endpoint_once_and_respects_independent_pins() {
        let (uv, fans) = card();
        let merge = |pins: &[u32]| merge_matching_points(&TRIANGLES, &uv, &fans, &[11, 6, 4, 9, 1, 0], pins);
        let mut expected = uv;
        for i in [1, 6, 9, 2, 4, 11] {
            expected.as_flattened_mut()[i].x = 0.5;
        }
        assert_eq!(merge(&[]).unwrap(), expected);
        for i in [1, 6, 9] {
            expected.as_flattened_mut()[i] = uv[3][0];
        }
        assert_eq!(merge(&[9]).unwrap(), expected);
        for i in [2, 4, 11] {
            expected.as_flattened_mut()[i] = uv[1][1];
        }
        assert_eq!(merge(&[9, 4]).unwrap(), expected);
        assert_eq!(merge(&[9, 2, 11]), Err(UvEditError::MergePins));
    }

    #[test]
    fn matching_uses_only_selected_copies_even_at_stacked_junctions() {
        let triangles = [[0, 1, 2], [0, 3, 4], [0, 5, 6], [7, 8, 9]];
        let fans = std::array::from_fn::<_, 12, _>(|i| i as u32);
        let uv = [0., 0.25, 0.5, 0.].map(|x| [Vec2::X * x, Vec2::X, Vec2::Y]);
        let merge = |ids: &[u32]| merge_matching_points(&triangles, &uv, &fans, ids, &[]);
        let mut expected = uv;
        for i in [0, 1] {
            expected[i][0].x = 0.125;
        }
        assert_eq!(merge(&[0, 3, 9]).unwrap(), expected);
        for tri in &mut expected[..3] {
            tri[0].x = 0.25;
        }
        assert_eq!(merge(&[6, 0, 3, 9]).unwrap(), expected);
        assert_eq!(merge(&[0, 9]), Err(UvEditError::NoMerge));
    }

    #[test]
    fn matching_rejects_folds_and_inconsistent_source_data() {
        let (mut uv, fans) = card();
        let merge = |tris: &[[u32; 3]], uv: &[[Vec2; 3]]| merge_matching_points(tris, uv, &fans, &[1, 6, 2, 11], &[]);
        assert_eq!(merge(&TRIANGLES[..3], &uv), Err(UvEditError::InvalidLayout));
        let mut inconsistent = TRIANGLES;
        inconsistent[3][0] = 10;
        assert_eq!(merge(&inconsistent, &uv), Err(UvEditError::InvalidLayout));
        // Put the right shell to the left so the midpoint crosses both outer borders.
        for p in uv[2..].iter_mut().flatten() {
            p.x -= 2.;
        }
        assert_eq!(merge(&TRIANGLES, &uv), Err(UvEditError::MergeFold));
    }

    #[test]
    fn center_weights_one_vote_per_fan_and_moves_every_copy() {
        let (uv, fans) = card();
        let result = merge_points(&uv, &fans, &[9, 1, 6], &[], MergeMode::AtCenter).unwrap();
        let mut expected = uv;
        for c in [1, 6, 9] {
            expected.as_flattened_mut()[c] = Vec2::X * 0.5;
        }
        assert_eq!(result, expected);
        assert_eq!(merge_points(&uv, &fans, &[6, 9], &[], MergeMode::AtCenter), Err(UvEditError::MergeSelection));
    }

    #[test]
    fn cursor_and_pins_are_exact_and_conflicts_are_atomic() {
        let (uv, fans) = card();
        let p = Vec2::new(0.467, -0.14);
        let result = merge_points(&uv, &fans, &[1, 6], &[], MergeMode::AtCursor(p)).unwrap();
        assert_eq!(result[0][1], p);
        assert_eq!(result[3][0], p);
        let pinned = merge_points(&uv, &fans, &[1, 6], &[9], MergeMode::AtCenter).unwrap();
        assert_eq!(pinned[0][1], uv[3][0]);
        assert_eq!(pinned[2..], uv[2..]);
        assert_eq!(merge_points(&uv, &fans, &[1, 6], &[9], MergeMode::AtCursor(p)), Err(UvEditError::MergePins));
        assert_eq!(
            merge_points(&uv, &fans, &[1, 6, 2, 11], &[4, 11], MergeMode::ByDistance(0.25)),
            Err(UvEditError::MergePins)
        );
        assert_eq!(
            merge_points(&uv, &fans, &[1, 6], &[], MergeMode::AtCursor(Vec2::NAN)),
            Err(UvEditError::MergeTarget)
        );
    }

    #[test]
    fn distance_is_inclusive_and_scoped_to_selected_points() {
        let (uv, fans) = card();
        let merge = |selection: &[u32], d| merge_points(&uv, &fans, selection, &[], MergeMode::ByDistance(d));
        let joined = merge(&[6, 1, 11, 4], 0.25).unwrap();
        assert_eq!(joined, merge(&[4, 11, 1, 6], 0.25).unwrap());
        assert_eq!(joined[0][1], joined[2][0]);
        assert_eq!(joined[1][1], joined[3][2]);
        assert_eq!(joined[1][1] - joined[0][1], Vec2::Y);
        let partial = merge(&[6, 1, 4], 0.25).unwrap();
        assert_eq!(partial[1][1], uv[1][1]);
        assert_eq!(partial[3][2], uv[3][2]);
        assert_eq!(merge(&[6, 1], 0.24), Err(UvEditError::NoMerge));
        for d in [0., -1., f32::INFINITY, f32::NAN] {
            assert_eq!(merge(&[6, 1], d), Err(UvEditError::MergeTarget));
        }
    }

    #[test]
    fn distance_uses_nearest_seed_without_transitive_bridging() {
        let mut cells = HashMap::new();
        for (x, expected) in [(-0.5, 0), (0.25, 0), (1., 1), (0.4, 1), (0.25, 0)] {
            let n: usize = cells.values().map(Vec::len).sum();
            assert_eq!(nearest_seed(&mut cells, DVec2::new(x, 0.), 1., n), expected);
        }
        assert_eq!(nearest_seed(&mut cells, DVec2::new(1.8, 0.8), 1., 2), 2);
    }

    #[test]
    fn unsafe_merge_or_stale_selection_rejects_the_whole_edit() {
        let (uv, fans) = card();
        for mode in [MergeMode::AtCenter, MergeMode::ByDistance(0.4)] {
            assert_eq!(merge_points(&uv, &fans, &[1, 6, 2, 5], &[], mode), Err(UvEditError::MergeFold));
        }
        assert_eq!(merge_points(&uv, &fans, &[1, 6], &[], MergeMode::AtCursor(-Vec2::X)), Err(UvEditError::MergeFold));
        assert_eq!(merge_points(&uv, &fans, &[1, 12], &[], MergeMode::AtCenter), Err(UvEditError::InvalidLayout));
        assert_eq!(merge_points(&uv, &fans, &[1, 6], &[12], MergeMode::AtCenter), Err(UvEditError::InvalidLayout));
    }
}
