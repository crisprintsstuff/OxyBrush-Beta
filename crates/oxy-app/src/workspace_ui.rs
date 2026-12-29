//! The desktop workspace bar and individually movable panels.

use super::*;
use crate::workspace::{BASE_LAYOUT_NAME, Dock, Panel, Workspace};
use egui::{Align2, DragAndDrop, Id, LayerId, Order, Rect, Sense, StrokeKind};

pub(super) fn find_command(ui: &mut Ui, ed: &mut Editor, reserve: f32) -> bool {
    let width = command_width(ui.available_width() - reserve);
    if width == 0.0 {
        return false;
    }
    let compact = width < 176.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), Sense::click());
    let label = "Find command";
    let style = ui.visuals();
    let hot = response.hovered() || response.has_focus();
    let ink = if hot { style.text_color() } else { style.weak_text_color() };
    let fill = if hot { style.widgets.hovered.weak_bg_fill } else { style.faint_bg_color };
    let border = if hot { style.selection.stroke.color } else { style.window_stroke.color };
    let painter = ui.painter();
    painter.rect(rect, widgets::rounding(4.0), fill, EStroke::new(1.0, border), StrokeKind::Inside);
    let icon_center = if compact { rect.center() } else { rect.left_center() + egui::vec2(14.0, 0.0) };
    widgets::paint_icon(painter, Rect::from_center_size(icon_center, egui::Vec2::splat(16.0)), Icon::Zoom, ink);
    if !compact {
        let text_at = rect.left_center() + egui::vec2(27.0, 0.0);
        let label_rect =
            painter.text(text_at, Align2::LEFT_CENTER, label, egui::TextStyle::Button.resolve(ui.style()), ink);
        let shortcut = Cmd::Palette.shortcut_in(&ed.keymap);
        let hint =
            painter.layout_no_wrap(shortcut, egui::TextStyle::Small.resolve(ui.style()), style.weak_text_color());
        let hint_x = rect.right() - 8.0 - hint.size().x;
        if hint_x > label_rect.right() + 8.0 {
            painter.galley(egui::pos2(hint_x, rect.center().y - hint.size().y * 0.5), hint, style.weak_text_color());
        }
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if tips::hover(response, Cmd::Palette.tip_in(&ed.keymap)).clicked() {
        ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything).below(rect));
    }
    true
}

fn command_width(available: f32) -> f32 {
    if available >= 176.0 {
        available.min(228.0)
    } else if available >= 28.0 {
        28.0
    } else {
        0.0
    }
}

fn tab_button(ui: &mut Ui, label: &str, active: bool, sense: Sense) -> egui::Response {
    let label_text = RichText::new(label);
    let label_text = if active { label_text.strong() } else { label_text.weak() };
    let mut button = egui::Button::new(label_text).frame(active).min_size(egui::vec2(0.0, 25.0)).sense(sense);
    if active {
        button = button.fill(ui.visuals().window_fill).stroke(egui::Stroke::NONE);
    }
    let tab = ui.add(button);
    tab.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, label));
    if active {
        let rect = tab.rect.shrink(2.0);
        let accent = ui.visuals().selection.stroke.color;
        ui.painter().hline(rect.x_range(), rect.bottom(), EStroke::new(2.0, accent));
    }
    tab
}

/// Project navigation on the left and workflow navigation on the right.
/// Returns whether the top Stroke Controls dock can share the tool row.
pub(super) fn toolbar(ui: &mut Ui, ed: &mut Editor, show_search: bool) -> bool {
    if !ed.wasm_loaded {
        ed.load_wasm_plugins();
    }
    let frame = egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(6, 2));
    egui::Panel::top("workspaces_toolbar").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(WORKFLOW_HEIGHT);
            history_controls(ui, ed);
            ui.separator();
            mirror_controls(ui, ed);
            ui.separator();
            let has_overflow_menu = ed.documents.len() > 1;
            let project_room = if has_overflow_menu { 152.0 } else { 116.0 };
            let full_tabs = workflow_tabs_width(ui, ed);
            let tab_room = ui.available_width() - project_room;
            let compact = full_tabs + 1.0 > tab_room;
            let tab_width = if compact { tab_room.clamp(90.0, 144.0) } else { full_tabs + 1.0 };
            let spacing = ui.spacing().item_spacing.x;
            let search = if show_search { command_width(tab_room - tab_width - spacing) } else { 0.0 };
            let search_room = if search > 0.0 { search + spacing } else { 0.0 };
            let tabs_left = ui.max_rect().right() - tab_width - search_room;
            let width = (tabs_left - ui.next_widget_position().x - spacing).max(36.0);
            let reserved = if has_overflow_menu { 92.0 } else { 30.0 };
            ui.scope(|ui| tab_strip(ui, ed, (width - reserved).max(24.0), true));
            ui.add_space((tabs_left - ui.next_widget_position().x).max(0.0));
            ui.allocate_ui_with_layout(
                egui::vec2(tab_width, WORKFLOW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    workflow_tabs(ui, ed, compact);
                    ui.set_min_width(tab_width);
                },
            );
            if search > 0.0 {
                find_command(ui, ed, 0.0);
            }
        });
    });

    let inline = ed.show_panels
        && ed.workspace.is_open(Panel::StrokeControls)
        && ed.menu_docks.iter().all(Option::is_none)
        && ed
            .workspace
            .placements()
            .iter()
            .filter(|entry| {
                entry.dock == Dock::Top && (!entry.panel.is_brush_control() || ed.workspace.is_open(entry.panel))
            })
            .map(|entry| entry.panel)
            .eq([Panel::StrokeControls])
        && ui.available_width() >= inline_tool_row_width(ui, ed);
    if !inline {
        egui::Panel::top("workspace_scene_controls").frame(frame).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                level_controls(ui, ed);
                ui.separator();
                scene_menu(ui, ed);
                brushes_toggle(ui, ed);
                layout_menu(ui, ed);
            });
        });
    }
    inline
}

fn inline_tool_row_width(ui: &Ui, ed: &Editor) -> f32 {
    if ed.workspace.selected != Workspace::Sculpt || ed.workspace.addon().is_some() {
        let paint_actions = if ed.workspace.selected == Workspace::Paint && !ed.texture_paint { 96.0 } else { 0.0 };
        return 1520.0 + paint_actions + 30.0 * ed.favorite_brushes.len() as f32;
    }

    let painter = ui.painter();
    let button_font = egui::TextStyle::Button.resolve(ui.style());
    let button_text_width =
        |label: &str| painter.layout_no_wrap(label.to_owned(), button_font.clone(), Color32::WHITE).size().x;
    let alpha = ed.alpha.and_then(|i| ed.alphas.get(i)).map_or("No alpha", |alpha| alpha.name.as_str());
    let material =
        if ed.view.lighting.enabled && !ed.view.lighting.light_matcap { "Custom".into() } else { ed.material_label() };
    let selection = selection_picker_display(selection_picker_choice(ed)).1;
    let pickers: f32 = [ed.brush_kind.label(), alpha, material.as_str(), selection]
        .into_iter()
        .map(|label| (button_text_width(label) + 8.0).clamp(26.0, COMPACT_PICKER_WIDTH))
        .sum();
    // The compact drag grip and picker spacing occupy the rest of this group.
    let picker_row = pickers + 42.0 + 28.0 * ed.favorite_brushes.len() as f32;
    let scene = level_controls_width(ui, ed)
        + ["Scene", "Brushes", "Layout"].into_iter().map(button_text_width).sum::<f32>()
        + 6.0 * ui.spacing().button_padding.x
        + 6.0 * ui.spacing().item_spacing.x;
    picker_row + compact_brush_controls_width(ui, ed) + scene + 20.0
}

fn compact_brush_controls_width(ui: &Ui, ed: &Editor) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    Panel::BRUSH_CONTROLS
        .into_iter()
        .zip(["Size", "Strength", "Focal shift"])
        .filter(|(panel, _)| !ed.workspace.is_open(*panel))
        .map(|(_, label)| {
            ui.painter().layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE).size().x
                + BRUSH_SLIDER_WIDTH
                + 42.0
                + 9.0
        })
        .sum::<f32>()
        + 112.0
}

fn level_controls_width(ui: &Ui, ed: &Editor) -> f32 {
    let label = ui.painter().layout_no_wrap(
        level_status_text(ed.multires_level()),
        egui::TextStyle::Body.resolve(ui.style()),
        Color32::WHITE,
    );
    label.size().x + 3.0 * (ui.spacing().interact_size.y.max(26.0) + 4.0)
}

fn scene_menu(ui: &mut Ui, ed: &mut Editor) {
    ui.menu_button("Scene", |ui| {
        ui.horizontal(|ui| scene_status(ui, ed));
    });
}

fn brushes_toggle(ui: &mut Ui, ed: &mut Editor) {
    let open = ed.show_panels && ed.workspace.is_open(Panel::Brushes);
    if ui.selectable_label(open, "Brushes").on_hover_text("Show or hide the full brush shelf").clicked() {
        ed.show_panels = true;
        ed.workspace.set_open(Panel::Brushes, !open);
    }
}

const WORKFLOW_HEIGHT: f32 = 32.0;
const WORKFLOW_PADDING: f32 = 38.0;

fn workflow_icon(workspace: Workspace) -> Icon {
    match workspace {
        Workspace::Sculpt => Icon::Shading,
        Workspace::Retopology => Icon::ModeFaces,
        Workspace::Paint => Icon::PaintStroke,
        Workspace::Materials => Icon::Ortho,
        Workspace::Presentation => Icon::Lens,
        Workspace::Gnm => Icon::Sphere,
    }
}

fn workflow_tab(ui: &mut Ui, label: &str, icon: Icon, active: bool) -> egui::Response {
    let visuals = ui.visuals();
    let accent = visuals.selection.stroke.color;
    let text = if active { visuals.strong_text_color() } else { visuals.text_color() };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(galley.size().x + WORKFLOW_PADDING, WORKFLOW_HEIGHT), Sense::click());
    let visuals = ui.visuals();
    let painter = ui.painter();
    let hot = response.hovered() || response.has_focus();
    if active || hot {
        let fill = if active { visuals.window_fill } else { visuals.widgets.hovered.weak_bg_fill };
        let border = if response.has_focus() { visuals.selection.stroke } else { visuals.window_stroke };
        painter.rect(rect.shrink(0.5), widgets::rounding(5.0), fill, border, StrokeKind::Inside);
    }
    if active {
        painter.hline((rect.left() + 8.0)..=(rect.right() - 8.0), rect.bottom() - 1.0, EStroke::new(2.0, accent));
    }
    let icon_center = rect.left_center() + egui::vec2(16.0, 0.0);
    let icon_color = if active { accent } else { visuals.weak_text_color() };
    widgets::paint_icon(painter, Rect::from_center_size(icon_center, egui::Vec2::splat(16.0)), icon, icon_color);
    painter.galley(egui::pos2(rect.left() + 29.0, rect.center().y - galley.size().y * 0.5), galley, text);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, label));
    response
}

fn workflow_tabs_width(ui: &Ui, ed: &Editor) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let spacing = ui.spacing().item_spacing.x;
    let tab_width = |label: &str| {
        let width = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE).size().x);
        width + WORKFLOW_PADDING + spacing
    };
    let builtin_width: f32 = Workspace::ALL.iter().map(|workspace| tab_width(workspace.label())).sum();
    let addon_width: f32 = ed.wasm_plugins.iter().filter_map(|p| p.workspace.as_deref()).map(tab_width).sum();
    builtin_width + addon_width - spacing
}

fn workflow_tabs(ui: &mut Ui, ed: &mut Editor, compact: bool) {
    if !compact {
        workflow_choices(ui, ed, false);
    } else {
        let label = ed
            .workspace
            .addon()
            .and_then(|key| ed.wasm_plugins.iter().find(|p| p.key == key)?.workspace.as_deref())
            .unwrap_or(ed.workspace.selected.label())
            .to_owned();
        let menu = egui::ComboBox::from_id_salt("compact_workspaces")
            .selected_text(label)
            .width(ui.available_width().clamp(90.0, 144.0))
            .height(320.0)
            .show_ui(ui, |ui| workflow_choices(ui, ed, true));
        menu.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Switch workspace"));
        menu.response.on_hover_text("Switch workspace");
    }
}

fn workflow_choices(ui: &mut Ui, ed: &mut Editor, menu: bool) {
    use crate::wasm_plugins::DraftNavigation;
    let mut destination = None;
    for workspace in Workspace::ALL {
        let active = ed.workspace.addon().is_none() && ed.workspace.selected == workspace;
        let tab = if menu {
            ui.selectable_label(active, workspace.label())
        } else {
            workflow_tab(ui, workspace.label(), workflow_icon(workspace), active)
        };
        if tab.clicked() {
            destination = Some(DraftNavigation::Workspace(workspace));
        }
    }
    for plugin in &ed.wasm_plugins {
        let Some(label) = &plugin.workspace else { continue };
        let active = ed.workspace.addon() == Some(&plugin.key);
        let tab = ui
            .push_id(("addon_workspace", &plugin.key), |ui| {
                if menu { ui.selectable_label(active, label) } else { workflow_tab(ui, label, Icon::AddOn, active) }
            })
            .inner;
        if tab.on_hover_text(&plugin.name).clicked() {
            destination = Some(DraftNavigation::Addon { key: plugin.key.clone(), reveal: false });
        }
    }
    if let Some(destination) = destination {
        ed.navigate_from_draft(destination);
        DragAndDrop::clear_payload(ui.ctx());
        if menu {
            ui.close();
        }
    }
}

fn panel_available(panel: Panel, addon: bool) -> bool {
    if addon {
        panel.is_brush_control()
            || matches!(
                panel,
                Panel::Addon
                    | Panel::Pieces
                    | Panel::Viewport
                    | Panel::Brushes
                    | Panel::StrokeControls
                    | Panel::Materials
            )
    } else {
        panel != Panel::Addon
    }
}

const REVEAL_PANEL: &str = "workspace_reveal_panel";

fn layout_menu(ui: &mut Ui, ed: &mut Editor) {
    ui.menu_button("Layout", |ui| {
        ui.menu_button("Open panel", |ui| {
            let addon = ed.workspace.addon().is_some();
            for entry in ed.workspace.placements().iter().filter(|entry| panel_available(entry.panel, addon)) {
                let panel = entry.panel;
                if ui.button(panel.label()).on_hover_text(entry.dock.label()).clicked() {
                    ed.show_panels = true;
                    ed.show_inspector |= panel.is_inspector();
                    ui.data_mut(|data| data.insert_temp(Id::unique(REVEAL_PANEL), Some(panel)));
                    ui.close_kind(egui::UiKind::Menu);
                }
            }
        });
        if tips::button(ui, "Appearance…", Cmd::ThemeWindow).clicked() {
            ed.open_theme(ed.theme_tab);
            ui.close();
        }
        if ed.workspace.addon().is_none() {
            profile_menu(ui, ed);
            if ui
                .button("Save workspace layout…")
                .on_hover_text("Export the current layout, menus, shortcuts, and toolbar pins.")
                .clicked()
            {
                ed.request_export_layout = true;
                ui.close();
            }
            if ui
                .button("Load workspace layout…")
                .on_hover_text("Import an arrangement into the current layout or profile.")
                .clicked()
            {
                ed.request_import_layout = true;
                ui.close();
            }
        }
        let reset = if ed.workspace.profile_name(ed.workspace.selected).is_some() {
            "Reset current profile"
        } else {
            "Reset this workspace"
        };
        if ui.button(reset).on_hover_text("Restore the default arrangement, menus, and toolbar.").clicked() {
            ed.workspace.reset();
            profile_changed(ui.ctx(), ed);
            ui.close();
        }
    });
}

fn profile_menu(ui: &mut Ui, ed: &mut Editor) {
    ui.menu_button("Workspace profiles", |ui| {
        let active = ed.workspace.profile_name(ed.workspace.selected);
        let mut select = None;
        if ui.selectable_label(active.is_none(), BASE_LAYOUT_NAME).clicked() {
            select = Some(None);
        }
        egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
            for name in ed.workspace.profile_names() {
                if ui.selectable_label(active == Some(name), name).clicked() {
                    select = Some(Some(name.to_owned()));
                }
            }
        });
        if let Some(profile) = select {
            ed.workspace.select_profile(profile.as_deref());
            profile_changed(ui.ctx(), ed);
            ui.close_kind(egui::UiKind::Menu);
            return;
        }
        ui.separator();
        let actions = [
            ("Save as new profile…", ProfileAction::Create, true),
            ("Rename profile…", ProfileAction::Rename, active.is_some()),
            ("Delete profile…", ProfileAction::Delete, active.is_some()),
        ];
        for (label, action, enabled) in actions {
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                let name = if action == ProfileAction::Create { String::new() } else { active.unwrap_or("").into() };
                let edit = ProfileEdit { action, name, focus: true, error: None };
                ui.data_mut(|data| data.insert_temp(Id::unique("workspace_profile_edit"), Some(edit)));
                ui.close_kind(egui::UiKind::Menu);
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileAction {
    Create,
    Rename,
    Delete,
}

#[derive(Clone)]
struct ProfileEdit {
    action: ProfileAction,
    name: String,
    focus: bool,
    error: Option<&'static str>,
}

pub(super) fn profile_dialog(ctx: &egui::Context, ed: &mut Editor) {
    let id = Id::unique("workspace_profile_edit");
    let Some(mut edit) = ctx.data_mut(|data| data.remove_temp::<Option<ProfileEdit>>(id).flatten()) else { return };
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_min_width(270.0);
        let (title, button) = match edit.action {
            ProfileAction::Create => ("New workspace profile", "Save profile"),
            ProfileAction::Rename => ("Rename workspace profile", "Rename"),
            ProfileAction::Delete => ("Delete workspace profile", "Delete profile"),
        };
        ui.heading(title);
        let mut submit = false;
        if edit.action == ProfileAction::Delete {
            ui.label(format!("Delete ‘{}’ and return to the workspace layout?", edit.name));
        } else {
            let name_id = id.with("name");
            let label = ui.label("Profile name");
            let input = ui
                .add(egui::TextEdit::singleline(&mut edit.name).id(name_id).char_limit(64).desired_width(270.0))
                .labelled_by(label.id);
            if std::mem::take(&mut edit.focus) {
                input.request_focus();
                let mut state = egui::TextEdit::load_state(ctx, name_id).unwrap_or_default();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&edit.name)));
                state.store(ctx, name_id);
            }
            if input.changed() {
                edit.error = None;
            }
            submit = input.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if let Some(error) = edit.error {
                ui.label(error);
            }
        }
        ui.horizontal(|ui| {
            submit |= ui.button(button).clicked();
            (submit, ui.button("Cancel").clicked())
        })
        .inner
    });
    let (submit, cancel) = modal.inner;
    if cancel || modal.should_close() {
        return;
    }
    if submit {
        let result = match edit.action {
            ProfileAction::Create => ed.workspace.create_profile(&edit.name),
            ProfileAction::Rename => ed.workspace.rename_profile(&edit.name),
            ProfileAction::Delete => {
                ed.workspace.delete_profile();
                Ok(())
            }
        };
        match result {
            Ok(()) => {
                profile_changed(ctx, ed);
                return;
            }
            Err(error) => edit.error = Some(error),
        }
    }
    ctx.data_mut(|data| data.insert_temp(id, Some(edit)));
}

fn profile_changed(ctx: &egui::Context, ed: &mut Editor) {
    ed.open_custom_menu = None;
    ed.custom_menu_key_capture = None;
    DragAndDrop::clear_payload(ctx);
    ctx.request_repaint();
}

pub(super) fn retopo_is_docked(ed: &Editor) -> bool {
    ed.show_panels && ed.show_inspector && ed.workspace.is_open(Panel::Retopology)
}

struct DockGeometry {
    rect: Rect,
    entries: Vec<(Panel, Rect)>,
    tabs: Vec<(Panel, Rect)>,
    has_viewport_rail: bool,
}

pub(super) fn docks(ui: &mut Ui, ed: &mut Editor, busy: bool, inline_scene: bool) {
    // Menus and the shelf can reveal the same Materials panel wherever it lives.
    let materials_docked = ed.menu_docks[super::DockMenu::Materials as usize].is_some();
    let reveal_materials = if materials_docked { None } else { super::take_materials_reveal(ui) };
    if reveal_materials.is_some() {
        ed.workspace.set_open(Panel::Materials, true);
    }
    let reveal_panel = ui.data_mut(|data| data.remove_temp::<Option<Panel>>(Id::unique(REVEAL_PANEL)).flatten());
    if let Some(panel) = reveal_panel {
        ed.workspace.set_open(panel, true);
    }
    let placements = ed.workspace.placements();
    let show_inspector = ed.show_inspector;
    let shelf_open = ed.workspace.is_open(Panel::Brushes);
    let addon = ed.workspace.addon().is_some();
    let stroke_open = ed.workspace.is_open(Panel::StrokeControls);
    let materials_open = ed.workspace.is_open(Panel::Materials);
    let visible = |panel: Panel| {
        panel_available(panel, addon)
            && (panel != Panel::Materials || !materials_docked)
            && (!addon || panel != Panel::StrokeControls || stroke_open)
            && (!addon || panel != Panel::Materials || materials_open)
            && (show_inspector || !panel.is_inspector())
            && (shelf_open || panel != Panel::Brushes)
    };
    let visible_placements = placements.map(|entry| {
        (visible(entry.panel) && (!entry.panel.is_brush_control() || ed.workspace.is_open(entry.panel)))
            .then_some(entry)
    });
    let visible_placements = visible_placements.iter().flatten();
    let has_dock = Dock::ALL.map(|dock| visible_placements.clone().any(|entry| entry.dock == dock));
    let mut geometry: [Option<DockGeometry>; 4] = Default::default();
    let collecting_targets = DragAndDrop::has_payload_of_type::<Panel>(ui.ctx());

    for (slot, dock) in Dock::ALL.into_iter().enumerate() {
        if !has_dock[slot] {
            continue;
        }
        let horizontal = dock.horizontal();
        let mut ordered = placements.map(|entry| entry.panel);
        let mut count = 0;
        for entry in visible_placements.clone().filter(|entry| entry.dock == dock) {
            ordered[count] = entry.panel;
            count += 1;
        }
        let rail = !horizontal && ordered[..count].first() == Some(&Panel::Viewport);
        let panels = &ordered[usize::from(rail)..count];
        let panel_count = panels.len();
        let sliders_only = panel_count > 0 && panels.iter().all(|panel| panel.is_brush_control());
        let narrow_brush_dock = !horizontal && ed.narrow_shelf && panels == [Panel::Brushes];
        let remaining = Dock::ALL[slot..]
            .iter()
            .zip(&has_dock[slot..])
            .filter(|(edge, exists)| **exists && edge.horizontal() == horizontal)
            .count() as f32;
        let room = ui.available_size_before_wrap();
        let id = match ed.workspace.addon() {
            Some(key) => Id::unique(("addon_dock", key, dock as usize)),
            None => Id::unique(("workspace_dock", ed.workspace.selected as usize, dock as usize)),
        };
        let shared_top = inline_scene && dock == Dock::Top;
        // Keep compact docks from inheriting the inspector's size.
        let id = if narrow_brush_dock {
            id.with("narrow_brush_shelf")
        } else if sliders_only && !horizontal {
            id.with("brush_control_dock")
        } else if shared_top {
            id.with("shared_tool_row")
        } else {
            id
        };
        let panel = match dock {
            Dock::Left => egui::Panel::left(id),
            Dock::Right => egui::Panel::right(id),
            Dock::Top => egui::Panel::top(id),
            Dock::Bottom => egui::Panel::bottom(id),
        };
        let has_properties = placements.iter().any(|entry| {
            entry.dock == dock && entry.panel.is_inspector() && ed.show_inspector && ed.workspace.is_open(entry.panel)
        });
        let (default, min, cap): (f32, f32, f32) = if horizontal {
            let narrow_stroke_dock = panel_count == 1 && panels.contains(&Panel::StrokeControls) && room.x < 760.0;
            let default = if shared_top {
                38.0
            } else if sliders_only {
                44.0
            } else if has_properties {
                216.0
            } else if placements
                .iter()
                .any(|entry| entry.dock == dock && entry.panel == Panel::Brushes && ed.workspace.is_open(entry.panel))
            {
                164.0
            } else if panel_count == 1 && room.x >= 1120.0 {
                43.0
            } else if panels.contains(&Panel::StrokeControls) && room.x < 760.0 {
                100.0
            } else {
                72.0
            };
            // A resized window can have a saved dock height from when the
            // controls fit in fewer rows. Keep their extra row available.
            let min = if shared_top {
                38.0
            } else if narrow_stroke_dock {
                100.0
            } else {
                44.0
            };
            (default, min, ((room.y - 145.0) / remaining).clamp(min, 340.0))
        } else if narrow_brush_dock {
            // The workspace shelf also has a draggable heading and scrollbars.
            let width = narrow_shelf_width(ed.layout) + 24.0;
            (width, width, width)
        } else {
            let default = if has_properties {
                296.0
            } else if sliders_only {
                168.0
            } else {
                232.0
            };
            (default, 116.0, ((room.x - 230.0 - if rail { 42.0 } else { 0.0 }) / remaining).clamp(116.0, 430.0))
        };
        let mut entries = Vec::new();
        let mut tabs = Vec::new();
        let mut rect = Rect::NOTHING;
        if panel_count > 0 {
            let panel = panel.resizable(!narrow_brush_dock).size_range(min..=cap).default_size(default.min(cap));
            let response = panel.show(ui, |ui| {
                if horizontal {
                    let dock_height = ui.available_height();
                    let dock_width = ui.available_width();
                    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            for &entry in panels {
                                let width = match entry {
                                    Panel::Brushes | Panel::StrokeControls if panel_count == 1 => dock_width,
                                    Panel::Brushes => dock_width.clamp(240.0, 850.0),
                                    Panel::StrokeControls => dock_width.clamp(240.0, 760.0),
                                    Panel::Viewport => 310.0,
                                    control if control.is_brush_control() => 238.0,
                                    _ => 292.0,
                                };
                                let column = ui.allocate_ui_with_layout(
                                    egui::vec2(width, dock_height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(width);
                                        let scroll = egui::ScrollArea::vertical()
                                            .id_salt(entry as usize)
                                            .max_height(dock_height);
                                        let scroll = if shared_top {
                                            scroll.min_scrolled_height(WORKFLOW_HEIGHT)
                                        } else {
                                            scroll
                                        };
                                        scroll.show(ui, |ui| {
                                            draw_entry(ui, ed, busy, entry, dock, reveal_materials, inline_scene)
                                        });
                                    },
                                );
                                if reveal_panel == Some(entry) {
                                    column.response.scroll_to_me(Some(egui::Align::Min));
                                }
                                let rect = column.response.rect.intersect(ui.clip_rect());
                                if collecting_targets && rect.is_positive() {
                                    entries.push((entry, rect));
                                }
                                if panel_count > 1 {
                                    ui.separator();
                                }
                            }
                        });
                    });
                } else {
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        for group in panels.chunk_by(|a, b| a.shares_tab_group(*b)) {
                            let reveal = reveal_panel.filter(|panel| group.contains(panel));
                            if reveal.is_some() && group.len() > 1 {
                                ed.workspace.select_tab(group, reveal);
                            }
                            let rect = if let [panel] = group {
                                draw_entry(ui, ed, busy, *panel, dock, reveal_materials, false)
                            } else {
                                draw_inspector_tabs(ui, ed, busy, group, dock, collecting_targets.then_some(&mut tabs))
                            };
                            if reveal.is_some() {
                                ui.scroll_to_rect(rect, Some(egui::Align::Min));
                            }
                            let rect = rect.intersect(ui.clip_rect());
                            if collecting_targets && rect.is_positive() {
                                entries.push((group[0], rect));
                            }
                            ui.separator();
                        }
                    });
                }
            });
            rect = response.response.rect;
        }
        if rail {
            let rail_id = ("viewport_rail", id);
            let rail_panel = if dock == Dock::Left { egui::Panel::left(rail_id) } else { egui::Panel::right(rail_id) };
            let response = rail_panel.exact_size(42.0).show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        let title = panel_heading(ui, ed, Panel::Viewport, dock, true);
                        if collecting_targets {
                            let x = ui.clip_rect().x_range();
                            let grip_row = Rect::from_x_y_ranges(x, title.rect.y_range());
                            entries.insert(0, (Panel::Viewport, grip_row));
                        }
                        if ed.workspace.is_open(Panel::Viewport) {
                            view_buttons(ui, ed);
                        }
                    });
                });
            });
            rect = rect.union(response.response.rect);
        }
        geometry[slot] = Some(DockGeometry { rect, entries, tabs, has_viewport_rail: rail });
    }
    drop_preview(ui, ed, &geometry);
}

fn draw_inspector_tabs(
    ui: &mut Ui,
    ed: &mut Editor,
    busy: bool,
    group: &[Panel],
    dock: Dock,
    mut drop_targets: Option<&mut Vec<(Panel, Rect)>>,
) -> Rect {
    ui.push_id(("inspector_tabs", group[0] as usize), |ui| {
        let mut active = ed.workspace.active_tab(group);
        ui.horizontal(|ui| {
            let tip = if active.is_some() { "Collapse tab group" } else { "Expand tab group" };
            if widgets::fold_chevron(ui, active.is_some(), tip).clicked() {
                active = active.is_none().then_some(group[0]);
                ed.workspace.select_tab(group, active);
            }
            for &panel in group {
                let tab = tab_button(ui, panel.tab_label(), active == Some(panel), Sense::click_and_drag());
                if tab.clicked() {
                    active = Some(panel);
                    ed.workspace.select_tab(group, active);
                }
                if let Some(targets) = drop_targets.as_deref_mut() {
                    let rect = tab.rect.intersect(ui.clip_rect());
                    if rect.is_positive() {
                        targets.push((panel, rect));
                    }
                }
                let tab = tips::hover(
                    tab.on_hover_cursor(egui::CursorIcon::Grab),
                    "Click to switch tabs. Drag to reorder or move this panel. Right-click for placement commands.",
                );
                panel_placement(&tab, ed, panel, Some(dock));
            }
        });
        if let Some(panel) = active {
            ui.push_id(panel as usize, |ui| panel_body(ui, ed, busy, panel, dock, None));
        }
    })
    .response
    .rect
}

fn panel_body(ui: &mut Ui, ed: &mut Editor, busy: bool, panel: Panel, dock: Dock, tab: Option<MaterialsTab>) {
    ui.scope_builder(egui::UiBuilder::new().closable(), |ui| {
        panel_contents(ui, ed, busy, panel, dock, tab);
    });
}

fn draw_entry(
    ui: &mut Ui,
    ed: &mut Editor,
    busy: bool,
    panel: Panel,
    dock: Dock,
    reveal_materials: Option<Option<MaterialsTab>>,
    inline_scene: bool,
) -> Rect {
    ui.push_id(panel as usize, |ui| {
        if panel.is_brush_control() {
            panel_body(ui, ed, busy, panel, dock, None);
            return;
        }
        if dock.horizontal() && panel == Panel::StrokeControls && ed.workspace.is_open(panel) {
            let shared = inline_scene && dock == Dock::Top;
            let controls = |ui: &mut Ui, ed: &mut Editor| {
                ui.horizontal_wrapped(|ui| {
                    if shared {
                        let spacing = ui.spacing_mut();
                        spacing.item_spacing.x = 3.0;
                        spacing.button_padding.x = 4.0;
                        spacing.interact_size.x = 26.0;
                    }
                    panel_heading(ui, ed, panel, dock, true);
                    if ed.workspace.is_open(panel) {
                        workflow_controls(ui, ed, busy, shared);
                    }
                });
            };
            if shared {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    layout_menu(ui, ed);
                    brushes_toggle(ui, ed);
                    scene_menu(ui, ed);
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        egui::vec2(level_controls_width(ui, ed), WORKFLOW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            level_controls(ui, ed);
                        },
                    );
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.shrink_clip_rect(ui.available_rect_before_wrap());
                        controls(ui, ed);
                    });
                });
            } else {
                controls(ui, ed);
            }
            return;
        }
        let title = panel_heading(ui, ed, panel, dock, false);
        if ed.workspace.is_open(panel) {
            if panel == Panel::Materials && reveal_materials.is_some() {
                title.scroll_to_me(Some(egui::Align::Center));
            }
            panel_body(ui, ed, busy, panel, dock, reveal_materials.flatten());
        }
    })
    .response
    .rect
}

fn panel_heading(ui: &mut Ui, ed: &mut Editor, panel: Panel, dock: Dock, compact: bool) -> egui::Response {
    let open = ed.workspace.is_open(panel);
    let tip = "Click to collapse or expand. Drag to another dock or reorder. Right-click for placement commands.";
    let addon_label = if panel == Panel::Addon {
        ed.workspace
            .addon()
            .and_then(|key| ed.wasm_plugins.iter().find(|p| p.key == key).and_then(|p| p.workspace.clone()))
    } else {
        None
    };
    let label = addon_label.as_deref().unwrap_or(panel.label());
    let title = if compact {
        let handle = widgets::drag_handle(ui, tip);
        if handle.clicked() {
            ed.workspace.set_open(panel, !open);
        }
        handle
    } else {
        let mut heading = |ui: &mut Ui| {
            ui.horizontal(|ui| {
                let fold = widgets::fold_chevron(ui, open, if open { "Collapse panel" } else { "Expand panel" });
                let title = ui
                    .add(egui::Button::new(RichText::new(label).strong()).frame(false).sense(Sense::click_and_drag()));
                if fold.clicked() || title.clicked() {
                    ed.workspace.set_open(panel, !open);
                }
                tips::hover(title.on_hover_cursor(egui::CursorIcon::Grab), tip)
            })
            .inner
        };
        if dock.horizontal() {
            heading(ui)
        } else {
            let frame = egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .corner_radius(widgets::rounding(4.0))
                .inner_margin(egui::Margin::symmetric(2, 1));
            frame
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    heading(ui)
                })
                .inner
        }
    };
    title.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    panel_placement(&title, ed, panel, Some(dock));
    title
}

fn panel_placement(response: &egui::Response, ed: &mut Editor, panel: Panel, dock: Option<Dock>) {
    response.dnd_set_drag_payload(panel);
    response.context_menu(|ui| {
        for edge in Dock::ALL {
            if ui.button(format!("Move to {}", edge.label())).clicked() {
                ed.workspace.place(panel, edge, None);
                ui.close();
            }
        }
        let Some(dock) = dock else { return };
        ui.separator();
        if panel.is_brush_control() && ui.button("Return to Stroke controls").clicked() {
            ed.workspace.set_open(panel, false);
            ui.close();
            return;
        }
        let placements = ed.workspace.placements();
        let in_dock = |entry: &&crate::workspace::Placement| {
            entry.dock == dock && (!entry.panel.is_brush_control() || ed.workspace.is_open(entry.panel))
        };
        if let Some(index) = placements.iter().position(|entry| entry.panel == panel) {
            let earlier = placements[..index].iter().rev().find(in_dock);
            let mut later = placements[index + 1..].iter().filter(in_dock);
            let can_move_later = later.next().is_some();
            let after_later = later.next().map(|entry| entry.panel);
            if ui.add_enabled(earlier.is_some(), egui::Button::new("Move earlier")).clicked() {
                ed.workspace.place(panel, dock, earlier.map(|entry| entry.panel));
                ui.close();
            }
            if ui.add_enabled(can_move_later, egui::Button::new("Move later")).clicked() {
                ed.workspace.place(panel, dock, after_later);
                ui.close();
            }
        }
    });
}

fn workflow_controls(ui: &mut Ui, ed: &mut Editor, busy: bool, compact: bool) {
    if ed.workspace.addon().is_some() {
        brush_controls(ui, ed, compact);
        return;
    }
    match ed.workspace.selected {
        Workspace::Sculpt => {
            brush_controls(ui, ed, compact);
            return;
        }
        Workspace::Paint => {
            ui.toggle_value(&mut ed.uv_view.open, "UV view");
            ed.morph_uv_button(ui);
            crate::texture_paint::controls(ui, ed);
            if !ed.texture_paint {
                if tips::button(ui, "Color Filter…", Cmd::ColorFilterWindow).clicked() {
                    ed.show_color_filter = true;
                }
                brush_controls(ui, ed, compact);
            }
            return;
        }
        Workspace::Retopology => {
            if ed.retopo.is_some() {
                if ui.button("Done").clicked() {
                    ed.finish_retopo();
                    return;
                }
                crate::retopo_ui::draw_controls(ui, ed);
                if let Some(retopo) = ed.retopo.as_mut() {
                    crate::retopo_ui::mirror_control(ui, retopo);
                }
            } else if ed.poly_edit.is_some() {
                if ui.button("Done modeling").clicked() {
                    ed.finish_poly_edit();
                }
            } else {
                if tips::button_on(ui, !busy, "Draw quads", Cmd::Retopology).clicked() {
                    ed.show_inspector = true;
                    ed.workspace.set_open(Panel::Retopology, true);
                    ed.start_retopo();
                }
                if tips::button_on(ui, !busy, "Poly Edit…", Cmd::PolyEdit).clicked() {
                    ed.start_poly_edit();
                }
            }
        }
        Workspace::Materials => {
            for (label, tab) in
                [("Matcaps…", MaterialsTab::Matcaps), ("Glass…", MaterialsTab::Glass), ("Fur…", MaterialsTab::Fur)]
            {
                if ui.button(label).clicked() {
                    reveal_materials(ui.ctx(), ed, Some(tab));
                }
            }
        }
        Workspace::Gnm => {
            let idle = !busy && ed.gnm.is_none();
            let editable = idle && crate::gnm_ui::editable(ed).is_some();
            if tips::button_on(ui, idle, "Add OxyForm shape…", Cmd::AddGnm).clicked() {
                ed.request_gnm = Some(crate::gnm_ui::Request::Add);
            }
            if tips::button_on(ui, editable, "Edit OxyForm shape…", Cmd::EditGnm).clicked() {
                ed.request_gnm = Some(crate::gnm_ui::Request::Edit);
            }
            ui.separator();
            if tips::button_km(ui, &ed.keymap, "Frame", Cmd::Frame).clicked() {
                ed.frame_active();
            }
            if ui.add_enabled(idle, egui::Button::new("Go to Sculpt")).clicked() {
                ed.navigate_from_draft(crate::wasm_plugins::DraftNavigation::Workspace(Workspace::Sculpt));
            }
            return;
        }
        Workspace::Presentation => {
            crate::shot_camera::view_button(ui, ed);
            presentation_actions(ui, ed);
        }
    }
    ui.separator();
    ui.menu_button("Brush controls", |ui| {
        ui.set_max_width(500.0);
        ui.horizontal_wrapped(|ui| brush_controls(ui, ed, false));
    });
}

const BRUSH_SLIDER_WIDTH: f32 = 112.0;

fn brush_controls(ui: &mut Ui, ed: &mut Editor, compact: bool) {
    current_pickers(ui, ed, false, true);
    selection_control(ui, ed, true);
    // Leave a full row for the sliders when the pickers take most of the width.
    let slider_room = if compact {
        compact_brush_controls_width(ui, ed)
    } else {
        let detached = Panel::BRUSH_CONTROLS.into_iter().filter(|panel| ed.workspace.is_open(*panel)).count();
        805.0 - 200.0 * detached as f32
    };
    if ui.available_size_before_wrap().x < slider_room {
        ui.end_row();
    } else {
        ui.separator();
    }
    let spacing = ui.spacing_mut();
    spacing.slider_width = BRUSH_SLIDER_WIDTH;
    spacing.interact_size.y = spacing.interact_size.y.max(24.0);
    quick_carve_controls(ui, ed, compact);
    for panel in Panel::BRUSH_CONTROLS {
        if !ed.workspace.is_open(panel) {
            let label = brush_slider_label(ed, panel, compact);
            reserve_brush_slider_room(ui, label);
            movable_brush_slider(ui, ed, panel, label, None);
        }
    }
}

fn movable_brush_slider(ui: &mut Ui, ed: &mut Editor, panel: Panel, label: &str, dock: Option<Dock>) {
    let caption = RichText::new(label);
    let caption = if dock.is_some() { caption.strong() } else { caption.weak() };
    let handle = ui
        .add(egui::Label::new(caption).selectable(false).sense(Sense::click_and_drag()))
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text("Drag the label to a dock. Right-click for placement commands.");
    panel_placement(&handle, ed, panel, dock);
    brush_slider_track(ui, ed, panel).labelled_by(handle.id);
}

fn docked_brush_slider(ui: &mut Ui, ed: &mut Editor, panel: Panel, dock: Dock) {
    let label = brush_slider_label(ed, panel, true);
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 54.0).clamp(40.0, BRUSH_SLIDER_WIDTH);
        if dock.horizontal() {
            ui.horizontal(|ui| movable_brush_slider(ui, ed, panel, label, Some(dock)));
        } else {
            movable_brush_slider(ui, ed, panel, label, Some(dock));
        }
    });
}

fn presentation_actions(ui: &mut Ui, ed: &mut Editor) {
    if ui.button("References…").clicked() {
        ed.show_references = true;
    }
    if ui.button("Export screenshot…").clicked() {
        ed.open_screenshot_export();
    }
}

fn panel_contents(ui: &mut Ui, ed: &mut Editor, busy: bool, panel: Panel, dock: Dock, tab: Option<MaterialsTab>) {
    let horizontal = dock.horizontal();
    match panel {
        Panel::BrushSize | Panel::BrushStrength | Panel::FocalShift => docked_brush_slider(ui, ed, panel, dock),
        Panel::Addon => crate::wasm_plugins::workspace_panel(ui, ed),
        Panel::Brushes => {
            let show_pickers = !horizontal || !ed.workspace.is_open(Panel::StrokeControls);
            if ed.narrow_shelf && !horizontal {
                ui.vertical_centered(|ui| {
                    current_tiles(ui, ed, true);
                    poly_mode_buttons(ui, ed, true);
                    selection_tile(ui, ed);
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    if show_pickers {
                        current_tiles(ui, ed, false);
                    }
                    poly_mode_buttons(ui, ed, false);
                    if show_pickers {
                        selection_tile(ui, ed);
                    }
                });
            }
            if horizontal {
                egui::ScrollArea::horizontal().id_salt("brushes_along_dock").show(ui, |ui| brush_shelf(ui, ed, true));
            } else {
                brush_shelf(ui, ed, false);
            }
        }
        Panel::Viewport => {
            ui.horizontal_wrapped(|ui| view_buttons(ui, ed));
        }
        Panel::StrokeControls => {
            ui.horizontal_wrapped(|ui| workflow_controls(ui, ed, busy, false));
        }
        Panel::Pieces => pieces_section(ui, ed, busy),
        Panel::Materials => materials_contents(ui, ed, busy || modeling_mode(ed), tab),
        Panel::Retopology => {
            if ed.retopo.is_some() {
                crate::retopo_ui::controls(ui, ed, false);
            } else if tips::button_on(ui, !busy, "Draw quads", Cmd::Retopology).clicked() {
                ed.start_retopo();
            }
        }
        Panel::Brush if ed.texture_paint_active() => {
            crate::texture_paint::layer_controls(ui, ed);
        }
        Panel::Brush => brush_section(ui, ed),
        Panel::Stroke => stroke_section(ui, ed),
        Panel::Alpha => alpha_section(ui, ed),
        Panel::Symmetry => symmetry_section(ui, ed),
        Panel::Layers => crate::living_ui::layers_section(ui, ed),
        Panel::Instances => crate::instances_ui::section(ui, ed, busy),
        Panel::Masking => mask_actions(ui, ed),
        Panel::FaceGroups => {
            tips::check_km(
                ui,
                &ed.keymap,
                &mut ed.documents[ed.active_document].view.show_groups,
                "Show face group colors",
                Cmd::GroupColors,
            );
            face_group_actions(ui, ed);
        }
        Panel::Visibility => visibility_actions(ui, ed),
        Panel::Topology => topology_section(ui, ed, busy),
        Panel::History => history_section(ui, ed),
        Panel::Presentation => {
            crate::shot_camera::controls(ui, ed);
            ui.separator();
            ui.horizontal_wrapped(|ui| presentation_actions(ui, ed));
            xray_controls(ui, ed);
            shading_controls(ui, ed);
        }
    }
}

fn drop_preview(ui: &Ui, ed: &mut Editor, geometry: &[Option<DockGeometry>; 4]) {
    let ctx = ui.ctx();
    let Some(panel) = DragAndDrop::payload::<Panel>(ctx) else { return };
    let canvas = ui.available_rect_before_wrap().shrink(5.0);
    let Some(pointer) = ctx.pointer_hover_pos() else { return };
    let edge_width = (canvas.width() * 0.16).clamp(24.0, 90.0);
    let edge_height = (canvas.height() * 0.16).clamp(22.0, 68.0);
    // Corner areas belong to top and bottom. Side targets fill the space between.
    let edges = [
        Rect::from_min_max(canvas.min, egui::pos2(canvas.right(), canvas.top() + edge_height)),
        Rect::from_min_max(egui::pos2(canvas.left(), canvas.bottom() - edge_height), canvas.max),
        Rect::from_min_max(
            canvas.min + egui::vec2(0.0, edge_height),
            egui::pos2(canvas.left() + edge_width, canvas.bottom() - edge_height),
        ),
        Rect::from_min_max(
            egui::pos2(canvas.right() - edge_width, canvas.top() + edge_height),
            canvas.max - egui::vec2(0.0, edge_height),
        ),
    ];
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("workspace_drop_preview")));
    let visuals = ui.visuals();
    let accent = visuals.selection.stroke.color;
    let mut drop = None;
    for ((dock, geometry), edge) in Dock::ALL.into_iter().zip(geometry).zip(edges) {
        let over_existing = geometry.as_ref().is_some_and(|target| target.rect.contains(pointer));
        let over_edge = edge.contains(pointer);
        let hovered = over_existing || over_edge;
        let fill = accent.gamma_multiply(if hovered { 0.32 } else { 0.13 });
        painter.rect(edge, 5.0, fill, EStroke::new(1.0, accent), StrokeKind::Inside);
        painter.text(
            edge.center(),
            Align2::CENTER_CENTER,
            dock.label(),
            egui::TextStyle::Button.resolve(ui.style()),
            visuals.text_color(),
        );
        if !hovered {
            continue;
        }
        let mut before = None;
        if let Some(target) = geometry.as_ref().filter(|_| over_existing) {
            let horizontal = dock.horizontal();
            if let Some(&(tab, rect)) = target.tabs.iter().find(|(_, rect)| rect.contains(pointer)) {
                let after = pointer.x >= rect.center().x;
                before = if after {
                    ed.workspace
                        .placements()
                        .into_iter()
                        .filter(|entry| entry.dock == dock)
                        .skip_while(|entry| entry.panel != tab)
                        .nth(1)
                        .map(|entry| entry.panel)
                } else {
                    Some(tab)
                };
                let x = if after { rect.right() } else { rect.left() };
                painter.vline(x, rect.y_range(), EStroke::new(3.0, accent));
            } else if let Some((entry, rect)) = target.entries.iter().find(|(panel, rect)| {
                if horizontal {
                    pointer.x < rect.center().x
                } else {
                    let rail = *panel == Panel::Viewport && target.has_viewport_rail;
                    (!rail || rect.x_range().contains(pointer.x)) && pointer.y < rect.center().y
                }
            }) {
                before = Some(*entry);
                let line = if horizontal {
                    [rect.left_top(), rect.left_bottom()]
                } else {
                    [rect.left_top(), rect.right_top()]
                };
                painter.line_segment(line, EStroke::new(3.0, accent));
            }
            painter.rect_stroke(target.rect.shrink(1.0), 4.0, EStroke::new(2.0, accent), StrokeKind::Inside);
        }
        drop = Some((dock, before));
    }
    if ctx.input(|input| input.pointer.primary_released())
        && let Some((dock, before)) = drop
    {
        ed.workspace.place(*panel, dock, before);
        DragAndDrop::clear_payload(ctx);
        ctx.request_repaint();
    }
}
