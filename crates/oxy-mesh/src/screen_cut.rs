//! Insert a projected outline into the triangles of a mesh without moving its surface.
//! Segment endpoints are clipped in screen space, then lifted to their original face
//! with perspective-correct barycentric weights. Shared edge points are registered
//! before triangulation so both incident faces use the same vertices.

use crate::{Mesh, MeshData, retopo::edge_key};
use glam::{DVec2, DVec3, Vec2, Vec3};
use spade::{ConstrainedDelaunayTriangulation, InsertionError, Point2, Triangulation};
use std::collections::{BTreeMap, HashMap, HashSet};

const WEIGHT_EPS: f64 = 1e-7;
// Binary fractions keep vertices on the exact boundary of the triangulation's
// unit triangle. Adjacent fractions merge roundoff from either incident face.
const EDGE_STEPS: u32 = 1 << 22;

struct Segment {
    a: DVec2,
    b: DVec2,
    start: f64,
    end: f64,
}

impl Segment {
    fn intersects_bounds(&self, lo: DVec2, hi: DVec2) -> bool {
        !self.start.is_finite()
            || !self.end.is_finite()
            || (self.a.min(self.b).cmple(hi).all() && self.a.max(self.b).cmpge(lo).all())
    }
}

/// A point's location after projection, and its homogeneous clip W. The
/// latter is constant for an orthographic projection.
pub type Projected = (Vec2, f32);

pub enum OutlineSplit {
    Topology(Box<Mesh>),
    Groups(Vec<u32>),
}

/// Cut every unhidden surface that the outline crosses, including the far side
/// of the mesh. `project` projects the mesh for each symmetry copy, and
/// `selected` decides which side of the completed cut gets the new face group.
pub fn line_split(
    mesh: &Mesh,
    outline: &[Vec2],
    curve: bool,
    copies: usize,
    project: impl Fn(usize, Vec3) -> Option<Projected>,
    selected: impl Fn(Vec3) -> bool,
) -> Result<Option<OutlineSplit>, InsertionError> {
    let pairs = outline.iter().zip(outline.iter().cycle().skip(1));
    let mut segments: Vec<_> = pairs
        .take(outline.len().saturating_sub(usize::from(curve)))
        .filter(|(a, b)| a.is_finite() && b.is_finite() && a.distance_squared(**b) > 1e-8)
        .map(|(&a, &b)| Segment { a: a.as_dvec2(), b: b.as_dvec2(), start: 0.0, end: 1.0 })
        .collect();
    if segments.is_empty() {
        return Ok(None);
    }
    if curve {
        segments[0].start = f64::NEG_INFINITY;
        segments.last_mut().unwrap().end = f64::INFINITY;
    }
    let bounds = (!curve).then(|| {
        segments.iter().fold((DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)), |(lo, hi), segment| {
            (lo.min(segment.a).min(segment.b), hi.max(segment.a).max(segment.b))
        })
    });

    let mut cuts = BTreeMap::<usize, Vec<[DVec3; 2]>>::new();
    for copy in 0..copies {
        let projected: Vec<_> = mesh.positions.iter().map(|&p| project(copy, p)).collect();
        for (face, &triangle) in mesh.triangles.iter().enumerate() {
            if mesh.hidden()[face] {
                continue;
            }
            let [Some(a), Some(b), Some(c)] = triangle.map(|v| projected[v as usize]) else { continue };
            let inverse_w = DVec3::from_array([a, b, c].map(|(_, w)| 1.0 / f64::from(w)));
            let [a, b, c] = [a, b, c].map(|(p, _)| p.as_dvec2());
            let lo = a.min(b).min(c);
            let hi = a.max(b).max(c);
            if bounds.is_some_and(|(min, max)| !min.cmple(hi).all() || !max.cmpge(lo).all()) {
                continue;
            }
            let determinant = (b - a).perp_dot(c - a);
            if determinant.abs() <= 1e-12 {
                continue;
            }
            let weights = |point: DVec2| {
                let u = (point - a).perp_dot(c - a) / determinant;
                let v = (b - a).perp_dot(point - a) / determinant;
                DVec3::new(1.0 - u - v, u, v)
            };
            for segment in segments.iter().filter(|segment| segment.intersects_bounds(lo, hi)) {
                if let Some(pair) = clip_segment(weights(segment.a), weights(segment.b), inverse_w, segment) {
                    cuts.entry(face).or_default().push(pair);
                }
            }
        }
    }

    let new_group = mesh.next_free_group();
    let group_at = |face: usize, corners: [u32; 3], positions: &[Vec3]| {
        let center = corners.iter().map(|&v| positions[v as usize]).sum::<Vec3>() / 3.0;
        if !mesh.hidden()[face] && selected(center) { new_group } else { mesh.groups()[face] }
    };
    if cuts.is_empty() {
        let groups: Vec<_> = mesh
            .triangles
            .iter()
            .enumerate()
            .map(|(face, &corners)| group_at(face, corners, &mesh.positions))
            .collect();
        return Ok(groups.contains(&new_group).then_some(OutlineSplit::Groups(groups)));
    }

    let mut data = mesh.to_data();
    data.triangles.clear();
    data.groups.clear();
    data.hidden.clear();
    data.uv.clear();
    let shared = shared_vertices(&mut data, mesh, &cuts);
    let mut any_selected = false;
    let mut diagonals = mesh.quad_diagonals();
    let mut ngons = mesh.ngon_edges().clone();
    let mut groups_on_edge = HashMap::new();
    for (face, &triangle) in mesh.triangles.iter().enumerate() {
        let border = [0, 1, 2].map(|i| edge_key(triangle[i], triangle[(i + 1) % 3]));
        let hidden = mesh.hidden()[face];
        let segments = cuts.get(&face).map_or(&[][..], Vec::as_slice);
        let touched = !segments.is_empty() || border.iter().any(|edge| shared.contains_key(edge));
        let mut push = |corners: [u32; 3], weights: [DVec3; 3], data: &mut MeshData| {
            let group = group_at(face, corners, &data.positions);
            any_selected |= group == new_group;
            data.triangles.push(corners);
            data.groups.push(group);
            data.hidden.push(hidden);
            if let Some(uv) = mesh.uvs().get(face) {
                data.uv.push(weights.map(|w| uv[0] * w.x as f32 + uv[1] * w.y as f32 + uv[2] * w.z as f32));
            }
            group
        };
        if touched {
            split_face(&mut data, triangle, segments, &shared, |corners, weights, data| {
                push(corners, weights, data);
            })?;
            // A rebuilt face may no longer be paired with the triangle on
            // the other side of its old diagonal.
            for edge in border {
                diagonals.remove(&edge);
                ngons.remove(&edge);
            }
        } else {
            let group = push(triangle, [DVec3::X, DVec3::Y, DVec3::Z], &mut data);
            for edge in border {
                if (diagonals.contains(&edge) || ngons.contains(&edge))
                    && groups_on_edge.insert(edge, group).is_some_and(|other| other != group)
                {
                    diagonals.remove(&edge);
                    ngons.remove(&edge);
                }
            }
        }
    }
    if !any_selected {
        return Ok(None);
    }

    let mut remap = vec![u32::MAX; data.positions.len()];
    let out = Mesh::from_data(data);
    for (i, &old) in out.source_vertices().iter().enumerate() {
        remap[old as usize] = i as u32;
    }
    let remap_edges = |edges: HashSet<[u32; 2]>| {
        edges
            .into_iter()
            .filter_map(|[a, b]| {
                let (a, b) = (*remap.get(a as usize)?, *remap.get(b as usize)?);
                (a != u32::MAX && b != u32::MAX).then(|| edge_key(a, b))
            })
            .collect()
    };
    out.set_quad_diagonals(remap_edges(diagonals));
    out.set_ngon_edges(remap_edges(ngons));
    Ok(Some(OutlineSplit::Topology(Box::new(out))))
}

/// Restrict the segment to the three half planes of the triangle. All
/// inequalities are linear in segment parameter in screen space.
fn clip_segment(start: DVec3, end: DVec3, inverse_w: DVec3, segment: &Segment) -> Option<[DVec3; 2]> {
    let direction = end - start;
    let (mut lo, mut hi) = (segment.start, segment.end);
    for i in 0..3 {
        let (a, delta) = (start[i], direction[i]);
        if delta > 0.0 {
            lo = lo.max(-a / delta);
        } else if delta < 0.0 {
            hi = hi.min(-a / delta);
        } else if a < 0.0 {
            return None;
        }
    }
    if lo >= hi || !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let pair = [lo, hi].map(|t| {
        // Reuse an unclipped endpoint exactly so consecutive segments share it.
        let weights = match t {
            0.0 => start,
            1.0 => end,
            _ => start + direction * t,
        };
        let w = weights.max(DVec3::ZERO) * inverse_w;
        w / w.element_sum()
    });
    (pair[0].distance_squared(pair[1]) > WEIGHT_EPS * WEIGHT_EPS).then_some(pair)
}

type Edge = [u32; 2];
type EdgeVertices = BTreeMap<Edge, Vec<(u32, u32)>>;

fn add_vertex(data: &mut MeshData, triangle: [u32; 3], weights: DVec3) -> u32 {
    let [a, b, c] = triangle.map(|v| v as usize);
    let [x, y, z] = weights.as_vec3().to_array();
    let id = data.positions.len() as u32;
    data.positions.push(data.positions[a] * x + data.positions[b] * y + data.positions[c] * z);
    data.mask.push(data.mask[a] * x + data.mask[b] * y + data.mask[c] * z);
    if !data.color.is_empty() {
        data.color.push(data.color[a] * x + data.color[b] * y + data.color[c] * z);
    }
    id
}

fn edge_position(triangle: [u32; 3], weights: DVec3) -> Option<(Edge, u32)> {
    let opposite = (0..3).find(|&i| weights[i] <= WEIGHT_EPS)?;
    let (i, j) = ((opposite + 1) % 3, (opposite + 2) % 3);
    let edge = edge_key(triangle[i], triangle[j]);
    let hi = if edge[1] == triangle[j] { j } else { i };
    let t = weights[hi] / (weights[i] + weights[j]);
    Some((edge, (t * f64::from(EDGE_STEPS)).round() as u32))
}

fn shared_vertices(data: &mut MeshData, mesh: &Mesh, cuts: &BTreeMap<usize, Vec<[DVec3; 2]>>) -> EdgeVertices {
    let mut shared = EdgeVertices::new();
    for (&face, segments) in cuts {
        for &weights in segments.iter().flatten() {
            let Some((edge, t)) = edge_position(mesh.triangles[face], weights) else { continue };
            if t == 0 || t == EDGE_STEPS {
                continue;
            }
            let points = shared.entry(edge).or_default();
            if points.iter().any(|&(at, _)| at.abs_diff(t) <= 1) {
                continue;
            }
            let f = f64::from(t) / f64::from(EDGE_STEPS);
            let id = add_vertex(data, [edge[0], edge[1], edge[1]], DVec3::new(1.0 - f, f, 0.0));
            points.push((t, id));
        }
    }
    shared
}

fn split_face(
    data: &mut MeshData,
    triangle: [u32; 3],
    segments: &[[DVec3; 2]],
    shared: &EdgeVertices,
    mut push: impl FnMut([u32; 3], [DVec3; 3], &mut MeshData),
) -> Result<(), InsertionError> {
    let mut cdt = ConstrainedDelaunayTriangulation::<Point2<f64>>::new();
    let mut ids = HashMap::new();
    let point = |w: DVec3| Point2::new(w.y, w.z);
    let corners = [DVec3::X, DVec3::Y, DVec3::Z];
    let mut boundary = HashMap::new();
    for i in 0..3 {
        let handle = cdt.insert(point(corners[i]))?;
        ids.insert(handle, triangle[i]);
        boundary.insert(triangle[i], handle);
    }
    for i in 0..3 {
        let j = (i + 1) % 3;
        let edge = edge_key(triangle[i], triangle[j]);
        for &(t, id) in shared.get(&edge).into_iter().flatten() {
            let t = if triangle[i] == edge[0] { t } else { EDGE_STEPS - t };
            let f = f64::from(t) / f64::from(EDGE_STEPS);
            let handle = cdt.insert(point(corners[i] * (1.0 - f) + corners[j] * f))?;
            ids.insert(handle, id);
            boundary.insert(id, handle);
        }
    }

    for &[a, b] in segments {
        let mut handle = |weights| {
            if let Some((edge, t)) = edge_position(triangle, weights) {
                let id = match t {
                    0 => edge[0],
                    EDGE_STEPS => edge[1],
                    _ => shared[&edge].iter().find(|&&(at, _)| at.abs_diff(t) <= 1).unwrap().1,
                };
                return Ok(boundary[&id]);
            }
            cdt.insert(point(weights))
        };
        let a = handle(a)?;
        let b = handle(b)?;
        if a != b {
            cdt.add_constraint_and_split(a, b, |p| p);
        }
    }

    let bary = |p: Point2<f64>| DVec3::new(1.0 - p.x - p.y, p.x, p.y);
    for vertex in cdt.vertices() {
        ids.entry(vertex.fix()).or_insert_with(|| add_vertex(data, triangle, bary(vertex.position())));
    }
    for face in cdt.inner_faces() {
        let vertices = face.vertices();
        push(vertices.map(|v| ids[&v.fix()]), vertices.map(|v| bary(v.position())), data);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(lo: Vec2, hi: Vec2) -> [Vec2; 4] {
        [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)]
    }

    #[test]
    fn a_closed_cut_inside_a_triangle_adds_its_ring_and_interpolates_attributes() {
        let source = Mesh::from_data(MeshData {
            positions: vec![Vec3::ZERO, Vec3::X * 10.0, Vec3::Y * 10.0],
            triangles: vec![[0, 1, 2]],
            groups: vec![3],
            mask: vec![0.0, 1.0, 1.0],
            color: vec![Vec3::Z, Vec3::X + Vec3::Z, Vec3::Y + Vec3::Z],
            uv: vec![[Vec2::ZERO, Vec2::X, Vec2::Y]],
            ..Default::default()
        });
        let lo = Vec2::splat(1.0);
        let hi = Vec2::splat(2.0);
        let outline = rectangle(lo, hi);
        let Some(OutlineSplit::Topology(out)) = line_split(
            &source,
            &outline,
            false,
            1,
            |_, p| Some((p.truncate(), 1.0)),
            |p| p.truncate().cmpgt(lo).all() && p.truncate().cmplt(hi).all(),
        )
        .unwrap() else {
            panic!("expected a topology split")
        };
        assert_eq!(out.vertex_count(), 7);
        let mut border = HashMap::new();
        let mut twice_area = 0.0;
        for (i, &[a, b, c]) in out.triangles.iter().enumerate() {
            let [p, q, r] = [a, b, c].map(|v| out.positions[v as usize]);
            let area = (q - p).cross(r - p).z;
            assert!(area > 0.0);
            twice_area += area;
            for (v, uv) in [p, q, r].into_iter().zip(out.uvs()[i]) {
                assert!(uv.distance(v.truncate() / 10.0) < 1e-6);
            }
            for (u, v) in [(a, b), (b, c), (c, a)] {
                border.entry(edge_key(u, v)).or_insert_with(HashSet::new).insert(out.groups()[i]);
            }
        }
        assert!((twice_area - 100.0).abs() < 1e-5);
        assert_eq!(border.values().filter(|groups| groups.len() > 1).count(), 4);
        for (i, p) in out.positions.iter().enumerate() {
            assert!((out.mask[i] - (p.x + p.y) / 10.0).abs() < 1e-6);
            assert!(out.color[i].distance(Vec3::new(p.x / 10.0, p.y / 10.0, 1.0)) < 1e-6);
        }
    }

    #[test]
    fn a_perspective_cut_reprojects_to_the_drawn_outline() {
        let source = Mesh::new(vec![Vec3::Z, Vec3::new(8.0, 0.0, 2.0), Vec3::new(0.0, 12.0, 3.0)], vec![[0, 1, 2]]);
        let lo = Vec2::splat(0.6);
        let hi = Vec2::splat(1.3);
        let outline = rectangle(lo, hi);
        let Some(OutlineSplit::Topology(out)) = line_split(
            &source,
            &outline,
            false,
            1,
            |_, p| Some((p.truncate() / p.z, p.z)),
            |p| {
                let q = p.truncate() / p.z;
                q.cmpgt(lo).all() && q.cmplt(hi).all()
            },
        )
        .unwrap() else {
            panic!("expected a topology split")
        };
        for corner in outline {
            assert!(out.positions.iter().any(|p| (p.truncate() / p.z).distance(corner) < 1e-6));
        }
    }

    #[test]
    fn a_cut_shares_boundary_vertices_with_a_hidden_neighbor() {
        let source = Mesh::from_data(MeshData {
            positions: vec![Vec3::ZERO, Vec3::X * 4.0, (Vec3::X + Vec3::Y) * 4.0, Vec3::Y * 4.0],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            groups: vec![3, 8],
            hidden: vec![false, true],
            ..Default::default()
        });
        let lo = Vec2::new(1.0, 0.5);
        let hi = Vec2::new(3.0, 2.5);
        let Some(OutlineSplit::Topology(out)) = line_split(
            &source,
            &rectangle(lo, hi),
            false,
            1,
            |_, p| Some((p.truncate(), 1.0)),
            |p| p.truncate().cmpgt(lo).all() && p.truncate().cmplt(hi).all(),
        )
        .unwrap() else {
            panic!("expected a topology split")
        };
        assert!(out.hidden().iter().filter(|&&hidden| hidden).count() > 1);
        assert!(out.groups().iter().zip(out.hidden()).all(|(&group, &hidden)| (group == 8) == hidden));
        let mut edges = HashMap::new();
        for &[a, b, c] in &out.triangles {
            for (u, v) in [(a, b), (b, c), (c, a)] {
                if [u, v].iter().all(|&i| (out.positions[i as usize].x - out.positions[i as usize].y).abs() < 1e-6) {
                    *edges.entry(edge_key(u, v)).or_insert(0) += 1;
                }
            }
        }
        assert_eq!(edges.len(), 3);
        assert!(edges.values().all(|&count| count == 2));
    }

    #[test]
    fn enclosing_a_whole_face_only_changes_its_group() {
        let source = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        let outline = rectangle(Vec2::splat(-1.0), Vec2::splat(2.0));
        let split = line_split(&source, &outline, false, 1, |_, p| Some((p.truncate(), 1.0)), |_| true).unwrap();
        assert!(matches!(split, Some(OutlineSplit::Groups(groups)) if groups == [source.next_free_group()]));
    }
}
