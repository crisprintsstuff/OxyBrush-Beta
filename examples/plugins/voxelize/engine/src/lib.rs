//! Conservative voxelization and extraction of a block-shaped mesh.

#![cfg(any(test, target_arch = "wasm32"))]

use glam::{DVec3, UVec3, Vec3};
use std::collections::VecDeque;

#[cfg(target_arch = "wasm32")]
mod guest;

const CONTACT_EPSILON: f64 = 1e-9;
const EMPTY: u8 = 0;
const SURFACE: u8 = 1;
const OUTSIDE: u8 = 2;
const MAX_VISITS: usize = 750_000;
const MAX_TRIANGLES: usize = 400_000;
const FACE_AXES: [UVec3; 3] = [UVec3::X, UVec3::Y, UVec3::Z];

struct Grid {
    origin: DVec3,
    step: f64,
    size: UVec3,
    cells: Vec<u8>,
}

impl Grid {
    fn new(low: DVec3, high: DVec3, resolution: u32) -> Result<Self, &'static str> {
        let span = high - low;
        let step = span.max_element() / f64::from(resolution);
        if step <= 0.0 {
            return Err("The visible surface has no extent");
        }
        let origin = low - DVec3::splat(2.0 * step);
        let size = (span / step).ceil().as_uvec3().min(UVec3::splat(resolution)) + UVec3::splat(4);
        let end = origin + size.as_dvec3() * step;
        // The host stores vertices as f32. Reject steps that collapse neighboring corners.
        if !end.as_vec3().is_finite()
            || !origin.as_vec3().is_finite()
            || origin.as_vec3().cmpeq((origin + DVec3::splat(step)).as_vec3()).any()
            || end.as_vec3().cmpeq((end - DVec3::splat(step)).as_vec3()).any()
        {
            return Err("The voxel size is too small to represent at this piece's coordinates");
        }
        Ok(Self { origin, step, size, cells: vec![EMPTY; volume(size)] })
    }

    fn rasterize(&mut self, triangle: &Triangle, visits: &mut usize) -> Result<(), &'static str> {
        let low = (triangle.low - DVec3::splat(CONTACT_EPSILON)).floor().as_uvec3();
        let high = (triangle.high + DVec3::splat(CONTACT_EPSILON)).floor().as_uvec3().min(self.size - UVec3::ONE);
        // Fine source triangles usually touch only a few cells. Walk those
        // directly instead of descending the octree from its root each time.
        if volume(high - low + UVec3::ONE) <= 64 {
            for z in low.z..=high.z {
                for y in low.y..=high.y {
                    for x in low.x..=high.x {
                        self.mark(triangle, UVec3::new(x, y, z), 1, visits)?;
                    }
                }
            }
            Ok(())
        } else {
            self.mark(triangle, UVec3::ZERO, self.size.max_element().next_power_of_two(), visits)
        }
    }

    fn mark(&mut self, triangle: &Triangle, cell: UVec3, width: u32, visits: &mut usize) -> Result<(), &'static str> {
        if !cell.cmplt(self.size).all() {
            return Ok(());
        }
        *visits += 1;
        if *visits > MAX_VISITS {
            return Err("Voxelization needs more work than this preview allows. Try fewer cells or a simpler piece.");
        }
        if !triangle.overlaps(cell, width) {
            return Ok(());
        }
        if width == 1 {
            self.cells[index(cell, self.size)] = SURFACE;
        } else {
            let half = width / 2;
            for z in [0, half] {
                for y in [0, half] {
                    for x in [0, half] {
                        self.mark(triangle, cell + UVec3::new(x, y, z), half, visits)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn solidify(&mut self, progress: &mut impl FnMut(f32) -> bool) -> bool {
        // Two padding cells keep the whole boundary free of conservative surface hits.
        let mut queue = VecDeque::from([UVec3::ZERO]);
        self.cells[0] = OUTSIDE;
        let mut visited: usize = 0;
        while let Some(cell) = queue.pop_front() {
            if visited.is_multiple_of(2048) && !progress(0.55 + 0.25 * visited as f32 / self.cells.len() as f32) {
                return false;
            }
            visited += 1;
            for axis in FACE_AXES {
                for (in_grid, neighbor) in neighboring(cell, axis, self.size) {
                    if in_grid {
                        let i = index(neighbor, self.size);
                        if self.cells[i] == EMPTY {
                            self.cells[i] = OUTSIDE;
                            queue.push_back(neighbor);
                        }
                    }
                }
            }
        }
        true
    }

    fn mesh(&self, fill: bool, progress: &mut impl FnMut(f32) -> bool) -> Result<Option<Output>, &'static str> {
        let occupied = |cell| {
            let value = self.cells[index(cell, self.size)];
            value == SURFACE || (fill && value == EMPTY)
        };
        let corners = self.size + UVec3::ONE;
        let mut corner_vertices = vec![u32::MAX; volume(corners)];
        let mut output = Output::default();
        for z in 0..self.size.z {
            if !progress(0.80 + 0.19 * z as f32 / self.size.z as f32) {
                return Ok(None);
            }
            for y in 0..self.size.y {
                for x in 0..self.size.x {
                    let cell = UVec3::new(x, y, z);
                    if !occupied(cell) {
                        continue;
                    }
                    for (axis_index, axis) in FACE_AXES.into_iter().enumerate() {
                        let u = FACE_AXES[(axis_index + 1) % 3];
                        let v = FACE_AXES[(axis_index + 2) % 3];
                        for (side, (in_grid, neighbor)) in neighboring(cell, axis, self.size).into_iter().enumerate() {
                            if in_grid && occupied(neighbor) {
                                continue;
                            }
                            if output.triangles.len() >= MAX_TRIANGLES {
                                return Err("The voxel mesh has too many faces for a preview. Try fewer cells.");
                            }
                            let origin = cell + axis * side as u32;
                            let mut face = [origin, origin + u, origin + u + v, origin + v];
                            if side == 0 {
                                face.swap(1, 3);
                            }
                            let [a, b, c, d] = face.map(|corner| {
                                let vertex = &mut corner_vertices[index(corner, corners)];
                                if *vertex == u32::MAX {
                                    *vertex = output.positions.len() as u32;
                                    output.positions.push((self.origin + corner.as_dvec3() * self.step).as_vec3());
                                }
                                *vertex
                            });
                            output.triangles.extend([[a, b, c], [a, c, d]]);
                        }
                    }
                }
            }
        }
        Ok(Some(output))
    }
}

fn volume(size: UVec3) -> usize {
    (size.x * size.y * size.z) as usize
}

fn index(cell: UVec3, size: UVec3) -> usize {
    ((cell.z * size.y + cell.y) * size.x + cell.x) as usize
}

fn neighboring(cell: UVec3, axis: UVec3, size: UVec3) -> [(bool, UVec3); 2] {
    let above = cell + axis;
    [(cell.cmpge(axis).all(), cell.saturating_sub(axis)), (above.cmplt(size).all(), above)]
}

struct Triangle {
    low: DVec3,
    high: DVec3,
    projections: [(DVec3, f64, f64); 10],
}

impl Triangle {
    fn new(points: [DVec3; 3]) -> Option<Self> {
        let [a, b, c] = points;
        let edges = [b - a, c - b, a - c];
        let normal = edges[0].cross(edges[1]);
        if normal == DVec3::ZERO {
            return None;
        }
        // Box axes are the AABB test. The other separating axes are the face
        // normal and the cross products of each triangle edge with each box axis.
        // Tomas Akenine-Möller, Fast 3D Triangle-Box Overlap Testing, 2001.
        let projections = std::array::from_fn(|i| {
            let axis = if i == 0 { normal } else { edges[(i - 1) / 3].cross(DVec3::AXES[(i - 1) % 3]) };
            let [p, q, r] = points.map(|point| axis.dot(point));
            (axis, p.min(q).min(r), p.max(q).max(r))
        });
        Some(Self { low: a.min(b).min(c), high: a.max(b).max(c), projections })
    }

    fn overlaps(&self, cell: UVec3, width: u32) -> bool {
        let low = cell.as_dvec3();
        let high = low + DVec3::splat(f64::from(width));
        if !self.low.cmple(high + DVec3::splat(CONTACT_EPSILON)).all()
            || !self.high.cmpge(low - DVec3::splat(CONTACT_EPSILON)).all()
        {
            return false;
        }
        let half = f64::from(width) * 0.5;
        let center = low + DVec3::splat(half);
        self.projections.iter().all(|&(axis, lo, hi)| {
            let d = axis.dot(center);
            let radius = axis.abs().element_sum() * (half + CONTACT_EPSILON);
            lo <= d + radius && hi >= d - radius
        })
    }
}

#[derive(Default)]
struct Output {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

fn voxelize(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    resolution: u32,
    fill: bool,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<Option<Output>, &'static str> {
    let mut low = DVec3::splat(f64::INFINITY);
    let mut high = DVec3::splat(f64::NEG_INFINITY);
    for (i, triangle) in triangles.iter().enumerate() {
        if i.is_multiple_of(4096) && !progress(0.05) {
            return Ok(None);
        }
        for &vertex in triangle {
            let Some(point) = positions.get(vertex as usize).filter(|point| point.is_finite()) else {
                return Err("The piece has invalid geometry");
            };
            low = low.min(point.as_dvec3());
            high = high.max(point.as_dvec3());
        }
    }
    if triangles.is_empty() {
        return Err("Select a piece with visible faces");
    }
    let mut grid = Grid::new(low, high, resolution)?;
    let mut visits = 0;
    for (i, indices) in triangles.iter().enumerate() {
        if i.is_multiple_of(256) && !progress(0.05 + 0.5 * i as f32 / triangles.len() as f32) {
            return Ok(None);
        }
        let points = indices.map(|vertex| (positions[vertex as usize].as_dvec3() - grid.origin) / grid.step);
        if let Some(triangle) = Triangle::new(points) {
            grid.rasterize(&triangle, &mut visits)?;
        }
    }
    if !grid.cells.contains(&SURFACE) {
        return Err("The piece has no usable surface");
    }
    if fill && !grid.solidify(&mut progress) {
        return Ok(None);
    }
    grid.mesh(fill, &mut progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const BOX_FACES: [[u32; 3]; 12] = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
    ];

    fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
        let [a, b, c] = min.to_array();
        let [x, y, z] = max.to_array();
        [[a, b, c], [x, b, c], [x, y, c], [a, y, c], [a, b, z], [x, b, z], [x, y, z], [a, y, z]].map(Vec3::from_array)
    }

    #[test]
    fn closed_box_voxelizes_into_a_welded_outward_mesh() {
        let points = corners(Vec3::new(11.3, -9.2, 0.33), Vec3::new(12.3, -8.2, 1.33));
        let shell = voxelize(&points, &BOX_FACES, 16, false, |_| true).unwrap().unwrap();
        let solid = voxelize(&points, &BOX_FACES, 16, true, |_| true).unwrap().unwrap();
        assert!(shell.triangles.len() > solid.triangles.len());
        let mut edges = HashMap::new();
        for [a, b, c] in solid.triangles {
            let [pa, pb, pc] = [a, b, c].map(|i| solid.positions[i as usize]);
            let normal = (pb - pa).cross(pc - pa);
            assert!(normal.dot(pa - points[0].midpoint(points[6])) > 0.0);
            for [i, j] in [[a, b], [b, c], [c, a]] {
                *edges.entry([i.min(j), i.max(j)]).or_insert(0) += 1;
            }
        }
        assert!(edges.len() > 100 && edges.values().all(|&count| count == 2));
    }

    #[test]
    fn an_open_plane_does_not_fill_the_rest_of_the_grid() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let shell = voxelize(&points, &[[0, 1, 2]], 32, false, |_| true).unwrap().unwrap();
        let solid = voxelize(&points, &[[0, 1, 2]], 32, true, |_| true).unwrap().unwrap();
        assert_eq!(shell.positions, solid.positions);
        assert_eq!(shell.triangles, solid.triangles);
    }

    #[test]
    fn a_slanted_triangle_marks_only_cells_that_it_contacts() {
        let triangle =
            Triangle::new([DVec3::new(0.2, 0.2, 0.2), DVec3::new(4.2, 0.2, 4.2), DVec3::new(0.2, 4.2, 4.2)]).unwrap();
        assert!(triangle.overlaps(UVec3::new(1, 1, 2), 1));
        assert!(!triangle.overlaps(UVec3::new(1, 1, 4), 1));
        assert!(!triangle.overlaps(UVec3::new(3, 3, 4), 1));
    }

    #[test]
    fn cancellation_and_invalid_input_leave_no_mesh() {
        let points = corners(Vec3::ZERO, Vec3::ONE);
        for cutoff in [0.05, 0.55, 0.8] {
            assert!(voxelize(&points, &BOX_FACES, 16, true, |value| value < cutoff).unwrap().is_none());
        }
        assert!(voxelize(&points, &[[0, 1, 20]], 16, false, |_| true).is_err());
        assert!(voxelize(&points, &[[0, 0, 0]], 16, false, |_| true).is_err());
    }
}
