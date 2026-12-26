//! Direct viewport rendering of an analytic SDF draft.

#[cfg(test)]
mod tests;

use super::{Camera, DEPTH_FORMAT, MATERIAL_SLOTS, NORMAL_DEPTH_FORMAT};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec2, Vec3};
use oxy_mesh::Aabb;
use oxy_mesh::sdf::{
    BlendProfile, EdgeProfile, MAX_SHAPES, MAX_SPLINE_SAMPLES, OperandMirrors, OperandStyle, OperandStyles,
    OperandSymmetry, Operation, Primitive, Shape, Stack,
};
use oxy_mesh::symmetry::Axis;

pub(crate) const SHADER: &str = concat!(include_str!("shader.wgsl"), "\n", include_str!("sdf_preview.wgsl"));

// Short stacks cost less to evaluate directly.
const MIN_BOUNDED_OPERANDS: usize = 4;

const SPLINE_TEXTURE_SIZE: wgpu::Extent3d =
    wgpu::Extent3d { width: MAX_SPLINE_SAMPLES as u32, height: MAX_SHAPES as u32, depth_or_array_layers: 1 };

/// The enabled rows are evaluated in stack order using their model-space distances.
#[derive(Clone, Copy)]
pub struct SdfPreview<'a> {
    pub stack: Stack<'a>,
    pub material: u32,
    pub matcap_color: [f32; 4],
    pub tinted: bool,
    /// Trace at half resolution while the camera or stack is moving.
    pub interactive: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShapeUniform {
    center_blend: [f32; 4],
    inverse_rotation: [f32; 4],
    inverse_scale: [f32; 4],
    scaled_half_size: [f32; 4],
    parameters: [f32; 4],
    bound_half: [f32; 4],
    color_paint: [f32; 4],
    codes: [u32; 4],
    symmetry_blend: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GroupUniform {
    subtree_end: [u32; 4],
    codes: [u32; 4],
    blend: [f32; 4],
    color_override: [f32; 4],
    symmetry_blend: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    inverse: [[f32; 4]; 4],
    lower: [f32; 4],
    upper: [f32; 4],
    origin_pixel: [f32; 4],
    rect: [f32; 4],
    depth_projection: [f32; 4],
    flags: [u32; 4],
    matcap_color: [f32; 4],
    shapes: [ShapeUniform; MAX_SHAPES],
    groups: [GroupUniform; MAX_SHAPES],
    group_count: [u32; 4],
}

// WebGPU guarantees a 16 KiB uniform binding. Keep the complete analytic
// stack in one binding, including the final group and shape.
const _: () = assert!(std::mem::size_of::<Uniforms>() <= 16 * 1024);

struct Scene {
    bounds: Aabb,
    shapes: [ShapeUniform; MAX_SHAPES],
    groups: [GroupUniform; MAX_SHAPES],
    group_count: [u32; 4],
    flags: [u32; 4],
    matcap_color: [f32; 4],
    interactive: bool,
    trace_scale: f32,
    spline_points: Option<Vec<[f32; 4]>>,
}

impl Scene {
    fn new(preview: SdfPreview<'_>, mirrors: OperandMirrors, styles: &OperandStyles) -> Option<Self> {
        let stack = preview.stack;
        if !stack.valid_with_mirrors(&mirrors) {
            return None;
        }
        let has_spline = stack.primitives.iter().any(|p| p.enabled && matches!(p.shape, Shape::Spline { .. }));
        let prepared =
            (!stack.groups.is_empty() || !mirrors.is_empty() || has_spline || stack.has_arrays() || !styles.is_empty())
                .then(|| stack.prepare_with_styles(Vec3::ZERO, mirrors, styles));
        let bounds = prepared.as_ref().map_or_else(|| stack.bounds(Aabb::EMPTY), |stack| stack.bounds(Aabb::EMPTY));
        if bounds.is_empty() {
            return None;
        }
        let origin = bounds.center();
        let extent = bounds.extent();
        let mut bounded = 0;
        let raw = if prepared.is_none() { stack.primitives } else { &[] };
        let flat_shapes = raw
            .iter()
            .filter(|p| p.enabled)
            .map(|&p| (p, Some(p.shape.rotation().conjugate()), None, None, OperandStyle::default()));
        let group_shapes = prepared.as_ref().into_iter().flat_map(|s| {
            s.shapes.iter().enumerate().map(|(i, &(p, inverse))| {
                (p, inverse, s.splines[i].as_deref(), s.spline_radii[i].as_deref(), s.styles[i])
            })
        });
        let prepared_groups = prepared.as_ref().map_or(&[][..], |s| s.groups.as_slice());
        let flat = prepared_groups.is_empty();
        let shapes_in_order = flat_shapes
            .chain(group_shapes)
            .skip_while(|(p, _, _, _, style)| flat && (style.paint_only || !p.operation.seeds_surface()));
        let mut has_colors = prepared_groups.iter().any(|g| g.style != OperandStyle::default());
        let mut count = 0;
        let mut shapes = [ShapeUniform::zeroed(); MAX_SHAPES];
        let mut spline_points = None;
        let mut trace_scale = 1.0_f32;
        for (i, (p, inverse_rotation, samples, radii, style)) in shapes_in_order.enumerate() {
            let inverse_rotation = inverse_rotation.unwrap_or(Quat::IDENTITY);
            let scale = p.prepare_local_scale();
            if !matches!(p.shape, Shape::Box { .. }) && !style.paint_only {
                trace_scale = trace_scale.min(scale.minimum / p.local_scale.max_element());
            }
            let (kind, parameters) = match p.shape {
                Shape::Spline { controls, radius, .. } => {
                    let radius = controls.radius_at(0, radius).unwrap_or(radius);
                    let samples = samples.expect("spline samples are prepared before packing");
                    let table = spline_points.get_or_insert_with(|| vec![[0.0; 4]; MAX_SHAPES * MAX_SPLINE_SAMPLES]);
                    let begin = i * MAX_SPLINE_SAMPLES;
                    for (j, (slot, point)) in table[begin..begin + samples.len()].iter_mut().zip(samples).enumerate() {
                        *slot = point.extend(radii.map_or(radius, |r| r[j])).to_array();
                    }
                    (9, [radius, i as f32, samples.len() as f32, f32::from(radii.is_some())])
                }
                Shape::Sphere { radius } => (0, [radius, 0.0, 0.0, 0.0]),
                Shape::Box { size, .. } => (1, (size * 0.5).extend(0.0).to_array()),
                Shape::Cylinder { radius, height, .. } => (2, [radius, height * 0.5, 0.0, 0.0]),
                Shape::ChamferedBox { size, width, .. } => (6, (size * 0.5).extend(width).to_array()),
                Shape::ProfiledCylinder { radius, height, profile, width, .. } => {
                    let code = match profile {
                        EdgeProfile::Fillet => 7,
                        EdgeProfile::Chamfer => 8,
                    };
                    (code, [radius, height * 0.5, width, 0.0])
                }
                Shape::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                    (5, [bottom_radius, top_radius, height, 0.0])
                }
                Shape::Capsule { radius, length, .. } => (3, [radius, length * 0.5, 0.0, 0.0]),
                Shape::RoundedBox { size, rounding, .. } => (4, (size * 0.5).extend(rounding).to_array()),
            };
            let center = p.center - origin;
            let (symmetry, symmetry_blend) = pack_symmetry(p.symmetry);
            let can_skip = symmetry == 0
                && (i > 0 || !flat)
                && kind != 0
                && matches!(p.operation, Operation::Add | Operation::Subtract);
            let bound_half = if can_skip {
                bounded += 1;
                // Center the calculation at zero to preserve small extents
                // at large world coordinates. Leave room for f32 error in
                // the rotated distance and in the smooth-min comparison.
                let half = Primitive { center: Vec3::ZERO, ..p }.bounds_with_rotation(inverse_rotation.conjugate()).max;
                let scale = extent.max_element() + center.abs().max_element() + half.max_element() + p.blend;
                let margin = scale.max(1.0) * (64.0 * f32::EPSILON);
                half + Vec3::splat(p.blend + margin)
            } else {
                // Operations with a distance parameter reuse the unused bound slot.
                let edge = p.relief_edge.unwrap_or_default();
                Vec3::new(p.operation.distance_parameter(), edge.width, blend_code(edge.profile))
            };
            has_colors |= style != OperandStyle::default();
            shapes[i] = ShapeUniform {
                center_blend: center.extend(p.blend).to_array(),
                inverse_rotation: inverse_rotation.to_array(),
                inverse_scale: scale.inverse.extend(scale.minimum).to_array(),
                scaled_half_size: scale.scaled_half_size.map_or([0.0; 4], |half| half.extend(1.0).to_array()),
                parameters,
                bound_half: bound_half.extend(blend_code(p.blend_profile)).to_array(),
                color_paint: style.linear_color().unwrap_or(Vec3::ONE).extend(f32::from(style.paint_only)).to_array(),
                codes: [kind, operation_code(p.operation), u32::from(can_skip), symmetry],
                symmetry_blend,
            };
            count += 1;
        }
        let mut groups = [GroupUniform::zeroed(); MAX_SHAPES];
        for (i, g) in prepared_groups.iter().enumerate() {
            let (symmetry, symmetry_blend) = pack_symmetry(g.symmetry);
            // Reuse the spare lanes so the 64-slot uniform footprint stays fixed.
            let edge = g.relief_edge.unwrap_or_default();
            groups[i] = GroupUniform {
                subtree_end: [
                    prepared.as_ref()?.subtree_end(i) as u32,
                    edge.width.to_bits(),
                    blend_code(edge.profile).to_bits(),
                    0,
                ],
                codes: [g.start as u32, g.end as u32, operation_code(g.operation), symmetry],
                blend: [
                    g.blend,
                    blend_code(g.blend_profile),
                    f32::from(g.style.paint_only),
                    g.operation.distance_parameter(),
                ],
                color_override: g.style.linear_color().map_or([0.0; 4], |c| c.extend(1.0).to_array()),
                symmetry_blend,
            };
        }
        Some(Self {
            bounds,
            shapes,
            groups,
            group_count: [prepared_groups.len() as u32, u32::from(has_colors), 0, 0],
            flags: [
                count,
                preview.material.min(MATERIAL_SLOTS),
                u32::from(preview.tinted),
                u32::from(bounded >= MIN_BOUNDED_OPERANDS),
            ],
            matcap_color: preview.matcap_color,
            interactive: preview.interactive,
            trace_scale,
            spline_points,
        })
    }

    fn uniforms(&self, camera: &Camera, size: Vec2) -> Option<Uniforms> {
        let aspect = (size.x / size.y.max(1.0)).max(1e-3);
        let origin = self.bounds.center();
        let span = self.bounds.extent();
        let epsilon = (span.max_element() * 2e-6).max(2e-6);
        let half = span * 0.5 + Vec3::splat(4.0 * epsilon);
        let view_projection = camera.view_projection(aspect) * Mat4::from_translation(origin);
        let rect = screen_bounds(view_projection, half, size)?;
        let projection = camera.projection(aspect);
        let pixel_scale = 2.0 / (projection.y_axis.y * size.y.max(1.0));
        Some(Uniforms {
            inverse: view_projection.inverse().to_cols_array_2d(),
            lower: (-half).extend(epsilon).to_array(),
            upper: half.extend(self.trace_scale).to_array(),
            origin_pixel: origin.extend(pixel_scale).to_array(),
            rect: [rect[0].x, rect[0].y, rect[1].x, rect[1].y],
            depth_projection: [projection.z_axis.z, projection.z_axis.w, projection.w_axis.z, projection.w_axis.w],
            flags: self.flags,
            matcap_color: self.matcap_color,
            shapes: self.shapes,
            groups: self.groups,
            group_count: self.group_count,
        })
    }
}

fn blend_code(profile: BlendProfile) -> f32 {
    match profile {
        BlendProfile::Smooth => 0.0,
        BlendProfile::Chamfer => 1.0,
    }
}

fn pack_symmetry(symmetry: OperandSymmetry) -> (u32, [f32; 4]) {
    let axis_code = |axis| match axis {
        Axis::X => 1,
        Axis::Y => 2,
        Axis::Z => 3,
    };
    match symmetry {
        OperandSymmetry::Mirror { axis, width, profile } => (axis_code(axis), [width, blend_code(profile), 0.0, 0.0]),
        OperandSymmetry::Radial { axis, repetitions } if repetitions > 1 => {
            // Keep axis in the low two bits and leave zero for the no-copy shader path.
            let (sin, cos) = (-std::f32::consts::TAU / f32::from(repetitions)).sin_cos();
            ((u32::from(repetitions) << 2) | axis_code(axis), [0.0, 0.0, cos, sin])
        }
        _ => (0, [0.0; 4]),
    }
}

fn operation_code(operation: Operation) -> u32 {
    match operation {
        Operation::Add => 0,
        Operation::Subtract => 1,
        Operation::Intersect => 2,
        Operation::Emboss { .. } => 3,
        Operation::Engrave { .. } => 4,
        Operation::Push { .. } => 5,
        Operation::Shell { .. } => 6,
        Operation::RetainedPush { .. } => 7,
    }
}

// Clip the draw to the projected bounds. If the bounds touch the camera's
// near plane, let the per-ray interval test do the clipping.
fn screen_bounds(view_projection: Mat4, half: Vec3, size: Vec2) -> Option<[Vec2; 2]> {
    let mut lo = Vec2::splat(f32::INFINITY);
    let mut hi = Vec2::splat(f32::NEG_INFINITY);
    for bits in 0..8 {
        let corner = Vec3::new(
            if bits & 1 == 0 { -half.x } else { half.x },
            if bits & 2 == 0 { -half.y } else { half.y },
            if bits & 4 == 0 { -half.z } else { half.z },
        );
        let clip = view_projection * corner.extend(1.0);
        if clip.w <= 0.0 || clip.z <= 0.0 {
            return Some([Vec2::NEG_ONE, Vec2::ONE]);
        }
        let ndc = Vec2::new(clip.x, clip.y) / clip.w;
        lo = lo.min(ndc);
        hi = hi.max(ndc);
    }
    let pad = 2.0 / size.max(Vec2::ONE);
    lo = (lo - pad).max(Vec2::NEG_ONE);
    hi = (hi + pad).min(Vec2::ONE);
    lo.cmplt(hi).all().then_some([lo, hi])
}

struct CoarseTarget {
    size: [u32; 2],
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

pub(super) struct SdfPass {
    pipeline: wgpu::RenderPipeline,
    coarse_pipeline: wgpu::RenderPipeline,
    resolve_pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    spline_texture: wgpu::Texture,
    group: wgpu::BindGroup,
    coarse_layout: wgpu::BindGroupLayout,
    coarse: Option<CoarseTarget>,
    scene: Option<Scene>,
}

impl SdfPass {
    pub(super) fn new(device: &wgpu::Device, view_layout: &wgpu::BindGroupLayout, color: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SDF viewport uniforms"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF viewport data"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let spline_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SDF spline centerlines"),
            size: SPLINE_TEXTURE_SIZE,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let spline_view = spline_texture.create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SDF viewport group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 8, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&spline_view) },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("SDF viewport pipeline layout"),
            bind_group_layouts: &[Some(view_layout), Some(&layout)],
            immediate_size: 0,
        });
        let coarse_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SDF interactive samples"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let resolve_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("SDF interactive resolve layout"),
            bind_group_layouts: &[Some(view_layout), Some(&layout), Some(&coarse_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("SDF viewport shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let make_pipeline = |label, layout, entry, targets: &[_], depth: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_sdf"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets,
                }),
                primitive: Default::default(),
                depth_stencil: depth.then_some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let target = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let viewport_targets = [target(color), target(NORMAL_DEPTH_FORMAT)];
        let pipeline = make_pipeline("SDF viewport", &pipeline_layout, "fs_sdf", &viewport_targets, true);
        let coarse_pipeline = make_pipeline(
            "SDF interactive trace",
            &pipeline_layout,
            "fs_sdf_coarse",
            &[target(NORMAL_DEPTH_FORMAT)],
            false,
        );
        let resolve_pipeline =
            make_pipeline("SDF interactive resolve", &resolve_layout, "fs_sdf_resolve", &viewport_targets, true);
        Self {
            pipeline,
            coarse_pipeline,
            resolve_pipeline,
            buffer,
            spline_texture,
            group,
            coarse_layout,
            coarse: None,
            scene: None,
        }
    }

    pub(super) fn set(
        &mut self,
        preview: Option<SdfPreview<'_>>,
        mirrors: OperandMirrors,
        appearance: oxy_mesh::sdf::Appearance<'_>,
    ) {
        self.scene = preview.and_then(|preview| Scene::new(preview, mirrors, appearance.styles));
        if let Some(scene) = &mut self.scene {
            scene.group_count[2] = u32::from(appearance.mode == oxy_mesh::sdf::ColorBlendMode::Continuous);
        }
        if self.scene.is_none() {
            self.coarse = None;
        }
    }

    pub(super) fn prepare(&self, queue: &wgpu::Queue, camera: &Camera, size: Vec2) -> bool {
        let Some(scene) = self.scene.as_ref() else { return false };
        let Some(uniforms) = scene.uniforms(camera, size) else { return false };
        if let Some(points) = &scene.spline_points {
            queue.write_texture(
                self.spline_texture.as_image_copy(),
                bytemuck::cast_slice(points),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SPLINE_TEXTURE_SIZE.width * 16),
                    rows_per_image: Some(SPLINE_TEXTURE_SIZE.height),
                },
                SPLINE_TEXTURE_SIZE,
            );
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniforms));
        true
    }

    pub(super) fn trace_interactive(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        view_group: &wgpu::BindGroup,
        viewport_size: [f32; 2],
    ) -> bool {
        if !self.scene.as_ref().is_some_and(|scene| scene.interactive) || viewport_size.iter().any(|&n| n < 64.0) {
            return false;
        }
        let size = viewport_size.map(|n| (n.ceil() as u32).div_ceil(2));
        if self.coarse.as_ref().is_none_or(|target| target.size != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("SDF half-resolution normals and depth"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: NORMAL_DEPTH_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SDF interactive samples"),
                layout: &self.coarse_layout,
                entries: &[wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&view) }],
            });
            self.coarse = Some(CoarseTarget { size, view, group });
        }
        let target = self.coarse.as_ref().expect("interactive target is allocated");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("SDF interactive trace"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.coarse_pipeline);
        pass.set_bind_group(0, view_group, &[]);
        pass.set_bind_group(1, &self.group, &[]);
        pass.draw(0..6, 0..1);
        true
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, interactive: bool) {
        if interactive && let Some(target) = &self.coarse {
            pass.set_pipeline(&self.resolve_pipeline);
            pass.set_bind_group(2, &target.group, &[]);
        } else {
            pass.set_pipeline(&self.pipeline);
        }
        pass.set_bind_group(1, &self.group, &[]);
        pass.draw(0..6, 0..1);
    }
}
