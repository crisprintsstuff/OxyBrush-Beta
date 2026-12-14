//! Background Boolean previews over two editable scene pieces.
use crate::document::Document;
use crate::editor::{Editor, JobResult};
use oxy_doc::{Piece, Scene};
use oxy_mesh::Mesh;
use oxy_topo::{BooleanOp, RemeshError};
use std::sync::atomic::{AtomicU64, Ordering};

const JOB: &str = "Live Boolean preview";
const MAX_TRIANGLES: usize = 500_000;
static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    id: u64,
    topology: u64,
    edits: u64,
    faces: u64,
}

impl Source {
    fn capture(piece: &Piece) -> Self {
        Self {
            id: piece.id,
            topology: piece.mesh.topology_version(),
            edits: piece.mesh.edit_version(),
            faces: piece.mesh.face_version(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Inputs {
    sources: [Source; 2],
    op: BooleanOp,
    resolution: u32,
}

impl Inputs {
    fn same_operation(self, other: Self) -> bool {
        self.sources.map(|source| source.id) == other.sources.map(|source| source.id)
            && self.op == other.op
            && self.resolution == other.resolution
    }
}

pub(crate) struct Draft {
    id: u64,
    pieces: [u64; 2],
    op: BooleanOp,
    resolution: u32,
    show_result: bool,
    requested: Option<Inputs>,
    preview: Option<Preview>,
}

pub(crate) struct Preview {
    draft: u64,
    inputs: Inputs,
    result: Result<Option<Mesh>, String>,
}

fn eligible(piece: &Piece) -> bool {
    piece.visible && !piece.is_armature() && (1..=MAX_TRIANGLES).contains(&piece.mesh.triangle_count())
}

impl Draft {
    fn inputs(&self, scene: &Scene) -> Option<Inputs> {
        let [base, tool] = self.pieces;
        let (base, tool) = (scene.get(base)?, scene.get(tool)?);
        (base.id != tool.id && eligible(base) && eligible(tool)).then(|| Inputs {
            sources: [Source::capture(base), Source::capture(tool)],
            op: self.op,
            resolution: self.resolution,
        })
    }

    fn ready(&self, inputs: Option<Inputs>) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|preview| Some(preview.inputs) == inputs && matches!(preview.result, Ok(Some(_))))
    }
}

pub(crate) fn open(ed: &mut Editor) {
    if ed.live_boolean_draft.is_some() || ed.job_blocks_active() {
        return;
    }
    ed.pointer_up();
    ed.restore_light_pieces(None);
    let Some(base) = ed.scene.try_active().filter(|piece| eligible(piece)) else {
        ed.status = "Select a visible mesh with at most 500,000 triangles".into();
        return;
    };
    let is_tool = |piece: &&Piece| piece.id != base.id && eligible(piece);
    let Some(tool) = ed
        .boolean_with
        .and_then(|id| ed.scene.get(id))
        .filter(is_tool)
        .or_else(|| ed.scene.pieces.iter().find(is_tool))
    else {
        ed.status = "Live Boolean needs a second visible mesh with at most 500,000 triangles".into();
        return;
    };
    ed.live_boolean_draft = Some(Draft {
        id: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
        pieces: [base.id, tool.id],
        op: BooleanOp::Difference,
        resolution: 64,
        show_result: true,
        requested: None,
        preview: None,
    });
}

fn schedule(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let Some(draft) = &ed.live_boolean_draft else { return };
    let Some(inputs) = draft.inputs(&ed.scene) else { return };
    if draft.requested == Some(inputs) || draft.preview.as_ref().is_some_and(|preview| preview.inputs == inputs) {
        return;
    }
    let id = draft.id;
    let [base, tool] = inputs.sources.map(|source| ed.scene.get(source.id).unwrap().mesh.clone());
    ed.live_boolean_draft.as_mut().unwrap().requested = Some(inputs);
    ed.start_draft_job(JOB.into(), move || {
        let extent = base.bounds().union(&tool.bounds()).extent().max_element();
        let spacing = (extent / inputs.resolution as f32).max(1e-5);
        let result = match oxy_topo::boolean_mesh(&base, &tool, inputs.op, Some(spacing), 0.0) {
            Ok(mesh) => Ok(Some(mesh)),
            Err(RemeshError::NoSurface) => Ok(None),
            Err(RemeshError::NotClosed) => Err("Both operands must enclose a volume.".into()),
            Err(error) => Err(error.to_string()),
        };
        Ok(JobResult::LiveBooleanPreview(Box::new(Preview { draft: id, inputs, result })))
    });
}

pub(crate) fn finish(doc: &mut Document, preview: Preview) -> String {
    let Some(draft) = &mut doc.live_boolean_draft else { return "Live Boolean closed".into() };
    if draft.id != preview.draft {
        return "Live Boolean draft changed".into();
    }
    let current = draft.inputs(&doc.scene);
    if current != Some(preview.inputs) {
        draft.requested = None;
        // Show a recent result during continuous transforms. Bake still
        // checks every source version against the current operands.
        if current.is_some_and(|inputs| inputs.same_operation(preview.inputs)) && preview.result.is_ok() {
            draft.preview = Some(preview);
        }
        return "Updating Live Boolean".into();
    }
    let status = match &preview.result {
        Ok(Some(mesh)) => format!("Live Boolean ready ({} triangles)", mesh.triangle_count()),
        Ok(None) => "Live Boolean has no surface at this resolution".into(),
        Err(error) => format!("Live Boolean: {error}"),
    };
    draft.preview = Some(preview);
    status
}

pub(crate) fn viewport_pair(ed: &Editor) -> Option<[u64; 2]> {
    let draft = ed.live_boolean_draft.as_ref()?;
    if !draft.show_result
        || ed.sdf_draft.is_some()
        || ed.oxymorph_preview_pair().is_some()
        || ed.oxymorph_comparison().is_some()
        || ed.current_patch_preview().is_some()
        || ed.cloth_piece().is_some()
        || ed.tube.is_some()
        || ed.spheres.is_some()
        || ed.primitive_edit.is_some()
        || ed.svg_draft.is_some()
        || ed.decimate_draft.is_some()
        || ed.oxyremesh_draft.is_some()
        || ed.viewing_shot().is_some()
        || ed.insert_preview.is_some()
        || ed.extract_preview.is_some()
        || ed.curve.is_some()
    {
        return None;
    }
    let current = draft.inputs(&ed.scene)?;
    let preview = draft.preview.as_ref()?;
    // Keep the last result on screen while the same operands are moving.
    (current.same_operation(preview.inputs) && preview.result.is_ok()).then_some(draft.pieces)
}

pub(crate) fn preview_mesh(doc: &mut Document) -> Option<&mut Mesh> {
    doc.live_boolean_draft.as_mut()?.preview.as_mut()?.result.as_mut().ok()?.as_mut()
}

fn bake(ed: &mut Editor) {
    ed.pointer_up();
    ed.restore_light_pieces(None);
    let Some(draft) = &ed.live_boolean_draft else { return };
    if !draft.ready(draft.inputs(&ed.scene)) || ed.job_blocks_active() {
        return;
    }
    let Draft { pieces, preview, .. } = ed.live_boolean_draft.take().unwrap();
    let mesh = preview.unwrap().result.unwrap().unwrap();
    let name = ed.scene.unique_name("Live Boolean");
    let mut piece = Piece::new(name, mesh);
    piece.material.clone_from(&ed.scene.get(pieces[0]).unwrap().material);
    ed.add_piece_hiding_sources(piece, "Bake live Boolean", &pieces);
    ed.status = "Baked a new Boolean piece. Undo restores both operands.".into();
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if ed.live_boolean_draft.is_none() {
        return;
    }
    let mut open_window = true;
    let mut bake_result = false;
    let busy = ed.job_blocks_active();
    let calculating = ed.job.as_ref().is_some_and(|job| job.label == JOB);
    let doc = &mut ed.documents[ed.active_document];
    let draft = doc.live_boolean_draft.as_mut().unwrap();
    egui::Window::new("Live Boolean (Beta)").open(&mut open_window).show(ctx, |ui| {
        for (index, label) in [(0, "Base"), (1, "Tool")] {
            let other = draft.pieces[1 - index];
            let name = doc.scene.get(draft.pieces[index]).map_or("Choose a piece", |piece| piece.name.as_str());
            egui::ComboBox::from_id_salt(label).selected_text(format!("{label} · {name}")).show_ui(ui, |ui| {
                for piece in doc.scene.pieces.iter().filter(|p| eligible(p) && p.id != other) {
                    ui.selectable_value(&mut draft.pieces[index], piece.id, &piece.name);
                }
            });
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.op, BooleanOp::Difference, "Subtract");
            ui.selectable_value(&mut draft.op, BooleanOp::Union, "Union");
            ui.selectable_value(&mut draft.op, BooleanOp::Intersection, "Intersect");
            if ui.small_button("Swap").on_hover_text("Swap base and tool").clicked() {
                draft.pieces.swap(0, 1);
            }
        });
        ui.add(crate::widgets::Bar(egui::Slider::new(&mut draft.resolution, 24..=128).text("Resolution")));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.show_result, true, "Result");
            ui.selectable_value(&mut draft.show_result, false, "Operands");
        });
        if draft.show_result {
            ui.label("Select a piece in Pieces to move it. Switch to Operands to sculpt it.");
        }
        let inputs = draft.inputs(&doc.scene);
        if inputs.is_none() {
            ui.label("Choose two visible meshes with up to 500,000 triangles each.");
        } else if calculating {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Updating preview…");
            });
        } else if let Some(preview) = draft.preview.as_ref().filter(|preview| Some(preview.inputs) == inputs) {
            match &preview.result {
                Ok(Some(_)) => {}
                Ok(None) => {
                    ui.label("No surface at this resolution.");
                }
                Err(error) => {
                    ui.label(error);
                }
            }
        }
        bake_result = ui.add_enabled(!busy && draft.ready(inputs), egui::Button::new("Bake result")).clicked();
    });
    if !open_window {
        ed.live_boolean_draft = None;
    } else if bake_result {
        bake(ed);
    } else {
        schedule(ed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn move_tool(ed: &mut Editor, id: u64, x: f32) {
        let mesh = &mut ed.scene.get_mut(id).unwrap().mesh;
        for vertex in &mut mesh.positions {
            vertex.x += x;
        }
        mesh.update_after_move(&(0..mesh.vertex_count() as u32).collect::<Vec<_>>());
    }

    fn wait(ed: &mut Editor) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ed.poll_job() {
            assert!(Instant::now() < deadline, "Boolean preview timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn live_boolean_tracks_separate_operands_and_bakes_only_the_latest_result() {
        let mut ed = Editor::for_tests();
        let make = |name| Piece::new(name, oxy_mesh::primitives::cube(2, 1.0));
        ed.scene.pieces = vec![make("Base"), make("Tool")];
        ed.scene.set_active(0);
        let [base, tool] = [ed.scene.pieces[0].id, ed.scene.pieces[1].id];
        move_tool(&mut ed, tool, 0.4);
        let original_base = ed.scene.pieces[0].mesh.positions.clone();
        open(&mut ed);
        let draft = ed.live_boolean_draft.as_mut().unwrap();
        draft.op = BooleanOp::Intersection;
        draft.resolution = 32;
        schedule(&mut ed);
        move_tool(&mut ed, tool, 0.2);
        wait(&mut ed);
        assert_eq!(viewport_pair(&ed), Some([base, tool]), "show the last completed transform preview");
        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2, "an outdated background result cannot be baked");

        schedule(&mut ed);
        wait(&mut ed);
        assert_eq!(viewport_pair(&ed), Some([base, tool]), "{}", ed.status);
        let first = ed.preview_mesh_mut().unwrap().bounds();
        assert!(first.extent().x < 0.6);

        ed.scene.set_active(1);
        move_tool(&mut ed, tool, -0.2);
        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2, "an outdated preview cannot be baked");
        schedule(&mut ed);
        wait(&mut ed);
        let updated = ed.preview_mesh_mut().unwrap().bounds();
        assert!(updated.extent().x > first.extent().x + 0.1);
        let original_tool = ed.scene.pieces[1].mesh.positions.clone();

        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 3);
        assert_eq!(ed.scene.active().mesh.bounds().center(), updated.center());
        assert!(ed.scene.active().mesh.bounds().extent().abs_diff_eq(updated.extent(), 1e-6));
        assert!(!ed.scene.pieces[0].visible && !ed.scene.pieces[1].visible);
        assert_eq!(ed.scene.pieces[0].mesh.positions, original_base);
        assert_eq!(ed.scene.pieces[1].mesh.positions, original_tool);
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), 2);
        assert!(ed.scene.pieces.iter().all(|piece| piece.visible));

        ed.scene.set_active(0);
        move_tool(&mut ed, tool, 2.0);
        open(&mut ed);
        let draft = ed.live_boolean_draft.as_mut().unwrap();
        draft.op = BooleanOp::Intersection;
        draft.resolution = 32;
        schedule(&mut ed);
        wait(&mut ed);
        assert_eq!(viewport_pair(&ed), Some([base, tool]), "{}", ed.status);
        assert!(ed.preview_mesh_mut().is_none());
        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2, "no surface to bake");
    }
}
