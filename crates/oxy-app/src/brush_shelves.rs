//! Named brush shelves in desktop preferences (RFC 0049).

use crate::{editor::Editor, settings};
use egui::Ui;
use oxy_sculpt::BrushKind;

const MAX_SHELVES: usize = 16;
const MAX_PRESETS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Shelf {
    pub(crate) name: String,
    pub(crate) brushes: Vec<BrushKind>,
    pub(crate) presets: Vec<String>,
}

impl Shelf {
    fn label(&self) -> &str {
        match self.name.trim() {
            "" => "Untitled shelf",
            name => name,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Shelves {
    pub(crate) items: Vec<Shelf>,
    selected: Option<usize>,
}

type ShelfRecord = (String, String, Vec<String>);

impl Shelves {
    pub(crate) fn from_text(text: &str) -> Self {
        let Ok((selected, items)) = serde_json::from_str::<(Option<usize>, Vec<ShelfRecord>)>(text) else {
            return Self::default();
        };
        let items: Vec<_> = items
            .into_iter()
            .take(MAX_SHELVES)
            .map(|(name, brushes, presets)| Shelf {
                name: name.chars().filter(|c| !c.is_control()).take(40).collect(),
                brushes: settings::parse_brush_subset(&brushes),
                presets: presets.into_iter().take(MAX_PRESETS).collect(),
            })
            .collect();
        Self { selected: selected.filter(|i| *i < items.len()), items }
    }

    pub(crate) fn settings_line(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }
        let rows: Vec<_> = self
            .items
            .iter()
            .map(|shelf| {
                let brushes =
                    shelf.brushes.iter().map(|&brush| settings::brush_key(brush)).collect::<Vec<_>>().join(",");
                (&shelf.name, brushes, &shelf.presets)
            })
            .collect();
        let json = serde_json::to_string(&(self.selected, rows)).expect("serializable brush shelves");
        format!("brush_shelves = {json}\n")
    }

    pub(crate) fn active(&self) -> Option<&Shelf> {
        self.selected.and_then(|i| self.items.get(i))
    }

    pub(crate) fn rename_preset(&mut self, old: &str, new: &str) {
        for name in self.items.iter_mut().flat_map(|shelf| &mut shelf.presets) {
            if name == old {
                *name = new.to_owned();
            }
        }
    }

    pub(crate) fn remove_preset(&mut self, name: &str) {
        for shelf in &mut self.items {
            shelf.presets.retain(|item| item != name);
        }
    }

    fn create(&mut self, brushes: &[BrushKind], presets: &[String]) {
        if self.items.len() < MAX_SHELVES {
            self.selected = Some(self.items.len());
            self.items.push(Shelf {
                name: format!("Shelf {}", self.items.len() + 1),
                brushes: brushes.to_vec(),
                presets: presets.iter().take(MAX_PRESETS).cloned().collect(),
            });
        }
    }

    fn selector(&mut self, ui: &mut Ui) {
        egui::ComboBox::from_id_salt("brush_shelf_selector")
            .selected_text(self.active().map_or("Favorites + all brushes", Shelf::label))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.selected, None, "Favorites + all brushes");
                for (index, shelf) in self.items.iter().enumerate() {
                    ui.selectable_value(&mut self.selected, Some(index), shelf.label());
                }
            });
    }
}

pub(crate) fn controls(ui: &mut Ui, ed: &mut Editor) {
    if !ed.brush_shelves.items.is_empty() {
        ed.brush_shelves.selector(ui);
    }
    if ui.button("Manage brush shelves…").clicked() {
        ed.show_brush_shelves = true;
        ui.close();
    }
}

pub(crate) fn preset_tiles(ui: &mut Ui, ed: &mut Editor, names: &[String]) -> bool {
    let mut selected = None;
    ui.horizontal_wrapped(|ui| {
        for name in names {
            let Some(index) = ed.presets.iter().position(|preset| preset.name == *name) else { continue };
            let preset = &ed.presets[index];
            if ui.button(&preset.name).on_hover_text("Apply brush preset").clicked() {
                selected = Some(index);
            }
        }
    });
    if let Some(index) = selected {
        let preset = ed.presets[index].clone();
        ed.apply_preset(&preset);
        true
    } else {
        false
    }
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_brush_shelves {
        return;
    }
    let mut open = true;
    egui::Window::new("Brush shelves").open(&mut open).default_width(365.0).show(ctx, |ui| {
        let shelves = &mut ed.brush_shelves;
        ui.horizontal(|ui| {
            shelves.selector(ui);
            if ui.add_enabled(shelves.items.len() < MAX_SHELVES, egui::Button::new("New shelf")).clicked() {
                shelves.create(&ed.favorite_brushes, &ed.favorite_presets);
            }
        });
        let Some(index) = shelves.selected else { return };
        let shelf = &mut shelves.items[index];
        let deleted = ui
            .horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut shelf.name).hint_text("Shelf name").char_limit(40));
                ui.button("Delete shelf").clicked()
            })
            .inner;
        if deleted {
            shelves.items.remove(index);
            shelves.selected = None;
            return;
        }
        egui::ScrollArea::vertical().max_height(425.0).show(ui, |ui| {
            ui.collapsing("Brushes", |ui| {
                edit_list(ui, &mut shelf.brushes, |brush| brush.label());
                egui::ComboBox::from_id_salt("add_shelf_brush").selected_text("Add brush…").show_ui(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(230.0).show(ui, |ui| {
                        for brush in BrushKind::ALL {
                            if !shelf.brushes.contains(&brush) && ui.selectable_label(false, brush.label()).clicked() {
                                shelf.brushes.push(brush);
                                ui.close();
                            }
                        }
                    });
                });
            });
            ui.collapsing("Presets", |ui| {
                edit_list(ui, &mut shelf.presets, |name| name.as_str());
                if shelf.presets.len() < MAX_PRESETS {
                    egui::ComboBox::from_id_salt("add_shelf_preset").selected_text("Add preset…").show_ui(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(230.0).show(ui, |ui| {
                            for preset in &ed.presets {
                                if !shelf.presets.contains(&preset.name)
                                    && ui.selectable_label(false, &preset.name).clicked()
                                {
                                    shelf.presets.push(preset.name.clone());
                                    ui.close();
                                }
                            }
                        });
                    });
                }
            });
        });
    });
    ed.show_brush_shelves = open;
}

fn edit_list<T>(ui: &mut Ui, list: &mut Vec<T>, label: impl Fn(&T) -> &str) {
    let mut remove = None;
    let mut swap = None;
    for (i, item) in list.iter().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(i > 0, egui::Button::new("↑")).on_hover_text("Move earlier").clicked() {
                    swap = Some((i, i - 1));
                }
                if ui.add_enabled(i + 1 < list.len(), egui::Button::new("↓")).on_hover_text("Move later").clicked() {
                    swap = Some((i, i + 1));
                }
                if ui.small_button("×").on_hover_text("Remove entry").clicked() {
                    remove = Some(i);
                }
                ui.label(label(item));
            });
        });
    }
    if let Some(index) = remove {
        list.remove(index);
    } else if let Some((a, b)) = swap {
        list.swap(a, b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_shelves_keep_their_order_selection_and_presets_in_preferences() {
        let mut settings = settings::Settings { favorite_brushes: vec![BrushKind::Draw], ..Default::default() };
        let shelves = &mut settings.brush_shelves;
        shelves.create(&[BrushKind::Clay, BrushKind::Smooth], &["Fold".into(), "Crease".into()]);
        shelves.create(&[BrushKind::Grab], &["Fold".into()]);
        shelves.items[0].name = "Ébauche".into();
        shelves.rename_preset("Fold", "Fabric");
        shelves.remove_preset("Crease");
        let restored = settings::Settings::from_text(&settings.to_text());
        assert_eq!(restored.favorite_brushes, settings.favorite_brushes);
        assert_eq!(restored.brush_shelves, settings.brush_shelves);
        assert_eq!(restored.brush_shelves.active().unwrap().brushes, [BrushKind::Grab]);
        assert_eq!(restored.brush_shelves.items[0].presets, ["Fabric"]);
        assert!(settings::Settings::from_text("favorite_brushes = draw").brush_shelves.active().is_none());
    }
}
