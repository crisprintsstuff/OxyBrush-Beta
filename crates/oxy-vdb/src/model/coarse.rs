//! Bounded half-resolution sampling for smooth, unedited parts of the
//! signed field. The contour uses the same fine lattice at every seam.

use super::{Operation, Primitive, Shape, field::FieldTile, shape_distance};
use crate::{BitMask512, LEAF_DIM, LEAF_VOXELS, LeafNode};
use glam::{IVec3, Mat3, Quat, Vec3};
use oxy_mesh::Aabb;

const COARSE_DIM: usize = LEAF_DIM as usize / 2;
const COARSE_SAMPLES: usize = COARSE_DIM * COARSE_DIM * COARSE_DIM;
const MAX_ERROR_CELLS: f32 = 0.08;

#[derive(Clone, Copy)]
struct Source {
    primitive: Primitive,
    inverse_rotation: Option<Quat>,
}

impl Source {
    fn distance(self, point: Vec3) -> f32 {
        let distance = shape_distance(self.primitive.shape, point - self.primitive.center, self.inverse_rotation);
        match self.primitive.operation {
            Operation::Add => distance,
            Operation::Subtract => -distance,
        }
    }

    fn limits(self, bounds: Aabb) -> (f32, f32) {
        if let Shape::Sphere { radius } = self.primitive.shape {
            let offset = (bounds.center() - self.primitive.center).abs();
            let extent = bounds.extent() * 0.5;
            let lo = (offset - extent).max(Vec3::ZERO).length() - radius;
            let hi = (offset + extent).length() - radius;
            return if self.primitive.operation == Operation::Add { (lo, hi) } else { (-hi, -lo) };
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
        let offset = bounds.center() - self.primitive.center;
        match self.primitive.shape {
            Shape::Sphere { .. } => {
                // The distance to the center bounds the sphere field's Hessian.
                // Trilinear error is at most 3 * (2h)^2 / (8 * min_radius).
                let min_radius = (offset.abs() - half_extent).max(Vec3::ZERO).length();
                1.5 * spacing < MAX_ERROR_CELLS * min_radius
            }
            Shape::Box { size, .. } => {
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
        let source = Source { primitive, inverse_rotation };
        let next = source.distance(bounds.center());
        let clear = (center - next).abs() > separation;
        let wins = match primitive.operation {
            Operation::Add => next < center,
            Operation::Subtract => next > center,
        };
        if wins {
            center = next;
            winner = clear.then_some(source);
        } else if !clear {
            winner = None;
        }
    }
    winner.filter(|source| source.smooth_over(bounds, spacing))
}

pub(super) struct CoarseTile {
    source: Source,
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
        let samples = std::array::from_fn(|index| {
            let x = index % COARSE_DIM;
            let y = index / COARSE_DIM % COARSE_DIM;
            let z = index / (COARSE_DIM * COARSE_DIM);
            let coordinate = |i| 2 * i as i32;
            let coord = origin + IVec3::new(coordinate(x), coordinate(y), coordinate(z));
            // Clamp after interpolation so saturation cannot introduce a
            // kink into the distances used by the error bound.
            source.distance(coord.as_vec3() * spacing)
        });
        Some(FieldTile::Coarse(Box::new(Self { source, samples })))
    }

    pub(super) fn exact(&self, coord: IVec3, spacing: f32, limit: f32) -> f32 {
        self.source.distance(coord.as_vec3() * spacing).clamp(-limit, limit)
    }

    fn interpolate(&self, offset: IVec3) -> f32 {
        let low = offset / 2;
        let odd = offset % 2;
        let high = low + odd;
        let t = odd.as_vec3() * 0.5;
        let at = |x, y, z| self.samples[x as usize + COARSE_DIM * (y as usize + COARSE_DIM * z as usize)];
        let lerp = |a, b, t| a + (b - a) * t;
        let row = |y, z| lerp(at(low.x, y, z), at(high.x, y, z), t.x);
        let slice = |z| lerp(row(low.y, z), row(high.y, z), t.y);
        lerp(slice(low.z), slice(high.z), t.z)
    }

    pub(super) fn expand(&self, origin: IVec3, spacing: f32, limit: f32, exact: bool) -> LeafNode {
        let mut leaf = LeafNode {
            origin,
            mask: BitMask512 { words: [u64::MAX; crate::tree::LEAF_MASK_WORDS] },
            values: Box::new([0.0; LEAF_VOXELS]),
        };
        for index in 0..LEAF_VOXELS {
            let coord = leaf.coord_of(index);
            let local = coord - origin;
            // Keep both faces of every tile exact, so the coarse interior
            // cannot change a sample used at a coarse/fine transition.
            leaf.values[index] = if exact || local.min_element() == 0 || local.max_element() == LEAF_DIM - 1 {
                self.exact(coord, spacing, limit)
            } else {
                self.interpolate(local).clamp(-limit, limit)
            };
        }
        leaf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rotated_planar_face_can_coarsen_but_a_boolean_join_cannot() {
        let rotation = Quat::from_rotation_z(0.5);
        let primitive = Primitive {
            shape: Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::Z * 0.5f32.to_degrees() },
            center: Vec3::ZERO,
            operation: Operation::Add,
        };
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
