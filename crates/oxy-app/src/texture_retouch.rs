//! Retouching tools for the active piece's editable base color texture.

use crate::editor::Editor;
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::render_material::RenderTexture;
use oxy_mesh::{Mesh, RayHit};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Paint,
    Eyedropper,
    Clone,
    Blur,
}

#[derive(Default)]
pub(crate) struct Retouch {
    pub(crate) tool: Tool,
    source: Option<CloneSource>,
}

struct CloneSource {
    document: u64,
    piece: u64,
    topology: u64,
    uv: u64,
    face: usize,
    weights: Vec3,
}

impl Retouch {
    pub(crate) fn clone_offset(&self, document: u64, piece: &Piece, hit: RayHit, size: [u32; 2]) -> Option<[i32; 2]> {
        let source = self.source_for(document, piece)?;
        let from = texel(&piece.mesh, source.face, source.weights, size)?;
        let to = hit_texel(&piece.mesh, hit, size)?;
        Some((from - to).round().as_ivec2().to_array())
    }

    fn source_for(&self, document: u64, piece: &Piece) -> Option<&CloneSource> {
        let source = self.source.as_ref()?;
        let mesh = &piece.mesh;
        (piece.visible
            && (document, piece.id, mesh.topology_version(), mesh.uv_version())
                == (source.document, source.piece, source.topology, source.uv)
            && mesh.hidden().get(source.face) == Some(&false))
        .then_some(source)
    }

    pub(crate) fn pick_clone_source(&mut self, document: u64, piece: &Piece, hit: RayHit) -> bool {
        let mesh = &piece.mesh;
        let face = hit.triangle as usize;
        let Some(weights) = hit_weights(mesh, hit) else { return false };
        if texel(mesh, face, weights, [1, 1]).is_none() {
            return false;
        }
        self.source = Some(CloneSource {
            document,
            piece: piece.id,
            topology: mesh.topology_version(),
            uv: mesh.uv_version(),
            face,
            weights,
        });
        true
    }

    pub(crate) fn has_source(&self, document: u64, piece: &Piece) -> bool {
        self.source_for(document, piece).is_some()
    }
}

fn hit_weights(mesh: &Mesh, hit: RayHit) -> Option<Vec3> {
    let [a, b, c] = mesh.triangles.get(hit.triangle as usize)?.map(|i| mesh.positions[i as usize]);
    let (ab, ac, p) = (b - a, c - a, hit.point - a);
    let normal = ab.cross(ac);
    let area = normal.length_squared();
    if !area.is_finite() || area <= 1e-24 {
        return None;
    }
    let v = p.cross(ac).dot(normal) / area;
    let w = ab.cross(p).dot(normal) / area;
    Some(Vec3::new(1.0 - v - w, v, w))
}

fn texel(mesh: &Mesh, face: usize, weights: Vec3, [w, h]: [u32; 2]) -> Option<Vec2> {
    let [a, b, c] = *mesh.uvs().get(face)?;
    let uv = a * weights.x + b * weights.y + c * weights.z;
    if !uv.is_finite() || uv.cmplt(Vec2::splat(-1e-5)).any() || uv.cmpgt(Vec2::splat(1.0 + 1e-5)).any() {
        return None;
    }
    let extent = Vec2::new(w as f32, h as f32);
    Some((Vec2::new(uv.x, 1.0 - uv.y) * extent - Vec2::splat(0.5)).clamp(Vec2::ZERO, extent - Vec2::ONE))
}

fn hit_texel(mesh: &Mesh, hit: RayHit, size: [u32; 2]) -> Option<Vec2> {
    texel(mesh, hit.triangle as usize, hit_weights(mesh, hit)?, size)
}

pub(crate) fn eyedropper(mesh: &Mesh, hit: RayHit, map: &RenderTexture) -> Option<Vec3> {
    let at = hit_texel(mesh, hit, map.size)?;
    let [w, h] = map.size.map(|d| d as usize);
    let (x, y) = (at.x as usize, at.y as usize);
    let (right, below) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
    let pixels = map.rgb.as_chunks::<3>().0;
    let sample = |x: usize, y: usize| Vec3::from_array(pixels[y * w + x].map(f32::from));
    let f = at.fract();
    Some(sample(x, y).lerp(sample(right, y), f.x).lerp(sample(x, below).lerp(sample(right, below), f.x), f.y) / 255.0)
}

pub(crate) fn clone_color(map: &RenderTexture, index: usize, [dx, dy]: [i32; 2]) -> Option<[f32; 3]> {
    let [w, h] = map.size.map(|d| d as usize);
    let x = (index % w).checked_add_signed(dx as isize)?;
    let y = (index / w).checked_add_signed(dy as isize)?;
    (x < w && y < h).then(|| map.rgb.as_chunks::<3>().0[y * w + x].map(f32::from))
}

pub(crate) fn blur_color(pixels: &[[u8; 4]], size: [u32; 2], index: usize, weight: f32, dst: [u8; 4]) -> [u8; 4] {
    let [r, g, b, alpha] = pixels[index];
    if alpha == 0 || weight == 0.0 {
        return dst;
    }
    let [w, h] = size.map(|d| d as usize);
    let (x, y) = (index % w, index / w);
    let mut total = u32::from(alpha) * 2;
    let mut sum = [r, g, b].map(|v| u32::from(v) * total);
    for neighbor in [
        (x > 0).then(|| index - 1),
        (x + 1 < w).then(|| index + 1),
        (y > 0).then(|| index - w),
        (y + 1 < h).then(|| index + w),
    ]
    .into_iter()
    .flatten()
    {
        let [r, g, b, alpha] = pixels[neighbor];
        let alpha = u32::from(alpha);
        total += alpha;
        for (dst, value) in sum.iter_mut().zip([r, g, b]) {
            *dst += u32::from(value) * alpha;
        }
    }
    let rgb = std::array::from_fn::<_, 3, _>(|c| {
        let value = f32::from(dst[c]);
        (value + (sum[c] as f32 / total as f32 - value) * weight).round() as u8
    });
    [rgb[0], rgb[1], rgb[2], dst[3]]
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor, has_map: bool) {
    let previous = ed.texture_retouch.tool;
    ui.horizontal_wrapped(|ui| {
        for (tool, label, hint) in [
            (Tool::Paint, "Paint", "Brush color onto the selected Paint layer"),
            (Tool::Eyedropper, "Eyedropper", "Click the model to sample its composited base color"),
            (Tool::Clone, "Clone", "Pick a source on the model, then brush to copy its texture"),
            (Tool::Blur, "Blur", "Soften color on the selected Paint layer"),
        ] {
            if ui
                .add_enabled(has_map || tool == Tool::Paint, egui::Button::selectable(previous == tool, label))
                .on_hover_text(hint)
                .clicked()
            {
                ed.texture_mask_bake = None;
                ed.set_texture_mask_mode(None);
                ed.texture_stencil.open = false;
                ed.texture_stencil.cancel();
                ed.texture_retouch.tool = tool;
            }
        }
    });
    if ed.texture_retouch.tool == Tool::Clone {
        let picked = ed.scene.try_active().is_some_and(|piece| ed.texture_retouch.has_source(ed.id, piece));
        if ui.add_enabled(picked, egui::Button::new("Pick new source")).clicked() {
            ed.texture_retouch.source = None;
        }
    }
}

pub(crate) fn hint(ed: &Editor) -> Option<&'static str> {
    if !ed.texture_paint_active() || ed.brush_roles().ctrl || ed.texture_stencil.owns_brush(ed.id) {
        return None;
    }
    match ed.texture_retouch.tool {
        Tool::Paint => None,
        Tool::Eyedropper => Some("Eyedropper · click the model to pick its base color"),
        Tool::Clone => {
            let picked = ed.scene.try_active().is_some_and(|piece| ed.texture_retouch.has_source(ed.id, piece));
            Some(if picked {
                "Clone · brush to copy the sampled area"
            } else {
                "Clone · click the model to pick a source"
            })
        }
        Tool::Blur => Some("Blur · brush to soften color on the Paint layer"),
    }
}

pub(crate) fn draw_source(painter: &egui::Painter, ed: &Editor, canvas: egui::Rect) {
    if ed.texture_retouch.tool != Tool::Clone || ed.texture_stencil.owns_brush(ed.id) {
        return;
    }
    let Some(piece) = ed.scene.try_active() else { return };
    let Some(source) = ed.texture_retouch.source_for(ed.id, piece) else { return };
    let [a, b, c] = piece.mesh.triangles[source.face].map(|i| piece.mesh.positions[i as usize]);
    let weights = source.weights;
    let point = a * weights.x + b * weights.y + c * weights.z;
    let Some(at) = ed.camera.project(point, ed.canvas_size()) else { return };
    let (o, d) = ed.camera.ray(at, ed.canvas_size());
    if !ed.pick_piece(o, d).is_some_and(|(index, hit)| {
        index == ed.scene.active_index()
            && hit.normal.dot(d) < 0.0
            && hit.point.distance(point) <= ed.camera.world_per_pixel(point, ed.canvas_size().y)
    }) {
        return;
    }
    let pos = egui::pos2(ed.canvas[0] + at.x, ed.canvas[1] + at.y) / ed.pixels_per_point;
    if canvas.contains(pos) {
        painter.circle_stroke(pos, 5.0, egui::Stroke::new(2.0, egui::Color32::BLACK));
        painter.circle_stroke(pos, 5.0, egui::Stroke::new(1.0, egui::Color32::WHITE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_offsets_do_not_wrap_into_other_rows_or_paint_past_the_tile() {
        let map = RenderTexture { size: [2, 2], rgb: [0, 0, 0, 255, 20, 50, 100, 0, 0, 25, 30, 0].into() };
        assert_eq!(clone_color(&map, 0, [1, 0]), Some([255.0, 20.0, 50.0]));
        assert_eq!(clone_color(&map, 1, [1, 0]), None);
        assert_eq!(clone_color(&map, 2, [0, 1]), None);
        assert_eq!(clone_color(&map, 3, [-1, -1]), Some([0.0; 3]));
    }

    #[test]
    fn blur_preserves_coverage_and_ignores_color_of_fully_transparent_neighbors() {
        let pixels = [[255, 0, 0, 255], [0, 255, 0, 0], [0, 0, 255, 128]];
        assert_eq!(blur_color(&pixels, [3, 1], 0, 1.0, pixels[0]), pixels[0]);
        assert_eq!(blur_color(&pixels, [3, 1], 1, 1.0, pixels[1]), pixels[1]);
        let pixels = [[255, 0, 0, 255], [0, 0, 255, 128]];
        assert_eq!(blur_color(&pixels, [2, 1], 1, 1.0, pixels[1]), [127, 0, 128, 128]);
    }
}
