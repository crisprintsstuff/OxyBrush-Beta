//! Hand-drawn icons and small widgets that make the interface friendlier.
//!
//! Every icon is painted procedurally with egui's painter: original work
//! (no icon fonts or third-party assets), crisp at any UI scale, and
//! automatically consistent with the theme colors.
//!
//! Brush icons show a cross-section of the surface: the clay profile after
//! the brush, with a dashed line for the surface before it where that helps
//! explain the effect (Smooth, Flatten, Pinch…).

use egui::{Color32, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};
use oxy_sculpt::BrushKind;

pub const ACCENT: Color32 = Color32::from_rgb(0xE0, 0x7A, 0x4F);
pub const MASK_BLUE: Color32 = Color32::from_rgb(110, 150, 255);
#[allow(dead_code)]
const PAINT_TEAL: Color32 = Color32::from_rgb(70, 180, 160);
const GROUP_AMBER: Color32 = Color32::from_rgb(230, 160, 60);
const CLAY_TOP: Color32 = Color32::from_rgb(0xD9, 0x9A, 0x78);
const CLAY_BOTTOM: Color32 = Color32::from_rgb(0x7A, 0x45, 0x30);
const CLAY_EDGE: Color32 = Color32::from_rgb(0xF2, 0xC2, 0xA4);
#[allow(dead_code)]
const GHOST: Color32 = Color32::from_gray(150);

pub(crate) fn preview_tint_checkbox(ui: &mut Ui, enabled: &mut bool) {
    ui.checkbox(enabled, "Preview tint")
        .on_hover_text("Tint modeling previews blue. Turn off to show them with their viewport material.");
}

pub(crate) fn bake_resolution(ui: &mut Ui, resolution: &mut Option<u32>, max: u32) {
    ui.horizontal(|ui| {
        ui.label("Bake resolution");
        egui::ComboBox::from_id_salt("bake-resolution")
            .selected_text(resolution.map_or_else(|| "Match preview".into(), |cells| cells.to_string()))
            .show_ui(ui, |ui| {
                ui.selectable_value(resolution, None, "Match preview");
                for cells in [128, 256, 384, 512].into_iter().filter(|&cells| cells <= max) {
                    ui.selectable_value(resolution, Some(cells), cells.to_string());
                }
            })
            .response
            .on_hover_text("Cells along the bake grid’s longest side. Higher values take longer and use more memory.");
    });
}

/// One-line explanation of each brush, shown in tooltips.
pub fn brush_description(k: BrushKind) -> &'static str {
    match k {
        BrushKind::Draw => "Raises the surface into a soft bump. Alt carves in.",
        BrushKind::Clay => "Builds up flat-topped layers of clay. Alt removes clay.",
        BrushKind::ClayStrips => "Lays down square strips of clay, like a flat tool.",
        BrushKind::Smooth => "Evens out bumps and noise. Hold Shift with any brush.",
        BrushKind::Inflate => "Puffs the surface outward along its normals. Alt deflates.",
        BrushKind::Flatten => "Pushes the surface toward a flat plane.",
        BrushKind::Amplify => {
            "Exaggerates existing bumps and recesses. Alt reduces that contrast without smoothing the form away."
        }
        BrushKind::SceneProject => {
            "Projects the surface onto other visible pieces in the scene. Alt projects along the surface normal instead of the view."
        }
        BrushKind::Pinch => "Pulls the surface together to sharpen edges and ridges.",
        BrushKind::Crease => "Cuts a sharp groove, for wrinkles and folds. Alt raises a ridge.",
        BrushKind::Layer => "Raises an even plateau of fixed height, however often you go over it.",
        BrushKind::Grab => "Drag to move a whole region of the surface. Alt moves it along the surface normal.",
        BrushKind::SnakeHook => {
            "Pulls out long shapes like horns and tentacles. Alt pulls straight out along the normal."
        }
        BrushKind::TopoMove => "Moves only the connected surface under the brush; nearby separate parts stay put.",
        BrushKind::Polish => "Flattens small bumps without shrinking the form.",
        BrushKind::PlanarTrim => "Cuts the surface down to a plane. Alt fills up to it.",
        BrushKind::Noise => "Adds procedural surface noise. Adjust the noise scale below.",
        BrushKind::SharpCrease => {
            "Cuts a crisp V-shaped crease along the stroke, for hard folds, seams and panel lines. Alt raises a sharp ridge."
        }
        BrushKind::KelvinGrab => {
            "Pulls the surface and its surroundings elastically. Alt pulls along the surface normal."
        }
        BrushKind::KelvinTwist => "Drag sideways to twist around the contact normal. Alt reverses the twist.",
        BrushKind::KelvinScale => {
            "Drag up to expand or down to contract around the contact. Alt reverses the response."
        }
        BrushKind::CurveMove => {
            "Draw a curve along a part (an arm, a tail), then drag its points: the mesh around it bends and stretches to follow. Masked areas stay put."
        }
        BrushKind::Mask => "Paints a mask that protects areas from other brushes. Alt unmasks.",
        BrushKind::Paint => "Paints color onto the surface. Hold Shift to smooth colors or Alt to erase paint.",
        BrushKind::PaintGroups => {
            "Paints face groups: each stroke makes a new group. Alt grows the group where the stroke starts."
        }
        BrushKind::InsertPrimitive => "Inserts 3D primitives onto the surface with auto-masking.",
        BrushKind::Tube => {
            "Drag a path to add a tube along it to this piece (horns, tentacles, cables). Drag its points to reshape it, Shift+drag for thickness, then Accept."
        }
        BrushKind::PlaneClip => {
            "Flattens geometry to a screen-drawn plane (Curve) or flattens inside a rectangle, lasso, circle or ellipse. Alt flips the side or region."
        }
        BrushKind::LineSplit => {
            "Adds edges along the drawn line or shape and creates a face group. Hold Alt to group the opposite side or the outside of a closed shape."
        }
        BrushKind::CutAway => {
            "Trims away one side of a screen-drawn plane and caps it (Curve), or removes faces inside a closed shape and closes the holes. Alt flips the side or region."
        }
    }
}

fn bump(x: f32, w: f32) -> f32 {
    (-(x / w) * (x / w)).exp()
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Surface height after the brush at `x` in -1..1 (0 = untouched; ~±0.8 max).
pub fn brush_profile(k: BrushKind, x: f32) -> f32 {
    let a = x.abs();
    match k {
        BrushKind::Draw => 0.55 * bump(x, 0.42),
        BrushKind::Clay => 0.42 * (1.7 * bump(x, 0.55)).min(1.0),
        BrushKind::ClayStrips => 0.32 * smoothstep(0.62, 0.5, a) + 0.14 * smoothstep(0.32, 0.24, a),
        BrushKind::Smooth => 0.06 * (x * 9.0).sin() * bump(x, 0.7),
        BrushKind::Inflate => 0.62 * (1.0 - (x / 0.72).powi(2)).max(0.0).sqrt(),
        BrushKind::Flatten | BrushKind::PlanarTrim => (0.6 * bump(x, 0.5)).min(0.28),
        // A taller, sharper bump than Flatten's ghost: detail pushed further out.
        BrushKind::Amplify => 0.85 * bump(x, 0.38),
        // A soft mound pulled down onto a flat target underneath.
        BrushKind::SceneProject => 0.22 * bump(x, 0.55) + 0.12 * smoothstep(0.7, 0.35, a),
        BrushKind::Pinch => 0.6 * (-a / 0.13).exp(),
        BrushKind::Crease => -0.45 * (1.0 - a / 0.3).max(0.0) + 0.1 * bump(a - 0.42, 0.16),
        // A narrow V with straight walls and a crisp shoulder.
        BrushKind::SharpCrease => -0.6 * (1.0 - a / 0.16).max(0.0) + 0.06 * bump(a - 0.24, 0.08),
        BrushKind::Layer => 0.3 * smoothstep(0.62, 0.52, a),
        BrushKind::Grab => 0.55 * bump(x - 0.3, 0.38),
        BrushKind::SnakeHook => 0.85 * bump(x - 0.1, 0.13) + 0.1 * bump(x, 0.5),
        BrushKind::TopoMove => {
            0.28 * smoothstep(0.3, 0.2, (x + 0.5).abs()) + 0.5 * smoothstep(0.3, 0.2, (x - 0.45).abs())
        }
        BrushKind::KelvinGrab => 0.52 * bump(x - 0.25, 0.35) - 0.14 * bump(x + 0.42, 0.25),
        BrushKind::KelvinTwist => 0.38 * (x * 3.8).sin() * bump(x, 0.62),
        BrushKind::KelvinScale => 0.46 * bump(x, 0.28) - 0.18 * bump(a - 0.55, 0.22),
        BrushKind::CurveMove => 0.5 * bump(x - 0.35, 0.3) + 0.22 * bump(x + 0.15, 0.45),
        BrushKind::Polish => 0.32 * bump(x, 0.6),
        BrushKind::Noise => {
            (0.1 * ((x * 13.0).sin() + 0.6 * (x * 29.0 + 1.0).sin() + 0.4 * (x * 47.0 + 2.0).sin()) + 0.08)
                * bump(x, 0.6)
        }
        BrushKind::Mask => 0.18 * bump(x, 0.8),
        // Paint leaves the shape alone: the same gentle surface, wider.
        BrushKind::Paint => 0.14 * bump(x, 1.1),
        // Flat, like Paint: groups don't change the shape.
        BrushKind::PaintGroups => 0.12 * bump(x, 1.2),
        BrushKind::InsertPrimitive => 0.65 * bump(x, 0.35),
        // A tube rising out of the surface and curling over.
        BrushKind::Tube => 0.5 * bump(x + 0.2, 0.18) + 0.35 * bump(x - 0.25, 0.22),
        BrushKind::PlaneClip => 0.38 * (x + 0.5).clamp(0.0, 1.0),
        BrushKind::LineSplit => 0.48 * bump(x - 0.2, 0.3) - 0.2 * bump(x + 0.4, 0.25),
        BrushKind::CutAway => {
            if x > 0.05 {
                0.42
            } else {
                -0.25 * bump(x + 0.4, 0.35)
            }
        }
    }
}

/// Surface before the brush, drawn dashed where it explains the effect.
#[allow(dead_code)]
fn brush_ghost(k: BrushKind, x: f32) -> Option<f32> {
    match k {
        BrushKind::Smooth => Some(0.26 * (x * 9.0).sin() * bump(x, 0.7)),
        BrushKind::Flatten | BrushKind::PlanarTrim => Some(0.6 * bump(x, 0.5)),
        BrushKind::Amplify => Some(0.45 * bump(x, 0.45)),
        BrushKind::SceneProject => Some(0.55 * bump(x, 0.5)),
        BrushKind::Pinch => Some(0.38 * bump(x, 0.42)),
        BrushKind::Grab => Some(0.55 * bump(x + 0.3, 0.38)),
        BrushKind::KelvinGrab => Some(0.48 * bump(x + 0.25, 0.35)),
        BrushKind::KelvinTwist => Some(0.0),
        BrushKind::KelvinScale => Some(0.25 * bump(x, 0.5)),
        BrushKind::TopoMove => Some(0.28 * smoothstep(0.3, 0.2, (x - 0.45).abs())),
        BrushKind::Polish => Some(0.32 * bump(x, 0.6) + 0.07 * (x * 15.0).sin() * bump(x, 0.6)),
        _ => None,
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn arrow(p: &Painter, from: Pos2, to: Pos2, stroke: Stroke) {
    p.line_segment([from, to], stroke);
    let d = (to - from).normalized() * 4.0;
    let n = vec2(-d.y, d.x);
    p.line_segment([to, to - d + n * 0.8], stroke);
    p.line_segment([to, to - d - n * 0.8], stroke);
}

/// Paint a brush icon (surface cross-section) into `rect`.
#[allow(dead_code)]
pub fn paint_brush_icon(p: &Painter, rect: Rect, k: BrushKind) {
    // Neutral gray behind the clay profile. The old 0x26, 0x28, 0x2D well was blue.
    p.rect_filled(rect, rounding(5.0), Color32::from_gray(41));
    let r = rect.shrink(3.0);
    let base = r.top() + r.height() * 0.68;
    let amp = r.height() * 0.55;
    let to_x = |x: f32| r.left() + (x + 1.0) * 0.5 * r.width();
    const N: usize = 40;
    let xs: Vec<f32> = (0..=N).map(|i| i as f32 / N as f32 * 2.0 - 1.0).collect();

    // Clay body: a strip of quads from the surface down to the bottom.
    let mut mesh = egui::Mesh::default();
    for &x in &xs {
        let y = base - brush_profile(k, x) * amp;
        let tint = match k {
            BrushKind::Mask => Some(MASK_BLUE),
            BrushKind::Paint => Some(PAINT_TEAL),
            BrushKind::PaintGroups => Some(GROUP_AMBER),
            _ => None,
        };
        let (top, bottom) = match tint.filter(|_| x.abs() < 0.45) {
            Some(t) => (t, lerp_color(t, CLAY_BOTTOM, 0.6)),
            None => (CLAY_TOP, CLAY_BOTTOM),
        };
        mesh.colored_vertex(pos2(to_x(x), y), top);
        mesh.colored_vertex(pos2(to_x(x), r.bottom()), bottom);
    }
    for i in 0..N as u32 {
        let (a, b, c, d) = (2 * i, 2 * i + 1, 2 * i + 2, 2 * i + 3);
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(b, d, c);
    }
    p.add(Shape::mesh(mesh));
    let surface: Vec<Pos2> = xs.iter().map(|&x| pos2(to_x(x), base - brush_profile(k, x) * amp)).collect();
    p.add(Shape::line(surface, Stroke::new(1.2, CLAY_EDGE)));

    if brush_ghost(k, 0.0).is_some() {
        let ghost: Vec<Pos2> =
            xs.iter().filter_map(|&x| brush_ghost(k, x).map(|y| pos2(to_x(x), base - y * amp))).collect();
        p.extend(Shape::dashed_line(&ghost, Stroke::new(1.0, GHOST), 2.5, 2.0));
    }

    let s = Stroke::new(1.4, Color32::WHITE);
    let at = |x: f32, h: f32| pos2(to_x(x), base - h * amp);
    match k {
        BrushKind::Grab => arrow(p, at(-0.55, 0.75), at(0.05, 0.75), s),
        BrushKind::KelvinGrab => arrow(p, at(-0.45, 0.72), at(0.15, 0.72), s),
        BrushKind::KelvinTwist => {
            let pts: Vec<Pos2> = (0..=8)
                .map(|i| {
                    let a = 0.2 + 0.6 * (i as f32 / 8.0);
                    pos2(to_x(0.35 * a.cos()), base - (0.55 + 0.25 * a.sin()) * amp)
                })
                .collect();
            p.add(Shape::line(pts, s));
            arrow(p, at(0.2, 0.72), at(0.3, 0.82), s);
        }
        BrushKind::KelvinScale => {
            arrow(p, at(0.0, 0.55), at(0.0, 0.85), s);
            arrow(p, at(0.0, 0.25), at(0.0, -0.05), s);
        }
        BrushKind::TopoMove => arrow(p, at(0.45, 0.62), at(0.45, 0.9), s),
        BrushKind::SnakeHook => {
            let pts: Vec<Pos2> =
                (0..=8).map(|i| i as f32 / 8.0).map(|t| at(0.3 + 0.35 * t, 0.35 + 0.55 * t.sqrt())).collect();
            p.add(Shape::line(pts, s));
            arrow(p, at(0.6, 0.83), at(0.68, 0.95), s);
        }
        BrushKind::Inflate => {
            for (x0, x1, h0, h1) in [(-0.45, -0.75, 0.55, 0.8), (0.45, 0.75, 0.55, 0.8), (0.0, 0.0, 0.7, 1.0)] {
                arrow(p, at(x0, h0), at(x1, h1), Stroke::new(1.2, Color32::WHITE));
            }
        }
        BrushKind::PlanarTrim => {
            p.line_segment([at(-1.0, 0.28), at(1.0, 0.28)], Stroke::new(1.4, ACCENT));
        }
        BrushKind::PlaneClip => {
            p.line_segment([at(-0.8, -0.1), at(0.8, 0.5)], Stroke::new(1.4, ACCENT));
        }
        BrushKind::LineSplit => {
            p.line_segment([at(-0.8, -0.2), at(0.8, 0.6)], Stroke::new(1.4, Color32::from_rgb(100, 220, 120)));
        }
        BrushKind::CutAway => {
            p.line_segment([at(-0.8, -0.2), at(0.8, 0.6)], Stroke::new(1.4, Color32::from_rgb(240, 100, 100)));
        }
        BrushKind::CurveMove => {
            // The curve through the part, with its control points.
            let pts: Vec<Pos2> =
                (0..=12).map(|i| i as f32 / 12.0).map(|t| at(-0.7 + 1.2 * t, 0.15 + 0.6 * t * t)).collect();
            p.add(Shape::line(pts, Stroke::new(1.4, ACCENT)));
            for t in [0.0f32, 0.5, 1.0] {
                p.circle_filled(at(-0.7 + 1.2 * t, 0.15 + 0.6 * t * t), 2.2, Color32::WHITE);
            }
        }
        _ => {}
    }
}

/// Generic interface icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Undo,
    Redo,
    Frame,
    Ortho,
    Eye,
    EyeOff,
    Mask,
    Groups,
    Plus,
    Up,
    Down,
    Help,
    Sphere,
    Cube,
    Plane,
    /// A standing figure (the human base meshes).
    Human,
    /// An empty frame: a scene with no pieces.
    Empty,
    Open,
    Import,
    Orbit,
    Pan,
    Zoom,
    Solo,
    Shading,
    Xray,
    Wireframe,
    /// Paintbrush for the Paint workspace.
    PaintStroke,
    /// Plug-in block for installable workspaces.
    AddOn,
    Transform,
    /// Perspective lens (focal length).
    Lens,
    /// A floor grid seen in perspective.
    Floor,
    /// A window with a side panel on the right (show / hide the settings panel).
    PanelRight,
    /// The same with the panel on the left.
    PanelLeft,
    /// Poly Edit element modes (#275): a grid of faces with one filled,
    /// with one edge thick, with its corners as dots, and both together
    /// (Auto: what's under the pointer decides).
    ModeFaces,
    ModeEdges,
    ModePoints,
    ModeAuto,
    Selection(crate::editor::SelectShape),
    CutLine,
    /// Drag handle grip (two vertical columns of dots).
    Grip,
    ChevronDown,
    ChevronRight,
    ExpandAll,
    CollapseAll,
}

/// Paint an icon into `rect` with color `c`.
pub fn paint_icon(p: &Painter, rect: Rect, icon: Icon, c: Color32) {
    let ctr = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let s = Stroke::new((r * 0.14).max(1.3), c);
    let arc = |from: f32, to: f32, rad: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|i| {
                let t = from + (to - from) * i as f32 / 16.0;
                ctr + vec2(t.cos(), -t.sin()) * rad
            })
            .collect()
    };
    use std::f32::consts::PI;
    match icon {
        Icon::Undo | Icon::Redo => {
            // Arc over the top ending in a downward arrowhead: on the left for
            // undo (counter-clockwise, "go back"), mirrored for redo.
            let mirror = if icon == Icon::Undo { 1.0 } else { -1.0 };
            let pts: Vec<Pos2> = arc(-0.35 * PI, 1.0 * PI, r * 0.6)
                .into_iter()
                .map(|q| pos2(ctr.x + (q.x - ctr.x) * mirror, q.y + r * 0.12))
                .collect();
            let tip = pts[pts.len() - 1];
            p.add(Shape::line(pts, s));
            let h = r * 0.35;
            p.line_segment([tip, tip + vec2(-h, -h)], s);
            p.line_segment([tip, tip + vec2(h, -h)], s);
        }
        Icon::Frame => {
            let b = Rect::from_center_size(ctr, Vec2::splat(r * 1.5));
            let l = r * 0.45;
            for (corner, dx, dy) in [
                (b.left_top(), 1.0, 1.0),
                (b.right_top(), -1.0, 1.0),
                (b.left_bottom(), 1.0, -1.0),
                (b.right_bottom(), -1.0, -1.0),
            ] {
                p.line_segment([corner, corner + vec2(dx * l, 0.0)], s);
                p.line_segment([corner, corner + vec2(0.0, dy * l)], s);
            }
            p.circle_filled(ctr, r * 0.16, c);
        }
        Icon::Ortho | Icon::Cube => {
            // Isometric cube: three faces.
            let h = r * 0.78;
            let top = ctr + vec2(0.0, -h);
            let lt = ctr + vec2(-h * 0.87, -h * 0.5);
            let rt = ctr + vec2(h * 0.87, -h * 0.5);
            let lb = ctr + vec2(-h * 0.87, h * 0.5);
            let rb = ctr + vec2(h * 0.87, h * 0.5);
            let bot = ctr + vec2(0.0, h);
            if icon == Icon::Cube {
                let f = |k: f32| lerp_color(CLAY_BOTTOM, CLAY_TOP, k);
                p.add(Shape::convex_polygon(vec![top, rt, ctr, lt], f(1.0), Stroke::NONE));
                p.add(Shape::convex_polygon(vec![lt, ctr, bot, lb], f(0.65), Stroke::NONE));
                p.add(Shape::convex_polygon(vec![ctr, rt, rb, bot], f(0.3), Stroke::NONE));
            } else {
                p.add(Shape::closed_line(vec![top, rt, rb, bot, lb, lt], s));
                p.line_segment([lt, ctr], s);
                p.line_segment([rt, ctr], s);
                p.line_segment([ctr, bot], s);
            }
        }
        Icon::Eye | Icon::EyeOff => {
            let w = r * 0.9;
            let mut upper = arc(0.2 * PI, 0.8 * PI, w * 1.25);
            for q in &mut upper {
                q.y += w * 0.72;
            }
            let lower: Vec<Pos2> = upper.iter().map(|q| pos2(q.x, 2.0 * ctr.y - q.y)).collect();
            p.add(Shape::line(upper, s));
            p.add(Shape::line(lower, s));
            p.circle_filled(ctr, r * 0.28, c);
            if icon == Icon::EyeOff {
                p.line_segment([ctr + vec2(-r * 0.8, r * 0.8), ctr + vec2(r * 0.8, -r * 0.8)], s);
            }
        }
        Icon::Mask => {
            p.circle_stroke(ctr, r * 0.7, s);
            let half: Vec<Pos2> = arc(0.5 * PI, 1.5 * PI, r * 0.7);
            p.add(Shape::convex_polygon(half, MASK_BLUE, Stroke::NONE));
        }
        Icon::Groups => {
            let q = r * 0.62;
            let colors = [
                Color32::from_rgb(0xE0, 0x7A, 0x4F),
                Color32::from_rgb(0x6F, 0xB5, 0x8E),
                Color32::from_rgb(0x6E, 0x96, 0xE0),
                Color32::from_rgb(0xD6, 0xC0, 0x5A),
            ];
            for (i, col) in colors.iter().enumerate() {
                let o = vec2(if i % 2 == 0 { -q } else { 0.08 * r }, if i < 2 { -q } else { 0.08 * r });
                p.rect_filled(Rect::from_min_size(ctr + o, Vec2::splat(q * 0.92)), 1.5, *col);
            }
        }
        Icon::Plus => {
            let l = r * 0.6;
            p.line_segment([ctr - vec2(l, 0.0), ctr + vec2(l, 0.0)], s);
            p.line_segment([ctr - vec2(0.0, l), ctr + vec2(0.0, l)], s);
        }
        Icon::Up | Icon::Down => {
            let d = if icon == Icon::Up { -1.0 } else { 1.0 };
            let l = r * 0.5;
            p.add(Shape::line(
                vec![ctr + vec2(-l, -d * l * 0.5), ctr + vec2(0.0, d * l * 0.5), ctr + vec2(l, -d * l * 0.5)],
                s,
            ));
        }
        Icon::ChevronDown => {
            let l = r * 0.55;
            p.add(Shape::line(vec![ctr + vec2(-l, -l * 0.4), ctr + vec2(0.0, l * 0.5), ctr + vec2(l, -l * 0.4)], s));
        }
        Icon::ChevronRight => {
            let l = r * 0.55;
            p.add(Shape::line(vec![ctr + vec2(-l * 0.4, -l), ctr + vec2(l * 0.5, 0.0), ctr + vec2(-l * 0.4, l)], s));
        }
        Icon::ExpandAll => {
            let l = r * 0.48;
            let dy = r * 0.32;
            for y_off in [-dy, dy] {
                p.add(Shape::line(
                    vec![
                        ctr + vec2(-l, y_off - l * 0.35),
                        ctr + vec2(0.0, y_off + l * 0.45),
                        ctr + vec2(l, y_off - l * 0.35),
                    ],
                    s,
                ));
            }
        }
        Icon::CollapseAll => {
            let l = r * 0.48;
            let dx = r * 0.32;
            for x_off in [-dx, dx] {
                p.add(Shape::line(
                    vec![
                        ctr + vec2(x_off - l * 0.35, -l),
                        ctr + vec2(x_off + l * 0.45, 0.0),
                        ctr + vec2(x_off - l * 0.35, l),
                    ],
                    s,
                ));
            }
        }
        Icon::Help => {
            p.circle_stroke(ctr, r * 0.75, s);
            p.text(ctr, egui::Align2::CENTER_CENTER, "?", egui::FontId::proportional(r * 1.1), c);
        }
        Icon::PaintStroke => {
            let point = |x, y| ctr + vec2(x * r, y * r);
            p.add(Shape::closed_line(
                vec![point(-0.25, 0.05), point(0.49, -0.72), point(0.73, -0.48), point(-0.04, 0.27)],
                s,
            ));
            p.add(Shape::line(
                vec![
                    point(-0.27, 0.06),
                    point(-0.57, 0.24),
                    point(-0.72, 0.69),
                    point(-0.32, 0.59),
                    point(-0.04, 0.27),
                ],
                s,
            ));
        }
        Icon::AddOn => {
            let block = Rect::from_center_size(ctr + vec2(0.0, r * 0.08), Vec2::splat(r * 1.12));
            p.rect_stroke(block, r * 0.14, s, egui::StrokeKind::Inside);
            p.line_segment([ctr + vec2(-r * 0.25, -r * 0.47), ctr + vec2(-r * 0.25, -r * 0.8)], s);
            p.line_segment([ctr + vec2(r * 0.25, -r * 0.47), ctr + vec2(r * 0.25, -r * 0.8)], s);
            p.line_segment([ctr + vec2(0.0, r * 0.64), ctr + vec2(0.0, r * 0.85)], s);
        }
        Icon::CutLine => {
            p.line_segment([ctr + vec2(-0.73, 0.58) * r, ctr + vec2(0.73, -0.58) * r], s);
        }
        Icon::Selection(shape) => {
            use crate::editor::SelectShape::*;
            let polygon = |points: &[(f32, f32)]| points.iter().map(|&(x, y)| ctr + vec2(x, y) * r).collect::<Vec<_>>();
            match shape {
                Rectangle => {
                    p.rect_stroke(Rect::from_center_size(ctr, vec2(1.45, 1.05) * r), 0.0, s, egui::StrokeKind::Middle);
                }
                Circle => {
                    p.circle_stroke(ctr, r * 0.63, s);
                }
                Ellipse => {
                    p.add(Shape::ellipse_stroke(ctr, vec2(0.77, 0.44) * r, s));
                }
                Lasso => {
                    let point = |x, y| ctr + vec2(x, y) * r;
                    let knot = point(0.33, 0.28);
                    let bend = point(-0.72, -0.03);
                    for points in [
                        [knot, point(1.24, -0.32), point(-0.39, -1.03), bend],
                        [bend, point(-1.03, 0.65), point(-0.12, 0.62), knot],
                        [knot, point(0.4, 0.53), point(0.57, 0.38), point(0.75, 0.74)],
                    ] {
                        p.add(egui::epaint::CubicBezierShape::from_points_stroke(
                            points,
                            false,
                            Color32::TRANSPARENT,
                            s,
                        ));
                    }
                }
                Curve => {
                    let pts = polygon(&[(-0.75, 0.5), (-0.25, -0.5), (0.29, 0.2), (0.72, -0.38)]);
                    p.add(egui::epaint::CubicBezierShape::from_points_stroke(
                        [pts[0], pts[1], pts[2], pts[3]],
                        false,
                        Color32::TRANSPARENT,
                        s,
                    ));
                    for i in [0, 3] {
                        p.circle_filled(pts[i], 1.6, c);
                    }
                }
            }
        }
        Icon::Sphere => {
            // Shaded clay ball: concentric circles from dark rim to a lit spot.
            let rad = r * 0.85;
            for i in 0..12 {
                let t = i as f32 / 11.0;
                let off = vec2(-0.3, -0.3) * rad * t;
                p.circle_filled(ctr + off, rad * (1.0 - 0.75 * t), lerp_color(CLAY_BOTTOM, CLAY_TOP, t));
            }
        }
        Icon::Human => {
            // A clay figure: head, body, arms and legs.
            let fill = lerp_color(CLAY_BOTTOM, CLAY_TOP, 0.7);
            let limb = Stroke::new(r * 0.22, fill);
            p.circle_filled(ctr + vec2(0.0, -r * 0.68), r * 0.2, fill);
            p.line_segment([ctr + vec2(0.0, -r * 0.42), ctr + vec2(0.0, r * 0.12)], Stroke::new(r * 0.34, fill));
            p.line_segment([ctr + vec2(-r * 0.12, -r * 0.36), ctr + vec2(-r * 0.5, r * 0.15)], limb);
            p.line_segment([ctr + vec2(r * 0.12, -r * 0.36), ctr + vec2(r * 0.5, r * 0.15)], limb);
            p.line_segment([ctr + vec2(-r * 0.09, r * 0.12), ctr + vec2(-r * 0.2, r * 0.9)], limb);
            p.line_segment([ctr + vec2(r * 0.09, r * 0.12), ctr + vec2(r * 0.2, r * 0.9)], limb);
        }
        Icon::Empty => {
            // An empty frame: a scene with nothing in it yet.
            let frame = Rect::from_center_size(ctr, vec2(r * 1.55, r * 1.25));
            p.rect_stroke(frame, r * 0.18, s, egui::StrokeKind::Middle);
        }
        Icon::Plane => {
            let w = r * 0.95;
            let pts = vec![
                ctr + vec2(-w * 0.5, -w * 0.35),
                ctr + vec2(w, -w * 0.35),
                ctr + vec2(w * 0.5, w * 0.35),
                ctr + vec2(-w, w * 0.35),
            ];
            p.add(Shape::convex_polygon(pts, lerp_color(CLAY_BOTTOM, CLAY_TOP, 0.7), Stroke::new(1.0, CLAY_EDGE)));
        }
        Icon::Open => {
            let b = Rect::from_center_size(ctr + vec2(0.0, r * 0.1), vec2(r * 1.6, r * 1.1));
            p.add(Shape::closed_line(
                vec![
                    b.left_top(),
                    b.left_top() + vec2(r * 0.5, 0.0),
                    b.left_top() + vec2(r * 0.65, r * 0.2),
                    b.right_top() + vec2(0.0, r * 0.2),
                    b.right_bottom(),
                    b.left_bottom(),
                ],
                s,
            ));
        }
        Icon::Orbit => {
            // Two curved arrows chasing each other around a dot.
            for (from, to) in [(0.15 * PI, 0.85 * PI), (1.15 * PI, 1.85 * PI)] {
                let pts = arc(from, to, r * 0.7);
                let tip = pts[pts.len() - 1];
                let prev = pts[pts.len() - 3];
                p.add(Shape::line(pts, s));
                let d = (tip - prev).normalized() * r * 0.35;
                let n = vec2(-d.y, d.x);
                p.line_segment([tip, tip - d + n * 0.8], s);
                p.line_segment([tip, tip - d - n * 0.8], s);
            }
            p.circle_filled(ctr, r * 0.14, c);
        }
        Icon::Pan => {
            let l = r * 0.8;
            for d in [vec2(1.0, 0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
                arrow(p, ctr + d * r * 0.15, ctr + d * l, s);
            }
        }
        Icon::Transform => {
            // Three axis arrows from a corner, like the gizmo itself.
            let o = ctr + vec2(-r * 0.5, r * 0.5);
            arrow(p, o, o + vec2(r * 1.25, 0.0), s);
            arrow(p, o, o + vec2(0.0, -r * 1.25), s);
            arrow(p, o, o + vec2(r * 0.8, -r * 0.8), s);
            p.circle_filled(o, s.width * 1.2, c);
        }
        Icon::Zoom => {
            let lens = ctr + vec2(-r * 0.18, -r * 0.18);
            p.circle_stroke(lens, r * 0.5, s);
            p.line_segment(
                [lens + vec2(r * 0.36, r * 0.36), ctr + vec2(r * 0.8, r * 0.8)],
                Stroke::new(s.width * 1.6, c),
            );
        }
        Icon::Xray => {
            let size = Vec2::splat(r * 1.05);
            let back = Rect::from_center_size(ctr + vec2(r * 0.29, -r * 0.29), size);
            let front = Rect::from_center_size(ctr + vec2(-r * 0.29, r * 0.29), size);
            p.rect_stroke(back, 1.0, s, egui::StrokeKind::Inside);
            p.rect_filled(front, 1.0, c.gamma_multiply(0.18));
            p.rect_stroke(front, 1.0, s, egui::StrokeKind::Inside);
        }
        Icon::Shading => {
            // A ball with a shaded hollow: ambient occlusion and cavity.
            p.circle_stroke(ctr, r * 0.75, s);
            p.circle_filled(ctr + vec2(r * 0.18, r * 0.2), r * 0.36, c.gamma_multiply(0.55));
            p.circle_filled(ctr + vec2(-r * 0.3, -r * 0.32), r * 0.12, c);
        }
        Icon::Wireframe => {
            // Isometric cube with visible wireframe edges.
            let h = r * 0.75;
            let w = h * 0.866;
            let top = ctr + vec2(0.0, -h);
            let bot = ctr + vec2(0.0, h);
            let top_l = ctr + vec2(-w, -h * 0.5);
            let top_r = ctr + vec2(w, -h * 0.5);
            let bot_l = ctr + vec2(-w, h * 0.5);
            let bot_r = ctr + vec2(w, h * 0.5);
            p.add(Shape::closed_line(vec![top, top_r, bot_r, bot, bot_l, top_l], s));
            p.line_segment([ctr, top], s);
            p.line_segment([ctr, bot_l], s);
            p.line_segment([ctr, bot_r], s);
        }
        Icon::Solo => {
            p.circle_filled(ctr, r * 0.38, c);
            for i in 0..3 {
                let a = PI * 0.5 + i as f32 * PI * 2.0 / 3.0;
                p.circle_stroke(
                    ctr + vec2(a.cos(), -a.sin()) * r * 0.78,
                    r * 0.16,
                    Stroke::new(1.0, c.gamma_multiply(0.5)),
                );
            }
        }
        Icon::Import => {
            let b = Rect::from_center_size(ctr + vec2(0.0, r * 0.45), vec2(r * 1.5, r * 0.6));
            p.add(Shape::line(vec![b.left_top(), b.left_bottom(), b.right_bottom(), b.right_top()], s));
            arrow(p, ctr + vec2(0.0, -r * 0.85), ctr + vec2(0.0, r * 0.35), s);
        }
        Icon::Lens => {
            // A lens barrel: two rings and a focal-length index mark.
            p.circle_stroke(ctr, r * 0.62, s);
            p.circle_stroke(ctr, r * 0.28, s);
            p.line_segment([ctr + vec2(0.0, -r * 0.62), ctr + vec2(0.0, -r * 0.95)], s);
        }
        Icon::Floor => {
            // A grid on the ground, receding: a trapezoid narrower at the back,
            // with lines running back and across.
            let (back, front) = (ctr.y - r * 0.45, ctr.y + r * 0.6);
            let (bw, fw) = (r * 0.55, r * 0.95);
            let at = |u: f32, v: f32| {
                let y = back + (front - back) * v;
                let half = bw + (fw - bw) * v;
                pos2(ctr.x + half * u, y)
            };
            p.add(Shape::closed_line(vec![at(-1.0, 0.0), at(1.0, 0.0), at(1.0, 1.0), at(-1.0, 1.0)], s));
            let thin = Stroke::new(s.width * 0.75, c);
            for u in [-1.0 / 3.0, 1.0 / 3.0] {
                p.line_segment([at(u, 0.0), at(u, 1.0)], thin);
            }
            for v in [0.42, 0.72] {
                p.line_segment([at(-1.0, v), at(1.0, v)], thin);
            }
        }
        Icon::ModeFaces | Icon::ModeEdges | Icon::ModePoints | Icon::ModeAuto => {
            // A 2×2 grid of quads, seen a little from above.
            let thin = Stroke::new(s.width * 0.6, c.gamma_multiply(0.55));
            let at = |u: f32, v: f32| ctr + vec2((u - 0.5) * 1.5 * r + (v - 0.5) * 0.25 * r, (v - 0.5) * 1.3 * r);
            for k in 0..3 {
                let t = k as f32 / 2.0;
                p.line_segment([at(t, 0.0), at(t, 1.0)], thin);
                p.line_segment([at(0.0, t), at(1.0, t)], thin);
            }
            if matches!(icon, Icon::ModeFaces | Icon::ModeAuto) {
                let quad = vec![at(0.5, 0.0), at(1.0, 0.0), at(1.0, 0.5), at(0.5, 0.5)];
                p.add(Shape::convex_polygon(quad, c.gamma_multiply(0.85), Stroke::NONE));
            }
            if icon == Icon::ModeEdges {
                p.line_segment([at(0.0, 0.5), at(1.0, 0.5)], Stroke::new(s.width * 1.6, c));
            }
            if matches!(icon, Icon::ModePoints | Icon::ModeAuto) {
                for (u, v) in [
                    (0.0, 0.0),
                    (0.5, 0.0),
                    (1.0, 0.0),
                    (0.0, 0.5),
                    (0.5, 0.5),
                    (1.0, 0.5),
                    (0.0, 1.0),
                    (0.5, 1.0),
                    (1.0, 1.0),
                ] {
                    p.circle_filled(at(u, v), s.width * 1.1, c);
                }
            }
        }
        Icon::PanelRight | Icon::PanelLeft => {
            // A window outline with a filled strip down one side: the panel.
            let frame = Rect::from_center_size(ctr, vec2(r * 1.6, r * 1.3));
            p.rect_stroke(frame, r * 0.15, s, egui::StrokeKind::Middle);
            let x = if icon == Icon::PanelRight { frame.right() - r * 0.55 } else { frame.left() + r * 0.55 };
            p.line_segment([pos2(x, frame.top()), pos2(x, frame.bottom())], s);
            let strip = if icon == Icon::PanelRight {
                Rect::from_x_y_ranges(x..=frame.right(), frame.y_range())
            } else {
                Rect::from_x_y_ranges(frame.left()..=x, frame.y_range())
            };
            p.rect_filled(strip.shrink(s.width), r * 0.08, c.gamma_multiply(0.45));
        }
        Icon::Grip => {
            let dx = r * 0.35;
            let dy = r * 0.5;
            let dot_r = (r * 0.15).clamp(1.0, 2.0);
            for x in [-dx, dx] {
                for y in [-dy, 0.0, dy] {
                    p.circle_filled(pos2(ctr.x + x, ctr.y + y), dot_r, c);
                }
            }
        }
    }
}

/// Drag handle with grip dots for reordering items (e.g. pieces in the scene).
pub fn drag_handle(ui: &mut Ui, tooltip: &str) -> Response {
    let size = vec2(14.0, ui.spacing().interact_size.y.max(22.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let fg = if response.hovered() || response.dragged() {
            v.text_color()
        } else {
            v.weak_text_color().linear_multiply(0.55)
        };
        paint_icon(ui.painter(), rect.shrink(1.0), Icon::Grip, fg);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    } else if response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    crate::tips::hover(response, tooltip)
}

/// Square icon button with hover highlight, tooltip and screen-reader label.
pub fn icon_button(ui: &mut Ui, icon: Icon, selected: bool, enabled: bool, tooltip: &str) -> Response {
    let size = Vec2::splat(ui.spacing().interact_size.y.max(26.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| egui::WidgetInfo::selected(Role::Button, enabled, selected, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let accent = v.selection.stroke.color;
        let (selected_bg, selected_stroke) = selected_look(v, 0.45);
        let bg = if selected {
            selected_bg
        } else if response.hovered() && enabled {
            v.widgets.hovered.weak_bg_fill
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if selected && studio_style() { selected_stroke } else { Stroke::NONE };
        ui.painter().rect(rect, 6.0, bg, stroke, egui::StrokeKind::Inside);
        let fg = if !enabled {
            v.weak_text_color().linear_multiply(0.5)
        } else if selected && studio_style() {
            accent
        } else if selected {
            Color32::WHITE
        } else {
            v.text_color()
        };
        paint_icon(ui.painter(), rect.shrink(5.0), icon, fg);
    }
    crate::tips::hover(response, tooltip)
}

/// Compact square icon button (e.g. for section headers).
pub fn small_icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let size = Vec2::splat(22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let bg = if response.hovered() { v.widgets.hovered.weak_bg_fill } else { Color32::TRANSPARENT };
        ui.painter().rect(rect, 4.0, bg, Stroke::NONE, egui::StrokeKind::Inside);
        let fg = if response.hovered() { v.text_color() } else { v.weak_text_color().linear_multiply(0.75) };
        paint_icon(ui.painter(), rect.shrink(3.0), icon, fg);
    }
    crate::tips::hover(response, tooltip)
}

/// Small vector fold/unfold chevron for tree rows.
pub fn fold_chevron(ui: &mut Ui, open: bool, tooltip: &str) -> Response {
    let size = vec2(14.0, 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let fg = if response.hovered() { v.text_color() } else { v.weak_text_color().linear_multiply(0.65) };
        let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
        paint_icon(ui.painter(), rect.shrink(2.0), icon, fg);
    }
    crate::tips::hover(response, tooltip)
}

/// A text toggle chip (e.g. the X/Y/Z symmetry axes).
pub fn chip(ui: &mut Ui, on: &mut bool, text: &str, tooltip: &str) -> Response {
    // Big enough to hit easily, with a pen too.
    let mut r =
        ui.add(egui::Button::selectable(*on, egui::RichText::new(text).strong().size(15.0)).min_size(vec2(32.0, 28.0)));
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    crate::tips::hover(r, tooltip)
}

/// A key name drawn like a keyboard key.
pub fn keycap(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, ui.visuals().widgets.inactive.bg_stroke.color.gamma_multiply(1.6)))
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(rounding(4.0))
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().monospace());
        });
}

/// Brush list row height and icon size (Standard layout, side shelf).
pub const BRUSH_ROW_HEIGHT: f32 = 46.0;
pub const BRUSH_ROW_ICON: f32 = 42.0;

/// One row of the brush shelf: icon, name and shortcut key.
pub fn brush_row(ui: &mut Ui, k: BrushKind, selected: bool, key: Option<&str>) -> Response {
    // Click to pick; drag to rearrange the shelf.
    // Tall enough for an icon that reads at a glance and lines up with the
    // current-brush tile above the list (same centre line).
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), BRUSH_ROW_HEIGHT), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, selected, k.label()));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let (bg, stroke) = if selected {
            selected_look(v, 0.28)
        } else if response.hovered() {
            (v.widgets.hovered.weak_bg_fill, Stroke::NONE)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE)
        };
        ui.painter().rect(rect, 6.0, bg, stroke, egui::StrokeKind::Inside);
        // Centred where the 58 px tile's picture is centred (29 px in).
        let icon = Rect::from_center_size(pos2(rect.left() + 29.0, rect.center().y), Vec2::splat(BRUSH_ROW_ICON));
        let tex = brush_texture(ui.ctx(), k);
        ui.painter().image(tex.id(), icon, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        let text_color = if selected { Color32::WHITE } else { v.text_color() };
        ui.painter().text(
            pos2(icon.right() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            k.label(),
            egui::TextStyle::Button.resolve(ui.style()),
            text_color,
        );
        if let Some(key) = key {
            ui.painter().text(
                pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                key,
                egui::FontId::monospace(11.0),
                v.weak_text_color(),
            );
        }
    }
    crate::tips::hover(response, crate::tips::brush_tip(k, key))
}

/// Square brush icon button (compact layout's icon grid).
pub fn brush_icon_button(ui: &mut Ui, k: BrushKind, selected: bool, size: f32, key: Option<&str>) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, selected, k.label()));
    if ui.is_rect_visible(rect) {
        if sculptor_style() && selected {
            ui.painter().rect_filled(rect.shrink(1.0), 8.0, Color32::from_rgb(40, 42, 48));
        }
        let tex = brush_texture(ui.ctx(), k);
        ui.painter().image(
            tex.id(),
            rect.shrink(2.0),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        let accent = ui.visuals().selection.stroke.color;
        let stroke = if selected {
            if sculptor_style() { Stroke::new(1.0, Color32::from_rgb(72, 76, 85)) } else { Stroke::new(1.5, accent) }
        } else if response.hovered() {
            Stroke::new(1.0, Color32::from_gray(150))
        } else {
            Stroke::NONE
        };
        let corner = if sculptor_style() { 8.0 } else { 6.0 };
        ui.painter().rect_stroke(rect.shrink(1.0), corner, stroke, egui::StrokeKind::Inside);
    }
    crate::tips::hover(response, crate::tips::brush_tip(k, key))
}

/// Large clickable card with an icon, a title and a one-line subtitle.
pub fn card(ui: &mut Ui, icon: Icon, title: &str, subtitle: &str, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(124.0, 112.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, title));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let accent = v.selection.stroke.color;
        let (fill, stroke) = if response.hovered() {
            (v.widgets.hovered.weak_bg_fill, Stroke::new(1.0, accent))
        } else {
            (v.faint_bg_color, Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color))
        };
        ui.painter().rect(rect, 10.0, fill, stroke, egui::StrokeKind::Inside);
        let icon_rect = Rect::from_center_size(rect.center_top() + vec2(0.0, 36.0), Vec2::splat(44.0));
        paint_icon(ui.painter(), icon_rect, icon, v.text_color());
        ui.painter().text(
            rect.center_top() + vec2(0.0, 74.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(14.5),
            v.strong_text_color(),
        );
        ui.painter().text(
            rect.center_top() + vec2(0.0, 93.0),
            egui::Align2::CENTER_CENTER,
            subtitle,
            egui::FontId::proportional(11.0),
            v.weak_text_color(),
        );
    }
    crate::tips::hover(response, tooltip)
}

/// Button you drag on to navigate (orbit, pan, zoom), like dragging in the
/// viewport. Handy with a pen or touch screen. Read `drag_delta()`.
pub fn drag_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let size = Vec2::splat(ui.spacing().interact_size.y.max(30.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let accent = v.selection.stroke.color;
        let bg = if response.dragged() {
            accent.linear_multiply(0.45)
        } else if response.hovered() {
            v.widgets.hovered.weak_bg_fill
        } else {
            v.widgets.inactive.weak_bg_fill
        };
        ui.painter().rect_filled(rect, rounding(6.0), bg);
        paint_icon(ui.painter(), rect.shrink(6.0), icon, v.text_color());
    }
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    crate::tips::hover(response, tooltip)
}

/// A brush preview: a clay ball with the brush's effect pressed into it,
/// shaded with a fixed key light. Computed on the CPU (64 px, cached).
///
/// The clay is drawn in `clay` (linear light). Brushes whose icon shows
/// something else in its own color (Mask's blue, a split line's green half)
/// keep those parts.
pub fn brush_preview_image(k: BrushKind, size: usize, clay: [f32; 3]) -> egui::ColorImage {
    let scale = |f: f32| clay.map(|c| (c * f).min(1.0));
    let lighter = clay.map(|c| c + (1.0 - c) * 0.35);
    let asymmetric = matches!(
        k,
        BrushKind::Grab | BrushKind::SnakeHook | BrushKind::TopoMove | BrushKind::KelvinGrab | BrushKind::KelvinTwist
    );
    let height = |x: f32, y: f32| -> f32 {
        let (u, v) = ((x + 0.05) / 1.05, (y - 0.08) / 1.05);
        if asymmetric { brush_profile(k, u) * bump(v, 0.45) } else { brush_profile(k, (u * u + v * v).sqrt()) }
    };
    let key = egui::Vec2::new(-0.45, 0.55);
    let key_z = 0.7f32;
    let kl = (key.length_sq() + key_z * key_z).sqrt();
    let mut px = Vec::with_capacity(size * size);
    for j in 0..size {
        for i in 0..size {
            let x = (i as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let y = 1.0 - (j as f32 + 0.5) / size as f32 * 2.0;
            let (sx, sy) = (x / 0.92, y / 0.92);
            let rr = sx * sx + sy * sy;
            // Anti-aliased silhouette.
            let edge = ((1.0 - rr.sqrt()) * size as f32 * 0.46).clamp(0.0, 1.0);
            if edge <= 0.0 {
                px.push(Color32::TRANSPARENT);
                continue;
            }
            let nz = (1.0 - rr.min(1.0)).sqrt();
            let e = 2.0 / size as f32;
            let amp = 0.7;
            let gx = (height(sx + e, sy) - height(sx - e, sy)) / (2.0 * e) * amp;
            let gy = (height(sx, sy + e) - height(sx, sy - e)) / (2.0 * e) * amp;
            let n = egui::Vec2::new(sx - gx * nz, sy - gy * nz);
            let nzz = nz.max(0.05);
            let nl = (n.length_sq() + nzz * nzz).sqrt();
            let (nx, ny, nz2) = (n.x / nl, n.y / nl, nzz / nl);
            let diffuse = ((nx * key.x + ny * key.y + nz2 * key_z) / kl).max(0.0);
            let half = {
                let (hx, hy, hz) = (key.x / kl, key.y / kl, key_z / kl + 1.0);
                let hl = (hx * hx + hy * hy + hz * hz).sqrt();
                ((nx * hx + ny * hy + nz2 * hz) / hl).max(0.0)
            };
            let spec = half.powf(28.0) * 0.35;
            let rim = (1.0 - nz2).powi(3) * 0.2;
            let masked = k == BrushKind::Mask && height(sx, sy) > 0.12;
            // Planar Trim shares Flatten's profile; show its cut face as freshly trimmed (lighter).
            let trimmed = k == BrushKind::PlanarTrim && height(sx, sy) > 0.275;
            let base = if masked {
                [0.18, 0.26, 0.6]
            } else if trimmed {
                lighter
            } else if k == BrushKind::PlaneClip {
                [0.72, 0.48, 0.2]
            } else if k == BrushKind::LineSplit {
                if sx > 0.0 { [0.25, 0.65, 0.45] } else { clay }
            } else if k == BrushKind::CutAway {
                if sx > 0.0 { scale(1.2) } else { scale(0.72) }
            } else {
                clay
            };
            let lin = |b: f32| b * (0.1 + diffuse * 0.95) + spec + rim * 0.5;
            let srgb = |l: f32| {
                let l = l.clamp(0.0, 1.0);
                let s = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
                (s * 255.0 + 0.5) as u8
            };
            let a = (edge * 255.0) as u8;
            px.push(Color32::from_rgba_unmultiplied(srgb(lin(base[0])), srgb(lin(base[1])), srgb(lin(base[2])), a));
        }
    }
    egui::ColorImage::new([size, size], px)
}

/// The material's lit sphere as a round image.
pub fn material_image(m: oxy_render::MatcapPreset, size: usize) -> egui::ColorImage {
    let rgba = oxy_render::matcap::generate(m, size as u32);
    let px = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (x, y) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
            let r = ((x / size as f32 * 2.0 - 1.0).powi(2) + (y / size as f32 * 2.0 - 1.0).powi(2)).sqrt();
            let a = ((0.96 - r) * size as f32 * 0.5).clamp(0.0, 1.0);
            Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (a * 255.0) as u8)
        })
        .collect();
    egui::ColorImage::new([size, size], px)
}

/// Texture cached in egui memory under `key`, created once with `make`.
pub fn cached_texture(
    ctx: &egui::Context,
    key: impl std::hash::Hash + std::fmt::Debug,
    make: impl FnOnce() -> egui::ColorImage,
) -> egui::TextureHandle {
    let id = egui::Id::unique(("oxy_tex", key));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let t = ctx.load_texture(format!("{id:?}"), make(), egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

/// Brush preview texture.
pub fn brush_texture(ctx: &egui::Context, k: BrushKind) -> egui::TextureHandle {
    let clay = brush_clay();
    cached_texture(ctx, ("brush", k.label(), clay), || {
        brush_preview_image(k, 64, clay.map_or(CLAY_LINEAR, srgb_to_linear))
    })
}

/// Material preview texture.
pub fn material_texture(ctx: &egui::Context, m: oxy_render::MatcapPreset) -> egui::TextureHandle {
    cached_texture(ctx, ("material", m.label()), || material_image(m, 64))
}

pub enum TilePreview<'a> {
    Texture(&'a egui::TextureHandle),
    RotatedTexture(&'a egui::TextureHandle, f32),
    Color(Color32),
    Icon(Icon),
    Empty,
}

pub fn paint_rotated_texture(ui: &Ui, tex: &egui::TextureHandle, rect: Rect, rotation_deg: f32) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::BLACK);
    let mut mesh = egui::Mesh::with_texture(tex.id());
    mesh.add_rect_with_uv(rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    // Alpha UV is Y-up, while screen positions are Y-down.
    mesh.rotate(egui::emath::Rot2::from_angle(-rotation_deg.to_radians()), rect.center());
    painter.add(Shape::mesh(mesh));
}

/// A large preview tile (brush, alpha, material) with a caption; click to pick.
pub fn tile(ui: &mut Ui, preview: TilePreview<'_>, caption: &str, tooltip: &str, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size + 16.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, tooltip));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let accent = v.selection.stroke.color;
        let img = Rect::from_min_size(rect.min, Vec2::splat(size));
        let stroke =
            if response.hovered() { Stroke::new(1.0, accent) } else { Stroke::new(1.0, Color32::from_gray(52)) };
        ui.painter().rect(img, 6.0, Color32::from_gray(45), stroke, egui::StrokeKind::Inside);
        match preview {
            TilePreview::Texture(t) => {
                ui.painter().image(
                    t.id(),
                    img.shrink(4.0),
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            TilePreview::RotatedTexture(tex, angle) => paint_rotated_texture(ui, tex, img.shrink(4.0), angle),
            TilePreview::Color(color) => {
                ui.painter().rect_filled(img.shrink(5.0), 4.0, color);
            }
            TilePreview::Icon(icon) => {
                paint_icon(ui.painter(), img.shrink(size * 0.30), icon, v.text_color());
            }
            TilePreview::Empty => {
                ui.painter().text(
                    img.center(),
                    egui::Align2::CENTER_CENTER,
                    "None",
                    egui::FontId::proportional(11.0),
                    v.weak_text_color(),
                );
            }
        }
        // Small corner marker hints that the tile opens a picker.
        let c = img.right_bottom() - vec2(6.0, 6.0);
        ui.painter().add(Shape::convex_polygon(
            vec![c + vec2(0.0, -5.0), c, c + vec2(-5.0, 0.0)],
            v.weak_text_color(),
            Stroke::NONE,
        ));
        let text = egui::RichText::new(caption).small();
        let galley = egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            size,
            egui::TextStyle::Small,
        );
        ui.painter().galley(pos2(img.center().x - galley.size().x / 2.0, img.bottom() + 2.0), galley, v.text_color());
    }
    crate::tips::hover(response, tooltip)
}

/// Clickable thumbnail used inside the picker grids.
pub fn thumb(ui: &mut Ui, tex: Option<&egui::TextureHandle>, label: &str, selected: bool, tooltip: &str) -> Response {
    thumb_sized(ui, tex, label, selected, 56.0, tooltip)
}

/// Like [`thumb`] with a chosen image size.
pub fn thumb_sized(
    ui: &mut Ui,
    tex: Option<&egui::TextureHandle>,
    label: &str,
    selected: bool,
    size: f32,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size + 14.0), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::selected(Role::Button, true, selected, label));
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let accent = ui.visuals().selection.stroke.color;
        if sculptor_style() {
            let card_rect = rect.shrink2(vec2(1.0, 1.0));
            let (bg, stroke) = if selected {
                (Color32::from_rgb(40, 42, 48), Stroke::new(1.0, Color32::from_rgb(72, 76, 85)))
            } else if response.hovered() {
                (Color32::from_rgb(34, 36, 42), Stroke::new(1.0, Color32::from_rgb(58, 62, 70)))
            } else {
                (Color32::TRANSPARENT, Stroke::NONE)
            };
            ui.painter().rect(card_rect, 8.0, bg, stroke, egui::StrokeKind::Inside);
            let img = Rect::from_center_size(
                pos2(card_rect.center().x, card_rect.top() + (size - 2.0) * 0.5 + 2.0),
                Vec2::splat(size - 6.0),
            );
            if let Some(t) = tex {
                ui.painter().image(t.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                ui.painter().text(
                    img.center(),
                    egui::Align2::CENTER_CENTER,
                    "None",
                    egui::FontId::proportional(11.0),
                    v.weak_text_color(),
                );
            }
            let text_color = if selected {
                Color32::from_rgb(230, 232, 238)
            } else if response.hovered() {
                Color32::from_rgb(210, 214, 222)
            } else {
                Color32::from_rgb(175, 178, 186)
            };
            let galley = egui::WidgetText::from(egui::RichText::new(label).size(10.5)).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                size - 4.0,
                egui::TextStyle::Small,
            );
            ui.painter().galley(
                pos2(card_rect.center().x - galley.size().x / 2.0, card_rect.bottom() - 15.0),
                galley,
                text_color,
            );
        } else {
            let img = Rect::from_min_size(rect.min, Vec2::splat(size));
            let stroke = if selected {
                Stroke::new(1.5, accent)
            } else if response.hovered() {
                Stroke::new(1.0, Color32::from_gray(140))
            } else {
                Stroke::NONE
            };
            ui.painter().rect(img, 5.0, Color32::from_gray(45), stroke, egui::StrokeKind::Inside);
            if let Some(t) = tex {
                ui.painter().image(
                    t.id(),
                    img.shrink(3.0),
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                ui.painter().text(
                    img.center(),
                    egui::Align2::CENTER_CENTER,
                    "None",
                    egui::FontId::proportional(11.0),
                    v.weak_text_color(),
                );
            }
            let galley = egui::WidgetText::from(egui::RichText::new(label).size(10.0)).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                size,
                egui::TextStyle::Small,
            );
            ui.painter().galley(
                pos2(img.center().x - galley.size().x / 2.0, img.bottom() + 1.0),
                galley,
                v.text_color(),
            );
        }
    }
    crate::tips::hover(response, tooltip)
}

/// Whether the Studio theme's drawing style is on (set by `apply_theme`):
/// quiet section headings with a divider, and selected items as a
/// dark fill with an accent outline rather than an accent-tinted fill.
/// The brush icons' clay color as packed sRGB, or `u32::MAX` for the
/// original terracotta (Theme window > Colors > Brush icons).
static BRUSH_CLAY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);

/// Set the brush icons' clay color (`None`: the original terracotta).
/// Icons in another color are separate cached textures, so a change shows
/// on the next frame.
pub fn set_brush_clay(rgb: Option<[u8; 3]>) {
    let packed = rgb.map_or(u32::MAX, |[r, g, b]| u32::from_be_bytes([0, r, g, b]));
    BRUSH_CLAY.store(packed, std::sync::atomic::Ordering::Relaxed);
}

fn brush_clay() -> Option<[u8; 3]> {
    let packed = BRUSH_CLAY.load(std::sync::atomic::Ordering::Relaxed);
    (packed != u32::MAX).then(|| {
        let [_, r, g, b] = packed.to_be_bytes();
        [r, g, b]
    })
}

/// The original terracotta clay of the brush icons, in linear light.
const CLAY_LINEAR: [f32; 3] = [0.62, 0.26, 0.15];

/// An sRGB color in linear light, as the brush icon shading works.
fn srgb_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|c| {
        let s = c as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    })
}

static STUDIO_STYLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SCULPTOR_STYLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_studio_style(on: bool) {
    STUDIO_STYLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn studio_style() -> bool {
    STUDIO_STYLE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_sculptor_style(on: bool) {
    SCULPTOR_STYLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn sculptor_style() -> bool {
    SCULPTOR_STYLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// How much of the usual corner radius the Studio theme keeps: a little
/// squarer than the other themes, without going sharp.
pub const STUDIO_ROUNDING: f32 = 0.6;

/// A corner radius `r` drawn by the app itself (popups, tiles, swatches),
/// made squarer in the Studio theme to match its widgets.
pub fn rounding(r: f32) -> f32 {
    if studio_style() { r * STUDIO_ROUNDING } else { r }
}

/// A slider that, in the Studio theme, draws its handle as a solid bar with
/// no outline, and in the Sculptor theme draws a pill track with a concentric
/// circle knob. Elsewhere it is egui's slider unchanged.
pub struct Bar<'a>(pub egui::Slider<'a>);

impl egui::Widget for Bar<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        if !studio_style() && !sculptor_style() {
            return ui.add(self.0);
        }
        let layer = ui.layer_id();
        let start = ui.ctx().graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0));
        let slider = if sculptor_style() { self.0.trailing_fill(true) } else { self.0 };
        let response = ui.add(slider);
        let rail = ui.visuals().widgets.inactive.bg_fill;
        if studio_style() {
            ui.ctx().graphics_mut(|g| solid_handle(g.entry(layer), start, rail));
        } else if sculptor_style() {
            let accent = ui.visuals().selection.stroke.color;
            ui.ctx().graphics_mut(|g| concentric_handle(g.entry(layer), start, rail, accent));
        }
        response
    }
}

/// Repaints the slider handle among the shapes from `start` on as a solid
/// bar with no outline (see [`Bar`]). `rail` is the rail's colour, which an
/// idle handle shares.
fn solid_handle(list: &mut egui::layers::PaintList, start: usize, rail: Color32) {
    let handle = list
        .all_entries()
        .enumerate()
        .skip(start)
        .filter_map(|(i, c)| match &c.shape {
            Shape::Rect(r) if r.stroke.width > 0.0 && r.rect.height() > r.rect.width() => Some(i),
            _ => None,
        })
        .last();
    if let Some(i) = handle {
        list.mutate_shape(egui::layers::ShapeIdx(i), |c| {
            if let Shape::Rect(r) = &mut c.shape {
                if r.fill == rail {
                    r.fill = r.stroke.color;
                }
                r.stroke = Stroke::NONE;
            }
        });
    }
}

/// Repaints the slider as a pill-shaped track with a concentric circle handle (Sculptor theme).
fn concentric_handle(list: &mut egui::layers::PaintList, start: usize, rail_fill: Color32, accent: Color32) {
    let entries = list.all_entries();
    let mut rail_idx = None;
    let mut handle_idx = None;

    for (i, c) in entries.enumerate().skip(start) {
        match &c.shape {
            Shape::Rect(r) if r.stroke.width > 0.0 && r.rect.height() > r.rect.width() => {
                handle_idx = Some(i);
            }
            Shape::Rect(r) if r.rect.width() > r.rect.height() && rail_idx.is_none() => {
                rail_idx = Some(i);
            }
            _ => {}
        }
    }

    let Some(h_idx) = handle_idx else { return };

    // Update rail if found: pill shape, dark recessed fill, and subtle 1px border.
    if let Some(r_idx) = rail_idx {
        list.mutate_shape(egui::layers::ShapeIdx(r_idx), |c| {
            if let Shape::Rect(r) = &mut c.shape {
                r.fill = rail_fill;
                r.stroke = Stroke::new(1.0, Color32::from_rgb(60, 63, 72));
                r.corner_radius = egui::CornerRadius::same((r.rect.height() * 0.5).round().min(255.0) as u8);
            }
        });
    }

    // Update trailing fill rect between rail and handle
    if let Some(r_idx) = rail_idx {
        for i in (r_idx + 1)..h_idx {
            list.mutate_shape(egui::layers::ShapeIdx(i), |c| {
                if let Shape::Rect(r) = &mut c.shape {
                    if r.rect.height() > r.rect.width() {
                        return;
                    }
                    r.fill = accent;
                    let rad = (r.rect.height() * 0.5).round().min(255.0) as u8;
                    r.corner_radius = egui::CornerRadius { nw: rad, sw: rad, ne: 0, se: 0 };
                    r.stroke = Stroke::NONE;
                }
            });
        }
    }

    // Replace handle with concentric target knob: outer accent ring, dark gap, solid accent dot.
    list.mutate_shape(egui::layers::ShapeIdx(h_idx), |c| {
        if let Shape::Rect(r) = &mut c.shape {
            let pos = r.rect.center();
            let h = r.rect.height();
            let out_r = (h * 0.58).clamp(8.0, 14.0);
            let mid_r = out_r * 0.72;
            let inner_r = out_r * 0.44;

            let knob_shapes = vec![
                Shape::circle_filled(pos, out_r, accent),
                Shape::circle_filled(pos, mid_r, Color32::from_rgb(44, 45, 50)),
                Shape::circle_filled(pos, inner_r, accent),
            ];
            c.shape = Shape::Vec(knob_shapes);
        }
    });
}

/// Fill and outline for a selected row or tile, with `tint` the strength of
/// the accent fill in the other themes.
pub fn selected_look(v: &egui::Visuals, tint: f32) -> (Color32, Stroke) {
    let accent = v.selection.stroke.color;
    if studio_style() {
        (v.widgets.inactive.weak_bg_fill, Stroke::new(1.0, accent))
    } else if sculptor_style() {
        (Color32::from_rgb(40, 42, 48), Stroke::new(1.0, Color32::from_rgb(72, 76, 85)))
    } else {
        (accent.linear_multiply(tint), Stroke::new(1.0, accent))
    }
}

/// Collapsible inspector section with a consistent header style.
/// `tip` is the hover (and long-press) explanation of the section.
pub fn section<R>(
    ui: &mut Ui,
    title: &str,
    tip: &str,
    default_open: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    section_with_id(ui, title, title, tip, default_open, None, add)
}

pub fn section_with_id<R>(
    ui: &mut Ui,
    id: &str,
    title: &str,
    tip: &str,
    default_open: bool,
    open: Option<bool>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let header = if studio_style() {
        // A thin divider, then the title small and quiet, in the same case as the Graphite style.
        let r = ui.available_rect_before_wrap();
        let y = r.top() + 1.0;
        ui.painter().hline(r.x_range(), y, ui.visuals().widgets.noninteractive.bg_stroke);
        ui.add_space(4.0);
        egui::RichText::new(title).size(12.5).strong().weak()
    } else {
        egui::RichText::new(title).strong().size(14.0)
    };
    let opened = egui::CollapsingHeader::new(header).id_salt(id).default_open(default_open).open(open).show(ui, add);
    crate::tips::hover(opened.header_response.clone(), tip);
    ui.add_space(2.0);
    opened.body_returned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_shape(rect: Rect, fill: Color32, stroke: Stroke) -> Shape {
        Shape::Rect(egui::epaint::RectShape::new(rect, 2.0, fill, stroke, egui::StrokeKind::Inside))
    }

    fn rect_at(list: &egui::layers::PaintList, i: usize) -> egui::epaint::RectShape {
        match &list.all_entries().nth(i).unwrap().shape {
            Shape::Rect(r) => r.clone(),
            s => panic!("not a rect: {s:?}"),
        }
    }

    #[test]
    fn section_stays_open_when_its_title_changes() {
        let ctx = egui::Context::default();
        for (title, open, expected) in
            [("Alpha", None, false), ("Alpha", Some(true), true), ("Alpha: Scales", None, true)]
        {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                assert_eq!(section_with_id(ui, "Alpha", title, "", false, open, |_| ()).is_some(), expected);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn the_studio_slider_handle_is_a_solid_bar() {
        let rail = Color32::from_gray(38);
        let outline = Stroke::new(1.0, Color32::from_gray(190));
        let accent = Color32::from_rgb(230, 120, 40);
        let clip = Rect::EVERYTHING;
        let mut list = egui::layers::PaintList::default();
        // Something painted before the slider: never touched.
        list.add(clip, rect_shape(Rect::from_min_size(pos2(0.0, 0.0), vec2(4.0, 20.0)), rail, outline));
        let start = list.next_idx().0;
        list.add(clip, rect_shape(Rect::from_min_size(pos2(10.0, 0.0), vec2(120.0, 16.0)), rail, Stroke::NONE));
        list.add(clip, rect_shape(Rect::from_min_size(pos2(60.0, -2.0), vec2(6.0, 20.0)), rail, outline));
        list.add(clip, rect_shape(Rect::from_min_size(pos2(140.0, 0.0), vec2(40.0, 18.0)), rail, outline));
        solid_handle(&mut list, start, rail);
        // Idle: filled with the outline's colour, and no outline.
        let h = rect_at(&list, 2);
        assert_eq!(h.fill, outline.color);
        assert_eq!(h.stroke, Stroke::NONE);
        // The rail, the value box and earlier shapes are unchanged.
        assert_eq!(rect_at(&list, 1).fill, rail);
        assert_eq!(rect_at(&list, 3).stroke, outline);
        assert_eq!(rect_at(&list, 0).stroke, outline);

        // Hovered or dragged: keeps its accent fill, still with no outline.
        let mut list = egui::layers::PaintList::default();
        list.add(clip, rect_shape(Rect::from_min_size(pos2(60.0, -2.0), vec2(6.0, 20.0)), accent, outline));
        solid_handle(&mut list, 0, rail);
        assert_eq!(rect_at(&list, 0).fill, accent);
        assert_eq!(rect_at(&list, 0).stroke, Stroke::NONE);
    }

    #[test]
    fn the_sculptor_slider_handle_is_concentric() {
        let rail = Color32::from_gray(32);
        let outline = Stroke::new(1.0, Color32::from_gray(190));
        let accent = Color32::from_rgb(216, 129, 93);
        let clip = Rect::EVERYTHING;
        let mut list = egui::layers::PaintList::default();
        let start = list.next_idx().0;
        list.add(clip, rect_shape(Rect::from_min_size(pos2(10.0, 0.0), vec2(120.0, 16.0)), rail, Stroke::NONE));
        list.add(clip, rect_shape(Rect::from_min_size(pos2(10.0, 0.0), vec2(50.0, 16.0)), rail, Stroke::NONE));
        list.add(clip, rect_shape(Rect::from_min_size(pos2(60.0, -2.0), vec2(6.0, 20.0)), rail, outline));
        concentric_handle(&mut list, start, rail, accent);

        // Rail has pill rounding and stroke
        let r = rect_at(&list, 0);
        assert_eq!(r.fill, rail);
        assert_eq!(r.stroke.width, 1.0);
        assert_eq!(r.corner_radius.nw, 8);

        // Trailing fill has accent
        let fill = rect_at(&list, 1);
        assert_eq!(fill.fill, accent);

        // Handle is replaced with concentric circle shapes
        let handle_shape = &list.all_entries().nth(2).unwrap().shape;
        match handle_shape {
            Shape::Vec(shapes) => {
                assert_eq!(shapes.len(), 3);
            }
            s => panic!("expected Shape::Vec for concentric knob: {s:?}"),
        }
    }

    #[test]
    fn every_brush_has_help_and_a_distinct_icon() {
        let sample = |k: BrushKind| -> Vec<i32> {
            (0..=20).map(|i| (brush_profile(k, i as f32 / 10.0 - 1.0) * 1000.0) as i32).collect()
        };
        for (i, a) in BrushKind::ALL.iter().enumerate() {
            assert!(brush_description(*a).len() > 20, "{a:?}");
            for x in 0..=20 {
                let h = brush_profile(*a, x as f32 / 10.0 - 1.0);
                assert!(h.is_finite() && (-0.7..=0.95).contains(&h), "{a:?} profile out of range: {h}");
            }
            for b in &BrushKind::ALL[i + 1..] {
                // Flatten and Planar Trim share a profile; the plane line tells them apart.
                if matches!((a, b), (BrushKind::Flatten, BrushKind::PlanarTrim)) {
                    continue;
                }
                assert_ne!(sample(*a), sample(*b), "{a:?} and {b:?} icons look identical");
            }
        }
    }

    #[test]
    fn brush_icons_take_the_chosen_clay_color() {
        let center = |img: &egui::ColorImage| img.pixels[16 * 32 + 16];
        let clay = brush_preview_image(BrushKind::Draw, 32, CLAY_LINEAR);
        let blue = brush_preview_image(BrushKind::Draw, 32, srgb_to_linear([40, 90, 220]));
        assert!(center(&clay).r() > center(&clay).b(), "terracotta by default");
        assert!(center(&blue).b() > center(&blue).r(), "blue when asked");
        // Mask keeps its own blue whatever the clay.
        let mask = |c| brush_preview_image(BrushKind::Mask, 32, c);
        assert_eq!(center(&mask(CLAY_LINEAR)), center(&mask(srgb_to_linear([0, 200, 0]))));
        // The tint is kept between frames and cleared with None.
        set_brush_clay(Some([1, 2, 3]));
        assert_eq!(brush_clay(), Some([1, 2, 3]));
        set_brush_clay(None);
        assert_eq!(brush_clay(), None);
    }

    #[test]
    fn previews_are_round_and_distinct() {
        let images: Vec<_> = BrushKind::ALL.iter().map(|k| brush_preview_image(*k, 32, CLAY_LINEAR)).collect();
        for (k, img) in BrushKind::ALL.iter().zip(&images) {
            assert_eq!(img.pixels.len(), 32 * 32);
            assert_eq!(img.pixels[0].a(), 0, "{k:?}: corners are transparent");
            assert_eq!(img.pixels[16 * 32 + 16].a(), 255, "{k:?}: center is opaque");
        }
        for i in 0..images.len() {
            for j in i + 1..images.len() {
                assert!(images[i].pixels != images[j].pixels, "{:?} vs {:?}", BrushKind::ALL[i], BrushKind::ALL[j]);
            }
        }
        let m = material_image(oxy_render::MatcapPreset::Jade, 32);
        assert_eq!(m.pixels[0].a(), 0);
        assert_eq!(m.pixels[16 * 32 + 16].a(), 255);
    }
}
