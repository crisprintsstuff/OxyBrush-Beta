//! Join one continuous pair of shell borders in the existing UV layout.
use super::{Side, Topology, UvEdge, UvEditError, pins::fit_charts, root};
use crate::{
    unwrap::{check_overlaps, clear_of_unselected_uvs},
    uv_cut::UvCutTopology,
};
use glam::{Vec2, Vec3};
use std::collections::{HashMap, HashSet};

pub struct StitchedChain {
    pub corners: Vec<[Vec2; 3]>,
    /// Welded source edges in sorted order for preview overlays.
    pub edges: Vec<[u32; 2]>,
}

/// Hold the selected side fixed. One edge grows along both matching border
/// fans. Multiple edges specify an exact continuous run on the same side.
/// Only the opposite island is fitted to the paired endpoints.
/// Pins are zero-based source corner indices (face * 3 + corner).
pub fn stitch_chain(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
) -> Result<StitchedChain, UvEditError> {
    if triangles.iter().flatten().any(|&v| v as usize >= positions.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    let topology = Topology::new(triangles, uvs)?;
    let &seed = selection.first().ok_or(UvEditError::StitchSelection)?;
    let (fixed, moving) = topology.pair(seed).ok_or(UvEditError::StitchSelection)?;
    let islands = topology.islands(uvs, &HashSet::new());
    let (fixed, moving) = (islands[fixed.face], islands[moving.face]);
    if fixed == moving {
        return Err(UvEditError::StitchSelection);
    }
    let (fans, mut pairs) = border_pairs(&topology, uvs, &islands, fixed, moving);
    if selection.len() > 1 {
        let mut requested = HashMap::new();
        for edge in selection {
            let pair = pairs.remove(&edge.vertices).ok_or(UvEditError::StitchSelection)?;
            if pair.0.face != edge.face {
                return Err(UvEditError::StitchSelection);
            }
            requested.insert(edge.vertices, pair);
        }
        pairs = requested;
    }
    let edges = connected_edges(&pairs, &fans, seed.vertices);
    if selection.len() > 1 && edges.len() != selection.len() {
        return Err(UvEditError::StitchSelection);
    }
    let selected: Vec<_> = islands.iter().map(|&i| i == moving).collect();
    let mut targets = HashMap::new();
    for edge in &edges {
        let (a, b) = pairs[edge];
        for (c, target) in b.corners.into_iter().zip(a.endpoints(uvs)) {
            if targets.insert(fans[3 * b.face + c], target).is_some_and(|old| old != target) {
                return Err(UvEditError::StitchFold);
            }
        }
    }
    let mut has_pins = false;
    for &pin in pins {
        let index = pin as usize;
        let &fan = fans.get(index).ok_or(UvEditError::InvalidLayout)?;
        if selected[index / 3] {
            has_pins = true;
            let point = uvs[index / 3][index % 3];
            if targets.insert(fan, point).is_some_and(|old| old != point) {
                return Err(UvEditError::StitchPins);
            }
        }
    }

    // Compact only the moving chart. The fit first removes rotation and
    // scale, then spreads the residual of a curved join harmonically.
    let mut cut = UvCutTopology { triangles: Vec::new(), source_vertices: Vec::new(), seams: Vec::new() };
    let mut local = HashMap::new();
    let mut before = Vec::new();
    let mut desired = Vec::new();
    let mut anchors = Vec::new();
    for (i, &move_face) in selected.iter().enumerate() {
        if !move_face {
            continue;
        }
        let mut uv = uvs[i];
        let ids = std::array::from_fn(|c| {
            let fan = fans[i * 3 + c];
            if let Some(&point) = targets.get(&fan) {
                anchors.push(before.len() * 3 + c);
                uv[c] = point;
            }
            *local.entry(fan).or_insert_with(|| {
                cut.source_vertices.push(triangles[i][c]);
                cut.source_vertices.len() - 1
            })
        });
        cut.triangles.push(ids);
        before.push(uvs[i]);
        desired.push(uv);
    }
    let fitted = fit_charts(&cut, &before, &desired, &anchors, false).ok_or(if has_pins {
        UvEditError::StitchPins
    } else {
        UvEditError::StitchFold
    })?;
    let clear = |candidate: &[[Vec2; 3]]| {
        let (overlap, complete) = check_overlaps(candidate);
        complete && overlap.is_empty() && clear_of_unselected_uvs(uvs, &selected, candidate)
    };
    let fitted = if let Ok(relaxed) = super::relax::relax_stitch(positions, &cut, &fitted, &anchors)
        && clear(&relaxed)
    {
        relaxed
    } else if clear(&fitted) {
        fitted
    } else {
        return Err(UvEditError::StitchOverlap);
    };
    let mut corners = uvs.to_vec();
    let destinations = corners.iter_mut().zip(&selected).filter_map(|(uv, &moving)| moving.then_some(uv));
    for (dst, src) in destinations.zip(fitted) {
        *dst = src;
    }
    for &pin in pins {
        let i = pin as usize;
        corners[i / 3][i % 3] = uvs[i / 3][i % 3];
    }
    // A coincident edge elsewhere could close a slit or join a third shell.
    for (edge, (a, b)) in topology.edges {
        if let Some(b) = b
            && (selected[a.face] || selected[b.face])
        {
            let shared = a.endpoints(&corners) == b.endpoints(&corners);
            if shared != (a.endpoints(uvs) == b.endpoints(uvs) || edges.binary_search(&edge).is_ok()) {
                return Err(UvEditError::StitchFold);
            }
        }
    }
    Ok(StitchedChain { corners, edges })
}

type BorderPairs = HashMap<[u32; 2], (Side, Side)>;

fn border_pairs(
    topology: &Topology,
    uvs: &[[Vec2; 3]],
    islands: &[usize],
    fixed: usize,
    moving: usize,
) -> (Vec<usize>, BorderPairs) {
    let mut fans: Vec<_> = (0..3 * uvs.len()).collect();
    let mut pairs = HashMap::new();
    for (&edge, &(a, b)) in &topology.edges {
        let Some(b) = b else { continue };
        let (i, j) = (islands[a.face], islands[b.face]);
        if i == j && (i == fixed || i == moving) && a.endpoints(uvs) == b.endpoints(uvs) {
            for (x, y) in a.corners.into_iter().zip(b.corners) {
                let x = root(&mut fans, a.face * 3 + x);
                let y = root(&mut fans, b.face * 3 + y);
                fans[x.max(y)] = x.min(y);
            }
        } else if (i, j) == (fixed, moving) {
            pairs.insert(edge, (a, b));
        } else if (i, j) == (moving, fixed) {
            pairs.insert(edge, (b, a));
        }
    }
    for i in 0..fans.len() {
        fans[i] = root(&mut fans, i);
    }
    (fans, pairs)
}

// A shared mesh vertex alone is insufficient at a slit or a bow tie.
// Require continuity of the UV corner fan on *both* sides of each step.
fn connected_edges(pairs: &BorderPairs, fans: &[usize], seed: [u32; 2]) -> Vec<[u32; 2]> {
    let ends =
        |(a, b): (Side, Side)| [0, 1].map(|i| (fans[3 * a.face + a.corners[i]], fans[3 * b.face + b.corners[i]]));
    let mut links = HashMap::new();
    for (&edge, &pair) in pairs {
        for end in ends(pair) {
            links.entry(end).or_insert_with(Vec::new).push(edge);
        }
    }
    let mut pending = vec![seed];
    let mut seen = HashSet::new();
    while let Some(edge) = pending.pop() {
        if seen.insert(edge) {
            for end in ends(pairs[&edge]) {
                if let Some(next) = links.remove(&end) {
                    pending.extend(next);
                }
            }
        }
    }
    let mut result: Vec<_> = seen.into_iter().collect();
    result.sort_unstable();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Strip {
        positions: Vec<Vec3>,
        triangles: Vec<[u32; 3]>,
        uv: Vec<[Vec2; 3]>,
        border: Vec<UvEdge>,
    }

    // Two strips, each three squares tall. A slight bend in one border
    // prevents a single similarity transform from aligning all endpoints.
    fn strip() -> Strip {
        let positions: Vec<_> = (0..12).map(|v| Vec3::new((v % 3) as f32, (v / 3) as f32, 0.)).collect();
        let mut triangles = Vec::new();
        let mut uv = Vec::new();
        let mut border = Vec::new();
        for column in 0..2 {
            for row in 0..3 {
                let a = 3 * row + column;
                if column == 0 {
                    border.push(UvEdge { face: triangles.len(), vertices: [a + 1, a + 4] });
                }
                for face in [[a, a + 1, a + 4], [a, a + 4, a + 3]] {
                    triangles.push(face);
                    uv.push(face.map(|i| {
                        let p = positions[i as usize].truncate();
                        if column == 0 { p } else { p + Vec2::X * if i == 4 { 0.38 } else { 0.3 } }
                    }));
                }
            }
        }
        Strip { positions, triangles, uv, border }
    }

    #[test]
    fn stitch_chain_fits_both_directions_and_holds_pins_and_other_shells() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        triangles.push([12, 13, 14]);
        uv.push([Vec2::NEG_X, Vec2::new(-0.0, 0.), Vec2::Y]);
        // Pin a free point on the moving side as well as the held shell.
        let result = stitch_chain(&positions, &triangles, &uv, &border[1..2], &[1, 19]).unwrap();
        assert_eq!(result.edges, [[1, 4], [4, 7], [7, 10]]);
        assert_eq!(&result.corners[..6], &uv[..6]);
        assert_eq!(result.corners[6][1], uv[6][1]);
        assert_eq!(
            result.corners[12].map(|v| v.to_array().map(f32::to_bits)),
            uv[12].map(|v| v.to_array().map(f32::to_bits))
        );
        let topology = Topology::new(&triangles, &result.corners).unwrap();
        for edge in border {
            let (a, b) = topology.pair(edge).unwrap();
            assert_eq!(a.endpoints(&result.corners), b.endpoints(&result.corners));
        }
        assert!(uv.iter().zip(&result.corners).all(|(&a, &b)| super::super::valid_edit(a, b)));
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
    }

    #[test]
    fn stitch_chain_respects_an_explicit_run_and_rejects_gaps_or_wrong_sides() {
        let Strip { positions, triangles, mut uv, border } = strip();
        // The unselected end of the fixed border turns away from the join.
        for (tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (&v, point) in tri.iter().zip(face) {
                if v == 10 {
                    point.x = 0.75;
                }
            }
        }
        let join = |sel: &[UvEdge]| stitch_chain(&positions, &triangles, &uv, sel, &[]);
        let result = join(&border[..2]).unwrap();
        assert_eq!(result.edges, [[1, 4], [4, 7]]);
        let (a, b) = Topology::new(&triangles, &uv).unwrap().pair(border[2]).unwrap();
        assert_ne!(a.endpoints(&result.corners), b.endpoints(&result.corners));
        for invalid in [
            vec![],
            vec![border[0], border[2]],
            vec![border[1], UvEdge { face: b.face, ..border[2] }],
            vec![border[0], border[0]],
            vec![UvEdge { face: 0, vertices: [0, 4] }],
        ] {
            assert!(matches!(join(&invalid), Err(UvEditError::StitchSelection)));
        }
    }

    #[test]
    fn stitch_chain_does_not_cross_a_split_fan() {
        // Both borders reach vertex 1. Only the fixed side is continuous.
        let side = |face| Side { face, corners: [0, 1], opposite: 2 };
        let pairs = HashMap::from([([0, 1], (side(0), side(1))), ([1, 2], (side(2), side(3)))]);
        let mut fans: Vec<_> = (0..12).collect();
        fans[6] = 1;
        assert_eq!(connected_edges(&pairs, &fans, [0, 1]), [[0, 1]]);
        fans[9] = 4;
        assert_eq!(connected_edges(&pairs, &fans, [0, 1]), [[0, 1], [1, 2]]);
    }

    #[test]
    fn stitch_chain_rejects_obstacles_and_conflicting_pins() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[18]), Err(UvEditError::StitchPins)));
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[36]), Err(UvEditError::InvalidLayout)));
        positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        triangles.push([12, 13, 14]);
        uv.push([Vec2::new(1.1, 0.1), Vec2::new(1.2, 0.1), Vec2::new(1.1, 0.2)]);
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[]), Err(UvEditError::StitchOverlap)));
    }
}
