//! Per-project SDF modeling draft and its background mesh preview.

#[cfg(test)]
mod array_tests;
mod brush;
#[cfg(test)]
mod color_tests;
mod groups;
#[cfg(test)]
mod nested_tests;
#[cfg(test)]
mod relief_tests;
#[cfg(test)]
mod smoothing_tests;

use crate::document::Document;
use crate::editor::{Editor, JobResult, insert_piece_hiding_sources};
use crate::pose::{self, GizmoMode};
use egui::{Button, DragValue, Rect, Stroke, Ui, pos2, vec2};
use glam::{EulerRot, Mat3, Quat, Vec2, Vec3};
use oxy_doc::sdf::SdfModel;
use oxy_doc::{Piece, Scene};
use oxy_history::Step;
use oxy_mesh::Mesh;
use oxy_mesh::sdf::{BakeOptions, ColorBlendMode, OperandStyle, OperandStyles};
use oxy_topo::sdf_model::{
    self, BrushOperation, Group, MeshSource, Operation, PreviewPages, Primitive, Shape, Stack, StrokePreviewCache,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const PREVIEW_JOB: &str = "SDF preview";
const BAKE_JOB: &str = "Baking SDF mesh";
const DRAG_RESOLUTION: u32 = 40;
static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);
static NEXT_VOLUME_PAGE: AtomicU64 = AtomicU64::new(1 << 59);

pub(crate) type ViewportPages = BTreeMap<[i32; 3], (u64, Mesh)>;

pub(crate) struct Draft {
    id: u64,
    voxel_sculpt: bool,
    target: Option<(u64, u64)>,
    source_piece: Option<u64>,
    source: Option<Arc<MeshSource>>,
    copy: bool,
    shapes: Vec<Primitive>,
    groups: Vec<Group>,
    pub(crate) styles: OperandStyles,
    pub(crate) color_blend_mode: ColorBlendMode,
    anchor: Vec3,
    selected: usize,
    selected_group: Option<usize>,
    gizmo: GizmoMode,
    drag: Option<ShapeDrag>,
    brushes: brush::Brushes,
    resolution: u32,
    bake_resolution: Option<u32>,
    adaptive_detail: bool,
    bake_options: BakeOptions,
    ray_preview: bool,
    revision: u64,
    requested: Option<u64>,
    completed: Option<u64>,
    preview_caches: [StrokePreviewCache; 2],
    pub(crate) enable_viewport_pages: bool,
    gpu_pages: [ViewportPages; 2],
    live_page_slot: Option<usize>,
    pub(crate) mesh: Option<Mesh>,
    error: Option<&'static str>,
}

pub struct Preview {
    draft: u64,
    revision: u64,
    interactive: bool,
    cache_slot: usize,
    cache: StrokePreviewCache,
    result: Result<DraftPreview, &'static str>,
}

pub struct Bake {
    draft: u64,
    revision: u64,
    history: u64,
    resolution: u32,
    guides: bool,
    mesh: Mesh,
}

enum DraftPreview {
    Mesh(Option<Box<Mesh>>),
    Pages(PreviewPages),
}

struct ShapeDrag {
    start: Vec2,
    original: DragTarget,
    revision: u64,
    input: pose::DragInput,
}

#[derive(Clone, Copy)]
enum DragTarget {
    Shape(usize, Primitive),
    Group(usize, Group),
}

impl Draft {
    fn new(anchor: Vec3, shapes: Vec<Primitive>, span: f32) -> Self {
        Self {
            id: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
            voxel_sculpt: false,
            target: None,
            source_piece: None,
            source: None,
            copy: false,
            shapes,
            groups: Vec::new(),
            styles: OperandStyles::default(),
            color_blend_mode: ColorBlendMode::Continuous,
            anchor,
            selected: 0,
            selected_group: None,
            gizmo: GizmoMode::Move,
            drag: None,
            brushes: brush::Brushes::new(span),
            resolution: 64,
            bake_resolution: None,
            adaptive_detail: false,
            bake_options: BakeOptions::default(),
            ray_preview: false,
            revision: 0,
            requested: None,
            completed: None,
            preview_caches: Default::default(),
            enable_viewport_pages: false,
            gpu_pages: Default::default(),
            live_page_slot: None,
            mesh: None,
            error: None,
        }
    }

    fn add(&mut self, shape: Shape) {
        let center =
            self.shapes.get(self.selected).map_or(self.anchor, |p| p.center + Vec3::X * (p.bounds().extent().x * 0.4));
        let center = center.clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
        self.insert_shape(Primitive::new(shape, center, Operation::Add));
    }

    fn stack(&self) -> Stack<'_> {
        Stack { primitives: &self.shapes, groups: &self.groups }
    }

    fn move_selected_shape(&mut self, index: usize) {
        self.shapes.swap(self.selected, index);
        self.styles.shapes.swap(self.selected, index);
        self.selected = index;
    }

    fn settled(&self) -> bool {
        !self.previewing() && self.completed == Some(self.revision) && self.error.is_none()
    }

    fn ready(&self) -> bool {
        self.settled() && self.mesh.is_some()
    }

    fn save_ready(&self) -> bool {
        self.settled() && (self.mesh.is_some() || !self.shapes.is_empty()) && self.stack().valid()
    }

    fn bake_ready(&self) -> bool {
        if self.bake_resolution.is_some() {
            !self.previewing() && self.completed == Some(self.revision)
        } else {
            self.ready()
        }
    }

    fn brush_operation(&self) -> Option<BrushOperation> {
        if self.voxel_sculpt { Some(self.brushes.voxel_tool.operation()) } else { self.brushes.tool }
    }

    fn interacting(&self) -> bool {
        self.drag.is_some() || self.brushes.drag.is_some() || self.brushes.holding_curve()
    }

    fn previewing(&self) -> bool {
        self.interacting() || self.brushes.editing_curve()
    }

    fn can_ray_march(&self) -> bool {
        !self.voxel_sculpt
            && self.source.is_none()
            && self.brushes.strokes.is_empty()
            && self.brush_operation().is_none()
    }

    pub(crate) fn ray_revision(&self) -> (u64, u64) {
        (self.id, self.revision)
    }

    fn has_recipe_changes(&self, scene: &Scene) -> bool {
        self.target.and_then(|(id, _)| scene.get(id)?.sdf_model.as_deref()).is_none_or(|model| {
            model.primitives != self.shapes
                || model.groups != self.groups
                || model.styles != self.styles
                || model.color_blend_mode != self.color_blend_mode
                || model.brush_strokes != self.brushes.strokes
                || model.resolution != self.resolution
                || model.adaptive_detail != self.adaptive_detail
                || model.bake_options != self.bake_options
        })
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.error = None;
    }

    pub(crate) fn retained_page_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.gpu_pages.iter().flat_map(|pages| pages.values().map(|(id, _)| *id))
    }

    pub(crate) fn live_pages(&mut self) -> Option<&mut ViewportPages> {
        let slot = self.live_page_slot?;
        (self.enable_viewport_pages && self.brushes.drag.is_some()).then(|| &mut self.gpu_pages[slot])
    }

    fn apply_pages(&mut self, slot: usize, preview: PreviewPages) {
        let pages = &mut self.gpu_pages[slot];
        if preview.reset {
            pages.clear();
        }
        for (origin, mesh) in preview.updates {
            if let Some(mesh) = mesh {
                let id =
                    pages.get(&origin).map_or_else(|| NEXT_VOLUME_PAGE.fetch_add(1, Ordering::Relaxed), |(id, _)| *id);
                pages.insert(origin, (id, mesh));
            } else {
                pages.remove(&origin);
            }
        }
    }

    pub(crate) fn preview_target(&self) -> Option<u64> {
        // An empty, successfully evaluated draft should hide the saved
        // surface too. This lets a broad carve visibly remove the volume.
        self.target
            .map(|(id, _)| id)
            .or(self.source_piece)
            .filter(|_| self.mesh.is_some() || (self.completed.is_some() && self.error.is_none()))
    }

    pub(crate) fn preview_material_piece(&self) -> Option<u64> {
        self.target.map(|(id, _)| id)
    }
}

pub(crate) fn open(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        return;
    }
    if !ed.scene.try_active().is_some_and(|piece| piece.sdf_model.is_some()) {
        open_new(ed);
        return;
    }
    ed.pointer_up();
    ed.show_welcome = false;
    let piece = ed.scene.active();
    let model = piece.sdf_model.as_ref().expect("checked above");
    let bounds = piece.mesh.bounds();
    let selected = model.primitives.iter().position(|shape| shape.enabled).unwrap_or(0);
    let shape = model.primitives.get(selected);
    let framing = shape.map_or(bounds, |shape| bounds.union(&shape.bounds()));
    let anchor = shape.map_or(bounds.center(), |shape| shape.center);
    let span = if bounds.is_empty() { framing } else { bounds }.extent().max_element();
    let mut draft = Draft::new(anchor, model.primitives.clone(), span);
    draft.groups.clone_from(&model.groups);
    draft.styles = model.styles;
    draft.color_blend_mode = model.color_blend_mode;
    draft.selected = selected;
    draft.source = model.source.clone();
    draft.resolution = model.resolution;
    draft.adaptive_detail = model.adaptive_detail;
    draft.bake_options = model.bake_options;
    draft.brushes.strokes.clone_from(&model.brush_strokes);
    if can_update(ed, piece) {
        draft.target = Some((piece.id, piece.mesh.topology_version()));
        if !draft.brushes.has_mask() {
            draft.requested = Some(0);
            draft.completed = Some(0);
        }
        draft.mesh = Some(piece.mesh.clone());
    } else {
        draft.copy = true;
    }
    ed.orbit_pivot = None;
    ed.camera.frame(framing);
    ed.sdf_draft = Some(draft);
    schedule(ed);
}

pub(crate) fn open_mesh(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        ed.status = "Save or cancel the open SDF draft first".into();
        return;
    }
    ed.pointer_up();
    let Some(piece) = ed.scene.try_active().filter(|p| p.visible && p.link.is_none() && !p.is_armature()) else {
        ed.status = "Select a visible, unlinked mesh to convert to SDF".into();
        return;
    };
    let mesh = &piece.mesh;
    if mesh.any_hidden() {
        ed.status = "Show all faces before converting the mesh to SDF".into();
        return;
    }
    if mesh.vertex_count() > sdf_model::MAX_SOURCE_ELEMENTS || mesh.triangle_count() > sdf_model::MAX_SOURCE_ELEMENTS {
        ed.status = "SDF conversion supports up to 250,000 vertices and 250,000 triangles".into();
        return;
    }
    let source = match MeshSource::new(mesh.positions.to_vec(), mesh.triangles.to_vec()) {
        Ok(source) => source,
        Err(error) => {
            ed.status = error.into();
            return;
        }
    };
    let bounds = source.bounds();
    let mut draft = Draft::new(bounds.center(), Vec::new(), bounds.extent().max_element());
    draft.source_piece = Some(piece.id);
    draft.source = Some(Arc::new(source));
    draft.brushes.tool = Some(BrushOperation::Add);
    ed.show_welcome = false;
    ed.orbit_pivot = None;
    ed.camera.frame(bounds);
    ed.sdf_draft = Some(draft);
    schedule(ed);
}

pub(crate) fn open_new(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        return;
    }
    ed.pointer_up();
    ed.show_welcome = false;
    let mut sphere = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
    let bounds = ed.scene.bounds();
    if !bounds.is_empty() && bounds.min.is_finite() && bounds.max.is_finite() {
        let radius = (bounds.extent().max_element() * 0.35).clamp(0.25, 4.0);
        sphere.shape = Shape::Sphere { radius };
        let center = bounds.center().with_x(bounds.max.x + radius * 1.4);
        sphere.center = center.clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
    }
    ed.orbit_pivot = None;
    let bounds = sphere.bounds();
    ed.camera.frame(bounds);
    ed.sdf_draft = Some(Draft::new(sphere.center, vec![sphere], bounds.extent().max_element()));
    schedule(ed);
}

pub(crate) fn open_voxel(ed: &mut Editor) {
    if ed.sdf_draft.is_some() {
        ed.status = "Save or cancel the open volume draft first".into();
        return;
    }
    open(ed);
    if let Some(draft) = &mut ed.sdf_draft {
        draft.voxel_sculpt = true;
    }
}

// Updating a recipe replaces topology. Keep sculpt and paint data, rigging,
// and other topology-bound edits safe by opening a copy in those cases.
fn can_update(ed: &Editor, piece: &Piece) -> bool {
    let mesh = &piece.mesh;
    piece.multires.is_none()
        && piece.rig.is_none()
        && piece.link.is_none()
        && piece.parent_joint.is_none()
        && piece.fur.is_none()
        && piece.cage.is_none()
        && piece.tubes.is_empty()
        && piece.curve.is_none()
        && piece.strokes.is_none()
        && piece.sculpt_checkpoint.is_none()
        && piece.instancers.is_empty()
        && piece.render_textures.is_empty()
        && piece.render_textures.base_color_layers.is_none()
        && !ed.living.strokes.iter().any(|s| s.piece == piece.id && s.listed())
        && !ed.scene.pieces.iter().any(|p| p.link.is_some_and(|link| link.source == piece.id))
        && !ed
            .scene
            .splat_reference
            .as_ref()
            .and_then(|scan| scan.binding.as_ref())
            .is_some_and(|b| b.target == piece.id)
        && !mesh.has_uvs()
        && mesh.uv_seams().is_empty()
        && !mesh.any_hidden()
        && piece.sdf_model.as_ref().is_some_and(|model| model.matches(mesh) && model.matches_baked_colors(mesh))
        && mesh.mask.iter().all(|&m| m == 0.0)
        && mesh.groups().iter().all(|&group| group == 0)
}

fn ray_shading_supported(ed: &Editor) -> bool {
    let view = &ed.view;
    let glass = !ed.modeling_preview_tint
        && ed.sdf_draft.as_ref().and_then(Draft::preview_material_piece).and_then(|id| ed.scene.get(id)).is_some_and(
            |piece| {
                let key = if ed.scene.try_active().is_some_and(|active| active.id == piece.id) {
                    ed.preview_piece_material.as_deref().or(piece.material.as_deref())
                } else {
                    piece.material.as_deref()
                };
                key.and_then(oxy_render::GlassMaterial::from_key).is_some()
            },
        );
    !view.flat_shading && !view.backface_culling && !view.wireframe && !glass
}

pub(crate) fn ray_shapes(ed: &Editor) -> Option<Stack<'_>> {
    let draft = ed.sdf_draft.as_ref()?;
    (draft.ray_preview && draft.can_ray_march() && viewport_active(ed) && ray_shading_supported(ed))
        .then_some(draft.stack())
}

fn schedule(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let direct = ray_shapes(ed).is_some();
    let Some(draft) = &mut ed.sdf_draft else { return };
    // The renderer reads the live transforms. Keep the settled mesh for
    // Save, Bake and the volume brushes, and rebuild it after the drag.
    if direct && draft.drag.is_some() {
        return;
    }
    if draft.requested == Some(draft.revision) {
        return;
    }
    let (id, revision, shapes) = (draft.id, draft.revision, draft.shapes.clone());
    let groups = draft.groups.clone();
    let styles = draft.styles;
    let mode = draft.color_blend_mode;
    let source = draft.source.clone();
    let strokes = draft.brushes.strokes.clone();
    let pending = draft.brushes.pending();
    let show_mask = draft.brushes.has_mask() || pending.as_ref().is_some_and(|s| s.operation.is_mask());
    let page_preview = draft.voxel_sculpt
        && draft.enable_viewport_pages
        && draft.brushes.drag.is_some()
        && !show_mask
        && styles.is_empty();
    let interactive = draft.previewing();
    let dragging = draft.interacting();
    let adaptive_detail = draft.adaptive_detail && !dragging;
    let bake_options = if dragging { BakeOptions::default() } else { draft.bake_options };
    let resolution = if dragging { draft.resolution.min(DRAG_RESOLUTION) } else { draft.resolution };
    // Preserve the full-resolution checkpoint while dragging at a lower resolution.
    let cache_slot = usize::from(resolution != draft.resolution);
    let mut cache = std::mem::take(&mut draft.preview_caches[cache_slot]);
    draft.requested = Some(revision);
    ed.start_draft_job(PREVIEW_JOB.into(), move || {
        let result = if page_preview {
            cache
                .pages_with_stack(
                    source.as_ref(),
                    Stack { primitives: &shapes, groups: &groups },
                    &strokes,
                    pending.as_ref(),
                    resolution,
                )
                .map(DraftPreview::Pages)
        } else {
            cache
                .mesh_with_appearance(
                    source.as_ref(),
                    Stack { primitives: &shapes, groups: &groups },
                    styles.appearance(mode),
                    &strokes,
                    pending.as_ref(),
                    resolution,
                    adaptive_detail,
                    bake_options,
                )
                .map(|mesh| {
                    DraftPreview::Mesh(mesh.map(|mut mesh| {
                        if show_mask {
                            sdf_model::tint_volume_mask(&mut mesh, &strokes, pending.as_ref());
                        }
                        Box::new(mesh)
                    }))
                })
        };
        Ok(JobResult::SdfPreview(Box::new(Preview { draft: id, revision, interactive, cache_slot, cache, result })))
    });
}

pub(crate) fn finish(doc: &mut Document, preview: Preview) -> String {
    let Some(draft) = doc.sdf_draft.as_mut().filter(|d| d.id == preview.draft) else {
        return "SDF preview superseded".into();
    };
    // A superseded mesh may still have useful committed samples. The cache
    // checks the lattice and stroke prefix before it reuses any field.
    draft.preview_caches[preview.cache_slot] = preview.cache;
    let result = match preview.result {
        Ok(DraftPreview::Pages(pages)) => {
            // Consume every delta for this draft, even if the pointer has
            // moved on. Changes from the next worker build on these pages.
            draft.apply_pages(preview.cache_slot, pages);
            if draft.brushes.drag.is_some() {
                draft.live_page_slot = Some(preview.cache_slot);
                return "Brushing SDF volume".into();
            }
            return "SDF preview superseded".into();
        }
        Ok(DraftPreview::Mesh(mesh)) => Ok(mesh.map(|mesh| *mesh)),
        Err(error) => Err(error),
    };
    if preview.interactive && draft.brushes.editing_curve() {
        if preview.revision == draft.revision {
            draft.completed = Some(preview.revision);
            match result {
                Ok(mesh) => draft.mesh = mesh,
                Err(error) => draft.error = Some(error),
            }
        }
        return "Editing SDF volume curve".into();
    }
    if preview.interactive && draft.interacting() {
        // Keep the preview moving even if the pointer already requested the next pose.
        // These meshes are only for inspection. Save waits for the final revision.
        if let Ok(Some(mesh)) = result {
            draft.live_page_slot = None;
            let previous = draft.mesh.replace(mesh);
            if let Some(drag) = &mut draft.brushes.drag
                && drag.source.is_none()
            {
                drag.source = previous;
            }
        }
        return if draft.brushes.drag.is_some() { "Brushing SDF volume" } else { "Transforming SDF shape" }.into();
    }
    if preview.revision != draft.revision || preview.interactive {
        return "SDF preview superseded".into();
    }
    draft.completed = Some(preview.revision);
    draft.live_page_slot = None;
    let (mesh, error) = match result {
        Ok(mesh) => (mesh, None),
        Err(error) if draft.voxel_sculpt => {
            // Keep the last preview visible while the user undoes a stroke
            // that went over budget at the final resolution.
            draft.error = Some(error);
            return error.into();
        }
        Err(error) => (None, Some(error)),
    };
    draft.mesh = mesh;
    draft.error = error;
    match (&draft.mesh, error) {
        (Some(mesh), _) => format!("SDF preview ready ({} triangles)", mesh.triangle_count()),
        (None, Some(error)) => error.into(),
        (None, None) if draft.voxel_sculpt => "No surface. Undo a stroke to restore the volume.".into(),
        (None, None) => "No surface. Add or enable a shape, or adjust the stack.".into(),
    }
}

fn ready_count(ed: &mut Editor, saving: bool) -> Option<usize> {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return None;
    }
    let draft = ed.sdf_draft.as_ref().filter(|draft| if saving { draft.save_ready() } else { draft.ready() })?;
    let count = draft.mesh.as_ref().map_or(0, Mesh::triangle_count);
    if ed.max_triangles > 0 && count > ed.max_triangles {
        ed.status = "The SDF mesh exceeds the triangle limit. Lower the preview resolution.".into();
        return None;
    }
    Some(count)
}

pub(crate) fn bake(ed: &mut Editor) {
    bake_mesh(ed, false);
}

pub(crate) fn bake_for_flow_guides(ed: &mut Editor) {
    if !crate::oxyremesh_ui::can_open_after_sdf_bake(ed) {
        ed.status = "Close the active viewport tool before baking for flow guides".into();
        return;
    }
    bake_mesh(ed, true);
}

fn bake_mesh(ed: &mut Editor, guides: bool) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let Some(draft) = ed.sdf_draft.as_ref().filter(|draft| draft.bake_ready()) else { return };
    if let Some(resolution) = draft.bake_resolution {
        let (id, revision, history) = (draft.id, draft.revision, ed.history.revision());
        let (source, shapes, strokes) = (draft.source.clone(), draft.shapes.clone(), draft.brushes.strokes.clone());
        let groups = draft.groups.clone();
        let styles = draft.styles;
        let mode = draft.color_blend_mode;
        let adaptive_detail = draft.adaptive_detail;
        let bake_options = draft.bake_options;
        ed.start_draft_job(BAKE_JOB.into(), move || {
            let mesh = sdf_model::bake_stack_with_appearance(
                source.as_ref(),
                Stack { primitives: &shapes, groups: &groups },
                styles.appearance(mode),
                &strokes,
                resolution,
                adaptive_detail,
                bake_options,
            )?
            .ok_or("The SDF model has no surface at this bake resolution")?;
            Ok(JobResult::SdfBake(Box::new(Bake { draft: id, revision, history, resolution, guides, mesh })))
        });
        return;
    }
    if ready_count(ed, false).is_none() {
        return;
    }
    let doc_idx = ed.active_document;
    let mesh = ed.sdf_draft.as_mut().unwrap().mesh.take().unwrap();
    ed.status = commit_bake(ed, doc_idx, mesh, guides);
}

pub(crate) fn finish_bake(ed: &mut Editor, doc_idx: usize, bake: Bake) -> String {
    if doc_idx == ed.active_document && ed.agent_input_busy() {
        return "SDF bake discarded during an edit".into();
    }
    let doc = &ed.documents[doc_idx];
    if !doc.sdf_draft.as_ref().is_some_and(|draft| {
        draft.id == bake.draft
            && draft.revision == bake.revision
            && draft.bake_resolution == Some(bake.resolution)
            && draft.bake_ready()
    }) || doc.history.revision() != bake.history
    {
        return "SDF bake discarded because the model or project changed".into();
    }
    if ed.max_triangles > 0 && bake.mesh.triangle_count() > ed.max_triangles {
        return "The baked SDF mesh exceeds the triangle limit. Choose a lower bake resolution.".into();
    }
    let guides = bake.guides
        && doc.oxyremesh_draft.is_none()
        && (doc_idx != ed.active_document || crate::oxyremesh_ui::can_open_after_sdf_bake(ed));
    commit_bake(ed, doc_idx, bake.mesh, guides)
}

fn commit_bake(ed: &mut Editor, doc_idx: usize, mut mesh: Mesh, guides: bool) -> String {
    let doc = &mut ed.documents[doc_idx];
    let draft = doc.sdf_draft.take().unwrap();
    let covered = draft.preview_target();
    let count = mesh.triangle_count();
    mesh.mask.fill(0.0);
    let name = doc.scene.unique_name("SDF mesh");
    let mut steps = insert_piece_hiding_sources(&mut doc.scene, Piece::new(name, mesh), draft.source_piece.as_slice());
    if steps.len() == 1 {
        doc.history.record("Bake SDF model", steps.pop().unwrap());
    } else {
        doc.history.record_compound("Bake SDF model", steps);
    }
    if guides {
        crate::oxyremesh_ui::open_after_sdf_bake(ed, doc_idx, covered);
        format!("Baked {count} triangles. Draw flow guides or preview the quad flow.")
    } else {
        format!("Baked one SDF mesh with {count} triangles")
    }
}

pub(crate) fn save_model(ed: &mut Editor) {
    if ready_count(ed, true).is_none() {
        return;
    }
    ed.pointer_up();
    let draft = ed.sdf_draft.as_ref().unwrap();
    let target = draft.target;
    if let Some((id, topology)) = target {
        if !draft.has_recipe_changes(&ed.scene) {
            return;
        }
        if !ed.scene.get(id).is_some_and(|p| p.mesh.topology_version() == topology && can_update(ed, p)) {
            let draft = ed.sdf_draft.as_mut().unwrap();
            draft.target = None;
            draft.copy = true;
            return;
        }
    }
    let draft = ed.sdf_draft.take().unwrap();
    let mut mesh = draft.mesh.unwrap_or_else(|| Mesh::new(Vec::new(), Vec::new()));
    mesh.mask.fill(0.0);
    let mut model = SdfModel::new(draft.shapes, draft.resolution, &mesh).with_styles(draft.styles, &mesh);
    model.groups = draft.groups;
    model.source = draft.source;
    model.brush_strokes = draft.brushes.strokes;
    model.adaptive_detail = draft.adaptive_detail;
    model.bake_options = draft.bake_options;
    model.color_blend_mode = draft.color_blend_mode;
    let model = Box::new(model);
    if let Some((id, _)) = target {
        let piece = ed.scene.get_mut(id).expect("target checked above");
        let previous = piece.replace_mesh(mesh);
        let previous_model = piece.sdf_model.replace(model);
        ed.history.record_compound(
            "Update SDF model",
            vec![
                Step::Topology { piece: id, previous, previous_multires: None },
                Step::SdfModel { piece: id, previous: previous_model },
            ],
        );
        ed.status = "Updated SDF model".into();
    } else {
        let base = draft.source_piece.and_then(|id| ed.scene.get(id)).map(|piece| format!("{} SDF", piece.name));
        let name = ed.scene.unique_name(base.as_deref().unwrap_or("SDF model"));
        ed.add_piece_hiding_source(
            Piece { sdf_model: Some(model), ..Piece::new(name, mesh) },
            "Save SDF model",
            draft.source_piece,
        );
        ed.status = "Saved editable SDF model".into();
    }
}

fn xyz(ui: &mut Ui, label: &str, value: &mut Vec3, speed: f32, range: std::ops::RangeInclusive<f32>) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(value.as_mut()) {
            changed |= ui.add(DragValue::new(value).prefix(axis).speed(speed).range(range.clone())).changed();
        }
    });
    changed
}

fn dimension(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(DragValue::new(value).speed(0.01).range(range)).changed()
    })
    .inner
}

fn shape_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Sphere { .. } => "sphere",
        Shape::Box { .. } => "box",
        Shape::ChamferedBox { .. } => "chamfered box",
        Shape::ProfiledCylinder { .. } => "cylinder",
        Shape::Cylinder { .. } => "cylinder",
        Shape::TaperedCylinder { .. } => "tapered cylinder",
        Shape::Spline { .. } => "spline",
        Shape::Capsule { .. } => "capsule",
        Shape::RoundedBox { .. } => "rounded box",
    }
}

// Group edits can exceed the evaluation budget even with no arrays.
// Commit rows, styles and selection together or restore the whole edit.
fn try_stack_edit(draft: &mut Draft, edit: impl FnOnce(&mut Draft) -> bool) -> Option<bool> {
    let before = (draft.shapes.clone(), draft.groups.clone(), draft.styles, draft.selected, draft.selected_group);
    let changed = edit(draft);
    if changed && !draft.stack().valid() {
        (draft.shapes, draft.groups, draft.styles, draft.selected, draft.selected_group) = before;
        return None;
    }
    Some(changed)
}

fn shape_controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    try_stack_edit(draft, |draft| edit_shape_controls(ui, draft)).unwrap_or_else(|| {
        ui.label("Edit exceeds SDF shape, position or symmetry limits.");
        false
    })
}

fn edit_shape_controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    let mut changed = false;
    let degrees = Vec3::ZERO;
    ui.add_enabled_ui(draft.shapes.len() < sdf_model::MAX_SHAPES, |ui| {
        ui.menu_button("Add shape", |ui| {
            for (label, shape) in [
                ("Sphere", Shape::Sphere { radius: 0.65 }),
                ("Box", Shape::Box { size: Vec3::splat(1.2), degrees }),
                ("Cylinder", Shape::Cylinder { radius: 0.5, height: 1.2, degrees }),
                ("Capsule", Shape::Capsule { radius: 0.4, length: 0.65, degrees }),
                ("Rounded box", Shape::RoundedBox { size: Vec3::splat(1.2), rounding: 0.15, degrees }),
            ] {
                if ui.button(label).clicked() {
                    draft.add(shape);
                    ui.close();
                    changed = true;
                }
            }
        });
    });
    egui::ScrollArea::vertical().max_height(144.0).show(ui, |ui| {
        for index in 0..draft.shapes.len() {
            let shape = draft.shapes[index];
            let mut depth = 0;
            for i in 0..draft.groups.len() {
                let g = draft.groups[i];
                if index == g.start {
                    let disabled = if g.enabled { "" } else { " (disabled)" };
                    let label = format!(
                        "{}{} group {}{disabled}",
                        "    ".repeat(depth),
                        groups::row_operation(g.operation, draft.styles.groups[i]),
                        i + 1
                    );
                    if ui.selectable_label(draft.selected_group == Some(i), label).clicked() {
                        draft.select_group(i);
                    }
                }
                depth += usize::from(g.range().contains(&index));
            }
            let disabled = if shape.enabled { "" } else { " (disabled)" };
            let label = format!(
                "{}. {} {}{disabled}",
                index + 1,
                groups::row_operation(shape.operation, draft.styles.shapes[index]),
                shape_name(shape.shape)
            );
            let selected = draft.selected_group.is_none() && draft.selected == index;
            let clicked = ui.selectable_label(selected, format!("{}{label}", "    ".repeat(depth))).clicked();
            if clicked {
                draft.select_shape(index);
            }
        }
    });
    if draft.selected_group.is_some() {
        changed |= groups::group_controls(ui, draft);
    } else {
        let member = draft.member_group();
        if let Some(p) = draft.shapes.get_mut(draft.selected) {
            groups::viewport_controls(ui, &mut draft.gizmo, !matches!(p.shape, Shape::Sphere { .. }));
            changed |= groups::boolean_controls(
                ui,
                &mut p.operation,
                &mut p.blend,
                &mut p.blend_profile,
                &mut p.relief_edge,
                &mut p.enabled,
                &mut draft.styles.shapes[draft.selected],
            );
            let max = sdf_model::MAX_POSITION;
            if let Some(group) = member {
                let mut local = p.center - group.pivot;
                if xyz(ui, "Member position", &mut local, 0.01, -2.0 * max..=2.0 * max) {
                    p.center = (group.pivot + local).clamp(Vec3::splat(-max), Vec3::splat(max));
                    changed = true;
                }
            } else {
                changed |= xyz(ui, "Position", &mut p.center, 0.01, -max..=max);
            }
            let sizes = sdf_model::MIN_SIZE..=sdf_model::MAX_SIZE;
            match &mut p.shape {
                Shape::Sphere { radius } => {
                    changed |= dimension(ui, "Radius", radius, sizes);
                }
                Shape::Box { size, .. } => {
                    changed |= xyz(ui, "Size", size, 0.01, sizes);
                }
                Shape::Cylinder { radius, height, .. } => {
                    changed |= dimension(ui, "Radius", radius, sizes.clone());
                    changed |= dimension(ui, "Height", height, sizes);
                }
                Shape::ProfiledCylinder { radius, height, width, profile, .. } => {
                    changed |= dimension(ui, "Radius", radius, sizes.clone());
                    changed |= dimension(ui, "Height", height, sizes);
                    let limit = radius.min(*height * 0.5);
                    *width = width.min(limit);
                    let label = match profile {
                        oxy_mesh::sdf::EdgeProfile::Fillet => "Fillet radius",
                        oxy_mesh::sdf::EdgeProfile::Chamfer => "Chamfer width",
                    };
                    changed |= dimension(ui, label, width, 0.0..=limit);
                }
                Shape::ChamferedBox { size, width, .. } => {
                    changed |= xyz(ui, "Size", size, 0.01, sizes);
                    let limit = size.min_element() * 0.5;
                    *width = width.min(limit);
                    changed |= dimension(ui, "Chamfer width", width, 0.0..=limit);
                }
                Shape::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                    let radius_min = |other| if other < sdf_model::MIN_SIZE { sdf_model::MIN_SIZE } else { 0.0 };
                    changed |=
                        dimension(ui, "Bottom radius", bottom_radius, radius_min(*top_radius)..=sdf_model::MAX_SIZE);
                    changed |=
                        dimension(ui, "Top radius", top_radius, radius_min(*bottom_radius)..=sdf_model::MAX_SIZE);
                    changed |= dimension(ui, "Height", height, sizes);
                }
                Shape::Spline { radius, .. } => {
                    changed |= dimension(ui, "Sweep radius", radius, sizes);
                }
                Shape::Capsule { radius, length, .. } => {
                    changed |= dimension(ui, "Radius", radius, sizes);
                    changed |= dimension(ui, "Straight length", length, 0.0..=sdf_model::MAX_SIZE);
                }
                Shape::RoundedBox { size, rounding, .. } => {
                    changed |= xyz(ui, "Size", size, 0.01, sizes);
                    let limit = size.min_element() * 0.5;
                    *rounding = rounding.min(limit);
                    changed |= dimension(ui, "Corner radius", rounding, 0.0..=limit);
                }
            }
            if let Some(degrees) = p.shape.degrees_mut() {
                changed |= xyz(ui, "Rotation (°)", degrees, 0.5, -180.0..=180.0);
            }
        }
    }
    changed |= groups::stack_actions(ui, draft);
    changed
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let busy = ed.documents.iter().any(|doc| doc.job.is_some());
    let can_open_guides = crate::oxyremesh_ui::can_open_after_sdf_bake(ed);
    let baking = ed.job.as_ref().is_some_and(|job| job.label == BAKE_JOB);
    let mut preview_tint = ed.modeling_preview_tint;
    let ray_shading = ray_shading_supported(ed);
    let doc = ed.active_doc_mut();
    let Some(draft) = &mut doc.sdf_draft else { return };
    let scene = &doc.scene;
    let mut open_window = true;
    let mut frame = false;
    let mut save = false;
    let mut bake_plain = false;
    let mut bake_guided = false;
    let mut cancel = false;
    let title = if draft.voxel_sculpt { "Voxel Sculpt (Beta)" } else { "SDF modeling" };
    egui::Window::new(title)
        .default_pos(ctx.content_rect().min + vec2(16.0, 116.0))
        .open(&mut open_window)
        .default_width(330.0)
        .default_height(640.0)
        .vscroll(true)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                crate::widgets::preview_tint_checkbox(ui, &mut preview_tint);
                if draft.can_ray_march() {
                    ui.add_enabled(
                        ray_shading && !draft.interacting(),
                        egui::Checkbox::new(&mut draft.ray_preview, "Ray-marched preview"),
                    )
                    .on_hover_text(
                        "Draw the primitive stack directly while you move a shape. Save and Bake use a mesh.",
                    )
                    .on_disabled_hover_text(
                        "Turn off flat shading, wireframe, backface culling, or glass to use this preview.",
                    );
                }
            });
            let changed = ui
                .add_enabled_ui(!draft.interacting(), |ui| {
                    let mut changed = brush::controls(ui, draft);
                    if draft.brush_operation().is_none() {
                        changed |= shape_controls(ui, draft);
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        let fixed_voxel_spacing = draft.voxel_sculpt
                            || draft.brushes.strokes.iter().any(|stroke| stroke.operation == BrushOperation::AddClay);
                        ui.label(if fixed_voxel_spacing {
                            "Preview cells along starting volume"
                        } else {
                            "Preview cells along longest side"
                        });
                        changed |= ui
                            .add(
                                DragValue::new(&mut draft.resolution)
                                    .range(sdf_model::MIN_RESOLUTION..=sdf_model::MAX_RESOLUTION),
                            )
                            .changed();
                    });
                    changed |= ui
                        .checkbox(&mut draft.adaptive_detail, "Adaptive detail")
                        .on_hover_text(
                            "Keep fine triangles around volume strokes and use larger triangles on smooth areas.",
                        )
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("Color blending");
                        changed |= ui.selectable_value(&mut draft.color_blend_mode, ColorBlendMode::Legacy, "Legacy")
                            .on_hover_text("Use the original colors, including a constant mix across chamfers.").changed();
                        changed |= ui.selectable_value(&mut draft.color_blend_mode, ColorBlendMode::Continuous, "Continuous")
                            .on_hover_text("Fade between colors across smooth and chamfered joins.").changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Mesh smoothing passes");
                        changed |= ui
                            .add(DragValue::new(&mut draft.bake_options.smooth_passes)
                                .range(0..=BakeOptions::MAX_SMOOTH_PASSES))
                            .on_hover_text("Relax the generated mesh while keeping sharp edges. Zero leaves the contour unchanged.")
                            .changed();
                    });
                    changed
                })
                .inner;
            if changed {
                draft.changed();
            }
            if baking {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Baking SDF mesh…");
                });
            } else if draft.completed != Some(draft.revision) {
                let direct = draft.ray_preview && draft.can_ray_march() && ray_shading;
                if !(direct && draft.drag.is_some()) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if direct { "Building mesh for Save and Bake…" } else { "Building preview…" });
                    });
                }
            } else if let Some(error) = draft.error {
                ui.label(error);
            } else if let Some(mesh) = &draft.mesh {
                ui.label(format!("{} triangles", mesh.triangle_count()));
            } else if draft.voxel_sculpt {
                ui.label("No surface. Undo a stroke to restore the volume.");
            } else if draft.brush_operation().is_some() {
                ui.label("No surface. Undo a stroke or switch to Shapes.");
            } else if draft.ray_preview && draft.can_ray_march() && ray_shading {
                ui.label("The preview mesh has no surface at this resolution.");
            } else {
                ui.label("No surface. Add or enable a shape, or adjust the stack.");
            }
            if draft.copy {
                ui.label("The original has surface edits or is unavailable. Save this as a new model.");
            }
            ui.add_enabled_ui(!baking && !draft.interacting(), |ui| {
                crate::widgets::bake_resolution(ui, &mut draft.bake_resolution, sdf_model::MAX_BAKE_RESOLUTION);
            });
            ui.horizontal_wrapped(|ui| {
                frame = ui
                    .add_enabled(draft.mesh.is_some() || !draft.shapes.is_empty(), Button::new("Frame preview"))
                    .clicked();
                let label = if draft.target.is_some() { "Update model" } else { "Save model" };
                save = ui
                    .add_enabled(
                        !busy && draft.save_ready() && draft.has_recipe_changes(scene),
                        Button::new(label).fill(ui.visuals().selection.bg_fill),
                    )
                    .clicked();
                bake_plain = ui.add_enabled(!busy && draft.bake_ready(), Button::new("Bake mesh")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
            bake_guided = ui
                .add_enabled(!busy && draft.bake_ready() && can_open_guides, Button::new("Bake + flow guides…"))
                .on_hover_text("Create a mesh copy and open OxyRemesh flow guides on it.")
                .on_disabled_hover_text(if can_open_guides {
                    "Wait for a finished surface preview."
                } else {
                    "Close the active viewport tool to open a new flow guide draft."
                })
                .clicked();
        });
    if frame {
        let preview = if draft.ray_preview && draft.can_ray_march() && ray_shading {
            draft.stack().bounds(oxy_mesh::Aabb::EMPTY)
        } else {
            draft.mesh.as_ref().map_or(oxy_mesh::Aabb::EMPTY, Mesh::bounds)
        };
        let bounds = draft.selection_box().map_or(preview, |(center, half, rotation, _)| {
            let axes = Mat3::from_quat(rotation);
            let half = axes.x_axis.abs() * half.x + axes.y_axis.abs() * half.y + axes.z_axis.abs() * half.z;
            preview.union(&oxy_mesh::Aabb { min: center - half, max: center + half })
        });
        if bounds.min.is_finite() && bounds.max.is_finite() {
            ed.orbit_pivot = None;
            ed.camera.frame(bounds);
        }
    }
    if !open_window || cancel {
        ed.sdf_draft = None;
    } else if save {
        save_model(ed);
    } else if bake_plain {
        bake(ed);
    } else if bake_guided {
        bake_for_flow_guides(ed);
    } else if !(ctx.dragged_id().is_some() && ray_shapes(ed).is_some()) {
        schedule(ed);
    }
    ed.modeling_preview_tint = preview_tint;
}

/// Retain a visible position and size guide even when the selected cutter
/// doesn't intersect the current result.
pub(crate) fn overlay(ui: &Ui, ed: &Editor, canvas: Rect) {
    let Some(draft) = ed.sdf_draft.as_ref().filter(|_| viewport_active(ed)) else {
        return;
    };
    if let Some(operation) = draft.brush_operation() {
        if !crate::measure_ui::active(ed) {
            brush::overlay(ui, ed, canvas, draft, operation);
        }
        return;
    }
    let Some((center, half, rotation, enabled)) = draft.selection_box() else { return };
    let corners: [Vec3; 8] = std::array::from_fn(|i| {
        let offset = Vec3::new(
            if i & 1 == 0 { -half.x } else { half.x },
            if i & 2 == 0 { -half.y } else { half.y },
            if i & 4 == 0 { -half.z } else { half.z },
        );
        center + rotation * offset
    });
    let ppp = ed.pixels_per_point;
    let full = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    let panes = crate::split_view::pane_rects(ed.split, full, ed.split_ratio);
    let count = if ed.split.is_split() { 2 } else { 1 };
    let color = if enabled { ui.visuals().selection.stroke.color } else { ui.visuals().weak_text_color() };
    let stroke = Stroke::new(1.0, color);
    for (camera, [x, y, width, height]) in ed.pane_cameras().into_iter().zip(panes).take(count) {
        let pane = Rect::from_min_size(pos2(x, y) / ppp, vec2(width, height) / ppp);
        let painter = ui.painter_at(canvas.intersect(pane));
        let points = corners.map(|p| camera.project(p, Vec2::new(width, height)).map(|p| pos2(p.x + x, p.y + y) / ppp));
        for (i, a) in points.iter().enumerate() {
            for axis in [1, 2, 4] {
                if i & axis == 0
                    && let (Some(a), Some(b)) = (*a, points[i | axis])
                {
                    painter.line_segment([a, b], stroke);
                }
            }
        }
    }
}

pub(crate) fn viewport_active(ed: &Editor) -> bool {
    ed.sdf_draft.is_some() && !ed.patch_comparing() && ed.oxymorph_comparison().is_none() && ed.viewing_shot().is_none()
}

pub(crate) fn dragging(ed: &Editor) -> bool {
    ed.sdf_draft.as_ref().is_some_and(Draft::interacting)
}

pub(crate) fn gizmo_layout(ed: &Editor) -> Option<(GizmoMode, pose::Layout)> {
    let draft = ed.sdf_draft.as_ref().filter(|draft| draft.brush_operation().is_none())?;
    let is_group = draft.selected_group.is_some();
    let (center, rotation, uniform) = if let Some(i) = draft.selected_group {
        let world = draft.world(Some(i));
        (world.center, world.rotation, true)
    } else {
        let p = *draft.shapes.get(draft.selected)?;
        let (world, rotation) = draft.world(draft.group_for(draft.selected)).transform_shape(p);
        (world.center, rotation, matches!(p.shape, Shape::Sphere { .. }))
    };
    let mode = draft.gizmo;
    let axes = if mode == GizmoMode::Move || (mode == GizmoMode::Scale && is_group) {
        Mat3::IDENTITY
    } else {
        Mat3::from_quat(rotation)
    };
    let mut layout = ed.gizmo_layout_at(mode, center, axes)?;
    if uniform && mode == GizmoMode::Scale {
        layout.axes = [None; 3];
        layout.planes = [None; 3];
    }
    Some((mode, layout))
}

pub(crate) fn start_drag(ed: &mut Editor, pixel: Vec2) -> bool {
    if !ed.pointer_in_canvas() {
        return false;
    }
    if ed.sdf_draft.as_ref().is_some_and(|draft| draft.brush_operation().is_some()) {
        return brush::start(ed, pixel);
    }
    let Some((mode, layout)) = gizmo_layout(ed) else { return false };
    let local = ed.canvas_local(pixel);
    let Some(handle) = layout.pick(local, pose::PICK_PT * ed.pixels_per_point) else { return false };
    let input = ed.gizmo_drag_input(&layout, mode, handle, local);
    let draft = ed.sdf_draft.as_mut().expect("layout belongs to a draft");
    let original = if let Some(i) = draft.selected_group {
        DragTarget::Group(i, draft.groups[i])
    } else {
        DragTarget::Shape(draft.selected, draft.shapes[draft.selected])
    };
    draft.drag = Some(ShapeDrag { start: pixel, original, revision: draft.revision, input });
    true
}

// Use the changed radial axis on an axis or plane drag, and preserve the
// same factor for uniform scaling. The cross section stays circular.
fn radial_scale(scale: Vec3) -> f32 {
    if (scale.x - 1.0).abs() >= (scale.z - 1.0).abs() { scale.x } else { scale.z }
}

fn euler_degrees(rotation: Quat) -> Vec3 {
    let (z, y, x) = rotation.normalize().to_euler(EulerRot::ZYX);
    (Vec3::new(x, y, z) * (180.0 / std::f32::consts::PI)).clamp(Vec3::splat(-180.0), Vec3::splat(180.0))
}

pub(crate) fn move_drag(ed: &mut Editor, pixel: Vec2) -> bool {
    if brush::move_to(ed, pixel) {
        return true;
    }
    let snap = ed.active_modifiers().shift || ed.gizmo_snap;
    let Some(draft) = ed.sdf_draft.as_mut() else { return false };
    let Some(drag) = &mut draft.drag else { return false };
    drag.input.delta = pixel - drag.start;
    drag.input.snap = snap.then_some(pose::Snap::DEFAULT);
    let transform = pose::drag_transform(&drag.input);
    let mode = drag.input.mode;
    let axes = drag.input.axis_dirs;
    let (index, mut shape) = match drag.original {
        DragTarget::Group(index, original) => {
            let group = groups::drag_group(original, draft.world(draft.stack().group_parent(index)), mode, transform);
            if group != draft.groups[index] {
                let previous = std::mem::replace(&mut draft.groups[index], group);
                if draft.stack().valid() {
                    draft.changed();
                } else {
                    draft.groups[index] = previous;
                }
            }
            return true;
        }
        DragTarget::Shape(index, original) => (index, original),
    };
    let member = draft.world(draft.group_for(index));
    match mode {
        GizmoMode::Move => {
            let limit = Vec3::splat(sdf_model::MAX_POSITION);
            let delta = member.inverse_delta(transform.translate);
            shape.center = (shape.center + delta).clamp(-limit, limit);
        }
        GizmoMode::Scale if transform.linear != Mat3::IDENTITY => {
            let scale = Vec3::from_array(axes.map(|axis| (transform.linear * axis).length()));
            let clamp = |size: f32| size.clamp(sdf_model::MIN_SIZE, sdf_model::MAX_SIZE);
            match &mut shape.shape {
                Shape::Sphere { radius } => *radius = clamp(*radius * scale.x),
                Shape::Box { size, .. } => *size = (*size * scale).map(clamp),
                Shape::Cylinder { radius, height, .. } => {
                    *radius = clamp(*radius * radial_scale(scale));
                    *height = clamp(*height * scale.y);
                }
                Shape::ProfiledCylinder { radius, height, width, .. } => {
                    *radius = clamp(*radius * radial_scale(scale));
                    *height = clamp(*height * scale.y);
                    *width = (*width * scale.min_element()).min(radius.min(*height * 0.5));
                }
                Shape::ChamferedBox { size, width, .. } => {
                    *size = (*size * scale).map(clamp);
                    *width = (*width * scale.min_element()).min(size.min_element() * 0.5);
                }
                Shape::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                    oxy_mesh::sdf::scale_cylinder_radii(bottom_radius, top_radius, radial_scale(scale));
                    *height = clamp(*height * scale.y);
                }
                Shape::Spline { controls, radius, .. } => {
                    controls.resize(radius, scale.element_product().cbrt());
                }
                Shape::Capsule { radius, length, .. } => {
                    *radius = clamp(*radius * radial_scale(scale));
                    *length = (*length * scale.y).clamp(0.0, sdf_model::MAX_SIZE);
                }
                Shape::RoundedBox { size, rounding, .. } => {
                    *size = (*size * scale).map(clamp);
                    *rounding = (*rounding * scale.min_element()).min(size.min_element() * 0.5);
                }
            }
        }
        GizmoMode::Rotate if transform.linear != Mat3::IDENTITY => {
            let delta = Quat::from_mat3(&transform.linear);
            let local = member.rotation.conjugate() * delta * member.rotation;
            let rotation = local * shape.shape.rotation();
            if let Some(degrees) = shape.shape.degrees_mut() {
                *degrees = euler_degrees(rotation);
            }
        }
        _ => {}
    }
    if shape.valid() && shape != draft.shapes[index] {
        let previous = std::mem::replace(&mut draft.shapes[index], shape);
        if draft.stack().valid() {
            draft.changed();
        } else {
            draft.shapes[index] = previous;
        }
    }
    true
}

pub(crate) fn end_drag(ed: &mut Editor, cancel: bool) -> bool {
    let dpi = ed.pixels_per_point;
    let Some(draft) = ed.sdf_draft.as_mut() else { return false };
    let ended_brush = if cancel { brush::cancel(draft) } else { brush::end(draft, dpi) };
    if ended_brush {
        return true;
    }
    let Some(drag) = draft.drag.take() else { return false };
    if draft.revision != drag.revision {
        if cancel {
            match drag.original {
                DragTarget::Shape(i, p) => draft.shapes[i] = p,
                DragTarget::Group(i, g) => draft.groups[i] = g,
            }
        }
        // A gesture may have left a low-resolution mesh visible.
        // Rebuild at the requested resolution before saving or baking.
        draft.changed();
    }
    true
}

pub(crate) fn brush_history(ed: &mut Editor, redo: bool) -> bool {
    if !viewport_active(ed) {
        return false;
    }
    let Some(draft) = ed.sdf_draft.as_mut().filter(|draft| draft.brush_operation().is_some()) else { return false };
    if draft.brushes.drag.is_some() || draft.brushes.editing_curve() {
        if !redo {
            brush::cancel(draft);
        }
    } else if brush::history(draft, redo) {
        draft.changed();
    }
    true
}

pub(crate) fn can_step_brush(ed: &Editor, redo: bool) -> Option<bool> {
    let draft = ed.sdf_draft.as_ref().filter(|d| d.brush_operation().is_some() && viewport_active(ed))?;
    Some(draft.brushes.can_step(redo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_topo::sdf_model::BrushOperation;

    pub(super) fn wait_preview(ed: &mut Editor) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while ed.job.is_some() {
            assert!(std::time::Instant::now() < end, "timed out building SDF preview");
            ed.poll_job();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn grouped_sdf_matches_the_bake_and_reopened_project() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        ed.scene = Scene::empty();
        ed.canvas = [16.0, 30.0, 800.0, 600.0];
        let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
        ed.camera.frame(oxy_mesh::Aabb { min: Vec3::splat(-1.0), max: Vec3::ONE });
        ed.camera.snap(0.0, 0.0);
        let block = Primitive::new(
            Shape::RoundedBox { size: Vec3::new(1.9, 1.5, 1.0), rounding: 0.1, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let cutter = Primitive::new(
            Shape::Cylinder { radius: 0.16, height: 2.0, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let trim = Primitive {
            blend: 0.05,
            ..Primitive::new(Shape::Sphere { radius: 1.3 }, Vec3::ZERO, Operation::Intersect)
        };
        let mut draft = Draft::new(Vec3::ZERO, vec![block, cutter, trim], 1.9);
        draft.select_shape(1);
        assert!(draft.group_through(2));
        draft.groups[0].operation = Operation::Subtract;
        draft.groups[0].blend = 0.04;
        draft.groups[0].degrees = Vec3::X * 90.0;
        draft.groups[0].scale = 1.35;
        draft.resolution = 64;
        draft.ray_preview = true;
        ed.sdf_draft = Some(draft);
        schedule(&mut ed);
        wait_preview(&mut ed);

        let (_, layout) = gizmo_layout(&ed).unwrap();
        ed.pointer_moved(origin + layout.center);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(origin + layout.center + Vec2::X * 34.0));
        schedule(&mut ed);
        let stack = ray_shapes(&ed).unwrap();
        assert!(stack.groups[0].center.x > 0.05);
        assert_eq!(stack.primitives, [block, cutter, trim]);
        assert!(ed.job.is_none(), "the group updates the ray preview before remeshing");
        let group = stack.groups[0];
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);

        let hole = group.center + Vec3::Z;
        let solid = Vec3::new(-0.5, 0.0, 1.0);
        let check = |mesh: &Mesh| {
            assert!(mesh.raycast(hole, Vec3::NEG_Z).is_none(), "the moved group cuts the opening");
            assert!(mesh.raycast(solid, Vec3::NEG_Z).is_some());
        };
        let preview = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap();
        check(preview);
        let preview = preview.to_data();
        save_model(&mut ed);
        let bytes = oxy_doc::format::encode(&ed.scene.to_data());
        let mut reopened = Editor::for_tests();
        reopened.scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        check(&reopened.scene.active().mesh);
        open(&mut reopened);
        wait_preview(&mut reopened);
        let draft = reopened.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.groups, [group]);
        assert_eq!(draft.shapes, [block, cutter, trim]);
        assert_eq!(draft.mesh.as_ref().unwrap().to_data(), preview);
        draft.bake_resolution = Some(128);
        bake(&mut reopened);
        wait_preview(&mut reopened);
        let baked = reopened.scene.active();
        check(&baked.mesh);
        assert!(baked.mesh.triangle_count() > preview.triangles.len());
        assert!(baked.sdf_model.is_none());
    }

    #[test]
    fn styled_sdf_reopens_for_in_place_edits_and_rebakes_vertex_colors() {
        let mut ed = Editor::for_tests();
        ed.scene = Scene::empty();
        let body = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mask = Primitive::new(Shape::Sphere { radius: 0.38 }, Vec3::Z, Operation::Add);
        let mut draft = Draft::new(Vec3::ZERO, vec![body, mask], 2.0);
        draft.groups.push(Group { operation: Operation::Intersect, blend: 0.12, ..Group::new(1, 1, Vec3::ZERO) });
        draft.styles.shapes[0].color = Some([220, 40, 32]);
        draft.styles.groups[0] = OperandStyle { color: Some([20, 50, 230]), paint_only: true };
        let styles = draft.styles;
        draft.resolution = 32;
        ed.sdf_draft = Some(draft);
        schedule(&mut ed);
        wait_preview(&mut ed);

        let check = |mesh: &Mesh, paint_channel: usize| {
            let color_at = |p: Vec3| {
                let i = mesh
                    .positions
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.distance_squared(p).total_cmp(&b.distance_squared(p)))
                    .unwrap()
                    .0;
                assert!(mesh.positions[i].distance(p) < 0.15);
                mesh.color[i]
            };
            assert!(color_at(Vec3::NEG_Z).x > 0.8);
            assert!(color_at(Vec3::Z)[paint_channel] > 0.8);
            assert!(color_at(Vec3::Z).x < 0.25);
            assert!(mesh.bounds().max.z <= 1.01);
        };
        check(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap(), 2);
        save_model(&mut ed);
        let bytes = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        let id = ed.scene.active().id;
        check(&ed.scene.active().mesh, 2);

        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.target.unwrap().0, id);
        assert_eq!(draft.styles, styles);
        draft.styles.groups[0].color = Some([20, 240, 45]);
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 1);
        assert_eq!(ed.scene.active().id, id);
        check(&ed.scene.active().mesh, 1);

        open(&mut ed);
        wait_preview(&mut ed);
        ed.sdf_draft.as_mut().unwrap().bake_resolution = Some(64);
        bake(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2);
        check(&ed.scene.active().mesh, 1);
    }

    #[test]
    fn sdf_group_edits_keep_member_ranges_and_root_order() {
        let p = Primitive::new(Shape::Sphere { radius: 0.33 }, Vec3::ZERO, Operation::Add);
        let mut draft =
            Draft::new(Vec3::ZERO, (0..5).map(|i| Primitive { center: Vec3::X * i as f32, ..p }).collect(), 5.0);
        draft.shapes[1].operation = Operation::Subtract;
        draft.shapes[1].blend = 0.2;
        draft.styles.shapes[1].color = Some([30, 120, 240]);
        draft.select_shape(1);
        assert!(draft.group_through(2));
        assert_eq!(draft.groups[0].operation, Operation::Subtract);
        assert_eq!(draft.groups[0].blend, 0.2);
        assert_eq!(draft.shapes[1].operation, Operation::Add);
        draft.styles.groups[0].color = Some([1, 2, 3]);
        draft.select_shape(3);
        assert!(draft.group_through(4));
        draft.styles.groups[1].paint_only = true;
        assert!(draft.move_selection(true));
        assert_eq!(draft.groups[0].range(), 1..3);
        assert_eq!(draft.shapes[1].center.x, 3.0);
        assert_eq!(draft.shapes[3].center.x, 1.0);
        assert!(draft.styles.groups[0].paint_only);
        assert_eq!(draft.styles.groups[1].color, Some([1, 2, 3]));
        assert_eq!(draft.styles.shapes[3].color, Some([30, 120, 240]));
        draft.insert_shape(Primitive { center: Vec3::X * 6.0, ..p });
        assert_eq!(draft.groups[0].range(), 1..4);
        assert_eq!(draft.groups[1].range(), 4..6);
        assert!(draft.move_selection(true));
        assert_eq!(draft.shapes[2].center.x, 6.0);
        assert_eq!(draft.styles.shapes[2], OperandStyle::default());
        assert_eq!(draft.styles.shapes[4].color, Some([30, 120, 240]));
        draft.select_group(0);
        draft.remove_selection();
        assert_eq!(draft.styles.groups[0].color, Some([1, 2, 3]));
        assert_eq!(draft.styles.groups[1], OperandStyle::default());
        assert_eq!(draft.styles.shapes[1].color, Some([30, 120, 240]));
        assert!(draft.stack().valid());
    }

    #[test]
    fn high_resolution_sdf_bake_keeps_the_saved_model_and_opens_flow_guides() {
        let mut ed = Editor::for_tests();
        ed.scene = Scene::empty();
        let shape = Primitive::new(
            Shape::Box { size: Vec3::new(1.0, 0.04, 0.04), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        // Position the cutter between the 64-cell grid samples.
        let cutter = Primitive::new(
            Shape::Box { size: Vec3::new(0.012, 0.012, 0.1), degrees: Vec3::ZERO },
            Vec3::new(0.0078125, 0.0034375, 0.0),
            Operation::Subtract,
        );
        let mut draft = Draft::new(Vec3::ZERO, vec![shape, cutter], 1.0);
        draft.resolution = 64;
        ed.sdf_draft = Some(draft);
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let model = ed.scene.active().id;
        let model_data = ed.scene.active().sdf_model.clone().unwrap();
        let preview_count = ed.scene.active().mesh.triangle_count();
        let ray_origin = cutter.center + Vec3::Z;
        assert!(ed.scene.active().mesh.raycast(ray_origin, Vec3::NEG_Z).is_some());

        open(&mut ed);
        ed.sdf_draft.as_mut().unwrap().bake_resolution = Some(sdf_model::MAX_BAKE_RESOLUTION);
        let started = std::time::Instant::now();
        bake_for_flow_guides(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 1);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().triangle_count(), preview_count);
        wait_preview(&mut ed);

        assert_eq!(ed.scene.pieces.len(), 2, "{}", ed.status);
        let count = ed.scene.active().mesh.triangle_count();
        eprintln!("SDF 512-cell bake: {preview_count} preview → {count} baked triangles in {:?}", started.elapsed());
        assert!(count > 30 * preview_count, "expected the 512 grid: {count} vs {preview_count}");
        assert!(ed.scene.active().mesh.raycast(ray_origin, Vec3::NEG_Z).is_none(), "the fine bake resolves the hole");
        assert!(ed.scene.active().sdf_model.is_none());
        assert_eq!(ed.scene.get(model).unwrap().sdf_model.as_deref(), Some(model_data.as_ref()));
        assert_eq!(ed.scene.get(model).unwrap().mesh.triangle_count(), preview_count);
        assert!(crate::oxyremesh_ui::viewport_active(&ed));
        assert_eq!(crate::oxyremesh_ui::covered_sdf_source(&ed), Some(model));
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), 1);
        assert_eq!(ed.scene.get(model).unwrap().sdf_model.as_deref(), Some(model_data.as_ref()));
    }

    #[test]
    fn live_voxel_pages_keep_the_settled_mesh_until_release() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        ed.scene = Scene::empty();
        open_voxel(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let center = ed.canvas_size() * 0.5;
        let depth = ed.canvas_size().y * 0.30;
        let (origin, ray) = ed.camera.ray(center, ed.canvas_size());
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.enable_viewport_pages = true;
        let solid = draft.mesh.as_ref().unwrap().topology_version();
        let draw = |ed: &mut Editor, fraction: f32| {
            ed.pointer_moved(center + Vec2::Y * depth * fraction);
            schedule(ed);
            wait_preview(ed);
        };
        ed.pointer_moved(center);
        ed.pointer_down(PointerButton::Primary);
        draw(&mut ed, 1.0);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.mesh.as_ref().unwrap().topology_version(), solid);
        let pages = draft.live_pages().unwrap();
        assert!(pages.len() > 1);
        assert!(pages.values().all(|(_, mesh)| mesh.raycast(origin, ray).is_none()));
        let ids: Vec<_> = pages.values().map(|(id, _)| *id).collect();
        draw(&mut ed, 0.0);
        let pages = ed.sdf_draft.as_mut().unwrap().live_pages().unwrap();
        assert!(pages.values().any(|(_, mesh)| mesh.raycast(origin, ray).is_some()));
        assert!(pages.values().any(|(id, _)| ids.contains(id)));

        draw(&mut ed, 1.0);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.live_pages().is_none());
        assert!(draft.ready());
        assert!(draft.mesh.as_ref().unwrap().raycast(origin, ray).is_none());
        ed.undo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().raycast(origin, ray).is_some());
    }

    #[test]
    fn converted_mesh_sculpts_and_reopens_without_the_original_piece() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        let original = Piece::new("Source", oxy_mesh::primitives::icosphere(2, 1.0));
        let original_id = original.id;
        let original_data = original.mesh.to_data();
        ed.scene = Scene::new(original);
        open_mesh(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.scene.active().visible);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert!(draft.ready());
        assert_eq!(draft.preview_target(), Some(original_id));
        let base = draft.mesh.as_ref().unwrap().to_data();

        ed.camera.snap(0.0, 0.0);
        ed.pointer_moved(ed.canvas_size() * 0.5);
        ed.pointer_down(PointerButton::Primary);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert_eq!(draft.brushes.strokes.len(), 1);
        assert_ne!(draft.mesh.as_ref().unwrap().to_data(), base);
        save_model(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2);
        assert!(!ed.scene.get(original_id).unwrap().visible);
        assert_eq!(ed.scene.get(original_id).unwrap().mesh.to_data(), original_data);

        ed.undo();
        assert_eq!(ed.scene.pieces.len(), 1);
        assert!(ed.scene.get(original_id).unwrap().visible);
        ed.redo();
        assert_eq!(ed.scene.pieces.len(), 2);
        assert!(!ed.scene.get(original_id).unwrap().visible);

        let mut saved = ed.scene.to_data();
        saved.pieces.retain(|piece| piece.sdf_model.is_some());
        saved.active = 0;
        ed.scene = Scene::from_data(oxy_doc::format::decode(&oxy_doc::format::encode(&saved)).unwrap()).unwrap();
        open(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.brushes.strokes.len(), 1);
        assert!(draft.source.is_some());
        draft.resolution = 48;
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().ready());
    }

    #[test]
    fn adaptive_detail_persists_through_save_reopen_and_update_undo() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        let uniform = draft.mesh.as_ref().unwrap().triangle_count();
        draft.adaptive_detail = true;
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let adaptive = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().triangle_count();
        assert!(adaptive < uniform);
        save_model(&mut ed);

        let encoded = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap();
        let id = ed.scene.active().id;
        open(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.adaptive_detail);
        assert_eq!(draft.target.map(|(target, _)| target), Some(id));
        assert_eq!(draft.mesh.as_ref().unwrap().triangle_count(), adaptive);
        draft.adaptive_detail = false;
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert_eq!(ed.scene.active().id, id);
        assert_eq!(ed.scene.active().mesh.triangle_count(), uniform);
        ed.undo();
        assert!(ed.scene.active().sdf_model.as_ref().unwrap().adaptive_detail);
        assert_eq!(ed.scene.active().mesh.triangle_count(), adaptive);
    }

    #[test]
    fn volume_brushes_keep_continuous_draft_strokes_with_undo_and_reopen() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        let before = ed.scene.active().mesh.to_data();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let center = ed.canvas_size() * 0.5;
        let base = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        ed.sdf_draft.as_mut().unwrap().brushes.tool = Some(BrushOperation::Add);
        let drag = |ed: &mut Editor| {
            ed.pointer_moved(center);
            ed.pointer_down(PointerButton::Primary);
            assert!(ed.pointer_moved(center + Vec2::X * 56.0));
            let pending = ed.sdf_draft.as_ref().unwrap().brushes.drag.as_ref().unwrap();
            assert!(pending.stroke.points.len() > 2);
        };
        drag(&mut ed);
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.drag.as_ref().unwrap().source.is_some());
        bake(&mut ed);
        assert!(!ed.history.can_undo(), "a drag preview must never be baked");
        ed.cancel_drag();
        assert!(ed.sdf_draft.as_ref().unwrap().brushes.strokes.is_empty());
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), base);
        schedule(&mut ed);
        wait_preview(&mut ed);

        drag(&mut ed);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let built = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        assert_ne!(built, base);
        ed.sdf_draft.as_mut().unwrap().brushes.tool = Some(BrushOperation::Subtract);
        drag(&mut ed);
        schedule(&mut ed);
        wait_preview(&mut ed);
        let first_carve_preview = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        assert!(ed.pointer_moved(center + Vec2::new(56.0, 32.0)));
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_ne!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), first_carve_preview);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let carved = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        assert_ne!(carved, built);
        assert_eq!(ed.scene.active().mesh.to_data(), before);

        ed.undo();
        assert!(ed.can_redo());
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), built);
        ed.redo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), carved);

        ed.sdf_draft.as_mut().unwrap().brushes.tool = Some(BrushOperation::Smooth);
        drag(&mut ed);
        ed.pointer_released();
        schedule(&mut ed);
        wait_preview(&mut ed);
        let smoothed = ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data();
        assert_ne!(smoothed, carved);
        ed.undo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), carved);
        ed.redo();
        schedule(&mut ed);
        wait_preview(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().mesh.as_ref().unwrap().to_data(), smoothed);

        save_model(&mut ed);
        assert_eq!(ed.history.undo_labels().collect::<Vec<_>>(), ["Save SDF model"]);
        let saved = ed.scene.active().sdf_model.as_ref().unwrap().brush_strokes.clone();
        assert_eq!(
            saved.iter().map(|s| s.operation).collect::<Vec<_>>(),
            [BrushOperation::Add, BrushOperation::Subtract, BrushOperation::Smooth],
        );
        assert_eq!(saved.iter().map(|s| s.amount).collect::<Vec<_>>(), [0.35, 0.35, 0.7]);
        let encoded = oxy_doc::format::encode(&ed.scene.to_data());
        ed.scene = Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap();
        let model = ed.scene.active().sdf_model.as_ref().unwrap();
        assert!(model.matches(&ed.scene.active().mesh));
        open(&mut ed);
        assert_eq!(ed.sdf_draft.as_ref().unwrap().brushes.strokes, saved);
    }

    #[test]
    fn ray_preview_uses_live_shapes_and_defers_meshing_until_release() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        ed.canvas = [16.0, 30.0, 800.0, 600.0];
        let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.ray_preview = true;
        let old_mesh = draft.mesh.as_ref().unwrap().to_data();
        let initial = draft.shapes[0];

        let (_, layout) = gizmo_layout(&ed).unwrap();
        ed.pointer_moved(origin + layout.center);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(origin + layout.center + Vec2::X * 24.0));
        schedule(&mut ed);
        let shapes = ray_shapes(&ed).unwrap();
        assert!(shapes.primitives[0].center.x > initial.center.x);
        assert!(ed.job.is_none());
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert_eq!(draft.mesh.as_ref().unwrap().to_data(), old_mesh);
        assert!(!draft.save_ready());

        ed.pointer_released();
        schedule(&mut ed);
        assert!(ed.job.is_some());
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_ref().unwrap();
        assert!(draft.save_ready());
        assert_ne!(draft.mesh.as_ref().unwrap().to_data(), old_mesh);

        ed.view.wireframe = true;
        assert!(ray_shapes(&ed).is_none());
        ed.view.wireframe = false;
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.brushes.tool = Some(BrushOperation::Add);
        assert!(ray_shapes(&ed).is_none());
        assert!(ed.sdf_draft.as_ref().unwrap().ready(), "volume brushes use the settled mesh");

        ed.sdf_draft.as_mut().unwrap().brushes.tool = None;
        save_model(&mut ed);
        let saved = ed.scene.active();
        let id = saved.id;
        let model = saved.sdf_model.clone().unwrap();
        assert!(model.matches(&saved.mesh));
        open(&mut ed);
        wait_preview(&mut ed);
        assert!(ray_shapes(&ed).is_none(), "the next draft starts with the mesh preview");
        ed.sdf_draft.as_mut().unwrap().ray_preview = true;
        bake(&mut ed);
        assert_ne!(ed.scene.active().id, id);
        assert!(ed.scene.active().mesh.triangle_count() > 0);
        assert_eq!(ed.scene.get(id).unwrap().sdf_model.as_ref(), Some(&model));
    }

    #[test]
    fn viewport_transforms_edit_only_the_draft_and_wait_for_the_final_surface() {
        use crate::editor::PointerButton;

        let mut ed = Editor::for_tests();
        ed.canvas = [16.0, 30.0, 800.0, 600.0];
        let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
        let before = ed.scene.active().mesh.to_data();
        open_new(&mut ed);
        wait_preview(&mut ed);
        ed.camera.snap(0.0, 0.0);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.add(Shape::Box { size: Vec3::new(0.8, 0.5, 1.2), degrees: Vec3::ZERO });
        draft.changed();
        let initial = draft.shapes[1];

        let (_, layout) = gizmo_layout(&ed).unwrap();
        let start = origin + layout.center;
        ed.pointer_moved(start);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(start + Vec2::new(24.0, 0.0)));
        schedule(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        assert!(draft.drag.is_some(), "a preview job must not end the gesture");
        assert!(draft.shapes[1].center.x > initial.center.x);
        ed.cancel_drag();
        assert_eq!(ed.sdf_draft.as_ref().unwrap().shapes[1], initial);
        schedule(&mut ed);
        wait_preview(&mut ed);

        ed.sdf_draft.as_mut().unwrap().gizmo = GizmoMode::Scale;
        let (_, layout) = gizmo_layout(&ed).unwrap();
        let axis = layout.axes[0].unwrap();
        ed.pointer_moved(origin + axis);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(origin + axis + (axis - layout.center) * 0.5));
        ed.pointer_released();
        let scaled = ed.sdf_draft.as_ref().unwrap().shapes[1];
        assert!(matches!(scaled.shape, Shape::Box { size, .. }
            if size.abs_diff_eq(Vec3::new(1.2, 0.5, 1.2), 1e-4)));

        ed.sdf_draft.as_mut().unwrap().gizmo = GizmoMode::Rotate;
        let (_, layout) = gizmo_layout(&ed).unwrap();
        let radius = layout.rings.as_ref().unwrap().view_radius;
        let start = origin + layout.center + Vec2::X * radius;
        ed.pointer_moved(start);
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(origin + layout.center + Vec2::Y * radius));
        ed.pointer_released();
        let rotated = ed.sdf_draft.as_ref().unwrap().shapes[1];
        assert!(matches!(rotated.shape, Shape::Box { degrees, .. } if degrees.z.abs() > 80.0));
        assert_eq!(rotated.center, initial.center);
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        save_model(&mut ed);
        assert!(ed.sdf_draft.is_some(), "an earlier preview must not be saved");
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let model = ed.scene.active().sdf_model.as_ref().unwrap();
        assert_eq!(model.primitives[1], rotated);
        assert!(model.matches(&ed.scene.active().mesh));
        ed.undo();
        assert_eq!(ed.scene.active().mesh.to_data(), before);
    }

    #[test]
    fn editing_updates_the_same_piece_and_undo_swaps_its_mesh_and_recipe() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let id = ed.scene.active().id;
        let before = ed.scene.active().mesh.to_data();
        let old_recipe = ed.scene.active().sdf_model.clone();

        open(&mut ed);
        let (_, layout) = gizmo_layout(&ed).unwrap();
        ed.pointer_moved(layout.center);
        ed.pointer_down(crate::editor::PointerButton::Primary);
        assert!(ed.pointer_moved(layout.center + Vec2::X * 30.0));
        ed.cancel_drag();
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert!(ed.sdf_draft.is_some(), "a cancelled drag must not count as a recipe update");

        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.shapes[0].shape = Shape::Sphere { radius: 0.25 };
        draft.resolution = 40;
        draft.revision += 1;
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        assert_eq!(ed.scene.active().id, id);
        let after = ed.scene.active().mesh.to_data();
        let new_recipe = ed.scene.active().sdf_model.clone();
        assert_ne!(after, before);
        assert_ne!(old_recipe, new_recipe);
        ed.undo();
        assert_eq!(ed.scene.active().id, id);
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        assert_eq!(ed.scene.active().sdf_model, old_recipe);
        ed.redo();
        assert_eq!(ed.scene.active().mesh.to_data(), after);
        assert_eq!(ed.scene.active().sdf_model, new_recipe);
    }

    #[test]
    fn editable_shape_stack_survives_reopen_reorder_undo_and_bake() {
        let mut ed = Editor::for_tests();
        ed.scene = Scene::empty();
        open_new(&mut ed);
        wait_preview(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.resolution = 36;
        draft.add(Shape::Cylinder { radius: 0.65, height: 2.2, degrees: Vec3::X * 25.0 });
        let shape = &mut draft.shapes[draft.selected];
        shape.center = Vec3::ZERO;
        shape.operation = Operation::Intersect;
        shape.blend = 0.12;
        draft.add(Shape::Capsule { radius: 0.25, length: 1.6, degrees: Vec3::Z * 45.0 });
        let shape = &mut draft.shapes[draft.selected];
        shape.operation = Operation::Subtract;
        shape.blend = 0.18;
        shape.enabled = false;
        draft.move_selected_shape(1);
        let original = draft.shapes.clone();
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);

        let bytes = oxy_doc::format::encode(&ed.scene.to_data());
        let mut reopened = Editor::for_tests();
        reopened.scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        let id = reopened.scene.active().id;
        open(&mut reopened);
        wait_preview(&mut reopened);
        let draft = reopened.sdf_draft.as_mut().unwrap();
        assert_eq!(draft.shapes, original);
        draft.selected = 1;
        draft.shapes[1].enabled = true;
        draft.move_selected_shape(2);
        draft.changed();
        let updated = draft.shapes.clone();
        schedule(&mut reopened);
        wait_preview(&mut reopened);
        save_model(&mut reopened);
        let recipe = |editor: &Editor| editor.scene.get(id).unwrap().sdf_model.as_ref().unwrap().primitives.clone();
        assert_eq!(recipe(&reopened), updated);
        reopened.undo();
        assert_eq!(recipe(&reopened), original);
        reopened.redo();
        assert_eq!(recipe(&reopened), updated);

        open(&mut reopened);
        wait_preview(&mut reopened);
        bake(&mut reopened);
        assert_ne!(reopened.scene.active().id, id);
        assert!(reopened.scene.active().sdf_model.is_none());
        assert!(reopened.scene.active().mesh.triangle_count() > 0);
        assert_eq!(recipe(&reopened), updated);
        reopened.undo();
        assert_eq!(reopened.scene.active().id, id);
        assert_eq!(recipe(&reopened), updated);

        open(&mut reopened);
        wait_preview(&mut reopened);
        let draft = reopened.sdf_draft.as_mut().unwrap();
        for shape in &mut draft.shapes {
            shape.enabled = false;
        }
        draft.changed();
        schedule(&mut reopened);
        wait_preview(&mut reopened);
        let draft = reopened.sdf_draft.as_ref().unwrap();
        assert!(draft.save_ready());
        assert!(!draft.bake_ready());
        save_model(&mut reopened);
        let bytes = oxy_doc::format::encode(&reopened.scene.to_data());
        reopened.scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        let restored = reopened.scene.active();
        assert_eq!(restored.mesh.triangle_count(), 0);
        let shapes = &restored.sdf_model.as_ref().unwrap().primitives;
        assert_eq!(shapes.len(), updated.len());
        assert!(shapes.iter().all(|shape| !shape.enabled));
        open(&mut reopened);
        wait_preview(&mut reopened);
        let draft = reopened.sdf_draft.as_mut().unwrap();
        draft.shapes[0].enabled = true;
        draft.changed();
        schedule(&mut reopened);
        wait_preview(&mut reopened);
        assert!(reopened.sdf_draft.as_ref().unwrap().ready());
    }

    #[test]
    fn saving_after_surface_edits_can_only_add_a_copy() {
        let mut ed = Editor::for_tests();
        open_new(&mut ed);
        wait_preview(&mut ed);
        save_model(&mut ed);
        let id = ed.scene.active().id;
        let piece_count = ed.scene.pieces.len();
        open(&mut ed);
        let draft = ed.sdf_draft.as_mut().unwrap();
        draft.shapes[0].center += Vec3::Y * 0.5;
        draft.changed();
        schedule(&mut ed);
        wait_preview(&mut ed);
        ed.scene.active_mut().mesh.mask[0] = 1.0;
        save_model(&mut ed);
        assert!(ed.sdf_draft.as_ref().unwrap().copy);
        assert_eq!(ed.scene.pieces.len(), piece_count);
        save_model(&mut ed);
        assert_eq!(ed.scene.get(id).unwrap().mesh.mask[0], 1.0);
        assert_eq!(ed.scene.pieces.len(), piece_count + 1);
        assert!(ed.scene.active().sdf_model.is_some());
    }

    #[test]
    fn an_old_sdf_revision_cannot_replace_the_preview_or_be_baked() {
        let mut ed = Editor::for_tests();
        let shape = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut draft = Draft::new(shape.center, vec![shape], 2.0);
        let old = Preview {
            draft: draft.id,
            revision: draft.revision,
            interactive: false,
            cache_slot: 0,
            cache: Default::default(),
            result: Ok(DraftPreview::Mesh(Some(Box::new(oxy_mesh::primitives::icosphere(1, 1.0))))),
        };
        draft.shapes[0].center = Vec3::X;
        draft.revision += 1;
        ed.sdf_draft = Some(draft);
        assert_eq!(finish(ed.active_doc_mut(), old), "SDF preview superseded");
        assert!(ed.sdf_draft.as_ref().unwrap().mesh.is_none());
        bake(&mut ed);
        assert!(!ed.history.can_undo());
    }
}
