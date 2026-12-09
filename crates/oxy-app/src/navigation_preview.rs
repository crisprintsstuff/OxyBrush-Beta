//! A camera preview of one dense piece, built from its current editable mesh.

use oxy_doc::Piece;
use oxy_mesh::{Mesh, MeshData, multires::ViewportPreviewTopology};
use oxy_render::Camera;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub(super) const DRAW_ID: u64 = u64::MAX - 5;
pub(super) const PAGES_PER_FRAME: std::num::NonZeroUsize = std::num::NonZeroUsize::new(8).unwrap();
const PREVIEW_TRIANGLES: usize = 350_000;
pub(super) const SETTLE: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, PartialEq, Eq)]
struct TopologyKey {
    document: u64,
    piece: u64,
    version: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Revision {
    topology: TopologyKey,
    edits: u64,
    faces: u64,
}

impl Revision {
    pub(crate) fn of(document: u64, piece: &Piece) -> Self {
        Self {
            topology: TopologyKey { document, piece: piece.id, version: piece.mesh.topology_version() },
            edits: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
        }
    }
}

struct Mapping {
    vertices: Vec<u32>,
    triangles: Arc<Vec<[u32; 3]>>,
}

impl Mapping {
    fn from_topology(topology: ViewportPreviewTopology) -> Option<Self> {
        let vertices = if let Some(sources) = topology.source_vertices {
            let mut vertices = vec![u32::MAX; topology.vertex_count];
            let mut remaining = vertices.len();
            for (mesh_id, &level_id) in sources.iter().enumerate() {
                if let Some(vertex) = vertices.get_mut(level_id as usize)
                    && *vertex == u32::MAX
                {
                    *vertex = mesh_id as u32;
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            if remaining != 0 {
                return None;
            }
            vertices
        } else {
            (0..topology.vertex_count as u32).collect()
        };
        Some(Self { vertices, triangles: topology.triangles })
    }

    // Gather only the coarse level's vertices on the UI thread. Reading the
    // current mesh here includes strokes and poses that the level stack may
    // not have absorbed yet. The worker builds normals and chunk bounds.
    fn sample(&self, mesh: &Mesh) -> MeshData {
        let mut data = MeshData {
            positions: Vec::with_capacity(self.vertices.len()),
            mask: Vec::with_capacity(self.vertices.len()),
            color: Vec::with_capacity(self.vertices.len()),
            ..Default::default()
        };
        for &id in &self.vertices {
            let id = id as usize;
            data.positions.push(mesh.positions[id]);
            data.mask.push(mesh.mask[id]);
            data.color.push(mesh.color[id]);
        }
        data
    }
}

enum Work {
    Mapped(TopologyKey, Option<Mapping>),
    Built(Revision, Box<Mesh>),
}

#[derive(Default)]
pub(super) struct Preview {
    topology: Option<TopologyKey>,
    mapping: Option<Mapping>,
    unavailable: bool,
    mesh: Option<(Revision, Box<Mesh>)>,
    worker: Option<mpsc::Receiver<Work>>,
    navigation: Navigation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Frame {
    Full,
    Preview,
    LoadPages,
}

#[derive(Default)]
struct Navigation {
    view: Option<(Camera, [f32; 4])>,
    last_move: Option<Instant>,
    showing_preview: bool,
}

impl Navigation {
    fn frame(&mut self, camera: Camera, rect: [f32; 4], ready: bool, now: Instant) -> Frame {
        let view = (camera, rect);
        if self.view.replace(view).is_some_and(|old| old != view) {
            self.last_move = Some(now);
        }
        let moving = self.last_move.is_some_and(|last| now.duration_since(last) < SETTLE);
        if !moving {
            self.last_move = None;
        }
        if !ready {
            self.showing_preview = false;
            Frame::Full
        } else if moving {
            self.showing_preview = true;
            Frame::Preview
        } else if self.showing_preview {
            Frame::LoadPages
        } else {
            Frame::Full
        }
    }
}

impl Preview {
    pub(super) fn update(&mut self, ctx: &egui::Context, document: u64, piece: Option<&Piece>, warm: bool) {
        let revision = piece.map(|piece| Revision::of(document, piece));
        let topology = revision.map(|rev| rev.topology);
        if self.topology != topology {
            self.topology = topology;
            self.mapping = None;
            self.unavailable = false;
            self.mesh = None;
            self.navigation = Navigation::default();
        }
        if let Some(worker) = &self.worker {
            match worker.try_recv() {
                Ok(work) => {
                    self.worker = None;
                    match work {
                        Work::Mapped(key, mapping) if Some(key) == topology => {
                            self.unavailable = mapping.is_none();
                            self.mapping = mapping;
                        }
                        Work::Built(key, mesh) if Some(key) == revision => self.mesh = Some((key, mesh)),
                        _ => {}
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.unavailable = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.mesh.as_ref().is_some_and(|(key, _)| Some(*key) != revision) {
            self.mesh = None;
        }
        if !warm || self.mesh.is_some() || self.worker.is_some() || self.unavailable {
            return;
        }
        let (Some(piece), Some(revision)) = (piece, revision) else { return };
        if let Some(mapping) = &self.mapping {
            let mut data = mapping.sample(&piece.mesh);
            let triangles = Arc::clone(&mapping.triangles);
            self.start(ctx, move || {
                data.triangles = triangles.as_ref().clone();
                Work::Built(revision, Box::new(Mesh::from_data(data)))
            });
        } else if let Some(topology) =
            piece.multires.as_ref().and_then(|stack| stack.viewport_preview_topology(&piece.mesh, PREVIEW_TRIANGLES))
        {
            self.start(ctx, move || Work::Mapped(revision.topology, Mapping::from_topology(topology)));
        } else {
            self.unavailable = true;
        }
    }

    fn start(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Work + Send + 'static) {
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        self.worker = Some(recv);
        std::thread::spawn(move || {
            let _ = send.send(work());
            ctx.request_repaint();
        });
    }

    pub(super) fn mesh(&mut self) -> Option<&mut Mesh> {
        self.mesh.as_mut().map(|(_, mesh)| mesh.as_mut())
    }

    pub(super) fn frame(
        &mut self,
        camera: Camera,
        rect: [f32; 4],
        motion: crate::editor::NavigationInput,
        now: Instant,
    ) -> (Frame, Option<Duration>) {
        if motion == crate::editor::NavigationInput::Interrupted {
            self.navigation = Navigation::default();
            return (Frame::Full, None);
        }
        let was_showing = self.navigation.showing_preview;
        let frame = self.navigation.frame(camera, rect, self.mesh.is_some(), now);
        let repaint = if frame == Frame::Preview {
            if !was_showing {
                log::debug!("Showing the coarse navigation preview");
            }
            self.navigation.last_move.map(|last| SETTLE.saturating_sub(now.duration_since(last)))
        } else {
            None
        };
        (frame, repaint)
    }

    pub(super) fn finish(&mut self) {
        log::debug!("Restored full navigation detail");
        self.navigation.showing_preview = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use oxy_mesh::{multires::Multires, primitives};

    #[test]
    fn motion_pauses_uploads_and_the_latest_view_resumes_them_after_settling() {
        let rect = [0.0, 0.0, 800.0, 600.0];
        let mut camera = Camera::default();
        let mut state = Navigation::default();
        let now = Instant::now();
        assert_eq!(state.frame(camera, rect, true, now), Frame::Full);
        camera.yaw = 0.5;
        assert_eq!(state.frame(camera, rect, true, now), Frame::Preview);
        assert_eq!(state.frame(camera, rect, true, now + SETTLE), Frame::LoadPages);
        camera.yaw = 0.25;
        assert_eq!(state.frame(camera, rect, true, now + SETTLE), Frame::Preview);
        assert_eq!(state.frame(camera, rect, true, now + SETTLE * 2), Frame::LoadPages);
        assert_eq!(state.frame(camera, rect, false, now + SETTLE * 2), Frame::Full);
    }

    #[test]
    fn lower_level_sampling_uses_current_vertices_and_discards_old_worker_results() {
        let base = primitives::quad_sphere(4, 1.0);
        let mut stack = Multires::new_catmull_clark(&base, None);
        let mut dense = Mesh::from_data(stack.add_level(&base));
        stack.bind(&dense);
        let topology = stack.viewport_preview_topology(&dense, base.triangle_count()).unwrap();
        assert_eq!(topology.triangles.len(), base.triangle_count());
        let mapping = Mapping::from_topology(topology).unwrap();
        let index = mapping.vertices[0] as usize;
        assert_eq!(dense.source_vertices()[index], 0);
        dense.positions[index] += Vec3::X;
        dense.mask[index] = 0.5;
        let sampled = mapping.sample(&dense);
        assert_eq!(sampled.positions[0], dense.positions[index]);
        assert_eq!(sampled.mask[0], 0.5);

        let mut piece = Piece::new("Preview sample", dense);
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        preview.update(&ctx, 1, Some(&piece), false);
        let stale = Revision::of(1, &piece);
        let (send, recv) = mpsc::channel();
        send.send(Work::Built(stale, Box::new(base))).unwrap();
        preview.worker = Some(recv);
        piece.mesh.mark_all_dirty();
        preview.update(&ctx, 1, Some(&piece), false);
        assert!(preview.mesh().is_none());
    }
}
