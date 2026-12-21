//! Editable SDF primitive parameters shared by projects and the contourer.

use crate::Aabb;
use crate::symmetry::Axis;
use glam::{EulerRot, Mat3, Quat, Vec3};

mod appearance;
mod array;
pub use array::{ArraySpace, ExpandedStack, LinearArray};
mod operand_symmetry;
mod spline;
pub use appearance::{OperandStyle, OperandStyles};
pub use operand_symmetry::{MAX_RADIAL_REPETITIONS, MAX_SYMMETRY_EVALUATIONS, OperandSymmetry};
pub use spline::{
    MAX_SPLINE_CONTROLS, MAX_SPLINE_SAMPLES, SplineControl, SplinePoints, spline_distance, tapered_spline_distance,
};

/// Expanded primitive slots including disabled rows and Color only operands.
pub const MAX_SHAPES: usize = 64;
/// Independent limit per linear array, including the original.
pub const MAX_ARRAY_COUNT: u8 = 16;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeProfile {
    Fillet,
    Chamfer,
}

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
    /// Capped cylinder with its axis along local Y.
    Cylinder {
        radius: f32,
        height: f32,
        degrees: Vec3,
    },
    /// Straight cylinder with rounded or chamfered cap rims.
    ProfiledCylinder {
        radius: f32,
        height: f32,
        profile: EdgeProfile,
        width: f32,
        degrees: Vec3,
    },
    /// Closed frustum along local Y. Either end may narrow to a point.
    TaperedCylinder {
        bottom_radius: f32,
        top_radius: f32,
        height: f32,
        degrees: Vec3,
    },
    /// A round, continuous sweep through shape-space controls.
    Spline {
        controls: SplinePoints,
        radius: f32,
        degrees: Vec3,
    },
    /// A sphere swept along local Y. Length is the straight section.
    Capsule {
        radius: f32,
        length: f32,
        degrees: Vec3,
    },
    /// Outer dimensions and an inset corner radius.
    RoundedBox {
        size: Vec3,
        rounding: f32,
        degrees: Vec3,
    },
    /// Outer dimensions and equal chamfer setbacks on adjoining faces.
    ChamferedBox {
        size: Vec3,
        width: f32,
        degrees: Vec3,
    },
}

impl Shape {
    pub fn half_size(self) -> Vec3 {
        match self {
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Spline { controls, radius, .. } => controls.half_size() + controls.max_radius(radius),
            Self::Box { size, .. } | Self::RoundedBox { size, .. } | Self::ChamferedBox { size, .. } => size * 0.5,
            Self::Cylinder { radius, height, .. } | Self::ProfiledCylinder { radius, height, .. } => {
                Vec3::new(radius, height * 0.5, radius)
            }
            Self::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                let radius = bottom_radius.max(top_radius);
                Vec3::new(radius, height * 0.5, radius)
            }
            Self::Capsule { radius, length, .. } => Vec3::new(radius, radius + length * 0.5, radius),
        }
    }

    pub fn degrees(self) -> Vec3 {
        match self {
            Self::Sphere { .. } => Vec3::ZERO,
            Self::Box { degrees, .. }
            | Self::Cylinder { degrees, .. }
            | Self::TaperedCylinder { degrees, .. }
            | Self::ProfiledCylinder { degrees, .. }
            | Self::ChamferedBox { degrees, .. }
            | Self::Spline { degrees, .. }
            | Self::Capsule { degrees, .. }
            | Self::RoundedBox { degrees, .. } => degrees,
        }
    }

    pub fn degrees_mut(&mut self) -> Option<&mut Vec3> {
        match self {
            Self::Sphere { .. } => None,
            Self::Box { degrees, .. }
            | Self::Cylinder { degrees, .. }
            | Self::TaperedCylinder { degrees, .. }
            | Self::ProfiledCylinder { degrees, .. }
            | Self::ChamferedBox { degrees, .. }
            | Self::Spline { degrees, .. }
            | Self::Capsule { degrees, .. }
            | Self::RoundedBox { degrees, .. } => Some(degrees),
        }
    }

    pub fn rotation(self) -> Quat {
        rotation(self.degrees())
    }

    fn valid(self) -> bool {
        let degrees = self.degrees();
        if !degrees.is_finite() || degrees.abs().max_element() > 180.0 {
            return false;
        }
        let size = match self {
            Self::Spline { controls, radius, .. } => {
                return controls.valid() && (MIN_SIZE..=MAX_SIZE).contains(&radius);
            }
            Self::Sphere { radius } => Vec3::splat(radius),
            Self::Box { size, .. } => size,
            Self::Cylinder { radius, height, .. } => Vec3::new(radius, height, radius),
            Self::ProfiledCylinder { radius, height, width, .. } => {
                if !(0.0..=radius.min(height * 0.5)).contains(&width) {
                    return false;
                }
                Vec3::new(radius, height, radius)
            }
            Self::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                return (0.0..=MAX_SIZE).contains(&bottom_radius)
                    && (0.0..=MAX_SIZE).contains(&top_radius)
                    && bottom_radius.max(top_radius) >= MIN_SIZE
                    && (MIN_SIZE..=MAX_SIZE).contains(&height);
            }
            Self::Capsule { radius, length, .. } => {
                return (MIN_SIZE..=MAX_SIZE).contains(&radius) && (0.0..=MAX_SIZE).contains(&length);
            }
            Self::RoundedBox { size, rounding, .. } | Self::ChamferedBox { size, width: rounding, .. } => {
                if !(0.0..=size.min_element() * 0.5).contains(&rounding) {
                    return false;
                }
                size
            }
        };
        size.is_finite() && size.min_element() >= MIN_SIZE && size.max_element() <= MAX_SIZE
    }
}

/// Scale a valid pair of cylinder radii together to preserve the taper and
/// any zero-radius tip. Limit the larger radius to the editable size range.
pub fn scale_cylinder_radii(bottom: &mut f32, top: &mut f32, factor: f32) {
    if factor == 1.0 {
        return;
    }
    let largest = bottom.max(*top);
    let scaled = (largest * factor).clamp(MIN_SIZE, MAX_SIZE);
    *bottom = (*bottom / largest) * scaled;
    *top = (*top / largest) * scaled;
}

fn rotation(degrees: Vec3) -> Quat {
    let radians = degrees * (std::f32::consts::PI / 180.0);
    Quat::from_euler(EulerRot::ZYX, radians.z, radians.y, radians.x)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Add,
    Subtract,
    Intersect,
    /// Raise the preceding field inside the operand by up to this many model units.
    Emboss {
        height: f32,
    },
    /// Cut into the preceding field inside the operand by up to this many model units.
    Engrave {
        depth: f32,
    },
    /// Subtract the operand expanded by this clearance in model units.
    Push {
        clearance: f32,
    },
    /// Cut a socket around the operand and retain the operand as an insert.
    /// Gap is measured in model units. Zero gap produces a hard union.
    RetainedPush {
        gap: f32,
    },
    /// Hollow the preceding field inward by this wall thickness in model units.
    /// Zero thickness leaves the field unchanged.
    Shell {
        thickness: f32,
    },
}

impl Operation {
    pub const fn is_relief(self) -> bool {
        matches!(self, Self::Emboss { .. } | Self::Engrave { .. })
    }

    /// Maximum displacement in model units. Boolean operations return zero.
    pub const fn relief_amount(self) -> f32 {
        match self {
            Self::Emboss { height } => height,
            Self::Engrave { depth } => depth,
            _ => 0.0,
        }
    }

    /// Outward operand offset for Push, in model units.
    pub const fn clearance(self) -> f32 {
        match self {
            Self::Push { clearance } => clearance,
            _ => 0.0,
        }
    }

    /// The operation's distance parameter for recipe and preview data.
    pub const fn distance_parameter(self) -> f32 {
        match self {
            Self::Push { clearance } => clearance,
            Self::RetainedPush { gap } => gap,
            Self::Shell { thickness } => thickness,
            _ => self.relief_amount(),
        }
    }

    pub fn valid(self) -> bool {
        match self {
            Self::Push { clearance } | Self::RetainedPush { gap: clearance } => {
                clearance.is_finite() && clearance >= 0.0
            }
            _ => (0.0..=MAX_SIZE).contains(&self.distance_parameter()),
        }
    }

    fn scaled(self, scale: f32) -> Self {
        match self {
            Self::Emboss { height } => Self::Emboss { height: height * scale },
            Self::Engrave { depth } => Self::Engrave { depth: depth * scale },
            // A clearance at this limit already removes every supported shape.
            Self::Push { clearance } => Self::Push { clearance: (clearance * scale).min(f32::MAX) },
            Self::RetainedPush { gap } => Self::RetainedPush { gap: (gap * scale).min(f32::MAX) },
            Self::Shell { thickness } => Self::Shell { thickness: thickness * scale },
            _ => self,
        }
    }

    /// Whether this operation can produce a solid from an empty field.
    pub const fn seeds_surface(self) -> bool {
        matches!(self, Self::Add | Self::RetainedPush { .. })
    }

    fn grows_surface(self) -> bool {
        self.seeds_surface() || matches!(self, Self::Emboss { height } if height > 0.0)
    }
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

/// Surface profile for a nonzero Boolean blend width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlendProfile {
    #[default]
    Smooth,
    Chamfer,
}

impl BlendProfile {
    fn bound_growth(self, width: f32) -> f32 {
        match self {
            Self::Smooth => width * 0.25,
            Self::Chamfer => width * 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primitive {
    pub shape: Shape,
    pub center: Vec3,
    /// Positive XYZ factors in shape space, applied before rotation and translation.
    pub local_scale: Vec3,
    pub operation: Operation,
    /// Smoothing width in model units. Zero gives a hard Boolean.
    pub blend: f32,
    pub blend_profile: BlendProfile,
    pub symmetry: OperandSymmetry,
    pub array: Option<LinearArray>,
    pub enabled: bool,
}

impl Primitive {
    pub const LOCAL_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.05..=20.0;

    pub fn new(shape: Shape, center: Vec3, operation: Operation) -> Self {
        Self {
            shape,
            center,
            local_scale: Vec3::ONE,
            operation,
            blend: 0.0,
            blend_profile: BlendProfile::Smooth,
            symmetry: OperandSymmetry::None,
            array: None,
            enabled: true,
        }
    }

    /// Set local factors. `valid` checks that all three factors are supported.
    pub fn with_local_scale(mut self, scale: Vec3) -> Self {
        self.local_scale = scale;
        self
    }

    pub fn with_array(mut self, array: LinearArray) -> Self {
        self.array = Some(array);
        self
    }

    pub fn with_symmetry(mut self, symmetry: OperandSymmetry) -> Self {
        self.symmetry = symmetry;
        self
    }

    pub fn valid(self) -> bool {
        self.shape.valid()
            && self.operation.valid()
            && self.center.is_finite()
            && self.center.abs().max_element() <= MAX_POSITION
            && self.local_scale.to_array().into_iter().all(|factor| Self::LOCAL_SCALE_RANGE.contains(&factor))
            && self.symmetry.valid()
            && self.array.is_none_or(|a| a.allowed(self.operation))
            && (0.0..=MAX_SIZE).contains(&self.blend)
    }

    pub fn bounds(self) -> Aabb {
        let rotation = if self.shape.degrees() == Vec3::ZERO { Quat::IDENTITY } else { self.shape.rotation() };
        self.bounds_with_rotation(rotation)
    }

    pub fn bounds_with_rotation(self, rotation: Quat) -> Aabb {
        if self.array.is_some() {
            return LinearArray::offsets(self.array, rotation).fold(Aabb::EMPTY, |bounds, offset| {
                let copy = Self { center: self.center + offset, array: None, ..self };
                bounds.union(&copy.symmetry.bounds(copy.base_bounds(rotation), Vec3::ZERO))
            });
        }
        self.symmetry.bounds(self.base_bounds(rotation), Vec3::ZERO)
    }

    fn base_bounds(self, rotation: Quat) -> Aabb {
        let mut half = self.local_half_size();
        if rotation != Quat::IDENTITY {
            let axes = Mat3::from_quat(rotation);
            half = axes.x_axis.abs() * half.x + axes.y_axis.abs() * half.y + axes.z_axis.abs() * half.z;
        }
        expand(Aabb { min: self.center - half, max: self.center + half }, self.operation.clearance())
    }

    /// Bounding box half-extents after scaling, along the original shape axes.
    pub fn local_half_size(self) -> Vec3 {
        self.shape.half_size() * self.local_scale
    }

    pub fn prepare_local_scale(self) -> PreparedLocalScale {
        let minimum = self.local_scale.min_element();
        let maximum = self.local_scale.max_element();
        PreparedLocalScale {
            inverse: self.local_scale.recip(),
            minimum,
            scaled_half_size: (minimum != maximum).then(|| self.local_half_size()),
        }
    }
}

/// Common CPU and preview parameters for a validated local scaling transform.
#[derive(Clone, Copy, Debug)]
pub struct PreparedLocalScale {
    pub inverse: Vec3,
    /// The minimum axis factor converts a shape-space field into a conservative model-space field.
    pub minimum: f32,
    /// For non-uniform scaling, the enclosing box also provides a model-space lower bound.
    pub scaled_half_size: Option<Vec3>,
}

impl Default for PreparedLocalScale {
    fn default() -> Self {
        Self { inverse: Vec3::ONE, minimum: 1.0, scaled_half_size: None }
    }
}

/// A conservative bound for the stack's surface. A blended Add can lower the
/// field and extend the surface beyond the operands. Keep earlier additive
/// bounds even after cutters, since subsequent blends can use that field.
pub fn primitive_bounds(primitives: &[Primitive], mut bounds: Aabb) -> Aabb {
    if primitives.iter().any(|p| p.array.is_some()) {
        return Stack::flat(primitives).prepare(Vec3::ZERO).bounds(bounds);
    }
    let mut growth = 0.0;
    for p in primitives.iter().filter(|p| p.enabled && p.operation.grows_surface()) {
        grow_stack_bounds(&mut bounds, &mut growth, p.bounds(), p.operation, p.blend_profile.bound_growth(p.blend));
    }
    expand(bounds, growth)
}

fn expand(bounds: Aabb, amount: f32) -> Aabb {
    if bounds.is_empty() || amount == 0.0 {
        return bounds;
    }
    let limit = Vec3::splat(f32::MAX);
    let delta = Vec3::splat(amount);
    Aabb { min: (bounds.min - delta).max(-limit), max: (bounds.max + delta).min(limit) }
}

fn grow_stack_bounds(bounds: &mut Aabb, growth: &mut f32, operand: Aabb, operation: Operation, join_growth: f32) {
    match operation {
        Operation::Add => {
            if !bounds.is_empty() {
                *growth += join_growth;
            }
            *bounds = bounds.union(&operand);
        }
        Operation::RetainedPush { .. } => {
            // Socket blending only removes material. The retained insert
            // contributes its own bounds without any blend expansion.
            *bounds = bounds.union(&operand);
        }
        Operation::Emboss { height } if height > 0.0 && !bounds.is_empty() => {
            // The relief is limited both by the preceding field offset and
            // by the blended union. Intersect their enclosing boxes.
            let base = expand(*bounds, *growth);
            let offset = expand(base, height);
            let union = expand(base.union(&operand), join_growth);
            *bounds = Aabb { min: offset.min.max(union.min), max: offset.max.min(union.max) };
            *growth = 0.0;
        }
        _ => {}
    }
}

/// A contiguous, non-nested span of shapes in an editable stack.
/// Child positions use the original recipe coordinates around `pivot`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Group {
    pub start: usize,
    pub count: usize,
    pub pivot: Vec3,
    pub center: Vec3,
    pub degrees: Vec3,
    pub scale: f32,
    pub operation: Operation,
    pub blend: f32,
    pub blend_profile: BlendProfile,
    pub symmetry: OperandSymmetry,
    pub array: Option<LinearArray>,
    pub enabled: bool,
}

impl Group {
    pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.05..=20.0;

    pub fn new(start: usize, count: usize, pivot: Vec3) -> Self {
        Self {
            start,
            count,
            pivot,
            center: pivot,
            degrees: Vec3::ZERO,
            scale: 1.0,
            operation: Operation::Add,
            blend: 0.0,
            blend_profile: BlendProfile::Smooth,
            symmetry: OperandSymmetry::None,
            array: None,
            enabled: true,
        }
    }

    pub fn range(self) -> std::ops::Range<usize> {
        self.start..self.start.saturating_add(self.count)
    }

    pub fn with_array(mut self, array: LinearArray) -> Self {
        self.array = Some(array);
        self
    }

    pub fn with_symmetry(mut self, symmetry: OperandSymmetry) -> Self {
        self.symmetry = symmetry;
        self
    }

    pub fn rotation(self) -> Quat {
        rotation(self.degrees)
    }

    pub fn to_world(self, point: Vec3) -> Vec3 {
        if self.degrees == Vec3::ZERO && self.scale == 1.0 {
            point + (self.center - self.pivot)
        } else {
            self.center + self.rotation() * ((point - self.pivot) * self.scale)
        }
    }

    pub fn transform_shape(self, p: Primitive) -> (Primitive, Quat) {
        let shape = match p.shape {
            Shape::Sphere { radius } => Shape::Sphere { radius: radius * self.scale },
            Shape::Box { size, degrees } => Shape::Box { size: size * self.scale, degrees },
            Shape::Cylinder { radius, height, degrees } => {
                Shape::Cylinder { radius: radius * self.scale, height: height * self.scale, degrees }
            }
            Shape::ProfiledCylinder { radius, height, profile, width, degrees } => Shape::ProfiledCylinder {
                radius: radius * self.scale,
                height: height * self.scale,
                profile,
                width: width * self.scale,
                degrees,
            },
            Shape::ChamferedBox { size, width, degrees } => {
                Shape::ChamferedBox { size: size * self.scale, width: width * self.scale, degrees }
            }
            Shape::TaperedCylinder { bottom_radius, top_radius, height, degrees } => Shape::TaperedCylinder {
                bottom_radius: bottom_radius * self.scale,
                top_radius: top_radius * self.scale,
                height: height * self.scale,
                degrees,
            },
            Shape::Spline { mut controls, radius, degrees } => {
                controls.scale_by(self.scale);
                Shape::Spline { controls, radius: radius * self.scale, degrees }
            }
            Shape::Capsule { radius, length, degrees } => {
                Shape::Capsule { radius: radius * self.scale, length: length * self.scale, degrees }
            }
            Shape::RoundedBox { size, rounding, degrees } => {
                Shape::RoundedBox { size: size * self.scale, rounding: rounding * self.scale, degrees }
            }
        };
        let rotation = if matches!(shape, Shape::Sphere { .. })
            && p.local_scale.min_element() == p.local_scale.max_element()
            && p.array.is_none()
        {
            Quat::IDENTITY
        } else if self.degrees == Vec3::ZERO {
            p.shape.rotation()
        } else {
            (self.rotation() * p.shape.rotation()).normalize()
        };
        (
            Primitive {
                shape,
                center: self.to_world(p.center),
                operation: p.operation.scaled(self.scale),
                blend: p.blend * self.scale,
                ..p
            },
            rotation,
        )
    }

    pub fn bounds(self, members: &[Primitive]) -> Aabb {
        if self.array.is_some() || members.iter().any(|p| p.array.is_some()) {
            let groups = [Self { start: 0, count: members.len(), ..self }];
            let stack = Stack { primitives: members, groups: &groups };
            let Ok(expanded) = stack.expand_arrays(OperandMirrors::default(), &OperandStyles::default()) else {
                return Aabb::EMPTY;
            };
            return expanded
                .groups
                .iter()
                .fold(Aabb::EMPTY, |bounds, g| bounds.union(&g.bounds(&expanded.primitives[g.range()])));
        }
        let bounds = members.iter().fold(Aabb::EMPTY, |bounds, &p| {
            let (p, rotation) = self.transform_shape(p);
            bounds.union(&p.bounds_with_rotation(rotation))
        });
        self.symmetry.bounds(expand(bounds, self.operation.clearance()), Vec3::ZERO)
    }

    fn valid(self) -> bool {
        [self.pivot, self.center].iter().all(|p| p.is_finite() && p.abs().max_element() <= MAX_POSITION)
            && self.degrees.is_finite()
            && self.degrees.abs().max_element() <= 180.0
            && Self::SCALE_RANGE.contains(&self.scale)
            && self.operation.valid()
            && self.symmetry.valid()
            && self.array.is_none_or(|a| a.allowed(self.operation))
            && (0.0..=MAX_SIZE).contains(&self.blend)
    }
}

#[derive(Clone, Copy)]
pub struct Stack<'a> {
    pub primitives: &'a [Primitive],
    pub groups: &'a [Group],
}

/// One world-origin mirror plane per source operand. Entries follow the
/// original stack indices, including disabled operands.
#[derive(Clone, Copy)]
pub struct OperandMirrors {
    pub shapes: [Option<Axis>; MAX_SHAPES],
    pub groups: [Option<Axis>; MAX_SHAPES],
}

impl Default for OperandMirrors {
    fn default() -> Self {
        Self { shapes: [None; MAX_SHAPES], groups: [None; MAX_SHAPES] }
    }
}

impl OperandMirrors {
    pub fn is_empty(&self) -> bool {
        self.shapes.iter().chain(&self.groups).all(Option::is_none)
    }
}

impl<'a> Stack<'a> {
    pub const fn flat(primitives: &'a [Primitive]) -> Self {
        Self { primitives, groups: &[] }
    }

    pub fn valid(self) -> bool {
        self.valid_with_mirrors(&OperandMirrors::default())
    }

    /// Apply the same evaluation budget when existing clients use legacy mirrors.
    pub fn valid_with_mirrors(self, mirrors: &OperandMirrors) -> bool {
        if self.has_arrays() {
            return self.expand_arrays(*mirrors, &OperandStyles::default()).is_ok();
        }
        self.valid_rows() && self.symmetry_evaluations(mirrors) <= MAX_SYMMETRY_EVALUATIONS
    }

    fn valid_rows(self) -> bool {
        let mut after = 0;
        self.primitives.len() <= MAX_SHAPES
            && self.primitives.iter().all(|p| p.valid())
            && self.groups.len() <= self.primitives.len()
            && self.groups.iter().all(|g| {
                let range = g.range();
                let valid =
                    g.valid() && !range.is_empty() && range.start >= after && range.end <= self.primitives.len();
                after = range.end;
                valid
            })
    }

    fn symmetry_evaluations(self, mirrors: &OperandMirrors) -> usize {
        let copies = |range: std::ops::Range<usize>| {
            range
                .filter(|&i| self.primitives[i].enabled)
                .map(|i| usize::from(self.primitives[i].symmetry.with_legacy(mirrors.shapes[i]).copies()))
                .sum::<usize>()
        };
        let mut next = 0;
        let mut total = 0;
        for (i, group) in self.groups.iter().enumerate() {
            total += copies(next..group.start);
            if group.enabled {
                total += copies(group.range()) * usize::from(group.symmetry.with_legacy(mirrors.groups[i]).copies());
            }
            next = group.range().end;
        }
        total + copies(next..self.primitives.len())
    }

    /// Transform child shapes and their blends once for both evaluators.
    /// Each compiled group is a span in the enabled shape list.
    pub fn prepare(self, origin: Vec3) -> PreparedStack {
        self.prepare_with_mirrors(origin, OperandMirrors::default())
    }

    pub fn prepare_with_mirrors(self, origin: Vec3, mirrors: OperandMirrors) -> PreparedStack {
        self.prepare_with_styles(origin, mirrors, &OperandStyles::default())
    }

    pub fn prepare_with_styles(self, origin: Vec3, mirrors: OperandMirrors, styles: &OperandStyles) -> PreparedStack {
        if self.has_arrays() {
            return match self.expand_arrays(mirrors, styles) {
                Ok(expanded) => expanded.stack().prepare_rows(origin, OperandMirrors::default(), &expanded.styles),
                Err(_) => Stack::flat(&[]).prepare_rows(origin, mirrors, styles),
            };
        }
        self.prepare_rows(origin, mirrors, styles)
    }

    fn prepare_rows(self, origin: Vec3, mirrors: OperandMirrors, styles: &OperandStyles) -> PreparedStack {
        let mut prepared = PreparedStack {
            shapes: Vec::with_capacity(self.primitives.len()),
            groups: Vec::new(),
            mirrors: [None; MAX_SHAPES],
            styles: [OperandStyle::default(); MAX_SHAPES],
            splines: std::array::from_fn(|_| None),
            spline_radii: std::array::from_fn(|_| None),
            local_scales: [PreparedLocalScale::default(); MAX_SHAPES],
            origin,
        };
        let flat = |prepared: &mut PreparedStack, range| {
            for index in range {
                let mut p: Primitive = self.primitives[index];
                if p.enabled {
                    let inverse = (p.shape.degrees() != Vec3::ZERO).then(|| p.shape.rotation().conjugate());
                    p.symmetry = p.symmetry.with_legacy(mirrors.shapes[index]);
                    prepared.mirrors[prepared.shapes.len()] = p.symmetry.mirror_axis();
                    prepared.styles[prepared.shapes.len()] = styles.shapes[index];
                    prepared.push_shape(Primitive { center: p.center - origin, ..p }, inverse);
                }
            }
        };
        let mut next = 0;
        for (group_index, &group) in self.groups.iter().enumerate() {
            flat(&mut prepared, next..group.start);
            next = group.range().end;
            if !group.enabled {
                continue;
            }
            let start = prepared.shapes.len();
            let members = group
                .range()
                .filter(|&i| self.primitives[i].enabled)
                .skip_while(|&i| !self.primitives[i].operation.seeds_surface() || styles.shapes[i].paint_only);
            for index in members {
                let (mut p, rotation) = group.transform_shape(self.primitives[index]);
                p.symmetry = p.symmetry.with_legacy(mirrors.shapes[index]);
                prepared.mirrors[prepared.shapes.len()] = p.symmetry.mirror_axis();
                prepared.styles[prepared.shapes.len()] = styles.shapes[index];
                prepared.push_shape(Primitive { center: p.center - origin, ..p }, Some(rotation.conjugate()));
            }
            let end = prepared.shapes.len();
            if start != end {
                let symmetry = group.symmetry.with_legacy(mirrors.groups[group_index]);
                prepared.groups.push(PreparedGroup {
                    start,
                    end,
                    operation: group.operation,
                    blend: group.blend,
                    blend_profile: group.blend_profile,
                    mirror: symmetry.mirror_axis(),
                    symmetry,
                    style: styles.groups[group_index],
                });
            }
        }
        flat(&mut prepared, next..self.primitives.len());
        prepared
    }

    pub fn bounds(self, base: Aabb) -> Aabb {
        if self.groups.is_empty() {
            return primitive_bounds(self.primitives, base);
        }
        self.prepare(Vec3::ZERO).bounds(base)
    }
}

pub struct PreparedStack {
    /// Model-space shapes translated by the sampling origin, with inverse rotations.
    pub shapes: Vec<(Primitive, Option<Quat>)>,
    pub groups: Vec<PreparedGroup>,
    pub mirrors: [Option<Axis>; MAX_SHAPES],
    pub styles: [OperandStyle; MAX_SHAPES],
    pub splines: [Option<Vec<Vec3>>; MAX_SHAPES],
    /// Per-sample radii for non-uniform profiles, paired with `splines`.
    pub spline_radii: [Option<Vec<f32>>; MAX_SHAPES],
    pub local_scales: [PreparedLocalScale; MAX_SHAPES],
    origin: Vec3,
}

pub struct PreparedGroup {
    pub start: usize,
    pub end: usize,
    pub operation: Operation,
    pub blend: f32,
    pub blend_profile: BlendProfile,
    pub mirror: Option<Axis>,
    pub symmetry: OperandSymmetry,
    pub style: OperandStyle,
}

impl PreparedStack {
    fn push_shape(&mut self, p: Primitive, inverse: Option<Quat>) {
        self.local_scales[self.shapes.len()] = p.prepare_local_scale();
        if let Shape::Spline { controls, radius, .. } = p.shape {
            let (points, radii) = controls.sweep_samples(radius);
            self.splines[self.shapes.len()] = Some(points);
            self.spline_radii[self.shapes.len()] = radii;
        }
        self.shapes.push((p, inverse));
    }

    /// Reflect a sample in a world-origin plane, accounting for the sampling origin.
    pub fn reflect(&self, p: Vec3, axis: Axis) -> Vec3 {
        p - (2.0 * (p + self.origin)) * axis.vector()
    }

    pub fn symmetry_sample(&self, symmetry: OperandSymmetry, p: Vec3, copy: u8) -> Vec3 {
        symmetry.sample(p, self.origin, copy)
    }

    pub fn bounds(&self, mut bounds: Aabb) -> Aabb {
        let mut next = 0;
        let mut growth = 0.0;
        let shape_bounds = |range: std::ops::Range<usize>, mut bounds: Aabb, growth: &mut f32| {
            for index in range.filter(|&i| !self.styles[i].paint_only && self.shapes[i].0.operation.grows_surface()) {
                let (p, inverse) = self.shapes[index];
                let shape = p.base_bounds(inverse.map_or(Quat::IDENTITY, |q| q.conjugate()));
                let shape = p.symmetry.bounds(shape, self.origin);
                grow_stack_bounds(&mut bounds, growth, shape, p.operation, p.blend_profile.bound_growth(p.blend));
            }
            bounds
        };
        for group in &self.groups {
            bounds = shape_bounds(next..group.start, bounds, &mut growth);
            next = group.end;
            if !group.style.paint_only && group.operation.grows_surface() {
                let mut local_growth = 0.0;
                let local = shape_bounds(group.start..group.end, Aabb::EMPTY, &mut local_growth);
                let operand = group.symmetry.bounds(expand(local, local_growth), self.origin);
                grow_stack_bounds(
                    &mut bounds,
                    &mut growth,
                    operand,
                    group.operation,
                    group.blend_profile.bound_growth(group.blend),
                );
            }
        }
        bounds = shape_bounds(next..self.shapes.len(), bounds, &mut growth);
        expand(bounds, growth)
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn retained_push_validates_gap_and_adds_only_the_insert_to_bounds() {
        let ball = Shape::Sphere { radius: 0.5 };
        let insert = Primitive { blend: 1.0, ..Primitive::new(ball, Vec3::X, Operation::RetainedPush { gap: 4.0 }) };
        let stack = Stack::flat(std::slice::from_ref(&insert));
        assert!(stack.valid());
        assert_eq!(stack.bounds(Aabb::EMPTY), insert.bounds());
        assert_eq!(stack.bounds(Aabb::EMPTY).max.x, 1.5);
        for gap in [-0.1, f32::NAN, f32::INFINITY] {
            assert!(!Operation::RetainedPush { gap }.valid());
        }

        let groups = [Group { scale: 1.5, ..Group::new(0, 1, Vec3::ZERO) }];
        let stack = Stack { primitives: &[insert], groups: &groups };
        let prepared = stack.prepare(Vec3::ZERO);
        assert_eq!(prepared.shapes[0].0.operation, Operation::RetainedPush { gap: 6.0 });
        assert_eq!(prepared.bounds(Aabb::EMPTY).max.x, 2.25);
    }

    #[test]
    fn local_scale_is_validated_and_precedes_primitive_and_group_rotation() {
        let cylinder = Primitive::new(
            Shape::Cylinder { radius: 0.5, height: 2.0, degrees: Vec3::Z * 90.0 },
            Vec3::X,
            Operation::Add,
        );
        assert_eq!(cylinder.local_scale, Vec3::ONE);
        for scale in [Vec3::ZERO, Vec3::new(1.0, -1.0, 1.0), Vec3::NAN, Vec3::splat(0.049), Vec3::splat(20.01)] {
            assert!(!cylinder.with_local_scale(scale).valid());
        }
        let cylinder = cylinder.with_local_scale(Vec3::new(2.0, 0.5, 0.8));
        assert!(cylinder.valid());
        assert_eq!(cylinder.local_half_size(), Vec3::new(1.0, 0.5, 0.4));
        assert!(cylinder.bounds().extent().abs_diff_eq(Vec3::new(1.0, 2.0, 0.8), 1e-5));

        let group = Group { degrees: Vec3::Y * 90.0, scale: 1.5, ..Group::new(0, 1, Vec3::ZERO) };
        let (world, rotation) = group.transform_shape(cylinder);
        assert_eq!(world.local_scale, cylinder.local_scale);
        assert!(group.bounds(&[cylinder]).extent().abs_diff_eq(Vec3::new(1.2, 3.0, 1.5), 1e-5));
        assert!(world.bounds_with_rotation(rotation).center().abs_diff_eq(group.to_world(Vec3::X), 1e-5));

        let ellipsoid = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add)
            .with_local_scale(Vec3::new(2.0, 0.5, 1.0));
        assert!(group.bounds(&[ellipsoid]).extent().abs_diff_eq(Vec3::new(1.5, 0.75, 3.0), 1e-5));
    }

    #[test]
    fn shell_preserves_bounds_and_scales_only_member_thickness() {
        let shape = Shape::Sphere { radius: 1.0 };
        let body = Primitive::new(shape, Vec3::ZERO, Operation::Add);
        let shell = Primitive::new(shape, Vec3::X * 4.0, Operation::Shell { thickness: 0.25 });
        assert_eq!(Stack::flat(&[body, shell]).bounds(Aabb::EMPTY), body.bounds());
        assert!(Stack::flat(&[shell]).bounds(Aabb::EMPTY).is_empty());
        assert!(Operation::Shell { thickness: 0.0 }.valid());
        for thickness in [f32::NAN, f32::INFINITY, -0.01, MAX_SIZE + 1.0] {
            assert!(!Operation::Shell { thickness }.valid());
        }

        let group =
            Group { scale: 2.0, operation: Operation::Shell { thickness: 0.3 }, ..Group::new(1, 2, Vec3::ZERO) };
        let stack = Stack { primitives: &[body, body, shell], groups: &[group] };
        let prepared = stack.prepare(Vec3::ZERO);
        assert_eq!(prepared.groups[0].operation, group.operation);
        assert_eq!(prepared.shapes[2].0.operation, Operation::Shell { thickness: 0.5 });
        assert_eq!(prepared.bounds(Aabb::EMPTY), body.bounds());
    }

    #[test]
    fn push_expands_operand_bounds_without_growing_the_stack() {
        let ball = Shape::Sphere { radius: 1.0 };
        let body = Primitive::new(ball, Vec3::ZERO, Operation::Add);
        let push = Primitive::new(ball, Vec3::X, Operation::Push { clearance: 0.25 });
        assert_eq!(push.bounds().max, Vec3::new(2.25, 1.25, 1.25));
        assert_eq!(Stack::flat(&[body, push]).bounds(Aabb::EMPTY), body.bounds());
        assert!(Stack::flat(&[push]).bounds(Aabb::EMPTY).is_empty());
        for clearance in [f32::NAN, f32::INFINITY, -0.1] {
            assert!(!Operation::Push { clearance }.valid());
        }
        assert!(Operation::Push { clearance: 0.0 }.valid());

        let group = Group { scale: 2.0, operation: Operation::Push { clearance: 0.4 }, ..Group::new(1, 2, Vec3::X) };
        let shapes = [body, body, push];
        let groups = [group];
        let stack = Stack { primitives: &shapes, groups: &groups };
        let prepared = stack.prepare(Vec3::ZERO);
        assert_eq!(prepared.groups[0].operation, group.operation);
        assert_eq!(prepared.shapes[2].0.operation, Operation::Push { clearance: 0.5 });
        assert_eq!(prepared.bounds(Aabb::EMPTY), body.bounds());
    }

    #[test]
    fn relief_bounds_cap_growth_and_groups_scale_only_child_displacements() {
        let sphere = Shape::Sphere { radius: 1.0 };
        let solid = Primitive::new(sphere, Vec3::ZERO, Operation::Add);
        let stamp = Primitive::new(sphere, Vec3::X, Operation::Emboss { height: 0.25 });
        let bounds = Stack::flat(&[solid, stamp]).bounds(Aabb::EMPTY);
        assert_eq!(bounds.min, -Vec3::ONE);
        assert_eq!(bounds.max, Vec3::ONE + Vec3::X * 0.25);
        assert!(Stack::flat(&[stamp]).bounds(Aabb::EMPTY).is_empty());
        assert!(!Operation::Engrave { depth: f32::NAN }.valid());
        assert!(!Operation::Emboss { height: -0.1 }.valid());
        assert!(!Operation::Engrave { depth: MAX_SIZE + 1.0 }.valid());

        let group = Group { scale: 2.0, operation: Operation::Emboss { height: 0.4 }, ..Group::new(1, 2, Vec3::X) };
        let shapes = [solid, Primitive { center: Vec3::X, ..solid }, stamp];
        let prepared = Stack { primitives: &shapes, groups: &[group] }.prepare(Vec3::ZERO);
        assert_eq!(prepared.shapes[2].0.operation, Operation::Emboss { height: 0.5 });
        assert_eq!(prepared.groups[0].operation, group.operation);
        assert_eq!(prepared.bounds(Aabb::EMPTY).max.x, 1.4);
    }

    #[test]
    fn group_spans_are_disjoint_and_bounds_follow_the_transform() {
        let p =
            Primitive::new(Shape::Box { size: Vec3::new(0.4, 0.8, 1.6), degrees: Vec3::ZERO }, Vec3::Y, Operation::Add);
        let shapes = [p, Primitive { enabled: false, ..p }];
        let group = Group { center: Vec3::X, degrees: Vec3::Z * 90.0, scale: 2.0, ..Group::new(0, 2, Vec3::ZERO) };
        let stack = Stack { primitives: &shapes, groups: &[group] };
        assert!(stack.valid());
        let bounds = stack.bounds(Aabb::EMPTY);
        assert!((bounds.center() - Vec3::NEG_X).length() < 1e-5);
        assert!((bounds.extent() - Vec3::new(1.6, 0.8, 3.2)).length() < 1e-5);
        let groups = [group, Group::new(1, 1, Vec3::ZERO)];
        assert!(!(Stack { primitives: &shapes, groups: &groups }).valid());
    }
}
