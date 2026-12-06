//! Replay a sculpt stroke through the CPU brush and the offscreen viewport.
//! See docs/TESTING_GUIDE.md for how to run and interpret the benchmark.

use glam::Vec3;
use oxy_history::History;
use oxy_mesh::primitives;
use oxy_render::{Camera, DrawItem, RenderTarget, ViewSettings, ViewportRenderer};
use oxy_sculpt::{BrushKind, BrushSettings, Stroke, StrokeSample, Symmetry};
use std::time::{Duration, Instant};

#[path = "stroke_timing/lifecycle.rs"]
mod lifecycle;

const SIZE: (u32, u32) = (1440, 900);
const SAMPLES: usize = 48;
const WARMUP: usize = 5;
const MESH_ID: u64 = 1;
const USAGE: &str = "stroke_timing [smoke|1m|10m|20m] [draw|smooth|upload|upload-vertex-groups] (default: 1m draw)\n\
stroke_timing lifecycle [smoke|1m|10m|25m-quads|project.oxb] (default: smoke)";

struct Frame {
    pick: Duration,
    brush: Duration,
    mesh_update: Duration,
    staging: Duration,
    encode_submit: Duration,
    wait: Duration,
    total: Duration,
    moved_vertices: usize,
    dirty_chunks: usize,
    dabs: u32,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    let lifecycle = if args.next_if(|arg| arg == "lifecycle").is_some() {
        let input = lifecycle::Input::parse(args.next())?;
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        Some(input)
    } else {
        None
    };
    let mut args = args.map(|arg| arg.to_string_lossy().into_owned());
    let divisions = match args.next().as_deref() {
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("smoke") => 8,
        None | Some("1m") => 289,
        Some("10m") => 913,
        Some("20m") => 1291,
        _ => return Err(USAGE.into()),
    };
    let mode = args.next();
    let upload_only = matches!(mode.as_deref(), Some("upload" | "upload-vertex-groups"));
    let brush = match mode.as_deref() {
        None | Some("draw" | "upload" | "upload-vertex-groups") => BrushKind::Draw,
        Some("smooth") => BrushKind::Smooth,
        _ => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    println!(
        "Adapter: {} ({:?}, {:?}, {} {})",
        info.name, info.device_type, info.backend, info.driver, info.driver_info
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("sculpt stroke timing"),
        required_limits: adapter.limits(),
        required_features: if mode.as_deref() == Some("upload-vertex-groups") {
            wgpu::Features::empty()
        } else {
            adapter.features() & oxy_render::optional_features()
        },
        ..Default::default()
    }))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sculpt stroke offscreen color"),
        size: wgpu::Extent3d { width: SIZE.0, height: SIZE.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = color.create_view(&Default::default());
    let rt = RenderTarget { view: &view, size: SIZE, viewport: [206.0, 70.0, 844.0, 800.0], clear: true };
    let settings = ViewSettings { ambient_occlusion: 0.0, cavity: 0.0, ..Default::default() };
    if let Some(input) = lifecycle {
        let renderer = ViewportRenderer::new(&device, &queue, format);
        return lifecycle::run(input, &device, &queue, renderer, rt, settings);
    }
    let items = [DrawItem {
        id: MESH_ID,
        active: true,
        preview: false,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    }];

    let mut mesh = primitives::quad_sphere(divisions, 1.0);
    let mut camera = Camera::default();
    camera.frame(mesh.bounds());
    println!(
        "{} on {} triangles / {} vertices / {} chunks, {} Rayon threads, {}×{} viewport",
        if upload_only { "Upload" } else { brush.label() },
        mesh.triangle_count(),
        mesh.vertex_count(),
        mesh.chunks.len(),
        rayon::current_num_threads(),
        rt.viewport[2],
        rt.viewport[3],
    );
    let mut renderer = ViewportRenderer::new(&device, &queue, format);
    // Linux can reset this process's RSS high-water mark after the mesh build.
    // That makes the peak specific to the upload instead of the whole program.
    let pre_upload_rss =
        if upload_only && cfg!(target_os = "linux") && std::fs::write("/proc/self/clear_refs", "5").is_ok() {
            process_memory_kib("VmRSS:")
        } else {
            None
        };
    let start = Instant::now();
    let uploaded = renderer.sync(&device, &queue, MESH_ID, &mut mesh, settings.hard_edge_angle, false);
    if upload_only {
        if uploaded != mesh.chunks.len() {
            return Err("initial viewport upload did not complete".into());
        }
        let submission = queue.submit([]);
        device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
        println!(
            "Initial viewport upload {:.1} ms, exact face colors {}",
            start.elapsed().as_secs_f64() * 1000.0,
            renderer.exact_face_colors(),
        );
        if let (Some(before), Some(peak)) = (pre_upload_rss, process_memory_kib("VmHWM:")) {
            println!(
                "Resident memory before upload {before} KiB, peak {peak} KiB, rise {} KiB",
                peak.saturating_sub(before)
            );
        }
        return Ok(());
    }

    let brush_settings =
        BrushSettings { kind: brush, radius: 0.25, spacing: 0.08, strength: 0.4, ..Default::default() };
    let mut stroke = Stroke::new(brush_settings, Symmetry::default(), false);
    let mut history = History::default();
    history.begin("Benchmark stroke", MESH_ID, &mesh);

    let mut frames = Vec::with_capacity(SAMPLES);
    for sample in 0..WARMUP + SAMPLES {
        let t = sample as f32 / (WARMUP + SAMPLES - 1) as f32;
        let origin = Vec3::new(1.3 * t - 0.65, 0.12, 3.0);
        let start = Instant::now();
        let hit = mesh.raycast(origin, -Vec3::Z).ok_or("stroke ray missed the mesh")?;
        let picked = Instant::now();
        let before = stroke.dab_count();
        stroke.add_sample(
            &mut mesh,
            StrokeSample { position: hit.point, normal: hit.normal, pressure: 0.55 + t * 0.4 },
            &mut |m, c| {
                history.touch(m, c);
            },
        );
        let sculpted = Instant::now();
        let moves = mesh.take_move_profile();
        let dirty_chunks = renderer.sync(&device, &queue, MESH_ID, &mut mesh, settings.hard_edge_angle, false);
        let staged = Instant::now();
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.render(&device, &queue, &mut encoder, &rt, &camera, &settings, &items);
        let submission = queue.submit([encoder.finish()]);
        let submitted = Instant::now();
        device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
        let finished = Instant::now();

        if sample >= WARMUP {
            frames.push(Frame {
                pick: picked - start,
                brush: (sculpted - picked).saturating_sub(moves.elapsed),
                mesh_update: moves.elapsed,
                staging: staged - sculpted,
                encode_submit: submitted - staged,
                wait: finished - submitted,
                total: finished - start,
                moved_vertices: moves.moved_vertices,
                dirty_chunks,
                dabs: stroke.dab_count() - before,
            });
        }
    }
    if frames.iter().all(|f| f.dirty_chunks == 0) {
        return Err("the benchmark stroke did not modify the mesh".into());
    }

    println!(
        "{SAMPLES} samples, {} dabs, {} moved vertices (counted per dab), {} dirty chunks (counted per frame)",
        frames.iter().map(|f| f.dabs).sum::<u32>(),
        frames.iter().map(|f| f.moved_vertices).sum::<usize>(),
        frames.iter().map(|f| f.dirty_chunks).sum::<usize>(),
    );
    println!("{:<29} {:>9} {:>9}", "ms per sample", "median", "p95");
    type Phase = (&'static str, fn(&Frame) -> Duration);
    let phases: [Phase; 7] = [
        ("Mesh raycast", |f| f.pick),
        ("Brush and undo capture", |f| f.brush),
        ("Normals and bounds", |f| f.mesh_update),
        ("Dirty buffer staging", |f| f.staging),
        ("Encode and submit", |f| f.encode_submit),
        ("Wait for submission", |f| f.wait),
        ("Sample to GPU completion", |f| f.total),
    ];
    for (label, time) in phases {
        let mut times: Vec<_> = frames.iter().map(time).collect();
        times.sort_unstable();
        let (lo, hi) = ((times.len() - 1) / 2, times.len() / 2);
        let median = (times[lo].as_secs_f64() + times[hi].as_secs_f64()) * 500.0;
        let p95 = times[(times.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1e3;
        println!("{label:<29} {median:9.3} {p95:9.3}");
    }
    Ok(())
}

fn process_memory_kib(field: &str) -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(field)?.split_whitespace().next()?.parse().ok())
}
