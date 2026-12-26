//! A pin holds a UV fan, not a mesh vertex or a screen position.
//! Project files store individual corners, including partial fans after a stitch.
use super::{Component, Editor, Hits, Layout, Modify, UvView};
use crate::keymap::{Chord, KeyId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Toggle(u32),
    Pin,
    Unpin,
    Invert,
    Borders,
    Select,
    Clear,
}

impl Action {
    pub(super) fn shortcut(chord: Chord) -> Option<Self> {
        if chord.ctrl || chord.key != KeyId::Char('p') {
            return None;
        }
        match (chord.shift, chord.alt) {
            (false, false) => Some(Self::Pin),
            (false, true) => Some(Self::Unpin),
            (true, false) => Some(Self::Select),
            _ => None,
        }
    }
}

pub(super) fn menu(ui: &mut egui::Ui, selected: bool, pinned: bool, hide_markers: &mut bool) -> Option<Action> {
    let mut action = None;
    ui.menu_button("Pins…", |ui| {
        for (edit, label, shortcut, enabled, hint) in [
            (
                Action::Pin,
                "Pin selected",
                "P",
                selected,
                "Hold every selected UV point, including edge endpoints and face or shell corners.",
            ),
            (Action::Unpin, "Unpin selected", "Alt+P", selected && pinned, "Release pins in the selection only."),
            (Action::Invert, "Invert pins", "", selected, "Toggle each selected UV point once."),
            (Action::Borders, "Pin borders", "", selected, "Pin selected points along UV shell borders only."),
            (
                Action::Select,
                "Select pinned",
                "Shift+P",
                pinned,
                "Switch to UV points and select all pinned points on this piece.",
            ),
            (
                Action::Clear,
                "Clear pins",
                "",
                pinned,
                "Remove all pins on this piece, including outside the selection.",
            ),
        ] {
            if edit == Action::Select {
                ui.separator();
            }
            if ui
                .add_enabled(enabled, egui::Button::new(label).shortcut_text(shortcut))
                .on_hover_text(hint)
                .on_disabled_hover_text(hint)
                .clicked()
            {
                action = Some(edit);
                ui.close();
            }
        }
        ui.separator();
        ui.checkbox(hide_markers, "Hide pin markers")
            .on_hover_text("Hide the green markers while keeping pins active.");
    });
    action
}

impl Layout {
    // Use dense flags on demand. Pinning a shell can touch hundreds of
    // thousands of corners. Never scan the mesh once per selected point.
    fn pinned_fans(&self, pins: &[u32]) -> Vec<bool> {
        let mut pinned = vec![false; self.fans.len()];
        for &corner in pins {
            pinned[self.fans[corner as usize] as usize] = true;
        }
        pinned
    }

    fn update_pins(&self, pins: &[u32], action: Action, mut selected: Vec<bool>) -> Vec<u32> {
        if action == Action::Borders {
            let mut border = vec![false; self.fans.len()];
            for edge in self.edges.iter().take_while(|edge| !edge.shared) {
                for fan in edge.fans(self) {
                    border[fan as usize] = true;
                }
            }
            for (target, on_border) in selected.iter_mut().zip(border) {
                *target &= on_border;
            }
        }
        let pinned = matches!(action, Action::Invert | Action::Toggle(_)).then(|| self.pinned_fans(pins));
        let mut old = pins.iter().copied().peekable();
        let mut next = Vec::with_capacity(pins.len());
        for (i, &fan) in self.fans.iter().enumerate() {
            let fan = fan as usize;
            let was_pinned = old.next_if_eq(&(i as u32)).is_some();
            let keep = if selected[fan] && self.islands[i / 3] != 0 {
                match action {
                    Action::Pin | Action::Borders => true,
                    Action::Unpin => false,
                    Action::Invert | Action::Toggle(_) => !pinned.as_ref().unwrap()[fan],
                    Action::Clear | Action::Select => unreachable!(),
                }
            } else {
                // Preserve unrelated records exactly, even for partial fans.
                was_pinned
            };
            if keep {
                next.push(i as u32);
            }
        }
        next
    }
}

impl UvView {
    fn pin_targets(&self, layout: &Layout, triangles: &[[u32; 3]], action: Action) -> Vec<bool> {
        let mut selected = vec![false; layout.fans.len()];
        if let Action::Toggle(fan) = action {
            selected[fan as usize] = true;
        } else if self.component == Component::Shell {
            let mut shells = vec![false; layout.islands.len() + 1];
            for &id in &self.selected {
                shells[id as usize] = true;
            }
            for (i, &id) in layout.islands.iter().enumerate() {
                if shells[id as usize] {
                    selected[3 * i..3 * i + 3].fill(true);
                }
            }
        } else {
            for fan in self.transform_fans(triangles, layout) {
                selected[fan as usize] = true;
            }
        }
        selected
    }
}

impl Editor {
    pub(super) fn edit_uv_pins(&mut self, action: Action) {
        let Some(target) = self.layout_target() else { return };
        if self.uv_view.layout_job.is_some()
            || self.uv_draft_active()
            || self.job_blocks_active()
            || self.previewing_regions()
        {
            return;
        }
        let Some(layout) = self.uv_view.ready(target.layout) else { return };
        let mesh = &self.scene.active().mesh;
        let pins = mesh.uv_pins();
        if action == Action::Select {
            if pins.is_empty() {
                return;
            }
            let points = layout
                .pinned_fans(pins)
                .into_iter()
                .enumerate()
                .filter_map(|(i, pinned)| (pinned && layout.islands[i / 3] != 0).then_some(i as u32))
                .collect();
            self.uv_view.paint_on_model = false;
            self.uv_view.set_component(Component::Point);
            self.uv_view.select_hits(Hits { points, ..Hits::default() }, Modify::Replace);
            return;
        }
        let mut next = if action == Action::Clear {
            Vec::new()
        } else {
            if !matches!(action, Action::Toggle(_)) && self.uv_view.selection_count() == 0 {
                return;
            }
            layout.update_pins(pins, action, self.uv_view.pin_targets(layout, &mesh.triangles, action))
        };
        if next == pins {
            return;
        }
        let label = match action {
            Action::Clear => "Clear UV pins",
            Action::Invert => "Invert UV pins",
            Action::Borders => "Pin UV borders",
            _ if next.len() < pins.len() => "Unpin UV points",
            _ => "Pin UV points",
        };
        let piece = self.scene.active_mut();
        if piece.mesh.swap_uv_pins(&mut next) {
            let step =
                oxy_history::Step::UvPins { piece: piece.id, topology: piece.mesh.topology_version(), previous: next };
            self.history.record(label, step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    #[test]
    fn uv_pin_borders_skip_interior_fans_and_preserve_partial_pins_elsewhere() {
        let p = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y, Vec2::splat(0.5)];
        let triangles = vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4], [5, 6, 7], [5, 7, 8]];
        let uv = triangles.iter().map(|tri| tri.map(|v| p[v as usize % 5])).collect();
        let layout = Layout::build(triangles.clone(), uv);
        let view = UvView { selected: vec![1], ..Default::default() };
        let apply =
            |pins: &[u32], action| layout.update_pins(pins, action, view.pin_targets(&layout, &triangles, action));
        // The second, overlapping shell has a pin on one corner of a shared point.
        let border = apply(&[15], Action::Borders);
        assert_eq!(border, [0, 1, 3, 4, 6, 7, 9, 10, 15]);
        let interior = apply(&border, Action::Invert);
        assert_eq!(interior, [2, 5, 8, 11, 15]);
        assert_eq!(apply(&interior, Action::Invert), border);
        assert_eq!(apply(&interior, Action::Unpin), [15]);
        assert_eq!(apply(&[2, 15], Action::Invert), border);
        assert_eq!(apply(&[15], Action::Toggle(12)), Vec::<u32>::new());
    }

    #[test]
    fn uv_pin_edge_and_polygon_use_only_selected_seam_side() {
        let triangles = vec![[0, 1, 2], [0, 2, 3], [1, 4, 2]];
        let layout = Layout::build_polygons(
            triangles.clone(),
            vec![
                [Vec2::ZERO, Vec2::X, Vec2::ONE],
                [Vec2::ZERO, Vec2::ONE, Vec2::Y],
                [Vec2::X, Vec2::X * 2., Vec2::ONE + Vec2::X],
            ],
            &[[0, 2]].into_iter().collect(),
        );
        let edge = layout.edges.iter().find(|edge| edge.vertices == [1, 2] && edge.face == 0).unwrap();
        let mut hits = Hits::default();
        hits.edges.push((edge.key(), edge.shared));
        let mut view = UvView { component: Component::Edge, layout: Some(layout), ..Default::default() };
        view.select_hits(hits, Modify::Replace);
        let pin = |view: &UvView| {
            let layout = view.layout.as_ref().unwrap();
            layout.update_pins(&[], Action::Pin, view.pin_targets(layout, &triangles, Action::Pin))
        };
        assert_eq!(pin(&view), [1, 2, 4]);
        view.set_component(Component::Face);
        view.select_hits(view.layout.as_ref().unwrap().face_hit(Some(1)), Modify::Replace);
        assert_eq!(pin(&view), [0, 1, 2, 3, 4, 5]);
        view.set_component(Component::Point);
        assert_eq!(pin(&view), [0, 1, 2, 3, 4, 5]);
    }
}
