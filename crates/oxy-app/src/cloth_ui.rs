//! Cloth Filter and local Cloth Brush (RFC 0065). The scene stays untouched
//! while a cancellable worker builds the ordered preview from the last committed mesh.

use crate::editor::{Drag, Editor};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::Mesh;
use oxy_mesh::cloth::{Cloth, ClothForce, ClothSettings, Collider};
use std::collections::BTreeSet;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;

const MAX_TRIANGLES: usize = 24_000;
const MAX_DENSE_TRIANGLES: usize = 250_000;
const DENSE_COLLIDER_WARNING_TRIANGLES: usize = 100_000;

#[derive(Clone, Copy, PartialEq)]
enum FilterMode {
    Gravity,
    Inflate,
    Expand,
    Scale,
    Pinch,
}

impl FilterMode {
    const ALL: [Self; 5] = [Self::Gravity, Self::Inflate, Self::Expand, Self::Scale, Self::Pinch];

    fn label(self) -> &'static str {
        match self {
            Self::Gravity => "Gravity",
            Self::Inflate => "Inflate",
            Self::Expand => "Expand",
            Self::Scale => "Scale",
            Self::Pinch => "Pinch",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Gravity => "Positive pulls down. Negative pulls up.",
            Self::Inflate => "Positive pushes outward along the cloth surface. Negative pulls inward.",
            Self::Expand => "Positive adds room for folds. Negative contracts the cloth's rest size.",
            Self::Scale => "Positive scales out from the piece center. Negative scales in.",
            Self::Pinch => "Positive pulls toward the picked point. Negative pushes away.",
        }
    }

    fn force(self, amount: f32, pivot: Vec3, pinch_point: Option<Vec3>) -> Option<ClothForce> {
        Some(match self {
            Self::Gravity => ClothForce::Gravity,
            Self::Inflate => ClothForce::Inflate(amount),
            Self::Expand => ClothForce::Expand(amount),
            Self::Scale => ClothForce::Scale { amount, pivot },
            Self::Pinch => ClothForce::Pinch { amount, point: pinch_point? },
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct ModeSettings {
    physics: ClothSettings,
    amount: f32,
}

impl ModeSettings {
    fn strength(self, mode: FilterMode) -> f32 {
        if mode == FilterMode::Gravity { self.physics.gravity } else { self.amount }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Stage {
    mode: FilterMode,
    settings: ModeSettings,
    pinch_point: Option<Vec3>,
}

#[derive(Clone)]
struct StagePreview {
    stage: Stage,
    positions: Arc<Vec<Vec3>>,
}

#[derive(Clone, Copy)]
struct Source {
    piece: u64,
    topology: u64,
    edit: u64,
    faces: u64,
}

impl Source {
    fn new(piece: &Piece) -> Self {
        Self {
            piece: piece.id,
            topology: piece.mesh.topology_version(),
            edit: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
        }
    }

    fn matches(self, piece: &Piece) -> bool {
        self.piece == piece.id
            && self.topology == piece.mesh.topology_version()
            && self.edit == piece.mesh.edit_version()
            && self.faces == piece.mesh.face_version()
    }
}

#[derive(Clone, Copy)]
struct Pull {
    seed: [u32; 3],
    center: Vec3,
    plane_normal: Vec3,
    radius: f32,
    displacement: Vec3,
}

struct Response {
    cloth: Option<Arc<Cloth>>,
    preview: Result<Mesh, &'static str>,
    stages: Vec<StagePreview>,
}

struct Worker {
    generation: u64,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Response>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Session {
    document: u64,
    revision: u64,
    source: Source,
    original: Arc<Mesh>,
    modes: [ModeSettings; FilterMode::ALL.len()],
    order: Vec<FilterMode>,
    stages: Vec<StagePreview>,
    mode: FilterMode,
    pinch_point: Option<Vec3>,
    picking_pinch: bool,
    pull: Option<Pull>,
    colliders: Vec<(Source, Arc<Collider>)>,
    base_colliders: bool,
    ground: bool,
    ground_height: f32,
    cloth: Option<Arc<Cloth>>,
    generation: u64,
    shown: u64,
    preview: Option<Mesh>,
    error: Option<&'static str>,
    worker: Option<Worker>,
    apply_when_ready: bool,
}

impl Session {
    fn new(ed: &Editor, piece: &Piece, pull: Option<Pull>) -> Self {
        Self {
            document: ed.id,
            revision: ed.history.revision(),
            source: Source::new(piece),
            original: Arc::new(piece.mesh.clone()),
            modes: [ModeSettings::default(); FilterMode::ALL.len()],
            order: vec![FilterMode::Gravity],
            stages: Vec::new(),
            mode: FilterMode::Gravity,
            pinch_point: None,
            picking_pinch: false,
            pull,
            colliders: Vec::new(),
            base_colliders: false,
            ground: false,
            ground_height: 0.0,
            cloth: None,
            generation: 1,
            shown: 0,
            preview: None,
            error: None,
            worker: None,
            apply_when_ready: false,
        }
    }

    fn matches(&self, ed: &Editor) -> bool {
        self.document == ed.id
            && self.revision == ed.history.revision()
            && ed.scene.try_active().is_some_and(|piece| piece.visible && self.source.matches(piece))
            && self
                .colliders
                .iter()
                .all(|(src, _)| ed.scene.get(src.piece).is_some_and(|piece| piece.visible && src.matches(piece)))
            && !ed.job_blocks_active()
    }

    fn changed(&mut self) {
        self.generation += 1;
        // Let brush previews finish while the pointer moves, then solve the
        // newest target. The final stroke always waits for its exact generation.
        if self.pull.is_none() {
            self.apply_when_ready = false;
            if let Some(worker) = &self.worker {
                worker.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn mode_settings(&self, mode: FilterMode) -> ModeSettings {
        self.modes[mode as usize]
    }

    fn set_mode_settings(&mut self, mode: FilterMode, settings: ModeSettings) {
        if self.mode_settings(mode) == settings {
            return;
        }
        self.modes[mode as usize] = settings;
        if settings.strength(mode) != 0.0 && !self.order.contains(&mode) {
            self.order.push(mode);
        }
        self.changed();
    }

    fn select_mode(&mut self, mode: FilterMode) {
        self.mode = mode;
        self.picking_pinch = mode == FilterMode::Pinch && self.pinch_point.is_none();
    }

    fn active_stages(&self) -> impl Iterator<Item = Stage> + '_ {
        self.order.iter().copied().filter_map(|mode| {
            let settings = self.mode_settings(mode);
            if settings.strength(mode) == 0.0 {
                return None;
            }
            let pinch_point = if mode == FilterMode::Pinch { Some(self.pinch_point?) } else { None };
            Some(Stage { mode, settings, pinch_point })
        })
    }

    fn has_pending_effects(&self) -> bool {
        self.order.iter().any(|&mode| self.mode_settings(mode).strength(mode) != 0.0)
    }

    fn can_repeat(&self) -> bool {
        !self.has_pending_effects()
            && self.mode_settings(self.mode).strength(self.mode) != 0.0
            && (self.mode != FilterMode::Pinch || (!self.picking_pinch && self.pinch_point.is_some()))
    }

    fn kick(&mut self) {
        if self.worker.is_some() || self.shown == self.generation {
            return;
        }
        let stages: Vec<_> = self.active_stages().collect();
        if self.pull.is_none() && stages.is_empty() {
            self.shown = self.generation;
            self.preview = None;
            self.stages.clear();
            self.error = None;
            return;
        }
        let original = Arc::clone(&self.original);
        let cloth = self.cloth.clone();
        let colliders: Vec<_> = self.colliders.iter().map(|(_, mesh)| Arc::clone(mesh)).collect();
        let ground = self.ground.then_some(self.ground_height);
        let mut cached = self.stages.clone();
        let prefix = cached.iter().zip(&stages).take_while(|(cached, stage)| cached.stage == **stage).count();
        cached.truncate(prefix);
        let pull = self.pull;
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let cloth = cloth.or_else(|| Cloth::new(&original).map(Arc::new));
            let preview = (|| {
                let cloth = cloth.as_ref().ok_or("The piece has no usable cloth faces.")?;
                if !cloth.can_move() {
                    return Err("Unmask part of the cloth to let it move.");
                }
                let cancelled = || cancelled.load(Ordering::Relaxed);
                let mut mesh = (*original).clone();
                if let Some(pull) = pull {
                    let positions = cloth
                        .pull(pull.seed, pull.center, pull.radius, pull.displacement, cancelled)
                        .ok_or("Cloth could not produce a stable preview. Try fewer steps or a smaller effect.")?;
                    mesh.replace_positions(positions);
                } else {
                    let colliders: Vec<_> = colliders.iter().map(Arc::as_ref).collect();
                    if let Some(previous) = cached.last() {
                        mesh.replace_positions((*previous.positions).clone());
                    }
                    for stage in stages.into_iter().skip(prefix) {
                        if cancelled() {
                            return Err("Cloth preview cancelled.");
                        }
                        let force = stage
                            .mode
                            .force(stage.settings.amount, mesh.bounds().center(), stage.pinch_point)
                            .ok_or("Choose a pinch point before applying Pinch.")?;
                        let settings = ClothSettings { force, ..stage.settings.physics };
                        let next;
                        let solver = if cached.is_empty() {
                            cloth.as_ref()
                        } else {
                            next = Cloth::new(&mesh).ok_or("The previous cloth effect left no usable faces.")?;
                            &next
                        };
                        let positions = solver
                            .drape_with_colliders(settings, &colliders, ground, cancelled)
                            .ok_or("Cloth could not produce a stable preview. Try fewer steps or a smaller effect.")?;
                        cached.push(StagePreview { stage, positions: Arc::new(positions.clone()) });
                        mesh.replace_positions(positions);
                    }
                }
                if cancelled() {
                    return Err("Cloth preview cancelled.");
                }
                Ok(mesh)
            })();
            Response { cloth, preview, stages: cached }
        });
        self.worker = Some(Worker { generation: self.generation, stop, thread: Some(thread) });
    }

    fn can_apply(&self) -> bool {
        self.shown == self.generation
            && self.preview.is_some()
            && (!self.order.contains(&FilterMode::Pinch)
                || self.mode_settings(FilterMode::Pinch).amount == 0.0
                || (!self.picking_pinch && self.pinch_point.is_some()))
    }
}

impl Editor {
    fn cloth_supported(&mut self) -> bool {
        if !matches!(self.drag, Drag::None)
            || self.agent_input_busy()
            || self.job_blocks_active()
            || self.dyntopo
            || self.poly_edit.is_some()
            || self.retopo.is_some()
            || self.gizmo.is_some()
            || self.spheres.is_some()
            || self.tube.is_some()
            || self.curve.is_some()
            || self.oxymorph_preview_pair().is_some()
            || self.oxymorph_comparison().is_some()
            || self.primitive_edit.is_some()
            || self.extract_preview.is_some()
            || self.insert_preview.is_some()
            || self.part_placement.is_some()
        {
            self.status = "Finish the current tool and turn off Dynamic detail before using Cloth.".into();
            return false;
        }
        let Some(piece) = self.scene.try_active() else {
            self.status = "Select a mesh piece to use Cloth.".into();
            return false;
        };
        if !piece.visible || piece.link.is_some() || piece.multires.is_some() || piece.spheres.is_some() {
            self.status = "Cloth needs a visible, editable mesh without subdivision levels.".into();
            return false;
        }
        let limit = if self.cloth_dense { MAX_DENSE_TRIANGLES } else { MAX_TRIANGLES };
        if piece.mesh.triangle_count() > limit || piece.mesh.vertex_count() > limit * 2 {
            self.status = format!("Selected mesh must be {},{:03} triangles or less.", limit / 1_000, limit % 1_000);
            if !self.cloth_dense {
                self.status.push_str(" Tools > Allow dense cloth meshes raises the limit to 250,000.");
            }
            return false;
        }
        true
    }

    pub(crate) fn cloth_open(&mut self) {
        self.pointer_up();
        self.cloth_brush = false;
        self.cloth_cancel();
        if self.cloth_supported() {
            self.cloth = Some(Session::new(self, self.scene.active(), None));
            self.show_deform = false;
        }
    }

    pub(crate) fn cloth_toggle_dense(&mut self) {
        self.cloth_dense = !self.cloth_dense;
        self.status = if self.cloth_dense {
            "Dense cloth enabled for this session. Cloth accepts up to 250,000 triangles.".into()
        } else {
            "Cloth mesh limit restored to 24,000 triangles.".into()
        };
    }

    pub(crate) fn cloth_toggle_brush(&mut self) {
        self.cloth_cancel();
        self.cloth_brush = !self.cloth_brush;
        if self.cloth_brush {
            self.status = "Cloth Brush: drag on the mesh to pull folds. Mask the areas to pin.".into();
        } else {
            self.status = "Cloth Brush off.".into();
        }
    }

    pub(crate) fn cloth_picking_pinch(&self) -> bool {
        self.cloth.as_ref().is_some_and(|session| session.picking_pinch && session.matches(self))
    }

    pub(crate) fn cloth_pick_pinch_point(&mut self, pos: Vec2) -> bool {
        let (origin, direction) = self.camera.ray(self.canvas_local(pos), self.canvas_size());
        let Some(session) = &mut self.cloth else { return false };
        let visible = session.preview.as_ref().unwrap_or(&session.original);
        let Some(hit) = visible.raycast(origin, direction) else { return false };
        session.pinch_point = Some(hit.point);
        session.picking_pinch = false;
        session.changed();
        true
    }

    pub(crate) fn cloth_brush_down(&mut self, pos: Vec2) -> bool {
        if self.cloth.is_some() {
            return true;
        }
        let Some(hit) = self.surface_hit_at(pos) else { return false };
        let pull = Pull {
            seed: self.scene.active().mesh.triangles[hit.triangle as usize],
            center: hit.point,
            plane_normal: self.camera.forward(),
            radius: self.world_radius(hit.point, self.brush_radius_pt),
            displacement: Vec3::ZERO,
        };
        if self.cloth_supported() {
            self.cloth = Some(Session::new(self, self.scene.active(), Some(pull)));
            self.drag = Drag::ClothPull;
        }
        true
    }

    pub(crate) fn cloth_brush_move(&mut self, pos: Vec2) {
        let (origin, direction) = self.camera.ray(self.canvas_local(pos), self.canvas_size());
        let Some(session) = self.cloth.as_mut() else { return };
        let Some(pull) = &mut session.pull else { return };
        let facing = pull.plane_normal.dot(direction);
        if facing.abs() <= 1e-5 {
            return;
        }
        let target = origin + direction * ((pull.center - origin).dot(pull.plane_normal) / facing);
        let displacement = (target - pull.center).clamp_length_max(pull.radius * 3.0);
        if displacement.distance_squared(pull.displacement) > (pull.radius * 0.002).powi(2) {
            pull.displacement = displacement;
            session.changed();
        }
    }

    pub(crate) fn cloth_brush_end(&mut self, apply: bool) {
        self.drag = Drag::None;
        if apply
            && let Some(session) = &mut self.cloth
            && session.pull.is_some_and(|pull| pull.displacement.length_squared() > 0.0)
        {
            session.apply_when_ready = true;
            self.cloth_poll();
        } else {
            self.cloth_cancel();
        }
    }

    pub(crate) fn cloth_cancel(&mut self) {
        if let Some(session) = self.cloth.take() {
            self.status = if session.pull.is_some() || session.has_pending_effects() {
                "Cloth preview cancelled."
            } else {
                "Cloth Filter closed."
            }
            .into();
        }
        if matches!(self.drag, Drag::ClothPull) {
            self.drag = Drag::None;
        }
    }

    pub(crate) fn cloth_piece(&self) -> Option<u64> {
        let session = self.cloth.as_ref()?;
        (session.preview.is_some() && session.matches(self)).then_some(session.source.piece)
    }

    pub(crate) fn cloth_preview(&mut self) -> Option<&mut Mesh> {
        self.cloth.as_mut()?.preview.as_mut()
    }

    pub(crate) fn cloth_poll(&mut self) -> bool {
        let Some(session) = &self.cloth else { return false };
        if !session.matches(self) || self.dyntopo || self.scene.active().multires.is_some() {
            self.cloth_cancel();
            self.status = "Cloth preview cancelled because the source changed.".into();
            return false;
        }
        let session = self.cloth.as_mut().unwrap();
        if let Some(job) = session.worker.as_mut()
            && job.thread.as_ref().unwrap().is_finished()
        {
            // Join only a completed worker, leaving newer requested settings queued.
            let job = session.worker.take().unwrap();
            let generation = job.generation;
            let result = take_response(job);
            if let Ok(response) = result {
                session.cloth = response.cloth;
                if generation == session.generation || (session.pull.is_some() && response.preview.is_ok()) {
                    session.shown = generation;
                    match response.preview {
                        Ok(mesh) => {
                            session.stages = response.stages;
                            session.preview = Some(mesh);
                            session.error = None;
                        }
                        Err(message) => {
                            session.preview = None;
                            session.error = Some(message);
                        }
                    }
                }
            } else {
                session.shown = generation;
                session.error = Some("Cloth worker stopped unexpectedly.");
                session.preview = None;
            }
        }
        if session.apply_when_ready && session.shown == session.generation {
            if session.can_apply() {
                self.cloth_apply();
            } else {
                let error = session.error.unwrap_or("Cloth preview did not finish.");
                if session.pull.is_some() {
                    self.cloth_cancel();
                } else {
                    session.apply_when_ready = false;
                }
                self.status = error.into();
            }
            return false;
        }
        // A press without pointer movement needs no preview.
        if session.pull.is_none_or(|pull| pull.displacement != Vec3::ZERO || session.preview.is_some()) {
            session.kick();
        }
        session.worker.is_some()
    }

    fn cloth_set_colliders(&mut self, ids: &BTreeSet<u64>, base_colliders: bool) {
        let Some(session) = &self.cloth else { return };
        let colliders = self
            .scene
            .pieces
            .iter()
            .filter(|piece| ids.contains(&piece.id) && collider_candidate(piece, session.source.piece))
            .map(|piece| {
                let levels = collider_levels(piece);
                let same_level = session.base_colliders == base_colliders || levels.is_none();
                if same_level && let Some(collider) = session.colliders.iter().find(|(source, _)| source.matches(piece))
                {
                    return collider.clone();
                }
                let geometry = levels
                    .filter(|_| base_colliders)
                    .and_then(|levels| Collider::from_base_level(&piece.mesh, levels))
                    .unwrap_or_else(|| Collider::new(&piece.mesh));
                (Source::new(piece), Arc::new(geometry))
            })
            .collect();
        if let Some(session) = &mut self.cloth {
            session.colliders = colliders;
            session.stages.clear();
            session.base_colliders = base_colliders;
            session.changed();
        }
    }

    fn cloth_repeat(&mut self) {
        if self.cloth.as_ref().is_none_or(|s| !s.can_repeat() || !s.matches(self) || s.worker.is_some()) {
            return;
        }
        let session = self.cloth.as_mut().unwrap();
        session.order.clear();
        session.order.push(session.mode);
        session.changed();
        session.apply_when_ready = true;
    }

    fn cloth_apply(&mut self) {
        if self.cloth.as_ref().is_none_or(|s| !s.can_apply() || !s.matches(self)) {
            return;
        }
        let mut session = self.cloth.take().unwrap();
        let preview = session.preview.take().unwrap();
        let positions = &preview.positions;
        let label = if session.pull.is_some() { "Cloth Brush" } else { "Cloth Filter" };
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let moved: Vec<_> = piece
            .mesh
            .positions
            .iter()
            .zip(positions)
            .enumerate()
            .filter_map(|(v, (a, b))| (a != b).then_some(v as u32))
            .collect();
        if !moved.is_empty() {
            doc.history.begin(label, piece.id, &piece.mesh);
            let touched: BTreeSet<_> = moved.iter().map(|&v| piece.mesh.vertex_chunk(v)).collect();
            for chunk in touched {
                doc.history.touch(&piece.mesh, chunk);
            }
            if session.pull.is_some() {
                for &v in &moved {
                    piece.mesh.positions[v as usize] = positions[v as usize];
                }
                piece.mesh.update_after_move(&moved);
                piece.mesh.tighten_bounds();
            } else {
                piece.mesh.replace_positions(positions.clone());
                session.original = Arc::new(preview);
                session.cloth = None;
            }
            doc.history.commit();
            self.status = format!("{label} applied.");
        } else {
            self.status = format!("{label} made no change.");
        }
        if session.pull.is_none() {
            // Build the next pass's rest constraints from the committed shape.
            session.source = Source::new(piece);
            session.revision = doc.history.revision();
            session.order.clear();
            session.stages.clear();
            session.apply_when_ready = false;
            self.cloth = Some(session);
        }
    }
}

// Store cancellation in the Session; moving the handle out is only possible
// once the job has finished.
fn take_response(mut job: Worker) -> std::thread::Result<Response> {
    job.thread.take().unwrap().join()
}

fn collider_candidate(piece: &Piece, cloth: u64) -> bool {
    piece.id != cloth && piece.visible && piece.mesh.triangle_count() > 0
}

fn collider_levels(piece: &Piece) -> Option<&oxy_mesh::multires::Multires> {
    piece.multires.as_ref().filter(|levels| levels.active() > 0 && levels.is_bound_to(&piece.mesh))
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &Editor, canvas: egui::Rect) {
    let Some(session) = ed.cloth.as_ref().filter(|s| s.mode == FilterMode::Pinch && !s.picking_pinch && s.matches(ed))
    else {
        return;
    };
    if let Some(pos) = session.pinch_point.and_then(|point| crate::ui::project_point(ed, point)) {
        let painter = ui.painter().with_clip_rect(canvas);
        let color = ui.visuals().selection.stroke.color;
        painter.circle_filled(pos, 5.0, color);
        painter.circle_stroke(pos, 7.0, egui::Stroke::new(1.0, color));
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let busy = ed.cloth_poll();
    if busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    let Some(session) = ed.cloth.as_ref().filter(|s| s.pull.is_none()) else { return };
    let mut mode = session.mode;
    let mut settings = session.mode_settings(mode);
    let mut pick_point = false;
    let initial_colliders: BTreeSet<_> = session.colliders.iter().map(|(src, _)| src.piece).collect();
    let mut colliders = initial_colliders.clone();
    let mut base_colliders = session.base_colliders;
    let mut ground = session.ground;
    let mut ground_height = session.ground_height;
    let mut open = true;
    let mut apply = false;
    let repeat = session.can_repeat();
    let mut cancel = false;
    egui::Window::new("Cloth Filter (Beta)")
        .open(&mut open)
        .default_pos([ctx.content_rect().right() - 620.0, 120.0])
        .default_width(275.0)
        .show(ctx, |ui| {
            ui.label("Mask a region before opening the filter to pin it in place.");
            ui.horizontal(|ui| {
                ui.label("Mode");
                egui::ComboBox::from_id_salt("cloth_mode").selected_text(mode.label()).show_ui(ui, |ui| {
                    for choice in FilterMode::ALL {
                        ui.selectable_value(&mut mode, choice, choice.label()).on_hover_text(choice.hint());
                    }
                });
            });
            if mode != session.mode {
                settings = session.mode_settings(mode);
            }
            let strength = if mode == FilterMode::Gravity {
                egui::Slider::new(&mut settings.physics.gravity, -4.0..=4.0)
                    .min_decimals(2)
                    .max_decimals(3)
                    .text("Gravity")
            } else {
                egui::Slider::new(&mut settings.amount, -1.0..=1.0).text("Amount")
            };
            ui.add(strength).on_hover_text(mode.hint());
            if mode == FilterMode::Pinch {
                if session.picking_pinch || session.pinch_point.is_none() {
                    ui.label("Click the cloth to place the pinch point.");
                } else {
                    pick_point = ui.button("Move pinch point").clicked();
                }
            }
            ui.add(egui::Slider::new(&mut settings.physics.stretch, 0.0..=1.0).text("Stretch resistance"));
            ui.add(egui::Slider::new(&mut settings.physics.bend, 0.0..=1.0).text("Bend resistance"));
            ui.add(egui::Slider::new(&mut settings.physics.steps, 1..=80).text("Steps"));
            ui.checkbox(&mut settings.physics.preserve_size, "Preserve size")
                .on_hover_text("Resist changes in surface area and preserve enclosed volume on closed cloth.");
            ui.horizontal_wrapped(|ui| {
                ui.label("Colliders");
                let summary = match colliders.len() {
                    0 => "None".into(),
                    1 => colliders
                        .iter()
                        .next()
                        .and_then(|&id| ed.scene.get(id))
                        .map_or_else(|| "1 selected".into(), |p| p.name.clone()),
                    count => format!("{count} selected"),
                };
                egui::ComboBox::from_id_salt("cloth_colliders")
                    .selected_text(summary)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show_ui(ui, |ui| {
                        let mut any = false;
                        for piece in ed.scene.pieces.iter().filter(|p| collider_candidate(p, session.source.piece)) {
                            any = true;
                            let mut checked = colliders.contains(&piece.id);
                            if ui.push_id(piece.id, |ui| ui.checkbox(&mut checked, &piece.name)).inner.changed() {
                                if checked {
                                    colliders.insert(piece.id);
                                } else {
                                    colliders.remove(&piece.id);
                                }
                            }
                        }
                        if !any {
                            ui.label("No eligible pieces");
                        }
                    })
                    .response
                    .on_hover_text("Choose visible pieces. Dense colliders can increase preview time and memory.");
            });
            let pieces = || colliders.iter().filter_map(|&id| ed.scene.get(id));
            let offers_base = ed.scene.pieces.iter().any(|piece| {
                collider_candidate(piece, session.source.piece) && collider_levels(piece).is_some()
            });
            if offers_base {
                ui.checkbox(&mut base_colliders, "Use base levels for colliders")
                    .on_hover_text("Use the lowest subdivision level to speed up collision. The coarse surface may differ from the sculpt.");
            }
            let collider_triangles: usize = pieces().map(|piece| {
                collider_levels(piece)
                    .filter(|_| base_colliders)
                    .map_or_else(|| piece.mesh.triangle_count(), |levels| levels.triangle_count(0))
            }).sum();
            if collider_triangles >= DENSE_COLLIDER_WARNING_TRIANGLES {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("{collider_triangles} collider triangles. Previews may take longer and use more memory."),
                );
            }
            if base_colliders
                && collider_triangles < DENSE_COLLIDER_WARNING_TRIANGLES
                && pieces().any(|piece| collider_levels(piece).is_some())
            {
                ui.weak(format!("{collider_triangles} collider triangles"));
            }
            ui.horizontal(|ui| {
                ui.checkbox(&mut ground, "Ground plane");
                if ground {
                    ui.label("Height");
                    ui.add(egui::DragValue::new(&mut ground_height).speed(0.02));
                }
            });
            if mode != FilterMode::Pinch
                && session.mode_settings(FilterMode::Pinch).amount != 0.0
                && session.pinch_point.is_none()
            {
                ui.label("Switch to Pinch to place its point before applying.");
            }
            let active_modes: Vec<_> = session.active_stages().map(|stage| stage.mode.label()).collect();
            let order = if active_modes.is_empty() { "None".into() } else { active_modes.join(", ") };
            let order = format!("Effect order: {order}");
            ui.add(egui::Label::new(egui::RichText::new(&order).small()).truncate()).on_hover_text(order);
            if let Some(error) = session.error {
                ui.label(error);
            }
            ui.horizontal(|ui| {
                let (label, hint) = if repeat {
                    (format!("Repeat {}", session.mode.label()), "Apply this effect again to the committed shape.")
                } else {
                    ("Apply".into(), "Commit the preview as one undo step and keep the filter open.")
                };
                apply = ui.add_enabled(!busy && (repeat || session.can_apply()), egui::Button::new(label))
                    .on_hover_text(hint).clicked();
                cancel = ui.button(if session.has_pending_effects() { "Cancel" } else { "Close" }).clicked();
                if busy {
                    ui.spinner();
                }
            });
        });
    if cancel || !open {
        ed.cloth_cancel();
        return;
    }
    let session = ed.cloth.as_mut().unwrap();
    if session.mode != mode {
        session.select_mode(mode);
        ctx.request_repaint();
        apply = false;
    }
    if pick_point {
        session.picking_pinch = true;
        session.apply_when_ready = false;
        ctx.request_repaint();
        apply = false;
    }
    if session.mode_settings(mode) != settings {
        session.set_mode_settings(mode, settings);
        ctx.request_repaint();
        apply = false;
    }
    if session.ground != ground || session.ground_height != ground_height {
        session.ground = ground;
        session.ground_height = ground_height;
        session.stages.clear();
        session.changed();
        ctx.request_repaint();
        apply = false;
    }
    if colliders != initial_colliders || base_colliders != session.base_colliders {
        ed.cloth_set_colliders(&colliders, base_colliders);
        ctx.request_repaint();
        apply = false;
    }
    if apply {
        if repeat {
            ed.cloth_repeat();
        } else {
            ed.cloth_apply();
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_doc::Scene;

    fn sheet() -> Editor {
        let mut mesh = oxy_mesh::primitives::plane(12, 1.0);
        for (point, mask) in mesh.positions.iter().zip(&mut mesh.mask) {
            if point.x < -0.49 {
                *mask = 1.0;
            }
        }
        let mut ed = Editor::default();
        ed.scene = Scene::new(Piece::new("Sheet", mesh));
        ed
    }

    fn wait(ed: &mut Editor) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while ed.cloth_poll() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    }

    #[test]
    fn cloth_filter_sliders_stay_put_when_an_effect_activates() {
        let mut ed = sheet();
        ed.cloth_open();
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 640.0))),
            ..Default::default()
        };
        let draw = |ed: &mut Editor| {
            let mut frame = ctx.run_ui(input.clone(), |ui| window(ui.ctx(), ed));
            frame.textures_delta.clear();
            frame
        };
        let slider_positions = |ed: &mut Editor| {
            let frame = draw(ed);
            ["Gravity", "Stretch resistance", "Bend resistance"].map(|label| {
                frame
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == label => Some(text.pos.y),
                        _ => None,
                    })
                    .next_back()
                    .expect(label)
            })
        };
        let _ = draw(&mut ed);
        let session = ed.cloth.as_mut().unwrap();
        let mut settings = session.mode_settings(FilterMode::Gravity);
        settings.physics.gravity = 0.0;
        session.set_mode_settings(FilterMode::Gravity, settings);
        let idle = slider_positions(&mut ed);
        settings.physics.gravity = 0.07;
        ed.cloth.as_mut().unwrap().set_mode_settings(FilterMode::Gravity, settings);
        assert_eq!(slider_positions(&mut ed), idle);
    }

    #[test]
    fn cloth_filter_explains_the_selected_mesh_triangle_limit() {
        let mut ed = Editor::default();
        let mesh = oxy_mesh::primitives::plane(110, 1.0);
        ed.scene = Scene::new(Piece::new("Dense sheet", mesh));

        ed.cloth_open();

        assert!(ed.cloth.is_none());
        assert!(ed.status.starts_with("Selected mesh must be 24,000 triangles or less."));
        assert!(ed.status.contains("Tools > Allow dense cloth meshes"));
    }

    #[test]
    fn cloth_dense_override_drapes_a_256_division_plane() {
        let mut ed = Editor::default();
        let mut mesh = oxy_mesh::primitives::plane(256, 1.0);
        assert_eq!(mesh.triangle_count(), 131_072);
        for (position, mask) in mesh.positions.iter().zip(&mut mesh.mask) {
            if position.x <= -0.49 {
                *mask = 1.0;
            }
        }
        let rest = mesh.positions.clone();
        ed.scene = Scene::new(Piece::new("Dense sheet", mesh));
        let start = std::time::Instant::now();
        ed.cloth_toggle_dense();
        ed.cloth_open();
        let session = ed.cloth.as_mut().expect("dense mode opens a 131k triangle sheet");
        let mut gravity = session.mode_settings(FilterMode::Gravity);
        gravity.physics.steps = 4;
        session.set_mode_settings(FilterMode::Gravity, gravity);
        wait(&mut ed);
        let draped = &ed.cloth_preview().expect("dense preview completes").positions;
        assert!(rest.iter().zip(draped).any(|(a, b)| a.distance(*b) > 1e-5));
        assert!(rest.iter().zip(draped).all(|(a, b)| a.x > -0.49 || a == b));
        eprintln!("Dense Cloth Filter preview on 131,072 triangles with four steps: {:?}", start.elapsed());
        ed.cloth_cancel();
        ed.cloth_toggle_dense();
        ed.cloth_open();
        assert!(ed.cloth.is_none(), "turning dense mode off restores the default limit");
    }

    #[test]
    fn cloth_filter_previews_without_editing_then_applies_in_one_undo_step() {
        let mut ed = sheet();
        let rest = ed.scene.active().mesh.positions.clone();
        let revision = ed.history.revision();
        ed.cloth_open();
        wait(&mut ed);
        let before = ed.cloth_preview().unwrap().positions.clone();
        let session = ed.cloth.as_mut().unwrap();
        let mut gravity = session.mode_settings(FilterMode::Gravity);
        gravity.physics.preserve_size = true;
        session.set_mode_settings(FilterMode::Gravity, gravity);
        assert!(!session.can_apply());
        wait(&mut ed);
        let preview = ed.cloth_preview().unwrap().positions.clone();
        assert_ne!(preview, before);
        assert_ne!(preview, rest);
        assert_eq!(ed.scene.active().mesh.positions, rest);
        assert_eq!(ed.history.revision(), revision);
        ed.cloth_apply();
        assert_eq!(ed.scene.active().mesh.positions, preview);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, rest);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.positions, preview);
    }

    #[test]
    fn cloth_filter_repeats_the_selected_effect_on_each_committed_shape() {
        let mut ed = sheet();
        let rest = ed.scene.active().mesh.positions.clone();
        let mut plane = oxy_mesh::primitives::plane(1, 2.0);
        plane.replace_positions(plane.positions.iter().map(|&p| p - Vec3::Y * 0.8).collect());
        let support = Piece::new("Support", plane);
        let id = support.id;
        ed.scene.pieces.push(support);
        ed.cloth_open();
        ed.cloth_set_colliders(&BTreeSet::from([id]), false);
        let session = ed.cloth.as_mut().unwrap();
        session.ground = true;
        session.ground_height = -1.0;
        let mut gravity = session.mode_settings(FilterMode::Gravity);
        gravity.physics.steps = 12;
        session.set_mode_settings(FilterMode::Gravity, gravity);
        wait(&mut ed);

        ed.cloth_apply();
        let first = ed.scene.active().mesh.positions.clone();
        assert_ne!(first, rest);
        let session = ed.cloth.as_ref().expect("Apply keeps Cloth Filter open");
        assert!(session.can_repeat());
        assert!(session.mode_settings(session.mode) == gravity);
        assert!(session.ground && session.ground_height == -1.0);
        let collider = Arc::clone(&session.colliders[0].1);
        assert!(ed.cloth_preview().is_none(), "no unasked-for second pass after Apply");
        assert!(!ed.cloth_poll());

        let expected = Cloth::new(&ed.scene.active().mesh)
            .unwrap()
            .drape_with_colliders(gravity.physics, &[&collider], Some(-1.0), || false)
            .unwrap();
        ed.cloth_repeat();
        assert_eq!(ed.scene.active().mesh.positions, first, "Repeat runs on the worker");
        wait(&mut ed);
        let second = ed.scene.active().mesh.positions.clone();
        assert!(Arc::ptr_eq(&ed.cloth.as_ref().unwrap().colliders[0].1, &collider));
        assert_eq!(second, expected);
        assert_ne!(second, first);

        ed.cloth_repeat();
        ed.cloth_poll();
        ed.cloth_cancel();
        assert_eq!(ed.scene.active().mesh.positions, second);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, first);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, rest);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.positions, first);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.positions, second);
    }

    #[test]
    fn filter_modes_keep_their_settings_and_apply_the_stack_in_one_undo() {
        let mut ed = sheet();
        let rest = ed.scene.active().mesh.clone();
        let revision = ed.history.revision();
        ed.cloth_open();
        let session = ed.cloth.as_mut().unwrap();
        let mut gravity = session.mode_settings(FilterMode::Gravity);
        gravity.physics.gravity = 0.7;
        gravity.physics.steps = 16;
        session.set_mode_settings(FilterMode::Gravity, gravity);
        wait(&mut ed);
        let draped = ed.cloth_preview().unwrap().clone();

        let session = ed.cloth.as_mut().unwrap();
        let first = Arc::clone(&session.stages[0].positions);
        session.select_mode(FilterMode::Inflate);
        assert_eq!(session.mode_settings(FilterMode::Inflate).amount, 0.0);
        assert!(!ed.cloth_poll(), "viewing another mode keeps the current preview");
        assert_eq!(ed.cloth_preview().unwrap().positions, draped.positions);

        let mut inflate = ModeSettings { amount: 0.55, ..Default::default() };
        inflate.physics.steps = 19;
        ed.cloth.as_mut().unwrap().set_mode_settings(FilterMode::Inflate, inflate);
        wait(&mut ed);
        let preview = ed.cloth_preview().unwrap().positions.clone();
        let settings = ClothSettings { force: ClothForce::Inflate(inflate.amount), ..inflate.physics };
        let expected = Cloth::new(&draped).unwrap().drape(settings, || false).unwrap();
        assert_eq!(preview, expected);
        assert_ne!(preview, draped.positions);

        let session = ed.cloth.as_mut().unwrap();
        assert!(Arc::ptr_eq(&session.stages[0].positions, &first), "reused unchanged gravity stage");
        session.select_mode(FilterMode::Gravity);
        assert!(session.mode_settings(session.mode) == gravity);
        session.select_mode(FilterMode::Inflate);
        assert!(session.mode_settings(session.mode) == inflate);
        assert_eq!(ed.scene.active().mesh.positions, rest.positions);
        assert_eq!(ed.history.revision(), revision);

        ed.cloth_apply();
        assert_eq!(ed.scene.active().mesh.positions, preview);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, rest.positions);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.positions, preview);
    }

    #[test]
    fn pinch_waits_for_a_viewport_hit_before_preview_and_apply() {
        let mut ed = sheet();
        let rest = ed.scene.active().mesh.positions.clone();
        ed.canvas = [0.0, 0.0, 800.0, 600.0];
        ed.canvas_full = ed.canvas;
        ed.camera.pitch = 0.4;
        ed.cloth_open();
        let session = ed.cloth.as_mut().unwrap();
        let mut gravity = session.mode_settings(FilterMode::Gravity);
        gravity.physics.gravity = 0.0;
        session.set_mode_settings(FilterMode::Gravity, gravity);
        let pinch = ModeSettings { amount: 0.35, ..Default::default() };
        session.set_mode_settings(FilterMode::Pinch, pinch);
        session.select_mode(FilterMode::Pinch);

        assert!(!ed.cloth_poll());
        assert!(ed.cloth_preview().is_none());
        assert!(ed.cloth_picking_pinch());

        let point = Vec3::new(-0.25, 0.0, 0.1);
        ed.pointer = ed.camera.project(point, ed.canvas_size());
        ed.pointer_down(crate::editor::PointerButton::Primary);
        ed.pointer_up();
        let session = ed.cloth.as_ref().unwrap();
        assert!(!session.picking_pinch);
        assert!(session.pinch_point.unwrap().abs_diff_eq(point, 1e-4));
        wait(&mut ed);

        let preview = ed.cloth_preview().unwrap().positions.clone();
        assert_ne!(preview, rest);
        assert_eq!(ed.scene.active().mesh.positions, rest);
        ed.cloth_apply();
        assert_eq!(ed.scene.active().mesh.positions, preview);
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, rest);
    }

    #[test]
    fn cloth_preview_discards_a_stale_result_and_does_not_apply_across_tabs() {
        let mut ed = sheet();
        ed.cloth_open();
        ed.cloth_poll();
        let moved = ed.scene.active().mesh.positions.iter().map(|p| *p + Vec3::Y).collect();
        ed.scene.active_mut().mesh.replace_positions(moved);
        wait(&mut ed);
        assert!(ed.cloth.is_none());

        ed.cloth_open();
        ed.cloth_poll();
        let before = ed.scene.active().mesh.positions.clone();
        ed.add_tab("empty");
        wait(&mut ed);
        assert!(ed.cloth.is_none());
        ed.switch_tab(0);
        assert_eq!(ed.scene.active().mesh.positions, before);
    }

    #[test]
    fn filter_can_collide_at_the_base_level_while_showing_the_fine_level() {
        let mut ed = sheet();
        let cloth = &mut ed.scene.active_mut().mesh;
        cloth.mask.fill(0.0);
        cloth.replace_positions(cloth.positions.iter().map(|&p| p + Vec3::Y * 0.8).collect());
        let base = oxy_mesh::primitives::plane(1, 2.0);
        let mut levels = oxy_mesh::multires::Multires::new(&base);
        let mut fine = Mesh::from_data(levels.add_level_linear(&base));
        levels.bind(&fine);
        let positions = fine
            .positions
            .iter()
            .zip(fine.source_vertices())
            .map(|(&p, &id)| if (id as usize) < base.vertex_count() { p } else { p + Vec3::Y * 0.3 })
            .collect();
        fine.replace_positions(positions);
        let displayed = fine.positions.clone();
        let mut collider = Piece::new("Subdivided support", fine);
        collider.multires = Some(levels);
        let id = collider.id;
        ed.scene.pieces.push(collider);

        ed.cloth_open();
        let ids = BTreeSet::from([id]);
        ed.cloth_set_colliders(&ids, false);
        wait(&mut ed);
        let top = ed.cloth_preview().unwrap().positions.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        ed.cloth_set_colliders(&ids, true);
        wait(&mut ed);
        let low = ed.cloth_preview().unwrap().positions.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!(top > 0.15 && low < 0.01, "fine {top}, base {low}");
        let collider = ed.scene.get(id).unwrap();
        assert_eq!(collider.mesh.positions, displayed);
        assert_eq!(collider.multires.as_ref().unwrap().active(), 1);
    }

    #[test]
    fn changing_any_selected_collider_invalidates_the_preview() {
        let mut ed = sheet();
        ed.scene.pieces.push(Piece::new("Seat", oxy_mesh::primitives::plane(2, 1.0)));
        let dense = oxy_mesh::primitives::plane(80, 1.0);
        assert!(dense.triangle_count() > 8_000);
        ed.scene.pieces.push(Piece::new("Back", dense));
        let ids: BTreeSet<_> = ed.scene.pieces[1..].iter().map(|piece| piece.id).collect();
        let before = ed.scene.active().mesh.positions.clone();

        ed.cloth_open();
        ed.cloth_set_colliders(&ids, false);
        assert_eq!(ed.cloth.as_ref().unwrap().colliders.len(), 2);
        ed.cloth_poll();
        let moved = ed.scene.pieces[2].mesh.positions.iter().map(|p| *p + Vec3::Y).collect();
        ed.scene.pieces[2].mesh.replace_positions(moved);
        wait(&mut ed);

        assert!(ed.cloth.is_none());
        ed.cloth_apply();
        assert_eq!(ed.scene.active().mesh.positions, before);
    }

    #[test]
    fn cloth_brush_commits_only_the_latest_drag() {
        let mut ed = sheet();
        let rest = ed.scene.active().mesh.positions.clone();
        let hit = ed.scene.active().mesh.raycast(Vec3::Y, Vec3::NEG_Y).unwrap();
        let seed = ed.scene.active().mesh.triangles[hit.triangle as usize];
        let pull = Pull { seed, center: hit.point, plane_normal: Vec3::Z, radius: 0.4, displacement: Vec3::Y * 0.1 };
        ed.cloth = Some(Session::new(&ed, ed.scene.active(), Some(pull)));
        ed.cloth_poll();
        let session = ed.cloth.as_mut().unwrap();
        session.pull.as_mut().unwrap().displacement = Vec3::Y * 0.3;
        session.changed();
        ed.cloth_brush_end(true);
        wait(&mut ed);
        assert_eq!(
            Cloth::new(&sheet().scene.active().mesh)
                .unwrap()
                .pull(seed, hit.point, 0.4, Vec3::Y * 0.3, || false)
                .unwrap(),
            ed.scene.active().mesh.positions
        );
        ed.undo();
        assert_eq!(ed.scene.active().mesh.positions, rest);
    }
}
