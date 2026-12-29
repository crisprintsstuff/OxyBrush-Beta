//! A stroke lives on the flat view until release. Only the final source
//! vertex colors enter the document, through one ordinary paint undo step.
use super::super::edges::{UvCanvas, edge_distance_sq};
use super::{Editor, FlatMesh, Preview, rgba};
use egui::{Event, PointerButton, Pos2};
use glam::{Vec2, Vec3};
use oxy_sculpt::BrushKind;
use std::collections::HashMap;
use std::sync::Arc;

const LABEL: &str = "Morph UV paint";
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

#[derive(Default)]
pub(super) struct Paint {
    pub enabled: bool,
    index: Option<Index>,
    pub stroke: Option<Stroke>,
}

#[derive(Default)]
pub(super) struct Stroke {
    last: Option<Pos2>,
    // Peak coverage per source vertex, independent of corner valence,
    // overlapping shells and pointer event frequency.
    changes: HashMap<u32, (f32, Vec3)>,
}

impl Preview {
    pub(super) fn paint_controls(&mut self, ui: &mut egui::Ui, ed: &mut Editor) {
        if ui
            .toggle_value(&mut self.paint.enabled, "Vertex paint")
            .on_hover_text(
                "Drag to paint visible vertices. Copies at seams share color. Overlapping shells paint together.",
            )
            .clicked()
            && self.paint.enabled
        {
            self.wire = false;
        }
        if !self.paint.enabled {
            return;
        }
        let mut rgb = crate::texture_paint::brush_rgb(ed);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            ed.paint_color = Vec3::from_array(rgb.map(|c| f32::from(c) / 255.));
        }
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = 64.;
            ui.add(
                egui::Slider::new(&mut ed.brush_radius_pt, 2.0..=250.0)
                    .text("Size")
                    .clamping(egui::SliderClamping::Edits),
            );
            ui.add(egui::Slider::new(ed.strength_mut(BrushKind::Paint), 0.0..=1.0).text("Strength"));
        });
        // Never undo unrelated scene edits inside the isolated flat view.
        let id = self.target.piece;
        let idle = self.paint.stroke.is_none();
        let undo = idle && ed.history.undo_labels().last() == Some(LABEL) && ed.history.next_undo_touches(None, id);
        let redo = idle && ed.history.redo_labels().next() == Some(LABEL) && ed.history.next_redo_touches(None, id);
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
            if back {
                ed.undo_scene();
            } else {
                ed.redo_scene();
            }
            self.geometry = ed.scene.active().mesh.edit_version();
            self.colors = self.mesh.colors(&ed.scene.active().mesh);
        }
    }

    pub(super) fn paint_canvas(&mut self, ed: &mut Editor, response: &egui::Response, view: &UvCanvas) {
        if !self.paint.enabled {
            return;
        }
        let (events, cancel) =
            response.ctx.input(|i| (i.events.clone(), !i.focused || i.key_pressed(egui::Key::Escape)));
        if cancel {
            if self.paint.stroke.take().is_some() {
                self.colors = self.mesh.colors(&ed.scene.active().mesh);
            }
            return;
        }
        for event in events {
            match event {
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. }
                    if response.rect.contains(pos)
                        && (response.is_pointer_button_down_on() || response.contains_pointer()) =>
                {
                    self.paint.stroke = Some(Stroke::default());
                    self.segment(ed, view, pos);
                }
                Event::PointerMoved(pos) if self.paint.stroke.is_some() => {
                    if response.rect.contains(pos) {
                        self.segment(ed, view, pos);
                    } else {
                        self.paint.stroke.as_mut().unwrap().last = None;
                    }
                }
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, .. }
                    if self.paint.stroke.is_some() =>
                {
                    if response.rect.contains(pos) {
                        self.segment(ed, view, pos);
                    }
                    self.finish(ed);
                }
                Event::PointerGone if self.paint.stroke.take().is_some() => {
                    self.colors = self.mesh.colors(&ed.scene.active().mesh);
                }
                _ => {}
            }
        }
    }

    fn segment(&mut self, ed: &Editor, view: &UvCanvas, end: Pos2) {
        let mesh = &ed.scene.active().mesh;
        let flat = &self.mesh;
        let index = self.paint.index.get_or_insert_with(|| Index::new(flat, mesh.positions.len()));
        let stroke = self.paint.stroke.as_mut().unwrap();
        let start = stroke.last.replace(end).unwrap_or(end);
        let radius = ed.brush_radius_pt;
        let strength = ed.strength(BrushKind::Paint);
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
                    let old = mesh.color[v as usize];
                    let color = old.lerp(ed.paint_color, weight);
                    if color == old {
                        continue;
                    }
                    stroke.changes.insert(v, (weight, color));
                    let colors = Arc::make_mut(&mut self.colors);
                    colors.buffer.take();
                    for &corner in &index.copies[v as usize] {
                        colors.values[corner as usize] = rgba(color);
                    }
                }
            }
        }
    }

    fn finish(&mut self, ed: &mut Editor) {
        let stroke = self.paint.stroke.take().unwrap();
        if stroke.changes.is_empty() {
            return;
        }
        let doc = &mut ed.documents[ed.active_document];
        let piece = doc.scene.active_mut();
        let mesh = &mut piece.mesh;
        doc.history.begin_with(LABEL, piece.id, mesh, true);
        for (v, (_, color)) in stroke.changes {
            let chunk = mesh.vertex_chunk(v);
            doc.history.touch(mesh, chunk);
            mesh.color[v as usize] = color;
            mesh.mark_dirty(chunk);
        }
        doc.history.commit();
        self.geometry = mesh.edit_version();
        ed.status = LABEL.into();
        ed.reveal_vertex_color();
    }
}
