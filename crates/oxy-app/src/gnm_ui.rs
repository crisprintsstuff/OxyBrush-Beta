//! A local, document-owned OxyForm preview. Workers never modify the scene.
mod anatomy;
pub(crate) mod library;
mod photo;
mod presets;
pub(crate) mod viewport;

use crate::editor::Editor;
use glam::Vec3;
use oxy_doc::gnm::{BodyPose, GnmRecipe, HeadPose};
use oxy_doc::{Piece, VertexOrigin};
use oxy_history::Step;
use oxy_io::gnm::{JointFrame, Shape};
use oxy_mesh::Mesh;
use oxy_render::Camera;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

type Reply<T> = Receiver<Result<T, String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Add,
    Photo,
    Install(library::Asset),
    ExportRig,
    Edit,
}

pub(crate) enum Session {
    Loading(Reply<Box<Draft>>),
    Ready(Box<Draft>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Body,
    Face,
    Identity,
    Expression,
    Pose,
}

#[derive(Clone)]
struct Frame {
    weights: Vec<f32>,
    pose: HeadPose,
    body: BodyPose,
}

type Preview = (Mesh, Vec<JointFrame>);

impl Frame {
    fn evaluate(&self, shape: &Shape, translation: Vec3) -> Result<Preview, String> {
        shape
            .evaluate_with_joints(&self.weights, translation, self.pose.degrees, &self.body.degrees)
            .map_err(|e| e.to_string())
    }
}

pub(crate) struct Draft {
    name: String,
    archive: [u8; 32],
    translation: Vec3,
    target: Option<Target>,
    copy: bool,
    shape: Arc<Shape>,
    mesh: Mesh,
    camera: Camera,
    weights: Vec<f32>,
    pose: HeadPose,
    body: BodyPose,
    joint: usize,
    joints: Vec<JointFrame>,
    show_rig: bool,
    reveal_joint: bool,
    ring_drag: Option<viewport::RingDrag>,
    cancelled_drag: bool,
    shown: Frame,
    pending: Option<(Frame, Reply<Preview>)>,
    page: Page,
    anatomy: Option<anatomy::Anatomy>,
    face: Option<anatomy::Anatomy>,
    identity_presets: presets::Panel,
    expression_presets: presets::Panel,
    pose_presets: presets::PosePanel,
    search: String,
    edited: bool,
}

pub(crate) fn preview(ed: &Editor) -> Option<&Mesh> {
    match ed.gnm.as_ref()? {
        Session::Ready(d) => Some(&d.mesh),
        _ => None,
    }
}

pub(crate) fn preview_mut(ed: &mut Editor) -> Option<&mut Mesh> {
    match ed.gnm.as_mut()? {
        Session::Ready(d) => Some(&mut d.mesh),
        _ => None,
    }
}

pub(crate) fn available(ed: &mut Editor) -> bool {
    if ed.gnm.is_some()
        || ed.job.is_some()
        || ed.sdf_draft.is_some()
        || ed.viewing_shot().is_some()
        || ed.preview_mesh_mut().is_some()
    {
        ed.status = "Finish the current preview or operation before starting OxyForm shape.".into();
        return false;
    }
    true
}

fn worker<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Reply<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}

fn poll<T>(rx: &Reply<T>) -> Result<Option<T>, String> {
    match rx.try_recv() {
        Ok(result) => result.map(Some),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err("OxyForm worker stopped".into()),
    }
}

pub(crate) fn editable(ed: &Editor) -> Option<u64> {
    let p = ed.scene.try_active()?;
    p.gnm_recipe.as_ref().map(|_| p.id)
}

pub(crate) fn target(ed: &Editor) -> Option<u64> {
    let Session::Ready(d) = ed.gnm.as_ref()? else { return None };
    d.target.as_ref().map(|t| t.id)
}

// A saved VMAP points to archive vertex numbers. The evaluated template and
// the reopened sculpt each have their own spatial ordering.
struct Target {
    id: u64,
    recipe: Box<GnmRecipe>,
    origin: Vec<u32>,
    baseline: Vec<Vec3>,
    order: Vec<usize>,
}

impl Target {
    fn bind(&mut self, generated: &Mesh) -> bool {
        let n = generated.vertex_count();
        if self.origin.len() != n {
            return false;
        }
        let mut inverse = vec![None; n];
        for (i, &v) in generated.source_vertices().iter().enumerate() {
            let Some(slot) = inverse.get_mut(v as usize) else { return false };
            *slot = Some(i);
        }
        for (&v, &position) in self.origin.iter().zip(&self.baseline) {
            let Some(i) = inverse.get_mut(v as usize).and_then(Option::take) else { return false };
            if generated.positions[i] != position {
                return false;
            }
            self.order.push(i);
        }
        true
    }

    fn current(&self, ed: &Editor) -> bool {
        ed.scene.get(self.id).is_some_and(|p| {
            eligible(ed, p)
                && p.gnm_recipe.as_ref() == Some(&self.recipe)
                && p.current_origin() == Some(self.origin.as_slice())
                && p.mesh.positions == self.baseline
        })
    }
}

fn eligible(ed: &Editor, p: &Piece) -> bool {
    p.visible
        && p.mesh.vertex_count() <= 40_000
        && p.sdf_model.is_none()
        && p.spheres.is_none()
        && crate::pieces_ops::has_no_dependent_edits(ed, p)
}

pub(crate) fn start(ed: &mut Editor, path: PathBuf) {
    load(ed, path, None, None);
}

pub(crate) fn edit(ed: &mut Editor, id: u64, path: PathBuf) {
    if editable(ed) != Some(id) {
        ed.status = "Select the original OxyForm piece again.".into();
        return;
    }
    load(ed, path, Some(id), None);
}

fn read_source(path: PathBuf, saved: Option<&GnmRecipe>) -> Result<(Shape, [u8; 32]), String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek};
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    const LIMIT: u64 = 128 * 1024 * 1024;
    if std::io::copy(&mut file.by_ref().take(LIMIT + 1), &mut digest).map_err(|e| e.to_string())? > LIMIT {
        return Err("GNM archive exceeds 128 MiB.".into());
    }
    let archive = digest.finalize().into();
    if saved.is_some_and(|r| r.archive != archive) {
        return Err("This file does not match the saved OxyForm shape. Choose the original NPZ.".into());
    }
    file.rewind().map_err(|e| e.to_string())?;
    Ok((Shape::read_file(file).map_err(|e| e.to_string())?, archive))
}

pub(crate) fn from_photo(ed: &mut Editor, image: PathBuf) {
    let Some(dir) = photo::directory() else {
        ed.status = "No local OxyForm folder available.".into();
        return;
    };
    load(ed, dir.join("gnm_head.npz"), None, Some((dir, image)));
}

fn load(ed: &mut Editor, path: PathBuf, id: Option<u64>, portrait: Option<(PathBuf, PathBuf)>) {
    if !available(ed) {
        return;
    }
    ed.pointer_up();
    ed.show_welcome = false;
    let scene = ed.scene.bounds();
    let camera = ed.camera;
    let piece = id.and_then(|id| ed.scene.get(id));
    let saved = piece.and_then(|p| p.gnm_recipe.clone());
    let mut target = piece.filter(|p| eligible(ed, p)).and_then(|p| {
        Some(Target {
            id: p.id,
            recipe: saved.clone()?,
            origin: p.current_origin()?.to_vec(),
            baseline: p.mesh.positions.clone(),
            order: Vec::new(),
        })
    });
    let loading = worker(move || {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let (shape, archive) = read_source(path, saved.as_deref())?;
        let weights = if let Some((dir, image)) = portrait {
            photo::predict(&dir, &image, archive)?
        } else {
            saved.as_ref().map_or_else(|| vec![0.; shape.channels().len()], |r| r.weights.clone())
        };
        let pose = saved.as_ref().map_or_else(HeadPose::default, |r| r.pose);
        let body = saved.as_ref().map_or_else(BodyPose::default, |r| r.body);
        let shown = Frame { weights: weights.clone(), pose, body };
        let beside_scene = || {
            if scene.is_empty() {
                return Vec3::ZERO;
            }
            let bounds = shape.template().bounds();
            Vec3::X * (scene.max.x - bounds.min.x + bounds.extent().x * 0.25)
        };
        let mut translation = saved.as_ref().map_or_else(beside_scene, |r| r.translation);
        let (mut mesh, mut joints) = shown.evaluate(&shape, translation)?;
        if target.as_mut().is_some_and(|t| !t.bind(&mesh)) {
            target = None;
        }
        let copy = saved.is_some() && target.is_none();
        if copy {
            translation = beside_scene();
            (mesh, joints) = shown.evaluate(&shape, translation)?;
        }
        let root = crate::plugins::app_data_dir();
        let (identity, expression) = shape.channels().split_at(shape.identity_count());
        let identity_presets = presets::Panel::new(root.as_deref(), archive, "identity", identity);
        let expression_presets = presets::Panel::new(root.as_deref(), archive, "expression", expression);
        let pose_presets = presets::PosePanel::new(root.as_deref(), archive, &shape);
        let face = anatomy::Anatomy::face(&shape, &weights);
        let anatomy = anatomy::Anatomy::new(&shape, &weights);
        Ok(Box::new(Draft {
            name,
            mesh,
            archive,
            translation,
            target,
            copy,
            camera,
            shape: Arc::new(shape),
            pose,
            body,
            joint: 0,
            joints,
            show_rig: true,
            reveal_joint: false,
            ring_drag: None,
            cancelled_drag: false,
            shown,
            weights,
            pending: None,
            page: if anatomy.is_some() { Page::Body } else { Page::Identity },
            anatomy,
            face,
            identity_presets,
            expression_presets,
            pose_presets,
            search: String::new(),
            edited: false,
        }))
    });
    ed.gnm = Some(Session::Loading(loading));
    ed.status = "Loading OxyForm controls…".into();
}

impl Draft {
    fn current(&self) -> bool {
        self.pending.is_none()
            && self.shown.weights == self.weights
            && self.shown.pose == self.pose
            && self.shown.body == self.body
    }

    fn update(&mut self) -> Result<(), String> {
        // Limit work to one in-flight mesh. Display completed frames during a
        // drag, then go straight to the most recent requested coefficients.
        if let Some((_, rx)) = &self.pending {
            let Some((mesh, joints)) = poll(rx)? else {
                return Ok(());
            };
            self.mesh = mesh;
            self.joints = joints;
            self.shown = self.pending.take().unwrap().0;
        }
        if !self.current() {
            let shape = Arc::clone(&self.shape);
            let translation = self.translation;
            let requested = Frame { weights: self.weights.clone(), pose: self.pose, body: self.body };
            let input = requested.clone();
            let rx = worker(move || input.evaluate(&shape, translation));
            self.pending = Some((requested, rx));
        }
        Ok(())
    }

    fn rotate_joint(&mut self, degrees: Vec3) {
        self.body.degrees[self.joint] = degrees.clamp_length_max(180.);
        if self.body.mirror
            && let Some(rig) = self.shape.body_rig()
            && let Some((other, paired)) = rig.mirrored(self.joint, self.body.degrees[self.joint])
        {
            self.body.degrees[other] = paired;
        }
    }

    fn body_controls(&mut self, ui: &mut egui::Ui, panel_height: f32) {
        let rig = self.shape.body_rig().unwrap();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Find joint").desired_width(164.));
            ui.checkbox(&mut self.edited, "Edited only");
        });
        let term = self.search.trim().to_ascii_lowercase().replace(' ', "_");
        let height = (ui.ctx().viewport_rect().height() * 0.2 - panel_height).clamp(60., 180.);
        egui::ScrollArea::vertical().id_salt("body_joints").max_height(height).show(ui, |ui| {
            let mut any = false;
            for (i, name) in rig.joint_names().iter().enumerate() {
                let changed = self.body.degrees[i] != Vec3::ZERO;
                if (self.edited && !changed) || !name.contains(&term) {
                    continue;
                }
                any = true;
                let mut label = name.replace('_', " ");
                if changed {
                    label.push_str("  •");
                }
                let row = ui.selectable_value(&mut self.joint, i, label);
                if self.reveal_joint && self.joint == i {
                    row.scroll_to_me(Some(egui::Align::Center));
                    self.reveal_joint = false;
                }
            }
            if !any {
                ui.weak("No matching joints.");
            }
        });
        ui.separator();
        let i = self.joint;
        ui.horizontal(|ui| {
            ui.strong(rig.joint_names()[i].replace('_', " "));
            if ui.add_enabled(self.body.degrees[i] != Vec3::ZERO, egui::Button::new("Reset joint")).clicked() {
                self.body.degrees[i] = Vec3::ZERO;
            }
        });
        ui.checkbox(&mut self.body.mirror, "Mirror edits")
            .on_hover_text("Mirror slider changes to the opposite side. Reset joint only clears this joint.");
        if self.body.mirror
            && let Some((other, _)) = rig.mirrored(i, Vec3::ZERO)
        {
            ui.weak(format!("Also moves {}", rig.joint_names()[other].replace('_', " ")));
        }
        let mut degrees = self.body.degrees[i];
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 115.).clamp(70., 170.);
            for (axis, label) in ["Bend X", "Bend Y", "Twist Z"].into_iter().enumerate() {
                let slider = egui::Slider::new(&mut degrees[axis], -180.0..=180.0);
                ui.add(slider.clamping(egui::SliderClamping::Edits).suffix("°").text(label).max_decimals(2))
                    .on_hover_text("Local rotation vector. Total rotation is limited to 180°.");
            }
        });
        if degrees != self.body.degrees[i] {
            self.rotate_joint(degrees);
        }
        ui.horizontal(|ui| {
            if ui.button("Reset pose").clicked() {
                self.body.degrees.fill(Vec3::ZERO);
            }
            if !self.current() {
                ui.spinner();
            }
        });
    }

    fn pose_controls(&mut self, ui: &mut egui::Ui, panel_height: f32) {
        ui.checkbox(&mut self.show_rig, "Viewport joints")
            .on_hover_text("Pick a joint and drag a ring. Shift snaps. Escape cancels the drag.");
        if self.shape.body_rig().is_some() {
            self.body_controls(ui, panel_height);
            return;
        }
        let pose = &mut self.pose;
        let selected = &mut self.joint;
        let linked = pose.linked;
        let mut joint = |ui: &mut egui::Ui, index: usize, name: &str, angles: &mut Vec3| {
            let limit = viewport::head_limit(index);
            ui.push_id(name, |ui| {
                ui.horizontal(|ui| {
                    let active = *selected == index || (linked && index == 2 && *selected == 3);
                    if ui.selectable_label(active, name).clicked() {
                        *selected = index;
                    }
                    if ui.add_enabled(*angles != Vec3::ZERO, egui::Button::new("Reset")).clicked() {
                        *selected = index;
                        *angles = Vec3::ZERO;
                    }
                });
                for (axis, label) in ["Pitch", "Yaw", "Roll"].into_iter().enumerate() {
                    ui.spacing_mut().slider_width = (ui.available_width() - 115.).clamp(70., 170.);
                    let slider = egui::Slider::new(&mut angles[axis], -limit..=limit);
                    if ui
                        .add(slider.clamping(egui::SliderClamping::Edits).suffix("°").text(label).max_decimals(2))
                        .changed()
                    {
                        *selected = index;
                    }
                }
            });
        };
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().viewport_rect().height() * 0.5 - panel_height).max(110.))
            .show(ui, |ui| {
                joint(ui, 0, "Neck", &mut pose.degrees[0]);
                joint(ui, 1, "Head", &mut pose.degrees[1]);
                ui.separator();
                ui.checkbox(&mut pose.linked, "Link gaze").on_hover_text("Link both eyes to the left eye.");
                if pose.linked {
                    joint(ui, 2, "Both eyes", &mut pose.degrees[2]);
                    pose.degrees[3] = pose.degrees[2];
                } else {
                    joint(ui, 2, "Left eye", &mut pose.degrees[2]);
                    joint(ui, 3, "Right eye", &mut pose.degrees[3]);
                }
            });
        ui.horizontal(|ui| {
            if ui.button("Reset pose").clicked() {
                *pose = HeadPose::default();
            }
            if self.pending.is_some() {
                ui.spinner();
            }
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.strong(&self.name);
        if self.copy {
            ui.label("The original has other edits. Add a separate copy.");
        } else if self.target.is_some() {
            ui.weak("Update keeps this piece and its saved controls.");
        } else {
            ui.weak("Keep the NPZ to edit saved controls later.");
        }
        ui.horizontal_wrapped(|ui| {
            let previous = self.page;
            if self.anatomy.is_some() {
                ui.selectable_value(&mut self.page, Page::Body, "Body");
            }
            if self.face.is_some() && ui.selectable_value(&mut self.page, Page::Face, "Face").changed() {
                self.face = anatomy::Anatomy::face(&self.shape, &self.weights);
                if self.face.is_none() {
                    self.page = Page::Identity;
                }
            }
            ui.selectable_value(&mut self.page, Page::Identity, "Identity");
            ui.selectable_value(&mut self.page, Page::Expression, "Expression");
            if self.shape.supports_head_pose() || self.shape.body_rig().is_some() {
                ui.selectable_value(&mut self.page, Page::Pose, "Pose");
            }
            if self.page != previous {
                self.search.clear();
            }
        });
        if let Some(anatomy) = match self.page {
            Page::Body => self.anatomy.as_mut(),
            Page::Face => self.face.as_mut(),
            _ => None,
        } {
            ui.weak(if self.page == Page::Body {
                "Height is estimated in the standing pose."
            } else {
                "Changes from neutral in millimetres."
            });
            anatomy.sync_if_needed(&self.weights);
            if anatomy.show(ui, self.shape.channels(), &mut self.weights) {
                self.identity_presets.end_blend();
            }
            if !self.current() {
                ui.spinner();
            }
            return;
        }
        if self.page == Page::Pose {
            let panel = ui.push_id(Page::Pose, |ui| {
                ui.collapsing("Pose presets", |ui| {
                    self.pose_presets.show(ui, &self.shape, &mut self.pose, &mut self.body);
                })
            });
            let before = (self.pose, self.body.degrees);
            self.pose_controls(ui, panel.response.rect.height());
            if before != (self.pose, self.body.degrees) {
                self.pose_presets.end_blend();
            }
            return;
        }
        let channels = self.shape.channels();
        let split = self.shape.identity_count();
        let (panel, range) = if self.page == Page::Expression {
            (&mut self.expression_presets, split..channels.len())
        } else {
            (&mut self.identity_presets, 0..split)
        };
        let header = ui.push_id(self.page, |ui| {
            ui.collapsing("Presets", |ui| {
                panel.show(ui, &channels[range.clone()], &mut self.weights[range.clone()]);
            })
        });
        let panel_height = header.response.rect.height();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Find a control").desired_width(176.0));
            ui.checkbox(&mut self.edited, "Edited only");
        });
        let term = self.search.trim().to_ascii_lowercase().replace(' ', "_");
        let indices: Vec<_> =
            range.filter(|&i| (!self.edited || self.weights[i] != 0.) && channels[i].name.contains(&term)).collect();
        if indices.is_empty() {
            ui.weak("No matching controls.");
        }
        egui::ScrollArea::vertical()
            .id_salt(("gnm", self.page))
            .max_height((ui.ctx().viewport_rect().height() * 0.45 - panel_height).max(96.))
            .show_rows(ui, 48., indices.len(), |ui, rows| {
                for row in rows {
                    let i = indices[row];
                    let channel = &channels[i];
                    ui.push_id(i, |ui| {
                        ui.set_min_height(48.);
                        ui.label(channel.name.replace('_', " "));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().slider_width = 154.;
                            // Display precision must not round a loaded or mixed
                            // coefficient just because its row scrolled into view.
                            let slider = egui::Slider::new(&mut self.weights[i], channel.range.clone())
                                .clamping(egui::SliderClamping::Edits)
                                .max_decimals(4);
                            if ui.add(slider).changed() {
                                // A skeletal limit can fall between two slider steps.
                                self.weights[i] = self.weights[i].clamp(*channel.range.start(), *channel.range.end());
                                panel.end_blend();
                            }
                            if ui.add_enabled(self.weights[i] != 0., egui::Button::new("Reset")).clicked() {
                                panel.end_blend();
                                self.weights[i] = 0.;
                            }
                        });
                    });
                }
            });
        ui.horizontal(|ui| {
            let count = self.weights.iter().filter(|&&x| x != 0.).count();
            let edited = count > 0 || self.pose != HeadPose::default() || self.body != BodyPose::default();
            if ui.add_enabled(edited, egui::Button::new("Reset all")).clicked() {
                self.body = BodyPose::default();
                self.identity_presets.end_blend();
                self.expression_presets.end_blend();
                self.pose_presets.end_blend();
                self.weights.fill(0.);
                self.pose = HeadPose::default();
            }
            ui.weak(format!("{count} edited"));
            if !self.current() {
                ui.spinner();
            }
        });
    }
}

pub(crate) fn update(ed: &mut Editor) -> Result<(), String> {
    let Some(session) = ed.gnm.as_mut() else { return Ok(()) };
    match session {
        Session::Loading(rx) => {
            if let Some(draft) = poll(rx)? {
                let bounds = draft.mesh.bounds();
                *session = Session::Ready(draft);
                ed.orbit_pivot = None;
                ed.camera.frame(bounds);
                ed.status = "Adjust the OxyForm preview, then apply or cancel.".into();
            }
        }
        Session::Ready(d) => d.update()?,
    }
    Ok(())
}

pub(crate) fn cancel(ed: &mut Editor) {
    if let Some(session) = ed.gnm.take() {
        if let Session::Ready(d) = session {
            ed.camera = d.camera;
            ed.orbit_pivot = None;
        }
        ed.status = "OxyForm preview discarded".into();
    }
}

pub(crate) fn apply(ed: &mut Editor) {
    if ed.job.is_some() || !ready(ed) {
        return;
    }
    ed.pointer_up();
    let Some(Session::Ready(d)) = ed.gnm.take() else { return };
    let recipe =
        GnmRecipe { archive: d.archive, translation: d.translation, weights: d.weights, pose: d.pose, body: d.body };
    let recipe = Box::new(recipe);
    if let Some(t) = d.target {
        if !t.current(ed) {
            ed.camera = d.camera;
            ed.status = "OxyForm piece changed during preview. Reopen Edit OxyForm shape to try again.".into();
            return;
        }
        if recipe == t.recipe {
            ed.status = "OxyForm controls unchanged".into();
            return;
        }
        let piece = ed.scene.get_mut(t.id).unwrap();
        let previous = piece.mesh.clone();
        for (position, &i) in piece.mesh.positions.iter_mut().zip(&t.order) {
            *position = d.mesh.positions[i];
        }
        piece.mesh.refresh_positions();
        let old = piece.gnm_recipe.replace(recipe);
        ed.history.record_compound(
            "Update OxyForm shape",
            vec![
                Step::Topology { piece: t.id, previous, previous_multires: None },
                Step::GnmRecipe { piece: t.id, previous: old },
            ],
        );
        ed.status = "Updated OxyForm shape".into();
    } else {
        let name = ed.scene.unique_name(&d.name);
        let mut piece = Piece::new(name.clone(), d.mesh);
        piece.origin = Some(VertexOrigin {
            topology_version: piece.mesh.topology_version(),
            map: piece.mesh.source_vertices().to_vec(),
        });
        piece.gnm_recipe = Some(recipe);
        ed.add_piece(piece, "OxyForm shape");
        ed.status = format!("Added {name}");
    }
}

/// Return true only when this frame has a full inspector. Narrow views
/// and hidden panels keep the floating editor, including the pending job.
pub(crate) fn dock(ui: &mut egui::Ui, ed: &mut Editor) -> bool {
    if ed.workspace.selected != crate::workspace::Workspace::Gnm
        || ed.workspace.addon().is_some()
        || !ed.show_panels
        || !ed.show_inspector
        || ui.available_width() < 680.
    {
        return false;
    }
    let max = (ui.available_width() - 360.).min(480.);
    egui::Panel::left("gnm_inspector").resizable(true).size_range(320.0..=max).default_size(344.0_f32.min(max)).show(
        ui,
        |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.heading("OxyForm");
                ui.weak("Powered by Google GNM");
                ui.separator();
                if ed.gnm.is_some() {
                    show(&ui.ctx().clone(), ed, Some(ui));
                } else {
                    start_panel(ui, ed);
                }
            });
        },
    );
    true
}

fn start_panel(ui: &mut egui::Ui, ed: &mut Editor) {
    let idle = ed.job.is_none();
    if let Some(piece) = ed.scene.try_active()
        && let Some(recipe) = &piece.gnm_recipe
    {
        ui.strong(&piece.name);
        let changed = recipe.weights.iter().filter(|&&w| w != 0.).count();
        ui.label(format!("Adjusted sliders  {changed} / {}", recipe.weights.len()));
        if recipe.pose.degrees.iter().any(|&d| d != Vec3::ZERO) {
            ui.label("Saved head pose");
        }
        let posed = recipe.body.degrees.iter().filter(|&&v| v != Vec3::ZERO).count();
        if posed > 0 {
            ui.label(format!("Posed joints  {posed} / 64"));
        }
        ui.weak("Choose the original NPZ to reopen these controls.");
        if ui.add_enabled(idle, egui::Button::new("Reopen controls…")).clicked() {
            ed.request_gnm = Some(Request::Edit);
        }
        ui.separator();
    }
    library::show(ui, ed);
    ui.strong("New shape");
    ui.label("Use a local Google GNM v4.0 template.");
    if ui.add_enabled(idle, egui::Button::new("Choose template…")).clicked() {
        ed.request_gnm = Some(Request::Add);
    }
    if ui.add_enabled(idle, egui::Button::new("Head from photo…")).clicked() {
        ed.request_gnm = Some(Request::Photo);
    }
    ui.weak("Local prediction · Choose one centered, closely cropped face with a small margin.");
    ui.collapsing("Photo setup",|ui|{
        ui.label("Use Python 3.12 with NumPy, Pillow and ai-edge-litert. Keep gnm_head.npz and GMR Head model.tflite together in this folder.");
        if let Some(path)=photo::directory(){ui.label(path.display().to_string());}
    });
    ui.add_space(8.);
    ui.label("Head and OpenXR Head");
    ui.weak("Adjust proportions, facial expressions, neck, head and gaze.");
    ui.label("Body");
    ui.weak("Set height, proportions and build. Pose all 64 joints or mirror edits across the body.");
    ui.separator();
    ui.label("Apply the preview to sculpt it. Keep the NPZ to edit the shape later.");
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    show(ctx, ed, None);
}

fn show(ctx: &egui::Context, ed: &mut Editor, dock: Option<&mut egui::Ui>) {
    if ed.gnm.is_none() {
        return;
    }
    if let Err(error) = update(ed) {
        cancel(ed);
        ed.status = error;
        return;
    }
    // The native Cancel command and egui can receive the same Escape.
    let escape = !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let cancel_draft = viewport::cancel_draft_on_escape(ed, escape);
    let mut open = true;
    let mut accepted = false;
    let mut export = false;
    let mut cancelled = false;
    let busy = ed.job.is_some();
    let session = ed.gnm.as_mut().unwrap();
    let mut draw = |ui: &mut egui::Ui| {
        let action = match session {
            Session::Ready(d) if d.target.is_some() => "Update shape",
            Session::Ready(d) if d.copy => "Add as copy",
            _ => "Apply as piece",
        };
        let ready = match session {
            Session::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Preparing OxyForm preview…");
                });
                false
            }
            Session::Ready(d) => {
                d.controls(ui);
                d.ring_drag.is_none() && d.current()
            }
        };
        if matches!(session, Session::Ready(d) if !d.joints.is_empty()) {
            export = ui
                .add_enabled(ready && !busy, egui::Button::new("Export rigged FBX…"))
                .on_hover_text("Use this pose as the bind pose. Includes skin weights and control joints. Twist and corrective effects are baked into the mesh.")
                .clicked();
        }
        ui.separator();
        ui.horizontal(|ui| {
            accepted = ui.add_enabled(ready && !busy, egui::Button::new(action)).clicked();
            cancelled = ui.button("Cancel").clicked();
        });
    };
    if let Some(ui) = dock {
        draw(ui);
    } else {
        egui::Window::new("OxyForm")
            .id(egui::Id::unique("GNM shape"))
            .open(&mut open)
            .resizable(false)
            .default_pos(egui::pos2(28., 140.))
            .show(ctx, |ui| {
                ui.set_min_width(300.);
                ui.weak("Powered by Google GNM");
                draw(ui);
            });
    }
    if accepted {
        apply(ed);
    } else if cancelled || !open || cancel_draft {
        cancel(ed);
    } else if export {
        ed.request_gnm = Some(Request::ExportRig);
    } else if !ready_for_apply(session) {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

// Freeze only the settled frame. The document can change while the
// native picker is open, without redirecting the export to another piece.
pub(crate) fn export_snapshot(ed: &Editor) -> Option<impl FnOnce(PathBuf) -> Result<String, String> + Send + 'static> {
    let session = ed.gnm.as_ref()?;
    let Session::Ready(d) = session else { return None };
    if !ready_for_apply(session) || d.joints.is_empty() || ed.job.is_some() {
        return None;
    }
    let shape = d.shape.clone();
    let frame = d.shown.clone();
    let translation = d.translation;
    Some(move |path: PathBuf| {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx")) {
            return Err("Choose a file ending in .fbx for the rigged mesh.".into());
        }
        let stats = shape
            .export_rigged_fbx(&path, &frame.weights, translation, frame.pose.degrees, &frame.body.degrees)
            .map_err(|e| e.to_string())?;
        Ok(format!("Exported rigged FBX ({} triangles) to {}", stats.triangles, path.display()))
    })
}

fn ready_for_apply(session: &Session) -> bool {
    matches!(session, Session::Ready(d) if d.ring_drag.is_none() && d.current())
}

pub(crate) fn ready(ed: &Editor) -> bool {
    ed.gnm.as_ref().is_some_and(ready_for_apply)
}

#[cfg(test)]
pub(crate) fn open_test_pose(ed: &mut Editor, index: usize) -> Vec3 {
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    d.page = Page::Pose;
    d.joints[index].pivot
}

#[cfg(test)]
pub(crate) fn pose_test_joint(ed: &mut Editor, name: &str, degrees: Vec3, mirror: bool) {
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    let names = d.shape.body_rig().unwrap().joint_names();
    d.joint = names.iter().position(|n| n == name).unwrap();
    d.body.mirror = mirror;
    d.rotate_joint(degrees);
}

#[cfg(test)]
pub(crate) fn set_test_pose(ed: &mut Editor, pose: HeadPose) {
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    d.pose = pose;
}

#[cfg(test)]
pub(crate) fn set_test_weights(ed: &mut Editor, identity: f32, expression: f32) {
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    d.weights[0] = identity;
    d.weights[d.shape.identity_count()] = expression;
}

#[cfg(test)]
pub(crate) use anatomy::{test_anatomy, test_face};

#[cfg(test)]
pub(crate) use tests::{blend_saved_upper_body, exercise_pose_presets, exercise_presets};

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2};

    fn frame(ed: &mut Editor, ctx: &Context, events: Vec<Event>, label: &str) -> Option<Pos2> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(900., 700.))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| window(ui.ctx(), ed));
        output.textures_delta.clear();
        output.shapes.into_iter().find_map(|s| match s.shape {
            egui::Shape::Text(t) if t.galley.job.text == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    fn click(ed: &mut Editor, ctx: &Context, label: &str) {
        let pos = frame(ed, ctx, vec![], label).unwrap_or_else(|| panic!("missing {label}"));
        frame(ed, ctx, vec![Event::PointerMoved(pos)], "");
        for pressed in [true, false] {
            frame(
                ed,
                ctx,
                vec![Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                }],
                "",
            );
        }
    }

    pub(crate) fn exercise_pose_presets(ed: &mut Editor, root: &std::path::Path) {
        let ctx = Context::default();
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        let (pose, body, weights) = (d.pose, d.body, d.weights.clone());
        let is_body = d.shape.body_rig().is_some();
        d.page = Page::Pose;
        d.search.clear();
        d.pose_presets = presets::PosePanel::new(Some(root), d.archive, &d.shape);
        d.pose_presets.test_name("A pose");
        for _ in 0..3 {
            frame(ed, &ctx, vec![], "");
        }
        click(ed, &ctx, "Pose presets");
        for _ in 0..15 {
            frame(ed, &ctx, vec![], "");
        }
        click(ed, &ctx, "Save");
        click(ed, &ctx, "Full pose");
        click(ed, &ctx, if is_body { "Upper body" } else { "Gaze" });
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        d.pose_presets.test_name("B partial");
        click(ed, &ctx, "Save");
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        if is_body {
            let rig = d.shape.body_rig().unwrap();
            d.body.degrees[rig.joint_names().iter().position(|n| n == "left_elbow").unwrap()] = Vec3::ZERO;
            d.body.degrees[0] = Vec3::Y * 8.;
        } else {
            d.pose.degrees[1].y = 18.;
            d.pose.degrees[2..].fill(Vec3::ZERO);
            d.pose.linked = false;
        }
        click(ed, &ctx, "Load");
        assert!(frame(ed, &ctx, vec![], "Blend").is_some());
        let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
        if is_body {
            assert_eq!(d.body.degrees[0], Vec3::Y * 8.);
            assert_eq!(d.body.degrees[1..], body.degrees[1..]);
        } else {
            assert_eq!(d.pose.degrees[1].y, 18.);
            assert_eq!(d.pose.degrees[2..], pose.degrees[2..]);
            assert_eq!(d.pose.linked, pose.linked);
        }
        click(ed, &ctx, "Left to right");
        click(ed, &ctx, "Right to left");
        click(ed, &ctx, "Reset pose");
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        d.pose_presets = presets::PosePanel::new(Some(root), d.archive, &d.shape);
        click(ed, &ctx, "Load");
        assert!(frame(ed, &ctx, vec![], "Blend").is_some());
        let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
        assert_eq!(d.pose, pose);
        assert_eq!(d.body, body);
        assert_eq!(d.weights, weights);
    }

    pub(crate) fn blend_saved_upper_body(ed: &mut Editor, root: &std::path::Path) {
        let ctx = Context::default();
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        d.page = Page::Pose;
        d.pose_presets = presets::PosePanel::new(Some(root), d.archive, &d.shape);
        for _ in 0..3 {
            frame(ed, &ctx, vec![], "");
        }
        click(ed, &ctx, "Pose presets");
        for _ in 0..15 {
            frame(ed, &ctx, vec![], "");
        }
        click(ed, &ctx, "Full pose · A pose");
        click(ed, &ctx, "Upper body · B partial");
        click(ed, &ctx, "Load");
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        d.pose_presets.test_blend_body(&mut d.body, 50.);
        assert!(frame(ed, &ctx, vec![], "Blend").is_some());
    }

    /// Exercise both pages through the actual floating controls, using a
    /// private library and a fresh panel to simulate another document.
    pub(crate) fn exercise_presets(ed: &mut Editor, root: &std::path::Path) {
        let ctx = Context::default();
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        let (pose, body, weights) = (d.pose, d.body, d.weights.clone());
        let split = d.shape.identity_count();
        let (identity, expression) = d.shape.channels().split_at(split);
        d.identity_presets = presets::Panel::new(Some(root), d.archive, "identity", identity);
        d.expression_presets = presets::Panel::new(Some(root), d.archive, "expression", expression);
        d.identity_presets.test_name("Study");
        d.expression_presets.test_name("Study");
        d.search = "hidden".into();
        d.page = Page::Identity;
        for (label, range, other) in
            [("Identity", 0..split, split..weights.len()), ("Expression", split..weights.len(), 0..split)]
        {
            for _ in 0..3 {
                frame(ed, &ctx, vec![], "");
            }
            if label == "Expression" {
                click(ed, &ctx, label);
            }
            click(ed, &ctx, "Presets");
            for _ in 0..15 {
                frame(ed, &ctx, vec![], "");
            }
            click(ed, &ctx, "Save");
            let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
            let channels = &d.shape.channels()[range.clone()];
            let (panel, page) = if label == "Identity" {
                (&mut d.identity_presets, "identity")
            } else {
                (&mut d.expression_presets, "expression")
            };
            *panel = presets::Panel::new(Some(root), d.archive, page, channels);
            click(ed, &ctx, "Randomize");
            let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
            assert_eq!(d.weights[other.clone()], weights[other]);
            let changed = d.weights[range.clone()].iter().zip(&weights[range.clone()]).filter(|(a, b)| a != b).count();
            assert_eq!(changed, range.len().min(8));
            assert!(d.shape.channels().iter().zip(&d.weights).all(|(c, v)| c.range.contains(v)));
            let randomized = d.weights.clone();
            assert!(frame(ed, &ctx, vec![], "Blend").is_some());
            let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
            assert_eq!(d.weights, randomized);
            click(ed, &ctx, "Load");
            assert!(frame(ed, &ctx, vec![], "Blend").is_some());
            let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
            assert_eq!(d.weights, weights);
            assert_eq!(d.pose, pose);
            assert_eq!(d.body, body);
        }
    }

    #[test]
    fn gnm_body_mirror_and_individual_reset_keep_the_other_arm() {
        let mut ed = Editor::for_tests();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data/gnm_body_card.npz");
        start(&mut ed, path);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !ready(&ed) {
            assert!(std::time::Instant::now() < deadline);
            update(&mut ed).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let ctx = Context::default();
        for _ in 0..3 {
            frame(&mut ed, &ctx, vec![], "");
        }
        click(&mut ed, &ctx, "Pose");
        click(&mut ed, &ctx, "Mirror edits");
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { panic!() };
        assert!(d.body.mirror);
        d.joint = 1;
        d.rotate_joint(Vec3::X * 30.);
        assert_eq!(d.body.degrees[4], -Vec3::Y * 30.);
        frame(&mut ed, &ctx, vec![], "");
        click(&mut ed, &ctx, "Reset joint");
        let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
        assert_eq!(d.body.degrees[1], Vec3::ZERO);
        assert_eq!(d.body.degrees[4], -Vec3::Y * 30.);
        click(&mut ed, &ctx, "Reset pose");
        let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
        assert_eq!(d.body.degrees, [Vec3::ZERO; 64]);
        assert!(d.body.mirror);
    }

    #[test]
    fn gnm_panel_switches_channels_resets_and_cancels() {
        let mut ed = Editor::for_tests();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data/gnm_card.npz");
        start(&mut ed, path);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !ready(&ed) {
            assert!(std::time::Instant::now() < deadline);
            update(&mut ed).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        let ctx = Context::default();
        for _ in 0..3 {
            frame(&mut ed, &ctx, vec![], "");
        }
        assert!(frame(&mut ed, &ctx, vec![], "head 000").is_some());
        click(&mut ed, &ctx, "Pose");
        assert!(frame(&mut ed, &ctx, vec![], "Both eyes").is_some());
        click(&mut ed, &ctx, "Link gaze");
        assert!(frame(&mut ed, &ctx, vec![], "Left eye").is_some());
        click(&mut ed, &ctx, "Reset pose");
        click(&mut ed, &ctx, "Expression");
        assert!(frame(&mut ed, &ctx, vec![], "lower face region 000").is_some());
        set_test_weights(&mut ed, 1., 0.5);
        click(&mut ed, &ctx, "Reset all");
        let Some(Session::Ready(d)) = ed.gnm.as_ref() else { panic!() };
        assert!(d.weights.iter().all(|&x| x == 0.));
        click(&mut ed, &ctx, "Cancel");
        assert!(ed.gnm.is_none());
        assert!(!ed.can_undo());
    }
}
