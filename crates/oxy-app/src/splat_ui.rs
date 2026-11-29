//! Project controls for Gaussian scan references (RFC 0021).

use crate::editor::Editor;
use oxy_doc::splats::{SplatPlacement, SplatReference};
use oxy_history::Step;
use std::{io::Read, path::Path, sync::Arc};

const MAX_FILE_BYTES: u64 = 384 * 1024 * 1024;

pub(crate) fn load(path: &Path) -> Result<SplatReference, String> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Gaussian scan").to_owned();
    let file = std::fs::File::open(path).map_err(|err| format!("Could not open {name}. {err}"))?;
    let mut data = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data).map_err(|err| format!("Could not read {name}. {err}"))?;
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err("Gaussian PLY files can be up to 384 MiB.".into());
    }
    let points = oxy_io::read_splat_ply(&data)?;
    SplatReference::new(name, points).ok_or_else(|| "The file has no usable Gaussian splats.".into())
}

pub(crate) fn insert(ed: &mut Editor, doc_id: u64, splat: SplatReference) {
    let Some(doc) = ed.documents.iter_mut().find(|doc| doc.id == doc_id) else { return };
    let bounds = splat.world_bounds();
    let count = splat.points.len();
    let previous = doc.scene.splat_reference.replace(splat);
    doc.history.record("Import Gaussian scan", Step::SplatReference { previous });
    if doc.scene.pieces.is_empty() {
        doc.camera.frame(bounds);
    }
    ed.status = format!("Imported {count} Gaussian splats.");
}

fn draft_id(ed: &Editor) -> egui::Id {
    egui::Id::unique(("Gaussian scan placement", ed.id, ed.history.revision()))
}

fn placement(ctx: &egui::Context, ed: &Editor, splat: &SplatReference) -> SplatPlacement {
    if ed.show_references { ctx.data(|d| d.get_temp(draft_id(ed))).unwrap_or(splat.placement) } else { splat.placement }
}

pub(crate) fn view(ctx: &egui::Context, ed: &Editor) -> Option<oxy_render::SplatView> {
    let splat = ed.scene.splat_reference.as_ref()?;
    let p = placement(ctx, ed, splat);
    Some(oxy_render::SplatView {
        points: Arc::clone(&splat.points),
        source_center: splat.bounds.center(),
        center: splat.bounds.center() + p.offset,
        crop_half: splat.bounds.extent() * p.crop * 0.500_001,
        rotation: p.rotation(),
        scale: p.scale,
        opacity: if p.visible { p.opacity } else { 0.0 },
    })
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    let Some(splat) = &ed.scene.splat_reference else { return };
    let saved_placement = splat.placement;
    let id = draft_id(ed);
    let mut p = placement(ui.ctx(), ed, splat);
    let mut apply = false;
    let mut remove = false;
    let mut frame = false;
    egui::CollapsingHeader::new(&splat.name).id_salt("Gaussian scan").default_open(true).show(ui, |ui| {
        ui.label(format!("{} Gaussian splats", splat.points.len()));
        ui.horizontal(|ui| {
            ui.checkbox(&mut p.visible, "Visible");
            ui.add(egui::Slider::new(&mut p.opacity, 0.0..=1.0).text("Opacity"));
        });
        for (label, values, max) in
            [("Position", p.offset.as_mut(), 1e6), ("Rotation", p.rotation_degrees.as_mut(), 360.0)]
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(values) {
                    ui.add(egui::DragValue::new(value).speed(0.02).range(-max..=max).prefix(axis));
                }
            });
        }
        ui.add(egui::DragValue::new(&mut p.scale).speed(0.01).range(0.0001..=10_000.0).prefix("Scale "));
        ui.horizontal_wrapped(|ui| {
            ui.label("Crop");
            for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(p.crop.as_mut()) {
                ui.add(egui::DragValue::new(value).speed(0.01).range(0.0..=1.0).prefix(axis));
            }
        });
        ui.horizontal_wrapped(|ui| {
            frame = ui.button("Frame scan").clicked();
            apply = ui.add_enabled(p != saved_placement, egui::Button::new("Apply")).clicked();
            if ui.add_enabled(p != saved_placement, egui::Button::new("Cancel")).clicked() {
                p = saved_placement;
            }
            remove = ui.button("Remove").clicked();
        });
    });
    if remove {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
        let previous = ed.scene.splat_reference.take();
        ed.history.record("Remove Gaussian scan", Step::SplatReference { previous });
        return;
    }
    if !p.valid() {
        return;
    }
    if frame {
        let mut framed = splat.clone();
        framed.placement = p;
        ed.camera.frame(framed.world_bounds());
    }
    if apply {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
        let splat = ed.scene.splat_reference.as_mut().unwrap();
        let previous = std::mem::replace(&mut splat.placement, p);
        ed.history.record("Place Gaussian scan", Step::SplatPlacement { previous });
    } else if p != saved_placement {
        ui.ctx().data_mut(|d| d.insert_temp(id, p));
    } else {
        ui.ctx().data_mut(|d| d.remove::<SplatPlacement>(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_scan_is_added_to_its_origin_project_and_undoes() {
        use glam::{Quat, Vec3};
        use oxy_mesh::splat::Gaussian;
        let mut editor = Editor::default();
        let doc = editor.id;
        editor.add_tab("empty");
        let cloud = SplatReference::new(
            "Scan".into(),
            vec![Gaussian {
                center: Vec3::ZERO,
                radius: Vec3::ONE,
                rotation: Quat::IDENTITY,
                color: Vec3::ONE,
                opacity: 0.6,
            }],
        )
        .unwrap();
        insert(&mut editor, doc, cloud);
        assert!(editor.scene.splat_reference.is_none());
        editor.switch_tab(0);
        assert!(editor.scene.splat_reference.is_some());
        editor.undo();
        assert!(editor.scene.splat_reference.is_none());
    }
}
