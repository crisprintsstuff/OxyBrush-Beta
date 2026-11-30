//! Progressive GPU preview working from the same snapshot and BVH as the CPU tracer.

use super::{NodeKind, RayCamera, TraceCamera, TraceScene, light::Environment};
use crate::lighting::LightKind;
use glam::Vec3;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use wgpu::util::DeviceExt;

pub const SHADER: &str = include_str!("trace.wgsl");

#[derive(Clone)]
pub struct GpuPreview {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

const TILE_ROWS: u32 = 16;
const WORKGROUP: u32 = 8;
const MAX_GPU_WAIT: Duration = Duration::from_secs(30);

impl GpuPreview {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self { device: device.clone(), queue: queue.clone() }
    }

    /// Returns early when the adapter does not support the buffers or a
    /// dispatch/readback fails. The caller can then use the CPU snapshot.
    pub fn render(
        &self,
        scene: &TraceScene,
        camera: TraceCamera,
        [width, height]: [u32; 2],
        samples: u32,
        canceled: &AtomicBool,
        mut publish: impl FnMut(Vec<Vec3>, u32),
    ) -> Result<(), String> {
        if !scene.glass.is_empty() {
            return Err("Glass transmission uses the CPU tracer.".into());
        }
        if !scene.textures.is_empty() {
            return Err("UV textures use the CPU tracer.".into());
        }
        let device = &self.device;
        let queue = &self.queue;
        let limits = device.limits();
        let size_bytes = u64::from(width) * u64::from(height) * 16;
        let words = scene.vertices.len() * 3
            + scene.primitives.len()
            + scene.nodes.len() * 2
            + scene.materials.len() * 2
            + scene.lighting.lights.len() * 4;
        let storage_limit = limits.max_buffer_size.min(u64::from(limits.max_storage_buffer_binding_size));
        if words == 0
            || size_bytes == 0
            || size_bytes.max(words as u64 * 16) > storage_limit
            || limits.max_storage_buffers_per_shader_stage < 2
            || limits.max_compute_workgroup_size_x < WORKGROUP
            || limits.max_compute_workgroup_size_y < WORKGROUP
            || limits.max_compute_invocations_per_workgroup < WORKGROUP * WORKGROUP
            || width.div_ceil(WORKGROUP) > limits.max_compute_workgroups_per_dimension
            || TILE_ROWS.div_ceil(WORKGROUP) > limits.max_compute_workgroups_per_dimension
        {
            return Err("The scene exceeds the GPU preview limits.".into());
        }
        let Some(PackedScene { words: scene, offsets, environment }) = pack_scene(scene, words, canceled) else {
            return Ok(());
        };
        let camera = RayCamera::from(camera);
        let mut uniforms = [
            word(camera.origin, camera.half_height),
            word(camera.right, camera.aspect),
            word(camera.up, camera.aperture),
            word(camera.forward, camera.focus_depth),
            environment[0],
            environment[1],
            offsets[0],
            offsets[1],
            [width, height, 0, 0],
        ];
        uniforms[5][3] = f32::from(u8::from(camera.orthographic)).to_bits();
        let buffers = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let allocation = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let data = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("presentation scene"),
            contents: bytemuck::cast_slice(&scene),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let params = buffers(
            "presentation trace parameters",
            16 * uniforms.len() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let film =
            buffers("presentation trace film", size_bytes, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let readback = buffers(
            "presentation trace readback",
            size_bytes,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("presentation path tracer"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("presentation path tracer"),
            module: &module,
            layout: None,
            entry_point: Some("trace_pixels"),
            compilation_options: Default::default(),
            cache: None,
        });
        let allocation_error = pollster::block_on(allocation.pop());
        let validation_error = pollster::block_on(validation.pop());
        if let Some(error) = allocation_error.or(validation_error) {
            return Err(error.to_string());
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("presentation trace resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: data.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: film.as_entire_binding() },
            ],
        });
        if let Some(error) = pollster::block_on(validation.pop()) {
            return Err(error.to_string());
        }
        let encoder =
            || device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("presentation preview") });
        for index in 0..samples {
            for row in (0..height).step_by(TILE_ROWS as usize) {
                if canceled.load(Ordering::Relaxed) {
                    return Ok(());
                }
                uniforms[8] = [width, height, index, row];
                queue.write_buffer(&params, 0, bytemuck::cast_slice(&uniforms));
                let mut work = encoder();
                {
                    let mut pass = work.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(
                        width.div_ceil(WORKGROUP),
                        (height - row).min(TILE_ROWS).div_ceil(WORKGROUP),
                        1,
                    );
                }
                let submission = queue.submit([work.finish()]);
                // Keep at most one tile queued by this worker so a long
                // preview cannot flood the shared viewport queue.
                device
                    .poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(MAX_GPU_WAIT) })
                    .map_err(|error| error.to_string())?;
            }
            if (index + 1).is_power_of_two() || index + 1 == samples {
                let mut copy = encoder();
                copy.copy_buffer_to_buffer(&film, 0, &readback, 0, size_bytes);
                let submission = queue.submit([copy.finish()]);
                let slice = readback.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |result| {
                    let _ = tx.send(result);
                });
                device
                    .poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: Some(MAX_GPU_WAIT) })
                    .map_err(|error| error.to_string())?;
                rx.recv_timeout(MAX_GPU_WAIT).map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
                let mapped = slice.get_mapped_range().map_err(|error| error.to_string())?;
                let sums = bytemuck::cast_slice::<u8, [f32; 4]>(&mapped)
                    .iter()
                    .map(|pixel| Vec3::new(pixel[0], pixel[1], pixel[2]))
                    .collect();
                drop(mapped);
                readback.unmap();
                if !canceled.load(Ordering::Relaxed) {
                    publish(sums, index + 1);
                }
            }
        }
        Ok(())
    }
}

fn word(v: Vec3, w: f32) -> [u32; 4] {
    v.extend(w).to_array().map(f32::to_bits)
}

struct PackedScene {
    words: Vec<[u32; 4]>,
    offsets: [[u32; 4]; 2],
    environment: [[u32; 4]; 2],
}

fn pack_scene(scene: &TraceScene, count: usize, canceled: &AtomicBool) -> Option<PackedScene> {
    let mut data = Vec::with_capacity(count);
    for (i, vertex) in scene.vertices.iter().enumerate() {
        if i % 4096 == 0 && canceled.load(Ordering::Relaxed) {
            return None;
        }
        data.extend([word(vertex.position, 0.0), word(vertex.normal, 0.0), word(vertex.paint, 0.0)]);
    }
    let triangle_base = data.len() as u32;
    for (i, primitive) in scene.primitives.iter().enumerate() {
        if i % 4096 == 0 && canceled.load(Ordering::Relaxed) {
            return None;
        }
        let [a, b, c] = primitive.triangle.vertices;
        data.push([a, b, c, primitive.triangle.material]);
    }
    let node_base = data.len() as u32;
    for node in &scene.nodes {
        let (left_or_first, right_or_count) = match node.kind {
            NodeKind::Branch { left, right } => (left as u32, right as u32),
            NodeKind::Leaf { first, count } => (first as u32, count as u32 | 0x8000_0000),
        };
        let mut bounds = [word(node.bounds.min, 0.0), word(node.bounds.max, 0.0)];
        bounds[0][3] = left_or_first;
        bounds[1][3] = right_or_count;
        data.extend(bounds);
    }
    let material_base = data.len() as u32;
    for material in &scene.materials {
        data.extend([
            word(material.color, material.alpha),
            [material.metallic.to_bits(), material.emission.to_bits(), 0, 0],
        ]);
    }
    let light_base = data.len() as u32;
    for light in &scene.lighting.lights {
        let kind = match light.kind {
            LightKind::Sun => 0,
            LightKind::Point => 1,
            LightKind::Spot => 2,
            LightKind::Area => 3,
        };
        let mut position = word(light.position, 0.0);
        position[3] = kind;
        data.extend([
            position,
            word(light.axis, light.radius),
            word(light.power, light.scale),
            [light.falloff, light.outer, light.inner, f32::from(u8::from(light.shadows))].map(f32::to_bits),
        ]);
    }
    let environment = match scene.lighting.environment {
        Environment::Studio => [word(Vec3::ZERO, 1.0), word(Vec3::ZERO, 0.0)],
        Environment::Viewport { sky, ground } => [word(sky, 0.0), word(ground, 0.0)],
    };
    let offsets = [
        [triangle_base, node_base, material_base, light_base],
        [scene.lighting.lights.len() as u32, scene.nodes.len() as u32, 0, 0],
    ];
    Some(PackedScene { words: data, offsets, environment })
}
