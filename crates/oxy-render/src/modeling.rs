//! Depth-tested polygon guide lines for the modeling tools.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use wgpu::util::DeviceExt;

#[derive(Clone, Copy)]
pub struct ModelingEdge {
    pub ends: [Vec3; 2],
    pub style: ModelingEdgeStyle,
}

#[derive(Clone, Copy)]
pub enum ModelingEdgeStyle {
    /// Zero for a polygon boundary, positive for a crease.
    Crease(f32),
    UvSeam,
    UvProposedSeam,
    UvSuggestion,
    UvPoint,
    UvLooseEnd,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    style: f32,
    offset: [f32; 2],
}

pub(super) struct ModelingPass {
    pipeline: wgpu::RenderPipeline,
    dots: wgpu::RenderPipeline,
    points: Option<(wgpu::Buffer, u32)>,
    key: Option<(u64, [u64; 4])>,
    lines: Option<(wgpu::Buffer, u32)>,
}

impl ModelingPass {
    pub(super) fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
    ) -> Self {
        let mut desc = wgpu::RenderPipelineDescriptor {
            label: Some("oxy modeling edges"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_modeling_edge"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x2],
                })],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: super::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                bias: Default::default(),
                stencil: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_modeling_edge"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        };
        let pipeline = device.create_render_pipeline(&desc);
        // A selected vertex needs only one world position, regardless of
        // viewport size. Expand the disc on the GPU after camera projection.
        desc.label = Some("oxy UV points");
        desc.vertex.entry_point = Some("vs_uv_point");
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 12,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        })];
        desc.vertex.buffers = &buffers;
        desc.primitive.topology = wgpu::PrimitiveTopology::TriangleStrip;
        desc.fragment.as_mut().unwrap().entry_point = Some("fs_uv_point");
        let dots = device.create_render_pipeline(&desc);
        Self { pipeline, dots, key: None, lines: None, points: None }
    }

    pub(super) fn sync(
        &mut self,
        device: &wgpu::Device,
        key: Option<(u64, [u64; 4])>,
        edges: impl FnOnce() -> Vec<ModelingEdge>,
    ) {
        if self.key == key {
            return;
        }
        self.key = key;
        self.points = None;
        self.lines = key.and_then(|_| {
            let edges = edges();
            let mut points = Vec::new();
            let mut vertices = Vec::<Vertex>::new();
            for edge in edges {
                let style = match edge.style {
                    ModelingEdgeStyle::Crease(amount) => amount,
                    ModelingEdgeStyle::UvSeam => -1.0,
                    ModelingEdgeStyle::UvPoint => {
                        points.push(edge.ends[0].to_array());
                        continue;
                    }
                    ModelingEdgeStyle::UvProposedSeam => -2.0,
                    ModelingEdgeStyle::UvLooseEnd => -3.0,
                    ModelingEdgeStyle::UvSuggestion => -4.0,
                };
                if matches!(edge.style, ModelingEdgeStyle::UvLooseEnd) {
                    let position = edge.ends[0].to_array();
                    for x in [-0.002, 0.0, 0.002] {
                        for offset in [[x - 0.012, -0.016], [x + 0.012, 0.016], [x - 0.012, 0.016], [x + 0.012, -0.016]]
                        {
                            vertices.push(Vertex { position, style, offset });
                        }
                    }
                } else {
                    vertices.extend(edge.ends.map(|position| Vertex {
                        position: position.to_array(),
                        style,
                        offset: [0.0; 2],
                    }));
                }
            }
            if !points.is_empty() {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("oxy selected UV points"),
                    contents: bytemuck::cast_slice(&points),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                self.points = Some((buffer, points.len() as u32));
            }
            if vertices.is_empty() {
                return None;
            }
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxy modeling edge vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            Some((buffer, vertices.len() as u32))
        });
    }

    pub(super) fn shown<'a>(&self, mut items: impl Iterator<Item = &'a super::DrawItem>) -> bool {
        (self.lines.is_some() || self.points.is_some())
            && self.key.is_some_and(|(id, _)| items.any(|item| item.id == id))
    }

    pub(super) fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if let Some((buffer, count)) = &self.lines {
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..*count, 0..1);
        }
        if let Some((buffer, count)) = &self.points {
            pass.set_pipeline(&self.dots);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..4, 0..*count);
        }
    }
}
