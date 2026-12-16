//! Fit one closed guide to a verified cycle of real output polygon edges.

use super::surface_area;
use glam::Vec3;
use oxy_mesh::{Aabb, Mesh, raycast::RaycastIndex};

#[derive(Clone, Copy, PartialEq)]
pub struct GuidePoint {
    pub position: Vec3,
    pub normal: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    OpenGuide,
    NoFit,
}

pub fn can_close(points: &[GuidePoint]) -> bool {
    if points.len() < 4 || points.iter().any(|p| !p.position.is_finite() || !p.normal.is_finite()) {
        return false;
    }
    let length: f32 = points.windows(2).map(|p| p[0].position.distance(p[1].position)).sum();
    let gap = points[0].position.distance(points.last().unwrap().position);
    length.is_finite() && length > 0.0 && gap <= length * (2.0 / (points.len() - 1) as f32).min(0.25)
}

struct Segment {
    from: GuidePoint,
    to: GuidePoint,
    offset: f32,
    length: f32,
}

impl Segment {
    fn at(&self, t: f32) -> GuidePoint {
        GuidePoint {
            position: self.from.position.lerp(self.to.position, t),
            normal: self.from.normal.lerp(self.to.normal, t).normalize_or_zero(),
        }
    }
}

struct Guide {
    segments: Vec<Segment>,
    length: f32,
}

#[derive(Clone, Copy)]
struct Sample {
    arc: f32,
    distance_sq: f32,
}

impl Guide {
    fn new(points: &[GuidePoint]) -> Self {
        let mut length = 0.0;
        let segments = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .filter_map(|(&from, &to)| {
                let span = from.position.distance(to.position);
                let offset = length;
                length += span;
                (span > 0.0).then_some(Segment { from, to, offset, length: span })
            })
            .collect();
        Self { segments, length }
    }

    fn nearest(&self, p: Vec3, normal: Vec3) -> Option<Sample> {
        self.segments
            .iter()
            .filter_map(|segment| {
                let delta = segment.to.position - segment.from.position;
                let t = ((p - segment.from.position).dot(delta) / delta.length_squared()).clamp(0.0, 1.0);
                let hit = segment.at(t);
                (hit.normal.dot(normal) > 0.15).then(|| Sample {
                    arc: (segment.offset + t * segment.length).rem_euclid(self.length),
                    distance_sq: hit.position.distance_squared(p),
                })
            })
            .min_by(|a, b| a.distance_sq.total_cmp(&b.distance_sq))
    }

    fn at(&self, arc: f32) -> GuidePoint {
        let arc = arc.rem_euclid(self.length);
        let index = self.segments.partition_point(|segment| segment.offset <= arc).saturating_sub(1);
        let segment = &self.segments[index];
        segment.at(((arc - segment.offset) / segment.length).clamp(0.0, 1.0))
    }

    fn follows_arc(&self, start: f32, span: f32, a: Vec3, b: Vec3, reach: f32) -> bool {
        // Between guide corners both curves are linear, so matching every
        // corner and endpoint bounds the distance along the fitted edge.
        self.segments.iter().all(|segment| {
            let offset = (segment.offset - start).rem_euclid(self.length);
            offset >= span || a.lerp(b, offset / span).distance(segment.from.position) <= reach
        })
    }
}

/// Fit one connected closed row of polygon edges with the existing face
/// budget. A failed fit leaves the supplied preview mesh untouched.
pub fn fit(source: &Mesh, output: &mut Mesh, points: &[GuidePoint]) -> Result<Vec<u32>, Failure> {
    if !can_close(points) {
        return Err(Failure::OpenGuide);
    }
    let guide = Guide::new(points);
    let (quads, triangles) = output.quad_and_triangle_counts();
    let spacing = (surface_area(source) / (quads + triangles).max(1) as f32).sqrt().max(1e-6);
    let reach = 0.85 * spacing;
    let fit_reach = 0.32 * spacing;
    let bounds = Aabb::from_points(points.iter().map(|p| p.position));
    let samples: Vec<_> = output
        .positions
        .iter()
        .zip(&output.normals)
        .map(|(&point, &normal)| {
            (bounds.distance_sq(point) <= reach * reach)
                .then(|| guide.nearest(point, normal))
                .flatten()
                .filter(|sample| sample.distance_sq <= reach * reach)
        })
        .collect();
    let mut order: Vec<_> = samples.iter().enumerate().filter_map(|(i, sample)| sample.map(|_| i)).collect();
    order.sort_unstable_by(|&a, &b| samples[a].unwrap().arc.total_cmp(&samples[b].unwrap().arc).then(a.cmp(&b)));
    let mut edges = vec![Vec::new(); output.vertex_count()];
    let mut closing = Vec::new();
    for &a in &order {
        let from = samples[a].unwrap();
        let start = guide.at(from.arc).position;
        for &neighbor in &output.polygon_neighbors(a as u32) {
            let b = neighbor as usize;
            let Some(to) = samples[b] else { continue };
            let advance = (to.arc - from.arc).rem_euclid(guide.length);
            if !(0.025 * spacing..=(2.0 * spacing).min(0.26 * guide.length)).contains(&advance) {
                continue;
            }
            let end = guide.at(to.arc).position;
            if !guide.follows_arc(from.arc, advance, start, end, fit_reach) {
                continue;
            }
            let length_change = (output.positions[a].distance(output.positions[b]) - start.distance(end)).powi(2);
            let cost = advance * (1.0 + (from.distance_sq + to.distance_sq + length_change) / (spacing * spacing));
            if to.arc > from.arc {
                edges[a].push((b, cost));
            } else {
                closing.push((a, b, cost));
            }
        }
    }
    closing.sort_unstable_by(|a, b| a.2.total_cmp(&b.2).then((a.0, a.1).cmp(&(b.0, b.1))));
    let mut rays = None;
    let mut costs = vec![f32::INFINITY; output.vertex_count()];
    let mut previous = vec![usize::MAX; output.vertex_count()];
    for (last, first, _) in closing.into_iter().take(16) {
        costs.fill(f32::INFINITY);
        costs[first] = 0.0;
        // Removing the one edge across the guide's start makes the rest a
        // forward-only graph. A walk around it cannot repeat a vertex.
        for &a in &order {
            if a == last {
                break;
            }
            for &(b, cost) in &edges[a] {
                let cost = costs[a] + cost;
                if cost < costs[b] {
                    costs[b] = cost;
                    previous[b] = a;
                }
            }
        }
        if !costs[last].is_finite() {
            continue;
        }
        let mut cycle = vec![last];
        while *cycle.last().unwrap() != first {
            cycle.push(previous[*cycle.last().unwrap()]);
        }
        cycle.reverse();
        if cycle.len() >= 4
            && let Some(positions) = fit_positions(
                source,
                rays.get_or_insert_with(|| RaycastIndex::new(source)),
                output,
                &guide,
                &samples,
                &cycle,
                spacing,
            )
        {
            output.replace_positions(positions);
            return Ok(cycle.into_iter().map(|i| i as u32).collect());
        }
    }
    Err(Failure::NoFit)
}

fn fit_positions(
    source: &Mesh,
    rays: &RaycastIndex,
    output: &Mesh,
    guide: &Guide,
    samples: &[Option<Sample>],
    cycle: &[usize],
    spacing: f32,
) -> Option<Vec<Vec3>> {
    let reach = 0.32 * spacing;
    let mut positions = output.positions.clone();
    for &i in cycle {
        let point = guide.at(samples[i]?.arc);
        let hit = rays.first_view_hit(source, point.position + point.normal * reach, -point.normal, 2.0 * reach)?;
        if hit.normal.dot(point.normal) <= 0.15 || hit.point.distance_squared(positions[i]) > spacing * spacing {
            return None;
        }
        positions[i] = hit.point;
    }
    for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
        let start = samples[a]?.arc;
        let span = (samples[b]?.arc - start).rem_euclid(guide.length);
        if !guide.follows_arc(start, span, positions[a], positions[b], reach) {
            return None;
        }
    }
    // An intact edge cycle is useful only if moving it leaves the adjacent
    // surface usable. Check every touched triangle before committing.
    for &vertex in cycle {
        for face in output.vertex_triangles(vertex as u32) {
            let [a, b, c] = output.triangles[face as usize].map(|v| positions[v as usize]);
            let before = output.face_normal_unnormalized(face);
            if (b - a).cross(c - a).dot(before) <= 0.10 * before.length_squared() {
                return None;
            }
        }
    }
    Some(positions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;
    use std::collections::HashSet;

    fn latitude(y: f32) -> Vec<GuidePoint> {
        let radius = (1.0 - y * y).sqrt();
        (0..40)
            .map(|i| {
                let (z, x) = (std::f32::consts::TAU * i as f32 / 40.0).sin_cos();
                let position = Vec3::new(radius * x, y, radius * z);
                GuidePoint { position, normal: position }
            })
            .collect()
    }

    #[test]
    fn fits_a_single_connected_quad_edge_loop_on_the_original_surface() {
        let source = primitives::quad_sphere(24, 1.0);
        let mut output = primitives::quad_sphere(8, 1.0);
        let before = output.to_data();
        let start = std::time::Instant::now();
        let cycle = fit(&source, &mut output, &latitude(0.05)).expect("offset equator fits");
        eprintln!("Fit {} locked edges in {:?}", cycle.len(), start.elapsed());
        assert!(cycle.len() >= 16);
        assert_eq!(cycle.iter().collect::<HashSet<_>>().len(), cycle.len());
        assert_eq!(output.triangles, before.triangles);
        assert!(crate::check_watertight(&output));
        for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
            assert!(output.polygon_neighbors(a).contains(&b));
            assert!(!output.is_inner_edge([a.min(b), a.max(b)]));
            assert!((output.positions[a as usize].y - 0.05).abs() < 0.01);
        }
        assert!(cycle.iter().any(|&v| output.positions[v as usize] != before.positions[v as usize]));
    }

    #[test]
    fn rejects_open_or_undersized_guides_without_moving_the_result() {
        let source = primitives::quad_sphere(24, 1.0);
        let mut output = primitives::quad_sphere(3, 1.0);
        let before = output.to_data();
        let equator = latitude(0.0);
        assert_eq!(fit(&source, &mut output, &equator[..20]), Err(Failure::OpenGuide));
        assert_eq!(fit(&source, &mut output, &latitude(0.999)), Err(Failure::NoFit));
        assert_eq!(output.to_data(), before);
    }

    #[test]
    fn a_square_guide_keeps_its_corners_on_the_fitted_cycle() {
        let source = primitives::plane(24, 2.0);
        let mut output = primitives::plane(12, 2.0);
        let corners = [
            Vec3::new(-0.47, 0.0, -0.48),
            Vec3::new(0.53, 0.0, -0.48),
            Vec3::new(0.53, 0.0, 0.52),
            Vec3::new(-0.47, 0.0, 0.52),
        ];
        let points: Vec<_> = corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .flat_map(|(&a, &b)| {
                (0..6).map(move |i| GuidePoint { position: a.lerp(b, i as f32 / 6.0), normal: Vec3::Y })
            })
            .collect();
        let cycle = fit(&source, &mut output, &points).expect("a row around an offset square");
        for corner in corners {
            assert!(cycle.iter().any(|&v| output.positions[v as usize].distance(corner) < 0.04));
        }
        for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
            assert!(output.polygon_neighbors(a).contains(&b));
        }
    }
}
