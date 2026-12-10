//! Editable SDF primitive parameters shared by projects and the contourer.

use crate::Aabb;
use glam::{EulerRot, Mat3, Quat, Vec3};

pub const MAX_SHAPES: usize = 16;
pub const MIN_RESOLUTION: u32 = 32;
pub const MAX_RESOLUTION: u32 = 128;
pub const MIN_SIZE: f32 = 0.01;
pub const MAX_SIZE: f32 = 1_000.0;
pub const MAX_POSITION: f32 = 10_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Sphere {
        radius: f32,
    },
    /// Local size and rotation in degrees, applied around X, Y, then Z.
    Box {
        size: Vec3,
        degrees: Vec3,
    },
}

impl Shape {
    pub fn half_size(self) -> Vec3 {
        match self {
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Box { size, .. } => size * 0.5,
        }
    }

    pub fn rotation(self) -> Quat {
        match self {
            Self::Sphere { .. } => Quat::IDENTITY,
            Self::Box { degrees, .. } => {
                let radians = degrees * (std::f32::consts::PI / 180.0);
                Quat::from_euler(EulerRot::ZYX, radians.z, radians.y, radians.x)
            }
        }
    }

    fn valid(self) -> bool {
        let size = match self {
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Box { size, degrees } => {
                if !degrees.is_finite() || degrees.abs().max_element() > 180.0 {
                    return false;
                }
                size
            }
        };
        size.is_finite() && size.min_element() >= MIN_SIZE && size.max_element() <= MAX_SIZE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Add,
    Subtract,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primitive {
    pub shape: Shape,
    pub center: Vec3,
    pub operation: Operation,
}

impl Primitive {
    pub fn valid(self) -> bool {
        self.shape.valid() && self.center.is_finite() && self.center.abs().max_element() <= MAX_POSITION
    }

    pub fn bounds(self) -> Aabb {
        let mut half = self.shape.half_size();
        if matches!(self.shape, Shape::Box { degrees, .. } if degrees != Vec3::ZERO) {
            let axes = Mat3::from_quat(self.shape.rotation());
            half = axes.x_axis.abs() * half.x + axes.y_axis.abs() * half.y + axes.z_axis.abs() * half.z;
        }
        Aabb { min: self.center - half, max: self.center + half }
    }
}
