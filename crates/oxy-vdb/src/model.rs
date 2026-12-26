//! Editable SDF modeling from analytic primitives or a source mesh.

use crate::tree::trilinear;
use crate::volume_to_mesh::{tiled::TileContour, volume_to_mesh_with_detail};
use crate::{BitMask512, LEAF_DIM, LEAF_VOXELS, LeafNode, VdbFloatGrid, VolumeToMeshOptions};
use coarse::CoarseTile;
use field::{FieldTile, SampledField};
use glam::{IVec3, Vec2, Vec3, Vec3Swizzles};
use oxy_mesh::sdf::{EdgeProfile, PreparedStack, spline_distance, tapered_spline_distance};
use oxy_mesh::{Aabb, Mesh};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::sync::Arc;

mod appearance;
#[cfg(test)]
mod array_tests;
mod coarse;
mod field;
#[cfg(test)]
mod nested_tests;
#[cfg(test)]
mod push_tests;
#[cfg(test)]
mod relief_tests;
#[cfg(test)]
mod scale_tests;
#[cfg(test)]
mod shell_tests;
mod smoothing;
#[cfg(test)]
mod spline_tests;
mod styled_pages;
#[cfg(test)]
mod symmetry_tests;

pub use appearance::{
    bake_colored_stack, bake_colored_stack_with_appearance, bake_colored_stack_with_options,
    bake_stack_with_appearance, bake_stack_with_styles, bake_stack_with_styles_and_options,
};

pub use oxy_mesh::sdf::{
    Appearance, ArraySpace, BakeOptions, BlendProfile, BrushOperation, BrushStroke, ChiselProfile, ColorBlendMode,
    Group, LinearArray, MAX_ARRAY_COUNT, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES, MAX_GRAB_RADIUS_FRACTION, MAX_POSITION,
    MAX_RADIAL_REPETITIONS, MAX_RESOLUTION, MAX_SHAPES, MAX_SIZE, MAX_SOURCE_ELEMENTS, MAX_STROKE_POINTS,
    MAX_SYMMETRY_EVALUATIONS, MIN_RESOLUTION, MIN_SIZE, MeshSource, OperandMirrors, OperandSymmetry, Operation,
    Primitive, ReliefEdge, Shape, Stack,
};

fn box_distance(p: Vec3, half: Vec3) -> f32 {
    let q = p.abs() - half;
    q.max(Vec3::ZERO).length() + q.max_element().min(0.0)
}

fn shape_distance(shape: Shape, p: Vec3) -> f32 {
    match shape {
        Shape::Sphere { radius } => p.length() - radius,
        Shape::Spline { controls, radius, .. } => {
            let (points, radii) = controls.sweep_samples(radius);
            if let Some(radii) = radii {
                tapered_spline_distance(p, &points, &radii)
            } else {
                spline_distance(p, &points, controls.radius_at(0, radius).unwrap_or(radius))
            }
        }
        Shape::Box { size, .. } => box_distance(p, size * 0.5),
        Shape::Cylinder { radius, height, .. } => {
            let q = glam::Vec2::new(p.xz().length() - radius, p.y.abs() - height * 0.5);
            q.max(glam::Vec2::ZERO).length() + q.max_element().min(0.0)
        }
        Shape::ProfiledCylinder { radius, height, profile, width, .. } => {
            let q = Vec2::new(p.xz().length(), p.y.abs()) - (Vec2::new(radius, height * 0.5) - width);
            match profile {
                EdgeProfile::Fillet => q.max(Vec2::ZERO).length() + q.max_element().min(0.0) - width,
                EdgeProfile::Chamfer => chamfer_distance_2d(q, width),
            }
        }
        Shape::ChamferedBox { size, width, .. } => chamfer_distance_3d(p.abs() - (size * 0.5 - width), width),
        Shape::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
            // In the radial-height section, the boundary is the slanted
            // side plus the two cap segments. A zero-radius cap is a point.
            let radial = p.xz().length();
            let half_height = height * 0.5;
            let from_bottom = Vec2::new(radial - bottom_radius, p.y + half_height);
            let side = Vec2::new(top_radius - bottom_radius, height);
            let along = (from_bottom.dot(side) / side.length_squared()).clamp(0.0, 1.0);
            let flank = (from_bottom - side * along).length_squared();
            let bottom = Vec2::new(from_bottom.x.max(0.0), from_bottom.y).length_squared();
            let top = Vec2::new((radial - top_radius).max(0.0), p.y - half_height).length_squared();
            let distance = flank.min(bottom).min(top).sqrt();
            let inside = p.y.abs() <= half_height && radial <= bottom_radius + side.x * (from_bottom.y / height);
            if inside { -distance } else { distance }
        }
        Shape::Capsule { radius, length, .. } => {
            (p - Vec3::Y * p.y.clamp(-length * 0.5, length * 0.5)).length() - radius
        }
        Shape::RoundedBox { size, rounding, .. } => box_distance(p, size * 0.5 - Vec3::splat(rounding)) - rounding,
    }
}

// The bevel is the core box plus a radius-width L1 ball. Inside, the
// nearest supporting plane gives the distance. Outside, project the
// positive offsets onto the simplex whose sum is at most width.
fn chamfer_distance_2d(q: Vec2, width: f32) -> f32 {
    let plane = (q.max_element() - width).max((q.element_sum() - width) * std::f32::consts::FRAC_1_SQRT_2);
    if plane <= 0.0 {
        return plane;
    }
    let positive = q.max(Vec2::ZERO);
    let excess = (positive.max_element() - width).max((positive.element_sum() - width) * 0.5);
    positive.min(Vec2::splat(excess)).length()
}

fn chamfer_distance_3d(q: Vec3, width: f32) -> f32 {
    let sum = q.element_sum();
    let plane = (q.max_element() - width)
        .max((sum - q.min_element() - width) * std::f32::consts::FRAC_1_SQRT_2)
        .max((sum - width) * 0.57735026);
    if plane <= 0.0 {
        return plane;
    }
    let positive = q.max(Vec3::ZERO);
    let sum = positive.element_sum();
    let excess =
        (positive.max_element() - width).max((sum - positive.min_element() - width) * 0.5).max((sum - width) / 3.0);
    positive.min(Vec3::splat(excess)).length()
}

fn compose_stack(field: f32, stack: &PreparedStack, p: Vec3) -> f32 {
    compose_level(field, stack, p, 0..stack.shapes.len(), 0..stack.groups.len())
}

fn compose_level(
    mut field: f32,
    stack: &PreparedStack,
    p: Vec3,
    shapes: std::ops::Range<usize>,
    groups: std::ops::Range<usize>,
) -> f32 {
    let mut next = shapes.start;
    let mut i = groups.start;
    while i < groups.end {
        let group = &stack.groups[i];
        let children = i + 1..stack.subtree_end(i);
        i = children.end;
        field = compose_primitives(field, stack, next..group.start, p);
        next = group.end;
        if group.style.paint_only {
            continue;
        }
        let inner = |sample| compose_level(f32::INFINITY, stack, sample, group.start..group.end, children.clone());
        let operand = symmetric_distance(stack, group.symmetry, p, inner);
        field = compose_edge(field, operand, group.operation, group.blend, group.blend_profile, group.relief_edge);
    }
    compose_primitives(field, stack, next..shapes.end, p)
}

fn compose_primitives(field: f32, stack: &PreparedStack, range: std::ops::Range<usize>, p: Vec3) -> f32 {
    range.fold(field, |field, index| {
        if stack.styles[index].paint_only {
            return field;
        }
        let primitive = stack.shapes[index].0;
        compose_edge(
            field,
            operand_distance(stack, index, p),
            primitive.operation,
            primitive.blend,
            primitive.blend_profile,
            primitive.relief_edge,
        )
    })
}

fn operand_distance(stack: &PreparedStack, index: usize, p: Vec3) -> f32 {
    let (primitive, inverse) = stack.shapes[index];
    let scale = stack.local_scales[index];
    let distance = |sample| {
        let offset = sample - primitive.center;
        let local = inverse.map_or(offset, |rotation| rotation * offset);
        if let (Shape::Box { .. }, Some(half)) = (primitive.shape, scale.scaled_half_size) {
            return box_distance(local, half);
        }
        let point = local * scale.inverse;
        let d =
            if let (Some(samples), Shape::Spline { controls, radius, .. }) = (&stack.splines[index], primitive.shape) {
                if let Some(radii) = &stack.spline_radii[index] {
                    tapered_spline_distance(point, samples, radii)
                } else {
                    spline_distance(point, samples, controls.radius_at(0, radius).unwrap_or(radius))
                }
            } else {
                shape_distance(primitive.shape, point)
            } * scale.minimum;
        // Both estimates are 1-Lipschitz. The box keeps the field above
        // the distance to the enclosing bounds used by blend growth and skipping.
        scale.scaled_half_size.map_or(d, |half| d.max(box_distance(local, half)))
    };
    symmetric_distance(stack, primitive.symmetry, p, distance)
}

fn symmetric_distance(
    stack: &PreparedStack,
    symmetry: OperandSymmetry,
    p: Vec3,
    distance: impl Fn(Vec3) -> f32,
) -> f32 {
    let original = distance(p);
    match symmetry {
        OperandSymmetry::None => original,
        OperandSymmetry::Mirror { width, profile, .. } => {
            blend_min(original, distance(stack.symmetry_sample(symmetry, p, 1)), width, profile)
        }
        OperandSymmetry::Radial { repetitions, .. } => {
            (1..repetitions).fold(original, |field, copy| field.min(distance(stack.symmetry_sample(symmetry, p, copy))))
        }
    }
}

#[cfg(test)]
fn compose(field: f32, shape: f32, operation: Operation, blend: f32, profile: BlendProfile) -> f32 {
    compose_edge(field, shape, operation, blend, profile, None)
}

fn compose_edge(
    field: f32,
    shape: f32,
    operation: Operation,
    blend: f32,
    profile: BlendProfile,
    edge: Option<ReliefEdge>,
) -> f32 {
    let join = |a, b| blend_min(a, b, blend, profile);
    // Round the intersection with the offset field, inverting both
    // fields for Engrave. Limiting width to the offset prevents a bevel
    // from displacing the original surface outside the stamp.
    let relief = |base: f32, amount: f32| {
        if amount == 0.0 {
            return base;
        }
        let side = join(base, shape);
        let cap = base - amount;
        match edge {
            Some(e) if e.width > 0.0 => (-blend_min(-side, -cap, e.width.min(amount), e.profile)).min(base),
            _ => side.max(cap),
        }
    };
    match operation {
        Operation::Add => join(field, shape),
        Operation::Subtract => -join(-field, shape),
        Operation::Push { clearance } => -join(-field, shape - clearance),
        Operation::RetainedPush { gap } => retained_push_socket(field, shape, gap, blend, profile).min(shape),
        Operation::Intersect => -join(-field, -shape),
        Operation::Emboss { height } => relief(field, height),
        Operation::Engrave { depth } => -relief(-field, depth),
        Operation::Shell { thickness } => {
            if thickness > 0.0 {
                field.max(-field - thickness)
            } else {
                field
            }
        }
    }
}

fn blend_min(a: f32, b: f32, blend: f32, profile: BlendProfile) -> f32 {
    match profile {
        // The mean gives the same bevel plane as a normalized sum, and keeps
        // the field 1-Lipschitz so the preview can keep its usual trace step.
        BlendProfile::Chamfer if blend > 0.0 => a.min(b).min((a + b - blend) * 0.5),
        _ => smooth_min(a, b, blend),
    }
}

fn retained_push_socket(field: f32, shape: f32, gap: f32, blend: f32, profile: BlendProfile) -> f32 {
    // With no clearance there is no socket. Subtracting exactly the insert
    // and putting it back would introduce a spurious internal zero surface.
    if gap == 0.0 { field } else { -blend_min(-field, shape - gap, blend, profile) }
}

// A mesh-backed prefix needs signed distances this far from its surface.
fn prefix_depth(operation: Operation) -> f32 {
    match operation {
        Operation::Shell { thickness } => thickness,
        _ => operation.relief_amount(),
    }
}

fn smooth_min(a: f32, b: f32, width: f32) -> f32 {
    let hard = a.min(b);
    if width == 0.0 {
        return hard;
    }
    let overlap = width - (a - b).abs();
    if overlap > 0.0 { hard - (0.25 * overlap) * (overlap / width) } else { hard }
}

fn compose_brush(field: f32, shape: f32, stroke: &BrushStroke) -> f32 {
    match stroke.operation {
        BrushOperation::Add => smooth_min(field, shape, stroke.blend_width()),
        BrushOperation::AddClay => field.min(shape),
        BrushOperation::Subtract => -smooth_min(-field, shape, stroke.blend_width()),
        // Cap the change against the pre-stroke field even where segments overlap.
        BrushOperation::HeightAdd => field.min(shape).max(field - stroke.radius * stroke.amount),
        BrushOperation::DepthCarve | BrushOperation::Chisel(_) => {
            field.max(-shape).min(field + stroke.radius * stroke.amount)
        }
        _ => field,
    }
}

struct Segment {
    start: Vec3,
    axis: Vec3,
    inverse_len_sq: f32,
    band_bounds: Aabb,
    normals: Option<[Vec3; 2]>,
}

impl Segment {
    fn new(a: Vec3, b: Vec3, reach: Vec3, normals: Option<[Vec3; 2]>) -> Self {
        let axis = b - a;
        let len_sq = axis.length_squared();
        let inverse_len_sq = if len_sq >= f32::MIN_POSITIVE { len_sq.recip() } else { 0.0 };
        Self {
            start: a,
            axis,
            inverse_len_sq,
            band_bounds: Aabb { min: a.min(b) - reach, max: a.max(b) + reach },
            normals,
        }
    }

    fn offset(&self, p: Vec3) -> (Vec3, f32) {
        let p = p - self.start;
        let t = (p.dot(self.axis) * self.inverse_len_sq).clamp(0.0, 1.0);
        (p - self.axis * t, t)
    }

    fn distance_sq(&self, p: Vec3) -> f32 {
        self.offset(p).0.length_squared()
    }

    fn chisel_distance(&self, p: Vec3, profile: ChiselProfile, radius: f32, slope: f32, inv_slope_len: f32) -> f32 {
        let [first, last] = self.normals.expect("validated chisel span");
        let (offset, t) = self.offset(p);
        let normal = first.lerp(last, t).normalize();
        let height = offset.dot(normal);
        let lateral = (offset - normal * height).length();
        let depth = radius * slope;
        let floor = match profile {
            ChiselProfile::Flat => -height - depth,
            ChiselProfile::VGroove => ((lateral - radius) * slope - height) * inv_slope_len,
        };
        floor.max(lateral - radius).max(height - radius)
    }
}

struct Sweep<'a> {
    stroke: &'a BrushStroke,
    segments: Vec<Segment>,
    band_bounds: Aabb,
}

impl<'a> Sweep<'a> {
    fn new(stroke: &'a BrushStroke, origin: Vec3, band: f32) -> Self {
        let reach = Vec3::splat(match stroke.operation {
            BrushOperation::Smooth | BrushOperation::Grab => stroke.radius,
            operation if operation.is_mask() => stroke.radius,
            // At distance band the sloped V floor can reach below the cutter
            // by up to sqrt(2) * band, while its side extends by band.
            BrushOperation::Chisel(_) => std::f32::consts::SQRT_2 * stroke.radius + 3.0_f32.sqrt() * band,
            _ => stroke.radius + band + stroke.blend_width(),
        });
        let span = |a: usize, b: usize| {
            let normals = (!stroke.normals.is_empty()).then(|| [stroke.normals[a], stroke.normals[b]]);
            Segment::new(stroke.points[a] - origin, stroke.points[b] - origin, reach, normals)
        };
        let segments = match stroke.points.len() {
            0 => Vec::new(),
            1 => vec![span(0, 0)],
            2 if stroke.operation == BrushOperation::Grab => vec![span(1, 1)],
            count => (1..count).map(|end| span(end - 1, end)).collect(),
        };
        let band_bounds = segments.iter().fold(Aabb::EMPTY, |bounds, c| bounds.union(&c.band_bounds));
        Self { stroke, segments, band_bounds }
    }

    fn near(&self, bounds: Aabb) -> Vec<&Segment> {
        if !overlaps(self.band_bounds, bounds) {
            return Vec::new();
        }
        self.segments.iter().filter(|c| overlaps(c.band_bounds, bounds)).collect()
    }

    fn origins(&self, layout: SamplingLayout) -> Vec<IVec3> {
        if !layout.expand {
            return layout.origins_in(self.band_bounds).collect();
        }
        // A bent stroke can surround a large void. Visit its segments
        // individually so tiles in that void never enter the work list.
        self.segments
            .iter()
            .flat_map(|segment| layout.origins_in(segment.band_bounds))
            .collect::<FxHashSet<_>>()
            .into_iter()
            .collect()
    }
}

fn sweep_distance(segments: &[&Segment], point: Vec3, radius: f32) -> f32 {
    let nearest = segments.iter().map(|c| c.distance_sq(point)).fold(f32::INFINITY, f32::min);
    nearest.sqrt() - radius
}

fn brush_distance(segments: &[&Segment], point: Vec3, stroke: &BrushStroke) -> f32 {
    if let BrushOperation::Chisel(profile) = stroke.operation {
        let inv_slope_len = (1.0 + stroke.amount * stroke.amount).sqrt().recip();
        segments
            .iter()
            .map(|segment| segment.chisel_distance(point, profile, stroke.radius, stroke.amount, inv_slope_len))
            .fold(f32::INFINITY, f32::min)
    } else {
        sweep_distance(segments, point, stroke.radius)
    }
}

fn mask_weight(weight: f32, shape: f32, stroke: &BrushStroke) -> f32 {
    // A full-strength core protects the volume. Feather the outer quarter.
    let t = (-shape / (0.25 * stroke.radius)).clamp(0.0, 1.0);
    let coverage = t * t * (3.0 - 2.0 * t);
    if stroke.operation == BrushOperation::PaintMask { weight.max(coverage) } else { (weight - coverage).max(0.0) }
}

fn restrict_edit(field: f32, edited: f32, weight: f32, limit: f32) -> f32 {
    if weight == 0.0 || field == edited {
        edited
    } else if weight == 1.0 {
        field
    } else {
        // Empty analytic space can be infinite. Only finite distances
        // within the working band are needed to locate the zero surface.
        let before = field.clamp(-limit, limit);
        let after = edited.clamp(-limit, limit);
        after + weight * (before - after)
    }
}

fn mask_sweeps(strokes: &[BrushStroke], origin: Vec3) -> Vec<Sweep<'_>> {
    let first = strokes.iter().rposition(|s| s.operation == BrushOperation::ClearMask).map_or(0, |i| i + 1);
    strokes[first..]
        .iter()
        .skip_while(|s| s.operation != BrushOperation::PaintMask)
        .filter(|s| s.operation.is_mask())
        .map(|s| Sweep::new(s, origin, 0.0))
        .collect()
}

fn nearby_sweeps<'a>(sweeps: &'a [Sweep<'a>], bounds: Aabb) -> Vec<(&'a BrushStroke, Vec<&'a Segment>)> {
    sweeps
        .iter()
        .filter_map(|sweep| {
            let segments = sweep.near(bounds);
            (!segments.is_empty() || sweep.stroke.operation == BrushOperation::ClearMask)
                .then_some((sweep.stroke, segments))
        })
        .collect()
}

fn sample_mask(nearby: &[(&BrushStroke, Vec<&Segment>)], p: Vec3) -> f32 {
    nearby
        .iter()
        .fold(0.0, |weight, (stroke, segments)| mask_weight(weight, sweep_distance(segments, p, stroke.radius), stroke))
}

/// Color the draft with the current volume mask, using the existing mesh mask display.
/// The caller strips these preview weights when saving or baking a mesh.
pub fn tint_volume_mask(mesh: &mut Mesh, strokes: &[BrushStroke], pending: Option<&BrushStroke>) {
    let origin = mesh.bounds().center();
    let mut sweeps = mask_sweeps(strokes, origin);
    if let Some(stroke) = pending.filter(|stroke| stroke.operation.is_mask()) {
        if stroke.operation == BrushOperation::ClearMask {
            sweeps.clear();
        } else {
            sweeps.push(Sweep::new(stroke, origin, 0.0));
        }
    }
    if sweeps.is_empty() {
        mesh.mask.fill(0.0);
        return;
    }
    mesh.mask.par_chunks_mut(256).zip(mesh.positions.par_chunks(256)).for_each(|(weights, points)| {
        let bounds = Aabb::from_points(points.iter().map(|p| *p - origin));
        let masks = nearby_sweeps(&sweeps, bounds);
        for (weight, point) in weights.iter_mut().zip(points) {
            *weight = sample_mask(&masks, *point - origin);
        }
    });
}

fn leaf_bounds(origin: IVec3, spacing: f32) -> Aabb {
    Aabb { min: origin.as_vec3() * spacing, max: (origin + IVec3::splat(LEAF_DIM - 1)).as_vec3() * spacing }
}

fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.min.cmple(b.max).all() && b.min.cmple(a.max).all()
}

/// Extract the zero surface of an ordered primitive stack.
pub fn mesh(primitives: &[Primitive], resolution: u32) -> Result<Option<Mesh>, &'static str> {
    sculpted_mesh(primitives, &[], resolution)
}

/// Largest grid offered by the one-shot SDF bake.
pub const MAX_BAKE_RESOLUTION: u32 = 512;

/// Resample the saved recipe on a fresh lattice for a mesh bake.
pub fn bake_mesh(
    source: Option<&Arc<MeshSource>>,
    primitives: &[Primitive],
    strokes: &[BrushStroke],
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    bake_stack(source, Stack::flat(primitives), strokes, resolution, adaptive_detail)
}

pub fn bake_stack(
    source: Option<&Arc<MeshSource>>,
    stack: Stack<'_>,
    strokes: &[BrushStroke],
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    match StrokePreviewCache::default().evaluate(
        source,
        stack,
        strokes,
        None,
        resolution,
        PreviewMode::Mesh { adaptive_detail, max_resolution: MAX_BAKE_RESOLUTION },
    )? {
        PreviewResult::Mesh(mesh) => Ok(mesh.map(|mesh| *mesh)),
        PreviewResult::Pages(_) => unreachable!(),
    }
}

/// Bake an analytic stack with world-origin mirror planes. The two halves
/// of each mirrored operand are united before its operation and blend.
pub fn bake_mirrored_stack(
    stack: Stack<'_>,
    mirrors: OperandMirrors,
    resolution: u32,
    adaptive_detail: bool,
) -> Result<Option<Mesh>, &'static str> {
    if mirrors.is_empty() {
        return bake_stack(None, stack, &[], resolution, adaptive_detail);
    }
    if !(MIN_RESOLUTION..=MAX_BAKE_RESOLUTION).contains(&resolution) || !stack.valid_with_mirrors(&mirrors) {
        return Err("SDF stack has invalid operands or exceeds its resolution limit");
    }
    let bounds = stack.prepare_with_mirrors(Vec3::ZERO, mirrors).bounds(Aabb::EMPTY);
    if bounds.is_empty() {
        return Ok(None);
    }
    let layout = SamplingLayout::new(bounds, resolution, 0.0, false);
    let samples =
        AnalyticSamples { layout, stack: stack.prepare_with_mirrors(layout.origin, mirrors), sweeps: Vec::new() };
    let field = sample_analytic_grid(samples, false);
    let fine_tiles = adaptive_detail.then(FxHashSet::default);
    Ok(contour(&field.grid, fine_tiles.as_ref()))
}

/// Apply brush sweeps in stroke order after the primitive stack.
pub fn sculpted_mesh(
    primitives: &[Primitive],
    strokes: &[BrushStroke],
    resolution: u32,
) -> Result<Option<Mesh>, &'static str> {
    StrokePreviewCache::default().mesh(primitives, strokes, None, resolution)
}

/// Keeps the committed field and tiled contour across live and settled edits.
#[derive(Default)]
pub struct StrokePreviewCache {
    styled: Option<Box<styled_pages::Snapshot>>,
    checkpoint: Option<Checkpoint>,
    history: VecDeque<(usize, Checkpoint)>,
    #[cfg(test)]
    replay_start: usize,
}

/// Updates to the viewport's independently drawable contour pages.
pub struct PreviewPages {
    /// The consumer must discard pages from the previous lattice.
    pub reset: bool,
    /// After reset, replace the whole page at each origin with Some(mesh).
    /// None deletes that origin, and omitted origins are unchanged.
    pub updates: Vec<([i32; 3], Option<Mesh>)>,
}

enum PreviewMode {
    Mesh { adaptive_detail: bool, max_resolution: u32 },
    StyledPages { adaptive_detail: bool },
    Pages,
}

enum PreviewResult {
    Mesh(Option<Box<Mesh>>),
    Pages(PreviewPages),
}

struct Checkpoint {
    layout: SamplingLayout,
    first_sampled: Option<usize>,
    coarse_sampling: bool,
    source: Option<Arc<MeshSource>>,
    primitives: Vec<Primitive>,
    groups: Vec<Group>,
    strokes: Vec<BrushStroke>,
    field: SampledField,
    surface: Option<TiledSurface>,
}

struct TiledSurface {
    band: VdbFloatGrid,
    tiles: TileContour,
    previous_overlay: FxHashSet<IVec3>,
}

impl TiledSurface {
    fn new(field: &SampledField, layout: SamplingLayout) -> Self {
        let band = if layout.dense { narrow_grid(field) } else { field.grid.clone() };
        let tiles = TileContour::new(layout.blocks);
        Self { band, tiles, previous_overlay: FxHashSet::default() }
    }

    fn apply_overlay(
        &mut self,
        field: &SampledField,
        overlay: &FxHashMap<IVec3, FieldTile>,
        dense: bool,
        changed: &mut FxHashSet<IVec3>,
    ) {
        changed.extend(std::mem::replace(&mut self.previous_overlay, overlay.keys().copied().collect()));
        changed.extend(overlay.keys().copied());
        changed.retain(|origin| {
            let source = match overlay.get(origin) {
                Some(tile) => tile.contour_leaf(*origin, field.grid.transform.voxel_size, field.grid.background),
                None => field.contour_leaf(*origin),
            };
            let mask = source.as_deref().map_or_else(BitMask512::default, |leaf| {
                if dense { narrow_mask(leaf, 3.0 * field.grid.transform.voxel_size) } else { leaf.mask }
            });
            if mask.is_empty() {
                return self.band.leaves.remove(origin).is_some();
            }
            let source = source.expect("a nonempty mask has a source tile");
            if self.band.leaves.get(origin).is_some_and(|old| {
                old.mask == mask
                    && old
                        .values
                        .iter()
                        .zip(source.values.iter())
                        .enumerate()
                        .all(|(i, (a, b))| !mask.is_set(i) || a.to_bits() == b.to_bits())
            }) {
                return false;
            }
            self.band.leaves.insert(*origin, LeafNode { mask, ..source.into_owned() });
            true
        });
    }
}

impl Checkpoint {
    fn snapshot(&self) -> Self {
        Self {
            layout: self.layout,
            first_sampled: self.first_sampled,
            coarse_sampling: self.coarse_sampling,
            source: self.source.clone(),
            primitives: self.primitives.clone(),
            groups: self.groups.clone(),
            strokes: self.strokes.clone(),
            field: self.field.clone(),
            surface: None,
        }
    }

    fn append_strokes(&mut self, strokes: &[BrushStroke]) -> FxHashSet<IVec3> {
        let mut changed = FxHashSet::default();
        let appended = &strokes[self.strokes.len()..];
        if appended.is_empty() {
            return changed;
        }
        let warm = self.surface.is_some();
        if self.layout.dense {
            let mut masks = mask_sweeps(&self.strokes, self.layout.origin);
            let mut layout = SamplingLayout {
                expand: self.strokes.iter().any(|stroke| stroke.operation == BrushOperation::AddClay),
                ..self.layout
            };
            for stroke in appended {
                layout.expand |= stroke.operation == BrushOperation::AddClay;
                match stroke.operation {
                    BrushOperation::ClearMask => masks.clear(),
                    operation if operation.is_mask() => masks.push(Sweep::new(stroke, self.layout.origin, 0.0)),
                    _ => {
                        for (origin, tile) in stroke_tiles(&self.field, stroke, layout, &masks, self.coarse_sampling) {
                            self.field.replace(origin, tile);
                            if warm {
                                changed.insert(origin);
                            }
                        }
                    }
                }
            }
        } else if appended
            .iter()
            .any(|stroke| !stroke.operation.is_mask() && stroke.operation != BrushOperation::Smooth)
        {
            let count = appended.iter().filter(|stroke| stroke.operation != BrushOperation::Smooth).count();
            // Replay the analytic recipe inside the changed leaves. The
            // old narrow band may lack interior samples a carve exposes.
            let samples = AnalyticSamples::new(
                Stack { primitives: &self.primitives, groups: &self.groups },
                strokes.iter(),
                self.layout,
            );
            for (origin, replacement) in samples.overlay(samples.sweeps.len() - count, self.field.grid.background) {
                self.field.replace(origin, replacement);
                if warm {
                    changed.insert(origin);
                }
            }
        }
        self.strokes.extend_from_slice(appended);
        changed
    }

    fn update_surface(
        &mut self,
        overlay: &FxHashMap<IVec3, FieldTile>,
        mut changed: FxHashSet<IVec3>,
    ) -> &mut TiledSurface {
        let fresh = self.surface.is_none();
        let surface = self.surface.get_or_insert_with(|| TiledSurface::new(&self.field, self.layout));
        surface.apply_overlay(&self.field, overlay, self.layout.dense, &mut changed);
        if fresh {
            changed.extend(surface.band.leaves.keys().copied());
        }
        if !changed.is_empty() {
            surface.tiles.update(&surface.band, &changed);
        }
        surface
    }
}

#[derive(Clone, Copy, PartialEq)]
struct SamplingLayout {
    origin: Vec3,
    h: f32,
    blocks: IVec3,
    sample_range: f32,
    dense: bool,
    expand: bool,
}

impl SamplingLayout {
    fn new(bounds: Aabb, resolution: u32, margin: f32, dense: bool) -> Self {
        let extent = bounds.extent();
        // Keep neighboring samples distinguishable at large world coordinates.
        let world_size = bounds.min.abs().max(bounds.max.abs()).max_element();
        let h = (extent.max_element() / resolution as f32).max(1e-5).max(2.0 * f32::EPSILON * world_size);
        let padding_cells = if dense { 6 } else { 3 };
        let cells = (extent / h).ceil().as_ivec3() + IVec3::splat(2 * padding_cells + 1);
        Self {
            origin: bounds.min - Vec3::splat(padding_cells as f32 * h),
            h,
            blocks: (cells + IVec3::splat(LEAF_DIM - 1)) / LEAF_DIM,
            sample_range: if dense { 6.0 * h + margin } else { 3.0 * h },
            dense,
            expand: false,
        }
    }

    /// Candidate leaves in a sweep's local bounds, padded by a sample to
    /// tolerate rounding as bounds are converted from world units.
    fn origins_in(self, bounds: Aabb) -> impl Iterator<Item = IVec3> {
        let min = VdbFloatGrid::leaf_origin((bounds.min / self.h - Vec3::ONE).floor().as_ivec3()) / LEAF_DIM;
        let max = VdbFloatGrid::leaf_origin((bounds.max / self.h + Vec3::ONE).floor().as_ivec3()) / LEAF_DIM;
        let (min, max) =
            if self.expand { (min, max) } else { (min.max(IVec3::ZERO), max.min(self.blocks - IVec3::ONE)) };
        (min.z..=max.z).flat_map(move |z| {
            (min.y..=max.y).flat_map(move |y| (min.x..=max.x).map(move |x| IVec3::new(x, y, z) * LEAF_DIM))
        })
    }
}

impl StrokePreviewCache {
    pub fn mesh(
        &mut self,
        primitives: &[Primitive],
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
    ) -> Result<Option<Mesh>, &'static str> {
        self.mesh_with_detail(primitives, strokes, pending, resolution, false)
    }

    /// Keep fine contour cells near brush edits and simplify smooth areas.
    pub fn mesh_with_detail(
        &mut self,
        primitives: &[Primitive],
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
    ) -> Result<Option<Mesh>, &'static str> {
        self.mesh_with_source(None, primitives, strokes, pending, resolution, adaptive_detail)
    }

    /// Rebuild or extend the sampled recipe for the given immutable source.
    pub fn mesh_with_source(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        primitives: &[Primitive],
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
    ) -> Result<Option<Mesh>, &'static str> {
        self.mesh_with_stack(source, Stack::flat(primitives), strokes, pending, resolution, adaptive_detail)
    }

    pub fn mesh_with_stack(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
    ) -> Result<Option<Mesh>, &'static str> {
        match self.evaluate(
            source,
            stack,
            strokes,
            pending,
            resolution,
            PreviewMode::Mesh { adaptive_detail, max_resolution: MAX_RESOLUTION },
        )? {
            PreviewResult::Mesh(mesh) => Ok(mesh.map(|mesh| *mesh)),
            PreviewResult::Pages(_) => unreachable!(),
        }
    }

    /// Regenerate only changed drawable pages for an interactive preview.
    pub fn pages_with_source(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        primitives: &[Primitive],
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
    ) -> Result<PreviewPages, &'static str> {
        self.pages_with_stack(source, Stack::flat(primitives), strokes, pending, resolution)
    }

    pub fn pages_with_stack(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
    ) -> Result<PreviewPages, &'static str> {
        // The raw tile stream has a different page ownership scheme.
        if self.styled.take().is_some() {
            self.checkpoint = None;
        }
        match self.evaluate(source, stack, strokes, pending, resolution, PreviewMode::Pages)? {
            PreviewResult::Pages(pages) => Ok(pages),
            PreviewResult::Mesh(_) => unreachable!(),
        }
    }

    fn evaluate(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        mode: PreviewMode,
    ) -> Result<PreviewResult, &'static str> {
        let (adaptive_detail, max_resolution) = match mode {
            PreviewMode::Mesh { adaptive_detail, max_resolution } => (adaptive_detail, max_resolution),
            PreviewMode::Pages => (false, MAX_RESOLUTION),
            PreviewMode::StyledPages { adaptive_detail } => (adaptive_detail, MAX_RESOLUTION),
        };
        if !(MIN_RESOLUTION..=max_resolution).contains(&resolution) {
            return Err("SDF draft exceeds its shape or resolution limit");
        }
        let expanded;
        let stack = if stack.has_arrays() {
            expanded = stack.expand_arrays(OperandMirrors::default(), &Default::default())?;
            expanded.stack()
        } else if stack.valid() {
            stack
        } else {
            return Err("SDF stack has invalid shapes or groups");
        };
        let all = strokes.iter().chain(pending);
        let count = strokes.len() + usize::from(pending.is_some());
        if count > MAX_BRUSH_STROKES
            || all.clone().any(|stroke| !stroke.valid())
            || all.clone().map(|stroke| stroke.points.len()).sum::<usize>() > MAX_BRUSH_POINTS
        {
            return Err("SDF brush strokes exceed their size limit or contain invalid points");
        }
        let first_clay = all.clone().position(|stroke| stroke.operation == BrushOperation::AddClay);
        let base = all.clone().take(first_clay.unwrap_or(count));
        let primitive_bounds = stack.bounds(source.map_or(Aabb::EMPTY, |source| source.bounds()));
        let mut bounds = base
            .clone()
            .filter(|stroke| stroke.operation.is_additive())
            .map(BrushStroke::bounds)
            .fold(primitive_bounds, |bounds, next| bounds.union(&next));
        if bounds.is_empty() {
            self.checkpoint = None;
            self.history.clear();
            return Ok(match mode {
                PreviewMode::Mesh { .. } | PreviewMode::StyledPages { .. } => PreviewResult::Mesh(None),
                PreviewMode::Pages => PreviewResult::Pages(PreviewPages { reset: true, updates: Vec::new() }),
            });
        }

        // Reserve the same space for every target within this grab's reach.
        // This keeps the lattice stable while the pointer changes direction.
        for stroke in base.filter(|stroke| stroke.operation == BrushOperation::Grab) {
            let travel = Vec3::splat(stroke.radius * MAX_GRAB_RADIUS_FRACTION);
            let reach = Vec3::splat(stroke.radius) + travel;
            let anchor = stroke.points[0];
            let moved =
                Aabb { min: (bounds.min - travel).max(anchor - reach), max: (bounds.max + travel).min(anchor + reach) };
            if !moved.is_empty() {
                bounds = bounds.union(&moved);
            }
        }

        let first_sampled = source.map(|_| 0).or_else(|| {
            all.clone().position(|stroke| {
                stroke.operation == BrushOperation::Grab
                    || stroke.operation == BrushOperation::Smooth && stroke.amount > 0.0
            })
        });
        // Keep enough signed values for later height limits and pull sampling.
        let margin = all
            .clone()
            .map(|stroke| match stroke.operation {
                BrushOperation::Grab => stroke.radius * MAX_GRAB_RADIUS_FRACTION,
                _ => stroke.surface_limit().unwrap_or_else(|| stroke.blend_width()),
            })
            .fold(0.0, f32::max);
        let primitive_margin = if source.is_some() {
            let prepared = stack.prepare(Vec3::ZERO);
            prepared
                .shapes
                .iter()
                .map(|(p, _)| p.blend + prefix_depth(p.operation))
                .chain(prepared.groups.iter().map(|g| g.blend + prefix_depth(g.operation)))
                .sum()
        } else {
            0.0
        };
        let mut layout = SamplingLayout::new(bounds, resolution, margin.max(primitive_margin), first_sampled.is_some());
        if let Some(first_clay) = first_clay {
            layout.expand = true;
            check_growth_budget(all.clone().skip(first_clay), layout)?;
        }
        let fine_tiles = adaptive_detail.then(|| detail_tiles(all.clone(), layout));
        let coarse_sampling = adaptive_detail
            && layout.dense
            && resolution >= 64
            && stack.groups.is_empty()
            // The analytic coarse interpolant assumes a single unscaled copy.
            && !stack.primitives.iter().any(|p| {
                p.enabled && (p.local_scale != Vec3::ONE || p.symmetry.copies() > 1 || matches!(p.shape, Shape::Spline { .. }))
            });
        // Match the lattice and the entire stored stroke prefix before
        // reusing a field, including after undo or a divergent edit.
        let matches = |saved: &Checkpoint| {
            saved.layout == (SamplingLayout { expand: saved.layout.expand, ..layout })
                && saved.first_sampled == first_sampled
                && saved.coarse_sampling == coarse_sampling
                && match (&saved.source, source) {
                    (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                    (None, None) => true,
                    _ => false,
                }
                && saved.primitives == stack.primitives
                && saved.groups == stack.groups
                && strokes.starts_with(&saved.strokes)
        };
        let matched = self.checkpoint.as_ref().is_some_and(matches);
        let mut reused = None;
        if !matched {
            // A Boolean edit can affect the whole field. Re-evaluate the
            // samples, but retain contour cells whose band is unchanged.
            if matches!(mode, PreviewMode::StyledPages { .. })
                && let Some(old) = &mut self.checkpoint
                && old.layout == layout
            {
                reused = old.surface.take();
            }
            self.checkpoint = Some(
                if let Some((_, saved)) =
                    self.history.iter().filter(|(_, saved)| matches(saved)).max_by_key(|(_, saved)| saved.strokes.len())
                {
                    saved.snapshot()
                } else {
                    let seed_len = first_sampled.into_iter().chain(first_clay).fold(strokes.len(), usize::min);
                    let seed = &strokes[..seed_len];
                    let field = match source {
                        Some(source) => sample_mesh_grid(source, stack, layout)?,
                        None => sample_grid(stack, seed.iter(), layout, coarse_sampling),
                    };
                    Checkpoint {
                        layout,
                        first_sampled,
                        coarse_sampling,
                        source: source.cloned(),
                        primitives: stack.primitives.to_vec(),
                        groups: stack.groups.to_vec(),
                        strokes: seed.to_vec(),
                        field,
                        surface: None,
                    }
                },
            );
        }
        let saved = self.checkpoint.as_mut().expect("stroke checkpoint initialized");
        saved.layout = layout;
        let appended = saved.strokes.len() < strokes.len();
        #[cfg(test)]
        {
            self.replay_start = saved.strokes.len();
        }
        let mut changed = saved.append_strokes(strokes);
        if let Some(surface) = reused {
            changed.extend(surface.band.leaves.keys().copied());
            changed.extend(saved.field.grid.leaves.keys().copied());
            changed.extend(saved.field.coarse.keys().copied());
            saved.surface = Some(surface);
        }
        if matched && appended {
            remember_field(&mut self.history, saved, matches);
        }
        if pending.is_none() && !matched && matches!(mode, PreviewMode::Mesh { .. }) {
            // Cold builds and one-shot baking avoid building a tile cache.
            let mesh = if layout.dense {
                contour(&narrow_grid(&saved.field), fine_tiles.as_ref())
            } else {
                contour(&saved.field.grid, fine_tiles.as_ref())
            };
            return Ok(PreviewResult::Mesh(mesh.map(Box::new)));
        }

        let overlay = if let Some(pending) = pending.filter(|stroke| !stroke.operation.is_mask()) {
            if layout.dense {
                let masks = mask_sweeps(strokes, layout.origin);
                stroke_tiles(&saved.field, pending, layout, &masks, coarse_sampling)
            } else if pending.operation == BrushOperation::Smooth {
                // A zero-strength Smooth can reach the sparse path.
                FxHashMap::default()
            } else {
                let samples = AnalyticSamples::new(stack, all, layout);
                samples.overlay(samples.sweeps.len() - 1, saved.field.grid.background)
            }
        } else {
            FxHashMap::default()
        };
        let surface = saved.update_surface(&overlay, changed);
        Ok(match mode {
            PreviewMode::Mesh { .. } | PreviewMode::StyledPages { .. } => {
                PreviewResult::Mesh(surface.tiles.mesh(surface.band.transform, fine_tiles.as_ref()).map(Box::new))
            }
            PreviewMode::Pages => PreviewResult::Pages(surface.tiles.take_pages(&surface.band)),
        })
    }
}

fn remember_field(
    history: &mut VecDeque<(usize, Checkpoint)>,
    current: &Checkpoint,
    matches: impl Fn(&Checkpoint) -> bool,
) {
    // Limit both the replay interval and retained copy size. Save working
    // fields only, following Kizamu §§4.3 and 5.3. GPU pages and contour
    // overlays remain specific to the active preview.
    const INTERVAL: usize = 8;
    const MAX_SNAPSHOTS: usize = 4;
    const MAX_BYTES: usize = 24 * 1024 * 1024;
    let count = current.strokes.len();
    if count == 0
        || !count.is_multiple_of(INTERVAL)
        || history.iter().any(|(_, entry)| entry.strokes.len() == count && matches(entry))
    {
        return;
    }
    let bytes = current.field.snapshot_bytes()
        + current.strokes.iter().map(|stroke| stroke.points.len() + stroke.normals.len()).sum::<usize>()
            * size_of::<Vec3>()
        + count * size_of::<BrushStroke>();
    if bytes > MAX_BYTES {
        return;
    }
    while history.len() >= MAX_SNAPSHOTS || history.iter().map(|(bytes, _)| *bytes).sum::<usize>() + bytes > MAX_BYTES {
        history.pop_front();
    }
    history.push_back((bytes, current.snapshot()));
}

fn check_growth_budget<'a>(
    strokes: impl Iterator<Item = &'a BrushStroke>,
    layout: SamplingLayout,
) -> Result<(), &'static str> {
    // Bound both live overlay allocation and stored field growth. Count
    // distinct candidates, not the volume of the enclosing box.
    const MAX_TILES: usize = 32_768;
    let mut origins = FxHashSet::default();
    for stroke in strokes.filter(|stroke| !stroke.operation.is_mask()) {
        let sweep = Sweep::new(stroke, layout.origin, layout.sample_range.max(4.0 * layout.h));
        for segment in sweep.segments {
            for origin in layout.origins_in(segment.band_bounds) {
                origins.insert(origin);
                if origins.len() > MAX_TILES {
                    return Err("Voxel tile budget reached. Undo the stroke or lower the starting resolution.");
                }
            }
        }
    }
    Ok(())
}

struct AnalyticSamples<'a> {
    layout: SamplingLayout,
    stack: PreparedStack,
    sweeps: Vec<Sweep<'a>>,
}

impl<'a> AnalyticSamples<'a> {
    fn new(stack: Stack<'_>, strokes: impl Iterator<Item = &'a BrushStroke>, layout: SamplingLayout) -> Self {
        let stack = stack.prepare(layout.origin);
        let sweeps = strokes
            .filter(|stroke| stroke.operation != BrushOperation::Smooth)
            .map(|stroke| Sweep::new(stroke, layout.origin, layout.sample_range))
            .collect();
        Self { layout, stack, sweeps }
    }

    fn overlay(&self, first: usize, background: f32) -> FxHashMap<IVec3, FieldTile> {
        let first_clay = self.sweeps.iter().position(|sweep| sweep.stroke.operation == BrushOperation::AddClay);
        let origins_for = |index: usize| {
            self.sweeps[index]
                .origins(SamplingLayout { expand: first_clay.is_some_and(|clay| index >= clay), ..self.layout })
        };
        let origins = if first + 1 == self.sweeps.len() {
            origins_for(first)
        } else {
            (first..self.sweeps.len())
                .filter(|&index| !self.sweeps[index].stroke.operation.is_mask())
                .flat_map(origins_for)
                .collect::<FxHashSet<_>>()
                .into_iter()
                .collect()
        };
        origins
            .into_par_iter()
            .map(|origin| {
                // Background replaces an old tile when its surface moves away.
                (origin, self.leaf(origin, background, false))
            })
            .collect()
    }

    fn leaf(&self, origin: IVec3, background: f32, coarse_sampling: bool) -> FieldTile {
        let SamplingLayout { h, sample_range, dense, .. } = self.layout;
        let bounds = leaf_bounds(origin, h);
        let mut nearby = nearby_sweeps(&self.sweeps, bounds);
        let masked = nearby.iter().any(|(stroke, _)| stroke.operation == BrushOperation::PaintMask);
        if !masked {
            nearby.retain(|(stroke, _)| !stroke.operation.is_mask());
        }
        let field_at = |p| {
            let mut field = compose_stack(f32::INFINITY, &self.stack, p);
            if masked {
                let mut weight = 0.0;
                for (stroke, segments) in &nearby {
                    match stroke.operation {
                        BrushOperation::ClearMask => weight = 0.0,
                        BrushOperation::PaintMask | BrushOperation::EraseMask => {
                            weight = mask_weight(weight, sweep_distance(segments, p, stroke.radius), stroke);
                        }
                        _ if weight < 1.0 => {
                            let edited = compose_brush(field, brush_distance(segments, p, stroke), stroke);
                            field = restrict_edit(field, edited, weight, sample_range);
                        }
                        _ => {}
                    }
                }
            } else {
                for (stroke, segments) in &nearby {
                    field = compose_brush(field, brush_distance(segments, p, stroke), stroke);
                }
            }
            field
        };
        // Mask feathers and a rotating chisel frame can change the field's
        // slope. Sample intersecting tiles before narrow-band filtering.
        let oriented = nearby.iter().any(|(stroke, _)| matches!(stroke.operation, BrushOperation::Chisel(_)));
        let leaf_radius = (LEAF_DIM - 1) as f32 * 0.5 * 3.0_f32.sqrt() * h;
        if !masked && !oriented {
            let center = field_at(bounds.center());
            if !dense && center.abs() > sample_range + leaf_radius {
                return FieldTile::Background;
            }
            // The 1-Lipschitz bound keeps every sample past the clamp.
            // Leave a small numerical margin at the classification boundary.
            if dense && center.abs() > sample_range + leaf_radius + 0.01 * h {
                return if center < 0.0 { FieldTile::Inside } else { FieldTile::Background };
            }
        }
        if coarse_sampling
            && nearby.iter().all(|(stroke, _)| stroke.operation.is_mask())
            && let Some(tile) = CoarseTile::sample(&self.stack.shapes, origin, bounds, h, sample_range)
        {
            return tile;
        }
        let mut leaf = LeafNode::new(origin, background);
        for offset in 0..LEAF_VOXELS {
            let value = field_at(leaf.coord_of(offset).as_vec3() * h);
            if dense {
                leaf.set(offset, value.clamp(-sample_range, sample_range));
            } else if value.abs() <= sample_range {
                leaf.set(offset, value);
            }
        }
        if dense {
            FieldTile::from_dense(leaf, background)
        } else if leaf.mask.is_empty() {
            FieldTile::Background
        } else {
            FieldTile::Samples(leaf)
        }
    }
}

fn sample_grid<'a>(
    stack: Stack<'_>,
    strokes: impl Iterator<Item = &'a BrushStroke>,
    layout: SamplingLayout,
    coarse_sampling: bool,
) -> SampledField {
    sample_analytic_grid(AnalyticSamples::new(stack, strokes, layout), coarse_sampling)
}

fn sample_analytic_grid(samples: AnalyticSamples<'_>, coarse_sampling: bool) -> SampledField {
    let SamplingLayout { origin, h, blocks, sample_range, .. } = samples.layout;
    let mut grid = VdbFloatGrid::new("SDF model", h, sample_range.max(4.0 * h));
    grid.transform.origin = origin;
    let saved = (0..blocks.x * blocks.y * blocks.z)
        .into_par_iter()
        .filter_map(|i| {
            let origin = IVec3::new(i % blocks.x, i / blocks.x % blocks.y, i / (blocks.x * blocks.y)) * LEAF_DIM;
            let tile = samples.leaf(origin, grid.background, coarse_sampling);
            (!matches!(tile, FieldTile::Background)).then_some((origin, tile))
        })
        .collect::<Vec<_>>();
    let mut field = SampledField::new(grid);
    for (origin, tile) in saved {
        field.replace(origin, tile);
    }
    field
}

fn sample_mesh_grid(
    source: &MeshSource,
    stack: Stack<'_>,
    layout: SamplingLayout,
) -> Result<SampledField, &'static str> {
    let SamplingLayout { origin, h, blocks, sample_range, .. } = layout;
    let positions = source.positions().iter().map(|&p| p - origin).collect();
    let mut mesh = Mesh::new(positions, source.triangles().to_vec());
    if mesh.triangle_count() != source.triangles().len() || oxy_mesh::topo::inspect_import(&mesh).has_findings() {
        return Err("SDF conversion needs a closed, consistently wound mesh without degenerate faces");
    }
    let volume = mesh.signed_volume();
    if volume == 0.0 {
        return Err("The mesh must enclose a volume");
    }
    if volume < 0.0 {
        for face in &mut mesh.triangles {
            face.swap(1, 2);
        }
    }
    // Long triangles can cover most of the lattice, even on a mesh with
    // few faces. Bound the exact-distance pass before it allocates bins.
    const MAX_RASTER_SAMPLES: f32 = 80_000_000.0;
    let mut raster_samples = 0.0;
    for face in &mesh.triangles {
        let [a, b, c] = face.map(|i| mesh.positions[i as usize]);
        let span = (a.max(b).max(c) - a.min(b).min(c)) / h;
        raster_samples += (span.ceil() + Vec3::splat(5.0)).element_product();
        if raster_samples > MAX_RASTER_SAMPLES {
            return Err("This mesh exceeds the SDF conversion budget at the chosen resolution");
        }
    }

    let raster = crate::mesh_to_level_set_signed(
        &mesh.positions,
        &mesh.triangles,
        crate::MeshToVolumeOptions { voxel_size: h, half_width: 6.0 },
        &crate::Signing { sign: None, thin_wall_if_open: false },
    );
    if !raster.leaves.values().any(|leaf| leaf.values.iter().any(|&d| d < 0.0)) {
        return Err("The mesh has no sampled interior at this resolution");
    }
    let mut grid = VdbFloatGrid::new("SDF model", h, sample_range);
    grid.transform.origin = origin;
    let samples = AnalyticSamples::new(stack, std::iter::empty(), layout);
    // Blends, relief, and hollowing can read beyond the source's six-cell band.
    // Extend saturated distances with the original sign and indexed surface.
    let distance_index = (samples.stack.shapes.iter().any(|(p, _)| p.blend > 0.0 || prefix_depth(p.operation) > 0.0)
        || samples.stack.groups.iter().any(|g| g.blend > 0.0 || prefix_depth(g.operation) > 0.0))
    .then(|| oxy_mesh::raycast::RaycastIndex::new(&mesh));
    let tiles: Vec<_> = (0..blocks.x * blocks.y * blocks.z)
        .into_par_iter()
        .filter_map(|i| {
            let origin = IVec3::new(i % blocks.x, i / blocks.x % blocks.y, i / (blocks.x * blocks.y)) * LEAF_DIM;
            let original = raster.leaves.get(&origin);
            if original.is_none() && samples.stack.shapes.is_empty() {
                return None;
            }
            let mut leaf = LeafNode::new(origin, sample_range);
            for offset in 0..LEAF_VOXELS {
                let signed = original.map_or(raster.background, |leaf| leaf.values[offset]);
                let point = leaf.coord_of(offset).as_vec3() * h;
                let base = if signed.abs() >= raster.background {
                    distance_index
                        .as_ref()
                        .map_or(sample_range, |index| index.surface_distance(&mesh, point, sample_range))
                        .copysign(signed)
                } else {
                    signed
                };
                let value = compose_stack(base, &samples.stack, point).clamp(-sample_range, sample_range);
                leaf.set(offset, value);
            }
            let tile = FieldTile::from_dense(leaf, sample_range);
            (!matches!(tile, FieldTile::Background)).then_some((origin, tile))
        })
        .collect();
    let mut field = SampledField::new(grid);
    for (origin, tile) in tiles {
        field.replace(origin, tile);
    }
    Ok(field)
}

fn detail_tiles<'a>(strokes: impl Iterator<Item = &'a BrushStroke>, layout: SamplingLayout) -> FxHashSet<IVec3> {
    let mut fine = FxHashSet::default();
    let block_count = (layout.blocks.x * layout.blocks.y * layout.blocks.z) as usize;
    let mut stroke_layout = SamplingLayout { expand: false, ..layout };
    for stroke in strokes.filter(|s| !s.operation.is_mask()) {
        stroke_layout.expand |= stroke.operation == BrushOperation::AddClay;
        let sweep = Sweep::new(stroke, layout.origin, 2.0 * layout.h);
        for segment in &sweep.segments {
            // Leave a halo around the footprint to keep the groove and its
            // immediate boundary at the chosen sampling resolution.
            let margin = Vec3::splat(2.0 * layout.h);
            fine.extend(
                stroke_layout
                    .origins_in(Aabb { min: segment.band_bounds.min - margin, max: segment.band_bounds.max + margin }),
            );
            if !layout.expand && fine.len() == block_count {
                return fine;
            }
        }
    }
    fine
}

fn contour(grid: &VdbFloatGrid, fine_tiles: Option<&FxHashSet<IVec3>>) -> Option<Mesh> {
    volume_to_mesh_with_detail(
        grid,
        VolumeToMeshOptions { smooth_passes: 0, ..VolumeToMeshOptions::default() },
        fine_tiles,
    )
}

fn narrow_mask(leaf: &LeafNode, band: f32) -> BitMask512 {
    let mut mask = BitMask512::default();
    for (offset, &value) in leaf.values.iter().enumerate() {
        if value.abs() <= band {
            mask.set_on(offset);
        }
    }
    mask
}

fn narrow_grid(field: &SampledField) -> VdbFloatGrid {
    let h = field.grid.transform.voxel_size;
    let mut grid = VdbFloatGrid::new("SDF model", h, 4.0 * h);
    grid.transform = field.grid.transform;
    let explicit = field.grid.leaves.par_iter().filter_map(|(&origin, leaf)| {
        let mask = narrow_mask(leaf, 3.0 * h);
        (!mask.is_empty()).then(|| (origin, LeafNode { mask, ..leaf.clone() }))
    });
    let coarse = field.coarse.par_iter().filter_map(|(&origin, tile)| {
        let mut leaf = tile.expand(origin, h, field.grid.background, false);
        leaf.mask = narrow_mask(&leaf, 3.0 * h);
        (!leaf.mask.is_empty()).then_some((origin, leaf))
    });
    grid.leaves = explicit.chain(coarse).collect();
    grid
}

fn stroke_tiles(
    field: &SampledField,
    stroke: &BrushStroke,
    layout: SamplingLayout,
    masks: &[Sweep<'_>],
    coarse_sampling: bool,
) -> FxHashMap<IVec3, FieldTile> {
    let sample_range = layout.sample_range;
    let h = field.grid.transform.voxel_size;
    let sweep = Sweep::new(stroke, field.grid.transform.origin, sample_range);
    let smooth = stroke.operation == BrushOperation::Smooth;
    let grab = (stroke.operation == BrushOperation::Grab).then(|| (stroke.points[1] - stroke.points[0]) / h);
    if smooth && stroke.amount == 0.0 {
        return FxHashMap::default();
    }
    // Every output tile reads neighboring samples from the previous field.
    // A stroke therefore needs its affected tiles, not a whole-grid snapshot.
    let tap = ((0.15 * stroke.radius / h).round() as i32).clamp(1, 3);
    sweep
        .origins(layout)
        .into_par_iter()
        .filter_map(|origin| {
            let bounds = leaf_bounds(origin, h);
            let segments = sweep.near(bounds);
            if segments.is_empty() {
                return None;
            }
            let masks = nearby_sweeps(masks, bounds);
            let mut leaf = field.dense_leaf(origin);
            let mut changed = false;
            for offset in 0..LEAF_VOXELS {
                let coord = leaf.coord_of(offset);
                let point = coord.as_vec3() * h;
                let protection = sample_mask(&masks, point);
                if protection == 1.0 {
                    continue;
                }
                let shape = brush_distance(&segments, point, stroke);
                let value = &mut leaf.values[offset];
                let before = *value;
                if let Some(pull) = grab {
                    if shape < 0.0 && pull != Vec3::ZERO {
                        let t = (-shape / stroke.radius).min(1.0);
                        let weight = (1.0 - protection) * t * t * (3.0 - 2.0 * t);
                        // Pull from the frozen field so returning the pointer
                        // to a previous position produces the same surface.
                        *value = trilinear(coord.as_vec3() - pull * weight, |c| field.dense_value(c));
                    }
                } else if smooth {
                    if shape < 0.0 {
                        let t = (-shape / stroke.radius).min(1.0);
                        let weight = (1.0 - protection) * stroke.amount * t * t * (3.0 - 2.0 * t);
                        let average = [IVec3::X, IVec3::Y, IVec3::Z]
                            .iter()
                            .map(|&axis| field.dense_value(coord + axis * tap) + field.dense_value(coord - axis * tap))
                            .sum::<f32>()
                            / 6.0;
                        *value += weight * (average - *value);
                    }
                } else {
                    let edited = compose_brush(*value, shape, stroke);
                    *value = restrict_edit(*value, edited, protection, sample_range).clamp(-sample_range, sample_range);
                }
                changed |= value.to_bits() != before.to_bits();
            }
            if !changed {
                return None;
            }
            let dense = FieldTile::from_dense(leaf, field.grid.background);
            let tile = if coarse_sampling
                && masks.is_empty()
                && field.may_coarsen_edit(origin)
                && let FieldTile::Samples(leaf) = &dense
                && let Some(coarse) = CoarseTile::from_edited(leaf, h)
            {
                FieldTile::Coarse(coarse)
            } else {
                dense
            };
            Some((origin, tile))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{raycast::RaycastIndex, topo::check_manifold};

    fn sphere(operation: Operation) -> Primitive {
        Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, operation)
    }

    #[test]
    fn groups_fold_as_one_operand_instead_of_inlining_children() {
        let root = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let child = Primitive::new(Shape::Sphere { radius: 0.25 }, Vec3::X * 0.45, Operation::Add);
        let shapes = [root, child, Primitive { center: -child.center, ..child }];
        let group = Group {
            center: Vec3::Z * 0.1,
            degrees: Vec3::Z * 90.0,
            scale: 1.35,
            operation: Operation::Subtract,
            blend: 0.1,
            ..Group::new(1, 2, Vec3::ZERO)
        };
        let field = |group, point| {
            compose_stack(f32::INFINITY, &Stack { primitives: &shapes, groups: &[group] }.prepare(Vec3::ZERO), point)
        };
        let moved_child = group.to_world(child.center);
        assert!(field(group, moved_child) > 0.3);
        assert!(field(group, child.center) < -0.4);
        let intersect = Group { operation: Operation::Intersect, ..group };
        assert!(field(intersect, moved_child) < 0.0);
        assert!(field(intersect, Vec3::ZERO) > 0.0);
        let disabled = Group { enabled: false, ..group };
        assert!(field(disabled, moved_child) < 0.0);

        // The transformed children have no seed of their own when both
        // become cutters. That group must behave like an empty row.
        let cutters = [
            root,
            Primitive { operation: Operation::Subtract, ..child },
            Primitive { operation: Operation::Intersect, ..child },
        ];
        let empty = Stack { primitives: &cutters, groups: &[intersect] }.prepare(Vec3::ZERO);
        assert_eq!(compose_stack(f32::INFINITY, &empty, Vec3::ZERO), -1.0);
    }

    #[test]
    fn rotated_cylinder_capsule_and_rounded_box_have_signed_distances_and_closed_meshes() {
        let degrees = Vec3::Z * 90.0;
        for (shape, on_surface, half) in [
            (Shape::Cylinder { radius: 0.5, height: 2.0, degrees }, Vec3::Y, Vec3::new(1.0, 0.5, 0.5)),
            (Shape::Capsule { radius: 0.5, length: 2.0, degrees }, Vec3::Y * 1.5, Vec3::new(1.5, 0.5, 0.5)),
            (
                Shape::RoundedBox { size: Vec3::new(1.0, 2.0, 1.5), rounding: 0.2, degrees },
                Vec3::Y,
                Vec3::new(1.0, 0.5, 0.75),
            ),
        ] {
            let shape = Primitive::new(shape, Vec3::ZERO, Operation::Add);
            let point = shape.shape.rotation() * on_surface;
            let stack = Stack::flat(std::slice::from_ref(&shape)).prepare(Vec3::ZERO);
            assert!(operand_distance(&stack, 0, Vec3::ZERO) < 0.0);
            assert!(operand_distance(&stack, 0, point).abs() < 1e-5);
            assert!(operand_distance(&stack, 0, point * 1.05) > 0.0);
            assert!(shape.bounds().max.abs_diff_eq(half, 1e-5));
            assert!(check_manifold(&mesh(&[shape], 48).unwrap().unwrap()).is_manifold);
        }
    }

    #[test]
    fn primitive_changes_evaluate_in_order_and_disabled_shapes_leave_no_trace() {
        let solid = sphere(Operation::Add);
        let clip = Primitive::new(
            Shape::RoundedBox { size: Vec3::new(0.8, 2.8, 2.8), rounding: 0.1, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Intersect,
        );
        let disabled = Primitive { enabled: false, center: Vec3::X * 100.0, ..solid };
        let base = mesh(&[solid], 48).unwrap().unwrap();
        let ignored = mesh(&[disabled, solid], 48).unwrap().unwrap();
        assert_eq!(ignored.positions, base.positions);
        assert_eq!(ignored.triangles, base.triangles);
        assert!(mesh(&[disabled], 48).unwrap().is_none());
        let intersected = mesh(&[solid, clip], 48).unwrap().unwrap();
        assert!(intersected.bounds().max.x < 0.44);
        let reversed = mesh(&[clip, solid], 48).unwrap().unwrap();
        assert_eq!(reversed.positions, base.positions);
        assert_eq!(reversed.triangles, base.triangles);
        let disjoint = Primitive { center: Vec3::X * 5.0, ..clip };
        assert!(mesh(&[solid, disjoint], 48).unwrap().is_none());
        assert!(mesh(&[solid, disjoint, solid], 48).unwrap().is_some());

        // At a shared boundary, the three operations soften their joins in
        // opposite directions. Zero width gives the exact hard Boolean.
        for (operation, expected) in [(Operation::Add, -0.1), (Operation::Subtract, 0.1), (Operation::Intersect, 0.1)] {
            assert_eq!(compose(0.0, 0.0, operation, 0.0, BlendProfile::Smooth), 0.0);
            assert!((compose(0.0, 0.0, operation, 0.4, BlendProfile::Smooth) - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn chamfer_growth_fits_inside_the_bake_bounds() {
        let solid = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add);
        let blend = Primitive { blend: 0.4, blend_profile: BlendProfile::Chamfer, ..solid };
        let shapes = [solid, blend];
        let stack = Stack::flat(&shapes);
        let bounds = stack.bounds(Aabb::EMPTY);
        assert_eq!(bounds.max, Vec3::splat(0.7));
        assert_eq!(bounds.min, Vec3::splat(-0.7));
        let mesh = bake_stack(None, stack, &[], 64, false).unwrap().unwrap();
        assert!(mesh.bounds().max.abs_diff_eq(bounds.max, 0.01));
        assert!(mesh.bounds().min.abs_diff_eq(bounds.min, 0.01));
    }

    #[test]
    fn blended_join_to_a_converted_mesh_uses_distances_outside_its_raster_band() {
        let cube = oxy_mesh::primitives::cube(1, 2.0);
        let source = MeshSource::new(cube.positions.clone(), cube.triangles.clone()).unwrap();
        let surface = source.bounds().max.x;
        let radius = 0.5;
        let gap = 0.4;
        let blend = 1.0;
        let shape = Primitive {
            blend,
            ..Primitive::new(Shape::Sphere { radius }, Vec3::X * (surface + gap + radius), Operation::Add)
        };
        let bounds = source.bounds().union(&shape.bounds());
        let layout = SamplingLayout::new(bounds, 112, blend, true);
        let point = Vec3::X * (surface + gap * 0.5);
        assert!(6.0 * layout.h < gap * 0.5);
        let coord = ((point - layout.origin) / layout.h).round().as_ivec3();
        let material = sample_mesh_grid(&source, Stack::flat(&[shape]), layout).unwrap();
        let local = layout.origin + coord.as_vec3() * layout.h;
        let expected = compose(
            local.x - surface,
            local.distance(shape.center) - radius,
            Operation::Add,
            blend,
            BlendProfile::Smooth,
        );
        assert!(expected < 0.0);
        assert!((material.dense_value(coord) - expected).abs() < 0.002);
    }

    #[test]
    fn live_pages_change_locally_and_match_the_settled_surface() {
        let shapes = [sphere(Operation::Add)];
        let resolution = 40;
        let history = [BrushStroke::new(
            BrushOperation::AddClay,
            0.32,
            0.0,
            (0..=36).map(|step| Vec3::NEG_X * (0.9 + 0.25 * step as f32)).collect(),
        )];
        let mut cache = StrokePreviewCache::default();
        let mut pages = FxHashMap::default();
        let apply = |pages: &mut FxHashMap<_, _>, update: PreviewPages| {
            if update.reset {
                pages.clear();
            }
            for (key, mesh) in update.updates {
                if let Some(mesh) = mesh {
                    pages.insert(key, mesh);
                } else {
                    pages.remove(&key);
                }
            }
        };
        let upload_bytes = |mesh: &Mesh| mesh.vertex_count() * 36 + mesh.triangle_count() * 12;
        apply(&mut pages, cache.pages_with_source(None, &shapes, &history, None, resolution).unwrap());
        let initial_pages = pages.len();
        let original = cache.mesh(&shapes, &history, None, resolution).unwrap().unwrap();
        let mut page_us = Vec::new();
        let mut full_us = Vec::new();
        let mut page_bytes = Vec::new();
        let mut whole = StrokePreviewCache::default();
        whole.mesh(&shapes, &history, None, resolution).unwrap();
        whole.mesh(&shapes, &history, None, resolution).unwrap();
        for step in 0..15 {
            let cut = BrushStroke::new(
                BrushOperation::Subtract,
                0.14,
                0.0,
                vec![Vec3::new(0.75 + 0.005 * step as f32, 0.0, 0.68)],
            );
            let time = std::time::Instant::now();
            let update = cache.pages_with_source(None, &shapes, &history, Some(&cut), resolution).unwrap();
            page_us.push(time.elapsed().as_micros());
            assert!(!update.reset);
            assert!(update.updates.len() < initial_pages);
            page_bytes
                .push(update.updates.iter().filter_map(|(_, mesh)| mesh.as_ref()).map(upload_bytes).sum::<usize>());
            apply(&mut pages, update);
            let time = std::time::Instant::now();
            let full = whole.mesh(&shapes, &history, Some(&cut), resolution).unwrap().unwrap();
            full_us.push(time.elapsed().as_micros());
            let mut faces: Vec<_> = pages.values().flat_map(oriented_facets).collect();
            faces.sort_unstable();
            assert!(faces == oriented_facets(&full), "page faces diverged at drag sample {step}");
        }
        // Every duplicated seam vertex should carry the same field normal.
        let mut normals = FxHashMap::default();
        let mut duplicates = 0;
        for mesh in pages.values() {
            for (point, normal) in mesh.positions.iter().zip(&mesh.normals) {
                if let Some(previous) = normals.insert(point.to_array().map(f32::to_bits), *normal) {
                    duplicates += 1;
                    assert_eq!(previous, *normal);
                }
            }
        }
        assert!(duplicates > 0);
        apply(&mut pages, cache.pages_with_source(None, &shapes, &history, None, resolution).unwrap());
        let mut restored: Vec<_> = pages.values().flat_map(oriented_facets).collect();
        restored.sort_unstable();
        assert!(restored == oriented_facets(&original), "retracting the preview left stale faces");

        let lengthen = BrushStroke::new(
            BrushOperation::AddClay,
            0.32,
            0.0,
            (0..=16).map(|step| Vec3::NEG_X * (9.8 + 0.25 * step as f32)).collect(),
        );
        apply(&mut pages, cache.pages_with_source(None, &shapes, &history, Some(&lengthen), resolution).unwrap());
        assert!(pages.len() > initial_pages, "growth should create new viewport pages");
        apply(&mut pages, cache.pages_with_source(None, &shapes, &history, None, resolution).unwrap());
        assert_eq!(pages.len(), initial_pages, "cancel must remove newly created pages");

        page_us.sort_unstable();
        full_us.sort_unstable();
        page_bytes.sort_unstable();
        eprintln!(
            "Live volume preview p95 at {resolution} cells, pages/full: {} / {} us, {} / {} estimated geometry bytes",
            page_us[14],
            full_us[14],
            page_bytes[14],
            upload_bytes(&original),
        );
    }

    #[test]
    fn long_session_restores_a_field_prefix_for_undo_redo_and_forks() {
        let shapes = [sphere(Operation::Add)];
        let mut cache = StrokePreviewCache::default();
        let mut strokes = Vec::new();
        for i in 0..56 {
            let angle = i as f32 * 0.2;
            strokes.push(BrushStroke::new(
                BrushOperation::Smooth,
                0.42,
                0.2,
                vec![Vec3::new(angle.cos(), angle.sin(), 0.0)],
            ));
            cache.mesh(&shapes, &strokes, None, 56).unwrap();
        }
        assert!(cache.history.len() <= 4);
        assert!(cache.history.iter().map(|(bytes, _)| bytes).sum::<usize>() <= 24 * 1024 * 1024);
        let undo = &strokes[..55];
        let began = std::time::Instant::now();
        let warm = cache.mesh(&shapes, undo, None, 56).unwrap().unwrap();
        let warm_time = began.elapsed();
        assert_eq!(cache.replay_start, 48);
        let began = std::time::Instant::now();
        let cold = sculpted_mesh(&shapes, undo, 56).unwrap().unwrap();
        let cold_time = began.elapsed();
        assert_eq!(oriented_facets(&warm), oriented_facets(&cold));
        let redone = cache.mesh(&shapes, &strokes, None, 56).unwrap().unwrap();
        assert_eq!(cache.replay_start, 55);
        assert_eq!(oriented_facets(&redone), oriented_facets(&sculpted_mesh(&shapes, &strokes, 56).unwrap().unwrap()));
        strokes[51].points[0] = Vec3::Z;
        let forked = cache.mesh(&shapes, &strokes, None, 56).unwrap().unwrap();
        assert_eq!(cache.replay_start, 48);
        assert_eq!(oriented_facets(&forked), oriented_facets(&sculpted_mesh(&shapes, &strokes, 56).unwrap().unwrap()));
        // Alternate warm and cold runs so one scheduler pause does not
        // dominate the comparison. Leave mesh equality checks outside the
        // timed section.
        let mut warm_times = vec![warm_time];
        let mut cold_times = vec![cold_time];
        for _ in 0..4 {
            cache.mesh(&shapes, &strokes, None, 56).unwrap();
            let began = std::time::Instant::now();
            sculpted_mesh(&shapes, &strokes[..55], 56).unwrap();
            cold_times.push(began.elapsed());
            let began = std::time::Instant::now();
            cache.mesh(&shapes, &strokes[..55], None, 56).unwrap();
            warm_times.push(began.elapsed());
            assert_eq!(cache.replay_start, 48);
        }
        warm_times.sort_unstable();
        cold_times.sort_unstable();
        eprintln!("56-stroke undo at 56 cells, median checkpoint/full: {:?} / {:?}", warm_times[2], cold_times[2]);
    }

    #[test]
    fn add_clay_allocates_outside_the_lattice_without_resampling_the_tunnel() {
        let shapes = [sphere(Operation::Add)];
        let bore = BrushStroke::new(
            BrushOperation::Subtract,
            0.18,
            0.0,
            (-4..=4).map(|step| Vec3::Z * (0.3 * step as f32)).collect(),
        );
        let path = (0..=8)
            .map(|step| Vec3::NEG_X * (0.9 + 0.2 * step as f32))
            .chain((1..=8).map(|step| Vec3::new(-2.5, 0.2 * step as f32, 0.0)));
        let clay = BrushStroke::new(BrushOperation::AddClay, 0.22, 0.0, path.collect());
        let strokes = [bore, clay];
        let mut cache = StrokePreviewCache::default();
        let earlier = &strokes[..1];
        let draw = |cache: &mut StrokePreviewCache, strokes: &[BrushStroke], pending| {
            cache.mesh(&shapes, strokes, pending, 64).unwrap().unwrap()
        };
        let base = draw(&mut cache, earlier, None);
        // Warm the surface cache so the check also covers the incremental
        // contour and sample allocations while a stroke is dragging.
        draw(&mut cache, earlier, None);
        let saved = cache.checkpoint.as_ref().unwrap();
        let layout = saved.layout;
        let tunnel_tile =
            VdbFloatGrid::leaf_origin(saved.field.grid.transform.world_to_index(Vec3::new(0.2, 0.0, 0.98)));
        let samples = saved.field.grid.leaves[&tunnel_tile].values.as_ptr();
        let old_cells = saved.surface.as_ref().unwrap().tiles.tile_cells_address(tunnel_tile).unwrap();
        let began = std::time::Instant::now();
        let live = draw(&mut cache, earlier, Some(&strokes[1]));
        let live_elapsed = began.elapsed();
        assert!(live.bounds().min.x < -2.65);
        assert!(live.bounds().max.y > 1.75);
        assert!(check_manifold(&live).is_manifold);
        let saved = cache.checkpoint.as_ref().unwrap();
        assert_eq!(saved.layout.h, layout.h);
        assert_eq!(saved.layout.origin, layout.origin);
        assert_eq!(saved.field.grid.leaves[&tunnel_tile].values.as_ptr(), samples);
        assert_eq!(saved.surface.as_ref().unwrap().tiles.tile_cells_address(tunnel_tile), Some(old_cells));

        let began = std::time::Instant::now();
        let settled = draw(&mut cache, &strokes, None);
        let settled_elapsed = began.elapsed();
        let saved = cache.checkpoint.as_ref().unwrap();
        let band = &saved.field.grid;
        let empty = VdbFloatGrid::leaf_origin(band.transform.world_to_index(Vec3::new(-1.7, 1.4, 0.0)));
        assert!(!band.leaves.contains_key(&empty));
        assert!(band.leaves.keys().any(|point| point.x < 0));

        let original_side = |mesh: &Mesh| {
            oriented_facets(mesh)
                .into_iter()
                .filter(|face| face.iter().all(|vertex| f32::from_bits(vertex[0]) >= -0.3))
                .collect::<Vec<_>>()
        };
        assert_eq!(original_side(&settled), original_side(&base));
        assert_eq!(oriented_facets(&settled), oriented_facets(&live));
        let rebuilt = draw(&mut StrokePreviewCache::default(), &strokes, None);
        assert_eq!(oriented_facets(&settled), oriented_facets(&rebuilt));
        let undone = draw(&mut cache, earlier, None);
        assert_eq!(oriented_facets(&undone), oriented_facets(&base));
        assert_eq!(oriented_facets(&draw(&mut cache, &strokes, None)), oriented_facets(&settled));
        eprintln!("Add Clay at 64 cells: {live_elapsed:?} live, {settled_elapsed:?} settled");
    }

    #[test]
    fn add_clay_rejects_an_oversize_stroke_before_sampling_tiles() {
        let shapes = [sphere(Operation::Add)];
        let oversized = BrushStroke::new(BrushOperation::AddClay, 50.0, 0.0, vec![Vec3::X]);
        let mut cache = StrokePreviewCache::default();
        let result = cache.mesh(&shapes, &[], Some(&oversized), 128);
        assert!(matches!(result, Err(message) if message.contains("tile budget")));
        assert!(cache.checkpoint.is_none());
    }

    #[test]
    fn mesh_source_stays_closed_and_replays_volume_strokes() {
        let torus = oxy_mesh::primitives::torus(48, 24, 0.75, 0.28);
        let source = Arc::new(MeshSource::new(torus.positions, torus.triangles).unwrap());
        let render = |cache: &mut StrokePreviewCache, strokes: &[BrushStroke], pending| {
            cache.mesh_with_source(Some(&source), &[], strokes, pending, 64, false).unwrap().unwrap()
        };
        let mut cache = StrokePreviewCache::default();
        let base = render(&mut cache, &[], None);
        assert!(check_manifold(&base).is_manifold);
        let ray = RaycastIndex::new(&base);
        assert!(ray.first_view_hit(&base, Vec3::Y * 2.0, -Vec3::Y, 4.0).is_none(), "the torus keeps its hole");
        let top = ray.first_view_hit(&base, Vec3::new(0.75, 2.0, 0.0), -Vec3::Y, 4.0).unwrap().point;
        let add = BrushStroke::new(BrushOperation::Add, 0.18, 0.2, vec![top]);
        let live = render(&mut cache, &[], Some(&add));
        let strokes = std::slice::from_ref(&add);
        let settled = render(&mut cache, strokes, None);
        let rebuilt = render(&mut StrokePreviewCache::default(), strokes, None);
        assert!(settled.bounds().max.y > base.bounds().max.y + 0.1);
        assert!(check_manifold(&settled).is_manifold);
        assert_eq!(oriented_facets(&live), oriented_facets(&settled));
        assert_eq!(oriented_facets(&rebuilt), oriented_facets(&settled));
        let undone = render(&mut cache, &[], None);
        assert_eq!(oriented_facets(&undone), oriented_facets(&base));

        let clay = BrushStroke::new(
            BrushOperation::AddClay,
            0.18,
            0.0,
            (0..=5).map(|step| top + Vec3::Y * (0.15 * step as f32)).collect(),
        );
        let live = render(&mut cache, &[], Some(&clay));
        let strokes = std::slice::from_ref(&clay);
        let settled = render(&mut cache, strokes, None);
        assert!(settled.bounds().max.y > 1.0);
        assert!(check_manifold(&settled).is_manifold);
        let ray = RaycastIndex::new(&settled);
        assert!(ray.first_view_hit(&settled, Vec3::Y * 2.0, -Vec3::Y, 4.0).is_none());
        assert_eq!(oriented_facets(&live), oriented_facets(&settled));
        assert_eq!(
            oriented_facets(&render(&mut StrokePreviewCache::default(), strokes, None)),
            oriented_facets(&settled)
        );
    }

    #[test]
    fn mesh_source_rejects_a_sphere_with_an_open_face() {
        let mut sphere = oxy_mesh::primitives::icosphere(1, 1.0);
        sphere.triangles.pop();
        let source = Arc::new(MeshSource::new(sphere.positions, sphere.triangles).unwrap());
        let outcome = StrokePreviewCache::default().mesh_with_source(Some(&source), &[], &[], None, 32, false);
        assert!(matches!(outcome, Err(message) if message.contains("closed")));
    }

    #[test]
    fn sphere_plus_box_and_through_cut_extract_closed_surfaces() {
        let sphere = sphere(Operation::Add);
        let box_shape =
            Primitive::new(Shape::Box { size: Vec3::splat(0.8), degrees: Vec3::ZERO }, Vec3::X, Operation::Add);
        let cutter = Primitive::new(
            Shape::Box { size: Vec3::new(0.5, 0.5, 4.0), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Subtract,
        );
        let shapes = [sphere, box_shape];
        let joined = mesh(&shapes, 48).unwrap().unwrap();
        let cut = mesh(&[sphere, box_shape, cutter], 48).unwrap().unwrap();
        assert!(joined.bounds().max.x > 1.33);
        assert!(check_manifold(&joined).is_manifold);
        assert!(check_manifold(&cut).is_manifold);
        let hit = |mesh: &Mesh, x: f32| {
            RaycastIndex::new(mesh).first_view_hit(mesh, Vec3::new(x, 0.0, -2.0), Vec3::Z, 4.0).is_some()
        };
        assert!(hit(&joined, 0.0));
        assert!(!hit(&cut, 0.0));
        assert!(hit(&cut, 0.55));
    }

    #[test]
    fn depth_carve_tracks_a_curved_path_and_preserves_a_thin_back_wall() {
        let radius = 0.32;
        let depth = 0.10;
        let normal_at = |angle: f32| Vec3::new(angle.sin(), angle.cos(), 0.0);
        let stroke = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::DepthCarve,
            radius,
            amount: depth / radius,
            points: (-8..=8).map(|i| normal_at(i as f32 * 0.045) * (1.0 + radius - depth)).collect(),
        };
        let hit = |mesh: &Mesh, origin, direction| {
            RaycastIndex::new(mesh).first_view_hit(mesh, origin, direction, 4.0).unwrap().point
        };
        let result = sculpted_mesh(&[sphere(Operation::Add)], std::slice::from_ref(&stroke), 128).unwrap().unwrap();
        assert!(check_manifold(&result).is_manifold);
        for angle in [-0.30, -0.15, 0.0, 0.15, 0.30] {
            let n = normal_at(angle);
            let p = hit(&result, n * 2.0, -n);
            assert!((p.length() - (1.0 - depth)).abs() < 0.013, "{angle}: {p:?}");
        }

        let slab = Primitive::new(
            Shape::Box { size: Vec3::new(2.0, 0.24, 2.0), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let cut = BrushStroke { points: vec![Vec3::Y * (0.12 + radius - depth)], ..stroke };
        let result = sculpted_mesh(&[slab], &[cut], 128).unwrap().unwrap();
        assert!(check_manifold(&result).is_manifold);
        assert!((hit(&result, Vec3::Y * 2.0, -Vec3::Y).y - 0.02).abs() < 0.013);
        assert!((hit(&result, -Vec3::Y * 2.0, Vec3::Y).y + 0.12).abs() < 0.004);
    }

    #[test]
    fn depth_carve_uses_the_pre_stroke_field_after_smoothing_a_boolean_join() {
        let shapes = [-0.48, 0.48].map(|x| Primitive { center: Vec3::X * x, ..sphere(Operation::Add) });
        let radius = 0.36;
        let depth = 0.23;
        let smooth = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Smooth,
            radius: 0.30,
            amount: 0.6,
            points: vec![-Vec3::Y],
        };
        let before = sculpted_mesh(&shapes, std::slice::from_ref(&smooth), 128).unwrap().unwrap();
        let ray = RaycastIndex::new(&before);
        let top_hit = |x: f32| ray.first_view_hit(&before, Vec3::new(x, 2.0, 0.0), -Vec3::Y, 4.0).unwrap();
        let cut = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::DepthCarve,
            radius,
            amount: depth / radius,
            points: (-8..=8).map(|i| top_hit(i as f32 * 0.045).point + Vec3::Y * (radius - depth)).collect(),
        };
        let mut cache = StrokePreviewCache::default();
        cache.mesh(&shapes, std::slice::from_ref(&smooth), None, 128).unwrap();
        cache.mesh(&shapes, std::slice::from_ref(&smooth), Some(&cut), 128).unwrap();
        let strokes = [smooth, cut];
        let mesh = cache.mesh(&shapes, &strokes, None, 128).unwrap().unwrap();
        let cold = sculpted_mesh(&shapes, &strokes, 128).unwrap().unwrap();
        assert_eq!(oriented_facets(&mesh), oriented_facets(&cold));
        assert!(check_manifold(&mesh).is_manifold);
        let carved = RaycastIndex::new(&mesh);
        for x in [-0.28, 0.0, 0.28] {
            let p = carved.first_view_hit(&mesh, Vec3::new(x, 2.0, 0.0), -Vec3::Y, 4.0).unwrap();
            let removed = top_hit(x).point.y - p.point.y;
            assert!((0.16..=0.28).contains(&removed), "{x}: {removed}");
        }

        // Even if adjacent capsule centers cross a concave corner, the
        // sampled field keeps material deeper than the selected limit.
        assert!((compose_brush(-0.35, -0.8, &strokes[1]) - (-0.35 + depth)).abs() < 1e-6);
    }

    #[test]
    fn height_add_caps_a_rounded_ridge_in_analytic_and_sampled_fields() {
        let block = Primitive::new(
            Shape::Box { size: Vec3::new(2.0, 1.0, 2.0), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let radius = 0.26;
        let height = 0.10;
        let ridge = BrushStroke::new(
            BrushOperation::HeightAdd,
            radius,
            height / radius,
            (-5..=5).map(|i| Vec3::new(i as f32 * 0.08, 0.5 - radius + height, 0.0)).collect(),
        );
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.25, 0.6, vec![Vec3::new(0.0, -0.5, 0.0)]);
        for base in [&[][..], std::slice::from_ref(&smooth)] {
            let mut cache = StrokePreviewCache::default();
            let live = cache.mesh(&[block], base, Some(&ridge), 64).unwrap().unwrap();
            let strokes: Vec<_> = base.iter().chain(std::iter::once(&ridge)).cloned().collect();
            let settled = cache.mesh(&[block], &strokes, None, 64).unwrap().unwrap();
            let cold = sculpted_mesh(&[block], &strokes, 64).unwrap().unwrap();
            assert_eq!(oriented_facets(&live), oriented_facets(&settled));
            assert_eq!(oriented_facets(&settled), oriented_facets(&cold));
            assert!(check_manifold(&settled).is_manifold);
            let ray = RaycastIndex::new(&settled);
            let surface_y = |x, z| ray.first_view_hit(&settled, Vec3::new(x, 2.0, z), -Vec3::Y, 4.0).unwrap().point.y;
            for x in [-0.32, 0.0, 0.32] {
                assert!((surface_y(x, 0.0) - (0.5 + height)).abs() < 0.012);
            }
            assert!((surface_y(0.0, 0.4) - 0.5).abs() < 0.004);
        }
        assert!((compose_brush(0.24, -0.2, &ridge) - (0.24 - height)).abs() < 1e-6);
    }

    #[test]
    fn grab_moves_a_local_surface_from_a_frozen_field_and_respects_a_mask() {
        let shapes = [sphere(Operation::Add)];
        let anchor = Vec3::X;
        let target = Vec3::X * 1.16;
        let grab = BrushStroke::new(BrushOperation::Grab, 0.4, 0.0, vec![anchor, target]);
        let mut cache = StrokePreviewCache::default();
        let first = cache.mesh(&shapes, &[], Some(&grab), 64).unwrap().unwrap();
        let layout = cache.checkpoint.as_ref().unwrap().layout;
        let other = BrushStroke { points: vec![anchor, anchor - Vec3::X * 0.14], ..grab.clone() };
        let inward = cache.mesh(&shapes, &[], Some(&other), 64).unwrap().unwrap();
        assert_ne!(oriented_facets(&first), oriented_facets(&inward));
        assert!(layout == cache.checkpoint.as_ref().unwrap().layout);
        let again = cache.mesh(&shapes, &[], Some(&grab), 64).unwrap().unwrap();
        assert_eq!(oriented_facets(&first), oriented_facets(&again));

        let strokes = std::slice::from_ref(&grab);
        let settled = cache.mesh(&shapes, strokes, None, 64).unwrap().unwrap();
        let rebuilt = sculpted_mesh(&shapes, strokes, 64).unwrap().unwrap();
        assert!(check_manifold(&settled).is_manifold);
        assert_eq!(oriented_facets(&first), oriented_facets(&settled));
        assert_eq!(oriented_facets(&settled), oriented_facets(&rebuilt));
        let surface_x = |mesh: &Mesh, side: f32| {
            RaycastIndex::new(mesh).first_view_hit(mesh, Vec3::X * (side * 2.0), Vec3::X * -side, 4.0).unwrap().point.x
        };
        assert!((surface_x(&settled, 1.0) - target.x).abs() < 0.01);
        assert!((surface_x(&settled, -1.0) + 1.0).abs() < 0.004);

        let mask = BrushStroke::new(BrushOperation::PaintMask, 0.5, 0.0, vec![anchor]);
        let pinned = sculpted_mesh(&shapes, &[mask, grab], 64).unwrap().unwrap();
        assert!((surface_x(&pinned, 1.0) - 1.0).abs() < 0.004);
        assert!(check_manifold(&pinned).is_manifold);
    }

    #[test]
    fn rotating_a_box_changes_the_bounds_and_direction_of_a_through_cut() {
        let cutter = Primitive::new(
            Shape::Box { size: Vec3::new(0.48, 0.48, 4.0), degrees: Vec3::new(0.0, 90.0, 0.0) },
            Vec3::ZERO,
            Operation::Subtract,
        );
        assert!(cutter.bounds().extent().abs_diff_eq(Vec3::new(4.0, 0.48, 0.48), 1e-5));
        let cut = mesh(&[sphere(Operation::Add), cutter], 48).unwrap().unwrap();
        assert!(check_manifold(&cut).is_manifold);
        let raycast = RaycastIndex::new(&cut);
        assert!(raycast.first_view_hit(&cut, -Vec3::X * 2.0, Vec3::X, 4.0).is_none());
        assert!(raycast.first_view_hit(&cut, -Vec3::Z * 2.0, Vec3::Z, 4.0).is_some());
    }

    #[test]
    fn volume_sweeps_cut_between_samples_and_compose_in_stroke_order() {
        let solid = sphere(Operation::Add);
        let carve = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Subtract,
            radius: 0.23,
            amount: 0.0,
            points: (-4..=4).map(|i| Vec3::Z * (i as f32 * 0.31)).collect(),
        };
        let cut = sculpted_mesh(&[solid], std::slice::from_ref(&carve), 56).unwrap().unwrap();
        assert!(check_manifold(&cut).is_manifold);
        let hit = |mesh: &Mesh, x: f32| {
            RaycastIndex::new(mesh).first_view_hit(mesh, Vec3::new(x, 0.0, -2.0), Vec3::Z, 4.0).is_some()
        };
        assert!(!hit(&cut, 0.20), "a continuous sweep cuts through the gaps between path points");
        assert!(hit(&cut, 0.50));

        let add = BrushStroke { operation: BrushOperation::Add, ..carve.clone() };
        let filled = sculpted_mesh(&[solid], &[carve.clone(), add.clone()], 56).unwrap().unwrap();
        assert!(hit(&filled, 0.05));
        assert!(filled.bounds().max.z > 1.4, "additive brush bounds extend the sampling grid");
        let recut = sculpted_mesh(&[solid], &[add, carve], 56).unwrap().unwrap();
        assert!(!hit(&recut, 0.05));
    }

    #[test]
    fn a_distant_carve_leaves_the_grid_and_primitive_geometry_unchanged() {
        let solid = sphere(Operation::Add);
        let away = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Subtract,
            radius: 0.2,
            amount: 0.8,
            points: vec![Vec3::X * 500.0],
        };
        let before = mesh(&[solid], 40).unwrap().unwrap().to_data();
        let after = sculpted_mesh(&[solid], &[away], 40).unwrap().unwrap().to_data();
        assert_eq!(after, before);
    }

    #[test]
    fn blend_softens_add_and_carve_and_can_close_a_thin_join() {
        let solid = sphere(Operation::Add);
        let hard = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Add,
            radius: 0.25,
            amount: 0.0,
            points: vec![Vec3::X * 1.30],
        };
        let soft = BrushStroke { amount: 1.0, ..hard.clone() };
        let hard_mesh = sculpted_mesh(&[solid], std::slice::from_ref(&hard), 96).unwrap().unwrap();
        let soft_mesh = sculpted_mesh(&[solid], std::slice::from_ref(&soft), 96).unwrap().unwrap();
        let ray_origin = Vec3::new(1.025, 0.0, -2.0);
        let hit = |mesh: &Mesh| RaycastIndex::new(mesh).first_view_hit(mesh, ray_origin, Vec3::Z, 4.0).is_some();
        assert!(!hit(&hard_mesh));
        assert!(hit(&soft_mesh));
        assert!(check_manifold(&soft_mesh).is_manifold);

        let carve = BrushStroke { operation: BrushOperation::Subtract, ..soft };
        assert!(compose_brush(0.0, 0.0, &carve) > 0.0);
        assert_eq!(compose_brush(-0.2, 1.0, &carve), -0.2);
    }

    #[test]
    fn smooth_volume_rounds_a_local_corner_and_replays_in_order() {
        let block =
            Primitive::new(Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add);
        let corner = Vec3::new(1.0, 1.0, 0.0);
        let smooth = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Smooth,
            radius: 0.55,
            amount: 1.0,
            points: vec![corner],
        };
        let original = mesh(&[block], 64).unwrap().unwrap();
        let rounded = sculpted_mesh(&[block], std::slice::from_ref(&smooth), 64).unwrap().unwrap();
        let hit = |mesh: &Mesh, direction: Vec3| {
            let origin = direction.normalize() * 3.0;
            RaycastIndex::new(mesh).first_view_hit(mesh, origin, -origin.normalize(), 6.0).unwrap().point.length()
        };
        assert!(hit(&rounded, corner) + 0.005 < hit(&original, corner));
        assert!((hit(&rounded, -corner) - hit(&original, -corner)).abs() < 0.002);
        assert!(check_manifold(&rounded).is_manifold);

        let add = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Add,
            amount: 0.0,
            radius: 0.24,
            points: vec![corner],
        };
        let add_last = sculpted_mesh(&[block], &[smooth.clone(), add.clone()], 64).unwrap().unwrap();
        let smooth_last = sculpted_mesh(&[block], &[add, smooth], 64).unwrap().unwrap();
        assert!(hit(&smooth_last, corner) < hit(&add_last, corner));
    }

    #[test]
    fn volume_masks_protect_later_brushes_in_order_and_replay_through_checkpoints() {
        let block =
            Primitive::new(Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add);
        let corner = Vec3::new(1.0, 1.0, 0.0);
        let paint = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::PaintMask,
            radius: 0.8,
            amount: 0.0,
            points: vec![corner],
        };
        let erase = BrushStroke { operation: BrushOperation::EraseMask, ..paint.clone() };
        let hit = |mesh: &Mesh, direction: Vec3| {
            let outward = direction.normalize();
            RaycastIndex::new(mesh).first_view_hit(mesh, outward * 3.0, -outward, 6.0).unwrap().point.length()
        };
        let original = mesh(&[block], 48).unwrap().unwrap();
        for operation in [
            BrushOperation::Add,
            BrushOperation::HeightAdd,
            BrushOperation::Subtract,
            BrushOperation::DepthCarve,
            BrushOperation::Smooth,
        ] {
            let edit = BrushStroke {
                normals: Vec::new(),
                operation,
                radius: 0.45,
                amount: if operation == BrushOperation::Smooth { 1.0 } else { 0.5 },
                points: vec![match operation {
                    BrushOperation::DepthCarve => corner + corner.normalize() * 0.2,
                    BrushOperation::HeightAdd => corner - corner.normalize() * 0.225,
                    _ => corner,
                }],
            };
            let mut cache = StrokePreviewCache::default();
            let edits = [paint.clone(), edit.clone()];
            let live = cache.mesh(&[block], &edits[..1], Some(&edit), 48).unwrap().unwrap();
            let protected = cache.mesh(&[block], &edits, None, 48).unwrap().unwrap();
            assert_eq!(oriented_facets(&live), oriented_facets(&protected), "{operation:?}");
            assert!((hit(&protected, corner) - hit(&original, corner)).abs() < 0.007, "{operation:?}");
            assert!(check_manifold(&protected).is_manifold);

            let clear = BrushStroke::clear_mask();
            let after_clear =
                cache.mesh(&[block], &[paint.clone(), edit.clone(), clear.clone()], None, 48).unwrap().unwrap();
            assert_eq!(oriented_facets(&after_clear), oriented_facets(&protected), "{operation:?}");
            for removed in [erase.clone(), clear] {
                let unprotected =
                    sculpted_mesh(&[block], &[paint.clone(), removed, edit.clone()], 48).unwrap().unwrap();
                assert!((hit(&unprotected, corner) - hit(&protected, corner)).abs() > 0.005, "{operation:?}");
            }
        }

        let mut preview = original;
        tint_volume_mask(&mut preview, std::slice::from_ref(&paint), None);
        assert!(preview.mask.contains(&1.0));
        assert!(preview.mask.iter().any(|&m| m > 0.0 && m < 1.0));
        assert!(preview.mask.contains(&0.0));
        tint_volume_mask(&mut preview, &[paint], Some(&erase));
        assert!(preview.mask.iter().all(|&weight| weight == 0.0));
    }

    #[test]
    fn chisels_cut_distinct_profiles_on_a_rotated_surface_and_respect_volume_masks() {
        let shape = Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::Z * 38.0 };
        let block = Primitive::new(shape, Vec3::ZERO, Operation::Add);
        let rotation = shape.rotation();
        let normal = rotation * Vec3::Y;
        let start = rotation * Vec3::new(-0.52, 1.0, 0.0);
        let mut flat = BrushStroke::new(
            BrushOperation::Chisel(ChiselProfile::Flat),
            0.28,
            0.16 / 0.28,
            vec![
                start,
                rotation * Vec3::new(0.0, 1.0, 0.0),
                rotation * Vec3::new(0.20, 1.0, 0.22),
                rotation * Vec3::new(0.40, 1.0, 0.44),
            ],
        );
        flat.normals = vec![normal; flat.points.len()];
        let groove = BrushStroke { operation: BrushOperation::Chisel(ChiselProfile::VGroove), ..flat.clone() };
        let sample = |mesh: &Mesh, x: f32, z: f32| {
            let pos = rotation * Vec3::new(x, 2.0, z);
            let hit = RaycastIndex::new(mesh).first_view_hit(mesh, pos, -normal, 4.0).unwrap();
            hit.point.dot(normal)
        };
        let mut cache = StrokePreviewCache::default();
        let preview = cache.mesh(&[block], &[], Some(&flat), 72).unwrap().unwrap();
        let floor = cache.mesh(&[block], std::slice::from_ref(&flat), None, 72).unwrap().unwrap();
        assert_eq!(oriented_facets(&preview), oriented_facets(&floor));

        let vee = sculpted_mesh(&[block], &[groove], 72).unwrap().unwrap();
        assert!((sample(&floor, -0.30, 0.0) - 0.84).abs() < 0.02);
        assert!((sample(&vee, -0.30, 0.0) - 0.84).abs() < 0.03);
        assert!((sample(&floor, -0.30, 0.15) - 0.84).abs() < 0.02);
        assert!(sample(&vee, -0.30, 0.15) > 0.91);
        assert!(sample(&floor, 0.27, 0.30) < 0.86, "the groove follows the bend");
        assert!(check_manifold(&floor).is_manifold);
        assert!(check_manifold(&vee).is_manifold);

        let mask = BrushStroke::new(BrushOperation::PaintMask, 0.45, 0.0, vec![start]);
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.25, 0.5, vec![-normal]);
        // Exercise the dense path after Smooth with a mask and chisel.
        let protected = sculpted_mesh(&[block], &[mask, smooth, flat], 72).unwrap().unwrap();
        assert!((sample(&protected, -0.30, 0.0) - 1.0).abs() < 0.02);
        assert!(sample(&protected, 0.27, 0.30) < 0.86);
    }

    #[test]
    fn a_chisel_interpolates_surface_frames_along_the_segment() {
        let segment = Segment::new(Vec3::ZERO, Vec3::X, Vec3::ONE, Some([Vec3::Y, Vec3::Z]));
        let depth = |t: f32, normal: Vec3, below: f32| {
            segment.chisel_distance(Vec3::X * t - normal * below, ChiselProfile::Flat, 0.4, 0.5, 1.0)
        };
        let midpoint = (Vec3::Y + Vec3::Z).normalize();
        for (t, normal) in [(0.0, Vec3::Y), (0.5, midpoint), (1.0, Vec3::Z)] {
            assert!(depth(t, normal, 0.19) < 0.0);
            assert!(depth(t, normal, 0.21) > 0.0);
        }
    }

    #[test]
    fn adaptive_detail_reduces_the_mesh_and_keeps_fine_stroke_faces_connected() {
        let shapes = [sphere(Operation::Add)];
        let carve = BrushStroke::new(BrushOperation::Chisel(ChiselProfile::VGroove), 0.13, 0.7, vec![Vec3::Y]);
        let strokes = [BrushStroke { normals: vec![Vec3::Y], ..carve }];
        let mut cache = StrokePreviewCache::default();
        let uniform = cache.mesh(&shapes, &strokes, None, 72).unwrap().unwrap();
        let far = *cache.checkpoint.as_ref().unwrap().field.grid.leaves.keys().min_by_key(|p| p.y).unwrap();
        let samples = cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far].values.as_ptr();
        let adaptive = cache.mesh_with_detail(&shapes, &strokes, None, 72, true).unwrap().unwrap();
        assert!(adaptive.triangle_count() < 3 * uniform.triangle_count() / 4);
        assert!(!oxy_mesh::topo::inspect_import(&adaptive).has_findings());
        assert_eq!(cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far].values.as_ptr(), samples);

        let near_groove = |mesh: &Mesh| {
            oriented_facets(mesh)
                .into_iter()
                .filter(|face| face.iter().all(|p| Vec3::from_array(p.map(f32::from_bits)).distance(Vec3::Y) < 0.20))
                .collect::<Vec<_>>()
        };
        let fine = near_groove(&uniform);
        assert!(fine.len() > 20);
        assert_eq!(near_groove(&adaptive), fine);

        let mut cold = StrokePreviewCache::default();
        let provisional = cold.mesh_with_detail(&shapes, &[], Some(&strokes[0]), 72, true).unwrap().unwrap();
        assert!(
            oriented_facets(&provisional) == oriented_facets(&adaptive),
            "the two contour paths diverged (provisional {} triangles, settled {})",
            provisional.triangle_count(),
            adaptive.triangle_count()
        );
        let disabled = cache.mesh(&shapes, &strokes, None, 72).unwrap().unwrap();
        assert_eq!(oriented_facets(&disabled), oriented_facets(&uniform));
    }

    #[test]
    fn saturated_tiles_keep_the_exact_signed_samples_of_the_dense_field() {
        let solid = sphere(Operation::Add);
        let layout = SamplingLayout::new(solid.bounds(), 64, 0.0, true);
        let field = sample_grid(Stack::flat(&[solid]), std::iter::empty(), layout, false);
        let total = (layout.blocks.x * layout.blocks.y * layout.blocks.z) as usize;
        assert!(field.grid.leaves.len() < total * 3 / 4);
        assert!(!field.inside.is_empty());
        assert!(field.grid.leaves.len() + field.inside.len() < total);

        let limit = layout.sample_range;
        let base_center = solid.center - layout.origin;
        let high = layout.blocks * LEAF_DIM;
        for z in 0..high.z {
            for y in 0..high.y {
                for x in 0..high.x {
                    let coord = IVec3::new(x, y, z);
                    let distance = (coord.as_vec3() * layout.h - base_center).length() - 1.0;
                    assert_eq!(field.dense_value(coord), distance.clamp(-limit, limit), "{coord:?}");
                }
            }
        }
    }

    #[test]
    fn coarse_tiles_bound_surface_error_and_match_fine_boundary_samples() {
        let solid = sphere(Operation::Add);
        let layout = SamplingLayout::new(solid.bounds(), 64, 0.0, true);
        let fine = sample_grid(Stack::flat(&[solid]), std::iter::empty(), layout, false);
        let mixed = sample_grid(Stack::flat(&[solid]), std::iter::empty(), layout, true);
        assert!(mixed.coarse.len() > 100);
        assert!(mixed.grid.leaves.len() < fine.grid.leaves.len() * 3 / 4);
        let mut approximated = 0;
        for (&origin, tile) in &mixed.coarse {
            let expanded = tile.expand(origin, layout.h, layout.sample_range, false);
            let exact = fine.dense_leaf(origin);
            assert_eq!(*mixed.dense_leaf(origin).values, *exact.values);
            for index in 0..LEAF_VOXELS {
                let coord = exact.coord_of(index);
                let offset = coord - origin;
                let original = exact.values[index];
                let preview = expanded.values[index];
                if offset.min_element() == 0 || offset.max_element() == LEAF_DIM - 1 {
                    assert_eq!(preview, original);
                }
                assert!((preview - original).abs() <= 0.081 * layout.h);
                approximated += usize::from(preview != original);
            }
        }
        assert!(approximated > 0);
        let preview = contour(&narrow_grid(&mixed), None).unwrap();
        assert!(!oxy_mesh::topo::inspect_import(&preview).has_findings());
    }

    #[test]
    fn coarse_field_promotes_the_edited_area_and_restores_it_on_cancel() {
        let shapes = [sphere(Operation::Add)];
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.16, 0.6, vec![-Vec3::Y]);
        let carve = BrushStroke::new(BrushOperation::Subtract, 0.16, 0.0, vec![Vec3::Y]);
        let mut cache = StrokePreviewCache::default();
        let earlier = std::slice::from_ref(&smooth);
        let before = cache.mesh_with_detail(&shapes, earlier, None, 64, true).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        let origin = VdbFloatGrid::leaf_origin(saved.field.grid.transform.world_to_index(Vec3::Y));
        assert!(saved.field.coarse.contains_key(&origin));

        let preview = cache.mesh_with_detail(&shapes, earlier, Some(&carve), 64, true).unwrap().unwrap();
        assert!(cache.checkpoint.as_ref().unwrap().field.coarse.contains_key(&origin));
        assert!(!oxy_mesh::topo::inspect_import(&preview).has_findings());
        let cancelled = cache.mesh_with_detail(&shapes, earlier, None, 64, true).unwrap().unwrap();
        assert!(oriented_facets(&cancelled) == oriented_facets(&before));

        let strokes = [smooth, carve];
        let applied = cache.mesh_with_detail(&shapes, &strokes, None, 64, true).unwrap().unwrap();
        assert!(cache.checkpoint.as_ref().unwrap().field.grid.leaves.contains_key(&origin));
        assert!(oriented_facets(&preview) == oriented_facets(&applied));
        let uniform = sculpted_mesh(&shapes, &strokes, 64).unwrap().unwrap();
        let groove = |mesh: &Mesh| {
            oriented_facets(mesh)
                .into_iter()
                .filter(|tri| tri.iter().all(|p| Vec3::from_array(p.map(f32::from_bits)).distance(Vec3::Y) < 0.17))
                .collect::<Vec<_>>()
        };
        let fine = groove(&uniform);
        assert!(fine.len() > 20);
        assert_eq!(groove(&applied), fine);
        let restored = cache.mesh(&shapes, &strokes, None, 64).unwrap().unwrap();
        assert!(cache.checkpoint.as_ref().unwrap().field.coarse.is_empty());
        assert!(oriented_facets(&restored) == oriented_facets(&uniform));
    }

    #[test]
    fn dense_brush_preview_expands_solid_tiles_and_commits_the_opened_cavity() {
        let shapes = [sphere(Operation::Add)];
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.19, 0.6, vec![Vec3::Y]);
        let carve = BrushStroke::new(BrushOperation::Subtract, 0.22, 0.0, vec![Vec3::ZERO]);
        let mut cache = StrokePreviewCache::default();
        let history = std::slice::from_ref(&smooth);
        let before = cache.mesh(&shapes, history, None, 64).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        let coord = saved.field.grid.transform.world_to_index(Vec3::ZERO);
        let origin = VdbFloatGrid::leaf_origin(coord);
        assert!(saved.field.inside.contains(&origin));
        assert!(saved.field.dense_value(coord) < 0.0);

        let preview = cache.mesh(&shapes, history, Some(&carve), 64).unwrap().unwrap();
        assert!(cache.checkpoint.as_ref().unwrap().field.inside.contains(&origin), "preview keeps the checkpoint");
        assert!(check_manifold(&preview).is_manifold);
        assert!(preview.triangle_count() > before.triangle_count());
        let cancel = cache.mesh(&shapes, history, None, 64).unwrap().unwrap();
        assert!(oriented_facets(&cancel) == oriented_facets(&before));

        let history = [smooth, carve];
        let after = cache.mesh(&shapes, &history, None, 64).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        assert!(!saved.field.inside.contains(&origin));
        assert!(saved.field.dense_value(coord) > 0.0);
        assert!(oriented_facets(&preview) == oriented_facets(&after));

        let cold = sculpted_mesh(&shapes, &history, 64).unwrap().unwrap();
        assert!(oriented_facets(&after) == oriented_facets(&cold));
    }

    #[test]
    fn dense_add_can_reach_implicit_exterior_tiles() {
        let left = Primitive { center: -Vec3::X * 2.4, ..sphere(Operation::Add) };
        let right = Primitive { center: Vec3::X * 2.4, ..sphere(Operation::Add) };
        let shapes = [left, right];
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.15, 0.5, vec![right.center + Vec3::Y]);
        let add = BrushStroke::new(BrushOperation::Add, 0.35, 0.0, vec![Vec3::ZERO]);
        let mut cache = StrokePreviewCache::default();
        cache.mesh(&shapes, std::slice::from_ref(&smooth), None, 96).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        let coord = saved.field.grid.transform.world_to_index(Vec3::ZERO);
        let origin = VdbFloatGrid::leaf_origin(coord);
        assert!(!saved.field.grid.leaves.contains_key(&origin) && !saved.field.inside.contains(&origin));
        let history = [smooth, add];
        let after = cache.mesh(&shapes, &history, None, 96).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        assert!(saved.field.dense_value(coord) < 0.0);
        assert!(RaycastIndex::new(&after).first_view_hit(&after, Vec3::Y, -Vec3::Y, 2.0).is_some());
        assert!(check_manifold(&after).is_manifold);
    }

    #[test]
    fn checkpoint_reuses_committed_tiles_and_matches_cold_replay() {
        let solid = sphere(Operation::Add);
        let smooth = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Smooth,
            radius: 0.4,
            amount: 0.8,
            points: vec![Vec3::X],
        };
        let carve = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Subtract,
            radius: 0.25,
            amount: 0.0,
            points: vec![Vec3::X],
        };
        let mut cache = StrokePreviewCache::default();
        let mut completed = vec![smooth];
        let compare = |cache: &mut StrokePreviewCache,
                       shapes: &[Primitive],
                       history: &[BrushStroke],
                       draft: Option<&BrushStroke>,
                       resolution| {
            let warm = cache.mesh(shapes, history, draft, resolution).unwrap().unwrap();
            let all: Vec<_> = history.iter().chain(draft).cloned().collect();
            let cold = sculpted_mesh(shapes, &all, resolution).unwrap().unwrap();
            assert_eq!(warm.to_data(), cold.to_data());
        };

        compare(&mut cache, &[solid], &completed, None, 48);
        let layout = cache.checkpoint.as_ref().unwrap().layout;
        let field = &cache.checkpoint.as_ref().unwrap().field.grid;
        let far_leaf = *field.leaves.keys().min_by_key(|p| p.x).unwrap();
        let origin_tile = field.leaves[&far_leaf].values.as_ptr();
        compare(&mut cache, &[solid], &completed, Some(&carve), 48);
        assert_eq!(cache.checkpoint.as_ref().unwrap().strokes, completed);
        assert_eq!(cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far_leaf].values.as_ptr(), origin_tile);
        compare(&mut cache, &[solid], &completed, None, 48);

        completed.push(carve.clone());
        compare(&mut cache, &[solid], &completed, None, 48);
        assert_eq!(cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far_leaf].values.as_ptr(), origin_tile);
        let add = BrushStroke { operation: BrushOperation::Add, points: vec![Vec3::X * 1.2], ..carve };
        compare(&mut cache, &[solid], &completed, Some(&add), 48);
        assert!(cache.checkpoint.as_ref().unwrap().layout != layout);

        completed.pop();
        compare(&mut cache, &[solid], &completed, None, 48);
        assert_eq!(cache.checkpoint.as_ref().unwrap().strokes, completed);
        let moved = Primitive { center: Vec3::Y * 0.1, ..solid };
        compare(&mut cache, &[moved], &completed, None, 64);
        assert_eq!(cache.checkpoint.as_ref().unwrap().primitives, [moved]);
    }

    fn oriented_facets(mesh: &Mesh) -> Vec<[[u32; 3]; 3]> {
        let mut facets: Vec<_> = mesh
            .triangles
            .iter()
            .map(|t| {
                let mut points = t.map(|v| mesh.positions[v as usize].to_array().map(f32::to_bits));
                let first = (0..3).min_by_key(|&i| points[i]).unwrap();
                points.rotate_left(first);
                points
            })
            .collect();
        facets.sort_unstable();
        facets
    }

    #[test]
    fn settled_contour_retains_untouched_cells_after_commit_and_cancel() {
        let shapes = [sphere(Operation::Add)];
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.35, 0.65, vec![Vec3::X]);
        let mut cache = StrokePreviewCache::default();
        let live = cache.mesh(&shapes, &[], Some(&smooth), 64).unwrap().unwrap();
        let surface = cache.checkpoint.as_ref().unwrap().surface.as_ref().unwrap();
        let (far_origin, far_cells) = surface
            .band
            .leaves
            .keys()
            .filter_map(|&origin| surface.tiles.tile_cells_address(origin).map(|cells| (origin, cells)))
            .min_by_key(|(origin, _)| origin.x)
            .unwrap();

        let mut history = vec![smooth];
        let committed = cache.mesh(&shapes, &history, None, 64).unwrap().unwrap();
        assert!(oriented_facets(&committed) == oriented_facets(&live));
        let surface = cache.checkpoint.as_ref().unwrap().surface.as_ref().unwrap();
        assert!(surface.previous_overlay.is_empty());
        assert_eq!(surface.tiles.tile_cells_address(far_origin), Some(far_cells));

        let carve = BrushStroke::new(BrushOperation::Subtract, 0.25, 0.0, vec![Vec3::X]);
        cache.mesh(&shapes, &history, Some(&carve), 64).unwrap().unwrap();
        let cancelled = cache.mesh(&shapes, &history, None, 64).unwrap().unwrap();
        assert!(oriented_facets(&cancelled) == oriented_facets(&committed));
        let surface = cache.checkpoint.as_ref().unwrap().surface.as_ref().unwrap();
        assert_eq!(surface.tiles.tile_cells_address(far_origin), Some(far_cells));

        history.push(carve);
        let settled = cache.mesh(&shapes, &history, None, 64).unwrap().unwrap();
        let cold = sculpted_mesh(&shapes, &history, 64).unwrap().unwrap();
        assert!(oriented_facets(&settled) == oriented_facets(&cold));
        let surface = cache.checkpoint.as_ref().unwrap().surface.as_ref().unwrap();
        assert_eq!(surface.tiles.tile_cells_address(far_origin), Some(far_cells));
    }

    #[test]
    fn smooth_stroke_compacts_edited_tiles_and_later_strokes_promote_them() {
        let shapes = [sphere(Operation::Add)];
        let smooth = BrushStroke::new(BrushOperation::Smooth, 0.65, 0.6, vec![Vec3::Y]);
        let mut cache = StrokePreviewCache::default();
        let mut history = vec![smooth];
        let first = cache.mesh_with_detail(&shapes, &history, None, 96, true).unwrap().unwrap();
        assert!(check_manifold(&first).is_manifold);
        let field = &cache.checkpoint.as_ref().unwrap().field;
        let origin = *field
            .coarse
            .iter()
            .find_map(|(origin, tile)| tile.is_edited().then_some(origin))
            .expect("some smoothed samples can use the coarse representation");
        assert!(!field.may_coarsen_edit(origin));

        let center = field.grid.transform.index_to_world(origin + IVec3::splat(4));
        let carve = BrushStroke::new(BrushOperation::Subtract, 0.25, 0.0, vec![center]);
        history.push(carve);
        let edited = cache.mesh_with_detail(&shapes, &history, None, 96, true).unwrap().unwrap();
        let field = &cache.checkpoint.as_ref().unwrap().field;
        assert!(!field.coarse.contains_key(&origin));
        assert!(!field.may_coarsen_edit(origin));
        let cold = StrokePreviewCache::default().mesh_with_detail(&shapes, &history, None, 96, true).unwrap().unwrap();
        assert!(oriented_facets(&edited) == oriented_facets(&cold));
    }

    #[test]
    fn analytic_checkpoint_resamples_only_affected_leaves_on_commit() {
        let shapes = [sphere(Operation::Add)];
        let resolution = 48;
        let pocket = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Subtract,
            radius: 0.25,
            amount: 0.3,
            points: vec![Vec3::ZERO],
        };
        let refill = BrushStroke { operation: BrushOperation::Add, radius: 0.35, amount: 0.0, ..pocket.clone() };
        let noop = BrushStroke { operation: BrushOperation::Smooth, amount: 0.0, ..pocket.clone() };
        let outside = BrushStroke { points: vec![Vec3::X * 1.15], ..refill.clone() };
        let mut cache = StrokePreviewCache::default();
        let base = cache.mesh(&shapes, &[], None, resolution).unwrap().unwrap();
        let saved = cache.checkpoint.as_ref().unwrap();
        let layout = saved.layout;
        let far_leaf = *saved.field.grid.leaves.keys().min_by_key(|origin| origin.x).unwrap();
        let far_values = saved.field.grid.leaves[&far_leaf].values.as_ptr();

        let check = |cache: &mut StrokePreviewCache, strokes: &[BrushStroke]| {
            let warm = cache.mesh(&shapes, strokes, None, resolution).unwrap().unwrap();
            let cold = sculpted_mesh(&shapes, strokes, resolution).unwrap().unwrap();
            assert_eq!(oriented_facets(&warm), oriented_facets(&cold));
            assert_eq!(check_manifold(&warm), check_manifold(&cold));
            assert_eq!(cache.checkpoint.as_ref().unwrap().strokes, strokes);
            warm.triangle_count()
        };

        let live = cache.mesh(&shapes, &[], Some(&pocket), resolution).unwrap().unwrap();
        assert!(cache.checkpoint.as_ref().unwrap().strokes.is_empty());
        let mut history = vec![pocket];
        let carved = check(&mut cache, &history);
        assert!(carved > base.triangle_count(), "an interior cut creates its own surface");
        assert_eq!(carved, live.triangle_count());
        assert_eq!(cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far_leaf].values.as_ptr(), far_values);

        // Multiple appended strokes can cover the same leaves. A refill
        // removes the pocket's band, and a zero-strength smooth adds no field edit.
        history.extend([noop, BrushStroke { radius: 0.2, ..refill.clone() }, refill]);
        assert_eq!(check(&mut cache, &history), base.triangle_count());
        assert!(cache.checkpoint.as_ref().unwrap().layout == layout);
        assert_eq!(cache.checkpoint.as_ref().unwrap().field.grid.leaves[&far_leaf].values.as_ptr(), far_values);

        history.push(outside);
        check(&mut cache, &history);
        assert!(cache.checkpoint.as_ref().unwrap().layout != layout);
        history.truncate(1);
        assert_eq!(check(&mut cache, &history), carved);
    }

    #[test]
    fn tiled_previews_match_full_contours_across_tiles_and_when_the_stroke_moves() {
        let shapes = [-0.55, 0.55].map(|x| {
            Primitive::new(
                Shape::Box { size: Vec3::new(0.9, 1.6, 1.6), degrees: Vec3::ZERO },
                Vec3::X * x,
                Operation::Add,
            )
        });
        let sweep = |operation, x, y, radius| BrushStroke {
            normals: Vec::new(),
            operation,
            radius,
            amount: 0.35,
            points: [-0.35, -0.1, 0.14, 0.37].map(|z| Vec3::new(x, y, z)).to_vec(),
        };
        let bridge = sweep(BrushOperation::Add, 0.0, 0.5, 0.23);
        let left = sweep(BrushOperation::Subtract, -0.53, 0.74, 0.19);
        let right = sweep(BrushOperation::Subtract, 0.53, 0.74, 0.19);
        let interior = sweep(BrushOperation::Subtract, -0.5, 0.08, 0.17);
        let smooth = sweep(BrushOperation::Smooth, 0.83, 0.73, 0.23);
        let mut history = Vec::new();
        let mut cache = StrokePreviewCache::default();
        let resolution = 64;
        let compare = |cache: &mut StrokePreviewCache, prefix: &[BrushStroke], pending: Option<&BrushStroke>| {
            let warm = cache.mesh(&shapes, prefix, pending, resolution).unwrap().unwrap();
            let all: Vec<_> = prefix.iter().chain(pending).cloned().collect();
            let cold = sculpted_mesh(&shapes, &all, resolution).unwrap().unwrap();
            assert_eq!(oriented_facets(&warm), oriented_facets(&cold));
            assert_eq!(warm.vertex_count(), cold.vertex_count());
            let a = oxy_mesh::topo::check_manifold(&warm);
            let b = oxy_mesh::topo::check_manifold(&cold);
            assert_eq!(a, b);
            assert!(a.is_manifold, "{a:?}");
            warm.triangle_count()
        };

        // Moving a cutter restores the active samples it used to cover.
        // The second cutter introduces an interior surface in a sparse leaf.
        let base = compare(&mut cache, &history, None);
        assert_ne!(compare(&mut cache, &history, Some(&left)), base);
        assert_ne!(compare(&mut cache, &history, Some(&right)), base);
        assert_ne!(compare(&mut cache, &history, Some(&interior)), base);
        assert_ne!(compare(&mut cache, &history, Some(&bridge)), base);
        assert_eq!(compare(&mut cache, &history, None), base);

        // A completed Smooth gives later strokes a dense field. Try all
        // three tools over that same checkpoint before settling and undoing.
        history.push(smooth.clone());
        compare(&mut cache, &history, Some(&left));
        compare(&mut cache, &history, Some(&right));
        compare(&mut cache, &history, Some(&bridge));
        compare(&mut cache, &history, Some(&smooth));
        history.push(left);
        compare(&mut cache, &history, None);
        history.clear();
        assert_eq!(compare(&mut cache, &history, None), base);
    }

    #[test]
    fn order_empty_results_and_invalid_shapes() {
        let solid = sphere(Operation::Add);
        let cutter = sphere(Operation::Subtract);
        assert!(mesh(&[], 32).unwrap().is_none());
        assert!(mesh(&[cutter], 32).unwrap().is_none());
        assert!(mesh(&[solid, cutter], 32).unwrap().is_none());
        assert!(mesh(&[cutter, solid], 32).unwrap().is_some());
        assert!(mesh(&[Primitive { center: Vec3::NAN, ..solid }], 32).is_err());
        assert!(mesh(&[solid], MAX_RESOLUTION + 1).is_err());
        assert!(bake_mesh(None, &[solid], &[], MAX_BAKE_RESOLUTION + 1, false).is_err());
    }
}
