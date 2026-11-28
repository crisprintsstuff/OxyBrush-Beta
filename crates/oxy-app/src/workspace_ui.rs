//! The desktop workspace bar and individually movable panels.

use super::*;
use crate::workspace::{Dock, Panel, Workspace};
use egui::{Align2, DragAndDrop, Id, LayerId, Order, Rect, Sense, StrokeKind};

pub(super) fn find_command(ui: &mut Ui, ed: &mut Editor) {
    if tips::button_km(ui, &ed.keymap, "Find command…", Cmd::Palette).clicked() {
        ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything));
    }
}

pub(super) fn toolbar(ui: &mut Ui, ed: &mut Editor) {
    egui::Panel::top("workspaces_toolbar").show(ui, |ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal(|ui| {
                for workspace in Workspace::ALL {
                    if ui.selectable_label(ed.workspace.selected == workspace, workspace.label()).clicked() {
                        ed.workspace.selected = workspace;
                        DragAndDrop::clear_payload(ui.ctx());
                    }
                }
                ui.separator();
                if ed.native_menu_bar {
                    find_command(ui, ed);
                }
                ui.menu_button("Brushes…", |ui| brush_picker(ui, ed));
                for index in 0..ed.favorite_brushes.len() {
                    let brush = ed.favorite_brushes[index];
                    if widgets::brush_icon_button(ui, brush, ed.brush_kind == brush, 22.0, None).clicked() {
                        ed.brush_kind = brush;
                    }
                }
                ui.menu_button("Layout", |ui| {
                    if ui.button("Show brush shelf").clicked() {
                        ed.show_panels = true;
                        ed.workspace.set_open(Panel::Brushes, true);
                        ui.close();
                    }
                    if ui
                        .button("Reset this workspace")
                        .on_hover_text("Restore its default docks and open panels.")
                        .clicked()
                    {
                        ed.workspace.reset();
                        ui.close();
                    }
                });
            });
        });
    });
}

pub(super) fn retopo_is_docked(ed: &Editor) -> bool {
    ed.show_panels && ed.show_inspector && ed.workspace.is_open(Panel::Retopology)
}

struct DockGeometry {
    rect: Rect,
    entries: Vec<(Panel, Rect)>,
}

pub(super) fn docks(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    // Menus and the shelf can reveal the same Materials panel wherever it lives.
    let reveal_materials = ui.data_mut(|data| data.remove_temp::<Option<MaterialsTab>>(Id::unique(REVEAL_MATERIALS)));
    if reveal_materials.is_some() {
        ed.workspace.set_open(Panel::Materials, true);
    }
    let placements = ed.workspace.placements();
    let visible = |panel: Panel| ed.show_inspector || !panel.is_inspector();
    let has_dock = Dock::ALL.map(|dock| placements.iter().any(|entry| entry.dock == dock && visible(entry.panel)));
    let mut geometry: [Option<DockGeometry>; 4] = Default::default();
    let collecting_targets = DragAndDrop::has_payload_of_type::<Panel>(ui.ctx());

    for (slot, dock) in Dock::ALL.into_iter().enumerate() {
        if !has_dock[slot] {
            continue;
        }
        let horizontal = dock.horizontal();
        let remaining = Dock::ALL[slot..]
            .iter()
            .zip(&has_dock[slot..])
            .filter(|(edge, exists)| **exists && edge.horizontal() == horizontal)
            .count() as f32;
        let room = ui.available_size_before_wrap();
        let id = ("workspace_dock", ed.workspace.selected as usize, dock as usize);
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
            let default = if has_properties {
                216.0
            } else if placements
                .iter()
                .any(|entry| entry.dock == dock && entry.panel == Panel::Brushes && ed.workspace.is_open(entry.panel))
            {
                164.0
            } else {
                64.0
            };
            (default, 44.0, ((room.y - 145.0) / remaining).clamp(44.0, 340.0))
        } else {
            let default = if has_properties { 296.0 } else { 232.0 };
            (default, 116.0, ((room.x - 230.0) / remaining).clamp(116.0, 430.0))
        };
        let mut entries = Vec::new();
        let response = panel.resizable(true).size_range(min..=cap).default_size(default.min(cap)).show(ui, |ui| {
            let panels = placements.into_iter().filter(|entry| entry.dock == dock);
            if horizontal {
                let dock_height = ui.available_height();
                egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        let show_inspector = ed.show_inspector;
                        for entry in panels.filter(|entry| show_inspector || !entry.panel.is_inspector()) {
                            let width = match entry.panel {
                                Panel::Brushes => room.x.clamp(240.0, 850.0),
                                Panel::StrokeControls => room.x.clamp(240.0, 704.0),
                                Panel::Viewport => 310.0,
                                _ => 292.0,
                            };
                            let column = ui.allocate_ui_with_layout(
                                egui::vec2(width, dock_height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    egui::ScrollArea::vertical()
                                        .id_salt(entry.panel as usize)
                                        .max_height(dock_height)
                                        .show(ui, |ui| draw_entry(ui, ed, busy, entry.panel, dock, reveal_materials))
                                        .inner
                                },
                            );
                            let rect = column.response.rect.intersect(ui.clip_rect());
                            if collecting_targets && rect.is_positive() {
                                entries.push((entry.panel, rect));
                            }
                            ui.separator();
                        }
                    });
                });
            } else {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    for entry in panels {
                        if entry.panel.is_inspector() && !ed.show_inspector {
                            continue;
                        }
                        let rect =
                            draw_entry(ui, ed, busy, entry.panel, dock, reveal_materials).intersect(ui.clip_rect());
                        if collecting_targets && rect.is_positive() {
                            entries.push((entry.panel, rect));
                        }
                        ui.separator();
                    }
                });
            }
        });
        geometry[slot] = Some(DockGeometry { rect: response.response.rect, entries });
    }
    drop_preview(ui, ed, &geometry);
}

fn draw_entry(
    ui: &mut Ui,
    ed: &mut Editor,
    busy: bool,
    panel: Panel,
    dock: Dock,
    reveal_materials: Option<Option<MaterialsTab>>,
) -> Rect {
    ui.push_id(panel as usize, |ui| {
        let open = ed.workspace.is_open(panel);
        let title = ui
            .horizontal(|ui| {
                let fold = widgets::fold_chevron(ui, open, if open { "Collapse panel" } else { "Expand panel" });
                let title = ui.add(
                    egui::Button::new(RichText::new(panel.label()).strong())
                        .frame(false)
                        .sense(Sense::click_and_drag()),
                );
                if fold.clicked() || title.clicked() {
                    ed.workspace.set_open(panel, !open);
                }
                title
            })
            .inner;
        title.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, panel.label()));
        title.dnd_set_drag_payload(panel);
        let title = tips::hover(
            title.on_hover_cursor(egui::CursorIcon::Grab),
            "Click to collapse or expand. Drag to another dock or reorder. Right-click for placement commands.",
        );
        title.context_menu(|ui| {
            for edge in Dock::ALL {
                if ui.button(format!("Move to {}", edge.label())).clicked() {
                    ed.workspace.place(panel, edge, None);
                    ui.close();
                }
            }
            ui.separator();
            let placements = ed.workspace.placements();
            if let Some(index) = placements.iter().position(|entry| entry.panel == panel) {
                let earlier = placements[..index].iter().rev().find(|entry| entry.dock == dock);
                let mut later = placements[index + 1..].iter().filter(|entry| entry.dock == dock);
                if ui.add_enabled(earlier.is_some(), egui::Button::new("Move earlier")).clicked() {
                    ed.workspace.place(panel, dock, earlier.map(|entry| entry.panel));
                    ui.close();
                }
                if ui.add_enabled(later.next().is_some(), egui::Button::new("Move later")).clicked() {
                    ed.workspace.place(panel, dock, later.next().map(|entry| entry.panel));
                    ui.close();
                }
            }
        });
        if ed.workspace.is_open(panel) {
            if panel == Panel::Materials && reveal_materials.is_some() {
                title.scroll_to_me(Some(egui::Align::Center));
            }
            ui.scope_builder(egui::UiBuilder::new().closable(), |ui| {
                panel_contents(ui, ed, busy, panel, dock.horizontal(), reveal_materials.flatten());
            });
        }
    })
    .response
    .rect
}

fn panel_contents(ui: &mut Ui, ed: &mut Editor, busy: bool, panel: Panel, horizontal: bool, tab: Option<MaterialsTab>) {
    match panel {
        Panel::Brushes => {
            ui.horizontal_wrapped(|ui| {
                current_tiles(ui, ed, ed.narrow_shelf && !horizontal);
                poly_mode_buttons(ui, ed, ed.narrow_shelf && !horizontal);
                selection_tile(ui, ed);
            });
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
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().slider_width = 82.0;
                quick_controls(ui, ed);
            });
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
        Panel::Brush => brush_section(ui, ed),
        Panel::Stroke => stroke_section(ui, ed),
        Panel::Alpha => alpha_section(ui, ed),
        Panel::Symmetry => symmetry_section(ui, ed),
        Panel::Layers => crate::living_ui::layers_section(ui, ed),
        Panel::Instances => crate::instances_ui::section(ui, ed, busy),
        Panel::Masking => mask_actions(ui, ed),
        Panel::FaceGroups => {
            tips::check_km(ui, &ed.keymap, &mut ed.view.show_groups, "Show face group colors", Cmd::GroupColors);
            face_group_actions(ui, ed);
        }
        Panel::Visibility => visibility_actions(ui, ed),
        Panel::Topology => topology_section(ui, ed, busy),
        Panel::History => history_section(ui, ed),
        Panel::Presentation => {
            ui.horizontal_wrapped(|ui| {
                if ui.button("References…").clicked() {
                    ed.show_references = true;
                }
                if ui.button("Export screenshot…").clicked() {
                    ed.open_screenshot_export();
                }
            });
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
            if let Some((entry, rect)) = target
                .entries
                .iter()
                .find(|(_, rect)| if horizontal { pointer.x < rect.center().x } else { pointer.y < rect.center().y })
            {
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
