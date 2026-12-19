//! The Matcap color selector and its live viewport preview.

use crate::editor::Editor;
use egui::ecolor::HsvaGamma;
use egui::{Color32, Key, Modifiers, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};
use oxy_doc::viewport::MatcapColor;

#[derive(Clone)]
struct Draft {
    target: (u64, Option<u64>),
    original: MatcapColor,
    color: MatcapColor,
    hsv: HsvaGamma,
    hex: String,
}

impl Draft {
    fn new(target: (u64, Option<u64>), color: MatcapColor) -> Self {
        let mut draft =
            Self { target, original: color, color, hsv: HsvaGamma::from(Color32::WHITE), hex: String::new() };
        draft.set_tint(color.tint);
        draft
    }

    fn set_tint(&mut self, tint: [u8; 3]) {
        let [r, g, b] = tint;
        let mut hsv = HsvaGamma::from(Color32::from_rgb(r, g, b));
        if hsv.s == 0.0 {
            hsv.h = self.hsv.h;
        }
        self.hsv = hsv;
        self.color.tint = tint;
        self.hex = format!("#{r:02X}{g:02X}{b:02X}");
    }
}

pub(crate) fn linear_color(color: MatcapColor) -> [f32; 4] {
    let [r, g, b] = color.tint;
    let [r, g, b, _] = egui::Rgba::from(Color32::from_rgb(r, g, b)).to_array();
    [r, g, b, f32::from(color.brightness) * 0.01]
}

pub(crate) fn show(ui: &mut Ui, ed: &mut Editor) {
    let piece = ed.material_for_piece.then(|| ed.scene.try_active()).flatten();
    let target = (ed.id, piece.map(|p| p.id));
    let id = ui.make_persistent_id("matcap_color_selector");
    let available = (!ed.view.lighting.enabled || ed.view.lighting.light_matcap)
        && !piece.is_some_and(|p| p.material.as_deref().and_then(oxy_render::GlassMaterial::from_key).is_some());
    if !available {
        ui.data_mut(|data| data.remove::<Draft>(id));
        ui.add_enabled(false, egui::Button::new("Matcap color…"))
            .on_disabled_hover_text("Choose a Matcap for the current target to edit its color.");
        return;
    }
    let color = piece.map_or(ed.scene.matcap_color, |p| {
        p.matcap_color
            .unwrap_or_else(|| if p.material.is_some() { MatcapColor::default() } else { ed.scene.matcap_color })
    });
    let mut draft = ui
        .data_mut(|data| {
            let draft = data.get_temp::<Draft>(id);
            data.remove::<Draft>(id);
            draft
        })
        .filter(|d| d.target == target && d.original == color);
    ui.horizontal(|ui| {
        let label = if draft.is_some() { "Close Matcap color" } else { "Matcap color…" };
        if ui.button(label).clicked() {
            draft = draft.is_none().then(|| Draft::new(target, color));
        }
        let [r, g, b] = draft.as_ref().map_or(color.tint, |d| d.color.tint);
        let (rect, _) = ui.allocate_exact_size(vec2(20.0, 14.0), Sense::hover());
        ui.painter().rect_filled(rect, 3.0, Color32::from_rgb(r, g, b));
        ui.painter().rect_stroke(rect, 3.0, ui.visuals().widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
    });
    let Some(mut draft) = draft else { return };

    ui.group(|ui| {
        let old = draft.hsv;
        let side = ui.available_width().min(184.0);
        if side >= 64.0 {
            wheel(ui, side, &mut draft.hsv);
        }
        if draft.hsv != old {
            let [r, g, b, _] = Color32::from(draft.hsv).to_array();
            draft.color.tint = [r, g, b];
            draft.hex = format!("#{r:02X}{g:02X}{b:02X}");
        }

        ui.horizontal_wrapped(|ui| {
            ui.label("Hex");
            let edit = ui.add(egui::TextEdit::singleline(&mut draft.hex).desired_width(74.0));
            if edit.changed()
                && let Some(tint) = parse_hex(&draft.hex)
            {
                let text = draft.hex.clone();
                draft.set_tint(tint);
                draft.hex = text;
            }
        });
        swatches(ui, &mut draft);
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut draft.color.brightness, MatcapColor::MIN_BRIGHTNESS..=MatcapColor::MAX_BRIGHTNESS)
                .text("Brightness")
                .suffix("%"),
        ));

        let valid_hex = parse_hex(&draft.hex).is_some();
        if !valid_hex {
            ui.colored_label(ui.visuals().warn_fg_color, "Enter six hex digits.");
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("Reset").clicked() {
                draft.color = MatcapColor::default();
                draft.set_tint(draft.color.tint);
            }
            if ui.add_enabled(valid_hex, egui::Button::new("Apply")).clicked() {
                if draft.color != draft.original {
                    ed.set_matcap_color(target.1, draft.color);
                }
                close = true;
            }
            close |= ui.button("Cancel").clicked();
        });

        if !close {
            ed.matcap_color_preview = Some((target.1, draft.color));
            ui.data_mut(|data| data.insert_temp(id, draft));
        }
    });
}

fn parse_hex(hex: &str) -> Option<[u8; 3]> {
    let text = hex.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
}

fn swatches(ui: &mut Ui, draft: &mut Draft) {
    ui.horizontal_wrapped(|ui| {
        for (name, rgb) in [
            ("White", [255, 255, 255]),
            ("Charcoal", [54, 56, 63]),
            ("Clay", [220, 118, 84]),
            ("Sand", [223, 184, 121]),
            ("Sage", [111, 167, 140]),
            ("Slate", [103, 150, 207]),
            ("Plum", [159, 113, 183]),
        ] {
            let swatch = ui
                .add(egui::Button::new("").fill(Color32::from_rgb(rgb[0], rgb[1], rgb[2])).min_size(vec2(19.0, 17.0)));
            swatch.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            if swatch.on_hover_text(name).clicked() {
                draft.set_tint(rgb);
            }
        }
    });
}

fn wheel(ui: &mut Ui, side: f32, hsv: &mut HsvaGamma) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let center = rect.center();
    let radius = side * 0.46;
    let inner = radius * 0.82;
    let pad = Rect::from_center_size(center, Vec2::splat(radius * 1.08));
    let ring = ui.interact(rect, ui.scope_id().with("hue"), Sense::click_and_drag());
    let plane = ui.interact(pad, ui.scope_id().with("saturation_value"), Sense::click_and_drag());
    ring.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Matcap hue"));
    plane.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Matcap saturation and value"));

    if let Some(p) = ring.interact_pointer_pos().filter(|p| !pad.contains(*p))
        && (ring.dragged() || ring.clicked() || ring.is_pointer_button_down_on())
    {
        let d = p - center;
        if d.length_sq() > 0.0 {
            hsv.h = (d.y.atan2(d.x) / std::f32::consts::TAU).rem_euclid(1.0);
        }
    }
    if let Some(p) = plane.interact_pointer_pos()
        && (plane.dragged() || plane.clicked() || plane.is_pointer_button_down_on())
    {
        hsv.s = ((p.x - pad.min.x) / pad.width()).clamp(0.0, 1.0);
        hsv.v = ((pad.max.y - p.y) / pad.height()).clamp(0.0, 1.0);
    }
    hsv.h = (hsv.h + key_delta(ui, &ring, Key::ArrowRight, Key::ArrowLeft)).rem_euclid(1.0);
    hsv.s = (hsv.s + key_delta(ui, &plane, Key::ArrowRight, Key::ArrowLeft)).clamp(0.0, 1.0);
    hsv.v = (hsv.v + key_delta(ui, &plane, Key::ArrowUp, Key::ArrowDown)).clamp(0.0, 1.0);

    let to_pos = |hue: f32, r| {
        let (y, x) = (hue * std::f32::consts::TAU).sin_cos();
        center + vec2(x, y) * r
    };
    let mut mesh = egui::Mesh::default();
    const STEPS: u32 = 72;
    for i in 0..=STEPS {
        let h = i as f32 / STEPS as f32;
        let color = Color32::from(HsvaGamma { h, s: 1.0, v: 1.0, a: 1.0 });
        mesh.colored_vertex(to_pos(h, inner), color);
        mesh.colored_vertex(to_pos(h, radius), color);
        if i < STEPS {
            let a = i * 2;
            mesh.add_triangle(a, a + 1, a + 3);
            mesh.add_triangle(a, a + 3, a + 2);
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));

    let mut mesh = egui::Mesh::default();
    const GRID: u32 = 12;
    for y in 0..=GRID {
        for x in 0..=GRID {
            let s = x as f32 / GRID as f32;
            let v = y as f32 / GRID as f32;
            let color = Color32::from(HsvaGamma { s, v: 1.0 - v, ..*hsv });
            mesh.colored_vertex(pad.min + vec2(pad.width() * s, pad.height() * v), color);
            if x < GRID && y < GRID {
                let a = y * (GRID + 1) + x;
                mesh.add_triangle(a, a + 1, a + GRID + 2);
                mesh.add_triangle(a, a + GRID + 2, a + GRID + 1);
            }
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    let outline = ui.visuals().widgets.noninteractive.bg_stroke;
    let focus = ui.visuals().selection.stroke;
    ui.painter().rect_stroke(pad, 0.0, if plane.has_focus() { focus } else { outline }, egui::StrokeKind::Outside);
    if ring.has_focus() {
        ui.painter().circle_stroke(center, radius + 2.0, focus);
    }
    let marker = |p: Pos2| {
        ui.painter().circle_stroke(p, 5.0, Stroke::new(3.0, Color32::BLACK));
        ui.painter().circle_stroke(p, 5.0, Stroke::new(1.0, Color32::WHITE));
    };
    marker(to_pos(hsv.h, (radius + inner) * 0.5));
    marker(pos2(pad.min.x + hsv.s * pad.width(), pad.max.y - hsv.v * pad.height()));
}

fn key_delta(ui: &Ui, response: &Response, up: Key, down: Key) -> f32 {
    if !response.has_focus() {
        return 0.0;
    }
    ui.input_mut(|input| {
        let up = input.consume_key(Modifiers::NONE, up);
        let down = input.consume_key(Modifiers::NONE, down);
        (i32::from(up) - i32::from(down)) as f32 * 0.01
    })
}
