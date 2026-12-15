//! Screen-space base-color strokes on a temporary texture layer stack.

use crate::editor::{Drag, Editor};
use crate::texture_paint::{blend_color, commit_layers, paint_stack, preview_revision};
use crate::texture_stencil::{Geometry, Target};
use glam::{Vec2, Vec3};
use oxy_mesh::render_material::{BaseColorLayerSource, BaseColorLayers, RenderTexture};
use oxy_render::BaseColorPreview;
use oxy_sculpt::BrushKind;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

const BINS: usize = 32;

pub(crate) struct Session {
    target: Target,
    state: State,
}

impl Session {
    pub(crate) fn ready(&self) -> bool {
        matches!(self.state, State::Painting(_))
    }

    pub(crate) fn preview(&self) -> Option<BaseColorPreview<'_>> {
        let State::Painting(draft) = &self.state else { return None };
        (draft.revision != 0).then_some(BaseColorPreview::Stroke {
            size: draft.stack.size,
            rgb: &draft.rgb,
            revision: draft.revision,
            baked_vertex_color: draft.stack.has_vertex_color_bake(),
        })
    }
}

enum State {
    Preparing(Pending),
    Painting(Box<Draft>),
}

struct Pending {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Draft>>,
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
    bins: Vec<Vec<Texel>>,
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

impl Draft {
    fn prepare(
        stack: BaseColorLayers,
        view: glam::Mat4,
        viewport: Vec2,
        geometry: Geometry,
        stop: &AtomicBool,
    ) -> Option<Self> {
        let size = stack.size;
        let count = size[0] as usize * size[1] as usize;
        let mut samples = vec![(Vec3::ZERO, 0.0); count];
        let occupied = geometry.visit(view, size, stop, |index, screen, unmasked| {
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
                let position = screen.truncate() * viewport;
                let [x, y] = bin(position, viewport);
                bins[y * BINS + x].push(Texel { index, position, unmasked });
                any = true;
            }
        }
        if !any {
            return None;
        }
        let rgb = stack.composite().rgb.to_vec();
        Some(Self { stack, rgb, bins, coverage: vec![0.0; count], touched: Vec::new(), stroke: None, revision: 0 })
    }

    fn start_stroke(&mut self, color: [f32; 3]) {
        let BaseColorLayerSource::Paint(rgba) = &self.stack.layers[self.stack.selected].source else {
            unreachable!("projection targets a Paint layer");
        };
        self.coverage.fill(0.0);
        self.stroke = Some(Stroke { source: Arc::clone(rgba), last: None, color });
    }

    fn paint(&mut self, position: Vec2, viewport: Vec2, radius: f32, strength: f32) {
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
                for &Texel { index, position, unmasked } in &self.bins[y * BINS + x] {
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

fn capture(ed: &Editor) -> Option<Target> {
    if ed.material_brush.channel.is_some()
        || ed.uv_picking()
        || ed.uv_seam_wire_piece().is_some()
        || ed.job_blocks_active()
    {
        return None;
    }
    Target::capture(ed)
}

fn matches(ed: &Editor, session: &Session) -> bool {
    capture(ed).as_ref() == Some(&session.target)
}

pub(crate) fn start(ed: &mut Editor) -> bool {
    let Some(target) = capture(ed) else {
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
    let view = target.view();
    let viewport = target.viewport;
    let (tx, result) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    std::thread::spawn(move || {
        let result = Draft::prepare(stack, view, viewport, geometry, &worker_stop);
        let _ = tx.send(result);
    });

    ed.texture_stencil.open = false;
    ed.texture_stencil.cancel();
    ed.texture_bake = None;
    ed.set_texture_mask_mode(None);
    ed.texture_retouch.tool = crate::texture_retouch::Tool::Paint;
    ed.projection_paint = Some(Session { target, state: State::Preparing(Pending { stop, result }) });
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
        ed.status = "View or painting target changed. Projection paint discarded.".into();
        ctx.request_repaint();
        return;
    }
    let State::Preparing(pending) = &session.state else { return };
    match pending.result.try_recv() {
        Ok(Some(draft)) => {
            ed.projection_paint.as_mut().unwrap().state = State::Painting(Box::new(draft));
            ed.status = "Paint on the model, then apply or cancel".into();
            ctx.request_repaint();
        }
        Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(40)),
        Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
            cancel(ed);
            ed.status = "No visible, unmasked texels for projection paint".into();
            ctx.request_repaint();
        }
    }
}

pub(crate) fn press(ed: &mut Editor, position: Vec2) -> bool {
    let Some(session) = &ed.projection_paint else { return false };
    if !matches(ed, session) {
        cancel(ed);
        ed.status = "View or painting target changed. Projection paint discarded.".into();
        return true;
    }
    let color = (ed.paint_color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0).to_array();
    let State::Painting(draft) = &mut ed.projection_paint.as_mut().unwrap().state else { return true };
    draft.start_stroke(color);
    ed.drag = Drag::ProjectionPaint;
    paint_to(ed, position);
    true
}

pub(crate) fn paint_to(ed: &mut Editor, position: Vec2) {
    let Some(session) = &ed.projection_paint else { return };
    if !matches(ed, session) {
        cancel(ed);
        ed.status = "View or painting target changed. Projection paint discarded.".into();
        return;
    }
    let position = ed.canvas_local(position);
    let viewport = ed.canvas_size();
    let radius = (ed.brush_radius_pt * ed.pixels_per_point).max(1.0);
    let strength = (ed.strength(BrushKind::Paint) * ed.stroke_pressure()).clamp(0.0, 1.0);
    let State::Painting(draft) = &mut ed.projection_paint.as_mut().unwrap().state else { return };
    if position.cmpge(Vec2::ZERO).all() && position.cmplt(viewport).all() {
        draft.paint(position, viewport, radius, strength);
    } else if let Some(stroke) = &mut draft.stroke {
        stroke.last = None;
    }
}

pub(crate) fn finish_stroke(ed: &mut Editor) {
    if let Some(Session { state: State::Painting(draft), .. }) = &mut ed.projection_paint {
        draft.stroke = None;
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
    let Some(Session { state: State::Painting(draft), .. }) = ed.projection_paint.take() else { return false };
    let map = RenderTexture { size: draft.stack.size, rgb: draft.rgb.into() };
    commit_layers(ed, draft.stack, Some(map), None, "Apply projection paint");
    ed.status = "Applied projection paint to Paint layer".into();
    true
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    let Some(session) = &ed.projection_paint else { return };
    ui.horizontal_wrapped(|ui| {
        if !session.ready() {
            ui.spinner();
            ui.label("Preparing projection…");
        } else {
            ui.label("Projection paint");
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
    ui.small("Apply before moving the view.");
}
