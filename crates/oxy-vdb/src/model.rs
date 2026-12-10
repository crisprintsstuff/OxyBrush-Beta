//! Analytic primitives sampled for the native SDF modeling draft.

use crate::{LEAF_DIM, LEAF_VOXELS, LeafNode, VdbFloatGrid, VolumeToMeshOptions, volume_to_mesh};
use glam::{IVec3, Quat, Vec3};
use oxy_mesh::{Aabb, Mesh};
use rayon::prelude::*;

pub use oxy_mesh::sdf::{
    BrushStroke, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES, MAX_POSITION, MAX_RESOLUTION, MAX_SHAPES, MAX_SIZE,
    MAX_STROKE_POINTS, MIN_RESOLUTION, MIN_SIZE, Operation, Primitive, Shape,
};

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
        compose(field, shape, primitive.operation)
    })
}

fn compose(field: f32, shape: f32, operation: Operation) -> f32 {
    match operation {
        Operation::Add => field.min(shape),
        Operation::Subtract => field.max(-shape),
    }
}

struct Capsule {
    start: Vec3,
    axis: Vec3,
    inverse_len_sq: f32,
    band_bounds: Aabb,
}

impl Capsule {
    fn new(a: Vec3, b: Vec3, reach: Vec3) -> Self {
        let axis = b - a;
        let len_sq = axis.length_squared();
        let inverse_len_sq = if len_sq >= f32::MIN_POSITIVE { len_sq.recip() } else { 0.0 };
        Self { start: a, axis, inverse_len_sq, band_bounds: Aabb { min: a.min(b) - reach, max: a.max(b) + reach } }
    }

    fn distance_sq(&self, p: Vec3) -> f32 {
        let p = p - self.start;
        let t = (p.dot(self.axis) * self.inverse_len_sq).clamp(0.0, 1.0);
        (p - self.axis * t).length_squared()
    }
}

struct Sweep<'a> {
    stroke: &'a BrushStroke,
    capsules: Vec<Capsule>,
    band_bounds: Aabb,
}

impl<'a> Sweep<'a> {
    fn new(stroke: &'a BrushStroke, origin: Vec3, band: f32) -> Self {
        let reach = Vec3::splat(stroke.radius + band);
        let capsules = if let [p] = stroke.points.as_slice() {
            vec![Capsule::new(*p - origin, *p - origin, reach)]
        } else {
            stroke.points.windows(2).map(|p| Capsule::new(p[0] - origin, p[1] - origin, reach)).collect()
        };
        let band_bounds = capsules.iter().fold(Aabb::EMPTY, |bounds, c| bounds.union(&c.band_bounds));
        Self { stroke, capsules, band_bounds }
    }
}

fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.min.cmple(b.max).all() && b.min.cmple(a.max).all()
}

/// Extract the zero surface of an ordered primitive stack.
pub fn mesh(primitives: &[Primitive], resolution: u32) -> Result<Option<Mesh>, &'static str> {
    sculpted_mesh(primitives, &[], resolution)
}

/// Apply brush sweeps in stroke order after the primitive stack.
///
/// The temporary grid only needs both endpoints of sign-changing edges and
/// their cell corners. Analytic composition happens before sampling, so
/// cutters can reach the interior even though only the surface band is stored.
pub fn sculpted_mesh(
    primitives: &[Primitive],
    strokes: &[BrushStroke],
    resolution: u32,
) -> Result<Option<Mesh>, &'static str> {
    if primitives.len() > MAX_SHAPES || !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&resolution) {
        return Err("SDF draft exceeds its shape or resolution limit");
    }
    if primitives.iter().any(|p| !p.valid()) {
        return Err("SDF shape has an invalid size, position, or rotation");
    }
    if strokes.len() > MAX_BRUSH_STROKES
        || strokes.iter().any(|stroke| !stroke.valid())
        || strokes.iter().map(|stroke| stroke.points.len()).sum::<usize>() > MAX_BRUSH_POINTS
    {
        return Err("SDF brush strokes exceed their size limit or contain invalid points");
    }
    let bounds = primitives
        .iter()
        .filter(|p| p.operation == Operation::Add)
        .map(|p| p.bounds())
        .chain(strokes.iter().filter(|stroke| stroke.operation == Operation::Add).map(BrushStroke::bounds))
        .fold(Aabb::EMPTY, |bounds, next| bounds.union(&next));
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
    let sweeps: Vec<_> = strokes.iter().map(|stroke| Sweep::new(stroke, grid.transform.origin, band)).collect();

    let cells = (extent / h).ceil().as_ivec3() + IVec3::splat(7);
    let blocks = (cells + IVec3::splat(LEAF_DIM - 1)) / LEAF_DIM;
    let count = (blocks.x * blocks.y * blocks.z) as usize;
    let leaf_radius = (LEAF_DIM - 1) as f32 * 0.5 * 3.0_f32.sqrt() * h;
    grid.leaves = (0..count)
        .into_par_iter()
        .filter_map(|index| {
            let i = index as i32;
            let origin = IVec3::new(i % blocks.x, i / blocks.x % blocks.y, i / (blocks.x * blocks.y)) * LEAF_DIM;
            let min = origin.as_vec3() * h;
            let max = (origin + IVec3::splat(LEAF_DIM - 1)).as_vec3() * h;
            let bounds = Aabb { min, max };
            // A capsule entirely outside the band cannot change the sign or
            // bring any sample into the band. Keep the original stroke order.
            let nearby: Vec<_> = sweeps
                .iter()
                .filter(|sweep| overlaps(sweep.band_bounds, bounds))
                .filter_map(|sweep| {
                    let capsules: Vec<_> = sweep.capsules.iter().filter(|c| overlaps(c.band_bounds, bounds)).collect();
                    (!capsules.is_empty()).then_some((sweep.stroke, capsules))
                })
                .collect();
            let field_at = |p| {
                nearby.iter().fold(distance(&local, p), |field, (stroke, capsules)| {
                    let distance_sq = capsules.iter().map(|c| c.distance_sq(p)).fold(f32::INFINITY, f32::min);
                    compose(field, distance_sq.sqrt() - stroke.radius, stroke.operation)
                })
            };
            // The composed distance is 1-Lipschitz. A distant leaf cannot
            // contain any sample in the surface band.
            let center = (origin.as_vec3() + Vec3::splat((LEAF_DIM - 1) as f32 * 0.5)) * h;
            if field_at(center).abs() > band + leaf_radius {
                return None;
            }
            let mut leaf = LeafNode::new(origin, grid.background);
            for offset in 0..LEAF_VOXELS {
                let d = field_at(leaf.coord_of(offset).as_vec3() * h);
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
    fn volume_sweeps_cut_between_samples_and_compose_in_stroke_order() {
        let solid = sphere(Operation::Add);
        let carve = BrushStroke {
            operation: Operation::Subtract,
            radius: 0.23,
            points: (-4..=4).map(|i| Vec3::Z * (i as f32 * 0.31)).collect(),
        };
        let cut = sculpted_mesh(&[solid], std::slice::from_ref(&carve), 56).unwrap().unwrap();
        assert!(check_manifold(&cut).is_manifold);
        let hit = |mesh: &Mesh, x: f32| {
            RaycastIndex::new(mesh).first_view_hit(mesh, Vec3::new(x, 0.0, -2.0), Vec3::Z, 4.0).is_some()
        };
        assert!(!hit(&cut, 0.20), "a continuous sweep cuts through the gaps between path points");
        assert!(hit(&cut, 0.50));

        let add = BrushStroke { operation: Operation::Add, ..carve.clone() };
        let filled = sculpted_mesh(&[solid], &[carve.clone(), add.clone()], 56).unwrap().unwrap();
        assert!(hit(&filled, 0.05));
        assert!(filled.bounds().max.z > 1.4, "additive brush bounds extend the sampling grid");
        let recut = sculpted_mesh(&[solid], &[add, carve], 56).unwrap().unwrap();
        assert!(!hit(&recut, 0.05));
    }

    #[test]
    fn a_distant_carve_leaves_the_grid_and_primitive_geometry_unchanged() {
        let solid = sphere(Operation::Add);
        let away = BrushStroke { operation: Operation::Subtract, radius: 0.2, points: vec![Vec3::X * 500.0] };
        let before = mesh(&[solid], 40).unwrap().unwrap().to_data();
        let after = sculpted_mesh(&[solid], &[away], 40).unwrap().unwrap().to_data();
        assert_eq!(after, before);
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
