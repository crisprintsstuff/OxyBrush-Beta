//! Find short openings in failed manual charts. The result is only seam
//! marks to review, never a replacement UV layout.
use super::{flatten_and_pack, review_layout};
use crate::{
    uv_cut::UvCutTopology,
    uv_edit::{SeamRegionGraph, UvEditError},
};
use glam::Vec3;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

type Edge = [u32; 2];
type Graph = Vec<Vec<(usize, Cost)>>;
const MAX_CANDIDATES: usize = 8;

pub struct SeamSuggestions {
    /// New interior edges in ascending source order. Never includes a mark or a group border.
    pub edges: Vec<[u32; 2]>,
    /// Number of failed regions for which no checked opening was found.
    pub unresolved: usize,
}

/// Check only failing regions of the face-group and marked-seam partition.
/// `focus` uses the one-based ID from SeamRegionGraph::preview. For two to
/// seven rim components, minimize the number of mesh edges connecting them.
/// Validate openings locally, before pin fitting and final tile packing.
pub fn suggest_group_seams(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    groups: &[u32],
    marks: &[Edge],
    focus: Option<u32>,
) -> Result<SeamSuggestions, UvEditError> {
    let regions = SeamRegionGraph::new(triangles)?.preview(marks, Some(groups))?;
    let failed = regions.needs_seams(positions, triangles, marks)?;
    let mut parts = BTreeMap::new();
    for id in failed {
        if focus.is_none_or(|f| f == id) {
            parts.insert(id, Vec::new());
        }
    }
    let mut result = SeamSuggestions { edges: vec![], unresolved: 0 };
    for (&tri, id) in triangles.iter().zip(&regions.ids) {
        if let Some(part) = parts.get_mut(id) {
            part.push(tri);
        }
    }
    let saved: BTreeSet<_> = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    for part in parts.values() {
        // Edges between regions are already boundaries in the local mesh.
        // Only slits whose sides remain connected must be supplied again.
        let mut counts = BTreeMap::new();
        for &[a, b, c] in part {
            for [v, w] in [[a, b], [b, c], [c, a]] {
                *counts.entry([v.min(w), v.max(w)]).or_insert(0usize) += 1;
            }
        }
        let interior: Vec<_> =
            counts.iter().filter_map(|(e, &n)| (n == 2 && saved.contains(e)).then_some(*e)).collect();
        let candidates = openings(positions, counts, &interior);
        let mut best = None;
        for path in candidates {
            let mut cuts = interior.clone();
            cuts.extend_from_slice(&path);
            let Some(cut) = UvCutTopology::from_seams(part, &cuts) else { continue };
            let Ok(flat) = flatten_and_pack(positions, &cut, cuts.len(), 48_000_000) else { continue };
            let review = review_layout(positions, part, &flat.corners);
            if !review.overlap_complete || !review.overlapping.is_empty() {
                continue;
            }
            let stretch = review.stretched.len();
            if best.as_ref().is_none_or(|(s, _)| stretch < *s) {
                best = Some((stretch, path));
            }
            if stretch == 0 {
                break;
            }
        }
        if let Some((_, path)) = best {
            result.edges.extend(path);
        } else {
            result.unresolved += 1;
        }
    }
    result.edges.sort_unstable();
    Ok(result)
}

#[derive(Clone, Copy)]
enum Step {
    Start,
    Join(usize),
    Via(usize, bool),
}

// Count new edges first, then prefer shorter paths. Nonnegative finite
// lengths have the same ordering as their IEEE bits in the min-heap.
type Cost = (usize, u64);

fn plus((n, x): Cost, (m, y): Cost) -> Cost {
    (n + m, (f64::from_bits(x) + f64::from_bits(y)).to_bits())
}

fn openings(p: &[Vec3], edges: BTreeMap<Edge, usize>, marks: &[Edge]) -> Vec<Vec<Edge>> {
    let vs: Vec<_> = edges.keys().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let mut adj = vec![vec![]; vs.len()];
    for ([a, b], n) in edges {
        let cost = if n == 1 || marks.binary_search(&[a, b]).is_ok() {
            (0, 0)
        } else {
            (1, p[a as usize].as_dvec3().distance(p[b as usize].as_dvec3()).to_bits())
        };
        let [a, b] = [a, b].map(|v| vs.binary_search(&v).unwrap());
        adj[a].push((b, cost));
        adj[b].push((a, cost));
    }
    let mut loops = rims(&adj);
    loops.sort_by_key(|v| Reverse(v.len()));
    match loops.len() {
        0 | 1 => short_slits(&vs, &adj, loops.first().map(Vec::as_slice)),
        2..=7 => connect(&vs, &adj, loops),
        // Bound exponential work on meshes with many holes.
        _ => vec![],
    }
}

fn rims(adj: &Graph) -> Vec<Vec<usize>> {
    let mut loops = vec![];
    let mut seen = vec![false; adj.len()];
    for start in 0..adj.len() {
        if seen[start] {
            continue;
        }
        let mut rim = vec![];
        let mut todo = vec![start];
        while let Some(v) = todo.pop() {
            if std::mem::replace(&mut seen[v], true) {
                continue;
            }
            rim.push(v);
            for &(u, cost) in &adj[v] {
                if cost.0 == 0 {
                    todo.push(u);
                }
            }
        }
        if rim.len() > 1 {
            loops.push(rim);
        }
    }
    loops
}

fn short_slits(vs: &[u32], adj: &Graph, rim: Option<&[usize]>) -> Vec<Vec<Edge>> {
    // On a closed surface a single cut keeps both endpoint fans joined.
    // Try two consecutive edges, or extend an isolated single mark.
    let rim = rim.map(|r| r.iter().copied().collect::<BTreeSet<_>>());
    let mut trial = vec![];
    for (v, row) in adj.iter().enumerate() {
        if let Some(rim) = &rim
            && !rim.contains(&v)
        {
            continue;
        }
        for &(u, cost) in row {
            if cost.0 == 0 {
                continue;
            }
            let edge = [vs[u.min(v)], vs[u.max(v)]];
            if rim.is_none() {
                if let Some(&(w, _)) = row.iter().find(|&&(w, _)| w != u) {
                    trial.push(vec![edge, [vs[v.min(w)], vs[v.max(w)]]]);
                }
            } else {
                trial.push(vec![edge]);
            }
            if trial.len() == MAX_CANDIDATES {
                return trial;
            }
        }
    }
    trial
}

fn connect(vs: &[u32], adj: &Graph, mut loops: Vec<Vec<usize>>) -> Vec<Vec<Edge>> {
    let mut ends = loops.pop().unwrap();
    let full = (1usize << loops.len()) - 1;
    if vs.len() > 1_000_000 / full {
        return vec![];
    }
    let mut target = vec![false; vs.len()];
    for &v in &ends {
        target[v] = true;
    }
    // Dreyfus–Wagner on the mesh graph. For every subset of rims,
    // store the cheapest tree connecting that subset to each vertex.
    // The final rim supplies alternative endpoints for stretch checks.
    let mut dp = vec![vec![((usize::MAX, 0), Step::Start); vs.len()]; full + 1];
    for mask in 1..=full {
        let (prev, row) = dp.split_at_mut(mask);
        let row = &mut row[0];
        if mask.is_power_of_two() {
            for &v in &loops[mask.trailing_zeros() as usize] {
                row[v].0 = (0, 0);
            }
        }
        let mut part = (mask - 1) & mask;
        // Split into two disjoint subtrees at a shared vertex, once per pair.
        while part > mask / 2 {
            for (v, best) in row.iter_mut().enumerate() {
                if prev[part][v].0.0 == usize::MAX || prev[part ^ mask][v].0.0 == usize::MAX {
                    continue;
                }
                let candidate = plus(prev[part][v].0, prev[part ^ mask][v].0);
                if candidate < best.0 {
                    *best = (candidate, Step::Join(part));
                }
            }
            part = (part - 1) & mask;
        }
        // Extend these trees by shortest paths. Travel along existing rims is free.
        let mut queue: BinaryHeap<_> =
            row.iter().enumerate().filter(|(_, v)| v.0.0 != usize::MAX).map(|(v, x)| Reverse((x.0, v))).collect();
        while let Some(Reverse((dist, v))) = queue.pop() {
            if dist != row[v].0 || (mask == full && target[v]) {
                continue;
            }
            for &(u, cost) in &adj[v] {
                let next = plus(dist, cost);
                if next < row[u].0 {
                    row[u] = (next, Step::Via(v, cost.0 == 1));
                    queue.push(Reverse((next, u)));
                }
            }
        }
    }
    ends.sort_by_key(|&v| dp[full][v].0);
    let mut paths = vec![];
    let minimum = dp[full][ends[0]].0.0;
    for end in ends.into_iter().take(MAX_CANDIDATES) {
        if dp[full][end].0.0 != minimum {
            break;
        }
        let mut todo = vec![(full, end)];
        let mut path = vec![];
        while let Some((m, v)) = todo.pop() {
            match dp[m][v].1 {
                Step::Start => {}
                Step::Via(u, add) => {
                    if add {
                        path.push([vs[v.min(u)], vs[v.max(u)]]);
                    }
                    todo.push((m, u));
                }
                Step::Join(part) => {
                    todo.push((part, v));
                    todo.push((m ^ part, v));
                }
            }
        }
        path.sort_unstable();
        path.dedup();
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tube_uses_one_edge_per_band_and_reuses_a_partial_mark() {
        let mut p = Vec::new();
        let mut tris = Vec::new();
        for z in 0..4 {
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.;
                p.push(Vec3::new(a.cos(), a.sin(), z as f32));
                if z < 3 {
                    let u = z * 8 + i;
                    let v = z * 8 + (i + 1) % 8;
                    tris.extend([[u, v, u + 8], [u + 8, v, v + 8]]);
                }
            }
        }
        let groups = vec![0; tris.len()];
        let check = |marks: &[Edge]| suggest_group_seams(&p, &tris, &groups, marks, None).unwrap();
        let initial = check(&[]);
        assert_eq!(initial.edges.len(), 3);
        assert_eq!(initial.unresolved, 0);
        assert_eq!(initial.edges, check(&[]).edges);
        let rest = check(&[[8, 0]]);
        assert_eq!(rest.edges, [[8, 16], [16, 24]]);
        let complete = check(&[[0, 8], [8, 16], [16, 24]]);
        assert!(complete.edges.is_empty());
        assert_eq!(complete.unresolved, 0);
    }

    #[test]
    fn three_rims_can_share_an_interior_junction() {
        let mut edges = BTreeMap::new();
        for i in [0, 3, 6] {
            edges.insert([i, i + 1], 1);
            edges.insert([i + 1, i + 2], 1);
            edges.insert([i, i + 2], 1);
            edges.insert([i, 9], 2);
        }
        // A pairwise path joining two rims takes two edges. The minimum
        // shared tree for all three uses only three, not four.
        let p: Vec<_> = (0..10).map(|v| Vec3::X * v as f32).collect();
        assert_eq!(openings(&p, edges, &[]), [vec![[0, 9], [3, 9], [6, 9]]]);
    }

    #[test]
    fn isolated_closed_region_does_not_recut_a_valid_neighbor() {
        let p = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO, Vec3::X, Vec3::Y];
        let tris = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3], [4, 5, 6]];
        let groups = [1, 1, 1, 1, 2];
        let suggest = |focus| suggest_group_seams(&p, &tris, &groups, &[], focus).unwrap();
        let all = suggest(None);
        assert_eq!(all.unresolved, 0);
        assert_eq!(all.edges.len(), 2);
        assert_eq!(suggest(Some(1)).edges, all.edges);
        assert!(suggest(Some(2)).edges.is_empty());
        assert!(all.edges.iter().flatten().all(|v| *v < 4));
    }
}
