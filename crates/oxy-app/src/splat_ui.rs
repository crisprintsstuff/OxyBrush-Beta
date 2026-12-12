//! Project controls for Gaussian scan references (RFC 0021).

use crate::editor::{Drag, Editor, JobResult};
use glam::{Quat, Vec3};
use oxy_doc::{
    Piece, Scene,
    splats::{SplatBinding, SplatPlacement, SplatReference},
};
use oxy_history::Step;
use oxy_mesh::{
    Aabb, Mesh,
    fur::topology_signature,
    splat::{BindingData, FREE_SPLAT, Gaussian, MAX_BIND_TRIANGLES, MAX_BIND_VERTICES, PosedGaussian},
};
use oxy_topo::splat_mesh::{self, Options, Source};
use rayon::prelude::*;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    thread::JoinHandle,
};

const MAX_FILE_BYTES: u64 = 384 * 1024 * 1024;

#[derive(Default)]
struct MeshProgress {
    cancelled: AtomicBool,
    percent: AtomicU8,
}

pub(crate) struct MeshTask(Arc<MeshProgress>);

impl MeshTask {
    pub(crate) fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    pub(crate) fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for MeshTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) fn start_mesh(ed: &mut Editor, options: Options) {
    let Some(scan) = ed.scene.splat_reference.clone() else { return };
    let placement = scan.placement;
    if !placement.valid() {
        ed.status = "Invalid scan placement".into();
        return;
    }
    let progress = Arc::new(MeshProgress::default());
    let task = MeshTask(Arc::clone(&progress));
    ed.start_job_with_scan("Converting Gaussian scan".into(), Vec::new(), Some(task), move || {
        let center = scan.bounds.center();
        let mesh = splat_mesh::make_mesh(
            Source { points: &scan.points, center, crop: scan.crop_bounds(placement), to_world: scan.to_world() },
            options,
            |percent| {
                progress.percent.store(percent, Ordering::Relaxed);
                !progress.cancelled.load(Ordering::Relaxed)
            },
        )?;
        Ok(JobResult::SplatMesh { scan, mesh })
    });
}

fn mesh_controls(ui: &mut egui::Ui, ed: &Editor, placement_pending: bool) -> Option<Options> {
    if let Some(task) = ed.job.as_ref().and_then(|job| job.splat_mesh.as_ref()) {
        if task.cancelled() {
            ui.label("Cancelling scan conversion…");
        } else {
            let percent = task.0.percent.load(Ordering::Relaxed) as f32;
            ui.add(egui::ProgressBar::new(percent / 100.0).show_percentage().desired_width(146.0));
            if ui.button("Cancel conversion").clicked() {
                task.cancel();
            }
        }
        return None;
    }
    let id = egui::Id::unique(("Make mesh settings", ed.id));
    let mut opts: Options = ui.ctx().data(|d| d.get_temp(id)).unwrap_or_default();
    let mut make = false;
    egui::CollapsingHeader::new("Make Mesh").show(ui, |ui| {
        ui.add(
            egui::Slider::new(&mut opts.resolution, splat_mesh::MIN_RESOLUTION..=splat_mesh::MAX_RESOLUTION)
                .text("Resolution"),
        )
        .on_hover_text("Grid cells across the longest side of the cropped scan.");
        ui.add(
            egui::Slider::new(&mut opts.density, splat_mesh::MIN_DENSITY..=splat_mesh::MAX_DENSITY)
                .logarithmic(true)
                .text("Density"),
        )
        .on_hover_text("Higher density leaves a tighter surface. Lower it to connect sparse areas.");
        ui.checkbox(&mut opts.keep_largest, "Keep largest part");
        make = ui
            .add_enabled(!placement_pending, egui::Button::new("Make mesh"))
            .on_disabled_hover_text("Apply the scan placement to use this crop.")
            .on_hover_text("Create a colored piece from the saved crop and placement.")
            .clicked();
    });
    ui.ctx().data_mut(|d| d.insert_temp(id, opts));
    make.then_some(opts)
}

pub(crate) fn load(path: &Path) -> Result<SplatReference, String> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Gaussian scan").to_owned();
    let file = std::fs::File::open(path).map_err(|err| format!("Could not open {name}. {err}"))?;
    let mut data = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data).map_err(|err| format!("Could not read {name}. {err}"))?;
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err("Gaussian PLY files can be up to 384 MiB.".into());
    }
    let points = oxy_io::read_splat_ply(&data)?;
    SplatReference::new(name, points).ok_or_else(|| "The file has no usable Gaussian splats.".into())
}

pub(crate) fn insert(ed: &mut Editor, doc_id: u64, splat: SplatReference) {
    let Some(doc) = ed.documents.iter_mut().find(|doc| doc.id == doc_id) else { return };
    if let Some(task) = doc.job.as_ref().and_then(|job| job.splat_mesh.as_ref()) {
        task.cancel();
    }
    let bounds = splat.world_bounds();
    let count = splat.points.len();
    let previous = doc.scene.splat_reference.replace(splat);
    doc.history.record("Import Gaussian scan", Step::SplatReference { previous });
    if doc.scene.pieces.is_empty() {
        doc.camera.frame(bounds);
    }
    ed.status = format!("Imported {count} Gaussian splats.");
}

fn draft_id(ed: &Editor) -> egui::Id {
    egui::Id::unique(("Gaussian scan placement", ed.id, ed.history.revision()))
}

fn placement(ctx: &egui::Context, ed: &Editor, splat: &SplatReference) -> SplatPlacement {
    if ed.show_references { ctx.data(|d| d.get_temp(draft_id(ed))).unwrap_or(splat.placement) } else { splat.placement }
}

/// A completed bind still has to match the scan and host it sampled.
pub(crate) struct BindResult {
    pub scan: SplatReference,
    pub binding: SplatBinding,
    pub edit: u64,
    pub anchored: usize,
}

pub(crate) fn start_bind(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        ed.status = "Another operation is still running".into();
        return;
    }
    ed.pointer_up();
    let Some(scan) = ed.scene.splat_reference.clone().filter(|s| s.binding.is_none()) else { return };
    let Some(piece) = ed.scene.try_active().filter(|p| p.link.is_none() && p.multires.is_none()) else {
        ed.status = "Select an editable mesh without subdivision levels.".into();
        return;
    };
    let mesh = &piece.mesh;
    if mesh.vertex_count() > MAX_BIND_VERTICES || mesh.triangle_count() > MAX_BIND_TRIANGLES {
        ed.status = "Choose a host with at most 250,000 vertices and 500,000 triangles.".into();
        return;
    }
    let (target, topology, edit) = (piece.id, mesh.topology_version(), mesh.edit_version());
    let rest = mesh.positions.clone();
    let triangles = mesh.triangles.clone();
    ed.start_job("Binding Gaussian scan".into(), Vec::new(), move || {
        let signature = topology_signature(rest.len(), &triangles);
        let data = oxy_topo::splat_bind::bind(
            &scan.points,
            scan.bounds.center(),
            scan.crop_bounds(scan.placement),
            scan.to_world(),
            rest,
            &triangles,
        )?;
        let anchored = data.anchors.iter().filter(|anchor| anchor.triangle != FREE_SPLAT).count();
        let binding = SplatBinding { target, signature, topology, data: data.into() };
        Ok(JobResult::SplatBind(Box::new(BindResult { scan, binding, edit, anchored })))
    });
}

pub(crate) fn target<'a>(scene: &'a Scene, binding: &SplatBinding) -> Option<&'a Piece> {
    scene
        .get(binding.target)
        .filter(|piece| binding.matches(&piece.mesh) && piece.link.is_none() && piece.multires.is_none())
}

pub(crate) fn restore_scan(ed: &mut Editor) {
    let Some(scan) = &mut ed.scene.splat_reference else { return };
    let previous = scan.binding.take();
    if previous.is_some() {
        ed.history.record("Restore original Gaussian scan", Step::SplatBinding { previous });
    }
}

/// Captures the exact source of a bake or remesh without copying its points.
pub(crate) struct BoundScan {
    scan: SplatReference,
    binding: SplatBinding,
    edit: u64,
}

impl BoundScan {
    pub(crate) fn capture(scene: &Scene, host: Option<u64>) -> Option<Self> {
        let scan = scene.splat_reference.as_ref()?;
        let binding = scan.binding.as_ref()?;
        if host.is_some_and(|id| id != binding.target) {
            return None;
        }
        let piece = target(scene, binding)?;
        Some(Self { scan: scan.clone(), binding: binding.clone(), edit: piece.mesh.edit_version() })
    }

    pub(crate) fn matches_host(&self, scene: &Scene) -> bool {
        target(scene, &self.binding).is_some_and(|piece| piece.mesh.edit_version() == self.edit)
    }

    pub(crate) fn matches_scan(&self, scan: &SplatReference) -> bool {
        Arc::ptr_eq(&self.scan.points, &scan.points)
            && scan.binding.as_ref().is_some_and(|binding| {
                binding.target == self.binding.target && Arc::ptr_eq(&self.binding.data, &binding.data)
            })
    }

    fn pose(&self, vertices: &[Vec3]) -> Vec<PosedGaussian> {
        self.binding.data.pose(&self.scan.points, self.scan.bounds.center(), self.scan.to_world(), vertices)
    }
}

fn gaussians_from_pose(pose: Vec<PosedGaussian>) -> Result<Vec<Gaussian>, &'static str> {
    pose.into_par_iter()
        .map(PosedGaussian::bake)
        .collect::<Option<_>>()
        .ok_or("The posed crop contains splats outside the supported range.")
}

/// A snapshot of exactly what the References panel was showing when export
/// was requested. The save dialog and file work can outlive the current tab.
pub(crate) struct ExportScan {
    scan: SplatReference,
    vertices: Option<Vec<Vec3>>,
}

impl ExportScan {
    pub(crate) fn capture(ctx: &egui::Context, ed: &Editor) -> Option<Self> {
        let mut scan = ed.scene.splat_reference.clone()?;
        scan.placement = placement(ctx, ed, &scan);
        let vertices = scan
            .binding
            .as_ref()
            .and_then(|binding| target(&ed.scene, binding))
            .map(|host| host.mesh.positions.clone());
        Some(Self { scan, vertices })
    }

    fn points(self) -> Result<Vec<Gaussian>, &'static str> {
        let scan = self.scan;
        let center = scan.bounds.center();
        let to_world = scan.to_world();
        if let (Some(vertices), Some(binding)) = (self.vertices, &scan.binding) {
            return gaussians_from_pose(binding.data.pose(&scan.points, center, to_world, &vertices));
        }
        let crop = scan.crop_bounds(scan.placement);
        let rotation = scan.placement.rotation();
        let scale = scan.placement.scale;
        let points = scan
            .points
            .par_iter()
            .filter_map(|point| {
                let local = point.center - center;
                crop.contains(local).then(|| Gaussian {
                    center: to_world.transform_point3(local),
                    radius: point.radius * scale,
                    rotation: (rotation * point.rotation).normalize(),
                    ..*point
                })
            })
            .collect();
        Ok(points)
    }

    pub(crate) fn save(self, path: PathBuf) -> Result<PathBuf, String> {
        let path = match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("ply") => path,
            Some(_) => return Err("Choose a .ply filename.".into()),
            None => {
                let with_extension = path.with_extension("ply");
                if with_extension.try_exists().map_err(|e| e.to_string())? {
                    return Err("That .ply already exists. Select it by name to replace it.".into());
                }
                with_extension
            }
        };
        let points = self.points()?;
        if points.is_empty() {
            return Err("The crop contains no splats.".into());
        }
        oxy_io::export_splat_ply(&points, &path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(path)
    }
}

pub(crate) struct BakeResult {
    pub source: BoundScan,
    pub baked: SplatReference,
}

pub(crate) fn start_bake(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        ed.status = "Another operation is still running".into();
        return;
    }
    ed.pointer_up();
    let Some(source) = BoundScan::capture(&ed.scene, None) else {
        ed.status = "Restore the bound host before baking the scan.".into();
        return;
    };
    let vertices = ed.scene.get(source.binding.target).unwrap().mesh.positions.clone();
    ed.start_job("Baking Gaussian crop".into(), Vec::new(), move || {
        let points = gaussians_from_pose(source.pose(&vertices))?;
        let baked =
            SplatReference::new(source.scan.name.clone(), points).ok_or("The posed crop has no usable splats.")?;
        Ok(JobResult::SplatBake(Box::new(BakeResult { source, baked })))
    });
}

pub(crate) struct RemeshRebind {
    pub source: BoundScan,
    pub result: Result<SplatBinding, &'static str>,
}

pub(crate) fn remeshed(source: Option<BoundScan>, before: &Mesh, mesh: Mesh) -> JobResult {
    let Some(source) = source else { return JobResult::Mesh(mesh) };
    let scan = Box::new(remesh_rebind(source, before, &mesh));
    JobResult::Remeshed { mesh, scan }
}

pub(crate) fn remesh_rebind(source: BoundScan, before: &Mesh, mesh: &Mesh) -> RemeshRebind {
    let result = oxy_topo::splat_bind::reattach(
        &source.binding.data,
        &source.pose(&before.positions),
        source.scan.points.len(),
        &mesh.positions,
        &mesh.triangles,
    )
    .map(|data| SplatBinding {
        target: source.binding.target,
        signature: topology_signature(mesh.vertex_count(), &mesh.triangles),
        topology: mesh.topology_version(),
        data: data.into(),
    });
    RemeshRebind { source, result }
}

pub(crate) fn install_remesh_binding(
    doc: &mut crate::document::Document,
    update: Option<RemeshRebind>,
    steps: &mut Vec<oxy_history::Step>,
) -> String {
    let Some(update) = update else { return String::new() };
    let Some(scan) = doc.scene.splat_reference.as_mut().filter(|scan| update.source.matches_scan(scan)) else {
        return String::new();
    };
    match update.result {
        Ok(binding) => {
            let previous = scan.binding.replace(binding);
            steps.push(oxy_history::Step::SplatBinding { previous });
            ". Scan binding carried over".into()
        }
        Err(reason) => format!(". Scan binding paused. {reason}"),
    }
}

struct PoseKey {
    points: Arc<[Gaussian]>,
    data: Arc<BindingData>,
    target: u64,
    edit: u64,
}

impl PoseKey {
    fn same_binding(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.data, &other.data) && self.same_reference(other)
    }

    fn same_reference(&self, other: &Self) -> bool {
        self.target == other.target && Arc::ptr_eq(&self.points, &other.points)
    }
}

type Pose = Arc<[PosedGaussian]>;

#[derive(Default)]
pub(crate) struct Preview {
    ready: Option<(PoseKey, Pose)>,
    worker: Option<(PoseKey, JoinHandle<Pose>)>,
}

impl Preview {
    pub(crate) fn pending(&self) -> bool {
        self.worker.is_some()
    }

    fn pose(&mut self, ed: &Editor, scan: &SplatReference) -> Option<Pose> {
        let Some((binding, piece)) = scan.binding.as_ref().and_then(|b| Some((b, target(&ed.scene, b)?))) else {
            self.ready = None;
            return None;
        };
        let key = PoseKey {
            points: Arc::clone(&scan.points),
            data: Arc::clone(&binding.data),
            target: binding.target,
            edit: piece.mesh.edit_version(),
        };
        if self.worker.as_ref().is_some_and(|(_, worker)| worker.is_finished()) {
            let (finished_key, worker) = self.worker.take().unwrap();
            if let Ok(pose) = worker.join()
                && finished_key.same_binding(&key)
                && finished_key.edit == key.edit
            {
                self.ready = Some((finished_key, pose));
            }
        }
        // A remesh installs a new binding at the old pose, so the last frame
        // still fits while the worker evaluates the new triangle map.
        let last = self.ready.as_ref().filter(|(done, _)| done.same_reference(&key));
        // Keep displaying the last pose while the brush runs. For a new edit
        // snapshot only the host positions, once after the pointer goes up.
        if self.worker.is_none()
            && matches!(ed.drag, Drag::None)
            && !last.is_some_and(|(done, _)| done.same_binding(&key) && done.edit == key.edit)
        {
            let points = Arc::clone(&scan.points);
            let data = Arc::clone(&binding.data);
            let current_positions = piece.mesh.positions.clone();
            let center = scan.bounds.center();
            let to_world = scan.to_world();
            let worker = std::thread::spawn(move || data.pose(&points, center, to_world, &current_positions).into());
            self.worker = Some((key, worker));
        }
        last.map(|(_, pose)| Arc::clone(pose))
    }

    pub(crate) fn view(&mut self, ctx: &egui::Context, ed: &Editor) -> Option<oxy_render::SplatView> {
        if self.worker.as_ref().is_some_and(|(_, w)| w.is_finished())
            && ed
                .scene
                .splat_reference
                .as_ref()
                .and_then(|scan| scan.binding.as_ref())
                .and_then(|b| target(&ed.scene, b))
                .is_none()
        {
            self.worker = None;
        }
        let Some(scan) = &ed.scene.splat_reference else {
            self.ready = None;
            return None;
        };
        let p = placement(ctx, ed, scan);
        let opacity = if p.visible { p.opacity } else { 0.0 };
        if opacity <= 0.0 && self.worker.as_ref().is_some_and(|(_, worker)| worker.is_finished()) {
            self.worker = None;
        }
        if opacity > 0.0
            && let Some(pose) = self.pose(ed, scan)
        {
            return Some(oxy_render::SplatView {
                points: Arc::clone(&scan.points),
                posed: Some(pose),
                source_center: Vec3::ZERO,
                center: Vec3::ZERO,
                crop: Aabb { min: Vec3::splat(-f32::MAX), max: Vec3::splat(f32::MAX) },
                rotation: Quat::IDENTITY,
                scale: 1.0,
                opacity,
            });
        }
        Some(oxy_render::SplatView {
            points: Arc::clone(&scan.points),
            posed: None,
            source_center: scan.bounds.center(),
            center: scan.bounds.center() + p.offset,
            crop: scan.crop_bounds(p),
            rotation: p.rotation(),
            scale: p.scale,
            opacity,
        })
    }
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor, action: &mut Option<crate::ui::UiAction>) {
    let Some(splat) = &ed.scene.splat_reference else { return };
    let saved_placement = splat.placement;
    let id = draft_id(ed);
    let mut p = placement(ui.ctx(), ed, splat);
    let mut apply = false;
    let mut remove = false;
    let mut frame = false;
    let mut make = None;
    let mut bind = false;
    let mut restore = false;
    let mut bake = false;
    egui::CollapsingHeader::new(&splat.name).id_salt("Gaussian scan").default_open(true).show(ui, |ui| {
        ui.label(format!("{} Gaussian splats", splat.points.len()));
        ui.horizontal(|ui| {
            ui.checkbox(&mut p.visible, "Visible");
            ui.add(egui::Slider::new(&mut p.opacity, 0.0..=1.0).text("Opacity"));
        });
        if ui
            .button("Export Gaussian PLY…")
            .on_hover_text("Save the current crop and pose with the scan's base color and opacity.")
            .clicked()
        {
            *action = Some(crate::ui::UiAction::ExportSplatReference);
        }
        ui.separator();
        if let Some(binding) = &splat.binding {
            let host = target(&ed.scene, binding);
            if let Some(piece) = host {
                ui.label(format!("Bound to {}", piece.name));
            } else {
                ui.label("Binding paused. Restore the host or Undo its topology change.");
            }
            ui.horizontal_wrapped(|ui| {
                frame = ui.button("Frame host").clicked();
                apply = ui.add_enabled(p != saved_placement, egui::Button::new("Apply")).clicked();
                bake = ui
                    .add_enabled(host.is_some() && ed.job.is_none(), egui::Button::new("Bake posed crop"))
                    .on_hover_text(
                        "Make the posed crop an unbound scan. Undo restores the full original scan and binding.",
                    )
                    .clicked();
                restore = ui.button("Restore original scan").clicked();
                remove = ui.button("Remove").clicked();
            });
            return;
        }
        make = mesh_controls(ui, ed, p != saved_placement);
        bind = ui
            .add_enabled(
                ed.scene.try_active().is_some() && ed.job.is_none() && p == saved_placement,
                egui::Button::new("Bind scan to active piece"),
            )
            .on_hover_text("Nearby splats follow the piece after each stroke.")
            .on_disabled_hover_text("Select a mesh and apply the scan placement.")
            .clicked();
        for (label, values, max) in
            [("Position", p.offset.as_mut(), 1e6), ("Rotation", p.rotation_degrees.as_mut(), 360.0)]
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(values) {
                    ui.add(egui::DragValue::new(value).speed(0.02).range(-max..=max).prefix(axis));
                }
            });
        }
        ui.add(egui::DragValue::new(&mut p.scale).speed(0.01).range(0.0001..=10_000.0).prefix("Scale "));
        for (label, values, range) in
            [("Crop size", p.crop.as_mut(), 0.0..=1.0), ("Crop offset", p.crop_offset.as_mut(), -1.0..=1.0)]
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(values) {
                    ui.add(egui::DragValue::new(value).speed(0.01).range(range.clone()).prefix(axis));
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            frame = ui.button("Frame scan").clicked();
            apply = ui.add_enabled(p != saved_placement, egui::Button::new("Apply")).clicked();
            if ui.add_enabled(p != saved_placement, egui::Button::new("Cancel")).clicked() {
                p = saved_placement;
            }
            remove = ui.button("Remove").clicked();
        });
    });
    if remove {
        if let Some(task) = ed.job.as_ref().and_then(|job| job.splat_mesh.as_ref()) {
            task.cancel();
        }
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
        let previous = ed.scene.splat_reference.take();
        ed.history.record("Remove Gaussian scan", Step::SplatReference { previous });
        return;
    }
    if restore {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
        restore_scan(ed);
        return;
    }
    if !p.valid() {
        return;
    }
    if frame {
        let bounds = if let Some(piece) = splat.binding.as_ref().and_then(|b| target(&ed.scene, b)) {
            piece.mesh.bounds()
        } else {
            let mut framed = splat.clone();
            framed.placement = p;
            framed.world_bounds()
        };
        ed.camera.frame(bounds);
    }
    if apply {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
        let splat = ed.scene.splat_reference.as_mut().unwrap();
        let previous = std::mem::replace(&mut splat.placement, p);
        ed.history.record("Place Gaussian scan", Step::SplatPlacement { previous });
    } else if p != saved_placement {
        ui.ctx().data_mut(|d| d.insert_temp(id, p));
    } else {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
    }
    if let Some(options) = make {
        start_mesh(ed, options);
    }
    if bind {
        start_bind(ed);
    }
    if bake {
        start_bake(ed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_scan_is_added_to_its_origin_project_and_undoes() {
        use glam::{Quat, Vec3};
        use oxy_mesh::splat::Gaussian;
        let mut editor = Editor::default();
        let doc = editor.id;
        editor.add_tab("empty");
        let cloud = SplatReference::new(
            "Scan".into(),
            vec![Gaussian {
                center: Vec3::ZERO,
                radius: Vec3::ONE,
                rotation: Quat::IDENTITY,
                color: Vec3::ONE,
                opacity: 0.6,
            }],
        )
        .unwrap();
        insert(&mut editor, doc, cloud);
        assert!(editor.scene.splat_reference.is_none());
        editor.switch_tab(0);
        assert!(editor.scene.splat_reference.is_some());
        editor.undo();
        assert!(editor.scene.splat_reference.is_none());
    }

    #[test]
    fn export_captures_the_visible_crop_and_unapplied_placement() {
        let mut ed = Editor::default();
        ed.show_references = true;
        let point = |x| Gaussian {
            center: Vec3::X * x,
            radius: Vec3::new(0.4, 0.2, 0.1),
            rotation: Quat::IDENTITY,
            color: Vec3::Z,
            opacity: 0.7,
        };
        ed.scene.splat_reference = SplatReference::new("Scan".into(), vec![point(0.0), point(2.0)]);
        let ctx = egui::Context::default();
        ctx.data_mut(|data| {
            data.insert_temp(
                draft_id(&ed),
                SplatPlacement {
                    crop: Vec3::splat(0.5),
                    crop_offset: Vec3::NEG_X,
                    offset: Vec3::Y,
                    rotation_degrees: Vec3::Z * 90.0,
                    scale: 2.0,
                    opacity: 0.2,
                    ..Default::default()
                },
            )
        });

        let export = ExportScan::capture(&ctx, &ed).unwrap();
        ed.scene.splat_reference = None;
        let points = export.points().unwrap();
        assert_eq!(points.len(), 1);
        assert!(points[0].center.abs_diff_eq(Vec3::new(1.0, -1.0, 0.0), 1e-6));
        assert!(points[0].radius.abs_diff_eq(Vec3::new(0.8, 0.4, 0.2), 1e-6));
        assert!((points[0].rotation * Vec3::X).abs_diff_eq(Vec3::Y, 1e-6));
        assert_eq!((points[0].color, points[0].opacity), (Vec3::Z, 0.7));
    }
}
