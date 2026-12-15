//! Screen-space base-color strokes on a temporary texture layer stack.

use crate::editor::{Drag, Editor, NavigationInput};
use crate::texture_paint::{blend_color, commit_layers, paint_stack, preview_revision};
use crate::texture_stencil::{Destination, Geometry, View};
use glam::{Vec2, Vec3};
use oxy_mesh::render_material::{BaseColorLayerSource, BaseColorLayers, RenderTexture};
use oxy_render::BaseColorPreview;
use oxy_sculpt::BrushKind;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

const BINS: usize = 32;

// Coalesce wheel zoom, viewport resizing, and orientation gizmo movement.
const VIEW_SETTLE: Duration = Duration::from_millis(75);
const WORKER_POLL: Duration = Duration::from_millis(40);

pub(crate) struct Session {
    destination: Destination,
    geometry: Arc<Geometry>,
    draft: Draft,
    projection: Projection,
}

impl Session {
    pub(crate) fn ready(&self) -> bool {
        matches!(self.projection.state, State::Ready(_))
    }

    pub(crate) fn preview(&self) -> Option<BaseColorPreview<'_>> {
        (self.draft.revision != 0).then_some(BaseColorPreview::Stroke {
            size: self.draft.stack.size,
            rgb: &self.draft.rgb,
            revision: self.draft.revision,
            baked_vertex_color: self.draft.stack.has_vertex_color_bake(),
        })
    }
}

struct Projection {
    view: View,
    state: State,
}

enum State {
    Waiting(Instant),
    Preparing(Pending),
    Ready(Vec<Vec<Texel>>),
    Unavailable,
}

struct Pending {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Prepared>>,
}

struct Prepared {
    bins: Vec<Vec<Texel>>,
    initial_rgb: Option<Vec<u8>>,
}

impl Projection {
    fn prepare(view: View, geometry: Arc<Geometry>, draft: &Draft) -> Self {
        let size = draft.stack.size;
        let initial_stack = draft.rgb.is_empty().then(|| draft.stack.clone());
        let (tx, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let prepared = project_texels(size, view, &geometry, &worker_stop)
                .map(|bins| Prepared { bins, initial_rgb: initial_stack.map(|stack| stack.composite().rgb.to_vec()) });
            let _ = tx.send(prepared);
        });
        Self { view, state: State::Preparing(Pending { stop, result }) }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
struct Texel {
    index: usize,
    position: Vec2,
    unmasked: f32,
}

struct Stroke {
    source: Arc<[u8]>,
    last: Option<(Vec2, f32)>,
    color: [f32; 3],
}

struct Draft {
    stack: BaseColorLayers,
    rgb: Vec<u8>,
    coverage: Vec<f32>,
    touched: Vec<usize>,
    stroke: Option<Stroke>,
    revision: u64,
}

fn bin(position: Vec2, viewport: Vec2) -> [usize; 2] {
    ((position / viewport * BINS as f32).as_uvec2())
        .min(glam::UVec2::splat(BINS as u32 - 1))
        .to_array()
        .map(|v| v as usize)
}

fn project_texels(size: [u32; 2], view: View, geometry: &Geometry, stop: &AtomicBool) -> Option<Vec<Vec<Texel>>> {
    let count = size[0] as usize * size[1] as usize;
    let mut samples = vec![(Vec3::ZERO, 0.0); count];
    let occupied = geometry.visit(view.matrix(), size, stop, |index, screen, unmasked| {
        let current = &mut samples[index];
        // Shared UVs refer to one pixel. Use the foremost visible sample.
        if current.1 == 0.0 || screen.z < current.0.z {
            *current = (screen, unmasked);
        }
    })?;
    crate::texture_raster::pad_gutter(size, &occupied, |from, to, _| {
        if samples[from].1 == 0.0 {
            return false;
        }
        samples[to] = samples[from];
        true
    });
    let mut bins = vec![Vec::new(); BINS * BINS];
    let mut any = false;
    for (index, (screen, unmasked)) in samples.into_iter().enumerate() {
        if index % 8192 == 0 && stop.load(Ordering::Relaxed) {
            return None;
        }
        if unmasked > 0.0 {
            let position = screen.truncate() * view.viewport;
            let [x, y] = bin(position, view.viewport);
            bins[y * BINS + x].push(Texel { index, position, unmasked });
            any = true;
        }
    }
    any.then_some(bins)
}

impl Draft {
    fn new(stack: BaseColorLayers) -> Self {
        let [w, h] = stack.size;
        Self {
            stack,
            rgb: Vec::new(),
            coverage: vec![0.0; w as usize * h as usize],
            touched: Vec::new(),
            stroke: None,
            revision: 0,
        }
    }

    fn start_stroke(&mut self, color: [f32; 3]) {
        let BaseColorLayerSource::Paint(rgba) = &self.stack.layers[self.stack.selected].source else {
            unreachable!("projection targets a Paint layer");
        };
        self.coverage.fill(0.0);
        self.stroke = Some(Stroke { source: Arc::clone(rgba), last: None, color });
    }

    fn paint(&mut self, bins: &[Vec<Texel>], position: Vec2, viewport: Vec2, radius: f32, strength: f32) {
        let Some(stroke) = &mut self.stroke else { return };
        let (start, start_strength) = stroke.last.replace((position, strength)).unwrap_or((position, strength));
        if start_strength.max(strength) <= 0.0 {
            return;
        }
        let reach = Vec2::splat(radius);
        let [x0, y0] = bin(start.min(position) - reach, viewport);
        let [x1, y1] = bin(start.max(position) + reach, viewport);
        let delta = position - start;
        let inv_length_sq = delta.length_squared().max(1e-6).recip();
        let start_strength = if delta == Vec2::ZERO { strength } else { start_strength };
        let strength_change = strength - start_strength;
        let radius_sq = radius * radius;

        let layer = &mut self.stack.layers[self.stack.selected];
        let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
            unreachable!("projection targets a Paint layer");
        };
        let rgba = Arc::make_mut(rgba).as_chunks_mut::<4>().0;
        let source = stroke.source.as_chunks::<4>().0;
        for y in y0..=y1 {
            for x in x0..=x1 {
                for &Texel { index, position, unmasked } in &bins[y * BINS + x] {
                    let offset = position - start;
                    let along = (offset.dot(delta) * inv_length_sq).clamp(0.0, 1.0);
                    let falloff = (1.0 - (offset - delta * along).length_squared() / radius_sq).max(0.0);
                    let weight = falloff * falloff * (start_strength + along * strength_change) * unmasked;
                    if weight <= self.coverage[index] {
                        continue;
                    }
                    self.coverage[index] = weight;
                    let pixel = blend_color(source[index], stroke.color, weight);
                    if rgba[index] != pixel {
                        rgba[index] = pixel;
                        self.touched.push(index);
                    }
                }
            }
        }
        if !self.touched.is_empty() {
            let rgb = self.rgb.as_chunks_mut::<3>().0;
            for index in self.touched.drain(..) {
                rgb[index] = self.stack.pixel(index);
            }
            self.revision = preview_revision();
        }
    }
}

fn available(ed: &Editor) -> bool {
    ed.material_brush.channel.is_none()
        && !ed.uv_picking()
        && ed.uv_seam_wire_piece().is_none()
        && !ed.job_blocks_active()
}

fn matches(ed: &Editor, session: &Session) -> bool {
    available(ed) && session.destination.matches(ed)
}

pub(crate) fn start(ed: &mut Editor) -> bool {
    let Some(destination) = available(ed).then(|| Destination::capture(ed)).flatten() else {
        ed.status = "Select a visible piece with UVs in a single Paint viewport".into();
        return false;
    };
    let piece = ed.scene.active();
    let stack = match paint_stack(&piece.render_textures, &piece.mesh) {
        Ok(stack) => stack,
        Err(reason) => {
            ed.status = reason.into();
            return false;
        }
    };
    let Some(geometry) = Geometry::capture(ed) else {
        ed.status = "Show at most one million triangles for projection paint".into();
        return false;
    };
    let geometry = Arc::new(geometry);
    let draft = Draft::new(stack);
    let projection = Projection::prepare(View::capture(ed), Arc::clone(&geometry), &draft);

    ed.texture_stencil.open = false;
    ed.texture_stencil.cancel();
    ed.texture_bake = None;
    ed.set_texture_mask_mode(None);
    ed.texture_retouch.tool = crate::texture_retouch::Tool::Paint;
    ed.projection_paint = Some(Session { destination, geometry, draft, projection });
    ed.status = "Preparing projection paint…".into();
    true
}

pub(crate) fn cancel(ed: &mut Editor) -> bool {
    if ed.projection_paint.take().is_none() {
        return false;
    }
    finish_stroke(ed);
    ed.status = "Projection paint canceled".into();
    true
}

pub(crate) fn tick(ed: &mut Editor, ctx: &egui::Context) {
    let Some(session) = &ed.projection_paint else { return };
    if !matches(ed, session) {
        cancel(ed);
        ed.status = "Painting target changed. Projection paint discarded.".into();
        ctx.request_repaint();
        return;
    }
    let view = View::capture(ed);
    if session.projection.view != view {
        finish_stroke(ed);
        let session = ed.projection_paint.as_mut().unwrap();
        session.projection = Projection { view, state: State::Waiting(Instant::now()) };
        ed.status = "Refreshing projection for this view…".into();
        ctx.request_repaint();
    }
    let navigating = ed.navigation_preview_input() == NavigationInput::Dragging;
    let session = ed.projection_paint.as_mut().unwrap();
    match &session.projection.state {
        State::Waiting(changed_at) if !navigating => {
            let wait = VIEW_SETTLE.saturating_sub(changed_at.elapsed());
            if wait.is_zero() {
                session.projection = Projection::prepare(view, Arc::clone(&session.geometry), &session.draft);
                ctx.request_repaint_after(WORKER_POLL);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        State::Preparing(pending) => match pending.result.try_recv() {
            Ok(Some(prepared)) => {
                if let Some(rgb) = prepared.initial_rgb {
                    session.draft.rgb = rgb;
                }
                session.projection.state = State::Ready(prepared.bins);
                ed.status = "Paint on the model, then apply or cancel".into();
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(WORKER_POLL),
            Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                session.projection.state = State::Unavailable;
                ed.status = "No visible, unmasked texels for projection paint in this view".into();
                ctx.request_repaint();
            }
        },
        _ => {}
    }
}

pub(crate) fn press(ed: &mut Editor, position: Vec2) -> bool {
    let Some(session) = &ed.projection_paint else { return false };
    if !matches(ed, session) {
        cancel(ed);
        ed.status = "Painting target changed. Projection paint discarded.".into();
        return true;
    }
    if session.projection.view != View::capture(ed) || !session.ready() {
        return true;
    }
    let color = (ed.paint_color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).to_array();
    ed.projection_paint.as_mut().unwrap().draft.start_stroke(color);
    ed.drag = Drag::ProjectionPaint;
    paint_to(ed, position);
    true
}

pub(crate) fn paint_to(ed: &mut Editor, position: Vec2) {
    let Some(session) = &ed.projection_paint else { return };
    if !matches(ed, session) {
        cancel(ed);
        ed.status = "Painting target changed. Projection paint discarded.".into();
        return;
    }
    let view = View::capture(ed);
    if session.projection.view != view {
        finish_stroke(ed);
        return;
    }
    let position = ed.canvas_local(position);
    let viewport = view.viewport;
    let radius = (ed.brush_radius_pt * ed.pixels_per_point).max(1.0);
    let strength = (ed.strength(BrushKind::Paint) * ed.stroke_pressure()).clamp(0.0, 1.0);
    let session = ed.projection_paint.as_mut().unwrap();
    let State::Ready(bins) = &session.projection.state else { return };
    if position.cmpge(Vec2::ZERO).all() && position.cmplt(viewport).all() {
        session.draft.paint(bins, position, viewport, radius, strength);
    } else if let Some(stroke) = &mut session.draft.stroke {
        stroke.last = None;
    }
}

pub(crate) fn finish_stroke(ed: &mut Editor) {
    if let Some(session) = &mut ed.projection_paint {
        session.draft.stroke = None;
    }
    if matches!(ed.drag, Drag::ProjectionPaint) {
        ed.drag = Drag::None;
    }
}

pub(crate) fn preview(ed: &Editor) -> Option<BaseColorPreview<'_>> {
    let session = ed.projection_paint.as_ref()?;
    matches(ed, session).then(|| session.preview()).flatten()
}

pub(crate) fn apply(ed: &mut Editor) -> bool {
    if !matches!(ed.drag, Drag::None) || preview(ed).is_none() {
        return false;
    }
    let draft = ed.projection_paint.take().unwrap().draft;
    let map = RenderTexture { size: draft.stack.size, rgb: draft.rgb.into() };
    commit_layers(ed, draft.stack, Some(map), None, "Apply projection paint");
    ed.status = "Applied projection paint to Paint layer".into();
    true
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    let Some(session) = &ed.projection_paint else { return };
    ui.horizontal_wrapped(|ui| match session.projection.state {
        State::Waiting(_) | State::Preparing(_) => {
            ui.spinner();
            ui.label("Preparing projection…");
        }
        State::Ready(_) => {
            ui.label("Projection paint");
        }
        State::Unavailable => {
            ui.label("No paintable surface in this view");
        }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(matches!(ed.drag, Drag::None) && preview(ed).is_some(), egui::Button::new("Apply")).clicked()
        {
            apply(ed);
        }
        if ui.button("Cancel").clicked() {
            cancel(ed);
        }
    });
    ui.small("Drag empty space to orbit.");
}
