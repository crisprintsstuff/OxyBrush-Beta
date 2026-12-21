//! Selection and ordered edits for single-level SDF groups.

use super::{Draft, Group, OperandStyle, Primitive, dimension, sdf_model, xyz};
use crate::pose::{self, GizmoMode};
use egui::{Button, Ui};
use glam::{Mat3, Vec3};
use oxy_mesh::Aabb;
use std::ops::Range;

impl Draft {
    pub(super) fn selection_box(&self) -> Option<(Vec3, Vec3, glam::Quat, bool)> {
        if let Some(i) = self.selected_group {
            let group = self.groups[i];
            let bounds = group.bounds(&self.shapes[group.range()]);
            return Some((bounds.center(), bounds.extent() * 0.5, glam::Quat::IDENTITY, group.enabled));
        }
        let p = *self.shapes.get(self.selected)?;
        let owner = self.member_group();
        let (world, rotation) = owner.map_or((p, p.shape.rotation()), |g| g.transform_shape(p));
        Some((world.center, world.local_half_size(), rotation, p.enabled && owner.is_none_or(|g| g.enabled)))
    }

    pub(super) fn group_for(&self, member: usize) -> Option<usize> {
        self.groups.iter().position(|g| g.range().contains(&member))
    }

    pub(super) fn select_group(&mut self, index: usize) {
        self.selected_group = Some(index);
        self.selected = self.groups[index].start;
    }

    pub(super) fn select_shape(&mut self, index: usize) {
        self.selected_group = None;
        self.selected = index;
    }

    pub(super) fn member_group(&self) -> Option<Group> {
        self.group_for(self.selected).map(|i| self.groups[i])
    }

    pub(super) fn insert_shape(&mut self, shape: Primitive) {
        let group = self.selected_group.or_else(|| self.group_for(self.selected));
        let index = group.map_or(self.shapes.len(), |i| self.groups[i].range().end);
        for g in &mut self.groups {
            if g.start >= index {
                g.start += 1;
            }
        }
        if let Some(i) = group {
            self.groups[i].count += 1;
        }
        self.shapes.insert(index, shape);
        insert_style(&mut self.styles.shapes, index);
        self.select_shape(index);
    }

    fn group_end_limit(&self) -> usize {
        self.groups.iter().find(|g| g.start > self.selected).map_or(self.shapes.len(), |g| g.start)
    }

    pub(super) fn group_through(&mut self, last: usize) -> bool {
        if self.selected_group.is_some()
            || self.group_for(self.selected).is_some()
            || last <= self.selected
            || last >= self.group_end_limit()
        {
            return false;
        }
        let range = self.selected..last + 1;
        let bounds = self.shapes[range.clone()].iter().fold(Aabb::EMPTY, |bbox, &p| bbox.union(&p.bounds()));
        let pivot = bounds.center().clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
        let index = self.groups.partition_point(|g| g.start < range.start);
        let seed = &mut self.shapes[range.start];
        let mut group = Group::new(range.start, range.len(), pivot);
        if !self.styles.shapes[range.start].paint_only {
            group.operation = std::mem::replace(&mut seed.operation, sdf_model::Operation::Add);
            group.blend = std::mem::take(&mut seed.blend);
            group.blend_profile = std::mem::take(&mut seed.blend_profile);
        }
        self.groups.insert(index, group);
        insert_style(&mut self.styles.groups, index);
        self.select_group(index);
        true
    }

    fn selection_range(&self) -> Range<usize> {
        self.selected_group.map_or(self.selected..self.selected + 1, |i| self.groups[i].range())
    }

    fn neighbor(&self, earlier: bool) -> Option<Range<usize>> {
        let range = self.selection_range();
        let edge = if earlier { range.start.checked_sub(1)? } else { range.end };
        if edge >= self.shapes.len() {
            return None;
        }
        let neighbor = self.group_for(edge);
        if self.selected_group.is_none()
            && let Some(member_group) = self.group_for(self.selected)
        {
            return (neighbor == Some(member_group)).then_some(edge..edge + 1);
        }
        Some(neighbor.map_or(edge..edge + 1, |i| self.groups[i].range()))
    }

    pub(super) fn move_selection(&mut self, earlier: bool) -> bool {
        let Some(neighbor) = self.neighbor(earlier) else { return false };
        if self.selected_group.is_none() && self.group_for(self.selected).is_some() {
            self.move_selected_shape(neighbor.start);
            return true;
        }
        let grouped = self.selected_group.is_some();
        let range = self.selection_range();
        let (left, right) = if earlier { (neighbor, range) } else { (range, neighbor) };
        let group_order = (self.group_for(left.start), self.group_for(right.start));
        self.shapes[left.start..right.end].rotate_left(left.len());
        self.styles.shapes[left.start..right.end].rotate_left(left.len());
        for g in &mut self.groups {
            if g.start == left.start {
                g.start += right.len();
            } else if g.start == right.start {
                g.start = left.start;
            }
        }
        if let (Some(a), Some(b)) = group_order {
            self.groups.swap(a, b);
            self.styles.groups.swap(a, b);
        }
        let selected = if earlier { left.start } else { left.start + right.len() };
        if grouped {
            self.select_group(self.group_for(selected).expect("moved group"));
        } else {
            self.select_shape(selected);
        }
        true
    }

    pub(super) fn remove_selection(&mut self) {
        let range = self.selection_range();
        if let Some(i) = self.selected_group {
            self.groups.remove(i);
            remove_styles(&mut self.styles.groups, i..i + 1);
        } else if let Some(i) = self.group_for(self.selected) {
            self.groups[i].count -= 1;
            if self.groups[i].count == 0 {
                self.groups.remove(i);
                remove_styles(&mut self.styles.groups, i..i + 1);
            }
        }
        for g in &mut self.groups {
            if g.start >= range.end {
                g.start -= range.len();
            }
        }
        self.shapes.drain(range.clone());
        remove_styles(&mut self.styles.shapes, range.clone());
        self.select_shape(range.start.min(self.shapes.len().saturating_sub(1)));
    }
}

fn insert_style(styles: &mut [OperandStyle], index: usize) {
    styles[index..].rotate_right(1);
    styles[index] = OperandStyle::default();
}

fn remove_styles(styles: &mut [OperandStyle], range: Range<usize>) {
    let end = styles.len();
    styles[range.start..].rotate_left(range.len());
    styles[end - range.len()..].fill(OperandStyle::default());
}

pub(super) fn group_controls(ui: &mut Ui, draft: &mut Draft) -> bool {
    let Some(i) = draft.selected_group else { return false };
    viewport_controls(ui, &mut draft.gizmo, true);
    let group = &mut draft.groups[i];
    let mut changed =
        boolean_controls(ui, &mut group.operation, &mut group.blend, &mut group.enabled, &mut draft.styles.groups[i]);
    let limit = sdf_model::MAX_POSITION;
    changed |= xyz(ui, "Position", &mut group.center, 0.01, -limit..=limit);
    changed |= xyz(ui, "Rotation (°)", &mut group.degrees, 0.5, -180.0..=180.0);
    changed |= dimension(ui, "Uniform scale", &mut group.scale, Group::SCALE_RANGE);
    changed
}

pub(super) fn stack_actions(ui: &mut Ui, draft: &mut Draft) -> bool {
    let mut changed = false;
    if draft.shapes.is_empty() {
        return changed;
    }
    ui.horizontal_wrapped(|ui| {
        for (earlier, label) in [(true, "Move earlier"), (false, "Move later")] {
            if ui.add_enabled(draft.neighbor(earlier).is_some(), Button::new(label)).clicked() {
                changed |= draft.move_selection(earlier);
            }
        }
        let remove = if draft.selected_group.is_some() { "Remove group" } else { "Remove shape" };
        if ui.button(remove).clicked() {
            draft.remove_selection();
            changed = true;
        }
    });
    if draft.selected_group.is_none()
        && draft.group_for(draft.selected).is_none()
        && draft.selected + 1 < draft.group_end_limit()
    {
        ui.menu_button("Group through", |ui| {
            for i in draft.selected + 1..draft.group_end_limit() {
                if ui.button(format!("{}. {}", i + 1, super::shape_name(draft.shapes[i].shape))).clicked() {
                    changed |= draft.group_through(i);
                    ui.close();
                    break;
                }
            }
        })
        .response
        .on_hover_text("Group the selected shape and the following shapes through this row.");
    }
    changed
}

pub(super) fn viewport_controls(ui: &mut Ui, gizmo: &mut GizmoMode, can_rotate: bool) {
    if !can_rotate && *gizmo == GizmoMode::Rotate {
        *gizmo = GizmoMode::Move;
    }
    ui.horizontal(|ui| {
        ui.label("Viewport");
        for mode in [GizmoMode::Move, GizmoMode::Scale, GizmoMode::Rotate] {
            ui.add_enabled_ui(mode != GizmoMode::Rotate || can_rotate, |ui| {
                ui.selectable_value(gizmo, mode, mode.label());
            });
        }
    });
}

pub(super) fn boolean_controls(
    ui: &mut Ui,
    operation: &mut sdf_model::Operation,
    blend: &mut f32,
    enabled: &mut bool,
    style: &mut OperandStyle,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        changed |= ui
            .checkbox(&mut style.paint_only, "Paint only")
            .on_hover_text("Color the preceding volume without changing its shape.")
            .changed();
        let mut has_color = style.color.is_some();
        if ui.checkbox(&mut has_color, "Color").changed() {
            style.color = has_color.then_some([255; 3]);
            changed = true;
        }
        if let Some(color) = &mut style.color {
            changed |= ui.color_edit_button_srgb(color).changed();
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!style.paint_only, |ui| {
            for value in [sdf_model::Operation::Add, sdf_model::Operation::Subtract, sdf_model::Operation::Intersect] {
                changed |= ui.selectable_value(operation, value, operation_name(value)).changed();
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        changed |= ui.checkbox(enabled, "Enabled").on_hover_text("Include this row in the result.").changed();
        ui.label(if style.paint_only { "Feather" } else { "Blend" });
        changed |= ui
            .add(egui::DragValue::new(blend).speed(0.01).range(0.0..=sdf_model::MAX_SIZE))
            .on_hover_text("Width in model units. Zero gives a sharp edge.")
            .changed();
    });
    changed
}

pub(super) fn row_operation(operation: sdf_model::Operation, style: OperandStyle) -> &'static str {
    if style.paint_only { "Paint" } else { operation_name(operation) }
}

pub(super) fn operation_name(operation: sdf_model::Operation) -> &'static str {
    match operation {
        sdf_model::Operation::Add => "Add",
        sdf_model::Operation::Subtract => "Subtract",
        sdf_model::Operation::Intersect => "Intersect",
        sdf_model::Operation::Emboss { .. } => "Emboss",
        sdf_model::Operation::Engrave { .. } => "Engrave",
        sdf_model::Operation::Push { .. } => "Push",
        sdf_model::Operation::RetainedPush { .. } => "Retained Push",
        sdf_model::Operation::Shell { .. } => "Shell",
    }
}

pub(super) fn drag_group(group: Group, mode: GizmoMode, transform: pose::Transform) -> Group {
    let mut g = group;
    match mode {
        GizmoMode::Move => {
            let limit = Vec3::splat(sdf_model::MAX_POSITION);
            g.center = (g.center + transform.translate).clamp(-limit, limit);
        }
        GizmoMode::Scale if transform.linear != Mat3::IDENTITY => {
            let range = Group::SCALE_RANGE;
            g.scale = (g.scale * transform.linear.x_axis.length()).clamp(*range.start(), *range.end());
        }
        GizmoMode::Rotate if transform.linear != Mat3::IDENTITY => {
            g.degrees = super::euler_degrees(glam::Quat::from_mat3(&transform.linear) * g.rotation());
        }
        _ => {}
    }
    g
}
