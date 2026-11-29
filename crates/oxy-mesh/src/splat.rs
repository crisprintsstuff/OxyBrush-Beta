//! Reference data for 3D Gaussian captures.
use glam::{DVec3, Mat3, Quat, Vec3};

pub const MAX_SPLATS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaussian {
    pub center: Vec3,
    pub radius: Vec3,
    pub rotation: Quat,
    pub color: Vec3,
    pub opacity: f32,
}

impl Gaussian {
    pub const MAX_RADIUS: f32 = 1e6;

    pub fn valid(self) -> bool {
        self.center.is_finite()
            && self.center.abs().max_element() <= 1e8
            && self.radius.is_finite()
            && self.radius.min_element() > 0.0
            && self.radius.max_element() <= Self::MAX_RADIUS
            && self.rotation.is_finite()
            && (self.rotation.length_squared() - 1.0).abs() < 1e-3
            && self.color.cmpge(Vec3::ZERO).all()
            && self.color.cmple(Vec3::ONE).all()
            && (0.0..=1.0).contains(&self.opacity)
    }
}

/// Bounds the mesh snapshot and correspondence search used by the Beta binding.
pub const MAX_BIND_VERTICES: usize = 250_000;
pub const MAX_BIND_TRIANGLES: usize = 500_000;
pub const FREE_SPLAT: [u32; 3] = [u32::MAX; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub point: u32,
    /// FREE_SPLAT keeps this point of the crop in its original world position.
    pub triangle: [u32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct BindingData {
    pub rest: Vec<Vec3>,
    /// Every point in the bound crop, in the original scan's order.
    pub anchors: Vec<Anchor>,
    /// Posed geometry at the time of a remesh, in anchor order and world space.
    /// The original scan is still the source of colors and opacity.
    pub baseline: Option<Vec<SplatShape>>,
}

impl BindingData {
    pub fn valid(&self, point_count: usize) -> bool {
        !self.rest.is_empty()
            && self.rest.len() <= MAX_BIND_VERTICES
            && self.rest.iter().all(|p| p.is_finite())
            && !self.anchors.is_empty()
            && self.anchors.len() <= point_count
            && self.anchors.windows(2).all(|pair| pair[0].point < pair[1].point)
            && self.anchors.iter().all(|a| {
                (a.point as usize) < point_count
                    && (a.triangle == FREE_SPLAT || a.triangle.iter().all(|&v| (v as usize) < self.rest.len()))
            })
            && self.anchors.iter().any(|a| a.triangle != FREE_SPLAT)
            && self
                .baseline
                .as_ref()
                .is_none_or(|shapes| shapes.len() == self.anchors.len() && shapes.iter().all(|shape| shape.is_finite()))
    }

    /// Warp full covariance axes along with each center. Axes can shear, so
    /// keep them as vectors until projection rather than fitting a quaternion.
    /// The triangle parameterization follows the GaMeS idea (Waczyńska et al.,
    /// 2024). The basis here spans both mesh edges and an area-scaled normal.
    pub fn pose(
        &self,
        points: &[Gaussian],
        source_center: Vec3,
        to_world: glam::Affine3A,
        current: &[Vec3],
    ) -> Vec<PosedGaussian> {
        use rayon::prelude::*;
        self.anchors
            .par_iter()
            .enumerate()
            .map(|(i, anchor)| {
                let p = points[anchor.point as usize];
                let SplatShape { center, axes } = self.baseline.as_ref().map_or_else(
                    || SplatShape {
                        center: to_world.transform_point3(p.center - source_center),
                        axes: [
                            to_world.transform_vector3(p.rotation * Vec3::X * p.radius.x),
                            to_world.transform_vector3(p.rotation * Vec3::Y * p.radius.y),
                            to_world.transform_vector3(p.rotation * Vec3::Z * p.radius.z),
                        ],
                    },
                    |shapes| shapes[i],
                );
                let mut result = PosedGaussian { center, axes, color: p.color, opacity: p.opacity };
                if anchor.triangle != FREE_SPLAT {
                    let old = anchor.triangle.map(|v| self.rest[v as usize]);
                    let new = anchor.triangle.map(|v| current[v as usize]);
                    if old != new {
                        let warp = match (basis(old), basis(new)) {
                            (Some(rest), Some(current)) => current * rest.inverse(),
                            _ => glam::Mat3::IDENTITY,
                        };
                        let shifted = new[0] + warp * (center - old[0]);
                        let transformed = axes.map(|axis| warp * axis);
                        if shifted.is_finite() && transformed.iter().all(|axis| axis.is_finite()) {
                            result.center = shifted;
                            result.axes = transformed;
                        }
                    }
                }
                result
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplatShape {
    pub center: Vec3,
    pub axes: [Vec3; 3],
}

impl SplatShape {
    fn is_finite(self) -> bool {
        self.center.is_finite() && self.axes.iter().all(|axis| axis.is_finite())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PosedGaussian {
    pub center: Vec3,
    pub axes: [Vec3; 3],
    pub color: Vec3,
    pub opacity: f32,
}

impl PosedGaussian {
    pub fn shape(self) -> SplatShape {
        SplatShape { center: self.center, axes: self.axes }
    }

    /// Convert sheared axes to an equivalent rotation and radii. One-sided
    /// Jacobi rotates pairs of columns, preserving A Aᵀ even for very thin
    /// splats. Column lengths are the singular values once orthogonal.
    pub fn bake(self) -> Option<Gaussian> {
        if !self.shape().is_finite() {
            return None;
        }
        let mut axes = self.axes.map(Vec3::as_dvec3);
        for _ in 0..16 {
            let mut changed = false;
            for (i, j) in [(0, 1), (0, 2), (1, 2)] {
                let (a, b) = (axes[i], axes[j]);
                let (aa, bb, ab) = (a.length_squared(), b.length_squared(), a.dot(b));
                if ab.abs() <= 1e-12 * (aa * bb).sqrt() {
                    continue;
                }
                let tau = (bb - aa) / (2.0 * ab);
                let t = tau.signum() / (tau.abs() + tau.hypot(1.0));
                let c = 1.0 / t.hypot(1.0);
                axes[i] = c * (a - t * b);
                axes[j] = c * (b + t * a);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        let lengths = axes.map(DVec3::length);
        if lengths.iter().any(|&r| r == 0.0 || !r.is_finite()) {
            return None;
        }
        let [x, y, mut z] = std::array::from_fn(|i| (axes[i] / lengths[i]).as_vec3());
        if x.dot(y).abs().max(x.dot(z).abs()).max(y.dot(z).abs()) > 1e-5 {
            return None;
        }
        if x.cross(y).dot(z) < 0.0 {
            z = -z;
        }
        let gaussian = Gaussian {
            center: self.center,
            radius: DVec3::from_array(lengths).as_vec3(),
            rotation: Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize(),
            color: self.color,
            opacity: self.opacity,
        };
        gaussian.valid().then_some(gaussian)
    }
}

fn basis([a, b, c]: [Vec3; 3]) -> Option<glam::Mat3> {
    let u = b - a;
    let v = c - a;
    let normal = u.cross(v);
    let area = normal.length();
    if !area.is_finite() || area <= u.length() * v.length() * 1e-5 || area <= 1e-20 {
        return None;
    }
    let basis = glam::Mat3::from_cols(u, v, normal / area.sqrt());
    (basis.determinant() > 0.0).then_some(basis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_rotation_and_radii_preserve_sheared_covariance() {
        let posed = PosedGaussian {
            center: Vec3::ONE,
            axes: [Vec3::new(0.8, -0.2, 0.17), Vec3::new(0.55, 0.4, 0.13), -Vec3::Z * 0.001],
            color: Vec3::Y,
            opacity: 0.35,
        };
        let baked = posed.bake().expect("valid covariance");
        let axes = [
            baked.rotation * Vec3::X * baked.radius.x,
            baked.rotation * Vec3::Y * baked.radius.y,
            baked.rotation * Vec3::Z * baked.radius.z,
        ];
        let covariance = |axes: [Vec3; 3]| {
            let matrix = Mat3::from_cols_array_2d(&axes.map(|axis| axis.to_array()));
            matrix * matrix.transpose()
        };
        assert!(covariance(axes).abs_diff_eq(covariance(posed.axes), 1e-6));
        assert_eq!((baked.center, baked.color, baked.opacity), (posed.center, posed.color, posed.opacity));
        assert!(PosedGaussian { axes: [Vec3::X; 3], ..posed }.bake().is_none());
    }
}
