//! Acceleration for repeated rays against an unchanged mesh.

use crate::{Aabb, Mesh, RayHit, Vec3, line_triangle, line_triangle_coordinates};
use rayon::prelude::*;

const LEAF_TRIANGLES: usize = 32;

/// Borrowed triangle geometry in the order used by the ray hierarchy.
#[derive(Clone, Copy)]
pub(crate) struct TriangleSurface<'a> {
    pub positions: &'a [Vec3],
    pub triangles: &'a [[u32; 3]],
    pub hidden: &'a [bool],
}

impl<'a> From<&'a Mesh> for TriangleSurface<'a> {
    fn from(mesh: &'a Mesh) -> Self {
        Self { positions: &mesh.positions, triangles: &mesh.triangles, hidden: mesh.hidden() }
    }
}

/// A hierarchy over contiguous ranges of the mesh's Morton-ordered
/// triangles. The scene projection brush reuses it across every dab and
/// preview in a gesture.
pub struct RaycastIndex {
    nodes: Vec<Aabb>,
    leaf_start: usize,
}

impl RaycastIndex {
    pub fn new(mesh: &Mesh) -> Self {
        Self::from_surface(mesh.into())
    }

    pub(crate) fn from_surface(surface: TriangleSurface<'_>) -> Self {
        let leaves = surface.triangles.len().div_ceil(LEAF_TRIANGLES);
        let leaf_start = leaves.next_power_of_two();
        let mut nodes = vec![Aabb::EMPTY; 2 * leaf_start];
        let fill_leaf = |(i, bounds): (usize, &mut Aabb)| {
            let start = i * LEAF_TRIANGLES;
            let end = (start + LEAF_TRIANGLES).min(surface.triangles.len());
            for t in start..end {
                if !surface.hidden[t] {
                    for &v in &surface.triangles[t] {
                        bounds.grow(surface.positions[v as usize]);
                    }
                }
            }
        };
        let populated = &mut nodes[leaf_start..leaf_start + leaves];
        if leaves >= 1024 {
            populated.par_iter_mut().enumerate().for_each(fill_leaf);
        } else {
            populated.iter_mut().enumerate().for_each(fill_leaf);
        }
        for node in (1..leaf_start).rev() {
            nodes[node] = nodes[2 * node].union(&nodes[2 * node + 1]);
        }
        Self { nodes, leaf_start }
    }

    pub(crate) fn bounds(&self) -> Aabb {
        self.nodes[1]
    }

    /// Distance to the indexed surface, clamped to the given reach.
    /// Pass the same unchanged mesh used to build the index.
    pub fn surface_distance(&self, mesh: &Mesh, point: Vec3, reach: f32) -> f32 {
        let mut distance_sq = reach * reach;
        let surface = TriangleSurface::from(mesh);
        self.visit_distance(surface, 1, point, self.bounds().distance_sq(point), &mut distance_sq);
        distance_sq.sqrt()
    }

    fn visit_distance(&self, surface: TriangleSurface<'_>, node: usize, point: Vec3, bound: f32, best: &mut f32) {
        if bound >= *best {
            return;
        }
        if node >= self.leaf_start {
            let start = (node - self.leaf_start) * LEAF_TRIANGLES;
            let end = (start + LEAF_TRIANGLES).min(surface.triangles.len());
            for t in start..end {
                if !surface.hidden[t] {
                    let [a, b, c] = surface.triangles[t].map(|v| surface.positions[v as usize]);
                    *best = best.min(closest_point_on_triangle(point, a, b, c).distance_squared(point));
                }
            }
        } else {
            let left = node * 2;
            let right = left + 1;
            let a = self.nodes[left].distance_sq(point);
            let b = self.nodes[right].distance_sq(point);
            let order = if a <= b { [(left, a), (right, b)] } else { [(right, b), (left, a)] };
            for (child, bound) in order {
                self.visit_distance(surface, child, point, bound, best);
            }
        }
    }

    /// Closest visible hit in either direction. The returned `t` is signed.
    /// Pass the same unchanged mesh used to build the index.
    pub fn nearest_on_line(&self, mesh: &Mesh, origin: Vec3, direction: Vec3) -> Option<RayHit> {
        self.nearest_matching::<false>(mesh.into(), origin, direction, f32::INFINITY, |hit| hit.t != 0.0)
    }

    /// Closest visible hit along a forward segment on the indexed mesh.
    pub(crate) fn first_on_segment(
        &self,
        surface: TriangleSurface<'_>,
        origin: Vec3,
        direction: Vec3,
        length: f32,
    ) -> Option<RayHit> {
        self.nearest_matching::<true>(surface, origin, direction, length, |hit| hit.t >= 0.0)
    }

    /// Whether a visible triangle blocks the forward ray before the limit.
    /// Pass the same unchanged mesh used to build the index.
    pub fn blocks_view(&self, mesh: &Mesh, origin: Vec3, direction: Vec3, limit: f32) -> bool {
        self.first_view_hit(mesh, origin, direction, limit).is_some()
    }

    /// First visible triangle along a bounded camera ray.
    pub fn first_view_hit(&self, mesh: &Mesh, origin: Vec3, direction: Vec3, limit: f32) -> Option<RayHit> {
        (limit > 0.0).then(|| self.first_on_segment(mesh.into(), origin, direction, limit)).flatten()
    }

    /// Project onto a nearby, similarly oriented visible triangle. Unlike
    /// brush rays, reprojection includes hits exactly on the source point.
    pub(crate) fn project_normal(
        &self,
        mesh: &Mesh,
        origin: Vec3,
        normal: Vec3,
        reach: f32,
        accepts_face: impl Fn(u32) -> bool,
    ) -> Option<(u32, [f32; 3])> {
        let hit = self.nearest_matching::<false>(mesh.into(), origin, normal, reach, |hit| {
            hit.normal.dot(normal) >= 0.5 && accepts_face(hit.triangle)
        })?;
        let [a, b, c] = mesh.triangles[hit.triangle as usize].map(|v| mesh.positions[v as usize]);
        let (_, weights) = line_triangle_coordinates(origin, normal, a, b, c)?;
        Some((hit.triangle, weights))
    }

    fn nearest_matching<const FORWARD_SEGMENT: bool>(
        &self,
        surface: TriangleSurface<'_>,
        origin: Vec3,
        direction: Vec3,
        reach: f32,
        accept: impl Fn(&RayHit) -> bool,
    ) -> Option<RayHit> {
        let ray = Ray { origin, direction, inverse: direction.recip(), parallel: direction.cmpeq(Vec3::ZERO), reach };
        let entry = ray.entry::<FORWARD_SEGMENT>(self.nodes[1])?;
        let mut hit = None;
        self.visit::<FORWARD_SEGMENT>(surface, 1, entry, &ray, &accept, &mut hit);
        hit
    }

    fn visit<const FORWARD_SEGMENT: bool>(
        &self,
        surface: TriangleSurface<'_>,
        node: usize,
        entry: f32,
        ray: &Ray,
        accept: &impl Fn(&RayHit) -> bool,
        hit: &mut Option<RayHit>,
    ) {
        if entry > hit.map_or(ray.reach, |best| best.t.abs()) {
            return;
        }
        if node >= self.leaf_start {
            let start = (node - self.leaf_start) * LEAF_TRIANGLES;
            let end = (start + LEAF_TRIANGLES).min(surface.triangles.len());
            for t in start..end {
                if surface.hidden[t] {
                    continue;
                }
                let [a, b, c] = surface.triangles[t].map(|v| surface.positions[v as usize]);
                let distance = if FORWARD_SEGMENT {
                    precise_line_triangle(ray.origin, ray.direction, a, b, c)
                } else {
                    line_triangle(ray.origin, ray.direction, a, b, c)
                };
                if let Some(distance) = distance
                    && distance.is_finite()
                    && distance.abs() <= ray.reach
                    && hit.is_none_or(|best| {
                        // Favor the forward direction at equal distance,
                        // then make shared-edge hits deterministic.
                        (distance.abs(), distance < 0.0, t as u32) < (best.t.abs(), best.t < 0.0, best.triangle)
                    })
                {
                    let candidate = RayHit {
                        t: distance,
                        point: ray.origin + ray.direction * distance,
                        triangle: t as u32,
                        normal: (b - a).cross(c - a).normalize_or_zero(),
                    };
                    if accept(&candidate) {
                        *hit = Some(candidate);
                    }
                }
            }
            return;
        }

        let left = node * 2;
        let right = left + 1;
        match (ray.entry::<FORWARD_SEGMENT>(self.nodes[left]), ray.entry::<FORWARD_SEGMENT>(self.nodes[right])) {
            (Some(a), Some(b)) if a <= b => {
                self.visit::<FORWARD_SEGMENT>(surface, left, a, ray, accept, hit);
                self.visit::<FORWARD_SEGMENT>(surface, right, b, ray, accept, hit);
            }
            (Some(a), Some(b)) => {
                self.visit::<FORWARD_SEGMENT>(surface, right, b, ray, accept, hit);
                self.visit::<FORWARD_SEGMENT>(surface, left, a, ray, accept, hit);
            }
            (Some(a), None) => self.visit::<FORWARD_SEGMENT>(surface, left, a, ray, accept, hit),
            (None, Some(b)) => self.visit::<FORWARD_SEGMENT>(surface, right, b, ray, accept, hit),
            (None, None) => {}
        }
    }
}

// A grazing cloth sweep can pass exactly between adjacent triangles when
// single-precision barycentric tests round away from their shared edge.
fn precise_line_triangle(origin: Vec3, direction: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    const EDGE_TOLERANCE: f64 = 1e-10;
    let [origin, direction, a, b, c] = [origin, direction, a, b, c].map(Vec3::as_dvec3);
    let ab = b - a;
    let ac = c - a;
    let p = direction.cross(ac);
    let determinant = ab.dot(p);
    if determinant.abs() < 1e-12 {
        return None;
    }
    let inverse = determinant.recip();
    let relative = origin - a;
    let u = relative.dot(p) * inverse;
    if !(-EDGE_TOLERANCE..=1.0 + EDGE_TOLERANCE).contains(&u) {
        return None;
    }
    let q = relative.cross(ab);
    let v = direction.dot(q) * inverse;
    if v < -EDGE_TOLERANCE || u + v > 1.0 + EDGE_TOLERANCE {
        return None;
    }
    Some((ac.dot(q) * inverse) as f32)
}

struct Ray {
    origin: Vec3,
    direction: Vec3,
    inverse: Vec3,
    parallel: glam::BVec3,
    reach: f32,
}

impl Ray {
    fn entry<const FORWARD_SEGMENT: bool>(&self, b: Aabb) -> Option<f32> {
        if b.is_empty() || ((self.origin.cmplt(b.min) | self.origin.cmpgt(b.max)) & self.parallel).any() {
            return None;
        }
        let a = (b.min - self.origin) * self.inverse;
        let b = (b.max - self.origin) * self.inverse;
        // A ray parallel to a slab and inside it is unconstrained by that
        // axis, including at the exact edge where 0 * infinity is NaN.
        let near = Vec3::select(self.parallel, Vec3::splat(f32::NEG_INFINITY), a.min(b)).max_element();
        let far = Vec3::select(self.parallel, Vec3::splat(f32::INFINITY), a.max(b)).min_element();
        if FORWARD_SEGMENT {
            // A forward sweep has no candidates in slabs behind its origin.
            let entry = near.max(0.0);
            (far >= entry).then_some(entry)
        } else {
            (far >= near).then_some(near.max(-far).max(0.0))
        }
    }
}

/// Closest point on triangle (Ericson, Real-Time Collision Detection 5.1.5),
/// returning both the closest point and the barycentric coordinates (u, v, w) on the triangle.
pub fn closest_point_and_barycentric(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, Vec3) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;

    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, Vec3::new(1.0, 0.0, 0.0));
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, Vec3::new(0.0, 1.0, 0.0));
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (a + ab * v, Vec3::new(1.0 - v, v, 0.0));
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, Vec3::new(0.0, 0.0, 1.0));
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (a + ac * w, Vec3::new(1.0 - w, 0.0, w));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (b + (c - b) * w, Vec3::new(0.0, 1.0 - w, w));
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    let u = 1.0 - v - w;
    (a + ab * v + ac * w, Vec3::new(u, v, w))
}

pub fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    closest_point_and_barycentric(p, a, b, c).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    #[test]
    fn indexed_surface_distance_matches_a_triangle_scan_and_clamps_to_reach() {
        let mesh = primitives::icosphere(2, 1.0);
        let index = RaycastIndex::new(&mesh);
        for point in [Vec3::ZERO, Vec3::new(0.2, 0.9, 0.5), Vec3::splat(2.0)] {
            let squared = mesh
                .triangles
                .iter()
                .map(|triangle| {
                    let [a, b, c] = triangle.map(|v| mesh.positions[v as usize]);
                    closest_point_on_triangle(point, a, b, c).distance_squared(point)
                })
                .fold(f32::INFINITY, f32::min);
            for reach in [0.1, 1.2, 4.0] {
                assert!((index.surface_distance(&mesh, point, reach) - squared.sqrt().min(reach)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn indexed_rays_match_mesh_hits_and_skip_hidden_triangles() {
        let mut mesh = primitives::icosphere(4, 1.0);
        let hidden: Vec<_> = mesh.triangles.iter().map(|&[a, _, _]| mesh.positions[a as usize].z > 0.0).collect();
        mesh.set_hidden(hidden);
        let index = RaycastIndex::new(&mesh);
        for a in -8..=8 {
            for b in -8..=8 {
                let z = if a % 2 == 0 { 2.0 } else { 0.15 };
                let origin = Vec3::new(a as f32 * 0.13 + 0.001, b as f32 * 0.12 - 0.001, z);
                let dir = -Vec3::Z;
                let regular = [
                    mesh.raycast(origin, dir),
                    mesh.raycast(origin, -dir).map(|mut h| {
                        h.t = -h.t;
                        h
                    }),
                ]
                .into_iter()
                .flatten()
                .min_by(|a, b| a.t.abs().total_cmp(&b.t.abs()));
                let indexed = index.nearest_on_line(&mesh, origin, dir);
                assert_eq!(indexed.map(|h| (h.t, h.triangle)), regular.map(|h| (h.t, h.triangle)));
            }
        }
    }

    #[test]
    fn a_parallel_ray_on_the_edge_of_a_planar_leaf_hits() {
        let mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Z], vec![[0, 1, 2]]);
        let index = RaycastIndex::new(&mesh);
        let hit = index.nearest_on_line(&mesh, Vec3::new(0.0, 1.0, 0.5), Vec3::Y);
        assert_eq!(hit.unwrap().t, -1.0);
        assert!(index.nearest_on_line(&mesh, Vec3::new(-0.001, 1.0, 0.5), -Vec3::Y).is_none());
    }
}
