//! Recover seam marks from the existing per-corner UV layout.
use super::*;

type Edges = Vec<[u32; 2]>;

pub(super) struct Plan {
    preserve: bool,
    retained: Edges,
    redundant: usize,
}

impl Plan {
    pub(super) fn marks<'a>(&'a self, original: &'a [[u32; 2]]) -> &'a [[u32; 2]] {
        if self.preserve { original } else { &self.retained }
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, enabled: bool, added: usize) -> Option<LayoutAction> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.preserve, "Preserve existing seams")
                .on_hover_text("Turn off to remove marks inside the chosen shells where UVs are joined.");
            let removed = if self.preserve { 0 } else { self.redundant };
            ui.colored_label(PROPOSED_COLOR, format!("Add {added}"));
            ui.label(format!("Remove {removed}"));
            if ui.add_enabled(enabled && added + removed > 0, egui::Button::new("Apply seams")).clicked() {
                action = Some(LayoutAction::Apply);
            }
            if ui.button("Cancel").clicked() {
                action = Some(LayoutAction::Cancel);
            }
        });
        action
    }
}

pub(super) fn plan(
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    marks: &[[u32; 2]],
) -> Result<(Plan, Edges), String> {
    let selected = selected.map(|ids| ids.iter().copied().collect::<HashSet<_>>());
    let included = |id| selected.as_ref().is_none_or(|ids| ids.contains(&id));
    // Count incidences before filtering by mapping or selection. Otherwise a
    // non-manifold edge could look like a valid pair of border segments.
    let mut sides = Vec::with_capacity(3 * triangles.len());
    for (face, &[a, b, c]) in triangles.iter().enumerate() {
        for (i, j) in [(a, b), (b, c), (c, a)] {
            sides.push(([i.min(j), i.max(j)], face));
        }
    }
    sides.sort_unstable();
    let mut added = Vec::new();
    let mut redundant = Vec::new();
    for pair in sides.chunk_by(|a, b| a.0 == b.0) {
        let &[(edge, a), (_, b)] = pair else { continue };
        let (left, right) = (islands[a], islands[b]);
        if a == b || edge[0] == edge[1] || left == 0 || right == 0 || !(included(left) || included(right)) {
            continue;
        }
        // Even a single island can have a slit. Compare both endpoints
        // in model vertex order, independent of triangle winding.
        let endpoints = |face: usize| edge.map(|v| uvs[face][triangles[face].iter().position(|&p| p == v).unwrap()]);
        let marked = marks.binary_search(&edge).is_ok();
        if endpoints(a) != endpoints(b) {
            if !marked {
                added.push(edge);
            }
        } else if marked && included(left) && included(right) {
            redundant.push(edge);
        }
    }
    if added.is_empty() && redundant.is_empty() {
        return Err("No seam changes. All eligible UV borders are already marked.".into());
    }
    let retained = marks.iter().copied().filter(|edge| redundant.binary_search(edge).is_err()).collect();
    Ok((Plan { preserve: true, retained, redundant: redundant.len() }, added))
}

impl Editor {
    pub(crate) fn previewing_island_seams(&self) -> bool {
        self.uv_view.draft.as_ref().is_some_and(LayoutDraft::island_seams)
    }

    pub(super) fn apply_island_seams(&mut self, plan: Plan, mut added: Edges) -> bool {
        let piece = self.scene.active_mut();
        let original = piece.mesh.uv_seams();
        let kept = plan.marks(original);
        let removed = original.len() - kept.len();
        let count = added.len();
        if count + removed == 0 {
            return false;
        }
        added.extend_from_slice(kept);
        added.sort_unstable();
        if !piece.mesh.swap_uv_seams(&mut added) {
            self.status = "Could not update seam marks. The mesh is unchanged.".into();
            return false;
        }
        let step =
            oxy_history::Step::UvSeams { piece: piece.id, topology: piece.mesh.topology_version(), previous: added };
        self.history.record("Seams from Islands", step);
        self.status = format!("Seams from Islands · Added {count} · Removed {removed}");
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_view::tests::{frame, paint_editor, preview};
    use oxy_doc::format;

    fn strip() -> Mesh {
        let mut data = oxy_mesh::MeshData::default();
        for i in 0..4 {
            let p = glam::Vec3::X * i as f32;
            data.positions.extend([p, p + glam::Vec3::Y]);
        }
        for i in 0..3 {
            let v = i * 2;
            let p = Vec2::X * (i as f32 * 0.3);
            let x = Vec2::X * 0.2;
            let y = Vec2::Y * 0.2;
            data.triangles.extend([[v, v + 1, v + 2], [v + 1, v + 3, v + 2]]);
            data.uv.extend([[p, p + y, p + x], [p + y, p + x + y, p + x]]);
        }
        data.uv_pins = vec![1, 11];
        data.uv_seams = vec![[1, 2], [5, 6]];
        Mesh::from_data_in_order(data, Some(&[0, 1, 2, 3, 4, 5]))
    }

    #[test]
    fn selected_shell_keeps_pins_and_unrelated_marks_through_preview_history_and_reopen() {
        let mut ed = paint_editor(strip());
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        let before = ed.scene.active().mesh.to_data();
        let version = ed.scene.active().mesh.uv_version();
        let first = ed.uv_view.layout.as_ref().unwrap().islands[0];
        ed.uv_view.select_island(Some(first), Modify::Replace);
        preview(&mut ed, &ctx, LayoutRequest::IslandSeams(None));
        let draft = ed.uv_view.draft.as_ref().unwrap();
        assert_eq!(draft.proposed, [[2, 3], [4, 5]]);
        assert_eq!(draft.visible_marks(&before.uv_seams), before.uv_seams);
        ed.cancel_unwrap();
        assert_eq!(ed.scene.active().mesh.to_data(), before);
        assert_eq!(ed.uv_view.selected, [first]);

        for preserve in [true, false] {
            preview(&mut ed, &ctx, LayoutRequest::IslandSeams(Some(vec![first])));
            let draft = ed.uv_view.draft.as_mut().unwrap();
            assert_eq!(draft.proposed, [[2, 3]]);
            let DraftOperation::IslandSeams(plan) = &mut draft.operation else { panic!() };
            plan.preserve = preserve;
            assert_eq!(
                draft.visible_marks(&before.uv_seams),
                if preserve { &before.uv_seams[..] } else { &[[5, 6]][..] }
            );
            assert!(ed.apply_unwrap());
            let mut expected = before.clone();
            expected.uv_seams = if preserve { vec![[1, 2], [2, 3], [5, 6]] } else { vec![[2, 3], [5, 6]] };
            assert_eq!(ed.scene.active().mesh.to_data(), expected);
            assert_eq!(ed.uv_view.selected, [first]);
            let bytes = format::encode(&ed.scene.to_data());
            let reopened = format::decode(&bytes).unwrap();
            let saved = &reopened.pieces[0].mesh;
            assert_eq!(saved.uv_seams, expected.uv_seams);
            assert_eq!(saved.uv, expected.uv);
            assert_eq!(saved.uv_pins, expected.uv_pins);
            ed.undo_scene();
            assert_eq!(ed.scene.active().mesh.to_data(), before);
            ed.redo_scene();
            assert_eq!(ed.scene.active().mesh.to_data(), expected);
            ed.undo_scene();
            assert_eq!(ed.scene.active().mesh.uv_version(), version);
        }
    }

    #[test]
    fn single_endpoint_slit_inside_one_shell_skips_open_unmapped_and_nonmanifold_sides() {
        let mut faces = vec![[0, 1, 2], [0, 2, 3], [0, 3, 1]];
        let [o, x, y] = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let mut uv = vec![[o, x, y], [o, y, -x], [o, -x, -y]];
        let layout = Layout::build(faces.clone(), uv.clone());
        assert_eq!(layout.count, 1);
        let (_, added) = plan(&faces, &uv, &layout.islands, None, &[]).unwrap();
        assert_eq!(added, [[0, 1]]);
        assert!(plan(&faces, &uv, &layout.islands, None, &added).is_err());
        assert!(plan(&faces, &uv, &[1, 1, 0], None, &[]).is_err());
        faces.push([0, 1, 4]);
        uv.push([o, x, y]);
        assert!(plan(&faces, &uv, &[1, 1, 1, 0], None, &[]).is_err());
    }

    #[test]
    fn replacement_can_remove_marks_even_when_there_are_no_new_splits() {
        let mut ed = paint_editor(strip());
        let mut marks = vec![[1, 2], [2, 3], [4, 5], [5, 6]];
        assert!(ed.scene.active_mut().mesh.swap_uv_seams(&mut marks));
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        for preserve in [true, false] {
            preview(&mut ed, &ctx, LayoutRequest::IslandSeams(None));
            let draft = ed.uv_view.draft.as_mut().unwrap();
            assert!(draft.proposed.is_empty());
            let DraftOperation::IslandSeams(plan) = &mut draft.operation else { panic!() };
            assert!(plan.preserve);
            plan.preserve = preserve;
            assert_eq!(ed.apply_unwrap(), !preserve);
            assert_eq!(ed.can_undo(), !preserve);
        }
        assert_eq!(ed.scene.active().mesh.uv_seams(), [[2, 3], [4, 5]]);
    }

    #[test]
    fn stale_marks_invalidate_the_preview() {
        let mut ed = paint_editor(strip());
        let ctx = egui::Context::default();
        frame(&mut ed, &ctx);
        ed.uv_view.finish_pending_layout();
        preview(&mut ed, &ctx, LayoutRequest::IslandSeams(None));
        assert!(ed.scene.active_mut().mesh.set_uv_seam([3, 4], true));
        assert!(!ed.apply_unwrap());
        assert_eq!(ed.scene.active().mesh.uv_seams(), [[1, 2], [3, 4], [5, 6]]);
    }
}
