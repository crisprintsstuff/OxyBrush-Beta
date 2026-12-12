//! Sculpt patches review checkpoint-relative strokes without touching the document.
use super::*;
use crate::editor::{Drag, Editor};
use crate::oxymorph::ComparePane;
use crate::ui::UiAction;
use glam::Vec2;
use oxy_doc::format::encode_patch;
use oxy_doc::sculpt_patch::{
    Checkpoint, ConflictPoint, MAX_RECEIPTS, MAX_VERTICES, Patch, Receipt, Resolution, ReviewDraft, StrokePlacement,
    checkpoint_strokes, inverse, overlap_vertices, prefix_hash, scene_scale, topology, validate_displacements,
    verify_baseline,
};
use oxy_mesh::{Mesh, morph::surface_dab};
use oxy_sculpt::alpha::Alpha;
use oxy_sculpt::recipe::alpha_fingerprint;
use sha2::{Digest, Sha256};

mod replay;
mod versions;
pub(crate) use replay::ReplayResult;
pub(crate) use versions::{CheckpointCapture, CheckpointFork};

struct ReplayOffer {
    document: u64,
    piece: u64,
    revision: u64,
    id: [u8; 32],
    patch: Arc<Patch>,
    draft: Option<Arc<ReviewDraft>>,
}

#[derive(Default)]
pub(crate) struct PatchPanel {
    pub open: bool,
    pub review: Option<Review>,
    replay_offer: Option<ReplayOffer>,
    placing: Option<u32>,
    name: String,
    author: String,
    checkpoint_name: String,
}

pub(crate) struct Review {
    pub document: u64,
    pub piece: u64,
    revision: u64,
    topology: u64,
    edits: u64,
    faces: u64,
    id: [u8; 32],
    patch: Patch,
    selection: Option<StrokeSelection>,
    strength: f32,
    solo: bool,
    show_overlap: bool,
    by_vertex: Vec<u32>,
    live_to_stroke: Arc<[u32]>,
    overlap: Vec<u32>,
    local: SavedStrokes,
    replay: Option<Vec<replay::Skipped>>,
    placements: Vec<StrokePlacement>,
    conflicts: Vec<ConflictPoint>,
    conflict_by_live: Vec<usize>,
    editing: Option<u32>,
    mine: Option<Mesh>,
    pub comparison: Option<[Mesh; 2]>,
    brush: ConflictBrush,
    radius: f32,
    blend: f32,
    painting: Option<PaintStroke>,
    pub mesh: oxy_mesh::Mesh,
}

struct StrokeSelection {
    source: Arc<Patch>,
    /// Available strokes in the preview, in the same order as the preview patch.
    rows: Vec<(u32, bool)>,
    solo: Option<u32>,
    picking: bool,
    already_accepted: usize,
}

impl StrokeSelection {
    fn new(source: Arc<Patch>, indices: Vec<u32>, already_accepted: usize) -> Self {
        Self {
            source,
            rows: indices.into_iter().map(|i| (i, true)).collect(),
            solo: None,
            picking: false,
            already_accepted,
        }
    }

    fn selected(&self) -> Vec<u32> {
        self.rows.iter().filter_map(|&(i, included)| included.then_some(i)).collect()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ConflictBrush {
    #[default]
    Mine,
    Theirs,
    Blend,
    Erase,
}

impl ConflictBrush {
    fn mask(self, blend: f32) -> Vec2 {
        match self {
            Self::Mine => Vec2::Y,
            Self::Theirs => Vec2::X,
            Self::Blend => Vec2::new(blend, 1.0 - blend),
            Self::Erase => Vec2::ZERO,
        }
    }
}

struct PaintStroke {
    last: Option<Vec2>,
    sampled: HashMap<usize, (Vec2, f32)>,
}

fn contributions<'a>(strokes: impl IntoIterator<Item = &'a SavedStroke>, point_count: usize) -> Vec<Vec3> {
    let mut total = vec![Vec3::ZERO; point_count];
    for stroke in strokes {
        for (&v, &delta) in stroke.vertices.iter().zip(&stroke.deltas) {
            total[v as usize] += delta * stroke.strength;
        }
    }
    total
}

fn conflict_points<'a>(
    local: &[SavedStroke],
    incoming: impl Iterator<Item = &'a SavedStroke>,
    n: usize,
) -> Vec<ConflictPoint> {
    contributions(local, n)
        .into_iter()
        .zip(contributions(incoming, n))
        .enumerate()
        .filter(|(_, (local, incoming))| *local != Vec3::ZERO && *incoming != Vec3::ZERO)
        .map(|(vertex, (local, incoming))| ConflictPoint { vertex: vertex as u32, local, incoming, mask: Vec2::ZERO })
        .collect()
}

fn conflict_color(mask: Vec2) -> Vec3 {
    if mask == Vec2::ZERO {
        return Vec3::new(1.0, 0.26, 0.07);
    }
    Vec3::new(0.2, 0.49, 0.95) * mask.y
        + Vec3::new(0.36, 0.85, 0.39) * mask.x
        + Vec3::new(1.0, 0.26, 0.07) * (1.0 - mask.element_sum()).max(0.0)
}

fn patch_alphas(patch: &Patch) -> Vec<Arc<Alpha>> {
    patch
        .alphas
        .iter()
        .map(|alpha| {
            Arc::new(Alpha {
                name: alpha.name.clone(),
                size: alpha.size,
                data: alpha.data.iter().copied().map(|v| v as f32 / 65535.0).collect(),
            })
        })
        .collect()
}

fn validate_vdm_assets(patch: &Patch) -> Result<(), String> {
    // The file size alone does not bound the memory needed for compressed maps.
    const MAX_DECODED_VDM_BYTES: usize = 128 * 1024 * 1024;
    let bytes = patch
        .strokes
        .strokes
        .iter()
        .filter_map(|stroke| StrokeRecipe::encoded_vdm_map_bytes(&stroke.recipe))
        .fold(0usize, usize::saturating_add);
    if bytes > MAX_DECODED_VDM_BYTES {
        return Err(
            "A sculpt patch can hold up to 128 MiB of decoded VDM maps. Export fewer stamps or use smaller maps."
                .into(),
        );
    }
    Ok(())
}

fn canonical_strokes(living: &Living, piece: &Piece, order: &[u32]) -> SavedStrokes {
    let saved =
        living.saved(piece).unwrap_or_else(|| SavedStrokes { vertices: order.len() as u32, ..Default::default() });
    checkpoint_strokes(saved, order)
}

fn remaining_strokes(source: &Patch, accepted: &[bool]) -> (Patch, Vec<u32>) {
    let mut patch = source.clone();
    let mut index = 0;
    let mut indices = Vec::new();
    patch.strokes.strokes.retain(|_| {
        let include = !accepted[index];
        if include {
            indices.push(index as u32);
        }
        index += 1;
        include
    });
    (patch, indices)
}

fn native_patch_stroke(
    level: Option<usize>,
    points: usize,
    vertices: &[u32],
    deltas: &[Vec3],
    colors: &[Vec3],
) -> Result<Option<NativeStroke>, String> {
    let Some(level) = level else { return Ok(None) };
    let record = |deltas: &[Vec3]| {
        LevelDisplacements::from_parts(level, points, vertices.iter().copied().zip(deltas.iter().copied()).collect())
            .ok_or("The patch does not fit this subdivision level")
    };
    let positions = record(deltas)?;
    let colors = (!colors.is_empty()).then(|| record(colors)).transpose()?;
    Ok(Some(NativeStroke { positions, colors }))
}

fn preview_mesh(source: &Mesh, c: &Checkpoint, review: &Review, solo: bool, map: bool) -> Mesh {
    let mut mesh = source.clone();
    let mut touched = BTreeSet::new();
    if solo {
        if review.replay.is_some() {
            // A rebuilt mesh has no exact vertex correspondence to the
            // checkpoint. Theirs omits editable strokes made on this mesh.
            for stroke in review.local.strokes.iter().rev() {
                add_change(&mut mesh, &stroke.vertices, &stroke.deltas, &stroke.colors, -stroke.strength);
                touched.extend(stroke.vertices.iter().copied());
            }
        } else {
            for (vertex, &id) in review.live_to_stroke.iter().enumerate() {
                if mesh.positions[vertex] != c.positions[id as usize] {
                    mesh.positions[vertex] = c.positions[id as usize];
                    touched.insert(vertex as u32);
                }
            }
            for stroke in review.local.strokes.iter().rev() {
                for (&id, &delta) in stroke.vertices.iter().zip(&stroke.colors) {
                    let v = review.by_vertex[id as usize] as usize;
                    mesh.color[v] = (mesh.color[v] - delta * stroke.strength).clamp(Vec3::ZERO, Vec3::ONE);
                }
            }
        }
    }
    for stroke in review.incoming(true) {
        let factor = stroke.strength * review.strength;
        for (i, (&v, &delta)) in stroke.vertices.iter().zip(&stroke.deltas).enumerate() {
            let v = review.by_vertex[v as usize];
            mesh.positions[v as usize] += delta * factor;
            if let Some(delta) = stroke.colors.get(i) {
                let color = &mut mesh.color[v as usize];
                *color = (*color + *delta * factor).clamp(Vec3::ZERO, Vec3::ONE);
            }
            touched.insert(v);
        }
    }
    if !solo && review.selection.as_ref().is_none_or(|s| s.solo.is_none()) {
        for &point in &review.conflicts {
            let v = review.by_vertex[point.vertex as usize];
            mesh.positions[v as usize] += point.correction() * review.strength;
            touched.insert(v);
        }
    }
    if map {
        mesh.color.fill(Vec3::splat(0.24));
        if review.replay.is_none() || review.comparison.is_none() {
            for &v in &review.overlap {
                mesh.color[review.by_vertex[v as usize] as usize] =
                    if review.replay.is_some() { Vec3::new(0.22, 0.68, 0.9) } else { conflict_color(Vec2::ZERO) };
            }
        }
        for point in &review.conflicts {
            mesh.color[review.by_vertex[point.vertex as usize] as usize] = conflict_color(point.mask);
        }
    }
    if !touched.is_empty() {
        mesh.update_after_move(&touched.into_iter().collect::<Vec<_>>());
        mesh.tighten_bounds();
    }
    mesh.mark_all_dirty();
    mesh
}

impl Editor {
    fn patch_piece(&self) -> Result<&Piece, String> {
        if !self.living.enabled || !self.living.save {
            return Err("Enable Living strokes and Save strokes with projects in Preferences".into());
        }
        if self.job.is_some()
            || !matches!(self.drag, Drag::None)
            || self.preview_in_place().is_some() && self.patches.review.is_none()
            || self.retopo.is_some()
            || self.poly_edit.is_some()
            || self.spheres.is_some()
            || self.tube.is_some()
        {
            return Err("Finish the active tool before working with sculpt patches".into());
        }
        let piece = self.scene.try_active().ok_or("Select a sculpt piece")?;
        if !piece.visible
            || piece.link.is_some()
            || piece.spheres.is_some()
            || piece.mesh.vertex_count() == 0
            || piece.mesh.vertex_count() > MAX_VERTICES
        {
            return Err("Use a visible, editable piece with up to 500,000 vertices at the active level".into());
        }
        Ok(piece)
    }

    /// Multiresolution patches use the subdivision stack's stable level indices.
    /// Standalone pieces keep the checkpoint's saved mesh correspondence.
    fn checkpoint_order(piece: &Piece, c: &Checkpoint) -> Result<Arc<[u32]>, String> {
        match (c.level, &piece.multires) {
            (None, None) => Ok(c.order.clone()),
            (Some(level), Some(stack)) if stack.active() == level as usize && stack.is_bound_to(&piece.mesh) => {
                Ok(stack.level_indices(&piece.mesh).into())
            }
            (Some(level), Some(stack)) if (level as usize) < stack.level_count() => {
                Err(format!("Switch to subdivision level {} to use this checkpoint", level + 1))
            }
            _ => Err("The piece’s subdivision stack changed. Use a copy with the shared checkpoint level.".into()),
        }
    }

    fn verify_piece_baseline(
        piece: &Piece,
        checkpoint: &Checkpoint,
        order: &[u32],
        strokes: &SavedStrokes,
    ) -> Result<(), String> {
        if checkpoint.level.is_none() {
            return verify_baseline(&piece.mesh.positions, checkpoint, strokes);
        }
        let mut positions = vec![Vec3::ZERO; order.len()];
        for (&index, &position) in order.iter().zip(&piece.mesh.positions) {
            positions[index as usize] = position;
        }
        verify_baseline(&positions, checkpoint, strokes)
    }

    fn capture_checkpoint(&self, piece: &Piece) -> Result<Checkpoint, String> {
        let piece_id = piece.id;
        let mesh = &piece.mesh;
        let level = piece.multires.as_ref().map(|stack| stack.active() as u32);
        let live_order: Arc<[u32]> = if let Some(stack) = &piece.multires {
            stack.level_indices(mesh).into()
        } else if let Some(c) = piece.sculpt_checkpoint.as_ref().filter(|c| {
            c.level.is_none()
                && c.order.len() == mesh.vertex_count()
                && topology(&mesh.triangles, &c.order) == c.topology
        }) {
            c.order.clone()
        } else {
            (0..mesh.vertex_count() as u32).collect()
        };
        let topology = topology(&mesh.triangles, &live_order);
        let mut positions = vec![Vec3::ZERO; live_order.len()];
        for (&index, &position) in live_order.iter().zip(&mesh.positions) {
            positions[index as usize] = position;
        }
        let order = if level.is_some() { (0..mesh.vertex_count() as u32).collect() } else { live_order };
        let strokes = canonical_strokes(&self.living, piece, &order);
        let prefix = prefix_hash(&strokes.strokes);
        let mut id = Sha256::new();
        id.update(topology);
        id.update(prefix);
        id.update(piece_id.to_le_bytes());
        id.update(
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos().to_le_bytes(),
        );
        for value in piece.mesh.positions.iter().flat_map(|p| p.to_array()) {
            id.update(value.to_le_bytes());
        }
        let checkpoint = Checkpoint {
            id: id.finalize().into(),
            topology,
            prefix,
            prefix_len: strokes.strokes.len() as u32,
            level,
            positions: positions.into(),
            order,
            receipts: Vec::new(),
            draft: None,
            versions: piece.sculpt_checkpoint.as_ref().map_or_else(Vec::new, |c| c.versions.clone()),
        };
        if !checkpoint.valid() {
            return Err("This piece has invalid checkpoint geometry".into());
        }
        Ok(checkpoint)
    }

    pub(crate) fn create_sculpt_checkpoint(&mut self) -> Result<(), String> {
        let checkpoint = self.capture_checkpoint(self.patch_piece()?)?;
        self.install_sculpt_checkpoint(checkpoint);
        self.status = "Sculpt checkpoint created. Save a project copy to share the starting point.".into();
        Ok(())
    }

    fn install_sculpt_checkpoint(&mut self, checkpoint: Checkpoint) {
        let piece = self.scene.active_mut();
        let previous = piece.sculpt_checkpoint.replace(Arc::new(checkpoint));
        let piece = piece.id;
        self.history.record("Create sculpt checkpoint", oxy_history::Step::SculptCheckpoint { piece, previous });
    }

    fn matching_checkpoint(&self) -> Result<(&Piece, &Checkpoint, SavedStrokes), String> {
        let piece = self.patch_piece()?;
        let c =
            piece.sculpt_checkpoint.as_deref().ok_or("Create a checkpoint or open the shared project copy first")?;
        let order = Self::checkpoint_order(piece, c)?;
        if c.order.len() != piece.mesh.vertex_count()
            || !c.valid()
            || topology(&piece.mesh.triangles, &order) != c.topology
        {
            return Err("The mesh topology no longer matches the sculpt checkpoint".into());
        }
        let local = canonical_strokes(&self.living, piece, &c.order);
        Self::verify_piece_baseline(piece, c, &order, &local)?;
        Ok((piece, c, local))
    }

    pub(crate) fn patch_proposal_snapshot(&self) -> Result<(Mesh, Arc<Checkpoint>), String> {
        let (piece, checkpoint, _) = self.matching_checkpoint()?;
        let mut snapshot = piece.sculpt_checkpoint.as_ref().unwrap().clone();
        if checkpoint.level.is_some() {
            Arc::make_mut(&mut snapshot).order = Self::checkpoint_order(piece, checkpoint)?;
        }
        Ok((piece.mesh.clone(), snapshot))
    }

    pub(crate) fn export_sculpt_patch(&self) -> Result<(Vec<u8>, usize, usize), String> {
        let (piece, c, local) = self.matching_checkpoint()?;
        self.encode_sculpt_patch(piece, c.id, c.prefix_len as usize, local)
    }

    pub(crate) fn export_sculpt_followup(&self, base: [u8; 32]) -> Result<(Vec<u8>, usize, usize), String> {
        let (piece, c, local) = self.matching_checkpoint()?;
        let base = versions::lineage(c, c.id)
            .into_iter()
            .find(|v| v.id == base && v.id != c.id)
            .ok_or("Choose an earlier shared checkpoint in this piece’s history")?;
        if base.topology != c.topology
            || base.prefix_len > c.prefix_len
            || prefix_hash(&local.strokes[..base.prefix_len as usize]) != base.prefix
        {
            return Err("The shared checkpoint’s topology or original strokes changed".into());
        }
        self.encode_sculpt_patch(piece, base.id, c.prefix_len as usize, local)
    }

    fn encode_sculpt_patch(
        &self,
        piece: &Piece,
        checkpoint: [u8; 32],
        start: usize,
        mut local: SavedStrokes,
    ) -> Result<(Vec<u8>, usize, usize), String> {
        local.strokes.drain(..start);
        let original = local.strokes.len();
        local.strokes.retain(|stroke| stroke.strength > 0.0 && !stroke.vertices.is_empty());
        for stroke in &mut local.strokes {
            stroke.native = None;
            stroke.native_color = None;
        }
        if local.strokes.is_empty() {
            return Err("Make an editable stroke after the checkpoint before exporting".into());
        }
        let mut alpha_ids = BTreeSet::new();
        let alphas = self
            .living
            .strokes
            .iter()
            .filter(|s| {
                s.piece == piece.id
                    && s.listed()
                    && s.topology == piece.mesh.topology_version()
                    && s.points == piece.mesh.vertex_count()
            })
            .skip(start)
            .filter(|s| self.living.effective(s) > 0.0 && !s.vertices.is_empty())
            .filter_map(|s| s.recipe.as_ref()?.alpha.as_ref())
            .filter(|stamp| alpha_ids.insert(alpha_fingerprint(&stamp.alpha)))
            .map(|stamp| {
                let alpha = &stamp.alpha;
                oxy_doc::AlphaData {
                    name: alpha.name.rsplit(['/', '\\']).next().unwrap_or("Brush alpha").chars().take(60).collect(),
                    size: alpha.size,
                    data: alpha.data.iter().copied().map(Alpha::quantize_u16).collect(),
                }
            })
            .collect();
        let count = local.strokes.len();
        let name = self.patches.name.trim();
        let patch = Patch {
            checkpoint,
            name: if name.is_empty() { "Sculpt patch".into() } else { name.into() },
            author: self.patches.author.trim().into(),
            strokes: local,
            alphas,
        };
        validate_vdm_assets(&patch)?;
        let bytes = encode_patch(&patch).map_err(|err| err.to_string())?;
        Ok((bytes, count, original - count))
    }

    fn verify_patch_source(&self, checkpoint: &Checkpoint, id: [u8; 32], patch: &Patch) -> Result<Vec<bool>, String> {
        if patch.checkpoint != checkpoint.id || patch.strokes.vertices as usize != checkpoint.positions.len() {
            return Err("This patch belongs to a different sculpt checkpoint".into());
        }
        let accepted =
            checkpoint.accepted_strokes(id, patch.strokes.strokes.len(), |group| self.living.group(group).is_some());
        if accepted.iter().all(|&selected| selected) {
            return Err("This sculpt patch is already applied".into());
        }
        Ok(accepted)
    }

    pub(crate) fn start_patch_replay(&mut self) -> Result<(), String> {
        if self.documents.iter().any(|doc| doc.job.is_some()) {
            return Err("Another operation is still running".into());
        }
        let piece = self.patch_piece()?;
        let offer = self.patches.replay_offer.as_ref().ok_or("Open a patch to replay")?;
        if offer.document != self.id || offer.piece != piece.id {
            return Err("Return to the piece you selected to review the patch".into());
        }
        if offer.revision != self.history.revision() {
            self.patches.replay_offer = None;
            return Err("The project changed. Open the patch again to replay it.".into());
        }
        let checkpoint = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        let accepted = self.verify_patch_source(checkpoint, offer.id, &offer.patch)?;
        let scale = scene_scale(checkpoint);
        let mesh = piece.mesh.clone();
        let alphas = self.alphas.clone();
        let offer = self.patches.replay_offer.take().unwrap();
        let (patch, indices) = remaining_strokes(&offer.patch, &accepted);
        let replay = ReplayResult {
            document: offer.document,
            piece: offer.piece,
            revision: offer.revision,
            versions: [mesh.topology_version(), mesh.edit_version(), mesh.face_version()],
            id: offer.id,
            patch,
            source: offer.patch,
            draft: offer.draft,
            indices,
            already_accepted: accepted.iter().filter(|&&taken| taken).count(),
            skipped: Vec::new(),
        };
        self.start_job("Project sculpt patch".into(), Vec::new(), move || {
            if !scale.is_finite() {
                return Err("The sculpt checkpoint has invalid dimensions".into());
            }
            replay::project(replay, mesh, scale, alphas)
                .map(|result| crate::editor::JobResult::PatchReplay(Box::new(result)))
        });
        Ok(())
    }

    pub(crate) fn finish_patch_replay(&mut self, result: ReplayResult) -> Result<(), String> {
        let piece = self.patch_piece()?;
        let mesh = &piece.mesh;
        if result.document != self.id
            || result.piece != piece.id
            || result.revision != self.history.revision()
            || result.versions != [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
        {
            return Err("Sculpt patch replay expired because the project changed".into());
        }
        let checkpoint = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        let order: Arc<[u32]> = (0..mesh.vertex_count() as u32).collect();
        let mut local = canonical_strokes(&self.living, piece, &order);
        local.strokes.iter_mut().for_each(|stroke| stroke.recipe.clear());
        let mut review = Review {
            document: self.id,
            piece: piece.id,
            revision: result.revision,
            topology: result.versions[0],
            edits: result.versions[1],
            faces: result.versions[2],
            id: result.id,
            patch: result.patch,
            selection: Some(StrokeSelection::new(result.source, result.indices, result.already_accepted)),
            strength: 1.0,
            solo: false,
            show_overlap: false,
            by_vertex: (0..mesh.vertex_count() as u32).collect(),
            live_to_stroke: order,
            overlap: Vec::new(),
            local,
            replay: Some(result.skipped),
            placements: result.draft.as_ref().map_or_else(Vec::new, |draft| draft.placements.clone()),
            conflicts: Vec::new(),
            conflict_by_live: Vec::new(),
            editing: None,
            mine: None,
            comparison: None,
            brush: ConflictBrush::default(),
            radius: 45.0,
            blend: 0.5,
            painting: None,
            mesh: mesh.clone(),
        };
        review.refresh_overlap();
        review.mesh = preview_mesh(mesh, checkpoint, &review, false, false);
        self.patches.review = Some(review);
        self.patches.open = true;
        if let Some(draft) = result.draft {
            self.restore_patch_draft(&draft)?;
        }
        Ok(())
    }

    pub(crate) fn review_sculpt_patch(&mut self, id: [u8; 32], patch: Patch) -> Result<(), String> {
        self.begin_patch_review(id, Arc::new(patch), None)
    }

    fn begin_patch_review(
        &mut self,
        id: [u8; 32],
        source: Arc<Patch>,
        draft: Option<Arc<ReviewDraft>>,
    ) -> Result<(), String> {
        self.patches.replay_offer = None;
        let piece = self.patch_piece()?;
        let c = piece.sculpt_checkpoint.as_deref().ok_or("Open the shared checkpoint project first")?;
        if !c.valid() {
            return Err("This piece has invalid checkpoint geometry".into());
        }
        let accepted = self.verify_patch_source(c, id, &source)?;
        validate_vdm_assets(&source)?;
        let live_order = Self::checkpoint_order(piece, c)?;
        if c.order.len() != piece.mesh.vertex_count() || topology(&piece.mesh.triangles, &live_order) != c.topology {
            if c.level.is_some() {
                return Err("Use a matching subdivision level and topology for this Sculpt Patch".into());
            }
            self.patches.replay_offer = Some(ReplayOffer {
                document: self.id,
                piece: piece.id,
                revision: self.history.revision(),
                id,
                patch: source,
                draft,
            });
            self.patches.open = true;
            self.status = "Topology changed. Preview the patch’s brush recipes on the current surface.".into();
            return Ok(());
        }
        let mut local = canonical_strokes(&self.living, piece, &c.order);
        Self::verify_piece_baseline(piece, c, &live_order, &local)?;
        let (patch, indices) = remaining_strokes(&source, &accepted);
        for stroke in &patch.strokes.strokes {
            if oxy_sculpt::preset::kind_from_key(&stroke.brush).is_none() {
                return Err(format!("This version does not recognize the {} brush in the patch", stroke.brush));
            }
        }
        validate_displacements(c, &patch)?;
        let overlap = overlap_vertices(&local.strokes[c.prefix_len as usize..], &patch.strokes.strokes);
        local.strokes.drain(..c.prefix_len as usize);
        local.strokes.iter_mut().for_each(|stroke| stroke.recipe.clear());
        let conflicts = conflict_points(&local.strokes, patch.strokes.strokes.iter(), c.order.len());
        let by_vertex = inverse(&live_order);
        let conflict_by_live = conflict_by_live(&conflicts, &by_vertex);
        let mut review = Review {
            document: self.id,
            piece: piece.id,
            revision: self.history.revision(),
            topology: piece.mesh.topology_version(),
            edits: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
            id,
            patch,
            selection: Some(StrokeSelection::new(source, indices, accepted.iter().filter(|&&taken| taken).count())),
            strength: 1.0,
            solo: false,
            show_overlap: false,
            by_vertex,
            live_to_stroke: live_order,
            overlap,
            local,
            replay: None,
            placements: Vec::new(),
            conflicts,
            conflict_by_live,
            editing: None,
            mine: None,
            comparison: None,
            brush: ConflictBrush::default(),
            radius: 45.0,
            blend: 0.5,
            painting: None,
            mesh: piece.mesh.clone(),
        };
        review.mesh = preview_mesh(&piece.mesh, c, &review, false, false);
        self.patches.review = Some(review);
        self.patches.open = true;
        if let Some(draft) = draft {
            self.restore_patch_draft(&draft)?;
        }
        Ok(())
    }

    pub(crate) fn current_patch_preview(&self) -> Option<&Review> {
        let review = self.patches.review.as_ref()?;
        let piece = self.scene.try_active()?;
        (review.document == self.id
            && review.piece == piece.id
            && review.revision == self.history.revision()
            && review.topology == piece.mesh.topology_version()
            && review.edits == piece.mesh.edit_version()
            && review.faces == piece.mesh.face_version()
            && piece.visible)
            .then_some(review)
    }

    pub(crate) fn patch_overlap_map(&self) -> bool {
        self.current_patch_preview().is_some_and(|r| r.show_overlap)
    }

    pub(crate) fn update_sculpt_preview(
        &mut self,
        strength: f32,
        solo: bool,
        show_overlap: bool,
    ) -> Result<(), String> {
        if self.current_patch_preview().is_none() {
            return Err("The patch preview expired after the project changed".into());
        }
        let mut review = self.patches.review.take().unwrap();
        let piece = self.scene.active();
        let c = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        review.strength = strength;
        review.solo = solo && review.replay.is_none();
        review.show_overlap = show_overlap;
        let source = review.mine.as_ref().unwrap_or(&piece.mesh);
        review.mesh = preview_mesh(source, c, &review, review.solo, show_overlap);
        if let Some([mine, _]) = review.comparison.take() {
            let theirs = preview_mesh(source, c, &review, true, false);
            review.comparison = Some([mine, theirs]);
        }
        self.patches.review = Some(review);
        Ok(())
    }

    pub(crate) fn select_patch_strokes(&mut self, selected: &[u32]) -> Result<(), String> {
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let (strength, solo, overlap) = (review.strength, review.solo, review.show_overlap);
        let review = self.patches.review.as_mut().unwrap();
        let selection = review.selection.as_mut().ok_or("This is a saved conflict resolution")?;
        for (index, included) in &mut selection.rows {
            *included = selected.binary_search(index).is_ok();
        }
        review.refresh_overlap();
        if review.conflicts.is_empty() && review.comparison.take().is_some() {
            self.apply_pane_canvas();
        }
        self.update_sculpt_preview(strength, solo, overlap)
    }

    fn solo_patch_stroke(&mut self, stroke: Option<u32>) -> Result<(), String> {
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let comparing = review.comparison.is_some();
        if comparing {
            self.set_patch_comparison(false)?;
        }
        let review = self.patches.review.as_mut().unwrap();
        let selection = review.selection.as_mut().ok_or("This is a saved conflict resolution")?;
        selection.solo = stroke;
        let (strength, solo, map) = (review.strength, review.solo, review.show_overlap);
        self.update_sculpt_preview(strength, solo, map)
    }

    pub(crate) fn save_patch_draft(&mut self) -> Result<(), String> {
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let selection = review.selection.as_ref().ok_or("Apply the conflict resolution to save its changes")?;
        if review.replay.is_some() && review.conflicts.iter().any(|point| point.mask != Vec2::ZERO) {
            return Err("Apply the painted resolution to keep it with the projected patch.".into());
        }
        if self
            .scene
            .active()
            .sculpt_checkpoint
            .as_ref()
            .and_then(|c| c.draft.as_ref())
            .is_some_and(|draft| draft.file != review.id)
        {
            return Err("This checkpoint already has a draft for another patch. Resume or discard it first.".into());
        }
        let draft = ReviewDraft {
            file: review.id,
            patch: encode_patch(&selection.source).map_err(|err| err.to_string())?.into(),
            selected: selection.selected(),
            strength: review.strength,
            local: prefix_hash(&review.local.strokes),
            masks: review.conflicts.iter().filter(|p| p.mask != Vec2::ZERO).map(|p| (p.vertex, p.mask)).collect(),
            placements: review.placements.clone(),
        };
        self.change_saved_patch_draft(Some(Arc::new(draft)), "Save sculpt patch draft")?;
        self.close_patch_review();
        self.status = "Patch draft saved in this project. Save the project to keep it after closing.".into();
        Ok(())
    }

    fn change_saved_patch_draft(&mut self, draft: Option<Arc<ReviewDraft>>, label: &str) -> Result<(), String> {
        let piece = self.scene.active_mut();
        let previous = piece.sculpt_checkpoint.clone();
        let checkpoint = piece.sculpt_checkpoint.as_mut().ok_or("The sculpt checkpoint was removed")?;
        Arc::make_mut(checkpoint).draft = draft;
        let piece = piece.id;
        self.history.record(label, oxy_history::Step::SculptCheckpoint { piece, previous });
        Ok(())
    }

    pub(crate) fn resume_patch_draft(&mut self) -> Result<(), String> {
        let piece = self.patch_piece()?;
        let draft = piece.sculpt_checkpoint.as_ref().and_then(|c| c.draft.clone()).ok_or("No saved patch draft")?;
        let patch = oxy_doc::format::decode_patch(&draft.patch).map_err(|err| err.to_string())?;
        if draft.selected.last().is_some_and(|&i| i as usize >= patch.strokes.strokes.len())
            || draft.placements.last().is_some_and(|p| p.stroke as usize >= patch.strokes.strokes.len())
        {
            return Err("The saved draft refers to a missing stroke".into());
        }
        self.begin_patch_review(draft.file, Arc::new(patch), Some(draft))
    }

    fn restore_patch_draft(&mut self, draft: &ReviewDraft) -> Result<(), String> {
        self.select_patch_strokes(&draft.selected)?;
        let review = self.patches.review.as_mut().unwrap();
        let matches = draft.local == prefix_hash(&review.local.strokes);
        if matches {
            for point in &mut review.conflicts {
                if let Ok(i) = draft.masks.binary_search_by_key(&point.vertex, |&(v, _)| v) {
                    point.mask = draft.masks[i].1;
                }
            }
        }
        let show_masks = matches && !draft.masks.is_empty() && !review.conflicts.is_empty();
        self.update_sculpt_preview(draft.strength, false, show_masks)?;
        if show_masks {
            self.set_patch_comparison(true)?;
        } else if !matches && !draft.masks.is_empty() {
            self.status = "The local strokes changed. Review the overlap and paint the resolution again.".into();
        }
        Ok(())
    }

    fn start_manual_patch_placement(&mut self, index: u32) -> Result<(), String> {
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let selection = review.selection.as_ref().ok_or("Open a patch to place it")?;
        if review.replay.is_none() || index as usize >= selection.source.strokes.strokes.len() {
            return Err("This stroke cannot be placed on the current surface".into());
        }
        if review.conflicts.iter().any(|point| point.mask != Vec2::ZERO) {
            return Err("Apply or erase the painted resolution before moving a stroke.".into());
        }
        if review.comparison.is_some() {
            self.set_patch_comparison(false)?;
        }
        self.patches.placing = Some(index);
        self.status = format!("Click the new starting point for stroke {}.", index + 1);
        Ok(())
    }

    pub(crate) fn cancel_manual_patch_placement(&mut self) -> bool {
        self.patches.placing.take().is_some()
    }

    pub(crate) fn place_patch_stroke(&mut self, at: Vec2) -> bool {
        let Some(index) = self.patches.placing else { return false };
        let [x, y, w, h] = self.canvas;
        let (eye, ray) = self.camera.ray(at - Vec2::new(x, y), Vec2::new(w, h));
        let Some(hit) = self.scene.active().mesh.raycast(eye, ray) else {
            self.status = "Click the rebuilt sculpt to place the stroke.".into();
            return true;
        };
        if let Err(err) = self.reproject_patch_stroke(index, hit.point, hit.normal) {
            self.status = err;
        }
        true
    }

    pub(crate) fn reproject_patch_stroke(&mut self, index: u32, position: Vec3, normal: Vec3) -> Result<(), String> {
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let selection = review.selection.as_ref().ok_or("Open a patch to place it")?;
        if review.replay.is_none() || index as usize >= selection.source.strokes.strokes.len() {
            return Err("This stroke cannot be placed on the current surface".into());
        }
        let normal = normal.try_normalize().ok_or("The placement needs a surface normal")?;
        let mut placements = review.placements.clone();
        let placement = StrokePlacement { stroke: index, position, normal };
        match placements.binary_search_by_key(&index, |p| p.stroke) {
            Ok(i) => placements[i] = placement,
            Err(i) => placements.insert(i, placement),
        }
        let mut selected = selection.selected();
        if let Err(i) = selected.binary_search(&index) {
            selected.insert(i, index);
        }
        let draft = Arc::new(ReviewDraft {
            file: review.id,
            patch: encode_patch(&selection.source).map_err(|err| err.to_string())?.into(),
            selected,
            strength: review.strength,
            local: [0; 32],
            masks: Vec::new(),
            placements,
        });
        self.patches.replay_offer = Some(ReplayOffer {
            document: review.document,
            piece: review.piece,
            revision: review.revision,
            id: review.id,
            patch: selection.source.clone(),
            draft: Some(draft),
        });
        self.start_patch_replay()?;
        self.close_patch_review();
        Ok(())
    }

    pub(crate) fn pick_patch_stroke(&mut self, pos: Vec2) -> bool {
        let Some(review) = self.current_patch_preview() else { return false };
        let Some(selection) = &review.selection else { return false };
        if !selection.picking {
            return false;
        }
        let [x, y, w, h] = self.canvas;
        let (eye, ray) = self.camera.ray(pos - Vec2::new(x, y), Vec2::new(w, h));
        let picked = review.mesh.raycast(eye, ray).and_then(|hit| {
            let mut points = Vec::new();
            let radius = self.camera.world_per_pixel(hit.point, h) * self.pixels_per_point * 12.0;
            surface_dab(&review.mesh, hit, radius, |v, weight| {
                points.push((review.vertex_id(v), weight));
            });
            let best = review
                .patch
                .strokes
                .strokes
                .iter()
                .zip(&selection.rows)
                .rev()
                .filter_map(|(stroke, &(index, _))| {
                    let weight = points
                        .iter()
                        .filter(|&&(v, _)| stroke.vertices.binary_search(&v).is_ok())
                        .map(|&(_, w)| w)
                        .max_by(f32::total_cmp)?;
                    Some((index, weight))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            best.map(|(index, _)| index)
        });
        if let Some(index) = picked {
            self.patches.review.as_mut().unwrap().selection.as_mut().unwrap().picking = false;
            if let Err(err) = self.solo_patch_stroke(Some(index)) {
                self.status = err;
            }
        } else {
            self.status = "Click near a stroke’s change to solo it.".into();
        }
        true
    }

    pub(crate) fn apply_sculpt_patch(&mut self) -> Result<(), String> {
        if self.current_patch_preview().is_none() {
            return Err("The patch preview expired after the project changed".into());
        }
        let review = self.patches.review.as_ref().unwrap();
        if review.selection.as_ref().is_some_and(|s| s.selected().is_empty()) {
            return Err("Select at least one incoming stroke to apply".into());
        }
        let (piece, c) = if review.replay.is_some() {
            let piece = self.patch_piece()?;
            let checkpoint = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
            if review.patch.strokes.strokes.is_empty() {
                return Err("There are no projected strokes to apply".into());
            }
            (piece, checkpoint)
        } else {
            let (piece, c, _) = self.matching_checkpoint()?;
            (piece, c)
        };
        let (piece_id, topology, points) = (piece.id, piece.mesh.topology_version(), piece.mesh.vertex_count());
        let checkpoint = c.id;
        let level = c.level.map(|n| n as usize);
        let mut receipts = c.receipts.clone();
        let order = review.live_to_stroke.clone();
        let draft = c.draft.clone();
        receipts.retain(|receipt| self.living.group(receipt.group).is_some());
        if review.editing.is_none() && receipts.len() >= MAX_RECEIPTS {
            return Err("This checkpoint has reached its imported patch limit".into());
        }
        let mut review = self.patches.review.take().unwrap();
        let mut correction: Vec<_> = review
            .conflicts
            .iter()
            .map(|&point| (review.by_vertex[point.vertex as usize], point.correction()))
            .collect();
        correction.sort_unstable_by_key(|row| row.0);
        let (vertices, deltas): (Vec<_>, Vec<_>) = correction.into_iter().unzip();
        if let Some(group_id) = review.editing {
            let group = self.living.group(group_id).ok_or("This patch group was removed")?;
            let resolution = group.resolution.as_ref().ok_or("This patch has no saved resolution")?;
            if group.strength == review.strength && resolution.points.as_ref() == review.conflicts {
                self.apply_pane_canvas();
                return Ok(());
            }
            let id = resolution.stroke;
            let projected = resolution.projected;
            if self
                .living
                .strokes
                .iter()
                .find(|s| s.id == id)
                .is_none_or(|s| s.vertices != vertices || !s.listed() || s.group != Some(group_id))
            {
                return Err("The resolution stroke no longer belongs to this patch".into());
            }
            let points = review.conflicts.into();
            self.living_commit("Edit patch resolution", piece_id, vec![(id, deltas, Vec::new())], |living| {
                let group = living.group_mut(group_id).expect("validated patch group");
                group.strength = review.strength;
                group.resolution = Some(Resolution { checkpoint, stroke: id, projected, points });
            });
            self.status = "Patch resolution updated".into();
            self.apply_pane_canvas();
            return Ok(());
        }
        let selection = review.selection.take().expect("incoming patch selection");
        let accepted = selection.selected();
        let remaining: Vec<_> = selection.rows.iter().filter_map(|&(i, included)| (!included).then_some(i)).collect();
        let other_draft = draft.filter(|d| d.file != review.id);
        let keep_draft = if remaining.is_empty() || other_draft.is_some() {
            other_draft
        } else {
            Some(Arc::new(ReviewDraft {
                file: review.id,
                patch: encode_patch(&selection.source).map_err(|err| err.to_string())?.into(),
                selected: remaining,
                strength: review.strength,
                local: [0; 32],
                masks: Vec::new(),
                placements: review.placements.clone(),
            }))
        };
        let mut rows = selection.rows.into_iter();
        review.patch.strokes.strokes.retain(|_| rows.next().unwrap().1);
        let native = review
            .patch
            .strokes
            .strokes
            .iter()
            .map(|stroke| native_patch_stroke(level, points, &stroke.vertices, &stroke.deltas, &stroke.colors))
            .collect::<Result<Vec<_>, _>>()?;
        let native_adjustment = if level.is_some() && review.conflicts.iter().any(|point| point.mask != Vec2::ZERO) {
            let (vertices, deltas): (Vec<_>, Vec<_>) =
                review.conflicts.iter().map(|point| (point.vertex, point.correction())).unzip();
            native_patch_stroke(level, points, &vertices, &deltas, &[])?
        } else {
            None
        };
        let brought = patch_alphas(&review.patch);
        let strokes =
            if review.replay.is_some() { review.patch.strokes } else { review.patch.strokes.renumbered(&order) };
        let group = self.living.next_group;
        let name = review.patch.name;
        let mut alphas = self.alphas.clone();
        alphas.extend(brought.iter().cloned());
        let find = |query: AlphaLookup| alphas.iter().find(|alpha| query.matches(alpha)).cloned();
        let label = if review.replay.is_some() { "Apply projected sculpt patch" } else { "Apply sculpt patch" };
        let changed = self.living_commit(label, piece_id, Vec::new(), |living| {
            living.next_group += 1;
            living.groups.push(StrokeGroup {
                id: group,
                piece: piece_id,
                name: name.clone(),
                strength: review.strength,
                visible: true,
                resolution: None,
            });
            living.selected.clear();
            for (stroke, native) in strokes.strokes.into_iter().zip(native) {
                let id = living.next_id;
                living.next_id += 1;
                let recipe = StrokeRecipe::from_bytes(&stroke.recipe, &find).ok().map(Arc::new);
                let without_recipe = recipe
                    .is_none()
                    .then(|| NoRecipe::from_marker(&stroke.recipe).unwrap_or(NoRecipe::BeforeThisVersion));
                living.strokes.push(LivingStroke {
                    id,
                    piece: piece_id,
                    brush: oxy_sculpt::preset::kind_from_key(&stroke.brush).expect("validated brush"),
                    made: SystemTime::UNIX_EPOCH + Duration::from_secs(stroke.made),
                    entry: 0,
                    topology,
                    points,
                    vertices: stroke.vertices,
                    deltas: stroke.deltas,
                    native,
                    colors: stroke.colors,
                    strength: stroke.strength,
                    deleted: false,
                    undone: false,
                    group: Some(group),
                    applied: 0.0,
                    recipe,
                    no_recipe: without_recipe,
                });
                living.selected.insert(id);
            }
            if review.conflicts.iter().any(|point| point.mask != Vec2::ZERO) {
                let adjustment = living.next_id;
                living.next_id += 1;
                living.strokes.push(LivingStroke {
                    id: adjustment,
                    piece: piece_id,
                    brush: BrushKind::Draw,
                    made: SystemTime::now(),
                    entry: 0,
                    topology,
                    points,
                    vertices,
                    deltas,
                    native: native_adjustment,
                    colors: Vec::new(),
                    strength: 1.0,
                    deleted: false,
                    undone: false,
                    group: Some(group),
                    applied: 0.0,
                    recipe: None,
                    no_recipe: Some(NoRecipe::PatchResolution),
                });
                living.group_mut(group).unwrap().resolution = Some(Resolution {
                    checkpoint,
                    stroke: adjustment,
                    projected: review.replay.is_some(),
                    points: review.conflicts.into(),
                });
            }
        });
        if !changed {
            return Err("The sculpt patch had no editable strokes".into());
        }
        for alpha in brought {
            if !self
                .alphas
                .iter()
                .any(|existing| existing.size == alpha.size && alpha_fingerprint(existing) == alpha_fingerprint(&alpha))
                && self.living.strokes.iter().filter(|s| s.group == Some(group)).any(|s| {
                    s.recipe.as_ref().and_then(|r| r.alpha.as_ref()).is_some_and(|a| Arc::ptr_eq(&a.alpha, &alpha))
                })
            {
                self.documents[self.active_document].add_library_alpha(alpha);
            }
        }
        let complete = accepted.len() == selection.source.strokes.strokes.len();
        let checkpoint = Arc::make_mut(self.scene.active_mut().sculpt_checkpoint.as_mut().unwrap());
        receipts.push(Receipt { file: review.id, group, accepted: (!complete).then_some(accepted) });
        checkpoint.receipts = receipts;
        checkpoint.draft = keep_draft;
        if self.scene.active().mesh.is_painted() {
            self.reveal_vertex_color();
        }
        self.apply_pane_canvas();
        self.status = if let Some(skipped) = review.replay {
            format!("Applied projected sculpt patch {name} ({} skipped)", skipped.len())
        } else {
            format!("Applied sculpt patch {name}")
        };
        Ok(())
    }
}

impl Editor {
    pub(crate) fn reopen_patch_resolution(&mut self, group_id: u32) -> Result<(), String> {
        let piece = self.patch_piece()?;
        let c = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        if c.level.is_some() || piece.multires.is_some() {
            return Err("Saved conflict painting can be reopened on single-level pieces".into());
        }
        let group = self.living.group(group_id).ok_or("This patch group was removed")?;
        let saved = self.living.saved(piece).ok_or("The patch strokes are unavailable")?;
        let data = saved
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .and_then(|g| g.resolution.as_ref())
            .filter(|data| data.checkpoint == c.id)
            .ok_or("This patch resolution is unavailable")?;
        let id = c
            .receipts
            .iter()
            .find(|receipt| receipt.group == group_id)
            .map(|receipt| receipt.file)
            .ok_or("The patch no longer belongs to this checkpoint")?;
        let adjustment = &saved.strokes[data.stroke as usize];
        if !group.visible || adjustment.strength != 1.0 {
            return Err("Show the patch group and restore the resolution stroke to 100% before editing it.".into());
        }
        let live_order = if data.projected {
            (0..piece.mesh.vertex_count() as u32).collect::<Arc<[u32]>>()
        } else {
            c.order.clone()
        };
        let mut local = if data.projected {
            canonical_strokes(&self.living, piece, &live_order)
        } else {
            self.matching_checkpoint()?.2
        };
        let mut mine = piece.mesh.clone();
        let mut touched = BTreeSet::new();
        for s in saved.strokes.iter().rev().filter(|s| s.group == Some(group_id)) {
            add_change(&mut mine, &s.vertices, &s.deltas, &s.colors, -s.strength * group.factor());
            touched.extend(s.vertices.iter().copied());
        }
        mine.update_after_move(&touched.into_iter().collect::<Vec<_>>());
        mine.tighten_bounds();
        mine.mark_all_dirty();
        let by_vertex = inverse(&live_order);
        let incoming = SavedStrokes {
            vertices: saved.vertices,
            strokes: saved
                .strokes
                .iter()
                .enumerate()
                .filter(|(index, s)| s.group == Some(group_id) && *index != data.stroke as usize)
                .map(|(_, s)| s.clone())
                .collect(),
            ..Default::default()
        }
        .renumbered(&by_vertex);
        let current_incoming = contributions(&incoming.strokes, live_order.len());
        if data.points.iter().any(|p| current_incoming.get(p.vertex as usize) != Some(&p.incoming))
            || data.points.iter().any(|p| {
                let live = by_vertex[p.vertex as usize];
                adjustment.vertices.binary_search(&live).ok().is_none_or(|i| adjustment.deltas[i] != p.correction())
            })
        {
            return Err("The patch’s original strokes changed. Undo those changes to edit this resolution.".into());
        }
        local.strokes = local
            .strokes
            .into_iter()
            .zip(&saved.strokes)
            .skip(if data.projected { 0 } else { c.prefix_len as usize })
            .filter_map(|(canonical, raw)| (raw.group != Some(group_id)).then_some(canonical))
            .collect();
        let mut review = Review {
            document: self.id,
            piece: piece.id,
            revision: self.history.revision(),
            topology: piece.mesh.topology_version(),
            edits: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
            id,
            patch: Patch {
                checkpoint: c.id,
                name: group.name.clone(),
                author: String::new(),
                strokes: incoming,
                alphas: Vec::new(),
            },
            selection: None,
            strength: group.strength,
            solo: false,
            show_overlap: true,
            conflict_by_live: conflict_by_live(&data.points, &by_vertex),
            by_vertex,
            live_to_stroke: live_order,
            overlap: data.points.iter().map(|p| p.vertex).collect(),
            local,
            replay: data.projected.then(Vec::new),
            placements: Vec::new(),
            conflicts: data.points.to_vec(),
            editing: Some(group_id),
            mine: Some(mine),
            comparison: None,
            brush: ConflictBrush::default(),
            radius: 45.0,
            blend: 0.5,
            painting: None,
            mesh: piece.mesh.clone(),
        };
        review.mesh = preview_mesh(review.mine.as_ref().unwrap(), c, &review, false, true);
        self.patches.review = Some(review);
        self.set_patch_comparison(true)?;
        Ok(())
    }

    pub(crate) fn set_patch_comparison(&mut self, show: bool) -> Result<(), String> {
        self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        let mut review = self.patches.review.take().unwrap();
        let piece = self.scene.active();
        let c = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        let source = review.mine.as_ref().unwrap_or(&piece.mesh);
        review.comparison = None;
        if show {
            if let Some(selection) = &mut review.selection {
                selection.solo = None;
                selection.picking = false;
            }
            review.comparison = Some([source.clone(), preview_mesh(source, c, &review, true, false)]);
            review.solo = false;
            review.show_overlap = true;
        }
        review.mesh = preview_mesh(source, c, &review, review.solo, review.show_overlap);
        self.patches.review = Some(review);
        self.apply_pane_canvas();
        Ok(())
    }

    pub(crate) fn patch_comparing(&self) -> bool {
        self.current_patch_preview().is_some_and(|r| r.comparison.is_some())
    }

    pub(crate) fn close_patch_review(&mut self) {
        self.patches.review = None;
        self.patches.placing = None;
        if matches!(self.drag, Drag::PatchPaint) {
            self.drag = Drag::None;
        }
        self.apply_pane_canvas();
    }

    pub(crate) fn patch_paint_start(&mut self, pos: Vec2) -> bool {
        if !self.patch_comparing() || ComparePane::at(self.canvas_full, pos) != Some(ComparePane::Mix) {
            return false;
        }
        let [x, y, w, h] = ComparePane::Mix.rect(self.canvas_full);
        let (eye, ray) = self.camera.ray(pos - Vec2::new(x, y), Vec2::new(w, h));
        let review = self.patches.review.as_mut().unwrap();
        if review.mesh.raycast(eye, ray).is_none() {
            return false;
        }
        review.painting = Some(PaintStroke { last: Some(pos), sampled: HashMap::new() });
        self.patch_dabs(&[pos]);
        true
    }

    pub(crate) fn patch_paint_move(&mut self, pos: Vec2) {
        let inside = ComparePane::at(self.canvas_full, pos) == Some(ComparePane::Mix);
        let Some(review) = self.patches.review.as_mut() else { return };
        let Some(stroke) = &mut review.painting else { return };
        if !inside {
            stroke.last = None;
            return;
        }
        let start = stroke.last.unwrap_or(pos);
        let spacing = (review.radius * self.pixels_per_point * 0.25).max(1.0);
        let dabs = if stroke.last.is_none() { 1 } else { (pos.distance(start) / spacing) as usize };
        if dabs == 0 {
            return;
        }
        let count = dabs.min(24);
        let end =
            if start == pos { pos } else { start.lerp(pos, (dabs as f32 * spacing / pos.distance(start)).min(1.0)) };
        stroke.last = Some(end);
        let samples: Vec<_> = (1..=count).map(|i| start.lerp(end, i as f32 / count as f32)).collect();
        self.patch_dabs(&samples);
    }

    fn patch_dabs(&mut self, samples: &[Vec2]) {
        let [x, y, w, h] = ComparePane::Mix.rect(self.canvas_full);
        let origin = Vec2::new(x, y);
        let size = Vec2::new(w, h);
        let camera = self.camera;
        let ppp = self.pixels_per_point;
        let Some(review) = self.patches.review.as_mut() else { return };
        let Some(stroke) = &mut review.painting else { return };
        let mut changes = HashMap::new();
        let target = review.brush.mask(review.blend);
        for &pos in samples {
            let (eye, ray) = camera.ray(pos - origin, size);
            let Some(hit) = review.mesh.raycast(eye, ray) else { continue };
            let radius = review.radius * ppp * camera.world_per_pixel(hit.point, h);
            surface_dab(&review.mesh, hit, radius, |vertex, falloff| {
                // Checkpoint IDs stay stable when the mesh is reordered.
                let point = review.conflict_by_live[vertex as usize];
                if point == usize::MAX {
                    return;
                }
                let (before, strongest) = stroke.sampled.entry(point).or_insert((review.conflicts[point].mask, 0.0));
                if falloff > *strongest {
                    *strongest = falloff;
                    changes.insert(point, before.lerp(target, falloff));
                }
            });
        }
        review.paint_masks(changes);
    }

    pub(crate) fn patch_paint_end(&mut self, cancel: bool) {
        if let Some(review) = &mut self.patches.review
            && let Some(stroke) = review.painting.take()
            && cancel
        {
            review.paint_masks(stroke.sampled.into_iter().map(|(point, (mask, _))| (point, mask)));
        }
    }
}

impl Review {
    fn incoming(&self, preview: bool) -> impl Iterator<Item = &SavedStroke> + Clone {
        self.patch.strokes.strokes.iter().enumerate().filter_map(move |(i, stroke)| {
            let include = self.selection.as_ref().is_none_or(|s| {
                let (index, included) = s.rows[i];
                if preview { s.solo.map_or(included, |solo| solo == index) } else { included }
            });
            include.then_some(stroke)
        })
    }

    fn vertex_id(&self, live: u32) -> u32 {
        // Replayed strokes already use live mesh indices. Exact patches use
        // checkpoint correspondence, stored as a reverse map in the review.
        self.live_to_stroke[live as usize]
    }

    fn refresh_overlap(&mut self) {
        let overlap = if self.replay.is_some() {
            self.incoming(false).flat_map(|s| s.vertices.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect()
        } else {
            overlap_vertices(&self.local.strokes, self.incoming(false))
        };
        let mut conflicts = conflict_points(&self.local.strokes, self.incoming(false), self.by_vertex.len());
        for point in &mut conflicts {
            if let Ok(i) = self.conflicts.binary_search_by_key(&point.vertex, |p| p.vertex) {
                point.mask = self.conflicts[i].mask;
            }
        }
        self.overlap = overlap;
        self.conflict_by_live = conflict_by_live(&conflicts, &self.by_vertex);
        self.conflicts = conflicts;
    }

    pub(crate) fn brush_radius(&self) -> Option<f32> {
        self.comparison.is_some().then_some(self.radius)
    }

    fn paint_masks(&mut self, changes: impl IntoIterator<Item = (usize, Vec2)>) {
        let mut touched = Vec::new();
        for (index, mask) in changes {
            let point = &mut self.conflicts[index];
            let v = self.by_vertex[point.vertex as usize];
            let before = point.correction();
            point.mask = mask;
            self.mesh.positions[v as usize] += (point.correction() - before) * self.strength;
            if self.show_overlap {
                self.mesh.color[v as usize] = conflict_color(mask);
            }
            touched.push(v);
        }
        touched.sort_unstable();
        if !touched.is_empty() {
            self.mesh.update_after_move(&touched);
            self.mesh.tighten_bounds();
        }
    }
}

fn conflict_by_live(conflicts: &[ConflictPoint], by_vertex: &[u32]) -> Vec<usize> {
    let mut map = vec![usize::MAX; by_vertex.len()];
    for (point, conflict) in conflicts.iter().enumerate() {
        map[by_vertex[conflict.vertex as usize] as usize] = point;
    }
    map
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) -> Option<UiAction> {
    if !ed.patches.open {
        return None;
    }
    if ed.patches.review.is_some() && ed.current_patch_preview().is_none() {
        ed.close_patch_review();
        ed.status = "Sculpt patch preview closed because the project changed".into();
    }
    if let Some(review) = &ed.patches.review {
        let count = review.patch.strokes.strokes.len();
        let (mut strength, mut solo, mut overlap) = (review.strength, review.solo, review.show_overlap);
        let mut compare = review.comparison.is_some();
        let (mut brush, mut radius, mut blend) = (review.brush, review.radius, review.blend);
        let (mut apply, mut cancel, mut save_draft) = (false, false, false);
        let mut selected = review.selection.as_ref().map(StrokeSelection::selected);
        let mut single = None;
        let mut place = None;
        let mut pick = review.selection.as_ref().is_some_and(|s| s.picking);
        egui::Window::new("Review sculpt patch")
            .id(egui::Id::unique("sculpt_patch_review"))
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-20.0, 116.0))
            .default_width(255.0)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.strong(&review.patch.name);
                if !review.patch.author.is_empty() {
                    ui.label(format!("By {}", review.patch.author));
                }
                if review.editing.is_some() {
                    ui.label(format!("Editing saved resolution · {} overlapping vertices", review.overlap.len()));
                } else if let Some(skipped) = &review.replay {
                    ui.label(format!("{count} projected · {} skipped", skipped.len()));
                    ui.small("Replayed from recorded brush paths. Check the result on this surface.");
                    if !skipped.is_empty() {
                        ui.collapsing("Skipped strokes", |ui| {
                            egui::ScrollArea::vertical().max_height(144.0).show(ui, |ui| {
                                for row in skipped {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(format!("{} · {} · {}", row.stroke, row.brush, row.reason));
                                        if row.can_place() && ui.small_button("Place").clicked() {
                                            place = Some(row.stroke as u32 - 1);
                                        }
                                    });
                                }
                            });
                        });
                    }
                } else {
                    ui.label(format!("{count} strokes · {} overlapping vertices", review.overlap.len()));
                }
                if let (Some(selection), Some(selected)) = (&review.selection, &mut selected) {
                    if selection.already_accepted != 0 {
                        ui.label(format!("{} already accepted", selection.already_accepted));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Select all").clicked() {
                            *selected = selection.rows.iter().map(|&(i, _)| i).collect();
                        }
                        if ui.small_button("Clear selection").clicked() {
                            selected.clear();
                        }
                        if ui.toggle_value(&mut pick, "Pick in viewport").clicked() && pick {
                            single = Some(None);
                            compare = false;
                        }
                    });
                    if let Some(index) = ed.patches.placing {
                        ui.small(format!("Click the surface to place stroke {}.", index + 1));
                    } else if pick {
                        ui.small("Click near an edit to solo its stroke.");
                    }
                    egui::ScrollArea::vertical().id_salt("patch_strokes").max_height(148.0).show(ui, |ui| {
                        for (&(index, _), stroke) in selection.rows.iter().zip(&review.patch.strokes.strokes) {
                            ui.horizontal(|ui| {
                                let mut include = selected.binary_search(&index).is_ok();
                                let brush = match oxy_sculpt::preset::kind_from_key(&stroke.brush) {
                                    Some(kind) => kind.label(),
                                    None => stroke.brush.as_str(),
                                };
                                if ui.checkbox(&mut include, format!("{} · {brush}", index + 1)).changed() {
                                    match selected.binary_search(&index) {
                                        Ok(i) if !include => {
                                            selected.remove(i);
                                        }
                                        Err(i) if include => selected.insert(i, index),
                                        _ => {}
                                    }
                                }
                                let soloed = selection.solo == Some(index);
                                if ui.selectable_label(soloed, if soloed { "Show all" } else { "Solo" }).clicked() {
                                    single = Some((!soloed).then_some(index));
                                    compare = false;
                                    pick = false;
                                }
                                if review.replay.is_some() && ui.small_button("Place").clicked() {
                                    place = Some(index);
                                }
                            });
                        }
                    });
                }
                ui.add(
                    egui::Slider::new(&mut strength, 0.0..=1.5)
                        .text("Strength")
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                );
                ui.add_enabled_ui(!review.conflicts.is_empty(), |ui| {
                    ui.checkbox(&mut compare, "Compare and paint");
                });
                if compare {
                    ui.label("Brush the overlap in Merged.");
                    if review.replay.is_some() {
                        ui.small("Paint against edits made after the rebuild. Apply to keep the painted result.");
                    }
                    if overlap {
                        ui.small("Orange overlap · Blue mine · Green theirs");
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut brush, ConflictBrush::Mine, "Keep mine");
                        ui.selectable_value(&mut brush, ConflictBrush::Theirs, "Keep theirs");
                        ui.selectable_value(&mut brush, ConflictBrush::Blend, "Blend");
                        ui.selectable_value(&mut brush, ConflictBrush::Erase, "Erase");
                    });
                    ui.add(egui::Slider::new(&mut radius, 8.0..=160.0).text("Brush radius").suffix(" pt"));
                    if brush == ConflictBrush::Blend {
                        ui.add(
                            egui::Slider::new(&mut blend, 0.0..=1.0)
                                .text("Theirs")
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                    }
                    solo = false;
                } else if review.replay.is_none() {
                    ui.checkbox(&mut solo, "Solo on checkpoint");
                }
                let map_label =
                    if review.replay.is_some() && !compare { "Show projected coverage" } else { "Show overlap" };
                ui.add_enabled_ui(!review.overlap.is_empty(), |ui| ui.checkbox(&mut overlap, map_label));
                ui.horizontal_wrapped(|ui| {
                    let selected = selected.as_ref().map_or(count, Vec::len);
                    let label = if review.editing.is_some() {
                        "Apply resolution".into()
                    } else {
                        format!("Apply {selected} selected")
                    };
                    apply = ui.add_enabled(selected != 0, egui::Button::new(label)).clicked();
                    if review.selection.is_some() {
                        save_draft = ui.button("Save draft and close").clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if cancel {
            ed.close_patch_review();
            return None;
        }
        let changed = (strength, solo, overlap) != (review.strength, review.solo, review.show_overlap);
        let selection_changed = selected
            .as_ref()
            .is_some_and(|rows| review.selection.as_ref().is_some_and(|selection| *rows != selection.selected()));
        let review = ed.patches.review.as_mut().unwrap();
        (review.brush, review.radius, review.blend) = (brush, radius, blend);
        if let Some(selection) = &mut review.selection
            && selection.picking != pick
        {
            selection.picking = pick;
        }
        let update = (|| {
            if selection_changed {
                ed.select_patch_strokes(&selected.unwrap())?;
            }
            if changed {
                ed.update_sculpt_preview(strength, solo, overlap)?;
            }
            if let Some(stroke) = single {
                ed.solo_patch_stroke(stroke)?;
            }
            if compare != ed.patch_comparing() {
                ed.set_patch_comparison(compare)?;
            }
            if ed.patch_comparing() && ed.current_patch_preview().is_some_and(|r| r.conflicts.is_empty()) {
                ed.set_patch_comparison(false)?;
            }
            if let Some(index) = place {
                ed.start_manual_patch_placement(index)?;
            }
            if apply {
                ed.apply_sculpt_patch()?;
            } else if save_draft {
                ed.save_patch_draft()?;
            }
            Ok::<(), String>(())
        })();
        if let Err(err) = update {
            ed.status = err;
            ed.apply_pane_canvas();
        }
        return None;
    }
    let mut open = true;
    let mut action = None;
    egui::Window::new("Sculpt patches (Beta)").open(&mut open).show(ctx, |ui| {
        if let Some(offer) = &ed.patches.replay_offer {
            ui.strong(&offer.patch.name);
            ui.label("This piece’s topology changed after the checkpoint.");
            ui.small("Project the recorded brush paths onto the current surface to preview the patch.");
            ui.horizontal(|ui| {
                if ui.button("Replay on current surface").clicked()
                    && let Err(err) = ed.start_patch_replay()
                {
                    ed.status = err;
                }
                if ui.button("Cancel").clicked() {
                    ed.patches.replay_offer = None;
                }
            });
            return;
        }
        let has_checkpoint = ed.scene.try_active().is_some_and(|p| p.sculpt_checkpoint.is_some());
        if has_checkpoint {
            ui.label("This piece has a checkpoint.");
            if ed.scene.active().sculpt_checkpoint.as_ref().is_some_and(|c| c.draft.is_some()) {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Resume review draft").clicked()
                        && let Err(err) = ed.resume_patch_draft()
                    {
                        ed.status = err;
                    }
                    if ui.small_button("Discard draft").clicked()
                        && let Err(err) = ed.change_saved_patch_draft(None, "Discard sculpt patch draft")
                    {
                        ed.status = err;
                    }
                });
            }
            if ui
                .button("Create new checkpoint")
                .on_hover_text("Updates the starting point for future patches. Undo restores the previous checkpoint.")
                .clicked()
                && let Err(err) = ed.create_sculpt_checkpoint()
            {
                ed.status = err;
            }
        } else if ui.button("Create checkpoint").clicked()
            && let Err(err) = ed.create_sculpt_checkpoint()
        {
            ed.status = err;
        }
        versions::controls(ui, ed);
        if has_checkpoint {
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut ed.patches.name).char_limit(60).hint_text("Sculpt patch"));
            });
            ui.horizontal(|ui| {
                ui.label("Author");
                ui.add(egui::TextEdit::singleline(&mut ed.patches.author).char_limit(60).hint_text("Optional"));
            });
            let resolutions: Vec<_> = ed
                .scene
                .try_active()
                .into_iter()
                .flat_map(|piece| ed.living.groups_of(piece.id))
                .filter(|group| {
                    group.resolution.as_ref().is_some_and(|data| {
                        ed.scene
                            .active()
                            .sculpt_checkpoint
                            .as_ref()
                            .is_some_and(|c| c.level.is_none() && c.id == data.checkpoint)
                    })
                })
                .map(|group| (group.id, group.name.clone()))
                .collect();
            if !resolutions.is_empty() {
                ui.menu_button("Edit patch resolution", |ui| {
                    for (id, name) in resolutions {
                        if ui.button(name).clicked() {
                            if let Err(err) = ed.reopen_patch_resolution(id) {
                                ed.status = err;
                            }
                            ui.close();
                        }
                    }
                });
            }
            if let Some(c) = &ed.scene.active().sculpt_checkpoint {
                let earlier: Vec<_> = versions::lineage(c, c.id).into_iter().filter(|v| v.id != c.id).collect();
                if !earlier.is_empty() {
                    ui.menu_button("Export follow-up…", |ui| {
                        ui.small("Send strokes since the active checkpoint to a copy of an earlier checkpoint.");
                        for base in earlier {
                            if ui.button(&base.name).clicked() {
                                action = Some(UiAction::ExportSculptFollowup(base.id));
                                ui.close();
                            }
                        }
                    });
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Export patch…").clicked() {
                    action = Some(UiAction::ExportSculptPatch);
                }
                if ui.button("Review patch…").clicked() {
                    action = Some(UiAction::ReviewSculptPatch);
                }
            });
        } else {
            ui.small("Save a project copy after creating the checkpoint to share the starting point.");
        }
    });
    ed.patches.open = open;
    if !open {
        ed.patches.replay_offer = None;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_masks_keep_each_side_or_blend_and_leave_unpainted_overlap_additive() {
        let local = Vec3::X * 2.0;
        let incoming = Vec3::Y * 3.0;
        let merged = |brush, blend| {
            local
                + incoming
                + ConflictPoint { vertex: 0, local, incoming, mask: ConflictBrush::mask(brush, blend) }.correction()
        };
        assert_eq!(merged(ConflictBrush::Mine, 0.5), local);
        assert_eq!(merged(ConflictBrush::Theirs, 0.5), incoming);
        assert_eq!(merged(ConflictBrush::Blend, 0.25), local.lerp(incoming, 0.25));
        assert_eq!(merged(ConflictBrush::Erase, 0.5), local + incoming);
    }
}
