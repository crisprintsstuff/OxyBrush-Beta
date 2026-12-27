//! One immutable solve per drag. Build connectivity off the UI thread and
//! coalesce pointer motion instead of queuing every intermediate position.
use super::{LayoutTarget, Mesh};
use glam::{DAffine2, Vec2};
use oxy_topo::uv_edit::{LiveUnwrap, TransformedIslands, UvEditError};
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock},
    thread::JoinHandle,
};

pub(super) struct Source {
    proportional: Option<super::proportional::Patch>,
    positions: Vec<glam::Vec3>,
    triangles: Vec<[u32; 3]>,
    uv: Vec<[Vec2; 3]>,
    handles: Vec<u32>,
    pins: Vec<u32>,
    marks: Vec<[u32; 2]>,
    patch: OnceLock<Result<LiveUnwrap, UvEditError>>,
}

impl Source {
    fn patch(&self) -> Result<&LiveUnwrap, String> {
        self.patch
            .get_or_init(|| {
                LiveUnwrap::new(&self.positions, &self.triangles, &self.uv, &self.handles, &self.pins, &self.marks)
            })
            .as_ref()
            .map_err(ToString::to_string)
    }

    pub(super) fn finish(&self, transform: DAffine2) -> Result<TransformedIslands, String> {
        if let Some(p) = &self.proportional {
            return p.solve(&self.uv, transform);
        }

        self.patch()?.finish(transform).map_err(|e| e.to_string())
    }
}

type Preview = (DAffine2, Option<Vec<[Vec2; 3]>>);

pub(super) struct Drag {
    pub key: (LayoutTarget, u64),
    pub source: Arc<Source>,
    worker: Option<JoinHandle<Preview>>,
    done: Option<DAffine2>,
    pub corners: Option<Vec<[Vec2; 3]>>,
    pub revision: u64,
}

impl Drag {
    pub(super) fn new(
        key: (LayoutTarget, u64),
        mesh: &Mesh,
        handles: &HashSet<u32>,
        layout: &super::Layout,
        settings: super::proportional::Settings,
    ) -> Self {
        let source = Arc::new(Source {
            proportional: settings
                .enabled
                .then(|| super::proportional::Patch::new(layout, handles, mesh.uv_pins(), settings)),

            positions: mesh.positions.clone(),
            triangles: mesh.triangles.clone(),
            uv: mesh.uvs().to_vec(),
            handles: handles.iter().copied().collect(),
            pins: mesh.uv_pins().to_vec(),
            marks: mesh.uv_seams().to_vec(),
            patch: OnceLock::new(),
        });
        Self { key, source, worker: None, done: None, corners: None, revision: 0 }
    }

    pub(super) fn update(&mut self, ctx: &egui::Context, transform: DAffine2, released: bool, revision: &mut u64) {
        if self.worker.as_ref().is_some_and(|job| job.is_finished())
            && let Some(Ok((position, corners))) = self.worker.take().map(JoinHandle::join)
        {
            self.done = Some(position);
            self.corners = corners;
            *revision += 1;
            self.revision = *revision;
        }
        // Keep showing completed solves during continuous motion. Waiting for
        // an exact cursor match would starve both views until the pointer stops.
        // On release only the final position may be shown or committed.
        if released && self.done != Some(transform) {
            self.corners = None;
        }
        if self.done != Some(transform) && self.worker.is_none() {
            let source = self.source.clone();
            let ctx = ctx.clone();
            self.worker = Some(std::thread::spawn(move || {
                let result = if let Some(p) = &source.proportional {
                    p.solve(&source.uv, transform).ok()
                } else {
                    source.patch().ok().and_then(|p| p.preview(transform).ok())
                }
                .map(|r| r.corners);
                ctx.request_repaint();
                (transform, result)
            }));
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }
}
