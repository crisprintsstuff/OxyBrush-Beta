//! A stroke lives on the flat view until release. Each stroke edits either
//! positions or colors, sharing hit testing, masks and history.
use super::super::edges::{UvCanvas, edge_distance_sq};
use super::{Editor, FlatMesh, Mesh, Preview, rgba};
use egui::{Event, PointerButton, Pos2};
use glam::{Vec2, Vec3};
use oxy_sculpt::BrushKind;
use std::collections::HashMap;
use std::sync::Arc;

const PAINT: &str = "Morph UV paint";
const SCULPT: &str = "Morph UV sculpt";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tool {
    Paint,
    Raise,
    Carve,
}

// The flat view has no permanent height channel. Reconstruct its relief
// from the current mesh after undo, redo or a cancelled stroke.
pub(super) struct Relief {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    span: f32,
}

impl Relief {
    fn new(mesh: &Mesh) -> Self {
        Self {
            positions: mesh.positions.clone(),
            normals: mesh.normals.clone(),
            span: mesh.bounds().extent().max_element().max(f32::MIN_POSITIVE),
        }
    }

    pub(super) fn height(&self, v: usize, position: Vec3) -> f32 {
        (position - self.positions[v]).dot(self.normals[v]) / self.span
    }
}

// Limit motion projected onto each incident triangle to a fifth of
// the altitude at this vertex. The three displacements together then change
// the triangle's in-plane map by less than one in operator norm
// (the gradient of each barycentric weight has length 1/altitude).
// Include hidden neighbours so a stroke cannot fold a boundary face.
fn safe_height(mesh: &Mesh, v: u32, requested: f32) -> f32 {
    let mut limit = requested;
    for t in mesh.vertex_triangles(v).iter() {
        let face = mesh.triangles[t as usize];
        let i = face.iter().position(|&index| index == v).unwrap();
        let a = mesh.positions[face[(i + 1) % 3] as usize];
        let b = mesh.positions[face[(i + 2) % 3] as usize];
        let face_normal = mesh.face_normal_unnormalized(t);
        let area = face_normal.length();
        if area == 0. || !area.is_finite() {
            return 0.;
        }
        let altitude = area / a.distance(b);
        // Nearly perpendicular moves have little effect on orientation.
        // Still cap them at two altitudes to avoid spikes on thin faces.
        let tangent = mesh.normals[v as usize].cross(face_normal / area).length();
        limit = limit.min(0.2 * altitude / tangent.max(0.1));
    }
    limit
}

const SIDE: usize = 64;

// Build lazily. Hit-test nearby visible corners, then fan the result back
// out to all UV copies of the source vertex, including across distant seams.
struct Index {
    cells: Vec<Vec<u32>>,
    copies: Vec<Vec<u32>>,
}

fn cell(flat: &FlatMesh, uv: Vec2) -> [usize; 2] {
    let [lo, hi] = flat.bounds;
    ((uv - lo) / (hi - lo) * SIDE as f32).to_array().map(|x| (x as usize).min(SIDE - 1))
}

fn point(flat: &FlatMesh, i: u32) -> Vec2 {
    Vec3::from(flat.positions[i as usize]).truncate()
}

impl Index {
    fn new(flat: &FlatMesh, vertices: usize) -> Self {
        let mut cells = vec![Vec::new(); SIDE * SIDE];
        let mut copies = vec![Vec::new(); vertices];
        for (i, &v) in flat.sources.iter().enumerate() {
            let [x, y] = cell(flat, point(flat, i as u32));
            cells[y * SIDE + x].push(i as u32);
            copies[v as usize].push(i as u32);
        }
        Self { cells, copies }
    }
}

pub(super) struct Brush {
    pub tool: Option<Tool>,
    relief: Option<Relief>,
    height: f32,
    index: Option<Index>,
    pub stroke: Option<Stroke>,
}

impl Default for Brush {
    fn default() -> Self {
        Self { tool: None, relief: None, height: 0.2, index: None, stroke: None }
    }
}

pub(super) struct Stroke {
    tool: Tool,
    last: Option<Pos2>,
    // Peak coverage per source vertex, independent of corner valence,
    // overlapping shells and pointer event frequency.
    changes: HashMap<u32, (f32, Vec3)>,
}

impl Preview {
    pub(super) fn brush_controls(&mut self, ui: &mut egui::Ui, ed: &mut Editor) {
        for (tool, label, tip) in [
            (
                Tool::Paint,
                "Vertex paint",
                "Paint visible vertices. Seam copies share color. Overlapping shells paint together.",
            ),
            (Tool::Raise, "Raise", "Move vertices out along their 3D normals. Seam copies move together."),
            (Tool::Carve, "Carve", "Move vertices in along their 3D normals. Overlapping shells sculpt together."),
        ] {
            let active = self.brush.tool == Some(tool);
            if ui.selectable_label(active, label).on_hover_text(tip).clicked() {
                self.brush.tool = (!active).then_some(tool);
                if !active {
                    self.wire = false;
                }
            }
        }
        let Some(tool) = self.brush.tool else { return };
        if tool == Tool::Paint {
            let mut rgb = crate::texture_paint::brush_rgb(ed);
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                ed.paint_color = Vec3::from_array(rgb.map(|c| f32::from(c) / 255.));
            }
        }
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = 64.;
            ui.add(
                egui::Slider::new(&mut ed.brush_radius_pt, 2.0..=250.0)
                    .text("Size")
                    .clamping(egui::SliderClamping::Edits),
            );
            if tool == Tool::Paint {
                ui.add(egui::Slider::new(ed.strength_mut(BrushKind::Paint), 0.0..=1.0).text("Strength"));
            } else {
                ui.add(egui::Slider::new(&mut self.brush.height, 0.0..=1.0).suffix("%").text("Height"))
                    .on_hover_text("Maximum per stroke as a percentage of the piece's longest dimension. Small triangles limit the height.");
            }
        });
        // Never undo unrelated scene edits inside the isolated flat view.
        let id = self.target.piece;
        let idle = self.brush.stroke.is_none();
        let undo = idle
            && matches!(ed.history.undo_labels().last(), Some(PAINT | SCULPT))
            && ed.history.next_undo_touches(None, id);
        let redo = idle
            && matches!(ed.history.redo_labels().next(), Some(PAINT | SCULPT))
            && ed.history.next_redo_touches(None, id);
        let (z, y) = ui.input(|i| {
            let cmd = i.modifiers.command && !i.modifiers.alt;
            (
                cmd && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                cmd && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
            )
        });
        let back = ui.add_enabled(undo, egui::Button::new("Undo")).clicked() || (undo && z);
        let forward = ui.add_enabled(redo, egui::Button::new("Redo")).clicked() || (redo && y);
        if back || forward {
            self.brush.relief.get_or_insert_with(|| Relief::new(&ed.scene.active().mesh));
            if back {
                ed.undo_scene();
            } else {
                ed.redo_scene();
            }
            self.geometry = ed.scene.active().mesh.edit_version();
            self.samples = self.mesh.samples(&ed.scene.active().mesh, self.brush.relief.as_ref());
        }
    }

    pub(super) fn brush_canvas(&mut self, ed: &mut Editor, response: &egui::Response, view: &UvCanvas) {
        let Some(tool) = self.brush.tool else { return };
        let (events, cancel) =
            response.ctx.input(|i| (i.events.clone(), !i.focused || i.key_pressed(egui::Key::Escape)));
        if cancel {
            if self.brush.stroke.take().is_some() {
                self.samples = self.mesh.samples(&ed.scene.active().mesh, self.brush.relief.as_ref());
            }
            return;
        }
        for event in events {
            match event {
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. }
                    if response.rect.contains(pos)
                        && (response.is_pointer_button_down_on() || response.contains_pointer()) =>
                {
                    if tool != Tool::Paint {
                        self.brush.relief.get_or_insert_with(|| Relief::new(&ed.scene.active().mesh));
                    }
                    self.brush.stroke = Some(Stroke { tool, last: None, changes: HashMap::new() });
                    self.segment(ed, view, pos);
                }
                Event::PointerMoved(pos) if self.brush.stroke.is_some() => {
                    if response.rect.contains(pos) {
                        self.segment(ed, view, pos);
                    } else {
                        self.brush.stroke.as_mut().unwrap().last = None;
                    }
                }
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, .. }
                    if self.brush.stroke.is_some() =>
                {
                    if response.rect.contains(pos) {
                        self.segment(ed, view, pos);
                    }
                    self.finish(ed);
                }
                Event::PointerGone if self.brush.stroke.take().is_some() => {
                    self.samples = self.mesh.samples(&ed.scene.active().mesh, self.brush.relief.as_ref());
                }
                _ => {}
            }
        }
    }

    fn segment(&mut self, ed: &Editor, view: &UvCanvas, end: Pos2) {
        let mesh = &ed.scene.active().mesh;
        let flat = &self.mesh;
        let index = self.brush.index.get_or_insert_with(|| Index::new(flat, mesh.positions.len()));
        let stroke = self.brush.stroke.as_mut().unwrap();
        let start = stroke.last.replace(end).unwrap_or(end);
        let radius = ed.brush_radius_pt;
        let strength = if stroke.tool == Tool::Paint { ed.strength(BrushKind::Paint) } else { 1. };
        let bounds = egui::Rect::from_two_pos(start, end).expand(radius);
        let [x0, y0] = cell(flat, view.uv(bounds.left_bottom()));
        let [x1, y1] = cell(flat, view.uv(bounds.right_top()));
        for y in y0..=y1 {
            for x in x0..=x1 {
                for &i in &index.cells[y * SIDE + x] {
                    let d2 = edge_distance_sq([start, end], view.screen(point(flat, i)));
                    if d2 >= radius * radius {
                        continue;
                    }
                    let v = flat.sources[i as usize];
                    let weight =
                        ((1. - d2 / (radius * radius)) * strength * (1. - mesh.mask[v as usize])).clamp(0., 1.);
                    if weight <= stroke.changes.get(&v).map_or(0., |c| c.0) {
                        continue;
                    }
                    let vi = v as usize;
                    let mut sample = self.samples.values[i as usize];
                    let value = if stroke.tool == Tool::Paint {
                        let old = mesh.color[vi];
                        let color = old.lerp(ed.paint_color, weight);
                        if color == old {
                            continue;
                        }
                        sample.color = rgba(color);
                        color
                    } else {
                        let relief = self.brush.relief.as_ref().unwrap();
                        let height = safe_height(mesh, v, relief.span * (self.brush.height * 0.01));
                        let sign = if stroke.tool == Tool::Raise { 1. } else { -1. };
                        let position = mesh.positions[vi] + mesh.normals[vi] * (sign * height * weight);
                        if !position.is_finite() || position == mesh.positions[vi] {
                            continue;
                        }
                        sample.height = relief.height(vi, position);
                        position
                    };
                    stroke.changes.insert(v, (weight, value));
                    let samples = Arc::make_mut(&mut self.samples);
                    samples.buffer.take();
                    for &corner in &index.copies[vi] {
                        samples.values[corner as usize] = sample;
                    }
                }
            }
        }
    }

    fn finish(&mut self, ed: &mut Editor) {
        let stroke = self.brush.stroke.take().unwrap();
        if stroke.changes.is_empty() {
            return;
        }
        let doc = &mut ed.documents[ed.active_document];
        let piece = doc.scene.active_mut();
        let mesh = &mut piece.mesh;
        let paint = stroke.tool == Tool::Paint;
        let label = if paint { PAINT } else { SCULPT };
        doc.history.begin_with(label, piece.id, mesh, paint);
        let mut moved = Vec::new();
        for (v, (_, value)) in stroke.changes {
            let chunk = mesh.vertex_chunk(v);
            doc.history.touch(mesh, chunk);
            if paint {
                mesh.color[v as usize] = value;
                mesh.mark_dirty(chunk);
            } else {
                mesh.positions[v as usize] = value;
                moved.push(v);
            }
        }
        mesh.update_after_move(&moved);
        doc.history.commit();
        ed.status = label.into();
        if paint {
            ed.reveal_vertex_color();
        } else if ed.living.enabled {
            ed.living_record_transform(self.target.piece);
            // Layer strength can change the final displacement.
            self.samples = self.mesh.samples(&ed.scene.active().mesh, self.brush.relief.as_ref());
        }
        self.geometry = ed.scene.active().mesh.edit_version();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morph_uv_sculpt_limits_thin_faces_even_across_a_hidden_border() {
        let mut mesh =
            Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(0.5, 0., 0.001)], vec![[0, 1, 2], [1, 0, 3]]);
        mesh.set_hidden(vec![false, true]);
        let shared = mesh.triangles[0].into_iter().find(|v| mesh.triangles[1].contains(v)).unwrap();
        let height = safe_height(&mesh, shared, 1.);
        assert!(height > 0. && height < 0.001);
        assert_eq!(safe_height(&mesh, shared, 0.), 0.);
        assert_eq!(safe_height(&mesh, shared, height * 0.5), height * 0.5);
    }
}
