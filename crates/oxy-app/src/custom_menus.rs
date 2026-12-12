//! Workspace-owned launchers for the commands in the built-in menus.

use crate::editor::Editor;
use crate::menu_model;
use crate::tips::Cmd;
use egui::{Id, Ui};
use serde::{Deserialize, Serialize};

const MAX_ITEMS: usize = 80;
const MAX_DEPTH: usize = 4;
const MAX_NAME: usize = 32;

pub(crate) fn valid_command_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Entry {
    Menu { name: String, items: Vec<Entry> },
    Command(String),
}

impl Entry {
    pub(crate) fn parse(text: &str) -> Result<Vec<Self>, &'static str> {
        // Also bound the settings entry, which does not go through the
        // workspace file reader.
        if text.len() > 15 * 1024 {
            return Err("Custom menus are too large");
        }
        let entries: Vec<Self> = serde_json::from_str(text).map_err(|_| "Invalid custom menus")?;
        if entries.iter().any(|entry| matches!(entry, Self::Command(_))) {
            return Err("Create a named menu to hold commands");
        }
        fn check(entries: &[Entry], remaining: &mut usize, depth: usize) -> bool {
            entries.iter().all(|entry| {
                let Some(next) = remaining.checked_sub(1) else { return false };
                *remaining = next;
                match entry {
                    Entry::Menu { name, items } => {
                        depth < MAX_DEPTH
                            && name.chars().count() <= MAX_NAME
                            && !name.chars().any(char::is_control)
                            && check(items, remaining, depth + 1)
                    }
                    Entry::Command(id) => valid_command_id(id),
                }
            })
        }
        let mut remaining = MAX_ITEMS;
        if !check(&entries, &mut remaining, 0) {
            return Err("Custom menus exceed the size or nesting limit");
        }
        Ok(entries)
    }

    pub(crate) fn menu_name(name: &str) -> &str {
        if name.trim().is_empty() { "Untitled menu" } else { name.trim() }
    }

    fn count(&self) -> usize {
        match self {
            Self::Menu { items, .. } => 1 + items.iter().map(Self::count).sum::<usize>(),
            Self::Command(_) => 1,
        }
    }
}

struct CommandChoice {
    command: Cmd,
    path: String,
    search: String,
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_custom_menus {
        return;
    }
    let mut open = true;
    let paths = menu_model::command_paths(ed);
    let mut choices: Vec<_> = paths
        .into_iter()
        .map(|(command, path)| CommandChoice {
            command,
            search: format!("{path} {}", command.label()).to_lowercase(),
            path,
        })
        .collect();
    choices.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.command.stable_id().cmp(b.command.stable_id())));
    let workspace = ed.workspace.selected;

    egui::Window::new("Custom menus").open(&mut open).default_pos(egui::pos2(18.0, 112.0)).default_width(435.0).show(
        ctx,
        |ui| {
            ui.label(format!("Workspace · {}", workspace.label()));
            egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                if ed.layout == crate::settings::UiLayout::Workspaces && ed.workspace.addon().is_none() {
                    ui.collapsing("Toolbar", |ui| edit_toolbar(ui, &mut ed.workspace, &choices));
                    ui.separator();
                }
                let entries = ed.workspace.custom_menus_mut();
                let mut remaining = MAX_ITEMS - entries.iter().map(Entry::count).sum::<usize>();
                edit_entries(ui, entries, &choices, &mut remaining, 0);
            });
        },
    );
    ed.show_custom_menus = open;
}

#[derive(Clone)]
struct ToolbarDrag {
    workspace: crate::workspace::Workspace,
    id: String,
}

fn edit_toolbar(ui: &mut Ui, layout: &mut crate::workspace::WorkspaceSettings, choices: &[CommandChoice]) {
    let pins = layout.toolbar().to_vec();
    for (index, id) in pins.iter().enumerate() {
        ui.push_id(id, |ui| {
            ui.horizontal(|ui| {
                let label = Cmd::from_stable_id(id).map_or(id.as_str(), |cmd| cmd.label());
                if ui.small_button("×").on_hover_text(format!("Remove {label} from toolbar")).clicked() {
                    layout.remove_toolbar_command(id);
                }
                if ui.add_enabled(index != 0, egui::Button::new("↑")).on_hover_text("Move earlier").clicked() {
                    layout.place_toolbar_command(id, index - 1);
                }
                if ui.add_enabled(index + 1 < pins.len(), egui::Button::new("↓")).on_hover_text("Move later").clicked()
                {
                    layout.place_toolbar_command(id, index + 1);
                }
                ui.label(label);
            })
        });
    }
    if pins.len() == crate::workspace::MAX_PINNED_COMMANDS {
        ui.label("Remove a button to pin another.");
        return;
    }

    let filter_id = ui.scope_id().with("toolbar_search");
    let mut filter = ui.data(|data| data.get_temp::<String>(filter_id)).unwrap_or_default();
    ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Find commands to pin"));
    ui.data_mut(|data| data.insert_temp(filter_id, filter.clone()));
    let query = filter.to_lowercase();
    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
        for choice in choices.iter().filter(|choice| query.split_whitespace().all(|q| choice.search.contains(q))) {
            let id = choice.command.stable_id();
            let pinned = pins.iter().any(|pin| pin == id);
            let response = ui
                .add_enabled(
                    !pinned,
                    egui::Button::selectable(pinned, &choice.path).sense(egui::Sense::click_and_drag()),
                )
                .on_hover_text("Click to pin or drag to the toolbar");
            if response.clicked() {
                layout.place_toolbar_command(id, pins.len());
            }
            if response.drag_started() {
                response.dnd_set_drag_payload(ToolbarDrag { workspace: layout.selected, id: id.into() });
            }
        }
    });
}

pub(crate) fn toolbar(ui: &mut Ui, ed: &mut Editor, action: &mut Option<crate::ui::UiAction>) {
    if ed.workspace.addon().is_some() || (ed.workspace.toolbar().is_empty() && !ed.show_custom_menus) {
        return;
    }
    egui::Panel::top("custom_toolbar").show(ui, |ui| {
        let items = menu_model::toolbar_items(ed);
        let pins = ed.workspace.toolbar().to_vec();
        let workspace = ed.workspace.selected;
        let (row, drop) = ui.dnd_drop_zone::<ToolbarDrag, _>(egui::Frame::new(), |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("⚙").on_hover_text("Edit the custom toolbar").clicked() {
                    ed.show_custom_menus = true;
                }
                if items.is_empty() {
                    ui.label("Pin commands here");
                }
                let mut destination = pins.len();
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, (id, item)) in pins.iter().zip(items).enumerate() {
                            ui.push_id(id, |ui| {
                                let response = ui.add_enabled(
                                    item.enabled,
                                    egui::Button::selectable(item.checked == Some(true), item.label)
                                        .sense(egui::Sense::click_and_drag()),
                                );
                                if response.contains_pointer() {
                                    destination = index;
                                }
                                if response.clicked()
                                    && let Some(next) = menu_model::activate(ed, ui.ctx(), item.id)
                                {
                                    *action = Some(next);
                                }
                                if response.drag_started() {
                                    response.dnd_set_drag_payload(ToolbarDrag { workspace, id: id.clone() });
                                }
                            });
                        }
                    })
                });
                destination
            })
            .inner
        });
        if let Some(drag) = drop
            && drag.workspace == ed.workspace.selected
        {
            ed.workspace.place_toolbar_command(&drag.id, row.inner);
        }
    });
}

#[derive(Clone, Copy)]
struct DragEntry {
    list: Id,
    index: usize,
}

enum Change {
    Remove(usize),
    Move { from: usize, to: usize },
}

fn edit_entries(ui: &mut Ui, entries: &mut Vec<Entry>, choices: &[CommandChoice], remaining: &mut usize, depth: usize) {
    let list = ui.scope_id().with("custom_menu_entries");
    let count = entries.len();
    let mut change = None;
    for (index, entry) in entries.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            let row = ui.horizontal(|ui| {
                ui.dnd_drag_source(ui.scope_id().with("move"), DragEntry { list, index }, |ui| {
                    ui.label("⠿").on_hover_text("Drag to reorder");
                });
                if ui.add_enabled(index > 0, egui::Button::new("↑")).on_hover_text("Move earlier").clicked() {
                    change = Some(Change::Move { from: index, to: index - 1 });
                }
                if ui.add_enabled(index + 1 < count, egui::Button::new("↓")).on_hover_text("Move later").clicked() {
                    change = Some(Change::Move { from: index, to: index + 1 });
                }
                if ui.small_button("×").on_hover_text("Remove entry").clicked() {
                    change = Some(Change::Remove(index));
                }
                match entry {
                    Entry::Menu { name, .. } => {
                        ui.add(
                            egui::TextEdit::singleline(name)
                                .desired_width(170.0)
                                .char_limit(MAX_NAME)
                                .hint_text("Menu name"),
                        )
                        .on_hover_text("Menu name");
                        name.retain(|ch| !ch.is_control());
                    }
                    Entry::Command(id) => {
                        let label = match Cmd::from_stable_id(id) {
                            Some(command) => command.label(),
                            None => id.as_str(),
                        };
                        ui.label(label);
                    }
                }
            });
            if let Some(source) = row.response.dnd_release_payload::<DragEntry>()
                && source.list == list
                && source.index < count
            {
                change = Some(Change::Move { from: source.index, to: index });
            }
            if let Entry::Menu { items, .. } = entry {
                ui.collapsing("Menu contents", |ui| edit_entries(ui, items, choices, remaining, depth + 1));
            }
        });
    }
    match change {
        Some(Change::Remove(index)) => {
            *remaining += entries.remove(index).count();
        }
        Some(Change::Move { from, to }) => {
            let entry = entries.remove(from);
            entries.insert(to, entry);
        }
        None => {}
    }
    ui.horizontal(|ui| {
        let label = if depth == 0 { "New menu" } else { "New submenu" };
        if depth < MAX_DEPTH && ui.add_enabled(*remaining != 0, egui::Button::new(label)).clicked() {
            entries.push(Entry::Menu { name: "Untitled menu".into(), items: Vec::new() });
            *remaining -= 1;
        }
        if depth > 0 && *remaining > 0 {
            egui::ComboBox::from_id_salt("add_command")
                .selected_text("Add command…")
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    let id = ui.scope_id().with("custom_command_filter");
                    let mut filter = ui.data(|data| data.get_temp::<String>(id)).unwrap_or_default();
                    ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Find command").desired_width(220.0));
                    ui.data_mut(|data| data.insert_temp(id, filter.clone()));
                    let query = filter.to_lowercase();
                    egui::ScrollArea::vertical().max_height(245.0).show(ui, |ui| {
                        for choice in
                            choices.iter().filter(|choice| query.split_whitespace().all(|q| choice.search.contains(q)))
                        {
                            if ui.selectable_label(false, &choice.path).clicked() && *remaining > 0 {
                                entries.push(Entry::Command(choice.command.stable_id().into()));
                                *remaining -= 1;
                                ui.close();
                            }
                        }
                    });
                });
        }
    });
}
