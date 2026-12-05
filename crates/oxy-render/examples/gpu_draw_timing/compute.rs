use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use oxy_history::History;
use oxy_mesh::Mesh;
use oxy_sculpt::{BrushSettings, StrokeSample, shape_pressure};
use std::time::{Duration, Instant};
use wgpu::{BufferUsages, Device, Queue, ShaderStages};

const LANES: u32 = 64;
const CAPACITY: u32 = 1 << 19;
const GPU_TIMEOUT: Duration = Duration::from_secs(30);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Candidate {
    position_mask: [f32; 4],
    normal_weight: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    center_radius: [f32; 4],
    normal_amount: [f32; 4],
    counts_and_facing: [u32; 4],
}

#[derive(Default)]
pub(super) struct DabTime {
    pub pack: Duration,
    pub transfer_and_compute: Duration,
    pub commit: Duration,
    pub candidates: usize,
}

pub(super) struct DrawCompute {
    params: wgpu::Buffer,
    vertices: wgpu::Buffer,
    readback: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipelines: [wgpu::ComputePipeline; 3],
    candidates: Vec<Candidate>,
    moved: Vec<u32>,
}

impl DrawCompute {
    pub fn new(device: &Device) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let params =
            buffer("Draw uniforms", size_of::<Uniforms>() as u64, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let bytes = u64::from(CAPACITY) * size_of::<Candidate>() as u64;
        let vertices =
            buffer("Draw candidates", bytes, BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST);
        let readback = buffer("Draw readback", bytes, BufferUsages::MAP_READ | BufferUsages::COPY_DST);
        let sums = buffer("Draw normal sums", u64::from(CAPACITY.div_ceil(LANES)) * 16, BufferUsages::STORAGE);
        let entries = [
            wgpu::BufferBindingType::Uniform,
            wgpu::BufferBindingType::Storage { read_only: false },
            wgpu::BufferBindingType::Storage { read_only: false },
        ]
        .map(|ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None });
        let entries = std::array::from_fn::<_, 3, _>(|i| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: ShaderStages::COMPUTE,
            ty: entries[i],
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Draw resources"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Draw layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Draw prototype"),
            source: wgpu::ShaderSource::Wgsl(include_str!("draw.wgsl").into()),
        });
        let pipelines = ["weigh", "area_normal", "move_vertices"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let entries = [&params, &vertices, &sums];
        let entries = std::array::from_fn::<_, 3, _>(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: entries[i].as_entire_binding(),
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Draw resources"),
            layout: &layout,
            entries: &entries,
        });
        Self { params, vertices, readback, bind_group, pipelines, candidates: Vec::new(), moved: Vec::new() }
    }

    // The benchmark controls the settings: fixed radius, Smooth falloff,
    // zero focal shift, accumulating Draw and no secondary brush effects.
    #[allow(clippy::too_many_arguments)]
    pub fn dab(
        &mut self,
        device: &Device,
        queue: &Queue,
        mesh: &mut Mesh,
        history: &mut History,
        settings: BrushSettings,
        sample: StrokeSample,
        invert: bool,
    ) -> Result<DabTime, Box<dyn std::error::Error>> {
        let start = Instant::now();
        let chunks = mesh.chunks_in_sphere(sample.position, settings.radius);
        let vertices = |chunk: u32| mesh.chunks[chunk as usize].vertices.clone();
        self.candidates.clear();
        for vertex in chunks.iter().copied().flat_map(vertices) {
            let i = vertex as usize;
            let mask = if mesh.is_vertex_hidden(vertex) { 1.0 } else { mesh.mask[i] };
            self.candidates.push(Candidate {
                position_mask: mesh.positions[i].extend(mask).to_array(),
                normal_weight: mesh.normals[i].extend(0.0).to_array(),
            });
        }
        let count = self.candidates.len() as u32;
        if count == 0 {
            return Ok(DabTime::default());
        }
        if count > CAPACITY {
            return Err(format!("Draw dab exceeds the prototype capacity of {CAPACITY} candidates").into());
        }
        let groups = count.div_ceil(LANES);
        let pressure = shape_pressure(sample.pressure, settings.pressure_curves[0]);
        let sign = if invert { -1.0 } else { 1.0 };
        let amount = sign * (settings.radius * 0.1 * (settings.strength * pressure));
        let uniforms = Uniforms {
            center_radius: sample.position.extend(settings.radius).to_array(),
            normal_amount: sample.normal.extend(amount).to_array(),
            counts_and_facing: [count, groups, u32::from(settings.front_faces_only), 0],
        };
        let packed = Instant::now();
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&uniforms));
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&self.candidates));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            for (pipeline, n) in self.pipelines.iter().zip([groups, 1, groups]) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.dispatch_workgroups(n, 1, 1);
            }
        }
        let bytes = u64::from(count) * size_of::<Candidate>() as u64;
        encoder.copy_buffer_to_buffer(&self.vertices, 0, &self.readback, 0, bytes);
        let submitted = queue.submit([encoder.finish()]);
        let slice = self.readback.slice(..bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: Some(GPU_TIMEOUT) })?;
        rx.recv_timeout(GPU_TIMEOUT)??;
        let ready = Instant::now();

        let mapped = slice.get_mapped_range()?;
        let results = bytemuck::cast_slice::<u8, Candidate>(&mapped);
        for &chunk in &chunks {
            history.touch(mesh, chunk);
        }
        self.moved.clear();
        let vertices = chunks.iter().flat_map(|&c| mesh.chunks[c as usize].vertices.clone());
        for (vertex, result) in vertices.zip(results) {
            if result.normal_weight[3] > 0.0 {
                let [x, y, z, _] = result.position_mask;
                mesh.positions[vertex as usize] = Vec3::new(x, y, z);
                self.moved.push(vertex);
            }
        }
        drop(mapped);
        self.readback.unmap();
        mesh.update_after_move(&self.moved);
        Ok(DabTime {
            pack: packed - start,
            transfer_and_compute: ready - packed,
            commit: ready.elapsed(),
            candidates: count as usize,
        })
    }
}
