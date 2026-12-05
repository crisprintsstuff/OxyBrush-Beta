//! Non-destructive viewport fur on a piece's displayed surface.

use crate::editor::{Drag, Editor, JobResult};
use crate::instances::InstanceDraw;
use glam::{Mat4, Vec2, Vec3};
use oxy_doc::Piece;
use oxy_history::Step;
use oxy_mesh::fur::{Coat, Colors, CombSegment, LengthTool, MAX_LOCKS, MAX_ROOTS, Region, Settings};
use oxy_mesh::{Aabb, Mesh, RayHit};
use oxy_render::Camera;
use oxy_sculpt::BrushKind;
use oxy_topo::fur_bake;
use std::collections::HashMap;
use std::sync::Arc;

const STRAND_FLAG: u64 = 1 << 61;
const INSTANCE_FLAG: u64 = 1 << 63;
const MIN_PREVIEW_STRANDS: u32 = 256;
const DENSITY_THRESHOLDS: [f32; 3] = [2.0, 1.0, 0.5];

pub fn strand_host(id: u64) -> Option<u64> {
    (id >> 61 == 1).then_some(id & !STRAND_FLAG)
}

fn strand_mesh() -> Mesh {
    let mut points = Vec::new();
    for (height, half_width) in [(0.0f32, 0.50f32), (0.4, 0.39), (0.72, 0.22), (1.0, 0.015)] {
        let bend = 0.32 * height * height;
        points.push(Vec3::new(-half_width, height, bend));
        points.push(Vec3::new(half_width, height, bend));
    }
    let triangles = (0..6).step_by(2).flat_map(|i| [[i, i + 1, i + 2], [i + 1, i + 3, i + 2]]).collect();
    Mesh::new(points, triangles)
}

struct DrawCache {
    coat: Arc<Coat>,
    versions: [u64; 3],
    bound: bool,
    transforms: Arc<Vec<Mat4>>,
    generation: u64,
    roots: Aabb,
    // A pane keeps its previous tier to avoid flicker near a threshold.
    tiers: [usize; 2],
}

fn density_tier(spacing_px: f32, previous: usize) -> usize {
    DENSITY_THRESHOLDS
        .iter()
        .enumerate()
        .take_while(|&(tier, threshold)| spacing_px < threshold * if tier < previous { 1.1 } else { 0.9 })
        .count()
}

#[derive(Default)]
pub struct Preview {
    strand: Option<Mesh>,
    cache: HashMap<u64, DrawCache>,
    generation: u64,
}

impl Preview {
    pub fn strand_mut(&mut self) -> &mut Mesh {
        self.strand.get_or_insert_with(strand_mesh)
    }

    pub fn draws(&mut self, hosts: &[&Piece]) -> Vec<InstanceDraw> {
        self.cache.retain(|id, _| hosts.iter().any(|p| p.id == *id));
        let mut draws = Vec::new();
        for host in hosts {
            let Some(coat) = &host.fur else { continue };
            let versions = versions(&host.mesh);
            let old = self.cache.get(&host.id);
            if old.is_none_or(|cached| !Arc::ptr_eq(&cached.coat, coat) || cached.versions != versions) {
                let bound = old
                    .filter(|old| old.versions[0] == versions[0] && old.coat.topology == coat.topology)
                    .map_or_else(|| coat.fits(&host.mesh), |old| old.bound);
                let transforms = if bound { coat.transforms(&host.mesh) } else { Vec::new() };
                let roots = Aabb::from_points(transforms.iter().map(|m| m.w_axis.truncate()));
                let tiers = old.map_or([0; 2], |cached| cached.tiers);
                self.generation = self.generation.wrapping_add(1);
                self.cache.insert(
                    host.id,
                    DrawCache {
                        coat: Arc::clone(coat),
                        versions,
                        bound,
                        transforms: Arc::new(transforms),
                        generation: self.generation,
                        roots,
                        tiers,
                    },
                );
            }
            let cached = &self.cache[&host.id];
            if !cached.transforms.is_empty() {
                draws.push(InstanceDraw {
                    key: INSTANCE_FLAG | host.id,
                    host: host.id,
                    source: STRAND_FLAG | host.id,
                    transforms: Arc::clone(&cached.transforms),
                    generation: cached.generation,
                });
            }
        }
        draws
    }

    /// A still image uses its own pixel density without changing the live pane's LOD history.
    pub fn draw_limits(
        &mut self,
        pane: Option<usize>,
        camera: &Camera,
        height_px: f32,
    ) -> impl Iterator<Item = (u64, u32)> {
        let forward = camera.forward();
        self.cache.iter_mut().filter_map(move |(&host, cached)| {
            let count = cached.transforms.len() as u32;
            if count == 0 {
                return None;
            }
            let settings = cached.coat.settings;
            // Use the near side of the coat so a large foreground patch
            // retains detail even when the middle of the piece is distant.
            let radius = 0.5 * cached.roots.extent().length() + 1.4 * settings.length;
            let near = cached.roots.center() - forward * radius;
            let spacing_px = settings.spacing.max(2.0 * settings.width) / camera.world_per_pixel(near, height_px);
            let tier = density_tier(spacing_px, pane.map_or(0, |pane| cached.tiers[pane]));
            if let Some(pane) = pane {
                cached.tiers[pane] = tier;
            }
            // Scatter emits roots in a seeded, area-weighted order. Prefixes
            // of that order keep the same strands across zoom transitions.
            Some((INSTANCE_FLAG | host, count.div_ceil(1 << tier).max(MIN_PREVIEW_STRANDS).min(count)))
        })
    }
}

pub fn versions(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroomTarget {
    Comb(BrushKind),
    Brushes,
    Length(LengthTool),
    PickLock,
    Lock(usize),
}

impl GroomTarget {
    fn needs_guides(self) -> bool {
        matches!(self, Self::Comb(_) | Self::Brushes)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroomAction {
    Comb,
    Grab,
    Smooth,
    Pinch,
    Length(LengthTool),
    LayLock(usize),
}

const FUR_BRUSHES: [BrushKind; 3] = [BrushKind::Grab, BrushKind::Smooth, BrushKind::Pinch];

pub(crate) struct CombMode {
    piece: u64,
    topology: u64,
    coat_topology: u64,
    target: GroomTarget,
    length: f32,
}

pub struct CombStroke {
    piece: u64,
    before: Arc<Coat>,
    action: GroomAction,
    start: RayHit,
    last: Option<RayHit>,
    radius: f32,
    target_length: f32,
    changed: bool,
}

impl Editor {
    pub(crate) fn fur_comb_active(&self) -> bool {
        self.fur_comb.as_ref().is_some_and(|armed| {
            !self.texture_paint_active()
                && !matches!(armed.target, GroomTarget::Comb(brush) if brush != self.brush_kind)
                && self.poly_edit.is_none()
                && self.retopo.is_none()
                && self.spheres.is_none()
                && self.tube.is_none()
                && self.gizmo.is_none()
                && self.oxymorph_preview_pair().is_none()
                && self.scene.try_active().is_some_and(|piece| {
                    piece.id == armed.piece
                        && piece.visible
                        && piece.fur.as_ref().is_some_and(|coat| {
                            coat.topology == armed.coat_topology
                                && !matches!(armed.target, GroomTarget::Lock(index) if index >= coat.locks.len())
                        })
                        && piece.mesh.topology_version() == armed.topology
                        && piece.multires.is_none()
                        && piece.link.is_none()
                })
        })
    }

    pub(crate) fn fur_brushes_active(&self) -> bool {
        self.fur_comb_active() && self.fur_comb.as_ref().is_some_and(|mode| mode.target == GroomTarget::Brushes)
    }

    pub(crate) fn sync_fur_comb(&mut self) {
        if let Some(armed) = &self.fur_comb
            && (!self.fur_comb_active()
                || (armed.target.needs_guides()
                    && !self.job_blocks_active()
                    && self.scene.active().fur.as_ref().is_some_and(|coat| coat.groom.is_none())))
        {
            if matches!(self.drag, Drag::FurComb(_)) {
                self.finish_fur_comb(false);
            }
            self.fur_comb = None;
        }
    }

    pub(crate) fn toggle_fur_comb(&mut self) {
        self.toggle_groom_target(GroomTarget::Comb(self.brush_kind));
    }

    pub(crate) fn toggle_fur_brushes(&mut self) {
        self.toggle_groom_target(GroomTarget::Brushes);
        if self.fur_brushes_active() && !FUR_BRUSHES.contains(&self.brush_kind) {
            self.brush_kind = BrushKind::Grab;
        }
    }

    pub(crate) fn toggle_fur_length_tool(&mut self, tool: LengthTool) {
        self.toggle_groom_target(GroomTarget::Length(tool));
    }

    fn toggle_groom_target(&mut self, target: GroomTarget) {
        self.pointer_up();
        if self.fur_comb_active() && self.fur_comb.as_ref().is_some_and(|mode| mode.target == target) {
            self.fur_comb = None;
            self.status = "Done grooming fur".into();
            return;
        }
        let Some(piece) = self.scene.try_active() else { return };
        let Some(coat) = piece.fur.as_ref() else { return };
        if !piece.visible || piece.multires.is_some() || piece.link.is_some() || !coat.fits(&piece.mesh) {
            self.status = "Grow fur on the current surface before grooming".into();
            return;
        }
        let length = self
            .fur_comb
            .as_ref()
            .filter(|mode| mode.piece == piece.id)
            .map_or(coat.settings.length, |mode| mode.length);
        let mode = CombMode {
            piece: piece.id,
            topology: piece.mesh.topology_version(),
            coat_topology: coat.topology,
            target,
            length,
        };
        if !target.needs_guides() || coat.groom.is_some() {
            self.texture_paint = false;
            self.fur_comb = Some(mode);
            self.status = match target {
                GroomTarget::Comb(_) => "Drag on the surface to comb the coat",
                GroomTarget::Brushes => "Fur brush target active. Use Grab, Smooth, or Pinch to groom.",
                GroomTarget::Length(LengthTool::Scissors) => "Drag on the surface to trim strands",
                GroomTarget::Length(LengthTool::Razor) => "Drag on the surface to shave strands",
                GroomTarget::Length(LengthTool::Extend) => "Drag on the surface to lengthen strands",
                GroomTarget::PickLock => "Click the sculpt to collect strands inside the brush circle",
                GroomTarget::Lock(_) => "Drag on the surface to lay the selected lock",
            }
            .into();
            return;
        }
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            self.status = "Another operation is still running".into();
            return;
        }
        let coat = Arc::clone(coat);
        let (positions, normals, triangles) =
            (piece.mesh.positions.clone(), piece.mesh.normals.clone(), piece.mesh.triangles.clone());
        let source = versions(&piece.mesh);
        self.start_job("Prepare fur guides".into(), Vec::new(), move || {
            let groom = coat
                .bind_groom(&positions, &normals, &triangles)
                .ok_or_else(|| "The coat has no surface guides".to_owned())?;
            Ok(JobResult::FurGuides { groom, coat, source })
        });
        self.texture_paint = false;
        self.fur_comb = Some(mode);
    }

    pub(crate) fn toggle_fur_lock_picker(&mut self) {
        self.toggle_groom_target(GroomTarget::PickLock);
    }

    pub(crate) fn place_fur_lock(&mut self, pixel: Vec2) -> bool {
        if self.fur_comb.as_ref().is_none_or(|mode| mode.target != GroomTarget::PickLock) || self.job_blocks_active() {
            return false;
        }
        let Some(hit) = self.surface_hit_at(pixel) else { return false };
        let radius = self.fur_brush_radius(hit.point);
        let piece = self.scene.active_mut();
        let Some(before) = piece.fur.as_ref().cloned() else { return false };
        let mut coat = (*before).clone();
        let Some(index) = coat.add_lock(&piece.mesh, hit, radius) else {
            self.status = if coat.locks.len() == MAX_LOCKS {
                "This coat has reached its lock limit".into()
            } else {
                "No free, unmasked strands in the brush circle".into()
            };
            return true;
        };
        piece.fur = Some(Arc::new(coat));
        let piece = piece.id;
        self.history.record("Create fur lock", Step::Fur { piece, previous: Some(before) });
        self.toggle_groom_target(GroomTarget::Lock(index));
        true
    }

    fn remove_fur_lock(&mut self, index: usize) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active_mut() else { return };
        let Some(coat) = piece.fur.as_mut().filter(|coat| index < coat.locks.len()) else { return };
        let before = Arc::clone(coat);
        Arc::make_mut(&mut Arc::make_mut(coat).locks).remove(index);
        let piece = piece.id;
        self.fur_comb = None;
        self.history.record("Remove fur lock", Step::Fur { piece, previous: Some(before) });
        self.status = "Removed fur lock".into();
    }

    pub(crate) fn dab_fur_on_press(&mut self, pixel: Vec2) {
        if matches!(&self.drag, Drag::FurComb(stroke) if matches!(
            stroke.action, GroomAction::Smooth | GroomAction::Pinch | GroomAction::Length(_)
        )) {
            self.move_fur_comb(pixel);
        }
    }

    pub(crate) fn start_fur_comb(&mut self, pixel: Vec2) -> Option<CombStroke> {
        if self.job_blocks_active() || !self.pointer_in_canvas() {
            return None;
        }
        let mode = self.fur_comb.as_ref()?;
        let action = match mode.target {
            GroomTarget::Brushes => match (self.brush_kind, self.brush_roles().shift) {
                (_, true) | (BrushKind::Smooth, _) => GroomAction::Smooth,
                (BrushKind::Grab, _) => GroomAction::Grab,
                (BrushKind::Pinch, _) => GroomAction::Pinch,
                _ => {
                    self.status = "Choose Grab, Smooth, or Pinch while the fur brush target is active".into();
                    return None;
                }
            },
            GroomTarget::Comb(_) => GroomAction::Comb,
            GroomTarget::Length(tool) => GroomAction::Length(tool),
            GroomTarget::Lock(index) => GroomAction::LayLock(index),
            GroomTarget::PickLock => return None,
        };
        let piece = self.scene.try_active()?;
        let coat = piece.fur.as_ref()?;
        if mode.target.needs_guides() {
            coat.groom.as_ref()?;
        }
        let hit = self.surface_hit_at(pixel)?;
        Some(CombStroke {
            piece: piece.id,
            before: Arc::clone(coat),
            action,
            start: hit,
            last: Some(hit),
            radius: self.fur_brush_radius(hit.point),
            target_length: mode.length,
            changed: false,
        })
    }

    fn fur_brush_radius(&self, point: Vec3) -> f32 {
        if self.radius_on_model { self.brush_radius_world } else { self.world_radius(point, self.brush_radius_pt) }
    }

    pub(crate) fn move_fur_comb(&mut self, pixel: Vec2) {
        if !self.fur_comb_active() {
            self.finish_fur_comb(false);
            return;
        }
        let picking = self.pointer_in_canvas();
        let Drag::FurComb(stroke) = &self.drag else { return };
        let action = stroke.action;
        let anchored = matches!(action, GroomAction::Grab | GroomAction::LayLock(_));
        let (hit, radius) = if anchored {
            if !picking {
                return;
            }
            let forward = self.camera.forward();
            let (origin, direction) = self.camera.ray(self.canvas_local(pixel), self.canvas_size());
            let depth = (stroke.start.point - origin).dot(forward) / direction.dot(forward);
            if !depth.is_finite() {
                return;
            }
            let mut point = origin + direction * depth;
            if point.distance_squared(stroke.start.point) <= (stroke.radius * 1e-5).powi(2) {
                point = stroke.start.point;
            }
            (Some(RayHit { point, ..stroke.start }), stroke.radius)
        } else {
            let hit = picking.then(|| self.surface_hit_at(pixel)).flatten();
            (hit, hit.map_or(0.0, |hit| self.fur_brush_radius(hit.point)))
        };
        let strength = self.strength(match action {
            GroomAction::Comb | GroomAction::Length(_) | GroomAction::LayLock(_) => self.brush_kind,
            GroomAction::Grab => BrushKind::Grab,
            GroomAction::Smooth => BrushKind::Smooth,
            GroomAction::Pinch => BrushKind::Pinch,
        });
        let center = self.symmetry_center();
        let Drag::FurComb(stroke) = &mut self.drag else { return };
        let previous = std::mem::replace(&mut stroke.last, hit);
        let Some(hit) = hit else { return };
        let previous = if anchored {
            stroke.start
        } else {
            let Some(previous) = previous else { return };
            // A miss or a jump across the surface starts a new segment.
            if hit.point.distance(previous.point) > radius * 3.0 || previous.normal.dot(hit.normal) <= 0.0 {
                return;
            }
            previous
        };
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.get_mut(stroke.piece) else { return };
        let Some(coat) = piece.fur.as_mut() else { return };
        let segments: Vec<_> = doc
            .symmetry
            .transforms()
            .into_iter()
            .map(|matrix| CombSegment {
                from: center + matrix * (previous.point - center),
                to: center + matrix * (hit.point - center),
                normal: matrix * hit.normal,
            })
            .collect();
        let coat = Arc::make_mut(coat);
        stroke.changed |= match action {
            GroomAction::Comb => coat.comb_segments(&piece.mesh, &segments, radius, strength),
            GroomAction::Grab => {
                let Some(initial) = &stroke.before.groom else { return };
                coat.grab_guides(&piece.mesh, &segments, initial, radius, strength)
            }
            GroomAction::Smooth => coat.smooth_guides(&piece.mesh, &segments, radius, strength),
            GroomAction::Pinch => coat.pinch_guides(&piece.mesh, &segments, radius, strength),
            GroomAction::LayLock(index) => {
                let Some(lock) = stroke.before.locks.get(index) else { return };
                coat.lay_lock(&piece.mesh, index, lock.direction, hit.point - stroke.start.point, stroke.radius)
            }
            GroomAction::Length(tool) => {
                coat.edit_lengths(&piece.mesh, &segments, radius, strength, tool, stroke.target_length)
            }
        };
    }

    pub(crate) fn finish_fur_comb(&mut self, cancel: bool) {
        let Drag::FurComb(stroke) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        if !stroke.changed {
            return;
        }
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.get_mut(stroke.piece) else { return };
        if cancel {
            piece.fur = Some(stroke.before);
            self.status = "Groom stroke cancelled".into();
        } else if piece.fur.as_ref().is_some_and(|coat| {
            coat.groom != stroke.before.groom
                || coat.lengths != stroke.before.lengths
                || coat.locks != stroke.before.locks
        }) {
            let label = match stroke.action {
                GroomAction::Comb => "Comb fur",
                GroomAction::Grab => "Grab fur",
                GroomAction::Smooth => "Smooth fur",
                GroomAction::Pinch => "Pinch fur",
                GroomAction::LayLock(_) => "Lay fur lock",
                GroomAction::Length(LengthTool::Scissors) => "Trim fur",
                GroomAction::Length(LengthTool::Razor) => "Shave fur",
                GroomAction::Length(LengthTool::Extend) => "Extend fur",
            };
            doc.history.record(label, Step::Fur { piece: stroke.piece, previous: Some(stroke.before) });
            self.status = label.into();
        }
    }

    pub fn generate_fur(&mut self, settings: Settings) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        if piece.is_spheres() || piece.multires.is_some() || piece.link.is_some() || !settings.valid() {
            self.status = "Grow fur on a sculpt piece at a single subdivision level".into();
            return;
        }
        if let Some(old) = &piece.fur
            && old.settings != settings
            && old.settings.region == settings.region
            && old.settings.spacing == settings.spacing
            && old.settings.seed == settings.seed
            && old.fits(&piece.mesh)
        {
            let id = piece.id;
            let previous = Arc::clone(old);
            let mut resized = (**old).clone();
            resized.settings = settings;
            self.scene.active_mut().fur = Some(Arc::new(resized));
            self.history.record("Change fur dimensions", Step::Fur { piece: id, previous: Some(previous) });
            self.status = "Changed fur dimensions".into();
            return;
        }
        let mesh = piece.mesh.to_data();
        let source = versions(&piece.mesh);
        self.start_job("Grow fur coat".into(), Vec::new(), move || {
            let coat = Coat::generate(&mesh, settings);
            if coat.roots.is_empty() {
                return Err("The fur region has no visible surface".into());
            }
            Ok(JobResult::Fur { coat: Arc::new(coat), source, rebind: None })
        });
    }

    pub fn rebind_fur(&mut self) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        let Some(coat) = &piece.fur else { return };
        if piece.is_spheres() || piece.multires.is_some() || piece.link.is_some() || coat.fits(&piece.mesh) {
            return;
        }
        if coat.rebind_source.is_none() {
            self.status = "The paused coat has no saved surface to rebind from".into();
            return;
        }
        let source = versions(&piece.mesh);
        let mesh = piece.mesh.clone();
        let previous = Arc::clone(coat);
        self.start_job("Rebind fur coat".into(), Vec::new(), move || {
            let coat =
                previous.rebind(&mesh).ok_or("No strands could reach a nearby visible face in the coat's region")?;
            Ok(JobResult::Fur { coat: Arc::new(coat), source, rebind: Some(previous) })
        });
    }

    pub fn bake_fur(&mut self, options: fur_bake::Options) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active() else { return };
        let Some(coat) = &piece.fur else { return };
        if piece.is_spheres() || piece.multires.is_some() || piece.link.is_some() {
            self.status = "Bake fur on a sculpt piece at a single subdivision level".into();
            return;
        }
        let source = versions(&piece.mesh);
        let mesh = piece.mesh.clone();
        let coat = Arc::clone(coat);
        self.start_job("Bake fur for print".into(), Vec::new(), move || {
            let bake = fur_bake::bake(&mesh, &coat, options)?;
            Ok(JobResult::FurBake { bake: Box::new(bake), coat, source })
        });
    }

    pub(crate) fn set_fur_colors(&mut self, colors: Option<Colors>, new_edit: bool) {
        let Some(piece) = self.scene.try_active_mut() else { return };
        if piece.fur_colors == colors {
            return;
        }
        let previous = std::mem::replace(&mut piece.fur_colors, colors);
        let piece = piece.id;
        if new_edit {
            self.history.record("Change fur color", Step::FurColors { piece, previous });
        }
    }

    fn remove_fur(&mut self) {
        self.pointer_up();
        let Some(piece) = self.scene.try_active_mut() else { return };
        let id = piece.id;
        if let Some(previous) = piece.fur.take() {
            self.fur_comb = None;
            self.history.record("Remove fur coat", Step::Fur { piece: id, previous: Some(previous) });
            self.status = "Removed fur coat".into();
        }
    }
}

fn color_controls(ui: &mut egui::Ui, ed: &mut Editor, before: Option<Colors>, key: egui::Id) {
    let mut custom = before.is_some();
    let mut colors = before.unwrap_or(Colors::new([111, 70, 48], None));
    ui.strong("Coat color");
    ui.checkbox(&mut custom, "Custom color").on_hover_text("Give the fur a color independent of the piece material.");
    if custom {
        ui.horizontal(|ui| {
            ui.label(if colors.tip.is_some() { "Root color" } else { "Color" });
            ui.color_edit_button_srgb(&mut colors.root);
        });
        let mut gradient = colors.tip.is_some();
        if ui.checkbox(&mut gradient, "Separate tip color").changed() {
            colors.tip = gradient.then_some(colors.root);
        }
        if let Some(tip) = &mut colors.tip {
            ui.horizontal(|ui| {
                ui.label("Tip color");
                ui.color_edit_button_srgb(tip);
            });
            ui.add(egui::Slider::new(&mut colors.center, 0..=100).text("Gradient center").suffix("%"))
                .on_hover_text("Position of the midpoint between root and tip colors.");
            ui.add(egui::Slider::new(&mut colors.spread, 1..=100).text("Gradient spread").suffix("%"))
                .on_hover_text("Length of the transition between the two colors.");
        }
    }
    let value = custom.then_some(colors);
    let key = key.with("color_drag");
    let gesture = ui.ctx().dragged_id();
    if before != value {
        let revision = ed.history.revision();
        let prior = ui.data(|data| data.get_temp::<(egui::Id, u64, Option<Colors>)>(key));
        // A continuous picker drag updates the viewport but adds just one undo step.
        let first = gesture.is_none_or(|id| prior != Some((id, revision, before)));
        ed.set_fur_colors(value, first);
        if let Some(id) = gesture {
            let revision = ed.history.revision();
            ui.data_mut(|data| data.insert_temp(key, (id, revision, value)));
        }
    }
    if gesture.is_none() {
        ui.data_mut(|data| data.remove::<(egui::Id, u64, Option<Colors>)>(key));
    }
}

fn lock_controls(ui: &mut egui::Ui, ed: &mut Editor, can_groom: bool, active: Option<GroomTarget>) {
    let Some(coat) = ed.scene.try_active().and_then(|piece| piece.fur.as_ref().cloned()) else { return };
    ui.collapsing("Locks", |ui| {
        let picking = active == Some(GroomTarget::PickLock);
        let selected = active.and_then(|target| match target {
            GroomTarget::Lock(index) => Some(index),
            _ => None,
        });
        if ui
            .add_enabled(
                picking || (can_groom && coat.locks.len() < MAX_LOCKS),
                egui::Button::selectable(picking, "New lock"),
            )
            .clicked()
        {
            ed.toggle_fur_lock_picker();
        }
        if !coat.locks.is_empty() {
            ui.add_enabled_ui(can_groom, |ui| {
                egui::ComboBox::from_id_salt("fur_lock")
                    .selected_text(selected.map_or_else(|| "Choose lock".into(), |index| format!("Lock {}", index + 1)))
                    .show_ui(ui, |ui| {
                        for (index, lock) in coat.locks.iter().enumerate() {
                            let label = format!("Lock {} · {} strands", index + 1, lock.roots.len());
                            if ui.selectable_label(selected == Some(index), label).clicked() && selected != Some(index)
                            {
                                ed.toggle_groom_target(GroomTarget::Lock(index));
                            }
                        }
                    });
                if let Some(index) = selected
                    && ui.button("Remove lock").clicked()
                {
                    ed.remove_fur_lock(index);
                }
            });
        }
        if picking {
            ui.small("Set the brush size, then click on the sculpt to collect strands.");
        } else if selected.is_some() {
            ui.small("Drag on the surface to lay the lock. Press Esc when done.");
        }
    });
}

pub fn overlay(ui: &egui::Ui, ed: &Editor, canvas: egui::Rect) {
    if !ed.fur_comb_active() {
        return;
    }
    let Some(GroomTarget::Lock(index)) = ed.fur_comb.as_ref().map(|mode| mode.target) else { return };
    let piece = ed.scene.active();
    let Some([base, tip]) = piece.fur.as_ref().and_then(|coat| coat.lock_guide(&piece.mesh, index)) else { return };
    let (Some(base), Some(tip)) = (crate::ui::project_point(ed, base), crate::ui::project_point(ed, tip)) else {
        return;
    };
    let painter = ui.painter().with_clip_rect(canvas);
    let color = ui.visuals().selection.stroke.color;
    painter.line_segment([base, tip], (4.0, egui::Color32::BLACK));
    painter.line_segment([base, tip], (2.0, color));
    painter.circle_filled(base, 3.0, color);
    painter.circle_filled(tip, 4.0, color);
}

pub fn section(ui: &mut egui::Ui, ed: &mut Editor, busy: bool) {
    const VISIBLE_FACES: &str = "Visible faces";
    let Some(piece) = ed.scene.try_active() else { return };
    let stored = piece.fur.as_ref().map(|coat| coat.settings);
    let colors = piece.fur_colors;
    let editable = !piece.is_spheres() && piece.multires.is_none() && piece.link.is_none();
    if !editable && stored.is_none() {
        ui.label("Select a sculpt piece at a single subdivision level to grow fur.");
        return;
    }
    let span = piece.mesh.bounds().extent().max_element().max(0.001);
    let key = ui.scope_id().with(("fur_settings", ed.id, piece.id));
    let mut draft = ui
        .data_mut(|data| data.get_temp::<(Option<Settings>, Settings)>(key))
        .filter(|(original, _)| *original == stored)
        .map_or_else(|| stored.unwrap_or_else(|| Settings::for_span(span)), |(_, draft)| draft);
    let coat_needs_binding = piece.fur.as_ref().is_some_and(|coat| {
        if !editable {
            return true;
        }
        let topology = piece.mesh.topology_version();
        let binding = key.with("binding");
        ui.data_mut(|data| {
            if let Some((previous, version, fits)) = data.get_temp::<(u64, u64, bool)>(binding)
                && version == topology
                && previous == coat.topology
            {
                return !fits;
            }
            let fits = coat.fits(&piece.mesh);
            data.insert_temp(binding, (coat.topology, topology, fits));
            !fits
        })
    });
    let count = piece.fur.as_ref().map_or(0, |coat| coat.roots.len());
    let rebindable = coat_needs_binding && editable && piece.fur.as_ref().is_some_and(|c| c.rebind_source.is_some());
    if coat_needs_binding {
        ui.label(if rebindable {
            "The saved coat is paused. Rebind it to the current surface to keep its groom."
        } else {
            "The saved coat is paused until its surface is restored or you grow it again."
        });
    } else if count == MAX_ROOTS {
        ui.label(format!("{count} strands · coat limit"))
            .on_hover_text("Grow fur on a smaller region to concentrate density once the coat reaches its limit.");
    } else if stored.is_some() {
        ui.label(format!("{count} strands"));
    }
    if count > 0 {
        let brushes = ed.fur_brushes_active();
        let active = ed.fur_comb.as_ref().filter(|_| ed.fur_comb_active()).map(|mode| mode.target);
        let combing = matches!(active, Some(GroomTarget::Comb(_)));
        let can_groom = editable && !coat_needs_binding && !busy && ed.oxymorph_preview_pair().is_none();
        ui.strong("Grooming");
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(combing || can_groom, egui::Button::selectable(combing, "Comb")).clicked() {
                ed.toggle_fur_comb();
            }
            if ui.add_enabled(brushes || can_groom, egui::Button::selectable(brushes, "Sculpt fur")).clicked() {
                ed.toggle_fur_brushes();
            }
        });
        if brushes {
            ui.horizontal(|ui| {
                for brush in FUR_BRUSHES {
                    if ui.selectable_label(ed.brush_kind == brush, brush.label()).clicked() {
                        ed.pick_brush_from_key(brush);
                    }
                }
            });
            ui.small("Pinch draws strand tips inward. Hold Shift to smooth. Press Esc to return to sculpting.");
        } else if combing {
            ui.small("Drag on the surface to comb the fur. Press Esc when done.");
        }
        ui.strong("Length tools");
        ui.horizontal_wrapped(|ui| {
            for (tool, label, tip) in [
                (LengthTool::Scissors, "Scissors", "Trim the strands you brush to the target length."),
                (LengthTool::Razor, "Razor", "Gradually shave the strands you brush."),
                (LengthTool::Extend, "Extend", "Lengthen strands or regrow a shaved patch toward the target length."),
            ] {
                let selected = active == Some(GroomTarget::Length(tool));
                if ui
                    .add_enabled(selected || can_groom, egui::Button::selectable(selected, label))
                    .on_hover_text(tip)
                    .clicked()
                {
                    ed.toggle_fur_length_tool(tool);
                }
            }
        });
        if let Some(mode) = &mut ed.fur_comb
            && let GroomTarget::Length(tool) = mode.target
        {
            if tool != LengthTool::Razor {
                let maximum = stored.map_or(0.0, |settings| settings.length * 4.0).max(mode.length);
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut mode.length, 0.0..=maximum).text("Target length")));
            }
            ui.small("Drag on the surface. Press Esc when done.");
        }
        lock_controls(ui, ed, can_groom, active);
    }
    ui.separator();
    ui.strong("Growth settings");
    ui.add_enabled_ui(!busy && editable, |ui| {
        let selected = match draft.region {
            Region::Whole => VISIBLE_FACES,
            Region::Masked => "Masked",
            Region::Group(_) => "Face group",
        };
        egui::ComboBox::from_id_salt("fur_region")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut draft.region, Region::Whole, VISIBLE_FACES);
                ui.selectable_value(&mut draft.region, Region::Masked, "Masked");
                if ui.selectable_label(matches!(draft.region, Region::Group(_)), "Face group").clicked() {
                    draft.region = Region::Group(1);
                }
            })
            .response
            .on_hover_text("Each region respects faces hidden with the Visibility tools. Unhidden faces on the far side of the piece are eligible.");
        if let Region::Group(group) = &mut draft.region {
            ui.horizontal(|ui| {
                ui.label("Face group");
                ui.add(egui::DragValue::new(group));
            });
        }
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut draft.spacing, span * 0.001..=span * 0.15).logarithmic(true).text("Spacing"),
        ))
        .on_hover_text(format!("Grow fur again to apply spacing. Each coat supports up to {MAX_ROOTS} strands."));
        ui.add(crate::widgets::Bar(egui::Slider::new(&mut draft.length, span * 0.005..=span * 0.2).text("Length")));
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut draft.width, span * 0.0002..=span * 0.02).logarithmic(true).text("Width"),
        ));
        ui.horizontal(|ui| {
            ui.label("Seed");
            ui.add(egui::DragValue::new(&mut draft.seed));
        });
    });
    ui.horizontal_wrapped(|ui| {
        if rebindable && ui.add_enabled(!busy, egui::Button::new("Rebind coat")).clicked() {
            ed.rebind_fur();
        }
        if ui
            .add_enabled(!busy && editable, egui::Button::new("Grow fur"))
            .on_hover_text("Apply the growth settings to this piece. Use Extend in Length tools to regrow a patch.")
            .clicked()
        {
            ed.generate_fur(draft);
        }
        if stored.is_some() && ui.add_enabled(!busy, egui::Button::new("Remove coat")).clicked() {
            ed.remove_fur();
        }
    });
    ui.separator();
    ui.add_enabled_ui(!busy && editable, |ui| color_controls(ui, ed, colors, key));
    if stored.is_some() {
        ui.collapsing("Print bake", |ui| {
            ui.label("Creates a solid piece and hides the groomed source.");
            ui.add_enabled_ui(!busy && editable && !coat_needs_binding, |ui| {
                let bake_key = key.with("print_bake");
                let mut options = ui.data_mut(|data| {
                    data.get_temp::<fur_bake::Options>(bake_key).unwrap_or(fur_bake::Options {
                        diameter: span * 0.025,
                        resolution: fur_bake::DEFAULT_RESOLUTION,
                    })
                });
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut options.diameter, span * 0.005..=span * 0.12).text("Tuft diameter"),
                ))
                .on_hover_text("In scene units. The bake can thicken tufts to match its voxel resolution.");
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut options.resolution, fur_bake::RESOLUTION_RANGE).text("Resolution"),
                ));
                if ui.button("Bake for print").clicked() {
                    ed.bake_fur(options);
                }
                ui.data_mut(|data| data.insert_temp(bake_key, options));
            });
        });
    }
    ui.data_mut(|data| data.insert_temp(key, (stored, draft)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn density_thresholds_have_hysteresis() {
        assert_eq!(density_tier(2.3, 3), 0);
        assert_eq!(density_tier(2.0, 0), 0);
        assert_eq!(density_tier(1.7, 0), 1);
        assert_eq!(density_tier(2.0, 1), 1);
        assert_eq!(density_tier(0.8, 1), 2);
        assert_eq!(density_tier(0.4, 2), 3);
    }

    #[test]
    fn pane_density_reuses_the_full_coat_through_zoom_and_visibility_changes() {
        let mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        let mut host = Piece::new("Coat", mesh);
        let settings = Settings { spacing: 0.01, width: 0.001, length: 0.01, ..Settings::for_span(1.0) };
        host.fur = Some(Arc::new(Coat::generate(&host.mesh.to_data(), settings)));
        let mut preview = Preview::default();
        let full = preview.draws(&[&host]).pop().unwrap();
        let count = full.transforms.len() as u32;
        assert!(count > MIN_PREVIEW_STRANDS);
        for orthographic in [false, true] {
            let near = Camera { orthographic, ..Camera::default() };
            let far = Camera { distance: 40.0, ..near };
            for (pane, camera, expected) in [
                (0, &near, count),
                (1, &far, count.div_ceil(8).max(MIN_PREVIEW_STRANDS)),
                (0, &near, count),
                (1, &near, count),
            ] {
                assert_eq!(preview.draw_limits(Some(pane), camera, 600.0).next(), Some((full.key, expected)));
            }
        }
        let next = preview.draws(&[&host]).pop().unwrap();
        assert_eq!(next.generation, full.generation);
        assert!(Arc::ptr_eq(&next.transforms, &full.transforms));

        host.mesh.set_hidden(vec![true]);
        assert!(preview.draws(&[&host]).is_empty());
        assert!(preview.draw_limits(Some(0), &Camera::default(), 600.0).next().is_none());
        host.mesh.set_hidden(vec![false]);
        assert_eq!(preview.draws(&[&host])[0].transforms.as_slice(), full.transforms.as_slice());
    }
}
