use glam::Vec3;
use oxy_mesh::Mesh;
use oxy_mesh::sdf::{
    BlendProfile, MAX_SHAPES, OperandMirrors, OperandStyle, OperandStyles, OperandSymmetry, Operation, PreparedStack,
    Stack,
};
use rayon::prelude::*;

use super::{bake_mirrored_stack, compose, operand_distance, retained_push_socket};

/// Sample the colors of an analytic stack at the contour's vertices.
/// Paint operands preserve the geometry bake's field, lattice, and topology.
pub fn bake_colored_stack(
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    styles: &OperandStyles,
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    if styles.is_empty() {
        return bake_mirrored_stack(stack, mirrors, resolution, adaptive_detail);
    }
    if !stack.valid_with_mirrors(&mirrors) {
        return Err("SDF stack has invalid operands or exceeds its resolution limit");
    }
    let mut primitives = stack.primitives.to_vec();
    let mut groups = stack.groups.to_vec();
    let mut geometry_mirrors = mirrors;
    for (i, primitive) in primitives.iter_mut().enumerate() {
        if styles.shapes[i].paint_only {
            primitive.enabled = false;
            geometry_mirrors.shapes[i] = None;
        }
    }
    for (i, group) in groups.iter_mut().enumerate() {
        if styles.groups[i].paint_only {
            group.enabled = false;
            geometry_mirrors.groups[i] = None;
            geometry_mirrors.shapes[group.range()].fill(None);
        }
    }
    let geometry = Stack { primitives: &primitives, groups: &groups };
    let Some(mut mesh) = bake_mirrored_stack(geometry, geometry_mirrors, resolution, adaptive_detail)? else {
        return Ok(None);
    };
    let origin = mesh.bounds().center();
    let prepared = stack.prepare_with_styles(origin, mirrors, styles);
    if prepared.styles.iter().all(|s| *s == OperandStyle::default())
        && prepared.groups.iter().all(|g| g.style == OperandStyle::default())
    {
        return Ok(Some(mesh));
    }
    let shapes = prepared.styles.map(|style| style.linear_color().unwrap_or(Vec3::ONE));
    let groups = std::array::from_fn(|i| prepared.groups.get(i).and_then(|g| g.style.linear_color()));
    mesh.color = mesh
        .positions
        .par_iter()
        .map(|&p| sample(&prepared, &shapes, &groups, p - origin).color.map(linear_to_srgb))
        .collect();
    Ok(Some(mesh))
}

#[derive(Clone, Copy)]
struct Sample {
    distance: f32,
    color: Vec3,
}

impl Sample {
    const EMPTY: Self = Self { distance: f32::INFINITY, color: Vec3::ONE };

    fn nearer(self, other: Self) -> Self {
        if other.distance < self.distance { other } else { self }
    }

    fn combine(self, other: Self, operation: Operation, width: f32, profile: BlendProfile, paint: bool) -> Self {
        if paint {
            let weight = if width > 0.0 {
                let t = (0.5 - other.distance / width).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            } else {
                f32::from(other.distance <= 0.0)
            };
            return Self { color: self.color.lerp(other.color, weight), ..self };
        }
        if operation.is_relief() && operation.relief_amount() == 0.0 {
            return self;
        }
        let (a, b) = match operation {
            Operation::Add | Operation::Emboss { .. } => (self.distance, other.distance),
            Operation::Subtract | Operation::Engrave { .. } => (-self.distance, other.distance),
            Operation::Intersect => (-self.distance, -other.distance),
            Operation::Push { clearance } => (-self.distance, other.distance - clearance),
            Operation::RetainedPush { gap } => {
                let socket = retained_push_socket(self.distance, other.distance, gap, width, profile);
                return if other.distance <= socket { other } else { Self { distance: socket, ..self } };
            }
            Operation::Shell { .. } => {
                return Self { distance: compose(self.distance, other.distance, operation, width, profile), ..self };
            }
        };
        let hard = f32::from(b <= a);
        let weight = match profile {
            _ if width == 0.0 => hard,
            BlendProfile::Smooth => (0.5 + 0.5 * (a - b) / width).clamp(0.0, 1.0),
            BlendProfile::Chamfer if (a + b - width) * 0.5 < a.min(b) => 0.5,
            BlendProfile::Chamfer => hard,
        };
        Self {
            distance: compose(self.distance, other.distance, operation, width, profile),
            color: self.color.lerp(other.color, weight),
        }
    }
}

fn sample(stack: &PreparedStack, colors: &[Vec3; MAX_SHAPES], groups: &[Option<Vec3>; MAX_SHAPES], p: Vec3) -> Sample {
    let fold = |p, base, range: std::ops::Range<usize>| {
        range.fold(base, |field: Sample, i| {
            let shape = stack.shapes[i].0;
            let hit = Sample { distance: operand_distance(stack, i, p), color: colors[i] };
            field.combine(hit, shape.operation, shape.blend, shape.blend_profile, stack.styles[i].paint_only)
        })
    };
    let mut next = 0;
    let mut field = Sample::EMPTY;
    for (i, group) in stack.groups.iter().enumerate() {
        field = fold(p, field, next..group.start);
        let inner = |p| fold(p, Sample::EMPTY, group.start..group.end);
        let original = inner(p);
        let mut hit = match group.symmetry {
            OperandSymmetry::None => original,
            symmetry @ OperandSymmetry::Mirror { width, profile, .. } => {
                let reflected = inner(stack.symmetry_sample(symmetry, p, 1));
                if width == 0.0 {
                    original.nearer(reflected)
                } else {
                    original.combine(reflected, Operation::Add, width, profile, false)
                }
            }
            symmetry @ OperandSymmetry::Radial { repetitions, .. } => {
                (1..repetitions).fold(original, |hit, copy| hit.nearer(inner(stack.symmetry_sample(symmetry, p, copy))))
            }
        };
        hit.color = groups[i].unwrap_or(hit.color);
        field = field.combine(hit, group.operation, group.blend, group.blend_profile, group.style.paint_only);
        next = group.end;
    }
    fold(p, field, next..stack.shapes.len())
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}
