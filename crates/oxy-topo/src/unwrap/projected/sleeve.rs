//! Open elongated surface bands with longitudinal seams between their rims.

use super::{ChartLayout, Neighbors, hinted};
use crate::unwrap::{chart_boundaries, conformal, review};
use crate::uv_cut::UvCutTopology;
use glam::{DMat3, DVec2, DVec3, Vec3};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

mod hand;

const MIN_FACES: usize = 384;
const MAX_FACES: usize = 30_000;
const SOLVE_WORK: usize = 48_000_000;

pub(super) fn join(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    areas: &[f64],
    labels: &[usize],
    corners: &[[DVec2; 3]],
) -> Option<ChartLayout> {
    if triangles.len() < MIN_FACES * 2 {
        return None;
    }
    let axis = principal_axis(positions, triangles, areas);
    let projection: Vec<_> = positions.iter().map(|point| point.as_dvec3().dot(axis)).collect();
    let (low, high) = triangles
        .iter()
        .flatten()
        .map(|&v| projection[v as usize])
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), s| (low.min(s), high.max(s)));
    let span = high - low;
    let bulk = section_length(positions, triangles, &projection, low.midpoint(high));
    let projected_centers: Vec<_> = triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|v| projection[v as usize]);
            (a + b + c) / 3.0
        })
        .collect();
    let mut result = None;
    let next_label = labels.iter().max()? + 1;
    for (side, (sign, endpoint)) in [(-1.0, -low), (1.0, high)].into_iter().enumerate() {
        let mut partial = None;
        let mut chosen = None;
        // Try a hand outline before falling back to a band with open distal rims.
        for reach in [0.0, 0.075, 0.095] {
            let interval = reach * span..0.32 * span;
            let mut candidate = Vec::new();
            hinted::visit_components(
                neighbors,
                |face| interval.contains(&(endpoint - sign * projected_centers[face])),
                |_, _, _| true,
                |faces| {
                    if faces.len() > candidate.len() {
                        candidate.clear();
                        candidate.extend_from_slice(faces);
                    }
                },
            );
            if !(MIN_FACES..=MAX_FACES).contains(&candidate.len()) {
                continue;
            }
            let indices: HashMap<_, _> = candidate.iter().enumerate().map(|(i, &face)| (face, i)).collect();
            let local = hinted::local_neighbors(neighbors, &candidate, &indices);
            if local.iter().flatten().flatten().any(|link| link.marked) {
                continue;
            }
            let mut coverage = HashMap::<usize, f64>::new();
            let mut total = 0.0;
            for &face in &candidate {
                let area = areas[face];
                *coverage.entry(labels[face]).or_default() += area;
                total += area;
            }
            if coverage.values().any(|&area| area >= 0.7 * total) {
                continue;
            }
            let source: Vec<_> = candidate.iter().map(|&face| triangles[face]).collect();
            let global = |faces: Vec<(usize, [DVec2; 3])>| {
                faces.into_iter().map(|(face, uv)| (candidate[face], uv)).collect::<Vec<_>>()
            };
            if reach == 0.0 {
                if let Some(chart) = hand::unwrap(positions, &source, &local, axis * sign, bulk) {
                    let faces = global(chart.faces);
                    if chart.full {
                        partial = None;
                        chosen = Some(faces);
                        break;
                    }
                    partial = Some(faces);
                }
            } else if let Some(chart) = unwrap_band(positions, &source, &local, axis * sign, bulk) {
                chosen = Some(global(chart));
                break;
            }
        }
        let proximal_faces = |faces: &[(usize, [DVec2; 3])]| {
            faces.iter().filter(|&&(face, _)| endpoint - sign * projected_centers[face] > 0.096 * span).count()
        };
        // A partial hand fit must add coverage overall and keep nearly
        // as much of the shoulder-to-wrist region as the open band.
        let chart = match (chosen, partial) {
            (Some(band), Some(hand))
                if hand.len() > band.len() && proximal_faces(&hand) * 100 >= proximal_faces(&band) * 99 =>
            {
                hand
            }
            (Some(chart), _) | (None, Some(chart)) => chart,
            (None, None) => continue,
        };
        let layout = result.get_or_insert_with(|| ChartLayout { labels: labels.to_vec(), corners: corners.to_vec() });
        for (face, uv) in chart {
            layout.labels[face] = next_label + side;
            layout.corners[face] = uv;
        }
    }
    let mut layout = result?;
    layout.labels = hinted::connected_chart_labels(neighbors, &layout.labels, &layout.corners);
    Some(layout)
}

fn principal_axis(positions: &[Vec3], triangles: &[[u32; 3]], areas: &[f64]) -> DVec3 {
    let centers =
        || triangles.iter().map(|face| face.map(|v| positions[v as usize].as_dvec3()).into_iter().sum::<DVec3>() / 3.0);
    let mean = centers().zip(areas).map(|(center, area)| center * *area).sum::<DVec3>() / areas.iter().sum::<f64>();
    let covariance = triangles.iter().zip(areas).fold(DMat3::ZERO, |matrix, (face, &area)| {
        face.iter().fold(matrix, |matrix, &v| {
            let p = positions[v as usize].as_dvec3() - mean;
            matrix + DMat3::from_cols(p * p.x, p * p.y, p * p.z) * area
        })
    });
    let axes = [DVec3::X, DVec3::Y, DVec3::Z];
    let seed = (0..3).max_by(|&a, &b| covariance.col(a)[a].total_cmp(&covariance.col(b)[b])).unwrap_or(0);
    (0..96).fold(axes[seed], |axis, _| (covariance * axis).normalize_or(axis))
}

fn section_length(positions: &[Vec3], triangles: &[[u32; 3]], projection: &[f64], at: f64) -> f64 {
    triangles
        .iter()
        .map(|face| {
            let mut intersections = (0..3).filter_map(|i| {
                let [a, b] = [face[i] as usize, face[(i + 1) % 3] as usize];
                let [s, t] = [projection[a], projection[b]];
                ((s < at) != (t < at))
                    .then(|| positions[a].as_dvec3().lerp(positions[b].as_dvec3(), (at - s) / (t - s)))
            });
            if let (Some(a), Some(b)) = (intersections.next(), intersections.next()) { a.distance(b) } else { 0.0 }
        })
        .sum()
}

fn unwrap_band(
    positions: &[Vec3],
    source: &[[u32; 3]],
    neighbors: &[Neighbors],
    outward: DVec3,
    bulk: f64,
) -> Option<Vec<(usize, [DVec2; 3])>> {
    let mesh = UvCutTopology::from_seams(source, &[])?;
    let points: Vec<_> = mesh.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    let (border, loops) = chart_boundaries(&mesh.triangles, points.len())?;
    if !(2..=4).contains(&loops.len()) {
        return None;
    }
    let center = |ring: &[usize]| ring.iter().map(|&v| points[v]).sum::<DVec3>() / ring.len() as f64;
    let perimeter = |ring: &[usize]| {
        ring.iter().zip(ring.iter().cycle().skip(1)).map(|(&a, &b)| points[a].distance(points[b])).sum::<f64>()
    };
    let rings: Vec<_> = loops
        .iter()
        .map(|range| {
            let rim = &border[range.clone()];
            (rim, center(rim), perimeter(rim))
        })
        .collect();
    let axial = |p: DVec3| outward.dot(p);
    let (lo, hi) = rings
        .iter()
        .map(|&(_, p, _)| axial(p))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), s| (lo.min(s), hi.max(s)));
    let mut tips = rings.clone();
    tips.sort_unstable_by(|a, b| axial(a.1).total_cmp(&axial(b.1)));
    let (start, base, base_length) = tips.remove(0);
    if tips.iter().any(|&(_, p, _)| hi - axial(p) > (hi - lo) * 0.16) {
        return None;
    }
    let primary = (0..tips.len()).max_by(|&a, &b| tips[a].2.total_cmp(&tips[b].2))?;
    let (_, tip, tip_length) = tips[primary];
    let length = tip.distance(base);
    let [longer, shorter] = [base_length.max(tip_length), base_length.min(tip_length)];
    // Reject short bulges, nearly pinched rims, and bands in a constant-section body.
    if shorter < longer * 0.25 || length < longer * 0.50 || bulk < longer * 1.35 {
        return None;
    }
    let axis = (tip - base) / length;
    let across = axis.any_orthonormal_vector();
    let boundary: HashSet<_> = rings
        .iter()
        .flat_map(|&(ring, _, _)| ring.iter().zip(ring.iter().cycle().skip(1)).map(|(&a, &b)| [a.min(b), a.max(b)]))
        .collect();
    let finish = tips.iter().enumerate().flat_map(|(i, &(rim, _, _))| rim.iter().map(move |&v| (v, i))).collect();
    let rims = Rims {
        start,
        finish,
        primary,
        finish_count: tips.len(),
        edges: boundary,
        vertices: border.iter().copied().collect(),
    };
    let mut work = SOLVE_WORK;
    for radial in [across, -across, axis.cross(across), across.cross(axis)] {
        if work == 0 {
            break;
        }
        let Some(path) = seam_path(&points, &mesh.triangles, &rims, base, axis, radial, length) else { continue };
        let seams: Vec<_> = path.edges.iter().map(|edge| edge.map(|v| mesh.source_vertices[v])).collect();
        let cut = UvCutTopology::from_seams(source, &seams)?;
        let local: Vec<_> = cut.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
        if chart_boundaries(&cut.triangles, local.len()).is_none_or(|(_, rings)| rings.len() != 1) {
            continue;
        }
        let a = cut.source_vertices.iter().position(|&v| v == mesh.source_vertices[path.start])?;
        let b = cut.source_vertices.iter().position(|&v| v == mesh.source_vertices[path.end])?;
        let mut fixed = vec![false; local.len()];
        fixed[a] = true;
        fixed[b] = true;
        let tangent = axis.cross(radial);
        let mut initial: Vec<_> = local
            .iter()
            .map(|&p| {
                let p = p - base;
                DVec2::new(p.dot(axis), p.dot(tangent)) / length
            })
            .collect();
        initial[a] = DVec2::ZERO;
        initial[b] = DVec2::X;
        let Some(uv) = conformal::solve_with_limit(&local, &cut.triangles, initial, &fixed, 2048, &mut work) else {
            continue;
        };
        let corners: Vec<_> = cut.triangles.iter().map(|f| f.map(|v| uv[v])).collect();
        let policy = hinted::RegionPolicy { recover_overlaps: true, min_coverage: 90, prefer_area: false };
        let Some(keep) = hinted::select_region(positions, source, neighbors, &corners, policy) else { continue };
        if keep.len() * 100 < source.len() * 98 || !even_enough(positions, source, &corners, &keep) {
            continue;
        }
        // Keep almost the whole band. Folded local pockets stay in the original layout.
        return Some(keep.into_iter().map(|face| (face, corners[face])).collect());
    }
    None
}

fn even_enough(positions: &[Vec3], faces: &[[u32; 3]], corners: &[[DVec2; 3]], keep: &[usize]) -> bool {
    let mut density: Vec<_> = keep
        .iter()
        .filter_map(|&face| {
            review::distortion(faces[face].map(|v| positions[v as usize].as_dvec3()), corners[face]).map(|(_, d)| d)
        })
        .collect();
    density.sort_unstable_by(f64::total_cmp);
    // Limit the 90th-to-10th percentile ratio to 3.5 in linear texel density.
    !density.is_empty() && density[density.len() * 9 / 10] <= 3.5_f64.powi(2) * density[density.len() / 10]
}

struct Rims<'a> {
    start: &'a [usize],
    finish: HashMap<usize, usize>,
    primary: usize,
    finish_count: usize,
    edges: HashSet<[usize; 2]>,
    vertices: HashSet<usize>,
}

struct SeamPath {
    start: usize,
    end: usize,
    edges: Vec<[usize; 2]>,
}

fn seam_path(
    points: &[DVec3],
    faces: &[[usize; 3]],
    rims: &Rims<'_>,
    center: DVec3,
    axis: DVec3,
    radial: DVec3,
    length: f64,
) -> Option<SeamPath> {
    let mut links = vec![Vec::new(); points.len()];
    let mut seen = HashSet::new();
    let cost = |p: DVec3| {
        let direction = p - center;
        let radial_offset = (direction - axis * direction.dot(axis)).normalize_or_zero();
        1.0 + (1.0 - radial_offset.dot(radial)) * 1.5
    };
    for &[a, b, c] in faces {
        for [a, b] in [[a, b], [b, c], [c, a]].map(|[a, b]| [a.min(b), a.max(b)]) {
            if !rims.edges.contains(&[a, b]) && seen.insert([a, b]) {
                let weight = (points[a].distance(points[b]) * cost(points[a].midpoint(points[b])) * 1e6 / length)
                    .round()
                    .max(1.0) as u64;
                links[a].push((b, weight));
                links[b].push((a, weight));
            }
        }
    }
    let seed = *rims.start.iter().max_by(|&&a, &&b| points[a].dot(radial).total_cmp(&points[b].dot(radial)))?;
    let mut queue = BinaryHeap::from([Reverse((0, seed))]);
    let mut distance = vec![u64::MAX; points.len()];
    let mut parent = vec![None; points.len()];
    let mut end = vec![None; rims.finish_count];
    distance[seed] = 0;
    while let Some(Reverse((d, v))) = queue.pop() {
        if d != distance[v] {
            continue;
        }
        if let Some(&ring) = rims.finish.get(&v) {
            end[ring].get_or_insert(v);
            if end.iter().all(Option::is_some) {
                break;
            }
            continue;
        }
        for &(other, weight) in &links[v] {
            let next = d.saturating_add(weight);
            if next < distance[other] && (!rims.vertices.contains(&other) || rims.finish.contains_key(&other)) {
                distance[other] = next;
                parent[other] = Some(v);
                queue.push(Reverse((next, other)));
            }
        }
    }
    // All routes share one root on the base rim. Reuse shared segments so
    // the seam can branch to multiple openings without cutting a loop.
    let primary = end[rims.primary]?;
    let mut edges = Vec::new();
    let mut used = vec![false; points.len()];
    for tip in end {
        let mut v = tip?;
        while let Some(next) = parent[v] {
            if std::mem::replace(&mut used[v], true) {
                break;
            }
            edges.push([v, next]);
            v = next;
        }
    }
    Some(SeamPath { start: seed, end: primary, edges })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::projected::adjacency;

    #[test]
    fn opens_a_bent_surface_band_in_one_chart_and_keeps_every_face() {
        let sides = 32_u32;
        let rings = 24_u32;
        let rotation = glam::Quat::from_rotation_z(0.43);
        let positions: Vec<_> = (0..rings)
            .flat_map(|ring| {
                (0..sides).map(move |i| {
                    let t = ring as f32 / (rings - 1) as f32;
                    let angle = std::f32::consts::TAU * i as f32 / sides as f32;
                    let r = 0.50 - 0.1 * t;
                    rotation * Vec3::new(3.5 * t, angle.cos() * r + 0.28 * t * t, angle.sin() * r * 0.84)
                })
            })
            .collect();
        let faces: Vec<_> = (0..rings - 1)
            .flat_map(|ring| {
                (0..sides).flat_map(move |i| {
                    let a = ring * sides + i;
                    let b = ring * sides + (i + 1) % sides;
                    [[a, b, a + sides], [b, b + sides, a + sides]]
                })
            })
            .collect();
        let neighbors = adjacency(&faces, &[]);
        let axis = (rotation * Vec3::X).as_dvec3();
        let chart = unwrap_band(&positions, &faces, &neighbors, axis, 7.0).unwrap();
        assert_eq!(chart.len(), faces.len());
        let mut uv = vec![[glam::Vec2::ZERO; 3]; faces.len()];
        for (face, corners) in chart {
            uv[face] = corners.map(|point| point.as_vec2());
        }
        let review = review::review_layout(&positions, &faces, &uv);
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(review.stretched.is_empty());
        assert!(uv.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 0.0));
        assert!(unwrap_band(&positions, &faces, &neighbors, axis, 2.8).is_none());
    }
}
