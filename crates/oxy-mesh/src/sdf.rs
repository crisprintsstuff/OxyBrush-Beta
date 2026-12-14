//! Editable SDF primitive parameters shared by projects and the contourer.

use crate::Aabb;
use glam::{EulerRot, Mat3, Quat, Vec3};

pub const MAX_SHAPES: usize = 16;
pub const MIN_RESOLUTION: u32 = 32;
pub const MAX_RESOLUTION: u32 = 128;
pub const MIN_SIZE: f32 = 0.01;
pub const MAX_SIZE: f32 = 1_000.0;
pub const MAX_POSITION: f32 = 10_000.0;

/// Limit the geometry embedded in an editable mesh-based recipe.
pub const MAX_SOURCE_ELEMENTS: usize = 250_000;

#[derive(Clone, Debug, PartialEq)]
pub struct MeshSource {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    bounds: Aabb,
}

impl MeshSource {
    pub fn new(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> Result<Self, &'static str> {
        if !(4..=MAX_SOURCE_ELEMENTS).contains(&positions.len())
            || !(4..=MAX_SOURCE_ELEMENTS).contains(&triangles.len())
        {
            return Err("Select a closed mesh with at most 250,000 vertices and 250,000 triangles");
        }
        if positions.iter().any(|p| !p.is_finite() || p.abs().max_element() > MAX_POSITION)
            || triangles.iter().flatten().any(|&i| i as usize >= positions.len())
        {
            return Err("The mesh contains invalid positions or faces for SDF conversion");
        }
        let bounds = Aabb::from_points(positions.iter().copied());
        if bounds.extent().min_element() <= 0.0 {
            return Err("The mesh must enclose a volume");
        }
        Ok(Self { positions, triangles, bounds })
    }

    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    pub fn bytes(&self) -> usize {
        std::mem::size_of_val(self.positions()) + std::mem::size_of_val(self.triangles())
    }
}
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
pub enum ChiselProfile {
    Flat,
    VGroove,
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
    Chisel(ChiselProfile),
    HeightAdd,
    Grab,
    AddClay,
}

/// Bound the stretch of a single soft Grab Volume move.
pub const MAX_GRAB_RADIUS_FRACTION: f32 = 0.5;

impl BrushOperation {
    pub fn is_mask(self) -> bool {
        matches!(self, Self::PaintMask | Self::EraseMask | Self::ClearMask)
    }

    pub fn is_additive(self) -> bool {
        matches!(self, Self::Add | Self::HeightAdd | Self::AddClay)
    }
}

/// A continuous sweep in world space. One point makes a dab.
/// Grab stores the original surface hit and its displaced target.
/// Clear Mask is a history entry with an empty path.
#[derive(Clone, Debug, PartialEq)]
pub struct BrushStroke {
    pub operation: BrushOperation,
    /// Radius of the brush, or half the mouth width of a chisel.
    pub radius: f32,
    /// Blend for Add/Carve, strength for Smooth, or the surface limit divided by radius.
    pub amount: f32,
    pub points: Vec<Vec3>,
    /// Outward surface normals at chisel points. Empty for other brushes.
    pub normals: Vec<Vec3>,
}

impl BrushStroke {
    pub fn valid_point(point: Vec3) -> bool {
        point.is_finite() && point.abs().max_element() <= MAX_POSITION + MAX_SIZE
    }

    pub fn new(operation: BrushOperation, radius: f32, amount: f32, points: Vec<Vec3>) -> Self {
        Self { operation, radius, amount, points, normals: Vec::new() }
    }

    pub fn clear_mask() -> Self {
        Self::new(BrushOperation::ClearMask, MIN_SIZE, 0.0, Vec::new())
    }

    /// Reject surface jumps that would turn a chisel through a near reversal.
    pub fn accepts_normal(&self, normal: Vec3) -> bool {
        normal.is_finite()
            && (normal.length_squared() - 1.0).abs() < 1e-3
            && self.normals.last().is_none_or(|previous| previous.dot(normal) >= -0.5)
    }

    pub fn valid(&self) -> bool {
        if self.operation == BrushOperation::ClearMask {
            return self.radius == MIN_SIZE && self.amount == 0.0 && self.points.is_empty() && self.normals.is_empty();
        }
        (MIN_SIZE..=MAX_SIZE).contains(&self.radius)
            && (0.0..=1.0).contains(&self.amount)
            && (self.surface_limit().is_none() || self.amount > 0.0)
            && self.valid_normals()
            && (!self.operation.is_mask() || self.amount == 0.0)
            && (self.operation != BrushOperation::AddClay || self.amount == 0.0)
            && (self.operation != BrushOperation::Grab
                || self.amount == 0.0
                    && matches!(self.points.as_slice(), [start, target]
                        if start.distance_squared(*target) <= (self.radius * (MAX_GRAB_RADIUS_FRACTION + 1e-4)).powi(2)))
            && (1..=MAX_STROKE_POINTS).contains(&self.points.len())
            && self.points.iter().copied().all(Self::valid_point)
            && self.points.windows(2).all(|p| p[0].distance_squared(p[1]) <= (self.radius * 2.001).powi(2))
    }

    fn valid_normals(&self) -> bool {
        if !matches!(self.operation, BrushOperation::Chisel(_)) {
            return self.normals.is_empty();
        }
        self.normals.len() == self.points.len()
            && self.normals.iter().all(|n| n.is_finite() && (n.length_squared() - 1.0).abs() < 1e-3)
            && self.normals.windows(2).all(|n| n[0].dot(n[1]) >= -0.5)
    }

    pub fn blend_width(&self) -> f32 {
        match self.operation {
            BrushOperation::Add | BrushOperation::Subtract => self.radius * self.amount,
            _ => 0.0,
        }
    }

    pub fn surface_limit(&self) -> Option<f32> {
        match self.operation {
            BrushOperation::HeightAdd | BrushOperation::DepthCarve | BrushOperation::Chisel(_) => {
                Some(self.radius * self.amount)
            }
            _ => None,
        }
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
