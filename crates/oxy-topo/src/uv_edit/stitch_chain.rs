//! Join one continuous pair of shell borders in the existing UV layout.
use super::{Bounds, GUTTER, Side, Tile, Topology, UvEdge, UvEditError, pins::fit_charts, root, valid_edit};
use crate::{
    unwrap::{check_overlaps, clear_of_unselected_uvs},
    uv_cut::UvCutTopology,
};
use glam::{DVec2, Vec2, Vec3};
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
    fit_chain(positions, triangles, uvs, selection, pins, Fit::Fixed).map(|preview| preview.joined)
}

pub struct StitchPreview {
    pub joined: StitchedChain,
    /// Exact original copies of the welded edges, reference side first.
    /// Pass either run to preview_stitch_fixed with the original UV layout.
    pub borders: [Vec<UvEdge>; 2],
    /// Both shells were translated together to avoid unrelated UVs.
    pub relocated: bool,
}

/// Prefer the same anchored result as [`stitch_chain`]. If another shell
/// obstructs the join, offer a translated pair for review before applying.
/// A pin on either side always rules out translation. A model pick supplies
/// both UV sides of every selected mesh edge. One such pair grows just like
/// one border edge, while multiple pairs limit the join to the selected run.
pub fn preview_stitch_chain(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    fit_chain(positions, triangles, uvs, selection, pins, Fit::Chain)
}

/// Preview exactly one seam edge picked on the model, without following
/// the rest of the border. Both UV copies must belong to that same edge.
pub fn preview_stitch_pair(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    pair: [UvEdge; 2],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    fit_chain(positions, triangles, uvs, &pair, pins, Fit::Pair)
}

/// Hold the chosen side at its original coordinates. Fit exactly this run,
/// even for a single edge. Never relocate the pair or switch anchors.
pub fn preview_stitch_fixed(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    border: &[UvEdge],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    fit_chain(positions, triangles, uvs, border, pins, Fit::Hold)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    Fixed,
    Hold,
    Chain,
    Pair,
}

fn fit_chain(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
    mode: Fit,
) -> Result<StitchPreview, UvEditError> {
    if triangles.iter().flatten().any(|&v| v as usize >= positions.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    let topology = Topology::new(triangles, uvs)?;
    let &seed = selection.first().ok_or(UvEditError::StitchSelection)?;
    let (fixed, opposite) = topology.pair(seed).ok_or(UvEditError::StitchSelection)?;
    let islands = topology.islands(uvs, &HashSet::new());
    let (fixed, moving) = (islands[fixed.face], islands[opposite.face]);
    if fixed == moving {
        return Err(UvEditError::StitchSelection);
    }
    let paired = matches!(mode, Fit::Chain | Fit::Pair) && selection.contains(&UvEdge { face: opposite.face, ..seed });
    if mode == Fit::Pair && !paired {
        return Err(UvEditError::StitchSelection);
    }
    let (fans, mut pairs) = border_pairs(&topology, uvs, &islands, fixed, moving);
    // Count each source edge once, but require exactly the requested sides.
    // Dropping duplicate vertex keys alone would accept partial or mixed picks.
    let mut sides = HashMap::new();
    for edge in selection {
        let &(a, b) = pairs.get(&edge.vertices).ok_or(UvEditError::StitchSelection)?;
        let bit = if edge.face == a.face {
            1
        } else if paired && edge.face == b.face {
            2
        } else {
            return Err(UvEditError::StitchSelection);
        };
        let mask = sides.entry(edge.vertices).or_insert(0);
        if *mask & bit != 0 {
            return Err(UvEditError::StitchSelection);
        }
        *mask |= bit;
    }
    if paired && sides.values().any(|&mask| mask != 3) {
        return Err(UvEditError::StitchSelection);
    }
    let explicit = matches!(mode, Fit::Pair | Fit::Hold) || sides.len() > 1;
    if explicit {
        pairs.retain(|edge, _| sides.contains_key(edge));
    }
    let edges = connected_edges(&pairs, &fans, seed.vertices);
    if explicit && edges.len() != sides.len() {
        return Err(UvEditError::StitchSelection);
    }

    let input = Join { positions, triangles, uvs, pins, topology: &topology, islands: &islands, fans: &fans };
    let fit = |fixed, moving, pairs: &BorderPairs| fit_border(&input, [fixed, moving], pairs, &edges, mode, explicit);
    if !paired {
        return fit(fixed, moving, &pairs);
    }

    // A viewport pick has no preferred side. Anchor the pinned shell,
    // otherwise the larger shell, breaking ties by its first source face.
    let priority = |id| {
        (
            pins.iter().any(|&p| islands.get(p as usize / 3) == Some(&id)),
            islands.iter().filter(|&&i| i == id).count(),
            std::cmp::Reverse(id),
        )
    };
    let reverse = |pairs: &mut BorderPairs| {
        for (a, b) in pairs.values_mut() {
            std::mem::swap(a, b);
        }
    };
    let (fixed, moving) = if priority(moving) > priority(fixed) {
        reverse(&mut pairs);
        (moving, fixed)
    } else {
        (fixed, moving)
    };
    let first = fit(fixed, moving, &pairs);
    if first.as_ref().is_ok_and(|p| !p.relocated) {
        return first;
    }
    // Try the other anchor before offering to relocate both shells.
    reverse(&mut pairs);
    match fit(moving, fixed, &pairs) {
        Ok(other) if !other.relocated || first.is_err() => Ok(other),
        _ => first,
    }
}

struct Join<'a> {
    positions: &'a [Vec3],
    triangles: &'a [[u32; 3]],
    uvs: &'a [[Vec2; 3]],
    pins: &'a [u32],
    topology: &'a Topology,
    islands: &'a [usize],
    fans: &'a [usize],
}

fn fit_border(
    &Join { positions, triangles, uvs, pins, topology, islands, fans }: &Join<'_>,
    [fixed, moving]: [usize; 2],
    pairs: &BorderPairs,
    edges: &[[u32; 2]],
    mode: Fit,
    explicit: bool,
) -> Result<StitchPreview, UvEditError> {
    let selected: Vec<_> = islands.iter().map(|&i| i == moving).collect();
    let mut targets = HashMap::new();
    for edge in edges {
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
    let relaxed = super::relax::relax_stitch(positions, &cut, &fitted, &anchors).ok();
    let mut corners = uvs.to_vec();
    let mut error = UvEditError::StitchOverlap;
    let can_move =
        matches!(mode, Fit::Chain | Fit::Pair) && !has_pins && !pins.iter().any(|&p| islands[p as usize / 3] == fixed);
    let pair: Vec<_> = islands.iter().map(|&id| id == fixed || id == moving).collect();
    let mut blocked = None;
    let mut try_fit = |candidate: &[[Vec2; 3]], blocked: &mut Option<Vec<[Vec2; 3]>>| {
        for (dst, src) in corners.iter_mut().zip(&selected).filter_map(|(face, &m)| m.then_some(face)).zip(candidate) {
            *dst = *src;
        }
        for &pin in pins {
            let i = pin as usize;
            corners[i / 3][i % 3] = uvs[i / 3][i % 3];
        }
        // A coincident edge elsewhere could close a slit or join a third shell.
        if !exact_join(topology, edges, uvs, &corners, &selected) {
            error = UvEditError::StitchFold;
            return false;
        }
        if clear_of_unselected_uvs(uvs, &selected, candidate) && clear_inside(candidate) {
            return true;
        }
        if can_move && blocked.is_none() {
            let joined: Vec<_> = corners.iter().zip(&pair).filter_map(|(&uv, &both)| both.then_some(uv)).collect();
            if clear_inside(&joined) {
                *blocked = Some(corners.clone());
            } else {
                error = UvEditError::StitchSelfOverlap;
            }
        }
        false
    };
    let finish = |corners, relocated| {
        let mut borders = [Vec::with_capacity(edges.len()), Vec::with_capacity(edges.len())];
        for &vertices in edges {
            let (a, b) = pairs[&vertices];
            borders[0].push(UvEdge { face: a.face, vertices });
            borders[1].push(UvEdge { face: b.face, vertices });
        }
        StitchPreview { joined: StitchedChain { corners, edges: edges.to_vec() }, borders, relocated }
    };
    // Exhaust both anchored fits before considering a change in placement.
    if relaxed.iter().chain([&fitted]).any(|fit| try_fit(fit, &mut blocked)) {
        return Ok(finish(corners, false));
    }
    if mode != Fit::Fixed && !has_pins && explicit && blocked.is_none() {
        let sides = edges.iter().map(|e| pairs[e].0);
        let found = open_ends(sides, uvs, &fitted).any(|opened| blocked.is_none() && try_fit(&opened, &mut blocked));
        if found {
            return Ok(finish(corners, false));
        }
    }
    let mut corners = blocked.ok_or(error)?;
    place_pair(&mut corners, &pair)?;
    if !exact_join(topology, edges, uvs, &corners, &pair) {
        return Err(UvEditError::StitchFold);
    }
    Ok(finish(corners, true))
}

// A short selection can leave the next border edges sitting on top of
// each other. Shear the free ends outwards, leaving the entire projection
// of the requested run unchanged. Use the length-weighted outward normal
// so the direction is independent of which edge the artist clicked first.
fn open_ends(
    sides: impl Iterator<Item = Side> + Clone,
    uvs: &[[Vec2; 3]],
    fitted: &[[Vec2; 3]],
) -> impl Iterator<Item = Vec<[Vec2; 3]>> {
    let normal = sides
        .clone()
        .map(|side| {
            let [a, b] = side.endpoints(uvs).map(|p| p.as_dvec2());
            let n = (b - a).perp();
            n * (a - uvs[side.face][side.opposite].as_dvec2()).dot(n).signum()
        })
        .sum::<DVec2>()
        .normalize_or_zero();
    let axis = normal.perp();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in sides.flat_map(|side| side.endpoints(uvs)) {
        let t = p.as_dvec2().dot(axis);
        lo = lo.min(t);
        hi = hi.max(t);
    }
    // Try a narrow opening first. Limit the shear to about 19 degrees.
    [0.04, 0.15, 0.35].into_iter().filter_map(move |slope| {
        let mut changed = false;
        let mut opened = Vec::with_capacity(fitted.len());
        for &tri in fitted {
            let after = tri.map(|p| {
                let t = p.as_dvec2().dot(axis);
                let distance = (lo - t).max(t - hi);
                if distance > 0. { (p.as_dvec2() + normal * (slope * distance)).as_vec2() } else { p }
            });
            if !valid_edit(tri, after) {
                return None;
            }
            changed |= tri != after;
            opened.push(after);
        }
        changed.then_some(opened)
    })
}

fn exact_join(
    topology: &Topology,
    edges: &[[u32; 2]],
    uvs: &[[Vec2; 3]],
    corners: &[[Vec2; 3]],
    affected: &[bool],
) -> bool {
    topology.edges.iter().all(|(edge, &(a, b))| {
        let Some(b) = b else { return true };
        if !affected[a.face] && !affected[b.face] {
            return true;
        }
        let shared = a.endpoints(corners) == b.endpoints(corners);
        shared == (a.endpoints(uvs) == b.endpoints(uvs) || edges.binary_search(edge).is_ok())
    })
}

fn clear_inside(corners: &[[Vec2; 3]]) -> bool {
    let (overlap, complete) = check_overlaps(corners);
    complete && overlap.is_empty()
}

// Translate the entire pair by a single offset, with no rescaling. Reserve
// stationary triangles in the same tile grid as Cut. When the tile is
// crowded, try a separate staging area to the right of all occupied UVs.
fn place_pair(corners: &mut [[Vec2; 3]], pair: &[bool]) -> Result<(), UvEditError> {
    let mut bounds = Bounds::EMPTY;
    let mut tile = Tile::default();
    let mut right = 1.0_f64;
    for (face, &joined) in corners.iter().zip(pair) {
        if joined {
            for p in face {
                bounds.include(p.as_dvec2());
            }
        } else {
            let mut obstacle = Bounds::EMPTY;
            for p in face {
                right = right.max(f64::from(p.x));
                obstacle.include(p.as_dvec2().clamp(DVec2::ZERO, DVec2::ONE));
            }
            tile.mark(obstacle);
        }
    }
    let origin = tile.place(bounds.hi - bounds.lo).unwrap_or_else(|| DVec2::new(right.ceil() + GUTTER, GUTTER));
    let offset = origin - bounds.lo;
    let mut moved = Vec::new();
    for (face, &joined) in corners.iter_mut().zip(pair) {
        if joined {
            let after = face.map(|p| (p.as_dvec2() + offset).as_vec2());
            if !valid_edit(*face, after) {
                return Err(UvEditError::StitchFold);
            }
            moved.push(after);
            *face = after;
        }
    }
    if !clear_inside(&moved) {
        return Err(UvEditError::StitchSelfOverlap);
    }
    if !clear_of_unselected_uvs(corners, pair, &moved) {
        return Err(UvEditError::StitchOverlap);
    }
    Ok(())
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
    fn fixed_stitch_replays_the_exact_run_from_either_side() {
        let Strip { positions, triangles, mut uv, border } = strip();
        // Allow either side to turn away after the requested run.
        for (tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (&v, point) in tri.iter().zip(face) {
                if v == 10 {
                    point.x = 0.75;
                }
            }
        }
        let hold = |edges: &[UvEdge], pins: &[u32]| preview_stitch_fixed(&positions, &triangles, &uv, edges, pins);
        for len in [1, 2, 3] {
            let a = hold(&border[..len], &[]).unwrap();
            let b = hold(&a.borders[1], &[]).unwrap();
            assert_eq!(a.joined.edges.len(), len);
            assert_eq!(a.joined.edges, b.joined.edges);
            assert!(!a.relocated && !b.relocated);
            assert_eq!(a.borders[0], b.borders[1]);
            assert_eq!(&a.joined.corners[..6], &uv[..6]);
            assert_eq!(&b.joined.corners[6..], &uv[6..]);
            assert_ne!(a.joined.corners, b.joined.corners);
            assert_eq!(hold(&b.borders[1], &[]).unwrap().joined.corners, a.joined.corners);
            // The opposite shell cannot move its pinned seam endpoint.
            assert!(matches!(hold(&a.borders[1], &[1]), Err(UvEditError::StitchPins)));
        }
    }

    #[test]
    fn viewport_pair_distinguishes_one_edge_from_following_the_border() {
        let Strip { positions, triangles, uv, border } = strip();
        let topology = Topology::new(&triangles, &uv).unwrap();
        let pair =
            border.iter().map(|&e| [e, UvEdge { face: topology.pair(e).unwrap().1.face, ..e }]).collect::<Vec<_>>();
        let preview = |edges: &[UvEdge]| preview_stitch_chain(&positions, &triangles, &uv, edges, &[]);
        let single = preview_stitch_pair(&positions, &triangles, &uv, pair[0], &[]).unwrap();
        assert_eq!(single.joined.edges, [border[0].vertices]);
        assert_eq!(preview(&pair[0]).unwrap().joined.edges, border.iter().map(|e| e.vertices).collect::<Vec<_>>());
        let mut run = [pair[0][0], pair[1][1], pair[0][1], pair[1][0]];
        let joined = preview(&run).unwrap().joined;
        assert_eq!(joined.edges, [[1, 4], [4, 7]]);
        run.reverse();
        assert_eq!(preview(&run).unwrap().joined.corners, joined.corners);
        let pinned = preview_stitch_chain(&positions, &triangles, &uv, &pair[0], &[21]).unwrap();
        assert_eq!(pinned.joined.corners[6..], uv[6..]);
        assert_ne!(pinned.joined.corners[..6], uv[..6]);
        for invalid in [
            vec![pair[0][0], pair[0][1], pair[1][0]],
            vec![pair[0][0], pair[0][1], pair[0][1]],
            vec![pair[0][0], pair[1][1]],
            vec![pair[0][0], pair[0][1], pair[2][0], pair[2][1]],
        ] {
            assert!(matches!(preview(&invalid), Err(UvEditError::StitchSelection)));
        }
        assert!(matches!(
            preview_stitch_pair(&positions, &triangles, &uv, [border[0], border[1]], &[]),
            Err(UvEditError::StitchSelection)
        ));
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
    fn partial_stitch_opens_only_the_unselected_end_of_a_bent_border() {
        let Strip { positions, triangles, mut uv, border } = strip();
        for (&tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (v, point) in tri.into_iter().zip(face) {
                if v == 10 {
                    point.x = 1.1;
                }
            }
        }
        let run = &border[..2];
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, run, &[]), Err(UvEditError::StitchOverlap)));
        let preview = preview_stitch_chain(&positions, &triangles, &uv, run, &[]).unwrap();
        assert!(!preview.relocated);
        let joined = preview.joined;
        assert_eq!(joined.edges, [[1, 4], [4, 7]]);
        assert_eq!(joined.corners[..6], uv[..6]);
        assert_eq!(check_overlaps(&joined.corners), (vec![], true));
        let topology = Topology::new(&triangles, &joined.corners).unwrap();
        let (a, b) = topology.pair(border[2]).unwrap();
        assert_ne!(a.endpoints(&joined.corners), b.endpoints(&joined.corners));
        let reverse = preview_stitch_chain(&positions, &triangles, &uv, &[run[1], run[0]], &[]).unwrap();
        assert_eq!(joined.corners, reverse.joined.corners);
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
        // An explicit hold also rules out relocating the joined pair.
        assert!(matches!(
            preview_stitch_fixed(&positions, &triangles, &uv, &border, &[]),
            Err(UvEditError::StitchOverlap)
        ));
        // A pin on either shell prevents relocating the joined pair.
        for pin in [0, 19] {
            assert!(matches!(
                preview_stitch_chain(&positions, &triangles, &uv, &border, &[pin]),
                Err(UvEditError::StitchOverlap)
            ));
        }
        // A pinned third shell blocks the join, but stays exactly in place.
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[36]).unwrap();
        assert!(preview.relocated);
        let joined = preview.joined;
        assert_eq!(joined.corners[12], uv[12]);
        assert!(joined.corners[..12].iter().flatten().all(|p| p.x > 1.2));
        assert_eq!(check_overlaps(&joined.corners), (vec![], true));
        assert!(uv.iter().zip(&joined.corners).all(|(&a, &b)| valid_edit(a, b)));
        let topology = Topology::new(&triangles, &joined.corners).unwrap();
        for edge in &border {
            let (a, b) = topology.pair(*edge).unwrap();
            assert_eq!(a.endpoints(&joined.corners), b.endpoints(&joined.corners));
        }
        // A smaller pair can use a gap in the same tile without rescaling.
        for point in uv.iter_mut().flatten() {
            *point = *point * 0.2 + Vec2::splat(0.1);
        }
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        assert!(preview.relocated);
        let placed = preview.joined.corners;
        assert_eq!(placed[12], uv[12]);
        assert!(placed.iter().flatten().all(|p| p.min_element() >= 0. && p.max_element() <= 1.));
        assert_eq!(check_overlaps(&placed), (vec![], true));
        let delta = placed[0][0] - uv[0][0];
        for (a, b) in placed[..6].iter().flatten().zip(uv.iter().flatten()) {
            assert!((*a - *b - delta).length() < 1e-6);
        }
    }

    #[test]
    fn stitch_preview_prefers_the_anchored_fit_and_never_moves_away_a_self_overlap() {
        let Strip { positions, triangles, mut uv, border } = strip();
        let anchored = stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        assert!(!preview.relocated);
        assert_eq!(preview.joined.corners, anchored.corners);
        // The other island faces back over the held side after alignment.
        for p in uv[6..].iter_mut().flatten() {
            p.x = 4. - p.x;
        }
        assert!(matches!(
            preview_stitch_chain(&positions, &triangles, &uv, &border, &[]),
            Err(UvEditError::StitchSelfOverlap)
        ));
    }
}
