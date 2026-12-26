//! Constrained packing is a preview. The quick pack buttons still apply directly.
use super::{LayoutAction, LayoutRequest, Ui, UvView, Vec2};
use oxy_topo::{
    unwrap::{PackOptions, pack_islands_with_options},
    uv_edit::UvEditError,
};

#[derive(Clone, Copy)]
pub(super) struct Summary {
    pub options: PackOptions,
    packed: usize,
    pinned: usize,
    rotated: usize,
    scale: f64,
}

impl Summary {
    pub(super) fn show(self, ui: &mut Ui) {
        let options = self.options;
        ui.small(format!(
            "{} packed · {} pinned skipped · {} px gap at {} × {}",
            self.packed, self.pinned, options.spacing_px, options.resolution, options.resolution
        ));
        let rotation = if options.lock_orientation {
            "Orientation locked".to_owned()
        } else {
            format!("{} rotated 90°", self.rotated)
        };
        let scale =
            if options.keep_scale { "Scale locked".to_owned() } else { format!("Scale {:.2}%", self.scale * 100.) };
        ui.small(format!("{rotation} · {scale}"));
    }
}

pub(super) fn preview(
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    pins: &[u32],
    options: PackOptions,
) -> Result<(Summary, Vec<[Vec2; 3]>), String> {
    let result = pack_islands_with_options(uvs, islands, selected, pins, options).map_err(|error| match error {
        UvEditError::PinConflict => "All requested shells have pins. Unpin a shell or change the selection.".to_owned(),
        UvEditError::PackFailed if options.keep_scale => {
            "No safe fit at the current scale. Reduce spacing, free up space or turn off Keep scale.".to_owned()
        }
        UvEditError::PackFailed => "No safe fit. Reduce spacing or free up space in the tile.".to_owned(),
        _ => error.to_string(),
    })?;
    let summary =
        Summary { options, packed: result.packed, pinned: result.pinned, rotated: result.rotated, scale: result.scale };
    Ok((summary, result.corners))
}

impl UvView {
    pub(super) fn pack_controls(&mut self, ui: &mut Ui, enabled: bool, shells: bool) -> Option<LayoutAction> {
        let button = ui
            .add_enabled(enabled, egui::Button::new("Advanced pack…").wrap_mode(egui::TextWrapMode::Extend))
            .on_hover_text("Preview shell spacing and placement. Pinned shells stay fixed.");
        if !button.enabled() {
            return None;
        }
        let mut action = None;
        egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            let options = &mut self.pack_options;
            egui::Grid::new("uv_pack_settings").num_columns(2).show(ui, |ui| {
                ui.label("Texture size");
                ui.add(egui::DragValue::new(&mut options.resolution).range(64..=16384).speed(16.).suffix(" px"))
                    .on_hover_text("Width and height of the square texture");
                ui.end_row();
                ui.label("Spacing");
                let max = (options.resolution - 1) / 2;
                ui.add(egui::DragValue::new(&mut options.spacing_px).range(0..=max).suffix(" px"))
                    .on_hover_text("Minimum gap between shells and at the tile border");
                ui.end_row();
            });
            ui.checkbox(&mut options.lock_orientation, "Lock orientation").on_hover_text("Prevent 90° turns");
            ui.checkbox(&mut options.keep_scale, "Keep scale")
                .on_hover_text("Keep texel density unchanged. Packing may fail if there is too little space.");
            ui.small("Pinned shells stay fixed.");
            ui.separator();
            for (label, selected) in [("Preview selected", true), ("Preview all", false)] {
                if ui
                    .add_enabled(!selected || shells, egui::Button::new(label))
                    .on_disabled_hover_text("Select one or more UV shells")
                    .clicked()
                {
                    action = Some(LayoutAction::Preview(LayoutRequest::Pack(
                        selected.then(|| self.selected.clone()),
                        Some(*options),
                    )));
                    ui.close();
                }
            }
        });
        action
    }
}
