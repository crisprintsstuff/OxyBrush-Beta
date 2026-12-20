//! Rebuild large curved charts from connectivity in an existing UV map.

use super::{Link, Neighbors, edge_key, joined};
use crate::{
    unwrap::{chart_boundaries, conformal, review},
    uv_cut::UvCutTopology,
};
use glam::{DVec2, Vec2, Vec3};
use std::collections::HashMap;

const MIN_FACES: usize = 256;
const MAX_FACES: usize = 16_384;
const MAX_CHARTS: usize = 8;
const SOLVE_LIMIT: usize = 3_072;
const WORK_PER_CHART: usize = 48_000_000;
const TOTAL_WORK: usize = 128_000_000;

pub(super) struct Layout {
    pub labels: Vec<usize>,
    pub corners: Vec<[DVec2; 3]>,
    pub retained: Vec<bool>,
}

pub(super) fn join(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    existing: &[[Vec2; 3]],
    base_labels: &[usize],
    base_uv: &[[DVec2; 3]],
) -> Option<Layout> {
    if existing.len() != triangles.len() {
        return None;
    }
    // Winding and stretch in the old UVs need not be usable. Only read edge
    // connectivity from mapped faces, including faces in overlapping shells.
    let mapped: Vec<_> = existing
        .iter()
        .map(|&[a, b, c]| {
            let area = (b - a).perp_dot(c - a);
            area.is_finite() && area != 0.0
        })
        .collect();
    let mut charts = Vec::new();
    visit_components(
        neighbors,
        |face| mapped[face],
        |face, side, other| joined(existing, face, side, other),
        |faces| {
            if !(MIN_FACES..=MAX_FACES).contains(&faces.len()) {
                return;
            }
            let mut counts = HashMap::new();
            for &face in faces {
                *counts.entry(base_labels[face]).or_insert(0) += 1;
            }
            if counts.into_values().all(|count| count * 4 < faces.len() * 3) {
                charts.push(faces.to_vec());
            }
        },
    );
    charts.sort_by_key(|faces| std::cmp::Reverse(faces.len()));
    let mut work = TOTAL_WORK;
    let mut result = None;
    for faces in charts.into_iter().take(MAX_CHARTS) {
        if work == 0 {
            break;
        }
        let cap = work.min(WORK_PER_CHART);
        let mut remaining = cap;
        let candidate = flatten(positions, triangles, neighbors, existing, &faces, &mut remaining);
        work -= cap - remaining;
        let Some(retained) = candidate else {
            continue;
        };
        let layout = result.get_or_insert_with(|| Layout {
            labels: base_labels.to_vec(),
            corners: base_uv.to_vec(),
            retained: vec![false; triangles.len()],
        });
        let label = triangles.len() + faces[0];
        for (face, corners) in retained {
            layout.labels[face] = label;
            layout.corners[face] = corners;
            layout.retained[face] = true;
        }
    }

    let mut layout = result?;
    // Extracting a larger chart can disconnect patches of the baseline
    // layout. Give each remaining connected component a separate placement.
    layout.labels = connected_chart_labels(neighbors, &layout.labels, &layout.corners);
    Some(layout)
}

pub(super) fn connected_chart_labels(neighbors: &[Neighbors], old: &[usize], corners: &[[DVec2; 3]]) -> Vec<usize> {
    let mut labels = vec![0; neighbors.len()];
    let mut id = 0;
    visit_components(
        neighbors,
        |_| true,
        |face, side, other| old[face] == old[other.face] && joined(corners, face, side, other),
        |faces| {
            for &face in faces {
                labels[face] = id;
            }
            id += 1;
        },
    );
    labels
}

fn flatten(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    existing: &[[Vec2; 3]],
    faces: &[usize],
    work: &mut usize,
) -> Option<Vec<(usize, [DVec2; 3])>> {
    let indices: HashMap<_, _> = faces.iter().enumerate().map(|(i, &face)| (face, i)).collect();
    let source: Vec<_> = faces.iter().map(|&face| triangles[face]).collect();
    let mut seams = Vec::new();
    for &face in faces {
        for (side, link) in neighbors[face].iter().enumerate() {
            if let Some(link) = link
                && face < link.face
                && indices.contains_key(&link.face)
                && (link.marked || !joined(existing, face, side, *link))
            {
                seams.push(edge_key(triangles[face], side));
            }
        }
    }
    let cut = UvCutTopology::from_seams(&source, &seams)?;
    let points: Vec<_> = cut.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    let (border, loops) = chart_boundaries(&cut.triangles, points.len())?;
    let perimeter = |ring: &[usize]| {
        ring.iter().zip(ring.iter().cycle().skip(1)).map(|(&a, &b)| points[a].distance(points[b])).sum::<f64>()
    };
    let perimeters: Vec<_> = loops.iter().map(|range| perimeter(&border[range.clone()])).collect();
    let (outer_id, &outer_length) = perimeters.iter().enumerate().max_by(|(_, a), (_, b)| a.total_cmp(b))?;
    let outer = &border[loops[outer_id].clone()];
    // Small inner rings, such as fingernail borders, can fold over an
    // otherwise useful part of the solve. Keep the existing treatment of
    // large openings, where an overlap can span much of the chart.
    let recover_overlaps = loops.len() > 1 && perimeters.iter().sum::<f64>() - outer_length <= outer_length * 0.25;
    let local_neighbors = local_neighbors(neighbors, faces, &indices);
    let mut best = None;
    // A curved shell can fold near its free borders. Try a few anchor
    // directions along the outer border before giving up on the join.
    for (anchor, span) in [(0, 2), (1, 4), (2, 2), (3, 4)] {
        let anchor = outer.len() * anchor / 8;
        if *work == 0 {
            break;
        }
        let a = outer[anchor];
        let b = outer[(anchor + (outer.len() / span).max(1)) % outer.len()];
        let mut initial = vec![DVec2::ZERO; points.len()];
        let mut fixed = vec![false; points.len()];
        initial[b] = DVec2::X;
        fixed[a] = true;
        fixed[b] = true;
        let Some(uv) = conformal::solve_with_limit(&points, &cut.triangles, initial, &fixed, SOLVE_LIMIT, work) else {
            continue;
        };
        let corners: Vec<_> = cut.triangles.iter().map(|f| f.map(|v| uv[v])).collect();
        let policy = RegionPolicy { recover_overlaps, min_coverage: 90, prefer_area: false };
        if let Some(connected) = select_region(positions, &source, &local_neighbors, &corners, policy) {
            let retained = connected.len();
            if best.as_ref().is_none_or(|(count, _)| retained > *count) {
                best = Some((retained, connected.into_iter().map(|i| (faces[i], corners[i])).collect()));
            }
            if retained * 100 >= faces.len() * 97 {
                break;
            }
        }
    }
    best.map(|(_, faces)| faces)
}

pub(super) fn local_neighbors(
    neighbors: &[Neighbors],
    faces: &[usize],
    indices: &HashMap<usize, usize>,
) -> Vec<Neighbors> {
    faces
        .iter()
        .map(|&face| {
            neighbors[face].map(|link| {
                let link = link?;
                Some(Link { face: *indices.get(&link.face)?, ..link })
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct RegionPolicy {
    pub recover_overlaps: bool,
    pub min_coverage: usize,
    pub prefer_area: bool,
}

pub(super) fn select_region(
    positions: &[Vec3],
    source: &[[u32; 3]],
    neighbors: &[Neighbors],
    corners: &[[DVec2; 3]],
    policy: RegionPolicy,
) -> Option<Vec<usize>> {
    let mut valid = Vec::with_capacity(corners.len());
    let preview: Vec<_> = corners
        .iter()
        .map(|f| {
            let [a, b, c] = f.map(|p| p.as_vec2());
            let area = (b - a).perp_dot(c - a);
            let keep = area.is_finite() && area > 0.0;
            valid.push(keep);
            if keep || !policy.recover_overlaps { [a, b, c] } else { [Vec2::ZERO; 3] }
        })
        .collect();
    let review = review::review_layout(positions, source, &preview);
    if !review.overlap_complete {
        return None;
    }
    // Return folded or overlapping areas to the automatic chart layout.
    for &face in &review.overlapping {
        valid[face] = false;
    }
    let largest_connected = |valid: &[bool]| {
        let mut connected = Vec::new();
        visit_components(
            neighbors,
            |face| valid[face],
            |face, side, other| joined(corners, face, side, other),
            |faces| {
                if faces.len() > connected.len() {
                    connected.clear();
                    connected.extend_from_slice(faces);
                }
            },
        );
        connected
    };
    let mut connected = largest_connected(&valid);
    if policy.recover_overlaps && !review.overlapping.is_empty() {
        let mut candidates: Vec<_> = review
            .overlapping
            .into_iter()
            .filter(|face| policy.prefer_area || review.stretched.binary_search(face).is_err())
            .map(|face| {
                let p = source[face].map(|v| positions[v as usize].as_dvec3());
                let (edges, joined, perimeter) = (0..3).fold((0, 0.0, 0.0), |(edges, joined, perimeter), side| {
                    let length = p[side].distance(p[(side + 1) % 3]);
                    let supported = neighbors[face][side].is_some_and(|link| !link.marked && valid[link.face]);
                    (edges + usize::from(supported), joined + if supported { length } else { 0.0 }, perimeter + length)
                });
                (face, edges, joined / perimeter, (p[1] - p[0]).cross(p[2] - p[0]).length_squared())
            })
            .collect();
        // Two short edges can connect a thin triangle as strongly as one
        // long edge. Try both orders and keep the larger connected region.
        for order in 0..if policy.prefer_area { 3 } else { 2 } {
            candidates.sort_unstable_by(|&(a, edges_a, support_a, area_a), &(b, edges_b, support_b, area_b)| {
                let rank = match order {
                    0 => edges_b.cmp(&edges_a),
                    1 => support_b.total_cmp(&support_a),
                    _ => area_b.total_cmp(&area_a),
                };
                rank.then_with(|| a.cmp(&b))
            });
            let mut kept = valid.clone();
            review::recover_clear_faces(&preview, &mut kept, candidates.iter().map(|&(face, _, _, _)| face));
            let recovered = largest_connected(&kept);
            if recovered.len() > connected.len() {
                connected = recovered;
            }
        }
    }
    // A hint should keep most of its original shell with limited distortion.
    // Otherwise let the regular automatic charts handle the whole region.
    let mut kept = vec![false; source.len()];
    for &i in &connected {
        kept[i] = true;
    }
    let stretched = review.stretched.iter().filter(|&&face| kept[face]).count();
    if connected.len() * 100 < source.len() * policy.min_coverage || stretched * 20 > connected.len() {
        return None;
    }
    Some(connected)
}

pub(super) fn visit_components(
    neighbors: &[Neighbors],
    include: impl Fn(usize) -> bool,
    cross: impl Fn(usize, usize, Link) -> bool,
    mut visit: impl FnMut(&[usize]),
) {
    let mut visited: Vec<_> = (0..neighbors.len()).map(|face| !include(face)).collect();
    let mut faces = Vec::new();
    for seed in 0..neighbors.len() {
        if std::mem::replace(&mut visited[seed], true) {
            continue;
        }
        faces.clear();
        faces.push(seed);
        let mut cursor = 0;
        while let Some(&face) = faces.get(cursor) {
            cursor += 1;
            for (side, link) in neighbors[face].iter().enumerate() {
                if let Some(link) = link
                    && !visited[link.face]
                    && !link.marked
                    && cross(face, side, *link)
                {
                    visited[link.face] = true;
                    faces.push(link.face);
                }
            }
        }
        visit(&faces);
    }
}
