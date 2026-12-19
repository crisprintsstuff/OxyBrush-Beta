//! Trace strokes on the source and position fine quad edges along their paths.

use super::{
    OrientationConstraint,
    preview::{EDGE_MATCH_RADIUS, MIN_ALIGNMENT},
};
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{Mesh, retopo::edge_key};

pub(super) struct SurfaceGuides<'a> {
    mesh: &'a Mesh,
    lookup: SurfaceLookup<'a>,
    islands: Vec<u32>,
    spacing: f32,
}

impl<'a> SurfaceGuides<'a> {
    pub(super) fn new(mesh: &'a Mesh, spacing: f32) -> Option<Self> {
        if !spacing.is_finite() || spacing <= 0.0 {
            return None;
        }
        let lookup = SurfaceLookup::new(&mesh.positions, &mesh.triangles)?;
        let mut islands = vec![0; mesh.vertex_count()];
        for (triangle, island) in mesh.triangles.iter().zip(mesh.island_ids()) {
            for &vertex in triangle {
                islands[vertex as usize] = island;
            }
        }
        Some(Self { mesh, lookup, islands, spacing })
    }

    pub(super) fn trace(&self, [start, end]: [Vec3; 2]) -> Option<Vec<Vec3>> {
        let length = start.distance(end);
        if !length.is_finite() || length <= self.spacing * 0.5 {
            return None;
        }
        let a = self.point(start, self.spacing * 0.25)?;
        let b = self.point(end, self.spacing * 0.25)?;
        if a.island != b.island {
            return None;
        }
        let mut points = vec![start];
        self.subdivide(a, b, &mut points, 0)?;
        *points.last_mut()? = end;
        let traced_length: f32 = points.windows(2).map(|p| p[0].distance(p[1])).sum();
        let direction = (end - start) / length;
        // Limit the detour and retain the original chord on effectively flat surfaces.
        (traced_length <= length * 1.55
            && points.iter().any(|&p| {
                let offset = p - start;
                (offset - direction * offset.dot(direction)).length() > self.spacing * 0.12
            }))
        .then_some(points)
    }

    fn point(&self, p: Vec3, reach: f32) -> Option<GuideSample> {
        let hit = self.lookup.closest(p, reach)?;
        let [a, b, c] = hit.vertices.map(|v| self.mesh.positions[v as usize]);
        Some(GuideSample {
            position: hit.sample(&self.mesh.positions),
            normal: (b - a).cross(c - a).try_normalize()?,
            island: self.islands[hit.vertices[0] as usize],
        })
    }

    fn subdivide(&self, a: GuideSample, b: GuideSample, path: &mut Vec<Vec3>, depth: u8) -> Option<()> {
        let span = a.position.distance(b.position);
        let chord_middle = a.position.midpoint(b.position);
        // Scale the search with the chord. Subdivision narrows the search as
        // the trace approaches the surface between the original handles.
        let middle = self.point(chord_middle, span.mul_add(0.45, self.spacing * 0.03))?;
        if middle.island != a.island {
            return None;
        }
        if span <= self.spacing {
            // Stop only when the small chord stays on one surface. Reject opposing
            // sides of a thin shell and a projection that cannot reach the midpoint.
            if middle.position.distance(chord_middle) > self.spacing * 0.24
                || middle.normal.dot(a.normal) < 0.0
                || middle.normal.dot(b.normal) < 0.0
                || a.normal.dot(b.normal) < 0.0
            {
                return None;
            }
            path.push(middle.position);
            path.push(b.position);
            Some(())
        } else if depth < 8 {
            self.subdivide(a, middle, path, depth + 1)?;
            self.subdivide(middle, b, path, depth + 1)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
struct GuideSample {
    position: Vec3,
    normal: Vec3,
    island: u32,
}

pub(super) fn coarse_guides(
    source: &Mesh,
    guides: &[OrientationConstraint],
    target: u32,
    passes: u8,
) -> Option<Vec<OrientationConstraint>> {
    if guides.is_empty() {
        return None;
    }
    let spacing = (source.surface_area() / target as f32).sqrt();
    let fine = spacing / (1 << passes) as f32;
    let trace = SurfaceGuides::new(source, fine)?;
    let mut result = Vec::with_capacity(guides.len());
    let mut traced = false;
    for guide in guides {
        let start = guide.position;
        let end = start + guide.direction;
        let Some(path) = trace.trace([start, end]) else {
            result.push(guide.clone());
            continue;
        };
        let axis = guide.direction.normalize();
        // Let nearly straight spans keep their existing field pins.
        if !path.iter().any(|&p| {
            let offset = p - start;
            (offset - axis * offset.dot(axis)).length() >= spacing * 0.23
        }) {
            result.push(guide.clone());
            continue;
        }
        traced = true;
        let mut lengths = vec![0.0];
        for pair in path.windows(2) {
            lengths.push(lengths.last().unwrap() + pair[0].distance(pair[1]));
        }
        let length = *lengths.last().unwrap();
        // Space pins by arc length so dense surface samples do not all
        // compete for the same coarse vertices.
        let count = (length / (spacing * 0.75)).ceil().clamp(1.0, 32.0) as usize;
        let at = |distance: f32| {
            let index = lengths.partition_point(|&s| s <= distance).clamp(1, path.len() - 1);
            let t = (distance - lengths[index - 1]) / (lengths[index] - lengths[index - 1]).max(f32::EPSILON);
            path[index - 1].lerp(path[index], t.clamp(0.0, 1.0))
        };
        let stride = length / count as f32;
        for i in 0..count {
            let a = i as f32 * stride;
            result.push(OrientationConstraint { position: at(a + stride * 0.5), direction: at(a + stride) - at(a) });
        }
    }
    traced.then_some(result)
}

pub(super) fn guide_targets(
    mesh: &Mesh,
    guides: &[OrientationConstraint],
    spacing: f32,
    fixed: &[bool],
) -> Option<Vec<Vec3>> {
    let lookup = SurfaceLookup::new(&mesh.positions, &mesh.triangles)?;
    let reach = spacing * 0.9;
    let reach_sq = reach * reach;
    let aligned_sq = (spacing * EDGE_MATCH_RADIUS).powi(2);
    let mut offsets = vec![Vec3::ZERO; mesh.vertex_count()];
    let mut weights = vec![0.0_f32; mesh.vertex_count()];
    for guide in guides {
        let Some(along) = guide.direction.try_normalize() else { continue };
        // The coarse solver uses the guide endpoints. Sample between them at
        // the dense spacing so long segments also have nearby edge targets.
        let samples = (guide.direction.length() / (spacing * 0.5)).ceil().clamp(1.0, 16.0) as usize;
        for i in 0..samples {
            let point = guide.position + guide.direction * ((i as f32 + 0.5) / samples as f32);
            let mut best = None;
            let aligned = lookup.any_face_near(point, reach_sq, |[a, b, c]| {
                for [u, v] in [[a, b], [b, c], [c, a]] {
                    let edge = edge_key(u, v);
                    if mesh.is_inner_edge(edge) {
                        continue;
                    }
                    let [a, b] = edge.map(|v| mesh.positions[v as usize]);
                    let span = b - a;
                    let Some(tangent) = span.try_normalize() else { continue };
                    let alignment = tangent.dot(along).abs();
                    if alignment < MIN_ALIGNMENT {
                        continue;
                    }
                    let closest = a + tangent * (point - a).dot(tangent).clamp(0.0, span.length());
                    let distance_sq = point.distance_squared(closest);
                    if distance_sq <= aligned_sq {
                        return true;
                    }
                    if edge.iter().any(|&v| fixed[v as usize]) {
                        continue;
                    }
                    let score = distance_sq + reach_sq * (1.0 - alignment);
                    if distance_sq < reach_sq && best.is_none_or(|best| (score, edge) < best) {
                        best = Some((score, edge));
                    }
                }
                false
            });
            if !aligned && let Some((_, edge)) = best {
                for vertex in edge.map(|v| v as usize) {
                    let offset = point - mesh.positions[vertex];
                    offsets[vertex] += (offset - along * offset.dot(along)).clamp_length_max(reach);
                    weights[vertex] += 1.0;
                }
            }
        }
    }
    weights.iter().any(|&weight| weight > 0.0).then(|| {
        mesh.positions
            .iter()
            .zip(offsets)
            .zip(weights)
            .map(|((&point, offset), weight)| point + offset / weight.max(1.0))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::retopo::{Cage, Face};

    #[test]
    fn coarse_constraints_pin_curved_spans_without_changing_straight_guides() {
        let source = oxy_mesh::primitives::cylinder_with(64, 8, 1.0, 2.0, true);
        let [a, b] = [-0.65, 0.65].map(|x| source.raycast(Vec3::new(x, 0.0, 2.0), Vec3::NEG_Z).unwrap().point);
        let curved = OrientationConstraint { position: a, direction: b - a };
        let straight = OrientationConstraint { position: Vec3::Z - Vec3::Y * 0.4, direction: Vec3::Y * 0.8 };
        let guides = coarse_guides(&source, &[curved, straight], 250, 2).unwrap();
        let (last, curved) = guides.split_last().unwrap();

        assert!(curved.len() > 2);
        assert!(curved.iter().any(|g| g.position.z > a.z + 0.15));
        assert!(curved.iter().any(|g| g.direction.z > 0.04));
        assert!(curved.iter().any(|g| g.direction.z < -0.04));
        assert_eq!(last.position, Vec3::Z - Vec3::Y * 0.4);
        assert_eq!(last.direction, Vec3::Y * 0.8);
    }

    #[test]
    fn traces_a_chord_around_a_curved_surface() {
        let source = oxy_mesh::primitives::cylinder_with(64, 8, 1.0, 2.0, true);
        let spacing = 0.04;
        let points = [-0.65, 0.65].map(|x| source.raycast(Vec3::new(x, 0.0, 2.0), Vec3::NEG_Z).unwrap().point);
        let trace = SurfaceGuides::new(&source, spacing).unwrap();
        let path = trace.trace(points).unwrap();

        assert_eq!([path[0], *path.last().unwrap()], points);
        assert!(path.iter().any(|p| p.z > points[0].z + spacing * 4.0));
        assert!(path.windows(2).all(|p| trace.point(p[0].midpoint(p[1]), spacing * 0.25).is_some()));
    }

    #[test]
    fn declines_to_bridge_disconnected_or_opposing_surfaces() {
        let source = oxy_mesh::primitives::cube(8, 1.0);
        let trace = SurfaceGuides::new(&source, 0.04).unwrap();
        assert!(trace.trace([Vec3::Z * 0.5, Vec3::NEG_Z * 0.5]).is_none());

        let mut second = source.clone();
        second.replace_positions(second.positions.iter().map(|&p| p + Vec3::X * 1.04).collect());
        let source = Mesh::from_data(oxy_mesh::MeshData::join(&[source.to_data(), second.to_data()]));
        let trace = SurfaceGuides::new(&source, 0.04).unwrap();
        assert!(trace.trace([Vec3::new(0.48, 0.0, 0.5), Vec3::new(0.56, 0.0, 0.5)]).is_none());
    }

    #[test]
    fn nudges_only_uncovered_rows_and_respects_fixed_vertices() {
        let mut cage = Cage {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Y, Vec3::Y],
            faces: vec![Face::new(vec![0, 1, 2, 3])],
            ..Default::default()
        };
        let mesh = cage.build_mesh().unwrap();
        let mut guide = OrientationConstraint { position: Vec3::new(0.2, 0.24, 0.0), direction: Vec3::X * 0.6 };
        let mut fixed = vec![false; mesh.vertex_count()];
        let targets = guide_targets(&mesh, std::slice::from_ref(&guide), 0.5, &fixed).unwrap();
        for (&p, &target) in mesh.positions.iter().zip(&targets) {
            if p.y == 0.0 {
                assert!((target.y - 0.24).abs() < 1e-6);
            } else {
                assert_eq!(target, p);
            }
        }

        let mut candidate = mesh.clone();
        candidate.replace_positions(targets);
        assert!(super::super::preview::guides_improved(&mesh, &candidate, std::slice::from_ref(&guide), 0.5));
        let original_row = OrientationConstraint { position: Vec3::new(0.2, 0.0, 0.0), direction: Vec3::X * 0.6 };
        assert!(!super::super::preview::guides_improved(&mesh, &candidate, &[guide.clone(), original_row], 0.5));

        fixed[mesh.positions.iter().position(|&p| p == Vec3::ZERO).unwrap()] = true;
        assert!(guide_targets(&mesh, std::slice::from_ref(&guide), 0.5, &fixed).is_none());
        fixed.fill(false);
        guide.position.y = 0.10;
        assert!(guide_targets(&mesh, std::slice::from_ref(&guide), 0.5, &fixed).is_none());
    }
}
