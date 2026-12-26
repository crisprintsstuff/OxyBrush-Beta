use glam::Vec3;
use oxy_mesh::sdf::{
    BlendProfile, BrushStroke, MAX_SHAPES, MeshSource, OperandMirrors, OperandStyle, OperandStyles, OperandSymmetry,
    Operation, PreparedStack, ReliefEdge, Stack,
};
use oxy_mesh::{Mesh, raycast::RaycastIndex};
use rayon::prelude::*;
use std::sync::Arc;

use super::{
    Appearance, BakeOptions, ColorBlendMode, StrokePreviewCache, bake_mirrored_stack, bake_stack, compose_edge,
    operand_distance, retained_push_socket,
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
    bake_colored_stack_with_appearance(
        stack,
        mirrors,
        styles.appearance(ColorBlendMode::Legacy),
        resolution,
        adaptive_detail,
        options,
    )
}

/// Use the editable recipe's color mode together with its original style indices.
pub fn bake_colored_stack_with_appearance(
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    appearance: Appearance<'_>,
    resolution: u32,
    adaptive_detail: bool,
    options: BakeOptions,
) -> Result<Option<Mesh>, &'static str> {
    styled_contour(None, stack, mirrors, appearance, options, |geometry, mirrors| {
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
    bake_stack_with_appearance(
        source,
        stack,
        styles.appearance(ColorBlendMode::Legacy),
        strokes,
        resolution,
        adaptive_detail,
        options,
    )
}

/// Use the editable recipe's color mode together with its original style indices.
pub fn bake_stack_with_appearance(
    source: Option<&Arc<MeshSource>>,
    stack: Stack<'_>,
    appearance: Appearance<'_>,
    strokes: &[BrushStroke],
    resolution: u32,
    adaptive_detail: bool,
    options: BakeOptions,
) -> Result<Option<Mesh>, &'static str> {
    styled_contour(source.map(Arc::as_ref), stack, OperandMirrors::default(), appearance, options, |geometry, _| {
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
        self.mesh_with_appearance(
            source,
            stack,
            styles.appearance(ColorBlendMode::Legacy),
            strokes,
            pending,
            resolution,
            adaptive_detail,
            options,
        )
    }

    /// Use the editable recipe's color mode together with its original style indices.
    #[allow(clippy::too_many_arguments)]
    pub fn mesh_with_appearance(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        appearance: Appearance<'_>,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
        options: BakeOptions,
    ) -> Result<Option<Mesh>, &'static str> {
        styled_contour(source.map(Arc::as_ref), stack, OperandMirrors::default(), appearance, options, |geometry, _| {
            self.mesh_with_stack(source, geometry, strokes, pending, resolution, adaptive_detail)
        })
    }
}

pub(super) fn styled_contour(
    source: Option<&MeshSource>,
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    appearance: Appearance<'_>,
    options: BakeOptions,
    contour: impl FnOnce(Stack<'_>, OperandMirrors) -> Result<Option<Mesh>, &'static str>,
) -> Result<Option<Mesh>, &'static str> {
    let Appearance { styles, mode } = appearance;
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
    if let Some(color) = color_sampler(source, stack, mirrors, styles.appearance(mode), origin) {
        mesh.color = mesh.positions.par_iter().map(|&p| color(p)).collect();
    }
    Ok(Some(mesh))
}

pub(super) fn color_sampler(
    source: Option<&MeshSource>,
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    appearance: Appearance<'_>,
    origin: Vec3,
) -> Option<impl Fn(Vec3) -> Vec3 + Sync> {
    let Appearance { styles, mode } = appearance;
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
        Palette { mode, stack: &prepared, colors: &shapes, groups: &groups }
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

    #[allow(clippy::too_many_arguments)]
    fn combine(
        self,
        other: Self,
        operation: Operation,
        width: f32,
        profile: BlendProfile,
        edge: Option<ReliefEdge>,
        paint: bool,
        mode: ColorBlendMode,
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
            // Match sdf_combine_color in WGSL. At the ends of either
            // join the signed distance difference is exactly ±width.
            _ if mode == ColorBlendMode::Continuous => {
                let t = (0.5 + 0.5 * (a - b) / width).clamp(0., 1.);
                t * t * (3. - 2. * t)
            }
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
    mode: ColorBlendMode,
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
                    self.mode,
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
                        original.combine(reflected, Operation::Add, width, profile, None, false, self.mode)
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
                self.mode,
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

#[cfg(test)]
mod blend_tests {
    use super::*;
    use crate::model::{StrokePreviewCache, bake_stack_with_appearance};
    use ColorBlendMode::{Continuous, Legacy};
    use oxy_mesh::{
        sdf::{ArraySpace, Group, LinearArray, Primitive, Shape},
        symmetry::Axis,
    };

    #[test]
    fn blend_weights_are_continuous_and_change_only_color() {
        for op in [Operation::Add, Operation::Subtract, Operation::Intersect, Operation::Push { clearance: 0.1 }] {
            for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
                let mut last = [0.; 2];
                let mut jump = [0f32; 2];
                for i in 0..=100 {
                    let a = 0.07;
                    let b = a + 0.4 - 0.008 * i as f32;
                    let base = Sample { distance: if op == Operation::Add { a } else { -a }, color: Vec3::X };
                    let operand = Sample {
                        distance: match op {
                            Operation::Intersect => -b,
                            Operation::Push { clearance } => b + clearance,
                            _ => b,
                        },
                        color: Vec3::Y,
                    };
                    let sample = |width, paint, mode| base.combine(operand, op, width, profile, None, paint, mode);
                    let pair = [Legacy, Continuous].map(|m| sample(0.4, false, m));
                    assert_eq!(pair[0].distance.to_bits(), pair[1].distance.to_bits());
                    for j in 0..2 {
                        let t = pair[j].color.y;
                        assert!(t >= last[j]);
                        jump[j] = jump[j].max(t - last[j]);
                        last[j] = t;
                    }
                    let t = i as f32 / 100.;
                    assert!((pair[1].color.y - t * t * (3. - 2. * t)).abs() < 1e-5);
                    for (width, paint) in [(0., false), (0., true), (0.4, true)] {
                        assert_eq!(sample(width, paint, Legacy).color, sample(width, paint, Continuous).color);
                    }
                }
                eprintln!("{op:?} {profile:?} max step {jump:?}");
                assert!(jump[1] < 0.0151);
                if profile == BlendProfile::Chamfer {
                    assert_eq!(jump[0], 0.5);
                }
            }
        }
    }

    #[test]
    fn repeated_nested_colors_match_the_sampled_mesh_and_keep_geometry() {
        let sphere = |center, radius| Primitive::new(Shape::Sphere { radius }, center, Operation::Add);
        let rows = [
            sphere(Vec3::NEG_X * 0.27, 0.74),
            Primitive { blend: 0.44, ..sphere(Vec3::X * 0.26, 0.7) },
            sphere(Vec3::Y * 0.69, 0.6),
            Primitive { operation: Operation::Subtract, blend: 0.12, ..sphere(Vec3::new(0.32, -0.24, 0.63), 0.16) }
                .with_array(LinearArray { enabled: true, count: 2, spacing: Vec3::Y * 0.32, space: ArraySpace::World })
                .with_symmetry(OperandSymmetry::Mirror { axis: Axis::X, width: 0., profile: BlendProfile::Smooth }),
            Primitive { blend: 0.08, ..sphere(Vec3::new(0., -0.39, 0.65), 0.14) },
        ];
        let groups = [
            Group::new(0, 3, Vec3::ZERO),
            Group { blend: 0.36, blend_profile: BlendProfile::Chamfer, ..Group::new(2, 1, Vec3::ZERO).with_parent(0) },
        ];
        let stack = Stack { primitives: &rows, groups: &groups };
        let mut styles = OperandStyles::default();
        styles.shapes[0].color = Some([255, 0, 0]);
        styles.shapes[1].color = Some([0, 0, 255]);
        styles.groups[1].color = Some([0, 255, 0]);
        styles.shapes[3].color = Some([255, 255, 0]);
        styles.shapes[4] = OperandStyle { paint_only: true, color: Some([0, 255, 255]) };
        let mut cache = StrokePreviewCache::default();
        let options = BakeOptions { smooth_passes: 2 };
        let bake = |mode| {
            bake_stack_with_appearance(None, stack, styles.appearance(mode), &[], 48, false, options).unwrap().unwrap()
        };
        let old = bake(Legacy);
        for mode in [Continuous, Legacy] {
            let start = std::time::Instant::now();
            let fresh = bake(mode);
            eprintln!("color {mode:?} bake {:?}, {} vertices", start.elapsed(), fresh.vertex_count());
            assert_eq!(old.positions, fresh.positions);
            assert_eq!(old.triangles, fresh.triangles);
            assert_eq!(old.normals, fresh.normals);
            assert_eq!(old.color != fresh.color, mode == Continuous);
            assert!(fresh.color.iter().any(|c| c.min_element() > 0.1 && c.max_element() < 0.97));
            assert!(fresh.color.iter().any(|c| c.distance(Vec3::Y) < 0.01));
            assert!(fresh.color.iter().any(|c| c.distance(Vec3::new(0., 1., 1.)) < 0.01));
            let preview = cache
                .mesh_with_appearance(None, stack, styles.appearance(mode), &[], None, 48, false, options)
                .unwrap()
                .unwrap();
            assert!(preview.to_data() == fresh.to_data());
        }
    }
}
