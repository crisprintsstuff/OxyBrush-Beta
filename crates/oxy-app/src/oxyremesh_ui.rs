//! Surface guides and a staged result for the field-aligned remesher.
use crate::document::Document;
use crate::editor::{Drag, Editor, JobResult, PointerButton};
use crate::keymap::{NavAction, NavButton};
use crate::splat_ui::{BoundScan, RemeshRebind};
use egui::{Button, Color32, DragValue, Rect, Stroke, Ui, pos2};
use glam::Vec2;
use oxy_mesh::Mesh;
use oxy_mesh::raycast::RaycastIndex;
use oxy_topo::auto_retopo::locked_loop::{self, Failure, GuidePoint, open as guide_row};
use oxy_topo::auto_retopo::preview::{self, Quality};
use oxy_topo::auto_retopo::{guide_grid, refined_flow};
use oxy_topo::{AutoRetopoMethod, AutoRetopoOptions, AutoRetopoResult, OrientationConstraint};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

const JOB: &str = "OxyRemesh preview";
const MAX_GUIDES: usize = 16;
const MAX_POINTS: usize = 64;
const SAMPLE_SPACING: f32 = 14.0;
const HANDLE_RADIUS: f32 = 8.0;
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct Source {
    piece: u64,
    mesh: [u64; 5],
    revision: u64,
}

impl Source {
    fn mesh_key(mesh: &Mesh) -> [u64; 5] {
        [mesh.topology_version(), mesh.edit_version(), mesh.face_version(), mesh.uv_version(), mesh.uv_seam_version()]
    }

    fn capture(doc: &Document) -> Self {
        let piece = doc.scene.active();
        Self { piece: piece.id, mesh: Self::mesh_key(&piece.mesh), revision: doc.history.revision() }
    }

    fn matches(self, doc: &Document) -> bool {
        self.revision == doc.history.revision()
            && doc.scene.get(self.piece).is_some_and(|piece| self.mesh == Self::mesh_key(&piece.mesh))
    }

    fn active(self, doc: &Document) -> bool {
        self.matches(doc) && doc.scene.try_active().is_some_and(|piece| piece.id == self.piece && piece.visible)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Draw,
    Edit,
}

enum Gesture {
    Draw { path: Vec<GuidePoint>, last: Vec2, stopped: bool },
    Move { guide: usize, point: usize, next: GuidePoint },
}

pub(crate) struct Draft {
    id: u64,
    source: Source,
    covered_sdf_source: Option<u64>,
    generation: u64,
    options: AutoRetopoOptions,
    guides: Vec<Vec<GuidePoint>>,
    selected: Option<usize>,
    locked: BTreeSet<usize>,
    locked_open: BTreeSet<usize>,
    tool: Tool,
    gesture: Option<Gesture>,
    preview: Option<Preview>,
    show_result: bool,
    show_missed_edges: bool,
    show_junctions: bool,
    clusters_only: bool,
    fit_guide_grid: bool,
    refinement_passes: u8,
}

pub struct Preview {
    session: u64,
    generation: u64,
    output: AutoRetopoResult,
    quality: Quality,
    junction_rays: Option<RaycastIndex>,
    grid_missed: bool,
    locked_loops: Vec<(usize, Result<Vec<u32>, Failure>)>,
    locked_open_rows: Vec<(usize, Option<Vec<u32>>)>,
    scan: Option<RemeshRebind>,
}

impl Preview {
    fn junction_markers(&self, clusters_only: bool) -> &[preview::Junction] {
        let junctions = &self.quality.junctions;
        if clusters_only { &junctions.cluster_markers } else { &junctions.markers }
    }

    fn can_apply(&self) -> bool {
        self.locked_loops.iter().all(|(_, result)| result.is_ok())
            && self.locked_open_rows.iter().all(|(_, result)| result.is_some())
    }
}

impl Draft {
    fn can_fit_grid(&self) -> bool {
        self.guides.len() == 2
            && self.locked.is_empty()
            && self.locked_open.is_empty()
            && self.guides.iter().all(|guide| guide.len() >= 2 && !locked_loop::can_close(guide))
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.preview = None;
        self.show_result = false;
    }

    fn constraints(&self) -> Vec<OrientationConstraint> {
        self.guides
            .iter()
            .enumerate()
            .flat_map(|(index, path)| {
                let closing = self.locked.contains(&index).then(|| [*path.last().unwrap(), path[0]]);
                path.windows(2).map(|p| [p[0], p[1]]).chain(closing).filter_map(|[a, b]| {
                    let direction = b.position - a.position;
                    (direction.length_squared() > 1e-12)
                        .then_some(OrientationConstraint { position: a.position, direction })
                })
            })
            .collect()
    }

    fn toggle_lock(&mut self, index: usize) {
        if !self.locked.remove(&index) {
            if !locked_loop::can_close(&self.guides[index]) {
                return;
            }
            self.locked.insert(index);
        }
        self.invalidate();
    }

    fn toggle_open_lock(&mut self, index: usize) {
        if !self.locked_open.remove(&index) {
            if !guide_row::can_lock(&self.guides[index]) {
                return;
            }
            self.locked_open.insert(index);
        }
        self.invalidate();
    }

    fn delete_selected(&mut self) {
        if let Some(index) = self.selected {
            self.guides.remove(index);
            for locks in [&mut self.locked, &mut self.locked_open] {
                *locks = locks
                    .iter()
                    .filter(|&&locked| locked != index)
                    .map(|&locked| locked - usize::from(locked > index))
                    .collect();
            }
            self.selected = index.checked_sub(1).or_else(|| (!self.guides.is_empty()).then_some(0));
            self.invalidate();
        }
    }
}

fn other_tool_active(ed: &Editor) -> bool {
    ed.sdf_draft.is_some() || conflicting_tool_active(ed)
}

fn conflicting_tool_active(ed: &Editor) -> bool {
    ed.retopo.is_some()
        || ed.poly_edit.is_some()
        || ed.tube.is_some()
        || ed.spheres.is_some()
        || ed.primitive_edit.is_some()
        || ed.svg_draft.is_some()
        || ed.insert_preview.is_some()
        || ed.extract_preview.is_some()
        || ed.curve.is_some()
        || ed.decimate_draft.is_some()
        || ed.measure.is_some()
        || ed.part_placement.is_some()
        || ed.cloth_piece().is_some()
        || ed.current_patch_preview().is_some()
        || ed.oxymorph_preview_pair().is_some()
        || ed.viewing_shot().is_some()
}

pub(crate) fn open(ed: &mut Editor) {
    if !ed.need_piece() || ed.job_blocks_active() {
        return;
    }
    if other_tool_active(ed) {
        ed.status = "Finish the active viewport tool before drawing flow guides".into();
        return;
    }
    ed.pointer_up();
    let piece = ed.scene.active();
    if !piece.visible || piece.link.is_some() || piece.mesh.triangle_count() == 0 {
        ed.status = "Select a visible, editable mesh to draw flow guides".into();
        return;
    }
    let doc = &ed.documents[ed.active_document];
    if doc.oxyremesh_draft.as_ref().is_some_and(|draft| draft.source.active(doc)) {
        return;
    }
    if doc.oxyremesh_draft.is_some() {
        ed.status = "Use the current mesh in the flow guides panel to start a new draft".into();
        return;
    }
    let doc_idx = ed.active_document;
    start_draft(ed, doc_idx, false, None);
}

pub(crate) fn can_open_after_sdf_bake(ed: &Editor) -> bool {
    ed.oxyremesh_draft.is_none() && !conflicting_tool_active(ed)
}

pub(crate) fn open_after_sdf_bake(ed: &mut Editor, doc_idx: usize, covered_sdf_source: Option<u64>) {
    start_draft(ed, doc_idx, true, covered_sdf_source);
}

fn start_draft(ed: &mut Editor, doc_idx: usize, prefer_source_mesh: bool, covered_sdf_source: Option<u64>) {
    let options = AutoRetopoOptions { prefer_source_mesh, ..ed.oxyremesh_options_for(doc_idx, false) };
    let doc = &mut ed.documents[doc_idx];
    doc.oxyremesh_draft = Some(Draft {
        id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
        source: Source::capture(doc),
        covered_sdf_source,
        generation: 0,
        options,
        guides: Vec::new(),
        selected: None,
        locked: BTreeSet::new(),
        locked_open: BTreeSet::new(),
        tool: Tool::Draw,
        gesture: None,
        preview: None,
        show_result: false,
        show_missed_edges: false,
        show_junctions: false,
        clusters_only: false,
        fit_guide_grid: false,
        refinement_passes: 0,
    });
}

pub(crate) fn viewport_active(ed: &Editor) -> bool {
    let doc = &ed.documents[ed.active_document];
    doc.oxyremesh_draft.as_ref().is_some_and(|draft| draft.source.active(doc)) && !other_tool_active(ed)
}

/// Hide a coincident saved volume only while reviewing its baked copy.
pub(crate) fn covered_sdf_source(ed: &Editor) -> Option<u64> {
    ed.oxyremesh_draft.as_ref()?.covered_sdf_source.filter(|_| viewport_active(ed))
}

pub(crate) fn preview_piece(doc: &Document) -> Option<u64> {
    let draft = doc.oxyremesh_draft.as_ref()?;
    (draft.show_result && draft.preview.is_some() && draft.source.active(doc)).then_some(draft.source.piece)
}

pub(crate) fn preview_mesh(doc: &mut Document) -> Option<&mut Mesh> {
    preview_piece(doc)?;
    Some(&mut doc.oxyremesh_draft.as_mut()?.preview.as_mut()?.output.mesh)
}

pub(crate) fn calculate(ed: &mut Editor) {
    if !viewport_active(ed) || ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    ed.pointer_up();
    let draft = ed.oxyremesh_draft.as_ref().unwrap();
    let mut options = draft.options.clone();
    options.orientation_constraints = draft.constraints();
    let guides = draft
        .guides
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let closing = path.first().filter(|_| draft.locked.contains(&index));
            path.iter().chain(closing).map(|point| point.position).collect()
        })
        .collect::<Vec<_>>();
    let locked: Vec<_> = draft.locked.iter().map(|&index| (index, draft.guides[index].clone())).collect();
    let open: Vec<_> = draft.locked_open.iter().map(|&index| (index, draft.guides[index].clone())).collect();
    let grid =
        (draft.fit_guide_grid && draft.can_fit_grid()).then(|| [draft.guides[0].clone(), draft.guides[1].clone()]);
    let refit = !locked.is_empty() || grid.is_some();
    let refinement_passes = if refit { 0 } else { draft.refinement_passes };
    let refit = refit || !open.is_empty();
    let (session, generation) = (draft.id, draft.generation);
    let piece = ed.scene.active();
    // A dense contour costs more to parameterize. Keep the usual
    // resample-first path when reducing it to a much smaller cage.
    options.prefer_source_mesh &= piece.mesh.triangle_count() <= options.target_faces as usize * 8;
    let mesh = piece.mesh.clone();
    let scan = BoundScan::capture(&ed.scene, Some(piece.id));
    ed.start_draft_job(JOB.into(), move || {
        let mut remesh_options = options.clone();
        remesh_options.transfer_attributes &= !refit;
        let (mut output, mut refined_row) = if refinement_passes == 0 {
            oxy_topo::auto_retopo_with_report(&mesh, remesh_options).map(|result| (result, None))
        } else if let [(_, path)] = open.as_slice() {
            refined_flow::remesh_with_open_row(&mesh, remesh_options, refinement_passes, path)
        } else {
            refined_flow::remesh(&mesh, remesh_options, refinement_passes).map(|result| (result, None))
        }
        .map_err(|err| err.to_string())?;
        let paths: Vec<_> = locked.iter().map(|(_, path)| path.as_slice()).collect();
        let (cycles, rebuilt) = locked_loop::fit_preview_loops(&mesh, &mut output.mesh, &paths, &options);
        let mut held: Vec<_> = cycles.iter().filter_map(|result| result.as_ref().ok()).flatten().copied().collect();
        let locked_loops = locked.iter().map(|&(index, _)| index).zip(cycles).collect();
        let locked_open_rows = open
            .into_iter()
            .map(|(index, path)| {
                let row =
                    refined_row.take().or_else(|| guide_row::fit(&mesh, &mut output.mesh, &path, &held, &options));
                if let Some(row) = &row {
                    held.extend(row);
                }
                (index, row)
            })
            .collect();
        if rebuilt {
            output.method = AutoRetopoMethod::LockedLoop;
            output.shared_grid_islands = 0;
        }
        let mut grid_missed = false;
        if let Some([a, b]) = grid {
            if let Some(result) = guide_grid::fit(&mesh, &output.mesh, [&a, &b], &options) {
                output.mesh = result;
                output.method = AutoRetopoMethod::GuideGrid;
                output.shared_grid_islands = 0;
            } else {
                grid_missed = true;
            }
        }
        if refit && options.transfer_attributes {
            oxy_topo::transfer_attributes(&[&mesh], &mut output.mesh);
        }
        let guides = if options.snap_to_surface {
            refined_flow::surface_guides(&mesh, &guides, options.target_faces)
        } else {
            guides
        };
        let quality = preview::measure_for_preview(&mesh, &output.mesh, &guides, &options);
        let junction_rays = (!quality.junctions.markers.is_empty()).then(|| RaycastIndex::new(&output.mesh));
        let scan = scan.map(|source| crate::splat_ui::remesh_rebind(source, &mesh, &output.mesh));
        Ok(JobResult::OxyRemeshPreview(Box::new(Preview {
            session,
            generation,
            output,
            quality,
            junction_rays,
            grid_missed,
            locked_loops,
            locked_open_rows,
            scan,
        })))
    });
}

pub(crate) fn finish(doc: &mut Document, preview: Preview) -> String {
    let Some(draft) = &doc.oxyremesh_draft else { return "OxyRemesh preview discarded".into() };
    if draft.id != preview.session
        || draft.generation != preview.generation
        || draft.gesture.is_some()
        || !draft.source.matches(doc)
    {
        return "OxyRemesh preview expired. Preview the current guides again.".into();
    }
    let draft = doc.oxyremesh_draft.as_mut().unwrap();
    let status = if let Some((index, Err(reason))) = preview.locked_loops.iter().find(|(_, result)| result.is_err()) {
        let guide = index + 1;
        match reason {
            Failure::OpenGuide => format!("Bring both ends of locked guide {guide} together"),
            Failure::Overlap => format!("Locked guide {guide} overlaps another locked guide"),
            Failure::NoFit => format!("OxyRemesh couldn't fit locked guide {guide}"),
        }
    } else if let Some((index, _)) = preview.locked_open_rows.iter().find(|(_, result)| result.is_none()) {
        format!("OxyRemesh couldn't fit an open edge row for guide {}", index + 1)
    } else if !preview.locked_open_rows.is_empty() {
        "OxyRemesh fitted the locked open edge rows".into()
    } else if preview.locked_loops.len() == 1 {
        "OxyRemesh fitted the locked edge loop".into()
    } else if preview.locked_loops.len() > 1 {
        format!("OxyRemesh fitted {} locked edge loops", preview.locked_loops.len())
    } else {
        match preview.output.method {
            AutoRetopoMethod::Field | AutoRetopoMethod::LockedLoop => "OxyRemesh preview ready",
            AutoRetopoMethod::SharedChartGrid => "OxyRemesh fitted a shared chart grid",
            AutoRetopoMethod::GuideGrid => "OxyRemesh fit a grid between the guides",
            AutoRetopoMethod::OpenRim { .. } => "OxyRemesh preserved the open boundaries",
            AutoRetopoMethod::BoxCharts => "OxyRemesh built a quad grid along the box edges",
            AutoRetopoMethod::RadialCharts { .. } => "OxyRemesh fit quads to the guide charts",
            AutoRetopoMethod::GuidePairs { .. } => "OxyRemesh paired faces along the flow guides",
            AutoRetopoMethod::Voxel { .. } => "OxyRemesh preview used the voxel fallback",
            AutoRetopoMethod::SourceCage { .. } => "OxyRemesh paired faces from the source mesh",
            AutoRetopoMethod::SourceRefinement => "OxyRemesh refined the source surface",
            AutoRetopoMethod::ClosedIslands { .. } => "OxyRemesh rebuilt the closed islands",
            AutoRetopoMethod::RefinedFlow => "OxyRemesh refined the coarse quad flow",
        }
        .into()
    };
    draft.show_result = true;
    draft.preview = Some(preview);
    status
}

pub(crate) fn apply(ed: &mut Editor) {
    if !viewport_active(ed) || ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let doc = &mut ed.documents[ed.active_document];
    let draft = doc.oxyremesh_draft.as_ref().unwrap();
    if draft.gesture.is_some() || draft.preview.as_ref().is_none_or(|preview| !preview.can_apply()) {
        return;
    }
    let Preview { output, scan, .. } = doc.oxyremesh_draft.take().unwrap().preview.unwrap();
    let quads = output.mesh.quad_count();
    let piece = doc.scene.active_mut();
    let previous = piece.replace_mesh(output.mesh);
    let previous_multires = piece.multires.take();
    let mut steps = vec![oxy_history::Step::Topology { piece: piece.id, previous, previous_multires }];
    let binding_status = crate::splat_ui::install_remesh_binding(doc, scan, &mut steps);
    doc.history.record_compound("OxyRemesh", steps);
    ed.status = format!("OxyRemesh applied ({quads} quads){binding_status}");
}

fn sample(ed: &Editor, pixel: Vec2) -> Option<GuidePoint> {
    let p = ed.canvas_local(pixel);
    let size = ed.canvas_size();
    if p.min_element() < 0.0 || p.x >= size.x || p.y >= size.y {
        return None;
    }
    let hit = ed.surface_hit_at(pixel)?;
    Some(GuidePoint { position: hit.point, normal: hit.normal })
}

fn facing(camera: &oxy_render::Camera, point: GuidePoint) -> bool {
    let to_eye = if camera.orthographic { -camera.forward() } else { camera.eye() - point.position };
    point.normal.dot(to_eye) > 0.0
}

fn pick_handle(ed: &Editor, draft: &Draft, pixel: Vec2, hit: GuidePoint) -> Option<Gesture> {
    let size = ed.canvas_size();
    let p = ed.canvas_local(pixel);
    let radius = HANDLE_RADIUS * ed.pixels_per_point;
    let depth_reach = ed.camera.world_per_pixel(hit.position, size.y) * radius * 3.0;
    draft
        .guides
        .iter()
        .enumerate()
        .flat_map(|(guide, path)| path.iter().enumerate().map(move |(i, &point)| (guide, i, point)))
        .filter_map(|(guide, i, point)| {
            if !facing(&ed.camera, point) || point.position.distance(hit.position) > depth_reach {
                return None;
            }
            let distance = ed.camera.project(point.position, size)?.distance_squared(p);
            (distance <= radius * radius).then_some((distance, Gesture::Move { guide, point: i, next: point }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, gesture)| gesture)
}

pub(crate) fn pointer_down(ed: &mut Editor, pixel: Vec2, button: PointerButton) -> bool {
    if !viewport_active(ed) {
        return false;
    }
    let nav_button = match button {
        PointerButton::Primary => NavButton::Left,
        PointerButton::Secondary => NavButton::Right,
        PointerButton::Middle => NavButton::Middle,
    };
    let nav = ed.keymap.nav_action(nav_button, ed.active_modifiers());
    let draft = ed.oxyremesh_draft.as_ref().unwrap();
    if button == PointerButton::Primary
        && nav.is_none()
        && !draft.show_result
        && let Some(hit) = sample(ed, pixel)
    {
        let gesture = match draft.tool {
            Tool::Draw if draft.guides.len() < MAX_GUIDES => {
                Some(Gesture::Draw { path: vec![hit], last: pixel, stopped: false })
            }
            Tool::Draw => {
                ed.status = format!("Delete a guide before drawing another ({MAX_GUIDES} maximum)");
                return true;
            }
            Tool::Edit => pick_handle(ed, draft, pixel, hit),
        };
        if let Some(gesture) = gesture {
            let draft = ed.oxyremesh_draft.as_mut().unwrap();
            if let Gesture::Move { guide, .. } = gesture {
                draft.selected = Some(guide);
            }
            draft.gesture = Some(gesture);
            ed.drag = Drag::OxyRemeshGuide;
            return true;
        }
    }
    ed.drag = ed.drag_for_nav(nav.or((button == PointerButton::Primary).then_some(NavAction::Orbit)), button);
    true
}

pub(crate) fn pointer_moved(ed: &mut Editor, pixel: Vec2) {
    if !viewport_active(ed) {
        end_guide(ed, true);
        return;
    }
    let Some(mut gesture) = ed.oxyremesh_draft.as_mut().unwrap().gesture.take() else { return };
    match &mut gesture {
        Gesture::Move { next, .. } => {
            if let Some(hit) = sample(ed, pixel) {
                *next = hit;
            }
        }
        Gesture::Draw { path, last, stopped } if !*stopped => {
            let spacing = SAMPLE_SPACING * ed.pixels_per_point;
            let delta = pixel - *last;
            let count = ((delta.length() / spacing) as usize).min(12).min(MAX_POINTS - path.len());
            for _ in 0..count {
                let next = *last + delta.normalize_or_zero() * spacing;
                let Some(hit) = sample(ed, next) else {
                    *stopped = true;
                    break;
                };
                let previous = path.last().unwrap().position;
                let reach = ed.camera.world_per_pixel(previous, ed.canvas_size().y) * spacing * 5.0;
                if previous.distance(hit.position) > reach {
                    *stopped = true;
                    break;
                }
                path.push(hit);
                *last = next;
            }
        }
        Gesture::Draw { .. } => {}
    }
    ed.oxyremesh_draft.as_mut().unwrap().gesture = Some(gesture);
}

pub(crate) fn end_guide(ed: &mut Editor, cancelled: bool) -> bool {
    if !matches!(ed.drag, Drag::OxyRemeshGuide) {
        return false;
    }
    let current = viewport_active(ed);
    ed.drag = Drag::None;
    if let Some(draft) = &mut ed.oxyremesh_draft
        && let Some(gesture) = draft.gesture.take()
        && current
        && !cancelled
    {
        match gesture {
            Gesture::Draw { path, .. } if path.len() >= 2 => {
                draft.selected = Some(draft.guides.len());
                draft.guides.push(path);
                draft.invalidate();
            }
            Gesture::Move { guide, point, next } if draft.guides[guide][point] != next => {
                draft.guides[guide][point] = next;
                draft.invalidate();
            }
            _ => {}
        }
    }
    true
}

fn discard(ed: &mut Editor) {
    end_guide(ed, true);
    ed.oxyremesh_draft = None;
}

pub(crate) fn cancel(ed: &mut Editor) -> bool {
    if end_guide(ed, true) {
        return true;
    }
    if matches!(ed.drag, Drag::None) && ed.oxyremesh_draft.is_some() && !other_tool_active(ed) {
        discard(ed);
        return true;
    }
    false
}

pub(crate) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect) {
    if !viewport_active(ed) {
        return;
    }
    let draft = ed.oxyremesh_draft.as_ref().unwrap();
    let pending = match &draft.gesture {
        Some(Gesture::Draw { path, .. }) => Some(path.as_slice()),
        _ => None,
    };
    let ppp = ed.pixels_per_point;
    let rect = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    let cameras = ed.pane_cameras();
    let panes = crate::split_view::pane_rects(ed.split, rect, ed.split_ratio);
    let count = if ed.split.is_split() { 2 } else { 1 };
    let accent = ui.visuals().selection.stroke.color;
    for (camera, [x, y, w, h]) in cameras.into_iter().zip(panes).take(count) {
        let pane = Rect::from_min_size(pos2(x / ppp, y / ppp), egui::vec2(w / ppp, h / ppp));
        let painter = ui.painter_at(canvas.intersect(pane));
        let project = |point: GuidePoint| {
            facing(camera, point)
                .then(|| camera.project(point.position, Vec2::new(w, h)))
                .flatten()
                .map(|p| pos2((x + p.x) / ppp, (y + p.y) / ppp))
        };
        if draft.show_result {
            if let Some(preview) = &draft.preview {
                let mesh = &preview.output.mesh;
                let closed =
                    preview.locked_loops.iter().filter_map(|(index, row)| Some((index, row.as_ref().ok()?, true)));
                let open =
                    preview.locked_open_rows.iter().filter_map(|(index, row)| Some((index, row.as_ref()?, false)));
                for (index, row, closed) in closed.chain(open) {
                    let width = if draft.selected == Some(*index) { 2.5 } else { 1.7 };
                    for (&a, &b) in row.iter().zip(row.iter().cycle().skip(1)).take(row.len() - usize::from(!closed)) {
                        let [a, b] = [a, b].map(|v| {
                            project(GuidePoint {
                                position: mesh.positions[v as usize],
                                normal: mesh.normals[v as usize],
                            })
                        });
                        if let (Some(a), Some(b)) = (a, b) {
                            painter.line_segment([a, b], Stroke::new(width + 2.0, Color32::BLACK));
                            painter.line_segment([a, b], Stroke::new(width, accent));
                        }
                    }
                }
                if draft.show_junctions
                    && let Some(rays) = &preview.junction_rays
                {
                    let eye = camera.eye();
                    let forward = camera.forward();
                    let outline = Stroke::new(1.0, Color32::BLACK);
                    let warning = ui.visuals().warn_fg_color;
                    for marker in preview.junction_markers(draft.clusters_only) {
                        let vertex = marker.vertex as usize;
                        let position = mesh.positions[vertex];
                        let point = GuidePoint { position, normal: mesh.normals[vertex] };
                        let Some(pixel) = project(point).filter(|p| painter.clip_rect().contains(*p)) else {
                            continue;
                        };
                        let offset = position - eye;
                        let ray = if camera.orthographic { forward * offset.dot(forward) } else { offset };
                        let distance = ray.length();
                        let reach = distance - camera.world_per_pixel(position, h) * 1.25;
                        if distance <= 0.0 || rays.blocks_view(mesh, position - ray, ray / distance, reach) {
                            continue;
                        }
                        if marker.three_way {
                            painter.circle(pixel, 3.0, warning, outline);
                        } else {
                            let offsets = [(0.0, -4.0), (4.0, 0.0), (0.0, 4.0), (-4.0, 0.0)];
                            let points = offsets.map(|(x, y)| pixel + egui::vec2(x, y));
                            painter.add(egui::Shape::convex_polygon(points.to_vec(), accent, outline));
                        }
                    }
                }
            }
            continue;
        }
        if draft.show_missed_edges
            && let Some(preview) = &draft.preview
        {
            let warning = ui.visuals().warn_fg_color;
            for edge in &preview.quality.missed_sharp_edges {
                let midpoint = edge.points[0].lerp(edge.points[1], 0.5);
                if !facing(camera, GuidePoint { position: midpoint, normal: edge.normal }) {
                    continue;
                }
                let [Some(a), Some(b)] = edge
                    .points
                    .map(|p| camera.project(p, Vec2::new(w, h)).map(|p| pos2((x + p.x) / ppp, (y + p.y) / ppp)))
                else {
                    continue;
                };
                painter.line_segment([a, b], Stroke::new(3.5, Color32::BLACK));
                painter.line_segment([a, b], Stroke::new(1.8, warning));
            }
        }
        for (index, path) in draft.guides.iter().map(Vec::as_slice).chain(pending).enumerate() {
            let selected = draft.selected == Some(index) || index == draft.guides.len();
            let locked = draft.locked.contains(&index);
            let color = if selected || locked || draft.locked_open.contains(&index) {
                accent
            } else {
                ui.visuals().text_color()
            };
            let closing = path.first().filter(|_| locked);
            let mut last = None;
            for (i, &point) in path.iter().chain(closing).enumerate() {
                let point = match draft.gesture {
                    Some(Gesture::Move { guide, point: j, next }) if guide == index && i % path.len() == j => next,
                    _ => point,
                };
                let pixel = project(point);
                if let Some(p) = pixel {
                    if let Some(previous) = last {
                        painter
                            .line_segment([previous, p], Stroke::new(if selected { 4.5 } else { 3.5 }, Color32::BLACK));
                        painter.line_segment([previous, p], Stroke::new(if selected { 2.5 } else { 1.5 }, color));
                    }
                    if draft.tool == Tool::Edit && i < path.len() {
                        painter.circle(p, if selected { 4.0 } else { 3.0 }, color, Stroke::new(1.0, Color32::BLACK));
                    }
                }
                last = pixel;
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn test_junction_filter(ed: &mut Editor, clusters_only: bool) -> usize {
    let draft = ed.oxyremesh_draft.as_mut().unwrap();
    draft.show_junctions = true;
    draft.clusters_only = clusters_only;
    draft.preview.as_ref().unwrap().junction_markers(draft.clusters_only).len()
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let Some(draft) = ed.oxyremesh_draft.as_ref() else { return };
    let current = viewport_active(ed);
    let calculating = ed.job.as_ref().is_some_and(|job| job.label == JOB);
    let busy = ed.documents.iter().any(|doc| doc.job.is_some());
    let active_piece = ed.scene.try_active();
    let can_reset = active_piece.is_some_and(|piece| {
        piece.visible && !piece.is_armature() && piece.link.is_none() && piece.mesh.triangle_count() > 0
    }) && !other_tool_active(ed);
    let selected_piece = ed.scene.get(draft.source.piece).map(|piece| piece.name.clone());
    let removes_levels = active_piece.is_some_and(|piece| piece.multires.is_some());
    let had_uvs = active_piece.is_some_and(|piece| piece.mesh.has_uvs());
    let had_seams = active_piece.is_some_and(|piece| !piece.mesh.uv_seams().is_empty());
    let mut open_window = true;
    let (mut reset, mut preview, mut accepted, mut cancelled) = (false, false, false, false);
    let window = egui::Window::new("OxyRemesh flow guides")
        .default_pos(ctx.content_rect().min + egui::vec2(16.0, 116.0))
        .open(&mut open_window)
        .default_width(285.0);
    window.show(ctx, |ui| {
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        if let Some(name) = selected_piece {
            ui.strong(name);
        }
        if current {
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(!draft.show_result && draft.tool == Tool::Draw, "Draw guides").clicked() {
                    draft.show_result = false;
                    draft.tool = Tool::Draw;
                }
                if ui.selectable_label(!draft.show_result && draft.tool == Tool::Edit, "Edit points").clicked() {
                    draft.show_result = false;
                    draft.tool = Tool::Edit;
                }
            });
            if draft.preview.is_some() {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut draft.show_result, false, "Original");
                    ui.selectable_value(&mut draft.show_result, true, "Quad flow");
                });
            }
            let hint = if draft.show_result {
                "Orbit to inspect the quad edges."
            } else if draft.tool == Tool::Draw {
                "Drag on the mesh to draw a guide."
            } else {
                "Drag a guide point to move it along the mesh."
            };
            ui.small(hint);
            ui.add_enabled_ui(draft.gesture.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let coverage = draft.preview.as_ref().map(|result| &result.quality.guides);
                    let label = |index: usize| {
                        let number = index + 1;
                        if draft.locked.contains(&index) || draft.locked_open.contains(&index) {
                            return format!("Guide {number} · locked");
                        }
                        coverage
                            .and_then(|scores| scores.get(index).copied().flatten())
                            .map_or_else(
                                || format!("Guide {}", index + 1),
                                |percent| format!("Guide {} · {percent}% aligned", index + 1),
                            )
                    };
                    egui::ComboBox::from_id_salt("flow guide selection")
                        .selected_text(draft.selected.map_or_else(|| "No guides".into(), label))
                        .show_ui(ui, |ui| {
                            for index in 0..draft.guides.len() {
                                if ui
                                    .selectable_value(&mut draft.selected, Some(index), label(index))
                                    .on_hover_text("Share of the guide near an output edge running in its direction.")
                                    .clicked()
                                {
                                    draft.tool = Tool::Edit;
                                    draft.show_result = false;
                                }
                            }
                        });
                    if ui.add_enabled(draft.selected.is_some(), Button::new("Delete guide")).clicked() {
                        draft.delete_selected();
                    }
                });
                if let Some(index) = draft.selected {
                    let closed = draft.locked.contains(&index);
                    let open = draft.locked_open.contains(&index);
                    let path = &draft.guides[index];
                    let closed_mode = closed || (!open && locked_loop::can_close(path));
                    let label = match (closed_mode, closed || open) {
                        (true, true) => "Unlock edge loop",
                        (true, false) => "Lock as edge loop",
                        (false, true) => "Unlock edge row",
                        (false, false) => "Lock as edge row",
                    };
                    if ui.add_enabled(closed_mode || open || guide_row::can_lock(path), Button::new(label))
                        .on_hover_text(if closed_mode {
                            "Require a closed loop of mesh edges along this guide."
                        } else {
                            "Require one connected row of mesh edges between the guide endpoints."
                        })
                        .clicked()
                    {
                        if closed_mode {
                            draft.toggle_lock(index);
                        } else {
                            draft.toggle_open_lock(index);
                        }
                    }
                    if let Some(percent) = draft.preview.as_ref()
                        .and_then(|p| p.quality.connected_guides.get(index).copied().flatten())
                    {
                        ui.small(format!("Longest connected row · {percent}%"))
                            .on_hover_text("Guide length followed in order by one connected row of polygon edges.");
                    }
                }
                let mut changed = ui
                    .horizontal(|ui| {
                        ui.label("Target faces");
                        ui.add(DragValue::new(&mut draft.options.target_faces).range(64..=100_000).speed(20.0))
                            .changed()
                    })
                    .inner;
                changed |= ui
                    .add(egui::Slider::new(&mut draft.options.adaptivity, 0.0..=1.0).text("Adaptivity"))
                    .on_hover_text("Give tight bends and thin parts more of the face budget.")
                    .changed();
                changed |= ui
                    .checkbox(&mut draft.options.mask_density, "Use mask for density")
                    .on_hover_text("Paint a sculpt mask before opening Flow guides to request smaller quads.")
                    .changed();
                if draft.can_fit_grid() {
                    changed |= ui
                        .checkbox(&mut draft.fit_guide_grid, "Fit grid between guides")
                        .on_hover_text("Use two open guides on the same surface as the outer rows of a quad grid.")
                        .changed();
                }
                changed |= ui.checkbox(&mut draft.options.shared_chart_grid, "Try shared chart grid")
                    .on_hover_text("Fit cut charts on one integer grid. Uses regular OxyRemesh when the fit fails its surface checks.")
                    .changed();
                let can_refine = draft.locked.is_empty() && !(draft.fit_guide_grid && draft.can_fit_grid());
                ui.add_enabled_ui(can_refine, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Refine coarse flow").on_hover_text(
                            "Build a coarser cage and fit added quads to the original surface. For closed pieces.",
                        );
                        let labels = ["Off", "One pass", "Two passes"];
                        egui::ComboBox::from_id_salt("quad flow refinement")
                            .selected_text(labels[draft.refinement_passes as usize])
                            .show_ui(ui, |ui| {
                                for (passes, label) in labels.into_iter().enumerate() {
                                    changed |= ui.selectable_value(&mut draft.refinement_passes, passes as u8, label).changed();
                                }
                            })
                            .response
                            .on_disabled_hover_text("Unlock loops and turn off the fitted guide grid to refine coarse flow.");
                    });
                });
                if changed {
                    draft.invalidate();
                }
            });
            if calculating {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Calculating preview…");
                });
            }
            if let Some(preview) = &draft.preview {
                let (quads, triangles) = preview.output.mesh.quad_and_triangle_counts();
                if triangles == 0 {
                    ui.label(format!("{quads} quads · {} requested", draft.options.target_faces));
                } else {
                    ui.label(format!("{quads} quads, {triangles} triangles · {} faces requested", draft.options.target_faces));
                }
                match &preview.output.method {
                    AutoRetopoMethod::Field => {
                        ui.small("Field-aligned reconstruction");
                    }
                    AutoRetopoMethod::SharedChartGrid => {
                        ui.small("Shared chart grid");
                    }
                    AutoRetopoMethod::BoxCharts => {
                        ui.small("Planar box charts");
                    }
                    AutoRetopoMethod::LockedLoop => {
                        let fitted = preview.locked_loops.iter().filter(|(_, result)| result.is_ok()).count();
                        let label = if fitted == 1 {
                            "Rebuilt around the locked loop"
                        } else {
                            "Rebuilt around the locked loops"
                        };
                        ui.small(label);
                    }
                    AutoRetopoMethod::GuideGrid => {
                        ui.small("Grid fitted between guides");
                    }
                    AutoRetopoMethod::OpenRim { field_error } => {
                        ui.small("Preserved the open boundaries").on_hover_text(field_error.to_string());
                    }
                    AutoRetopoMethod::RadialCharts { field_error } => {
                        let label = if draft.options.adaptivity > 0.0 || draft.options.mask_density {
                            "Radial guide charts · even spacing"
                        } else {
                            "Radial guide charts"
                        };
                        ui.small(label).on_hover_text(field_error.to_string());
                    }
                    AutoRetopoMethod::GuidePairs { field_error } => {
                        ui.small("Paired faces along guides").on_hover_text(field_error.to_string());
                    }
                    AutoRetopoMethod::Voxel { field_error } => {
                        let label = if draft.guides.is_empty() { "Voxel fallback" } else { "Voxel fallback. Flow guides were skipped." };
                        ui.small(label).on_hover_text(field_error.to_string());
                    }
                    AutoRetopoMethod::SourceCage { field_error } => {
                        ui.small("Paired faces from the source mesh").on_hover_text(field_error.to_string());
                    }
                    AutoRetopoMethod::SourceRefinement => {
                        ui.small("Refined the source surface")
                            .on_hover_text("Subdivided existing polygons to reach the face target while preserving the original surface, islands, and edge directions.");
                    }
                    AutoRetopoMethod::ClosedIslands { count, adaptivity_retries } => {
                        ui.small(format!("Rebuilt {count} closed islands"));
                        if *adaptivity_retries > 0 {
                            let islands = if *adaptivity_retries == 1 { "island" } else { "islands" };
                            ui.small(format!("Used Adaptivity 0 on {adaptivity_retries} {islands}"));
                        }
                    }
                    AutoRetopoMethod::RefinedFlow => {
                        ui.small("Refined coarse quad flow").on_hover_text(
                            "Subdivided the coarse cage and shortened projection moves that would flip or collapse triangles.",
                        );
                    }
                }
                if draft.options.shared_chart_grid && preview.output.method != AutoRetopoMethod::SharedChartGrid {
                    match preview.output.shared_grid_islands {
                        0 => { ui.small("Shared chart grid was not used in this result."); }
                        1 => { ui.small("Shared chart grid used on 1 island."); }
                        count => { ui.small(format!("Shared chart grid used on {count} islands.")); }
                    }
                }
                if preview.grid_missed {
                    ui.colored_label(ui.visuals().warn_fg_color, "Couldn’t fit a grid between these guides.");
                }
                for (index, result) in &preview.locked_loops {
                    let number = index + 1;
                    match result {
                        Ok(cycle) => {
                            ui.small(format!("Guide {number} · fitted loop · {} edges", cycle.len()));
                        }
                        Err(reason) => {
                            let text = match reason {
                                Failure::OpenGuide => format!("Guide {number} is open. Bring its ends together."),
                                Failure::Overlap => format!("Guide {number} overlaps another locked guide."),
                                Failure::NoFit => format!("Guide {number} missed. Edit it, raise the face target, or unlock it."),
                            };
                            ui.colored_label(ui.visuals().warn_fg_color, text);
                        }
                    }
                }
                for (index, row) in &preview.locked_open_rows {
                    let number = index + 1;
                    if let Some(row) = row {
                        ui.small(format!("Guide {number} · fitted open row · {} edges", row.len() - 1));
                    } else {
                        ui.colored_label(ui.visuals().warn_fg_color,
                            format!("Guide {number} missed. Adjust the path or unlock the edge row."));
                    }
                }
                let junctions = &preview.quality.junctions;
                if draft.show_result {
                    let percent = junctions.irregular_percent(preview.output.mesh.vertex_count());
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut draft.show_junctions, "Show junctions");
                        ui.small(format!("{percent:.2}% irregular"))
                            .on_hover_text("Share of preview vertices at interior junctions with three or at least five polygon edges.");
                    });
                    if draft.show_junctions {
                        ui.small(format!("● {} three-way · ◆ {} five or more", junctions.three_way, junctions.five_plus))
                            .on_hover_text("Dense previews show a sample of the markers.");
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut draft.clusters_only, "Clusters only")
                                .on_hover_text("Include adjacent junctions and those one regular midpoint apart along a row.");
                            let total = junctions.clusters;
                            let members = junctions.clustered;
                            let largest = junctions.largest_cluster;
                            ui.small(format!("{total} clusters · {members} vertices · largest {largest}"))
                                .on_hover_text("Counts include the full result, even when only a sample of markers is drawn.");
                        });
                    }
                }
                if let Some(percent) = preview.quality.sharp_edges {
                    ui.small(format!("Sharp edge coverage · {percent}%")).on_hover_text(
                        "Estimated length of source creases with a nearby sharp output edge running in the same direction.",
                    );
                    if !preview.quality.missed_sharp_edges.is_empty()
                        && ui.checkbox(&mut draft.show_missed_edges, "Show missed sharp edges").changed()
                        && draft.show_missed_edges
                    {
                        draft.show_result = false;
                    }
                }
            }
            let removes_uvs = draft.preview.as_ref().is_some_and(|preview| {
                let result = &preview.output.mesh;
                (had_uvs && !result.has_uvs()) || (had_seams && result.uv_seams().is_empty())
            });
            if removes_levels || removes_uvs {
                let removed = match (removes_levels, removes_uvs) {
                    (true, true) => "subdivision levels and UVs",
                    (true, false) => "subdivision levels",
                    (false, true) => "UVs",
                    _ => unreachable!(),
                };
                ui.small(format!("Apply removes {removed}. Undo restores them."));
            }
        } else {
            ui.label("Reselect the source piece, or start a new draft from the current mesh.");
            reset = ui.add_enabled(can_reset && !busy, Button::new("Use current mesh")).clicked();
        }
        ui.horizontal(|ui| {
            let ready = current && draft.gesture.is_none() && !busy;
            preview = ui.add_enabled(ready && draft.preview.is_none(), Button::new("Preview")).clicked();
            accepted = ui
                .add_enabled(ready && draft.preview.as_ref().is_some_and(Preview::can_apply), Button::new("Apply"))
                .clicked();
            cancelled = ui.button("Cancel").clicked();
        });
    });
    if cancelled || !open_window {
        discard(ed);
    } else if reset {
        let doc_idx = ed.active_document;
        start_draft(ed, doc_idx, false, None);
    } else if preview {
        calculate(ed);
    } else if accepted {
        apply(ed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn editor() -> Editor {
        let mut ed = Editor::for_tests();
        ed.camera.snap(0.0, 0.0);
        ed.canvas_full = ed.canvas;
        open(&mut ed);
        ed
    }

    fn draw(ed: &mut Editor, y: f32) {
        ed.pointer = Some(Vec2::new(345.0, y));
        ed.pointer_down(PointerButton::Primary);
        ed.pointer_moved(Vec2::new(455.0, y));
        ed.pointer_released();
    }

    #[test]
    fn guide_grid_is_available_for_two_open_guides() {
        let mut ed = editor();
        draw(&mut ed, 270.0);
        assert!(!ed.oxyremesh_draft.as_ref().unwrap().can_fit_grid());
        draw(&mut ed, 330.0);
        assert!(ed.oxyremesh_draft.as_ref().unwrap().can_fit_grid());
        draw(&mut ed, 300.0);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        assert!(!draft.can_fit_grid());
        draft.delete_selected();
        assert!(draft.can_fit_grid());
    }

    #[test]
    fn move_and_delete_independent_guides_without_sculpting() {
        let mut ed = editor();
        let original = ed.scene.active().mesh.to_data();
        draw(&mut ed, 270.0);
        draw(&mut ed, 330.0);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        let first = draft.guides[0].clone();
        let second = draft.guides[1].clone();
        assert_eq!(draft.constraints().len(), first.len() + second.len() - 2);
        draft.tool = Tool::Edit;
        let handle = ed.camera.project(first[1].position, ed.canvas_size()).unwrap();
        let move_point = |ed: &mut Editor| {
            ed.pointer = Some(handle);
            ed.pointer_down(PointerButton::Primary);
            assert!(matches!(ed.drag, Drag::OxyRemeshGuide));
            ed.pointer_moved(handle + Vec2::Y * 18.0);
        };
        move_point(&mut ed);
        ed.cancel_drag();
        assert!(ed.oxyremesh_draft.as_ref().unwrap().guides[0] == first);
        move_point(&mut ed);
        ed.pointer_released();
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        assert_eq!(draft.selected, Some(0));
        assert!(draft.guides[0][1] != first[1]);
        assert!(draft.guides[1] == second);
        assert!(draft.guides[0][0] == first[0]);
        draft.delete_selected();
        assert_eq!(draft.guides.len(), 1);
        assert!(draft.guides[0] == second);
        ed.cancel_drag();
        assert!(ed.oxyremesh_draft.is_none());
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.history.undo_labels().count(), 0);
    }

    #[test]
    fn cancelled_or_stale_preview_cannot_apply() {
        let mut ed = editor();
        let worker_result = |ed: &Editor| {
            let draft = ed.oxyremesh_draft.as_ref().unwrap();
            Preview {
                session: draft.id,
                generation: draft.generation,
                output: AutoRetopoResult {
                    mesh: oxy_mesh::primitives::cube(1, 1.0),
                    method: AutoRetopoMethod::Field,
                    shared_grid_islands: 0,
                },
                quality: Quality::default(),
                junction_rays: None,
                grid_missed: false,
                locked_loops: Vec::new(),
                locked_open_rows: Vec::new(),
                scan: None,
            }
        };
        let original = ed.scene.active().mesh.to_data();
        let pending = worker_result(&ed);
        draw(&mut ed, 280.0);
        assert!(finish(&mut ed.documents[0], pending).contains("expired"));
        let mut pending = worker_result(&ed);
        pending.output.method = AutoRetopoMethod::RadialCharts { field_error: oxy_topo::AutoRetopoError::Degenerate };
        assert_eq!(finish(&mut ed.documents[0], pending), "OxyRemesh fit quads to the guide charts");
        assert!(ed.preview_in_place().is_some());
        ed.scene.active_mut().mesh.mark_all_dirty();
        assert!(ed.preview_in_place().is_none());
        apply(&mut ed);
        let pending = worker_result(&ed);
        discard(&mut ed);
        assert!(finish(&mut ed.documents[0], pending).contains("discarded"));
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.history.undo_labels().count(), 0);
    }

    fn eyelids(mesh: &Mesh) -> Vec<Vec<GuidePoint>> {
        [-0.36, 0.36]
            .into_iter()
            .map(|center| {
                (0..32)
                    .map(|i| {
                        let (y, x) = (std::f32::consts::TAU * i as f32 / 32.0).sin_cos();
                        let hit =
                            mesh.raycast(Vec3::new(center + 0.23 * x, 0.15 + 0.12 * y, 3.0), Vec3::NEG_Z).unwrap();
                        GuidePoint { position: hit.point, normal: hit.normal }
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn editing_a_locked_loop_preserves_the_other_lock() {
        let mut ed = editor();
        let before = eyelids(&ed.scene.active().mesh);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.guides = before.clone();
        draft.toggle_lock(0);
        draft.toggle_lock(1);
        draft.selected = Some(1);
        draft.tool = Tool::Edit;
        let handle = ed.camera.project(before[0][4].position, ed.canvas_size()).unwrap();
        ed.pointer = Some(handle);
        ed.pointer_down(PointerButton::Primary);
        assert!(matches!(ed.drag, Drag::OxyRemeshGuide));
        ed.pointer_moved(handle + Vec2::Y * 7.0);
        ed.pointer_released();

        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        assert_eq!(draft.selected, Some(0));
        assert_eq!(draft.locked, BTreeSet::from([0, 1]));
        assert!(draft.guides[0][4] != before[0][4]);
        assert!(draft.guides[1] == before[1]);
        draft.delete_selected();
        assert_eq!(draft.locked, BTreeSet::from([0]));
        assert!(draft.guides[0] == before[1]);
    }

    #[test]
    fn a_missed_loop_blocks_apply_even_when_the_other_loop_fits() {
        let mut ed = editor();
        let original = ed.scene.active().mesh.to_data();
        draw(&mut ed, 270.0);
        let guides = eyelids(&ed.scene.active().mesh);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        assert!(!locked_loop::can_close(&draft.guides[0]));
        draft.toggle_lock(0);
        assert!(draft.locked.is_empty());

        draft.guides.extend(guides);
        draft.toggle_lock(1);
        draft.toggle_lock(2);
        assert_eq!(draft.locked, BTreeSet::from([1, 2]));
        assert_eq!(draft.constraints().len(), draft.guides.iter().map(Vec::len).sum::<usize>() - 1);
        draft.selected = Some(0);
        draft.delete_selected();
        assert_eq!(draft.locked, BTreeSet::from([0, 1]));
        let failed = Preview {
            session: draft.id,
            generation: draft.generation,
            output: AutoRetopoResult {
                mesh: oxy_mesh::primitives::cube(1, 1.0),
                method: AutoRetopoMethod::Field,
                shared_grid_islands: 0,
            },
            quality: Quality::default(),
            junction_rays: None,
            grid_missed: false,
            locked_loops: vec![(0, Ok(vec![0, 1, 2, 3])), (1, Err(Failure::NoFit))],
            locked_open_rows: Vec::new(),
            scan: None,
        };
        assert!(finish(&mut ed.documents[0], failed).contains("couldn't fit locked guide 2"));
        assert!(ed.preview_in_place().is_some());
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.history.undo_labels().count(), 0);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.toggle_lock(1);
        assert_eq!(draft.locked, BTreeSet::from([0]));
        assert!(draft.preview.is_none());
    }

    #[test]
    fn a_missed_open_row_blocks_apply_without_closing_the_guide() {
        let mut ed = editor();
        let original = ed.scene.active().mesh.to_data();
        draw(&mut ed, 280.0);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.toggle_open_lock(0);
        assert_eq!(draft.locked_open, BTreeSet::from([0]));
        assert!(draft.locked.is_empty());
        assert_eq!(draft.constraints().len(), draft.guides[0].len() - 1);

        let result = Preview {
            session: draft.id,
            generation: draft.generation,
            output: AutoRetopoResult {
                mesh: oxy_mesh::primitives::cube(1, 1.0),
                method: AutoRetopoMethod::Field,
                shared_grid_islands: 0,
            },
            quality: Quality::default(),
            junction_rays: None,
            grid_missed: false,
            locked_loops: Vec::new(),
            locked_open_rows: vec![(0, None)],
            scan: None,
        };
        assert!(finish(&mut ed.documents[0], result).contains("couldn't fit an open edge row"));
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        assert_eq!(ed.history.undo_labels().count(), 0);

        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.toggle_open_lock(0);
        assert!(draft.locked_open.is_empty());
        assert!(draft.preview.is_none());
    }

    #[test]
    fn both_locked_loops_preview_apply_and_undo_together() {
        use std::time::{Duration, Instant};

        let mut ed = Editor::for_tests();
        let source = oxy_mesh::primitives::quad_sphere(32, 1.0);
        let guides = eyelids(&source);
        let original = source.to_data();
        ed.scene.active_mut().replace_mesh(source);
        open(&mut ed);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.guides = guides;
        draft.options.target_faces = 1200;
        draft.options.iterations_per_level = 2;
        draft.options.resample = false;
        draft.toggle_lock(0);
        draft.toggle_lock(1);

        calculate(&mut ed);
        let start = Instant::now();
        while ed.documents[0].job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(45), "{}", ed.status);
            ed.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        let preview = ed.oxyremesh_draft.as_ref().unwrap().preview.as_ref().expect(&ed.status);
        assert!(preview.can_apply(), "{}", ed.status);
        assert_eq!(preview.locked_loops.len(), 2);
        assert_eq!(preview.output.mesh.quad_and_triangle_counts(), (1200, 0));
        let staged = preview.output.mesh.to_data();
        apply(&mut ed);
        assert_eq!(ed.history.undo_labels().count(), 1);
        assert_eq!(ed.scene.active().mesh.to_data(), staged);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn refined_flow_is_staged_until_apply_and_can_be_undone() {
        use std::time::{Duration, Instant};

        let mut ed = Editor::for_tests();
        let source = oxy_mesh::primitives::cube(4, 1.0);
        let original = source.to_data();
        ed.scene.active_mut().replace_mesh(source);
        open(&mut ed);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        assert!(!draft.options.shared_chart_grid);
        draft.options.shared_chart_grid = true;
        draft.refinement_passes = 2;
        draft.options.target_faces = 384;

        calculate(&mut ed);
        let start = Instant::now();
        while ed.documents[0].job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(30), "{}", ed.status);
            ed.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        let preview = ed.oxyremesh_draft.as_ref().unwrap().preview.as_ref().expect(&ed.status);
        assert_eq!(preview.output.method, AutoRetopoMethod::RefinedFlow);
        assert_eq!(preview.output.shared_grid_islands, 0);
        assert_eq!(preview.output.mesh.quad_and_triangle_counts(), (384, 0));
        let staged = preview.output.mesh.to_data();
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), staged);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn refined_open_row_is_staged_and_applies_as_one_undo_step() {
        use std::time::{Duration, Instant};

        let mut ed = Editor::for_tests();
        let source = oxy_mesh::primitives::cube(4, 6.0);
        let original = source.to_data();
        let target_faces = source.quad_count() as u32 * 4;
        ed.scene.active_mut().replace_mesh(source);
        open(&mut ed);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.guides.push(
            [-2.0, 0.0, 2.0]
                .into_iter()
                .map(|x| GuidePoint { position: Vec3::new(x, 3.0, 0.0), normal: Vec3::Y })
                .collect(),
        );
        draft.locked_open.insert(0);
        draft.refinement_passes = 1;
        draft.options.target_faces = target_faces;
        // Use the small authored surface directly for this editor workflow test.
        draft.options.resample = false;

        calculate(&mut ed);
        let start = Instant::now();
        while ed.documents[0].job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(30), "{}", ed.status);
            ed.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        let preview = ed.oxyremesh_draft.as_ref().unwrap().preview.as_ref().expect(&ed.status);
        assert!(preview.can_apply(), "{}", ed.status);
        assert!(preview.locked_open_rows[0].1.is_some());
        let staged = preview.output.mesh.to_data();
        apply(&mut ed);
        assert_eq!(ed.history.undo_labels().count(), 1);
        assert_eq!(ed.scene.active().mesh.to_data(), staged);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }

    #[test]
    fn guided_torus_preview_keeps_the_opening_through_apply_and_undo() {
        use std::time::{Duration, Instant};

        let mut ed = Editor::for_tests();
        let source = oxy_mesh::primitives::torus(48, 24, 0.84, 0.33);
        let original = source.to_data();
        let guides = [(-0.84, Vec3::X), (0.84, Vec3::new(0.65, 0.0, 0.76))]
            .into_iter()
            .map(|(x, direction)| {
                (-3..=3)
                    .map(|i| {
                        let ray = Vec3::new(x, 3.0, 0.0) + direction * (0.055 * i as f32);
                        let hit = source.raycast(ray, Vec3::NEG_Y).unwrap();
                        GuidePoint { position: hit.point, normal: hit.normal }
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        ed.scene.active_mut().replace_mesh(source);
        open(&mut ed);
        let draft = ed.oxyremesh_draft.as_mut().unwrap();
        draft.guides = guides;
        draft.options.target_faces = 1400;
        draft.options.iterations_per_level = 2;
        draft.options.resample = false;
        calculate(&mut ed);
        let start = Instant::now();
        while ed.documents[0].job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(30), "{}", ed.status);
            ed.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ed.scene.active().mesh.to_data(), original);
        let ready = ed.oxyremesh_draft.as_ref().unwrap().preview.as_ref().expect(&ed.status);
        assert_eq!(ready.quality.guides.len(), 2);
        assert!(ready.quality.guides.iter().all(Option::is_some));
        let preview = &ready.output;
        assert!(matches!(preview.method, AutoRetopoMethod::Field | AutoRetopoMethod::GuidePairs { .. }));
        assert!(oxy_topo::check_watertight(&preview.mesh));
        assert!(preview.mesh.raycast(Vec3::Y * 3.0, Vec3::NEG_Y).is_none());
        let staged = preview.mesh.to_data();
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), staged);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), original);
    }
}
