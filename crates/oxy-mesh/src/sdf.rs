//! Editable SDF primitive parameters shared by projects and the contourer.

use crate::Aabb;
use glam::{EulerRot, Mat3, Quat, Vec3};

pub const MAX_SHAPES: usize = 16;
pub const MIN_RESOLUTION: u32 = 32;
pub const MAX_RESOLUTION: u32 = 128;
pub const MIN_SIZE: f32 = 0.01;
pub const MAX_SIZE: f32 = 1_000.0;
pub const MAX_POSITION: f32 = 10_000.0;
pub const MAX_BRUSH_STROKES: usize = 64;
pub const MAX_STROKE_POINTS: usize = 256;
pub const MAX_BRUSH_POINTS: usize = 4096;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrushOperation {
    Add,
    Subtract,
    Smooth,
    DepthCarve,
    PaintMask,
    EraseMask,
    ClearMask,
}

impl BrushOperation {
    pub fn is_mask(self) -> bool {
        matches!(self, Self::PaintMask | Self::EraseMask | Self::ClearMask)
    }
}

/// A continuous sweep of a sphere in world space. One point makes a dab.
/// Clear Mask is a history entry with an empty path.
#[derive(Clone, Debug, PartialEq)]
pub struct BrushStroke {
    pub operation: BrushOperation,
    pub radius: f32,
    /// Blend for Add/Carve, strength for Smooth, or depth as a fraction of radius for DepthCarve.
    pub amount: f32,
    pub points: Vec<Vec3>,
}

impl BrushStroke {
    pub fn valid_point(point: Vec3) -> bool {
        point.is_finite() && point.abs().max_element() <= MAX_POSITION + MAX_SIZE
    }

    pub fn clear_mask() -> Self {
        Self { operation: BrushOperation::ClearMask, radius: MIN_SIZE, amount: 0.0, points: Vec::new() }
    }

    pub fn valid(&self) -> bool {
        if self.operation == BrushOperation::ClearMask {
            return self.radius == MIN_SIZE && self.amount == 0.0 && self.points.is_empty();
        }
        (MIN_SIZE..=MAX_SIZE).contains(&self.radius)
            && (0.0..=1.0).contains(&self.amount)
            && (self.operation != BrushOperation::DepthCarve || self.amount > 0.0)
            && (!self.operation.is_mask() || self.amount == 0.0)
            && (1..=MAX_STROKE_POINTS).contains(&self.points.len())
            && self.points.iter().copied().all(Self::valid_point)
            && self.points.windows(2).all(|p| p[0].distance_squared(p[1]) <= (self.radius * 2.001).powi(2))
    }

    pub fn blend_width(&self) -> f32 {
        match self.operation {
            BrushOperation::Add | BrushOperation::Subtract => self.radius * self.amount,
            _ => 0.0,
        }
    }

    pub fn carve_depth(&self) -> Option<f32> {
        (self.operation == BrushOperation::DepthCarve).then_some(self.radius * self.amount)
    }

    pub fn bounds(&self) -> Aabb {
        let points = Aabb::from_points(self.points.iter().copied());
        let reach = Vec3::splat(self.radius + self.blend_width());
        Aabb { min: points.min - reach, max: points.max + reach }
    }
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
