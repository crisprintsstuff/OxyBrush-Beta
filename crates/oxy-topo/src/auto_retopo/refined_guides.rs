//! Position fine quad edges near the guide strokes they already follow.

use super::{
    OrientationConstraint,
    preview::{EDGE_MATCH_RADIUS, MIN_ALIGNMENT},
};
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{Mesh, retopo::edge_key};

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
