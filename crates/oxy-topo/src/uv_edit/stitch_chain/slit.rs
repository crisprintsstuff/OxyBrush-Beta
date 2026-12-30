//! Close a slit without transforming or relaxing the surrounding chart.
use super::{
    BorderPairs, StitchFailure, Topology, UvEdge, UvEditError, border_ends, clear_inside, conflicting_join, valid_edit,
};
use crate::unwrap::{clear_of_unselected_uvs, first_moving_overlap};
use glam::Vec2;
use std::collections::{HashMap, HashSet};

// The shell ID cannot tell us which side to hold. Propagate the picked
// side using the ordered pair of UV fans at each split vertex. A shared
// tip has no direction, so it must never lead to another seam.
pub(super) fn orient(pairs: &mut BorderPairs, fans: &[usize], seed: UvEdge) -> Result<(), UvEditError> {
    let mut links = HashMap::new();
    for (&edge, &(a, b)) in pairs.iter() {
        for (x, y) in border_ends((a, b), fans) {
            if x != y {
                links.entry((x, y)).or_insert_with(Vec::new).push(UvEdge { face: a.face, vertices: edge });
                links.entry((y, x)).or_insert_with(Vec::new).push(UvEdge { face: b.face, vertices: edge });
            }
        }
    }
    let mut pending = vec![seed];
    let mut seen = HashSet::new();
    while let Some(edge) = pending.pop() {
        let pair = pairs.get_mut(&edge.vertices).ok_or(UvEditError::StitchSelection)?;
        if !seen.insert(edge.vertices) {
            if pair.0.face != edge.face {
                return Err(UvEditError::StitchSelection);
            }
            continue;
        }
        if pair.0.face != edge.face {
            std::mem::swap(&mut pair.0, &mut pair.1);
        }
        for end in border_ends(*pair, fans) {
            if let Some(next) = links.remove(&end) {
                pending.extend(next);
            }
        }
    }
    pairs.retain(|edge, _| seen.contains(edge));
    Ok(())
}

pub(super) fn close(
    topology: &Topology,
    uvs: &[[Vec2; 3]],
    fans: &[usize],
    pairs: &BorderPairs,
    edges: &[[u32; 2]],
    pins: &[u32],
) -> Result<Vec<[Vec2; 3]>, StitchFailure> {
    let mut targets = HashMap::new();
    for edge in edges {
        let (a, b) = pairs[edge];
        // Anchor the entire reference fan, including already closed tips.
        for ((held, moving), p) in border_ends((a, b), fans).into_iter().zip(a.endpoints(uvs)) {
            for id in [held, moving] {
                if targets.insert(id, p).is_some_and(|old| old != p) {
                    return Err(UvEditError::StitchSelection.into());
                }
            }
        }
    }
    for &pin in pins {
        let i = pin as usize;
        let fan = fans.get(i).ok_or(UvEditError::InvalidLayout)?;
        if targets.get(fan).is_some_and(|&p| p != uvs[i / 3][i % 3]) {
            return Err(StitchFailure { pin: Some(pin), ..UvEditError::StitchPins.into() });
        }
    }
    let mut corners = uvs.to_vec();
    let mut changed = vec![false; uvs.len()];
    let mut placed = Vec::new();
    for (f, face) in corners.iter_mut().enumerate() {
        for (i, p) in face.iter_mut().enumerate() {
            if let Some(&target) = targets.get(&fans[3 * f + i])
                && *p != target
            {
                *p = target;
                changed[f] = true;
            }
        }
        if changed[f] {
            if !valid_edit(uvs[f], *face) {
                return Err(StitchFailure { faces: vec![f], ..UvEditError::StitchFold.into() });
            }
            placed.push(*face);
        }
    }
    if let Some(faces) = conflicting_join(topology, edges, uvs, &corners, &changed) {
        return Err(StitchFailure { faces: faces.to_vec(), ..UvEditError::StitchFold.into() });
    }
    if !clear_inside(&placed) || !clear_of_unselected_uvs(uvs, &changed, &placed) {
        let faces = first_moving_overlap(&corners, &changed);
        let error = if faces.is_some_and(|[_, b]| changed[b]) {
            UvEditError::StitchSelfOverlap
        } else {
            UvEditError::StitchOverlap
        };
        return Err(StitchFailure { faces: faces.into_iter().flatten().collect(), ..error.into() });
    }
    Ok(corners)
}
