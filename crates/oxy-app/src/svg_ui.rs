//! Preview text and SVG geometry before inserting it into the owning project.
use crate::editor::Editor;
use crate::pose::{self, GizmoMode, Handle};
use crate::text_geometry_ui::{FileKind, Preview};
use egui::{Button, DragValue};
use glam::{Affine3A, EulerRot, Mat3, Quat, Vec2, Vec3};
use oxy_doc::Piece;
use oxy_io::{
    extrusion,
    svg::{Drawing, StrokeAlignment, StrokeSettings},
    text::Baseline,
};
use oxy_mesh::Mesh;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::Duration;

static NEXT_DRAFT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(crate) struct Draft {
    pub(crate) id: u64,
    pub(crate) text: Option<Preview>,
    name: String,
    source: Arc<Mesh>,
    settings: Geometry,
    revision: u64,
    preview_revision: u64,
    geometry_job: Option<(u64, mpsc::Receiver<Result<Mesh, String>>)>,
    geometry_error: Option<String>,
    pick: Option<bool>,
    show_gizmo: bool,
    drag: Option<PlacementDrag>,
    pub(crate) mesh: Mesh,
    size: f32,
    depth: f32,
    center: Vec3,
    stroke: Option<StrokePreview>,
}

#[derive(Debug, Clone, Default)]
struct Geometry {
    offset: Vec3,
    rotation: Vec3,
    baseline: Baseline,
    surface: Option<Surface>,
    edges: extrusion::EdgeFinish,
    placement: Affine3A,
}

#[derive(Debug, Clone)]
struct Surface {
    origin: Vec3,
    frame: Quat,
    conform_to: Option<Arc<Mesh>>,
}

impl Geometry {
    fn needs_worker(&self) -> bool {
        self.baseline != Baseline::Straight
            || self.surface.as_ref().is_some_and(|s| s.conform_to.is_some())
            || !self.edges.is_hard()
    }

    fn frame(&self) -> (Quat, Quat) {
        let [x, y, z] = self.rotation.to_array().map(f32::to_radians);
        let local = Quat::from_euler(EulerRot::XYZ, x, y, z);
        let tangent = self.surface.as_ref().map_or(Quat::IDENTITY, |s| s.frame);
        (local, tangent)
    }

    fn positions(&self, points: &[Vec3], center: Vec3, size: f32, depth: f32) -> Vec<Vec3> {
        let (local, tangent) = self.frame();
        let scale = Vec3::new(size, size, depth);
        let center = self.surface.as_ref().map_or(center, |s| s.origin + tangent * Vec3::Z * (depth * 0.5 + 0.001));
        points
            .iter()
            .map(|&p| self.placement.transform_point3(center + tangent * (self.offset + local * (p * scale))))
            .collect()
    }

    fn build(&self, source: &Mesh, center: Vec3, size: f32, depth: f32) -> Result<Mesh, String> {
        let result = (|| {
            let mesh = extrusion::finish_edges(source.clone(), size, depth, self.edges)?;
            let mut mesh = extrusion::bend_artwork(mesh, self.baseline)?;
            if let Some(surface) = &self.surface
                && let Some(target) = &surface.conform_to
            {
                let (local, _) = self.frame();
                let scale = Vec3::new(size, size, depth);
                let positions = mesh
                    .positions
                    .iter()
                    .map(|&p| self.offset + local * (p * scale) + Vec3::Z * (depth * 0.5 + 0.001))
                    .collect();
                mesh.replace_positions(positions);
                return extrusion::conform(mesh, target, surface.origin, surface.frame, size.max(depth) * 2.0);
            }
            let positions = self.positions(&mesh.positions, center, size, depth);
            mesh.replace_positions(positions);
            Ok::<_, oxy_io::Error>(mesh)
        })();
        result.map_err(|error| error.to_string())
    }
}

impl Draft {
    pub(crate) fn read(path: &Path) -> Result<Box<Self>, String> {
        let drawing = Drawing::read(path).map_err(|e| format!("Could not import SVG: {e}"))?;
        let name = path.file_stem().map_or_else(|| "SVG".into(), |s| s.to_string_lossy().into_owned());
        Ok(Box::new(Self::new(name, drawing)))
    }

    fn new(name: String, (drawing, mesh): (Drawing, Mesh)) -> Self {
        let stroke = drawing.stroke_controls().has_strokes.then(|| StrokePreview {
            drawing: Arc::new(drawing),
            settings: StrokeSettings::default(),
            shown: StrokeSettings::default(),
            job: None,
            error: None,
        });
        Self::with_mesh(name, mesh, stroke, None)
    }

    fn with_mesh(name: String, mesh: Mesh, stroke: Option<StrokePreview>, text: Option<Preview>) -> Self {
        Self {
            id: NEXT_DRAFT_ID.fetch_add(1, Ordering::Relaxed),
            text,
            name,
            source: Arc::new(mesh.clone()),
            mesh,
            settings: Geometry::default(),
            revision: 0,
            preview_revision: 0,
            geometry_job: None,
            geometry_error: None,
            pick: None,
            show_gizmo: false,
            drag: None,
            size: 2.0,
            depth: 0.15,
            center: Vec3::ZERO,
            stroke,
        }
    }

    fn can_apply(&self) -> bool {
        self.pick.is_none()
            && self.drag.is_none()
            && self.preview_revision == self.revision
            && self.stroke.as_ref().is_none_or(|stroke| stroke.settings == stroke.shown)
            && self.text.as_ref().is_none_or(Preview::is_current)
    }

    fn poll_preview(&mut self) -> bool {
        let mesh =
            self.stroke.as_mut().and_then(StrokePreview::poll).or_else(|| self.text.as_mut().and_then(Preview::poll));
        let changed = mesh.is_some();
        if let Some(mesh) = mesh {
            self.source = Arc::new(mesh);
            self.rebuild();
        }
        self.poll_geometry() || changed
    }

    fn title(&self) -> &'static str {
        if self.text.is_some() { "Extrude Text" } else { "Extrude SVG" }
    }

    fn rebuild(&mut self) {
        self.revision += 1;
        self.geometry_error = None;
        if self.settings.needs_worker() && self.source.triangle_count() > 0 {
            self.schedule_geometry();
        } else {
            if self.mesh.topology_version() != self.source.topology_version() {
                self.mesh = (*self.source).clone();
            }
            let positions = self.settings.positions(&self.source.positions, self.center, self.size, self.depth);
            self.mesh.replace_positions(positions);
            self.preview_revision = self.revision;
        }
    }

    fn schedule_geometry(&mut self) {
        if self.geometry_job.is_some() || self.preview_revision == self.revision || self.geometry_error.is_some() {
            return;
        }
        let settings = self.settings.clone();
        let source = Arc::clone(&self.source);
        let (center, size, depth) = (self.center, self.size, self.depth);
        let (send, recv) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(settings.build(&source, center, size, depth));
        });
        self.geometry_job = Some((self.revision, recv));
    }

    fn poll_geometry(&mut self) -> bool {
        let Some((revision, recv)) = &self.geometry_job else { return false };
        let result = match recv.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err("Geometry preview interrupted".into()),
        };
        let revision = *revision;
        self.geometry_job = None;
        if revision != self.revision {
            self.schedule_geometry();
            return false;
        }
        match result {
            Ok(mesh) => {
                self.mesh = mesh;
                self.preview_revision = revision;
                true
            }
            Err(error) => {
                self.geometry_error = Some(error);
                false
            }
        }
    }
}

#[derive(Debug)]
struct StrokePreview {
    drawing: Arc<Drawing>,
    settings: StrokeSettings,
    shown: StrokeSettings,
    job: Option<StrokeJob>,
    error: Option<String>,
}

#[derive(Debug)]
struct StrokeJob {
    settings: StrokeSettings,
    result: mpsc::Receiver<Result<Mesh, String>>,
}

impl StrokePreview {
    fn schedule(&mut self) {
        if self.job.is_some() || self.settings == self.shown {
            return;
        }
        let settings = self.settings;
        let drawing = Arc::clone(&self.drawing);
        let (send, result) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(drawing.mesh(settings).map_err(|err| err.to_string()));
        });
        self.job = Some(StrokeJob { settings, result });
    }

    fn poll(&mut self) -> Option<Mesh> {
        let job = self.job.as_ref()?;
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("SVG stroke preview interrupted".into()),
        };
        let settings = job.settings;
        self.job = None;
        // The preview may have been changed again while the worker was busy.
        if settings != self.settings {
            self.schedule();
            return None;
        }
        match result {
            Ok(mesh) => {
                self.shown = settings;
                Some(mesh)
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let before = self.settings;
        ui.horizontal(|ui| {
            ui.label("Stroke width");
            ui.add(DragValue::new(&mut self.settings.width_scale).range(0.1..=4.0).speed(0.02).suffix("×"))
                .on_hover_text("Scale each stroke's width from the SVG file.");
        });
        if self.drawing.stroke_controls().has_closed_paths {
            ui.horizontal(|ui| {
                ui.label("Closed paths");
                for alignment in [StrokeAlignment::Centered, StrokeAlignment::Inside, StrokeAlignment::Outside] {
                    ui.selectable_value(&mut self.settings.alignment, alignment, alignment_label(alignment));
                }
            });
        }
        if before != self.settings {
            self.error = None;
            self.schedule();
        }
        if let Some(error) = &self.error {
            ui.label(error);
            if ui.button("Keep last preview").clicked() {
                self.settings = self.shown;
                self.error = None;
            }
        } else if self.settings != self.shown {
            ui.label("Updating stroke preview…");
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
    }
}

pub(crate) fn alignment_label(alignment: StrokeAlignment) -> &'static str {
    match alignment {
        StrokeAlignment::Centered => "Centered",
        StrokeAlignment::Inside => "Inside",
        StrokeAlignment::Outside => "Outside",
    }
}

pub(crate) fn imported(ed: &mut Editor, doc_id: u64, result: Result<Box<Draft>, String>) {
    let active = ed.id == doc_id;
    let Some(document) = ed.documents.iter_mut().find(|doc| doc.id == doc_id) else { return };
    match result {
        Ok(mut draft) => {
            let bounds = document.scene.bounds();
            if !bounds.is_empty() {
                draft.center = Vec3::new(bounds.center().x, bounds.center().y, bounds.max.z + draft.depth * 0.5 + 0.1);
            }
            draft.rebuild();
            let label = draft.title();
            document.svg_draft = Some(draft);
            if active {
                ed.status = format!("{label}: Adjust the preview, then apply it as a new piece");
            }
        }
        Err(error) if active => ed.status = error,
        Err(_) => {}
    }
}

fn apply(ed: &mut Editor) {
    if ed.job_blocks_active() || ed.svg_draft.as_ref().is_none_or(|draft| !draft.can_apply()) {
        return;
    }
    let Some(draft) = ed.svg_draft.take() else { return };
    let name = ed.scene.unique_name(&draft.name);
    let label = draft.title();
    ed.add_piece(Piece::new(name.clone(), draft.mesh), label);
    ed.status = format!("Added {name}");
}

pub(crate) fn start_text(ed: &mut Editor) {
    let draft = Draft::with_mesh("Text".into(), Mesh::from_data(Default::default()), None, Some(Preview::new()));
    imported(ed, ed.id, Ok(Box::new(draft)));
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) -> Option<FileKind> {
    let title = ed.svg_draft.as_ref()?.title();
    let can_apply = !ed.job_blocks_active();
    let mut open = true;
    let mut accepted = false;
    let mut cancelled = false;
    let mut file = None;
    egui::Window::new(title).open(&mut open).resizable(false).show(ctx, |ui| {
        let draft = ed.svg_draft.as_mut().unwrap();
        if draft.poll_preview() {
            ctx.request_repaint();
        }
        if let Some(text) = &mut draft.text {
            file = text.controls(ui);
            ui.separator();
        } else {
            ui.label(&draft.name);
        }
        let mut changed = false;
        if draft.text.is_none() {
            changed |= crate::text_geometry_ui::baseline_controls(ui, &mut draft.settings.baseline);
        }
        ui.horizontal(|ui| {
            ui.label("Size");
            changed |= ui.add(DragValue::new(&mut draft.size).range(0.05..=100.0).speed(0.02)).changed();
            ui.label("Depth");
            changed |= ui.add(DragValue::new(&mut draft.depth).range(0.005..=100.0).speed(0.01)).changed();
        });
        for (label, values, range, speed) in [
            ("Offset", &mut draft.settings.offset, -1000.0..=1000.0, 0.02),
            ("Rotation", &mut draft.settings.rotation, -360.0..=360.0, 0.5),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                for (axis, name) in ["X ", "Y ", "Z "].into_iter().enumerate() {
                    changed |= ui
                        .add(DragValue::new(&mut values[axis]).range(range.clone()).speed(speed).prefix(name))
                        .changed();
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.selectable_label(draft.pick == Some(false), "Pick tangent").clicked() {
                draft.pick = Some(false);
            }
            if ui.selectable_label(draft.pick == Some(true), "Pick conformed").clicked() {
                draft.pick = Some(true);
            }
            if (draft.pick.is_some() || draft.settings.surface.is_some()) && ui.button("Clear placement").clicked() {
                draft.settings.surface = None;
                draft.pick = None;
                changed = true;
            }
        });
        if draft.pick.is_some() {
            ui.label("Click a visible piece to place the extrusion.");
        }
        let can_transform = draft.settings.surface.as_ref().is_none_or(|surface| surface.conform_to.is_none());
        ui.horizontal(|ui| {
            ui.add_enabled(can_transform, egui::Checkbox::new(&mut draft.show_gizmo, "Transform gizmo"));
            if draft.settings.placement != Affine3A::IDENTITY && ui.button("Reset gizmo transform").clicked() {
                draft.settings.placement = Affine3A::IDENTITY;
                changed = true;
            }
        });
        changed |= edge_controls(ui, &mut draft.settings.edges);
        if let Some(error) = &draft.geometry_error {
            ui.label(error);
            if ui.button("Reset path, placement and edges").clicked() {
                draft.settings.baseline = Baseline::Straight;
                draft.settings.surface = None;
                draft.settings.edges = extrusion::EdgeFinish::default();
                changed = true;
            }
        } else if draft.geometry_job.is_some() {
            ui.label("Updating geometry preview…");
        }
        if draft.geometry_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        if changed {
            draft.rebuild();
            ctx.request_repaint();
        }
        if let Some(stroke) = &mut draft.stroke {
            stroke.controls(ui);
        }
        ui.horizontal(|ui| {
            accepted = ui.add_enabled(can_apply && draft.can_apply(), Button::new("Apply")).clicked();
            cancelled = ui.button("Cancel").clicked();
        });
    });
    if accepted {
        apply(ed);
    } else if cancelled
        || !open
        || (!ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !end_gizmo(ed, true))
    {
        cancel(ed);
        ctx.request_repaint();
    }
    file
}

fn edge_controls(ui: &mut egui::Ui, edges: &mut extrusion::EdgeFinish) -> bool {
    let before = *edges;
    ui.collapsing("Edges", |ui| {
        ui.horizontal(|ui| {
            ui.label("Profile");
            ui.selectable_value(&mut edges.rounded, false, "Chamfer");
            ui.selectable_value(&mut edges.rounded, true, "Fillet");
        });
        ui.horizontal(|ui| {
            ui.label("Radius");
            ui.add(DragValue::new(&mut edges.front).range(0.0..=10.0).speed(0.002).prefix("Front "));
            ui.add(DragValue::new(&mut edges.back).range(0.0..=10.0).speed(0.002).prefix("Back "));
        });
        ui.label("Set a radius to zero for a hard edge.");
    });
    *edges != before
}

pub(crate) fn pick_surface(ed: &mut Editor, pixel: Vec2) -> bool {
    let Some(conform) = ed.svg_draft.as_ref().and_then(|draft| draft.pick) else { return false };
    if !ed.pointer_in_canvas() {
        return false;
    }
    let (origin, ray) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
    let Some((piece, hit)) = ed.pick_piece(origin, ray) else {
        ed.status = "Click a visible mesh to place the extrusion".into();
        return true;
    };
    let normal = if hit.normal.dot(ray) > 0.0 { -hit.normal } else { hit.normal };
    let right = ed.camera.up().cross(normal).normalize_or_zero();
    let right = if right == Vec3::ZERO { normal.any_orthonormal_vector() } else { right };
    let frame = Quat::from_mat3(&Mat3::from_cols(right, normal.cross(right), normal));
    let mesh = &ed.scene.pieces[piece].mesh;
    if conform && mesh.triangle_count() > 1_000_000 {
        ed.status = "Pick a surface with up to 1 million triangles, or use tangent placement".into();
        return true;
    }
    let surface = Surface { origin: hit.point, frame, conform_to: conform.then(|| Arc::new(mesh.clone())) };
    let draft = ed.svg_draft.as_mut().unwrap();
    draft.settings.surface = Some(surface);
    draft.settings.offset = Vec3::ZERO;
    draft.settings.rotation = Vec3::ZERO;
    draft.settings.placement = Affine3A::IDENTITY;
    draft.pick = None;
    draft.rebuild();
    true
}

#[derive(Debug)]
struct PlacementDrag {
    start: Vec2,
    pivot: Vec3,
    original: Vec<Vec3>,
    transform: Affine3A,
    input: pose::DragInput,
}

pub(crate) fn gizmo_layout(ed: &Editor) -> Option<pose::Layout> {
    let draft = ed.svg_draft.as_ref()?;
    if !draft.show_gizmo
        || draft.pick.is_some()
        || draft.mesh.triangle_count() == 0
        || draft.settings.surface.as_ref().is_some_and(|surface| surface.conform_to.is_some())
    {
        return None;
    }
    let pivot = draft
        .drag
        .as_ref()
        .map_or_else(|| draft.mesh.bounds().center(), |drag| drag.transform.transform_point3(drag.pivot));
    ed.gizmo_layout_at(GizmoMode::Combined, pivot, Mat3::IDENTITY)
}

pub(crate) fn start_gizmo_drag(ed: &mut Editor, pixel: Vec2) -> bool {
    if !ed.pointer_in_canvas() {
        return false;
    }
    let Some(layout) = gizmo_layout(ed) else { return false };
    let local = ed.canvas_local(pixel);
    let Some(handle) = layout.pick(local, pose::PICK_PT * ed.pixels_per_point) else { return false };
    if !ed.svg_draft.as_ref().is_some_and(|draft| draft.can_apply()) {
        return true;
    }
    let (mode, handle) = pose::operation(GizmoMode::Combined, handle);
    let screen_axis = match (mode, handle) {
        (GizmoMode::Rotate, Handle::Axis(axis)) => layout.rings.as_ref().and_then(|r| r.tangent_at(axis, local)),
        (GizmoMode::Rotate, Handle::Center) => Some(local - layout.center),
        (GizmoMode::Scale, Handle::Axis(axis)) => layout.cubes[axis].map(|p| p - layout.center),
        (_, Handle::Axis(axis)) => layout.axes[axis].map(|p| p - layout.center),
        _ => None,
    };
    let screen_plane = match handle {
        Handle::Plane(axis) => {
            let (a, b) = pose::plane_axes(axis);
            let project =
                |i: usize| ed.camera.project(layout.pivot + layout.length * layout.axis_dirs[i], ed.canvas_size());
            project(a).zip(project(b)).map(|(a, b)| (a - layout.center, b - layout.center))
        }
        _ => None,
    };
    let input = pose::DragInput {
        mode,
        handle,
        delta: Vec2::ZERO,
        screen_axis,
        screen_plane,
        axis_dirs: layout.axis_dirs,
        length: layout.length,
        right: ed.camera.forward().cross(ed.camera.up()).normalize_or_zero(),
        up: ed.camera.up(),
        forward: ed.camera.forward(),
        world_per_px: ed.camera.world_per_pixel(layout.pivot, ed.canvas_size().y),
        snap: None,
    };
    let draft = ed.svg_draft.as_mut().unwrap();
    draft.drag = Some(PlacementDrag {
        start: pixel,
        pivot: layout.pivot,
        original: draft.mesh.positions.clone(),
        transform: Affine3A::IDENTITY,
        input,
    });
    true
}

pub(crate) fn move_gizmo(ed: &mut Editor, pixel: Vec2) -> bool {
    let snap = ed.active_modifiers().shift || ed.gizmo_snap;
    let Some(draft) = ed.svg_draft.as_mut() else { return false };
    let Some(drag) = &mut draft.drag else { return false };
    drag.input.delta = pixel - drag.start;
    drag.input.snap = snap.then_some(pose::Snap::DEFAULT);
    let transform = pose::drag_transform(&drag.input);
    let translation = drag.pivot + transform.translate - transform.linear * drag.pivot;
    drag.transform = Affine3A::from_mat3_translation(transform.linear, translation);
    draft.mesh.replace_positions(drag.original.iter().map(|&p| drag.transform.transform_point3(p)).collect());
    true
}

pub(crate) fn end_gizmo(ed: &mut Editor, cancel: bool) -> bool {
    let Some(draft) = ed.svg_draft.as_mut() else { return false };
    let Some(drag) = draft.drag.take() else { return false };
    if cancel {
        draft.mesh.replace_positions(drag.original);
    } else {
        draft.settings.placement = drag.transform * draft.settings.placement;
    }
    true
}

fn cancel(ed: &mut Editor) {
    ed.svg_draft = None;
    ed.status = "Extrusion draft discarded".into();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_draft() -> Box<Draft> {
        let drawing = Drawing::parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="8"/></svg>"#,
        )
        .unwrap();
        Box::new(Draft::new("Vector plaque".into(), drawing))
    }

    #[test]
    fn text_preview_uses_current_input_and_inserts_one_piece() {
        let mut ed = Editor::default();
        let count = ed.scene.pieces.len();
        let history = ed.history.undo_labels().count();
        start_text(&mut ed);
        let doc_id = ed.id;
        let draft = ed.svg_draft.as_mut().unwrap();
        let draft_id = draft.id;
        draft.poll_preview();
        crate::text_geometry_ui::imported(
            &mut ed,
            doc_id,
            draft_id,
            Ok(crate::text_geometry_ui::InputFile::Text("AOB".into())),
        );
        apply(&mut ed);
        assert_eq!(ed.scene.pieces.len(), count);
        let draft = ed.svg_draft.as_mut().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !draft.can_apply() && std::time::Instant::now() < deadline {
            draft.poll_preview();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(draft.can_apply());
        let mesh = draft.mesh.to_data();
        assert_eq!(mesh.positions.len() as isize - mesh.triangles.len() as isize / 2, -2);
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), mesh);
        assert_eq!(ed.history.undo_labels().count(), history + 1);
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), count);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), mesh);
    }

    #[test]
    fn extrusion_gizmo_moves_only_the_draft_and_cancels_cleanly() {
        let mut ed = Editor::default();
        ed.canvas = [0.0, 0.0, 800.0, 600.0];
        let id = ed.id;
        imported(&mut ed, id, Ok(ready_draft()));
        ed.svg_draft.as_mut().unwrap().show_gizmo = true;
        let mesh = ed.scene.active().mesh.positions.clone();
        let draft = ed.svg_draft.as_ref().unwrap().mesh.positions.clone();
        let layout = gizmo_layout(&ed).unwrap();
        let handle = layout.axes[0].unwrap();
        assert_eq!(layout.pick(handle, pose::PICK_PT), Some(Handle::Axis(0)));
        ed.pointer_moved(handle);
        assert!(start_gizmo_drag(&mut ed, handle));
        assert!(ed.pointer_moved(handle + (handle - layout.center).normalize() * 75.0));
        assert_ne!(ed.svg_draft.as_ref().unwrap().mesh.positions, draft);
        assert_eq!(ed.scene.active().mesh.positions, mesh);
        ed.cancel_drag();
        assert_eq!(ed.svg_draft.as_ref().unwrap().mesh.positions, draft);
    }

    #[test]
    fn svg_preview_applies_the_exact_mesh_in_one_undo_step() {
        let mut ed = Editor::default();
        let pieces = ed.scene.pieces.len();
        let history = ed.history.undo_labels().count();
        let document = ed.id;
        imported(&mut ed, document, Ok(ready_draft()));
        let draft = ed.svg_draft.as_mut().unwrap();
        draft.size = 1.25;
        draft.depth = 0.4;
        draft.settings.rotation.z = 30.0;
        draft.rebuild();
        let preview = ed.preview_mesh_mut().unwrap().to_data();
        assert_eq!(ed.scene.pieces.len(), pieces);
        assert_eq!(ed.history.undo_labels().count(), history);

        apply(&mut ed);
        assert_eq!(ed.scene.pieces.len(), pieces + 1);
        assert_eq!(ed.history.undo_labels().count(), history + 1);
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
        assert!(ed.svg_draft.is_none());
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), pieces);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
    }

    #[test]
    fn svg_cancel_and_project_round_trip() {
        let mut ed = Editor::default();
        let count = ed.scene.pieces.len();
        let history = ed.history.undo_labels().count();
        let doc = ed.id;
        imported(&mut ed, doc, Ok(ready_draft()));
        cancel(&mut ed);
        assert!(ed.svg_draft.is_none());
        assert_eq!(ed.scene.pieces.len(), count);
        assert_eq!(ed.history.undo_labels().count(), history);

        imported(&mut ed, doc, Ok(ready_draft()));
        apply(&mut ed);
        let path = std::env::temp_dir().join(format!("oxybrush-svg-round-trip-{}.oxb", std::process::id()));
        assert!(ed.save(&path));
        let saved = oxy_doc::format::load(&path);
        std::fs::remove_file(path).unwrap();
        let saved = saved.unwrap();
        assert_eq!(saved.pieces.len(), count + 1);
        let piece = &saved.pieces[saved.active];
        assert_eq!(piece.name, "Vector plaque");
        assert_eq!(piece.mesh, ed.scene.active().mesh.to_data());
    }

    #[test]
    fn svg_stroke_preview_applies_only_the_latest_settings() {
        let mut ed = Editor::default();
        let doc = ed.id;
        let drawing = Drawing::parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
                <rect x="10" y="10" width="80" height="80" fill="none" stroke="black" stroke-width="10"/>
               </svg>"#,
        )
        .unwrap();
        imported(&mut ed, doc, Ok(Box::new(Draft::new("Stroke".into(), drawing))));
        let desired = StrokeSettings { alignment: StrokeAlignment::Outside, width_scale: 1.5 };
        let draft = ed.svg_draft.as_mut().unwrap();
        draft.depth = 0.35;
        draft.settings.offset.x = 0.4;
        let stroke = draft.stroke.as_mut().unwrap();
        stroke.settings.alignment = StrokeAlignment::Inside;
        stroke.schedule();
        stroke.settings = desired;
        stroke.schedule();
        let pieces = ed.scene.pieces.len();
        apply(&mut ed);
        assert_eq!(ed.scene.pieces.len(), pieces, "Apply waits for the requested preview");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let draft = ed.svg_draft.as_mut().unwrap();
        while !draft.can_apply() && std::time::Instant::now() < deadline {
            draft.poll_preview();
            std::thread::sleep(Duration::from_millis(1));
        }
        let stroke = draft.stroke.as_ref().unwrap();
        assert_eq!(stroke.shown, desired, "{:?}", stroke.error);
        assert!((draft.mesh.bounds().extent().z - 0.35).abs() < 1e-5);
        assert!((draft.mesh.bounds().center().x - draft.center.x - 0.4).abs() < 1e-5);
        let preview = draft.mesh.to_data();
        apply(&mut ed);
        assert_eq!(ed.scene.active().mesh.to_data(), preview);
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), pieces);
    }

    #[test]
    fn svg_import_resolves_to_the_owning_tab_and_errors_preserve_the_draft() {
        let mut ed = Editor::default();
        ed.add_primitive("cube");
        let original = ed.id;
        ed.new_tab("empty");
        let other = ed.id;
        assert_ne!(original, other);
        imported(&mut ed, original, Ok(ready_draft()));
        assert!(ed.svg_draft.is_none());
        assert!(ed.documents.iter().find(|doc| doc.id == original).unwrap().svg_draft.is_some());

        imported(&mut ed, other, Ok(ready_draft()));
        let preview = ed.svg_draft.as_ref().unwrap().mesh.positions.clone();
        imported(&mut ed, other, Err("Invalid SVG".into()));
        assert_eq!(ed.status, "Invalid SVG");
        assert_eq!(ed.svg_draft.as_ref().unwrap().mesh.positions, preview);
    }
}
