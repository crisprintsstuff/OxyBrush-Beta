use crate::editor::Editor;

#[derive(Clone, Copy)]
pub(crate) struct Draft {
    document: u64,
    target: u64,
    source: Option<u64>,
    levels: u32,
    transfer_color: bool,
    estimate_key: (u64, u64, oxy_mesh::multires::Scheme),
    first_level_triangles: usize,
}

fn estimate_key(ed: &Editor) -> (u64, u64, oxy_mesh::multires::Scheme) {
    let mesh = &ed.scene.active().mesh;
    (mesh.topology_version(), mesh.uv_version(), ed.level_scheme())
}

pub(crate) fn open(ed: &mut Editor) {
    if !ed.need_piece() || ed.job.is_some() {
        return;
    }
    let target = ed.scene.active().id;
    if !ed.scene.pieces.iter().any(|p| p.id != target && p.mesh.triangle_count() != 0) {
        ed.status = "Add a second piece to project onto".into();
        return;
    }
    ed.subdivide_project = Some(Draft {
        document: ed.active_doc().id,
        target,
        source: None,
        levels: 1,
        transfer_color: ed.project_detail_color,
        estimate_key: estimate_key(ed),
        first_level_triangles: ed.next_level_triangles(),
    });
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    let Some(mut draft) = ed.subdivide_project.take() else { return };
    if ed.active_doc().id != draft.document || ed.scene.try_active().is_none_or(|p| p.id != draft.target) {
        return;
    }
    let key = estimate_key(ed);
    if key != draft.estimate_key {
        draft.first_level_triangles = ed.next_level_triangles();
        draft.estimate_key = key;
    }
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    egui::Window::new("Subdivide and project").open(&mut open).resizable(false).show(ctx, |ui| {
        ui.label(format!("Target · {}", ed.scene.active().name));
        let sources = ed.scene.pieces.iter().filter(|p| p.id != draft.target && p.mesh.triangle_count() > 0);
        let source = sources.clone().find(|p| Some(p.id) == draft.source);
        let source_name = if draft.source.is_none() {
            "Other visible pieces"
        } else {
            source.map_or("Piece unavailable", |p| p.name.as_str())
        };
        egui::ComboBox::from_label("Source").selected_text(source_name).show_ui(ui, |ui| {
            ui.selectable_value(&mut draft.source, None, "Other visible pieces");
            for piece in sources.clone() {
                ui.selectable_value(&mut draft.source, Some(piece.id), &piece.name);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Levels to add");
            ui.add(egui::DragValue::new(&mut draft.levels).range(1..=5));
        });
        ui.checkbox(&mut draft.transfer_color, "Transfer vertex color");
        let triangles = draft.first_level_triangles.saturating_mul(4usize.pow(draft.levels - 1));
        ui.label(format!("{triangles} triangles at the top level"));
        let issue = if ed.scene.active().rig.is_some() {
            Some("Select an unrigged target piece.")
        } else if ed.multires_level().is_some_and(|(active, count)| active + 1 < count) {
            Some("Switch the target to its highest subdivision level.")
        } else if ed.max_triangles > 0 && triangles > ed.max_triangles {
            Some("Choose fewer levels to stay within the triangle limit.")
        } else if (draft.source.is_some() && source.is_none())
            || (draft.source.is_none() && !sources.clone().any(|p| p.visible))
        {
            Some("Choose a source piece or show a piece to project onto.")
        } else {
            None
        };
        if let Some(issue) = issue {
            ui.label(issue);
        }
        ui.horizontal(|ui| {
            apply = ui
                .add_enabled(issue.is_none() && ed.job.is_none(), egui::Button::new("Subdivide and project"))
                .clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if open && !cancel && !(apply && ed.start_subdivide_project(draft.levels, draft.source, draft.transfer_color)) {
        ed.subdivide_project = Some(draft);
    }
}
