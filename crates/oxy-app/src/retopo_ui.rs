//! The Retopology window and the cage drawn over the viewport (RFC 0012).

use crate::editor::{Drag, Editor};
use crate::retopo::{DrawMode, Hit, RetopoDrag};
use egui::{Color32, RichText, Stroke};
use glam::Vec2;

const HELP: &[(&str, &str)] = &[
    ("Click", "place a point on the surface"),
    ("Drag", "move a point, edge or face (drop a point on another to weld)"),
    ("Shift", "preview a quad from the nearest points; click to make it"),
    ("Shift+drag", "relax the points under the cursor"),
    ("Tab+drag", "pull a new quad out of a border edge"),
    ("Ctrl+click", "insert an edge loop across an edge"),
    ("Ctrl+Shift+click", "delete a point or face"),
    ("Alt+click", "pin or unpin a point, edge or face (relax leaves pins)"),
];

/// The tool's window: counts, relax settings, the controls, and Done (Esc).
pub fn window(ctx: &egui::Context, ed: &mut Editor) {
    if ed.retopo.is_none() {
        return;
    }
    finish_on_escape(ctx, ed);
    if ed.retopo.is_none() {
        return;
    }
    let screen = ctx.content_rect();
    egui::Window::new("Retopology")
        .collapsible(true)
        .resizable(false)
        .pivot(egui::Align2::RIGHT_BOTTOM)
        .default_pos(egui::pos2(screen.right() - 340.0, screen.bottom() - 40.0))
        .default_open(true)
        .show(ctx, |ui| {
            ui.set_max_width(340.0);
            controls(ui, ed, true);
        });
}

pub fn finish_on_escape(ctx: &egui::Context, ed: &mut Editor) {
    if ed.retopo.is_some()
        && !matches!(ed.drag, Drag::Retopo(_))
        && !ctx.egui_wants_keyboard_input()
        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        && !ed.retopo_cancel_strip()
    {
        ed.finish_retopo();
    }
}

pub(crate) fn draw_controls(ui: &mut egui::Ui, ed: &mut Editor) {
    ed.retopo_prune_strip();
    let busy = ed.job.is_some();
    let Some(r) = ed.retopo.as_mut() else { return };
    let previous = r.mode;
    for (mode, label, help) in [
        (DrawMode::Points, "Points", "Place and edit points on the source mesh"),
        (DrawMode::Contour, "Contour", "Drag two cuts across a limb to bridge their rings with quads"),
        (DrawMode::Strip, "Draw strip", "Drag along the source mesh. Start on a cage border edge to extend the cage."),
        (DrawMode::Strokes, "Strokes", "Draw successive boundaries to fill the space between them with quads"),
        (DrawMode::Slide, "Edge slide", "Drag an edge or its loop along the cage on the reference surface"),
    ] {
        ui.selectable_value(&mut r.mode, mode, label).on_hover_text(help);
    }
    if r.mode != previous {
        r.strip = None;
    }

    match r.mode {
        DrawMode::Points => {}
        DrawMode::Slide => {
            ui.checkbox(&mut r.slide_loop, "Slide edge loop")
                .on_hover_text("Slide the connected edge loop. Clear to slide just the edge under the cursor.");
        }
        DrawMode::Contour => {
            let changed = ui
                .add_enabled(!busy, egui::DragValue::new(&mut r.contour_points).range(4..=48).suffix(" points"))
                .on_hover_text("Points around the full ring. A mirrored contour rounds up to an even number.")
                .changed();
            if ui.add_enabled(!busy, egui::Button::new("New strip")).clicked() || changed {
                r.guide = None;
                r.guide_redo = None;
            }
        }
        DrawMode::Strokes => {
            let changed = ui
                .add_enabled(!busy, egui::DragValue::new(&mut r.stroke_segments).range(1..=48).prefix("Segments "))
                .changed();
            let reset =
                ui.add_enabled(!busy, egui::Button::new("New patch")).on_hover_text("Start a separate patch").clicked();
            if changed || reset {
                r.guide = None;
                r.guide_redo = None;
            }
        }
        DrawMode::Strip => {
            let width = ui
                .add_enabled(
                    !busy,
                    egui::DragValue::new(&mut r.strip_width)
                        .range(4.0..=240.0)
                        .speed(1.0)
                        .prefix("Width ")
                        .suffix(" pt")
                        .update_while_editing(false),
                )
                .on_hover_text("Width across the stroke. A snapped start uses the width of the border edge.");
            let segments = ui.add_enabled(
                !busy,
                egui::DragValue::new(&mut r.strip_segments)
                    .range(1..=crate::retopo::strip::MAX_SEGMENTS)
                    .prefix("Segments ")
                    .update_while_editing(false),
            );
            let changed = [&width, &segments]
                .iter()
                .any(|response| (response.changed() && !response.dragged()) || response.drag_stopped());
            let ready = r.strip.as_ref().is_some_and(|p| p.rows.is_some());
            let apply = ui.add_enabled(!busy && ready && !changed, egui::Button::new("Apply strip")).clicked();
            let cancel = ui.add_enabled(r.strip.is_some(), egui::Button::new("Cancel strip")).clicked();
            if cancel {
                ed.retopo_cancel_strip();
            } else if changed {
                ed.retopo_refresh_strip();
            } else if apply {
                ed.retopo_apply_strip();
            }
        }
    }
}

pub(crate) fn mirror_control(ui: &mut egui::Ui, r: &mut crate::retopo::Retopo) {
    let changed = ui
        .checkbox(&mut r.mirror, "Mirror across X")
        .on_hover_text(
            "Mirror retopology across the piece's X symmetry plane. Draw a cut on one side of a centered limb to share the Contour seam vertices.",
        )
        .changed();
    if changed {
        r.strip = None;
        r.guide = None;
        r.guide_redo = None;
    }
}

pub fn controls(ui: &mut egui::Ui, ed: &mut Editor, show_help: bool) {
    let mut unpin_all = false;
    let surface = ed.retopo.as_ref().map(|r| r.surface);
    let surface_name =
        surface.and_then(|s| ed.scene.index_of(s)).map(|i| ed.scene.pieces[i].name.clone()).unwrap_or_default();
    let in_place = ed.retopo.as_ref().is_some_and(|r| r.cage_piece == Some(r.surface));
    let has_levels = ed
        .retopo
        .as_ref()
        .and_then(|r| r.cage_piece)
        .and_then(|id| ed.scene.get(id))
        .is_some_and(|p| p.multires.is_some());
    let counts = ed.retopo_cage().map(|c| (c.quad_count(), c.triangle_count(), c.dot_count()));
    let pinned = ed.retopo_cage().map_or(0, |c| c.pinned_count());
    let action = if in_place { "Editing" } else { "Drawing on" };
    ui.label(RichText::new(format!("{action} {surface_name}")).strong());
    if !in_place
        && ui
            .button("Edit active mesh")
            .on_hover_text("Work directly on the selected piece, up to 100,000 polygons")
            .clicked()
    {
        ed.retopo_edit_active();
    }
    if let Some((q, t, d)) = counts {
        ui.label(RichText::new(format!("{q} quads, {t} triangles, {d} loose points")).weak().small());
    }
    ui.add_space(4.0);
    let help = |ui: &mut egui::Ui| {
        egui::Grid::new("retopo_help").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
            for (k, what) in HELP {
                ui.label(RichText::new(*k).monospace().small());
                ui.label(RichText::new(*what).small());
                ui.end_row();
            }
        });
    };
    if show_help {
        help(ui);
    } else {
        ui.collapsing("Gestures", help);
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| draw_controls(ui, ed));
    if let Some(r) = ed.retopo.as_mut() {
        egui::Grid::new("retopo_relax").num_columns(2).show(ui, |ui| {
            ui.label("Relax strength");
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut r.relax_strength, 0.05..=1.0)));
            ui.end_row();
            ui.label("Relax radius");
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut r.relax_radius_pt, 10.0..=200.0).suffix(" pt")));
            ui.end_row();
            ui.label("Pinned");
            ui.horizontal(|ui| {
                ui.label(format!("{pinned} points"));
                if ui
                    .add_enabled(pinned > 0, egui::Button::new("Unpin all"))
                    .on_hover_text("Let relax move every point again (Alt+click pins or unpins points)")
                    .clicked()
                {
                    unpin_all = true;
                }
            });
            ui.end_row();
            ui.label("Symmetry");
            mirror_control(ui, r);
            ui.end_row();
        });
    }
    ui.add_space(4.0);
    ui.separator();
    ui.label(RichText::new("Detail").strong());
    if has_levels {
        ui.label("Move or relax points at this level. Keep this level only to change topology.");
        if ui
            .add_enabled(ed.job.is_none(), egui::Button::new("Keep this level only"))
            .on_hover_text("Remove the other subdivision levels in one undo step.")
            .clicked()
        {
            ed.retopo_keep_level();
        }
    }
    ui.horizontal_wrapped(|ui| {
        let can = !in_place && !has_levels && counts.is_some_and(|c| c.0 + c.1 > 0) && ed.job.is_none();
        let mut levels = ed.retopo.as_ref().map_or(3, |r| r.project_levels);
        ui.add(crate::widgets::Bar(egui::Slider::new(&mut levels, 1..=5).text("levels")));
        if let Some(r) = ed.retopo.as_mut() {
            r.project_levels = levels;
        }
        if ui
            .add_enabled(can, egui::Button::new("Subdivide and project"))
            .on_hover_text("Add subdivision levels to the retopology mesh, each moved onto the sculpt, so the top level carries its detail and level 1 stays your quads. One undo step.")
            .clicked()
        {
            ed.retopo_project_detail(levels);
        }
    });
    ui.add_space(4.0);
    let mut done = false;
    ui.horizontal(|ui| {
        if ui.add_enabled(ed.job.is_none() && ed.can_undo(), egui::Button::new("Undo")).clicked() {
            ed.undo();
        }
        if ui.add_enabled(ed.job.is_none() && ed.can_redo(), egui::Button::new("Redo")).clicked() {
            ed.redo();
        }
        done = ui.button("Done").on_hover_text("Close the tool; the new mesh stays as a piece (Esc)").clicked();
    });
    if unpin_all {
        ed.retopo_unpin_all();
    }
    if done {
        ed.finish_retopo();
    }
}

/// Colors of the cage.
const FACE: Color32 = Color32::from_rgba_premultiplied(11, 25, 41, 70);
const EDGE: Color32 = Color32::from_rgb(120, 200, 255);
const POINT: Color32 = Color32::from_rgb(235, 240, 250);
const QUAD_PREVIEW: Color32 = Color32::from_rgba_premultiplied(22, 73, 35, 110);
const TRI_PREVIEW: Color32 = Color32::from_rgba_premultiplied(56, 30, 73, 110);
const DELETE: Color32 = Color32::from_rgb(240, 90, 80);

/// The cage over the viewport: faces, edges and points in front of the
/// surface, what the pointer is over, and the face Shift would make.
pub fn overlay(ui: &egui::Ui, ed: &mut Editor, canvas: egui::Rect) {
    if ed.retopo.is_none() {
        return;
    }
    ed.retopo_sync();
    ed.retopo_refresh_view();
    ed.retopo_prune_strip();
    let (Some(r), Some(cage)) = (ed.retopo.as_ref(), ed.retopo_cage()) else { return };
    let painter = ui.painter_at(canvas);
    let ppp = ed.pixels_per_point.max(0.1);
    let to_ui = |v: Vec2| egui::pos2(v.x / ppp, v.y / ppp);
    let at = |v: u32| r.screen.get(v as usize).copied().flatten().map(to_ui);
    let accent = ed.accent_color();

    if let Some(guide) = r.guide.as_ref().filter(|g| {
        !g.attached
            && g.mode == r.mode
            && (g.mirror == ed.retopo_mirror() || g.mode == DrawMode::Contour && g.mirror.is_none())
    }) {
        let points = &guide.points;
        let edge_count = if guide.mode == DrawMode::Contour { points.len() } else { points.len() - 1 };
        let line = |a, b| {
            if let (Some(a), Some(b)) = (ed.retopo_project(a), ed.retopo_project(b)) {
                painter.line_segment([to_ui(a), to_ui(b)], Stroke::new(2.0, accent));
            }
        };
        for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)).take(edge_count) {
            line(a, b);
            // Contour already stores a complete ring with the reflected side.
            if guide.mode == DrawMode::Strokes
                && let Some(mirror) = guide.mirror
                && (a.x != mirror.cx || b.x != mirror.cx)
            {
                line(mirror.reflect(a), mirror.reflect(b));
            }
        }
    }

    let mut fill = egui::Mesh::default();
    for triangle in r.visible_faces.iter().flatten() {
        let start = fill.vertices.len() as u32;
        for &point in triangle {
            fill.colored_vertex(to_ui(point), FACE);
        }
        fill.add_triangle(start, start + 1, start + 2);
    }
    if !fill.is_empty() {
        painter.add(egui::Shape::mesh(fill));
    }
    for edge in &r.visible_edges {
        painter.line_segment(edge.points.map(to_ui), Stroke::new(1.5, EDGE));
    }
    let open = cage.open_vertices();
    let used = cage.used();
    for v in 0..cage.positions.len() as u32 {
        if let Some(p) = at(v) {
            let loose = !used[v as usize];
            let radius = if loose { 4.5 } else { 3.0 };
            if cage.is_pinned(v) {
                // Pinned: a square in the accent colour, so it stands out from points relax can move.
                let rect = egui::Rect::from_center_size(p, egui::vec2(8.0, 8.0));
                painter.rect(
                    rect,
                    1.0,
                    accent,
                    Stroke::new(1.0, Color32::from_black_alpha(200)),
                    egui::StrokeKind::Middle,
                );
                continue;
            }
            let fill = if open[v as usize] { POINT } else { EDGE };
            painter.circle(p, radius, fill, Stroke::new(1.0, Color32::from_black_alpha(160)));
        }
    }

    let drawing_path = matches!(&ed.drag, Drag::Retopo(drag) if matches!(**drag, RetopoDrag::Path(_)));
    if !drawing_path && let Some(preview) = r.strip.as_ref() {
        for quad in preview.quads() {
            let pts: Option<Vec<_>> = quad.into_iter().map(|p| ed.retopo_project(p).map(to_ui)).collect();
            if let Some(pts) = pts {
                painter.add(egui::Shape::convex_polygon(pts, QUAD_PREVIEW, Stroke::new(1.5, accent)));
            }
        }
    }

    let Some(pointer) = ed.pointer else { return };
    let m = ed.active_modifiers();
    // A drag in progress.
    if let Drag::Retopo(d) = &ed.drag {
        match d.as_ref() {
            RetopoDrag::Path(stroke) => {
                if let Some([a, b]) = stroke.start_border()
                    && let (Some(a), Some(b)) = (ed.retopo_project(a), ed.retopo_project(b))
                {
                    painter.line_segment([to_ui(a), to_ui(b)], Stroke::new(3.0, accent));
                }
                painter.add(egui::Shape::line(
                    stroke.points.iter().copied().map(to_ui).collect(),
                    Stroke::new(2.0, accent),
                ));
            }
            RetopoDrag::Contour { start } => {
                if let Some(end) = ed.pointer {
                    painter.line_segment([to_ui(*start), to_ui(end)], Stroke::new(2.0, accent));
                }
            }
            RetopoDrag::Extend { a, b, start } => {
                if let Some((pa, pb)) = ed.retopo_extend_points(*a, *b, *start, pointer) {
                    let pts: Option<Vec<egui::Pos2>> =
                        [at(*a), at(*b), ed.retopo_project(pb).map(to_ui), ed.retopo_project(pa).map(to_ui)]
                            .into_iter()
                            .collect();
                    if let Some(pts) = pts {
                        painter.add(egui::Shape::convex_polygon(pts, QUAD_PREVIEW, Stroke::new(1.5, EDGE)));
                    }
                }
            }
            RetopoDrag::Shift { relaxing: true, .. } => {
                let radius = r.relax_radius_pt;
                painter.circle_stroke(to_ui(pointer), radius, Stroke::new(1.5, accent));
            }
            _ => {}
        }
        return;
    }
    if m.shift && !m.ctrl {
        // The face Shift+click would make, or the relax brush.
        match ed.retopo_face_preview(pointer) {
            Some(verts) => {
                let pts: Option<Vec<egui::Pos2>> = verts.iter().map(|&v| at(v)).collect();
                if let Some(pts) = pts {
                    let fill = if verts.len() == 4 { QUAD_PREVIEW } else { TRI_PREVIEW };
                    painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::new(1.5, Color32::WHITE)));
                }
            }
            None => {
                painter.circle_stroke(to_ui(pointer), r.relax_radius_pt, Stroke::new(1.0, accent.gamma_multiply(0.6)));
            }
        }
        return;
    }
    if r.mode == DrawMode::Strip && !m.ctrl && !m.alt && !ed.tab_held {
        return;
    }
    let color = if m.ctrl && m.shift { DELETE } else { accent };
    let hit = if r.mode == DrawMode::Slide && !m.ctrl && !m.alt && !ed.tab_held {
        ed.retopo_edge_at(pointer)
    } else {
        ed.retopo_hit(pointer)
    };
    match hit {
        Some(Hit::Vertex(v)) => {
            if let Some(p) = at(v) {
                painter.circle_stroke(p, 7.0, Stroke::new(2.0, color));
            }
        }
        Some(Hit::Edge(a, b, t)) => {
            if let Some(edge) = r.visible_edge_at(a, b, t) {
                let [pa, pb] = edge.points.map(to_ui);
                painter.line_segment([pa, pb], Stroke::new(3.0, color));
                if m.ctrl && !m.shift {
                    // Where the new loop would cross this edge.
                    let [start, end] = edge.range;
                    let along = ((t - start) / (end - start).max(1e-6)).clamp(0.0, 1.0);
                    painter.circle_filled(pa.lerp(pb, along), 4.0, color);
                }
            }
        }
        Some(Hit::Face(f)) => {
            if let Some(fragments) = r.visible_faces.get(f) {
                let mut fill = egui::Mesh::default();
                for triangle in fragments {
                    let start = fill.vertices.len() as u32;
                    for &point in triangle {
                        fill.colored_vertex(to_ui(point), color.gamma_multiply(0.35));
                    }
                    fill.add_triangle(start, start + 1, start + 2);
                }
                painter.add(egui::Shape::mesh(fill));
            }
        }
        None => {}
    }
}
