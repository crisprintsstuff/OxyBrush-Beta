//! Paint one RGB base color map on the active piece's existing UVs.

use crate::editor::{Drag, Editor};
use crate::workspace::Workspace;
use glam::{Vec2, Vec3};
use oxy_mesh::render_material::{MAX_TEXTURE_PAINT_TRIANGLES, RenderTexture};
use oxy_mesh::{Mesh, RayHit};
use oxy_render::BaseColorPreview;
use oxy_sculpt::BrushKind;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const NEW_MAP_SIZE: [u32; 2] = [1024; 2];
static PREVIEW_REVISION: AtomicU64 = AtomicU64::new(0);

pub struct Stroke {
    target: (u64, u64, u64),
    size: [u32; 2],
    rgb: Vec<u8>,
    coverage: Vec<f32>,
    touched: Vec<usize>,
    last: Option<Vec2>,
    color: Vec3,
    revision: u64,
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
        let mut changed = false;
        for index in self.touched.drain(..) {
            let weight = std::mem::replace(&mut self.coverage[index], 0.0);
            let dst = &mut self.rgb[index * 3..][..3];
            for (channel, add) in dst.iter_mut().zip(self.color.to_array()) {
                let old = f32::from(*channel);
                let new = (old + (add - old) * weight).round() as u8;
                changed |= new != *channel;
                *channel = new;
            }
        }
        if changed {
            self.revision = PREVIEW_REVISION.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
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

        let extent = Vec2::new(self.size[0] as f32, self.size[1] as f32);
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
        let mask = indices.map(|i| mesh.mask[i]);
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
                let index = y * self.size[0] as usize + x;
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

impl Editor {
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
        if self.job_blocks_active() {
            self.status = "Wait for the current job to finish before painting".into();
            return true;
        }
        let piece = self.scene.active();
        let uvs = piece.mesh.uvs();
        if uvs.is_empty() {
            self.status = "The selected piece needs UVs for texture painting".into();
            return true;
        }
        if piece.mesh.triangle_count() > MAX_TEXTURE_PAINT_TRIANGLES {
            self.status = "Use a piece with 500,000 triangles or fewer for texture painting".into();
            return true;
        }
        if !uvs.iter().flatten().all(|uv| uv.is_finite() && uv.cmpge(Vec2::ZERO).all() && uv.cmple(Vec2::ONE).all()) {
            self.status = "Texture painting uses UVs within a single 0–1 tile".into();
            return true;
        }
        let (size, rgb) = piece.render_textures.base_color.as_ref().filter(|map| map.valid()).map_or_else(
            || (NEW_MAP_SIZE, vec![255; (NEW_MAP_SIZE[0] * NEW_MAP_SIZE[1] * 3) as usize]),
            |map| (map.size, map.rgb.to_vec()),
        );
        let mut stroke = Stroke {
            target: (self.id, piece.id, self.history.revision()),
            size,
            coverage: vec![0.0; rgb.len() / 3],
            rgb,
            touched: Vec::new(),
            last: Some(position),
            color: self.paint_color.clamp(Vec3::ZERO, Vec3::ONE) * 255.0,
            revision: 0,
        };
        stroke.paint(&piece.mesh, &self.texture_dab(hit, direction));
        self.drag = Drag::TexturePaint(Box::new(stroke));
        true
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
        let piece = self.scene.active_mut();
        let previous = piece.render_textures.clone();
        piece.render_textures.base_color = Some(RenderTexture { size: stroke.size, rgb: stroke.rgb.into() });
        let piece = piece.id;
        self.history.record("Paint base color texture", oxy_history::Step::RenderTextures { piece, previous });
    }
}

pub(crate) fn live_preview(drag: &Drag, document: u64, piece: u64) -> Option<BaseColorPreview<'_>> {
    let Drag::TexturePaint(stroke) = drag else { return None };
    (stroke.target.0 == document && stroke.target.1 == piece && stroke.revision != 0)
        .then_some(BaseColorPreview::Stroke { size: stroke.size, rgb: &stroke.rgb, revision: stroke.revision })
}

pub(crate) fn export_png(texture: &RenderTexture, path: &Path) -> Result<(), String> {
    let [w, h] = texture.size;
    let png = crate::snapshot::encode_image(w, h, &texture.rgb, crate::snapshot::Format::Png)?;
    oxy_io::write_atomic(path, &png).map_err(|e| e.to_string())
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    ui.selectable_value(&mut ed.texture_paint, false, "Vertex color");
    ui.selectable_value(&mut ed.texture_paint, true, "Base color texture");
    ui.separator();
    if !ed.texture_paint {
        return;
    }
    let mut color = ed.paint_color.to_array().map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    if ui.color_edit_button_srgb(&mut color).changed() {
        ed.paint_color = Vec3::from_array(color.map(|c| f32::from(c) / 255.0));
    }
    ui.spacing_mut().slider_width = 70.0;
    ui.add(egui::Slider::new(&mut ed.brush_radius_pt, 2.0..=250.0).text("Size").clamping(egui::SliderClamping::Edits));
    ui.add(egui::Slider::new(ed.strength_mut(BrushKind::Paint), 0.0..=1.0).text("Strength"));
    let piece = ed.scene.try_active();
    let has_map = piece.is_some_and(|p| p.render_textures.base_color.is_some());
    let has_uvs = piece.is_some_and(|p| p.mesh.has_uvs());
    if ui.add_enabled(has_map, egui::Button::new("Export base color PNG…")).clicked() {
        ed.export_base_color = true;
    }
    if !has_uvs {
        ui.small("Select a piece with UVs.");
    } else if !has_map {
        ui.small("Paint to create a 1024 × 1024 map.");
    }
}
