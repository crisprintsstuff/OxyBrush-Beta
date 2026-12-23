//! Bounded half-resolution sampling for smooth parts of the
//! signed field. The contour uses the same fine lattice at every seam.

use super::{Operation, Primitive, Shape, box_distance, compose_edge, field::FieldTile, shape_distance};
use crate::{BitMask512, LEAF_DIM, LEAF_VOXELS, LeafNode};
use glam::{IVec3, Mat3, Quat, Vec3};
use oxy_mesh::Aabb;

const COARSE_DIM: usize = LEAF_DIM as usize / 2;
const COARSE_SAMPLES: usize = COARSE_DIM * COARSE_DIM * COARSE_DIM;
const MAX_ERROR_CELLS: f32 = 0.08;
const SIDE: usize = LEAF_DIM as usize;
const INNER: usize = SIDE - 2;
const BOUNDARY_SAMPLES: usize = LEAF_VOXELS - INNER * INNER * INNER;

// Only these shapes can pass the interpolation error test. Store the compact
// geometry on each accepted tile so other primitive data stays in the stack.
#[derive(Clone, Copy)]
enum CoarseShape {
    Sphere(f32),
    Box(Vec3),
}

#[derive(Clone, Copy)]
struct Source {
    shape: CoarseShape,
    center: Vec3,
    operation: Operation,
    inverse_rotation: Option<Quat>,
}

fn is_cutter(operation: Operation) -> bool {
    matches!(operation, Operation::Subtract | Operation::Push { .. })
}

fn signed_distance(operation: Operation, distance: f32) -> f32 {
    if is_cutter(operation) { -(distance - operation.clearance()) } else { distance }
}

impl Source {
    fn from_primitive(primitive: Primitive, inverse_rotation: Option<Quat>) -> Option<Self> {
        let shape = match primitive.shape {
            Shape::Sphere { radius } => CoarseShape::Sphere(radius),
            Shape::Box { size, .. } => CoarseShape::Box(size),
            _ => return None,
        };
        Some(Self { shape, center: primitive.center, operation: primitive.operation, inverse_rotation })
    }

    fn distance(self, point: Vec3) -> f32 {
        let offset = point - self.center;
        let local = self.inverse_rotation.map_or(offset, |rotation| rotation * offset);
        let distance = match self.shape {
            CoarseShape::Sphere(radius) => local.length() - radius,
            CoarseShape::Box(size) => box_distance(local, size * 0.5),
        };
        signed_distance(self.operation, distance)
    }

    fn limits(self, bounds: Aabb) -> (f32, f32) {
        if let CoarseShape::Sphere(radius) = self.shape {
            let offset = (bounds.center() - self.center).abs();
            let extent = bounds.extent() * 0.5;
            let lo = (offset - extent).max(Vec3::ZERO).length() - radius;
            let hi = (offset + extent).length() - radius;
            return if is_cutter(self.operation) {
                let clearance = self.operation.clearance();
                (-(hi - clearance), -(lo - clearance))
            } else {
                (lo, hi)
            };
        }
        // An affine face reaches its extrema at the corners.
        (0..8)
            .map(|i| {
                let offset = IVec3::new(i & 1, (i >> 1) & 1, i >> 2).as_vec3();
                self.distance(bounds.min + bounds.extent() * offset)
            })
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), value| (lo.min(value), hi.max(value)))
    }

    fn smooth_over(self, bounds: Aabb, spacing: f32) -> bool {
        let half_extent = bounds.extent() * 0.5;
        let offset = bounds.center() - self.center;
        match self.shape {
            CoarseShape::Sphere(_) => {
                // The distance to the center bounds the sphere field's Hessian.
                // Trilinear error is at most 3 * (2h)^2 / (8 * min_radius).
                let min_radius = (offset.abs() - half_extent).max(Vec3::ZERO).length();
                1.5 * spacing < MAX_ERROR_CELLS * min_radius
            }
            CoarseShape::Box(size) => {
                let rotation = self.inverse_rotation.unwrap_or(Quat::IDENTITY);
                let axes = Mat3::from_quat(rotation);
                let extent = axes.x_axis.abs() * half_extent.x
                    + axes.y_axis.abs() * half_extent.y
                    + axes.z_axis.abs() * half_extent.z;
                let offset = (rotation * offset).abs();
                let min = offset - extent - size * 0.5;
                let max = offset + extent - size * 0.5;
                let tolerance = 0.01 * spacing;
                // In this region the distance is affine: one signed face
                // dominates throughout, and the other two axes are inside.
                (0..3).any(|axis| {
                    offset[axis] > extent[axis] + tolerance
                        && (0..3)
                            .filter(|&other| axis != other)
                            .all(|other| max[other] < -tolerance && min[axis] > max[other] + tolerance)
                })
            }
        }
    }
}

fn single_source(local: &[(Primitive, Option<Quat>)], bounds: Aabb, spacing: f32) -> Option<Source> {
    // Each primitive and each min/max prefix is 1-Lipschitz. Their
    // difference can vary by up to twice the radius of the tile.
    let separation = bounds.extent().length() + 0.01 * spacing;
    let mut center = f32::INFINITY;
    let mut winner = None;
    for &(primitive, inverse_rotation) in local {
        let offset = bounds.center() - primitive.center;
        let shape = shape_distance(primitive.shape, inverse_rotation.map_or(offset, |rotation| rotation * offset));
        let next = signed_distance(primitive.operation, shape);
        let clear = (center - next).abs() > separation + primitive.blend;
        let wins = match primitive.operation {
            Operation::Add => next < center,
            Operation::Subtract | Operation::Intersect | Operation::Push { .. } => next > center,
            // These operations cannot be represented by the one-primitive interpolant.
            Operation::Emboss { .. }
            | Operation::Engrave { .. }
            | Operation::Shell { .. }
            | Operation::RetainedPush { .. } => return None,
        };
        if !clear {
            center = compose_edge(
                center,
                shape,
                primitive.operation,
                primitive.blend,
                primitive.blend_profile,
                primitive.relief_edge,
            );
            winner = None;
        } else if wins {
            center = next;
            winner = Source::from_primitive(primitive, inverse_rotation);
        }
    }
    winner.filter(|source| source.smooth_over(bounds, spacing))
}

// Store each boundary point once, assigning edges and corners to the
// first of their faces in Z, Y, X order.
fn boundary_index(offset: IVec3) -> Option<usize> {
    let [x, y, z] = offset.to_array().map(|i| i as usize);
    let last = SIDE - 1;
    if z == 0 || z == last {
        Some(usize::from(z == last) * SIDE * SIDE + y * SIDE + x)
    } else if y == 0 || y == last {
        Some(2 * SIDE * SIDE + ((z - 1) * 2 + usize::from(y == last)) * SIDE + x)
    } else if x == 0 || x == last {
        Some(2 * SIDE * (SIDE + INNER) + ((z - 1) * INNER + y - 1) * 2 + usize::from(x == last))
    } else {
        None
    }
}

fn interpolate(samples: &[f32; COARSE_SAMPLES], offset: IVec3) -> f32 {
    let low = offset / 2;
    let odd = offset % 2;
    let high = low + odd;
    let t = odd.as_vec3() * 0.5;
    let at = |x, y, z| samples[x as usize + COARSE_DIM * (y as usize + COARSE_DIM * z as usize)];
    let lerp = |a, b, t| a + (b - a) * t;
    let row = |y, z| lerp(at(low.x, y, z), at(high.x, y, z), t.x);
    let slice = |z| lerp(row(low.y, z), row(high.y, z), t.y);
    lerp(slice(low.z), slice(high.z), t.z)
}

#[derive(Clone)]
enum TileSource {
    Analytic(Source),
    Edited(Box<[f32; BOUNDARY_SAMPLES]>),
}

#[derive(Clone)]
pub(super) struct CoarseTile {
    source: TileSource,
    samples: [f32; COARSE_SAMPLES],
}

impl CoarseTile {
    pub(super) fn sample(
        local: &[(Primitive, Option<Quat>)],
        origin: IVec3,
        bounds: Aabb,
        spacing: f32,
        limit: f32,
    ) -> Option<FieldTile> {
        let source = single_source(local, bounds, spacing)?;
        let (lo, hi) = source.limits(bounds);
        let tolerance = 0.01 * spacing;
        if lo > limit + tolerance {
            return Some(FieldTile::Background);
        }
        if hi < -limit - tolerance {
            return Some(FieldTile::Inside);
        }
        // Clamp after interpolation so saturation cannot introduce a
        // kink into the distances used by the error bound.
        let samples = Self::sample_lattice(|offset| source.distance((origin + offset).as_vec3() * spacing));
        Some(FieldTile::Coarse(Box::new(Self { source: TileSource::Analytic(source), samples })))
    }

    // The edited field has no analytic source to reconstruct. Keep its
    // boundary and only coarsen if every reconstructed interior sample
    // preserves its sign, band membership, and the same error budget.
    pub(super) fn from_edited(leaf: &LeafNode, spacing: f32) -> Option<Box<Self>> {
        let samples = Self::sample_lattice(|offset| leaf.get(LeafNode::offset_of(offset)));
        let mut boundary = Box::new([0.0; BOUNDARY_SAMPLES]);
        for index in 0..LEAF_VOXELS {
            let offset = leaf.coord_of(index) - leaf.origin;
            let value = leaf.get(index);
            if let Some(edge) = boundary_index(offset) {
                boundary[edge] = value;
                continue;
            }
            let coarse = interpolate(&samples, offset);
            if (value - coarse).abs() > MAX_ERROR_CELLS * spacing
                || (value < 0.0) != (coarse < 0.0)
                || (value.abs() <= 3.0 * spacing) != (coarse.abs() <= 3.0 * spacing)
            {
                return None;
            }
        }
        Some(Box::new(Self { source: TileSource::Edited(boundary), samples }))
    }

    fn sample_lattice(value: impl Fn(IVec3) -> f32) -> [f32; COARSE_SAMPLES] {
        std::array::from_fn(|index| {
            let x = index % COARSE_DIM;
            let y = index / COARSE_DIM % COARSE_DIM;
            let z = index / (COARSE_DIM * COARSE_DIM);
            value(2 * IVec3::new(x as i32, y as i32, z as i32))
        })
    }

    pub(super) fn is_edited(&self) -> bool {
        matches!(self.source, TileSource::Edited(_))
    }

    pub(super) fn edit_value(&self, origin: IVec3, coord: IVec3, spacing: f32, limit: f32) -> f32 {
        self.value(origin, coord, spacing, limit, true)
    }

    fn value(&self, origin: IVec3, coord: IVec3, spacing: f32, limit: f32, editing: bool) -> f32 {
        let local = coord - origin;
        let boundary = boundary_index(local);
        match (&self.source, boundary) {
            (TileSource::Analytic(source), edge) if editing || edge.is_some() => {
                source.distance(coord.as_vec3() * spacing).clamp(-limit, limit)
            }
            (TileSource::Edited(samples), Some(index)) => samples[index],
            _ => interpolate(&self.samples, local).clamp(-limit, limit),
        }
    }

    pub(super) fn expand(&self, origin: IVec3, spacing: f32, limit: f32, editing: bool) -> LeafNode {
        let mut leaf = LeafNode {
            origin,
            mask: BitMask512 { words: [u64::MAX; crate::tree::LEAF_MASK_WORDS] },
            values: Box::new([0.0; LEAF_VOXELS]),
        };
        for index in 0..LEAF_VOXELS {
            leaf.values[index] = self.value(origin, leaf.coord_of(index), spacing, limit, editing);
        }
        leaf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coarse_push_samples_use_the_expanded_sphere_distance() {
        let body =
            Primitive::new(Shape::Box { size: Vec3::splat(8.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add);
        let push = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Push { clearance: 0.3 });
        let local = [(body, None), (push, None)];
        let center = Vec3::X * 1.3;
        let bounds = Aabb { min: center - Vec3::splat(0.07), max: center + Vec3::splat(0.07) };
        let source = single_source(&local, bounds, 0.02).unwrap();
        let (lo, hi) = source.limits(bounds);
        assert_eq!(source.operation, push.operation);
        assert!(source.distance(center).abs() < 1e-6 && lo < 0.0 && hi > 0.0);
        for x in [1.25, 1.30, 1.35] {
            assert!((source.distance(Vec3::X * x) - (1.3 - x)).abs() < 1e-6);
        }
    }

    #[test]
    fn edited_tiles_keep_exact_boundaries_and_reject_inaccurate_interiors() {
        let h = 0.125;
        let origin = IVec3::splat(8);
        let mut leaf = LeafNode::new(origin, 8.0 * h);
        for i in 0..LEAF_VOXELS {
            let offset = (leaf.coord_of(i) - origin).as_vec3();
            leaf.set(i, h * (offset.y - 3.3 + 0.001 * offset.length_squared()));
        }
        let mut seen = [false; BOUNDARY_SAMPLES];
        let tile = CoarseTile::from_edited(&leaf, h).unwrap();
        let expanded = tile.expand(origin, h, 8.0 * h, true);
        let mut changed = false;
        for i in 0..LEAF_VOXELS {
            let exact = leaf.get(i);
            let reconstructed = expanded.get(i);
            let offset = leaf.coord_of(i) - origin;
            if let Some(index) = boundary_index(offset) {
                assert!(!seen[index]);
                seen[index] = true;
                assert_eq!(reconstructed.to_bits(), exact.to_bits());
            }
            assert!((exact - reconstructed).abs() <= MAX_ERROR_CELLS * h);
            assert_eq!(exact < 0.0, reconstructed < 0.0);
            changed |= reconstructed != exact;
        }
        assert!(seen.into_iter().all(|sample| sample));
        assert!(changed);

        let notch = LeafNode::offset_of(IVec3::splat(3));
        leaf.set(notch, 2.0 * h);
        assert!(CoarseTile::from_edited(&leaf, h).is_none());
    }

    #[test]
    fn a_rotated_planar_face_can_coarsen_but_a_boolean_join_cannot() {
        let rotation = Quat::from_rotation_z(0.5);
        let primitive = Primitive::new(
            Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::Z * 0.5f32.to_degrees() },
            Vec3::ZERO,
            Operation::Add,
        );
        let local = [(primitive, Some(rotation.conjugate()))];
        let center = rotation * Vec3::Y;
        let bounds = Aabb { min: center - Vec3::splat(0.08), max: center + Vec3::splat(0.08) };
        assert!(single_source(&local, bounds, 0.02).is_some());

        let cutter = Primitive { operation: Operation::Subtract, ..primitive };
        let joined = [local[0], (cutter, Some(rotation.conjugate()))];
        assert!(single_source(&joined, bounds, 0.02).is_none());

        let corner = rotation * Vec3::new(1.0, 1.0, 0.0);
        let corner_bounds = Aabb { min: corner - Vec3::splat(0.08), max: corner + Vec3::splat(0.08) };
        assert!(single_source(&local, corner_bounds, 0.02).is_none());
    }
}
