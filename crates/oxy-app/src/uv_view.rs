//! A read-only UV inspector for the Paint workspace.

use std::{collections::HashMap, thread::JoinHandle};

use egui::{Color32, Pos2, Rect, Stroke, Ui};
use glam::Vec2;
use oxy_mesh::{Mesh, render_material::MAX_TEXTURE_PAINT_TRIANGLES};
use oxy_render::UvInspection;

use crate::{editor::Editor, settings::UiLayout, workspace::Workspace};

const MAX_DRAWN_EDGES: usize = 12_000;

#[derive(Default)]
pub(crate) struct UvView {
    pub open: bool,
    shown: bool,
    checker: bool,
    pick: bool,
    selected: Option<u32>,
    target: Option<Target>,
    layout: Option<Layout>,
    pending: Option<(Target, JoinHandle<Layout>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    document: u64,
    piece: u64,
    topology: u64,
}

struct Layout {
    islands: Vec<u32>,
    corners: Vec<[Vec2; 3]>,
    edges: Vec<Edge>,
    bounds: [Vec2; 2],
    count: usize,
}

struct Edge {
    positions: [Vec2; 2],
    face: usize,
    shared: bool,
}

impl Layout {
    fn build(triangles: Vec<[u32; 3]>, corners: Vec<[Vec2; 3]>) -> Self {
        let mut parents: Vec<_> = (0..triangles.len()).collect();
        let mut edges = Vec::<Edge>::new();
        let mut lookup = HashMap::new();
        let [mut lo, mut hi] = [Vec2::ZERO, Vec2::ONE];
        for (face, (&indices, &uv)) in triangles.iter().zip(&corners).enumerate() {
            if !drawable(uv) {
                continue;
            }
            for p in uv {
                lo = lo.min(p.floor());
                hi = hi.max(p.ceil());
            }
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                let (a, b) = if indices[a] <= indices[b] { (a, b) } else { (b, a) };
                let bits = |p: Vec2| p.to_array().map(|v| if v == 0.0 { 0 } else { v.to_bits() });
                // UVs must match at both ends of the same geometric edge.
                let key = ([indices[a], indices[b]], bits(uv[a]), bits(uv[b]));
                let index: usize = *lookup.entry(key).or_insert(edges.len());
                if let Some(edge) = edges.get_mut(index) {
                    let (a, b) = (root(&mut parents, face), root(&mut parents, edge.face));
                    parents[a.max(b)] = a.min(b);
                    edge.shared = true;
                } else {
                    edges.push(Edge { positions: [uv[a], uv[b]], face, shared: false });
                }
            }
        }
        let mut count = 0;
        let islands = corners
            .iter()
            .enumerate()
            .map(|(face, &uv)| {
                if !drawable(uv) {
                    return 0;
                }
                let island = root(&mut parents, face);
                count += usize::from(island == face);
                island as u32 + 1
            })
            .collect();
        // Keep island outlines first when tessellation exceeds the pane's draw budget.
        edges.sort_by_key(|edge| edge.shared);
        Self { islands, corners, edges, bounds: [lo, hi], count }
    }

    fn pick(&self, point: Vec2, selected: Option<u32>) -> Option<u32> {
        let mut first = None;
        for (&id, &[a, b, c]) in self.islands.iter().zip(&self.corners) {
            if id == 0 {
                continue;
            }
            let (ab, ac, p) = (b - a, c - a, point - a);
            let det = ab.perp_dot(ac);
            let v = p.perp_dot(ac) / det;
            let w = ab.perp_dot(p) / det;
            if v.min(w).min(1.0 - v - w) >= -1e-5 {
                if Some(id) == selected || selected.is_none() {
                    return Some(id);
                }
                first.get_or_insert(id);
            }
        }
        first
    }
}

fn root(parents: &mut [usize], mut face: usize) -> usize {
    while parents[face] != face {
        parents[face] = parents[parents[face]];
        face = parents[face];
    }
    face
}

fn drawable(uv: [Vec2; 3]) -> bool {
    let [a, b, c] = uv;
    let area = (b - a).perp_dot(c - a);
    area.is_finite() && area != 0.0
}

impl UvView {
    fn sync(&mut self, target: Option<(Target, &Mesh)>, ctx: &egui::Context) {
        let key = target.map(|(key, _)| key);
        if self.target != key {
            self.selected = None;
            self.target = key;
            self.layout = None;
        }
        if self.pending.as_ref().is_some_and(|(_, job)| job.is_finished()) {
            let (key, job) = self.pending.take().expect("finished job");
            if self.target == Some(key) {
                self.layout = job.join().ok();
            }
        }
        if let Some((key, mesh)) = target
            && self.pending.is_none()
            && self.layout.is_none()
        {
            let triangles = mesh.triangles.clone();
            let uvs = mesh.uvs().to_vec();
            let ctx = ctx.clone();
            self.pending = Some((
                key,
                std::thread::spawn(move || {
                    let layout = Layout::build(triangles, uvs);
                    ctx.request_repaint();
                    layout
                }),
            ));
        }
        if self.pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn ready(&self, target: Target) -> Option<&Layout> {
        self.layout.as_ref().filter(|_| self.target == Some(target))
    }

    pub(crate) fn inspection(&self, target: Target) -> Option<UvInspection<'_>> {
        let layout = self.ready(target)?;
        (self.checker || self.selected.is_some()).then_some(UvInspection {
            islands: &layout.islands,
            checker: self.checker,
            selected: self.selected,
        })
    }

    #[cfg(test)]
    pub(crate) fn enable_test_picking(&mut self, target: Target) -> bool {
        self.pick = self.ready(target).is_some();
        self.pick
    }

    fn panel(&mut self, ui: &mut Ui, message: &str) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("UVs");
            ui.add_enabled_ui(self.layout.is_some(), |ui| {
                ui.checkbox(&mut self.checker, "Checker")
                    .on_hover_text("Show a tiled checker on the model to spot stretched UVs");
                ui.checkbox(&mut self.pick, "Pick islands")
                    .on_hover_text("Click the model to select an island. Turn off to resume painting.");
            });
        });
        let Some(layout) = &self.layout else {
            ui.label(message);
            return;
        };
        ui.small(format!("{} UV islands", layout.count));
        if layout.count == 0 {
            return;
        }
        let (response, painter) = ui.allocate_painter(ui.available_size(), egui::Sense::click());
        let [lo, hi] = layout.bounds;
        let rect = response.rect.shrink(10.0);
        let span = hi - lo;
        let scale = (rect.width() / span.x).min(rect.height() / span.y);
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let center = lo + span * 0.5;
        let screen = |p: Vec2| rect.center() + egui::vec2(p.x - center.x, center.y - p.y) * scale;
        let uv_rect = Rect::from_two_pos(screen(lo), screen(hi));
        painter.rect_filled(uv_rect, 0.0, Color32::from_gray(33));
        if self.checker && scale >= 16.0 && span.x * span.y <= 36.0 {
            let (cols, rows) = ((span.x * 10.0) as usize, (span.y * 10.0) as usize);
            for y in 0..rows {
                for x in (y % 2..cols).step_by(2) {
                    let start = lo + Vec2::new(x as f32, y as f32) * 0.1;
                    painter.rect_filled(
                        Rect::from_two_pos(screen(start), screen(start + Vec2::splat(0.1))),
                        0.0,
                        Color32::from_gray(55),
                    );
                }
            }
        }
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let delta = (pos - rect.center()) / scale;
            self.selected = layout.pick(center + Vec2::new(delta.x, -delta.y), self.selected);
        }
        let accent = Color32::from_rgb(80, 194, 252);
        let edge_count = if layout.edges.len() > MAX_DRAWN_EDGES {
            layout.edges.partition_point(|edge| !edge.shared)
        } else {
            layout.edges.len()
        };
        let step = edge_count.div_ceil(MAX_DRAWN_EDGES).max(1);
        let mut selection = Vec::<[Pos2; 2]>::new();
        for edge in layout.edges[..edge_count].iter().step_by(step) {
            let segment = edge.positions.map(screen);
            if self.selected == Some(layout.islands[edge.face]) {
                selection.push(segment);
            } else {
                painter.line_segment(segment, Stroke::new(1.0, Color32::from_gray(138)));
            }
        }
        for segment in selection {
            painter.line_segment(segment, Stroke::new(1.6, accent));
        }
    }
}

impl Editor {
    fn uv_view_active(&self) -> bool {
        self.uv_view.open
            && self.show_panels
            && self.layout == UiLayout::Workspaces
            && self.workspace.selected == Workspace::Paint
            && self.workspace.addon().is_none()
            && self.oxymorph_comparison().is_none()
            && self.viewing_shot().is_none()
    }

    pub(crate) fn uv_view_canvas(&mut self, ui: &mut Ui, mut canvas: Rect) -> Rect {
        self.uv_view.shown = self.uv_view_active() && canvas.width() >= 360.0 && canvas.height() >= 135.0;
        if !self.uv_view.shown {
            return canvas;
        }
        let doc = &self.documents[self.active_document];
        let piece = doc.scene.try_active();
        let (target, message) = match piece {
            Some(p) if !p.mesh.has_uvs() => (None, "The selected piece needs UVs"),
            Some(p) if p.mesh.triangle_count() > MAX_TEXTURE_PAINT_TRIANGLES => {
                (None, "UV view supports up to 500,000 triangles")
            }
            Some(p) => (
                Some((Target { document: doc.id, piece: p.id, topology: p.mesh.topology_version() }, &p.mesh)),
                "Reading UVs…",
            ),
            None => (None, "Select a piece to inspect its UVs"),
        };
        self.uv_view.sync(target, ui.ctx());
        let mut pane = canvas;
        pane.min.x = pane.max.x - (pane.width() * 0.36).clamp(172.0, 440.0);
        canvas.max.x = pane.min.x;
        ui.painter().rect_filled(pane, 0.0, ui.visuals().panel_fill);
        ui.painter().vline(pane.left(), pane.y_range(), ui.visuals().widgets.noninteractive.bg_stroke);
        // Keep the parent layout open for 3D input. Reserving this pane in
        // the root layout would cover the viewport with egui's hit area.
        let mut pane_ui = ui.new_child(egui::UiBuilder::new().id_salt("uv_inspector").max_rect(pane.shrink(9.0)));
        pane_ui.set_clip_rect(pane.intersect(pane_ui.clip_rect()));
        self.uv_view.panel(&mut pane_ui, message);
        canvas
    }

    pub(crate) fn uv_target(&self) -> Option<Target> {
        if !self.uv_view.shown || !self.uv_view_active() {
            return None;
        }
        let p = self.scene.try_active()?;
        Some(Target { document: self.id, piece: p.id, topology: p.mesh.topology_version() })
    }

    fn active_uv_layout(&self) -> Option<&Layout> {
        self.uv_view.ready(self.uv_target()?)
    }

    pub(crate) fn uv_picking(&self) -> bool {
        self.uv_view.pick && self.active_uv_layout().is_some_and(|layout| layout.count > 0)
    }

    /// Empty space still orbits. A visible face on the active piece selects
    /// the same ID stored by the UV pane.
    pub(crate) fn pick_uv_island(&mut self, position: Vec2) -> bool {
        let Some(layout) = self.active_uv_layout() else { return false };
        let (origin, direction) = self.camera.ray(self.canvas_local(position), self.canvas_size());
        let Some((piece, hit)) = self.pick_piece(origin, direction) else { return false };
        if piece != self.scene.active_index() {
            return false;
        }
        self.uv_view.selected = layout.islands.get(hit.triangle as usize).copied().filter(|&id| id != 0);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn islands_join_matching_edges_but_split_at_seams_and_overlaps() {
        let a = Vec2::ZERO;
        let b = Vec2::X;
        let c = Vec2::Y;
        let d = Vec2::ONE;
        let layout = Layout::build(
            vec![[0, 1, 2], [2, 1, 3], [1, 3, 4], [5, 6, 7], [7, 6, 8]],
            vec![[a, b, c], [c, b, d], [a, b, c], [a, b, c], [a, a, a]],
        );
        assert_eq!(layout.islands, [1, 1, 3, 4, 0]);
        assert_eq!(layout.count, 3);
        assert_eq!(layout.pick(Vec2::splat(0.75), None), Some(1));
        assert_eq!(layout.pick(Vec2::splat(0.25), Some(4)), Some(4));
        assert_eq!(layout.pick(Vec2::splat(1.25), Some(4)), None);
    }

    #[test]
    fn layout_frames_uvs_outside_the_base_tile() {
        let uv = [Vec2::ZERO, Vec2::X, Vec2::Y].map(|p| p * 0.5 + Vec2::new(-2.0, 3.0));
        let layout = Layout::build(vec![[0, 1, 2]], vec![uv]);
        assert_eq!(layout.bounds, [Vec2::new(-2.0, 0.0), Vec2::new(1.0, 4.0)]);
        assert_eq!(layout.pick(Vec2::new(-1.9, 3.1), None), Some(1));
    }
}
