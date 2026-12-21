//! Draw the dense UV pane in one instanced pass. The number of visible
//! elements only affects the upload size, never which elements survive.
use bytemuck::{Pod, Zeroable};
use egui::{Color32, Painter, Pos2, Stroke};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor};

/// The egui attachment uses the non-sRGB view of the window surface.
pub(crate) struct UvTargetFormat(pub wgpu::TextureFormat);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Mark {
    ends: [[f32; 2]; 2],
    radius: f32,
    color: [u8; 4],
}

#[derive(Default)]
pub(super) struct Wire {
    marks: Vec<Mark>,
}

impl Wire {
    pub(super) fn line(&mut self, points: [Pos2; 2], stroke: Stroke) {
        self.marks.push(Mark {
            ends: points.map(Into::into),
            radius: stroke.width * 0.5,
            color: stroke.color.to_array(),
        });
    }

    pub(super) fn point(&mut self, point: Pos2, radius: f32, color: Color32) {
        self.marks.push(Mark { ends: [point.into(); 2], radius, color: color.to_array() });
    }

    pub(super) fn append(&mut self, other: Self) {
        if self.marks.is_empty() {
            self.marks = other.marks;
        } else {
            self.marks.extend(other.marks);
        }
    }

    pub(super) fn paint(self, painter: &Painter, layout_edges: usize) {
        if self.marks.is_empty() {
            return;
        }
        // Use ordinary egui shapes for small meshes. Base this choice on the
        // layout, never on zoom or on the visible subset during a drag.
        if layout_edges <= 4096 {
            painter.extend(self.marks.into_iter().map(|mark| {
                let [start, end] = mark.ends.map(Pos2::from);
                let [r, g, b, alpha] = mark.color;
                let color = Color32::from_rgba_premultiplied(r, g, b, alpha);
                if start == end {
                    egui::Shape::circle_filled(start, mark.radius, color)
                } else {
                    egui::Shape::line_segment([start, end], Stroke::new(2.0 * mark.radius, color))
                }
            }));
        } else {
            // Use window coordinates like the rest of egui. The painter sets
            // the scissor to the UV canvas, including when the pane is resized.
            painter.add(Callback::new_paint_callback(painter.ctx().viewport_rect(), self));
        }
    }
}

struct WireRenderer {
    pipeline: wgpu::RenderPipeline,
    screen: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    instances: wgpu::Buffer,
}

impl WireRenderer {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: u64) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("wire.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("UV wireframe"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Mark>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32, 3 => Unorm8x4],
                })],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let screen = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("UV screen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("UV screen"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: screen.as_entire_binding() }],
        });
        Self { pipeline, screen, bindings, instances: Self::buffer(device, size) }
    }

    fn buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("UV lines and points"),
            size: size.next_power_of_two(),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }
}

// There is one UV pane for the active document and one callback per frame.
impl CallbackTrait for Wire {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let data = bytemuck::cast_slice(&self.marks);
        let size = data.len() as u64;
        let format = resources.get::<UvTargetFormat>().expect("egui surface format").0;
        let gpu = resources.entry::<WireRenderer>().or_insert_with(|| WireRenderer::new(device, format, size));
        if gpu.instances.size() < size {
            gpu.instances = WireRenderer::buffer(device, size);
        }
        let [w, h] = screen.size_in_pixels.map(|x| x as f32);
        let params = [2.0 / w, -2.0 / h, screen.pixels_per_point, 0.0];
        queue.write_buffer(&gpu.screen, 0, bytemuck::cast_slice(&params));
        queue.write_buffer(&gpu.instances, 0, data);
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let gpu = resources.get::<WireRenderer>().unwrap();
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bindings, &[]);
        pass.set_vertex_buffer(0, gpu.instances.slice(..));
        pass.draw(0..4, 0..self.marks.len() as u32);
    }
}

#[cfg(test)]
mod tests;
