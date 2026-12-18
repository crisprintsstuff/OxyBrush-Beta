//! In-app WebAssembly plugins (RFC 0011): loading, running commands as
//! background jobs, applying their edits through undo, panels and overlays.

use crate::editor::{Editor, JobResult};
use crate::settings::UiLayout;
use crate::workspace::{Panel, Workspace};
use egui::{Color32, RichText, Stroke, Ui};
use glam::Vec3;
use oxy_doc::{Piece, Scene};
use oxy_mesh::{Aabb, Mesh, MeshData};
use oxy_plugin::{
    Capabilities, Line, Manifest, NewMesh, NewPiece, ParamKind, PieceView, Plugin, Progress, RunResult, Snapshot,
    WorkspacePanel,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One loaded plugin and its panel.
pub struct WasmPlugin {
    pub name: String,
    pub description: String,
    /// Its folder name: the key its remembered settings are saved under.
    pub key: String,
    pub workspace: Option<String>,
    workspace_panels: Vec<WorkspacePanel>,
    character_starter: Option<usize>,
    /// None while one of its commands is running on a worker thread.
    pub plugin: Option<Box<Plugin>>,
    pub show_panel: bool,
    /// Lines its overlay drew this frame.
    pub lines: Vec<Line>,
    /// The running command's progress and stop request (API 3).
    pub running: Option<Arc<Progress>>,
    /// The live preview shown while its panel is open (API 3).
    pub preview: Option<Preview>,
    /// Editable controls while an additive preview owns the guest on a worker.
    pending_controls: Option<DraftControls>,
}

type PluginValues = (Vec<f32>, Vec<Vec3>);
type DraftPieces = Vec<Piece>;

fn snapshot_meshes(scene: &Scene, caps: Capabilities) -> Vec<PieceView> {
    if !caps.read_mesh && !caps.read_active_mesh {
        return Vec::new();
    }
    scene
        .pieces
        .iter()
        .enumerate()
        .map(|(index, piece)| {
            if !caps.read_mesh && index != scene.active_index() {
                return PieceView::default();
            }
            PieceView {
                positions: piece.mesh.positions.clone(),
                triangles: piece.mesh.triangles.clone(),
                mask: piece.mesh.mask.clone(),
                normals: piece.mesh.normals.clone(),
                colors: piece.mesh.color.clone(),
                groups: piece.mesh.groups().to_vec(),
                hidden: piece.mesh.hidden().to_vec(),
            }
        })
        .collect()
}

pub(crate) enum DraftNavigation {
    Workspace(Workspace),
    Addon { key: String, reveal: bool },
    Project(u64),
    NewProject,
}

#[derive(Clone, Copy)]
pub(crate) enum DraftChoice {
    Apply,
    Discard,
    Stay,
}

fn plugin_pieces(added: Vec<NewPiece>) -> DraftPieces {
    let mut pieces = Vec::with_capacity(added.len());
    let mut parents = Vec::with_capacity(added.len());
    for piece in added {
        let mesh = Mesh::new(piece.positions, piece.triangles);
        let rig = piece.rig.and_then(|rig| rig.bind(&mesh));
        parents.push(piece.rig_parent);
        pieces.push(Piece { rig, ..Piece::new(piece.name, mesh) });
    }
    for (child, parent) in parents.into_iter().enumerate() {
        if let Some(id) = parent.and_then(|index| pieces.get(index)).map(|piece| piece.id) {
            pieces[child].parent = Some(id);
            pieces[child].follows_parent_pose = true;
        }
    }
    pieces
}

struct DraftControls {
    manifest: Manifest,
    values: PluginValues,
}

/// A command shown before it's applied, either in place or as new pieces.
pub struct Preview {
    pub doc_id: u64,
    pub command: usize,
    /// None for an additive preview, which also works in an empty project.
    pub piece: Option<u64>,
    /// The selected mesh that the preview reads, including additive commands.
    source_piece: Option<u64>,
    pub revision: u64,
    /// The last settings sent to the worker.
    params: Option<PluginValues>,
    result: Option<PreviewResult>,
    pub mesh: Option<Mesh>,
}

enum PreviewResult {
    InPlace(Vec<u64>, Box<RunResult>),
    Draft(DraftPieces, Aabb),
}

impl Preview {
    fn matches_scene(&self, revision: u64, active: Option<u64>) -> bool {
        self.revision == revision && self.source_piece.is_none_or(|piece| Some(piece) == active)
    }

    fn matches_values(&self, plugin: &Plugin) -> bool {
        self.params.as_ref().is_some_and(|(params, colors)| *params == plugin.params && *colors == plugin.param_colors)
    }
}

pub(crate) struct PreviewRun {
    params: PluginValues,
    draft: Option<DraftPieces>,
}

/// What a finished plugin job hands back.
pub struct PluginJob {
    pub doc_id: u64,
    pub slot: usize,
    pub plugin: Box<Plugin>,
    pub label: String,
    /// Piece ids by snapshot index, to find the pieces again.
    pub pieces: Vec<u64>,
    pub result: Result<RunResult, String>,
    pub viewport_image: Option<Box<crate::viewport_image::ViewportImage>>,
    pub(crate) preview: Option<PreviewRun>,
}

/// One piece's edits from a command, gathered so they can be applied (or
/// previewed) together. The last write of each kind wins.
#[derive(Default)]
struct PieceEdits {
    positions: Option<Vec<Vec3>>,
    mask: Option<Vec<f32>>,
    color: Option<Vec<Vec3>>,
    groups: Option<Vec<u32>>,
    hidden: Option<Vec<bool>>,
    mesh: Option<NewMesh>,
}

impl PieceEdits {
    fn has_vertex_edits(&self) -> bool {
        self.positions.is_some() || self.mask.is_some() || self.color.is_some()
    }
    fn has_face_edits(&self) -> bool {
        self.groups.is_some() || self.hidden.is_some()
    }
}

/// Sort a result's edits by piece (snapshot index), in first-touched order.
fn gather(result: &mut RunResult) -> Vec<(usize, PieceEdits)> {
    let mut out: Vec<(usize, PieceEdits)> = Vec::new();
    fn entry(out: &mut Vec<(usize, PieceEdits)>, index: usize) -> &mut PieceEdits {
        let k = match out.iter().position(|(i, _)| *i == index) {
            Some(k) => k,
            None => {
                out.push((index, PieceEdits::default()));
                out.len() - 1
            }
        };
        &mut out[k].1
    }
    for (i, v) in result.meshes.drain(..) {
        entry(&mut out, i).mesh = Some(v);
    }
    for (i, v) in result.edits.drain(..) {
        entry(&mut out, i).positions = Some(v);
    }
    for (i, v) in result.masks.drain(..) {
        entry(&mut out, i).mask = Some(v);
    }
    for (i, v) in result.colors.drain(..) {
        entry(&mut out, i).color = Some(v);
    }
    for (i, v) in result.groups.drain(..) {
        entry(&mut out, i).groups = Some(v);
    }
    for (i, v) in result.hidden.drain(..) {
        entry(&mut out, i).hidden = Some(v);
    }
    out
}

/// `base` with `e` applied, as a new mesh, or None if the edits don't fit
/// it (the piece changed since the snapshot). Without a new mesh the
/// topology is kept; with one, whatever wasn't written for it starts
/// fresh (unmasked, unpainted, group 0, visible).
fn edited_mesh(base: &Mesh, e: &PieceEdits) -> Option<Mesh> {
    let mut d = match &e.mesh {
        Some(m) => MeshData { positions: m.positions.clone(), triangles: m.triangles.clone(), ..Default::default() },
        None => base.to_data(),
    };
    let (nv, nt) = (d.positions.len(), d.triangles.len());
    let fits = |n: Option<usize>, want: usize| n.is_none_or(|n| n == want);
    if !(fits(e.positions.as_ref().map(Vec::len), nv)
        && fits(e.mask.as_ref().map(Vec::len), nv)
        && fits(e.color.as_ref().map(Vec::len), nv)
        && fits(e.groups.as_ref().map(Vec::len), nt)
        && fits(e.hidden.as_ref().map(Vec::len), nt))
    {
        return None;
    }
    if let Some(p) = &e.positions {
        d.positions.clone_from(p);
    }
    if let Some(m) = &e.mask {
        d.mask.clone_from(m);
    }
    if let Some(c) = &e.color {
        d.color.clone_from(c);
    }
    if let Some(g) = &e.groups {
        d.groups.clone_from(g);
    }
    if let Some(h) = &e.hidden {
        d.hidden.clone_from(h);
    }
    Some(Mesh::from_data(d))
}

/// Name of the settings key for a param of the plugin in folder `key`.
fn param_key(key: &str, id: &str) -> String {
    format!("{key}/{id}")
}

/// Older released OxyCharacter packages predate these manifest declarations.
fn upgrade_legacy_workspace(key: &str, manifest: &mut Manifest) {
    if key == "oxycharacter"
        && manifest.name == "OxyCharacter"
        && matches!(
            manifest.version.as_str(),
            "0.1.0" | "0.2.0" | "0.2.1" | "0.3.0" | "0.3.1" | "0.3.2" | "0.4.0" | "0.5.0"
        )
    {
        if manifest.workspace.is_some() && !manifest.workspace_panels.contains(&WorkspacePanel::RigPose) {
            manifest.workspace_panels.push(WorkspacePanel::RigPose);
        }
        for param in &mut manifest.params {
            if matches!(param.id.as_str(), "pose" | "bone" | "rotate_x" | "rotate_y" | "rotate_z") {
                param.draft_only = true;
            }
        }
    }
}

/// Install the plugins that ship with OxyBrush into `dir`, each one that
/// isn't there (like the Python examples). A plugin you changed is kept.
pub fn install_examples(dir: &Path) {
    for (name, json, wat) in oxy_plugin::BUNDLED {
        let folder = dir.join(name);
        if !folder.join("plugin.json").exists() {
            let _ = std::fs::create_dir_all(&folder);
            let _ = std::fs::write(folder.join("plugin.json"), json);
            let _ = std::fs::write(folder.join("plugin.wat"), wat);
        }
    }
}

/// Python examples that ship with OxyBrush (put back when missing).
const BUNDLED_SCRIPTS: [&str; 3] = ["mesh_stats.py", "mesh_stats_reporter.py", "spiral_generator.py"];

/// Whether `path` (a plugin folder or script) ships with OxyBrush, so
/// removing it would only bring it back next time.
pub fn is_bundled(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    oxy_plugin::BUNDLED.iter().any(|(b, _, _)| *b == name) || BUNDLED_SCRIPTS.contains(&name)
}

impl Editor {
    /// Reveal the workspace in any layout without running an add-on command.
    pub fn open_addon_workspace(&mut self, slot: usize) {
        let Some(p) = self.wasm_plugins.get(slot) else { return };
        if p.workspace.is_some() {
            self.navigate_from_draft(DraftNavigation::Addon { key: p.key.clone(), reveal: true });
        }
    }

    fn active_addon_draft(&self) -> Option<usize> {
        self.wasm_plugins.iter().position(|p| {
            p.workspace.is_some() && p.preview.as_ref().is_some_and(|pv| pv.doc_id == self.id && pv.piece.is_none())
        })
    }

    pub(crate) fn navigate_from_draft(&mut self, destination: DraftNavigation) {
        if self.pending_draft_navigation.is_some() {
            return;
        }
        let leaves = match &destination {
            DraftNavigation::Workspace(_) => self.workspace.addon().is_some(),
            DraftNavigation::Addon { key, .. } => self.workspace.addon() != Some(key.as_str()),
            DraftNavigation::Project(id) => *id != self.id,
            DraftNavigation::NewProject => true,
        };
        if leaves && self.active_addon_draft().is_some() {
            self.pending_draft_navigation = Some(destination);
        } else {
            self.finish_draft_navigation(destination);
        }
    }

    pub(crate) fn request_new_tab(&mut self) {
        self.navigate_from_draft(DraftNavigation::NewProject);
    }

    pub(crate) fn resolve_draft_navigation(&mut self, choice: DraftChoice) {
        let Some(destination) = self.pending_draft_navigation.take() else { return };
        let Some(slot) = self.active_addon_draft() else { return };
        match choice {
            DraftChoice::Stay => return,
            DraftChoice::Discard => self.cancel_plugin_preview(slot),
            DraftChoice::Apply => {
                if !self.can_apply_addon_draft(slot) {
                    self.pending_draft_navigation = Some(destination);
                    return;
                }
                self.accept_plugin_preview(slot);
            }
        }
        self.finish_draft_navigation(destination);
    }

    fn can_apply_addon_draft(&self, slot: usize) -> bool {
        let p = &self.wasm_plugins[slot];
        p.preview.as_ref().zip(p.plugin.as_ref()).is_some_and(|(pv, plugin)| {
            pv.result.is_some()
                && pv.matches_values(plugin)
                && pv.matches_scene(self.history.revision(), self.scene.try_active().map(|piece| piece.id))
                && self.documents.iter().all(|doc| doc.job.is_none())
        })
    }

    fn finish_draft_navigation(&mut self, destination: DraftNavigation) {
        match destination {
            DraftNavigation::Workspace(workspace) => {
                self.workspace.selected = workspace;
                self.workspace.select_addon(None);
            }
            DraftNavigation::Addon { key, reveal } => {
                let Some(label) = self.wasm_plugins.iter().find(|p| p.key == key).and_then(|p| p.workspace.as_deref())
                else {
                    return;
                };
                self.workspace.select_addon(Some(&key));
                if reveal {
                    self.layout = UiLayout::Workspaces;
                    self.workspace.set_open(Panel::Addon, true);
                    self.status = format!("Opened the {label} workspace");
                }
                self.show_panels = true;
                self.show_inspector = true;
            }
            DraftNavigation::Project(id) => {
                if let Some(index) = self.documents.iter().position(|doc| doc.id == id) {
                    self.switch_tab(index);
                }
            }
            DraftNavigation::NewProject => {
                self.add_tab("sphere");
            }
        }
    }

    fn workspace_plugin_slot(&self) -> Option<usize> {
        let key = self.workspace.addon()?;
        if self.layout != UiLayout::Workspaces
            || !self.show_panels
            || !self.show_inspector
            || !self.workspace.is_open(Panel::Addon)
        {
            return None;
        }
        self.wasm_plugins.iter().position(|p| p.key == key && p.workspace.is_some())
    }

    /// (Re)load the WebAssembly plugins from the plugins folder.
    pub fn load_wasm_plugins(&mut self) {
        let Some(dir) = crate::plugins::plugins_dir() else { return };
        install_examples(&dir);
        self.load_wasm_plugins_from(&dir);
    }

    pub fn load_wasm_plugins_from(&mut self, dir: &std::path::Path) {
        if self.wasm_plugins.iter().any(|p| p.plugin.is_none()) {
            self.status = "Wait for the running plugin to finish before reloading".into();
            return;
        }
        self.wasm_plugins.clear();
        self.wasm_plugin_errors.clear();
        for found in oxy_plugin::discover(dir) {
            match found {
                Ok(mut p) => {
                    let key = p.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    upgrade_legacy_workspace(&key, &mut p.manifest);
                    let character_starter = crate::character_handoff::starter_params(&key, &p.manifest);
                    self.restore_plugin_params(&key, &mut p);
                    if let Some(count) = character_starter {
                        for (value, param) in p.params[count..].iter_mut().zip(&p.manifest.params[count..]) {
                            *value = param.default;
                        }
                    }
                    self.wasm_plugins.push(WasmPlugin {
                        name: p.manifest.name.clone(),
                        description: p.manifest.description.clone(),
                        workspace: p.manifest.workspace.clone(),
                        workspace_panels: if character_starter.is_some() {
                            Vec::new()
                        } else {
                            p.manifest.workspace_panels.clone()
                        },
                        character_starter,
                        key,
                        plugin: Some(Box::new(p)),
                        show_panel: false,
                        lines: Vec::new(),
                        running: None,
                        preview: None,
                        pending_controls: None,
                    })
                }
                Err(e) => {
                    log::warn!("plugin not loaded: {e}");
                    self.wasm_plugin_errors.push(e);
                }
            }
        }
        if self
            .workspace
            .addon()
            .is_some_and(|key| !self.wasm_plugins.iter().any(|p| p.key == key && p.workspace.is_some()))
        {
            self.workspace.select_addon(None);
        }
        self.wasm_loaded = true;
    }

    /// Run command `command` of plugin `slot` on a worker thread. Its edits
    /// are applied, each as an undo step, when it finishes. A command marked
    /// `preview` starts a live preview instead (see [`Preview`]).
    pub fn run_wasm_plugin(&mut self, slot: usize, command: usize) {
        let selected = self
            .wasm_plugins
            .get(slot)
            .and_then(|p| p.plugin.as_ref())
            .and_then(|pl| pl.manifest.commands.get(command));
        match selected.map(|cmd| (cmd.host_action, cmd.preview)) {
            Some((Some(oxy_plugin::HostAction::SuggestHumanoidGuide), _)) => {
                self.open_pose_rig();
                self.suggest_pose_guide();
            }
            Some((None, true)) => self.start_plugin_preview(slot, command),
            _ => self.launch_plugin(slot, command, false),
        }
    }

    /// Start a preview in the current project and open its controls.
    pub fn start_plugin_preview(&mut self, slot: usize, command: usize) {
        let doc_id = self.documents[self.active_document].id;
        let revision = self.history.revision();
        let docked = self.workspace_plugin_slot() == Some(slot);
        let active = self.scene.try_active().map(|p| p.id);
        let Some(plugin) = self.wasm_plugins.get(slot).and_then(|p| p.plugin.as_ref()) else { return };
        let Some(cmd) = plugin.manifest.commands.get(command).filter(|command| command.preview) else { return };
        let additive = cmd.preview_new_pieces;
        let caps = plugin.manifest.capabilities;
        let source_piece = if !additive || caps.read_mesh || caps.read_active_mesh { active } else { None };
        if additive
            && self.wasm_plugins.iter().enumerate().any(|(i, p)| {
                i != slot && p.preview.as_ref().is_some_and(|pv| pv.doc_id == doc_id && pv.piece.is_none())
            })
        {
            self.status = "Apply or cancel the current draft first".into();
            return;
        }
        let Some(p) = self.wasm_plugins.get_mut(slot) else { return };
        let piece = if additive {
            if let Some(preview) = &p.preview {
                if preview.doc_id != doc_id {
                    self.status = "Switch back to the project with this draft".into();
                }
                return;
            }
            None
        } else {
            let Some(piece) = active else {
                self.status = Self::NEED_PIECE.into();
                return;
            };
            Some(piece)
        };
        p.show_panel |= !docked;
        p.preview =
            Some(Preview { doc_id, command, piece, source_piece, revision, params: None, result: None, mesh: None });
        self.update_plugin_previews();
    }

    /// Keep previews in sync with the scene and queue the latest slider values.
    pub fn update_plugin_previews(&mut self) {
        let doc_id = self.documents[self.active_document].id;
        let active = self.scene.try_active().map(|p| p.id);
        let revision = self.history.revision();
        let docked = self.workspace_plugin_slot();
        let mut rerun = None;
        for (i, p) in self.wasm_plugins.iter_mut().enumerate() {
            let Some(pv) = &p.preview else { continue };
            if (!p.show_panel && docked != Some(i)) || !self.documents.iter().any(|doc| doc.id == pv.doc_id) {
                p.preview = None;
                continue;
            }
            if pv.doc_id != doc_id {
                continue;
            }
            if !pv.matches_scene(revision, active) {
                p.preview = None;
                continue;
            }
            if let Some(pl) = &p.plugin
                && !pv.matches_values(pl)
                && rerun.is_none()
            {
                rerun = Some((i, pv.command));
            }
        }
        if let Some((slot, command)) = rerun
            && !self.documents.iter().any(|d| d.job.is_some())
        {
            self.launch_plugin(slot, command, true);
        }
    }

    /// Commit the displayed result only when it matches the current controls.
    pub fn accept_plugin_preview(&mut self, slot: usize) {
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            return;
        }
        let active_doc = self.documents[self.active_document].id;
        let revision = self.history.revision();
        let active = self.scene.try_active().map(|p| p.id);
        let Some(p) = self.wasm_plugins.get_mut(slot) else { return };
        let Some(pv) = &p.preview else { return };
        if pv.doc_id != active_doc {
            self.status = "Switch back to the tab where this preview started to accept it".into();
            return;
        }
        if !pv.matches_scene(revision, active) {
            p.preview = None;
            self.status = "The project changed; start a new preview".into();
            return;
        }
        let Some(pl) = &mut p.plugin else { return };
        if !pv.matches_values(pl) || pv.result.is_none() {
            return;
        }
        let label =
            format!("Plugin: {} — {}", p.name, pl.manifest.commands.get(pv.command).map_or("?", |c| c.label.as_str()));
        match p.preview.take().and_then(|preview| preview.result) {
            Some(PreviewResult::InPlace(pieces, result)) => self.apply_plugin_result(&label, &pieces, *result, None),
            Some(PreviewResult::Draft(meshes, _)) => {
                for (index, param) in pl.manifest.params.iter().enumerate() {
                    if param.draft_only {
                        pl.params[index] = param.default;
                        pl.param_colors[index] = param.default_color();
                    }
                }
                let count = self.add_plugin_pieces(&label, meshes);
                self.status = format!("{}: added {count} piece(s)", label.trim_start_matches("Plugin: "));
            }
            None => {}
        }
    }

    pub fn cancel_plugin_preview(&mut self, slot: usize) {
        if let Some(p) = self.wasm_plugins.get_mut(slot)
            && let Some(preview) = p.preview.take()
        {
            if preview.piece.is_none()
                && let Some(running) = &p.running
            {
                running.cancel();
            }
            self.status = format!("{}: preview cancelled", p.name);
        }
    }

    /// The in-place preview mesh for the active project.
    pub fn plugin_preview_mut(&mut self) -> Option<(u64, &mut Mesh)> {
        let doc_id = self.documents[self.active_document].id;
        self.wasm_plugins.iter_mut().find_map(|p| {
            let pv = p.preview.as_mut().filter(|pv| pv.doc_id == doc_id)?;
            Some((pv.piece?, pv.mesh.as_mut()?))
        })
    }

    pub(crate) fn plugin_draft(&self) -> &[Piece] {
        let doc_id = self.documents[self.active_document].id;
        self.wasm_plugins
            .iter()
            .find_map(|p| {
                let preview = p.preview.as_ref().filter(|pv| pv.doc_id == doc_id)?;
                match &preview.result {
                    Some(PreviewResult::Draft(meshes, _)) => Some(meshes.as_slice()),
                    _ => None,
                }
            })
            .unwrap_or_default()
    }

    pub(crate) fn plugin_draft_mut(&mut self) -> &mut [Piece] {
        let doc_id = self.documents[self.active_document].id;
        self.wasm_plugins
            .iter_mut()
            .find_map(|p| {
                let preview = p.preview.as_mut().filter(|pv| pv.doc_id == doc_id)?;
                match &mut preview.result {
                    Some(PreviewResult::Draft(meshes, _)) => Some(meshes.as_mut_slice()),
                    _ => None,
                }
            })
            .unwrap_or_default()
    }

    pub(crate) fn plugin_draft_bounds(&self) -> Aabb {
        self.wasm_plugins
            .iter()
            .find_map(|p| {
                let preview = p.preview.as_ref().filter(|pv| pv.doc_id == self.id)?;
                match &preview.result {
                    Some(PreviewResult::Draft(_, bounds)) => Some(*bounds),
                    _ => None,
                }
            })
            .unwrap_or(Aabb::EMPTY)
    }

    /// Ask the running command of plugin `slot` to stop; nothing it did is
    /// applied.
    pub fn stop_wasm_plugin(&mut self, slot: usize) {
        if let Some(r) = self.wasm_plugins.get(slot).and_then(|p| p.running.as_ref()) {
            r.cancel();
            self.status = "Stopping the plugin…".into();
        }
    }

    fn launch_plugin(&mut self, slot: usize, command: usize, preview: bool) {
        if self.documents.iter().any(|d| d.job.is_some()) {
            if !preview {
                self.status = "Another operation is still running".into();
            }
            return;
        }
        let Some(caps) = self
            .wasm_plugins
            .get(slot)
            .and_then(|entry| entry.plugin.as_ref())
            .map(|plugin| plugin.manifest.capabilities)
        else {
            return;
        };
        if caps.read_active_mesh && !caps.read_mesh && !caps.read_scene && !caps.edit_mesh && !caps.edit_topology {
            let active = self.scene.try_active().map(|piece| piece.id);
            self.restore_light_pieces(Some(active.as_slice()));
        } else {
            self.restore_light_pieces(None);
        }
        let doc_id = self.documents[self.active_document].id;
        let Some(p) = self.wasm_plugins.get_mut(slot) else { return };
        let Some(mut plugin) = p.plugin.take() else { return };
        let preview_params = preview.then(|| (plugin.params.clone(), plugin.param_colors.clone()));
        let mut additive = false;
        if let Some(pv) = p.preview.as_mut()
            && let Some(params) = &preview_params
        {
            additive = pv.piece.is_none();
            pv.params = Some(params.clone());
            if additive {
                p.pending_controls = Some(DraftControls { manifest: plugin.manifest.clone(), values: params.clone() });
            }
        }
        p.running = Some(plugin.progress());
        let viewport = (caps.viewport_image && !preview).then(|| crate::viewport_image::current(self)).flatten();
        let label = format!(
            "Plugin: {} — {}",
            plugin.manifest.name,
            plugin.manifest.commands.get(command).map_or("?", |c| c.label.as_str())
        );
        let pieces: Vec<u64> = self.scene.pieces.iter().map(|p| p.id).collect();
        // Read before the snapshot borrows the scene.
        let strokes_json = if caps.read_scene { self.living_json().to_string() } else { String::new() };
        let snap = Snapshot {
            pieces: snapshot_meshes(&self.scene, caps),
            vertex_counts: self.scene.pieces.iter().map(|p| p.mesh.vertex_count()).collect(),
            triangle_counts: self.scene.pieces.iter().map(|p| p.mesh.triangle_count()).collect(),
            active: if self.scene.pieces.is_empty() { usize::MAX } else { self.scene.active_index() },
            scene_json: if caps.read_scene {
                oxy_mcp::state::scene_state(&crate::agent::doc_state(self)).to_string()
            } else {
                String::new()
            },
            strokes_json,
            viewport: viewport.as_ref().and_then(|view| view.plugin_snapshot(self)),
            units: oxy_plugin::Units {
                mm_per_unit: self.print_scale_mm_per_unit,
                imperial: self.units == crate::settings::Units::Imperial,
            },
        };
        // Pieces it may edit are locked while it runs (a preview edits
        // nothing until Accept).
        let consumed = if (caps.edit_mesh || caps.edit_topology) && !preview { pieces.clone() } else { Vec::new() };
        let job_label = label.clone();
        let shown = if preview { format!("{label} (preview)") } else { label.clone() };
        self.start_job(shown, consumed, move || {
            let mut viewport_image = None;
            let mut result = plugin.run(command, snap).and_then(|mut result| {
                if let Some((pixels, view)) = result.viewport_image.take().zip(viewport) {
                    viewport_image =
                        Some(Box::new(crate::viewport_image::ViewportImage::from_rgba(&pixels, doc_id, view)?));
                }
                Ok(result)
            });
            let preview = preview_params.map(|params| {
                let draft = additive.then(|| {
                    let added = result.as_mut().ok().map(|out| std::mem::take(&mut out.new_pieces)).unwrap_or_default();
                    plugin_pieces(added)
                });
                PreviewRun { params, draft }
            });
            Ok(JobResult::Plugin(Box::new(PluginJob {
                doc_id,
                slot,
                plugin,
                label: job_label,
                pieces,
                result,
                viewport_image,
                preview,
            })))
        });
    }

    /// Apply a finished plugin job: put the plugin back and record its
    /// edits, or show them as the plugin's preview. Refuses to apply if
    /// the active tab no longer matches `job.doc_id`.
    pub(crate) fn finish_plugin_job(&mut self, job: PluginJob, secs: f32) {
        let PluginJob { doc_id, slot, mut plugin, label, pieces, result, viewport_image, preview } = job;
        if let Some(p) = self.wasm_plugins.get_mut(slot) {
            if let Some(controls) = p.pending_controls.take() {
                (plugin.params, plugin.param_colors) = controls.values;
            }
            p.plugin = Some(plugin);
            p.running = None;
        }
        if doc_id != self.documents[self.active_document].id {
            if let Some(p) = self.wasm_plugins.get_mut(slot)
                && preview.is_some()
            {
                p.preview = None;
            }
            self.status = format!("{label}: target tab is no longer active; result discarded");
            return;
        }
        let result = match result {
            Ok(r) if r.cancelled => {
                if preview.is_some()
                    && let Some(p) = self.wasm_plugins.get_mut(slot)
                {
                    p.preview = None;
                }
                self.status = format!("{label}: stopped; nothing was changed");
                return;
            }
            Ok(r) => r,
            Err(e) => {
                self.status = e;
                if let Some(p) = self.wasm_plugins.get_mut(slot) {
                    p.preview = None;
                }
                return;
            }
        };
        if let Some(preview) = preview {
            self.show_plugin_preview(slot, &label, pieces, result, preview);
            return;
        }
        self.apply_plugin_result(&label, &pieces, result, Some(secs));
        if let Some(image) = viewport_image {
            if crate::viewport_image::matches(self, &image) {
                self.viewport_image = Some(*image);
                self.status = format!("{label}: viewport image displayed");
            } else {
                self.status.push_str(" · viewport changed; image discarded");
            }
        }
    }

    /// Keep a finished preview run if it still matches what's on screen.
    fn show_plugin_preview(
        &mut self,
        slot: usize,
        label: &str,
        pieces: Vec<u64>,
        mut result: RunResult,
        preview: PreviewRun,
    ) {
        let doc_id = self.documents[self.active_document].id;
        let revision = self.history.revision();
        let active = self.scene.try_active().map(|p| p.id);
        let Some(p) = self.wasm_plugins.get_mut(slot) else { return };
        let Some(pv) = p.preview.as_mut() else { return };
        if pv.doc_id != doc_id || !pv.matches_scene(revision, active) || pv.params.as_ref() != Some(&preview.params) {
            return;
        }
        if let Some(meshes) = preview.draft {
            if meshes.is_empty() {
                let message = result.log.last().map(String::as_str).unwrap_or("no pieces to preview");
                self.status = format!("{label}: {message}");
                p.preview = None;
                return;
            }
            let first = pv.result.is_none();
            let bounds = meshes.iter().fold(Aabb::EMPTY, |bounds, piece| bounds.union(&piece.mesh.bounds()));
            pv.result = Some(PreviewResult::Draft(meshes, bounds));
            if first && !bounds.is_empty() {
                self.orbit_pivot = None;
                self.camera.frame(bounds);
            }
            self.status = "Draft in viewport. Apply adds it to Pieces.".into();
            return;
        }
        let Some(piece) = pv.piece else { return };
        let Some(i) = self.documents[self.active_document].scene.index_of(piece) else {
            p.preview = None;
            return;
        };
        let index = pieces.iter().position(|&id| id == piece);
        // Only the active piece's edits are drawn; the rest apply on Accept.
        let edits: Vec<(usize, PieceEdits)> = gather(&mut result.clone());
        let mine = edits.iter().find(|(k, _)| Some(*k) == index).map(|(_, e)| e);
        pv.mesh = match mine {
            Some(e) => match edited_mesh(&self.documents[self.active_document].scene.pieces[i].mesh, e) {
                Some(m) => Some(m),
                None => {
                    self.status = format!("{label}: its result doesn't fit the piece");
                    p.preview = None;
                    return;
                }
            },
            None => None,
        };
        if let Some(said) = result.log.last() {
            self.status = format!("{} (preview): {said}", label.trim_start_matches("Plugin: "));
        }
        result.log.clear();
        pv.result = Some(PreviewResult::InPlace(pieces, Box::new(result)));
    }

    /// Record a command's edits, each piece as one undo step, and its new
    /// pieces as one more. `secs` is the run time, for the status line.
    fn apply_plugin_result(&mut self, label: &str, pieces: &[u64], mut result: RunResult, secs: Option<f32>) {
        let mut applied = 0;
        let mut skipped = 0;
        for (index, e) in gather(&mut result) {
            let Some(i) = pieces.get(index).and_then(|id| self.scene.index_of(*id)) else {
                skipped += 1;
                continue;
            };
            let id = pieces[index];
            if e.mesh.is_some() {
                // New topology: recorded like a remesh, so undo brings back
                // the old mesh and its subdivision levels.
                let Some(new) = edited_mesh(&self.scene.pieces[i].mesh, &e) else {
                    skipped += 1;
                    continue;
                };
                let piece = &mut self.scene.pieces[i];
                let previous = piece.replace_mesh(new);
                let levels = piece.multires.take();
                self.history.record_topology(label, id, previous, levels);
                applied += 1;
                continue;
            }
            let doc = &mut self.documents[self.active_document];
            let mesh = &mut doc.scene.pieces[i].mesh;
            let (n, nt) = (mesh.vertex_count(), mesh.triangle_count());
            if e.positions.as_ref().is_some_and(|v| v.len() != n)
                || e.mask.as_ref().is_some_and(|v| v.len() != n)
                || e.color.as_ref().is_some_and(|v| v.len() != n)
                || e.groups.as_ref().is_some_and(|v| v.len() != nt)
                || e.hidden.as_ref().is_some_and(|v| v.len() != nt)
            {
                skipped += 1;
                continue;
            }
            let (vertex, faces) = (e.has_vertex_edits(), e.has_face_edits());
            if vertex {
                doc.history.begin_with(label, id, mesh, e.color.is_some() || mesh.is_painted());
                let chunks: Vec<u32> = (0..mesh.chunks.len() as u32).collect();
                for &c in &chunks {
                    doc.history.touch(mesh, c);
                }
                if let Some(p) = e.positions {
                    mesh.positions = p;
                }
                if let Some(m) = e.mask {
                    mesh.mask = m;
                }
                if let Some(c) = e.color {
                    mesh.color = c;
                }
                mesh.update_chunks(&chunks);
                mesh.tighten_bounds();
            }
            if faces {
                let before = (mesh.groups().to_vec(), mesh.hidden().to_vec());
                if let Some(g) = e.groups {
                    mesh.set_groups(g);
                }
                if let Some(h) = e.hidden {
                    mesh.set_hidden(h);
                }
                if vertex {
                    // Moved vertices and new face groups: one undo step.
                    self.history.commit_with_faces(before.0, before.1);
                } else {
                    self.history.record_faces(label, id, before.0, before.1);
                }
            } else if vertex {
                self.history.commit();
            }
            applied += 1;
        }
        applied += self.add_plugin_pieces(label, plugin_pieces(std::mem::take(&mut result.new_pieces)));
        // Strokes window actions, in order, each its own undo step labelled
        // with the plugin.
        let mut stroke_errors = Vec::new();
        for text in std::mem::take(&mut result.stroke_commands) {
            let before = self.history.revision();
            let outcome = serde_json::from_str::<serde_json::Value>(&text)
                .map_err(|e| e.to_string())
                .and_then(|v| oxy_mcp::parse_stroke_op(&v))
                .and_then(|op| self.living_command(op));
            match outcome {
                Ok(_) => {
                    let recorded = self.history.revision().saturating_sub(before) as usize;
                    if recorded > 0 {
                        self.history.prefix_recent_undo(&format!("{label}: "), recorded);
                    }
                    applied += 1;
                }
                Err(e) => stroke_errors.push(e),
            }
        }
        for e in &stroke_errors {
            log::warn!("{label}: stroke command: {e}");
        }
        let said = result.log.last().cloned();
        let took = secs.map_or(String::new(), |s| format!(" in {s:.1} s"));
        self.status = match (said, applied, skipped) {
            (_, _, s) if s > 0 => format!("{label}: {s} edit(s) skipped (the piece changed or was deleted)"),
            _ if !stroke_errors.is_empty() => format!("{label}: {}", stroke_errors[0]),
            (Some(msg), _, _) => format!("{}: {msg}", label.trim_start_matches("Plugin: ")),
            (None, 0, _) => format!("{label}: done{took}"),
            (None, n, _) => format!("{label}: changed {n} piece(s){took}"),
        };
        for line in &result.log {
            log::info!("{label}: {line}");
        }
    }

    fn add_plugin_pieces(&mut self, label: &str, pieces: impl IntoIterator<Item = Piece>) -> usize {
        let mut steps = Vec::new();
        for mut piece in pieces {
            piece.name = self.scene.unique_name(&piece.name);
            let index = self.scene.pieces.len();
            self.scene.pieces.push(piece);
            steps.push(oxy_history::Step::Inserted { index });
        }
        let count = steps.len();
        if count > 0 {
            let doc = &mut self.documents[self.active_document];
            doc.scene.set_active(doc.scene.pieces.len() - 1);
            self.history.record_compound(format!("{label} (new pieces)"), steps);
        }
        count
    }

    /// Set a freshly loaded plugin's params from the remembered settings
    /// (values that no longer fit a param are ignored).
    fn restore_plugin_params(&self, key: &str, plugin: &mut Plugin) {
        for (k, param) in plugin.manifest.params.iter().enumerate() {
            if param.draft_only {
                continue;
            }
            let Some(saved) = self.plugin_params.get(&param_key(key, &param.id)) else { continue };
            match (&param.kind, saved.as_slice()) {
                (ParamKind::Color(_), [r, g, b]) if [r, g, b].iter().all(|v| v.is_finite()) => {
                    plugin.param_colors[k] = Vec3::new(*r, *g, *b).clamp(Vec3::ZERO, Vec3::ONE);
                }
                (ParamKind::Color(_), _) => {}
                (_, [v]) => {
                    if let Some(v) = param.sanitize(*v) {
                        plugin.params[k] = v;
                    }
                }
                _ => {}
            }
        }
    }

    /// Remember the params of plugin `slot` (saved with the settings).
    pub fn remember_plugin_params(&mut self, slot: usize) {
        let Some(p) = self.wasm_plugins.get(slot) else { return };
        let (manifest, params, colors) = if let Some(pl) = &p.plugin {
            (&pl.manifest, &pl.params, &pl.param_colors)
        } else if let Some(controls) = &p.pending_controls {
            (&controls.manifest, &controls.values.0, &controls.values.1)
        } else {
            return;
        };
        let visible = p.character_starter.unwrap_or(manifest.params.len());
        for (k, param) in manifest.params.iter().enumerate() {
            let key = param_key(&p.key, &param.id);
            if param.draft_only {
                self.plugin_params.remove(&key);
                continue;
            }
            if k >= visible {
                continue;
            }
            match param.kind {
                ParamKind::Label(_) => continue,
                ParamKind::Color(_) => {
                    let c = colors[k];
                    self.plugin_params.insert(key, vec![c.x, c.y, c.z]);
                }
                _ => {
                    self.plugin_params.insert(key, vec![params[k]]);
                }
            }
        }
    }

    /// The folder or script to delete to remove the plugin at `path` (an
    /// in-app plugin's folder, a Python script, or the script of a Python
    /// add-on), if it is directly inside `root`.
    pub fn removable_target(path: &Path, root: &Path) -> Option<PathBuf> {
        let root = root.canonicalize().ok()?;
        let path = path.canonicalize().ok()?;
        // A Python add-on's script sits in its own folder.
        let target = if path.parent() == Some(root.as_path()) { path } else { path.parent()?.to_path_buf() };
        (target.parent() == Some(root.as_path()) && !is_bundled(&target)).then_some(target)
    }

    /// Delete an installed plugin from the plugins folder `root` and reload.
    pub fn remove_plugin_in(&mut self, path: &Path, root: &Path) -> bool {
        if self.wasm_plugins.iter().any(|p| p.plugin.is_none()) {
            self.status = "Wait for the running plugin to finish first".into();
            return false;
        }
        let Some(target) = Self::removable_target(path, root) else {
            self.status = "Only plugins you installed into the plugins folder can be removed here".into();
            return false;
        };
        let result = if target.is_dir() { std::fs::remove_dir_all(&target) } else { std::fs::remove_file(&target) };
        match result {
            Ok(()) => {
                let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.plugins = crate::plugins::discover_plugins_in(&[root.to_path_buf()]);
                self.load_wasm_plugins_from(root);
                self.status = format!("Removed plugin {name}");
                true
            }
            Err(e) => {
                self.status = format!("Could not remove {}: {e}", target.display());
                false
            }
        }
    }

    pub fn remove_plugin(&mut self, path: &Path) {
        if let Some(root) = crate::plugins::plugins_dir() {
            self.remove_plugin_in(path, &root);
        }
    }

    /// Ask each open panel's plugin for this frame's overlay lines.
    pub fn update_plugin_overlays(&mut self) {
        let mut errors = Vec::new();
        let docked = self.workspace_plugin_slot();
        for (i, p) in self.wasm_plugins.iter_mut().enumerate() {
            p.lines.clear();
            if !p.show_panel && docked != Some(i) {
                continue;
            }
            if let Some(plugin) = p.plugin.as_mut().filter(|pl| pl.has_overlay()) {
                match plugin.overlay() {
                    Ok(lines) => p.lines = lines,
                    Err(e) => {
                        errors.push(e);
                        p.show_panel = false;
                        if docked == Some(i) {
                            self.workspace.set_open(Panel::Addon, false);
                        }
                    }
                }
            }
        }
        if let Some(e) = errors.pop() {
            self.status = e;
        }
    }
}

/// The in-app plugins section of Settings > Plugins.
pub fn settings_section(ui: &mut Ui, ed: &mut Editor) {
    if !ed.wasm_loaded {
        ed.load_wasm_plugins();
    }
    ui.label(RichText::new("In-app plugins (WebAssembly)").strong());
    ui.label(
        RichText::new(
            "Run inside OxyBrush in a sandbox: no files, no network, only what each plugin declares. A folder with plugin.json and plugin.wasm (or .wat) in the plugins folder.",
        )
        .weak()
        .small(),
    );
    if ed.wasm_plugins.is_empty() {
        ui.label("No in-app plugins found.");
    }
    let busy = ed.job.is_some();
    let mut remove = None;
    for i in 0..ed.wasm_plugins.len() {
        let dir = ed.wasm_plugins[i].plugin.as_ref().map(|pl| pl.dir.clone());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let p = &ed.wasm_plugins[i];
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&p.name).strong());
                        if let Some(pl) = &p.plugin
                            && !pl.manifest.version.is_empty()
                        {
                            ui.label(RichText::new(&pl.manifest.version).weak().small());
                        }
                    });
                    if !p.description.is_empty() {
                        ui.label(RichText::new(&p.description).weak().small());
                    }
                    if let Some(pl) = &p.plugin {
                        ui.label(RichText::new(capability_text(pl)).weak().small());
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(dir) = &dir {
                        remove_button(ui, &mut ed.confirm_remove_plugin, &mut remove, dir, busy);
                    }
                    let p = &mut ed.wasm_plugins[i];
                    let label = if p.show_panel { "Hide panel" } else { "Open panel" };
                    if ui.add_enabled(!busy || p.show_panel, egui::Button::new(label)).clicked() {
                        p.show_panel = !p.show_panel;
                    }
                    if p.workspace.is_some() && ui.button("Open workspace").clicked() {
                        ed.open_addon_workspace(i);
                        ui.close_kind(egui::UiKind::Window);
                    }
                });
            });
        });
        ui.add_space(4.0);
    }
    for e in &ed.wasm_plugin_errors {
        ui.label(RichText::new(format!("Not loaded: {e}")).small().color(Color32::from_rgb(230, 140, 90)));
    }
    if let Some(path) = remove {
        ed.remove_plugin(&path);
    }
}

/// "Remove", then "Remove for good?" on a second click. Plugins that ship
/// with OxyBrush have none (they would come back).
pub fn remove_button(
    ui: &mut Ui,
    confirm: &mut Option<PathBuf>,
    remove: &mut Option<PathBuf>,
    path: &Path,
    busy: bool,
) {
    let Some(root) = crate::plugins::plugins_dir() else { return };
    if Editor::removable_target(path, &root).is_none() {
        return;
    }
    if confirm.as_deref() == Some(path) {
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(RichText::new("Remove for good?").color(Color32::from_rgb(230, 110, 90))),
            )
            .clicked()
        {
            *remove = Some(path.to_path_buf());
            *confirm = None;
        }
        if ui.small_button("Keep").clicked() {
            *confirm = None;
        }
    } else if ui
        .add_enabled(!busy, egui::Button::new("Remove"))
        .on_hover_text("Delete this plugin from the plugins folder")
        .clicked()
    {
        *confirm = Some(path.to_path_buf());
    }
}

/// The Plugins menu in the menu bar: every installed plugin's commands,
/// one click away, and the plugin tools.
pub fn plugins_menu(ui: &mut Ui, ed: &mut Editor) {
    if !ed.wasm_loaded {
        ed.load_wasm_plugins();
    }
    let busy = ed.job.is_some();
    let mut run = None;
    let mut stop = None;
    let mut workspace = None;
    if ed.wasm_plugins.is_empty() {
        ui.label(RichText::new("No in-app plugins").weak());
    }
    for i in 0..ed.wasm_plugins.len() {
        let p = &mut ed.wasm_plugins[i];
        let name = p.name.clone();
        let description = p.description.clone();
        let r = ui.menu_button(&name, |ui| {
            ui.set_max_width(320.0);
            if !description.is_empty() {
                ui.label(RichText::new(&description).weak().small());
                ui.separator();
            }
            if p.workspace.is_some() && ui.button("Open workspace").clicked() {
                workspace = Some(i);
                ui.close();
            }
            match &p.plugin {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Running…");
                        if ui.button("Stop").clicked() {
                            stop = Some(i);
                        }
                    });
                    if let Some(f) = p.running.as_ref().and_then(|r| r.fraction()) {
                        ui.add(egui::ProgressBar::new(f).show_percentage());
                    }
                }
                Some(pl) => {
                    for (k, c) in pl.manifest.commands.iter().enumerate() {
                        if ui.add_enabled(!busy, egui::Button::new(c.button_label())).clicked() {
                            run = Some((i, k));
                            ui.close();
                        }
                    }
                    if !pl.manifest.params.is_empty() || pl.has_overlay() {
                        ui.separator();
                        let label = if p.show_panel { "Hide panel" } else { "Panel (settings)…" };
                        if ui.button(label).clicked() {
                            p.show_panel = !p.show_panel;
                            ui.close();
                        }
                    }
                }
            }
        });
        r.response.on_hover_text(description);
    }
    if !ed.plugins.is_empty() {
        ui.separator();
        ui.label(RichText::new("Python scripts").weak().small());
        for plugin in &ed.plugins {
            let r = ui.button(format!("{}…", plugin.name));
            if r.clicked() {
                ed.request_run_plugin = Some(plugin.path.clone());
                ui.close();
            }
            r.on_hover_text(if plugin.description.is_empty() {
                "Run this Python script (needs Python 3)".to_owned()
            } else {
                format!("{} (runs with Python 3)", plugin.description)
            });
        }
    }
    ui.separator();
    if ui
        .button("Install add-on…")
        .on_hover_text("Install an .oxyaddon file: an in-app or Python plugin in one file")
        .clicked()
    {
        ed.request_install_addon = true;
        ui.close();
    }
    if ui
        .button(crate::menu_model::DOWNLOAD_OXYCONVERT)
        .on_hover_text("Open the OxyConvert downloads in your browser")
        .clicked()
    {
        let _ = crate::menu_model::activate(ed, ui.ctx(), crate::menu_model::MenuId::DownloadOxyConvert);
        ui.close();
    }
    if ui.button("Run Python script…").clicked() {
        ed.request_run_script = true;
        ui.close();
    }
    if ui.button("Open plugins folder").clicked() {
        ed.request_open_plugins_dir = true;
        ui.close();
    }
    if ui.button("Reload plugins").clicked() {
        ed.request_reload_plugins = true;
        ui.close();
    }
    if ui.button("Manage plugins…").clicked() {
        ed.open_settings(crate::editor::SettingsTab::Plugins);
        ui.close();
    }
    if let Some((i, k)) = run {
        ed.run_wasm_plugin(i, k);
    }
    if let Some(i) = stop {
        ed.stop_wasm_plugin(i);
    }
    if let Some(i) = workspace {
        ed.open_addon_workspace(i);
    }
}

fn capability_text(p: &Plugin) -> String {
    let c = p.manifest.capabilities;
    let mut v = Vec::new();
    if c.read_mesh {
        v.push("reads meshes");
    } else if c.read_active_mesh {
        v.push("reads the selected mesh");
    }
    if c.edit_mesh {
        v.push("edits meshes");
    }
    if c.read_scene {
        v.push("reads the scene");
    }
    if c.overlay {
        v.push("draws in the viewport");
    }
    if c.viewport_image {
        v.push("displays viewport images");
    }
    if c.add_pieces {
        v.push("adds pieces");
    }
    if c.add_rigs {
        v.push("adds rigs to new pieces");
    }
    if c.follow_rig {
        v.push("attaches pieces to new rigs");
    }
    if c.edit_topology {
        v.push("changes topology");
    }
    if p.manifest.commands.iter().any(|cmd| cmd.host_action == Some(oxy_plugin::HostAction::SuggestHumanoidGuide)) {
        v.push("suggests humanoid guides");
    }
    if v.is_empty() { "No capabilities".into() } else { format!("Can: {}", v.join(", ")) }
}

/// What a panel asks for this frame.
enum PanelAction {
    Run(usize, usize),
    Accept(usize),
    Cancel(usize),
    Stop(usize),
    ContinueCharacter(usize),
}

/// One param's widget (API 3 types; sliders for older plugins).
fn param_widget(ui: &mut Ui, param: &oxy_plugin::Param, value: &mut f32, color: &mut Vec3, labeled_toggle: bool) {
    let r = match &param.kind {
        ParamKind::Slider { step } => {
            let mut s = egui::Slider::new(value, param.min..=param.max);
            if let Some(step) = step {
                s = s.step_by(*step as f64);
                if step.fract() == 0.0 {
                    s = s.integer();
                }
            }
            ui.add(crate::widgets::Bar(s))
        }
        ParamKind::Toggle => {
            let mut on = *value >= 0.5;
            let r = ui.checkbox(&mut on, if labeled_toggle { param.label.as_str() } else { "" });
            *value = on as u8 as f32;
            r
        }
        ParamKind::Choice(options) => {
            let mut k = (value.round().max(0.0) as usize).min(options.len() - 1);
            let r = egui::ComboBox::from_id_salt(("plugin_choice", &param.id))
                .selected_text(options[k].as_str())
                .show_index(ui, &mut k, options.len(), |i| options[i].as_str());
            *value = k as f32;
            r
        }
        ParamKind::Color(_) => {
            let mut rgb = color.to_array();
            let r = ui.color_edit_button_rgb(&mut rgb);
            *color = Vec3::from_array(rgb).clamp(Vec3::ZERO, Vec3::ONE);
            r
        }
        ParamKind::Label(_) => return,
    };
    if !param.help.is_empty() {
        r.on_hover_text(&param.help);
    }
}

/// A floating panel per plugin whose panel is open.
pub fn panels(ctx: &egui::Context, ed: &mut Editor) {
    let busy = ed.documents.iter().any(|d| d.job.is_some());
    let active_doc = ed.documents[ed.active_document].id;
    let docked = ed.workspace_plugin_slot();
    let mut action = None;
    let mut changed = Vec::new();
    for (i, p) in ed.wasm_plugins.iter_mut().enumerate() {
        if !p.show_panel || docked == Some(i) {
            continue;
        }
        let mut open = true;
        egui::Window::new(format!("Plugin: {}", p.name))
            .id(egui::Id::unique(("plugin_window", &p.key)))
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                if panel_contents(ui, p, i, busy, active_doc, false, &mut action) {
                    changed.push(i);
                }
            });
        if !open {
            p.show_panel = false;
            p.preview = None;
        }
    }
    for i in changed {
        ed.remember_plugin_params(i);
    }
    apply_panel_action(ed, action);
}

pub(crate) fn draft_navigation_dialog(ctx: &egui::Context, ed: &mut Editor) {
    if ed.pending_draft_navigation.is_none() {
        return;
    }
    let Some(slot) = ed.active_addon_draft() else {
        ed.pending_draft_navigation = None;
        return;
    };
    let name = &ed.wasm_plugins[slot].name;
    let ready = ed.can_apply_addon_draft(slot);
    let modal = egui::Modal::new(egui::Id::unique("unapplied_addon_draft")).show(ctx, |ui| {
        ui.set_max_width(360.0);
        ui.heading("Unapplied draft");
        ui.label(format!("Apply the {name} draft to this project before switching?"));
        if !ready {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Updating the draft…");
            });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let stay = ui.button("Stay").clicked();
            let discard = ui.button("Discard").on_hover_text("Discard the draft and switch").clicked();
            let apply = ui
                .add_enabled(ready, egui::Button::new("Apply").fill(ui.visuals().selection.bg_fill))
                .on_hover_text("Add the draft to Pieces and switch")
                .clicked();
            if stay {
                Some(DraftChoice::Stay)
            } else if discard {
                Some(DraftChoice::Discard)
            } else if apply {
                Some(DraftChoice::Apply)
            } else {
                None
            }
        })
        .inner
    });
    if let Some(choice) = modal.inner.or_else(|| modal.should_close().then_some(DraftChoice::Stay)) {
        ed.resolve_draft_navigation(choice);
    }
}

pub fn workspace_panel(ui: &mut Ui, ed: &mut Editor) {
    let Some(i) = ed.workspace_plugin_slot() else { return };
    let busy = ed.documents.iter().any(|d| d.job.is_some());
    let active_doc = ed.documents[ed.active_document].id;
    if ed.wasm_plugins[i].preview.is_none() {
        for panel_index in 0..ed.wasm_plugins[i].workspace_panels.len() {
            match ed.wasm_plugins[i].workspace_panels[panel_index] {
                WorkspacePanel::RigPose => crate::rig_pose::controls(ui, ed, busy),
            }
        }
    }
    let mut action = None;
    if panel_contents(ui, &mut ed.wasm_plugins[i], i, busy, active_doc, true, &mut action) {
        ed.remember_plugin_params(i);
    }
    apply_panel_action(ed, action);
}

fn panel_contents(
    ui: &mut Ui,
    p: &mut WasmPlugin,
    i: usize,
    busy: bool,
    active_doc: u64,
    docked: bool,
    action: &mut Option<PanelAction>,
) -> bool {
    let other_tab_preview = p.preview.as_ref().is_some_and(|pv| pv.doc_id != active_doc);
    let current = p.preview.as_ref().filter(|pv| pv.doc_id == active_doc);
    let drafting = current.is_some_and(|pv| pv.piece.is_none());
    let previewing = current.map(|pv| {
        let ready = pv.result.is_some() && p.plugin.as_ref().is_some_and(|pl| pv.matches_values(pl));
        (pv.command, ready)
    });
    let running = p.running.clone();
    if p.character_starter.is_some() {
        ui.small("Shape a starter body for sculpting. Continue in OxyCharacter for posing and wardrobe.");
    } else if !p.description.is_empty() {
        ui.label(RichText::new(&p.description).weak().small());
        ui.add_space(4.0);
    }
    let mut controls = if let Some(plugin) = p.plugin.as_mut() {
        PanelControls { manifest: &plugin.manifest, params: &mut plugin.params, colors: &mut plugin.param_colors }
    } else if drafting && let Some(pending) = p.pending_controls.as_mut() {
        PanelControls { manifest: &pending.manifest, params: &mut pending.values.0, colors: &mut pending.values.1 }
    } else {
        // Running: its progress, if it reports any, and Stop.
        ui.horizontal(|ui| {
            ui.spinner();
            let what = if previewing.is_some() { "Updating the preview…" } else { "Running…" };
            ui.label(what);
            if ui.button("Stop").on_hover_text("Stop it; nothing it did is applied").clicked() {
                *action = Some(PanelAction::Stop(i));
            }
        });
        if let Some(f) = running.as_ref().and_then(|r| r.fraction()) {
            ui.add(egui::ProgressBar::new(f).show_percentage());
        }
        return false;
    };
    let before = (controls.params.to_vec(), controls.colors.to_vec());
    let paged = docked && !controls.manifest.workspace_pages.is_empty();
    if let Some(count) = p.character_starter {
        let ready = !busy && previewing.is_some_and(|(_, ready)| ready);
        if drafting {
            draft_actions(ui, i, ready, action);
            if ui
                .add_enabled(ready, egui::Button::new("Continue in OxyCharacter…"))
                .on_hover_text("Save an editable OxyCharacter project with this draft’s body shape")
                .clicked()
            {
                *action = Some(PanelAction::ContinueCharacter(i));
            }
        } else {
            command_buttons(ui, controls.manifest, i, busy || other_tab_preview, previewing, true, action);
        }
        let range = 2..count;
        param_grid(ui, &mut controls, i, range.clone(), false);
        if ui.small_button("Reset body").clicked() {
            controls.reset(range);
        }
        return controls.params != before.0 || controls.colors != before.1;
    }
    if drafting {
        draft_actions(ui, i, !busy && previewing.is_some_and(|(_, ready)| ready), action);
    } else if paged {
        command_buttons(ui, controls.manifest, i, busy || other_tab_preview, previewing, true, action);
    }
    if paged {
        workspace_pages(ui, &mut controls, &p.key, i);
    } else {
        if !controls.manifest.params.is_empty() {
            let range = 0..controls.manifest.params.len();
            param_grid(ui, &mut controls, i, range.clone(), false);
            if ui.small_button("Reset").on_hover_text("Put the settings back to the plugin's defaults").clicked() {
                controls.reset(range);
            }
            ui.add_space(4.0);
        }
        if !drafting {
            command_buttons(ui, controls.manifest, i, busy || other_tab_preview, previewing, false, action);
        }
    }
    if other_tab_preview {
        ui.add_space(4.0);
        ui.label(RichText::new("Preview open on another tab").weak().small());
    } else if !drafting && let Some((_, ready)) = previewing {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let accept = ui.add_enabled(ready && !busy, egui::Button::new("Accept"));
            if accept.on_hover_text("Apply the result shown (one undo step)").clicked() {
                *action = Some(PanelAction::Accept(i));
            }
            if ui.button("Cancel").on_hover_text("Leave the piece as it was").clicked() {
                *action = Some(PanelAction::Cancel(i));
            }
            if !ready {
                ui.spinner();
            }
        });
    }
    controls.params != before.0 || controls.colors != before.1
}

struct PanelControls<'a> {
    manifest: &'a Manifest,
    params: &'a mut [f32],
    colors: &'a mut [Vec3],
}

impl PanelControls<'_> {
    fn reset(&mut self, range: std::ops::Range<usize>) {
        for k in range {
            let param = &self.manifest.params[k];
            self.params[k] = param.default;
            self.colors[k] = param.default_color();
        }
    }
}

fn draft_actions(ui: &mut Ui, slot: usize, ready: bool, action: &mut Option<PanelAction>) {
    ui.horizontal_wrapped(|ui| {
        let mut apply = egui::Button::new(RichText::new("Apply").strong()).min_size(egui::vec2(80.0, 28.0));
        if ready {
            apply = apply.fill(ui.visuals().selection.bg_fill);
        }
        if ui.add_enabled(ready, apply).on_hover_text("Add the draft to Pieces in one undo step").clicked() {
            *action = Some(PanelAction::Accept(slot));
        }
        if ui.add(egui::Button::new("Cancel").min_size(egui::vec2(0.0, 28.0))).clicked() {
            *action = Some(PanelAction::Cancel(slot));
        }
        if !ready {
            ui.spinner().on_hover_text("Updating the draft…");
        }
    });
}

fn command_buttons(
    ui: &mut Ui,
    manifest: &Manifest,
    slot: usize,
    busy: bool,
    previewing: Option<(usize, bool)>,
    emphasize_first: bool,
    action: &mut Option<PanelAction>,
) {
    ui.horizontal_wrapped(|ui| {
        for (k, c) in manifest.commands.iter().enumerate() {
            let shown = previewing.is_some_and(|(cmd, _)| cmd == k);
            let tip = if c.preview_new_pieces {
                "Show a draft in the viewport"
            } else if c.preview {
                "Show the result first; Accept applies it"
            } else {
                "Apply to the scene"
            };
            let button = if emphasize_first && k == 0 && (!c.preview || c.preview_new_pieces) {
                let width = if manifest.commands.len() == 1 { ui.available_width().min(330.0) } else { 0.0 };
                let mut button =
                    egui::Button::new(RichText::new(c.button_label()).strong()).min_size(egui::vec2(width, 28.0));
                if !busy {
                    button = button.fill(ui.visuals().selection.bg_fill);
                }
                button
            } else {
                egui::Button::selectable(shown, c.button_label())
            };
            if ui.add_enabled(!busy, button).on_hover_text(tip).clicked() {
                *action = Some(PanelAction::Run(slot, k));
            }
        }
    });
}

fn workspace_pages(ui: &mut Ui, controls: &mut PanelControls<'_>, key: &str, slot: usize) {
    let pages = &controls.manifest.workspace_pages;
    let id = egui::Id::unique(("plugin_workspace_page", key));
    let mut selected = ui.data_mut(|d| d.get_temp::<usize>(id)).filter(|&index| index < pages.len()).unwrap_or(0);
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        let width = ((ui.available_width() + ui.spacing().item_spacing.x) / pages.len() as f32
            - ui.spacing().item_spacing.x)
            .clamp(0.0, 108.0);
        for (index, page) in pages.iter().enumerate() {
            let button = egui::Button::selectable(index == selected, &page.label).min_size(egui::vec2(width, 24.0));
            if ui.add(button).clicked() {
                selected = index;
                ui.data_mut(|d| d.insert_temp(id, index));
            }
        }
    });
    ui.add_space(4.0);
    let page = &pages[selected];
    let end = pages.get(selected + 1).map_or(controls.manifest.params.len(), |p| p.start);
    let start = if matches!(&controls.manifest.params[page.start].kind, ParamKind::Label(text) if text == &page.label) {
        page.start + 1
    } else {
        page.start
    };
    let range = start..end;
    param_grid(ui, controls, slot, range.clone(), true);
    if ui.small_button("Reset page").on_hover_text("Restore the defaults for this page").clicked() {
        controls.reset(range);
    }
}

fn param_grid(ui: &mut Ui, controls: &mut PanelControls<'_>, slot: usize, range: std::ops::Range<usize>, paged: bool) {
    // Each page has its own measured column widths.
    egui::Grid::new(("wasm_params", slot, range.start)).num_columns(2).show(ui, |ui| {
        for k in range {
            let param = &controls.manifest.params[k];
            if let ParamKind::Label(text) = &param.kind {
                ui.label(RichText::new(text).weak().small());
                ui.end_row();
                continue;
            }
            let labeled_toggle = paged && matches!(param.kind, ParamKind::Toggle);
            if !labeled_toggle {
                let l = ui.label(&param.label);
                if !param.help.is_empty() {
                    l.on_hover_text(&param.help);
                }
            }
            param_widget(ui, param, &mut controls.params[k], &mut controls.colors[k], labeled_toggle);
            ui.end_row();
        }
    });
}

fn apply_panel_action(ed: &mut Editor, action: Option<PanelAction>) {
    match action {
        Some(PanelAction::Run(i, k)) => ed.run_wasm_plugin(i, k),
        Some(PanelAction::Accept(i)) => ed.accept_plugin_preview(i),
        Some(PanelAction::Cancel(i)) => ed.cancel_plugin_preview(i),
        Some(PanelAction::Stop(i)) => ed.stop_wasm_plugin(i),
        Some(PanelAction::ContinueCharacter(i))
            if ed.active_addon_draft() == Some(i) && ed.can_apply_addon_draft(i) =>
        {
            let p = &ed.wasm_plugins[i];
            if let (Some(count), Some(plugin)) = (p.character_starter, &p.plugin) {
                ed.character_handoff = Some(crate::character_handoff::project_bytes(plugin, count));
            }
        }
        Some(PanelAction::ContinueCharacter(_)) | None => {}
    }
}

/// Draw the overlay lines of open plugin panels over the viewport.
pub fn overlays(ui: &Ui, ed: &Editor, canvas: egui::Rect) {
    let painter = ui.painter_at(canvas);
    for p in &ed.wasm_plugins {
        for l in &p.lines {
            let (Some(a), Some(b)) = (crate::ui::project_point(ed, l.a), crate::ui::project_point(ed, l.b)) else {
                continue;
            };
            let [r, g, bl, al] = l.rgba.to_be_bytes();
            painter.line_segment([a, b], Stroke::new(2.0, Color32::from_rgba_unmultiplied(r, g, bl, al)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::PointerButton;
    use glam::Vec2;

    #[test]
    fn active_mesh_snapshot_preserves_indices_and_skips_other_geometry() {
        let source = Piece::new("Source", oxy_mesh::primitives::icosphere(1, 1.0));
        let other = Piece::new("Other", oxy_mesh::primitives::icosphere(3, 1.0));
        let mut scene = Scene::new(other);
        scene.pieces.push(source);
        scene.set_active(1);
        let views = snapshot_meshes(&scene, Capabilities { read_active_mesh: true, ..Capabilities::default() });
        assert_eq!(views.len(), 2);
        assert!(views[0].positions.is_empty() && views[0].triangles.is_empty());
        assert_eq!(views[1].positions, scene.active().mesh.positions);
        assert_eq!(views[1].triangles, scene.active().mesh.triangles);
        let full = snapshot_meshes(&scene, Capabilities { read_mesh: true, ..Capabilities::default() });
        assert_eq!(full[0].triangles, scene.pieces[0].mesh.triangles);
    }

    #[test]
    fn plugin_image_publishes_only_for_the_view_it_rendered() {
        let mut ed = Editor::for_tests();
        ed.canvas[2] = 16.0;
        ed.canvas[3] = 16.0;
        let label = "Plugin: Viewport";
        let doc_id = ed.id;
        let revision = ed.history.revision();
        let make_job = |ed: &Editor| {
            let state = crate::viewport_image::current(ed).unwrap();
            let bytes = vec![255; state.plugin_snapshot(ed).unwrap().rgba_bytes];
            let image = crate::viewport_image::ViewportImage::from_rgba(&bytes, doc_id, state).unwrap();
            let plugin = Plugin::from_parts(
                r#"{"name":"Viewport","api":6,"capabilities":["viewport_image"]}"#,
                br#"(module (memory (export "memory") 1) (func (export "run") (param i32)))"#,
                Path::new("."),
            )
            .unwrap();
            PluginJob {
                doc_id,
                slot: 0,
                plugin: Box::new(plugin),
                label: label.into(),
                pieces: Vec::new(),
                result: Ok(RunResult::default()),
                viewport_image: Some(Box::new(image)),
                preview: None,
            }
        };
        ed.finish_plugin_job(make_job(&ed), 0.0);
        assert!(ed.viewport_image.take().is_some());
        let stale = make_job(&ed);
        ed.camera.yaw += 0.2;
        ed.finish_plugin_job(stale, 0.0);
        assert!(ed.viewport_image.is_none());
        assert!(ed.status.contains("viewport changed"));
        assert_eq!(ed.history.revision(), revision);
    }

    #[test]
    fn published_character_manifests_keep_their_workspace_defaults() {
        let mut manifest = Manifest::parse(
            r#"{"name":"OxyCharacter","version":"0.5.0","api":7,"workspace":"Character",
                "params":[{"id":"height"},{"id":"pose"}]}"#,
        )
        .unwrap();
        upgrade_legacy_workspace("other-figure", &mut manifest);
        assert!(manifest.workspace_panels.is_empty());
        assert!(!manifest.params[1].draft_only);
        upgrade_legacy_workspace("oxycharacter", &mut manifest);
        assert_eq!(manifest.workspace_panels, [WorkspacePanel::RigPose]);
        assert!(!manifest.params[0].draft_only);
        assert!(manifest.params[1].draft_only);

        manifest.version = "0.2.0".into();
        manifest.workspace_panels.clear();
        manifest.params[1].draft_only = false;
        upgrade_legacy_workspace("oxycharacter", &mut manifest);
        assert_eq!(manifest.workspace_panels, [WorkspacePanel::RigPose]);
        assert!(manifest.params[1].draft_only);
    }

    #[test]
    fn plugin_stroke_commands_apply_in_order_under_the_plugin_label() {
        let mut ed = Editor::for_tests();
        ed.symmetry_mut_for_test().x = false;
        ed.living.enabled = true;
        ed.pointer = Some(Vec2::new(330.0, 300.0));
        ed.pointer_down(PointerButton::Primary);
        for i in 1..=30 {
            ed.pointer_moved(Vec2::new(330.0 + i as f32 * 4.0, 300.0));
        }
        ed.pointer_up();
        let id = ed.living_json()["strokes"][0]["id"].as_u64().unwrap();
        let result = RunResult {
            stroke_commands: vec![
                format!(r#"{{"op":"set_strength","strokes":[{id}],"strength":0.25}}"#),
                r#"{"op":"delete","strokes":[999]}"#.to_owned(),
            ],
            ..Default::default()
        };
        let before = ed.history.revision();
        ed.apply_plugin_result("Plugin: Fade", &[], result, None);
        // The good command made one undo step under the plugin's name; the
        // bad one changed nothing and its reason is in the status line.
        assert_eq!(ed.history.revision(), before + 1);
        assert!(ed.history.undo_labels().last().unwrap().starts_with("Plugin: Fade: "));
        assert!(ed.status.contains("999"), "{}", ed.status);
        let s = &ed.living_json()["strokes"][0];
        assert!((s["strength"].as_f64().unwrap() - 0.25).abs() < 1e-6);
    }
}
