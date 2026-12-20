//! Follow an open surface guide with one connected row of real polygon edges.

use super::{Guide, GuidePoint, Sample, face_spacing, fit_positions, preview, surface_area};
use crate::auto_retopo::AutoRetopoOptions;
use glam::Vec3;
use oxy_mesh::{Mesh, raycast::RaycastIndex};
use std::{cmp::Reverse, collections::BinaryHeap};

pub fn can_lock(points: &[GuidePoint]) -> bool {
    points.len() >= 2
        && !super::can_close(points)
        && points.iter().all(|p| p.position.is_finite() && p.normal.is_finite())
        && points.windows(2).any(|p| p[0].position.distance_squared(p[1].position) > 1e-12)
}

struct Candidates {
    samples: Vec<Option<Sample>>,
    order: Vec<usize>,
}

impl Candidates {
    fn new(mesh: &Mesh, guide: &Guide, reach: f32, available: impl Fn(usize) -> bool, use_normals: bool) -> Self {
        let reach_sq = reach * reach;
        let samples: Vec<_> = mesh
            .positions
            .iter()
            .enumerate()
            .map(|(i, &point)| {
                if !available(i) || guide.bounds.distance_sq(point) > reach_sq {
                    return None;
                }
                let normal = if use_normals { mesh.normals[i] } else { Vec3::ZERO };
                guide.nearest(point, normal).filter(|hit| hit.distance_sq <= reach_sq)
            })
            .collect();
        let mut order: Vec<_> = samples.iter().enumerate().filter_map(|(i, s)| s.map(|_| i)).collect();
        order.sort_unstable_by(|&a, &b| samples[a].unwrap().arc.total_cmp(&samples[b].unwrap().arc).then(a.cmp(&b)));
        Self { samples, order }
    }
}

pub(in crate::auto_retopo) fn connected_percent(mesh: &Mesh, points: &[Vec3], spacing: f32) -> Option<u8> {
    let (start, end, length) = connected_span(mesh, points, spacing)?;
    Some((100.0 * (end - start) / length).clamp(0.0, 100.0).round() as u8)
}

pub(in crate::auto_retopo) fn connected_span(mesh: &Mesh, points: &[Vec3], spacing: f32) -> Option<(f32, f32, f32)> {
    connected_run(mesh, points, spacing).map(|(a, b, len, _)| (a, b, len))
}

pub(in crate::auto_retopo) fn connected_run(
    mesh: &Mesh,
    points: &[Vec3],
    spacing: f32,
) -> Option<(f32, f32, f32, [usize; 2])> {
    let path: Vec<_> = points.iter().map(|&position| GuidePoint { position, normal: Vec3::ZERO }).collect();
    let guide = Guide::from_points(&path, false);
    if !guide.length.is_finite() || guide.length <= 0.0 {
        return None;
    }
    let reach = spacing * preview::EDGE_MATCH_RADIUS;
    let candidates = Candidates::new(mesh, &guide, reach, |_| true, false);
    let mut runs = vec![0.0_f32; mesh.vertex_count()];
    let mut best = 0.0_f32;
    let mut end = 0.0;
    let mut starts: Vec<_> = (0..mesh.vertex_count()).collect();
    let mut ends = [0, 0];
    for &a in &candidates.order {
        let start = candidates.samples[a].unwrap().arc;
        let p = mesh.positions[a];
        for &b in &mesh.polygon_neighbors(a as u32) {
            let b = b as usize;
            let Some(sample) = candidates.samples[b] else { continue };
            let span = sample.arc - start;
            if span <= 0.0 {
                continue;
            }
            let q = mesh.positions[b];
            let direction = (q - p).normalize_or_zero();
            let tangent = (guide.at(sample.arc).position - guide.at(start).position).normalize_or_zero();
            if direction.dot(tangent) >= preview::MIN_ALIGNMENT && guide.follows_arc(start, span, p, q, reach) {
                let run = runs[a] + span;
                if run > runs[b] {
                    runs[b] = run;
                    starts[b] = starts[a];
                }
                if run > best {
                    best = run;
                    end = sample.arc;
                    ends = [starts[a], b];
                }
            }
        }
    }
    Some((end - best, end, guide.length, ends))
}

/// Fit an open row between the guide's endpoints on the current preview.
/// Failed fits do not change its positions or topology.
pub fn fit(
    source: &Mesh,
    mesh: &mut Mesh,
    points: &[GuidePoint],
    held: &[u32],
    options: &AutoRetopoOptions,
) -> Option<Vec<u32>> {
    if !can_lock(points) {
        return None;
    }
    let spacing = face_spacing(surface_area(source), mesh);
    let path = trace(source, points, options.target_faces);
    let guide = Guide::from_points(&path, false);
    if guide.length < 0.5 * spacing || !guide.length.is_finite() {
        return None;
    }

    let mut fixed = vec![false; mesh.vertex_count()];
    for v in oxy_mesh::topo::boundary_loops(&mesh.triangles).into_iter().flatten().chain(held.iter().copied()) {
        fixed[v as usize] = true;
    }
    let candidates = Candidates::new(mesh, &guide, 1.22 * spacing, |i| !fixed[i], true);
    let mut crease = None;
    let mut rays = None;
    for move_weight in [1.0, 4.0, 0.25] {
        for row in candidates.paths(mesh, &guide, spacing, move_weight) {
            let fits = [(&guide, row.as_slice())];
            let rays = rays.get_or_insert_with(|| RaycastIndex::new(source));
            let Some(positions) = fit_positions(source, rays, mesh, &fits, spacing, true, &mesh.positions) else {
                continue;
            };
            // A shortened move can stay close yet leave a kink in the row.
            // Every retained edge must still point along its guide interval.
            if !row.windows(2).all(|pair| {
                let [(a, start), (b, end)] = [pair[0], pair[1]];
                let along = (guide.at(end).position - guide.at(start).position).normalize_or_zero();
                let edge = (positions[b] - positions[a]).normalize_or_zero();
                edge.dot(along) >= preview::MIN_ALIGNMENT
            }) {
                continue;
            }
            let mut fitted = mesh.clone();
            fitted.replace_positions(positions);
            let baseline = *crease.get_or_insert_with(|| preview::measure(source, mesh, &[], options).sharp_edges);
            if preview::measure(source, &fitted, &[], options).sharp_edges < baseline {
                continue;
            }
            *mesh = fitted;
            return Some(row.into_iter().map(|(vertex, _)| vertex as u32).collect());
        }
    }
    None
}

pub(in crate::auto_retopo) fn trace(source: &Mesh, points: &[GuidePoint], target: u32) -> Vec<GuidePoint> {
    use crate::transfer::SurfaceLookup;
    let Some(lookup) = SurfaceLookup::new(&source.positions, &source.triangles) else { return points.to_vec() };
    let spacing = (surface_area(source) / target.max(4) as f32).sqrt();
    let path = points.iter().map(|p| p.position).collect();
    let mut paths = super::super::refined_flow::surface_guides(source, &[path], target);
    let path = paths.pop().unwrap_or_default();
    let mut captured = points.iter().peekable();
    path.into_iter()
        .map(|position| {
            if captured.peek().is_some_and(|point| point.position == position) {
                return *captured.next().unwrap();
            }
            let normal = lookup.closest(position, spacing.max(1e-6)).map_or(Vec3::ZERO, |hit| {
                let [a, b, c] = hit.vertices.map(|v| source.positions[v as usize]);
                (b - a).cross(c - a).normalize_or_zero()
            });
            GuidePoint { position, normal }
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Step {
    cost: f32,
    previous: usize,
}

impl Candidates {
    fn paths(&self, mesh: &Mesh, guide: &Guide, spacing: f32, move_weight: f32) -> Vec<Vec<(usize, f32)>> {
        let start = guide.at(0.0).position;
        let end = guide.at(guide.length).position;
        let endpoint_reach = (0.95 * spacing).powi(2);
        let mut steps = vec![Step { cost: f32::INFINITY, previous: usize::MAX }; mesh.vertex_count()];
        let mut queue = BinaryHeap::new();
        for &a in &self.order {
            let sample = self.samples[a].unwrap();
            let initial = mesh.positions[a].distance_squared(start);
            if sample.arc < spacing && initial <= endpoint_reach {
                let cost = initial / spacing + sample.arc;
                steps[a].cost = cost;
                queue.push(Reverse((cost.to_bits(), a)));
            }
        }
        let mut endings = Vec::new();
        while let Some(Reverse((cost, a))) = queue.pop() {
            let current = steps[a].cost;
            if cost != current.to_bits() {
                continue;
            }
            let sample = self.samples[a].unwrap();
            let last = mesh.positions[a].distance_squared(end);
            if guide.length - sample.arc < spacing && last <= endpoint_reach && steps[a].previous != usize::MAX {
                endings.push((a, current + last / spacing + guide.length - sample.arc));
            }

            let p = guide.at(sample.arc).position;
            for &b in &mesh.polygon_neighbors(a as u32) {
                let b = b as usize;
                let Some(next) = self.samples[b] else { continue };
                let span = next.arc - sample.arc;
                if !(-0.25 * spacing..=3.8 * spacing).contains(&span) {
                    continue;
                }
                let q = guide.at(next.arc).position;
                let edge = mesh.positions[b] - mesh.positions[a];
                let fit = q - p;
                let strain = (edge - fit).length_squared();
                let cost = current
                    + edge.length()
                    + 3.0 * (-span).max(0.0)
                    + (move_weight * next.distance_sq + strain) / spacing;
                if cost < steps[b].cost {
                    steps[b] = Step { cost, previous: a };
                    queue.push(Reverse((cost.to_bits(), b)));
                }
            }
        }
        endings.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        endings
            .into_iter()
            .take(12)
            .map(|(end, _)| {
                let mut row = vec![(end, guide.length)];
                let mut vertex = steps[end].previous;
                while steps[vertex].previous != usize::MAX {
                    row.push((vertex, self.samples[vertex].unwrap().arc));
                    vertex = steps[vertex].previous;
                }
                row.push((vertex, 0.0));
                row.reverse();
                // Spread small detours into ordered targets. The fit then
                // rejects rows that cannot move there without folding faces.
                let step = (0.24 * spacing).min(0.5 * guide.length / (row.len() - 1) as f32);
                let last = row.len() - 1;
                for i in 1..last {
                    let lo = row[i - 1].1 + step;
                    let hi = guide.length - (last - i) as f32 * step;
                    row[i].1 = row[i].1.clamp(lo.min(hi), hi);
                }
                row
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn open_row_preserves_the_rim_and_triangle_orientation() {
        let source = primitives::plane(24, 2.0);
        let mut output = primitives::plane(12, 2.0);
        let guide = [Vec3::new(-0.65, 0.0, 0.04), Vec3::new(0.64, 0.0, 0.04)];
        let points = guide.map(|position| GuidePoint { position, normal: Vec3::Y });
        let before = output.clone();
        let opts = AutoRetopoOptions { target_faces: 144, ..Default::default() };
        let row = fit(&source, &mut output, &points, &[], &opts).expect("open row on a sheet");
        assert!(row.len() >= 8);
        assert_eq!(output.triangles, before.triangles);
        for segment in row.windows(2) {
            assert!(output.polygon_neighbors(segment[0]).contains(&segment[1]));
        }
        for (&v, endpoint) in [row.first().unwrap(), row.last().unwrap()].into_iter().zip(guide) {
            assert!(output.positions[v as usize].distance(endpoint) < 1e-4);
        }
        for v in oxy_mesh::topo::boundary_loops(&output.triangles).into_iter().flatten() {
            assert_eq!(output.positions[v as usize], before.positions[v as usize]);
        }
        for i in 0..output.triangle_count() as u32 {
            assert!(output.face_normal_unnormalized(i).dot(before.face_normal_unnormalized(i)) > 0.0);
        }
        assert_eq!(connected_percent(&output, &guide, 2.0 / 12.0), Some(100));

        let before = output.positions.clone();
        let held: Vec<_> = (0..output.vertex_count() as u32).collect();
        assert!(fit(&source, &mut output, &points, &held, &opts).is_none());
        assert_eq!(output.positions, before);
    }

    #[test]
    fn continuity_never_joins_separate_rows_at_an_overlapping_endpoint() {
        let patch = |x: f32| [Vec3::new(x, 0.0, 0.0), Vec3::new(x + 1.0, 0.0, 0.0), Vec3::new(x + 1.0, 0.0, -0.5)];
        let mesh = Mesh::new([patch(0.0), patch(1.0)].concat(), vec![[0, 1, 2], [3, 4, 5]]);
        let guide = [Vec3::ZERO, Vec3::X * 2.0];
        assert_eq!(connected_percent(&mesh, &guide, 1.0), Some(50));
    }
}
