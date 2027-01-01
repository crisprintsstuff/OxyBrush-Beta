//! Linked UV inspection, seam marking, and unwrap previews for Paint.

use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    thread::JoinHandle,
};

use egui::{Color32, PointerButton, Pos2, Rect, Stroke, Ui};
use glam::{DAffine2, Vec2};
use oxy_mesh::{Mesh, render_material::MAX_TEXTURE_PAINT_TRIANGLES};
use oxy_render::{ModelingEdge, ModelingEdgeStyle, UvDraft, UvInspection};
use oxy_topo::unwrap::UnwrapSolver;
use oxy_topo::unwrap::{ExtraCuts, UnwrapError, UnwrapReview};
use oxy_topo::uv_edit::{
    self, AlignMode, CylinderProjection, IslandScaleStats, Projection, ProjectionAxis, SphereProjection, UvEdge,
};

use crate::{editor::Editor, settings::UiLayout, workspace::Workspace};

mod checks;
mod edges;
mod faces;
mod frame;
mod island_seams;
mod island_transform;
mod line;
mod live;
mod matching;
mod merge;
mod morph;
mod packing;
mod pins;
mod pivot;
mod proportional;
mod regions;
mod remap;
mod seam_loop;
mod seam_mirror;
mod seam_path;
mod selection;
mod snapping;
mod stitch_issue;
use stitch_issue::StitchIssue;
mod wire;
use edges::{EdgeEdit, EdgeEditor, edge_distance_sq};
use island_transform::{IslandEditor, primary_release};
use selection::{Basis, Component, Hits, Modify, SelectionGesture};
pub(crate) use wire::UvTargetFormat;
use wire::Wire;

const UV_DIVIDER_WIDTH: f32 = 8.0;
const MIN_PANE_WIDTH: f32 = 172.0;
const SEAM_PICK_PT: f32 = 9.0;
const SEAM_COLOR: Color32 = Color32::from_rgb(255, 148, 31);
const PROPOSED_COLOR: Color32 = Color32::from_rgb(65, 216, 238);
const STRETCH_COLOR: Color32 = Color32::from_rgb(242, 198, 83);
const OVERLAP_COLOR: Color32 = Color32::from_rgb(255, 104, 126);
const ACTIVE_ISLAND_COLOR: Color32 = Color32::from_rgb(80, 194, 252);
const PIN_COLOR: Color32 = Color32::from_rgb(108, 226, 177);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SeamTool {
    #[default]
    Inspect,
    Mark,
    Waypoints,
    Clear,
    Pin,
}

fn seam_editable(piece: &oxy_doc::Piece) -> bool {
    piece.visible
        && piece.multires.is_none()
        && piece.link.is_none()
        && !piece.is_spheres()
        && piece.mesh.triangle_count() <= MAX_TEXTURE_PAINT_TRIANGLES
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Toolbar {
    #[default]
    Full,
    Edit,
    Layout,
    Seams,
}

#[derive(Default)]
pub(crate) struct UvView {
    toolbar: Toolbar,
    morph: Option<morph::Preview>,
    pub open: bool,
    shown: bool,
    pane_rect: Option<Rect>,
    pane_fraction: Option<f32>,
    hovered_uv: Option<Vec2>,
    merge: merge::MergeTools,
    projection: Projection,
    pack_options: oxy_topo::unwrap::PackOptions,
    checker: bool,
    hide_pin_markers: bool,
    hide_matching_seam: bool,
    matching: matching::Overlay,
    checks: checks::Checks,
    paint_on_model: bool,
    edge_editor: EdgeEditor,
    island_editor: IslandEditor,
    live_drag: Option<live::Drag>,
    pub(crate) seam_tool: SeamTool,
    seam_path: Option<seam_path::Pick>,
    pub(crate) seam_mirror_axis: Option<usize>,
    regions: regions::Regions,
    component: Component,
    selection_gesture: SelectionGesture,
    last_pick: Option<line::Click>,
    points: HashSet<u32>,
    faces: HashSet<usize>,
    active_face: Option<usize>,
    active_uv: Option<pivot::Active>,
    face_overlay: faces::Overlay,
    selection_revision: u64,
    basis: Option<Basis>,
    selected: Vec<u32>,
    target: Option<Target>,
    layout: Option<Layout>,
    pending: Option<(Target, JoinHandle<Layout>)>,
    layout_job: Option<LayoutJob>,
    stitch_issue: Option<Box<StitchIssue>>,
    draft: Option<LayoutDraft>,
    next_draft: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    document: u64,
    piece: u64,
    topology: u64,
    uv: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutTarget {
    layout: Target,
    geometry: u64,
    faces: u64,
    seams: u64,
    pins: u64,
}

struct LayoutDraft {
    target: LayoutTarget,
    layout: Layout,
    operation: DraftOperation,
    proposed: Vec<[u32; 2]>,
    review: UnwrapReview,
    show_proposed: bool,
    show_stretch: bool,
    show_overlap: bool,
    revision: u64,
}

impl LayoutDraft {
    fn island_seams(&self) -> bool {
        matches!(self.operation, DraftOperation::IslandSeams(_))
    }

    fn locks_selection(&self) -> bool {
        matches!(
            self.operation,
            DraftOperation::Transform { .. }
                | DraftOperation::Merge { .. }
                | DraftOperation::IslandSeams(_)
                | DraftOperation::Pack(Some(_))
        )
    }

    fn visible_marks<'a>(&'a self, marks: &'a [[u32; 2]]) -> &'a [[u32; 2]] {
        match &self.operation {
            DraftOperation::IslandSeams(plan) => plan.marks(marks),
            _ if self.ignores_marks() => &[],
            _ => marks,
        }
    }

    fn ignores_marks(&self) -> bool {
        matches!(self.operation, DraftOperation::UnwrapGroups { mode: GroupCuts::Borders, .. })
    }

    fn highlights(&self, view: &edges::UvCanvas, [lo, hi]: [Vec2; 2]) -> egui::Mesh {
        self.layout.highlights(
            view,
            [lo, hi],
            [
                (if self.show_stretch { &self.review.stretched } else { &[] }, STRETCH_COLOR),
                (if self.show_overlap { &self.review.overlapping } else { &[] }, OVERLAP_COLOR),
            ],
        )
    }
}

struct LayoutJob {
    target: Option<LayoutTarget>,
    message: &'static str,
    transform: Option<DAffine2>,
    commit: bool,
    preserve_selection: bool,
    worker: JoinHandle<Result<LayoutDraft, LayoutFailure>>,
}

struct LayoutFailure {
    message: String,
    stitch: Option<Box<StitchIssue>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupCuts {
    Marks,
    Borders,
    BordersAndMarks,
}

impl GroupCuts {
    fn label(self) -> &'static str {
        match self {
            Self::Marks => "Marked seams",
            Self::Borders => "Face groups",
            Self::BordersAndMarks => "Face groups + marked seams",
        }
    }
}

enum LayoutAction {
    SelectionHint(&'static str),
    FrameSelected,
    MarkSuggested,
    Waypoint(seam_path::Action),
    Unwrap,
    Preview(LayoutRequest),
    Edit(LayoutRequest),
    Apply,
    Cancel,
    Pins(pins::Action),
}

enum AlignSelection {
    Points(Vec<u32>),
    Edges(Vec<UvEdge>),
}

enum LayoutRequest {
    Remap(remap::Edit),
    Project { options: Projection, whole: bool },
    FollowQuads(usize),
    Align(AlignMode, AlignSelection),
    Unwrap,
    UnwrapGroups(GroupCuts),
    Pack(Option<Vec<u32>>, Option<oxy_topo::unwrap::PackOptions>),
    IslandSeams(Option<Vec<u32>>),
    AverageScale { selected: Option<Vec<u32>>, pack: bool },
    Edge(EdgeEdit),
    Merge { mode: merge::Mode, selection: Vec<u32>, fans: Vec<u32> },
    Relax,
    RelaxRegion,
    RelaxShells(Vec<u32>),
    ReunwrapIsland(u32),
    UnwrapRegion,
    UnwrapFaces,
    SplitFaces,
    SplitPoints(Vec<u32>),
    Transform { islands: Vec<u32>, transform: DAffine2 },
    TransformCorners { corners: Vec<(usize, [bool; 3])>, transform: DAffine2 },
    Live { source: Arc<live::Source>, transform: DAffine2 },
}

impl LayoutRequest {
    fn transform(&self) -> Option<DAffine2> {
        match self {
            Self::Transform { transform, .. }
            | Self::TransformCorners { transform, .. }
            | Self::Live { transform, .. } => Some(*transform),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum FaceMapping {
    Auto,
    Projected { name: &'static str, area_percent: Option<f64> },
}

fn projected_area_percent(before: &[[Vec2; 3]], after: &[[Vec2; 3]], faces: &[usize]) -> Option<f64> {
    if before.len() != after.len() {
        return None;
    }
    let area = |layout: &[[Vec2; 3]]| {
        faces
            .iter()
            .map(|&i| {
                let [a, b, c] = layout[i].map(|p| p.as_dvec2());
                (b - a).perp_dot(c - a).abs()
            })
            .sum::<f64>()
    };
    let original = area(before);
    (original > 0.).then(|| 100. * area(after) / original)
}

enum DraftOperation {
    IslandSeams(island_seams::Plan),
    FollowQuads { quads: usize, previous_stretch: usize, outside_base_tile: bool },
    Align(AlignMode),
    Pack(Option<packing::Summary>),
    AverageScale { stats: IslandScaleStats, previous_stretch: usize, previous_overlap: Option<usize> },
    Unwrap { outside_base_tile: bool },
    UnwrapGroups { mode: GroupCuts, borders: usize, extra: usize, outside_base_tile: bool },
    Cut { outside_base_tile: bool },
    SplitComponents { extension: Option<[u32; 2]> },
    SplitFaces { patches: usize, outside_base_tile: bool },
    Merge { preview: merge::Preview, previous_stretch: usize, previous_overlap: Option<usize> },
    StitchChain { previous_stretch: usize, outside_base_tile: bool, sides: Box<edges::StitchSides> },
    Relax { previous_stretch: usize },
    RelaxSelected { previous_stretch: usize, faces: usize },
    ReunwrapIsland { previous_stretch: usize, outside_base_tile: bool },
    UnwrapFaces { previous_stretch: usize, outside_base_tile: bool, triangles: Vec<usize>, mapping: FaceMapping },
    ProjectPiece { name: &'static str, previous_stretch: usize, outside_base_tile: bool },
    UnwrapRegion { previous_stretch: usize, outside_base_tile: bool, faces: usize },
    Transform { islands: Vec<u32>, outside_base_tile: bool, flipped_faces: usize },
}

struct Layout {
    hidden: Vec<bool>,
    islands: Vec<u32>,
    corners: Vec<[Vec2; 3]>,
    fans: Vec<u32>,
    edges: Vec<Edge>,
    polygons: Vec<usize>,
    face_edges: Vec<[u32; 3]>,
    bounds: [Vec2; 2],
    island_bounds: HashMap<u32, [Vec2; 2]>,
    count: usize,
}

struct Edge {
    vertices: [u32; 2],
    positions: [Vec2; 2],
    corners: [u8; 2],
    face: usize,
    shared: bool,
    inner: bool,
    slot: u32,
}

impl Layout {
    fn visible(&self, face: usize) -> bool {
        let id = self.islands[face];
        id != 0 && !self.hidden.get(id as usize).copied().unwrap_or(false)
    }

    #[cfg(test)]
    fn build(triangles: Vec<[u32; 3]>, corners: Vec<[Vec2; 3]>) -> Self {
        Self::build_polygons(triangles, corners, &HashSet::new())
    }

    fn build_polygons(triangles: Vec<[u32; 3]>, corners: Vec<[Vec2; 3]>, diagonals: &oxy_mesh::EdgeSet) -> Self {
        let mut polygons: Vec<_> = (0..triangles.len()).collect();
        let mut face_edges = vec![[0; 3]; triangles.len()];
        let mut parents: Vec<_> = (0..triangles.len()).collect();
        let mut uv_parents: Vec<_> = (0..corners.len() * 3).collect();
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
            for (slot, (a, b)) in [(0, 1), (1, 2), (2, 0)].into_iter().enumerate() {
                let (a, b) = if indices[a] <= indices[b] { (a, b) } else { (b, a) };
                let bits = |p: Vec2| p.to_array().map(|v| if v == 0.0 { 0 } else { v.to_bits() });
                // UVs must match at both ends of the same geometric edge.
                let key = ([indices[a], indices[b]], bits(uv[a]), bits(uv[b]));
                let index: usize = *lookup.entry(key).or_insert(edges.len());
                // Stable slot before sorting. Every incident triangle refers
                // to the same UV edge, including the side that doesn't own it.
                face_edges[face][slot] = index as u32;
                if let Some(edge) = edges.get_mut(index) {
                    if diagonals.contains(&edge.vertices) {
                        let a = root(&mut polygons, face);
                        let b = root(&mut polygons, edge.face);
                        polygons[a.max(b)] = a.min(b);
                        edge.inner = true;
                    }
                    let (first, second) = (root(&mut parents, face), root(&mut parents, edge.face));
                    parents[first.max(second)] = first.min(second);
                    for (here, there) in [a, b].into_iter().zip(edge.corners) {
                        let here = root(&mut uv_parents, face * 3 + here);
                        let there = root(&mut uv_parents, edge.face * 3 + there as usize);
                        uv_parents[here.max(there)] = here.min(there);
                    }
                    edge.shared = true;
                } else {
                    edges.push(Edge {
                        vertices: key.0,
                        positions: [uv[a], uv[b]],
                        corners: [a as u8, b as u8],
                        face,
                        shared: false,
                        inner: false,
                        slot: index as u32,
                    });
                }
            }
        }
        let mut count = 0;
        let mut island_bounds = HashMap::<u32, [Vec2; 2]>::new();
        let islands = corners
            .iter()
            .enumerate()
            .map(|(face, &uv)| {
                if !drawable(uv) {
                    return 0;
                }
                let island = root(&mut parents, face);
                count += usize::from(island == face);
                let id = island as u32 + 1;
                let bounds = island_bounds.entry(id).or_insert([uv[0]; 2]);
                for p in uv {
                    bounds[0] = bounds[0].min(p);
                    bounds[1] = bounds[1].max(p);
                }
                id
            })
            .collect();
        // Stable partition keeps each run in face order for model picking.
        edges.sort_by_key(|edge| edge.shared);
        let fans = (0..uv_parents.len()).map(|i| root(&mut uv_parents, i) as u32).collect();
        for i in 0..polygons.len() {
            polygons[i] = root(&mut polygons, i);
        }
        Self {
            hidden: Vec::new(),
            islands,
            corners,
            fans,
            edges,
            polygons,
            face_edges,
            bounds: [lo, hi],
            island_bounds,
            count,
        }
    }

    fn selection_pivot(&self, selected: &[u32]) -> Option<Vec2> {
        let [lo, hi] = selected
            .iter()
            .filter_map(|id| self.island_bounds.get(id).copied())
            .reduce(|[lo, hi], [a, b]| [lo.min(a), hi.max(b)])?;
        Some(0.5 * lo + 0.5 * hi)
    }

    fn point_pivot(&self, fans: &HashSet<u32>) -> Option<Vec2> {
        let [lo, hi] = fans
            .iter()
            .copied()
            .map(|point| {
                let index = point as usize;
                [self.corners[index / 3][index % 3]; 2]
            })
            .reduce(|[lo, hi], [a, b]| [lo.min(a), hi.max(b)])?;
        Some((lo + hi) * 0.5)
    }

    fn pick_pin(&self, point: Vec2, radius: f32, island: Option<u32>) -> Option<u32> {
        let mut best = None::<(bool, f32, u32)>;
        for (index, (&fan, uv)) in self.fans.iter().zip(self.corners.iter().flatten()).enumerate() {
            let id = self.islands[index / 3];
            if fan as usize != index || !self.visible(index / 3) {
                continue;
            }
            let distance = uv.distance_squared(point);
            let preferred = Some(id) == island;
            if distance <= radius * radius
                && best.is_none_or(|(was_preferred, nearest, _)| {
                    (preferred && !was_preferred) || (preferred == was_preferred && distance < nearest)
                })
            {
                best = Some((preferred, distance, fan));
            }
        }
        best.map(|(_, _, fan)| fan)
    }

    fn faces_at(&self, point: Vec2) -> impl Iterator<Item = usize> + '_ {
        self.corners
            .iter()
            .enumerate()
            .filter_map(move |(face, &uv)| (self.visible(face) && faces::contains(uv, point)).then_some(face))
    }

    fn pick(&self, point: Vec2, selected: Option<u32>) -> Option<u32> {
        let mut ids = self.faces_at(point).map(|face| self.islands[face]);
        let first = ids.next()?;
        if let Some(id) = selected
            && first != id
            && ids.any(|candidate| candidate == id)
        {
            return Some(id);
        }
        Some(first)
    }
}

fn root(parents: &mut [usize], mut face: usize) -> usize {
    while parents[face] != face {
        parents[face] = parents[parents[face]];
        face = parents[face];
    }
    face
}

fn align_controls(ui: &mut Ui, enabled: bool, count: usize) -> Option<AlignMode> {
    let mut request = None;
    ui.horizontal_wrapped(|ui| {
        ui.label("Align");
        for (mode, label, hint) in [
            (AlignMode::Horizontal, "Horizontal", "Set V to the average or a selected pin's V. Keep U unchanged."),
            (AlignMode::Vertical, "Vertical", "Set U to the average or a selected pin's U. Keep V unchanged."),
            (
                AlignMode::Straighten,
                "Straighten",
                "Straighten open rows between endpoints and pins. Keep relative spacing.",
            ),
        ] {
            let row = mode == AlignMode::Straighten;
            if ui
                .add_enabled(enabled && count >= if row { 3 } else { 2 }, egui::Button::new(label))
                .on_hover_text(hint)
                .on_disabled_hover_text(if row {
                    "Select an open row of at least three UV points"
                } else {
                    "Select two UV points or an edge"
                })
                .clicked()
            {
                request = Some(mode);
            }
        }
    });
    request
}

fn drawable(uv: [Vec2; 3]) -> bool {
    let [a, b, c] = uv;
    let area = (b - a).perp_dot(c - a);
    area.is_finite() && area != 0.0
}

impl UvView {
    #[cfg(test)]
    pub(crate) fn assert_test_bounds(&self) {
        let layout = self.layout.as_ref().unwrap();
        let fans = HashSet::new();
        let mut picks =
            snapping::Selection { layout, fans: &fans, shells: &self.selected, pins: &[], cursor: Vec2::ZERO };
        let large = DAffine2::from_translation(glam::DVec2::splat(2.));
        assert_eq!(picks.limit(large, false), large);
        let t = picks.limit(large, self.island_editor.bounds);
        assert!((t.translation - glam::DVec2::new(0.6, 0.1)).length() < 1e-6);
        assert_eq!(picks.limit(DAffine2::from_scale(glam::DVec2::splat(2.)), true), DAffine2::IDENTITY);
        picks.pins = &[0];
        assert_eq!(picks.limit(large, true), DAffine2::IDENTITY);
    }

    fn transform_fans(&self, triangles: &[[u32; 3]], layout: &Layout) -> HashSet<u32> {
        match self.component {
            Component::Shell => HashSet::new(),
            Component::Point => self.points.clone(),
            Component::Face => layout.face_fans(self.face_overlay.triangles()).collect(),
            Component::Edge => self
                .edge_editor
                .selection()
                .flat_map(|edge| {
                    edge.vertices.into_iter().filter_map(move |vertex| {
                        let corner = triangles.get(edge.face)?.iter().position(|&v| v == vertex)?;
                        layout.fans.get(edge.face * 3 + corner).copied()
                    })
                })
                .collect(),
        }
    }

    fn transform_request(&self, layout: &Layout, fans: &HashSet<u32>, transform: DAffine2) -> LayoutRequest {
        match self.component {
            Component::Shell => LayoutRequest::Transform { islands: self.selected.clone(), transform },
            Component::Point | Component::Edge | Component::Face => {
                let corners = layout
                    .fans
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .enumerate()
                    .filter_map(|(face, ids)| {
                        let touched = ids.map(|id| fans.contains(&id));
                        touched.iter().any(|&yes| yes).then_some((face, touched))
                    })
                    .collect();
                LayoutRequest::TransformCorners { corners, transform }
            }
        }
    }

    fn clear_islands(&mut self) {
        self.selected.clear();
        self.basis = None;
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.island_editor.cancel();
    }

    fn select_island(&mut self, island: Option<u32>, change: Modify) {
        self.select_hits(Hits { shells: island.into_iter().collect(), ..Hits::default() }, change);
    }

    fn split_pane(&mut self, ui: &Ui, canvas: Rect) -> (Rect, Rect) {
        let first = canvas.left() + MIN_PANE_WIDTH + 0.5 * UV_DIVIDER_WIDTH;
        let last = canvas.right() - MIN_PANE_WIDTH - 0.5 * UV_DIVIDER_WIDTH;
        let default_width = (canvas.width() * 0.36).min(440.0);
        let width = self.pane_fraction.map_or(default_width, |ratio| canvas.width() * ratio);
        let mut x = (canvas.right() - width).clamp(first, last);
        let handle =
            Rect::from_x_y_ranges((x - 0.5 * UV_DIVIDER_WIDTH)..=(x + 0.5 * UV_DIVIDER_WIDTH), canvas.y_range());
        let response = ui.interact(handle, ui.scope_id().with("uv_divider"), egui::Sense::drag());
        let response = response.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
        if response.dragged_by(PointerButton::Primary)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            x = pointer.x.clamp(first, last);
            self.pane_fraction = Some((canvas.right() - x) / canvas.width());
        }
        let line = if response.hovered() || response.dragged() {
            Stroke::new(2.0, ui.visuals().selection.bg_fill)
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke
        };
        let model = Rect::from_min_max(canvas.min, Pos2::new(x - 0.5 * UV_DIVIDER_WIDTH, canvas.bottom()));
        let pane = Rect::from_min_max(Pos2::new(x + 0.5 * UV_DIVIDER_WIDTH, canvas.top()), canvas.max);
        let divider = Rect::from_x_y_ranges(model.right()..=pane.left(), canvas.y_range());
        ui.painter().rect_filled(divider, 0.0, ui.visuals().panel_fill);
        ui.painter().vline(x, canvas.y_range(), line);
        self.pane_rect = Some(Rect::from_min_max(Pos2::new(model.right(), canvas.top()), canvas.max));
        (model, pane)
    }

    fn displayed_selection(&self) -> &[u32] {
        if let Some(LayoutDraft { operation: DraftOperation::Transform { islands, .. }, .. }) = &self.draft {
            islands
        } else {
            &self.selected
        }
    }

    fn sync(&mut self, target: Option<(Target, &Mesh)>, ctx: &egui::Context) {
        let key = target.map(|(key, _)| key);
        if self.target != key {
            self.live_drag = None;
            let piece = |target: Option<Target>| target.map(|t| (t.document, t.piece, t.topology));
            if piece(self.target) != piece(key) {
                self.edge_editor.fit();
                self.paint_on_model = false;
            }
            self.edge_editor.clear();
            self.points.clear();
            self.faces.clear();
            self.active_uv = None;
            self.active_face = None;
            self.face_overlay = Default::default();
            self.selection_gesture.cancel();
            self.clear_islands();
            self.last_pick = None;
            self.target = key;
            self.layout = None;
        }
        if self.pending.as_ref().is_some_and(|(_, job)| job.is_finished()) {
            self.finish_pending_layout();
        }
        if let Some((key, mesh)) = target
            && self.pending.is_none()
            && self.layout.is_none()
        {
            let triangles = mesh.triangles.clone();
            let diagonals = faces::diagonals(mesh);
            let uvs = mesh.uvs().to_vec();
            let ctx = ctx.clone();
            self.pending = Some((
                key,
                std::thread::spawn(move || {
                    let layout = Layout::build_polygons(triangles, uvs, &diagonals);
                    ctx.request_repaint();
                    layout
                }),
            ));
        }
        if self.pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn finish_pending_layout(&mut self) {
        if let Some((key, job)) = self.pending.take()
            && self.target == Some(key)
        {
            self.layout = job.join().ok();
        }
    }

    fn ready(&self, target: Target) -> Option<&Layout> {
        self.layout.as_ref().filter(|_| self.target == Some(target))
    }

    pub(crate) fn inspection(&self, target: Target) -> Option<UvInspection<'_>> {
        if let Some(draft) = self.draft.as_ref().filter(|draft| draft.target.layout == target) {
            if draft.island_seams() {
                return self.checker.then_some(UvInspection {
                    islands: &draft.layout.islands,
                    checker: true,
                    selected: None,
                    draft: None,
                });
            }
            return Some(UvInspection {
                islands: &draft.layout.islands,
                checker: true,
                selected: self.displayed_selection().last().copied(),
                draft: Some(UvDraft { corners: &draft.layout.corners, revision: draft.revision }),
            });
        }
        let layout = self.ready(target)?;
        if let Some(drag) = &self.live_drag
            && drag.key.0.layout == target
            && let Some(corners) = &drag.corners
        {
            return Some(UvInspection {
                islands: &layout.islands,
                checker: true,
                selected: None,
                draft: Some(UvDraft { corners, revision: drag.revision }),
            });
        }
        if let Some(checks) = self.checks.inspection(layout, self.checker) {
            return Some(checks);
        }
        if !self.face_overlay.is_empty() {
            return Some(self.face_overlay.inspection(layout, self.checker));
        }
        (self.checker || !self.selected.is_empty()).then_some(UvInspection {
            islands: &layout.islands,
            checker: self.checker,
            selected: self.selected.last().copied(),
            draft: None,
        })
    }

    fn pending_transform(&self) -> Option<DAffine2> {
        self.layout_job.as_ref().filter(|job| job.commit && job.target.is_some())?.transform
    }

    fn sync_layout_job(&mut self, current: Option<LayoutTarget>, ctx: &egui::Context) -> Option<String> {
        if let Some(stale) = self.draft.take_if(|draft| Some(draft.target) != current)
            && !stale.island_seams()
        {
            self.clear_islands();
        }
        self.stitch_issue.take_if(|issue| Some(issue.target) != current || issue.selection != self.selection_revision);
        let job = self.layout_job.as_mut()?;
        if job.target != current {
            job.target = None;
        }
        if !job.worker.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return None;
        }
        let job = self.layout_job.take().expect("finished unwrap");
        let result = job.worker.join();
        job.target?;
        match result {
            Ok(Ok(mut draft)) => {
                if let DraftOperation::StitchChain { sides, .. } = &mut draft.operation
                    && let Some(old) = &mut self.draft
                {
                    if let DraftOperation::StitchChain { sides: previous, .. } = &mut old.operation {
                        sides.original_count = previous.original_count;
                        sides.remaining = std::mem::take(&mut previous.remaining);
                    }
                    sides.last_stretch = Some(old.review.stretched.len());
                    draft.show_proposed = old.show_proposed;
                    draft.show_stretch = old.show_stretch;
                    draft.show_overlap = old.show_overlap;
                }
                if !matches!(
                    draft.operation,
                    DraftOperation::Align(_) | DraftOperation::Transform { .. } | DraftOperation::Merge { .. }
                ) {
                    if self.layout.as_ref().is_some_and(|layout| layout.bounds != draft.layout.bounds) {
                        self.edge_editor.fit();
                    }
                    if !matches!(
                        draft.operation,
                        DraftOperation::Pack(_)
                            | DraftOperation::IslandSeams(_)
                            | DraftOperation::AverageScale { .. }
                            | DraftOperation::RelaxSelected { .. }
                            | DraftOperation::UnwrapFaces { .. }
                            | DraftOperation::FollowQuads { .. }
                            | DraftOperation::SplitFaces { .. }
                            | DraftOperation::SplitComponents { .. }
                    ) {
                        self.clear_islands();
                    }
                }
                self.draft = Some(draft);
                None
            }
            Ok(Err(LayoutFailure { message: error, stitch })) => {
                self.stitch_issue = stitch.filter(|issue| issue.selection == self.selection_revision);
                if let Some(LayoutDraft { operation: DraftOperation::StitchChain { sides, .. }, .. }) = &mut self.draft
                {
                    sides.error = Some(format!("Kept previous preview. {error}"));
                }
                Some(error)
            }
            Err(_) => Some("Couldn't prepare the UV preview.".into()),
        }
    }

    fn projection_controls(&mut self, ui: &mut Ui) -> Option<LayoutAction> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Projection");
            for (option, label) in [
                (Projection::Cylinder(CylinderProjection::default()), "Cylinder"),
                (Projection::Sphere(SphereProjection::default()), "Sphere"),
                (Projection::Cube { rotation_degrees: glam::Vec3::ZERO }, "Cube"),
                (Projection::Smart { angle_degrees: 55., margin: 0.002 }, "Smart UV Project"),
                (Projection::Lightmap { resolution: 2048, gutter: 2 }, "Lightmap Pack"),
            ] {
                let selected = std::mem::discriminant(&self.projection) == std::mem::discriminant(&option);
                if ui.selectable_label(selected, label).clicked() && !selected {
                    self.projection = option;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Unwrap");
            for (solver, label) in [
                (UnwrapSolver::Conformal, "Conformal"),
                (UnwrapSolver::AngleBased, "Angle Based"),
                (UnwrapSolver::MinimumStretch, "Minimum Stretch"),
            ] {
                let current = matches!(self.projection, Projection::Unwrap { solver: s, .. } if s == solver);
                if ui.selectable_label(current, label).clicked() {
                    self.projection = Projection::Unwrap { solver, allow_extra_cuts: self.regions.allow_extra_cuts };
                }
            }
        });
        ui.add_enabled_ui(self.seam_tool == SeamTool::Inspect && !self.regions.enabled, |ui| {
            let mut angular = |axis_choice: &mut ProjectionAxis, seam: &mut f32| {
                ui.horizontal(|ui| {
                    ui.label("Axis");
                    for (axis, label) in [
                        (ProjectionAxis::Auto, "Auto"),
                        (ProjectionAxis::X, "X"),
                        (ProjectionAxis::Y, "Y"),
                        (ProjectionAxis::Z, "Z"),
                    ] {
                        ui.selectable_value(axis_choice, axis, label);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Seam angle");
                    ui.add(egui::DragValue::new(seam).range(-180.0..=180.0).suffix("°"))
                        .on_hover_text("Rotate the opening around the axis. A complete marked seam takes priority.");
                });
            };
            match &mut self.projection {
                Projection::Unwrap { solver, allow_extra_cuts } => {
                    *allow_extra_cuts = self.regions.allow_extra_cuts;
                    ui.small(match solver {
                        UnwrapSolver::Conformal => "Fit angles with a free boundary.",
                        UnwrapSolver::AngleBased => "Reduce the difference between surface and UV angles.",
                        UnwrapSolver::MinimumStretch => "Relax directional stretch across the chart and its border.",
                    });
                    ui.small("Use marked seams to open closed surfaces or allow extra cuts.");
                }
                Projection::Lightmap { resolution, gutter } => {
                    ui.horizontal(|ui| {
                        ui.label("Texture size");
                        ui.add(egui::DragValue::new(resolution).range(64..=16384).suffix(" px"));
                    });
                    *gutter = (*gutter).min(*resolution / 8);
                    ui.horizontal(|ui| {
                        ui.label("Gutter per side");
                        ui.add(egui::DragValue::new(gutter).range(1..=*resolution / 8).suffix(" px"));
                    });
                    ui.small("Pack flat patches in one tile. Pins stay fixed. Apply replaces the current UVs.");
                }
                Projection::Smart { angle_degrees, margin } => {
                    ui.horizontal(|ui| {
                        ui.label("Angle limit");
                        ui.add(egui::DragValue::new(angle_degrees).range(1.0..=85.0).suffix("°")).on_hover_text(
                            "Maximum tilt from the projection plane. Lower angles make more cuts to reduce stretch.",
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Island margin");
                        ui.add(egui::DragValue::new(margin).speed(0.0001).range(0.0..=0.1).fixed_decimals(4))
                            .on_hover_text(
                                "Padding on each side of moving shells in tile units. Pinned shells stay fixed.",
                            );
                    });
                }
                Projection::Cube { rotation_degrees } => {
                    ui.label("Box rotation");
                    ui.horizontal_wrapped(|ui| {
                        for (i, label) in ["X ", "Y ", "Z "].into_iter().enumerate() {
                            ui.add(
                                egui::DragValue::new(&mut rotation_degrees[i])
                                    .prefix(label)
                                    .range(-180.0..=180.0)
                                    .suffix("°"),
                            );
                        }
                    });
                }
                Projection::Cylinder(c) => angular(&mut c.axis, &mut c.seam_degrees),
                Projection::Sphere(s) => {
                    angular(&mut s.axis, &mut s.seam_degrees);
                    s.allow_extra_cuts = self.regions.allow_extra_cuts;
                    ui.horizontal(|ui| {
                        ui.label("Pole tilt");
                        ui.add(egui::DragValue::new(&mut s.tilt_degrees).range(-90.0..=90.0).suffix("°"))
                            .on_hover_text(
                                "Tilt the pole toward +X, or +Y for the X axis. The seam turns around the tilted axis.",
                            );
                    });
                    ui.small("The poles form separate caps. Allow extra cuts to open concave details.");
                }
            }
            ui.separator();
            let selected = self.component == Component::Face && !self.faces.is_empty();
            for (whole, label) in [(false, "Preview selected faces"), (true, "Preview whole piece")] {
                if ui
                    .add_enabled(whole || selected, egui::Button::new(label))
                    .on_disabled_hover_text("Select UV faces first")
                    .clicked()
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::Project { options: self.projection, whole }));
                    ui.close();
                }
            }
        })
        .response
        .on_disabled_hover_text("Use Inspect with Preview seam regions off");
        action
    }

    fn layout_controls(&mut self, ui: &mut Ui, enabled: bool, has_textures: bool) -> Option<LayoutAction> {
        let mut action = None;
        if let Some(LayoutDraft { operation: DraftOperation::IslandSeams(plan), proposed, .. }) = &mut self.draft {
            return plan.controls(ui, enabled, proposed.len());
        }
        // Keep face actions separate so the following menu has room to open.
        if self.draft.is_none()
            && self.layout_job.is_none()
            && self.component == Component::Face
            && self.seam_tool == SeamTool::Inspect
            && !self.regions.enabled
        {
            let ready = enabled && !self.faces.is_empty();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Auto Unwrap Selected Faces…"))
                    .on_hover_text("Rebuild just the selected faces. Keep pins and all other UVs fixed.")
                    .on_disabled_hover_text("Select faces in the UV pane or on the model")
                    .clicked()
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::UnwrapFaces));
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Split Selected Faces…"))
                    .on_hover_text("Detach selected patches at their current size. Other UVs stay fixed.")
                    .on_disabled_hover_text("Select part of a shell in the UV pane or on the model")
                    .clicked()
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::SplitFaces));
                }
                let active = self.active_face.filter(|id| self.faces.contains(id));
                if ui.add_enabled(ready && self.faces.len() >= 2 && active.is_some(), egui::Button::new("Follow Active Quads…"))
                    .on_hover_text("Extend the bright quad's grid across connected selected quads. Shift-click to change the reference.")
                    .on_disabled_hover_text("Select connected faces, then Shift-click a reference quad")
                    .clicked() && let Some(id) = active
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::FollowQuads(id)));
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            if self.draft.is_some() {
                if self.layout_job.is_some() {
                    ui.spinner();
                    ui.label("Refitting stitch…");
                } else if ui.add_enabled(enabled, egui::Button::new("Apply UV layout")).clicked() {
                    action = Some(LayoutAction::Apply);
                }
                if ui.button("Cancel").clicked() {
                    action = Some(LayoutAction::Cancel);
                }
            } else if let Some(job) = &self.layout_job
                && self.pending_transform().is_none()
            {
                ui.spinner();
                if job.target.is_some() {
                    ui.label(job.message);
                    if ui.button("Cancel").clicked() {
                        action = Some(LayoutAction::Cancel);
                    }
                } else {
                    ui.label("Finishing previous UV preview…");
                }
            } else {
                if ui
                    .add_enabled(enabled, egui::Button::new("Auto Unwrap…"))
                    .on_hover_text("Preview packed UV islands using marked seams and existing UV connectivity")
                    .clicked()
                {
                    action = Some(LayoutAction::Unwrap);
                }
                ui.add_enabled_ui(enabled, |ui| {
                    let config =
                        egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                    egui::menu::MenuButton::new("Unwrap by…").config(config).ui(ui, |ui| {
                        self.regions.cut_option(ui);
                        ui.separator();
                        for (mode, tip) in [
                            (
                                GroupCuts::Borders,
                                "Cut at face group borders. Ignore saved seam marks for this preview.",
                            ),
                            (GroupCuts::BordersAndMarks, "Cut at face group borders and all marked seams."),
                        ] {
                            if ui.button(mode.label()).on_hover_text(tip).clicked() {
                                action = Some(LayoutAction::Preview(LayoutRequest::UnwrapGroups(mode)));
                                ui.close();
                            }
                        }
                        ui.separator();
                        if let Some(preview) = self.projection_controls(ui) {
                            action = Some(preview);
                        }
                    });
                });
                let mapped = enabled && self.layout.as_ref().is_some_and(|layout| layout.count > 0);
                if ui
                    .add_enabled(mapped, egui::Button::new("Pack all"))
                    .on_hover_text(
                        "Fit all existing shells into the 0–1 tile without unwrapping. Pins move with shells.",
                    )
                    .clicked()
                {
                    action = Some(LayoutAction::Edit(LayoutRequest::Pack(None, None)));
                }
                let shells = self.component == Component::Shell && !self.selected.is_empty();
                if ui
                    .add_enabled(mapped && shells, egui::Button::new("Pack selected"))
                    .on_hover_text("Fit selected shells into free space in the 0–1 tile. Other UVs stay fixed.")
                    .on_disabled_hover_text("Select one or more UV shells to pack")
                    .clicked()
                {
                    action = Some(LayoutAction::Edit(LayoutRequest::Pack(Some(self.selected.clone()), None)));
                }
                if self.component == Component::Shell && self.seam_tool == SeamTool::Inspect && !self.regions.enabled {
                    if let Some(preview) = self.pack_controls(ui, mapped, shells) {
                        action = Some(preview);
                    }
                    let seams = ui.add_enabled(
                        mapped,
                        egui::Button::new("Seams from Islands…").wrap_mode(egui::TextWrapMode::Extend),
                    ).on_hover_text("Mark existing UV splits on the model without moving UVs or pins.");
                    if seams.enabled() {
                        egui::Popup::menu(&seams).show(|ui| {
                            for (label, selected) in [("Selected shells", true), ("All islands", false)] {
                                if ui.add_enabled(!selected || shells, egui::Button::new(label))
                                    .on_disabled_hover_text("Select one or more UV shells")
                                    .clicked() {
                                    action = Some(LayoutAction::Preview(LayoutRequest::IslandSeams(
                                        selected.then(|| self.selected.clone()),
                                    )));
                                    ui.close();
                                }
                            }
                        });
                    }
                }
                let average = ui.add_enabled(
                    mapped && !self.regions.enabled,
                    egui::Button::new("Average Island Scale…").wrap_mode(egui::TextWrapMode::Extend),
                );
                if average.enabled() {
                    egui::Popup::menu(&average).show(|ui| {
                        ui.small("Match texel density. Pinned shells stay fixed.");
                        for (label, only_selected, pack) in [
                            ("Selected shells", true, false),
                            ("All shells", false, false),
                            ("Scale and pack selected", true, true),
                            ("Scale and pack all", false, true),
                        ] {
                            if only_selected && pack {
                                ui.separator();
                            }
                            let ready = !only_selected || (shells && self.selected.len() >= 2);
                            let tip = if pack {
                                "Fit the scaled shells in the base tile. Other UVs stay fixed."
                            } else {
                                "Scale around each shell’s center and preserve total UV area. Check overlap before applying."
                            };
                            if ui.add_enabled(ready, egui::Button::new(label))
                                .on_disabled_hover_text("Select at least two unpinned UV shells")
                                .on_hover_text(tip)
                                .clicked()
                            {
                                action = Some(LayoutAction::Preview(LayoutRequest::AverageScale {
                                    selected: only_selected.then(|| self.selected.clone()),
                                    pack,
                                }));
                                ui.close();
                            }
                        }
                    });
                }
                if ui
                    .add_enabled(mapped, egui::Button::new("Relax UVs"))
                    .on_hover_text("Reduce stretch while holding island borders and pins in place")
                    .clicked()
                {
                    action = Some(LayoutAction::Edit(LayoutRequest::Relax));
                }
                if shells
                    && !self.regions.enabled
                    && ui
                        .add_enabled(mapped, egui::Button::new("Relax selected shells…"))
                        .on_hover_text(
                            "Reduce stretch inside the selected shells. Keep borders, marked seams and pins fixed.",
                        )
                        .clicked()
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::RelaxShells(self.selected.clone())));
                }
                let island = self.selected.first().copied().filter(|_| {
                    self.selected.len() == 1
                        && matches!(self.seam_tool, SeamTool::Inspect | SeamTool::Pin)
                        && self.component == Component::Shell
                });
                if ui
                    .add_enabled(enabled && island.is_some(), egui::Button::new("Re-unwrap island"))
                    .on_hover_text("Rebuild only the selected island's UVs")
                    .on_disabled_hover_text("Select one shell in the UV pane or on the model")
                    .clicked()
                    && let Some(island) = island
                {
                    action = Some(LayoutAction::Edit(LayoutRequest::ReunwrapIsland(island)));
                }
            }
        });
        if self.draft.is_some() && has_textures {
            ui.small("Applying changes where existing textures appear on the mesh.");
        }
        if let Some(draft) = &self.draft {
            match draft.operation {
                DraftOperation::Merge { ref preview, .. } => preview.summary(ui),
                DraftOperation::StitchChain { outside_base_tile, ref sides, .. } => {
                    if let Some(edit) =
                        sides.controls(ui, enabled && self.layout_job.is_none(), draft.review.stretched.len())
                    {
                        action = Some(LayoutAction::Preview(LayoutRequest::Edge(edit)));
                    }
                    if sides.fit.relocated {
                        ui.label(
                            egui::RichText::new("Both shells will move. Check their outlines and stretch.")
                                .color(ui.visuals().warn_fg_color),
                        );
                    } else if sides.held.is_none() {
                        ui.small("Relaxing both sides of the join · Pins fixed");
                    } else {
                        ui.small(if sides.held == Some(0) {
                            "B moves to A · A and pins fixed"
                        } else {
                            "A moves to B · B and pins fixed"
                        });
                    }
                    if outside_base_tile {
                        ui.small("The join extends outside the tile. Use Pack all after applying to fit it.");
                    }
                }
                DraftOperation::SplitComponents { extension } => {
                    if let Some([a, b]) = extension {
                        ui.colored_label(ui.visuals().warn_fg_color, format!("Includes one extra edge ({a}–{b}) to open the tip. Select two edges to choose the direction."));
                    } else {
                        ui.small("Local split · Other UVs fixed");
                    }
                }
                DraftOperation::FollowQuads { quads, outside_base_tile, .. } => {
                    ui.small(format!("Reached {quads} of {} faces · Reference and pins fixed", self.faces.len()));
                    if outside_base_tile {
                        ui.small("The grid extends outside the base tile.");
                    }
                }
                DraftOperation::SplitFaces { patches, outside_base_tile } => {
                    let noun = if patches == 1 { "patch" } else { "patches" };
                    ui.small(format!("{patches} detached {noun} · Other UVs fixed"));
                    if outside_base_tile {
                        ui.colored_label(ui.visuals().warn_fg_color, "Detached UVs extend outside the base tile.");
                    }
                }
                DraftOperation::Cut { outside_base_tile: true } => {
                    ui.small("The cut placed detached UVs outside the base tile.");
                }
                DraftOperation::ReunwrapIsland { outside_base_tile: true, .. } => {
                    ui.small("The rebuilt island is outside the base tile.");
                }
                DraftOperation::Pack(Some(summary)) => summary.show(ui),
                DraftOperation::AverageScale { stats, .. } => {
                    let placement = if stats.packed { "Packed" } else { "In place" };
                    ui.small(format!("{placement} · {} shells · {} pinned shells skipped", stats.shells, stats.pinned));
                    ui.small(format!("Texel density spread {:.3}× → {:.3}×", stats.before_ratio, stats.after_ratio))
                        .on_hover_text("Highest divided by lowest density among scaled shells. 1× means equal texture detail per surface area.");
                    if !stats.packed && (stats.outside_base_tile || !draft.review.overlapping.is_empty()) {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Check overlaps and tile bounds. Cancel and try Scale and pack to refit.",
                        );
                    }
                }
                DraftOperation::RelaxSelected { faces, .. } => {
                    ui.small(format!("{faces} selected triangles · Borders and pins fixed"));
                }
                DraftOperation::ProjectPiece { name, outside_base_tile, .. } => {
                    ui.small(format!("{name} · Whole piece"));
                    if outside_base_tile {
                        ui.small("Some pinned UVs extend outside the base tile.");
                    }
                }
                DraftOperation::UnwrapFaces { ref triangles, outside_base_tile, mapping, .. } => {
                    let name = match mapping {
                        FaceMapping::Projected { name, .. } => name,
                        FaceMapping::Auto => "Selected faces",
                    };
                    ui.small(format!("{name} · {} triangles · Other UVs fixed", triangles.len()));
                    if let FaceMapping::Projected { area_percent: Some(percent), .. } = mapping {
                        let label = format!("UV area {percent:.1}% of original");
                        if percent < 50. {
                            ui.colored_label(ui.visuals().warn_fg_color, format!("{label} · Less texture detail"))
                                .on_hover_text(
                                    "Try a different seam angle or free space around the pin before applying.",
                                );
                        } else {
                            ui.small(label);
                        }
                    }
                    if outside_base_tile {
                        ui.small("Some pinned UVs extend outside the base tile.");
                    }
                }
                DraftOperation::UnwrapRegion { faces, outside_base_tile, .. } => {
                    ui.small(format!("Selected region · {faces} triangles · Other UVs fixed"));
                    if outside_base_tile {
                        ui.small("Some pinned UVs extend outside the base tile.");
                    }
                }
                DraftOperation::UnwrapGroups { mode, borders, extra, outside_base_tile } => {
                    ui.small(format!("{} · Group border edges {borders} · Extra cuts {extra}", mode.label()));
                    if outside_base_tile {
                        ui.small("Some pinned shells extend outside the base tile.");
                    }
                }
                DraftOperation::Unwrap { outside_base_tile: true } => {
                    ui.small("Some rebuilt UVs are outside the base tile.");
                }
                DraftOperation::Transform { outside_base_tile: true, .. } => {
                    ui.small("The selection extends outside the base tile.");
                }
                _ => {}
            }
        }
        action
    }

    #[cfg(test)]
    pub(crate) fn enable_test_regions(&mut self) {
        self.regions.enabled = true;
    }

    #[cfg(test)]
    pub(crate) fn select_test_border(&mut self, vertices: [u32; 2]) {
        self.finish_pending_layout();
        let edge = self
            .layout
            .as_ref()
            .unwrap()
            .edges
            .iter()
            .find(|edge| !edge.shared && edge.vertices == vertices && edge.positions[0].x < 0.5)
            .unwrap();
        self.select_hits(Hits { edges: vec![(edge.key(), false)], ..Hits::default() }, Modify::Replace);
    }

    #[cfg(test)]
    pub(crate) fn finish_test_layout(&mut self, target: Target) {
        self.finish_pending_layout();
        assert!(self.ready(target).is_some(), "the UV worker should prepare the active layout");
    }

    fn toolbar_controls(&mut self, ui: &mut Ui, mesh: Option<&Mesh>) {
        ui.menu_button("Select…", |ui| {
            for (label, grow) in [("Grow", true), ("Shrink", false)] {
                if ui
                    .add_enabled(
                        self.selection_count() > 0 && self.component != Component::Shell,
                        egui::Button::new(label),
                    )
                    .on_disabled_hover_text("Select UV points, edges or faces")
                    .clicked()
                {
                    self.resize_selection(grow);
                    ui.close();
                }
            }
            ui.separator();
            self.matching_menu(ui, mesh);
            let mut show = !self.hide_matching_seam;
            if ui
                .checkbox(&mut show, egui::RichText::new("Highlight matching seam").color(matching::COLOR))
                .on_hover_text(
                    "Show matching UV points and edges in violet. The highlights leave your selection unchanged.",
                )
                .changed()
            {
                self.hide_matching_seam = !show;
            }
            ui.separator();
            for (label, isolate) in [("Hide selected", false), ("Isolate selected", true)] {
                if ui
                    .add_enabled(self.selection_count() > 0, egui::Button::new(label))
                    .on_hover_text("Affects whole shells in this UV view. Global commands still use all shells.")
                    .clicked()
                {
                    self.hide_shells(isolate);
                    ui.close();
                }
            }
            if let Some(layout) = &mut self.layout
                && ui.add_enabled(!layout.hidden.is_empty(), egui::Button::new("Reveal all")).clicked()
            {
                layout.hidden.clear();
                ui.close();
            }
        });

        let compact = self.toolbar != Toolbar::Full;
        if ui
            .button(if compact { "Expand" } else { "Compact" })
            .on_hover_text("Switch between all UV tools and a compact toolbar")
            .clicked()
        {
            self.toolbar = if compact { Toolbar::Full } else { Toolbar::Edit };
        }
        if self.toolbar != Toolbar::Full {
            ui.separator();
            ui.selectable_value(&mut self.toolbar, Toolbar::Edit, "Edit");
            ui.selectable_value(&mut self.toolbar, Toolbar::Layout, "Layout");
            ui.selectable_value(&mut self.toolbar, Toolbar::Seams, "Seams");
        }
    }

    fn panel(
        &mut self,
        ui: &mut Ui,
        message: &str,
        mark_target: Option<LayoutTarget>,
        has_textures: bool,
        mesh: Option<&Mesh>,
    ) -> Option<LayoutAction> {
        self.hovered_uv = None;
        let can_mark = mark_target.is_some();
        let seams = mesh.map_or(&[][..], Mesh::uv_seams);
        let pins = mesh.map_or(&[][..], Mesh::uv_pins);
        let triangles = mesh.map_or(&[][..], |mesh| mesh.triangles.as_slice());
        let pending = self.pending_transform();
        let showing_components = self.draft.is_none() && (self.layout_job.is_none() || pending.is_some());
        ui.horizontal_wrapped(|ui| {
            if showing_components && self.seam_tool == SeamTool::Inspect && !self.regions.enabled && self.layout.is_some() {
                ui.add_enabled_ui(pending.is_none(), |ui| self.toolbar_controls(ui, mesh));
                if matches!(self.toolbar, Toolbar::Edit | Toolbar::Layout) {
                    return;
                }
            } else {
                ui.strong("UVs");
            }
            if self.draft.is_some() {
                return;
            }
            ui.add_enabled_ui(can_mark && self.layout_job.is_none(), |ui| {
                let previous = self.seam_tool;
                ui.selectable_value(&mut self.seam_tool, SeamTool::Inspect, "Inspect");
                ui.selectable_value(&mut self.seam_tool, SeamTool::Mark, "Mark seam").on_hover_text(
                    "Click an interior edge on the model to mark it. Ctrl/Cmd+click marks the loop. Shift+click two vertices to bridge them along unmarked edges.",
                );
                ui.selectable_value(&mut self.seam_tool, SeamTool::Waypoints, "Waypoints")
                    .on_hover_text("Click vertices to guide a seam. Finish marks the entire path in one Undo step.");
                ui.selectable_value(&mut self.seam_tool, SeamTool::Clear, "Clear seam").on_hover_text(
                    "Click a marked edge on the model to clear it. Ctrl/Cmd+click clears the loop. Shift+click two vertices to clear the shortest marked path.",
                );
                let can_pin = self.layout.as_ref().is_some_and(|layout| layout.count > 0);
                if ui
                    .add_enabled(can_pin, egui::Button::selectable(self.seam_tool == SeamTool::Pin, "UV pins").wrap_mode(egui::TextWrapMode::Extend))
                    .on_hover_text("Click a UV point to pin or unpin it. Scroll to zoom.")
                    .clicked()
                {
                    self.seam_tool = SeamTool::Pin;
                }
                if self.seam_tool != previous {
                    self.seam_path = None;
                    self.paint_on_model = false;
                    self.set_component(Component::Shell);
                }
            })
            .response
            .on_disabled_hover_text("Select a visible, single-level mesh of up to 500,000 triangles to edit UVs");
        });
        if showing_components && matches!(self.seam_tool, SeamTool::Mark | SeamTool::Clear | SeamTool::Waypoints) {
            ui.add_enabled_ui(can_mark && self.seam_path.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Mirror seams")
                        .on_hover_text("Reflect seam edits about the active piece's symmetry centre");
                    ui.selectable_value(&mut self.seam_mirror_axis, None, "Off");
                    for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                        ui.selectable_value(&mut self.seam_mirror_axis, Some(axis), label).on_hover_text(
                            "Preview and edit both sides together. Nearby polygon edges can bridge a different split.",
                        );
                    }
                });
            })
            .response
            .on_disabled_hover_text("Finish or cancel the current path to change the mirror axis");
        }
        // Always expose the existing region, seam, and preview exit controls.
        let full = self.toolbar == Toolbar::Full
            || self.layout.is_none()
            || self.draft.is_some()
            || self.seam_tool != SeamTool::Inspect
            || self.regions.enabled;
        let edit = full || self.toolbar == Toolbar::Edit;
        let layout_tools = full || self.toolbar == Toolbar::Layout;
        let mut region_action = None;
        let show_regions = if let (Some(target), Some(mesh)) = (mark_target, mesh)
            && (full || self.toolbar == Toolbar::Seams)
            && showing_components
            && self.seam_tool != SeamTool::Pin
        {
            let path = self.seam_path.as_ref().filter(|_| self.seam_tool == SeamTool::Waypoints);
            region_action = ui
                .add_enabled_ui(pending.is_none(), |ui| self.regions.controls(ui, target, mesh, path, self.seam_tool))
                .inner;
            self.regions.enabled
        } else {
            false
        };
        let mut pin_action = None;
        if (edit || layout_tools) && showing_components && self.seam_tool == SeamTool::Inspect && self.layout.is_some()
        {
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(pending.is_none(), |ui| {
                    for (mode, label) in [
                        (Component::Point, "UV points"),
                        (Component::Edge, "UV edges"),
                        (Component::Face, "UV faces"),
                        (Component::Shell, "UV shells"),
                    ] {
                        let button = ui.selectable_label(self.component == mode, label);
                        let button = match mode {
                            Component::Point => button.on_hover_text("Double-click a border or aim just off a point along a row. Shift adds, Ctrl/Cmd removes."),
                            Component::Edge => button.on_hover_text("Double-click a loop or matching border run. Shift adds, Ctrl/Cmd removes."),
                            Component::Face => button.on_hover_text("Select a face here or on the model. Shift adds, Ctrl/Cmd removes."),
                            Component::Shell => button,
                        };
                        if button.clicked() {
                            self.paint_on_model = false;
                            self.set_component(mode);
                        }
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(pending.is_none(), |ui| {
                    self.selection_gesture.controls(ui);
                    ui.separator();
                    if ui.button("Select all").on_hover_text("Select all UVs in this mode (Ctrl/Cmd+A)").clicked() {
                        self.select_all();
                    }
                    if ui
                        .add_enabled(
                            self.selection_count() > 0 && (self.component != Component::Shell || self.basis.is_some()),
                            egui::Button::new("Select linked"),
                        )
                        .on_hover_text("Expand to every component in the selected UV shells (L)")
                        .on_disabled_hover_text("Select a point, edge or face, or hover a shell and press L")
                        .clicked()
                    {
                        self.select_linked();
                    }
                    if can_mark && !show_regions {
                        pin_action =
                            pins::menu(ui, self.selection_count() > 0, !pins.is_empty(), &mut self.hide_pin_markers);
                    }
                });
            });
        }
        let editing_path = self.seam_path.is_some();
        let mut action = if can_mark
            && self.seam_tool == SeamTool::Waypoints
            && let Some(path) = &self.seam_path
        {
            path.controls(ui).map(LayoutAction::Waypoint)
        } else if layout_tools || self.layout_job.is_some() {
            self.layout_controls(ui, can_mark && pending.is_none() && !editing_path, has_textures)
        } else {
            None
        };
        action = pin_action.map(LayoutAction::Pins).or(region_action).or(action);
        let editing_edges = self.component == Component::Edge && showing_components;
        let editing_faces = self.component == Component::Face && showing_components;
        let editing_points = self.component == Component::Point && showing_components;
        let edges_enabled = can_mark && pending.is_none() && self.layout.is_some();
        if edit && editing_edges {
            self.run_controls(ui, edges_enabled);
        }
        if edit
            && editing_edges
            && let Some(edit) = self.edge_editor.controls(ui, edges_enabled)
        {
            action = Some(if matches!(edit, EdgeEdit::Preview(_) | EdgeEdit::Split(_)) {
                LayoutAction::Preview(LayoutRequest::Edge(edit))
            } else {
                LayoutAction::Edit(LayoutRequest::Edge(edit))
            });
        }
        if can_mark && self.seam_tool == SeamTool::Waypoints && !editing_path {
            ui.small("Click a vertex on the model to start a seam.");
        }
        if can_mark && matches!(self.seam_tool, SeamTool::Mark | SeamTool::Clear) {
            if let Some(path) = &self.seam_path {
                ui.small(if path.searching() {
                    "Finding shortest paths… · Esc cancels"
                } else {
                    "Shift+click the end vertex · Esc cancels"
                });
            }
            let count = seams.len();
            ui.small(if count == 1 { "1 marked seam".to_owned() } else { format!("{count} marked seams") });
        }
        let mut transform_fans = HashSet::new();
        let mut transform_pivot = None;
        let mut typed = None;
        if edit
            && (can_mark || pending.is_some())
            && self.seam_tool == SeamTool::Inspect
            && showing_components
            && let Some(layout) = &self.layout
        {
            if editing_points && !show_regions {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(pending.is_none() && !self.points.is_empty(), egui::Button::new("Split points…"))
                        .on_hover_text("Preview separate UV copies for each polygon at the selected points")
                        .on_disabled_hover_text("Select shared UV points")
                        .clicked()
                    {
                        action = Some(LayoutAction::Preview(LayoutRequest::SplitPoints(
                            self.points.iter().copied().collect(),
                        )));
                    }
                    if ui
                        .add_enabled(pending.is_none() && self.points.len() >= 4, egui::Button::new("Align and merge…"))
                        .on_hover_text(
                            "Fit whole shells before joining the selected seam. Preview the result before applying.",
                        )
                        .on_disabled_hover_text(
                            "Select both endpoints on both shells. Use Select matching seam to add the other side.",
                        )
                        .clicked()
                        && let Some(mesh) = mesh
                    {
                        action = Some(match matching::matching_border(layout, mesh, &self.points) {
                            Ok(request) => LayoutAction::Preview(LayoutRequest::Edge(EdgeEdit::Preview(request))),
                            Err(hint) => LayoutAction::SelectionHint(hint),
                        });
                    }
                });
            }
            if editing_points
                && !show_regions
                && let Some(mode) =
                    ui.add_enabled_ui(pending.is_none(), |ui| self.merge.controls(ui, self.points.len())).inner
            {
                action = Some(LayoutAction::Preview(LayoutRequest::Merge {
                    mode,
                    selection: self.points.iter().copied().collect(),
                    fans: layout.fans.clone(),
                }));
            }
            transform_fans = self.transform_fans(triangles, layout);
            if (editing_points || editing_edges)
                && !show_regions
                && let Some(mode) = align_controls(ui, pending.is_none(), transform_fans.len())
            {
                let selected = if editing_points {
                    AlignSelection::Points(self.points.iter().copied().collect())
                } else {
                    AlignSelection::Edges(self.edge_editor.selection().collect())
                };
                action = Some(LayoutAction::Edit(LayoutRequest::Align(mode, selected)));
            }
            if self.island_editor.neighbors() {
                for &pin in pins {
                    transform_fans.remove(&layout.fans[pin as usize]);
                }
            }
            transform_pivot = if self.component == Component::Shell {
                layout.selection_pivot(&self.selected)
            } else {
                layout.point_pivot(&transform_fans)
            };
            transform_pivot = transform_pivot.map(|center| match self.island_editor.pivot {
                pivot::Mode::Cursor => self.merge.cursor,
                pivot::Mode::Active => self.active_uv.and_then(|pick| pick.center(self, layout)).unwrap_or(center),
                _ => center,
            });
            let selection = snapping::Selection {
                layout,
                fans: &transform_fans,
                shells: if self.component == Component::Shell { &self.selected } else { &[] },
                pins,
                cursor: self.merge.cursor,
            };
            if self.island_editor.neighbors() && self.component == Component::Shell && selection.pinned() {
                transform_pivot = None;
            }
            typed = ui
                .add_enabled_ui(pending.is_none(), |ui| self.island_editor.controls(ui, transform_pivot, &selection))
                .inner;
        } else {
            self.island_editor.cancel();
        }
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.layout.is_some() || self.draft.is_some(), |ui| {
                if self.draft.is_none() && !show_regions {
                    ui.checkbox(&mut self.checker, "Checker")
                        .on_hover_text("Show a tiled checker on the model to spot stretched UVs");
                }
                if showing_components && !show_regions && self.seam_tool == SeamTool::Inspect {
                    ui.add_enabled(pending.is_none(), egui::Checkbox::new(&mut self.paint_on_model, "Paint on model"))
                        .on_hover_text("Use the brush in the viewport. Turn off to select UVs on the model.");
                }
                if ui.button("Fit UVs").on_hover_text("Frame the full UV layout").clicked() {
                    self.edge_editor.fit();
                }
                if self.seam_tool == SeamTool::Pin
                    && self.draft.is_none()
                    && ui
                        .add_enabled(
                            can_mark && !pins.is_empty() && self.layout_job.is_none(),
                            egui::Button::new("Clear pins"),
                        )
                        .clicked()
                {
                    action = Some(LayoutAction::Pins(pins::Action::Clear));
                }
            });
        });
        if let Some(draft) = &mut self.draft
            && !draft.island_seams()
        {
            ui.horizontal_wrapped(|ui| {
                if matches!(
                    draft.operation,
                    DraftOperation::Unwrap { .. }
                        | DraftOperation::ProjectPiece { .. }
                        | DraftOperation::UnwrapGroups { .. }
                        | DraftOperation::ReunwrapIsland { .. }
                        | DraftOperation::UnwrapFaces { .. }
                        | DraftOperation::SplitFaces { .. }
                        | DraftOperation::SplitComponents { .. }
                        | DraftOperation::UnwrapRegion { .. }
                ) {
                    let label = match draft.operation {
                        DraftOperation::UnwrapGroups { extra: 0, .. } => "Show group borders",
                        DraftOperation::UnwrapGroups { .. } | DraftOperation::UnwrapRegion { .. } => "Show cuts",
                        DraftOperation::SplitFaces { .. } | DraftOperation::SplitComponents { .. } => "Split borders",
                        _ => "Proposed seams",
                    };
                    if !draft.proposed.is_empty() {
                        ui.checkbox(
                            &mut draft.show_proposed,
                            egui::RichText::new(format!("{label} ({})", draft.proposed.len())).color(PROPOSED_COLOR),
                        )
                        .on_hover_text("Only changes visibility. Marked seams are orange. Cancel to change the cuts.");
                    }
                }
                if matches!(draft.operation, DraftOperation::StitchChain { .. }) {
                    ui.checkbox(
                        &mut draft.show_proposed,
                        egui::RichText::new(format!("Joined edges ({})", draft.proposed.len())).color(PROPOSED_COLOR),
                    )
                    .on_hover_text("Show the stitched border on the model and UV layout. Marked seams are retained.");
                }
                let stretch = draft.review.stretched.len();
                let stretch_label = match draft.operation {
                    DraftOperation::Merge { previous_stretch, .. } => {
                        format!("Stretch ({previous_stretch} to {stretch})")
                    }
                    DraftOperation::AverageScale { previous_stretch, .. }
                    | DraftOperation::Relax { previous_stretch }
                    | DraftOperation::ProjectPiece { previous_stretch, .. }
                    | DraftOperation::StitchChain { previous_stretch, .. } => {
                        format!("Stretch ({previous_stretch} → {stretch})")
                    }
                    DraftOperation::FollowQuads { previous_stretch, .. }
                    | DraftOperation::RelaxSelected { previous_stretch, .. }
                    | DraftOperation::UnwrapFaces { previous_stretch, .. } => {
                        format!("Selected stretch ({previous_stretch} → {stretch})")
                    }
                    DraftOperation::UnwrapRegion { previous_stretch, .. } => {
                        format!("Region stretch ({previous_stretch} → {stretch})")
                    }
                    DraftOperation::ReunwrapIsland { previous_stretch, .. } => {
                        format!("Island stretch ({previous_stretch} → {stretch})")
                    }
                    DraftOperation::SplitFaces { .. } => format!("Selected stretch ({stretch})"),
                    _ => format!("Stretch ({stretch})"),
                };
                ui.checkbox(&mut draft.show_stretch, egui::RichText::new(stretch_label).color(STRETCH_COLOR))
                    .on_hover_text(
                        "Highlight UV triangles that stretch more than twice as much in one direction as another",
                    );
                let overlap = draft.review.overlapping.len();
                let overlap_label = match draft.operation {
                    DraftOperation::Merge { previous_overlap, .. } => {
                        merge::overlap_label(previous_overlap, overlap, draft.review.overlap_complete)
                    }
                    DraftOperation::AverageScale { previous_overlap: Some(before), .. } => {
                        format!("Overlap ({before} → {overlap})")
                    }
                    _ => format!("Overlap ({overlap})"),
                };
                ui.checkbox(&mut draft.show_overlap, egui::RichText::new(overlap_label).color(OVERLAP_COLOR))
                    .on_hover_text("Highlight UV triangles that share area with another triangle");
            });
            if let DraftOperation::Merge { previous_stretch, previous_overlap, .. } = draft.operation {
                let stretch = draft.review.stretched.len() > previous_stretch;
                let overlap = previous_overlap.is_some_and(|n| draft.review.overlapping.len() > n);
                if stretch || overlap {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        match (stretch, overlap) {
                            (true, true) => "More triangles would stretch and overlap.",
                            (true, false) => "More triangles would stretch.",
                            _ => "More triangles would overlap.",
                        },
                    );
                }
            }
            if !draft.review.overlap_complete
                || matches!(draft.operation, DraftOperation::Merge { previous_overlap: None, .. })
            {
                ui.small("Overlap check reached its search limit. Some overlaps may still be present.");
            }
        }
        let can_check =
            showing_components && !self.paint_on_model && !show_regions && self.seam_tool == SeamTool::Inspect;
        // Keep this row in place until a dropped shell commits. Removing it
        // would change the canvas scale between release and the background edit.
        if can_check {
            if ui.add_enabled_ui(pending.is_none(), |ui| self.inspection_controls(ui, mesh)).inner {
                action = Some(LayoutAction::FrameSelected);
            }
        } else {
            self.checks.clear_overlay();
        }
        let show_matches =
            can_check && !self.hide_matching_seam && (editing_points || editing_edges) && self.selection_count() != 0;
        if show_matches && let Some(mesh) = mesh {
            self.update_matching_seam(mesh);
        }
        if let Some(issue) = &self.stitch_issue
            && let Some(layout) = self.draft.as_ref().map(|draft| &draft.layout).or(self.layout.as_ref())
        {
            if issue.controls(ui, layout, &mut self.edge_editor, self.draft.is_some()) {
                self.stitch_issue = None;
                if let Some(LayoutDraft { operation: DraftOperation::StitchChain { sides, .. }, .. }) = &mut self.draft
                {
                    sides.error = None;
                }
            } else if issue.failure.can_shorten && self.draft.is_none() && self.component == Component::Edge {
                if issue.searched {
                    ui.small("No safe shorter fit found. Try selecting a different run.");
                } else if ui
                    .add_enabled(can_check && can_mark && pending.is_none(), egui::Button::new("Find shorter stitch…"))
                    .on_hover_text("Check parts of this border and preview a shorter join. The rest stays open.")
                    .clicked()
                {
                    let selection = self.edge_editor.selection.keys().copied().collect();
                    action = Some(LayoutAction::Preview(LayoutRequest::Edge(EdgeEdit::Preview(
                        edges::StitchRequest::Shorter(selection),
                    ))));
                }
            }
        }
        let Some(layout) = self.draft.as_ref().map(|draft| &draft.layout).or(self.layout.as_ref()) else {
            ui.label(message);
            return action;
        };
        if !can_check || layout.count == 0 {
            ui.small(format!("{} UV islands", layout.count));
        }
        if layout.count == 0 {
            return action;
        }
        let (response, painter) = ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
        if response.hovered()
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
            && (pending.is_some() || self.draft.as_ref().is_some_and(LayoutDraft::locks_selection))
        {
            action = Some(LayoutAction::Cancel);
        }
        let [lo, hi] = layout.bounds;
        let span = hi - lo;
        let transforming = transform_pivot.is_some() && self.island_editor.active();
        let selecting_area = !self.draft.as_ref().is_some_and(LayoutDraft::locks_selection)
            && self.seam_tool == SeamTool::Inspect
            && self.layout_job.is_none()
            && (self.draft.is_none() || self.component == Component::Shell);
        let navigate = !(transforming || selecting_area)
            || !(response.dragged_by(PointerButton::Primary) || response.drag_stopped_by(PointerButton::Primary));
        let Some(view) = self.edge_editor.view(&response, layout.bounds, navigate) else { return action };
        self.hovered_uv = response.hover_pos().map(|pos| view.uv(pos));
        let release = primary_release(&response);
        let (captured, finished) = transform_pivot.filter(|_| pending.is_none()).map_or((false, None), |pivot| {
            let selection = snapping::Selection {
                layout,
                fans: &transform_fans,
                shells: if self.component == Component::Shell { &self.selected } else { &[] },
                pins,
                cursor: self.merge.cursor,
            };
            self.island_editor.gesture(&response, &view, pivot, release.map(|(pos, _)| pos), &selection)
        });
        let individual = self.island_editor.pivot == pivot::Mode::Individual;
        let origins = if individual
            && (self.island_editor.command.is_some()
                || finished.or(typed).or_else(|| self.island_editor.live_transform()).is_some())
        {
            pivot::origins(layout, &transform_fans, &self.selected)
        } else {
            HashMap::new()
        };
        if let Some(command) = self.island_editor.command.take()
            && let Some(pivot) = transform_pivot
        {
            action = Some(LayoutAction::Edit(LayoutRequest::Remap(remap::Edit::new(
                layout,
                &transform_fans,
                &self.selected,
                command,
                pivot,
                &origins,
            ))));
        }
        let submit = finished.or(typed).filter(|t| *t != DAffine2::IDENTITY);
        let live = pending.or(submit).or_else(|| self.island_editor.live_transform());
        if individual && let Some(t) = live.filter(|t| t.matrix2 != glam::DMat2::IDENTITY) {
            self.live_drag = None;
            if submit.is_some()
                && let Some(pivot) = transform_pivot
            {
                action = Some(LayoutAction::Edit(LayoutRequest::Remap(remap::Edit::new(
                    layout,
                    &transform_fans,
                    &self.selected,
                    remap::Command::Individual(t),
                    pivot,
                    &origins,
                ))));
            }
        } else if self.island_editor.neighbors()
            && self.component != Component::Shell
            && let Some(transform) = live.filter(|t| *t != DAffine2::IDENTITY)
            && let (Some(target), Some(mesh)) = (mark_target, mesh)
        {
            let key = (target, self.selection_revision);
            if self.live_drag.as_ref().is_some_and(|drag| drag.key != key) {
                self.live_drag = None;
            }
            let drag = self.live_drag.get_or_insert_with(|| {
                live::Drag::new(key, mesh, &transform_fans, layout, self.island_editor.proportional)
            });
            drag.update(ui.ctx(), transform, submit.is_some() || pending.is_some(), &mut self.next_draft);
            if submit.is_some() {
                action = Some(LayoutAction::Edit(LayoutRequest::Live { source: drag.source.clone(), transform }));
            }
        } else {
            self.live_drag = None;
            if let Some(transform) = submit {
                action = Some(LayoutAction::Edit(self.transform_request(layout, &transform_fans, transform)));
            }
        }
        let area = if selecting_area && !captured {
            self.selection_gesture.update(&response, release.map(|(pos, _)| pos))
        } else {
            self.selection_gesture.cancel();
            None
        };
        let screen = |p: Vec2| view.screen(p);
        let uv_rect = Rect::from_two_pos(screen(lo), screen(hi));
        painter.rect_filled(uv_rect, 0.0, Color32::from_gray(33));
        if (self.checker || self.draft.is_some()) && view.scale >= 16.0 && span.x * span.y <= 36.0 {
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
        if transforming {
            self.island_editor.paint_grid(&painter, &view);
        }
        let [visible_lo, visible_hi] = view.uv_rect(response.rect.expand(6.0));
        if let Some(draft) = &self.draft {
            if let DraftOperation::Pack(Some(summary)) = draft.operation {
                let gap = Vec2::splat(summary.options.spacing_px as f32 / summary.options.resolution as f32);
                painter.rect_stroke(
                    Rect::from_two_pos(screen(gap), screen(Vec2::ONE - gap)),
                    0.,
                    Stroke::new(1., PROPOSED_COLOR),
                    egui::StrokeKind::Inside,
                );
            }
            let highlights = draft.highlights(&view, [visible_lo, visible_hi]);
            if !highlights.indices.is_empty() {
                painter.add(egui::Shape::mesh(highlights));
            }
        }
        // The first click can place a transform handle under the second.
        // A click without a drag may still complete the component gesture.
        let double = response.double_clicked_by(PointerButton::Primary) && (editing_edges || editing_points);
        let click = ((!captured || double) && pending.is_none() && response.clicked_by(PointerButton::Primary))
            .then(|| release.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos()))
            .flatten();
        let primary = self.selected.last().copied();
        let mut island_click = None;
        if self.component == Component::Shell
            && self.layout_job.is_none()
            && let Some(pos) = click
        {
            if self.seam_tool == SeamTool::Pin && self.draft.is_none() {
                if can_mark
                    && self.layout_job.is_none()
                    && let Some(pin) = layout.pick_pin(view.uv(pos), 7.0 / view.scale, primary)
                {
                    action = Some(LayoutAction::Pins(pins::Action::Toggle(pin)));
                }
            } else if !self.draft.as_ref().is_some_and(LayoutDraft::locks_selection) {
                island_click = Some(layout.pick(view.uv(pos), primary));
            }
        }
        let selected: HashSet<_> = self.displayed_selection().iter().copied().collect();
        let transformed_point = |point: Vec2, face: usize, corner: usize| {
            if let Some(corners) = self.live_drag.as_ref().and_then(|drag| drag.corners.as_ref()) {
                return corners[face][corner];
            }
            live.filter(|_| {
                selected.contains(&layout.islands[face]) || transform_fans.contains(&layout.fans[face * 3 + corner])
            })
            .map_or(point, |affine| {
                if affine.matrix2 != glam::DMat2::IDENTITY
                    && let Some(origin) = origins.get(&layout.islands[face])
                {
                    pivot::around(affine, point, *origin)
                } else {
                    affine.transform_point2(point.as_dvec2()).as_vec2()
                }
            })
        };
        if showing_components && !self.face_overlay.is_empty() {
            self.face_overlay.paint(
                &painter,
                layout,
                &view,
                [visible_lo, visible_hi],
                self.active_face,
                transformed_point,
            );
        }
        let point_click =
            if editing_points { click.map(|pos| layout.pick_pin(view.uv(pos), 7.0 / view.scale, None)) } else { None };
        let seams = self.draft.as_ref().map_or(seams, |d| d.visible_marks(seams));
        let proposed = self.draft.as_ref().filter(|draft| draft.show_proposed).map(|draft| &draft.proposed);
        let joining =
            self.draft.as_ref().is_some_and(|draft| matches!(draft.operation, DraftOperation::StitchChain { .. }));
        let mut wire = Wire::default();
        let mut borders = Wire::default();
        let mut accents = Wire::default();
        let mut picks = Wire::default();
        let mut nearest = None::<(f32, UvEdge, bool)>;
        for edge in &layout.edges {
            let id = layout.islands[edge.face];
            if !layout.visible(edge.face) {
                continue;
            }
            let points =
                std::array::from_fn(|i| transformed_point(edge.positions[i], edge.face, edge.corners[i] as usize));
            let [a, b] = points;
            if !(a.min(b).cmple(visible_hi).all() && a.max(b).cmpge(visible_lo).all()) {
                continue;
            }
            let segment = points.map(screen);
            let key = edge.key();
            if editing_edges && let Some(pointer) = click {
                let distance = edge_distance_sq(segment, pointer);
                if distance <= 6.0_f32.powi(2) && nearest.is_none_or(|(best, _, _)| distance < best) {
                    nearest = Some((distance, key, edge.shared));
                }
            }
            if editing_faces && self.face_overlay.outlines(edge) {
                accents.line(segment, Stroke::new(2.0, SEAM_COLOR));
            } else if editing_edges && self.edge_editor.selected(key) {
                picks.line(segment, Stroke::new(2.0, ui.visuals().selection.stroke.color));
            } else if joining && proposed.is_some_and(|edges| edges.binary_search(&key.vertices).is_ok()) {
                accents.line(segment, Stroke::new(2.0, PROPOSED_COLOR));
            } else if seams.binary_search(&edge.vertices).is_ok() {
                accents.line(segment, Stroke::new(1.6, SEAM_COLOR));
            } else if !edge.shared && proposed.is_some_and(|edges| edges.binary_search(&key.vertices).is_ok()) {
                accents.line(segment, Stroke::new(1.6, PROPOSED_COLOR));
            } else if selected.contains(&id) {
                accents.line(segment, Stroke::new(1.6, ACTIVE_ISLAND_COLOR));
            } else if edge.shared {
                wire.line(segment, Stroke::new(1.0, Color32::from_gray(108)));
            } else {
                borders.line(segment, Stroke::new(1.2, Color32::from_gray(167)));
            }
        }
        wire.append(borders);
        wire.append(accents);
        if editing_points {
            let point_rect = response.rect.expand(4.0);
            for (index, &fan) in layout.fans.iter().enumerate() {
                if index != fan as usize || !layout.visible(index / 3) {
                    continue;
                }
                let uv = transformed_point(layout.corners[index / 3][index % 3], index / 3, index % 3);
                let point = screen(uv);
                if point_rect.contains(point) {
                    if self.points.contains(&fan) {
                        picks.point(point, 3.2, SEAM_COLOR);
                    } else {
                        wire.point(point, 1.6, Color32::GRAY);
                    }
                }
            }
        }
        // Keep matches above the dense point cloud, but leave actual picks on top.
        if show_matches {
            self.matching.draw(&mut wire, layout, response.rect.expand(7.0), |i| {
                screen(transformed_point(layout.corners[i / 3][i % 3], i / 3, i % 3))
            });
        }
        if let Some(LayoutDraft { operation: DraftOperation::Merge { preview, .. }, .. }) = &self.draft {
            let clip = response.rect.expand(5.);
            for &target in &preview.targets {
                let pos = screen(target);
                if clip.contains(pos) {
                    picks.point(pos, 4.5, Color32::BLACK);
                    picks.point(pos, 3.2, PROPOSED_COLOR);
                }
            }
        }
        wire.append(picks);
        wire.paint(&painter, layout.edges.len());
        // At fit zoom the wire can cover entire triangles on dense layouts.
        // Tint over it so those flags are still visible.
        if live.is_none() {
            self.checks.paint(&painter, layout, &view, [visible_lo, visible_hi]);
        }
        if let Some(LayoutDraft { operation: DraftOperation::StitchChain { sides, .. }, show_proposed: true, .. }) =
            &self.draft
        {
            sides.paint(&painter, &view);
        }
        // Always show markers while toggling individual pins. Use corner
        // flags instead of hashing every pin on densely pinned shells.
        if !pins.is_empty() && (!self.hide_pin_markers || self.seam_tool == SeamTool::Pin) {
            let mut drawn = vec![false; layout.fans.len()];
            for &pin in pins {
                let Some(&point) = layout.fans.get(pin as usize) else { continue };
                let point = point as usize;
                if !layout.visible(point / 3) || drawn[point] {
                    continue;
                }
                drawn[point] = true;
                let pos = screen(transformed_point(layout.corners[point / 3][point % 3], point / 3, point % 3));
                if response.rect.contains(pos) {
                    if editing_points && self.points.contains(&(point as u32)) {
                        painter.circle_stroke(pos, 4.5, Stroke::new(1.5, PIN_COLOR));
                    } else {
                        painter.circle(pos, 4.0, PIN_COLOR, Stroke::new(1.0, Color32::BLACK));
                    }
                }
            }
        }
        if let Some(issue) = &self.stitch_issue {
            issue.paint(&painter, layout, &view);
        }
        if (editing_points || self.island_editor.show_cursor())
            && can_mark
            && self.seam_tool == SeamTool::Inspect
            && !show_regions
            && pending.is_none()
            && self.draft.is_none()
        {
            self.merge.canvas(&response, &painter, &view);
        }
        if transforming && let Some(pivot) = transform_pivot {
            let pivot = live.map_or(pivot, |affine| affine.transform_point2(pivot.as_dvec2()).as_vec2());
            self.island_editor.paint(&painter, &response, screen(pivot));
        }
        self.selection_gesture.paint(&painter, Stroke::new(1.5, SEAM_COLOR));
        let hits = if let Some(area) = area {
            Some(area.hits(layout, &view, self.component))
        } else if editing_faces {
            click.map(|pos| layout.face_hit(layout.faces_at(view.uv(pos)).next()))
        } else if editing_edges && click.is_some() {
            Some(Hits {
                edges: nearest.map(|(_, edge, shared)| (edge, shared)).into_iter().collect(),
                ..Hits::default()
            })
        } else if let Some(hit) = point_click {
            Some(Hits { points: hit.into_iter().collect(), ..Hits::default() })
        } else {
            island_click.map(|hit| Hits { shells: hit.into_iter().collect(), ..Hits::default() })
        };
        if let Some(mut hits) = hits {
            let keys = release.map_or_else(|| ui.input(|i| i.modifiers), |(_, keys)| keys);
            let change = Modify::from_keys(keys.shift, keys.ctrl || keys.command);
            if let Some(pos) = click
                && let Some(mesh) = mesh
            {
                let cursor = Vec2::new(pos.x, pos.y);
                if line::Click::paired(&mut self.last_pick, &hits, cursor, change, line::Input::Pane { double }) {
                    layout.expand_lines(mesh, &mut hits, |fan| {
                        let i = fan as usize;
                        let p = screen(layout.corners[i / 3][i % 3]);
                        cursor - Vec2::new(p.x, p.y)
                    });
                } else if captured {
                    self.last_pick = None;
                    return action;
                }
            } else {
                self.last_pick = None;
            }
            self.select_hits(hits, change);
            ui.ctx().request_repaint();
        }
        action
    }
}

impl Editor {
    fn uv_workspace_active(&self) -> bool {
        self.show_panels
            && self.layout == UiLayout::Workspaces
            && self.workspace.selected == Workspace::Paint
            && self.workspace.addon().is_none()
            && self.oxymorph_comparison().is_none()
            && self.viewing_shot().is_none()
    }

    fn uv_view_active(&self) -> bool {
        self.uv_view.open && self.uv_workspace_active()
    }

    pub(crate) fn uv_view_canvas(&mut self, ui: &mut Ui, canvas: Rect) -> Rect {
        self.uv_view.shown = self.uv_view_active() && canvas.width() >= 360.0 && canvas.height() >= 135.0;
        self.sync_seam_path(ui);
        let layout_target = self.layout_target();
        let commit = self.uv_view.layout_job.as_ref().is_some_and(|job| job.commit);
        let pending_transform = self.uv_view.pending_transform().is_some();
        // A dropped transform still belongs to the mesh if the UV pane closes while it is rebuilding.
        let job_target = if pending_transform { self.editable_layout_target() } else { layout_target };
        if pending_transform && self.job_blocks_active() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        } else if let Some(error) = self.uv_view.sync_layout_job(job_target, ui.ctx()) {
            self.status = error;
        } else if commit && self.uv_view.draft.is_some() {
            self.apply_layout(job_target);
        }
        if self.morph_uv_open() {
            self.show_morph_uv(ui.ctx());
            return if self.uv_view.shown { self.uv_view.split_pane(ui, canvas).0 } else { canvas };
        }
        if !self.uv_view.shown {
            self.uv_view.live_drag = None;
            self.uv_view.paint_on_model = false;
            self.uv_view.regions.clear();
            self.uv_view.pane_rect = None;
            self.uv_view.island_editor.cancel();
            return canvas;
        }
        let (canvas, pane) = self.uv_view.split_pane(ui, canvas);
        let doc = &self.documents[self.active_document];
        let piece = doc.scene.try_active();
        let (target, message) = match piece {
            Some(p) if !p.mesh.has_uvs() => (None, "No UV layout yet"),
            Some(p) if p.mesh.triangle_count() > MAX_TEXTURE_PAINT_TRIANGLES => {
                (None, "UV view supports up to 500,000 triangles")
            }
            Some(p) => (
                Some((
                    Target {
                        document: doc.id,
                        piece: p.id,
                        topology: p.mesh.topology_version(),
                        uv: p.mesh.uv_version(),
                    },
                    &p.mesh,
                )),
                "Reading UVs…",
            ),
            None => (None, "Select a piece to inspect its UVs"),
        };
        self.uv_view.sync(target, ui.ctx());
        ui.painter().rect_filled(pane, 0.0, ui.visuals().panel_fill);
        // Keep the parent layout open for 3D input. Reserving this pane in
        // the root layout would cover the viewport with egui's hit area.
        let mut pane_ui = ui.new_child(egui::UiBuilder::new().id_salt("uv_inspector").max_rect(pane.shrink(9.0)));
        pane_ui.set_clip_rect(pane.intersect(pane_ui.clip_rect()));
        // Limit toolbar wrapping and keep room for picking on short or split viewports.
        if pane.height() < 720.0 {
            let spacing = &mut pane_ui.spacing_mut().item_spacing;
            *spacing = spacing.min(egui::vec2(4.0, 1.0));
        }
        let mark_target = layout_target.filter(|_| !self.job_blocks_active());
        let has_textures = piece
            .is_some_and(|p| p.render_textures.base_color.is_some() || p.render_textures.metallic_roughness.is_some());
        match self.uv_view.panel(&mut pane_ui, message, mark_target, has_textures, piece.map(|p| &p.mesh)) {
            Some(LayoutAction::SelectionHint(hint)) => self.status = hint.into(),
            Some(LayoutAction::FrameSelected) => {
                self.frame_uv_selection();
                ui.ctx().request_repaint();
            }
            Some(LayoutAction::MarkSuggested) => {
                if let Some(edges) = self.suggested_seams().map(<[_]>::to_vec) {
                    self.commit_seam_edges(&edges, "suggestions");
                    let n = edges.len();
                    let unit = if n == 1 { "edge" } else { "edges" };
                    self.status = format!("Marked {n} suggested {unit}. Unwrap by face groups + marked seams.");
                }
            }
            Some(LayoutAction::Waypoint(action)) => self.waypoint_action(action),
            Some(LayoutAction::Unwrap) => self.begin_unwrap(ui.ctx()),
            Some(LayoutAction::Preview(request)) => self.begin_layout_job(ui.ctx(), request, false),
            Some(LayoutAction::Edit(request)) => self.begin_layout_job(ui.ctx(), request, true),
            Some(LayoutAction::Apply) => {
                self.apply_unwrap();
            }
            Some(LayoutAction::Cancel) => self.cancel_unwrap(),
            Some(LayoutAction::Pins(action)) => self.edit_uv_pins(action),
            None => {}
        }
        canvas
    }

    pub(crate) fn uv_transform_shortcut(&mut self, chord: crate::keymap::Chord) -> bool {
        let crate::keymap::KeyId::Char(key @ ('w' | 'e' | 'r')) = chord.key else { return false };
        if chord.ctrl
            || chord.alt
            || chord.shift
            || self.uv_view.seam_tool != SeamTool::Inspect
            || self.uv_view.draft.is_some()
            || self.previewing_regions()
            || self.layout_target().is_none()
            || self.active_uv_layout().is_none()
            || (self.uv_view.paint_on_model && !self.pointer_in_uv_pane())
        {
            return false;
        }
        // Keep the 3D tools out of an in-progress UV edit.
        if self.uv_view.layout_job.is_none() && !self.job_blocks_active() {
            if self.uv_view.toolbar != Toolbar::Full {
                self.uv_view.toolbar = Toolbar::Edit;
            }
            self.uv_view.paint_on_model = false;
            self.uv_view.island_editor.shortcut(key);
        }
        true
    }

    pub(crate) fn uv_selection_shortcut(&mut self, chord: crate::keymap::Chord) -> bool {
        use crate::keymap::KeyId;
        if !self.pointer_in_uv_pane()
            || self.uv_view.seam_tool != SeamTool::Inspect
            || self.uv_view.layout_job.is_some()
            || self.uv_view.draft.is_some()
            || self.active_uv_layout().is_none()
        {
            return false;
        }
        if let Some(action) = pins::Action::shortcut(chord) {
            self.edit_uv_pins(action);
            return true;
        }
        if chord.shift || chord.alt {
            return false;
        }
        match (chord.ctrl, chord.key) {
            (true, KeyId::Char('a')) => self.uv_view.select_all(),
            (false, KeyId::Char('l')) => {
                let view = &mut self.uv_view;
                if view.selection_count() == 0 || view.component == Component::Shell {
                    if let Some(uv) = view.hovered_uv {
                        view.link_at(uv);
                    }
                } else {
                    view.select_linked();
                }
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn pointer_in_uv_pane(&self) -> bool {
        self.uv_view_active()
            && self.uv_view.pane_rect.zip(self.pointer).is_some_and(|(pane, pixel)| {
                let point = pixel / self.pixels_per_point.max(1e-3);
                pane.contains(Pos2::new(point.x, point.y))
            })
    }

    pub(crate) fn uv_target(&self) -> Option<Target> {
        if !self.uv_view.shown || !self.uv_view_active() {
            return None;
        }
        self.active_uv_source()
    }

    fn active_uv_source(&self) -> Option<Target> {
        let p = self.scene.try_active()?;
        Some(Target { document: self.id, piece: p.id, topology: p.mesh.topology_version(), uv: p.mesh.uv_version() })
    }

    fn layout_target(&self) -> Option<LayoutTarget> {
        self.uv_target()?;
        self.editable_layout_target()
    }

    fn editable_layout_target(&self) -> Option<LayoutTarget> {
        let piece = self.seam_editable_piece()?;
        Some(LayoutTarget {
            layout: Target {
                document: self.id,
                piece: piece.id,
                topology: piece.mesh.topology_version(),
                uv: piece.mesh.uv_version(),
            },
            geometry: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
            seams: piece.mesh.uv_seam_version(),
            pins: piece.mesh.uv_pin_version(),
        })
    }

    pub(crate) fn uv_draft_active(&self) -> bool {
        self.uv_view.draft.as_ref().is_some_and(|draft| Some(draft.target) == self.layout_target())
    }

    pub(crate) fn begin_unwrap(&mut self, ctx: &egui::Context) {
        self.begin_layout_job(ctx, LayoutRequest::Unwrap, false);
    }

    fn begin_layout_job(&mut self, ctx: &egui::Context, request: LayoutRequest, commit: bool) {
        let Some(target) = self.layout_target() else { return };
        // A direction change is always solved against the committed mesh.
        // Keep the last valid preview visible until the replacement succeeds.
        let refitting = matches!(
            request,
            LayoutRequest::Edge(EdgeEdit::Preview(
                edges::StitchRequest::Hold { .. } | edges::StitchRequest::Relax { .. }
            ))
        ) && self.uv_view.draft.as_ref().is_some_and(|draft| {
            draft.target == target && matches!(draft.operation, DraftOperation::StitchChain { .. })
        });
        if self.uv_view.layout_job.is_some() || (self.uv_draft_active() && !refitting) || self.job_blocks_active() {
            return;
        }
        let unwrap = matches!(&request, LayoutRequest::Unwrap);
        let unwrap_faces = matches!(request, LayoutRequest::UnwrapFaces | LayoutRequest::Project { whole: false, .. });
        let mut selected_faces = match &request {
            LayoutRequest::Project { whole: true, .. } => (0..self.scene.active().mesh.triangles.len()).collect(),
            LayoutRequest::Project { whole: false, .. }
            | LayoutRequest::UnwrapFaces
            | LayoutRequest::SplitFaces
            | LayoutRequest::FollowQuads(_) => {
                let view = &self.uv_view;
                if view.component != Component::Face
                    || view.seam_tool != SeamTool::Inspect
                    || view.regions.enabled
                    || view.ready(target.layout).is_none()
                    || view.faces.is_empty()
                {
                    return;
                }
                // Snapshot complete polygons in source triangle order before
                // the worker starts. Never expand the pick to whole shells.
                view.face_overlay.triangles().collect()
            }
            LayoutRequest::UnwrapRegion | LayoutRequest::RelaxRegion => {
                let Some(data) = self.region_data() else { return };
                let Some(id) = self.uv_view.regions.focus else { return };
                if self.uv_view.seam_tool != SeamTool::Inspect || !self.scene.active().mesh.has_uvs() {
                    return;
                }
                data.ids.iter().enumerate().filter_map(|(face, &label)| (label == id).then_some(face)).collect()
            }
            LayoutRequest::ReunwrapIsland(island) => {
                let Some(layout) = self.uv_view.ready(target.layout) else { return };
                layout.islands.iter().enumerate().filter_map(|(face, id)| (id == island).then_some(face)).collect()
            }
            LayoutRequest::Transform { islands, .. } | LayoutRequest::RelaxShells(islands) => {
                let Some(layout) = self.uv_view.ready(target.layout) else { return };
                let selected: HashSet<_> = islands.iter().copied().collect();
                layout
                    .islands
                    .iter()
                    .enumerate()
                    .filter_map(|(face, id)| selected.contains(id).then_some(face))
                    .collect()
            }
            _ => Vec::new(),
        };
        let extra = if self.uv_view.regions.allow_extra_cuts { ExtraCuts::Allow } else { ExtraCuts::Forbid };
        let grouped = matches!(&request, LayoutRequest::UnwrapGroups(_));
        let uses_seams = unwrap
            || matches!(
                &request,
                LayoutRequest::ReunwrapIsland(_)
                    | LayoutRequest::Project { whole: true, .. }
                    | LayoutRequest::UnwrapRegion
                    | LayoutRequest::RelaxRegion
                    | LayoutRequest::UnwrapGroups(GroupCuts::BordersAndMarks | GroupCuts::Marks)
            );
        if uses_seams || grouped {
            self.uv_view.set_component(Component::Shell);
        }
        let mesh = &self.scene.active().mesh;
        let transform = request.transform();
        let constrained =
            (transform.is_some() || matches!(request, LayoutRequest::Remap(_))) && self.uv_view.island_editor.bounds;
        let snapped_move = transform.is_some() && self.uv_view.island_editor.snapping();
        let source_islands = if matches!(
            &request,
            LayoutRequest::Pack(..)
                | LayoutRequest::IslandSeams(_)
                | LayoutRequest::AverageScale { .. }
                | LayoutRequest::Edge(EdgeEdit::Preview(_))
        ) {
            let Some(layout) = self.uv_view.ready(target.layout) else { return };
            layout.islands.clone()
        } else {
            Vec::new()
        };
        let positions = if matches!(request, LayoutRequest::IslandSeams(_))
            || commit
                && (transform.is_some()
                    || (!source_islands.is_empty() && !matches!(request, LayoutRequest::AverageScale { .. }))
                    || matches!(request, LayoutRequest::Align(..)))
        {
            Vec::new()
        } else {
            mesh.positions.clone()
        };
        let triangles = mesh.triangles.clone();
        let diagonals = faces::diagonals(mesh);
        let pins = if mesh.has_uvs() { mesh.uv_pins().to_vec() } else { Vec::new() };
        let groups = match &request {
            LayoutRequest::UnwrapGroups(GroupCuts::Marks) => vec![0; triangles.len()],
            LayoutRequest::UnwrapGroups(_) => mesh.groups().to_vec(),
            _ => Vec::new(),
        };
        let mut uvs = if grouped && pins.is_empty() { Vec::new() } else { mesh.uvs().to_vec() };
        if unwrap && !pins.is_empty() {
            selected_faces = (0..triangles.len()).collect();
        }
        let seams = if uses_seams
            || unwrap_faces
            || matches!(
                request,
                LayoutRequest::IslandSeams(_) | LayoutRequest::RelaxShells(_) | LayoutRequest::FollowQuads(_)
            ) {
            mesh.uv_seams().to_vec()
        } else {
            Vec::new()
        };
        self.uv_view.next_draft += 1;
        let revision = self.uv_view.next_draft;
        self.uv_view.seam_path = None;
        self.uv_view.seam_tool = SeamTool::Inspect;
        self.uv_view.island_editor.cancel();
        if commit && transform.is_some() {
            self.status = "Updating UVs…".into();
        }
        let ctx = ctx.clone();
        self.uv_view.stitch_issue = None;
        let selection_revision = self.uv_view.selection_revision;
        self.uv_view.layout_job = Some(LayoutJob {
            target: Some(target),
            transform,
            commit,
            preserve_selection: transform.is_some()
                || matches!(request, LayoutRequest::Remap(_))
                || unwrap_faces
                || matches!(
                    request,
                    LayoutRequest::Pack(..)
                        | LayoutRequest::AverageScale { .. }
                        | LayoutRequest::IslandSeams(_)
                        | LayoutRequest::RelaxShells(_)
                        | LayoutRequest::Align(..)
                        | LayoutRequest::Merge { .. }
                        | LayoutRequest::FollowQuads(_)
                        | LayoutRequest::SplitFaces
                        | LayoutRequest::SplitPoints(_)
                        | LayoutRequest::Edge(EdgeEdit::Split(_))
                ),
            message: match &request {
                LayoutRequest::Align(AlignMode::Straighten, _) => "Straightening UVs…",
                LayoutRequest::Align(..) => "Aligning UVs…",
                LayoutRequest::Remap(_) => "Transforming UVs…",
                LayoutRequest::Unwrap => "Unwrapping…",
                LayoutRequest::UnwrapRegion => "Unwrapping selected region…",
                LayoutRequest::Project { options: Projection::Unwrap { .. }, .. } => "Unwrapping UVs…",
                LayoutRequest::Project { .. } => "Projecting UVs…",
                LayoutRequest::UnwrapFaces => "Unwrapping selected faces…",
                LayoutRequest::SplitPoints(_) => "Splitting UV points…",
                LayoutRequest::Edge(EdgeEdit::Split(_)) => "Splitting UV edges…",
                LayoutRequest::FollowQuads(_) => "Following active quad…",
                LayoutRequest::SplitFaces => "Splitting selected faces…",
                LayoutRequest::UnwrapGroups(_) => "Unwrapping regions…",
                LayoutRequest::IslandSeams(_) => "Finding UV borders…",
                LayoutRequest::Pack(..) => "Packing UV shells…",
                LayoutRequest::AverageScale { .. } => "Averaging UV island scale…",
                LayoutRequest::Edge(EdgeEdit::Cut(_)) => "Cutting UV islands…",
                LayoutRequest::Edge(EdgeEdit::Preview(edges::StitchRequest::Shorter(_))) => {
                    "Checking shorter stitches…"
                }
                LayoutRequest::Edge(EdgeEdit::Preview(_)) => "Fitting UV borders…",
                LayoutRequest::Merge { .. } => "Checking UV merge…",
                LayoutRequest::Relax => "Relaxing UVs…",
                LayoutRequest::RelaxRegion | LayoutRequest::RelaxShells(_) => "Relaxing selected UVs…",
                LayoutRequest::ReunwrapIsland(_) => "Re-unwrapping island…",
                LayoutRequest::Live { .. } => "Checking Live Unwrap…",
                LayoutRequest::Transform { .. } | LayoutRequest::TransformCorners { .. } => "Updating UVs…",
            },
            worker: std::thread::spawn(move || {
                let split = |selection| {
                    uv_edit::split_components(&triangles, &uvs, selection, &diagonals, &pins)
                        .map(|result| {
                            (
                                DraftOperation::SplitComponents { extension: result.extension },
                                result.corners,
                                result.borders,
                            )
                        })
                        .map_err(|error| error.to_string())
                };
                let manual_error = |error: uv_edit::UvEditError| {
                    if extra == ExtraCuts::Forbid
                        && matches!(
                            error,
                            uv_edit::UvEditError::IslandUnwrap(
                                UnwrapError::FlatteningFailed | UnwrapError::PackingFailed
                            )
                        )
                    {
                        "Cannot unwrap with these cuts alone. Include more marked seams or turn on Allow extra cuts."
                            .to_owned()
                    } else {
                        error.to_string()
                    }
                };
                let mut stitch = None;
                let result = match request {
                    LayoutRequest::UnwrapGroups(mode) => uv_edit::unwrap_face_groups_with_cuts(
                        &positions, &triangles, &groups, &seams, &uvs, &pins, extra,
                    )
                    .map(|result| {
                        let operation = DraftOperation::UnwrapGroups {
                            mode,
                            borders: result.group_borders,
                            extra: result.automatic_cuts,
                            outside_base_tile: result.outside_base_tile,
                        };
                        (operation, result.corners, result.proposed_seams)
                    })
                    .map_err(manual_error),
                    LayoutRequest::Unwrap if pins.is_empty() => {
                        oxy_topo::unwrap::unwrap_and_pack_with_seam_hints(&positions, &triangles, &seams, &uvs)
                            .map(|result| {
                                let proposed = result
                                    .cut_edges
                                    .into_iter()
                                    .filter(|edge| seams.binary_search(edge).is_err())
                                    .collect();
                                (DraftOperation::Unwrap { outside_base_tile: false }, result.corners, proposed)
                            })
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::IslandSeams(selected) => {
                        island_seams::plan(&triangles, &uvs, &source_islands, selected.as_deref(), &seams)
                            .map(|(plan, added)| (DraftOperation::IslandSeams(plan), std::mem::take(&mut uvs), added))
                    }
                    LayoutRequest::AverageScale { selected, pack } => uv_edit::average_island_scale(
                        &positions,
                        &triangles,
                        &uvs,
                        &source_islands,
                        selected.as_deref(),
                        &pins,
                        pack,
                    )
                    .map(|result| {
                        let before = oxy_topo::unwrap::review_layout(&positions, &triangles, &uvs);
                        let operation = DraftOperation::AverageScale {
                            stats: result.stats,
                            previous_stretch: before.stretched.len(),
                            previous_overlap: before.overlap_complete.then_some(before.overlapping.len()),
                        };
                        (operation, result.corners, Vec::new())
                    })
                    .map_err(|error| error.to_string()),
                    LayoutRequest::Pack(selected, Some(options)) => {
                        packing::preview(&uvs, &source_islands, selected.as_deref(), &pins, options)
                            .map(|(summary, corners)| (DraftOperation::Pack(Some(summary)), corners, Vec::new()))
                    }
                    LayoutRequest::Pack(selected, None) => {
                        oxy_topo::unwrap::pack_islands(&uvs, &source_islands, selected.as_deref())
                            .map(|corners| (DraftOperation::Pack(None), corners, Vec::new()))
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::Align(mode, selected) => {
                        let selection = match &selected {
                            AlignSelection::Points(points) => uv_edit::ComponentSelection::Points(points),
                            AlignSelection::Edges(edges) => uv_edit::ComponentSelection::Edges(edges),
                        };
                        uv_edit::align_components(&triangles, &uvs, selection, &diagonals, &pins, mode)
                            .map(|corners| (DraftOperation::Align(mode), corners, Vec::new()))
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::SplitPoints(ref points) => split(uv_edit::SplitSelection::Points(points)),
                    LayoutRequest::Edge(EdgeEdit::Split(ref edges)) => split(uv_edit::SplitSelection::Edges(edges)),
                    LayoutRequest::FollowQuads(active) => uv_edit::follow_active_quads(
                        &positions,
                        &triangles,
                        &uvs,
                        &diagonals,
                        &seams,
                        &pins,
                        uv_edit::QuadSelection { faces: &selected_faces, active },
                    )
                    .map(|result| {
                        let operation = DraftOperation::FollowQuads {
                            quads: result.quads,
                            previous_stretch: result.previous_stretch,
                            outside_base_tile: result.outside_base_tile,
                        };
                        (operation, result.corners, Vec::new())
                    })
                    .map_err(|error| error.to_string()),
                    LayoutRequest::SplitFaces => {
                        uv_edit::split_selected_faces(&triangles, &uvs, &selected_faces, &pins)
                            .map(|result| {
                                let operation = DraftOperation::SplitFaces {
                                    patches: result.patches,
                                    outside_base_tile: result.outside_base_tile,
                                };
                                (operation, result.corners, result.borders)
                            })
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::Edge(EdgeEdit::Cut(selection)) => uv_edit::cut(&triangles, &uvs, &selection)
                        .map(|result| {
                            (
                                DraftOperation::Cut { outside_base_tile: result.outside_base_tile },
                                result.corners,
                                Vec::new(),
                            )
                        })
                        .map_err(|error| error.to_string()),
                    LayoutRequest::Edge(EdgeEdit::Preview(request)) => {
                        let mut settings = edges::JoinSettings::default();
                        let searched = matches!(request, edges::StitchRequest::Shorter(_));
                        use uv_edit::StitchMode;
                        let fit = |edges: &[UvEdge], mode| {
                            uv_edit::preview_stitch(&positions, &triangles, &uvs, edges, &pins, mode).map(Arc::new)
                        };
                        let preview = match request {
                            edges::StitchRequest::Relax { fit, settings: next } => {
                                settings = next;
                                Ok(fit)
                            }
                            edges::StitchRequest::Hold { border, side } => {
                                settings.reference = side;
                                fit(&border, StitchMode::Hold)
                            }
                            edges::StitchRequest::Chain(selection) => fit(&selection, StitchMode::Chain),
                            edges::StitchRequest::Shorter(selection) => fit(&selection, StitchMode::SuggestChain),
                            edges::StitchRequest::Pair(pair) => fit(&pair, StitchMode::Pair),
                        };
                        preview
                            .map_err(|failure| {
                                let issue = StitchIssue { target, selection: selection_revision, failure, searched };
                                let message = issue.message();
                                stitch = Some(Box::new(issue));
                                message
                            })
                            .and_then(|preview| {
                                let corners = preview
                                    .relax_join(&positions, &triangles, &pins, settings.passes, settings.both)
                                    .map_err(|error| error.to_string())?;
                                let previous_stretch = oxy_topo::unwrap::stretch_count(&positions, &triangles, &uvs);
                                let fitted_stretch = (settings.passes > 0).then(|| {
                                    oxy_topo::unwrap::stretch_count(&positions, &triangles, &preview.joined.corners)
                                });
                                let outside_base_tile = corners.iter().zip(&uvs).any(|(after, before)| {
                                    after != before
                                        && after.iter().any(|p| !p.cmpge(Vec2::ZERO).all() || !p.cmple(Vec2::ONE).all())
                                });
                                let edges = preview.joined.edges.clone();
                                let sides = edges::StitchSides::new(
                                    preview,
                                    settings,
                                    &source_islands,
                                    &corners,
                                    fitted_stretch,
                                );
                                Ok((
                                    DraftOperation::StitchChain {
                                        previous_stretch,
                                        outside_base_tile,
                                        sides: Box::new(sides),
                                    },
                                    corners,
                                    edges,
                                ))
                            })
                    }
                    LayoutRequest::Merge { mode, selection, fans } => {
                        mode.apply(&triangles, &uvs, &fans, &selection, &pins).map(|corners| {
                            let before = oxy_topo::unwrap::review_layout(&positions, &triangles, &uvs);
                            let operation = DraftOperation::Merge {
                                preview: merge::Preview::new(mode, &selection, &uvs, &corners),
                                previous_stretch: before.stretched.len(),
                                previous_overlap: before.overlap_complete.then_some(before.overlapping.len()),
                            };
                            (operation, corners, Vec::new())
                        })
                    }
                    LayoutRequest::RelaxRegion | LayoutRequest::RelaxShells(_) => {
                        uv_edit::relax_selected(&positions, &triangles, &uvs, &selected_faces, &pins, &seams)
                            .map(|result| {
                                let operation = DraftOperation::RelaxSelected {
                                    previous_stretch: result.previous_stretch,
                                    faces: selected_faces.len(),
                                };
                                (operation, result.corners, Vec::new())
                            })
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::Relax => uv_edit::relax_with_pins(&positions, &triangles, &uvs, &pins)
                        .map(|corners| {
                            let previous_stretch = oxy_topo::unwrap::stretch_count(&positions, &triangles, &uvs);
                            (DraftOperation::Relax { previous_stretch }, corners, Vec::new())
                        })
                        .map_err(|error| error.to_string()),
                    LayoutRequest::Remap(edit) => {
                        edit.apply(&uvs, &pins).map(|(op, corners)| (op, corners, Vec::new()))
                    }
                    LayoutRequest::Transform { islands, transform } => uv_edit::transform_corners_affine(
                        &uvs,
                        selected_faces.iter().map(|&face| (face, [true; 3])),
                        transform,
                    )
                    .map(|result| {
                        (
                            DraftOperation::Transform {
                                islands,
                                outside_base_tile: result.outside_base_tile,
                                flipped_faces: result.flipped_faces,
                            },
                            result.corners,
                            Vec::new(),
                        )
                    })
                    .map_err(|error| error.to_string()),
                    LayoutRequest::Live { source, transform } => source.finish(transform).map(|result| {
                        (
                            DraftOperation::Transform {
                                islands: Vec::new(),
                                outside_base_tile: result.outside_base_tile,
                                flipped_faces: 0,
                            },
                            result.corners,
                            Vec::new(),
                        )
                    }),
                    LayoutRequest::TransformCorners { corners, transform } => {
                        uv_edit::transform_corners_affine(&uvs, corners, transform)
                            .map(|result| {
                                (
                                    DraftOperation::Transform {
                                        islands: Vec::new(),
                                        outside_base_tile: result.outside_base_tile,
                                        flipped_faces: result.flipped_faces,
                                    },
                                    result.corners,
                                    Vec::new(),
                                )
                            })
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::Project { options, whole } => {
                        let name = match options {
                            Projection::Cylinder(_) => "Cylinder Projection",
                            Projection::Sphere(_) => "Sphere Projection",
                            Projection::Cube { .. } => "Cube Projection",
                            Projection::Smart { .. } => "Smart UV Project",
                            Projection::Lightmap { .. } => "Lightmap Pack",
                            Projection::Unwrap { solver, .. } => match solver {
                                UnwrapSolver::Conformal => "Conformal",
                                UnwrapSolver::AngleBased => "Angle Based",
                                UnwrapSolver::MinimumStretch => "Minimum Stretch",
                            },
                        };
                        uv_edit::project_faces(&positions, &triangles, &uvs, &seams, &selected_faces, &pins, options)
                            .map(|result| {
                                let operation = if whole {
                                    DraftOperation::ProjectPiece {
                                        name,
                                        previous_stretch: result.previous_stretch,
                                        outside_base_tile: result.outside_base_tile,
                                    }
                                } else {
                                    DraftOperation::UnwrapFaces {
                                        mapping: FaceMapping::Projected {
                                            name,
                                            area_percent: projected_area_percent(
                                                &uvs,
                                                &result.corners,
                                                &selected_faces,
                                            ),
                                        },
                                        triangles: std::mem::take(&mut selected_faces),
                                        previous_stretch: result.previous_stretch,
                                        outside_base_tile: result.outside_base_tile,
                                    }
                                };
                                (operation, result.corners, result.proposed_seams)
                            })
                            .map_err(|error| error.to_string())
                    }
                    LayoutRequest::UnwrapFaces => uv_edit::auto_unwrap_selected_faces(
                        &positions,
                        &triangles,
                        &uvs,
                        &seams,
                        &selected_faces,
                        &pins,
                    )
                    .map(|result| {
                        let operation = DraftOperation::UnwrapFaces {
                            mapping: FaceMapping::Auto,
                            triangles: std::mem::take(&mut selected_faces),
                            previous_stretch: result.previous_stretch,
                            outside_base_tile: result.outside_base_tile,
                        };
                        (operation, result.corners, result.proposed_seams)
                    })
                    .map_err(|error| error.to_string()),
                    LayoutRequest::UnwrapRegion => uv_edit::unwrap_seam_region_with_cuts(
                        &positions,
                        &triangles,
                        &uvs,
                        &seams,
                        &selected_faces,
                        &pins,
                        extra,
                    )
                    .map(|result| {
                        let operation = DraftOperation::UnwrapRegion {
                            faces: selected_faces.len(),
                            previous_stretch: result.previous_stretch,
                            outside_base_tile: result.outside_base_tile,
                        };
                        (operation, result.corners, result.proposed_seams)
                    })
                    .map_err(manual_error),
                    LayoutRequest::Unwrap | LayoutRequest::ReunwrapIsland(_) => {
                        uv_edit::reunwrap_island_with_pins(&positions, &triangles, &uvs, &seams, &selected_faces, &pins)
                            .map(|result| {
                                let operation = if unwrap {
                                    DraftOperation::Unwrap { outside_base_tile: result.outside_base_tile }
                                } else {
                                    DraftOperation::ReunwrapIsland {
                                        previous_stretch: result.previous_stretch,
                                        outside_base_tile: result.outside_base_tile,
                                    }
                                };
                                (operation, result.corners, result.proposed_seams)
                            })
                            .map_err(|error| error.to_string())
                    }
                }
                .and_then(|result| {
                    if constrained
                        && result
                            .1
                            .iter()
                            .flatten()
                            .zip(uvs.iter().flatten())
                            .any(|(&p, &q)| p != q && !snapping::inside(p))
                    {
                        return Err("Transform exceeds the 0–1 tile. Try a smaller change.".to_owned());
                    }
                    if snapped_move && matches!(result.0, DraftOperation::Transform { flipped_faces: 1.., .. }) {
                        return Err("Snapping would flip a UV triangle. Choose a closer target.".to_owned());
                    }
                    Ok(result)
                })
                .map(|(mut operation, corners, proposed)| {
                    let mut review = if commit || matches!(operation, DraftOperation::IslandSeams(_)) {
                        UnwrapReview { stretched: Vec::new(), overlapping: Vec::new(), overlap_complete: true }
                    } else {
                        oxy_topo::unwrap::review_layout(&positions, &triangles, &corners)
                    };
                    if let DraftOperation::UnwrapFaces { triangles, .. } = &operation {
                        review.stretched.retain(|face| triangles.binary_search(face).is_ok());
                    } else if matches!(
                        operation,
                        DraftOperation::ReunwrapIsland { .. }
                            | DraftOperation::FollowQuads { .. }
                            | DraftOperation::SplitFaces { .. }
                            | DraftOperation::UnwrapRegion { .. }
                            | DraftOperation::RelaxSelected { .. }
                    ) {
                        review.stretched.retain(|face| selected_faces.binary_search(face).is_ok());
                    }
                    let layout = Layout::build_polygons(triangles, corners, &diagonals);
                    if let DraftOperation::Transform { islands, .. } = &mut operation {
                        let mut seen = HashSet::new();
                        islands.retain_mut(|id| {
                            *id = id
                                .checked_sub(1)
                                .and_then(|face| layout.islands.get(face as usize))
                                .copied()
                                .unwrap_or(0);
                            *id != 0 && seen.insert(*id)
                        });
                    }
                    LayoutDraft {
                        target,
                        layout,
                        operation,
                        proposed,
                        review,
                        show_proposed: true,
                        show_stretch: true,
                        show_overlap: true,
                        revision,
                    }
                });
                ctx.request_repaint();
                result.map_err(|message| LayoutFailure { message, stitch })
            }),
        });
    }

    pub(crate) fn cancel_unwrap(&mut self) {
        self.uv_view.live_drag = None;
        self.uv_view.stitch_issue = None;
        let keeps_selection = self.uv_view.draft.take().map_or_else(
            || self.uv_view.layout_job.as_ref().is_some_and(|job| job.preserve_selection),
            |draft| {
                matches!(
                    draft.operation,
                    DraftOperation::Transform { .. }
                        | DraftOperation::Merge { .. }
                        | DraftOperation::IslandSeams(_)
                        | DraftOperation::Pack(_)
                        | DraftOperation::AverageScale { .. }
                        | DraftOperation::RelaxSelected { .. }
                        | DraftOperation::UnwrapFaces { .. }
                        | DraftOperation::FollowQuads { .. }
                        | DraftOperation::SplitFaces { .. }
                        | DraftOperation::SplitComponents { .. }
                )
            },
        );
        if !keeps_selection {
            self.uv_view.clear_islands();
        }
        if let Some(job) = self.uv_view.layout_job.as_mut() {
            job.target = None;
        }
    }

    pub(crate) fn apply_unwrap(&mut self) -> bool {
        self.apply_layout(self.layout_target())
    }

    fn apply_layout(&mut self, target: Option<LayoutTarget>) -> bool {
        if self.uv_view.layout_job.is_some()
            || self.uv_view.draft.as_ref().is_none_or(|draft| Some(draft.target) != target)
            || self.job_blocks_active()
        {
            return false;
        }
        let mut draft = self.uv_view.draft.take().expect("current UV draft");
        if let DraftOperation::IslandSeams(plan) = draft.operation {
            return self.apply_island_seams(plan, draft.proposed);
        }
        // Rounding a tiny gap to f32 must never weld a slit in a shell.
        if matches!(
            draft.operation,
            DraftOperation::Pack(_) | DraftOperation::AverageScale { .. } | DraftOperation::Transform { .. }
        ) && self
            .uv_view
            .layout
            .as_ref()
            .is_none_or(|before| before.islands != draft.layout.islands || before.fans != draft.layout.fans)
        {
            self.status = "This edit would change UV connectivity. The layout is unchanged.".into();
            return false;
        }
        let piece = self.scene.active_mut();
        if piece.mesh.uvs() == draft.layout.corners || !piece.mesh.swap_uvs(&mut draft.layout.corners) {
            return false;
        }
        let next_target = Target { uv: piece.mesh.uv_version(), ..draft.target.layout };
        let step = oxy_history::Step::UvLayout {
            piece: piece.id,
            topology: piece.mesh.topology_version(),
            previous: std::mem::replace(&mut draft.layout.corners, piece.mesh.uvs().to_vec()),
        };
        let keeps_selection = matches!(
            &draft.operation,
            DraftOperation::Transform { .. }
                | DraftOperation::Align(_)
                | DraftOperation::Merge { .. }
                | DraftOperation::Pack(_)
                | DraftOperation::AverageScale { .. }
                | DraftOperation::RelaxSelected { .. }
                | DraftOperation::UnwrapFaces { .. }
                | DraftOperation::FollowQuads { .. }
                | DraftOperation::SplitFaces { .. }
                | DraftOperation::SplitComponents { .. }
        );
        let outside_tile = matches!(
            &draft.operation,
            DraftOperation::AverageScale { stats: IslandScaleStats { outside_base_tile: true, .. }, .. }
                | DraftOperation::Unwrap { outside_base_tile: true }
                | DraftOperation::ProjectPiece { outside_base_tile: true, .. }
                | DraftOperation::UnwrapGroups { outside_base_tile: true, .. }
                | DraftOperation::Merge { preview: merge::Preview { outside_base_tile: true, .. }, .. }
                | DraftOperation::FollowQuads { outside_base_tile: true, .. }
                | DraftOperation::SplitFaces { outside_base_tile: true, .. }
                | DraftOperation::Cut { outside_base_tile: true }
                | DraftOperation::StitchChain { outside_base_tile: true, .. }
                | DraftOperation::ReunwrapIsland { outside_base_tile: true, .. }
                | DraftOperation::UnwrapFaces { outside_base_tile: true, .. }
                | DraftOperation::UnwrapRegion { outside_base_tile: true, .. }
                | DraftOperation::Transform { outside_base_tile: true, .. }
        );
        let mut remaining = Vec::new();
        if let DraftOperation::StitchChain { sides, .. } = &mut draft.operation {
            remaining = std::mem::take(&mut sides.remaining);
            let editor = &mut self.uv_view.edge_editor;
            for run in std::mem::take(&mut editor.remaining) {
                if !editor.selected(run[0]) {
                    remaining.push(run);
                }
            }
        }
        let mut flipped_faces = 0;
        let (label, status) = match draft.operation {
            DraftOperation::Align(AlignMode::Straighten) => ("Straighten UVs", "Straightened UV rows"),
            DraftOperation::Align(AlignMode::Horizontal) => ("Align UVs horizontally", "Aligned UVs horizontally"),
            DraftOperation::Align(AlignMode::Vertical) => ("Align UVs vertically", "Aligned UVs vertically"),
            DraftOperation::IslandSeams(_) => unreachable!("seam edits never replace UVs"),
            DraftOperation::Pack(_) => ("Pack UV shells", "Packed UV shells"),
            DraftOperation::AverageScale { .. } => ("Average island scale", "Matched UV shell texel density"),
            DraftOperation::Unwrap { .. } => ("Auto Unwrap UVs", "Applied packed UV layout"),
            DraftOperation::UnwrapGroups { mode, .. } => match mode {
                GroupCuts::Marks => ("Unwrap seam regions", "Applied seam region UV layout"),
                GroupCuts::Borders => ("Unwrap by face groups", "Applied face group UV layout"),
                GroupCuts::BordersAndMarks => {
                    ("Unwrap by face groups and marked seams", "Applied face group and seam UV layout")
                }
            },
            DraftOperation::Cut { .. } => ("Cut UVs", "Applied UV cut"),
            DraftOperation::SplitComponents { .. } => {
                // Carry both copies into the new layout. The old fan and edge
                // representatives now identify only one side of each split.
                let view = &mut self.uv_view;
                if view.component == Component::Point {
                    if let Some(old) = &view.layout {
                        view.points = old
                            .fans
                            .iter()
                            .zip(&draft.layout.fans)
                            .filter_map(|(old, &new)| view.points.contains(old).then_some(new))
                            .collect();
                    }
                    ("Split UV points", "Split UV points")
                } else {
                    view.edge_editor.selection = draft
                        .layout
                        .edges
                        .iter()
                        .filter(|edge| draft.proposed.binary_search(&edge.vertices).is_ok())
                        .map(|edge| (edge.key(), edge.shared))
                        .collect();
                    ("Split UV edges", "Split UV edges")
                }
            }
            DraftOperation::FollowQuads { .. } => ("Follow Active Quads", "Applied the reference UV grid"),
            DraftOperation::SplitFaces { .. } => ("Split selected UV faces", "Split selected UV faces"),
            DraftOperation::Merge { .. } => ("Merge UV points", "Merged UV points"),
            DraftOperation::StitchChain { ref sides, .. } if sides.original_count.is_some() => {
                ("Stitch partial UV chain", "Stitched part of the UV border")
            }
            DraftOperation::StitchChain { ref sides, .. } if sides.same_shell => {
                ("Stitch UV slit", "Closed a seam within one UV shell")
            }
            DraftOperation::StitchChain { .. } => ("Stitch UV chain", "Stitched UV shells"),
            DraftOperation::Relax { .. } => ("Relax UVs", "Applied UV relaxation"),
            DraftOperation::RelaxSelected { .. } => ("Relax selected UVs", "Relaxed selected UVs"),
            DraftOperation::ProjectPiece { name, .. } => (name, "Projected whole piece"),
            DraftOperation::UnwrapFaces { triangles, mapping, .. } => {
                // Automatic cuts can split an old polygon or reunite its UV sides.
                self.uv_view.faces = triangles.into_iter().map(|i| draft.layout.polygons[i]).collect();
                if let FaceMapping::Projected { name, .. } = mapping {
                    (name, "Projected selected faces")
                } else {
                    ("Auto unwrap selected faces", "Applied UVs to the selected faces")
                }
            }
            DraftOperation::UnwrapRegion { .. } => ("Unwrap selected region", "Applied UVs to the selected region"),
            DraftOperation::ReunwrapIsland { .. } => ("Re-unwrap UV island", "Applied the rebuilt UV island"),
            DraftOperation::Transform { islands, flipped_faces: flipped, .. } => {
                self.uv_view.selected = islands;
                flipped_faces = flipped;
                ("Transform UVs", "Transformed UV selection")
            }
        };
        self.uv_view.live_drag = None;
        self.uv_view.edge_editor.remaining.clear();
        self.uv_view.target = Some(next_target);
        self.uv_view.basis = None;
        if keeps_selection {
            self.uv_view.points =
                self.uv_view.points.iter().filter_map(|&id| draft.layout.fans.get(id as usize).copied()).collect();
        } else {
            self.uv_view.edge_editor.clear();
            self.uv_view.points.clear();
            self.uv_view.faces.clear();
            self.uv_view.active_face = None;
        }
        if let Some(previous) = self.uv_view.layout.as_mut()
            && !previous.hidden.is_empty()
            && previous.islands == draft.layout.islands
            && previous.fans == draft.layout.fans
        {
            draft.layout.hidden = std::mem::take(&mut previous.hidden);
        }
        self.uv_view.layout = Some(draft.layout);
        self.uv_view.face_overlay = Default::default();
        self.uv_view.refresh_faces();
        self.history.record(label, step);
        self.uv_view.checker = true;
        self.status = status.into();
        if !remaining.is_empty() {
            let count = remaining.iter().map(Vec::len).sum::<usize>() / 2;
            self.uv_view.select_remaining(remaining, None);
            let noun = if count == 1 { "edge" } else { "edges" };
            self.status.push_str(&format!(" · {count} open {noun} selected"));
        }
        if flipped_faces == 1 {
            self.status.push_str(" · 1 UV triangle flipped");
        } else if flipped_faces > 1 {
            self.status.push_str(&format!(" · {flipped_faces} UV triangles flipped"));
        }
        if outside_tile {
            self.status.push_str(" · Some UVs are outside the base tile");
        }
        true
    }

    fn uv_seam_piece(&self) -> Option<&oxy_doc::Piece> {
        self.uv_target()?;
        self.seam_editable_piece()
    }

    fn seam_editable_piece(&self) -> Option<&oxy_doc::Piece> {
        let piece = self.scene.try_active()?;
        (self.poly_edit.is_none() && self.retopo.is_none() && seam_editable(piece)).then_some(piece)
    }

    pub(crate) fn uv_seam_wire_piece(&self) -> Option<u64> {
        matches!(self.uv_view.seam_tool, SeamTool::Mark | SeamTool::Clear | SeamTool::Waypoints).then_some(())?;
        self.uv_seam_piece().map(|piece| piece.id)
    }

    pub(crate) fn waypoints_active(&self) -> bool {
        self.uv_view.seam_tool == SeamTool::Waypoints && self.active_seam_path().is_some()
    }

    pub(crate) fn uv_seam_hint(&self) -> Option<&'static str> {
        if self.uv_view.seam_tool == SeamTool::Inspect && self.previewing_regions() {
            return Some("Click a region to focus · Click again to show all · Drag empty space to orbit");
        }
        if self.uv_picking() {
            return Some(match self.uv_view.component {
                Component::Point => "Pick a vertex for all matching UVs · Shift adds · Ctrl/Cmd removes",
                Component::Edge => "Pick an edge for both sides of a seam · Shift adds · Ctrl/Cmd removes",
                Component::Face => "Pick a UV face · Shift adds · Ctrl/Cmd removes",
                Component::Shell => "Pick a face for its UV shell · Shift adds · Ctrl/Cmd removes",
            });
        }
        self.uv_seam_wire_piece()?;
        if self.waypoints_active() {
            return Some("Finish to mark · Back to remove the last point · Esc to cancel");
        }
        match self.uv_view.seam_tool {
            SeamTool::Inspect | SeamTool::Pin => None,
            SeamTool::Waypoints => Some("Click vertices to guide a seam · Finish to mark · Esc to cancel"),
            SeamTool::Mark => Some("Mark seam · Ctrl/Cmd+click loop · Shift+click two vertices for shortest path"),
            SeamTool::Clear => Some("Clear seam · Ctrl/Cmd+click loop · Shift+click two vertices for shortest path"),
        }
    }

    fn uv_triangle_at(&self, position: Vec2) -> Option<[u32; 3]> {
        let mesh = &self.uv_seam_piece()?.mesh;
        let (origin, direction) = self.camera.ray(self.canvas_local(position), self.canvas_size());
        let (piece, hit) = self.pick_piece(origin, direction)?;
        if piece != self.scene.active_index() {
            return None;
        }
        Some(mesh.triangles[hit.triangle as usize])
    }

    fn uv_edge_at(&self, position: Vec2) -> Option<[u32; 2]> {
        let tri = self.uv_triangle_at(position)?;
        let mesh = &self.scene.active().mesh;
        self.closest_uv_edge(position, tri, |edge| mesh.is_uv_seam_edge(edge))
    }

    fn closest_uv_edge(&self, position: Vec2, tri: [u32; 3], allowed: impl Fn([u32; 2]) -> bool) -> Option<[u32; 2]> {
        let mesh = &self.scene.active().mesh;
        let max_distance = SEAM_PICK_PT * self.pixels_per_point;
        [(0, 1), (1, 2), (2, 0)]
            .into_iter()
            .filter_map(|(a, b)| {
                let [a, b] = [tri[a], tri[b]];
                let edge = [a.min(b), a.max(b)];
                if !allowed(edge) || (mesh.is_inner_edge(edge) && mesh.uv_seams().binary_search(&edge).is_err()) {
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

    pub(crate) fn uv_seam_modifier(&self) -> bool {
        let keys = self.active_modifiers();
        !keys.alt && keys.ctrl != keys.shift
    }

    fn uv_path_modifier(&self) -> bool {
        self.uv_view.seam_tool == SeamTool::Waypoints || (self.uv_seam_modifier() && self.active_modifiers().shift)
    }

    fn uv_seam_selection(&self, position: Vec2) -> Option<Vec<[u32; 2]>> {
        let edge = self.uv_edge_at(position)?;
        Some(if self.uv_seam_modifier() && self.active_modifiers().ctrl {
            seam_loop::trace(&self.scene.active().mesh, edge)
        } else {
            vec![edge]
        })
    }

    /// Consume a click on a seam. Misses continue to orbit the viewport.
    pub(crate) fn edit_uv_seam(&mut self, position: Vec2) -> bool {
        if self.uv_path_modifier() {
            return self.pick_seam_path(position);
        }
        let Some(edges) = self.uv_seam_selection(position) else { return false };
        if self.job_blocks_active() {
            return true;
        }
        self.uv_view.seam_path = None;
        self.apply_seam_edges(&edges, "loop");
        true
    }

    fn seam_mirror_plane(&self) -> Option<seam_mirror::Plane> {
        self.uv_view.seam_mirror_axis.map(|axis| seam_mirror::Plane::new(axis, self.symmetry_center()))
    }

    fn apply_seam_edges(&mut self, edges: &[[u32; 2]], kind: &str) {
        if let Some(plane) = self.seam_mirror_plane() {
            let Some(extra) = plane.extra(&self.scene.active().mesh, edges) else {
                self.status = seam_mirror::NO_MATCH.into();
                return;
            };
            let mut both = edges.to_vec();
            both.extend(extra);
            self.commit_seam_edges(&both, kind);
        } else {
            self.commit_seam_edges(edges, kind);
        }
    }

    fn commit_seam_edges(&mut self, edges: &[[u32; 2]], kind: &str) {
        let mark = self.uv_view.seam_tool != SeamTool::Clear;
        let piece = self.scene.active_mut();
        let mut steps = Vec::new();
        for &edge in edges {
            if piece.mesh.set_uv_seam(edge, mark) {
                steps.push(oxy_history::Step::UvSeam {
                    piece: piece.id,
                    topology: piece.mesh.topology_version(),
                    edge,
                    previous: !mark,
                });
            }
        }
        if !steps.is_empty() {
            let verb = if mark { "Mark" } else { "Clear" };
            if edges.len() == 1 {
                self.status = format!("{verb}ed UV seam");
                self.history.record(format!("{verb} UV seam"), steps.pop().unwrap());
            } else {
                self.status = if self.uv_view.seam_mirror_axis.is_some() {
                    format!("{verb}ed mirrored UV seams ({} edges)", steps.len())
                } else {
                    format!("{verb}ed UV seam {kind} ({} edges)", edges.len())
                };
                self.history.record_compound(format!("{verb} UV seam {kind}"), steps);
            }
        }
    }

    pub(crate) fn uv_seam_hover(&self, ui: &Ui, canvas: Rect, position: Vec2) {
        if self.uv_seam_wire_piece().is_none() {
            return;
        }
        let mesh = &self.scene.active().mesh;
        let screen = |p: Vec2| Pos2::new(p.x / self.pixels_per_point, p.y / self.pixels_per_point);
        let painter = ui.painter().with_clip_rect(canvas);
        let point = |v: u32| {
            if let Some(p) = self.retopo_project(mesh.positions[v as usize]) {
                painter.circle_filled(screen(p), 4., PROPOSED_COLOR);
            }
        };
        let path = self.active_seam_path();
        if let Some(path) = path {
            point(path.anchor());
        }
        let (edges, color) = if self.uv_path_modifier() {
            let Some(v) = self.uv_vertex_at(position) else { return };
            point(v);
            let Some(edges) = path.and_then(|path| path.preview(v)) else { return };
            (edges, PROPOSED_COLOR)
        } else {
            let Some(edges) = self.uv_seam_selection(position) else { return };
            (edges, SEAM_COLOR)
        };
        let mirror = self.seam_mirror_plane().map(|plane| plane.extra(mesh, &edges));
        let color = if matches!(mirror, Some(None)) { ui.visuals().error_fg_color } else { color };
        for edge in edges.into_iter().chain(mirror.flatten().into_iter().flatten()) {
            if let [Some(a), Some(b)] = edge.map(|v| self.retopo_project(mesh.positions[v as usize])) {
                painter.line_segment([screen(a), screen(b)], Stroke::new(2.0, color));
            }
        }
    }

    /// Share the modeling overlay's depth test and upload only when the mesh,
    /// seam marks, selection, or visibility change.
    pub(crate) fn sync_uv_seam_overlay(
        &self,
        viewport: &mut oxy_render::ViewportRenderer,
        device: &wgpu::Device,
    ) -> bool {
        let Some(piece) = self.uv_seam_piece() else { return false };
        let mesh = &piece.mesh;
        let preview = self.uv_view.draft.as_ref().filter(|draft| Some(draft.target) == self.layout_target());
        let marks = preview.map_or(mesh.uv_seams(), |d| d.visible_marks(mesh.uv_seams()));
        let draft = preview.filter(|draft| draft.show_proposed && !draft.proposed.is_empty());
        let selection = self
            .active_uv_layout()
            .filter(|_| !self.previewing_regions() && !self.previewing_island_seams())
            .filter(|_| match self.uv_view.component {
                Component::Point => !self.uv_view.points.is_empty(),
                Component::Edge => self.uv_view.edge_editor.selection().next().is_some(),
                Component::Face => preview.is_none() && !self.uv_view.faces.is_empty(),
                Component::Shell => !self.uv_view.displayed_selection().is_empty(),
            });
        let waypoints = self.active_seam_path().filter(|_| self.uv_view.seam_tool == SeamTool::Waypoints);
        let regions = self.region_data();
        let suggestions = self.suggested_seams();
        let issue = self
            .uv_view
            .stitch_issue
            .as_ref()
            .filter(|issue| {
                Some(issue.target) == self.layout_target() && issue.selection == self.uv_view.selection_revision
            })
            .map(|issue| &issue.failure);
        if issue.is_none()
            && marks.is_empty()
            && draft.is_none()
            && selection.is_none()
            && waypoints.is_none()
            && regions.is_none()
        {
            return false;
        }
        let mut version = DefaultHasher::new();
        issue.map(|failure| (&failure.faces, failure.pin)).hash(&mut version);
        mesh.uv_seam_version().hash(&mut version);
        regions.map(|_| self.uv_view.regions.revision).hash(&mut version);
        suggestions.map(|_| self.uv_view.regions.focus).hash(&mut version);
        marks.len().hash(&mut version);
        draft.map(|draft| draft.revision).hash(&mut version);
        if selection.is_some() {
            (mesh.uv_version(), self.uv_view.selection_revision).hash(&mut version);
        }
        if let Some(path) = waypoints {
            path.plane.hash(&mut version);
            for v in path.vertices() {
                v.hash(&mut version);
            }
        }
        let seam_key = version.finish();
        let key = (piece.id, [mesh.topology_version(), mesh.edit_version(), mesh.face_version(), seam_key]);
        viewport.sync_modeling_edges(device, Some(key), || {
            let visible = |edge: [u32; 2]| {
                mesh.vertex_triangles(edge[0])
                    .iter()
                    .any(|t| !mesh.hidden()[t as usize] && mesh.triangles[t as usize].contains(&edge[1]))
            };
            let line = |edge: [u32; 2], style| ModelingEdge { ends: edge.map(|v| mesh.positions[v as usize]), style };
            let mut lines: Vec<_> = marks
                .iter()
                .map(|edge| (edge, ModelingEdgeStyle::UvSeam))
                .chain(
                    draft
                        .into_iter()
                        .flat_map(|draft| draft.proposed.iter().map(|edge| (edge, ModelingEdgeStyle::UvProposedSeam))),
                )
                .filter(|&(edge, _)| visible(*edge))
                .map(|(&edge, style)| line(edge, style))
                .collect();
            if let Some(data) = regions {
                lines.extend(
                    data.borders
                        .iter()
                        .copied()
                        .filter(|&edge| visible(edge))
                        .map(|edge| line(edge, ModelingEdgeStyle::UvProposedSeam)),
                );
                lines.extend(
                    data.loose_ends
                        .iter()
                        .copied()
                        .filter(|&v| visible([v; 2]))
                        .map(|v| line([v; 2], ModelingEdgeStyle::UvLooseEnd)),
                );
            }
            if let Some(edges) = suggestions {
                lines.extend(
                    edges
                        .iter()
                        .copied()
                        .filter(|&edge| visible(edge))
                        .map(|edge| line(edge, ModelingEdgeStyle::UvSuggestion)),
                );
            }
            if let Some(path) = waypoints {
                lines.extend(path.draft_edges().map(|edge| line(edge, ModelingEdgeStyle::UvProposedSeam)));
                lines.extend(path.vertices().map(|v| line([v; 2], ModelingEdgeStyle::UvPoint)));
            }
            if let Some(layout) = selection {
                match self.uv_view.component {
                    Component::Shell => {
                        let selected: HashSet<_> = self.uv_view.displayed_selection().iter().copied().collect();
                        lines.extend(
                            layout
                                .edges
                                .iter()
                                .filter(|edge| {
                                    !edge.shared
                                        && !mesh.hidden()[edge.face]
                                        && selected.contains(&layout.islands[edge.face])
                                })
                                .map(|edge| line(edge.vertices, ModelingEdgeStyle::UvSeam)),
                        );
                    }
                    Component::Face => lines.extend(
                        self.uv_view
                            .face_overlay
                            .visible_edges(layout, mesh)
                            .map(|edge| line(edge.vertices, ModelingEdgeStyle::UvSeam)),
                    ),
                    Component::Edge => lines.extend(
                        self.uv_view
                            .edge_editor
                            .selection()
                            .filter(|edge| visible(edge.vertices))
                            .map(|edge| line(edge.vertices, ModelingEdgeStyle::UvSeam)),
                    ),
                    Component::Point => {
                        let mut shown = HashSet::new();
                        for (corner, &fan) in layout.fans.iter().enumerate() {
                            if !mesh.hidden()[corner / 3] && self.uv_view.points.contains(&fan) {
                                let v = mesh.triangles[corner / 3][corner % 3];
                                if shown.insert(v) {
                                    lines.push(line([v; 2], ModelingEdgeStyle::UvPoint));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(failure) = issue {
                for &face in &failure.faces {
                    if !mesh.hidden()[face] {
                        let [a, b, c] = mesh.triangles[face];
                        lines.extend([[a, b], [b, c], [c, a]].map(|edge| line(edge, ModelingEdgeStyle::UvSuggestion)));
                    }
                }
                if let Some(pin) = failure.pin {
                    let i = pin as usize;
                    if !mesh.hidden()[i / 3] {
                        lines.push(line([mesh.triangles[i / 3][i % 3]; 2], ModelingEdgeStyle::UvLooseEnd));
                    }
                }
            }
            lines
        });
        true
    }

    fn active_uv_layout(&self) -> Option<&Layout> {
        let target = self.uv_target()?;
        self.uv_view
            .draft
            .as_ref()
            .filter(|draft| draft.target.layout == target)
            .map(|draft| &draft.layout)
            .or_else(|| self.uv_view.ready(target))
    }

    pub(crate) fn uv_picking(&self) -> bool {
        let Some(target) = self.uv_target() else { return false };
        let view = &self.uv_view;
        if view.seam_tool != SeamTool::Inspect {
            return false;
        }
        // A press while the layout worker is running must never paint.
        self.previewing_regions()
            || (!view.paint_on_model
                && (view.ready(target).is_some_and(|layout| layout.count > 0)
                    || view.pending.as_ref().is_some_and(|(job, _)| *job == target)))
    }

    pub(crate) fn uv_component_wire_piece(&self) -> Option<u64> {
        (self.uv_view.component != Component::Shell
            && self.uv_picking()
            && !self.previewing_regions()
            && self.uv_view.draft.is_none())
        .then(|| self.scene.active().id)
    }

    /// Only the frontmost visible face can seed a pick. Resolve the hit
    /// against the same UV layout used by the pane, including seam copies.
    pub(crate) fn pick_uv_component(&mut self, position: Vec2) -> bool {
        let (origin, direction) = self.camera.ray(self.canvas_local(position), self.canvas_size());
        let Some((piece, hit)) = self.pick_piece(origin, direction) else { return false };
        if piece != self.scene.active_index() {
            return false;
        }
        if self.previewing_regions() {
            if let Some(data) = self.region_data() {
                let region = data.ids[hit.triangle as usize];
                let focus = &mut self.uv_view.regions.focus;
                *focus = (*focus != Some(region)).then_some(region);
            }
            return true;
        }
        if self.uv_view.layout_job.is_some()
            || self
                .uv_view
                .draft
                .as_ref()
                .is_some_and(|d| self.uv_view.component != Component::Shell || d.locks_selection())
        {
            return false;
        }
        let Some(layout) = self.active_uv_layout() else { return false };
        let mesh = &self.scene.active().mesh;
        let face = hit.triangle as usize;
        let tri = mesh.triangles[face];
        let keys = self.active_modifiers();
        let change = Modify::from_keys(keys.shift, keys.ctrl);
        let mut hits = match self.uv_view.component {
            Component::Point => {
                self.closest_uv_vertex(position, tri).map(|v| layout.vertex_hits(mesh, v)).unwrap_or_default()
            }
            Component::Face => layout.face_hit(Some(face)),
            Component::Edge => self
                .closest_uv_edge(position, tri, |_| true)
                .map(|edge| layout.edge_hits(mesh, edge))
                .unwrap_or_default(),
            Component::Shell => {
                let island = layout.islands.get(face).copied().filter(|&id| id != 0);
                self.uv_view.select_island(island, change);
                return true;
            }
        };
        let mut last = self.uv_view.last_pick;
        if line::Click::paired(&mut last, &hits, position / self.pixels_per_point, change, line::Input::Model) {
            layout.expand_lines(mesh, &mut hits, |fan| {
                let vertex = layout.vertex(mesh, fan);
                self.retopo_project(mesh.positions[vertex as usize])
                    .map_or(Vec2::ZERO, |p| (position - p) / self.pixels_per_point)
            });
        }
        self.uv_view.last_pick = last;
        self.uv_view.select_hits(hits, change);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_topo::uv_edit::IslandTransform;

    pub(super) fn paint_editor(mesh: Mesh) -> Editor {
        let mut editor = Editor::default();
        editor.scene = oxy_doc::Scene::new(oxy_doc::Piece::new("UV card", mesh));
        editor.layout = UiLayout::Workspaces;
        editor.workspace.selected = Workspace::Paint;
        editor.show_panels = true;
        editor.uv_view.open = true;
        editor
    }

    #[test]
    fn dragging_the_uv_divider_moves_the_hit_area_with_the_pane() {
        let ctx = egui::Context::default();
        let mut ed = paint_editor(oxy_mesh::primitives::icosphere(0, 1.0));
        ed.pixels_per_point = 2.0;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let frame = |ed: &mut Editor, events| {
            let mut canvas = Rect::NOTHING;
            let mut output =
                ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() }, |ui| {
                    canvas = ed.uv_view_canvas(ui, rect);
                });
            output.textures_delta.clear();
            canvas
        };
        let original = frame(&mut ed, vec![]);
        let start = Pos2::new(original.right() + 0.5 * UV_DIVIDER_WIDTH, 300.0);
        let end = start - egui::vec2(180.0, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut ed, vec![egui::Event::PointerMoved(start)]);
        frame(&mut ed, vec![button(start, true)]);
        frame(&mut ed, vec![egui::Event::PointerMoved(end)]);
        let resized = frame(&mut ed, vec![button(end, false)]);
        assert!(resized.width() < original.width() - 100.0);
        ed.pointer = Some(Vec2::new(800.0, 600.0));
        assert!(ed.pointer_in_uv_pane(), "point newly covered by the UV pane");
        ed.pointer = Some(Vec2::new(400.0, 600.0));
        assert!(!ed.pointer_in_uv_pane(), "point in the 3D viewport");
        ed.uv_view.open = false;
        ed.pointer = Some(Vec2::new(800.0, 600.0));
        assert!(!ed.pointer_in_uv_pane(), "closed pane returns input to the viewport");
    }

    pub(super) fn frame(editor: &mut Editor, ctx: &egui::Context) {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            editor.uv_view_canvas(ui, rect);
        });
        output.textures_delta.clear();
    }

    pub(super) fn preview(editor: &mut Editor, ctx: &egui::Context, request: LayoutRequest) {
        frame(editor, ctx);
        editor.begin_layout_job(ctx, request, false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !editor.uv_draft_active() {
            assert!(std::time::Instant::now() < deadline, "{}", editor.status);
            std::thread::sleep(std::time::Duration::from_millis(3));
            frame(editor, ctx);
        }
    }

    #[test]
    fn average_island_scale_keeps_pinned_and_unselected_shells_through_preview_and_history() {
        let mut data = oxy_mesh::MeshData::default();
        for i in 0..4 {
            let p = glam::Vec3::X * (i * 2) as f32;
            data.positions.extend([p, p + glam::Vec3::X, p + glam::Vec3::Y]);
            data.triangles.push([i * 3, i * 3 + 1, i * 3 + 2]);
            let origin = Vec2::new(0.05 + i as f32 * 0.24, 0.1);
            let size = 0.05 * (i + 1) as f32;
            data.uv.push([origin, origin + Vec2::X * size, origin + Vec2::Y * size]);
        }
        data.uv_pins = vec![0];
        let mut ed = paint_editor(Mesh::from_data(data));
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        let before = ed.scene.active().mesh.to_data();
        let ids = ed.uv_view.layout.as_ref().unwrap().islands.clone();
        let selected = ids[..3].to_vec();
        for &id in &selected {
            ed.uv_view.select_island(Some(id), Modify::Add);
        }
        let request = |pack| LayoutRequest::AverageScale { selected: Some(selected.clone()), pack };
        preview(&mut ed, &ctx, request(false));
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        ed.cancel_unwrap();
        assert_eq!(ed.uv_view.selected, selected);
        preview(&mut ed, &ctx, request(true));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        let DraftOperation::AverageScale { stats, .. } = draft.operation else { panic!() };
        assert_eq!((stats.shells, stats.pinned), (2, 1));
        assert!(stats.after_ratio < 1.00001 && stats.before_ratio > 1.1);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        let expected = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        let after = ed.scene.active().mesh.to_data();
        assert_eq!(after.uv, expected);
        assert_eq!(after.uv[0], before.uv[0]);
        assert_eq!(after.uv[3], before.uv[3]);
        assert_eq!(after.uv_pins, before.uv_pins);
        assert_eq!(ed.uv_view.selected, selected);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        ed.redo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), after);
    }

    #[test]
    fn uv_cylinder_area_compares_only_selected_faces() {
        let tri = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let half = tri.map(|p| p * 0.5);
        assert_eq!(projected_area_percent(&[tri, tri], &[tri, half], &[1]), Some(25.));
        assert_eq!(projected_area_percent(&[], &[tri], &[0]), None);
    }

    #[test]
    fn uv_cube_whole_piece_preview_matches_applied_uvs() {
        let mut ed = paint_editor(oxy_mesh::primitives::cube(3, 2.));
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        preview(
            &mut ed,
            &ctx,
            LayoutRequest::Project { options: Projection::Cube { rotation_degrees: glam::Vec3::ZERO }, whole: true },
        );
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 6);
        let expected = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.uvs(), expected);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn uv_seam_solvers_apply_and_undo_whole_piece() {
        for solver in [UnwrapSolver::Conformal, UnwrapSolver::AngleBased, UnwrapSolver::MinimumStretch] {
            let mut ed = paint_editor(oxy_mesh::primitives::cube(2, 2.));
            let ctx = egui::Context::default();
            let original = ed.scene.active().mesh.to_data();
            let options = Projection::Unwrap { solver, allow_extra_cuts: true };
            preview(&mut ed, &ctx, LayoutRequest::Project { options, whole: true });
            let draft = ed.uv_view.draft.as_ref().unwrap();
            assert_eq!(draft.layout.count, 6);
            let expected = draft.layout.corners.clone();
            assert!(ed.apply_unwrap());
            assert_eq!(ed.scene.active().mesh.uvs(), expected);
            ed.undo_scene();
            assert_eq!(ed.scene.active().mesh.to_data(), original);
        }
    }

    #[test]
    fn uv_smart_whole_piece_preview_matches_applied_uvs() {
        let mut ed = paint_editor(oxy_mesh::primitives::cube(3, 2.));
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        preview(
            &mut ed,
            &ctx,
            LayoutRequest::Project { options: Projection::Smart { angle_degrees: 45., margin: 0.01 }, whole: true },
        );
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 6);
        let expected = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.uvs(), expected);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn uv_lightmap_whole_piece_preview_matches_applied_uvs() {
        let mut ed = paint_editor(oxy_mesh::primitives::cube(3, 2.));
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        preview(
            &mut ed,
            &ctx,
            LayoutRequest::Project { options: Projection::Lightmap { resolution: 1024, gutter: 3 }, whole: true },
        );
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 6);
        let expected = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.uvs(), expected);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn uv_sphere_projection_preview_cancel_apply_and_redo() {
        let mut ed = paint_editor(oxy_mesh::primitives::uv_sphere(24, 12, 1.));
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        let request =
            || LayoutRequest::Project { options: Projection::Sphere(SphereProjection::default()), whole: true };
        preview(&mut ed, &ctx, request());
        ed.cancel_unwrap();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        preview(&mut ed, &ctx, request());
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 3);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        let expected = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.uvs(), expected);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        ed.redo_scene();
        assert_eq!(ed.scene.active().mesh.uvs(), expected);
    }

    #[test]
    fn uv_cylinder_whole_piece_creates_a_first_layout() {
        let mut ed = paint_editor(oxy_mesh::primitives::cylinder(24, 1., 2.));
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        preview(&mut ed, &ctx, LayoutRequest::Project { options: Default::default(), whole: true });
        assert!(!ed.scene.active().mesh.has_uvs());
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 3);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        assert!(ed.apply_unwrap());
        assert!(ed.scene.active().mesh.has_uvs());
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    fn seam_grid(ctx: &egui::Context) -> Editor {
        let mut data = oxy_mesh::primitives::plane(4, 2.).to_data();
        for p in &mut data.positions {
            *p = glam::Vec3::new(p.x, -p.z, 0.);
        }
        let mut mesh = Mesh::from_data(data);
        mesh.set_groups(
            mesh.triangles.iter().map(|t| u32::from(t.iter().any(|&v| mesh.positions[v as usize].y > 0.))).collect(),
        );
        let mut ed = paint_editor(mesh);
        ed.camera.snap(0., 0.);
        let bounds = ed.scene.bounds();
        ed.camera.frame(bounds);
        frame(&mut ed, ctx);
        ed.uv_view.seam_tool = SeamTool::Mark;
        ed
    }

    fn wait_for_waypoints(ed: &mut Editor, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ed.active_seam_path().unwrap().searching() {
            assert!(std::time::Instant::now() < deadline, "{}", ed.status);
            std::thread::sleep(std::time::Duration::from_millis(2));
            frame(ed, ctx);
        }
    }

    fn expect_regions(ed: &mut Editor, ctx: &egui::Context, count: u32, ends: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            frame(ed, ctx);
            if let Some(data) = ed.region_data() {
                assert_eq!(data.count, count);
                assert_eq!(data.loose_ends.len(), ends);
                assert_eq!(data.ids.len(), ed.scene.active().mesh.triangle_count());
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{}", ed.status);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn uv_seam_regions_follow_edits_and_group_borders_on_an_unmapped_piece() {
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.uv_view.regions.enabled = true;
        ed.uv_view.regions.groups = true;
        expect_regions(&mut ed, &ctx, 2, 0);
        let ring = ed.region_data().unwrap().borders.clone();
        assert_eq!(ring.len(), 4);
        ed.uv_view.regions.groups = false;
        // Start a calculation and edit again before polling its result.
        frame(&mut ed, &ctx);
        ed.apply_seam_edges(&ring, "loop");
        expect_regions(&mut ed, &ctx, 2, 0);
        ed.uv_view.seam_tool = SeamTool::Clear;
        let gap = ring
            .iter()
            .find(|e| e.iter().all(|&v| ed.scene.active().mesh.positions[v as usize].x.abs() < 0.99))
            .unwrap();
        ed.apply_seam_edges(&[*gap], "edge");
        assert!(ed.region_data().is_none());
        expect_regions(&mut ed, &ctx, 1, 2);
        assert_eq!(ed.region_data().unwrap().loose_ends, *gap);
        ed.undo_scene();
        expect_regions(&mut ed, &ctx, 2, 0);
        ed.redo_scene();
        expect_regions(&mut ed, &ctx, 1, 2);
        ed.uv_view.regions.groups = true;
        ed.uv_view.seam_tool = SeamTool::Inspect;
        expect_regions(&mut ed, &ctx, 2, 0);
        assert_eq!(ed.region_data().unwrap().borders, [*gap]);
        ed.uv_view.regions.enabled = false;
        frame(&mut ed, &ctx);
        assert!(ed.region_data().is_none());
        assert!(!ed.uv_picking());
    }

    #[test]
    fn uv_seam_mirrored_waypoint_preview_matches_finish_back_and_undo() {
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.uv_view.seam_tool = SeamTool::Waypoints;
        ed.uv_view.seam_mirror_axis = Some(0);
        ed.uv_view.regions.enabled = true;
        for y in [-0.998, 0.001, 0.998] {
            let pos = ed.camera.project(glam::Vec3::new(0.501, y, 0.), ed.canvas_size()).unwrap();
            assert!(ed.edit_uv_seam(pos));
        }
        wait_for_waypoints(&mut ed, &ctx);
        expect_regions(&mut ed, &ctx, 3, 0);
        assert_eq!(ed.active_seam_path().unwrap().draft_edges().count(), 8);
        ed.waypoint_action(seam_path::Action::Back);
        wait_for_waypoints(&mut ed, &ctx);
        expect_regions(&mut ed, &ctx, 1, 2);
        let mut draft: Vec<_> = ed.active_seam_path().unwrap().draft_edges().collect();
        draft.sort_unstable();
        assert_eq!(draft.len(), 4);
        assert!(!ed.can_undo());
        ed.waypoint_action(seam_path::Action::Finish);
        expect_regions(&mut ed, &ctx, 1, 2);
        assert_eq!(ed.scene.active().mesh.uv_seams(), draft);
        ed.undo_scene();
        assert!(ed.scene.active().mesh.uv_seams().is_empty());
        assert!(!ed.can_undo());
    }

    #[test]
    fn uv_seam_waypoints_queue_clicks_revise_a_loop_and_commit_once() {
        use seam_path::Action;
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.uv_view.seam_tool = SeamTool::Waypoints;
        ed.uv_view.regions.enabled = true;
        let points = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
            .map(|(x, y)| ed.camera.project(glam::Vec3::new(x + 0.001, y + 0.002, 0.), ed.canvas_size()).unwrap());
        for p in points {
            assert!(ed.edit_uv_seam(p));
        }
        wait_for_waypoints(&mut ed, &ctx);
        assert_eq!(ed.active_seam_path().unwrap().edges.len(), 6);
        expect_regions(&mut ed, &ctx, 1, 2);
        ed.waypoint_action(Action::Close);
        expect_regions(&mut ed, &ctx, 2, 0);
        let mut ring = ed.active_seam_path().unwrap().edges.clone();
        assert_eq!(ring.len(), 8);
        ed.waypoint_action(Action::Back);
        wait_for_waypoints(&mut ed, &ctx);
        assert_eq!(ed.active_seam_path().unwrap().edges.len(), 6);
        expect_regions(&mut ed, &ctx, 1, 2);
        assert!(ed.edit_uv_seam(points[0]));
        assert_eq!(ed.active_seam_path().unwrap().edges, ring);
        assert!(ed.scene.active().mesh.uv_seams().is_empty());
        assert!(!ed.can_undo());
        ed.waypoint_action(Action::Finish);
        expect_regions(&mut ed, &ctx, 2, 0);
        ring.sort_unstable();
        assert_eq!(ed.scene.active().mesh.uv_seams(), ring);
        ed.undo_scene();
        assert!(!ed.can_undo());
        assert!(ed.scene.active().mesh.uv_seams().is_empty());
        ed.redo_scene();
        assert_eq!(ed.scene.active().mesh.uv_seams(), ring);
        ed.uv_view.regions.groups = true;
        expect_regions(&mut ed, &ctx, 4, 0);
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::BordersAndMarks));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 4);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        assert!(ed.apply_unwrap());
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        assert_eq!(saved.pieces[0].mesh.uv_seams, ring);
    }

    #[test]
    fn uv_seam_waypoints_cancel_and_finish_open_without_applying_a_queued_click() {
        use seam_path::Action;
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.uv_view.seam_tool = SeamTool::Waypoints;
        let [a, b, c] = [-0.5, 0., 0.5]
            .map(|y| ed.camera.project(glam::Vec3::new(0.001, y + 0.001, 0.), ed.canvas_size()).unwrap());
        assert!(ed.edit_uv_seam(a));
        assert!(ed.edit_uv_seam(b));
        ed.waypoint_action(Action::Cancel);
        frame(&mut ed, &ctx);
        assert!(ed.active_seam_path().is_none());
        assert!(!ed.can_undo());
        for p in [a, b, c] {
            assert!(ed.edit_uv_seam(p));
        }
        ed.waypoint_action(Action::Back);
        wait_for_waypoints(&mut ed, &ctx);
        assert_eq!(ed.active_seam_path().unwrap().edges.len(), 1);
        ed.waypoint_action(Action::Finish);
        assert_eq!(ed.scene.active().mesh.uv_seams().len(), 1);
    }

    #[test]
    fn uv_seam_path_cancels_stale_endpoints_and_crosses_group_boundaries() {
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.modifiers.shift = true;
        let endpoints =
            [-0.998, 0.998].map(|y| ed.camera.project(glam::Vec3::new(0.001, y, 0.), ed.canvas_size()).unwrap());
        let [start, end] = endpoints;
        assert!(ed.edit_uv_seam(start));
        assert!(ed.active_seam_path().is_some());
        assert!(ed.edit_uv_seam(start));
        assert!(ed.active_seam_path().is_none());

        // Change the target before a queued second click is processed.
        assert!(ed.edit_uv_seam(start));
        assert!(ed.edit_uv_seam(end));
        ed.uv_view.open = false;
        frame(&mut ed, &ctx);
        assert!(ed.active_seam_path().is_none());
        ed.uv_view.open = true;
        frame(&mut ed, &ctx);
        assert!(ed.edit_uv_seam(start));
        let mesh = &mut ed.scene.active_mut().mesh;
        mesh.set_groups(mesh.groups().to_vec());
        frame(&mut ed, &ctx);
        assert!(ed.active_seam_path().is_none());
        assert!(!ed.can_undo());

        assert!(ed.edit_uv_seam(start));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ed.active_seam_path().unwrap().searching() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut ed, &ctx);
        }
        let mut route = ed.active_seam_path().unwrap().preview(ed.uv_vertex_at(end).unwrap()).unwrap();
        route.sort_unstable();
        assert_eq!(route.len(), 4);
        assert!(ed.edit_uv_seam(end));
        assert_eq!(ed.scene.active().mesh.uv_seams(), route);
        ed.modifiers.shift = false;
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::BordersAndMarks));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 4);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        assert!(ed.apply_unwrap());
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        assert_eq!(saved.pieces[0].mesh.uv_seams, route);
    }

    #[test]
    fn uv_seam_loop_crosses_a_group_border_and_both_cuts_survive_unwrap() {
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.modifiers.ctrl = true;
        let cursor = ed.camera.project(glam::Vec3::new(0.001, 0.25, 0.), ed.canvas_size()).unwrap();
        let mut hover = ed.uv_seam_selection(cursor).unwrap();
        hover.sort_unstable();
        assert_eq!(hover.len(), 4);
        assert!(ed.edit_uv_seam(cursor));
        let mesh = &ed.scene.active().mesh;
        assert_eq!(mesh.uv_seams(), hover);
        assert!(hover.iter().flatten().all(|&v| mesh.positions[v as usize].x == 0.));
        ed.modifiers.ctrl = false;
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::BordersAndMarks));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 4);
        assert_eq!(draft.proposed.len(), 4);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        assert!(ed.apply_unwrap());
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        assert_eq!(saved.pieces[0].mesh.uv_seams, hover);
        assert_eq!(saved.pieces[0].mesh.uv, ed.scene.active().mesh.uvs());
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.uv_seams(), hover);
        ed.undo_scene();
        assert!(ed.scene.active().mesh.uv_seams().is_empty());
    }

    #[test]
    fn uv_seam_unwrap_uses_current_group_boundaries_and_discards_stale_results() {
        let ctx = egui::Context::default();
        let mut ed = seam_grid(&ctx);
        ed.uv_view.seam_tool = SeamTool::Inspect;
        ed.uv_view.regions.enabled = true;
        expect_regions(&mut ed, &ctx, 1, 0);
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::Marks));
        assert_eq!(ed.uv_view.draft.as_ref().unwrap().layout.count, 1);
        assert!(ed.apply_unwrap());
        let old = ed.scene.active().mesh.to_data();
        ed.uv_view.regions.groups = true;
        expect_regions(&mut ed, &ctx, 2, 0);
        let data = ed.region_data().unwrap();
        let borders = data.borders.clone();
        let labels = data.ids.clone();
        ed.uv_view.regions.focus = Some(1);
        preview(&mut ed, &ctx, LayoutRequest::UnwrapRegion);
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.proposed, borders);
        assert_eq!(draft.layout.count, 2);
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        for (face, id) in labels.iter().enumerate() {
            if *id != 1 {
                assert_eq!(draft.layout.corners[face], old.uv[face]);
            }
        }
        assert!(ed.scene.active_mut().mesh.set_uv_seam(borders[0], true));
        assert!(!ed.apply_unwrap());
        frame(&mut ed, &ctx);
        assert!(ed.uv_view.draft.is_none());
        assert_eq!(ed.scene.active().mesh.uvs(), old.uv);
        ed.begin_layout_job(&ctx, LayoutRequest::UnwrapRegion, false);
        assert!(ed.uv_view.layout_job.is_none());
    }

    #[test]
    fn uv_manual_unwrap_requires_permission_for_extra_cuts() {
        let ctx = egui::Context::default();
        let mut ed = paint_editor(oxy_mesh::primitives::cube(1, 1.0));
        let original = ed.scene.active().mesh.to_data();
        frame(&mut ed, &ctx);
        let groups = || LayoutRequest::UnwrapGroups(GroupCuts::Borders);
        ed.begin_layout_job(&ctx, groups(), false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while ed.uv_view.layout_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut ed, &ctx);
            std::thread::yield_now();
        }
        assert!(ed.status.contains("Allow extra cuts"), "{}", ed.status);
        assert!(!ed.uv_draft_active());
        assert!(!ed.can_undo());
        assert_eq!(ed.scene.active().mesh.to_data(), original);

        preview(&mut ed, &ctx, LayoutRequest::Unwrap);
        assert!(!ed.uv_view.draft.as_ref().unwrap().proposed.is_empty());
        ed.cancel_unwrap();
        ed.uv_view.regions.allow_extra_cuts = true;
        preview(&mut ed, &ctx, groups());
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert!(matches!(draft.operation, DraftOperation::UnwrapGroups { extra, .. } if extra > 0));
        assert!(ed.apply_unwrap());
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn unwrap_face_groups_previews_marks_separately_and_undo_restores_the_source() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE, Vec2::X * 2.0, Vec2::new(2.0, 1.0)];
        let mut mesh =
            Mesh::new(points.map(|p| p.extend(0.0)).to_vec(), vec![[0, 1, 2], [2, 1, 3], [1, 4, 3], [3, 4, 5]]);
        mesh.set_groups(
            mesh.triangles.iter().map(|t| u32::from(t.iter().any(|&v| mesh.positions[v as usize].x > 1.0))).collect(),
        );
        let edge = |a: usize, b: usize| {
            let [a, b] = [a, b].map(|i| mesh.positions.iter().position(|p| p.truncate() == points[i]).unwrap() as u32);
            [a.min(b), a.max(b)]
        };
        let border = edge(1, 3);
        let mark = edge(1, 2);
        assert!(mesh.set_uv_seam(mark, true));
        let mut ed = paint_editor(mesh);
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        assert!(original.uv.is_empty());
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::Borders));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 2);
        assert_eq!(draft.proposed, [border]);
        assert!(draft.ignores_marks());
        ed.cancel_unwrap();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert!(!ed.can_undo());

        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::BordersAndMarks));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.count, 3);
        assert_eq!(draft.proposed, [border]);
        assert!(!draft.ignores_marks());
        assert!(draft.review.overlap_complete && draft.review.overlapping.is_empty());
        let combined = draft.layout.corners.clone();
        assert!(ed.apply_unwrap());
        let mesh = &ed.scene.active().mesh;
        assert_eq!(mesh.uvs(), combined);
        assert_eq!(mesh.groups(), original.groups);
        assert_eq!(mesh.uv_seams(), [mark]);
        let saved = oxy_doc::format::decode(&oxy_doc::format::encode(&ed.scene.to_data())).unwrap();
        assert_eq!(saved.pieces[0].mesh.uv, combined);
        assert_eq!(saved.pieces[0].mesh.uv_seams, [mark]);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert!(!ed.can_undo());
        ed.redo_scene();
        assert_eq!(ed.scene.active().mesh.uvs(), combined);

        // Group-only mode must rebuild across a saved UV split, even when that mark still exists.
        preview(&mut ed, &ctx, LayoutRequest::UnwrapGroups(GroupCuts::Borders));
        assert_eq!(ed.uv_view.draft.as_ref().unwrap().layout.count, 2);
        ed.scene.active_mut().mesh.set_groups(vec![1; 4]);
        assert!(!ed.apply_unwrap());
        frame(&mut ed, &ctx);
        assert!(ed.uv_view.draft.is_none());
        assert_eq!(ed.scene.active().mesh.uvs(), combined);
        assert_eq!(ed.scene.active().mesh.uv_seams(), [mark]);
    }

    #[test]
    fn cut_and_stitch_preview_cancel_and_undo_the_uv_edit() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE];
        let triangles = [[0, 1, 2], [2, 1, 3]];
        let mut data = Mesh::new(points.iter().map(|p| p.extend(0.0)).collect(), triangles.to_vec()).to_data();
        data.uv = data.triangles.iter().map(|face| face.map(|v| data.positions[v as usize].truncate())).collect();
        let mesh = Mesh::from_data(data);
        let mut common: Vec<_> = mesh.triangles[0].iter().copied().filter(|v| mesh.triangles[1].contains(v)).collect();
        common.sort_unstable();
        let edge = UvEdge { face: 0, vertices: common.try_into().unwrap() };
        let mut ed = paint_editor(mesh);
        let ctx = egui::Context::default();
        let original = ed.scene.active().mesh.to_data();
        // A cut preview can finish before the source inspector. Complete its
        // one-shell layout now so a stale worker cannot occupy the slot on Redo.
        frame(&mut ed, &ctx);
        ed.uv_view.finish_test_layout(ed.uv_target().unwrap());
        assert_eq!(ed.uv_view.layout.as_ref().unwrap().count, 1);
        preview(&mut ed, &ctx, LayoutRequest::Edge(EdgeEdit::Cut(vec![edge])));
        assert_eq!(ed.uv_view.draft.as_ref().unwrap().layout.count, 2);
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        ed.cancel_unwrap();
        assert!(!ed.uv_draft_active());
        assert!(!ed.can_undo());

        preview(&mut ed, &ctx, LayoutRequest::Edge(EdgeEdit::Cut(vec![edge])));
        assert!(ed.apply_unwrap());
        let cut = ed.scene.active().mesh.to_data();
        assert_eq!(cut.positions, original.positions);
        assert_eq!(cut.triangles, original.triangles);
        assert_eq!(cut.uv_seams, original.uv_seams);
        assert_ne!(cut.uv, original.uv);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        ed.redo_scene();
        // Redo invalidates the inspector. Wait for the source shell IDs as
        // the edge picker does before enabling the stitch controls.
        frame(&mut ed, &ctx);
        ed.uv_view.finish_test_layout(ed.uv_target().unwrap());
        assert_eq!(ed.uv_view.layout.as_ref().unwrap().count, 2);

        preview(
            &mut ed,
            &ctx,
            LayoutRequest::Edge(EdgeEdit::Preview(edges::StitchRequest::Hold { border: vec![edge], side: 0 })),
        );
        assert_eq!(ed.uv_view.draft.as_ref().unwrap().layout.count, 1);
        assert_eq!(ed.scene.active().mesh.to_data(), cut);
        assert!(ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), cut);
    }

    #[test]
    fn uv_continue_stitch_previews_disjoint_runs_and_undoes_each_apply() {
        // The middle is already joined. The two short slits left at
        // opposite ends have to be stitched independently.
        let positions = (0..12).map(|v| glam::Vec3::new((v % 3) as f32, (v / 3) as f32, 0.)).collect();
        let triangles = [0, 1, 3, 4, 6, 7].into_iter().flat_map(|v| [[v, v + 1, v + 4], [v, v + 4, v + 3]]).collect();
        let mut data = Mesh::new(positions, triangles).to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|tri| {
                let right = tri.iter().any(|&v| data.positions[v as usize].x == 2.);
                tri.map(|v| {
                    let mut p = data.positions[v as usize].truncate();
                    if right && p.x == 1. && (p.y == 0. || p.y == 3.) {
                        p.x += 0.1;
                    }
                    p / 3.
                })
            })
            .collect();
        let mut ed = paint_editor(Mesh::from_data(data));
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_test_layout(ed.uv_target().unwrap());
        ed.uv_view.set_component(Component::Edge);
        let original = ed.scene.active().mesh.to_data();
        let layout = ed.uv_view.layout.as_ref().unwrap();
        let runs: Vec<Vec<_>> = [0., 3.]
            .map(|y| {
                layout
                    .edges
                    .iter()
                    .filter(|e| {
                        let [a, b] = e.vertices.map(|v| original.positions[v as usize]);
                        !e.shared && a.x == 1. && b.x == 1. && (a.y == y || b.y == y)
                    })
                    .map(|e| e.key())
                    .collect()
            })
            .into();
        assert!(runs.iter().all(|run| run.len() == 2));
        ed.uv_view.select_remaining(runs.clone(), None);
        assert_eq!(ed.uv_view.selection_count(), 4);
        assert!(ed.uv_view.edge_editor.continuation().is_none());
        ed.uv_view.select_remaining(runs.clone(), Some(1));
        let retry = |ed: &mut Editor| {
            let request = ed.uv_view.edge_editor.continuation().unwrap();
            preview(ed, &ctx, LayoutRequest::Edge(EdgeEdit::Preview(request)));
        };
        retry(&mut ed);
        ed.cancel_unwrap();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert!(!ed.can_undo());
        retry(&mut ed);
        assert!(ed.apply_unwrap());
        let first = ed.scene.active().mesh.to_data();
        assert_eq!(ed.uv_view.edge_editor.remaining, [runs[0].clone()]);
        assert_eq!(ed.uv_view.selection_count(), 2);
        retry(&mut ed);
        assert!(ed.apply_unwrap());
        let second = ed.scene.active().mesh.to_data();
        assert_ne!(first.uv, second.uv);
        assert!(ed.uv_view.edge_editor.remaining.is_empty());
        assert_eq!(ed.uv_view.selection_count(), 0);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), first);
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        ed.redo_scene();
        ed.redo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), second);
    }

    #[test]
    fn uv_relax_selected_shells_retains_selection_and_ignores_stale_previews() {
        let mut data = oxy_mesh::primitives::plane(4, 2.).to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|tri| {
                let offset = if tri.iter().any(|&v| data.positions[v as usize].x > 0.) { 2. } else { 0. };
                tri.map(|v| {
                    let p = data.positions[v as usize];
                    let dx = if p.x.abs() == 0.5 && p.z == 0. { 0.3 } else { 0. };
                    Vec2::new(p.x + dx + offset, -p.z)
                })
            })
            .collect();
        let mut ed = paint_editor(Mesh::from_data(data));
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        let layout = ed.uv_view.layout.as_ref().unwrap();
        assert_eq!(layout.count, 2);
        let ids = layout.islands.clone();
        let first = ids[0];
        let other = *ids.iter().find(|&&id| id != first).unwrap();
        let before = ed.scene.active().mesh.to_data();
        ed.uv_view.select_island(Some(first), Modify::Replace);
        preview(&mut ed, &ctx, LayoutRequest::RelaxShells(vec![first]));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert!(draft.review.stretched.is_empty());
        assert_eq!(draft.layout.islands, ids);
        for (i, &id) in ids.iter().enumerate() {
            if id == other {
                assert_eq!(draft.layout.corners[i], before.uv[i]);
            }
        }
        ed.cancel_unwrap();
        assert_eq!(ed.uv_view.selected, [first]);
        ed.uv_view.select_island(Some(other), Modify::Add);
        preview(&mut ed, &ctx, LayoutRequest::RelaxShells(vec![first, other]));
        assert!(ed.apply_unwrap());
        assert_eq!(ed.uv_view.selected, [first, other]);
        for id in [first, other] {
            assert!(
                ids.iter()
                    .enumerate()
                    .any(|(i, &label)| label == id && ed.scene.active().mesh.uvs()[i] != before.uv[i])
            );
        }
        ed.undo_scene();
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        preview(&mut ed, &ctx, LayoutRequest::RelaxShells(vec![first]));
        assert!(ed.scene.active_mut().mesh.swap_uv_pins(&mut vec![0]));
        assert!(!ed.apply_unwrap());
        frame(&mut ed, &ctx);
        assert!(!ed.uv_draft_active());
        assert_eq!(ed.scene.active().mesh.uvs(), before.uv);
    }

    #[test]
    fn uv_relax_previews_stretch_then_cancels_or_applies_as_one_undo_step() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y, Vec2::splat(0.5)];
        let triangles = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
        let mut data = Mesh::new(points.iter().map(|p| p.extend(0.0)).collect(), triangles.to_vec()).to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|tri| {
                tri.map(|v| {
                    let p = data.positions[v as usize].truncate();
                    if p == Vec2::splat(0.5) { Vec2::new(0.83, 0.21) } else { p }
                })
            })
            .collect();
        let mut editor = paint_editor(Mesh::from_data(data));
        let original = editor.scene.active().mesh.to_data();
        let ctx = egui::Context::default();
        preview(&mut editor, &ctx, LayoutRequest::Relax);
        let draft = editor.uv_view.draft.as_ref().unwrap();
        assert!(matches!(draft.operation, DraftOperation::Relax { previous_stretch } if previous_stretch > 0));
        assert!(draft.review.stretched.is_empty());
        assert_eq!(draft.layout.count, 1);
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        editor.cancel_unwrap();
        assert!(!editor.can_undo());

        preview(&mut editor, &ctx, LayoutRequest::Relax);
        let mut expected = original.clone();
        expected.uv = editor.uv_view.draft.as_ref().unwrap().layout.corners.clone();
        assert!(editor.apply_unwrap());
        assert_eq!(editor.scene.active().mesh.to_data(), expected);
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        assert!(!editor.can_undo());
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), expected);
    }

    #[test]
    fn reunwrap_preview_keeps_unselected_uvs_identical_through_apply_and_undo() {
        let mut data = Mesh::new(
            vec![
                glam::Vec3::ZERO,
                glam::Vec3::X,
                Vec2::ONE.extend(0.0),
                glam::Vec3::Y,
                Vec2::splat(0.5).extend(0.0),
                Vec2::new(2.0, 0.0).extend(0.0),
                Vec2::new(3.0, 0.0).extend(0.0),
                Vec2::new(2.0, 1.0).extend(0.0),
            ],
            vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4], [5, 6, 7]],
        )
        .to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|tri| {
                tri.map(|v| {
                    let p = data.positions[v as usize].truncate();
                    if p == Vec2::splat(0.5) {
                        Vec2::new(0.34, 0.08)
                    } else if p.x >= 2.0 {
                        Vec2::new(0.6 + (p.x - 2.0) * 0.3, p.y * 0.3)
                    } else {
                        p * 0.4
                    }
                })
            })
            .collect();
        let mut editor = paint_editor(Mesh::from_data(data));
        let original = editor.scene.active().mesh.to_data();
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.uv_view.layout.is_none() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut editor, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let layout = editor.uv_view.layout.as_ref().unwrap();
        let selected = layout.pick(Vec2::new(0.2, 0.02), None).unwrap();
        let stationary = layout.islands.iter().position(|&id| id != selected).unwrap();
        assert_eq!(layout.islands.iter().filter(|&&id| id == selected).count(), 4);
        editor.uv_view.select_island(Some(selected), Modify::Replace);
        preview(&mut editor, &ctx, LayoutRequest::ReunwrapIsland(selected));
        let draft = editor.uv_view.draft.as_ref().unwrap();
        assert!(
            matches!(draft.operation, DraftOperation::ReunwrapIsland { previous_stretch, .. } if previous_stretch > 0)
        );
        assert!(draft.review.stretched.is_empty());
        assert_eq!(draft.layout.corners[stationary], original.uv[stationary]);
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        editor.cancel_unwrap();
        assert!(!editor.can_undo());
        preview(&mut editor, &ctx, LayoutRequest::ReunwrapIsland(selected));
        let mut expected = original.clone();
        expected.uv = editor.uv_view.draft.as_ref().unwrap().layout.corners.clone();
        assert_ne!(expected.uv, original.uv);
        assert!(editor.apply_unwrap());
        assert_eq!(editor.scene.active().mesh.to_data(), expected);
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), expected);
    }

    #[test]
    fn uv_pin_keeps_a_welded_point_fixed_through_reunwrap_and_undo() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y, Vec2::splat(0.5)];
        let pinned_uv = Vec2::new(0.7, 0.24);
        let mut data =
            Mesh::new(points.iter().map(|p| p.extend(0.0)).collect(), vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]])
                .to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|face| {
                face.map(|v| {
                    let p = data.positions[v as usize].truncate();
                    if p == points[4] { pinned_uv } else { p }
                })
            })
            .collect();
        let mut editor = paint_editor(Mesh::from_data(data));
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.uv_view.layout.is_none() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut editor, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let layout = editor.uv_view.layout.as_ref().unwrap();
        let island = layout.pick(pinned_uv, None).unwrap();
        let pin = layout.pick_pin(pinned_uv, 0.01, Some(island)).unwrap();
        editor.uv_view.select_island(Some(island), Modify::Replace);
        editor.uv_view.set_component(Component::Shell);
        assert_eq!(editor.uv_view.selected, [island]);
        editor.edit_uv_pins(pins::Action::Toggle(pin));
        let original = editor.scene.active().mesh.to_data();
        assert_eq!(original.uv_pins.len(), 4);

        preview(&mut editor, &ctx, LayoutRequest::ReunwrapIsland(island));
        assert!(editor.apply_unwrap());
        let after = editor.scene.active().mesh.to_data();
        assert_ne!(original.uv, after.uv);
        assert_eq!(original.uv_pins, after.uv_pins);
        for pin in after.uv_pins {
            assert_eq!(after.uv[pin as usize / 3][pin as usize % 3], pinned_uv);
        }
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        editor.undo_scene();
        assert!(editor.scene.active().mesh.uv_pins().is_empty());
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);

        preview(&mut editor, &ctx, LayoutRequest::Unwrap);
        let draft = editor.uv_view.draft.as_ref().unwrap();
        for &pin in &original.uv_pins {
            assert_eq!(draft.layout.corners[pin as usize / 3][pin as usize % 3], pinned_uv);
        }
        editor.cancel_unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.uv_view.layout.is_none() {
            frame(&mut editor, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(3));
            assert!(std::time::Instant::now() < deadline);
        }
        editor.edit_uv_pins(pins::Action::Clear);
        assert!(editor.scene.active().mesh.uv_pins().is_empty());
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn pick_pin_can_distinguish_uv_copies_touching_across_a_seam() {
        let layout = Layout::build(
            vec![[0, 1, 2], [1, 0, 3]],
            vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X * 2.0, Vec2::ZERO, -Vec2::Y]],
        );
        assert_eq!(layout.count, 2);
        assert_eq!(layout.pick_pin(Vec2::ZERO, 0.01, Some(1)), Some(0));
        assert_eq!(layout.pick_pin(Vec2::ZERO, 0.01, Some(2)), Some(4));
    }

    #[test]
    fn transform_two_uv_islands_previews_cancels_and_applies_as_one_edit() {
        let positions = (0..3)
            .flat_map(|i| {
                let origin = glam::Vec3::new(2.0 * i as f32, 0.0, 0.0);
                [origin, origin + glam::Vec3::X, origin + glam::Vec3::Y]
            })
            .collect();
        let triangles = vec![[0, 1, 2], [3, 4, 5], [6, 7, 8]];
        let uv = (0..3)
            .map(|i| {
                let a = Vec2::new(0.05 + i as f32 * 0.3, 0.1);
                [a, a + Vec2::X * 0.2, a + Vec2::Y * 0.2]
            })
            .collect();
        let mesh =
            Mesh::from_data(oxy_mesh::MeshData { positions, triangles, uv, uv_pins: vec![0, 6], ..Default::default() });
        let mut editor = paint_editor(mesh);
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.uv_view.layout.is_none() {
            assert!(std::time::Instant::now() < deadline);
            frame(&mut editor, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let layout = editor.uv_view.layout.as_ref().unwrap();
        let first = layout.pick(Vec2::new(0.1, 0.15), None).unwrap();
        let second = layout.pick(Vec2::new(0.4, 0.15), None).unwrap();
        let stationary = layout.pick(Vec2::new(0.7, 0.15), None).unwrap() as usize - 1;
        let pivot = layout.selection_pivot(&[first, second]).unwrap();
        assert!(pivot.abs_diff_eq(Vec2::new(0.3, 0.2), 1e-6));
        editor.uv_view.select_island(Some(first), Modify::Replace);
        editor.uv_view.select_island(Some(second), Modify::Add);
        assert_eq!(editor.uv_view.selected, vec![first, second]);
        let transform = IslandTransform { pivot, translation: Vec2::Y * 0.2, angle: 0.7, scale: 1.25 }.affine();
        let request = || LayoutRequest::Transform { islands: vec![first, second], transform };
        let original = editor.scene.active().mesh.to_data();
        preview(&mut editor, &ctx, request());
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        assert_eq!(editor.uv_view.displayed_selection().len(), 2);
        let draft = editor.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.layout.corners[stationary], original.uv[stationary]);
        editor.cancel_unwrap();
        assert_eq!(editor.uv_view.selected, vec![first, second]);
        assert!(!editor.can_undo());

        preview(&mut editor, &ctx, request());
        assert!(editor.apply_unwrap());
        let after = editor.scene.active().mesh.to_data();
        assert_ne!(after.uv, original.uv);
        assert_eq!(after.uv[stationary], original.uv[stationary]);
        assert_eq!(after.uv_pins, original.uv_pins);
        assert_eq!(editor.uv_view.selected.len(), 2);
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), original);
        assert!(!editor.can_undo());
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.to_data(), after);
    }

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

    #[test]
    fn dense_review_preserves_visible_faces_in_both_overlays() {
        let mut editor = paint_editor(oxy_mesh::primitives::icosphere(0, 1.0));
        let ctx = egui::Context::default();
        preview(&mut editor, &ctx, LayoutRequest::Unwrap);
        let draft = editor.uv_view.draft.as_mut().unwrap();
        let visible = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let mut corners = vec![visible; 12_002];
        corners[0] = visible.map(|p| p + Vec2::splat(2.0));
        draft.layout.corners = corners;
        draft.review.stretched = (0..12_002).collect();
        draft.review.overlapping = (0..12_002).collect();
        draft.show_stretch = true;
        draft.show_overlap = true;
        let _ = ctx.run_ui(Default::default(), |ui| {
            let response = ui.allocate_response(egui::vec2(640.0, 480.0), egui::Sense::hover());
            let view = EdgeEditor::default().view(&response, [Vec2::ZERO, Vec2::ONE], false).unwrap();
            let both = draft.highlights(&view, [Vec2::ZERO, Vec2::ONE]);
            assert_eq!(both.indices.len(), 2 * 12_001 * 3);
            draft.show_stretch = false;
            let single = draft.highlights(&view, [Vec2::splat(2.0), Vec2::splat(3.0)]);
            assert_eq!(single.indices.len(), 3);
        });
    }

    #[test]
    fn dropping_a_uv_shell_keeps_its_screen_position_during_and_after_commit() {
        let mut data =
            Mesh::new(vec![Vec2::ZERO.extend(0.0), Vec2::X.extend(0.0), Vec2::Y.extend(0.0)], vec![[0, 1, 2]])
                .to_data();
        data.uv = vec![[Vec2::new(0.76, 0.2), Vec2::new(0.92, 0.24), Vec2::new(0.76, 0.42)]];
        let mut editor = paint_editor(Mesh::from_data(data));
        let before = editor.scene.active().mesh.uvs().to_vec();
        let ctx = egui::Context::default();
        frame(&mut editor, &ctx);
        editor.uv_view.finish_pending_layout();
        editor.uv_view.select_island(Some(1), Modify::Replace);
        assert!(editor.uv_view.island_editor.shortcut('w'));

        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let draw = |editor: &mut Editor, events| {
            let mut output =
                ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() }, |ui| {
                    editor.uv_view_canvas(ui, rect);
                });
            output.textures_delta.clear();
            let mut points: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::LineSegment { points, stroke } if stroke.color == ACTIVE_ISLAND_COLOR => Some(*points),
                    _ => None,
                })
                .flatten()
                .collect();
            points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
            assert_eq!(points.len(), 6);
            points
        };
        let initial = draw(&mut editor, vec![]);
        let start =
            initial.iter().copied().fold(Rect::NOTHING, |rect, p| rect.union(Rect::from_min_max(p, p))).center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&mut editor, vec![egui::Event::PointerMoved(start)]);
        draw(&mut editor, vec![button(start, true)]);
        draw(&mut editor, vec![egui::Event::PointerMoved(start + egui::vec2(20.0, 0.0))]);
        let delta = egui::vec2(30.0, 0.0);
        let drop = draw(&mut editor, vec![button(start + delta, false)]);
        for (initial, dropped) in initial.iter().zip(&drop) {
            assert!((dropped.distance(*initial + delta)) < 0.001, "{initial:?} → {dropped:?}");
        }

        // Hold the worker result so the next paint definitely takes the pending path.
        let job = editor.uv_view.layout_job.take().expect("drop starts an edit");
        let (resume, paused) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = job.worker.join().unwrap();
            paused.recv().unwrap();
            result
        });
        editor.uv_view.layout_job = Some(LayoutJob { worker, ..job });
        assert_eq!(editor.scene.active().mesh.uvs(), before);
        assert_eq!(draw(&mut editor, vec![]), drop);
        editor.uv_view.open = false;
        frame(&mut editor, &ctx);
        resume.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !editor.uv_view.layout_job.as_ref().unwrap().worker.is_finished() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        frame(&mut editor, &ctx);
        assert!(editor.uv_view.layout_job.is_none());
        assert_ne!(editor.scene.active().mesh.uvs(), before);
        editor.uv_view.open = true;
        let committed = draw(&mut editor, vec![]);
        for (before, after) in drop.iter().zip(committed) {
            assert!(before.distance(after) < 0.001, "committing the drop moved the view");
        }

        let after = editor.scene.active().mesh.uvs().to_vec();
        assert_ne!(before, after);
        assert!(after[0].iter().any(|p| p.x > 1.0), "the drop crosses the tile boundary");
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.uvs(), before);
        assert!(!editor.can_undo());
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.uvs(), after);
        let saved = oxy_doc::format::encode(&editor.scene.to_data());
        let reopened = oxy_doc::Scene::from_data(oxy_doc::format::decode(&saved).unwrap()).unwrap();
        assert_eq!(reopened.active().mesh.uvs(), after);
    }

    #[test]
    fn moving_a_selected_uv_point_commits_once_and_leaves_other_corners_unchanged() {
        let mut data = oxy_mesh::primitives::plane(1, 1.0).to_data();
        data.uv = data
            .triangles
            .iter()
            .map(|face| {
                face.map(|v| {
                    let p = data.positions[v as usize];
                    Vec2::new(p.x, p.z) * 0.8 + Vec2::splat(0.5)
                })
            })
            .collect();
        let mut editor = paint_editor(Mesh::from_data(data));
        let before = editor.scene.active().mesh.uvs().to_vec();
        let ctx = egui::Context::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.uv_view.layout.is_none() {
            frame(&mut editor, &ctx);
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let layout = editor.uv_view.layout.as_ref().unwrap();
        let fan = layout.fans[0];
        let fans = HashSet::from([fan]);
        let affected = layout.fans.clone();
        editor.uv_view.component = Component::Point;
        editor.uv_view.points.insert(fan);
        let opposite_edge = (before[0][1] + before[0][2]) * 0.5;
        let translation = (opposite_edge - before[0][0]) * 1.2;
        let request = editor.uv_view.transform_request(
            layout,
            &fans,
            IslandTransform { translation, ..Default::default() }.affine(),
        );
        editor.begin_layout_job(&ctx, request, true);
        while editor.uv_view.layout_job.is_some() {
            frame(&mut editor, &ctx);
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        assert!(!editor.uv_draft_active());
        assert!(editor.status.contains("flipped"), "{}", editor.status);
        let after = editor.scene.active().mesh.uvs().to_vec();
        assert_ne!(after, before);
        for (index, (&a, &b)) in before.iter().flatten().zip(after.iter().flatten()).enumerate() {
            assert!(b.abs_diff_eq(if affected[index] == fan { a + translation } else { a }, 1e-6));
        }
        editor.undo_scene();
        assert_eq!(editor.scene.active().mesh.uvs(), before);
        assert!(!editor.can_undo());
        editor.redo_scene();
        assert_eq!(editor.scene.active().mesh.uvs(), after);
    }
}
