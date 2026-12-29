//! Paint and composite material layers on the active piece's existing UVs.

use crate::editor::{Drag, Editor};
use crate::texture_retouch::{self, Tool};
use crate::texture_stencil::{self, MaterialTarget, StencilPixels};
use crate::workspace::Workspace;
use glam::{Vec2, Vec3};
use oxy_mesh::render_material::{
    BaseColorLayerSource, BaseColorLayers, MAX_TEXTURE_PAINT_TRIANGLES, MaterialChannel, MaterialLayerBase,
    MaterialLayerSource, RenderTexture, RenderTextures,
};
use oxy_mesh::{Mesh, RayHit};
use oxy_render::BaseColorPreview;
use oxy_sculpt::BrushKind;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const NEW_MAP_SIZE: [u32; 2] = [1024; 2];
static PREVIEW_REVISION: AtomicU64 = AtomicU64::new(0);

pub struct Stroke {
    target: (u64, u64, u64),
    stack: BaseColorLayers,
    rgb: Option<Vec<u8>>,
    material_rgb: Option<Vec<u8>>,
    coverage: Vec<f32>,
    touched: Vec<usize>,
    last: Option<Vec2>,
    ink: Ink,
    revision: u64,
}

enum Ink {
    Color(Vec3),
    Material(MaterialChannel, u8),
    Mask(MaskMode),
    Stencil { pixels: Arc<StencilPixels>, material: Option<MaterialTarget> },
    Clone { source: RenderTexture, offset: [i32; 2] },
    Blur(Arc<[u8]>),
}

impl Ink {
    fn material_channel(&self) -> Option<MaterialChannel> {
        match self {
            Self::Material(channel, _) => Some(*channel),
            Self::Stencil { material: Some(target), .. } => Some(target.channel),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaskMode {
    Hide,
    Reveal,
}

impl MaskMode {
    fn value(self) -> f32 {
        match self {
            Self::Hide => 0.0,
            Self::Reveal => 255.0,
        }
    }
}

pub(crate) struct MaterialBrush {
    pub channel: Option<MaterialChannel>,
    values: [f32; 2],
}

impl Default for MaterialBrush {
    fn default() -> Self {
        Self { channel: None, values: [0.5, 1.0] }
    }
}

impl MaterialBrush {
    pub(crate) fn value(&self, channel: MaterialChannel) -> u8 {
        (self.values[channel.index()] * 255.0).round() as u8
    }
}

fn channel_label(channel: MaterialChannel) -> &'static str {
    match channel {
        MaterialChannel::Roughness => "Roughness",
        MaterialChannel::Metallic => "Metallic",
    }
}

pub(crate) fn material_base(piece: &oxy_doc::Piece) -> MaterialLayerBase {
    MaterialLayerBase {
        values: [piece.render_material.roughness, piece.render_material.metallic]
            .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8),
        map: piece.render_textures.metallic_roughness.clone(),
    }
}

pub(crate) struct MaskTool {
    target: (u64, u64, usize, u64),
    mode: MaskMode,
}

struct Dab {
    center: Vec3,
    direction: Vec3,
    radius: f32,
    strength: f32,
}

impl Stroke {
    fn paint(&mut self, mesh: &Mesh, dab: &Dab) {
        for chunk in mesh.chunks_in_sphere(dab.center, dab.radius) {
            for face in mesh.chunks[chunk as usize].triangles.clone() {
                let face = face as usize;
                if !mesh.hidden()[face] {
                    self.face(mesh, face, dab);
                }
            }
        }
        if self.touched.is_empty() {
            return;
        }
        let layer = &mut self.stack.layers[self.stack.selected];
        match &self.ink {
            Ink::Color(color) => {
                let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
                    unreachable!("a color stroke starts on a paint layer");
                };
                let color = color.to_array();
                write_texels(
                    Arc::make_mut(rgba).as_chunks_mut::<4>().0,
                    &mut self.coverage,
                    &mut self.touched,
                    |_, dst, weight| blend_color(dst, color, weight),
                );
            }
            Ink::Material(channel, value) => {
                let Some(MaterialLayerSource::Paint(pixels)) = &mut layer.material[channel.index()] else {
                    unreachable!("a material stroke starts on a Paint layer");
                };
                write_texels(
                    Arc::make_mut(pixels).as_chunks_mut::<2>().0,
                    &mut self.coverage,
                    &mut self.touched,
                    |_, dst, weight| blend_material(dst, *value, weight),
                );
            }
            Ink::Mask(mode) => {
                let mask = layer.mask.as_mut().expect("a mask stroke starts on an existing mask");
                let target = mode.value();
                write_texels(Arc::make_mut(mask), &mut self.coverage, &mut self.touched, |_, dst, weight| {
                    (f32::from(dst) + (target - f32::from(dst)) * weight).round() as u8
                });
            }
            Ink::Clone { source, offset } => {
                let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
                    unreachable!("a clone stroke starts on a paint layer");
                };
                write_texels(
                    Arc::make_mut(rgba).as_chunks_mut::<4>().0,
                    &mut self.coverage,
                    &mut self.touched,
                    |index, dst, weight| {
                        texture_retouch::clone_color(source, index, *offset)
                            .map_or(dst, |color| blend_color(dst, color, weight))
                    },
                );
            }
            Ink::Blur(source) => {
                let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
                    unreachable!("a blur stroke starts on a paint layer");
                };
                let pixels = source.as_chunks::<4>().0;
                let size = self.stack.size;
                write_texels(
                    Arc::make_mut(rgba).as_chunks_mut::<4>().0,
                    &mut self.coverage,
                    &mut self.touched,
                    |index, dst, weight| texture_retouch::blur_color(pixels, size, index, weight, dst),
                );
            }
            Ink::Stencil { pixels, material } => {
                pixels.extend_dab(self.stack.size[0] as usize, &mut self.coverage, &mut self.touched);
                if let Some(target) = material {
                    let Some(MaterialLayerSource::Paint(values)) = &mut layer.material[target.channel.index()] else {
                        unreachable!("a stencil stroke starts on a paint layer");
                    };
                    write_texels(
                        Arc::make_mut(values).as_chunks_mut::<2>().0,
                        &mut self.coverage,
                        &mut self.touched,
                        |index, dst, weight| target.blend(dst, pixels.rgba[index], weight),
                    );
                } else {
                    let BaseColorLayerSource::Paint(rgba) = &mut layer.source else {
                        unreachable!("a stencil stroke starts on a paint layer");
                    };
                    write_texels(
                        Arc::make_mut(rgba).as_chunks_mut::<4>().0,
                        &mut self.coverage,
                        &mut self.touched,
                        |index, dst, weight| texture_stencil::blend_stencil_color(dst, pixels.rgba[index], weight),
                    );
                }
            }
        }
        if !self.touched.is_empty() {
            for index in self.touched.drain(..) {
                if let Some(rgb) = &mut self.rgb {
                    rgb.as_chunks_mut::<3>().0[index] = self.stack.pixel(index);
                }
                if let (Some(rgb), Some(base)) = (&mut self.material_rgb, &self.stack.material_base) {
                    rgb.as_chunks_mut::<3>().0[index] = self.stack.material_pixel(index, base);
                }
            }
            self.revision = preview_revision();
        }
    }

    fn face(&mut self, mesh: &Mesh, face: usize, dab: &Dab) {
        let indices = mesh.triangles[face].map(|i| i as usize);
        let [a, b, c] = indices.map(|i| mesh.positions[i]);
        let (ab, ac) = (b - a, c - a);
        let normal = ab.cross(ac);
        let area_sq = normal.length_squared();
        if area_sq <= 1e-24 || normal.dot(dab.direction) >= 0.0 {
            return;
        }
        let offset = dab.center - a;
        let radius_sq = dab.radius * dab.radius;
        let plane_dist = offset.dot(normal);
        if plane_dist * plane_dist >= radius_sq * area_sq {
            return;
        }

        let extent = Vec2::new(self.stack.size[0] as f32, self.stack.size[1] as f32);
        let [uv0, uv1, uv2] = mesh.uvs()[face].map(|uv| Vec2::new(uv.x, 1.0 - uv.y) * extent);
        let (e1, e2) = (uv1 - uv0, uv2 - uv0);
        let det = e1.perp_dot(e2);
        if det.abs() < 1e-8 {
            return;
        }

        // Map the brush's world-space bounding disc into texel space. This
        // limits work even when the cursor only covers a corner of a big face.
        let grad_b = ac.cross(normal) / area_sq;
        let grad_c = normal.cross(ab) / area_sq;
        let brush_uv = uv0 + e1 * grad_b.dot(offset) + e2 * grad_c.dot(offset);
        let reach =
            dab.radius * Vec2::new((grad_b * e1.x + grad_c * e2.x).length(), (grad_b * e1.y + grad_c * e2.y).length());
        let lo = (uv0.min(uv1).min(uv2).max(brush_uv - reach) - Vec2::splat(0.5)).ceil().max(Vec2::ZERO);
        let hi = (uv0.max(uv1).max(uv2).min(brush_uv + reach) - Vec2::splat(0.5)).floor().min(extent - Vec2::ONE);
        if lo.x > hi.x || lo.y > hi.y {
            return;
        }
        // Projection already samples the sculpt mask at each texel.
        let mask = if matches!(self.ink, Ink::Stencil { .. }) { [0.0; 3] } else { indices.map(|i| mesh.mask[i]) };
        let inv_det = det.recip();
        for y in lo.y as usize..=hi.y as usize {
            for x in lo.x as usize..=hi.x as usize {
                let uv = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - uv0;
                let v = uv.perp_dot(e2) * inv_det;
                let w = e1.perp_dot(uv) * inv_det;
                let u = 1.0 - v - w;
                if u.min(v).min(w) < 0.0 {
                    continue;
                }
                let distance_sq = (ab * v + ac * w - offset).length_squared();
                if distance_sq >= radius_sq {
                    continue;
                }
                let protected = (mask[0] * u + mask[1] * v + mask[2] * w).clamp(0.0, 1.0);
                let falloff = 1.0 - distance_sq / radius_sq;
                let weight = falloff * falloff * dab.strength * (1.0 - protected);
                let index = y * self.stack.size[0] as usize + x;
                let covered = &mut self.coverage[index];
                if weight > *covered {
                    if *covered == 0.0 {
                        self.touched.push(index);
                    }
                    *covered = weight;
                }
            }
        }
    }
}

fn write_texels<T: Copy + PartialEq>(
    pixels: &mut [T],
    coverage: &mut [f32],
    touched: &mut Vec<usize>,
    blend: impl Fn(usize, T, f32) -> T,
) {
    touched.retain(|&index| {
        let weight = std::mem::replace(&mut coverage[index], 0.0);
        let dst = &mut pixels[index];
        let next = blend(index, *dst, weight);
        let changed = *dst != next;
        *dst = next;
        changed
    });
}

pub(crate) fn preview_revision() -> u64 {
    PREVIEW_REVISION.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

pub(crate) fn blend_color(dst: [u8; 4], color: [f32; 3], weight: f32) -> [u8; 4] {
    if weight == 0.0 {
        return dst;
    }
    let old_alpha = f32::from(dst[3]) / 255.0 * (1.0 - weight);
    let alpha = old_alpha + weight;
    let next_alpha = (alpha * 255.0).round() as u8;
    if next_alpha == 0 {
        return dst;
    }
    let mut next = [0, 0, 0, next_alpha];
    for ((channel, old), add) in next.iter_mut().zip(dst).zip(color) {
        *channel = ((f32::from(old) * old_alpha + add * weight) / alpha).round() as u8;
    }
    next
}

pub(crate) fn blend_material([value, coverage]: [u8; 2], target: u8, weight: f32) -> [u8; 2] {
    let [value, _, _, alpha] = blend_color([value, 0, 0, coverage], [f32::from(target), 0.0, 0.0], weight);
    [value, alpha]
}

pub(crate) fn paint_uvs(mesh: &Mesh) -> Result<(), &'static str> {
    let uvs = mesh.uvs();
    if uvs.is_empty() {
        return Err("The selected piece needs UVs for texture painting");
    }
    if mesh.triangle_count() > MAX_TEXTURE_PAINT_TRIANGLES {
        return Err("Use a piece with 500,000 triangles or fewer for texture painting");
    }
    if !uvs.iter().flatten().all(|uv| uv.is_finite() && uv.cmpge(Vec2::ZERO).all() && uv.cmple(Vec2::ONE).all()) {
        return Err("Texture painting uses UVs within a single 0–1 tile");
    }
    Ok(())
}

fn stack_for_stroke(textures: &RenderTextures) -> Result<BaseColorLayers, &'static str> {
    let mut stack = editable_stack(textures);
    if stack.layers.is_empty() {
        if !stack.add(None) {
            return Err("This texture is too large to add a paint layer");
        }
        stack.layers[stack.selected].color_enabled = false;
    }
    Ok(stack)
}

pub(crate) fn paint_stack(textures: &RenderTextures, mesh: &Mesh) -> Result<BaseColorLayers, &'static str> {
    paint_uvs(mesh)?;
    let stack = stack_for_stroke(textures)?;
    if !visible_paint_layer(&stack) {
        return Err("Select a visible Paint layer for projection");
    }
    Ok(stack)
}

fn visible_paint_layer(stack: &BaseColorLayers) -> bool {
    let layer = &stack.layers[stack.selected];
    layer.visible && matches!(layer.source, BaseColorLayerSource::Paint(_))
}

impl Editor {
    fn texture_mask_target(&self) -> Option<(u64, u64, usize, u64)> {
        let piece = self.scene.try_active()?;
        let stack = piece.render_textures.base_color_layers.as_ref()?;
        stack.layers.get(stack.selected)?.mask.as_ref()?;
        Some((self.id, piece.id, stack.selected, self.history.revision()))
    }

    pub(crate) fn texture_mask_mode(&self) -> Option<MaskMode> {
        self.texture_mask.as_ref().filter(|tool| self.texture_mask_target() == Some(tool.target)).map(|tool| tool.mode)
    }

    pub(crate) fn set_texture_mask_mode(&mut self, mode: Option<MaskMode>) {
        self.texture_mask = mode.zip(self.texture_mask_target()).map(|(mode, target)| MaskTool { target, mode });
        if self.texture_mask.is_some() {
            self.texture_retouch.tool = Tool::Paint;
            self.texture_stencil.open = false;
            self.texture_stencil.cancel();
        }
    }

    pub(crate) fn texture_mask_hint(&self) -> Option<&'static str> {
        if !self.texture_paint_active() || self.brush_roles().ctrl {
            return None;
        }
        match self.texture_mask_mode()? {
            MaskMode::Hide => Some("Layer mask · drag to hide paint"),
            MaskMode::Reveal => Some("Layer mask · drag to reveal paint"),
        }
    }

    pub(crate) fn texture_paint_active(&self) -> bool {
        self.texture_paint
            && self.layout == crate::settings::UiLayout::Workspaces
            && self.workspace.selected == Workspace::Paint
            && self.workspace.addon().is_none()
    }

    fn texture_hit(&self, position: Vec2) -> Option<(RayHit, Vec3)> {
        let (origin, direction) = self.camera.ray(self.canvas_local(position), self.canvas_size());
        let (index, hit) = self.pick_piece(origin, direction)?;
        (index == self.scene.active_index() && hit.normal.dot(direction) < 0.0).then_some((hit, direction))
    }

    pub(crate) fn begin_texture_paint(&mut self, position: Vec2) -> bool {
        let Some((hit, direction)) = self.texture_hit(position) else { return false };
        if crate::texture_projection::press(self, position) {
            return true;
        }
        if crate::texture_bake::click(self, hit.triangle) {
            return true;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the current job to finish before painting".into();
            return true;
        }
        let stencil = self.texture_stencil.owns_brush(self.id);
        if !stencil && self.retouch_pick(hit) {
            return true;
        }
        let piece = self.scene.active();
        if !stencil && self.texture_retouch.tool == Tool::Blur && piece.render_textures.base_color_layers.is_none() {
            self.status = "Paint on a layer before using Blur".into();
            return true;
        }
        let stack = if stencil {
            // The prepared projection already validated this mesh's UVs.
            stack_for_stroke(&piece.render_textures)
        } else {
            paint_uvs(&piece.mesh).and_then(|()| stack_for_stroke(&piece.render_textures))
        };
        let mut stack = match stack {
            Ok(stack) => stack,
            Err(reason) => {
                self.status = reason.into();
                return true;
            }
        };
        let had_material = stack.has_material_channels();
        let layer = &stack.layers[stack.selected];
        let ink = if stencil {
            let Some((pixels, material)) = texture_stencil::brush_ink(self) else { return true };
            Ink::Stencil { pixels, material }
        } else if let Some(mode) = self.texture_mask_mode() {
            if !layer.visible {
                self.status = "Show the selected layer before painting its mask".into();
                return true;
            }
            Ink::Mask(mode)
        } else if let Some(channel) = self.material_brush.channel {
            if !visible_paint_layer(&stack) {
                self.status = "Select a visible Paint layer for this tool".into();
                return true;
            }
            Ink::Material(channel, self.material_brush.value(channel))
        } else {
            let BaseColorLayerSource::Paint(rgba) = &layer.source else {
                self.status = "Select a visible Paint layer for this tool".into();
                return true;
            };
            match self.texture_retouch.tool {
                Tool::Clone => {
                    let Some(source) = piece.render_textures.base_color.as_ref().filter(|map| map.valid()) else {
                        self.status = "Paint a base color texture or load a map before cloning".into();
                        return true;
                    };
                    let Some(offset) = self.texture_retouch.clone_offset(self.id, piece, hit, source.size) else {
                        self.status = "Start the clone stroke on the piece's UV tile".into();
                        return true;
                    };
                    Ink::Clone { source: source.clone(), offset }
                }
                Tool::Blur => Ink::Blur(Arc::clone(rgba)),
                Tool::Paint => Ink::Color(self.paint_color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0),
                Tool::Eyedropper => unreachable!("the eyedropper handles the press before starting a stroke"),
            }
        };
        if !stack.layers[stack.selected].visible {
            self.status = "Select a visible Paint layer for this tool".into();
            return true;
        }
        let channel = ink.material_channel();
        if let Some(channel) = channel
            && !stack.enable_material_channel(channel, 0, material_base(piece))
        {
            self.status = "This piece has reached its texture layer memory limit".into();
            return true;
        }
        if matches!(ink, Ink::Color(_) | Ink::Clone { .. } | Ink::Stencil { material: None, .. }) {
            stack.layers[stack.selected].color_enabled = true;
        }
        let bytes = RenderTexture::byte_count(stack.size).expect("valid texture size");
        let material_rgb =
            (stack.has_material_channels() && (channel.is_some() || matches!(ink, Ink::Mask(_)))).then(|| {
                if had_material && let Some(map) = &piece.render_textures.metallic_roughness {
                    return map.rgb.to_vec();
                }
                // A new channel starts transparent. A uniform material base
                // can seed its preview without running the full compositor.
                if !had_material
                    && let Some(base) = &stack.material_base
                    && base.map.is_none()
                {
                    let [roughness, metallic] = base.values;
                    return [255, roughness, metallic].repeat(bytes / 3);
                }
                stack.composite_material().expect("a material layer has a flattened map").rgb.to_vec()
            });
        let rgb = (channel.is_none() && stack.has_color()).then(|| {
            piece
                .render_textures
                .base_color
                .as_ref()
                .filter(|map| map.valid())
                .map_or_else(|| vec![255; bytes], |map| map.rgb.to_vec())
        });
        let mut stroke = Stroke {
            target: (self.id, piece.id, self.history.revision()),
            stack,
            coverage: vec![0.0; bytes / 3],
            rgb,
            material_rgb,
            touched: Vec::new(),
            last: Some(position),
            ink,
            revision: 0,
        };
        stroke.paint(&piece.mesh, &self.texture_dab(hit, direction));
        self.drag = Drag::TexturePaint(Box::new(stroke));
        true
    }

    fn retouch_pick(&mut self, hit: RayHit) -> bool {
        let document = self.id;
        let piece = self.documents[self.active_document].scene.active();
        match self.texture_retouch.tool {
            Tool::Eyedropper => {
                let color = piece
                    .render_textures
                    .base_color
                    .as_ref()
                    .filter(|map| map.valid())
                    .and_then(|map| texture_retouch::eyedropper(&piece.mesh, hit, map));
                if let Some(color) = color {
                    self.paint_color = color;
                    self.texture_retouch.tool = Tool::Paint;
                    self.status = "Picked base color".into();
                } else {
                    self.status = "Pick a point on the active piece's base color texture".into();
                }
                true
            }
            Tool::Clone if !self.texture_retouch.has_source(document, piece) => {
                if piece.render_textures.base_color.as_ref().is_some_and(RenderTexture::valid)
                    && self.texture_retouch.pick_clone_source(document, piece, hit)
                {
                    self.status = "Clone source set".into();
                } else {
                    self.status = "Pick a clone source on the active piece's base color texture".into();
                }
                true
            }
            _ => false,
        }
    }

    fn texture_dab(&self, hit: RayHit, direction: Vec3) -> Dab {
        Dab {
            center: hit.point,
            direction,
            radius: self.world_radius(hit.point, self.brush_radius_pt).max(1e-6),
            strength: self.strength(BrushKind::Paint).clamp(0.0, 1.0),
        }
    }

    fn texture_target_matches(&self, stroke: &Stroke) -> bool {
        self.scene.try_active().is_some_and(|piece| (self.id, piece.id, self.history.revision()) == stroke.target)
    }

    pub(crate) fn move_texture_paint(&mut self, position: Vec2) -> bool {
        let Drag::TexturePaint(mut stroke) = std::mem::replace(&mut self.drag, Drag::None) else { return false };
        if !self.texture_target_matches(&stroke) {
            return true;
        }
        if !self.pointer_in_canvas() {
            stroke.last = None;
            self.drag = Drag::TexturePaint(stroke);
            return true;
        }
        let last = stroke.last.unwrap_or(position);
        let step = (self.brush_radius_pt * self.pixels_per_point * 0.35).max(2.0);
        let count = (last.distance(position) / step).ceil().clamp(1.0, 32.0) as usize;
        for sample in 1..=count {
            if let Some((hit, direction)) = self.texture_hit(last.lerp(position, sample as f32 / count as f32)) {
                stroke.paint(&self.scene.active().mesh, &self.texture_dab(hit, direction));
            }
        }
        stroke.last = Some(position);
        self.drag = Drag::TexturePaint(stroke);
        true
    }

    pub(crate) fn finish_texture_paint(&mut self, cancel: bool) {
        let Drag::TexturePaint(stroke) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        if cancel || stroke.revision == 0 || !self.texture_target_matches(&stroke) {
            return;
        }
        let label = match stroke.ink {
            Ink::Color(_) => "Paint base color texture",
            Ink::Material(MaterialChannel::Roughness, _) => "Paint roughness",
            Ink::Material(MaterialChannel::Metallic, _) => "Paint metallic",
            Ink::Mask(_) => "Paint texture layer mask",
            Ink::Stencil { .. } => "Paint through stencil",
            Ink::Clone { .. } => "Clone base color",
            Ink::Blur(_) => "Blur base color",
        };
        let map = stroke.rgb.map(|rgb| RenderTexture { size: stroke.stack.size, rgb: rgb.into() });
        let layer = stroke.stack.selected;
        let material = stroke.material_rgb.map(|rgb| RenderTexture { size: stroke.stack.size, rgb: rgb.into() });
        commit_layers(self, stroke.stack, map, material, label);
        match stroke.ink {
            Ink::Mask(mode) => self.set_texture_mask_mode(Some(mode)),
            Ink::Stencil { .. } => self.texture_stencil.refresh_brush_history(self.history.revision(), layer),
            Ink::Color(_) | Ink::Material(..) | Ink::Clone { .. } | Ink::Blur(_) => {}
        }
    }
}

pub(crate) fn commit_layers(
    ed: &mut Editor,
    stack: BaseColorLayers,
    map: Option<RenderTexture>,
    material: Option<RenderTexture>,
    label: &'static str,
) {
    let piece = ed.scene.active_mut();
    let previous = piece.render_textures.clone();
    if let Some(map) = map.filter(|_| stack.has_color()) {
        piece.render_textures.base_color = Some(map);
    }
    if let Some(material) = material {
        piece.render_textures.metallic_roughness = Some(material);
    }
    piece.render_textures.base_color_layers = Some(Box::new(stack));
    let piece = piece.id;
    ed.history.record(label, oxy_history::Step::RenderTextures { piece, previous });
}

pub(crate) fn live_preview(drag: &Drag, document: u64, piece: u64) -> Option<BaseColorPreview<'_>> {
    let Drag::TexturePaint(stroke) = drag else { return None };
    if stroke.target.0 != document || stroke.target.1 != piece || stroke.revision == 0 {
        return None;
    }
    Some(BaseColorPreview::Stroke {
        size: stroke.stack.size,
        rgb: stroke.rgb.as_deref()?,
        revision: stroke.revision,
        baked_vertex_color: stroke.stack.has_vertex_color_bake(),
    })
}

pub(crate) fn live_material_preview(drag: &Drag, document: u64, piece: u64) -> Option<BaseColorPreview<'_>> {
    let Drag::TexturePaint(stroke) = drag else { return None };
    if stroke.target.0 != document || stroke.target.1 != piece || stroke.revision == 0 {
        return None;
    }
    Some(BaseColorPreview::Stroke {
        size: stroke.stack.size,
        rgb: stroke.material_rgb.as_deref()?,
        revision: stroke.revision,
        baked_vertex_color: false,
    })
}

pub(crate) fn export_png(texture: &RenderTexture, path: &Path) -> Result<(), String> {
    let [w, h] = texture.size;
    let png = crate::snapshot::encode_image(w, h, &texture.rgb, crate::snapshot::Format::Png)?;
    oxy_io::write_atomic(path, &png).map_err(|e| e.to_string())
}

pub(crate) fn editable_stack(textures: &RenderTextures) -> BaseColorLayers {
    textures.base_color_layers.as_deref().filter(|layers| layers.valid()).cloned().unwrap_or_else(|| {
        let base = textures.base_color.as_ref().filter(|map| map.valid()).cloned();
        BaseColorLayers::new(base.as_ref().map_or(NEW_MAP_SIZE, |map| map.size), base)
    })
}

pub(crate) fn edit_layers(ed: &mut Editor, label: &'static str, edit: impl FnOnce(&mut BaseColorLayers) -> bool) {
    let Some(piece) = ed.scene.try_active() else { return };
    let mut stack = editable_stack(&piece.render_textures);
    if !edit(&mut stack) {
        return;
    }
    let piece = ed.scene.active_mut();
    let previous = piece.render_textures.clone();
    if stack.material_base.is_some() {
        piece.render_textures.metallic_roughness = stack.composite_material();
        if !stack.has_material_channels() {
            stack.material_base = None;
        }
    }
    if stack.layers.is_empty() {
        piece.render_textures.base_color = stack.base;
        piece.render_textures.base_color_layers = None;
    } else {
        piece.render_textures.base_color = stack.has_color().then(|| stack.composite());
        piece.render_textures.base_color_layers = Some(Box::new(stack));
    }
    let piece = piece.id;
    ed.history.record(label, oxy_history::Step::RenderTextures { piece, previous });
}

const FILL_LAYER_HINT: &str = "Choose “Add paint” for local changes, or use a mask to reveal the layers below.";

pub(crate) fn layer_controls(ui: &mut egui::Ui, ed: &mut Editor) {
    if ed.projection_paint.is_some() {
        crate::texture_projection::controls(ui, ed);
        return;
    }
    let Some(piece) = ed.scene.try_active() else { return };
    let piece_id = piece.id;
    let has_uvs = piece.mesh.has_uvs();
    let has_map = piece.render_textures.base_color.as_ref().is_some_and(RenderTexture::valid);
    let has_material_map = piece.render_textures.metallic_roughness.as_ref().is_some_and(RenderTexture::valid);
    let color = brush_rgb(ed);
    let stack = editable_stack(&piece.render_textures);
    let enabled = !ed.job_blocks_active();
    let mut selected = stack.selected;
    let mut visibility = None;
    let base = material_base(piece);
    let channel = ed.material_brush.channel;
    if channel.is_none() {
        texture_retouch::controls(ui, ed, has_map && has_uvs);
    }
    ui.separator();
    ui.label("Texture layers");
    for (index, layer) in stack.layers.iter().enumerate().rev() {
        ui.horizontal(|ui| {
            let mut visible = layer.visible;
            if ui
                .add_enabled(enabled, egui::Checkbox::without_text(&mut visible))
                .on_hover_text("Layer visibility")
                .changed()
            {
                visibility = Some((index, visible));
            }
            let kind = match layer.source {
                BaseColorLayerSource::Paint(_) if layer.from_vertex_color => "Vertex bake",
                BaseColorLayerSource::Paint(_) => "Paint",
                BaseColorLayerSource::Fill(_) => "Fill",
            };
            if ui.selectable_label(selected == index, format!("{kind} {}", index + 1)).clicked() {
                selected = index;
            }
            if layer.color_enabled
                && let BaseColorLayerSource::Fill([r, g, b]) = layer.source
            {
                ui.colored_label(egui::Color32::from_rgb(r, g, b), "■");
            }
            for channel in [MaterialChannel::Roughness, MaterialChannel::Metallic] {
                if layer.material[channel.index()].is_some() {
                    ui.small(channel_label(channel));
                }
            }
        });
    }
    if selected != stack.selected
        && let Some(stack) = &mut ed.scene.active_mut().render_textures.base_color_layers
    {
        stack.selected = selected;
        ed.set_texture_mask_mode(None);
    }
    if let Some((index, visible)) = visibility {
        edit_layers(ed, "Texture layer visibility", |stack| {
            stack.layers[index].visible = visible;
            true
        });
    }
    if let Some(layer) = stack.layers.get(selected) {
        let id = ui.scope_id().with(("layer-opacity", ed.id, piece_id, selected, ed.history.revision()));
        let mut opacity = ui.data_mut(|data| data.get_temp::<u8>(id)).unwrap_or(layer.opacity);
        let response = ui.add_enabled(
            enabled,
            egui::Slider::new(&mut opacity, 0..=100).suffix("%").text("Opacity").update_while_editing(false),
        );
        if response.is_pointer_button_down_on() {
            ui.data_mut(|data| data.insert_temp(id, opacity));
        } else {
            ui.data_mut(|data| data.remove::<u8>(id));
            if enabled && opacity != layer.opacity {
                edit_layers(ed, "Texture layer opacity", |stack| {
                    stack.layers[selected].opacity = opacity;
                    true
                });
            }
        }
        selected_layer_actions(ui, ed, &stack, selected, enabled, color);
        if let Some(channel) = channel {
            material_layer_controls(ui, ed, layer, channel, enabled && has_uvs, &base);
        }
        if matches!(layer.source, BaseColorLayerSource::Fill(_)) {
            let action = if channel.is_some() { "Use brush value" } else { "Use brush color" };
            let hint = format!("“{action}” updates the whole fill. {FILL_LAYER_HINT}");
            ui.add(egui::Label::new(hint).wrap());
        }
    }
    if !crate::texture_bake::active(ed) {
        layer_mask_controls(ui, ed, enabled && has_uvs);
    }
    crate::texture_bake::controls(ui, ed, enabled && has_uvs);
    let ed_material_value = channel.map_or(0, |channel| ed.material_brush.value(channel));
    ui.horizontal(|ui| {
        for (label, fill) in [("Add paint", None), ("Add fill", Some(color))] {
            if ui.add_enabled(enabled && has_uvs, egui::Button::new(label)).clicked() {
                let mut added = false;
                edit_layers(ed, "Add texture layer", |stack| {
                    added = stack.add(fill);
                    if added && let Some(channel) = channel {
                        let value = ed_material_value;
                        stack.layers[stack.selected].color_enabled = false;
                        added = stack.enable_material_channel(channel, value, base.clone());
                    }
                    added
                });
                if !added {
                    ed.status = "This piece has reached its texture layer limit".into();
                }
            }
        }
    });
    let material = channel.is_some();
    let (can_export, export_label) = if material {
        (has_material_map, "Export metallic-roughness PNG…")
    } else {
        (has_map, "Export base color PNG…")
    };
    if can_export && ui.button(export_label).clicked() {
        ed.export_paint_texture = Some(material);
    }
    texture_stencil::controls(ui, ed);
}

fn selected_layer_actions(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    stack: &BaseColorLayers,
    selected: usize,
    enabled: bool,
    color: [u8; 3],
) {
    ui.horizontal_wrapped(|ui| {
        for (label, other) in [("Up", selected + 1), ("Down", selected.wrapping_sub(1))] {
            if ui.add_enabled(enabled && other < stack.layers.len(), egui::Button::new(label)).clicked() {
                edit_layers(ed, "Move texture layer", |stack| {
                    stack.layers.swap(selected, other);
                    stack.selected = other;
                    true
                });
            }
        }
        if ui.add_enabled(enabled, egui::Button::new("Remove layer")).clicked() {
            edit_layers(ed, "Remove texture layer", |stack| {
                stack.layers.remove(selected);
                stack.selected = selected.min(stack.layers.len().saturating_sub(1));
                true
            });
        }
        if ed.material_brush.channel.is_none()
            && let BaseColorLayerSource::Fill(fill) = stack.layers[selected].source
            && ui
                .add_enabled(
                    enabled && (fill != color || !stack.layers[selected].color_enabled),
                    egui::Button::new("Use brush color"),
                )
                .on_hover_text("Set this fill layer to the color above")
                .clicked()
        {
            edit_layers(ed, "Texture fill color", |stack| {
                stack.layers[selected].source = BaseColorLayerSource::Fill(color);
                stack.layers[selected].color_enabled = true;
                true
            });
        }
    });
}

fn material_layer_controls(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    layer: &oxy_mesh::render_material::BaseColorLayer,
    channel: MaterialChannel,
    enabled: bool,
    base: &MaterialLayerBase,
) {
    let slot = channel.index();
    let value = ed.material_brush.value(channel);
    let source = &layer.material[slot];
    if matches!(layer.source, BaseColorLayerSource::Fill(_)) {
        let current = match source {
            Some(MaterialLayerSource::Fill(value)) => Some(*value),
            _ => None,
        };
        if let Some(current) = current {
            ui.small(format!("Fill {:.2}", f32::from(current) / 255.0));
        }
        if ui.add_enabled(enabled && current != Some(value), egui::Button::new("Use brush value")).clicked() {
            let mut applied = false;
            edit_layers(ed, "Set material fill", |stack| {
                if !stack.enable_material_channel(channel, value, base.clone()) {
                    return false;
                }
                stack.layers[stack.selected].material[slot] = Some(MaterialLayerSource::Fill(value));
                applied = true;
                true
            });
            if !applied {
                ed.status = "This piece has reached its texture layer memory limit".into();
            }
        }
    }
    if source.is_some() && ui.add_enabled(enabled, egui::Button::new("Remove channel")).clicked() {
        edit_layers(ed, "Remove material channel", |stack| {
            stack.layers[stack.selected].material[slot].take().is_some()
        });
    }
}

fn layer_mask_controls(ui: &mut egui::Ui, ed: &mut Editor, enabled: bool) {
    let Some(stack) = ed.scene.active().render_textures.base_color_layers.as_ref() else { return };
    if stack.layers[stack.selected].mask.is_none() {
        if ui
            .add_enabled(enabled, egui::Button::new("Add mask"))
            .on_hover_text("Brush to hide or reveal parts of this layer")
            .clicked()
        {
            let mut added = false;
            edit_layers(ed, "Add texture layer mask", |stack| {
                added = stack.add_mask();
                added
            });
            if added {
                ed.set_texture_mask_mode(Some(MaskMode::Hide));
            } else {
                ed.status = "This piece has reached its texture layer memory limit".into();
            }
        }
        return;
    }
    let mode = ed.texture_mask_mode();
    ui.horizontal_wrapped(|ui| {
        for (label, next) in
            [("Layer channels", None), ("Hide", Some(MaskMode::Hide)), ("Reveal", Some(MaskMode::Reveal))]
        {
            if ui.add_enabled(enabled, egui::Button::selectable(mode == next, label)).clicked() {
                ed.set_texture_mask_mode(next);
            }
        }
        if ui.add_enabled(enabled, egui::Button::new("Remove mask")).clicked() {
            edit_layers(ed, "Remove texture layer mask", |stack| stack.layers[stack.selected].mask.take().is_some());
            ed.set_texture_mask_mode(None);
        }
    });
}

pub(crate) fn brush_rgb(ed: &Editor) -> [u8; 3] {
    ed.paint_color.to_array().map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    if ui.selectable_value(&mut ed.texture_paint, false, "Vertex color").changed() {
        ed.set_texture_mask_mode(None);
        ed.texture_retouch.tool = Tool::Paint;
    }
    let changed = ui.selectable_value(&mut ed.texture_paint, true, "Texture paint").changed();
    let projection_opened = ed.texture_paint
        && ui.selectable_label(ed.projection_paint.is_some(), "Projection paint").clicked()
        && !crate::texture_projection::cancel(ed);
    if projection_opened {
        ed.show_panels = true;
        ed.projection_paint_requested = true;
    }
    let stencil_opened = ed.texture_paint
        && ui.toggle_value(&mut ed.texture_stencil.open, "Stencil").changed()
        && ed.texture_stencil.open;
    if stencil_opened {
        crate::texture_projection::cancel(ed);
        ed.texture_bake = None;
        ed.set_texture_mask_mode(None);
        ed.texture_retouch.tool = Tool::Paint;
    }
    if ed.texture_paint && (ui.button("Texture layers").clicked() || changed || stencil_opened || projection_opened) {
        use crate::workspace::Panel;
        ed.show_inspector = true;
        ed.workspace.select_tab(&[Panel::Brush, Panel::Stroke, Panel::Alpha, Panel::Symmetry], Some(Panel::Brush));
    }
    ui.separator();
    if !ed.texture_paint {
        crate::ui::vertex_paint_image_controls(ui, ed);
        return;
    }
    let previous = ed.material_brush.channel;
    egui::ComboBox::from_id_salt("texture-channel")
        .selected_text(previous.map_or("Base color", channel_label))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut ed.material_brush.channel, None, "Base color");
            for channel in [MaterialChannel::Roughness, MaterialChannel::Metallic] {
                ui.selectable_value(&mut ed.material_brush.channel, Some(channel), channel_label(channel));
            }
        });
    if previous != ed.material_brush.channel {
        ed.set_texture_mask_mode(None);
        ed.texture_retouch.tool = Tool::Paint;
        ed.texture_stencil.cancel();
    }
    if let Some(channel) = ed.material_brush.channel {
        ui.spacing_mut().slider_width = 36.0;
        ui.add_enabled(
            !ed.texture_stencil.owns_brush(ed.id),
            egui::Slider::new(&mut ed.material_brush.values[channel.index()], 0.0..=1.0).text("Value").max_decimals(2),
        )
        .on_disabled_hover_text("The stencil image supplies the material value.")
        .on_hover_text(match channel {
            MaterialChannel::Roughness => "0 is smooth and glossy. 1 is rough and matte.",
            MaterialChannel::Metallic => "0 is dielectric. 1 is fully metallic.",
        });
    } else {
        let mut color = brush_rgb(ed);
        if ui.color_edit_button_srgb(&mut color).changed() {
            ed.paint_color = Vec3::from_array(color.map(|c| f32::from(c) / 255.0));
        }
    }
    ui.spacing_mut().slider_width = 36.0;
    ui.add(egui::Slider::new(&mut ed.brush_radius_pt, 2.0..=250.0).text("Size").clamping(egui::SliderClamping::Edits));
    ui.add(egui::Slider::new(ed.strength_mut(BrushKind::Paint), 0.0..=1.0).text("Strength"));
    if !ed.scene.try_active().is_some_and(|p| p.mesh.has_uvs()) {
        ui.small("Select a piece with UVs.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_layer_hint_only_appears_for_the_selected_fill() {
        let mut ed = Editor::for_tests();
        let mut layers = BaseColorLayers::new([4, 4], None);
        assert!(layers.add(Some([125, 125, 125])));
        assert!(layers.add(None));
        ed.scene.active_mut().render_textures.base_color_layers = Some(Box::new(layers));
        for (selected, channel, action) in [
            (0, None, Some("Use brush color")),
            (0, Some(MaterialChannel::Metallic), Some("Use brush value")),
            (1, Some(MaterialChannel::Metallic), None),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ed.material_brush.channel = channel;
            ed.scene.active_mut().render_textures.base_color_layers.as_mut().unwrap().selected = selected;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(240.0);
                layer_controls(ui, &mut ed);
            });
            output.textures_delta.clear();
            let update = output.platform_output.accesskit_update.expect("accessibility tree");
            let hint =
                update.nodes.iter().filter_map(|(_, node)| node.value()).find(|text| text.contains(FILL_LAYER_HINT));
            assert_eq!(
                hint,
                action.map(|action| format!("“{action}” updates the whole fill. {FILL_LAYER_HINT}")).as_deref()
            );
        }
    }
}
