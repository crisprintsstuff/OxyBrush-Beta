//! Open slits in an existing UV chart without moving whole islands.
use super::{Side, Topology, UvEdge, UvEditError, root, signed_area, valid_edit};
use crate::unwrap::{check_overlaps, clear_of_unselected_uvs};
use glam::{DVec2, Vec2};
use oxy_mesh::EdgeSet;
use std::collections::{BTreeSet, HashSet};

pub enum SplitSelection<'a> {
    /// Any triangle corner (3 * face + slot) in each selected UV fan.
    Points(&'a [u32]),
    Edges(&'a [UvEdge]),
}

pub struct ComponentSplit {
    pub corners: Vec<[Vec2; 3]>,
    pub borders: Vec<[u32; 2]>,
    /// A lone interior edge can need a second cut to free one endpoint.
    pub extension: Option<[u32; 2]>,
}

type Cuts = BTreeSet<[u32; 2]>;

fn indices(side: Side) -> [usize; 2] {
    side.corners.map(|i| 3 * side.face + i)
}

// Connectivity is local to a point. Walking around a slit tip can still
// join both sides, even if its edge is excluded from the union.
pub(super) fn fans(topology: &Topology, uv: &[[Vec2; 3]], cuts: &Cuts) -> Vec<usize> {
    let mut parent: Vec<_> = (0..uv.len() * 3).collect();
    for (&edge, &(a, other)) in &topology.edges {
        let Some(b) = other else { continue };
        if !topology.mapped[a.face]
            || !topology.mapped[b.face]
            || a.endpoints(uv) != b.endpoints(uv)
            || cuts.contains(&edge)
        {
            continue;
        }
        for (i, j) in indices(a).into_iter().zip(indices(b)) {
            let (x, y) = (root(&mut parent, i), root(&mut parent, j));
            parent[x.max(y)] = x.min(y);
        }
    }
    for i in 0..parent.len() {
        parent[i] = root(&mut parent, i);
    }
    parent
}

fn continuation(
    topology: &Topology,
    uv: &[[Vec2; 3]],
    diagonals: &EdgeSet,
    before: &[usize],
    pinned: &HashSet<usize>,
    edge: UvEdge,
) -> Result<[u32; 2], UvEditError> {
    let (a, _) = topology.pair(edge).ok_or(UvEditError::CutSelection)?;
    let ends = a.endpoints(uv).map(|p| p.as_dvec2());
    let ids = indices(a).map(|i| before[i]);
    let mut best = None;
    for (&candidate, &(side, other)) in &topology.edges {
        let Some(other) = other else { continue };
        if candidate == edge.vertices
            || diagonals.contains(&candidate)
            || !topology.mapped[side.face]
            || !topology.mapped[other.face]
            || side.endpoints(uv) != other.endpoints(uv)
        {
            continue;
        }
        for (i, c) in indices(side).into_iter().enumerate() {
            let Some(j) = ids.iter().position(|&id| id == before[c]) else { continue };
            if pinned.contains(&ids[j]) {
                continue;
            }
            let next = side.endpoints(uv)[1 - i].as_dvec2() - ends[j];
            let score = (ends[j] - ends[1 - j]).normalize().dot(next.normalize());
            if best.is_none_or(|(prev, key)| score > prev || (score == prev && candidate < key)) {
                best = Some((score, candidate));
            }
        }
    }
    best.map(|(_, k)| k).ok_or(if ids.iter().any(|id| pinned.contains(id)) {
        UvEditError::SplitPins
    } else {
        UvEditError::SplitGap
    })
}

/// Preview a local separation. Polygon diagonals stay joined unless explicitly
/// picked as edges. Pins and point selections are indexed by source corner.
pub fn split_components(
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    selection: SplitSelection<'_>,
    diagonals: &EdgeSet,
    pins: &[u32],
) -> Result<ComponentSplit, UvEditError> {
    let topology = Topology::new(triangles, uv)?;
    let mut cuts = Cuts::new();
    let before = fans(&topology, uv, &cuts);
    let collect_ids = |list: &[u32]| {
        list.iter()
            .map(|&i| before.get(i as usize).copied().ok_or(UvEditError::InvalidLayout))
            .collect::<Result<HashSet<_>, _>>()
    };
    let pinned = collect_ids(pins)?;
    let mut points = None;
    match selection {
        SplitSelection::Points(selected) => {
            let picked = collect_ids(selected)?;
            for (&edge, &(a, other)) in &topology.edges {
                if let Some(b) = other
                    && !diagonals.contains(&edge)
                    && topology.mapped[a.face]
                    && topology.mapped[b.face]
                    && a.endpoints(uv) == b.endpoints(uv)
                    && indices(a).iter().any(|&i| picked.contains(&before[i]))
                {
                    cuts.insert(edge);
                }
            }
            if cuts.is_empty() {
                return Err(UvEditError::SplitPoints);
            }
            points = Some(picked);
        }
        SplitSelection::Edges(edges) => {
            for &e in edges {
                let (a, b) = topology.pair(e).ok_or(UvEditError::CutSelection)?;
                if a.endpoints(uv) != b.endpoints(uv) {
                    return Err(UvEditError::CutSelection);
                }
                cuts.insert(e.vertices);
            }
            if cuts.is_empty() {
                return Err(UvEditError::CutSelection);
            }
        }
    }
    let mut after = fans(&topology, uv, &cuts);
    let mut extension = None;
    if let SplitSelection::Edges([edge]) = selection
        && before == after
    {
        let extra = continuation(&topology, uv, diagonals, &before, &pinned, *edge)?;
        // Even when the continuation reaches an existing border, leave
        // the unselected far endpoint at its original coordinates.
        let (a, _) = topology.pair(*edge).ok_or(UvEditError::CutSelection)?;
        points = Some(indices(a).map(|i| before[i]).into_iter().collect());
        extension = Some(extra);
        cuts.insert(extra);
        after = fans(&topology, uv, &cuts);
    }

    // At each new fan, bisect the inward normals of its exposed sides.
    // Move all corners of a fan together, preserving every other weld.
    let mut directions = std::collections::HashMap::<usize, DVec2>::new();
    for &edge in &cuts {
        let (a, Some(b)) = topology.edges[&edge] else { return Err(UvEditError::CutSelection) };
        for (side, other) in [(a, b), (b, a)] {
            let [p, q] = side.endpoints(uv).map(|v| v.as_dvec2());
            let n = (q - p).normalize().perp();
            let inward = n * n.dot(uv[side.face][side.opposite].as_dvec2() - p).signum();
            for (i, j) in indices(side).into_iter().zip(indices(other)) {
                if after[i] == after[j] || points.as_ref().is_some_and(|set| !set.contains(&before[i])) {
                    continue;
                }
                if pinned.contains(&before[i]) {
                    return Err(UvEditError::SplitPins);
                }
                *directions.entry(after[i]).or_default() += inward;
            }
        }
    }
    let mut heights = vec![f64::INFINITY; after.len()];
    for (i, &id) in after.iter().enumerate() {
        if !directions.contains_key(&id) {
            continue;
        }
        let tri = uv[i / 3];
        let base = tri[(i + 1) % 3].as_dvec2() - tri[(i + 2) % 3].as_dvec2();
        heights[id] = heights[id].min(signed_area(tri).abs() / base.length());
    }
    let mut corners = uv.to_vec();
    for (id, dir) in directions {
        let origin = uv[id / 3][id % 3].as_dvec2();
        corners[id / 3][id % 3] = (origin + dir.normalize_or_zero() * heights[id] * 0.04).as_vec2();
    }
    for (i, &id) in after.iter().enumerate() {
        if corners[id / 3][id % 3] != uv[i / 3][i % 3] {
            corners[i / 3][i % 3] = corners[id / 3][id % 3];
        }
    }
    if !safe_edit(&topology, uv, &corners, &cuts) {
        return Err(UvEditError::SplitGap);
    }
    Ok(ComponentSplit { corners, borders: cuts.into_iter().collect(), extension })
}

/// Only requested cuts may change connectivity. Overlaps between two
/// untouched triangles do not block a local edit elsewhere.
pub(super) fn safe_edit(topology: &Topology, uv: &[[Vec2; 3]], corners: &[[Vec2; 3]], cuts: &Cuts) -> bool {
    let mut moving = vec![false; uv.len()];
    let mut placed = Vec::new();
    for (f, changed) in moving.iter_mut().enumerate() {
        *changed = corners[f] != uv[f];
        if *changed {
            if !valid_edit(uv[f], corners[f]) {
                return false;
            }
            placed.push(corners[f]);
        }
    }
    for (&edge, &(a, other)) in &topology.edges {
        if let Some(b) = other {
            let welded = a.endpoints(uv) == b.endpoints(uv) && !cuts.contains(&edge);
            if welded != (a.endpoints(corners) == b.endpoints(corners)) {
                return false;
            }
        }
    }
    let (overlap, complete) = check_overlaps(&placed);
    complete && overlap.is_empty() && clear_of_unselected_uvs(uv, &moving, &placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Grid {
        triangles: Vec<[u32; 3]>,
        uv: Vec<[Vec2; 3]>,
        diagonals: EdgeSet,
    }

    impl Grid {
        fn new() -> Self {
            let mut triangles = Vec::new();
            let mut diagonals = EdgeSet::new();
            for y in 0..4 {
                for x in 0..4 {
                    let a = y * 5 + x;
                    triangles.extend([[a, a + 1, a + 6], [a, a + 6, a + 5]]);
                    diagonals.insert([a, a + 6]);
                }
            }
            let uv = triangles.iter().map(|t| t.map(|v| Vec2::new((v % 5) as f32, (v / 5) as f32) * 0.25)).collect();
            Self { triangles, uv, diagonals }
        }
        fn corner(&self, v: u32) -> u32 {
            self.triangles.iter().flatten().position(|&i| i == v).unwrap() as u32
        }
        fn edge(&self, vertices: [u32; 2]) -> UvEdge {
            UvEdge {
                face: self.triangles.iter().position(|t| vertices.iter().all(|v| t.contains(v))).unwrap(),
                vertices,
            }
        }
        fn split(&self, selection: SplitSelection<'_>, pins: &[u32]) -> Result<ComponentSplit, UvEditError> {
            split_components(&self.triangles, &self.uv, selection, &self.diagonals, pins)
        }
        fn check(&self, result: &ComponentSplit, moving: u32) {
            let topology = Topology::new(&self.triangles, &result.corners).unwrap();
            assert!(topology.islands(&result.corners, &HashSet::new()).iter().all(|&i| i == 0));
            assert_eq!(check_overlaps(&result.corners), (vec![], true));
            for (f, t) in self.triangles.iter().enumerate() {
                assert!(valid_edit(self.uv[f], result.corners[f]));
                for (i, &v) in t.iter().enumerate() {
                    let bits = |p: Vec2| p.to_array().map(f32::to_bits);
                    assert_eq!(bits(self.uv[f][i]) != bits(result.corners[f][i]), v == moving);
                }
            }
        }
    }

    #[test]
    fn uv_partial_chain_leaves_both_tips_and_all_other_uvs_fixed() {
        let g = Grid::new();
        let run = [g.edge([7, 12]), g.edge([12, 17])];
        let r = g.split(SplitSelection::Edges(&run), &[g.corner(7)]).unwrap();
        assert_eq!(r.borders, [[7, 12], [12, 17]]);
        assert_eq!(r.extension, None);
        g.check(&r, 12);
        assert!(matches!(g.split(SplitSelection::Edges(&run), &[g.corner(12)]), Err(UvEditError::SplitPins)));
    }

    #[test]
    fn uv_single_edge_needs_an_extension_only_with_two_closed_tips() {
        let g = Grid::new();
        let r = g.split(SplitSelection::Edges(&[g.edge([2, 7])]), &[]).unwrap();
        assert_eq!(r.borders, [[2, 7]]);
        assert_eq!(r.extension, None);
        g.check(&r, 2);
        let e = g.edge([7, 12]);
        let r = g.split(SplitSelection::Edges(&[e]), &[g.corner(7)]).unwrap();
        assert_eq!(r.extension, Some([12, 17]));
        assert_eq!(r.borders, [[7, 12], [12, 17]]);
        g.check(&r, 12);
        assert!(matches!(
            g.split(SplitSelection::Edges(&[e]), &[g.corner(7), g.corner(12)]),
            Err(UvEditError::SplitPins)
        ));
        assert!(matches!(g.split(SplitSelection::Edges(&[e, g.edge([0, 1])]), &[]), Err(UvEditError::CutSelection)));
    }

    #[test]
    fn uv_point_split_respects_hidden_diagonals_and_pins() {
        let g = Grid::new();
        let point = [g.corner(12)];
        let r = g.split(SplitSelection::Points(&point), &[]).unwrap();
        assert_eq!(r.borders, [[7, 12], [11, 12], [12, 13], [12, 17]]);
        g.check(&r, 12);
        let copies: HashSet<_> = g
            .triangles
            .iter()
            .flatten()
            .zip(r.corners.iter().flatten())
            .filter(|(v, _)| **v == 12)
            .map(|(_, p)| p.to_array().map(f32::to_bits))
            .collect();
        assert_eq!(copies.len(), 4);
        assert!(matches!(g.split(SplitSelection::Points(&point), &point), Err(UvEditError::SplitPins)));
        assert!(matches!(g.split(SplitSelection::Points(&[g.corner(0)]), &[]), Err(UvEditError::SplitPoints)));
        assert!(matches!(g.split(SplitSelection::Points(&[9999]), &[]), Err(UvEditError::InvalidLayout)));
    }
}
