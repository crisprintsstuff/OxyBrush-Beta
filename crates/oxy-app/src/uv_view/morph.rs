//! Never flatten the document itself. Keep UV coordinates in the view and
//! commit only the brush result to the original piece on release.
mod brush;

use super::{EdgeEditor, Editor, Mesh, Target, UvTargetFormat};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor};
use glam::{Vec2, Vec3};
use std::sync::{Arc, OnceLock};
use wgpu::util::DeviceExt;

fn rgba(color: Vec3) -> [u8; 4] {
    (color.extend(1.0) * 255.0).round().to_array().map(|x| x as u8)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Sample {
    color: [u8; 4],
    height: f32,
}

// Keep UV positions resident across both paint and sculpt strokes.
#[derive(Clone)]
struct Samples {
    values: Vec<Sample>,
    buffer: OnceLock<wgpu::Buffer>,
}

struct FlatMesh {
    positions: Vec<[f32; 3]>,
    sources: Vec<u32>,
    bounds: [Vec2; 2],
    buffer: OnceLock<wgpu::Buffer>,
}

impl FlatMesh {
    fn new(mesh: &Mesh) -> Result<Self, &'static str> {
        if !mesh.has_uvs() || mesh.uvs().len() != mesh.triangle_count() {
            return Err("Morph UV needs a UV layout. Unwrap the piece first.");
        }
        let mut lo = Vec2::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut positions = Vec::with_capacity(mesh.triangle_count() * 3);
        let mut sources = Vec::with_capacity(positions.capacity());
        let mut has_area = false;
        // Keep corner order, including mirrored and overlapping UVs. A single
        // mesh vertex can have a different position in each incident triangle.
        for (face, &[a, b, c]) in mesh.uvs().iter().enumerate() {
            if mesh.hidden()[face] {
                continue;
            }
            let area = (b - a).perp_dot(c - a);
            if !area.is_finite() {
                return Err("Morph UV needs finite UV coordinates");
            }
            has_area |= area != 0.0;
            sources.extend(mesh.triangles[face]);
            for uv in [a, b, c] {
                lo = lo.min(uv);
                hi = hi.max(uv);
                positions.push(uv.extend(0.).to_array());
            }
        }
        if !has_area || !(hi - lo).is_finite() {
            return Err("Morph UV needs a visible face with nonzero UV area");
        }
        Ok(Self { positions, sources, bounds: [lo, hi], buffer: OnceLock::new() })
    }

    fn samples(&self, mesh: &Mesh, relief: Option<&brush::Relief>) -> Arc<Samples> {
        let values = self
            .sources
            .iter()
            .map(|&v| {
                let v = v as usize;
                Sample { color: rgba(mesh.color[v]), height: relief.map_or(0., |r| r.height(v, mesh.positions[v])) }
            })
            .collect();
        Arc::new(Samples { values, buffer: OnceLock::new() })
    }
}

pub(super) struct Preview {
    target: Target,
    faces: u64,
    geometry: u64,
    mesh: Arc<FlatMesh>,
    samples: Arc<Samples>,
    brush: brush::Brush,
    navigation: EdgeEditor,
    wire: bool,
    checker: bool,
}

impl Editor {
    pub(crate) fn morph_uv_open(&self) -> bool {
        self.uv_view.morph.is_some()
    }

    pub(crate) fn close_morph_uv(&mut self) {
        self.uv_view.morph = None;
    }

    pub(crate) fn morph_uv_button(&mut self, ui: &mut egui::Ui) {
        let ready = self.morph_uv_ready();
        let button = ui
            .add_enabled(ready.is_ok(), egui::Button::new("Morph UV"))
            .on_hover_text("Inspect, paint or sculpt the flattened UV shells. Return to 3D with Esc.");
        if let Err(reason) = ready {
            button.on_disabled_hover_text(reason);
        } else if button.clicked() {
            self.open_morph_uv();
        }
    }

    fn morph_uv_ready(&self) -> Result<Target, &'static str> {
        let Some(target) = self.active_uv_source().filter(|_| self.uv_workspace_active()) else {
            return Err("Select a piece in Paint");
        };
        if self.uv_view.layout_job.is_some()
            || self.uv_view.draft.is_some()
            || self.job_blocks_active()
            || !matches!(self.drag, crate::editor::Drag::None)
        {
            return Err("Finish the current edit before opening Morph UV");
        }
        let piece = self.scene.active();
        if !piece.visible || !piece.mesh.has_uvs() {
            return Err("Select a visible piece with UVs. Use UV view to unwrap a piece first.");
        }
        if piece.mesh.triangle_count() > super::MAX_TEXTURE_PAINT_TRIANGLES {
            return Err("Morph UV supports up to 500,000 triangles");
        }
        Ok(target)
    }

    pub(crate) fn open_morph_uv(&mut self) {
        let Ok(target) = self.morph_uv_ready() else { return };
        let mesh = &self.scene.active().mesh;
        match FlatMesh::new(mesh) {
            Ok(flat) => {
                self.uv_view.morph = Some(Preview {
                    target,
                    faces: mesh.face_version(),
                    geometry: mesh.edit_version(),
                    samples: flat.samples(mesh, None),
                    brush: Default::default(),
                    mesh: Arc::new(flat),
                    navigation: EdgeEditor::default(),
                    wire: true,
                    checker: false,
                })
            }
            Err(reason) => self.status = reason.into(),
        }
    }

    pub(super) fn show_morph_uv(&mut self, ctx: &egui::Context) {
        let target = self.active_uv_source();
        let Some(mut preview) = self.uv_view.morph.take() else { return };
        let current = self.uv_workspace_active()
            && Some(preview.target) == target
            && self.scene.try_active().is_some_and(|p| {
                p.visible && p.mesh.face_version() == preview.faces && p.mesh.edit_version() == preview.geometry
            });
        if current && !self.job_blocks_active() && !preview.show(ctx, self) {
            self.uv_view.morph = Some(preview);
        } else {
            ctx.request_repaint();
        }
    }
}

impl Preview {
    fn show(&mut self, ctx: &egui::Context, ed: &mut Editor) -> bool {
        let modal = egui::Modal::new(egui::Id::unique("morph_uv")).show(ctx, |ui| {
            let size = (ctx.content_rect().size() - egui::Vec2::splat(56.0)).max(egui::vec2(180., 100.));
            ui.set_min_size(size);
            ui.set_max_size(size);
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                close = ui.button("Return to 3D").on_hover_text("Close Morph UV (Esc)").clicked();
                ui.separator();
                ui.heading("Morph UV");
                self.brush_controls(ui, ed);
                ui.separator();
                if ui.button("Fit").clicked() {
                    self.navigation.fit();
                }
                ui.checkbox(&mut self.wire, "Wireframe");
                ui.checkbox(&mut self.checker, "Checker");
                ui.small("Middle-drag to pan · Scroll to zoom");
            });
            let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::drag());
            ui.painter().rect_filled(rect, 0., ui.visuals().extreme_bg_color);
            if let Some(view) = self.navigation.view(&response, self.mesh.bounds, self.brush.stroke.is_none()) {
                self.brush_canvas(ed, &response, &view);
                let center = view.uv(rect.center());
                let scale = 2. * view.scale;
                let draw = Draw {
                    mesh: self.mesh.clone(),
                    samples: self.samples.clone(),
                    transform: [center.x, center.y, scale / rect.width(), scale / rect.height()],
                    wire: self.wire,
                    checker: self.checker,
                    sculpt: matches!(self.brush.tool, Some(brush::Tool::Raise | brush::Tool::Carve)),
                };
                ui.painter().add(Callback::new_paint_callback(rect, draw));
                if self.brush.tool.is_some()
                    && let Some(pos) = response.hover_pos()
                {
                    let painter = ui.painter_at(rect);
                    painter.circle_stroke(pos, ed.brush_radius_pt, (2., egui::Color32::BLACK));
                    painter.circle_stroke(pos, ed.brush_radius_pt, (1., egui::Color32::WHITE));
                }
            }
            close
        });
        modal.inner || modal.should_close()
    }
}

// Pan, zoom and display switches only change the uniforms.
struct Draw {
    mesh: Arc<FlatMesh>,
    samples: Arc<Samples>,
    transform: [f32; 4],
    wire: bool,
    checker: bool,
    sculpt: bool,
}

struct Renderer {
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    bindings: wgpu::BindGroup,
}

impl Renderer {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("morph.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Morph UV"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<[f32; 3]>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Sample>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![1 => Unorm8x4, 2 => Float32],
                    }),
                ],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Morph UV view"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Morph UV view"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
        });
        Self { pipeline, params, bindings }
    }
}

impl CallbackTrait for Draw {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let format = resources.get::<UvTargetFormat>().expect("egui surface format").0;
        let gpu = resources.entry::<Renderer>().or_insert_with(|| Renderer::new(device, format));
        self.mesh.buffer.get_or_init(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Morph UV corners"),
                contents: bytemuck::cast_slice(&self.mesh.positions),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        self.samples.buffer.get_or_init(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Morph UV samples"),
                contents: bytemuck::cast_slice(&self.samples.values),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        let style = [
            if self.wire { screen.pixels_per_point } else { 0. },
            if self.checker { 1. } else { 0. },
            if self.sculpt { 1. } else { 0. },
            0.,
        ];
        queue.write_buffer(&gpu.params, 0, bytemuck::cast_slice(&[self.transform, style]));
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let gpu = resources.get::<Renderer>().unwrap();
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bindings, &[]);
        pass.set_vertex_buffer(0, self.mesh.buffer.get().unwrap().slice(..));
        pass.set_vertex_buffer(1, self.samples.buffer.get().unwrap().slice(..));
        pass.draw(0..self.mesh.positions.len() as u32, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morph_uv_flattens_visible_corners_without_welding_seams_or_flipping_tiles() {
        let mut mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z], vec![[0, 1, 2], [0, 2, 3], [0, 3, 1]]);
        let mut uv = vec![
            [Vec2::new(-0.0, -1.), Vec2::X, Vec2::Y],
            [Vec2::new(2., 0.), Vec2::new(1., 0.), Vec2::new(2., 1.)],
            [Vec2::ZERO, Vec2::new(100., 0.), Vec2::Y],
        ];
        assert!(mesh.swap_uvs(&mut uv));
        let shared = mesh.triangles[0].iter().copied().find(|v| mesh.triangles[1].contains(v)).unwrap();
        mesh.color[shared as usize] = Vec3::X;
        mesh.set_hidden(vec![false, false, true]);
        let flat = FlatMesh::new(&mesh).unwrap();
        assert_eq!(flat.bounds, [Vec2::new(0., -1.), Vec2::new(2., 1.)]);
        let samples = flat.samples(&mesh, None);
        assert_eq!(flat.positions.len(), 6);
        for (face, corners) in flat.positions.as_chunks::<3>().0.iter().enumerate() {
            for (i, corner) in corners.iter().enumerate() {
                assert_eq!(corner.map(f32::to_bits), mesh.uvs()[face][i].extend(0.).to_array().map(f32::to_bits));
                if mesh.triangles[face][i] == shared {
                    assert_eq!(samples.values[3 * face + i].color, [255, 0, 0, 255]);
                }
            }
        }
    }

    #[test]
    fn morph_uv_rejects_missing_collapsed_nonfinite_or_fully_hidden_layouts() {
        let mut mesh = Mesh::new(vec![Vec3::X, Vec3::Y, Vec3::Z], vec![[0, 1, 2]]);
        assert!(FlatMesh::new(&mesh).is_err());
        for mut uv in [vec![[Vec2::ZERO; 3]], vec![[Vec2::X, Vec2::Y, Vec2::NAN]]] {
            assert!(mesh.swap_uvs(&mut uv));
            assert!(FlatMesh::new(&mesh).is_err());
        }
        assert!(mesh.swap_uvs(&mut vec![[Vec2::ZERO, Vec2::X, Vec2::Y]]));
        mesh.set_hidden(vec![true]);
        assert!(FlatMesh::new(&mesh).is_err());
    }
}
