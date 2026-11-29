//! Depth-tested, view-sorted transparency for Gaussian scan references.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3};
use oxy_mesh::{
    Aabb,
    splat::{Gaussian, PosedGaussian},
};
use std::{sync::Arc, thread::JoinHandle};
use wgpu::util::DeviceExt;

use crate::{DEPTH_FORMAT, NORMAL_DEPTH_FORMAT};

#[derive(Clone)]
pub struct SplatView {
    pub points: Arc<[Gaussian]>,
    pub posed: Option<Arc<[PosedGaussian]>>,
    pub source_center: Vec3,
    pub center: Vec3,
    pub crop: Aabb,
    pub rotation: Quat,
    pub scale: f32,
    pub opacity: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Placement {
    projection: [[f32; 4]; 4],
    crop_min_and_opacity: [f32; 4],
    crop_max: [f32; 4],
}

fn prepare(
    points: &[Gaussian],
    posed: Option<&[PosedGaussian]>,
    center: Vec3,
    forward: Vec3,
    limit: usize,
) -> Vec<Vertex> {
    let count = posed.map_or(points.len(), <[PosedGaussian]>::len).min(limit);
    let mut order: Vec<_> = (0..count)
        .map(|i| {
            let position = posed.map_or_else(|| points[i].center, |pose| pose[i].center);
            let depth = (position - center).dot(forward).to_bits();
            // Map IEEE-754 signs to descending unsigned keys for far-to-near blending.
            let key = if depth & 0x8000_0000 == 0 { depth ^ 0x7fff_ffff } else { depth };
            (i as u32, key)
        })
        .collect();
    let mut scratch = vec![(0, 0); order.len()];
    for shift in [0, 8, 16, 24] {
        let bucket = |key| ((key >> shift) & 255u32) as usize;
        let mut offsets = [0; 256];
        for &(_, key) in &order {
            offsets[bucket(key)] += 1;
        }
        let mut start = 0;
        for offset in &mut offsets {
            start += *offset;
            *offset = start - *offset;
        }
        // Insertion order is stable for splats at the same depth.
        for entry in &order {
            let index = &mut offsets[bucket(entry.1)];
            scratch[*index] = *entry;
            *index += 1;
        }
        std::mem::swap(&mut scratch, &mut order);
    }
    order
        .into_iter()
        .map(|(i, _)| {
            if let Some(pose) = posed {
                let point = pose[i as usize];
                return Vertex {
                    center: (point.center - center).to_array(),
                    right: point.axes[0].to_array(),
                    up: point.axes[1].to_array(),
                    forward: point.axes[2].to_array(),
                    color: point.color.extend(point.opacity).to_array(),
                };
            }
            let point = &points[i as usize];
            Vertex {
                center: (point.center - center).to_array(),
                right: (point.rotation * Vec3::X * point.radius.x).to_array(),
                up: (point.rotation * Vec3::Y * point.radius.y).to_array(),
                forward: (point.rotation * Vec3::Z * point.radius.z).to_array(),
                color: point.color.extend(point.opacity).to_array(),
            }
        })
        .collect()
}

struct Order {
    points: Arc<[Gaussian]>,
    posed: Option<Arc<[PosedGaussian]>>,
    source_center: Vec3,
    forward: Vec3,
}

impl Order {
    fn same_scan(&self, view: &SplatView) -> bool {
        Arc::ptr_eq(&self.points, &view.points)
            && self.source_center == view.source_center
            && self.posed.is_some() == view.posed.is_some()
    }

    fn matches_pose(&self, view: &SplatView) -> bool {
        match (&self.posed, &view.posed) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
struct Pane {
    shown: Option<Order>,
    worker: Option<(Order, JoinHandle<Vec<Vertex>>)>,
    vertices: Option<wgpu::Buffer>,
    count: u32,
}

pub(super) struct SplatPass {
    pipeline: wgpu::RenderPipeline,
    placement: wgpu::Buffer,
    placement_bind: wgpu::BindGroup,
    panes: [Pane; 3],
    active: usize,
    visible: bool,
}

impl SplatPass {
    pub(super) fn new(
        device: &wgpu::Device,
        scene_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("splat placement layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let placement = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat placement"),
            size: size_of::<Placement>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let placement_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat placement bind group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: placement.as_entire_binding() }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Gaussian splat pipeline layout"),
            bind_group_layouts: &[Some(scene_layout), Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Gaussian splat shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("splats.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Gaussian splat pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0=>Float32x3, 1=>Float32x3, 2=>Float32x3, 3=>Float32x3, 4=>Float32x4],
                })],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: NORMAL_DEPTH_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    }),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, placement, placement_bind, panes: Default::default(), active: 0, visible: false }
    }

    pub(super) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        index: usize,
        view: Option<SplatView>,
        forward: Vec3,
        view_projection: impl FnOnce() -> Mat4,
    ) -> bool {
        self.active = index.min(2);
        let pane = &mut self.panes[self.active];
        let Some(view) = view else {
            self.visible = false;
            *pane = Pane::default();
            return false;
        };
        self.visible = false;
        if view.opacity <= 0.0 {
            return false;
        }
        let limit = (device.limits().max_buffer_size as usize) / size_of::<Vertex>();
        if pane.worker.as_ref().is_some_and(|(_, worker)| worker.is_finished()) {
            let (order, worker) = pane.worker.take().unwrap();
            if let Ok(vertices) = worker.join()
                && order.same_scan(&view)
            {
                pane.count = vertices.len() as u32;
                pane.vertices = (!vertices.is_empty()).then(|| {
                    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Gaussian instances"),
                        contents: bytemuck::cast_slice(&vertices),
                        usage: wgpu::BufferUsages::VERTEX,
                    })
                });
                pane.shown = Some(order);
            }
        }
        let local_forward = view.rotation.conjugate() * forward;
        let same = pane.shown.as_ref().is_some_and(|o| o.same_scan(&view));
        self.visible = same && pane.count > 0;
        let sorted = same
            && pane
                .shown
                .as_ref()
                .is_some_and(|o| o.matches_pose(&view) && o.forward.distance_squared(local_forward) < 1e-4);
        if !sorted && pane.worker.is_none() {
            let points = Arc::clone(&view.points);
            let posed = view.posed.clone();
            let center = view.source_center;
            pane.worker = Some((
                Order {
                    points: Arc::clone(&points),
                    posed: posed.clone(),
                    source_center: center,
                    forward: local_forward,
                },
                std::thread::spawn(move || prepare(&points, posed.as_deref(), center, local_forward, limit)),
            ));
        }
        if self.visible {
            // Placement and crop update immediately while the last sorted order is still usable.
            let model = Mat4::from_scale_rotation_translation(Vec3::splat(view.scale), view.rotation, view.center);
            queue.write_buffer(
                &self.placement,
                0,
                bytemuck::bytes_of(&Placement {
                    projection: (view_projection() * model).to_cols_array_2d(),
                    crop_min_and_opacity: view.crop.min.extend(view.opacity).to_array(),
                    crop_max: view.crop.max.extend(0.0).to_array(),
                }),
            );
        }
        pane.worker.is_some()
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        let pane = &self.panes[self.active];
        if let Some(vertices) = pane.vertices.as_ref().filter(|_| self.visible) {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(1, &self.placement_bind, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..6, 0..pane.count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_splats_sorts_far_to_near_and_recenters() {
        let point = |z| Gaussian {
            center: Vec3::Z * z,
            radius: Vec3::splat(0.1),
            rotation: Quat::IDENTITY,
            color: Vec3::ONE,
            opacity: 1.0,
        };
        let pair = Gaussian { center: Vec3::new(0.1, 0.0, 0.5), ..point(0.5) };
        let samples = [point(-0.5), point(0.5), point(2.0), pair];
        let prepared = prepare(&samples, None, Vec3::X, Vec3::Z, samples.len());
        assert_eq!(prepared.len(), 4);
        assert_eq!(prepared[0].center, [-1.0, 0.0, 2.0]);
        assert_eq!(prepared[1].center, [-1.0, 0.0, 0.5]);
        assert_eq!(prepared[2].center, [-0.9, 0.0, 0.5]);
        assert_eq!(prepared[3].center, [-1.0, 0.0, -0.5]);
    }
}
