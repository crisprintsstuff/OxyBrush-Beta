//! Runs CPU previews and full-size renders for Presentation cameras.

use crate::editor::Editor;
use glam::{Mat4, Vec3};
use oxy_doc::{Scene, cameras::Shot};
use oxy_mesh::render_material::{MAX_RENDER_TEXTURE_SIDE, RenderMaterial, RenderTexture, RenderTextures};
use oxy_render::lighting::Lighting;
use oxy_render::path_trace::{self, GpuPreview, Material, TraceCamera, TraceLighting, TraceScene, Triangle, Vertex};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const PREVIEW_SIDE: u32 = 512;
const SAMPLES: u32 = 32;
const FINAL_SAMPLE_LIMIT: u32 = 256;

#[derive(PartialEq)]
struct ShotKey {
    document: u64,
    shot: u32,
    camera: TraceCamera,
    size: [u32; 2],
    paint: bool,
    lighting: Lighting,
}

#[derive(Clone, PartialEq)]
struct PieceVersion {
    id: u64,
    topology: u64,
    edits: u64,
    faces: u64,
    uv: u64,
    use_vertex_paint: bool,
    surface: Material,
}

impl PieceVersion {
    fn inputs(scene: &Scene) -> impl Iterator<Item = Self> {
        let visible = scene.pieces.iter().filter(|piece| piece.visible);
        visible
            .clone()
            .chain(visible.flat_map(|host| host.instancers.iter().filter_map(|ins| scene.get(ins.source))))
            .map(|piece| Self {
                id: piece.id,
                topology: piece.mesh.topology_version(),
                edits: piece.mesh.edit_version(),
                faces: piece.mesh.face_version(),
                uv: piece.mesh.uv_version(),
                use_vertex_paint: uses_vertex_paint(piece, true),
                surface: piece_material(piece),
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderOutput {
    Preview,
    Image,
}

pub(crate) struct Preview {
    run: Option<Run>,
    final_run: Option<FinalRun>,
    final_samples: u32,
    final_format: ImageFormat,
    pub(crate) gpu: Option<GpuPreview>,
    use_gpu: bool,
    pub(crate) save_requested: Option<RenderOutput>,
    pub(crate) export_viewport_requested: bool,
    pub(crate) texture_requested: Option<TextureRequest>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            run: None,
            final_run: None,
            final_samples: 64,
            final_format: ImageFormat::Png,
            gpu: None,
            use_gpu: false,
            save_requested: None,
            export_viewport_requested: false,
            texture_requested: None,
        }
    }
}

struct Run {
    key: ShotKey,
    pieces: Vec<PieceVersion>,
    instances: Vec<(u64, oxy_doc::Instancer)>,
    worker: Worker<Film>,
    film: Option<Film>,
    exposure: f32,
    image: Option<Image>,
    texture: Option<egui::TextureHandle>,
}

struct FinalRun {
    document: u64,
    camera_name: String,
    size: [u32; 2],
    samples: u32,
    format: ImageFormat,
    worker: Worker<FinalUpdate>,
    rows: u32,
    image: Option<Image>,
}

enum FinalUpdate {
    Rows(u32),
    Complete(Image),
    Failed(String),
}

struct Worker<T> {
    cancel: Arc<AtomicBool>,
    updates: Arc<Mutex<Option<Result<T, String>>>>,
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Worker<T> {
    fn start(
        mut geometry: Geometry,
        ctx: &egui::Context,
        render: impl FnOnce(TraceScene, &AtomicBool, &dyn Fn(T)) + Send + 'static,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let updates = Arc::new(Mutex::new(None));
        let worker_updates = Arc::clone(&updates);
        let worker_cancel = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("shot-render".into())
            .spawn(move || {
                let publish = |update| {
                    *worker_updates.lock().unwrap() = Some(update);
                    ctx.request_repaint();
                };
                if !geometry.expand_instances(&worker_cancel) {
                    return;
                }
                let Some(scene) = TraceScene::build(
                    geometry.vertices,
                    geometry.triangles,
                    geometry.materials,
                    geometry.lighting,
                    &worker_cancel,
                ) else {
                    return;
                };
                let threads = std::thread::available_parallelism().map_or(1, |count| count.get().div_ceil(2)).min(4);
                let pool = match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
                    Ok(pool) => pool,
                    Err(error) => {
                        publish(Err(format!("Could not start CPU render: {error}")));
                        return;
                    }
                };
                pool.install(|| render(scene, &worker_cancel, &|update| publish(Ok(update))));
            })
            .map_err(|error| format!("Could not start CPU render: {error}"))?;
        Ok(Self { cancel, updates })
    }

    fn take_update(&self) -> Option<Result<T, String>> {
        self.updates.lock().unwrap().take()
    }
}

struct Film {
    sums: Vec<Vec3>,
    samples: u32,
    device: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageFormat {
    Png,
    Hdr,
}

#[derive(Clone, Debug)]
enum Pixels {
    Rgb(Arc<Vec<u8>>),
    Hdr(Arc<Vec<u8>>),
}

#[derive(Clone, Debug)]
pub(crate) struct Image {
    size: [u32; 2],
    pixels: Pixels,
}

impl Image {
    pub(crate) fn label(&self) -> &'static str {
        match self.pixels {
            Pixels::Rgb(_) => "PNG",
            Pixels::Hdr(_) => "HDR",
        }
    }

    pub(crate) fn extension(&self) -> &'static str {
        match self.pixels {
            Pixels::Rgb(_) => "png",
            Pixels::Hdr(_) => "hdr",
        }
    }

    pub(crate) fn save(&self, path: std::path::PathBuf) -> Result<std::path::PathBuf, String> {
        let path = crate::snapshot::export_path(path, &[self.extension()], self.label())?;
        let [width, height] = self.size;
        let encoded_png;
        let bytes = match &self.pixels {
            Pixels::Rgb(rgb) => {
                encoded_png = crate::snapshot::encode_image(width, height, rgb, crate::snapshot::Format::Png)?;
                &encoded_png
            }
            Pixels::Hdr(hdr) => hdr,
        };
        oxy_io::write_atomic(&path, bytes).map_err(|error| error.to_string())?;
        Ok(path)
    }

    #[cfg(test)]
    fn rgb(&self) -> &[u8] {
        match &self.pixels {
            Pixels::Rgb(rgb) => rgb,
            Pixels::Hdr(_) => panic!("expected an RGB image"),
        }
    }
}

fn encode_hdr([width, height]: [u32; 2], radiance: &[[f32; 3]]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::hdr::HdrEncoder::new(&mut bytes)
        .write_image(bytemuck::cast_slice(radiance), width, height, image::ExtendedColorType::Rgb32F)
        .map_err(|error| format!("Could not encode the HDR render: {error}"))?;
    Ok(bytes)
}

fn preview_size([width, height]: [u32; 2]) -> [u32; 2] {
    let longest = width.max(height);
    if longest <= PREVIEW_SIDE {
        return [width, height];
    }
    [width, height].map(|side| ((side * PREVIEW_SIDE + longest / 2) / longest).max(1))
}

fn shot_key(ed: &Editor, shot: &Shot) -> ShotKey {
    let aperture = if shot.depth_of_field && !shot.orthographic {
        shot.focal_mm / (2.0 * shot.f_number * shot.scene_unit_mm)
    } else {
        0.0
    };
    ShotKey {
        document: ed.documents[ed.active_document].id,
        shot: shot.id,
        camera: TraceCamera {
            camera: crate::shot_camera::raster_camera(shot),
            aspect: shot.aspect(),
            aperture,
            // A pinhole camera is unaffected by focus edits.
            focus_depth: if aperture > 0.0 { shot.focus_depth } else { 1.0 },
        },
        size: preview_size(shot.output),
        paint: ed.view.show_vertex_color,
        lighting: if shot.use_viewport_lights {
            Lighting { enabled: true, ..ed.view.lighting }
        } else {
            Lighting::default()
        },
    }
}

struct Geometry {
    vertices: Vec<Vertex>,
    triangles: Vec<Triangle>,
    materials: Vec<Material>,
    lighting: TraceLighting,
    instances: Vec<Instances>,
}

struct Instances {
    vertices: Vec<Vertex>,
    triangles: Vec<Triangle>,
    transforms: Arc<Vec<Mat4>>,
}

fn piece_material(piece: &oxy_doc::Piece) -> Material {
    let mut surface = piece.render_material;
    if piece.mesh.has_uvs()
        && piece.render_textures.base_color_layers.as_ref().is_some_and(|stack| stack.has_material_channels())
    {
        // Painted maps carry absolute values. The renderer multiplies map texels by these factors.
        surface.roughness = 1.0;
        surface.metallic = 1.0;
    }
    let glass = if surface.use_viewport_glass {
        piece.material.as_deref().and_then(oxy_render::GlassMaterial::from_key)
    } else {
        None
    };
    let textures = RenderTextures {
        base_color: piece.render_textures.base_color.clone(),
        metallic_roughness: piece.render_textures.metallic_roughness.clone(),
        base_color_layers: None,
    };
    Material { surface, glass, textures }
}

fn instancers(scene: &Scene) -> impl Iterator<Item = (u64, &oxy_doc::Instancer)> {
    scene.pieces.iter().filter(|p| p.visible).flat_map(|p| p.instancers.iter().map(move |ins| (p.id, ins)))
}

fn snapshot_scene(ed: &mut Editor, key: &ShotKey) -> Result<Geometry, String> {
    let copies = ed.instance_draws();
    if ed.instance_scatter_pending() {
        return Err("Wait for the surface instances to finish scattering before rendering.".into());
    }
    let scene = &ed.scene;
    let lighting = TraceLighting::from_viewport(&key.lighting, scene.bounds(), &key.camera.camera);
    snapshot(scene, key.paint, lighting, copies)
}

fn snapshot(
    scene: &Scene,
    paint: bool,
    lighting: TraceLighting,
    copies: Vec<crate::instances::InstanceDraw>,
) -> Result<Geometry, String> {
    let visible = scene.pieces.iter().filter(|piece| piece.visible);
    let mut count = [0usize; 2];
    let mut count_piece = |piece: &oxy_doc::Piece, copies: usize| {
        let mesh = &piece.mesh;
        let sizes = [mesh.positions.len(), mesh.triangles.len()];
        for (total, size) in count.iter_mut().zip(sizes) {
            *total = total.saturating_add(size.saturating_mul(copies));
        }
    };
    for piece in visible.clone() {
        count_piece(piece, 1);
    }
    for draw in &copies {
        if let Some(piece) = scene.get(draw.source) {
            count_piece(piece, draw.transforms.len());
        }
    }
    if count[0] > path_trace::MAX_VERTICES || count[1] > path_trace::MAX_TRIANGLES {
        return Err("Rendering supports up to 1 million input vertices and triangles, including surface instances. Lower the subdivision level or hide pieces.".into());
    }
    let mut geometry = Geometry {
        vertices: Vec::new(),
        triangles: Vec::new(),
        materials: Vec::new(),
        lighting,
        instances: Vec::new(),
    };
    for piece in visible {
        let first = geometry.vertices.len() as u32;
        let material = geometry.materials.len() as u32;
        geometry.materials.push(piece_material(piece));
        geometry.vertices.extend(vertices(&piece.mesh, uses_vertex_paint(piece, paint)));
        geometry.triangles.extend(triangles(&piece.mesh, material, first, !piece.render_textures.is_empty()));
    }
    for draw in copies.into_iter().filter(|draw| !draw.transforms.is_empty()) {
        let Some(piece) = scene.get(draw.source) else { continue };
        let material = geometry.materials.len() as u32;
        geometry.materials.push(piece_material(piece));
        geometry.instances.push(Instances {
            vertices: vertices(&piece.mesh, uses_vertex_paint(piece, paint)).collect(),
            triangles: triangles(&piece.mesh, material, 0, !piece.render_textures.is_empty()).collect(),
            transforms: draw.transforms,
        });
    }
    if geometry.triangles.is_empty() && geometry.instances.iter().all(|copies| copies.triangles.is_empty()) {
        return Err("Show a piece with visible faces before rendering".into());
    }
    Ok(geometry)
}

fn uses_vertex_paint(piece: &oxy_doc::Piece, paint: bool) -> bool {
    paint
        && !(piece.mesh.has_uvs()
            && piece.render_textures.base_color.is_some()
            && piece.render_textures.base_color_layers.as_ref().is_some_and(|s| s.has_vertex_color_bake()))
}

fn vertices(mesh: &oxy_mesh::Mesh, paint: bool) -> impl Iterator<Item = Vertex> + '_ {
    mesh.positions.iter().enumerate().map(move |(i, &position)| Vertex {
        position,
        normal: mesh.normals[i],
        paint: if paint { mesh.color[i] } else { Vec3::ONE },
    })
}

fn triangles(mesh: &oxy_mesh::Mesh, material: u32, first: u32, textured: bool) -> impl Iterator<Item = Triangle> + '_ {
    mesh.triangles.iter().zip(mesh.hidden()).enumerate().filter(|(_, (_, hidden))| !**hidden).map(
        move |(i, (face, _))| Triangle {
            vertices: face.map(|i| i + first),
            material,
            uv: if textured { mesh.uvs().get(i).copied() } else { None },
        },
    )
}

impl Geometry {
    fn expand_instances(&mut self, canceled: &AtomicBool) -> bool {
        for Instances { vertices, triangles, transforms } in std::mem::take(&mut self.instances) {
            for &transform in transforms.iter() {
                if canceled.load(Ordering::Relaxed) {
                    return false;
                }
                let first = self.vertices.len() as u32;
                let normal_transform = transform.inverse().transpose();
                self.vertices.extend(vertices.iter().map(|vertex| Vertex {
                    position: transform.transform_point3(vertex.position),
                    normal: normal_transform.transform_vector3(vertex.normal).normalize_or_zero(),
                    ..*vertex
                }));
                self.triangles.extend(
                    triangles
                        .iter()
                        .map(|triangle| Triangle { vertices: triangle.vertices.map(|i| i + first), ..*triangle }),
                );
            }
        }
        true
    }
}

impl Run {
    fn start(key: ShotKey, ed: &mut Editor, ctx: &egui::Context) -> Result<Self, String> {
        let geometry = snapshot_scene(ed, &key)?;
        let pieces = PieceVersion::inputs(&ed.scene).collect();
        let instances = instancers(&ed.scene).map(|(host, instance)| (host, instance.clone())).collect();
        let size = key.size;
        let camera = key.camera;
        let gpu = ed.shot_preview.gpu.clone().filter(|_| ed.shot_preview.use_gpu);
        let worker = Worker::start(geometry, ctx, move |scene, cancel, publish| {
            let device = if let Some(gpu) = gpu {
                match gpu.render(&scene, camera, size, SAMPLES, cancel, |sums, samples| {
                    publish(Film { sums, samples, device: "GPU" });
                }) {
                    Ok(()) => return,
                    Err(error) => log::warn!("GPU Presentation preview fell back to CPU: {error}"),
                }
                "CPU fallback"
            } else {
                "CPU"
            };
            let mut film = vec![Vec3::ZERO; size[0] as usize * size[1] as usize];
            for samples in 1..=SAMPLES {
                path_trace::sample(&scene, camera, size, samples - 1, &mut film, cancel);
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if samples.is_power_of_two() {
                    publish(Film { sums: film.clone(), samples, device });
                }
            }
        })?;
        Ok(Self { key, pieces, instances, worker, film: None, exposure: 0.0, image: None, texture: None })
    }

    fn refresh(&mut self, ctx: &egui::Context, exposure: f32) -> Result<(), String> {
        let update = self.worker.take_update();
        let refreshed = if let Some(update) = update {
            self.film = Some(update?);
            true
        } else {
            false
        };
        if let Some(film) = &self.film
            && (refreshed || exposure != self.exposure)
        {
            let [w, h] = self.key.size;
            let rgb = path_trace::resolve(&film.sums, film.samples, exposure);
            let color = egui::ColorImage::from_rgb([w as usize, h as usize], &rgb);
            if let Some(texture) = &mut self.texture {
                texture.set(color, egui::TextureOptions::LINEAR);
            } else {
                self.texture = Some(ctx.load_texture("Camera render preview", color, egui::TextureOptions::LINEAR));
            }
            self.exposure = exposure;
            self.image = Some(Image { size: self.key.size, pixels: Pixels::Rgb(Arc::new(rgb)) });
        }
        Ok(())
    }
}

impl FinalRun {
    fn start(ed: &mut Editor, shot: &Shot, ctx: &egui::Context) -> Result<Self, String> {
        let size = shot.output;
        if !path_trace::image_size_supported(size) {
            return Err(
                "Render image supports up to 16 megapixels (4096 × 4096). Reduce the camera output size.".into()
            );
        }
        let key = shot_key(ed, shot);
        let exposure = shot.exposure;
        let samples = ed.shot_preview.final_samples;
        let geometry = snapshot_scene(ed, &key)?;
        let format = ed.shot_preview.final_format;
        let worker = Worker::start(geometry, ctx, move |scene, cancel, publish| {
            let mut last_update = std::time::Instant::now();
            let progress = |rows| {
                if last_update.elapsed() >= std::time::Duration::from_millis(100) {
                    publish(FinalUpdate::Rows(rows));
                    last_update = std::time::Instant::now();
                }
            };
            let pixels = match format {
                ImageFormat::Png => {
                    path_trace::render_image(&scene, key.camera, size, samples, exposure, cancel, progress)
                        .map(|rgb| Ok(Pixels::Rgb(Arc::new(rgb))))
                }
                ImageFormat::Hdr => {
                    let frame = path_trace::RenderFrame { camera: key.camera, size, samples, exposure };
                    path_trace::render_pixels(&scene, frame, cancel, progress, |linear| {
                        linear.max(Vec3::ZERO).to_array()
                    })
                    .map(|rgb| encode_hdr(size, &rgb).map(|bytes| Pixels::Hdr(Arc::new(bytes))))
                }
            };
            if let Some(pixels) = pixels {
                match pixels {
                    Ok(pixels) => publish(FinalUpdate::Complete(Image { size, pixels })),
                    Err(error) => publish(FinalUpdate::Failed(error)),
                }
            }
        })?;
        Ok(Self {
            document: key.document,
            camera_name: shot.name.clone(),
            size,
            samples,
            format,
            worker,
            rows: 0,
            image: None,
        })
    }

    fn refresh(&mut self) -> Result<(), String> {
        if let Some(update) = self.worker.take_update() {
            match update? {
                FinalUpdate::Rows(rows) => self.rows = rows,
                FinalUpdate::Complete(image) => self.image = Some(image),
                FinalUpdate::Failed(error) => return Err(error),
            }
        }
        Ok(())
    }
}

impl Preview {
    pub(crate) fn clear(&mut self) {
        self.run = None;
        if self.save_requested == Some(RenderOutput::Preview) {
            self.save_requested = None;
        }
    }

    fn clear_final(&mut self) {
        self.final_run = None;
        if self.save_requested == Some(RenderOutput::Image) {
            self.save_requested = None;
        }
    }

    pub(crate) fn close_document(&mut self, document: u64) {
        if self.run.as_ref().is_some_and(|run| run.key.document == document) {
            self.clear();
        }
        if self.final_run.as_ref().is_some_and(|run| run.document == document) {
            self.clear_final();
        }
    }

    fn rendering_image(&self) -> bool {
        self.final_run.as_ref().is_some_and(|run| run.image.is_none())
    }

    pub(crate) fn paint(&self, painter: &egui::Painter, gate: egui::Rect) -> bool {
        let Some(texture) = self.run.as_ref().and_then(|run| run.texture.as_ref()) else { return false };
        painter.image(
            texture.id(),
            gate,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        true
    }

    fn image(&self) -> Option<Image> {
        let run = self.run.as_ref()?;
        (run.film.as_ref()?.samples == SAMPLES).then(|| run.image.clone()).flatten()
    }

    pub(crate) fn output(&self, document: u64, output: RenderOutput) -> Option<Image> {
        match output {
            RenderOutput::Preview if self.run.as_ref()?.key.document == document => self.image(),
            RenderOutput::Preview => None,
            RenderOutput::Image => self.final_run.as_ref().filter(|run| run.document == document)?.image.clone(),
        }
    }
}

pub(crate) fn tick(ctx: &egui::Context, ed: &mut Editor) {
    if let Some(run) = &mut ed.shot_preview.final_run
        && let Err(error) = run.refresh()
    {
        ed.shot_preview.clear_final();
        ed.status = error;
    }
    let Some(run) = &ed.shot_preview.run else { return };
    let Some(shot) = ed.viewing_shot() else {
        ed.shot_preview.clear();
        return;
    };
    if run.key != shot_key(ed, shot)
        || PieceVersion::inputs(&ed.scene).ne(run.pieces.iter().cloned())
        || instancers(&ed.scene).ne(run.instances.iter().map(|(host, instance)| (*host, instance)))
    {
        ed.shot_preview.clear();
        ed.status = "Camera or scene changed. Render a new preview to update the image.".into();
        return;
    }
    let exposure = shot.exposure;
    if let Err(error) = ed.shot_preview.run.as_mut().unwrap().refresh(ctx, exposure) {
        ed.shot_preview.clear();
        ed.status = error;
    }
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    if ed.shot_preview.gpu.is_some() {
        let old = ed.shot_preview.use_gpu;
        ui.horizontal_wrapped(|ui| {
            ui.label("Preview device");
            ui.selectable_value(&mut ed.shot_preview.use_gpu, false, "CPU");
            ui.selectable_value(&mut ed.shot_preview.use_gpu, true, "GPU");
        });
        if old != ed.shot_preview.use_gpu {
            ed.shot_preview.clear();
        }
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(run) = &ed.shot_preview.run {
            let (samples, device) = run.film.as_ref().map_or((0, ""), |film| (film.samples, film.device));
            let stop = if samples == SAMPLES { "Clear preview" } else { "Cancel preview" };
            if ui.button(stop).clicked() {
                ed.shot_preview.clear();
            } else {
                let [width, height] = run.key.size;
                let status = if samples == 0 {
                    "Building render preview…".into()
                } else if samples == SAMPLES {
                    format!("{device} · {width} × {height} · {samples} samples")
                } else {
                    format!("{device} · {samples} / {SAMPLES} samples")
                };
                ui.label(status);
            }
        } else if ui
            .add_enabled(ed.can_view_shot() && !ed.shot_preview.rendering_image(), egui::Button::new("Render preview"))
            .clicked()
        {
            ed.set_shot_view(true);
            if let Some(shot) = ed.viewing_shot() {
                match Run::start(shot_key(ed, shot), ed, ui.ctx()) {
                    Ok(run) => ed.shot_preview.run = Some(run),
                    Err(error) => ed.status = error,
                }
            }
        }
        if ui.add_enabled(ed.shot_preview.image().is_some(), egui::Button::new("Save preview PNG…")).clicked() {
            ed.shot_preview.save_requested = Some(RenderOutput::Preview);
        }
    });
    if ed.scene.pieces.iter().any(|piece| piece.visible && piece.fur.is_some()) {
        ui.small("Fur is omitted from Presentation renders.");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureSlot {
    BaseColor,
    MetallicRoughness,
}

impl TextureSlot {
    fn label(self) -> &'static str {
        match self {
            Self::BaseColor => "Base color map",
            Self::MetallicRoughness => "Metallic-roughness map",
        }
    }

    fn get(self, textures: &mut RenderTextures) -> &mut Option<RenderTexture> {
        match self {
            Self::BaseColor => &mut textures.base_color,
            Self::MetallicRoughness => &mut textures.metallic_roughness,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextureRequest {
    document: u64,
    piece: u64,
    slot: TextureSlot,
}

impl TextureRequest {
    pub(crate) fn label(self) -> &'static str {
        self.slot.label()
    }

    pub(crate) fn load(self, path: &std::path::Path) -> Result<RenderTexture, String> {
        use std::io::Read;
        const MAX_FILE: u64 = 64 << 20;
        let mut input = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(MAX_FILE + 1).read_to_end(&mut input))
            .map_err(|error| error.to_string())?;
        if input.len() as u64 > MAX_FILE {
            return Err("Use a texture file smaller than 64 MiB.".into());
        }
        let (width, height, rgba) = crate::matcaps::decode_bytes_limited(&input, MAX_RENDER_TEXTURE_SIDE)?;
        let rgb: Vec<_> = rgba.as_chunks::<4>().0.iter().flat_map(|pixel| [pixel[0], pixel[1], pixel[2]]).collect();
        Ok(RenderTexture { size: [width, height], rgb: rgb.into() })
    }

    pub(crate) fn apply(self, ed: &mut Editor, texture: Option<RenderTexture>) {
        let Some(doc) = ed.documents.iter_mut().find(|doc| doc.id == self.document) else { return };
        let Some(piece) = doc.scene.get_mut(self.piece) else { return };
        if texture.as_ref().is_some_and(|map| !map.valid()) {
            return;
        }
        let previous = piece.render_textures.clone();
        if self.slot == TextureSlot::MetallicRoughness
            && previous.base_color_layers.as_ref().is_some_and(|stack| stack.has_material_channels())
        {
            return;
        }
        let slot = self.slot.get(&mut piece.render_textures);
        let replaces_layers = self.slot == TextureSlot::BaseColor && previous.base_color_layers.is_some();
        if *slot == texture && !replaces_layers {
            return;
        }
        *slot = texture;
        if replaces_layers {
            if let Some(base) = previous.base_color_layers.as_ref().and_then(|stack| stack.material_base.as_ref()) {
                piece.render_textures.metallic_roughness = base.map.clone();
            }
            piece.render_textures.base_color_layers = None;
        }
        doc.history.record("Render texture", oxy_history::Step::RenderTextures { piece: self.piece, previous });
    }
}

fn texture_controls(ui: &mut egui::Ui, ed: &mut Editor, piece: u64) {
    let Some(target) = ed.scene.get(piece) else { return };
    let has_uvs = !target.mesh.uvs().is_empty();
    let mut textures = target.render_textures.clone();
    if !has_uvs && textures.is_empty() {
        return;
    }
    let paints_material = textures.base_color_layers.as_ref().is_some_and(|stack| stack.has_material_channels());
    let document = ed.documents[ed.active_document].id;
    egui::CollapsingHeader::new("UV textures").show(ui, |ui| {
        if !has_uvs {
            ui.small("This mesh needs UVs for render textures.");
        }
        for slot in [TextureSlot::BaseColor, TextureSlot::MetallicRoughness] {
            if slot == TextureSlot::MetallicRoughness && paints_material {
                ui.small("Roughness and metallic come from the Paint workspace texture layers.");
                continue;
            }
            let layered = slot == TextureSlot::BaseColor && textures.base_color_layers.is_some();
            let texture = slot.get(&mut textures);
            let request = TextureRequest { document, piece, slot };
            ui.label(slot.label());
            ui.horizontal_wrapped(|ui| {
                let button = if layered { "Replace map and layers…" } else if texture.is_some() { "Replace…" } else { "Load…" };
                if ui.add_enabled(has_uvs, egui::Button::new(button)).clicked() {
                    ed.shot_preview.texture_requested = Some(request);
                }
                if let Some(texture) = texture {
                    let [width, height] = texture.size;
                    ui.small(format!("{width} × {height}"));
                    if ui.button(if layered { "Remove map and layers" } else { "Remove" }).clicked() {
                        request.apply(ed, None);
                    }
                }
            });
        }
        ui.small("Metallic-roughness maps use green for roughness and blue for metallic. Maps multiply the material sliders.");
    });
}

impl Editor {
    pub(crate) fn set_render_material(&mut self, piece: u64, value: RenderMaterial, new_edit: bool) {
        let Some(target) = self.scene.get_mut(piece) else { return };
        if !value.valid() || target.render_material == value {
            return;
        }
        let previous = std::mem::replace(&mut target.render_material, value);
        if new_edit {
            self.history.record("Render material", oxy_history::Step::RenderMaterial { piece, previous });
        }
    }
}

pub(crate) fn material_controls(ui: &mut egui::Ui, ed: &mut Editor) {
    let Some(piece) = ed.scene.try_active() else {
        ui.label("Select a piece.");
        return;
    };
    let id = piece.id;
    let before = piece.render_material;
    let paints_material =
        piece.render_textures.base_color_layers.as_ref().is_some_and(|stack| stack.has_material_channels());
    let mut value = before;
    let glass = piece.material.as_deref().and_then(oxy_render::GlassMaterial::from_key);
    ui.strong(&piece.name);
    ui.add_enabled(
        glass.is_some() || value.use_viewport_glass,
        egui::Checkbox::new(&mut value.use_viewport_glass, "Use viewport glass"),
    )
    .on_disabled_hover_text("Choose Clear Glass or Frosted Glass for this piece to render transmission.");
    if let Some(glass) = glass.filter(|_| value.use_viewport_glass) {
        ui.small(format!("{} · CPU transmission", glass.label()));
    } else {
        ui.horizontal(|ui| {
            ui.label("Base color");
            ui.color_edit_button_srgb(&mut value.base_color);
        });
        ui.add_enabled(
            !paints_material,
            egui::Slider::new(&mut value.roughness, RenderMaterial::MIN_ROUGHNESS..=1.0).text("Roughness"),
        );
        ui.add_enabled(!paints_material, egui::Slider::new(&mut value.metallic, 0.0..=1.0).text("Metallic"));
        ui.add(egui::Slider::new(&mut value.emission, 0.0..=RenderMaterial::MAX_EMISSION).text("Emission"))
            .on_hover_text("Light emitted in the base color. Reflections and nearby surfaces can pick it up.");
    }
    if ui.add_enabled(value != RenderMaterial::default(), egui::Button::new("Reset material")).clicked() {
        value = RenderMaterial::default();
    }
    let drag_id = ui.make_persistent_id("render_material_drag");
    let gesture = ui.ctx().dragged_id();
    if value != before {
        // The first change records the pre-gesture value. Later slider
        // updates share that step as long as the same gesture owns the edit.
        let saved = ui.data(|data| data.get_temp::<(u64, egui::Id, RenderMaterial)>(drag_id));
        let new_edit = gesture.is_none_or(|gesture| saved != Some((id, gesture, before)));
        ed.set_render_material(id, value, new_edit);
        if let Some(gesture) = gesture {
            ui.data_mut(|data| data.insert_temp(drag_id, (id, gesture, value)));
        }
    }
    if gesture.is_none() {
        ui.data_mut(|data| data.remove::<(u64, egui::Id, RenderMaterial)>(drag_id));
    }
    if !value.use_viewport_glass || glass.is_none() {
        texture_controls(ui, ed, id);
    }
    ui.small("Used by Presentation renders. Vertex paint multiplies the base color when enabled.");
}

pub(crate) fn final_controls(ui: &mut egui::Ui, ed: &mut Editor) {
    let document = ed.documents[ed.active_document].id;
    if let Some(run) = &ed.shot_preview.final_run {
        ui.separator();
        if run.document != document {
            ui.small("Switch to the project that owns the current render to save or clear it.");
            return;
        }
        let [width, height] = run.size;
        ui.label(format!("{} · {width} × {height} · {} samples", run.camera_name, run.samples));
        let complete = run.image.is_some();
        if !complete {
            let progress = egui::ProgressBar::new(run.rows as f32 / height as f32);
            ui.add(if run.rows == 0 { progress.text("Preparing render…") } else { progress.show_percentage() });
        }
        let save_label = match run.format {
            ImageFormat::Png => "Save image PNG…",
            ImageFormat::Hdr => "Save image HDR…",
        };
        ui.horizontal_wrapped(|ui| {
            if complete && ui.button(save_label).clicked() {
                ed.shot_preview.save_requested = Some(RenderOutput::Image);
            }
            if ui.button(if complete { "Clear image" } else { "Cancel render" }).clicked() {
                ed.shot_preview.clear_final();
            }
        });
        return;
    }

    let Some(shot) = ed.scene.cameras.active().cloned() else { return };
    ui.separator();
    let supported = path_trace::image_size_supported(shot.output);
    ui.horizontal_wrapped(|ui| {
        ui.label("Samples per pixel");
        ui.add(egui::DragValue::new(&mut ed.shot_preview.final_samples).range(1..=FINAL_SAMPLE_LIMIT));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Image format");
        ui.selectable_value(&mut ed.shot_preview.final_format, ImageFormat::Png, "PNG");
        ui.selectable_value(&mut ed.shot_preview.final_format, ImageFormat::Hdr, "HDR")
            .on_hover_text("Radiance HDR preserves values above white, with the camera exposure applied.");
    });
    let [width, height] = shot.output;
    if ui
        .add_enabled(supported && ed.can_view_shot(), egui::Button::new("Render image"))
        .on_hover_text(format!("Render a {width} × {height} image from this camera"))
        .clicked()
    {
        match FinalRun::start(ed, &shot, ui.ctx()) {
            Ok(run) => {
                if ed.shot_preview.image().is_none() {
                    ed.shot_preview.clear();
                }
                ed.shot_preview.final_run = Some(run);
            }
            Err(error) => ed.status = error,
        }
    }
    if !supported {
        ui.small("Reduce the output to 16 megapixels or less (4096 × 4096).");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{settings::UiLayout, workspace::Workspace};

    #[test]
    fn preview_captures_visible_faces_and_respects_vertex_paint() {
        let mut ed = Editor::for_tests();
        let mesh = &mut ed.scene.active_mut().mesh;
        mesh.fill_color(Vec3::X, 1.0);
        let mut hidden = vec![false; mesh.triangles.len()];
        hidden[0] = true;
        mesh.set_hidden(hidden);
        let expected = mesh.triangles[1..].to_vec();
        let mut invisible = oxy_doc::Piece::new("Hidden", oxy_mesh::primitives::icosphere(1, 1.0));
        invisible.visible = false;
        ed.scene.pieces.push(invisible);
        let painted = snapshot(&ed.scene, true, TraceLighting::default(), Vec::new()).unwrap();
        assert_eq!(painted.triangles.iter().map(|t| t.vertices).collect::<Vec<_>>(), expected);
        assert!(painted.vertices.iter().all(|vertex| vertex.paint == Vec3::X));
        let neutral = snapshot(&ed.scene, false, TraceLighting::default(), Vec::new()).unwrap();
        assert!(neutral.vertices.iter().all(|vertex| vertex.paint == Vec3::ONE));
    }

    #[test]
    fn presentation_uses_baked_vertex_color_once() {
        use oxy_mesh::render_material::BaseColorLayers;

        let mut ed = Editor::for_tests();
        let piece = ed.scene.active_mut();
        piece.mesh.fill_color(Vec3::new(0.25, 0.5, 0.75), 1.0);
        let mut uv = vec![[glam::Vec2::ZERO, glam::Vec2::X, glam::Vec2::Y]; piece.mesh.triangle_count()];
        assert!(piece.mesh.swap_uvs(&mut uv));
        let mut layers = BaseColorLayers::new([1, 1], None);
        assert!(layers.add(None));
        layers.layers[0].from_vertex_color = true;
        piece.render_textures.base_color = Some(layers.composite());
        piece.render_textures.base_color_layers = Some(Box::new(layers));
        let geometry = snapshot(&ed.scene, true, TraceLighting::default(), Vec::new()).unwrap();
        assert!(geometry.vertices.iter().all(|v| v.paint == Vec3::ONE));
        assert!(geometry.triangles.iter().all(|t| t.uv.is_some()));

        let piece = ed.scene.active_mut();
        piece.render_textures.base_color_layers.as_mut().unwrap().layers[0].from_vertex_color = false;
        let geometry = snapshot(&ed.scene, true, TraceLighting::default(), Vec::new()).unwrap();
        assert!(geometry.vertices.iter().all(|v| v.paint == Vec3::new(0.25, 0.5, 0.75)));
    }

    #[test]
    fn radiance_export_preserves_values_above_white() {
        let data = encode_hdr([2, 1], &[[4.0, 2.0, 0.5], [0.3, 1.0, 0.2]]).unwrap();
        let decoded = image::load_from_memory_with_format(&data, image::ImageFormat::Hdr).unwrap().to_rgb32f();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert!(Vec3::from_array(decoded.get_pixel(0, 0).0).abs_diff_eq(Vec3::new(4.0, 2.0, 0.5), 0.035));
        assert!(Vec3::from_array(decoded.get_pixel(1, 0).0).abs_diff_eq(Vec3::new(0.3, 1.0, 0.2), 0.035));
    }

    #[test]
    fn instances_inherit_the_hidden_sources_render_material() {
        let mut ed = Editor::for_tests();
        let mut source = oxy_doc::Piece::new("Hidden source", oxy_mesh::primitives::icosphere(1, 0.5));
        source.visible = false;
        source.render_material.metallic = 1.0;
        let id = source.id;
        let source_faces = source.mesh.triangle_count();
        let source_surface = source.render_material;
        let source_positions = source.mesh.positions.clone();
        ed.scene.pieces.push(source);
        let transform = Mat4::from_translation(Vec3::splat(2.0));
        let copy = crate::instances::InstanceDraw {
            key: 0,
            host: ed.scene.active().id,
            source: id,
            transforms: Arc::new(vec![transform]),
            generation: 0,
        };
        let mut geometry = snapshot(&ed.scene, true, TraceLighting::default(), vec![copy]).unwrap();
        let base_faces = geometry.triangles.len();
        let base_vertices = geometry.vertices.len();
        assert!(geometry.expand_instances(&AtomicBool::new(false)));
        assert_eq!(geometry.triangles.len(), base_faces + source_faces);
        assert_eq!(geometry.vertices[base_vertices].position, transform.transform_point3(source_positions[0]));
        for face in &geometry.triangles[base_faces..] {
            assert_eq!(geometry.materials[face.material as usize].surface, source_surface);
        }
    }

    #[test]
    fn full_render_keeps_its_snapshot_and_belongs_to_the_original_document() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.workspace.selected = Workspace::Presentation;
        ed.create_shot(false);
        let mut shot = ed.viewing_shot().unwrap().clone();
        shot.output = [36, 624];
        ed.change_shot(shot.clone(), false);
        ed.shot_preview.final_samples = 2;
        let ctx = egui::Context::default();
        let run = FinalRun::start(&mut ed, &shot, &ctx).unwrap();
        let document = run.document;
        let cancel = Arc::clone(&run.worker.cancel);
        ed.shot_preview.final_run = Some(run);

        shot.output = [32, 32];
        shot.exposure = -12.0;
        ed.change_shot(shot, false);
        ed.scene.active_mut().visible = false;
        ed.new_tab("Empty");
        let other = ed.documents[ed.active_document].id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let image = loop {
            tick(&ctx, &mut ed);
            if let Some(image) = ed.shot_preview.output(document, RenderOutput::Image) {
                break image;
            }
            assert!(std::time::Instant::now() < deadline, "render did not finish");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(image.size, [36, 624]);
        assert!(image.rgb().iter().any(|&value| value > 32));
        let png = crate::snapshot::encode_image(36, 624, image.rgb(), crate::snapshot::Format::Png).unwrap();
        let reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        assert_eq!(reader.info().size(), (36, 624));
        assert!(ed.shot_preview.output(other, RenderOutput::Image).is_none());
        assert!(!cancel.load(Ordering::Relaxed));
        ed.perform_close_tab(0);
        assert!(ed.shot_preview.final_run.is_none() && cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn changing_camera_or_document_discards_the_preview_but_exposure_can_redisplay_it() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.workspace.selected = Workspace::Presentation;
        ed.create_shot(false);
        let mut shot = ed.viewing_shot().unwrap().clone();
        shot.output = [16, 32];
        ed.change_shot(shot.clone(), false);
        let ctx = egui::Context::default();
        let key = shot_key(&ed, &shot);
        ed.shot_preview.run = Some(Run::start(key, &mut ed, &ctx).unwrap());
        let cancel = Arc::clone(&ed.shot_preview.run.as_ref().unwrap().worker.cancel);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let before = loop {
            tick(&ctx, &mut ed);
            if let Some(image) = ed.shot_preview.image() {
                break image;
            }
            assert!(std::time::Instant::now() < deadline, "preview did not finish");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(before.size, [16, 32]);
        assert_eq!(before.rgb().len(), 16 * 32 * 3);
        shot.exposure = 2.0;
        ed.change_shot(shot.clone(), false);
        tick(&ctx, &mut ed);
        let after = ed.shot_preview.image().unwrap();
        assert!(after.rgb().iter().zip(before.rgb().iter()).all(|(after, before)| after >= before));
        assert_ne!(after.rgb(), before.rgb());
        assert!(!cancel.load(Ordering::Relaxed));
        shot.roll = 0.5;
        ed.change_shot(shot, false);
        tick(&ctx, &mut ed);
        assert!(ed.shot_preview.run.is_none() && cancel.load(Ordering::Relaxed));

        let key = shot_key(&ed, ed.viewing_shot().unwrap());
        ed.shot_preview.run = Some(Run::start(key, &mut ed, &ctx).unwrap());
        let cancel = Arc::clone(&ed.shot_preview.run.as_ref().unwrap().worker.cancel);
        ed.new_tab("Empty");
        tick(&ctx, &mut ed);
        assert!(ed.shot_preview.run.is_none() && cancel.load(Ordering::Relaxed));
    }
}
