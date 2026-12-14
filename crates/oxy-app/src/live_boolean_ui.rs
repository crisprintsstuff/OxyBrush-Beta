//! Saved Boolean operands and transient background previews.

use crate::document::Document;
use crate::editor::{Editor, JobResult};
use oxy_doc::live_boolean::{MAX_OPERATIONS, MAX_RESOLUTION, MIN_RESOLUTION, Operation, Setup, Tool};
use oxy_doc::{Piece, Scene};
use oxy_history::Step;
use oxy_mesh::Mesh;
use oxy_topo::remesh::BooleanStackCache;
use oxy_topo::{BooleanOp, RemeshError};
use std::collections::HashMap;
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

#[derive(Clone, PartialEq, Eq)]
struct Inputs {
    setup: Setup<u64>,
    base: Source,
    tools: Vec<Source>,
}

impl Inputs {
    fn capture(scene: &Scene, setup: &Setup<u64>) -> Option<Self> {
        let base = source(scene, setup.base)?;
        if setup.tools.is_empty() || setup.tools.len() > MAX_OPERATIONS {
            return None;
        }
        let tools = setup
            .tools
            .iter()
            .map(|tool| {
                let piece = source(scene, tool.piece)?;
                (piece.id != base.id).then(|| Source::capture(piece))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { setup: setup.clone(), base: Source::capture(base), tools })
    }

    fn matches(&self, scene: &Scene, setup: &Setup<u64>) -> bool {
        let unchanged = |old: &Source| source(scene, Some(old.id)).is_some_and(|piece| Source::capture(piece) == *old);
        &self.setup == setup && unchanged(&self.base) && self.tools.iter().all(unchanged)
    }
}

pub(crate) struct Draft {
    id: u64,
    show_result: bool,
    requested: Option<Inputs>,
    preview: Option<Preview>,
    fields: BooleanStackCache<Source>,
}

impl Draft {
    fn new() -> Self {
        Self {
            id: NEXT_DRAFT.fetch_add(1, Ordering::Relaxed),
            show_result: true,
            requested: None,
            preview: None,
            fields: BooleanStackCache::default(),
        }
    }
}

pub(crate) struct Preview {
    draft: u64,
    inputs: Inputs,
    result: Result<Option<Mesh>, String>,
    fields: BooleanStackCache<Source>,
}

fn eligible(piece: &Piece) -> bool {
    piece.visible && !piece.is_armature() && (1..=MAX_TRIANGLES).contains(&piece.mesh.triangle_count())
}

fn source(scene: &Scene, id: Option<u64>) -> Option<&Piece> {
    scene.get(id?).filter(|piece| eligible(piece))
}

pub(crate) fn restore(ed: &mut Editor) {
    ed.live_boolean_draft = ed.scene.live_boolean.as_ref().map(|_| Draft::new());
}

fn change_setup(ed: &mut Editor, setup: Option<Setup<u64>>, label: &str) {
    ed.pointer_up();
    let previous = std::mem::replace(&mut ed.scene.live_boolean, setup);
    ed.history.record(label, Step::LiveBoolean { previous });
}

pub(crate) fn open(ed: &mut Editor) {
    if ed.live_boolean_draft.is_some() || ed.job_blocks_active() {
        return;
    }
    if ed.scene.live_boolean.is_some() {
        restore(ed);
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
    let setup = Setup {
        base: Some(base.id),
        resolution: 64,
        tools: vec![Tool { piece: Some(tool.id), operation: Operation::Difference }],
    };
    change_setup(ed, Some(setup), "Create Live Boolean");
    restore(ed);
}

fn schedule(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        return;
    }
    let Some(draft) = &ed.live_boolean_draft else { return };
    let Some(setup) = &ed.scene.live_boolean else { return };
    if draft.requested.as_ref().is_some_and(|inputs| inputs.matches(&ed.scene, setup))
        || draft.preview.as_ref().is_some_and(|p| p.inputs.matches(&ed.scene, setup))
    {
        return;
    }
    let Some(inputs) = Inputs::capture(&ed.scene, setup) else { return };
    let id = draft.id;
    let base = ed.scene.get(inputs.base.id).unwrap().mesh.clone();
    let mut tools = HashMap::new();
    for source in &inputs.tools {
        tools.entry(source.id).or_insert_with(|| ed.scene.get(source.id).unwrap().mesh.clone());
    }
    let draft = ed.live_boolean_draft.as_mut().unwrap();
    draft.requested = Some(inputs.clone());
    let mut fields = std::mem::take(&mut draft.fields);
    ed.start_draft_job(JOB.into(), move || {
        let operations: Vec<_> = inputs
            .setup
            .tools
            .iter()
            .zip(&inputs.tools)
            .map(|(tool, source)| {
                let operation = match tool.operation {
                    Operation::Difference => BooleanOp::Difference,
                    Operation::Union => BooleanOp::Union,
                    Operation::Intersection => BooleanOp::Intersection,
                };
                ((*source, &tools[&source.id]), operation)
            })
            .collect();
        let result = match fields.evaluate((inputs.base, &base), &operations, inputs.setup.resolution) {
            Ok(mesh) => Ok(Some(mesh)),
            Err(RemeshError::NoSurface) => Ok(None),
            Err(RemeshError::NotClosed) => Err("All operands must enclose a volume.".into()),
            Err(error) => Err(error.to_string()),
        };
        Ok(JobResult::LiveBooleanPreview(Box::new(Preview { draft: id, inputs, result, fields })))
    });
}

pub(crate) fn finish(doc: &mut Document, mut preview: Preview) -> String {
    let Some(draft) = &mut doc.live_boolean_draft else { return "Live Boolean closed".into() };
    if draft.id != preview.draft {
        return "Live Boolean draft changed".into();
    }
    // A completed job can supply unchanged fields even when its mesh is
    // already stale. The next job checks the lattice and each field's key.
    draft.fields = std::mem::take(&mut preview.fields);
    let current = doc.scene.live_boolean.as_ref().and_then(|setup| Inputs::capture(&doc.scene, setup));
    if current.as_ref() != Some(&preview.inputs) {
        draft.requested = None;
        // A recent result can stay visible during a transform. Bake checks
        // the versions of all operands as well as the full operation order.
        if current.is_some_and(|inputs| inputs.setup == preview.inputs.setup) && preview.result.is_ok() {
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

pub(crate) fn viewport_setup(ed: &Editor) -> Option<&Setup<u64>> {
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
    let setup = ed.scene.live_boolean.as_ref()?;
    let preview = draft.preview.as_ref()?;
    (setup == &preview.inputs.setup
        && preview.result.is_ok()
        && source(&ed.scene, setup.base).is_some()
        && setup.tools.iter().all(|tool| source(&ed.scene, tool.piece).is_some()))
    .then_some(setup)
}

pub(crate) fn preview_mesh(doc: &mut Document) -> Option<&mut Mesh> {
    doc.live_boolean_draft.as_mut()?.preview.as_mut()?.result.as_mut().ok()?.as_mut()
}

fn bake(ed: &mut Editor) {
    ed.pointer_up();
    ed.restore_light_pieces(None);
    let (Some(draft), Some(setup)) = (&ed.live_boolean_draft, &ed.scene.live_boolean) else { return };
    let inputs = Inputs::capture(&ed.scene, setup);
    let Some(inputs) = inputs else { return };
    if ed.job_blocks_active()
        || !draft
            .preview
            .as_ref()
            .is_some_and(|preview| preview.inputs == inputs && matches!(preview.result, Ok(Some(_))))
    {
        return;
    }
    let sources: Vec<u64> = std::iter::once(inputs.base.id).chain(inputs.tools.iter().map(|piece| piece.id)).collect();
    let draft = ed.live_boolean_draft.take().unwrap();
    let mesh = draft.preview.unwrap().result.unwrap().unwrap();
    let name = ed.scene.unique_name("Live Boolean");
    let mut piece = Piece::new(name, mesh);
    piece.material.clone_from(&ed.scene.get(inputs.base.id).unwrap().material);
    let mut steps = ed.insert_piece_hiding_sources(piece, &sources);
    steps.push(Step::LiveBoolean { previous: ed.scene.live_boolean.take() });
    ed.history.record_compound("Bake live Boolean", steps);
    ed.status = "Baked a new Boolean piece. Undo restores the setup and operands.".into();
}

fn choose_piece(ui: &mut egui::Ui, scene: &Scene, selected: &mut Option<u64>, allow: impl Fn(u64) -> bool) {
    let name = selected.and_then(|id| scene.get(id)).map_or("Choose a piece", |piece| piece.name.as_str());
    egui::ComboBox::from_id_salt("piece").selected_text(name).show_ui(ui, |ui| {
        for piece in scene.pieces.iter().filter(|piece| eligible(piece) && allow(piece.id)) {
            ui.selectable_value(selected, Some(piece.id), &piece.name);
        }
    });
}

fn operation_label(op: Operation) -> &'static str {
    match op {
        Operation::Difference => "Subtract",
        Operation::Union => "Union",
        Operation::Intersection => "Intersect",
    }
}

fn edit_stack(ui: &mut egui::Ui, scene: &Scene, setup: &mut Setup<u64>) {
    ui.push_id("base", |ui| {
        ui.horizontal(|ui| {
            ui.label("Base");
            choose_piece(ui, scene, &mut setup.base, |id| setup.tools.iter().all(|tool| tool.piece != Some(id)));
            if let [tool] = &mut setup.tools[..]
                && ui.small_button("Swap").on_hover_text("Swap base and tool").clicked()
            {
                std::mem::swap(&mut setup.base, &mut tool.piece);
            }
        });
    });
    let mut remove = None;
    let mut move_to = None;
    let count = setup.tools.len();
    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        for (index, tool) in setup.tools.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("operation").selected_text(operation_label(tool.operation)).show_ui(
                        ui,
                        |ui| {
                            for op in [Operation::Difference, Operation::Union, Operation::Intersection] {
                                ui.selectable_value(&mut tool.operation, op, operation_label(op));
                            }
                        },
                    );
                    choose_piece(ui, scene, &mut tool.piece, |id| setup.base != Some(id));
                    if ui.add_enabled(index > 0, egui::Button::new("↑")).on_hover_text("Move operation up").clicked()
                    {
                        move_to = Some((index, index - 1));
                    }
                    if ui
                        .add_enabled(index + 1 < count, egui::Button::new("↓"))
                        .on_hover_text("Move operation down")
                        .clicked()
                    {
                        move_to = Some((index, index + 1));
                    }
                    if ui.small_button("×").on_hover_text("Remove operation").clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
    });
    if let Some(index) = remove {
        setup.tools.remove(index);
    } else if let Some((from, to)) = move_to {
        setup.tools.swap(from, to);
    }

    let mut candidates = scene.pieces.iter().filter(|piece| Some(piece.id) != setup.base && eligible(piece));
    let next = candidates
        .clone()
        .find(|piece| setup.tools.iter().all(|tool| tool.piece != Some(piece.id)))
        .or_else(|| candidates.next());
    if ui.add_enabled(count < MAX_OPERATIONS && next.is_some(), egui::Button::new("Add operation")).clicked() {
        setup.tools.push(Tool { piece: next.map(|piece| piece.id), operation: Operation::Difference });
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if ed.live_boolean_draft.is_none() {
        return;
    }
    let Some(mut setup) = ed.scene.live_boolean.clone() else {
        ed.live_boolean_draft = None;
        return;
    };
    let mut open_window = true;
    let mut bake_result = false;
    let mut clear = false;
    let busy = ed.job_blocks_active();
    let calculating = ed.job.as_ref().is_some_and(|job| job.label == JOB);
    let doc = &mut ed.documents[ed.active_document];
    let draft = doc.live_boolean_draft.as_mut().unwrap();
    egui::Window::new("Live Boolean (Beta)").open(&mut open_window).show(ctx, |ui| {
        edit_stack(ui, &doc.scene, &mut setup);
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut setup.resolution, MIN_RESOLUTION..=MAX_RESOLUTION).text("Resolution"),
        ));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.show_result, true, "Result");
            ui.selectable_value(&mut draft.show_result, false, "Operands");
        });
        let current = draft.preview.as_ref().filter(|p| p.inputs.matches(&doc.scene, &setup));
        if setup.tools.is_empty() {
            ui.label("Add an operation to preview the result.");
        } else if source(&doc.scene, setup.base).is_none()
            || setup.tools.iter().any(|tool| source(&doc.scene, tool.piece).is_none())
        {
            ui.label("Choose visible operands with up to 500,000 triangles each.");
        } else if calculating {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Updating preview…");
            });
        } else if let Some(preview) = current {
            match &preview.result {
                Ok(Some(_)) => {
                    if draft.show_result {
                        ui.label("Select a piece in Pieces to move it. Switch to Operands to sculpt it.");
                    }
                }
                Ok(None) => {
                    ui.label("No surface at this resolution.");
                }
                Err(error) => {
                    ui.label(error);
                }
            }
        }
        ui.horizontal(|ui| {
            bake_result = ui
                .add_enabled(
                    !busy && current.is_some_and(|preview| matches!(preview.result, Ok(Some(_)))),
                    egui::Button::new("Bake result"),
                )
                .clicked();
            clear = ui.button("Clear setup").clicked();
        });
    });
    if clear {
        change_setup(ed, None, "Clear Live Boolean");
        ed.live_boolean_draft = None;
        return;
    }
    if ed.scene.live_boolean.as_ref() != Some(&setup) {
        change_setup(ed, Some(setup), "Edit Live Boolean");
    }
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
        let setup = ed.scene.live_boolean.as_mut().unwrap();
        setup.tools[0].operation = Operation::Intersection;
        setup.resolution = 32;
        schedule(&mut ed);
        move_tool(&mut ed, tool, 0.2);
        wait(&mut ed);
        assert_eq!(
            viewport_setup(&ed).and_then(|setup| setup.base),
            Some(base),
            "show the last completed transform preview"
        );
        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2, "an outdated background result cannot be baked");

        schedule(&mut ed);
        wait(&mut ed);
        assert_eq!(viewport_setup(&ed).and_then(|setup| setup.base), Some(base), "{}", ed.status);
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
        assert_eq!(ed.scene.live_boolean.as_ref().unwrap().tools[0].piece, Some(tool));

        ed.scene.set_active(0);
        move_tool(&mut ed, tool, 2.0);
        open(&mut ed);
        let setup = ed.scene.live_boolean.as_mut().unwrap();
        setup.tools[0].operation = Operation::Intersection;
        setup.resolution = 32;
        schedule(&mut ed);
        wait(&mut ed);
        assert_eq!(viewport_setup(&ed).and_then(|setup| setup.base), Some(base), "{}", ed.status);
        assert!(ed.preview_mesh_mut().is_none());
        bake(&mut ed);
        assert_eq!(ed.scene.pieces.len(), 2, "no surface to bake");
    }

    #[test]
    fn saved_stack_reopens_recomputes_and_uses_the_current_order() {
        let mut ed = Editor::for_tests();
        let make = |name| Piece::new(name, oxy_mesh::primitives::cube(2, 1.0));
        ed.scene.pieces = vec![make("Base"), make("Outside"), make("New solid")];
        ed.scene.set_active(0);
        let base = ed.scene.pieces[0].id;
        let outside = ed.scene.pieces[1].id;
        let solid = ed.scene.pieces[2].id;
        move_tool(&mut ed, outside, 2.0);
        move_tool(&mut ed, solid, -2.0);
        open(&mut ed);
        change_setup(
            &mut ed,
            Some(Setup {
                base: Some(base),
                resolution: 48,
                tools: vec![
                    Tool { piece: Some(outside), operation: Operation::Intersection },
                    Tool { piece: Some(solid), operation: Operation::Union },
                ],
            }),
            "Edit Live Boolean",
        );
        assert!(ed.is_modified());

        // Closing the panel before saving keeps the real project setup.
        ed.live_boolean_draft = None;
        ed.scene.pieces.swap(0, 2);
        let path = std::env::temp_dir().join(format!("oxy-live-boolean-stack-{}.oxb", std::process::id()));
        let expected = ed.scene_data().live_boolean.unwrap();
        assert!(ed.save(&path), "{}", ed.status);
        let mut reopened = Editor::for_tests();
        assert!(reopened.open_project(&path), "{}", reopened.status);
        std::fs::remove_file(path).unwrap();
        assert!(!reopened.is_modified());
        assert_eq!(reopened.scene_data().live_boolean, Some(expected));
        assert!(reopened.live_boolean_draft.is_some(), "reopen the saved window");
        assert!(reopened.preview_mesh_mut().is_none(), "preview must be rebuilt");

        schedule(&mut reopened);
        wait(&mut reopened);
        let result = reopened.preview_mesh_mut().expect("later union restores an empty intermediate");
        assert!(result.bounds().center().x < -1.8);
        let before = reopened.scene.live_boolean.clone().unwrap();
        let mut reversed = before.clone();
        reversed.tools.swap(0, 1);
        change_setup(&mut reopened, Some(reversed), "Edit Live Boolean");
        bake(&mut reopened);
        assert_eq!(reopened.scene.pieces.len(), 3, "changed operation order invalidates the bake");
        schedule(&mut reopened);
        wait(&mut reopened);
        assert!(viewport_setup(&reopened).is_some());
        assert!(reopened.preview_mesh_mut().is_none(), "intersection now runs last");

        reopened.undo();
        assert_eq!(reopened.scene.live_boolean.as_ref(), Some(&before));
        schedule(&mut reopened);
        wait(&mut reopened);
        bake(&mut reopened);
        assert_eq!(reopened.scene.pieces.len(), 4);
        assert!(reopened.scene.pieces[..3].iter().all(|piece| !piece.visible));
        assert!(reopened.scene.live_boolean.is_none());
        reopened.undo();
        assert_eq!(reopened.scene.live_boolean, Some(before));
        assert!(reopened.scene.pieces.iter().all(|piece| piece.visible));
    }
}
