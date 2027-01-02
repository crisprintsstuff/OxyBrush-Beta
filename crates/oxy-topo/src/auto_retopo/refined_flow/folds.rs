//! Repair folded quads after projecting a locked strip. The hidden
//! diagonal and all polygon edges stay in the original topology.

use super::{MIN_ORIENTED_AREA, ProjectedCage, normal, preview};
use crate::SurfaceProjector;
use glam::Vec3;
use oxy_mesh::{Mesh, retopo::edge_key};
use std::collections::HashMap;

// Leave a margin from 90 degrees on both the repaired quad and its neighbors.
const MIN_COSINE: f32 = 0.2;

pub(super) fn repair(source: &Mesh, projected: &mut ProjectedCage, reference: &[Vec3], spacing: f32, sharp: f32) {
    let mesh = &mut projected.mesh;
    let mut pending = HashMap::new();
    let mut mates = vec![usize::MAX; mesh.triangle_count()];
    let mut folds = Vec::new();
    let diagonals = mesh.quad_diagonals_ref();
    for (i, &[a, b, c]) in mesh.triangles.iter().enumerate() {
        let Some(key) = [edge_key(a, b), edge_key(b, c), edge_key(c, a)].into_iter().find(|e| diagonals.contains(e))
        else {
            return;
        };
        if let Some(other) = pending.remove(&key) {
            mates[i] = other;
            mates[other] = i;
            if mesh.face_normal_unnormalized(i as u32).dot(mesh.face_normal_unnormalized(other as u32)) <= 0.0 {
                folds.push(i);
            }
        } else {
            pending.insert(key, i);
        }
    }
    if folds.is_empty() || !pending.is_empty() {
        return;
    }
    let mut fixed = vec![false; mesh.vertex_count()];
    for &v in &projected.locked {
        fixed[v as usize] = true;
    }
    preview::hold_crease_matches(source, mesh, spacing, sharp, &mut fixed);
    let mut positions = mesh.positions.clone();
    let sources = [source];
    let projector = SurfaceProjector::new(&sources);
    let cosine = |f: usize, positions: &[Vec3]| {
        let n = |i: usize| normal(mesh.triangles[i], positions).normalize_or_zero();
        n(f).dot(n(mates[f]))
    };
    let mut changed = false;
    for &face in &folds {
        if cosine(face, &positions) > 0.0 {
            continue;
        }
        let tri = mesh.triangles[face];
        let other = mesh.triangles[mates[face]];
        let mut best = None;
        let Some(opposite) = other.into_iter().find(|v| !tri.contains(v)) else {
            continue;
        };
        let Some(corner) = tri.iter().position(|v| !other.contains(v)) else {
            continue;
        };
        let quad = [tri[corner], tri[(corner + 1) % 3], opposite, tri[(corner + 2) % 3]];
        for (index, &v) in quad.iter().enumerate() {
            let i = v as usize;
            if fixed[i] {
                continue;
            }
            let ring = mesh.polygon_neighbors(v);
            let mean = ring.iter().map(|&u| positions[u as usize]).sum::<Vec3>() / ring.len() as f32;
            let original = positions[i];
            let incident = mesh.vertex_triangles(v);
            let local: Vec<_> = incident
                .iter()
                .map(|f| {
                    let f = f as usize;
                    (f, normal(mesh.triangles[f], &positions), cosine(f, &positions))
                })
                .collect();
            let at = |k: usize| positions[quad[(index + k) % 4] as usize];
            // Complete a parallelogram from the other three corners. This
            // can open a tight fold even when the ring mean lies inside it.
            let planar = at(1) + at(3) - at(2);
            for goal in [mean, planar] {
                for t in [0.25, 0.5, 0.75, 1.0] {
                    let Some(target) = projector.closest_point(original.lerp(goal, t)) else {
                        continue;
                    };
                    // Bound total drift even when several folds share this vertex.
                    let distance = target.distance_squared(mesh.positions[i]);
                    if distance > (spacing * 0.75).powi(2) {
                        continue;
                    }
                    positions[i] = target;
                    let fit = cosine(face, &positions);
                    if fit < MIN_COSINE {
                        continue;
                    }
                    let score = fit - distance / spacing.powi(2);
                    if best.is_some_and(|(prior, _, _)| prior >= score) {
                        continue;
                    }
                    if local.iter().all(|&(f, before, angle)| {
                        let tri = mesh.triangles[f];
                        let after = normal(tri, &positions);
                        [before, normal(tri, reference), normal(tri, &mesh.positions)]
                            .iter()
                            .all(|&n| after.dot(n) >= MIN_ORIENTED_AREA * n.length_squared())
                            && cosine(f, &positions) >= angle.min(MIN_COSINE)
                    }) {
                        best = Some((score, i, target));
                    }
                }
            }
            positions[i] = original;
        }
        if let Some((_, v, p)) = best {
            positions[v] = p;
            changed = true;
        }
    }
    if changed {
        mesh.replace_positions(positions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfolds_a_corner_on_the_source_without_moving_the_locked_row() {
        let source =
            Mesh::new(vec![Vec3::new(-2., -2., 0.), Vec3::new(2., -2., 0.), Vec3::new(0., 2., 0.)], vec![[0, 1, 2]]);
        let mesh = Mesh::new(
            vec![Vec3::NEG_X, Vec3::new(0., -0.25, 0.4), Vec3::X, Vec3::new(0., 0.25, 0.4)],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let id = |v| mesh.source_vertices().iter().position(|&i| i == v).unwrap() as u32;
        let locked = [0, 1, 2].map(id).to_vec();
        let free = id(3) as usize;
        mesh.set_quad_diagonals([edge_key(id(0), id(2))].into_iter().collect());
        mesh.set_ngon_edges(Default::default());
        let mut projected = ProjectedCage { mesh, locked, reference: None, coarse_spacing: 2. };
        let before = projected.mesh.positions.clone();
        let reference = before.iter().map(|p| p.with_z(0.)).collect::<Vec<_>>();
        let bend = |mesh: &Mesh| mesh.face_normal_unnormalized(0).dot(mesh.face_normal_unnormalized(1));
        assert!(bend(&projected.mesh) < 0.);
        repair(&source, &mut projected, &reference, 1., 180.);
        let mesh = &projected.mesh;
        assert!(bend(mesh) > 0.);
        assert_eq!(mesh.positions[free].z, 0.);
        for &v in &projected.locked {
            assert_eq!(mesh.positions[v as usize], before[v as usize]);
        }
        for &tri in &mesh.triangles {
            let n = normal(tri, &mesh.positions);
            assert!(n.dot(normal(tri, &before)) > 0.);
            assert!(n.dot(normal(tri, &reference)) > 0.);
        }
    }
}
