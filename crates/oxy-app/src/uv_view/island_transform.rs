use egui::{DragValue, Event, PointerButton, Pos2, Response, Ui};
use glam::Vec2;
use oxy_topo::uv_edit::IslandTransform;

use super::edges::UvCanvas;

pub(super) fn primary_release(response: &Response) -> Option<(Pos2, bool)> {
    // Capture the drop point and modifiers even if the mouse or Shift key
    // changed again before egui processed this frame.
    response.ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => {
                Some((*pos, modifiers.shift))
            }
            _ => None,
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Move,
    Rotate,
    Scale,
}

struct Drag {
    start: Vec2,
    reference: Vec2,
    preview: IslandTransform,
}

impl Drag {
    fn new(start: Vec2, pivot: Vec2, view_scale: f32) -> Self {
        let offset = start - pivot;
        // A grip near the pivot still gives rotation and scale a lever.
        let reference = if offset.length() >= 4.0 / view_scale { offset } else { Vec2::X * (32.0 / view_scale) };
        Self { start, reference, preview: IslandTransform { pivot, ..Default::default() } }
    }

    fn update(&mut self, tool: Tool, point: Vec2) {
        let delta = point - self.start;
        let lever = self.reference + delta;
        match tool {
            Tool::Move => self.preview.translation = delta,
            Tool::Rotate => {
                if lever.length_squared() > 0.0 {
                    self.preview.angle = self.reference.perp_dot(lever).atan2(self.reference.dot(lever));
                }
            }
            Tool::Scale => self.preview.scale = (lever.length() / self.reference.length()).clamp(0.001, 1_000.0),
        }
    }
}

#[derive(Default)]
pub(super) struct IslandEditor {
    tool: Option<Tool>,
    values: IslandTransform,
    drag: Option<Drag>,
}

impl IslandEditor {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.values = IslandTransform::default();
    }

    pub(super) fn active(&self) -> bool {
        self.tool.is_some()
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, pivot: Vec2, selected: usize) -> Option<IslandTransform> {
        ui.horizontal_wrapped(|ui| {
            for (tool, title, hint) in [
                (Tool::Move, "Move", "Drag in UV view or enter the U and V offsets"),
                (Tool::Rotate, "Rotate", "Drag around the selection center or enter an angle in degrees"),
                (Tool::Scale, "Scale", "Drag toward or away from the selection center or enter a scale factor"),
            ] {
                if ui.selectable_label(self.tool == Some(tool), title).on_hover_text(hint).clicked() {
                    self.tool = (self.tool != Some(tool)).then_some(tool);
                    self.cancel();
                }
            }
            if selected > 1 {
                ui.small(format!("{selected} islands selected"));
            }
        });

        let tool = self.tool?;
        let mut preview = false;
        ui.horizontal_wrapped(|ui| {
            match tool {
                Tool::Move => {
                    ui.add(DragValue::new(&mut self.values.translation.x).speed(0.005).prefix("U ").max_decimals(5));
                    ui.add(DragValue::new(&mut self.values.translation.y).speed(0.005).prefix("V ").max_decimals(5));
                }
                Tool::Rotate => {
                    let mut degrees = self.values.angle.to_degrees();
                    if ui.add(DragValue::new(&mut degrees).speed(0.5).suffix("°").max_decimals(2)).changed() {
                        self.values.angle = (degrees % 360.0).to_radians();
                    }
                }
                Tool::Scale => {
                    ui.add(
                        DragValue::new(&mut self.values.scale)
                            .speed(0.01)
                            .range(0.001..=1_000.0)
                            .suffix("×")
                            .max_decimals(4),
                    );
                }
            }
            preview = ui.add_enabled(!self.values.is_identity(), egui::Button::new("Preview")).clicked();
        });
        preview.then(|| {
            let mut transform = std::mem::take(&mut self.values);
            transform.pivot = pivot;
            transform
        })
    }

    pub(super) fn gesture(
        &mut self,
        response: &Response,
        view: &UvCanvas,
        pivot: Vec2,
        release: Option<Pos2>,
    ) -> Option<IslandTransform> {
        let tool = self.tool?;
        if response.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.cancel();
            return None;
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(start) = response.ctx.input(|i| i.pointer.press_origin())
        {
            self.drag = Some(Drag::new(view.uv(start), pivot, view.scale));
        }
        let stopped = response.drag_stopped_by(PointerButton::Primary);
        if !response.dragged_by(PointerButton::Primary) && !stopped {
            self.drag = None;
        }
        let drag = self.drag.as_mut()?;
        let point = release.filter(|_| stopped).or_else(|| response.interact_pointer_pos());
        if let Some(point) = point {
            drag.update(tool, view.uv(point));
        }
        if stopped {
            let result = self.drag.take().expect("active island gesture").preview;
            return (!result.is_identity()).then_some(result);
        }
        None
    }

    pub(super) fn live_transform(&self) -> Option<IslandTransform> {
        self.drag.as_ref().map(|drag| drag.preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gestures_use_the_same_pivot_for_move_rotate_and_scale() {
        let pivot = Vec2::splat(0.5);
        let start = Vec2::new(0.7, 0.5);
        let mut drag = Drag::new(start, pivot, 400.0);
        drag.update(Tool::Move, Vec2::new(0.8, 0.45));
        assert!(drag.preview.translation.abs_diff_eq(Vec2::new(0.1, -0.05), 1e-6));

        let mut drag = Drag::new(start, pivot, 400.0);
        drag.update(Tool::Rotate, Vec2::new(0.5, 0.7));
        assert!((drag.preview.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6);

        let mut drag = Drag::new(pivot, pivot, 320.0);
        drag.update(Tool::Scale, pivot + Vec2::new(0.1, 0.0));
        assert!((drag.preview.scale - 2.0).abs() < 1e-6);
        assert_eq!(drag.preview.pivot, pivot);
    }
}
