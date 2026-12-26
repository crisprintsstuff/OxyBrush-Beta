//! Join adjacent projection charts only where a curved flattening is valid.

use std::collections::{BTreeMap, HashSet};

use glam::{DVec2, DVec3, Vec3};

use super::Neighbors;
use crate::unwrap::{bounds, chart_border, conformal, review};
use crate::uv_cut::UvCutTopology;

const MAX_CHART_FACES: usize = 6_000;
const MAX_ROUNDS: usize = 10;

#[derive(Default)]
struct Group {
    faces: Vec<usize>,
    area: f64,
}

#[derive(Default)]
struct Boundary {
    score: f64,
    marked: bool,
}

pub(super) enum Merge<'a> {
    Automatic(&'a [bool]),
    Solved(&'a [bool]),
}

pub(super) fn merge(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    areas: &[f64],
    neighbors: &[Neighbors],
    labels: &mut [usize],
    corners: &mut [[DVec2; 3]],
    mode: Merge<'_>,
) -> bool {
    let (retained, keep_base) = match mode {
        Merge::Automatic(mask) => (mask, false),
        Merge::Solved(mask) => (mask, true),
    };
    let count = labels.iter().max().copied().map_or(0, |i| i + 1);
    if count < 2 {
        return false;
    }
    let mut groups: Vec<_> = (0..count).map(|_| Group::default()).collect();
    for (face, &id) in labels.iter().enumerate() {
        groups[id].faces.push(face);
        groups[id].area += areas[face];
    }

    let mut chart_budget = triangles.len().saturating_mul(35).min(2_000_000);
    let mut solve_budget = triangles.len().saturating_mul(240).min(10_000_000);
    let mut failed = HashSet::new();
    let mut changed = false;
    for _ in 0..MAX_ROUNDS {
        let mut links = BTreeMap::<[usize; 2], Boundary>::new();
        for (face, row) in neighbors.iter().enumerate() {
            for (side, link) in row.iter().enumerate() {
                if let Some(link) = link
                    && face < link.face
                    && labels[face] != labels[link.face]
                {
                    let a = labels[face];
                    let b = labels[link.face];
                    let edge = &triangles[face];
                    let length = positions[edge[side] as usize]
                        .as_dvec3()
                        .distance(positions[edge[(side + 1) % 3] as usize].as_dvec3());
                    let entry = links.entry([a.min(b), a.max(b)]).or_default();
                    entry.score += length;
                    entry.marked |= link.marked || (!retained.is_empty() && (retained[face] || retained[link.face]));
                }
            }
        }
        let mut candidates: Vec<_> = links
            .into_iter()
            .filter_map(|(pair @ [a, b], edge)| {
                if edge.marked || failed.contains(&pair) {
                    return None;
                }
                // Prefer neighbors with a substantial shared border. This absorbs
                // small patches before attempting joins across broad curved regions.
                Some((pair, edge.score / groups[a].area.min(groups[b].area).sqrt()))
            })
            .collect();
        candidates.sort_unstable_by(|(a, aw), (b, bw)| bw.total_cmp(aw).then_with(|| a.cmp(b)));
        let mut merged = false;
        for (pair @ [a, b], _) in candidates {
            let left = &groups[a];
            let right = &groups[b];
            let count = left.faces.len() + right.faces.len();
            if left.faces.is_empty() || right.faces.is_empty() || count > MAX_CHART_FACES {
                continue;
            }
            // Only absorb small fallback fragments. Joining two broad
            // solved regions can cost texture density around pinned shells.
            if keep_base && left.faces.len().min(right.faces.len()) > 64 {
                continue;
            }
            let Some(remaining) = chart_budget.checked_sub(count) else { return changed || merged };
            chart_budget = remaining;
            let (base, incoming) = if left.faces.len() >= right.faces.len() { (left, right) } else { (right, left) };
            let faces: Vec<_> = base.faces.iter().chain(&incoming.faces).copied().collect();
            let Some(uv) =
                flatten(positions, triangles, &faces, corners, base.faces.len(), &mut solve_budget, keep_base)
            else {
                failed.insert(pair);
                continue;
            };
            let id = groups.len();
            for (&face, uv) in faces.iter().zip(uv) {
                labels[face] = id;
                corners[face] = uv;
            }
            let area = left.area + right.area;
            groups[a].faces = Vec::new();
            groups[b].faces = Vec::new();
            groups.push(Group { faces, area });
            merged = true;
        }
        if !merged {
            break;
        }
        changed = true;
    }
    changed
}

fn flatten(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    faces: &[usize],
    corners: &[[DVec2; 3]],
    base_len: usize,
    solve_budget: &mut usize,
    keep_base: bool,
) -> Option<Vec<[DVec2; 3]>> {
    // A curved region can touch itself at a boundary vertex. Split its
    // disconnected corner fans just as the final packed atlas does.
    let source: Vec<_> = faces.iter().map(|&i| triangles[i]).collect();
    let cut = UvCutTopology::from_seams(&source, &[])?;
    let points: Vec<_> = cut.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    let local = cut.triangles;
    let border = chart_border(&local, points.len(), true)?;

    // First fit the smaller chart along the common edge chain. Keep an already
    // valid fit and use it to initialize the conformal solve for harder joins.
    let mut placed = vec![[None; 2]; points.len()];
    for (i, (&face, local)) in faces.iter().zip(&local).enumerate() {
        let side = usize::from(i >= base_len);
        for (&v, uv) in local.iter().zip(corners[face]) {
            placed[v][side] = Some(uv);
        }
    }
    // The requested solver already shaped both charts. Keep the larger
    // one rigid, and limit the smaller one's directional stretch to 1.2:1.
    let valid = |uv: &[DVec2]| valid_fit(&points, &local, uv, if keep_base { base_len } else { local.len() });
    let initial = fit_border(&placed)?;
    if valid(&initial) {
        return Some(local.iter().map(|face| face.map(|v| initial[v])).collect());
    }
    if *solve_budget == 0 {
        return None;
    }
    if keep_base || base_len > (faces.len() - base_len) * 2 {
        // Keep the large chart in place while opening the smaller one
        // along the join. This stops a small edit from folding distant UVs.
        let fixed: Vec<_> = placed.iter().map(|p| p[0].is_some()).collect();
        if let Some(uv) = conformal::solve(&points, &local, initial.clone(), &fixed, solve_budget)
            && valid(&uv)
        {
            return Some(local.iter().map(|face| face.map(|v| uv[v])).collect());
        }
    }
    if keep_base {
        return None;
    }
    let (initial, solved) = conformal::flatten(&points, &local, &border, &initial, solve_budget)?;
    if valid(&solved) {
        return Some(local.iter().map(|face| face.map(|v| solved[v])).collect());
    }
    for blend in [0.5, 0.25] {
        let uv: Vec<_> = initial.iter().zip(&solved).map(|(&a, &b)| a.lerp(b, blend)).collect();
        if valid(&uv) {
            return Some(local.iter().map(|face| face.map(|v| uv[v])).collect());
        }
    }
    None
}

pub(super) fn fit_border(placed: &[[Option<DVec2>; 2]]) -> Option<Vec<DVec2>> {
    let common: Vec<_> = placed.iter().filter_map(|&p| Some([p[0]?, p[1]?])).collect();
    if common.len() < 2 {
        return None;
    }
    let (a, b) = common.iter().copied().fold((DVec2::ZERO, DVec2::ZERO), |(a, b), [c, d]| (a + c, b + d));
    let [a, b] = [a, b].map(|p| p / common.len() as f64);
    let mut covariance = DVec2::ZERO;
    let mut variance = 0.0;
    for [left, right] in common {
        let left = left - a;
        let right = right - b;
        covariance += DVec2::new(right.dot(left), right.perp_dot(left));
        variance += right.length_squared();
    }
    let rotation = covariance / variance;
    if !rotation.is_finite() || rotation == DVec2::ZERO {
        return None;
    }
    placed.iter().map(|&p| p[0].or_else(|| Some(a + conformal::product(rotation, p[1]? - b)))).collect()
}

pub(in crate::unwrap) fn valid_chart(points: &[DVec3], local: &[[usize; 3]], uv: &[DVec2]) -> bool {
    valid_fit(points, local, uv, local.len())
}

fn valid_fit(points: &[DVec3], local: &[[usize; 3]], uv: &[DVec2], constrained_from: usize) -> bool {
    let mut stretched = 0;
    for (i, face) in local.iter().enumerate() {
        let Some((energy, det)) = review::distortion(face.map(|v| points[v]), face.map(|v| uv[v])) else {
            return false;
        };
        // A few faces may cross the preview's 2:1 threshold. Reject a join
        // if any triangle exceeds about 4.5:1 or more than 5% exceed 2:1.
        if !det.is_finite() || det <= 0.0 || energy > 4.75 * det {
            return false;
        }
        // energy / det = r + 1/r for positive singular value ratio r.
        if i >= constrained_from && energy > (1.2 + 1. / 1.2) * det {
            return false;
        }
        stretched += usize::from(energy > review::STRETCH_FLAG * det);
    }
    if stretched * 20 > local.len() {
        return false;
    }
    let (min, max) = bounds(uv);
    let span = (max - min).max_element();
    if !span.is_finite() || span <= 0.0 {
        return false;
    }
    let rounded: Vec<_> = uv.iter().map(|&p| ((p - min) / span).as_vec2()).collect();
    let preview: Vec<_> = local.iter().map(|face| face.map(|v| rounded[v])).collect();
    if preview.iter().any(|&[a, b, c]| (b - a).perp_dot(c - a) <= 0.0) {
        return false;
    }
    let (overlap, complete) = review::check_overlaps(&preview);
    complete && overlap.is_empty()
}
