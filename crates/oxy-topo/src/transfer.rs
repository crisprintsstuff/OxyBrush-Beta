//! Carry vertex color, mask and face groups over to a mesh rebuilt from
//! others (a voxel remesh, a merge, a boolean): each new vertex takes the
//! values at the closest point of the original surface, and each new
//! triangle the face group of the original triangle closest to its middle.

use glam::{IVec3, Vec3};
use oxy_mesh::{Aabb, Mesh, morph::SurfacePoint};
use oxy_vdb::mesh_to_volume::closest_point_and_barycentric;
use rayon::prelude::*;
use std::collections::HashMap;

/// Bind every point to a nearby source triangle. A triangle BVH keeps the
/// query bounded even on dense or highly unevenly tessellated surfaces.
pub fn surface_correspondence(
    points: &[Vec3],
    source: &[Vec3],
    triangles: &[[u32; 3]],
    reach: f32,
) -> Option<Vec<SurfacePoint>> {
    if !reach.is_finite() || reach <= 0.0 {
        return None;
    }
    let lookup = SurfaceLookup::new(source, triangles)?;
    points.par_iter().map(|&point| lookup.closest(point, reach)).collect()
}

pub(crate) struct SurfaceLookup<'a> {
    source: &'a [Vec3],
    faces: Vec<Face>,
    tree: TriangleNode,
}

impl<'a> SurfaceLookup<'a> {
    pub(crate) fn new(source: &'a [Vec3], triangles: &[[u32; 3]]) -> Option<Self> {
        let mut faces: Vec<_> = triangles
            .iter()
            .filter_map(|&vertices| {
                let [Some(&a), Some(&b), Some(&c)] = vertices.map(|i| source.get(i as usize)) else {
                    return None;
                };
                ((b - a).cross(c - a).length_squared() > 0.0)
                    .then_some(Face { vertices, bounds: Aabb::from_points([a, b, c]) })
            })
            .collect();
        if faces.is_empty() {
            return None;
        }
        let tree = TriangleNode::build(&mut faces, 0);
        Some(Self { source, faces, tree })
    }

    pub(crate) fn closest(&self, point: Vec3, reach: f32) -> Option<SurfacePoint> {
        let mut best = (reach * reach, None);
        self.tree.closest(point, self.source, &self.faces, &mut best);
        best.1
    }

    /// Visit faces whose bounds reach the query, stopping at the first match.
    /// The caller tests the exact distance to the feature it is looking for.
    pub(crate) fn any_face_near(&self, point: Vec3, reach_sq: f32, mut matches: impl FnMut([u32; 3]) -> bool) -> bool {
        self.tree.any_face_near(point, reach_sq, &self.faces, &mut matches)
    }
}

struct Face {
    vertices: [u32; 3],
    bounds: Aabb,
}

struct TriangleNode {
    bounds: Aabb,
    contents: TriangleContents,
}

enum TriangleContents {
    Leaf(std::ops::Range<usize>),
    Branch(Box<[TriangleNode; 2]>),
}

impl TriangleNode {
    fn any_face_near(
        &self,
        point: Vec3,
        reach_sq: f32,
        faces: &[Face],
        matches: &mut impl FnMut([u32; 3]) -> bool,
    ) -> bool {
        if self.bounds.distance_sq(point) > reach_sq {
            return false;
        }
        match &self.contents {
            TriangleContents::Leaf(range) => faces[range.clone()]
                .iter()
                .any(|face| face.bounds.distance_sq(point) <= reach_sq && matches(face.vertices)),
            TriangleContents::Branch(children) => {
                children.iter().any(|child| child.any_face_near(point, reach_sq, faces, matches))
            }
        }
    }

    fn build(faces: &mut [Face], start: usize) -> Self {
        let bounds = faces.iter().fold(Aabb::EMPTY, |bounds, face| bounds.union(&face.bounds));
        let contents = if faces.len() <= 8 {
            TriangleContents::Leaf(start..start + faces.len())
        } else {
            let axis = bounds.extent().max_position();
            let middle = faces.len() / 2;
            faces.select_nth_unstable_by(middle, |a, b| a.bounds.center()[axis].total_cmp(&b.bounds.center()[axis]));
            let (left, right) = faces.split_at_mut(middle);
            TriangleContents::Branch(Box::new([Self::build(left, start), Self::build(right, start + middle)]))
        };
        Self { bounds, contents }
    }

    fn closest(&self, point: Vec3, source: &[Vec3], faces: &[Face], best: &mut (f32, Option<SurfacePoint>)) {
        if self.bounds.distance_sq(point) > best.0 {
            return;
        }
        match &self.contents {
            TriangleContents::Leaf(range) => {
                for face in &faces[range.clone()] {
                    let [a, b, c] = face.vertices.map(|v| source[v as usize]);
                    let (closest, bary) = closest_point_and_barycentric(point, a, b, c);
                    let distance = closest.distance_squared(point);
                    if distance <= best.0 {
                        let bary = bary.clamp(Vec3::ZERO, Vec3::ONE);
                        let sample = SurfacePoint { vertices: face.vertices, bary: bary / bary.element_sum() };
                        if sample.is_valid(source.len()) {
                            *best = (distance, Some(sample));
                        }
                    }
                }
            }
            TriangleContents::Branch(children) => {
                let [left, right] = children.as_ref();
                let order = usize::from(left.bounds.distance_sq(point) > right.bounds.distance_sq(point));
                children[order].closest(point, source, faces, best);
                children[1 - order].closest(point, source, faces, best);
            }
        }
    }
}

/// Whether `m` has anything worth carrying over.
fn has_attributes(m: &Mesh) -> (bool, bool, bool) {
    let painted = m.is_painted();
    let masked = m.mask.iter().any(|&x| x > 0.0);
    let grouped = m.groups().first().is_some_and(|&g0| m.groups().iter().any(|&g| g != g0));
    (painted, masked, grouped)
}

/// A uniform grid of the source vertices: a query finds the nearest source
/// vertex, then the closest point on the triangles around it. (Searching
/// triangles directly cost ~200 closest-point tests per query on a dense
/// sculpt; this is a handful of point distances plus ~6 triangles.)
struct Grid<'a> {
    sources: &'a [&'a Mesh],
    cell: f32,
    cells: HashMap<IVec3, Vec<(u32, u32)>>,
}

impl<'a> Grid<'a> {
    fn new(sources: &'a [&'a Mesh]) -> Self {
        // Cells about two average edge lengths across: a few vertices each.
        let (mut sum, mut n) = (0.0f64, 0usize);
        for m in sources {
            for t in m.triangles.iter().step_by(7) {
                sum += m.positions[t[0] as usize].distance(m.positions[t[1] as usize]) as f64;
                n += 1;
            }
        }
        let cell = ((sum / n.max(1) as f64) as f32 * 2.0).max(1e-5);
        let mut cells: HashMap<IVec3, Vec<(u32, u32)>> = HashMap::new();
        for (mi, m) in sources.iter().enumerate() {
            for (v, p) in m.positions.iter().enumerate() {
                if !m.vertex_triangles(v as u32).is_empty() {
                    cells.entry((*p / cell).floor().as_ivec3()).or_default().push((mi as u32, v as u32));
                }
            }
        }
        Grid { sources, cell, cells }
    }

    /// The source vertex nearest `p`.
    fn nearest_vertex(&self, p: Vec3) -> Option<(usize, u32)> {
        let c = (p / self.cell).floor().as_ivec3();
        let mut best: Option<(f32, usize, u32)> = None;
        for r in 0..64i32 {
            // Rings closer than `r` are done; stop once the best is nearer
            // than anything in ring `r` could be.
            if let Some((d, ..)) = best {
                let lo = (c - IVec3::splat(r - 1)).as_vec3() * self.cell;
                let hi = (c + IVec3::splat(r)).as_vec3() * self.cell;
                let to_edge = (p - lo).min(hi - p).min_element();
                if d <= to_edge {
                    break;
                }
            }
            for z in -r..=r {
                for y in -r..=r {
                    for x in -r..=r {
                        if x.abs() != r && y.abs() != r && z.abs() != r {
                            continue;
                        }
                        let Some(list) = self.cells.get(&(c + IVec3::new(x, y, z))) else { continue };
                        for &(mi, v) in list {
                            let d = self.sources[mi as usize].positions[v as usize].distance(p);
                            if best.is_none_or(|(bd, ..)| d < bd) {
                                best = Some((d, mi as usize, v));
                            }
                        }
                    }
                }
            }
        }
        best.map(|(_, m, v)| (m, v))
    }

    /// The closest source triangle to `p` among those around the nearest
    /// source vertex: (mesh, triangle, barycentric).
    fn closest(&self, p: Vec3) -> Option<(usize, usize, Vec3)> {
        let (mi, v) = self.nearest_vertex(p)?;
        let m = self.sources[mi];
        m.vertex_triangles(v)
            .iter()
            .map(|t| {
                let [a, b, c] = m.triangles[t as usize].map(|i| m.positions[i as usize]);
                let (q, bary) = closest_point_and_barycentric(p, a, b, c);
                (q.distance_squared(p), t as usize, bary)
            })
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(_, t, bary)| (mi, t, bary))
    }
}

/// Closest points on a set of surfaces, for projecting one mesh onto another.
pub struct SurfaceProjector<'a> {
    grid: Grid<'a>,
}

fn sample(values: &[Vec3], [a, b, c]: [u32; 3], weights: Vec3) -> Vec3 {
    values[a as usize] * weights.x + values[b as usize] * weights.y + values[c as usize] * weights.z
}

impl<'a> SurfaceProjector<'a> {
    pub fn new(sources: &'a [&'a Mesh]) -> Self {
        SurfaceProjector { grid: Grid::new(sources) }
    }

    /// The closest point of the surfaces to `p` (among the triangles around
    /// the nearest surface vertex).
    pub fn closest_point(&self, p: Vec3) -> Option<Vec3> {
        let (mi, ti, bary) = self.grid.closest(p)?;
        let m = self.grid.sources[mi];
        Some(sample(&m.positions, m.triangles[ti], bary))
    }

    /// Move every vertex of `mesh` onto the surfaces.
    pub fn project(&self, mesh: &mut Mesh) {
        let moved: Vec<Vec3> = mesh.positions.par_iter().map(|&p| self.closest_point(p).unwrap_or(p)).collect();
        mesh.positions = moved;
        mesh.refresh_all();
    }

    /// Project with the destination mask, optionally sampling paint at the
    /// same source point. Returns whether positions and color changed.
    pub fn project_detail(&self, mesh: &mut Mesh, transfer_color: bool) -> (bool, bool) {
        let painted: Vec<bool> = self.grid.sources.iter().map(|m| transfer_color && m.is_painted()).collect();
        let (moved, recolored) = mesh
            .positions
            .par_iter_mut()
            .zip(&mut mesh.color)
            .zip(&mesh.mask)
            .map(|((position, color), &mask)| {
                let weight = (1.0 - mask).clamp(0.0, 1.0);
                if weight == 0.0 {
                    return (false, false);
                }
                let Some((mi, ti, bary)) = self.grid.closest(*position) else {
                    return (false, false);
                };
                let source = self.grid.sources[mi];
                let triangle = source.triangles[ti];
                let next = position.lerp(sample(&source.positions, triangle, bary), weight);
                let moved = next != *position;
                *position = next;
                let recolored = if painted[mi] {
                    let next = color.lerp(sample(&source.color, triangle, bary), weight);
                    let changed = next != *color;
                    *color = next;
                    changed
                } else {
                    false
                };
                (moved, recolored)
            })
            .reduce(|| (false, false), |a, b| (a.0 || b.0, a.1 || b.1));
        if moved {
            mesh.refresh_all();
        } else if recolored {
            mesh.mark_all_dirty();
        }
        (moved, recolored)
    }
}

/// Give `target` the vertex color, mask and face groups of `sources`
/// (where any of them have some). Face groups of different sources are
/// kept apart, so merged pieces stay separate groups. Does nothing for a
/// single source with none of these.
pub fn transfer_attributes(sources: &[&Mesh], target: &mut Mesh) {
    let flags = sources
        .iter()
        .map(|m| has_attributes(m))
        .fold((false, false, false), |a, b| (a.0 || b.0, a.1 || b.1, a.2 || b.2));
    let (painted, masked, grouped) = flags;
    // Several sources (a merge) always keep their face groups apart, so each
    // original piece can still be picked out.
    let grouped = grouped || sources.iter().filter(|m| m.triangle_count() > 0).count() > 1;
    if !(painted || masked || grouped) || target.triangle_count() == 0 {
        return;
    }
    let sources: Vec<&Mesh> = sources.iter().copied().filter(|m| m.triangle_count() > 0).collect();
    let grid = Grid::new(&sources);
    // Face group ids of each source start after the previous source's.
    let mut offsets = Vec::with_capacity(sources.len());
    let mut next = 0u32;
    for m in &sources {
        offsets.push(next);
        next += m.groups().iter().copied().max().map_or(1, |g| g + 1);
    }

    if painted || masked {
        let values: Vec<Option<(Vec3, f32)>> = target
            .positions
            .par_iter()
            .map(|&p| {
                let (mi, ti, bary) = grid.closest(p)?;
                let m = sources[mi];
                let t = m.triangles[ti].map(|i| i as usize);
                let color = sample(&m.color, m.triangles[ti], bary);
                let mask = t.iter().zip(bary.to_array()).map(|(&v, w)| m.mask[v] * w).sum::<f32>();
                Some((color, mask))
            })
            .collect();
        for (v, val) in values.into_iter().enumerate() {
            if let Some((c, k)) = val {
                if painted {
                    target.color[v] = c;
                }
                if masked {
                    target.mask[v] = k.clamp(0.0, 1.0);
                }
            }
        }
        target.mark_all_dirty();
    }
    if grouped {
        let groups: Vec<u32> = target
            .triangles
            .par_iter()
            .map(|t| {
                let c = t.iter().map(|&i| target.positions[i as usize]).sum::<Vec3>() / 3.0;
                grid.closest(c).map_or(0, |(mi, ti, _)| sources[mi].groups()[ti] + offsets[mi])
            })
            .collect();
        target.set_groups(groups);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_binding_finds_the_face_and_rejects_unaligned_points() {
        let mesh = oxy_mesh::primitives::cube(4, 1.0);
        let points = [Vec3::new(0.08, 0.17, 0.6), Vec3::new(-0.6, 0.31, 0.08)];
        let found = surface_correspondence(&points, &mesh.positions, &mesh.triangles, 0.2).unwrap();
        assert!(found[0].sample(&mesh.positions).distance(Vec3::new(0.08, 0.17, 0.5)) < 1e-6);
        assert!(found[1].sample(&mesh.positions).distance(Vec3::new(-0.5, 0.31, 0.08)) < 1e-6);
        let far = [Vec3::splat(2.0)];
        assert!(surface_correspondence(&far, &mesh.positions, &mesh.triangles, 0.2).is_none());
    }
    use oxy_mesh::primitives;

    #[test]
    fn project_detail_blends_paint_at_the_sample_and_holds_masked_vertices() {
        let mut source = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        source.color.copy_from_slice(&[Vec3::X, Vec3::Y, Vec3::Z]);
        let plain = Mesh::new(source.positions.iter().map(|p| p + Vec3::X * 10.0).collect(), vec![[0, 1, 2]]);
        let mut target = Mesh::new(
            vec![
                Vec3::new(0.25, 0.25, 1.0),
                Vec3::new(0.50, 0.25, 1.0),
                Vec3::new(0.25, 0.50, 1.0),
                Vec3::new(10.25, 0.25, 1.0),
            ],
            vec![[0, 1, 2], [1, 3, 2]],
        );
        target.mask.copy_from_slice(&[0.0, 0.5, 1.0, 0.0]);
        target.color.fill(Vec3::splat(0.5));
        let before = target.positions.clone();
        let sources = [&source, &plain];
        let projector = SurfaceProjector::new(&sources);
        assert_eq!(projector.project_detail(&mut target, true), (true, true));
        assert_eq!(target.positions[0], before[0] - Vec3::Z);
        assert_eq!(target.positions[1], before[1] - Vec3::Z * 0.5);
        assert_eq!(target.positions[2], before[2]);
        assert_eq!(target.positions[3], before[3] - Vec3::Z);
        assert_eq!(target.color[0], Vec3::new(0.5, 0.25, 0.25));
        assert_eq!(target.color[1], Vec3::new(0.375, 0.5, 0.375));
        assert_eq!(target.color[2..], [Vec3::splat(0.5); 2]);
    }

    #[test]
    fn color_mask_and_groups_carry_over_to_a_remesh() {
        let mut s = primitives::icosphere(4, 1.0);
        // Top half red and masked, in face group 1.
        for v in 0..s.vertex_count() {
            if s.positions[v].y > 0.0 {
                s.color[v] = Vec3::new(1.0, 0.0, 0.0);
                s.mask[v] = 1.0;
            }
        }
        let g = s.triangles.iter().map(|t| u32::from(s.positions[t[0] as usize].y > 0.0)).collect();
        s.set_groups(g);
        let mut r = crate::voxel_remesh(&[&s], crate::RemeshOptions { resolution: 48, ..Default::default() }).unwrap();
        // voxel_remesh already carries them; strip and do it again here.
        r.color.iter_mut().for_each(|c| *c = Vec3::ONE);
        r.mask.iter_mut().for_each(|m| *m = 0.0);
        transfer_attributes(&[&s], &mut r);
        let (mut right, mut total) = (0, 0);
        for v in 0..r.vertex_count() {
            let y = r.positions[v].y;
            if y.abs() < 0.15 {
                continue; // the boundary band blends
            }
            total += 1;
            let top = y > 0.0;
            let red = r.color[v].y < 0.5;
            let masked = r.mask[v] > 0.5;
            if red == top && masked == top {
                right += 1;
            }
        }
        assert_eq!(right, total, "colors and mask follow the surface");
        for (ti, t) in r.triangles.iter().enumerate() {
            let y = t.iter().map(|&i| r.positions[i as usize].y).sum::<f32>() / 3.0;
            if y.abs() > 0.15 {
                assert_eq!(r.groups()[ti], u32::from(y > 0.0), "group at y {y}");
            }
        }
    }

    #[test]
    fn merged_pieces_keep_their_groups_apart_and_plain_meshes_are_untouched() {
        let a = primitives::icosphere(3, 0.5);
        let mut b = primitives::icosphere(3, 0.5);
        b.positions.iter_mut().for_each(|p| p.x += 2.0);
        let b = Mesh::new(b.positions.clone(), b.triangles.clone());
        let mut r =
            crate::voxel_remesh(&[&a, &b], crate::RemeshOptions { resolution: 64, ..Default::default() }).unwrap();
        let mut seen = std::collections::HashSet::new();
        for (ti, t) in r.triangles.iter().enumerate() {
            let x = t.iter().map(|&i| r.positions[i as usize].x).sum::<f32>() / 3.0;
            assert_eq!(r.groups()[ti], u32::from(x > 1.0));
            seen.insert(r.groups()[ti]);
        }
        assert_eq!(seen.len(), 2);
        // A single plain mesh: nothing to carry, nothing changes.
        let before = r.groups().to_vec();
        transfer_attributes(&[&r.clone()], &mut r);
        assert_eq!(r.groups(), &before[..]);
        assert!(!r.is_painted());
    }
}
