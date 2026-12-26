use glam::Vec3;
use oxy_mesh::sdf::{
    BlendProfile, BrushStroke, MAX_SHAPES, MeshSource, OperandMirrors, OperandStyle, OperandStyles, OperandSymmetry,
    Operation, PreparedStack, ReliefEdge, Stack,
};
use oxy_mesh::{Mesh, raycast::RaycastIndex};
use rayon::prelude::*;
use std::sync::Arc;

use super::{
    BakeOptions, StrokePreviewCache, bake_mirrored_stack, bake_stack, compose_edge, operand_distance,
    retained_push_socket,
};

/// Sample the colors of an analytic stack at the contour's vertices.
/// Paint operands preserve the geometry bake's field, lattice, and topology.
pub fn bake_colored_stack(
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    styles: &OperandStyles,
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    bake_colored_stack_with_options(stack, mirrors, styles, resolution, adaptive_detail, BakeOptions::default())
}

/// As [`bake_colored_stack`], with optional feature-preserving mesh smoothing.
pub fn bake_colored_stack_with_options(
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    styles: &OperandStyles,
    resolution: u32,
    adaptive_detail: bool,
    options: BakeOptions,
) -> Result<Option<Mesh>, &'static str> {
    styled_contour(None, stack, mirrors, styles, options, |geometry, mirrors| {
        bake_mirrored_stack(geometry, mirrors, resolution, adaptive_detail)
    })
}

/// Bake a saved SDF recipe, applying styles at the final contour's vertices.
pub fn bake_stack_with_styles(
    source: Option<&Arc<MeshSource>>,
    stack: Stack<'_>,
    styles: &OperandStyles,
    strokes: &[BrushStroke],
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    bake_stack_with_styles_and_options(
        source,
        stack,
        styles,
        strokes,
        resolution,
        adaptive_detail,
        BakeOptions::default(),
    )
}

/// As [`bake_stack_with_styles`], with optional feature-preserving mesh smoothing.
pub fn bake_stack_with_styles_and_options(
    source: Option<&Arc<MeshSource>>,
    stack: Stack<'_>,
    styles: &OperandStyles,
    strokes: &[BrushStroke],
    resolution: u32,
    adaptive_detail: bool,
    options: BakeOptions,
) -> Result<Option<Mesh>, &'static str> {
    styled_contour(source.map(Arc::as_ref), stack, OperandMirrors::default(), styles, options, |geometry, _| {
        bake_stack(source, geometry, strokes, resolution, adaptive_detail)
    })
}

impl StrokePreviewCache {
    /// Cache the geometry field separately from the recipe's vertex colors.
    #[allow(clippy::too_many_arguments)]
    pub fn mesh_with_styles(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        styles: &OperandStyles,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
    ) -> Result<Option<Mesh>, &'static str> {
        self.mesh_with_styles_and_options(
            source,
            stack,
            styles,
            strokes,
            pending,
            resolution,
            adaptive_detail,
            BakeOptions::default(),
        )
    }

    /// As [`Self::mesh_with_styles`], with optional feature-preserving mesh smoothing.
    #[allow(clippy::too_many_arguments)]
    pub fn mesh_with_styles_and_options(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        styles: &OperandStyles,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
        options: BakeOptions,
    ) -> Result<Option<Mesh>, &'static str> {
        styled_contour(source.map(Arc::as_ref), stack, OperandMirrors::default(), styles, options, |geometry, _| {
            self.mesh_with_stack(source, geometry, strokes, pending, resolution, adaptive_detail)
        })
    }
}

pub(super) fn styled_contour(
    source: Option<&MeshSource>,
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    styles: &OperandStyles,
    options: BakeOptions,
    contour: impl FnOnce(Stack<'_>, OperandMirrors) -> Result<Option<Mesh>, &'static str>,
) -> Result<Option<Mesh>, &'static str> {
    if !options.valid() {
        return Err("SDF smooth passes must be in 0..=4");
    }
    let contour =
        |stack: Stack<'_>, mirrors| contour(stack, mirrors).map(|mesh| super::smoothing::apply(mesh, options));
    // Expand before splitting paint from geometry so masks, groups and style
    // indices refer to the same copies. Volume strokes run after this stack.
    let expanded;
    let (stack, mirrors, styles) = if stack.has_arrays() {
        expanded = stack.expand_arrays(mirrors, styles)?;
        (expanded.stack(), OperandMirrors::default(), &expanded.styles)
    } else {
        (stack, mirrors, styles)
    };
    if styles.is_empty() {
        return contour(stack, mirrors);
    }
    if !stack.valid_with_mirrors(&mirrors) {
        return Err("SDF stack has invalid operands or exceeds its resolution limit");
    }
    let mesh = if styles.shapes.iter().chain(&styles.groups).any(|style| style.paint_only) {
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
        contour(Stack { primitives: &primitives, groups: &groups }, geometry_mirrors)?
    } else {
        contour(stack, mirrors)?
    };
    let Some(mut mesh) = mesh else { return Ok(None) };
    let origin = mesh.bounds().center();
    if let Some(color) = color_sampler(source, stack, mirrors, styles, origin) {
        mesh.color = mesh.positions.par_iter().map(|&p| color(p)).collect();
    }
    Ok(Some(mesh))
}

pub(super) fn color_sampler(
    source: Option<&MeshSource>,
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    styles: &OperandStyles,
    origin: Vec3,
) -> Option<impl Fn(Vec3) -> Vec3 + Sync> {
    let prepared = stack.prepare_with_styles(origin, mirrors, styles);
    if prepared.styles.iter().all(|s| *s == OperandStyle::default())
        && prepared.groups.iter().all(|g| g.style == OperandStyle::default())
    {
        return None;
    }
    let shapes = prepared.styles.map(|style| style.linear_color().unwrap_or(Vec3::ONE));
    let groups = std::array::from_fn(|i| prepared.groups.get(i).and_then(|g| g.style.linear_color()));
    let source = source.map(|source| {
        let mesh = Mesh::new(source.positions().iter().map(|&p| p - origin).collect(), source.triangles().to_vec());
        let index = RaycastIndex::new(&mesh);
        let winding = mesh.signed_volume().signum();
        (mesh, index, winding)
    });
    Some(move |p: Vec3| {
        let p = p - origin;
        let base = source.as_ref().map_or(f32::INFINITY, |(mesh, index, winding)| {
            let distance = index.surface_distance(mesh, p, f32::INFINITY);
            let direction = Vec3::new(1.0, 0.394, 0.287);
            // On a closed, consistently wound mesh, the first crossing
            // in either direction exits the surface when the sample is inside.
            let inside = index
                .nearest_on_line(mesh, p, direction)
                .is_some_and(|hit| mesh.face_normal_unnormalized(hit.triangle).dot(direction) * hit.t * winding > 0.0);
            if inside { -distance } else { distance }
        });
        Palette { stack: &prepared, colors: &shapes, groups: &groups }
            .level(p, Sample { distance: base, ..Sample::EMPTY }, 0..prepared.shapes.len(), 0..prepared.groups.len())
            .color
            .map(linear_to_srgb)
    })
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

    fn combine(
        self,
        other: Self,
        operation: Operation,
        width: f32,
        profile: BlendProfile,
        edge: Option<ReliefEdge>,
        paint: bool,
    ) -> Self {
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
                return Self {
                    distance: compose_edge(self.distance, other.distance, operation, width, profile, edge),
                    ..self
                };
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
            distance: compose_edge(self.distance, other.distance, operation, width, profile, edge),
            color: self.color.lerp(other.color, weight),
        }
    }
}

struct Palette<'a> {
    stack: &'a PreparedStack,
    colors: &'a [Vec3; MAX_SHAPES],
    groups: &'a [Option<Vec3>; MAX_SHAPES],
}

impl Palette<'_> {
    fn level(
        &self,
        p: Vec3,
        mut field: Sample,
        shapes: std::ops::Range<usize>,
        groups: std::ops::Range<usize>,
    ) -> Sample {
        let stack = self.stack;
        let fold = |p, base, range: std::ops::Range<usize>| {
            range.fold(base, |field: Sample, i| {
                let shape = stack.shapes[i].0;
                let hit = Sample { distance: operand_distance(stack, i, p), color: self.colors[i] };
                field.combine(
                    hit,
                    shape.operation,
                    shape.blend,
                    shape.blend_profile,
                    shape.relief_edge,
                    stack.styles[i].paint_only,
                )
            })
        };
        let mut next = shapes.start;
        let mut i = groups.start;
        while i < groups.end {
            let group = &stack.groups[i];
            field = fold(p, field, next..group.start);
            let inner = |p| self.level(p, Sample::EMPTY, group.start..group.end, i + 1..stack.subtree_end(i));
            let original = inner(p);
            let mut hit = match group.symmetry {
                OperandSymmetry::None => original,
                symmetry @ OperandSymmetry::Mirror { width, profile, .. } => {
                    let reflected = inner(stack.symmetry_sample(symmetry, p, 1));
                    if width == 0.0 {
                        original.nearer(reflected)
                    } else {
                        original.combine(reflected, Operation::Add, width, profile, None, false)
                    }
                }
                symmetry @ OperandSymmetry::Radial { repetitions, .. } => (1..repetitions)
                    .fold(original, |hit, copy| hit.nearer(inner(stack.symmetry_sample(symmetry, p, copy)))),
            };
            hit.color = self.groups[i].unwrap_or(hit.color);
            i = stack.subtree_end(i);
            field = field.combine(
                hit,
                group.operation,
                group.blend,
                group.blend_profile,
                group.relief_edge,
                group.style.paint_only,
            );
            next = group.end;
        }
        fold(p, field, next..shapes.end)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::sdf::{Primitive, Shape};

    #[test]
    fn paint_on_a_mesh_source_recolors_cached_geometry_without_changing_it() {
        let cube = oxy_mesh::primitives::cube(1, 2.0);
        let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
        let paint =
            [Primitive { blend: 0.2, ..Primitive::new(Shape::Sphere { radius: 0.4 }, Vec3::Z, Operation::Subtract) }];
        let stack = Stack::flat(&paint);
        let mut styles = OperandStyles::default();
        let mut cache = StrokePreviewCache::default();
        let plain = bake_stack(Some(&source), Stack::flat(&[]), &[], 32, false).unwrap().unwrap();
        for (color, channel) in [([255, 0, 0], 0), ([0, 0, 255], 2)] {
            styles.shapes[0] = OperandStyle { color: Some(color), paint_only: true };
            let mesh = bake_stack_with_styles(Some(&source), stack, &styles, &[], 32, false).unwrap().unwrap();
            let cached = cache.mesh_with_styles(Some(&source), stack, &styles, &[], None, 32, false).unwrap().unwrap();
            assert_eq!(mesh.positions, plain.positions);
            assert_eq!(mesh.triangles, plain.triangles);
            assert_eq!(cached.to_data(), mesh.to_data());
            assert!(mesh.color.iter().any(|c| c[channel] > 0.99 && c.min_element() < 0.01));
            assert!(mesh.color.iter().any(|c| (0.05..0.95).contains(&c.min_element())));
            assert!(mesh.color.iter().any(|c| c.min_element() > 0.99));
        }
    }
}
