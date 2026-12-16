//! Camera projection into the active piece's texture layers.
use crate::editor::Editor;
use crate::texture_paint::{blend_color, blend_material, commit_layers, material_base, paint_stack, preview_revision};
use crate::texture_raster::{self, NEIGHBORS};
use glam::{Mat2, Mat4, Vec2, Vec3, Vec4};
use oxy_doc::ReferenceImage;
use oxy_mesh::render_material::{
    BaseColorLayerSource, BaseColorLayers, MAX_TEXTURE_PAINT_TRIANGLES, MaterialChannel, MaterialLayerBase,
    MaterialLayerSource, RenderTexture,
};
use oxy_render::{BaseColorPreview, Camera, TexturePreviews};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

// Small screen bins accelerate exact depth comparisons without quantizing to screen pixels.
const BINS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    center: Vec2,
    scale: f32,
    rotation: f32,
    flip_x: bool,
    flip_y: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self { center: Vec2::splat(0.5), scale: 0.55, rotation: 0.0, flip_x: false, flip_y: false }
    }
}

impl Placement {
    fn transform(self, viewport: Vec2, size: [u32; 2]) -> (Vec2, Mat2) {
        let image = Vec2::new(size[0] as f32, size[1] as f32);
        let flips = Vec2::new(if self.flip_x { -1.0 } else { 1.0 }, if self.flip_y { -1.0 } else { 1.0 });
        let extent = image / image.max_element() * (viewport.min_element() * self.scale);
        let axes = Mat2::from_diagonal(viewport.recip())
            * Mat2::from_angle(self.rotation.to_radians())
            * Mat2::from_diagonal(extent * flips);
        (self.center, axes)
    }
}

struct Source {
    doc: u64,
    image: ReferenceImage,
    texture: Option<egui::TextureHandle>,
}

#[derive(PartialEq)]
struct Target {
    destination: Destination,
    view: View,
    material: Option<MaterialTarget>,
}

impl Target {
    fn capture(ed: &Editor) -> Option<Self> {
        Some(Self {
            destination: Destination::capture(ed)?,
            view: View::capture(ed),
            material: ed
                .material_brush
                .channel
                .map(|channel| MaterialTarget { channel, input: ed.texture_stencil.material_input }),
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct View {
    camera: Camera,
    pub(crate) viewport: Vec2,
}

impl View {
    pub(crate) fn capture(ed: &Editor) -> Self {
        Self { camera: ed.camera, viewport: ed.canvas_size() }
    }

    pub(crate) fn matrix(self) -> Mat4 {
        self.camera.view_projection(self.viewport.x / self.viewport.y)
    }
}

#[derive(PartialEq)]
pub(crate) struct Destination {
    doc: u64,
    piece: u64,
    layer: Option<usize>,
    history: u64,
    meshes: Vec<(u64, u64, u64, u64, u64)>,
}

impl Destination {
    fn piece(ed: &Editor) -> Option<&oxy_doc::Piece> {
        if !ed.texture_paint_active()
            || ed.split.is_split()
            || ed.oxymorph_comparison().is_some()
            || ed.viewing_shot().is_some()
            || ed.uv_draft_active()
        {
            return None;
        }
        ed.scene.try_active().filter(|p| p.visible && p.mesh.has_uvs())
    }

    fn meshes(ed: &Editor) -> impl Iterator<Item = (u64, u64, u64, u64, u64)> {
        ed.scene.pieces.iter().filter(|p| p.visible).map(|p| {
            let m = &p.mesh;
            (p.id, m.topology_version(), m.edit_version(), m.face_version(), m.uv_version())
        })
    }

    pub(crate) fn capture(ed: &Editor) -> Option<Self> {
        let piece = Self::piece(ed)?;
        Some(Self {
            doc: ed.id,
            piece: piece.id,
            layer: piece.render_textures.base_color_layers.as_ref().map(|s| s.selected),
            history: ed.history.revision(),
            meshes: Self::meshes(ed).collect(),
        })
    }

    pub(crate) fn matches(&self, ed: &Editor) -> bool {
        self.doc == ed.id
            && self.history == ed.history.revision()
            && Self::piece(ed).is_some_and(|piece| {
                self.piece == piece.id
                    && self.layer == piece.render_textures.base_color_layers.as_ref().map(|s| s.selected)
            })
            && self.meshes.iter().copied().eq(Self::meshes(ed))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Stamp,
    Brush,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ImageChannel {
    #[default]
    Brightness,
    Red,
    Green,
    Blue,
}

impl ImageChannel {
    const ALL: [Self; 4] = [Self::Brightness, Self::Red, Self::Green, Self::Blue];

    fn label(self) -> &'static str {
        match self {
            Self::Brightness => "Brightness",
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
        }
    }

    fn value(self, [r, g, b, _]: [u8; 4]) -> u8 {
        match self {
            Self::Brightness => ((u16::from(r) * 54 + u16::from(g) * 183 + u16::from(b) * 19 + 128) >> 8) as u8,
            Self::Red => r,
            Self::Green => g,
            Self::Blue => b,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MaterialTarget {
    pub(crate) channel: MaterialChannel,
    input: ImageChannel,
}

impl MaterialTarget {
    pub(crate) fn blend(self, dst: [u8; 2], src: [u8; 4], weight: f32) -> [u8; 2] {
        blend_material(dst, self.input.value(src), weight * f32::from(src[3]) / 255.0)
    }
}

pub(crate) fn blend_stencil_color(dst: [u8; 4], [r, g, b, alpha]: [u8; 4], weight: f32) -> [u8; 4] {
    blend_color(dst, [r, g, b].map(f32::from), weight * f32::from(alpha) / 255.0)
}

enum Projection {
    Stamp { stack: BaseColorLayers, composite: RenderTexture, material: bool, revision: u64 },
    Brush(Arc<StencilPixels>),
}

pub(crate) struct StencilPixels {
    pub(crate) rgba: Vec<[u8; 4]>,
    // A bit for each neighboring gutter texel that copies this texel.
    padding: Vec<u8>,
}

impl StencilPixels {
    pub(crate) fn extend_dab(&self, width: usize, coverage: &mut [f32], touched: &mut Vec<usize>) {
        for at in 0..touched.len() {
            let source = touched[at];
            let mut flags = self.padding[source];
            while flags != 0 {
                let [x, y] = NEIGHBORS[flags.trailing_zeros() as usize];
                let dest = (source as isize + x + y * width as isize) as usize;
                coverage[dest] = coverage[source];
                touched.push(dest);
                flags &= flags - 1;
            }
        }
    }
}

struct Pending {
    cancelled: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Projection, String>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(crate) struct Stencil {
    pub(crate) open: bool,
    pub(crate) load_requested: bool,
    pub(crate) material_input: ImageChannel,
    source: Option<Source>,
    placement: Placement,
    overlay_opacity: Option<f32>,
    mode: Option<Mode>,
    target: Option<Target>,
    pending: Option<Pending>,
    ready: Option<Projection>,
}

impl Stencil {
    pub(crate) fn load(&mut self, doc: u64, image: ReferenceImage) {
        self.cancel();
        self.source = Some(Source { doc, image, texture: None });
        self.placement = Placement::default();
        self.open = true;
    }

    pub(crate) fn cancel(&mut self) {
        self.target = None;
        self.pending = None;
        self.ready = None;
        self.mode = None;
    }

    pub(crate) fn owns_brush(&self, doc: u64) -> bool {
        self.open && self.source.as_ref().is_some_and(|s| s.doc == doc)
    }

    pub(crate) fn refresh_brush_history(&mut self, revision: u64, layer: usize) {
        if self.mode == Some(Mode::Brush)
            && let Some(target) = &mut self.target
        {
            target.destination.history = revision;
            target.destination.layer = Some(layer);
        }
    }
}

pub(crate) fn prepare(ed: &mut Editor, mode: Mode) {
    let Some(target) = Target::capture(ed) else {
        ed.status = "Select a visible piece with UVs in the single viewport".into();
        return;
    };
    let Some(source) = ed.texture_stencil.source.as_ref().filter(|s| s.doc == ed.id) else { return };
    if ed.job_blocks_active() {
        ed.status = "Wait for the current job to finish before projecting".into();
        return;
    }
    let stack = match paint_stack(&ed.scene.active().render_textures, &ed.scene.active().mesh) {
        Ok(stack) => stack,
        Err(reason) => {
            ed.status = reason.into();
            return;
        }
    };
    let Some(geometry) = Geometry::capture(ed) else {
        ed.status = "Show at most one million triangles for stencil projection".into();
        return;
    };
    let placement = ed.texture_stencil.placement.transform(target.view.viewport, source.image.size);
    let image = source.image.clone();
    let view = target.view.matrix();
    let material = target.material;
    let base = material.map(|_| material_base(ed.scene.active()));
    let (tx, receiver) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        let Some(ink) = project(view, &geometry.surfaces, geometry.raster(stack.size), placement, &image, &stop) else {
            return;
        };
        let result = if ink.rgba.iter().all(|pixel| pixel[3] == 0) {
            Err("The stencil does not cover any unmasked, visible texels".into())
        } else {
            match mode {
                Mode::Stamp => stamp(stack, &ink.rgba, material.zip(base)),
                Mode::Brush => Ok(Projection::Brush(Arc::new(ink))),
            }
        };
        let _ = tx.send(result);
    });
    ed.texture_stencil.cancel();
    ed.texture_stencil.mode = Some(mode);
    ed.texture_stencil.target = Some(target);
    ed.texture_stencil.pending = Some(Pending { cancelled, receiver });
    ed.status = "Preparing stencil projection…".into();
}

fn stamp(
    mut stack: BaseColorLayers,
    ink: &[[u8; 4]],
    material: Option<(MaterialTarget, MaterialLayerBase)>,
) -> Result<Projection, String> {
    let is_material = material.is_some();
    let composite = if let Some((target, base)) = material {
        if !stack.enable_material_channel(target.channel, 0, base) {
            return Err("This piece has reached its texture layer memory limit".into());
        }
        let layer = &mut stack.layers[stack.selected];
        let Some(MaterialLayerSource::Paint(values)) = &mut layer.material[target.channel.index()] else {
            unreachable!("stencils target a paint layer");
        };
        for (dst, &src) in Arc::make_mut(values).as_chunks_mut::<2>().0.iter_mut().zip(ink) {
            if src[3] != 0 {
                *dst = target.blend(*dst, src, 1.0);
            }
        }
        stack.composite_material().expect("a material channel has a flattened map")
    } else {
        let layer = &mut stack.layers[stack.selected];
        layer.color_enabled = true;
        let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
            unreachable!("stencils target a paint layer");
        };
        for (dst, &src) in Arc::make_mut(rgba).as_chunks_mut::<4>().0.iter_mut().zip(ink) {
            if src[3] != 0 {
                *dst = blend_stencil_color(*dst, src, 1.0);
            }
        }
        stack.composite()
    };
    Ok(Projection::Stamp { stack, composite, material: is_material, revision: preview_revision() })
}

pub(crate) fn tick(ed: &mut Editor, ctx: &egui::Context) {
    if !ed.texture_stencil.owns_brush(ed.id) {
        ed.texture_stencil.cancel();
        return;
    }
    if ed.texture_stencil.target.is_some() && Target::capture(ed) != ed.texture_stencil.target {
        ed.texture_stencil.cancel();
        ed.status = "The view or painting target changed. Prepare the stencil again.".into();
        return;
    }
    let Some(pending) = &ed.texture_stencil.pending else { return };
    let result = match pending.receiver.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(40));
            return;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err("Stencil projection interrupted".into()),
    };
    ed.texture_stencil.pending = None;
    // The overlay polls after the inspector has drawn this frame's controls.
    ctx.request_repaint();
    match result {
        Ok(projection) => {
            ed.status = if ed.texture_stencil.mode == Some(Mode::Brush) {
                "Brush through the stencil on the active piece".into()
            } else {
                "Apply or cancel the stencil preview".into()
            };
            ed.texture_stencil.ready = Some(projection);
        }
        Err(message) => {
            ed.texture_stencil.cancel();
            ed.status = message;
        }
    }
}

pub(crate) fn brush_ink(ed: &Editor) -> Option<(Arc<StencilPixels>, Option<MaterialTarget>)> {
    let stencil = &ed.texture_stencil;
    let target = stencil.target.as_ref()?;
    if stencil.mode != Some(Mode::Brush) || Target::capture(ed).as_ref() != Some(target) {
        return None;
    }
    let Projection::Brush(ink) = stencil.ready.as_ref()? else { return None };
    Some((Arc::clone(ink), target.material))
}

pub(crate) fn preview_active(ed: &Editor) -> bool {
    let stencil = &ed.texture_stencil;
    stencil.owns_brush(ed.id)
        && stencil.mode == Some(Mode::Stamp)
        && stencil.ready.is_some()
        && Target::capture(ed) == stencil.target
}

impl Stencil {
    pub(crate) fn previews(&self) -> TexturePreviews<'_> {
        let Some(Projection::Stamp { stack, composite, material, revision }) = self.ready.as_ref() else {
            return TexturePreviews::default();
        };
        let preview = Some(BaseColorPreview::Stroke {
            size: composite.size,
            rgb: &composite.rgb,
            revision: *revision,
            baked_vertex_color: !material && stack.has_vertex_color_bake(),
        });
        if *material {
            TexturePreviews { material: preview, base_color: None }
        } else {
            TexturePreviews { base_color: preview, material: None }
        }
    }
}

pub(crate) fn apply(ed: &mut Editor) -> bool {
    if ed.job_blocks_active() || !preview_active(ed) {
        return false;
    }
    let Some(Projection::Stamp { stack, composite, material, .. }) = ed.texture_stencil.ready.take() else {
        return false;
    };
    let (color, material) = if material { (None, Some(composite)) } else { (Some(composite), None) };
    commit_layers(ed, stack, color, material, "Apply stencil");
    ed.texture_stencil.cancel();
    ed.texture_stencil.open = false;
    ed.status = "Applied stencil to Paint layer".into();
    true
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    if !ed.texture_stencil.open {
        return;
    }
    ui.separator();
    if ui.button("Load stencil image…").clicked() {
        ed.texture_stencil.load_requested = true;
    }
    if !ed.texture_stencil.owns_brush(ed.id) {
        return;
    }
    let stencil = &mut ed.texture_stencil;
    ui.weak(&stencil.source.as_ref().unwrap().image.placement.name);
    if ed.material_brush.channel.is_some() {
        let before = stencil.material_input;
        ui.horizontal(|ui| {
            ui.label("Image channel");
            egui::ComboBox::from_id_salt("stencil-image-channel").selected_text(before.label()).show_ui(ui, |ui| {
                for input in ImageChannel::ALL {
                    ui.selectable_value(&mut stencil.material_input, input, input.label());
                }
            });
        });
        if before != stencil.material_input {
            stencil.cancel();
        }
    }
    let before = stencil.placement;
    let p = &mut stencil.placement;
    ui.add(egui::Slider::new(&mut p.center.x, 0.0..=1.0).text("Horizontal"));
    ui.add(egui::Slider::new(&mut p.center.y, 0.0..=1.0).text("Vertical"));
    ui.add(egui::Slider::new(&mut p.scale, 0.02..=2.0).logarithmic(true).text("Scale"));
    ui.add(egui::Slider::new(&mut p.rotation, -180.0..=180.0).suffix("°").text("Rotation"));
    ui.add(egui::Slider::new(stencil.overlay_opacity.get_or_insert(0.55), 0.0..=1.0).text("Overlay opacity"));
    ui.horizontal_wrapped(|ui| {
        ui.toggle_value(&mut p.flip_x, "Flip horizontal");
        ui.toggle_value(&mut p.flip_y, "Flip vertical");
        if ui.button("Reset placement").clicked() {
            *p = Placement::default();
        }
    });
    if before != *p {
        stencil.cancel();
    }
    let pending = stencil.pending.is_some();
    let preview = matches!(stencil.ready, Some(Projection::Stamp { .. }));
    let enabled = !ed.job_blocks_active();
    ui.horizontal_wrapped(|ui| {
        if preview {
            if ui.add_enabled(enabled, egui::Button::new("Apply")).clicked() {
                apply(ed);
            }
        } else {
            if ui.add_enabled(enabled && !pending, egui::Button::new("Preview stamp")).clicked() {
                prepare(ed, Mode::Stamp);
            }
            let brush = ed.texture_stencil.mode == Some(Mode::Brush) && ed.texture_stencil.ready.is_some();
            if ui.add_enabled(enabled && !pending, egui::Button::selectable(brush, "Brush through")).clicked() {
                if brush {
                    ed.texture_stencil.cancel();
                } else {
                    prepare(ed, Mode::Brush);
                }
            }
        }
        if (pending || preview) && ui.button("Cancel").clicked() {
            ed.texture_stencil.cancel();
            ed.status = "Canceled stencil preview".into();
        }
    });
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &mut Editor, canvas: egui::Rect) {
    tick(ed, ui.ctx());
    if !ed.texture_paint_active()
        || ed.split.is_split()
        || !ed.texture_stencil.owns_brush(ed.id)
        || ed.oxymorph_comparison().is_some()
        || ed.viewing_shot().is_some()
        || ed.uv_draft_active()
        || preview_active(ed)
    {
        return;
    }
    let stencil = &mut ed.texture_stencil;
    let source = stencil.source.as_mut().unwrap();
    let texture = source.texture.get_or_insert_with(|| {
        ui.ctx().load_texture(
            "paint stencil",
            egui::ColorImage::from_rgba_unmultiplied(source.image.size.map(|x| x as usize), &source.image.pixels),
            egui::TextureOptions::LINEAR,
        )
    });
    let (center, axes) = stencil.placement.transform(Vec2::new(canvas.width(), canvas.height()), source.image.size);
    let color = egui::Color32::WHITE.gamma_multiply(stencil.overlay_opacity.unwrap_or(0.55));
    let mut quad = egui::Mesh::with_texture(texture.id());
    for uv in [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y] {
        let point = center + axes * (uv - Vec2::splat(0.5));
        quad.vertices.push(egui::epaint::Vertex {
            pos: canvas.min + egui::vec2(point.x * canvas.width(), point.y * canvas.height()),
            uv: egui::pos2(uv.x, uv.y),
            color,
        });
    }
    quad.indices.extend([0, 1, 2, 0, 2, 3]);
    ui.painter_at(canvas).add(egui::Shape::mesh(quad));
}

struct Surface {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    hidden: Vec<bool>,
}

pub(crate) struct Geometry {
    surfaces: Vec<Surface>,
    masks: Vec<f32>,
    uv: Vec<[Vec2; 3]>,
}

impl Geometry {
    pub(crate) fn capture(ed: &Editor) -> Option<Self> {
        // Bound the snapshot and depth index across the target and its occluders.
        let pieces = ed.scene.pieces.iter().filter(|p| p.visible);
        if pieces.clone().map(|p| p.mesh.triangle_count()).sum::<usize>() > MAX_TEXTURE_PAINT_TRIANGLES * 2 {
            return None;
        }
        let active = ed.scene.active();
        let surfaces = std::iter::once(Surface::from_mesh(&active.mesh))
            .chain(pieces.filter(|p| p.id != active.id).map(|p| Surface::from_mesh(&p.mesh)))
            .collect();
        Some(Self { surfaces, masks: active.mesh.mask.clone(), uv: active.mesh.uvs().to_vec() })
    }

    fn raster(&self, size: [u32; 2]) -> UvRaster<'_> {
        UvRaster { uv: &self.uv, masks: &self.masks, size }
    }

    /// Visit texels on front-facing, unmasked surfaces visible from this view.
    /// The returned coverage marks all UV islands, including occluded ones.
    pub(crate) fn visit(
        &self,
        view: Mat4,
        size: [u32; 2],
        cancelled: &AtomicBool,
        mut sample: impl FnMut(usize, Vec3, f32),
    ) -> Option<Vec<bool>> {
        visit_projected_texels(view, &self.surfaces, self.raster(size), cancelled, |index, point, mask, depth, face| {
            if !depth.occluded(point, face) {
                sample(index, point, mask);
            }
        })
    }
}

impl Surface {
    fn from_mesh(mesh: &oxy_mesh::Mesh) -> Self {
        Self { positions: mesh.positions.clone(), triangles: mesh.triangles.clone(), hidden: mesh.hidden().to_vec() }
    }
}

struct Triangle {
    points: [Vec3; 3],
    inverse: Mat2,
    target_face: Option<usize>,
}

impl Triangle {
    fn depth(&self, at: Vec2) -> Option<f32> {
        let [a, b, c] = self.points;
        let weights = self.inverse * (at - a.truncate());
        let base = 1.0 - weights.x - weights.y;
        if base.min(weights.min_element()) < -1e-6 {
            return None;
        }
        Some(base * a.z + weights.x * b.z + weights.y * c.z)
    }
}

struct DepthIndex {
    triangles: Vec<Triangle>,
    bins: Vec<Vec<usize>>,
    wide: Vec<usize>,
}

impl DepthIndex {
    fn new() -> Self {
        Self { triangles: Vec::new(), bins: vec![Vec::new(); BINS * BINS], wide: Vec::new() }
    }

    fn bin(p: Vec2) -> [usize; 2] {
        ((p * BINS as f32).as_uvec2()).min(glam::UVec2::splat(BINS as u32 - 1)).to_array().map(|x| x as usize)
    }

    fn insert(&mut self, points: [Vec3; 3], target_face: Option<usize>) -> bool {
        let [a, b, c] = points.map(|p| p.truncate());
        let axes = Mat2::from_cols(b - a, c - a);
        let det = axes.determinant();
        if !det.is_finite() || det.abs() < 1e-16 {
            return false;
        }
        let min = a.min(b).min(c);
        let max = a.max(b).max(c);
        if min.cmpgt(Vec2::ONE).any() || max.cmplt(Vec2::ZERO).any() {
            return false;
        }
        let index = self.triangles.len();
        self.triangles.push(Triangle { points, inverse: axes.inverse(), target_face });
        let [x0, y0] = Self::bin(min);
        let [x1, y1] = Self::bin(max);
        if (x1 + 1 - x0) * (y1 + 1 - y0) > 16 {
            self.wide.push(index);
        } else {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    self.bins[y * BINS + x].push(index);
                }
            }
        }
        // The view has its origin at the top left.
        det < 0.0
    }

    fn occluded(&self, p: Vec3, face: usize) -> bool {
        let [x, y] = Self::bin(p.truncate());
        self.bins[y * BINS + x].iter().chain(&self.wide).any(|&index| {
            let tri = &self.triangles[index];
            tri.target_face != Some(face) && tri.depth(p.truncate()).is_some_and(|z| z >= 0.0 && z < p.z - 1e-7)
        })
    }
}

fn screen(clip: Vec4) -> Vec3 {
    let ndc = clip.truncate() / clip.w;
    Vec3::new((1.0 + ndc.x) * 0.5, (1.0 - ndc.y) * 0.5, ndc.z)
}

fn index_triangle(index: &mut DepthIndex, points: [Vec4; 3], target_face: Option<usize>) -> bool {
    if points.iter().all(|p| p.z >= 0.0 && p.w > 0.0) {
        return index.insert(points.map(screen), target_face);
    }
    // Clip at the camera's near plane before dividing by w. A close
    // foreground triangle must still block the decal behind it.
    let mut clipped = [Vec4::ZERO; 4];
    let mut len = 0_usize;
    for i in 0..3 {
        let a = points[i];
        let b = points[(i + 1) % 3];
        if a.z >= 0.0 {
            clipped[len] = a;
            len += 1;
        }
        if (a.z >= 0.0) != (b.z >= 0.0) {
            clipped[len] = a.lerp(b, a.z / (a.z - b.z));
            len += 1;
        }
    }
    let mut front = false;
    for i in 1..len.saturating_sub(1) {
        let triangle = [clipped[0], clipped[i], clipped[i + 1]];
        if triangle.iter().all(|p| p.w > 0.0) {
            front |= index.insert(triangle.map(screen), target_face);
        }
    }
    front
}

struct UvRaster<'a> {
    uv: &'a [[Vec2; 3]],
    masks: &'a [f32],
    size: [u32; 2],
}

fn project(
    view: Mat4,
    surfaces: &[Surface],
    raster: UvRaster<'_>,
    placement: (Vec2, Mat2),
    image: &ReferenceImage,
    cancelled: &AtomicBool,
) -> Option<StencilPixels> {
    let size = raster.size;
    let (center, axes) = placement;
    let inverse = axes.inverse();
    let mut texels = vec![[0; 4]; size[0] as usize * size[1] as usize];
    let occupied = visit_projected_texels(view, surfaces, raster, cancelled, |index, point, unmasked, depth, face| {
        let sample = inverse * (point.truncate() - center) + Vec2::splat(0.5);
        if sample.cmplt(Vec2::ZERO).any() || sample.cmpgt(Vec2::ONE).any() {
            return;
        }
        let rgb = bilinear(image, sample);
        let alpha = (rgb.w * unmasked).round() as u8;
        let dst = &mut texels[index];
        if alpha > dst[3] && !depth.occluded(point, face) {
            *dst = [rgb.x.round() as u8, rgb.y.round() as u8, rgb.z.round() as u8, alpha];
        }
    })?;
    let padding = pad_gutter(&mut texels, &occupied, size);
    Some(StencilPixels { rgba: texels, padding })
}

fn visit_projected_texels(
    view: Mat4,
    surfaces: &[Surface],
    raster: UvRaster<'_>,
    cancelled: &AtomicBool,
    mut sample: impl FnMut(usize, Vec3, f32, &DepthIndex, usize),
) -> Option<Vec<bool>> {
    let UvRaster { uv, masks, size } = raster;
    let mut depth = DepthIndex::new();
    let mut target = vec![None; uv.len()];
    for (surface, mesh) in surfaces.iter().enumerate() {
        let clip: Vec<_> = mesh.positions.iter().map(|&pos| view * pos.extend(1.0)).collect();
        for (face, &vertices) in mesh.triangles.iter().enumerate() {
            if face % 256 == 0 && cancelled.load(Ordering::Relaxed) {
                return None;
            }
            if mesh.hidden[face] {
                continue;
            }
            let points = vertices.map(|v| clip[v as usize]);
            let front = index_triangle(&mut depth, points, (surface == 0).then_some(face));
            if surface == 0 && front {
                target[face] = Some(points);
            }
        }
    }
    let mut occupied = vec![false; size[0] as usize * size[1] as usize];
    for (face, &corners) in uv.iter().enumerate() {
        if face % 256 == 0 && cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let mask = Vec3::from_array(surfaces[0].triangles[face].map(|v| masks[v as usize]));
        texture_raster::visit_triangle(size, corners, cancelled, |index, weight| {
            occupied[index] = true;
            let Some(clip) = target[face] else { return };
            let unmasked = (1.0 - mask.dot(weight)).clamp(0.0, 1.0);
            let point = clip[0] * weight.x + clip[1] * weight.y + clip[2] * weight.z;
            if unmasked <= 0.0 || point.w <= 0.0 || point.z < 0.0 || point.z > point.w {
                return;
            }
            let point = screen(point);
            if !point.is_finite() || point.truncate().cmplt(Vec2::ZERO).any() || point.truncate().cmpgt(Vec2::ONE).any()
            {
                return;
            }
            sample(index, point, unmasked, &depth, face);
        })?;
    }
    Some(occupied)
}

fn pad_gutter(texels: &mut [[u8; 4]], occupied: &[bool], size: [u32; 2]) -> Vec<u8> {
    let mut padding = vec![0; texels.len()];
    texture_raster::pad_gutter(size, occupied, |from, to, direction| {
        if texels[from][3] == 0 {
            return false;
        }
        texels[to] = texels[from];
        padding[from] |= 1 << direction;
        true
    });
    padding
}

fn bilinear(image: &ReferenceImage, uv: Vec2) -> Vec4 {
    let [w, h] = image.size;
    let max = Vec2::new(w as f32 - 1.0, h as f32 - 1.0);
    let at = (uv * (max + Vec2::ONE) - Vec2::splat(0.5)).clamp(Vec2::ZERO, max);
    let [x, y] = at.as_uvec2().to_array();
    let sample = |x: u32, y: u32| {
        let [r, g, b, a] = image.pixels.as_chunks::<4>().0[(y * w + x) as usize].map(f32::from);
        Vec4::new(r * a, g * a, b * a, a)
    };
    let next_x = (x + 1).min(w - 1);
    let next_y = (y + 1).min(h - 1);
    let f = at.fract();
    let rgba = sample(x, y).lerp(sample(next_x, y), f.x).lerp(sample(x, next_y).lerp(sample(next_x, next_y), f.x), f.y);
    if rgba.w > 0.0 { (rgba.truncate() / rgba.w).extend(rgba.w) } else { Vec4::ZERO }
}

#[cfg(test)]
pub(crate) fn test_image(pixel: [u8; 4]) -> ReferenceImage {
    ReferenceImage {
        size: [1, 1],
        pixels: pixel.into(),
        placement: oxy_doc::ReferencePlacement {
            name: "Test stencil".into(),
            axis: oxy_doc::ReferenceAxis::Front,
            center: Vec3::ZERO,
            width: 1.0,
            opacity: 1.0,
            visible: true,
            all_views: false,
            overlay: false,
            quarter_turns: 0,
            fine_rotation: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stencil_image_channels_keep_grayscale_and_sample_packed_bytes() {
        for channel in ImageChannel::ALL {
            assert_eq!(channel.value([123, 123, 123, 0]), 123);
        }
        let pixel = [24, 120, 232, 80];
        assert_eq!(ImageChannel::ALL.map(|channel| channel.value(pixel)), [108, 24, 120, 232]);
        let target = MaterialTarget { channel: MaterialChannel::Roughness, input: ImageChannel::Green };
        assert_eq!(target.blend([0, 0], pixel, 0.5), [120, 40]);
        assert_eq!(target.blend([127, 200], [24, 120, 232, 0], 1.0), [127, 200]);
    }

    fn quad(x: [f32; 2], z: f32) -> Surface {
        Surface {
            positions: vec![
                Vec3::new(x[0], -0.9, z),
                Vec3::new(x[1], -0.9, z),
                Vec3::new(x[1], 0.9, z),
                Vec3::new(x[0], 0.9, z),
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            hidden: vec![false; 2],
        }
    }

    #[test]
    fn projection_rejects_occluded_back_facing_hidden_and_masked_texels() {
        let mut surfaces = [quad([-0.9, 0.9], 0.5), quad([0.0, 0.9], 0.2)];
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::ONE], [Vec2::ZERO, Vec2::ONE, Vec2::Y]];
        let image = test_image([12, 74, 210, 255]);
        let sample = |surfaces: &[Surface], masks: &[f32]| {
            project(
                Mat4::IDENTITY,
                surfaces,
                UvRaster { uv: &uv, masks, size: [4, 4] },
                (Vec2::splat(0.5), Mat2::IDENTITY),
                &image,
                &AtomicBool::new(false),
            )
            .unwrap()
            .rgba
        };
        let projected = sample(&surfaces, &[0.0; 4]);
        assert_eq!(projected[4], [12, 74, 210, 255]);
        assert_eq!(projected[7], [0; 4], "a closer piece blocks the camera ray");
        surfaces[1].hidden.fill(true);
        let projected = sample(&surfaces, &[0.5; 4]);
        assert_eq!(projected[7], [12, 74, 210, 128]);
        assert!(sample(&surfaces, &[1.0; 4]).iter().all(|p| p[3] == 0));

        surfaces[0].hidden[0] = true;
        let projected = sample(&surfaces, &[0.0; 4]);
        assert_eq!(projected[4], [12, 74, 210, 255]);
        assert_eq!(projected[7], [0; 4], "hidden triangles never receive the image");
        surfaces[0].triangles[1].swap(1, 2);
        assert!(sample(&surfaces, &[0.0; 4]).iter().all(|p| p[3] == 0));
    }

    #[test]
    fn foreground_triangle_crossing_near_plane_still_occludes() {
        let mut index = DepthIndex::new();
        let triangle =
            [Vec4::new(-1.0, -1.0, -0.5, 1.0), Vec4::new(1.0, -1.0, 0.5, 1.0), Vec4::new(1.0, 1.0, 0.5, 1.0)];
        assert!(index_triangle(&mut index, triangle, None));
        assert!(index.occluded(Vec3::new(0.75, 0.75, 0.75), 0));
        assert!(!index.occluded(Vec3::new(0.25, 0.875, 0.75), 0));
    }

    #[test]
    fn padding_expands_into_gutter_texels_and_respects_other_charts() {
        let painted = [25, 75, 220, 255];
        let mut rgba = vec![[0; 4]; 5];
        rgba[2] = painted;
        let padding = pad_gutter(&mut rgba, &[true, false, true, true, false], [5, 1]);
        assert_eq!(rgba, vec![[0; 4], painted, painted, [0; 4], [0; 4]]);
        let ink = StencilPixels { rgba, padding };
        let mut coverage = [0.0, 0.0, 0.75, 0.0, 0.0];
        let mut touched = vec![2];
        ink.extend_dab(5, &mut coverage, &mut touched);
        assert_eq!(coverage, [0.0, 0.75, 0.75, 0.0, 0.0]);
        assert_eq!(touched, [2, 1]);
    }

    #[test]
    fn bilinear_filter_ignores_color_under_transparent_pixels() {
        let mut image = test_image([0; 4]);
        image.size = [2, 1];
        image.pixels = [255, 0, 0, 255, 0, 0, 255, 0].into();
        assert_eq!(bilinear(&image, Vec2::splat(0.5)), Vec4::new(255.0, 0.0, 0.0, 127.5));
    }
}
