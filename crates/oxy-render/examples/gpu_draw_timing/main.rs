//! Compare a local GPU Draw dab with the CPU brush on the same fixed input.
//! The separate stroke_timing example measures the offscreen viewport.

mod compute;

use compute::DrawCompute;
use glam::Vec3;
use oxy_doc::{Piece, Scene, format};
use oxy_history::History;
use oxy_mesh::{Mesh, primitives};
use oxy_sculpt::{BrushSettings, Stroke, StrokeSample, Symmetry};
use std::time::{Duration, Instant};

const WARMUP: usize = 5;
const SAMPLES: usize = 48;
const MAX_POSITION_ERROR: f32 = 2e-5;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (divisions, smoke) = match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            println!("gpu_draw_timing [smoke|1m|10m] (default: 1m)");
            return Ok(());
        }
        Some("smoke") => (12, true),
        None | Some("1m") => (289, false),
        Some("10m") => (913, false),
        _ => return Err("expected smoke, 1m, or 10m".into()),
    };
    if args.len() > 1 {
        return Err("expected one mesh size".into());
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
    let mut draw = DrawCompute::new(&device);

    let settings = BrushSettings { radius: 0.25, strength: 0.4, front_faces_only: true, ..Default::default() };
    let symmetry = Symmetry { x: true, ..Default::default() };
    let transforms = symmetry.transforms();
    let samples: Vec<_> = (0..WARMUP + SAMPLES)
        .map(|i| {
            let t = i as f32 / (WARMUP + SAMPLES - 1) as f32;
            let x = 0.04 + 0.60 * t;
            let normal = Vec3::new(x, 0.06, (1.0 - x * x - 0.06_f32.powi(2)).sqrt());
            (StrokeSample { position: normal, normal, pressure: 0.55 + 0.4 * t }, i >= 3 * SAMPLES / 4)
        })
        .collect();

    let mut cpu_mesh = fixture(divisions);
    let before = cpu_mesh.positions.clone();
    println!(
        "{} triangles / {} vertices / {} chunks, {} Rayon threads",
        cpu_mesh.triangle_count(),
        cpu_mesh.vertex_count(),
        cpu_mesh.chunks.len(),
        rayon::current_num_threads()
    );
    let mut cpu = Vec::with_capacity(SAMPLES);
    {
        let mut history = History::default();
        history.begin("CPU Draw", 1, &cpu_mesh);
        let mut raise = Stroke::new(settings, symmetry, false);
        let mut carve = Stroke::new(settings, symmetry, true);
        for (i, &(sample, invert)) in samples.iter().enumerate() {
            let stroke = if invert { &mut carve } else { &mut raise };
            let start = Instant::now();
            stroke.stamp(&mut cpu_mesh, sample, 1, &mut |mesh, chunk| history.touch(mesh, chunk));
            if i >= WARMUP {
                cpu.push(start.elapsed());
            }
        }
    }
    let expected = std::mem::take(&mut cpu_mesh.positions);
    drop(cpu_mesh);

    let mut scene = Scene::new(Piece::new("Compute Draw", fixture(divisions)));
    let mut history = History::default();
    let piece = scene.active_mut();
    history.begin("Compute Draw", piece.id, &piece.mesh);
    let mut gpu = Vec::with_capacity(SAMPLES);
    let mut pack = Vec::with_capacity(SAMPLES);
    let mut compute = Vec::with_capacity(SAMPLES);
    let mut commit = Vec::with_capacity(SAMPLES);
    let mut candidate_count = 0;
    for (i, &(sample, invert)) in samples.iter().enumerate() {
        let start = Instant::now();
        let mut time = compute::DabTime::default();
        for &m in &transforms {
            let mirrored = StrokeSample { position: m * sample.position, normal: m * sample.normal, ..sample };
            let pass = draw.dab(&device, &queue, &mut piece.mesh, &mut history, settings, mirrored, invert)?;
            time.pack += pass.pack;
            time.transfer_and_compute += pass.transfer_and_compute;
            time.commit += pass.commit;
            time.candidates += pass.candidates;
        }
        if i >= WARMUP {
            gpu.push(start.elapsed());
            pack.push(time.pack);
            compute.push(time.transfer_and_compute);
            commit.push(time.commit);
            candidate_count += time.candidates;
        }
    }
    history.commit();
    let error = piece.mesh.positions.iter().zip(&expected).map(|(a, b)| a.distance(*b)).fold(0.0_f32, f32::max);
    assert!(piece.mesh.positions.iter().all(|p| p.is_finite()));
    assert!(error <= MAX_POSITION_ERROR, "CPU/GPU position error {error:.8} exceeds {MAX_POSITION_ERROR}");
    let mut moved = 0;
    let mut protected = 0;
    let mut hidden = 0;
    for (i, (&old, &new)) in before.iter().zip(&piece.mesh.positions).enumerate() {
        let masked = piece.mesh.mask[i] == 1.0;
        let is_hidden = piece.mesh.is_vertex_hidden(i as u32);
        if masked || is_hidden {
            assert_eq!(old, new);
            protected += usize::from(masked);
            hidden += usize::from(is_hidden);
        }
        moved += usize::from(old != new);
    }
    assert!(moved > 0 && protected > 0 && hidden > 0, "fixture did not exercise all brush paths");

    println!("{SAMPLES} timed stamps × {} symmetry copies, {candidate_count} candidate visits", transforms.len());
    println!("{moved} changed vertices; {protected} fully masked and {hidden} hidden vertices preserved");
    println!("Maximum CPU/GPU position error: {error:.8}");
    if smoke {
        check_history_and_project(&mut scene, &mut history, &before)?;
    }
    println!("{:<30} {:>9} {:>9}", "ms per mirrored stamp", "median", "p95");
    report("CPU dab + mesh update", cpu);
    report("Compute dab + mesh update", gpu);
    report("  Pack candidates", pack);
    report("  Transfer and compute", compute);
    report("  Commit and mesh update", commit);
    Ok(())
}

fn fixture(divisions: u32) -> Mesh {
    let mut mesh = primitives::quad_sphere(divisions, 1.0);
    let hidden = mesh
        .triangles
        .iter()
        .map(|tri| {
            tri.iter().all(|&i| {
                let p = mesh.positions[i as usize];
                p.y < -0.025 && p.z > 0.6
            })
        })
        .collect();
    mesh.set_hidden(hidden);
    for (&p, mask) in mesh.positions.iter().zip(&mut mesh.mask) {
        *mask = if p.x.abs() < 0.10 {
            1.0
        } else if p.y > 0.12 {
            0.45
        } else {
            0.0
        };
    }
    mesh
}

fn check_history_and_project(
    scene: &mut Scene,
    history: &mut History,
    before: &[Vec3],
) -> Result<(), Box<dyn std::error::Error>> {
    let after = scene.active().mesh.positions.clone();
    assert!(history.undo(scene).is_some());
    assert_eq!(scene.active().mesh.positions, before);
    assert!(history.redo(scene).is_some());
    assert_eq!(scene.active().mesh.positions, after);
    let snapshot = scene.to_data();
    let saved = format::decode(&format::encode(&snapshot))?;
    assert_eq!(saved.pieces[0].mesh.positions, snapshot.pieces[0].mesh.positions);
    println!("Undo and Redo restore exact positions; encoded project preserves the result");
    Ok(())
}

fn report(label: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let (lo, hi) = ((times.len() - 1) / 2, times.len() / 2);
    let median = (times[lo].as_secs_f64() + times[hi].as_secs_f64()) * 500.0;
    let p95 = times[(times.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    println!("{label:<30} {median:9.3} {p95:9.3}");
}
