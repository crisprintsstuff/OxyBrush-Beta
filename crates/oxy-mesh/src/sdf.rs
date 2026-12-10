//! Editable SDF primitive parameters shared by projects and the contourer.

use crate::Aabb;
use glam::Vec3;

pub const MAX_SHAPES: usize = 16;
pub const MIN_RESOLUTION: u32 = 32;
pub const MAX_RESOLUTION: u32 = 128;
pub const MIN_SIZE: f32 = 0.01;
pub const MAX_SIZE: f32 = 1_000.0;
pub const MAX_POSITION: f32 = 10_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Sphere { radius: f32 },
    Box { size: Vec3 },
}

impl Shape {
    fn half_size(self) -> Vec3 {
        match self {
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Box { size } => size * 0.5,
        }
    }

    fn valid(self) -> bool {
        let size = match self {
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Box { size } => size,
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
        let half = self.shape.half_size();
        Aabb { min: self.center - half, max: self.center + half }
    }
}
