//! Working on several pieces at once (#274): Merge down joins the active
//! piece with the one below it in the list, and the transform gizmo moves,
//! turns and scales a pick of pieces together.
//!
//! The pick is the active piece plus the pieces Ctrl/Cmd+clicked in the
//! Pieces list. With more than one, the gizmo sits at the middle of their
//! bounds and each drag transforms all of them about it, each through its
//! own mask (as the gizmo does for one piece), as one undo step.

use crate::editor::{Drag, Editor};
use crate::pose::{self, GizmoMode, Handle};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_history::Step;
use oxy_mesh::{Aabb, Mesh};

// Shared update guard for generated SDF and GNM pieces. Prefer a new
// piece if regenerating the surface could invalidate dependent edits.
pub(crate) fn has_no_dependent_edits(ed: &Editor, piece: &Piece) -> bool {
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
}

/// One piece (and its living strokes) copied onto the cross-tab clipboard.
#[derive(Clone)]
pub struct CopiedPiece {
    pub name: String,
    pub visible: bool,
    pub mesh: Mesh,
    pub multires: Option<oxy_mesh::multires::Multires>,
    pub gnm_origin: Option<oxy_doc::VertexOrigin>,
    pub gnm_recipe: Option<Box<oxy_doc::gnm::GnmRecipe>>,
    pub sdf_model: Option<Box<oxy_doc::sdf::SdfModel>>,
    pub symmetry_center: Option<Vec3>,
    pub symmetry: Option<oxy_sculpt::Symmetry>,
    pub material: Option<String>,
    pub matcap_color: Option<oxy_doc::viewport::MatcapColor>,
    pub render_material: oxy_mesh::render_material::RenderMaterial,
    pub render_textures: oxy_mesh::render_material::RenderTextures,
    pub rig: Option<oxy_mesh::rig::Rig>,
    pub follows_parent_pose: bool,
    pub parent_joint: Option<u32>,
    /// Index in the same clipboard batch when its parent was copied alongside it.
    pub parent_in_batch: Option<usize>,
    pub strokes: Vec<crate::living::LivingStroke>,
    pub groups: Vec<crate::living::StrokeGroup>,
}

/// One piece in a multi-piece gizmo drag: how it was when the drag began.
struct Part {
    id: u64,
    before: Mesh,
    weights: Vec<f32>,
    chunk_aabbs: Vec<Aabb>,
    affected: Vec<u32>,
    soft: bool,
}

/// A transform gizmo drag over several pieces.
pub struct MultiGizmoDrag {
    mode: GizmoMode,
    handle: Handle,
    start: Vec2,
    pub(crate) pivot: Vec3,
    axis_dirs: [Vec3; 3],
    length: f32,
    screen_axis: Option<Vec2>,
    screen_plane: Option<(Vec2, Vec2)>,
    world_per_px: f32,
    parts: Vec<Part>,
    pub(crate) current: pose::Transform,
}

impl Editor {
    /// The pieces the gizmo works on, by index: the active piece first,
    /// then the visible pieces picked with Ctrl/Cmd+click. One piece is the
    /// ordinary gizmo; more is a multi-piece transform.
    pub fn gizmo_pieces(&self) -> Vec<usize> {
        if self.scene.pieces.is_empty() {
            return Vec::new();
        }
        let active = self.scene.active_index();
        let mut out = vec![active];
        for &id in &self.piece_pick {
            if let Some(i) = self.scene.index_of(id)
                && i != active
                && self.scene.pieces[i].visible
                && !out.contains(&i)
            {
                out.push(i);
            }
        }
        let mut descendants = Vec::new();
        for &i in &out {
            let id = self.scene.pieces[i].id;
            for desc_id in self.scene.descendants_of(id) {
                if let Some(desc_idx) = self.scene.index_of(desc_id)
                    && self.scene.pieces[desc_idx].visible
                    && !out.contains(&desc_idx)
                    && !descendants.contains(&desc_idx)
                {
                    descendants.push(desc_idx);
                }
            }
        }
        out.extend(descendants);
        out
    }

    /// Ctrl/Cmd+click on piece `i` in the list: add it to the pick, or take
    /// it out.
    pub fn toggle_piece_pick(&mut self, i: usize) {
        let Some(id) = self.scene.pieces.get(i).map(|p| p.id) else { return };
        if i == self.scene.active_index() {
            return;
        }
        match self.piece_pick.iter().position(|&p| p == id) {
            Some(k) => {
                self.piece_pick.remove(k);
            }
            None => self.piece_pick.push(id),
        }
        let n = self.gizmo_pieces().len();
        self.status = if n > 1 {
            format!("{n} pieces picked: the transform gizmo (T) moves them together")
        } else {
            "One piece".into()
        };
    }

    /// Whether piece `i` is in the pick (besides being active).
    pub fn piece_picked(&self, i: usize) -> bool {
        self.scene.pieces.get(i).is_some_and(|p| self.piece_pick.contains(&p.id))
    }

    /// Return the list of selected piece IDs: the active piece first, then any
    /// pieces picked with Ctrl/Cmd+click or Shift-click.
    pub fn selected_piece_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        if let Some(p) = self.scene.try_active() {
            out.push(p.id);
        }
        for &id in &self.piece_pick {
            if self.scene.index_of(id).is_some() && !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    /// Whether piece `id` is currently selected (active or picked).
    #[allow(dead_code)]
    pub fn is_piece_selected(&self, id: u64) -> bool {
        self.scene.try_active().is_some_and(|p| p.id == id) || self.piece_pick.contains(&id)
    }

    /// Shift-click range selection in the Pieces outliner: selects all pieces
    /// between the anchor piece and piece `target_idx` according to the visible rows.
    pub fn select_piece_range(&mut self, target_idx: usize, visible_order: &[usize], extend: bool) {
        if self.scene.pieces.is_empty() || visible_order.is_empty() {
            return;
        }
        let active_idx = self.scene.active_index();
        let anchor_id = self.piece_select_anchor.unwrap_or_else(|| self.scene.pieces[active_idx].id);
        let anchor_idx = self.scene.index_of(anchor_id).unwrap_or(active_idx);
        self.piece_select_anchor = Some(self.scene.pieces[anchor_idx].id);

        let anchor_pos = visible_order.iter().position(|&idx| idx == anchor_idx).unwrap_or(0);
        let target_pos = visible_order.iter().position(|&idx| idx == target_idx).unwrap_or(anchor_pos);

        let start = anchor_pos.min(target_pos);
        let end = anchor_pos.max(target_pos);

        self.scene.set_active(anchor_idx);

        if !extend {
            self.piece_pick.clear();
        }

        for &idx in &visible_order[start..=end] {
            if idx < self.scene.pieces.len() && idx != anchor_idx {
                let id = self.scene.pieces[idx].id;
                if !self.piece_pick.contains(&id) {
                    self.piece_pick.push(id);
                }
            }
        }

        let n = 1 + self.piece_pick.len();
        self.status = if n > 1 {
            format!("{n} pieces picked: the transform gizmo (T) moves them together")
        } else {
            "One piece".into()
        };
    }

    /// Where the gizmo sits for several pieces: the middle of their bounds.
    pub(crate) fn multi_gizmo_pivot(&self) -> Option<Vec3> {
        let pieces = self.gizmo_pieces();
        let b = pieces.iter().map(|&i| self.scene.pieces[i].mesh.bounds()).reduce(|a, b| a.union(&b))?;
        Some(b.center())
    }

    /// A press on the gizmo with several pieces picked. True if it took it.
    pub(crate) fn multi_gizmo_down(&mut self, p: Vec2) -> bool {
        let Some(layout) = self.gizmo_layout() else { return false };
        let local = self.canvas_local(p);
        let Some(handle) = layout.pick(local, pose::PICK_PT * self.pixels_per_point) else { return false };
        if self.job.is_some() {
            self.status = "Wait for the background job to finish first".into();
            return true;
        }
        let (mode, handle) = pose::operation(self.gizmo.unwrap_or(GizmoMode::Move), handle);
        let screen_axis = match (mode, handle) {
            (GizmoMode::Rotate, Handle::Axis(a)) => layout.rings.as_ref().and_then(|r| r.tangent_at(a, local)),
            (GizmoMode::Rotate, Handle::Center) => Some(local - layout.center),
            (_, Handle::Axis(a)) => layout.axes[a].map(|e| e - layout.center),
            _ => None,
        };
        let size = self.canvas_size();
        let screen_plane = match handle {
            Handle::Plane(a) => {
                let (b, c) = pose::plane_axes(a);
                let end = |i: usize| self.camera.project(layout.pivot + layout.axis_dirs[i] * layout.length, size);
                end(b).zip(end(c)).map(|(u, v)| (u - layout.center, v - layout.center))
            }
            _ => None,
        };
        let indices = self.gizmo_pieces();
        for &index in &indices {
            self.remember_remesh_extent(index);
        }
        let parts = indices
            .into_iter()
            .map(|i| {
                let piece = &self.scene.pieces[i];
                let mesh = &piece.mesh;
                let weights = pose::weights(mesh);
                let mut flags = vec![false; mesh.chunks.len()];
                let mut soft = false;
                for (v, &w) in weights.iter().enumerate() {
                    if w > 0.0 {
                        flags[mesh.vertex_chunk(v as u32) as usize] = true;
                        soft |= w < 1.0;
                    }
                }
                Part {
                    id: piece.id,
                    before: mesh.clone(),
                    weights,
                    chunk_aabbs: mesh.chunks.iter().map(|c| c.aabb).collect(),
                    affected: flags.iter().enumerate().filter_map(|(c, &f)| f.then_some(c as u32)).collect(),
                    soft,
                }
            })
            .collect();
        let moved: Vec<u64> = self.gizmo_pieces().iter().map(|&i| self.scene.pieces[i].id).collect();
        self.restore_light_pieces(Some(&moved));
        self.drag = Drag::MultiGizmo(Box::new(MultiGizmoDrag {
            mode,
            handle,
            start: p,
            pivot: layout.pivot,
            axis_dirs: layout.axis_dirs,
            length: layout.length,
            screen_axis,
            screen_plane,
            world_per_px: self.camera.world_per_pixel(layout.pivot, size.y),
            parts,
            current: pose::Transform::IDENTITY,
        }));
        true
    }

    pub(crate) fn multi_gizmo_moved(&mut self, pos: Vec2) {
        let snap = (self.gizmo_snap || self.modifiers.shift).then_some(self.gizmo_snap_steps);
        let right = self.camera.forward().cross(self.camera.up()).normalize_or(Vec3::X);
        let (up, forward) = (self.camera.up(), self.camera.forward());
        let Drag::MultiGizmo(g) = &mut self.drag else { return };
        let t = pose::drag_transform(&pose::DragInput {
            mode: g.mode,
            handle: g.handle,
            delta: pos - g.start,
            screen_axis: g.screen_axis,
            screen_plane: g.screen_plane,
            axis_dirs: g.axis_dirs,
            length: g.length,
            right,
            up,
            forward,
            world_per_px: g.world_per_px,
            snap,
        });
        g.current = t;
        for part in &g.parts {
            let Some(i) = self.documents[self.active_document].scene.index_of(part.id) else { continue };
            let mesh = &mut self.documents[self.active_document].scene.pieces[i].mesh;
            let (pos0, nrm0) = (&part.before.positions, &part.before.normals);
            pose::apply_interactive(mesh, pos0, nrm0, &part.weights, g.pivot, &t, &pose::GizmoMirror::NONE);
            for &c in &part.affected {
                let orig = part.chunk_aabbs[c as usize];
                mesh.update_chunk_bounds(c, orig.union(&pose::transform_aabb(&orig, g.pivot, &t)));
                mesh.mark_dirty(c);
            }
        }
        let n = g.parts.len();
        self.status = format!("{} {n} pieces (Esc cancels)", g.mode.label());
    }

    /// Let go: one undo step for every piece that moved.
    pub(crate) fn multi_gizmo_up(&mut self) {
        let Drag::MultiGizmo(g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        if g.current == pose::Transform::IDENTITY {
            return;
        }
        let mut steps = Vec::new();
        for part in g.parts {
            let Some(i) = self.scene.index_of(part.id) else { continue };
            let piece = &mut self.scene.pieces[i];
            if part.soft {
                let moved: Vec<u32> =
                    part.weights.iter().enumerate().filter_map(|(v, &w)| (w > 0.0).then_some(v as u32)).collect();
                piece.mesh.update_after_move(&moved);
            } else {
                piece.mesh.mark_all_dirty();
            }
            piece.mesh.tighten_bounds();
            steps.push(Step::Topology {
                piece: part.id,
                previous: part.before,
                previous_multires: piece.multires.clone(),
            });
            if part.weights.iter().all(|&weight| weight == 1.0)
                && let Some(previous) = crate::rig_pose::move_rig(piece, g.pivot, &g.current)
            {
                steps.push(Step::Rig { piece: part.id, previous: Some(previous) });
            }
        }
        let n = steps.iter().filter(|step| matches!(step, Step::Topology { .. })).count();
        let layer_pieces: Vec<_> = if self.living.enabled {
            steps
                .iter()
                .filter_map(|step| match step {
                    Step::Topology { piece, .. } => Some(*piece),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        self.history.record_compound(format!("{} {n} pieces", g.mode.label()), steps);
        for piece in layer_pieces {
            self.living_record_transform(piece);
        }
        self.status = format!("{} {n} pieces (one undo step)", g.mode.label());
    }

    /// Escape during a multi-piece drag: put every piece back.
    pub(crate) fn multi_gizmo_cancel(&mut self) {
        let Drag::MultiGizmo(g) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        for part in g.parts {
            if let Some(i) = self.scene.index_of(part.id) {
                let mesh = &mut self.scene.pieces[i].mesh;
                *mesh = part.before;
                mesh.mark_all_dirty();
            }
        }
        self.status = "Transform cancelled".into();
    }

    /// Join the active piece with the one below it in the Pieces list, as
    /// they are (no remesh), as one undo step (#274).
    pub fn merge_down(&mut self) {
        self.restore_light_pieces(None);
        let active = self.scene.active_index();
        if active + 1 >= self.scene.pieces.len() {
            self.status = "Merge down: there's no piece below this one in the list".into();
            return;
        }
        let below = self.scene.pieces[active + 1].name.clone();
        self.join_pieces(vec![active, active + 1], "Merge down");
        if self.scene.pieces.len() > active && self.status.starts_with("Joined") {
            self.status = format!("Merged {below} into {}", self.scene.active().name);
        }
    }

    /// Move the piece at index `from` to index `to`, updating the active index
    /// and recording the move in undo history (#297).
    #[allow(dead_code)]
    pub fn reorder_piece(&mut self, from: usize, to: usize) {
        if from >= self.scene.pieces.len() || to >= self.scene.pieces.len() || from == to {
            return;
        }
        let active_id = self.scene.try_active().map(|p| p.id);
        let name = self.scene.pieces[from].name.clone();
        let piece = self.scene.pieces.remove(from);
        self.scene.pieces.insert(to, piece);
        if let Some(i) = active_id.and_then(|id| self.scene.index_of(id)) {
            self.scene.set_active(i);
        }
        self.history.record_compound(format!("Reorder {name}"), vec![Step::Reordered { from, to }]);
        self.status = format!("Moved {name} in the Pieces list");
    }

    /// Join the picked pieces (the active piece plus pieces picked with
    /// Ctrl/Cmd+click) into one piece as they are (no booleans or remesh),
    /// as one undo step (#297, #284).
    pub fn join_picked(&mut self) {
        if self.job.is_some() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        let pieces = self.gizmo_pieces();
        if pieces.len() < 2 {
            self.status =
                "Join picked needs the active piece plus at least one picked piece (Cmd+click to pick)".into();
            return;
        }
        self.join_pieces(pieces, "Join picked");
        self.piece_pick.clear();
    }

    /// Make piece `idx` active and pick everything under it in the
    /// hierarchy (#414), so the gizmo, Join picked and Merge picked work on
    /// the whole branch.
    pub fn select_hierarchy(&mut self, idx: usize) {
        let Some(id) = self.scene.pieces.get(idx).map(|p| p.id) else { return };
        self.scene.set_active(idx);
        let below = self.scene.descendants_of(id);
        let n = below.len() + 1;
        self.piece_pick = below;
        self.status = format!("Selected {n} pieces: {} and everything under it", self.scene.pieces[idx].name);
    }

    /// Join piece `idx` and everything under it into one piece, as they are.
    pub fn join_hierarchy(&mut self, idx: usize) {
        self.select_hierarchy(idx);
        self.join_picked();
    }

    /// Fuse piece `idx` and everything under it into one closed surface
    /// (voxel remesh).
    pub fn merge_hierarchy(&mut self, idx: usize) {
        self.select_hierarchy(idx);
        self.merge_picked();
    }

    /// Fuse the active piece and the picked pieces into one closed surface
    /// (voxel remesh), like Merge + remesh for just these.
    pub fn merge_picked(&mut self) {
        if self.job.is_some() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        let ids = self.selected_piece_ids();
        if ids.len() < 2 {
            self.status =
                "Merge picked needs the active piece plus at least one picked piece (Cmd+click to pick)".into();
            return;
        }
        self.merge_pieces(&ids);
        self.piece_pick.clear();
    }

    /// Show only piece `idx`; if only piece `idx` is already visible, show all pieces (#297).
    pub fn isolate_piece(&mut self, idx: usize) {
        if idx >= self.scene.pieces.len() {
            return;
        }
        self.scene.end_solo();
        let solo = self.scene.pieces.iter().enumerate().all(|(i, p)| p.visible == (i == idx));
        for (i, p) in self.scene.pieces.iter_mut().enumerate() {
            p.visible = solo || i == idx;
        }
        let name = &self.scene.pieces[idx].name;
        self.status = if solo {
            "Showing all pieces".into()
        } else {
            format!("Isolated {name} (Alt-click eye icon again to show all)")
        };
    }

    /// Set piece `child_id`'s parent to `parent_id` (or None to unparent),
    /// recording an undo step. Returns false if rejected (e.g. cycle).
    #[allow(dead_code)]
    pub fn set_piece_parent(&mut self, child_id: u64, parent_id: Option<u64>) -> bool {
        let Some(p) = self.scene.get(child_id) else { return false };
        if p.parent == parent_id {
            return false;
        }
        if let Some(target) = parent_id
            && !self.scene.can_parent(child_id, target)
        {
            return false;
        }
        let previous = Step::parent(p);
        let child_name = p.name.clone();
        let target_name = parent_id.and_then(|id| self.scene.get(id)).map(|p| p.name.clone());
        self.scene.set_parent(child_id, parent_id);
        self.history.record_compound(
            match &target_name {
                Some(name) => format!("Parent {child_name} to {name}"),
                None => format!("Unparent {child_name}"),
            },
            vec![previous],
        );
        self.status = match &target_name {
            Some(name) => format!("Parented {child_name} under {name}"),
            None => format!("Unparented {child_name}"),
        };
        true
    }

    /// Unparent multiple pieces, recording a single compound undo step.
    pub fn unparent_pieces(&mut self, piece_ids: &[u64]) {
        let mut steps = Vec::new();
        let mut count = 0;
        let mut first_name = String::new();
        for &id in piece_ids {
            let Some(p) = self.scene.get(id) else { continue };
            if p.parent.is_some() {
                if first_name.is_empty() {
                    first_name = p.name.clone();
                }
                steps.push(Step::parent(p));
                self.scene.set_parent(id, None);
                count += 1;
            }
        }
        if !steps.is_empty() {
            let label = if count == 1 { format!("Unparent {first_name}") } else { format!("Unparent {count} pieces") };
            self.history.record_compound(label, steps);
            self.status =
                if count == 1 { format!("Unparented {first_name}") } else { format!("Unparented {count} pieces") };
        }
    }

    /// Detach the active (or selected) piece(s) from their parent piece, so they no longer move with it.
    pub fn unparent_active(&mut self) {
        let selected = self.selected_piece_ids();
        let parented: Vec<u64> = selected.into_iter().filter(|&id| self.scene.parent_of(id).is_some()).collect();
        if parented.is_empty() {
            self.status = "Active piece has no parent".into();
        } else {
            self.unparent_pieces(&parented);
        }
    }

    /// Reorder piece `piece_id` relative to `target_id` and update its parent to `new_parent`.
    pub fn place_piece_relative(&mut self, piece_id: u64, new_parent: Option<u64>, target_id: u64, is_after: bool) {
        if piece_id == target_id {
            return;
        }
        let Some(p) = self.scene.get(piece_id) else { return };
        let prev_parent = p.parent;
        let previous = Step::parent(p);
        let child_name = p.name.clone();

        // Check parenting validity if changing parent
        if prev_parent != new_parent
            && let Some(target) = new_parent
            && !self.scene.can_parent(piece_id, target)
        {
            return;
        }

        let Some(from_idx) = self.scene.index_of(piece_id) else { return };
        let Some(target_idx) = self.scene.index_of(target_id) else { return };

        let dest_idx = if is_after {
            let descendants = self.scene.descendants_of(target_id);
            let last_sub_idx = self
                .scene
                .pieces
                .iter()
                .enumerate()
                .filter(|(idx, p)| *idx != from_idx && (p.id == target_id || descendants.contains(&p.id)))
                .map(|(idx, _)| idx)
                .max()
                .unwrap_or(target_idx);
            last_sub_idx + 1
        } else {
            target_idx
        };

        let insert_idx = if from_idx < dest_idx { dest_idx.saturating_sub(1) } else { dest_idx };
        let insert_idx = insert_idx.min(self.scene.pieces.len().saturating_sub(1));

        let mut steps = Vec::new();

        if prev_parent != new_parent {
            self.scene.set_parent(piece_id, new_parent);
            if let Some(pid) = new_parent {
                self.folded_pieces.remove(&pid);
            }
            steps.push(previous);
        }

        if from_idx != insert_idx {
            let active_id = self.scene.try_active().map(|p| p.id);
            let piece = self.scene.pieces.remove(from_idx);
            self.scene.pieces.insert(insert_idx, piece);
            if let Some(i) = active_id.and_then(|id| self.scene.index_of(id)) {
                self.scene.set_active(i);
            }
            steps.push(Step::Reordered { from: from_idx, to: insert_idx });
        }

        if !steps.is_empty() {
            let label = if prev_parent != new_parent {
                if new_parent.is_none() { format!("Unparent {child_name}") } else { format!("Move {child_name}") }
            } else {
                format!("Reorder {child_name}")
            };
            self.history.record_compound(label, steps);
            self.status = format!("Moved {child_name}");
        }
    }

    /// Parent multiple pieces `child_ids` to `parent_id`, placing them in order after
    /// `parent_id` and its existing children. Records a single compound undo step.
    pub fn place_pieces_as_children(&mut self, child_ids: &[u64], parent_id: u64) {
        if self.scene.index_of(parent_id).is_none() {
            return;
        }
        let target_name = self.scene.get(parent_id).map(|p| p.name.clone()).unwrap_or_default();
        let valid_ids: Vec<u64> = child_ids
            .iter()
            .copied()
            .filter(|&cid| cid != parent_id && self.scene.get(cid).is_some() && self.scene.can_parent(cid, parent_id))
            .collect();
        if valid_ids.is_empty() {
            return;
        }

        let mut steps = Vec::new();

        // 1. Update parent relationships
        for &cid in &valid_ids {
            let Some(p) = self.scene.get(cid) else { continue };
            let prev_parent = p.parent;
            if prev_parent != Some(parent_id) {
                steps.push(Step::parent(p));
                self.scene.set_parent(cid, Some(parent_id));
            }
        }
        self.folded_pieces.remove(&parent_id);

        // 2. Reorder pieces: move each child sequentially to after the parent and its existing descendants
        for &cid in &valid_ids {
            let Some(from_idx) = self.scene.index_of(cid) else { continue };
            let descendants = self.scene.descendants_of(parent_id);
            let last_sub_idx = self
                .scene
                .pieces
                .iter()
                .enumerate()
                .filter(|(idx, p)| *idx != from_idx && (p.id == parent_id || descendants.contains(&p.id)))
                .map(|(idx, _)| idx)
                .max()
                .unwrap_or_else(|| self.scene.index_of(parent_id).unwrap_or(0));

            let dest_idx = last_sub_idx + 1;
            let insert_idx = if from_idx < dest_idx { dest_idx.saturating_sub(1) } else { dest_idx };
            let insert_idx = insert_idx.min(self.scene.pieces.len().saturating_sub(1));

            if from_idx != insert_idx {
                let active_id = self.scene.try_active().map(|p| p.id);
                let piece = self.scene.pieces.remove(from_idx);
                self.scene.pieces.insert(insert_idx, piece);
                if let Some(i) = active_id.and_then(|id| self.scene.index_of(id)) {
                    self.scene.set_active(i);
                }
                steps.push(Step::Reordered { from: from_idx, to: insert_idx });
            }
        }

        if !steps.is_empty() {
            let label = if valid_ids.len() == 1 {
                let child_name = self.scene.get(valid_ids[0]).map(|p| p.name.clone()).unwrap_or_default();
                format!("Parent {child_name} under {target_name}")
            } else {
                format!("Parent {} pieces under {target_name}", valid_ids.len())
            };
            self.history.record_compound(label, steps);
            self.status = if valid_ids.len() == 1 {
                let child_name = self.scene.get(valid_ids[0]).map(|p| p.name.clone()).unwrap_or_default();
                format!("Parented {child_name} under {target_name}")
            } else {
                format!("Parented {} pieces under {target_name}", valid_ids.len())
            };
        }
    }

    /// Parent piece `child_id` to `parent_id`, placing it after `parent_id` and its children.
    #[allow(dead_code)]
    pub fn place_piece_as_child(&mut self, child_id: u64, parent_id: u64) {
        self.place_pieces_as_children(&[child_id], parent_id);
    }

    /// Copy the active piece (plus any pieces picked with Ctrl/Cmd+click or
    /// Shift-click) to the app clipboard without modifying undo history.
    pub fn copy_pieces(&mut self) -> usize {
        self.restore_light_pieces(None);
        if self.scene.pieces.is_empty() {
            self.status = "Nothing to copy".into();
            return 0;
        }
        let picked = self.selected_piece_ids();
        let indices: Vec<usize> =
            self.scene.pieces.iter().enumerate().filter(|(_, p)| picked.contains(&p.id)).map(|(i, _)| i).collect();
        let ids: Vec<u64> = indices.iter().map(|&i| self.scene.pieces[i].id).collect();
        let batch: Vec<CopiedPiece> = indices
            .iter()
            .map(|&i| {
                let piece = &self.scene.pieces[i];
                let parent_in_batch = piece.parent.and_then(|pid| ids.iter().position(|&id| id == pid));
                let (strokes, groups) = self.living.copy_for_piece(piece);
                CopiedPiece {
                    name: piece.name.clone(),
                    visible: piece.visible,
                    mesh: piece.mesh.clone(),
                    multires: piece.multires.clone(),
                    gnm_origin: piece.gnm_recipe.as_ref().and(piece.origin.as_ref()).cloned(),
                    gnm_recipe: piece.gnm_recipe.clone(),
                    sdf_model: piece.sdf_model.clone(),
                    symmetry_center: piece.symmetry_center,
                    symmetry: piece.symmetry,
                    material: piece.material.clone(),
                    matcap_color: piece.matcap_color,
                    render_material: piece.render_material,
                    render_textures: piece.render_textures.clone(),
                    rig: piece.rig.as_ref().filter(|rig| rig.fits(&piece.mesh)).cloned(),
                    follows_parent_pose: piece.follows_parent_pose,
                    parent_joint: piece.parent_joint,
                    parent_in_batch,
                    strokes,
                    groups,
                }
            })
            .collect();
        let count = batch.len();
        let msg = if count == 1 {
            format!("Copied {} (Ctrl+V or Paste piece to paste)", batch[0].name)
        } else {
            format!("Copied {count} pieces (Ctrl+V or Paste piece to paste)")
        };
        self.piece_clipboard = batch;
        self.status = msg;
        count
    }

    /// Paste pieces from the app clipboard into the active tab as one undo
    /// step, carrying living strokes along unless the stroke budget is full.
    pub fn paste_pieces(&mut self) -> usize {
        if self.piece_clipboard.is_empty() {
            self.status = "Nothing to paste".into();
            return 0;
        }
        self.pointer_up();
        let batch = self.piece_clipboard.clone();
        let count = batch.len();
        let mut new_ids = Vec::with_capacity(count);
        let mut steps = Vec::with_capacity(count);
        let base_idx = self.scene.pieces.len();
        let mut first_name = String::new();
        for (k, item) in batch.iter().enumerate() {
            let name = self.scene.unique_name(&item.name);
            if k == 0 {
                first_name.clone_from(&name);
            }
            let mesh = item.mesh.clone();
            let multires = item.multires.clone().map(|mut mr| {
                mr.bind(&mesh);
                mr
            });
            let piece = Piece {
                visible: item.visible,
                multires,
                origin: item.gnm_origin.clone(),
                gnm_recipe: item.gnm_recipe.clone(),
                sdf_model: item.sdf_model.clone(),
                symmetry_center: item.symmetry_center,
                symmetry: item.symmetry,
                material: item.material.clone(),
                matcap_color: item.matcap_color,
                render_material: item.render_material,
                render_textures: item.render_textures.clone(),
                rig: item.rig.clone(),
                follows_parent_pose: item.follows_parent_pose,
                ..Piece::new(name, mesh)
            };
            new_ids.push(piece.id);
            steps.push(Step::Inserted { index: base_idx + k });
            self.scene.pieces.push(piece);
        }
        for (k, item) in batch.iter().enumerate() {
            if let Some(p_idx) = item.parent_in_batch {
                self.scene.pieces[base_idx + k].parent = Some(new_ids[p_idx]);
                self.scene.pieces[base_idx + k].parent_joint = item.parent_joint;
            }
        }
        let doc_idx = self.active_document;
        self.documents[doc_idx].scene.set_active(base_idx);
        self.documents[doc_idx].piece_select_anchor = Some(new_ids[0]);
        self.documents[doc_idx].piece_pick = new_ids[1..].to_vec();
        let label = if count == 1 { format!("Paste {first_name}") } else { format!("Paste {count} pieces") };
        if count == 1 {
            self.documents[doc_idx].history.record(label, steps.into_iter().next().expect("one step"));
        } else {
            self.documents[doc_idx].history.record_compound(label, steps);
        }
        let entry_id = self.documents[doc_idx].history.newest_id().unwrap_or(0);
        let paste_res = {
            let doc = &mut self.documents[doc_idx];
            let items: Vec<(u64, &Mesh, &[crate::living::LivingStroke], &[crate::living::StrokeGroup])> = batch
                .iter()
                .enumerate()
                .map(|(k, item)| {
                    (new_ids[k], &doc.scene.pieces[base_idx + k].mesh, item.strokes.as_slice(), item.groups.as_slice())
                })
                .collect();
            doc.living.paste_for_pieces(&items, entry_id)
        };
        let mut status = if count == 1 { format!("Pasted {first_name}") } else { format!("Pasted {count} pieces") };
        if let Err(baked) = paste_res
            && baked > 0
        {
            status.push_str(" (living strokes baked: stroke budget full)");
        }
        self.status = status;
        count
    }
}
