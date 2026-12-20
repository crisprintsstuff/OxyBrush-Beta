//! Open part of the hand outline and balance texel density across the limb.

use super::hinted;
use crate::unwrap::{chart_border, conformal, review};
use crate::uv_cut::UvCutTopology;
use glam::{DVec2, DVec3, Vec3};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

mod patch;

type Faces = Vec<(usize, [DVec2; 3])>;

pub(super) struct HandChart {
    pub(super) faces: Faces,
    pub(super) full: bool,
}

#[derive(Clone, Copy)]
struct Coverage {
    total: usize,
    shoulder: usize,
    tips: usize,
}

impl Coverage {
    fn full(self, available: Self) -> bool {
        self.total * 100 >= available.total * 80
            && self.shoulder * 100 >= available.shoulder * 94
            && self.tips * 100 >= available.tips * 60
    }

    fn partial(self, available: Self) -> bool {
        self.total * 100 >= available.total * 65
            && self.shoulder * 100 >= available.shoulder * 97
            && self.tips * 100 >= available.tips * 20
    }

    fn improves(self, previous: Self) -> bool {
        self.total > previous.total && self.shoulder >= previous.shoulder && self.tips >= previous.tips
    }
}

const PROFILE_BINS: usize = 19;
const SOLVE_WORK: usize = 260_000_000;
const MAX_ATTEMPT_WORK: usize = 105_000_000;

pub(super) fn unwrap(
    positions: &[Vec3],
    source: &[[u32; 3]],
    neighbors: &[super::Neighbors],
    outward: DVec3,
    bulk: f64,
) -> Option<HandChart> {
    let mesh = UvCutTopology::from_seams(source, &[])?;
    let points: Vec<_> = mesh.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    let border = chart_border(&mesh.triangles, points.len(), false)?;
    let perimeter: f64 =
        border.iter().zip(border.iter().cycle().skip(1)).map(|(&a, &b)| points[a].distance(points[b])).sum();
    let depth: Vec<_> = points.iter().map(|&p| outward.dot(p)).collect();
    let (lo, hi) = depth.iter().copied().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)));
    let span = hi - lo;
    if span < perimeter * 0.50 || bulk < perimeter * 1.35 {
        return None;
    }
    let centers: Vec<_> =
        mesh.triangles.iter().map(|f| f.map(|v| points[v]).into_iter().sum::<DVec3>() / 3.0).collect();
    let fraction: Vec<_> = centers.iter().map(|&p| (outward.dot(p) - lo) / span).collect();
    if !has_branches(neighbors, &fraction) {
        return None;
    }
    let border: HashSet<_> = border.into_iter().collect();
    let across = outward.any_orthonormal_vector();
    let up = outward.cross(across);
    let face_plane = palm_plane(&centers, &fraction, across, up);
    let available = coverage(fraction.iter().copied());
    let tilt = up * 15.0_f64.to_radians().tan();
    let mut work = SOLVE_WORK;
    let mut partial: Option<(Faces, Coverage)> = None;
    for normal in [up, across, face_plane, (across + tilt).normalize(), (across - tilt).normalize()] {
        let sides = outline_sides(&centers, &fraction, normal);
        let Some(mut path) =
            find_outline(&mesh.triangles, neighbors, &points, &depth, &border, &sides, hi - 0.07 * span)
        else {
            continue;
        };
        // Leave the other side attached as a hinge. Try the cut that
        // opens fewer edges first, then try leaving the hinge on the other side.
        let mut cuts = Vec::new();
        for _ in 0..2 {
            path.reverse();
            let distal = (0..path.len()).max_by(|&a, &b| depth[path[a]].total_cmp(&depth[path[b]]))?;
            if let Some(extra) = path[distal..].iter().position(|&v| depth[v] < hi - 0.24 * span) {
                let seams: Vec<_> = path[..=distal + extra]
                    .windows(2)
                    .map(|edge| [mesh.source_vertices[edge[0]], mesh.source_vertices[edge[1]]])
                    .collect();
                cuts.push(seams);
            }
        }
        cuts.sort_by_key(Vec::len);
        for seams in cuts {
            if work == 0 {
                break;
            }
            let mut budget = work.min(MAX_ATTEMPT_WORK);
            let start = budget;
            let chart = fit_outline(positions, source, neighbors, &seams, &fraction, outward, &mut budget);
            work -= start - budget;
            let Some((mut chart, mut score)) = chart else { continue };
            if work > 0
                && score.total * 100 >= available.total * 55
                && score.shoulder * 100 >= available.shoulder * 90
                && score.tips * 100 >= available.tips * 20
                && score.shoulder * 100 < available.shoulder * 99
                && let Some(opening) = patch::seam(&mesh, neighbors, &points, &border, &fraction, &chart, &seams)
            {
                let mut expanded = seams;
                expanded.extend(opening);
                let mut budget = work.min(MAX_ATTEMPT_WORK);
                let start = budget;
                if let Some((trial, result)) =
                    fit_outline(positions, source, neighbors, &expanded, &fraction, outward, &mut budget)
                    && result.improves(score)
                {
                    chart = trial;
                    score = result;
                }
                work -= start - budget;
            }
            if score.full(available) {
                return Some(HandChart { faces: chart, full: true });
            }
            if score.partial(available) && partial.as_ref().is_none_or(|(_, best)| score.improves(*best)) {
                partial = Some((chart, score));
            }
        }
    }
    partial.map(|(faces, _)| HandChart { faces, full: false })
}

fn coverage(fraction: impl IntoIterator<Item = f64>) -> Coverage {
    fraction.into_iter().fold(Coverage { total: 0, shoulder: 0, tips: 0 }, |mut result, fraction| {
        result.total += 1;
        result.shoulder += usize::from(fraction < 0.7);
        result.tips += usize::from(fraction > 0.88);
        result
    })
}

fn has_branches(neighbors: &[super::Neighbors], fraction: &[f64]) -> bool {
    let in_tip = |face: usize| fraction[face] > 0.88;
    let distal_faces = (0..fraction.len()).filter(|&face| in_tip(face)).count();
    let min_size = (distal_faces / 25).max(12);
    let mut branches = 0;
    hinted::visit_components(
        neighbors,
        in_tip,
        |_, _, _| true,
        |faces| branches += usize::from(faces.len() >= min_size),
    );
    branches >= 2
}

fn palm_plane(centers: &[DVec3], fraction: &[f64], across: DVec3, up: DVec3) -> DVec3 {
    let distal =
        || centers.iter().zip(fraction).filter(|&(_, &f)| f > 0.75).map(|(&p, _)| DVec2::new(p.dot(across), p.dot(up)));
    let count = distal().count();
    if count < 3 {
        return up;
    }
    let center = distal().sum::<DVec2>() / count as f64;
    let covariance = distal()
        .map(|p| {
            let p = p - center;
            DVec2::new(p.x * p.x - p.y * p.y, 2.0 * p.x * p.y)
        })
        .sum::<DVec2>();
    let principal = DVec2::from_angle(0.5 * covariance.y.atan2(covariance.x));
    up * principal.x - across * principal.y
}

fn outline_sides(centers: &[DVec3], fraction: &[f64], normal: DVec3) -> Vec<bool> {
    let heights: Vec<_> = centers.iter().map(|&p| p.dot(normal)).collect();
    let mut bins = vec![Vec::<f64>::new(); PROFILE_BINS];
    for (&height, &along) in heights.iter().zip(fraction) {
        bins[((along * PROFILE_BINS as f64) as usize).min(PROFILE_BINS - 1)].push(height);
    }
    let median: Vec<_> = bins
        .iter_mut()
        .map(|bin| {
            bin.sort_unstable_by(f64::total_cmp);
            if bin.is_empty() { None } else { Some(bin[(bin.len() - 1) / 2].midpoint(bin[bin.len() / 2])) }
        })
        .collect();
    heights
        .iter()
        .zip(fraction)
        .map(|(&height, &along)| {
            let index = (along * PROFILE_BINS as f64 - 0.5).clamp(0.0, (PROFILE_BINS - 1) as f64);
            let left = median[index as usize];
            let right = median[index.ceil() as usize];
            let center = match (left, right) {
                (Some(a), Some(b)) => a + (b - a) * index.fract(),
                _ => left.or(right).unwrap_or(height),
            };
            height > center
        })
        .collect()
}

fn find_outline(
    triangles: &[[usize; 3]],
    neighbors: &[super::Neighbors],
    points: &[DVec3],
    depth: &[f64],
    border: &HashSet<usize>,
    sides: &[bool],
    min_reach: f64,
) -> Option<Vec<usize>> {
    let mut edges = vec![Vec::new(); points.len()];
    for (face, row) in neighbors.iter().enumerate() {
        for (side, link) in row.iter().enumerate() {
            if let Some(link) = link
                && face < link.face
                && sides[face] != sides[link.face]
            {
                let [a, b] = [triangles[face][side], triangles[face][(side + 1) % 3]];
                let cost = (points[a].distance(points[b]) * 1e7).round().max(1.0) as u64;
                edges[a].push((b, cost));
                edges[b].push((a, cost));
            }
        }
    }
    let mut roots: Vec<_> = border.iter().copied().filter(|&v| !edges[v].is_empty()).collect();
    if !(2..=8).contains(&roots.len()) {
        return None;
    }
    roots.sort_unstable();
    let mut best = None;
    for (i, &root) in roots.iter().enumerate().skip(1) {
        let mut parent = vec![None; points.len()];
        let mut distance = vec![u64::MAX; points.len()];
        distance[root] = 0;
        let mut queue = BinaryHeap::from([Reverse((0, root))]);
        while let Some(Reverse((d, v))) = queue.pop() {
            if d != distance[v] {
                continue;
            }
            for &(next, length) in &edges[v] {
                let d = d.saturating_add(length);
                if d < distance[next] {
                    distance[next] = d;
                    parent[next] = Some(v);
                    queue.push(Reverse((d, next)));
                }
            }
        }
        for &end in &roots[..i] {
            if parent[end].is_none() {
                continue;
            }
            let path: Vec<_> = std::iter::successors(Some(end), |&v| parent[v]).collect();
            if path.iter().any(|&v| depth[v] >= min_reach)
                && best.as_ref().is_none_or(|old: &Vec<usize>| path.len() > old.len())
            {
                best = Some(path);
            }
        }
    }
    best
}

fn fit_outline(
    positions: &[Vec3],
    source: &[[u32; 3]],
    neighbors: &[super::Neighbors],
    seams: &[[u32; 2]],
    fraction: &[f64],
    outward: DVec3,
    work: &mut usize,
) -> Option<(Faces, Coverage)> {
    let cut = UvCutTopology::from_seams(source, seams)?;
    let points: Vec<_> = cut.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    chart_border(&cut.triangles, points.len(), false)?;
    let compare = |a: usize, b: usize| outward.dot(points[a]).total_cmp(&outward.dot(points[b]));
    let start = (0..points.len()).min_by(|&a, &b| compare(a, b))?;
    let end = (0..points.len()).max_by(|&a, &b| compare(a, b).then_with(|| b.cmp(&a)))?;
    let mut fixed = vec![false; points.len()];
    fixed[start] = true;
    fixed[end] = true;
    let mut initial = vec![DVec2::ZERO; points.len()];
    initial[end] = DVec2::X;
    let uv = conformal::solve_preconditioned(&points, &cut.triangles, initial, &fixed, work)?;
    let uv = conformal::balance_density(&points, &cut.triangles, uv, &fixed, work)?;
    let mut corners: Vec<_> = cut.triangles.iter().map(|f| f.map(|v| uv[v])).collect();
    let density: Vec<_> = cut
        .triangles
        .iter()
        .zip(&corners)
        .map(|(face, &uv)| review::distortion(face.map(|v| points[v]), uv).map_or(0.0, |(_, det)| det))
        .collect();
    let mut ranked = density.clone();
    ranked.sort_unstable_by(f64::total_cmp);
    let median = ranked[ranked.len() / 2];
    if median <= 0.0 || !median.is_finite() {
        return None;
    }
    for (uv, d) in corners.iter_mut().zip(density) {
        // Keep undersized tips in their original charts. The packed atlas
        // scales an island uniformly, so it cannot restore their density here.
        if !(0.36 * median..=9.0 * median).contains(&d) {
            *uv = [DVec2::ZERO; 3];
        }
    }
    let policy = hinted::RegionPolicy { recover_overlaps: true, min_coverage: 55, prefer_area: true };
    let keep = hinted::select_region(positions, source, neighbors, &corners, policy)?;
    let score = coverage(keep.iter().map(|&face| fraction[face]));
    Some((keep.into_iter().map(|face| (face, corners[face])).collect(), score))
}
