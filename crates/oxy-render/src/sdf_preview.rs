//! Direct viewport rendering of an analytic SDF draft.

use super::{Camera, DEPTH_FORMAT, MATERIAL_SLOTS, NORMAL_DEPTH_FORMAT};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use oxy_mesh::Aabb;
use oxy_mesh::sdf::{MAX_SHAPES, Operation, Primitive, Shape};

pub(crate) const SHADER: &str = concat!(include_str!("shader.wgsl"), "\n", include_str!("sdf_preview.wgsl"));

/// The enabled rows are evaluated in stack order using their model-space distances.
#[derive(Clone, Copy)]
pub struct SdfPreview<'a> {
    pub primitives: &'a [Primitive],
    pub material: u32,
    pub tinted: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShapeUniform {
    center_blend: [f32; 4],
    inverse_rotation: [f32; 4],
    parameters: [f32; 4],
    codes: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    inverse: [[f32; 4]; 4],
    lower: [f32; 4],
    upper: [f32; 4],
    origin_pixel: [f32; 4],
    rect: [f32; 4],
    flags: [u32; 4],
    shapes: [ShapeUniform; MAX_SHAPES],
}

struct Scene {
    bounds: Aabb,
    shapes: [ShapeUniform; MAX_SHAPES],
    flags: [u32; 4],
}

impl Scene {
    fn new(preview: SdfPreview<'_>) -> Option<Self> {
        let primitives = preview.primitives;
        if primitives.len() > MAX_SHAPES || primitives.iter().any(|p| !p.valid()) {
            return None;
        }
        let bounds = oxy_mesh::sdf::primitive_bounds(primitives, Aabb::EMPTY);
        if bounds.is_empty() {
            return None;
        }
        let origin = bounds.center();
        let enabled = primitives.iter().filter(|p| p.enabled).skip_while(|p| p.operation != Operation::Add);
        let mut count = 0;
        let mut shapes = [ShapeUniform::zeroed(); MAX_SHAPES];
        for (i, p) in enabled.enumerate() {
            let (kind, parameters) = match p.shape {
                Shape::Sphere { radius } => (0, [radius, 0.0, 0.0, 0.0]),
                Shape::Box { size, .. } => (1, (size * 0.5).extend(0.0).to_array()),
                Shape::Cylinder { radius, height, .. } => (2, [radius, height * 0.5, 0.0, 0.0]),
                Shape::Capsule { radius, length, .. } => (3, [radius, length * 0.5, 0.0, 0.0]),
                Shape::RoundedBox { size, rounding, .. } => (4, (size * 0.5).extend(rounding).to_array()),
            };
            let operation = match p.operation {
                Operation::Add => 0,
                Operation::Subtract => 1,
                Operation::Intersect => 2,
            };
            shapes[i] = ShapeUniform {
                center_blend: (p.center - origin).extend(p.blend).to_array(),
                inverse_rotation: p.shape.rotation().conjugate().to_array(),
                parameters,
                codes: [kind, operation, 0, 0],
            };
            count += 1;
        }
        Some(Self {
            bounds,
            shapes,
            flags: [count, preview.material.min(MATERIAL_SLOTS), u32::from(preview.tinted), 0],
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
        let pixel_scale = 2.0 / (camera.projection(aspect).y_axis.y * size.y.max(1.0));
        Some(Uniforms {
            inverse: view_projection.inverse().to_cols_array_2d(),
            lower: (-half).extend(epsilon).to_array(),
            upper: half.extend(0.0).to_array(),
            origin_pixel: origin.extend(pixel_scale).to_array(),
            rect: [rect[0].x, rect[0].y, rect[1].x, rect[1].y],
            flags: self.flags,
            shapes: self.shapes,
        })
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

pub(super) struct SdfPass {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    scene: Option<Scene>,
}

impl SdfPass {
    pub(super) fn new(device: &wgpu::Device, view_layout: &wgpu::BindGroupLayout, color: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SDF viewport uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF viewport data"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SDF viewport group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 8, resource: buffer.as_entire_binding() }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("SDF viewport pipeline layout"),
            bind_group_layouts: &[Some(view_layout), Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("SDF viewport shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("SDF viewport pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sdf"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_sdf"),
                compilation_options: Default::default(),
                targets: [color, NORMAL_DEPTH_FORMAT]
                    .map(|format| {
                        Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })
                    })
                    .as_slice(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, buffer, group, scene: None }
    }

    pub(super) fn set(&mut self, preview: Option<SdfPreview<'_>>) {
        self.scene = preview.and_then(Scene::new);
    }

    pub(super) fn prepare(&self, queue: &wgpu::Queue, camera: &Camera, size: Vec2) -> bool {
        let Some(uniforms) = self.scene.as_ref().and_then(|scene| scene.uniforms(camera, size)) else { return false };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniforms));
        true
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(1, &self.group, &[]);
        pass.draw(0..6, 0..1);
    }
}
