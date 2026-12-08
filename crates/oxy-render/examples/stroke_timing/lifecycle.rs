use glam::Vec3;
use oxy_doc::{Piece, Scene, format};
use oxy_history::History;
use oxy_mesh::{Mesh, primitives};
use oxy_render::{Camera, DrawItem, RenderTarget, ViewSettings, ViewportRenderer};
use oxy_sculpt::{BrushKind, BrushSettings, Stroke, StrokeSample, Symmetry};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SOURCE: u64 = 1;
const COPY: u64 = 2;

pub enum Input {
    Sphere(u32),
    CapacitySphere(u32),
    Project(PathBuf),
}

impl Input {
    pub fn parse(arg: Option<OsString>) -> Result<Self> {
        let path = PathBuf::from(arg.unwrap_or_else(|| "smoke".into()));
        Ok(match path.to_str() {
            Some("smoke") => Self::Sphere(8),
            Some("1m") => Self::Sphere(289),
            Some("10m") => Self::Sphere(913),
            Some("25m-quads") => Self::Sphere(2041), // 24,994,086 quads
            Some("capacity-smoke") => Self::CapacitySphere(8),
            Some("650m") => Self::CapacitySphere(7360),
            Some("900m") => Self::CapacitySphere(8661),
            Some("1b") => Self::CapacitySphere(9129), // 1,000,063,692 triangles
            _ if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("oxb")) => Self::Project(path),
            _ => return Err(super::USAGE.into()),
        })
    }
}

pub fn run(
    input: Input,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: ViewportRenderer,
    target: RenderTarget<'_>,
    settings: ViewSettings,
) -> Result<()> {
    let capacity = matches!(input, Input::CapacitySphere(_));
    let mut viewport = Viewport { device, queue, renderer, target, settings };
    if capacity {
        viewport.settings.hard_edge_angle = 180.0;
    }
    println!(
        "Dense mesh lifecycle | {} Rayon threads | max GPU buffer {:.2} MiB",
        rayon::current_num_threads(),
        mib(device.limits().max_buffer_size)
    );
    println!("Baseline, before loading geometry");
    viewport.report(Duration::ZERO, false);
    let mut scene = match input {
        Input::Sphere(divisions) | Input::CapacitySphere(divisions) => viewport.measure("Build quad sphere", |_| {
            Ok(Scene::new(Piece::new("Sphere", primitives::quad_sphere(divisions, 1.0))))
        })?,
        Input::Project(path) => {
            let data = viewport.measure("Read and decode project", |_| Ok(format::load(&path)?))?;
            viewport.measure("Build editable project", |_| Scene::from_data(data).ok_or("unreadable scene".into()))?
        }
    };
    if scene.pieces.is_empty() || !scene.active().visible || scene.active().mesh.triangle_count() == 0 {
        return Err("the project needs an active, visible piece with faces".into());
    }

    let piece = scene.active_mut();
    let source = &mut piece.mesh;
    println!(
        "Active piece: {} | {} triangles | {} vertices | {} chunks",
        piece.name,
        source.triangle_count(),
        source.vertex_count(),
        source.chunks.len()
    );
    let mut camera = Camera::default();
    camera.frame(source.bounds());
    let original = draw_item(SOURCE, true);
    let copies = [draw_item(SOURCE, false), draw_item(COPY, true)];

    viewport.measure("First viewport frame", |v| {
        if v.sync(SOURCE, source) != source.chunks.len() {
            return Err(
                "initial mesh upload did not complete. Check the adapter's buffer limit and available memory".into()
            );
        }
        v.frame(&camera, &[original])
    })?;
    if capacity {
        return run_capacity(&mut viewport, &mut scene, camera);
    }
    let mut copy = viewport.measure("Clone editable mesh on CPU", |_| Ok(source.clone_for_viewport()))?;
    viewport.measure("First frame with duplicate", |v| {
        v.sync(SOURCE, source);
        v.sync(COPY, &mut copy);
        if v.renderer.mesh_buffer_profile().meshes != 2 {
            return Err("duplicate mesh upload did not complete".into());
        }
        v.frame(&camera, &copies)
    })?;

    // Resolve a deterministic surface point before timing the stroke. There
    // is no desktop pointer input or brush-hover raycast in this benchmark.
    let sample = front_sample(&copy).ok_or("no visible surface hit for the Draw stroke")?;
    let radius = copy.bounds().extent().length() * 0.075;
    let settings = BrushSettings { kind: BrushKind::Draw, radius, strength: 0.4, ..Default::default() };
    let mut history = History::default();
    viewport.measure("First Draw stroke and viewport frame", |v| {
        let mut stroke = Stroke::new(settings, Symmetry::default(), false);
        history.begin("Benchmark stroke", COPY, &copy);
        {
            let mut touch = |mesh: &Mesh, chunk| history.touch(mesh, chunk);
            stroke.add_sample(&mut copy, sample, &mut touch);
            stroke.finish(&mut copy, &mut touch);
        }
        history.commit();
        if v.sync(COPY, &mut copy) == 0 {
            return Err(
                "the stroke did not upload changed geometry. Use a piece with an unmasked visible surface".into()
            );
        }
        v.frame(&camera, &copies)
    })?;
    Ok(())
}

fn run_capacity(viewport: &mut Viewport<'_>, scene: &mut Scene, mut camera: Camera) -> Result<()> {
    let item = draw_item(SOURCE, true);
    camera.yaw += 0.65;
    viewport.measure("Orbit and draw the same piece", |v| v.frame(&camera, &[item]))?;
    let piece = scene.active_mut();
    let piece_id = piece.id;
    let mesh = &mut piece.mesh;
    let sample = front_sample(mesh).ok_or("no visible surface hit for the Draw stroke")?;
    let radius = mesh.bounds().extent().length() * 0.0075;
    let settings = BrushSettings { kind: BrushKind::Draw, radius, strength: 0.4, ..Default::default() };
    let mut history = History::default();
    viewport.measure("Draw on the same piece", |v| {
        let mut stroke = Stroke::new(settings, Symmetry::default(), false);
        history.begin("Capacity test stroke", piece_id, mesh);
        {
            let mut touch = |mesh: &Mesh, chunk| history.touch(mesh, chunk);
            stroke.add_sample(mesh, sample, &mut touch);
            stroke.finish(mesh, &mut touch);
        }
        history.commit();
        if v.sync(SOURCE, mesh) == 0 {
            return Err("the stroke did not upload changed geometry".into());
        }
        v.frame(&camera, &[item])
    })?;
    viewport.measure("Undo and draw the same piece", |v| {
        history.undo(scene).ok_or("the stroke left no Undo step")?;
        v.sync(SOURCE, &mut scene.active_mut().mesh);
        v.frame(&camera, &[item])
    })?;
    println!("Single-piece capacity test passed");
    Ok(())
}

fn front_sample(mesh: &Mesh) -> Option<StrokeSample> {
    let bounds = mesh.bounds();
    let center = bounds.center();
    let size = bounds.extent();
    let distance = size.length();
    if !distance.is_finite() || distance <= 0.0 {
        return None;
    }
    let editable = |triangle: [u32; 3]| triangle.iter().any(|&vertex| mesh.mask[vertex as usize] < 1.0);
    for offset in [Vec3::ZERO, Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y] {
        let origin = center + offset * size * 0.25 + Vec3::Z * distance;
        if let Some(hit) = mesh.raycast(origin, -Vec3::Z)
            && editable(mesh.triangles[hit.triangle as usize])
        {
            return Some(StrokeSample { position: hit.point, normal: hit.normal, pressure: 0.8 });
        }
    }
    // Thin or off-centre pieces may miss all frontal rays.
    mesh.triangles.iter().copied().zip(mesh.hidden()).find_map(|(triangle, &hidden)| {
        if hidden || !editable(triangle) {
            return None;
        }
        let [a, b, c] = triangle.map(|vertex| mesh.positions[vertex as usize]);
        let normal = (b - a).cross(c - a).try_normalize()?;
        Some(StrokeSample { position: (a + b + c) / 3.0, normal, pressure: 0.8 })
    })
}

fn draw_item(id: u64, active: bool) -> DrawItem {
    DrawItem {
        id,
        active,
        preview: false,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    }
}

struct Viewport<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: ViewportRenderer,
    target: RenderTarget<'a>,
    settings: ViewSettings,
}

impl Viewport<'_> {
    fn measure<T>(&mut self, label: &str, run: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        println!("Stage: {label}");
        io::stdout().flush()?;
        let gpu_errors = [wgpu::ErrorFilter::OutOfMemory, wgpu::ErrorFilter::Validation, wgpu::ErrorFilter::Internal]
            .map(|filter| self.device.push_error_scope(filter));
        let reset_peak = cfg!(target_os = "linux") && std::fs::write("/proc/self/clear_refs", "5").is_ok();
        let start = Instant::now();
        let result = run(self);
        let elapsed = start.elapsed();
        let mut gpu_error = None;
        for scope in gpu_errors.into_iter().rev() {
            gpu_error = pollster::block_on(scope.pop()).or(gpu_error);
        }
        self.report(elapsed, reset_peak);
        if let Some(error) = gpu_error {
            return Err(format!("{label}: {error}").into());
        }
        result.map_err(|error| format!("{label}: {error}").into())
    }

    fn sync(&mut self, id: u64, mesh: &mut Mesh) -> usize {
        self.renderer.sync(self.device, self.queue, id, mesh, self.settings.hard_edge_angle, false)
    }

    fn frame(&mut self, camera: &Camera, items: &[DrawItem]) -> Result<()> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.renderer.render(self.device, self.queue, &mut encoder, &self.target, camera, &self.settings, items);
        let submission = self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
        Ok(())
    }

    fn report(&self, elapsed: Duration, reset_peak: bool) {
        let ram = oxy_render::diagnostics::process_memory();
        let buffers = self.renderer.mesh_buffer_profile();
        println!("  {:.3} ms", elapsed.as_secs_f64() * 1000.0);
        if let Some(ram) = ram {
            println!(
                "  Process RAM (MiB): resident {:.2} | peak {} {} | private commit {}",
                mib(ram.resident),
                if reset_peak { "stage" } else { "process" },
                memory_field(ram.peak),
                memory_field(ram.private_commit)
            );
        } else {
            println!("  Process RAM: unavailable");
        }
        println!(
            "  Viewport mesh buffers: {} pieces, {:.2} MiB unique, {:.2} MiB largest buffer",
            buffers.meshes,
            mib(buffers.bytes),
            mib(buffers.largest),
        );
        if let Some(allocator) = self.device.generate_allocator_report() {
            println!(
                "  GPU allocator (MiB): {:.2} allocated | {:.2} reserved",
                mib(allocator.total_allocated_bytes),
                mib(allocator.total_reserved_bytes)
            );
        } else {
            println!("  GPU allocator: unavailable on this adapter");
        }
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn memory_field(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "unavailable".into(), |value| format!("{:.2}", mib(value)))
}
