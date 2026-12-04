//! Sculpt patches review checkpoint-relative strokes without touching the document.
use super::*;
use crate::editor::{Drag, Editor};
use crate::ui::UiAction;
use oxy_doc::format::{decode_patch, encode_patch};
use oxy_doc::sculpt_patch::{Checkpoint, MAX_FILE, MAX_RECEIPTS, MAX_VERTICES, Patch};
use oxy_sculpt::alpha::Alpha;
use oxy_sculpt::recipe::alpha_fingerprint;
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Default)]
pub(crate) struct PatchPanel {
    pub open: bool,
    pub review: Option<Review>,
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
    pub mesh: oxy_mesh::Mesh,
}

pub(crate) fn read_patch(path: &std::path::Path) -> Result<([u8; 32], Patch), String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(|err| err.to_string())?;
    Ok((Sha256::digest(&bytes).into(), decode_patch(&bytes).map_err(|err| err.to_string())?))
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

fn to_live(patch: &Patch, c: &Checkpoint) -> SavedStrokes {
    patch.strokes.clone().renumbered(&c.order)
}

fn preview_mesh(piece: &Piece, c: &Checkpoint, review: &Review) -> oxy_mesh::Mesh {
    let mut mesh = piece.mesh.clone();
    let mut touched = BTreeSet::new();
    if review.solo {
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
    if review.show_overlap {
        mesh.color.fill(Vec3::splat(0.24));
        for &v in &review.overlap {
            mesh.color[review.by_vertex[v as usize] as usize] = Vec3::new(1.0, 0.26, 0.07);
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

    pub(crate) fn review_sculpt_patch(&mut self, id: [u8; 32], patch: Patch) -> Result<(), String> {
        let (piece, c, mut local) = self.matching_checkpoint()?;
        if patch.checkpoint != c.id || patch.strokes.vertices as usize != c.positions.len() {
            return Err("This patch belongs to a different sculpt checkpoint".into());
        }
        if c.receipts.iter().any(|(other, group)| *other == id && self.living.group(*group).is_some()) {
            return Err("This sculpt patch is already applied".into());
        }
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
            by_vertex: inverse(&c.order),
            overlap: overlap.into_iter().collect(),
            local,
            mesh: piece.mesh.clone(),
        };
        review.mesh = preview_mesh(piece, c, &review);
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
        review.solo = solo;
        review.show_overlap = show_overlap;
        review.mesh = preview_mesh(piece, c, &review);
        self.patches.review = Some(review);
        Ok(())
    }

    pub(crate) fn apply_sculpt_patch(&mut self) -> Result<(), String> {
        if self.current_patch_preview().is_none() {
            return Err("The patch preview expired after the project changed".into());
        }
        let review = self.patches.review.take().unwrap();
        let (piece, c, _) = self.matching_checkpoint()?;
        let (piece_id, topology, points) = (piece.id, piece.mesh.topology_version(), piece.mesh.vertex_count());
        let mut receipts = c.receipts.clone();
        receipts.retain(|(_, group)| self.living.group(*group).is_some());
        if receipts.len() >= MAX_RECEIPTS {
            return Err("This checkpoint has reached its imported patch limit".into());
        }
        let strokes = to_live(&review.patch, c);
        let group = self.living.next_group;
        let name = review.patch.name;
        let brought: Vec<_> = review
            .patch
            .alphas
            .into_iter()
            .map(|a| {
                Arc::new(Alpha {
                    name: a.name,
                    size: a.size,
                    data: a.data.into_iter().map(|v| v as f32 / 65535.0).collect(),
                })
            })
            .collect();
        let mut alphas = self.alphas.clone();
        alphas.extend(brought.iter().cloned());
        let find = |query: AlphaLookup| alphas.iter().find(|alpha| query.matches(alpha)).cloned();
        let changed = self.living_commit("Apply sculpt patch", piece_id, Vec::new(), |living| {
            living.next_group += 1;
            living.groups.push(StrokeGroup {
                id: group,
                piece: piece_id,
                name: name.clone(),
                strength: review.strength,
                visible: true,
            });
            living.selected.clear();
            for stroke in strokes.strokes {
                let id = living.next_id;
                living.next_id += 1;
                let recipe = StrokeRecipe::from_bytes(&stroke.recipe, &find).ok().map(Arc::new);
                let without_recipe = recipe.is_none().then_some(NoRecipe::BeforeThisVersion);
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
        self.status = format!("Applied sculpt patch {name}");
        Ok(())
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) -> Option<UiAction> {
    if !ed.patches.open {
        return None;
    }
    if ed.patches.review.is_some() && ed.current_patch_preview().is_none() {
        ed.patches.review = None;
        ed.status = "Sculpt patch preview closed because the project changed".into();
    }
    if ed.patches.review.is_some() {
        let mut apply = false;
        let mut cancel = false;
        let review = ed.patches.review.as_ref().unwrap();
        let (mut strength, mut solo, mut overlap) = (review.strength, review.solo, review.show_overlap);
        let id = egui::Id::unique("sculpt_patch_review");
        let area = egui::Modal::default_area(id).anchor(egui::Align2::RIGHT_TOP, egui::vec2(-20.0, 116.0));
        let options =
            egui::Modal::new(id).area(area).backdrop_color(egui::Color32::from_black_alpha(25)).show(ctx, |ui| {
                ui.heading(&review.patch.name);
                if !review.patch.author.is_empty() {
                    ui.label(format!("By {}", review.patch.author));
                }
                ui.label(format!(
                    "{} strokes · {} overlapping vertices",
                    review.patch.strokes.strokes.len(),
                    review.overlap.len()
                ));
                let amount = ui.add(
                    egui::Slider::new(&mut strength, 0.0..=1.5)
                        .text("Strength")
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                );
                ui.checkbox(&mut solo, "Solo on checkpoint").on_hover_text(
                    "Preview the shared starting shape with the patch. Apply adds it to your current sculpt.",
                );
                ui.add_enabled_ui(!review.overlap.is_empty(), |ui| ui.checkbox(&mut overlap, "Show overlap"));
                ui.horizontal(|ui| {
                    apply = ui.button("Apply patch").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
                amount.changed() || solo != review.solo || overlap != review.show_overlap
            });
        if cancel || options.should_close() {
            ed.patches.review = None;
        } else if apply {
            if let Err(err) = ed.apply_sculpt_patch() {
                ed.status = err;
            }
        } else if options.inner
            && let Err(err) = ed.update_sculpt_preview(strength, solo, overlap)
        {
            ed.status = err;
        }
        return None;
    }
    let mut open = true;
    let mut action = None;
    egui::Window::new("Sculpt patches (Beta)").open(&mut open).show(ctx, |ui| {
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
    action
}
