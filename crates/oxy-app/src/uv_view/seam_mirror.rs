//! Reflect source edge chains around the active piece's symmetry centre.
//! Work in model space so this also works before the first unwrap.

use glam::Vec3;
use oxy_mesh::Mesh;
use std::collections::{HashMap, HashSet};

pub(super) const NO_MATCH: &str = "No safe mirrored seam. Try a shorter path or switch Mirror seams off.";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Plane {
    axis: usize,
    offset_bits: u32,
}

impl Plane {
    pub(super) fn new(axis: usize, center: Vec3) -> Self {
        Self { axis, offset_bits: center[axis].to_bits() }
    }

    fn reflect(self, mut p: Vec3) -> Vec3 {
        p[self.axis] = 2. * f32::from_bits(self.offset_bits) - p[self.axis];
        p
    }

    fn counterpart(self, mesh: &Mesh, v: u32) -> Option<u32> {
        let p = mesh.positions[v as usize];
        let target = self.reflect(p);
        if target == p {
            return Some(v);
        }
        // Use local spacing rather than a fraction of the entire model.
        // A finger may have much shorter edges than the rest of the arm.
        let ring = mesh.neighbors(v);
        let radius =
            0.75 * ring.iter().map(|&i| p.distance(mesh.positions[i as usize])).sum::<f32>() / ring.len() as f32;
        let mut best = None;
        let mut distance = radius * radius;
        let mut tied = false;
        for chunk in mesh.chunks_in_sphere(target, radius) {
            for w in mesh.chunks[chunk as usize].vertices.clone() {
                let q = mesh.positions[w as usize];
                if (q[self.axis] - f32::from_bits(self.offset_bits)) * (target[self.axis] - p[self.axis]) <= 0. {
                    continue;
                }
                let d = q.distance_squared(target);
                if d < distance {
                    distance = d;
                    best = Some(w);
                    tied = false;
                } else if d == distance {
                    tied = true;
                }
            }
        }
        let w = best?;
        let mut normal = mesh.normals[v as usize];
        normal[self.axis] = -normal[self.axis];
        // Never skip a closer hidden or back-facing surface for a farther one.
        if tied || (distance > 0. && normal.dot(mesh.normals[w as usize]) < 0.5) {
            return None;
        }
        Some(w)
    }

    /// Return only the additional edges. No partial result on a failed match.
    pub(super) fn extra(self, mesh: &Mesh, edges: &[[u32; 2]]) -> Option<Vec<[u32; 2]>> {
        let mut mapped = HashMap::new();
        let mut used = HashMap::new();
        let source: HashSet<_> = edges.iter().copied().collect();
        for &v in edges.iter().flatten() {
            if mapped.contains_key(&v) {
                continue;
            }
            let w = self.counterpart(mesh, v)?;
            // A shorter row may contract one step. Never join two distant
            // parts of a chain or contract a whole run to one point.
            if let Some(previous) = used.insert(w, Some(v)) {
                if !source.contains(&edge(previous?, v)) {
                    return None;
                }
                used.insert(w, None);
            }
            mapped.insert(v, w);
        }
        let mut reflected = HashSet::new();
        for &[a, b] in edges {
            let (x, y) = (mapped[&a], mapped[&b]);
            if x == y {
                continue;
            }
            let key = edge(x, y);
            if visible(mesh, key) {
                if !reflected.insert(key) {
                    return None;
                }
                continue;
            }
            // A different quad split or one extra vertex can turn one
            // source edge into two. Stay in the common one-ring and never
            // route around a hidden face, open rim or non-manifold edge.
            if mesh.neighbors(x).contains(&y) && (!mesh.is_inner_edge(key) || !visible_sides(mesh, key)) {
                return None;
            }
            let [p, q] = [a, b].map(|v| self.reflect(mesh.positions[v as usize]));
            let mid = (p + q) * 0.5;
            let mut best = None;
            let mut limit = 1.5 * p.distance_squared(q);
            for &via in &mesh.neighbors(x) {
                if used.contains_key(&via) || !visible(mesh, edge(x, via)) || !visible(mesh, edge(y, via)) {
                    continue;
                }
                let d = mesh.positions[via as usize].distance_squared(mid);
                if d < limit {
                    limit = d;
                    best = Some(via);
                } else if d == limit {
                    best = None;
                }
            }
            let via = best?;
            used.insert(via, None);
            reflected.extend([edge(x, via), edge(y, via)]);
        }
        if reflected.is_empty() && !edges.is_empty() {
            return None;
        }
        let mut extra: Vec<_> = reflected.difference(&source).copied().collect();
        extra.sort_unstable();
        Some(extra)
    }
}

fn edge(a: u32, b: u32) -> [u32; 2] {
    [a.min(b), a.max(b)]
}

fn visible(mesh: &Mesh, key: [u32; 2]) -> bool {
    !mesh.is_inner_edge(key) && visible_sides(mesh, key)
}

fn visible_sides(mesh: &Mesh, key: [u32; 2]) -> bool {
    let [a, b] = key;
    mesh.is_uv_seam_edge(key)
        && mesh
            .vertex_triangles(a)
            .iter()
            .filter(|&f| mesh.triangles[f as usize].contains(&b))
            .all(|f| !mesh.hidden()[f as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(axis: usize) -> (Mesh, Plane) {
        let mut data = oxy_mesh::primitives::plane(4, 4.).to_data();
        let center = Vec3::new(13., 5., -3.);
        for p in &mut data.positions {
            let (x, y) = (p.x, p.z);
            *p = center;
            p[axis] += x;
            p[(axis + 1) % 3] += y;
        }
        (Mesh::from_data(data), Plane::new(axis, center))
    }

    fn segment(mesh: &Mesh, plane: Plane, offset: f32) -> [u32; 2] {
        let pick = |y: f32| {
            mesh.positions
                .iter()
                .position(|p| {
                    p[plane.axis] == f32::from_bits(plane.offset_bits) + offset
                        && p[(plane.axis + 1) % 3] == [5., -3., 13.][plane.axis] + y
                })
                .unwrap() as u32
        };
        edge(pick(0.), pick(1.))
    }

    #[test]
    fn all_axes_use_the_piece_center_and_deduplicate_shared_edges() {
        for axis in 0..3 {
            let (mesh, plane) = grid(axis);
            let [left, center, right] = [-1., 0., 1.].map(|d| segment(&mesh, plane, d));
            assert_eq!(plane.extra(&mesh, &[left]), Some(vec![right]));
            assert_eq!(plane.extra(&mesh, &[right]), Some(vec![left]));
            assert_eq!(plane.extra(&mesh, &[center]), Some(vec![]));
            assert_eq!(plane.extra(&mesh, &[right, center, left]), Some(vec![]));
        }
    }

    #[test]
    fn an_extra_vertex_on_the_opposite_side_splits_one_step_into_two() {
        let positions =
            [(-2., -1.), (-2., 1.), (-3., 0.), (-1., 0.), (2., -1.), (2., 1.), (3., 0.), (1., 0.), (2., 0.)];
        let mesh = Mesh::new(
            positions.map(|(x, y)| Vec3::new(x, y, 0.)).to_vec(),
            vec![[0, 1, 2], [1, 0, 3], [4, 8, 7], [8, 5, 7], [5, 8, 6], [8, 4, 6]],
        );
        let v = |i| mesh.source_vertices().iter().position(|&s| s == i).unwrap() as u32;
        let mut expected = vec![edge(v(4), v(8)), edge(v(5), v(8))];
        expected.sort_unstable();
        assert_eq!(Plane::new(0, Vec3::ZERO).extra(&mesh, &[edge(v(0), v(1))]), Some(expected));
    }

    #[test]
    fn hidden_missing_and_ambiguous_matches_reject_the_whole_run() {
        let (mut mesh, plane) = grid(0);
        let [left, center, right] = [-1., 0., 1.].map(|d| segment(&mesh, plane, d));
        let hidden = mesh.triangles.iter().map(|t| right.iter().all(|v| t.contains(v))).collect();
        mesh.set_hidden(hidden);
        assert!(plane.extra(&mesh, &[center, left]).is_none());
        assert!(Plane::new(0, Vec3::ZERO).extra(&mesh, &[left]).is_none());
        let (mesh, plane) = grid(0);
        let mut data = mesh.to_data();
        let n = data.positions.len() as u32;
        let duplicate = data.positions[right[0] as usize];
        data.positions.extend([duplicate, duplicate + Vec3::Z, duplicate + Vec3::Z + Vec3::Y]);
        data.triangles.push([n, n + 1, n + 2]);
        let mesh = Mesh::new(data.positions, data.triangles);
        let left = segment(&mesh, plane, -1.);
        assert!(plane.extra(&mesh, &[left]).is_none());
    }
}
