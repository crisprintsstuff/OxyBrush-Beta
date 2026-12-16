//! Shared quad grids on the six planar faces of a rectangular solid.

use super::{AutoRetopoOptions, Extracted, closed_euler, mesh_from_polygons};
use glam::{Mat3, Vec3};
use oxy_mesh::{Aabb, Mesh};
use std::collections::HashMap;

pub(super) fn extract(source: &Mesh, options: &AutoRetopoOptions) -> Option<Mesh> {
    if !options.pure_quad
        || options.adaptivity > 0.0
        || options.mask_density
        || options.anisotropy > 0.0
        || !options.orientation_constraints.is_empty()
        || !options.singularity_attractors.is_empty()
        || options.sharp_angle_deg >= 90.0
        || options.target_faces > 100_000
    {
        return None;
    }
    let origin = source.bounds().center();
    let normal = |tri: [u32; 3]| {
        let [a, b, c] = tri.map(|v| source.positions[v as usize]);
        (b - a).cross(c - a).try_normalize()
    };
    let mut normals = source.triangles.iter().filter_map(|&tri| normal(tri));
    let x = normals.next()?;
    let y = normals.find(|y| y.dot(x).abs() < 1.0 - 1e-5)?;
    if y.dot(x).abs() >= 1e-4 {
        return None;
    }
    let z = x.cross(y).normalize();
    let frame = Mat3::from_cols(x, z.cross(x), z);
    let to_local = frame.transpose();
    let stride = source.triangle_count().div_ceil(64);
    if source
        .triangles
        .iter()
        .step_by(stride)
        .any(|&tri| normal(tri).is_some_and(|n| (to_local * n).abs().max_element() < 1.0 - 1e-5))
    {
        return None;
    }
    // Average each plane direction over its triangles. A single small
    // triangle on a rotated slab can otherwise skew the fitted corners.
    let mut axes = [Vec3::ZERO; 3];
    for face in 0..source.triangle_count() {
        let area = source.face_normal_unnormalized(face as u32);
        let local_area = to_local * area;
        let i = local_area.abs().max_position();
        axes[i] += area * local_area[i].signum();
    }
    axes.sort_by(|a, b| b.length_squared().total_cmp(&a.length_squared()));
    let x = axes[0].try_normalize()?;
    let z = x.cross(axes[1]).try_normalize()?;
    let frame = Mat3::from_cols(x, z.cross(x), z);
    let to_local = frame.transpose();
    let local = |p| to_local * (p - origin);
    let bounds = Aabb::from_points(source.positions.iter().copied().map(local));
    let size = bounds.extent();
    let tolerance = 2e-5 * size.max_element();
    if size.min_element() <= 4.0 * tolerance {
        return None;
    }

    // Each triangle must lie on one exterior plane, with outward winding.
    // Check the area of all six sides as well so the bounding box can't
    // stand in for a cut, a bevel, or a surface with missing faces.
    let mut areas = [0.0f64; 6];
    for &tri in &source.triangles {
        let p @ [a, b, c] = tri.map(|v| local(source.positions[v as usize]));
        let area = (b - a).cross(c - a);
        let axis = area.abs().max_position();
        let positive = area[axis] > 0.0;
        let plane = if positive { bounds.max[axis] } else { bounds.min[axis] };
        if p.iter().any(|v| (v[axis] - plane).abs() > tolerance) {
            return None;
        }
        areas[2 * axis + usize::from(positive)] += f64::from(area[axis].abs()) * 0.5;
    }
    for (side, area) in areas.into_iter().enumerate() {
        let axis = side / 2;
        let expected = f64::from(size[(axis + 1) % 3]) * f64::from(size[(axis + 2) % 3]);
        if (area - expected).abs() > 0.001 * expected {
            return None;
        }
    }

    if closed_euler(source) != 2 {
        return None;
    }
    let divisions = grid_divisions(size, options.target_faces.max(6));
    let mut polygons = Extracted { positions: Vec::new(), faces: Vec::new() };
    let mut vertices = HashMap::new();
    let mut vertex = |key: [u32; 3]| {
        *vertices.entry(key).or_insert_with(|| {
            let fraction = Vec3::from_array(std::array::from_fn(|i| key[i] as f32 / divisions[i] as f32));
            let point = origin + frame * (bounds.min + size * fraction);
            let index = polygons.positions.len() as u32;
            polygons.positions.push(point);
            index
        })
    };
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        for side in [0, divisions[axis]] {
            for i in 0..divisions[u] {
                for j in 0..divisions[v] {
                    let mut face = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)].map(|(s, t)| {
                        let mut key = [0; 3];
                        key[axis] = side;
                        key[u] = s;
                        key[v] = t;
                        vertex(key)
                    });
                    if side == 0 {
                        face.reverse();
                    }
                    polygons.faces.push(face.to_vec());
                }
            }
        }
    }
    // Each polygon is already a quad. The converter records its diagonal
    // without splitting the four-sided grid again.
    mesh_from_polygons(&polygons, false).ok()
}

fn grid_divisions(size: Vec3, target: u32) -> [u32; 3] {
    let aspect = size / size.max_element();
    let (mut low, mut high) = (0.0, target as f32 / 4.0 + 2.0);
    let mut best = [1; 3];
    let mut best_error = target - 6;
    // One spacing for the three axes, including slabs where the shortest
    // side has only one row and area-based spacing can overshoot badly.
    for _ in 0..24 {
        let middle = (low + high) * 0.5;
        let [a, b, c] = (aspect * middle).to_array().map(|x| x.round().max(1.0) as u32);
        let count = 2 * (a * b + b * c + c * a);
        let error = count.abs_diff(target);
        if error < best_error {
            best_error = error;
            best = [a, b, c];
        }
        if count == target {
            break;
        }
        if count < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo::{AutoRetopoMethod, auto_retopo_with_report};
    use glam::Quat;

    #[test]
    fn default_remesh_builds_a_regular_grid_on_a_cube() {
        for divisions in [1, 12] {
            let source = oxy_mesh::primitives::cube(divisions, 2.0);
            let opts = AutoRetopoOptions { target_faces: 1200, ..Default::default() };
            let result = auto_retopo_with_report(&source, opts).unwrap();
            assert_eq!(result.method, AutoRetopoMethod::BoxCharts);
            assert_eq!(result.mesh.quad_and_triangle_counts(), (6 * 14 * 14, 0));
            assert_regular_box(&result.mesh, Quat::IDENTITY, Vec3::ZERO, Vec3::ONE);
        }
    }

    #[test]
    fn rotated_thin_box_keeps_its_corners_and_near_target_density() {
        let rotation = Quat::from_euler(glam::EulerRot::XYZ, 0.32, -0.46, 1.18);
        let center = Vec3::new(5.0, -2.0, 4.0);
        let half = Vec3::new(6.0, 0.015, 1.25);
        let mut source = oxy_mesh::primitives::cube(3, 2.0);
        source.replace_positions(source.positions.iter().map(|&p| center + rotation * (half * p)).collect());
        let opts = AutoRetopoOptions { target_faces: 1200, ..Default::default() };
        let result = auto_retopo_with_report(&source, opts).unwrap();
        assert_eq!(result.method, AutoRetopoMethod::BoxCharts);
        let (quads, triangles) = result.mesh.quad_and_triangle_counts();
        assert_eq!(triangles, 0);
        assert!(quads.abs_diff(1200) < 80, "{quads} quads");
        assert_regular_box(&result.mesh, rotation, center, half);
    }

    #[test]
    fn planar_box_path_declines_deformed_boxes_and_baked_holes() {
        let mut box_mesh = oxy_mesh::primitives::cube(4, 2.0);
        let mut positions = box_mesh.positions.clone();
        let i = positions.iter().position(|p| p.x == 1.0 && p.y == 0.0 && p.z == 0.0).unwrap();
        positions[i].x = 0.85;
        box_mesh.replace_positions(positions);
        assert!(extract(&box_mesh, &AutoRetopoOptions::default()).is_none());
        let handle = super::super::handle_tests::sdf_handle();
        assert!(extract(&handle, &AutoRetopoOptions::default()).is_none());
    }

    fn assert_regular_box(mesh: &Mesh, rotation: Quat, center: Vec3, half: Vec3) {
        assert!(crate::check_watertight(mesh));
        let local: Vec<_> = mesh.positions.iter().map(|&p| rotation.inverse() * (p - center)).collect();
        let extent = Aabb::from_points(local.iter().copied());
        assert!(extent.min.abs_diff_eq(-half, 1e-4));
        assert!(extent.max.abs_diff_eq(half, 1e-4));
        let mut corners = 0;
        for (vertex, &p) in local.iter().enumerate() {
            let neighbors = mesh.polygon_neighbors(vertex as u32);
            if neighbors.len() == 3 {
                assert!(p.abs().abs_diff_eq(half, 1e-4));
                corners += 1;
            } else {
                assert_eq!(neighbors.len(), 4);
            }
            for &other in &neighbors {
                let edge = (local[other as usize] - p).normalize().abs();
                assert!(edge.max_element() > 0.9999);
            }
        }
        assert_eq!(corners, 8);
    }
}
