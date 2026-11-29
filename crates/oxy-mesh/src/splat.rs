//! Reference data for 3D Gaussian captures.
use glam::{Quat, Vec3};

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
    pub fn valid(self) -> bool {
        self.center.is_finite()
            && self.center.abs().max_element() <= 1e8
            && self.radius.is_finite()
            && self.radius.min_element() > 0.0
            && self.radius.max_element() <= 1e6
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
            .map(|anchor| {
                let p = points[anchor.point as usize];
                let center = to_world.transform_point3(p.center - source_center);
                let axes = [
                    to_world.transform_vector3(p.rotation * Vec3::X * p.radius.x),
                    to_world.transform_vector3(p.rotation * Vec3::Y * p.radius.y),
                    to_world.transform_vector3(p.rotation * Vec3::Z * p.radius.z),
                ];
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

#[derive(Clone, Copy, Debug)]
pub struct PosedGaussian {
    pub center: Vec3,
    pub axes: [Vec3; 3],
    pub color: Vec3,
    pub opacity: f32,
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
