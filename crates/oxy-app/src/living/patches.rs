//! Sculpt patches review checkpoint-relative strokes without touching the document.
use super::*;
use crate::editor::{Drag, Editor};
use crate::oxymorph::ComparePane;
use crate::ui::UiAction;
use glam::Vec2;
use oxy_doc::format::{decode_patch, encode_patch};
use oxy_doc::sculpt_patch::{Checkpoint, ConflictPoint, MAX_FILE, MAX_RECEIPTS, MAX_VERTICES, Patch, Resolution};
use oxy_mesh::{Mesh, morph::surface_dab};
use oxy_sculpt::alpha::Alpha;
use oxy_sculpt::recipe::alpha_fingerprint;
use sha2::{Digest, Sha256};
use std::io::Read;

mod replay;
pub(crate) use replay::ReplayResult;

struct ReplayOffer {
    document: u64,
    piece: u64,
    revision: u64,
    id: [u8; 32],
    patch: Patch,
}

#[derive(Default)]
pub(crate) struct PatchPanel {
    pub open: bool,
    pub review: Option<Review>,
    replay_offer: Option<ReplayOffer>,
    name: String,
    author: String,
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
    strength: f32,
    solo: bool,
    show_overlap: bool,
    by_vertex: Vec<u32>,
    overlap: Vec<u32>,
    local: SavedStrokes,
    replay: Option<Vec<replay::Skipped>>,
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

fn contributions(strokes: &[SavedStroke], point_count: usize) -> Vec<Vec3> {
    let mut total = vec![Vec3::ZERO; point_count];
    for stroke in strokes {
        for (&v, &delta) in stroke.vertices.iter().zip(&stroke.deltas) {
            total[v as usize] += delta * stroke.strength;
        }
    }
    total
}

fn conflict_points(local: &[SavedStroke], incoming: &[SavedStroke], n: usize) -> Vec<ConflictPoint> {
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

pub(crate) fn read_patch(path: &std::path::Path) -> Result<([u8; 32], Patch), String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(|err| err.to_string())?;
    Ok((Sha256::digest(&bytes).into(), decode_patch(&bytes).map_err(|err| err.to_string())?))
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

fn inverse(order: &[u32]) -> Vec<u32> {
    let mut result = vec![0; order.len()];
    for (vertex, &id) in order.iter().enumerate() {
        result[id as usize] = vertex as u32;
    }
    result
}

fn topology(mesh: &oxy_mesh::Mesh, order: &[u32]) -> [u8; 32] {
    let mut faces: Vec<_> = mesh
        .triangles
        .iter()
        .map(|face| {
            let mut ids = face.map(|v| order[v as usize]);
            if ids[1] < ids[0] && ids[1] < ids[2] {
                ids.rotate_left(1);
            } else if ids[2] < ids[0] {
                ids.rotate_left(2);
            }
            ids
        })
        .collect();
    faces.sort_unstable();
    let mut hash = Sha256::new();
    hash.update((order.len() as u64).to_le_bytes());
    for face in faces {
        for id in face {
            hash.update(id.to_le_bytes());
        }
    }
    hash.finalize().into()
}

fn canonical_strokes(living: &Living, piece: &Piece, order: &[u32]) -> SavedStrokes {
    let Some(mut saved) = living.saved(piece) else {
        return SavedStrokes { vertices: order.len() as u32, ..Default::default() };
    };
    for stroke in &mut saved.strokes {
        if let Some(group) = stroke.group.take().and_then(|gid| living.group(gid)) {
            stroke.strength *= group.factor();
        }
    }
    saved.groups.clear();
    saved.parts.clear();
    saved.renumbered(&inverse(order))
}

fn prefix_hash(strokes: &[SavedStroke]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for stroke in strokes {
        hash.update((stroke.brush.len() as u32).to_le_bytes());
        hash.update(&stroke.brush);
        hash.update(stroke.made.to_le_bytes());
        hash.update(stroke.strength.to_le_bytes());
        hash.update((stroke.vertices.len() as u32).to_le_bytes());
        hash.update((stroke.colors.len() as u32).to_le_bytes());
        for &vertex in &stroke.vertices {
            hash.update(vertex.to_le_bytes());
        }
        for value in stroke.deltas.iter().chain(&stroke.colors).flat_map(|v| v.to_array()) {
            hash.update(value.to_le_bytes());
        }
    }
    hash.finalize().into()
}

fn scene_scale(c: &Checkpoint) -> f32 {
    oxy_mesh::Aabb::from_points(c.positions.iter().copied()).extent().max_element().max(1e-6)
}

fn verify_baseline(piece: &Piece, c: &Checkpoint, strokes: &SavedStrokes) -> Result<(), String> {
    let (Some(prefix), Some(after)) =
        (strokes.strokes.get(..c.prefix_len as usize), strokes.strokes.get(c.prefix_len as usize..))
    else {
        return Err("The checkpoint’s original strokes are missing".into());
    };
    if prefix_hash(prefix) != c.prefix {
        return Err("The checkpoint’s original strokes have changed".into());
    }
    let mut expected = c.positions.to_vec();
    let mut rounding = vec![Vec3::ZERO; expected.len()];
    for stroke in after {
        for (&v, &delta) in stroke.vertices.iter().zip(&stroke.deltas) {
            let v = v as usize;
            let delta = delta * stroke.strength;
            rounding[v] += expected[v].abs() + delta.abs();
            expected[v] += delta;
        }
    }
    let scale = scene_scale(c);
    for (&actual, &id) in piece.mesh.positions.iter().zip(c.order.iter()) {
        let id = id as usize;
        let drift = (actual - expected[id]).abs();
        let epsilon =
            (Vec3::splat(scale) + expected[id].abs()) * (32.0 * f32::EPSILON) + rounding[id] * (4.0 * f32::EPSILON);
        if !actual.is_finite() || !expected[id].is_finite() || !drift.cmple(epsilon).all() {
            return Err("This piece has changes outside its saved strokes. Use the original checkpoint copy.".into());
        }
    }
    Ok(())
}

fn preview_mesh(source: &Mesh, c: &Checkpoint, review: &Review, solo: bool, map: bool) -> Mesh {
    let mut mesh = source.clone();
    let mut touched = BTreeSet::new();
    if solo {
        for (vertex, &id) in c.order.iter().enumerate() {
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
    for stroke in &review.patch.strokes.strokes {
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
    if !solo {
        for &point in &review.conflicts {
            let v = review.by_vertex[point.vertex as usize];
            mesh.positions[v as usize] += point.correction() * review.strength;
            touched.insert(v);
        }
    }
    if map {
        mesh.color.fill(Vec3::splat(0.24));
        for &v in &review.overlap {
            mesh.color[review.by_vertex[v as usize] as usize] =
                if review.replay.is_some() { Vec3::new(0.22, 0.68, 0.9) } else { conflict_color(Vec2::ZERO) };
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
            || piece.multires.is_some()
            || piece.link.is_some()
            || piece.spheres.is_some()
            || piece.mesh.vertex_count() == 0
            || piece.mesh.vertex_count() > MAX_VERTICES
        {
            return Err("Use a visible, editable single-level piece with up to 500,000 vertices".into());
        }
        Ok(piece)
    }

    pub(crate) fn create_sculpt_checkpoint(&mut self) -> Result<(), String> {
        let piece = self.patch_piece()?;
        let piece_id = piece.id;
        let order: Vec<u32> = (0..piece.mesh.vertex_count() as u32).collect();
        let topology = topology(&piece.mesh, &order);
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
            positions: piece.mesh.positions.clone().into(),
            order: order.into(),
            receipts: Vec::new(),
        };
        if !checkpoint.valid() {
            return Err("This piece has invalid checkpoint geometry".into());
        }
        let previous = self.scene.active_mut().sculpt_checkpoint.replace(Arc::new(checkpoint));
        self.history
            .record("Create sculpt checkpoint", oxy_history::Step::SculptCheckpoint { piece: piece_id, previous });
        self.status = "Sculpt checkpoint created. Save a project copy to share the starting point.".into();
        Ok(())
    }

    fn matching_checkpoint(&self) -> Result<(&Piece, &Checkpoint, SavedStrokes), String> {
        let piece = self.patch_piece()?;
        let c =
            piece.sculpt_checkpoint.as_deref().ok_or("Create a checkpoint or open the shared project copy first")?;
        if c.order.len() != piece.mesh.vertex_count() || !c.valid() || topology(&piece.mesh, &c.order) != c.topology {
            return Err("The mesh topology no longer matches the sculpt checkpoint".into());
        }
        let local = canonical_strokes(&self.living, piece, &c.order);
        verify_baseline(piece, c, &local)?;
        Ok((piece, c, local))
    }

    pub(crate) fn export_sculpt_patch(&self) -> Result<(Vec<u8>, usize, usize), String> {
        let (piece, c, mut local) = self.matching_checkpoint()?;
        local.strokes.drain(..c.prefix_len as usize);
        let original = local.strokes.len();
        local.strokes.retain(|stroke| stroke.strength > 0.0 && !stroke.vertices.is_empty());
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
            .skip(c.prefix_len as usize)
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
            checkpoint: c.id,
            name: if name.is_empty() { "Sculpt patch".into() } else { name.into() },
            author: self.patches.author.trim().into(),
            strokes: local,
            alphas,
        };
        let bytes = encode_patch(&patch).map_err(|err| err.to_string())?;
        Ok((bytes, count, original - count))
    }

    fn verify_patch_source(&self, checkpoint: &Checkpoint, id: [u8; 32], patch: &Patch) -> Result<(), String> {
        if patch.checkpoint != checkpoint.id || patch.strokes.vertices as usize != checkpoint.positions.len() {
            return Err("This patch belongs to a different sculpt checkpoint".into());
        }
        if checkpoint.receipts.iter().any(|(other, group)| *other == id && self.living.group(*group).is_some()) {
            return Err("This sculpt patch is already applied".into());
        }
        Ok(())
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
        self.verify_patch_source(checkpoint, offer.id, &offer.patch)?;
        let scale = scene_scale(checkpoint);
        let mesh = piece.mesh.clone();
        let alphas = self.alphas.clone();
        let offer = self.patches.replay_offer.take().unwrap();
        let replay = ReplayResult {
            document: offer.document,
            piece: offer.piece,
            revision: offer.revision,
            versions: [mesh.topology_version(), mesh.edit_version(), mesh.face_version()],
            id: offer.id,
            patch: offer.patch,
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
        let coverage = result
            .patch
            .strokes
            .strokes
            .iter()
            .flat_map(|s| s.vertices.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut review = Review {
            document: self.id,
            piece: piece.id,
            revision: result.revision,
            topology: result.versions[0],
            edits: result.versions[1],
            faces: result.versions[2],
            id: result.id,
            patch: result.patch,
            strength: 1.0,
            solo: false,
            show_overlap: false,
            by_vertex: (0..mesh.vertex_count() as u32).collect(),
            overlap: coverage,
            local: SavedStrokes::default(),
            replay: Some(result.skipped),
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
        review.mesh = preview_mesh(mesh, checkpoint, &review, false, false);
        self.patches.review = Some(review);
        self.patches.open = true;
        Ok(())
    }

    pub(crate) fn review_sculpt_patch(&mut self, id: [u8; 32], patch: Patch) -> Result<(), String> {
        self.patches.replay_offer = None;
        let piece = self.patch_piece()?;
        let c = piece.sculpt_checkpoint.as_deref().ok_or("Open the shared checkpoint project first")?;
        if !c.valid() {
            return Err("This piece has invalid checkpoint geometry".into());
        }
        self.verify_patch_source(c, id, &patch)?;
        if c.order.len() != piece.mesh.vertex_count() || topology(&piece.mesh, &c.order) != c.topology {
            self.patches.replay_offer =
                Some(ReplayOffer { document: self.id, piece: piece.id, revision: self.history.revision(), id, patch });
            self.patches.open = true;
            self.status = "Topology changed. Preview the patch’s brush recipes on the current surface.".into();
            return Ok(());
        }
        let mut local = canonical_strokes(&self.living, piece, &c.order);
        verify_baseline(piece, c, &local)?;
        let scale = scene_scale(c);
        let mut budgets = vec![0.0; c.positions.len()];
        for stroke in &patch.strokes.strokes {
            if oxy_sculpt::preset::kind_from_key(&stroke.brush).is_none() {
                return Err(format!("This version does not recognize the {} brush in the patch", stroke.brush));
            }
            for (&id, delta) in stroke.vertices.iter().zip(&stroke.deltas) {
                budgets[id as usize] += delta.abs().max_element() * stroke.strength * 1.5;
                if !budgets[id as usize].is_finite() || budgets[id as usize] > scale * 100.0 {
                    return Err("Sculpt patch displacement exceeds the bounds of this piece".into());
                }
            }
        }
        let local_vertices: BTreeSet<_> = local.strokes[c.prefix_len as usize..]
            .iter()
            .filter(|s| s.strength > 0.0)
            .flat_map(|s| s.vertices.iter().copied())
            .collect();
        let overlap: BTreeSet<_> = patch
            .strokes
            .strokes
            .iter()
            .flat_map(|s| s.vertices.iter().copied())
            .filter(|v| local_vertices.contains(v))
            .collect();
        local.strokes.drain(..c.prefix_len as usize);
        local.strokes.iter_mut().for_each(|stroke| stroke.recipe.clear());
        let conflicts = conflict_points(&local.strokes, &patch.strokes.strokes, c.order.len());
        let by_vertex = inverse(&c.order);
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
            strength: 1.0,
            solo: false,
            show_overlap: false,
            by_vertex,
            overlap: overlap.into_iter().collect(),
            local,
            replay: None,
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

    pub(crate) fn apply_sculpt_patch(&mut self) -> Result<(), String> {
        if self.current_patch_preview().is_none() {
            return Err("The patch preview expired after the project changed".into());
        }
        let review = self.patches.review.take().unwrap();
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
                group.resolution = Some(Resolution { checkpoint, stroke: id, points });
            });
            self.status = "Patch resolution updated".into();
            self.apply_pane_canvas();
            return Ok(());
        }
        let mut receipts = c.receipts.clone();
        receipts.retain(|(_, group)| self.living.group(*group).is_some());
        if receipts.len() >= MAX_RECEIPTS {
            return Err("This checkpoint has reached its imported patch limit".into());
        }
        let brought = patch_alphas(&review.patch);
        let strokes =
            if review.replay.is_some() { review.patch.strokes } else { review.patch.strokes.renumbered(&c.order) };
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
            for stroke in strokes.strokes {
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
                    native: None,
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
                    native: None,
                    colors: Vec::new(),
                    strength: 1.0,
                    deleted: false,
                    undone: false,
                    group: Some(group),
                    applied: 0.0,
                    recipe: None,
                    no_recipe: Some(NoRecipe::PatchResolution),
                });
                living.group_mut(group).unwrap().resolution =
                    Some(Resolution { checkpoint, stroke: adjustment, points: review.conflicts.into() });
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
        receipts.push((review.id, group));
        Arc::make_mut(self.scene.active_mut().sculpt_checkpoint.as_mut().unwrap()).receipts = receipts;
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
        let (piece, c, mut local) = self.matching_checkpoint()?;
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
            .find(|(_, group)| *group == group_id)
            .map(|(id, _)| *id)
            .ok_or("The patch no longer belongs to this checkpoint")?;
        let adjustment = &saved.strokes[data.stroke as usize];
        if !group.visible || adjustment.strength != 1.0 {
            return Err("Show the patch group and restore the resolution stroke to 100% before editing it.".into());
        }
        let mut mine = piece.mesh.clone();
        let mut touched = BTreeSet::new();
        for s in saved.strokes.iter().rev().filter(|s| s.group == Some(group_id)) {
            add_change(&mut mine, &s.vertices, &s.deltas, &s.colors, -s.strength * group.factor());
            touched.extend(s.vertices.iter().copied());
        }
        mine.update_after_move(&touched.into_iter().collect::<Vec<_>>());
        mine.tighten_bounds();
        mine.mark_all_dirty();
        let by_vertex = inverse(&c.order);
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
        let current_incoming = contributions(&incoming.strokes, c.order.len());
        if data.points.iter().any(|p| current_incoming[p.vertex as usize] != p.incoming)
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
            .skip(c.prefix_len as usize)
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
            strength: group.strength,
            solo: false,
            show_overlap: true,
            conflict_by_live: conflict_by_live(&data.points, &by_vertex),
            by_vertex,
            overlap: data.points.iter().map(|p| p.vertex).collect(),
            local,
            replay: None,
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
        let review = self.current_patch_preview().ok_or("The patch preview expired after the project changed")?;
        if review.replay.is_some() {
            return Err("Compare and paint requires the original checkpoint topology".into());
        }
        let mut review = self.patches.review.take().unwrap();
        let piece = self.scene.active();
        let c = piece.sculpt_checkpoint.as_deref().ok_or("The sculpt checkpoint was removed")?;
        let source = review.mine.as_ref().unwrap_or(&piece.mesh);
        review.comparison = show.then(|| [source.clone(), preview_mesh(source, c, &review, true, false)]);
        if show {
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
        let (mut apply, mut cancel) = (false, false);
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
                if let Some(skipped) = &review.replay {
                    ui.label(format!("{count} projected · {} skipped", skipped.len()));
                    ui.small("Replayed from recorded brush paths. Check the result on this surface.");
                    if !skipped.is_empty() {
                        ui.collapsing("Skipped strokes", |ui| {
                            egui::ScrollArea::vertical().max_height(144.0).show(ui, |ui| {
                                for row in skipped {
                                    ui.label(format!("{} · {} · {}", row.stroke, row.brush, row.reason));
                                }
                            });
                        });
                    }
                } else {
                    ui.label(format!("{count} strokes · {} overlapping vertices", review.overlap.len()));
                }
                ui.add(
                    egui::Slider::new(&mut strength, 0.0..=1.5)
                        .text("Strength")
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                );
                if review.replay.is_none() {
                    ui.add_enabled_ui(!review.conflicts.is_empty(), |ui| {
                        ui.checkbox(&mut compare, "Compare and paint");
                    });
                }
                if compare {
                    ui.label("Brush the overlap in Merged.");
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
                let map_label = if review.replay.is_some() { "Show projected coverage" } else { "Show overlap" };
                ui.add_enabled_ui(!review.overlap.is_empty(), |ui| ui.checkbox(&mut overlap, map_label));
                ui.horizontal(|ui| {
                    let label = if review.editing.is_some() { "Apply resolution" } else { "Apply patch" };
                    apply = ui.add_enabled(count != 0, egui::Button::new(label)).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if cancel {
            ed.close_patch_review();
        } else if apply {
            if let Err(err) = ed.apply_sculpt_patch() {
                ed.status = err;
                ed.apply_pane_canvas();
            }
        } else {
            let changed = (strength, solo, overlap) != (review.strength, review.solo, review.show_overlap);
            let toggle = compare != review.comparison.is_some();
            let review = ed.patches.review.as_mut().unwrap();
            (review.brush, review.radius, review.blend) = (brush, radius, blend);
            if changed && let Err(err) = ed.update_sculpt_preview(strength, solo, overlap) {
                ed.status = err;
            }
            if toggle && let Err(err) = ed.set_patch_comparison(compare) {
                ed.status = err;
            }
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
                        ed.scene.active().sculpt_checkpoint.as_ref().is_some_and(|c| c.id == data.checkpoint)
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
