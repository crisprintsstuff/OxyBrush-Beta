//! Analytic primitives sampled for the native SDF modeling draft.

use crate::{LEAF_DIM, LEAF_VOXELS, LeafNode, VdbFloatGrid, VolumeToMeshOptions, volume_to_mesh};
use glam::{IVec3, Quat, Vec3};
use oxy_mesh::{Aabb, Mesh};
use rayon::prelude::*;

pub use oxy_mesh::sdf::{MAX_POSITION, MAX_RESOLUTION, MAX_SHAPES, MAX_SIZE, MIN_RESOLUTION, MIN_SIZE};
pub use oxy_mesh::sdf::{Operation, Primitive, Shape};

fn shape_distance(shape: Shape, p: Vec3, inverse_rotation: Option<Quat>) -> f32 {
    match shape {
        Shape::Sphere { radius } => p.length() - radius,
        Shape::Box { size, .. } => {
            let p = inverse_rotation.map_or(p, |rotation| rotation * p);
            let q = p.abs() - size * 0.5;
            q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
        }
    }
}

fn distance(primitives: &[(Primitive, Option<Quat>)], p: Vec3) -> f32 {
    primitives.iter().fold(f32::INFINITY, |field, (primitive, inverse_rotation)| {
        let shape = shape_distance(primitive.shape, p - primitive.center, *inverse_rotation);
        match primitive.operation {
            Operation::Add => field.min(shape),
            Operation::Subtract => field.max(-shape),
        }
    })
}

/// Extract the zero surface of an ordered primitive stack.
///
/// The temporary grid only needs both endpoints of sign-changing edges and
/// their cell corners. Analytic composition happens before sampling, so
/// cutters can reach the interior even though only the surface band is stored.
pub fn mesh(primitives: &[Primitive], resolution: u32) -> Result<Option<Mesh>, &'static str> {
    if primitives.len() > MAX_SHAPES || !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&resolution) {
        return Err("SDF draft exceeds its shape or resolution limit");
    }
    if primitives.iter().any(|p| !p.valid()) {
        return Err("SDF shape has an invalid size, position, or rotation");
    }
    let bounds = primitives
        .iter()
        .filter(|p| p.operation == Operation::Add)
        .fold(Aabb::EMPTY, |bounds, p| bounds.union(&p.bounds()));
    if bounds.is_empty() {
        return Ok(None);
    }

    let extent = bounds.extent();
    // At large scene coordinates keep neighboring samples distinguishable
    // when the contourer turns grid coordinates back into world positions.
    let world_size = bounds.min.abs().max(bounds.max.abs()).max_element();
    let h = (extent.max_element() / resolution as f32).max(1e-5).max(2.0 * f32::EPSILON * world_size);
    let band = 3.0 * h;
    let mut grid = VdbFloatGrid::new("SDF model", h, 4.0 * h);
    grid.transform.origin = bounds.min - Vec3::splat(band);
    let local: Vec<_> = primitives
        .iter()
        .map(|p| {
            let inverse_rotation = matches!(p.shape, Shape::Box { degrees, .. } if degrees != Vec3::ZERO)
                .then(|| p.shape.rotation().conjugate());
            (Primitive { center: p.center - grid.transform.origin, ..*p }, inverse_rotation)
        })
        .collect();

    let cells = (extent / h).ceil().as_ivec3() + IVec3::splat(7);
    let blocks = (cells + IVec3::splat(LEAF_DIM - 1)) / LEAF_DIM;
    let count = (blocks.x * blocks.y * blocks.z) as usize;
    let leaf_radius = (LEAF_DIM - 1) as f32 * 0.5 * 3.0_f32.sqrt() * h;
    grid.leaves = (0..count)
        .into_par_iter()
        .filter_map(|index| {
            let i = index as i32;
            let origin = IVec3::new(i % blocks.x, i / blocks.x % blocks.y, i / (blocks.x * blocks.y)) * LEAF_DIM;
            let center = (origin.as_vec3() + Vec3::splat((LEAF_DIM - 1) as f32 * 0.5)) * h;
            // The composed distance is 1-Lipschitz. A distant leaf cannot
            // contain any sample in the surface band.
            if distance(&local, center).abs() > band + leaf_radius {
                return None;
            }
            let mut leaf = LeafNode::new(origin, grid.background);
            for offset in 0..LEAF_VOXELS {
                let d = distance(&local, leaf.coord_of(offset).as_vec3() * h);
                if d.abs() <= band {
                    leaf.set(offset, d);
                }
            }
            (leaf.mask.count_ones() > 0).then_some((origin, leaf))
        })
        .collect();

    Ok(volume_to_mesh(&grid, VolumeToMeshOptions { smooth_passes: 0, ..VolumeToMeshOptions::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{raycast::RaycastIndex, topo::check_manifold};

    fn sphere(operation: Operation) -> Primitive {
        Primitive { shape: Shape::Sphere { radius: 1.0 }, center: Vec3::ZERO, operation }
    }

    #[test]
    fn sphere_plus_box_and_through_cut_extract_closed_surfaces() {
        let sphere = sphere(Operation::Add);
        let box_shape = Primitive {
            shape: Shape::Box { size: Vec3::splat(0.8), degrees: Vec3::ZERO },
            center: Vec3::X,
            operation: Operation::Add,
        };
        let cutter = Primitive {
            shape: Shape::Box { size: Vec3::new(0.5, 0.5, 4.0), degrees: Vec3::ZERO },
            center: Vec3::ZERO,
            operation: Operation::Subtract,
        };
        let shapes = [sphere, box_shape];
        let joined = mesh(&shapes, 48).unwrap().unwrap();
        let cut = mesh(&[sphere, box_shape, cutter], 48).unwrap().unwrap();
        assert!(joined.bounds().max.x > 1.33);
        assert!(check_manifold(&joined).is_manifold);
        assert!(check_manifold(&cut).is_manifold);
        let hit = |mesh: &Mesh, x: f32| {
            RaycastIndex::new(mesh).first_view_hit(mesh, Vec3::new(x, 0.0, -2.0), Vec3::Z, 4.0).is_some()
        };
        assert!(hit(&joined, 0.0));
        assert!(!hit(&cut, 0.0));
        assert!(hit(&cut, 0.55));
    }

    #[test]
    fn rotating_a_box_changes_the_bounds_and_direction_of_a_through_cut() {
        let cutter = Primitive {
            shape: Shape::Box { size: Vec3::new(0.48, 0.48, 4.0), degrees: Vec3::new(0.0, 90.0, 0.0) },
            center: Vec3::ZERO,
            operation: Operation::Subtract,
        };
        assert!(cutter.bounds().extent().abs_diff_eq(Vec3::new(4.0, 0.48, 0.48), 1e-5));
        let cut = mesh(&[sphere(Operation::Add), cutter], 48).unwrap().unwrap();
        assert!(check_manifold(&cut).is_manifold);
        let raycast = RaycastIndex::new(&cut);
        assert!(raycast.first_view_hit(&cut, -Vec3::X * 2.0, Vec3::X, 4.0).is_none());
        assert!(raycast.first_view_hit(&cut, -Vec3::Z * 2.0, Vec3::Z, 4.0).is_some());
    }

    #[test]
    fn order_empty_results_and_invalid_shapes() {
        let solid = sphere(Operation::Add);
        let cutter = sphere(Operation::Subtract);
        assert!(mesh(&[], 32).unwrap().is_none());
        assert!(mesh(&[cutter], 32).unwrap().is_none());
        assert!(mesh(&[solid, cutter], 32).unwrap().is_none());
        assert!(mesh(&[cutter, solid], 32).unwrap().is_some());
        assert!(mesh(&[Primitive { center: Vec3::NAN, ..solid }], 32).is_err());
        assert!(mesh(&[solid], MAX_RESOLUTION + 1).is_err());
    }
}
