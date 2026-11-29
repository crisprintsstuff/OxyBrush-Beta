//! Runs CPU previews and full-size renders for Presentation cameras.

use crate::editor::Editor;
use glam::Vec3;
use oxy_doc::{Scene, cameras::Shot};
use oxy_render::path_trace::{self, TraceCamera, TraceScene, Vertex};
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
}

#[derive(Clone, PartialEq)]
struct PieceVersion {
    id: u64,
    topology: u64,
    edits: u64,
    faces: u64,
}

impl PieceVersion {
    fn visible(scene: &Scene) -> impl Iterator<Item = Self> {
        scene.pieces.iter().filter(|piece| piece.visible).map(|piece| Self {
            id: piece.id,
            topology: piece.mesh.topology_version(),
            edits: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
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
    pub(crate) save_requested: Option<RenderOutput>,
}

impl Default for Preview {
    fn default() -> Self {
        Self { run: None, final_run: None, final_samples: 64, save_requested: None }
    }
}

struct Run {
    key: ShotKey,
    pieces: Vec<PieceVersion>,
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
    worker: Worker<FinalUpdate>,
    rows: u32,
    image: Option<Image>,
}

enum FinalUpdate {
    Rows(u32),
    Complete(Image),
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
        geometry: Geometry,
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
                let Some(scene) = TraceScene::build(geometry.vertices, geometry.triangles, &worker_cancel) else {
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
}

#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub(crate) size: [u32; 2],
    pub(crate) rgb: Arc<Vec<u8>>,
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
    }
}

struct Geometry {
    vertices: Vec<Vertex>,
    triangles: Vec<[u32; 3]>,
}

fn snapshot(scene: &Scene, paint: bool) -> Result<Geometry, String> {
    let visible = scene.pieces.iter().filter(|piece| piece.visible);
    let (vertices, triangles) = visible.clone().fold((0usize, 0usize), |(vertices, triangles), piece| {
        (vertices.saturating_add(piece.mesh.positions.len()), triangles.saturating_add(piece.mesh.triangles.len()))
    });
    if vertices > path_trace::MAX_VERTICES || triangles > path_trace::MAX_TRIANGLES {
        return Err("CPU rendering supports up to 1 million input vertices and triangles. Lower the subdivision level or hide pieces.".into());
    }
    let mut geometry = Geometry { vertices: Vec::with_capacity(vertices), triangles: Vec::with_capacity(triangles) };
    for piece in visible {
        let mesh = &piece.mesh;
        let first = geometry.vertices.len() as u32;
        for (i, &position) in mesh.positions.iter().enumerate() {
            geometry.vertices.push(Vertex {
                position,
                normal: mesh.normals[i],
                paint: if paint { mesh.color[i] } else { Vec3::ONE },
            });
        }
        geometry.triangles.extend(
            mesh.triangles
                .iter()
                .zip(mesh.hidden())
                .filter(|(_, hidden)| !**hidden)
                .map(|(face, _)| face.map(|i| i + first)),
        );
    }
    if geometry.triangles.is_empty() {
        return Err("Show a piece with visible faces before rendering".into());
    }
    Ok(geometry)
}

impl Run {
    fn start(key: ShotKey, scene: &Scene, ctx: &egui::Context) -> Result<Self, String> {
        let geometry = snapshot(scene, key.paint)?;
        let pieces = PieceVersion::visible(scene).collect();
        let size = key.size;
        let camera = key.camera;
        let worker = Worker::start(geometry, ctx, move |scene, cancel, publish| {
            let mut film = vec![Vec3::ZERO; size[0] as usize * size[1] as usize];
            for samples in 1..=SAMPLES {
                path_trace::sample(&scene, camera, size, samples - 1, &mut film, cancel);
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if samples.is_power_of_two() {
                    publish(Film { sums: film.clone(), samples });
                }
            }
        })?;
        Ok(Self { key, pieces, worker, film: None, exposure: 0.0, image: None, texture: None })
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
            self.image = Some(Image { size: self.key.size, rgb: Arc::new(rgb) });
        }
        Ok(())
    }
}

impl FinalRun {
    fn start(ed: &Editor, shot: &Shot, ctx: &egui::Context) -> Result<Self, String> {
        let size = shot.output;
        if !path_trace::image_size_supported(size) {
            return Err(
                "Render image supports up to 16 megapixels (4096 × 4096). Reduce the camera output size.".into()
            );
        }
        let key = shot_key(ed, shot);
        let exposure = shot.exposure;
        let samples = ed.shot_preview.final_samples;
        let geometry = snapshot(&ed.scene, key.paint)?;
        let worker = Worker::start(geometry, ctx, move |scene, cancel, publish| {
            let mut last_update = std::time::Instant::now();
            let rgb = path_trace::render_image(&scene, key.camera, size, samples, exposure, cancel, |rows| {
                if last_update.elapsed() >= std::time::Duration::from_millis(100) {
                    publish(FinalUpdate::Rows(rows));
                    last_update = std::time::Instant::now();
                }
            });
            if let Some(rgb) = rgb {
                publish(FinalUpdate::Complete(Image { size, rgb: Arc::new(rgb) }));
            }
        })?;
        Ok(Self { document: key.document, camera_name: shot.name.clone(), size, samples, worker, rows: 0, image: None })
    }

    fn refresh(&mut self) -> Result<(), String> {
        if let Some(update) = self.worker.take_update() {
            match update? {
                FinalUpdate::Rows(rows) => self.rows = rows,
                FinalUpdate::Complete(image) => self.image = Some(image),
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
    if run.key != shot_key(ed, shot) || PieceVersion::visible(&ed.scene).ne(run.pieces.iter().cloned()) {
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
    ui.horizontal_wrapped(|ui| {
        if let Some(run) = &ed.shot_preview.run {
            let samples = run.film.as_ref().map_or(0, |film| film.samples);
            let stop = if samples == SAMPLES { "Clear preview" } else { "Cancel preview" };
            if ui.button(stop).clicked() {
                ed.shot_preview.clear();
            } else {
                let [width, height] = run.key.size;
                let status = if samples == 0 {
                    "Building render preview…".into()
                } else if samples == SAMPLES {
                    format!("{width} × {height} · {samples} samples")
                } else {
                    format!("{samples} / {SAMPLES} samples")
                };
                ui.label(status);
            }
        } else if ui
            .add_enabled(ed.can_view_shot() && !ed.shot_preview.rendering_image(), egui::Button::new("Render preview"))
            .clicked()
        {
            ed.set_shot_view(true);
            if let Some(shot) = ed.viewing_shot() {
                match Run::start(shot_key(ed, shot), &ed.scene, ui.ctx()) {
                    Ok(run) => ed.shot_preview.run = Some(run),
                    Err(error) => ed.status = error,
                }
            }
        }
        if ui.add_enabled(ed.shot_preview.image().is_some(), egui::Button::new("Save preview PNG…")).clicked() {
            ed.shot_preview.save_requested = Some(RenderOutput::Preview);
        }
    });
    ui.small("CPU rendering uses neutral studio lighting and opaque diffuse surfaces.");
    let unsupported = ed.scene.pieces.iter().any(|piece| {
        piece.visible
            && (piece.fur.is_some()
                || !piece.instancers.is_empty()
                || piece.material.as_deref().and_then(oxy_render::GlassMaterial::from_key).is_some())
    });
    if unsupported {
        ui.small("Glass renders opaque. Fur and surface instances are omitted.");
    }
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
        ui.horizontal_wrapped(|ui| {
            if complete && ui.button("Save image PNG…").clicked() {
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
        let painted = snapshot(&ed.scene, true).unwrap();
        assert_eq!(painted.triangles, expected);
        assert!(painted.vertices.iter().all(|vertex| vertex.paint == Vec3::X));
        let neutral = snapshot(&ed.scene, false).unwrap();
        assert!(neutral.vertices.iter().all(|vertex| vertex.paint == Vec3::ONE));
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
        let run = FinalRun::start(&ed, &shot, &ctx).unwrap();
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
        assert!(image.rgb.iter().any(|&value| value > 32));
        let png = crate::snapshot::encode_image(36, 624, &image.rgb, crate::snapshot::Format::Png).unwrap();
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
        ed.shot_preview.run = Some(Run::start(key, &ed.scene, &ctx).unwrap());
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
        assert_eq!(before.rgb.len(), 16 * 32 * 3);
        shot.exposure = 2.0;
        ed.change_shot(shot.clone(), false);
        tick(&ctx, &mut ed);
        let after = ed.shot_preview.image().unwrap();
        assert!(after.rgb.iter().zip(before.rgb.iter()).all(|(after, before)| after >= before));
        assert_ne!(after.rgb, before.rgb);
        assert!(!cancel.load(Ordering::Relaxed));
        shot.roll = 0.5;
        ed.change_shot(shot, false);
        tick(&ctx, &mut ed);
        assert!(ed.shot_preview.run.is_none() && cancel.load(Ordering::Relaxed));

        let key = shot_key(&ed, ed.viewing_shot().unwrap());
        ed.shot_preview.run = Some(Run::start(key, &ed.scene, &ctx).unwrap());
        let cancel = Arc::clone(&ed.shot_preview.run.as_ref().unwrap().worker.cancel);
        ed.new_tab("Empty");
        tick(&ctx, &mut ed);
        assert!(ed.shot_preview.run.is_none() && cancel.load(Ordering::Relaxed));
    }
}
