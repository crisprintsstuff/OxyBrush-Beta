//! Workspace-owned launchers for the commands in the built-in menus.

use crate::editor::Editor;
use crate::keymap::{Chord, KeyId, Keymap};
use crate::menu_model;
use crate::tips::Cmd;
use egui::{Id, Ui};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_ITEMS: usize = 80;
const MAX_DEPTH: usize = 4;
const MAX_NAME: usize = 32;

pub(crate) fn valid_command_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Entry {
    Menu {
        name: String,
        items: Vec<Entry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shortcut: Option<String>,
    },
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
        fn check(entries: &[Entry], remaining: &mut usize, depth: usize, shortcuts: &mut HashSet<Chord>) -> bool {
            entries.iter().all(|entry| {
                let Some(next) = remaining.checked_sub(1) else { return false };
                *remaining = next;
                match entry {
                    Entry::Menu { name, items, shortcut } => {
                        depth < MAX_DEPTH
                            && name.chars().count() <= MAX_NAME
                            && !name.chars().any(char::is_control)
                            && shortcut.as_ref().is_none_or(|key| {
                                key.len() <= 40
                                    && Chord::parse(key)
                                        .is_some_and(|chord| !reserved(chord) && shortcuts.insert(chord))
                            })
                            && check(items, remaining, depth + 1, shortcuts)
                    }
                    Entry::Command(id) => valid_command_id(id),
                }
            })
        }
        let mut remaining = MAX_ITEMS;
        if !check(&entries, &mut remaining, 0, &mut HashSet::new()) {
            return Err("Custom menus exceed the size or nesting limit");
        }
        Ok(entries)
    }

    pub(crate) fn menu_name(name: &str) -> &str {
        if name.trim().is_empty() { "Untitled menu" } else { name.trim() }
    }

    fn menu_depth(&self) -> usize {
        match self {
            Self::Menu { items, .. } => 1 + items.iter().map(Self::menu_depth).max().unwrap_or(0),
            Self::Command(_) => 0,
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::Menu { items, .. } => 1 + items.iter().map(Self::count).sum::<usize>(),
            Self::Command(_) => 1,
        }
    }
}

fn reserved(chord: Chord) -> bool {
    matches!(chord.key, KeyId::Tab | KeyId::Space | KeyId::Escape) && !chord.ctrl && !chord.shift && !chord.alt
}

fn matching_menu(entries: &[Entry], chord: Chord) -> Option<(&str, &[Entry])> {
    entries.iter().find_map(|entry| match entry {
        Entry::Menu { name, items, shortcut } => {
            if shortcut.as_deref().and_then(Chord::parse) == Some(chord) {
                Some((Entry::menu_name(name), items.as_slice()))
            } else {
                matching_menu(items, chord)
            }
        }
        Entry::Command(_) => None,
    })
}

#[derive(Clone, Copy)]
pub(crate) struct ShortcutCapture {
    id: Id,
    workspace: crate::workspace::Workspace,
    pub(crate) pressed: Option<Chord>,
}

#[derive(Clone, Copy)]
pub(crate) struct OpenMenu {
    chord: Chord,
    workspace: crate::workspace::Workspace,
    anchor: egui::Pos2,
}

pub(crate) fn open_shortcut(ed: &mut Editor, chord: Chord, ctx: &egui::Context) {
    if reserved(chord)
        || ed.workspace.addon().is_some()
        || ed.keymap.command_for(chord).is_some()
        || ed.keymap.brush_for(chord).is_some()
        || matching_menu(ed.workspace.custom_menus(), chord).is_none()
    {
        return;
    }
    if ed.open_custom_menu.is_some_and(|open| open.chord == chord && open.workspace == ed.workspace.selected) {
        ed.open_custom_menu = None;
        return;
    }
    let anchor = ctx.pointer_hover_pos().unwrap_or_else(|| ctx.content_rect().center());
    ed.open_custom_menu = Some(OpenMenu { chord, workspace: ed.workspace.selected, anchor });
}

pub(crate) fn shortcut_popup(ui: &mut Ui, ed: &mut Editor, action: &mut Option<crate::ui::UiAction>) {
    let Some(menu) = ed.open_custom_menu.take() else { return };
    if menu.workspace != ed.workspace.selected || ed.workspace.addon().is_some() {
        return;
    }
    let Some((name, items)) = matching_menu(ed.workspace.custom_menus(), menu.chord) else { return };
    let name = name.to_owned();
    let items = menu_model::custom_commands(ed, items);
    let ctx = ui.ctx().clone();
    let mut open = true;
    egui::Popup::new(ui.scope_id().with("custom_menu_shortcut"), ctx, menu.anchor, ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .open_bool(&mut open)
        .show(|ui| {
            ui.strong(name);
            if items.is_empty() {
                ui.label("No commands");
            }
            for item in items {
                crate::ui::draw_menu_node(ui, ed, item, action);
            }
        });
    if open {
        ed.open_custom_menu = Some(menu);
    }
}

struct ShortcutEditor<'a> {
    bindings: Vec<Chord>,
    capture: &'a mut Option<ShortcutCapture>,
    workspace: crate::workspace::Workspace,
    keymap: &'a Keymap,
    drew_capture: bool,
}

impl ShortcutEditor<'_> {
    fn draw(&mut self, ui: &mut Ui, shortcut: &mut Option<String>) {
        let id = ui.scope_id().with("menu_shortcut");
        let error = id.with("error");
        let current = shortcut.as_deref().and_then(Chord::parse);
        if let Some(capture) = *self.capture
            && capture.id == id
        {
            self.drew_capture = true;
            if let Some(chord) = capture.pressed {
                *self.capture = None;
                let conflict = if reserved(chord) {
                    Some("That key is reserved".into())
                } else if let Some(command) = self.keymap.command_for(chord) {
                    Some(format!("Already used by {}", crate::keymap::command_name(command)))
                } else if let Some(brush) = self.keymap.brush_for(chord) {
                    Some(format!("Already used by {}", brush.label()))
                } else if current != Some(chord) && self.bindings.contains(&chord) {
                    Some("Already used by another menu".into())
                } else {
                    *shortcut = Some(chord.token());
                    None
                };
                ui.data_mut(|data| data.insert_temp::<Option<String>>(error, conflict));
            } else {
                ui.label("Press a shortcut · Esc cancels");
                return;
            }
        }

        ui.horizontal(|ui| {
            let key = current.map(|chord| chord.label());
            if ui.button(key.as_deref().unwrap_or("Set shortcut…")).on_hover_text("Open this menu with a key").clicked()
            {
                *self.capture = Some(ShortcutCapture { id, workspace: self.workspace, pressed: None });
                self.drew_capture = true;
                ui.data_mut(|data| data.insert_temp::<Option<String>>(error, None));
            }
            if current.is_some() && ui.small_button("Clear shortcut").clicked() {
                *shortcut = None;
                ui.data_mut(|data| data.insert_temp::<Option<String>>(error, None));
            }
        });
        if let Some(message) = ui.data(|data| data.get_temp::<Option<String>>(error)).flatten() {
            ui.label(message);
        } else if current
            .is_some_and(|chord| self.keymap.command_for(chord).is_some() || self.keymap.brush_for(chord).is_some())
        {
            ui.label("This shortcut is in use in the keymap");
        }
    }
}

fn configured_shortcuts(entries: &[Entry], chords: &mut Vec<Chord>) {
    for entry in entries {
        if let Entry::Menu { items, shortcut, .. } = entry {
            chords.extend(shortcut.as_deref().and_then(Chord::parse));
            configured_shortcuts(items, chords);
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
    let mut bindings = Vec::new();
    configured_shortcuts(ed.workspace.custom_menus(), &mut bindings);
    if ed.custom_menu_key_capture.is_some_and(|capture| capture.workspace != workspace) {
        ed.custom_menu_key_capture = None;
    }
    let mut shortcuts = ShortcutEditor {
        bindings,
        capture: &mut ed.custom_menu_key_capture,
        workspace,
        keymap: &ed.keymap,
        drew_capture: false,
    };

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
                let mut edit = MenuEditor {
                    choices: &choices,
                    remaining: MAX_ITEMS - entries.iter().map(Entry::count).sum::<usize>(),
                    move_into: None,
                };
                edit.draw(ui, entries, &[], &mut shortcuts);
                if let Some((source, target)) = edit.move_into {
                    move_into_menu(entries, &source, target);
                }
            });
        },
    );
    if !open || !shortcuts.drew_capture {
        ed.custom_menu_key_capture = None;
    }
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

struct DragEntry {
    path: Vec<usize>,
    menu_depth: usize,
}

impl DragEntry {
    fn can_drop_into(&self, menu: &[usize]) -> bool {
        !menu.starts_with(&self.path) && menu.len() + self.menu_depth <= MAX_DEPTH
    }
}

fn menu_items<'a>(entries: &'a [Entry], path: &[usize]) -> Option<&'a [Entry]> {
    let Some((&index, tail)) = path.split_first() else { return Some(entries) };
    let Entry::Menu { items, .. } = entries.get(index)? else { return None };
    menu_items(items, tail)
}

fn menu_items_mut<'a>(entries: &'a mut Vec<Entry>, path: &[usize]) -> Option<&'a mut Vec<Entry>> {
    let Some((&index, tail)) = path.split_first() else { return Some(entries) };
    let Entry::Menu { items, .. } = entries.get_mut(index)? else { return None };
    menu_items_mut(items, tail)
}

fn move_into_menu(entries: &mut Vec<Entry>, source: &[usize], mut target: Vec<usize>) {
    let Some((&index, parent)) = source.split_last() else { return };
    let Some(entry) = menu_items(entries, parent).and_then(|list| list.get(index)) else { return };
    if target.is_empty()
        || target.starts_with(source)
        || target.len() + entry.menu_depth() > MAX_DEPTH
        || menu_items(entries, &target).is_none()
    {
        return;
    }

    let entry = menu_items_mut(entries, parent).unwrap().remove(index);
    // Removing a sibling shifts the target's path at that level.
    if target.starts_with(parent)
        && let Some(sibling) = target.get_mut(parent.len())
        && *sibling > index
    {
        *sibling -= 1;
    }
    menu_items_mut(entries, &target).unwrap().push(entry);
}

enum Change {
    Remove(usize),
    Move { from: usize, to: usize },
}

struct MenuEditor<'a> {
    choices: &'a [CommandChoice],
    remaining: usize,
    move_into: Option<(Vec<usize>, Vec<usize>)>,
}

impl MenuEditor<'_> {
    fn draw(&mut self, ui: &mut Ui, entries: &mut Vec<Entry>, parent: &[usize], shortcuts: &mut ShortcutEditor<'_>) {
        let depth = parent.len();
        let count = entries.len();
        let mut change = None;
        for (index, entry) in entries.iter_mut().enumerate() {
            let mut path = parent.to_vec();
            path.push(index);
            ui.push_id(index, |ui| {
                let row = ui.horizontal(|ui| {
                    let drag = DragEntry { path: path.clone(), menu_depth: entry.menu_depth() };
                    ui.dnd_drag_source(ui.scope_id().with("move"), drag, |ui| {
                        ui.label("⠿").on_hover_text("Drag to reorder or drop on another menu’s name");
                    });
                    if ui.add_enabled(index > 0, egui::Button::new("↑")).on_hover_text("Move earlier").clicked() {
                        change = Some(Change::Move { from: index, to: index - 1 });
                    }
                    if ui.add_enabled(index + 1 < count, egui::Button::new("↓")).on_hover_text("Move later").clicked()
                    {
                        change = Some(Change::Move { from: index, to: index + 1 });
                    }
                    if ui.small_button("×").on_hover_text("Remove entry").clicked() {
                        change = Some(Change::Remove(index));
                    }
                    match entry {
                        Entry::Menu { name, .. } => {
                            let target = ui
                                .add(
                                    egui::TextEdit::singleline(name)
                                        .desired_width(170.0)
                                        .char_limit(MAX_NAME)
                                        .hint_text("Menu name"),
                                )
                                .on_hover_text("Menu name. Drop a command or submenu here to move it inside.");
                            if target.dnd_hover_payload::<DragEntry>().is_some_and(|drag| drag.can_drop_into(&path)) {
                                ui.painter().rect_stroke(
                                    target.rect,
                                    4.0,
                                    ui.visuals().selection.stroke,
                                    egui::StrokeKind::Outside,
                                );
                                if let Some(drag) = target.dnd_release_payload::<DragEntry>() {
                                    self.move_into = Some((drag.path.clone(), path.clone()));
                                }
                            }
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
                    && let Some((&from, list)) = source.path.split_last()
                    && list == parent
                    && from < count
                {
                    change = Some(Change::Move { from, to: index });
                }
                if let Entry::Menu { items, shortcut, .. } = entry {
                    ui.collapsing("Menu contents", |ui| {
                        shortcuts.draw(ui, shortcut);
                        self.draw(ui, items, &path, shortcuts);
                    });
                }
            });
        }
        match change {
            Some(Change::Remove(index)) => {
                self.remaining += entries.remove(index).count();
            }
            Some(Change::Move { from, to }) => {
                let entry = entries.remove(from);
                entries.insert(to, entry);
            }
            None => {}
        }
        ui.horizontal(|ui| {
            let label = if depth == 0 { "New menu" } else { "New submenu" };
            if depth < MAX_DEPTH && ui.add_enabled(self.remaining != 0, egui::Button::new(label)).clicked() {
                entries.push(Entry::Menu { name: "Untitled menu".into(), items: Vec::new(), shortcut: None });
                self.remaining -= 1;
            }
            if depth > 0 && self.remaining > 0 {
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
                            for choice in self
                                .choices
                                .iter()
                                .filter(|choice| query.split_whitespace().all(|q| choice.search.contains(q)))
                            {
                                if ui.selectable_label(false, &choice.path).clicked() && self.remaining > 0 {
                                    entries.push(Entry::Command(choice.command.stable_id().into()));
                                    self.remaining -= 1;
                                    ui.close();
                                }
                            }
                        });
                    });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(name: &str, items: Vec<Entry>) -> Entry {
        Entry::Menu { name: name.into(), items, shortcut: None }
    }

    #[test]
    fn moving_submenu_keeps_commands_and_shortcut() {
        let command = Entry::Command(Cmd::Decimate.stable_id().into());
        let nested =
            Entry::Menu { name: "Cleanup".into(), items: vec![command.clone()], shortcut: Some("ctrl+shift+k".into()) };
        let mut entries = vec![nested.clone(), menu("Model", vec![menu("Tools", vec![])])];
        move_into_menu(&mut entries, &[0], vec![1, 0]);
        assert_eq!(menu_items(&entries, &[0, 0]), Some([nested].as_slice()));

        move_into_menu(&mut entries, &[0, 0, 0, 0], vec![0]);
        assert_eq!(menu_items(&entries, &[0]).unwrap().last(), Some(&command));
        let text = serde_json::to_string(&entries).unwrap();
        assert_eq!(Entry::parse(&text).unwrap(), entries);
    }

    #[test]
    fn moving_submenu_rejects_its_descendants_and_excessive_depth() {
        let mut entries = vec![
            menu("A", vec![menu("Child", vec![])]),
            menu("B", vec![menu("C", vec![menu("D", vec![menu("E", vec![])])])]),
        ];
        let before = entries.clone();
        move_into_menu(&mut entries, &[0], vec![0, 0]);
        move_into_menu(&mut entries, &[0], vec![1, 0, 0]);
        assert_eq!(entries, before);
    }
}
