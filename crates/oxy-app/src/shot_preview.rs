//! Runs a bounded CPU preview for the active Presentation camera.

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

#[derive(Default)]
pub(crate) struct Preview {
    run: Option<Run>,
    pub(crate) save_requested: bool,
}

struct Run {
    key: ShotKey,
    pieces: Vec<PieceVersion>,
    cancel: Arc<AtomicBool>,
    updates: Arc<Mutex<Option<Result<Film, String>>>>,
    film: Option<Film>,
    exposure: f32,
    image: Option<Image>,
    texture: Option<egui::TextureHandle>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Film {
    sums: Vec<Vec3>,
    samples: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub(crate) size: [u32; 2],
    pub(crate) rgb: Arc<[u8]>,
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
        return Err("Render preview supports up to 1 million input vertices and triangles. Lower the subdivision level or hide pieces.".into());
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
        let cancel = Arc::new(AtomicBool::new(false));
        let updates = Arc::new(Mutex::new(None));
        let worker_updates = Arc::clone(&updates);
        let worker_cancel = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("shot-preview".into())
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
                        publish(Err(format!("Could not start render preview: {error}")));
                        return;
                    }
                };
                let mut film = vec![Vec3::ZERO; size[0] as usize * size[1] as usize];
                for samples in 1..=SAMPLES {
                    pool.install(|| path_trace::sample(&scene, camera, size, samples - 1, &mut film, &worker_cancel));
                    if worker_cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if samples.is_power_of_two() {
                        publish(Ok(Film { sums: film.clone(), samples }));
                    }
                }
            })
            .map_err(|error| format!("Could not start render preview: {error}"))?;
        Ok(Self { key, pieces, cancel, updates, film: None, exposure: 0.0, image: None, texture: None })
    }

    fn refresh(&mut self, ctx: &egui::Context, exposure: f32) -> Result<(), String> {
        let update = self.updates.lock().unwrap().take();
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
            self.image = Some(Image { size: self.key.size, rgb: rgb.into() });
        }
        Ok(())
    }
}

impl Preview {
    pub(crate) fn clear(&mut self) {
        self.run = None;
        self.save_requested = false;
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

    pub(crate) fn image(&self) -> Option<Image> {
        let run = self.run.as_ref()?;
        (run.film.as_ref()?.samples == SAMPLES).then(|| run.image.clone()).flatten()
    }
}

pub(crate) fn tick(ctx: &egui::Context, ed: &mut Editor) {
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
        } else if ui.add_enabled(ed.can_view_shot(), egui::Button::new("Render preview")).clicked() {
            ed.set_shot_view(true);
            if let Some(shot) = ed.viewing_shot() {
                match Run::start(shot_key(ed, shot), &ed.scene, ui.ctx()) {
                    Ok(run) => ed.shot_preview.run = Some(run),
                    Err(error) => ed.status = error,
                }
            }
        }
        if ui.add_enabled(ed.shot_preview.image().is_some(), egui::Button::new("Save PNG…")).clicked() {
            ed.shot_preview.save_requested = true;
        }
    });
    ui.small("CPU preview with neutral studio lighting and opaque diffuse surfaces.");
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
        let cancel = Arc::clone(&ed.shot_preview.run.as_ref().unwrap().cancel);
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
        let cancel = Arc::clone(&ed.shot_preview.run.as_ref().unwrap().cancel);
        ed.new_tab("Empty");
        tick(&ctx, &mut ed);
        assert!(ed.shot_preview.run.is_none() && cancel.load(Ordering::Relaxed));
    }
}
