//! Linked UV inspection and seam marking for the Paint workspace.

use std::{collections::HashMap, thread::JoinHandle};

use egui::{Color32, Pos2, Rect, Stroke, Ui};
use glam::Vec2;
use oxy_mesh::{Mesh, render_material::MAX_TEXTURE_PAINT_TRIANGLES};
use oxy_render::{ModelingEdge, ModelingEdgeStyle, UvInspection};

use crate::{editor::Editor, settings::UiLayout, workspace::Workspace};

const MAX_DRAWN_EDGES: usize = 12_000;
const SEAM_PICK_PT: f32 = 9.0;
const SEAM_COLOR: Color32 = Color32::from_rgb(255, 148, 31);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SeamTool {
    #[default]
    Inspect,
    Mark,
    Clear,
}

fn seam_editable(piece: &oxy_doc::Piece) -> bool {
    piece.visible
        && piece.multires.is_none()
        && piece.link.is_none()
        && !piece.is_spheres()
        && piece.mesh.triangle_count() <= MAX_TEXTURE_PAINT_TRIANGLES
}

#[derive(Default)]
pub(crate) struct UvView {
    pub open: bool,
    shown: bool,
    checker: bool,
    pick: bool,
    pub(crate) seam_tool: SeamTool,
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
    vertices: [u32; 2],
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
                    edges.push(Edge { vertices: key.0, positions: [uv[a], uv[b]], face, shared: false });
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

    fn panel(&mut self, ui: &mut Ui, message: &str, can_mark: bool, seams: &[[u32; 2]]) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("UVs");
            ui.add_enabled_ui(can_mark, |ui| {
                ui.selectable_value(&mut self.seam_tool, SeamTool::Inspect, "Inspect");
                ui.selectable_value(&mut self.seam_tool, SeamTool::Mark, "Mark seam")
                    .on_hover_text("Click an interior edge on the model to mark it for unwrapping");
                ui.selectable_value(&mut self.seam_tool, SeamTool::Clear, "Clear seam")
                    .on_hover_text("Click a marked edge on the model to clear the mark");
            })
            .response
            .on_disabled_hover_text("Select a visible, single-level mesh of up to 500,000 triangles to edit seams");
        });
        if can_mark && self.seam_tool != SeamTool::Inspect {
            let count = seams.len();
            ui.small(if count == 1 { "1 marked seam".to_owned() } else { format!("{count} marked seams") });
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.layout.is_some(), |ui| {
                ui.checkbox(&mut self.checker, "Checker")
                    .on_hover_text("Show a tiled checker on the model to spot stretched UVs");
                ui.add_enabled(
                    self.seam_tool == SeamTool::Inspect || !can_mark,
                    egui::Checkbox::new(&mut self.pick, "Pick islands"),
                )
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
            if seams.binary_search(&edge.vertices).is_ok() {
                painter.line_segment(segment, Stroke::new(1.6, SEAM_COLOR));
            } else if self.selected == Some(layout.islands[edge.face]) {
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
            Some(p) if !p.mesh.has_uvs() => (None, "No UV layout yet"),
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
        let can_mark = piece.is_some_and(seam_editable) && self.poly_edit.is_none() && self.retopo.is_none();
        let seams = piece.map_or(&[][..], |p| p.mesh.uv_seams());
        self.uv_view.panel(&mut pane_ui, message, can_mark, seams);
        canvas
    }

    pub(crate) fn uv_target(&self) -> Option<Target> {
        if !self.uv_view.shown || !self.uv_view_active() {
            return None;
        }
        let p = self.scene.try_active()?;
        Some(Target { document: self.id, piece: p.id, topology: p.mesh.topology_version() })
    }

    fn uv_seam_piece(&self) -> Option<&oxy_doc::Piece> {
        self.uv_target()?;
        let piece = self.scene.try_active()?;
        (self.poly_edit.is_none() && self.retopo.is_none() && seam_editable(piece)).then_some(piece)
    }

    pub(crate) fn uv_seam_wire_piece(&self) -> Option<u64> {
        (self.uv_view.seam_tool != SeamTool::Inspect).then_some(())?;
        self.uv_seam_piece().map(|piece| piece.id)
    }

    pub(crate) fn uv_seam_hint(&self) -> Option<&'static str> {
        self.uv_seam_wire_piece()?;
        match self.uv_view.seam_tool {
            SeamTool::Inspect => None,
            SeamTool::Mark => Some("Click an interior edge to mark a seam · drag empty space to orbit"),
            SeamTool::Clear => Some("Click a marked edge to clear it · drag empty space to orbit"),
        }
    }

    fn uv_edge_at(&self, position: Vec2) -> Option<[u32; 2]> {
        let mesh = &self.uv_seam_piece()?.mesh;
        let (origin, direction) = self.camera.ray(self.canvas_local(position), self.canvas_size());
        let (piece, hit) = self.pick_piece(origin, direction)?;
        if piece != self.scene.active_index() {
            return None;
        }
        let tri = mesh.triangles[hit.triangle as usize];
        let max_distance = SEAM_PICK_PT * self.pixels_per_point;
        [(0, 1), (1, 2), (2, 0)]
            .into_iter()
            .filter_map(|(a, b)| {
                let [a, b] = [tri[a], tri[b]];
                let edge = [a.min(b), a.max(b)];
                if !mesh.is_uv_seam_edge(edge)
                    || (mesh.is_inner_edge(edge) && mesh.uv_seams().binary_search(&edge).is_err())
                {
                    return None;
                }
                let [a, b] = edge.map(|v| self.retopo_project(mesh.positions[v as usize]));
                let (a, b) = (a?, b?);
                let ab = b - a;
                let t = ((position - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
                let distance = (position - (a + ab * t)).length();
                (distance <= max_distance).then_some((distance, edge))
            })
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, edge)| edge)
    }

    /// Consume a click on a seam. Misses continue to orbit the viewport.
    pub(crate) fn edit_uv_seam(&mut self, position: Vec2) -> bool {
        let Some(edge) = self.uv_edge_at(position) else { return false };
        if self.job_blocks_active() {
            return true;
        }
        let mark = self.uv_view.seam_tool == SeamTool::Mark;
        let piece = self.scene.active_mut();
        if piece.mesh.set_uv_seam(edge, mark) {
            let label = if mark { "Mark UV seam" } else { "Clear UV seam" };
            let step = oxy_history::Step::UvSeam {
                piece: piece.id,
                topology: piece.mesh.topology_version(),
                edge,
                previous: !mark,
            };
            self.history.record(label, step);
            self.status = if mark { "Marked UV seam" } else { "Cleared UV seam" }.into();
        }
        true
    }

    pub(crate) fn uv_seam_hover(&self, ui: &Ui, canvas: Rect, position: Vec2) {
        if self.uv_seam_wire_piece().is_none() {
            return;
        }
        let Some(edge) = self.uv_edge_at(position) else { return };
        let mesh = &self.scene.active().mesh;
        let [Some(a), Some(b)] = edge.map(|v| self.retopo_project(mesh.positions[v as usize])) else { return };
        let screen = |p: Vec2| Pos2::new(p.x / self.pixels_per_point, p.y / self.pixels_per_point);
        ui.painter().with_clip_rect(canvas).line_segment([screen(a), screen(b)], Stroke::new(2.0, SEAM_COLOR));
    }

    /// Share the modeling overlay's depth test and upload only when the mesh,
    /// seam marks, or visibility change.
    pub(crate) fn sync_uv_seam_overlay(
        &self,
        viewport: &mut oxy_render::ViewportRenderer,
        device: &wgpu::Device,
    ) -> bool {
        let Some(piece) = self.uv_seam_piece() else { return false };
        let mesh = &piece.mesh;
        if mesh.uv_seams().is_empty() {
            return false;
        }
        let key =
            (piece.id, [mesh.topology_version(), mesh.edit_version(), mesh.face_version(), mesh.uv_seam_version() + 1]);
        viewport.sync_modeling_edges(device, Some(key), || {
            mesh.uv_seams()
                .iter()
                .filter(|&&[a, b]| {
                    mesh.vertex_triangles(a)
                        .iter()
                        .any(|&t| !mesh.hidden()[t as usize] && mesh.triangles[t as usize].contains(&b))
                })
                .map(|&edge| ModelingEdge {
                    ends: edge.map(|v| mesh.positions[v as usize]),
                    style: ModelingEdgeStyle::UvSeam,
                })
                .collect()
        });
        true
    }

    fn active_uv_layout(&self) -> Option<&Layout> {
        self.uv_view.ready(self.uv_target()?)
    }

    pub(crate) fn uv_picking(&self) -> bool {
        self.uv_seam_wire_piece().is_none()
            && self.uv_view.pick
            && self.active_uv_layout().is_some_and(|layout| layout.count > 0)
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
