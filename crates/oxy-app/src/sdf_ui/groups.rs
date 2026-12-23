//! Selection and ordered edits for nested SDF groups.

use super::{Draft, Group, OperandStyle, Primitive, dimension, sdf_model, xyz};
use crate::pose::{self, GizmoMode};
use egui::{Button, Ui};
use glam::{Mat3, Vec3};
use oxy_mesh::{
    Aabb,
    sdf::{BlendProfile, GroupTransform, MAX_GROUP_DEPTH, Operation, ReliefEdge},
};
use std::ops::Range;

impl Draft {
    pub(super) fn selection_box(&self) -> Option<(Vec3, Vec3, glam::Quat, bool)> {
        if let Some(i) = self.selected_group {
            let group = self.groups[i];
            let bounds = self.stack().group_operand_bounds(i)?;
            return Some((
                bounds.center(),
                bounds.extent() * 0.5,
                glam::Quat::IDENTITY,
                self.active_chain(group.start, Some(i)),
            ));
        }
        let p = *self.shapes.get(self.selected)?;
        let owner = self.group_for(self.selected);
        let (world, rotation) = self.world(owner).transform_shape(p);
        Some((world.center, world.local_half_size(), rotation, p.enabled && self.active_chain(self.selected, owner)))
    }

    fn active_chain(&self, leaf: usize, owner: Option<usize>) -> bool {
        self.groups.iter().take(owner.map_or(0, |i| i + 1)).all(|g| !g.range().contains(&leaf) || g.enabled)
    }

    pub(super) fn world(&self, group: Option<usize>) -> GroupTransform {
        group.and_then(|i| self.stack().group_transform(i)).unwrap_or(GroupTransform::IDENTITY)
    }

    pub(super) fn group_for(&self, member: usize) -> Option<usize> {
        self.groups.iter().rposition(|g| g.range().contains(&member))
    }

    // Only after editing validated sibling ranges. Imported parent indices
    // must pass stack validation as stored, without repair.
    fn reindex_group_parents(&mut self) {
        for i in 0..self.groups.len() {
            let start = self.groups[i].start;
            self.groups[i].parent = self.groups[..i].iter().rposition(|g| g.range().contains(&start));
        }
    }

    fn parent(&self) -> Option<usize> {
        match self.selected_group {
            Some(i) => self.stack().group_parent(i),
            None => self.group_for(self.selected),
        }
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
        for (i, g) in self.groups.iter_mut().enumerate() {
            if g.start >= index {
                g.start += 1;
            } else if group.is_some_and(|owner| i <= owner && g.range().contains(&self.selected)) {
                g.count += 1;
            }
        }
        self.shapes.insert(index, shape);
        insert_style(&mut self.styles.shapes, index);
        self.select_shape(index);
    }

    // A new group can wrap whole siblings, never part of a subgroup.
    fn group_ends(&self) -> Vec<usize> {
        if self.groups.len() == sdf_model::MAX_SHAPES {
            return Vec::new();
        }
        let parent = self.parent();
        let end = parent.map_or(self.shapes.len(), |i| self.groups[i].range().end);
        let start = self.selection_range().end;
        let mut ends = Vec::new();
        for leaf in self.selected..end {
            if self.groups.iter().filter(|g| g.range().contains(&leaf)).count() >= MAX_GROUP_DEPTH {
                break;
            }
            if leaf >= start
                && !self
                    .groups
                    .iter()
                    .skip(parent.map_or(0, |i| i + 1))
                    .any(|g| g.range().contains(&leaf) && g.range().end > leaf + 1)
            {
                ends.push(leaf);
            }
        }
        ends
    }

    pub(super) fn group_through(&mut self, last: usize) -> bool {
        if !self.group_ends().contains(&last) {
            return false;
        }
        let range = self.selected..last + 1;
        let bounds = self.shapes[range.clone()].iter().fold(Aabb::EMPTY, |bbox, &p| bbox.union(&p.bounds()));
        let pivot = bounds.center().clamp(Vec3::splat(-sdf_model::MAX_POSITION), Vec3::splat(sdf_model::MAX_POSITION));
        let index = self.selected_group.unwrap_or_else(|| self.groups.partition_point(|g| g.start <= range.start));
        let mut group = Group::new(range.start, range.len(), pivot);
        let (operation, blend, profile, relief, style) = if let Some(i) = self.selected_group {
            let g = &mut self.groups[i];
            (&mut g.operation, &mut g.blend, &mut g.blend_profile, &mut g.relief_edge, self.styles.groups[i])
        } else {
            let seed = &mut self.shapes[range.start];
            (
                &mut seed.operation,
                &mut seed.blend,
                &mut seed.blend_profile,
                &mut seed.relief_edge,
                self.styles.shapes[range.start],
            )
        };
        if !style.paint_only {
            group.operation = std::mem::replace(operation, sdf_model::Operation::Add);
            group.blend = std::mem::take(blend);
            group.blend_profile = std::mem::take(profile);
            group.relief_edge = relief.take();
        }
        self.groups.insert(index, group);
        self.reindex_group_parents();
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
        let parent = self.parent();
        let siblings = parent.map_or(0..self.shapes.len(), |i| self.groups[i].range());
        if !siblings.contains(&edge) {
            return None;
        }
        let neighbor = self.groups.iter().skip(parent.map_or(0, |i| i + 1)).find(|g| g.range().contains(&edge));
        Some(neighbor.map_or(edge..edge + 1, |g| g.range()))
    }

    pub(super) fn move_selection(&mut self, earlier: bool) -> bool {
        let Some(neighbor) = self.neighbor(earlier) else { return false };
        let range = self.selection_range();
        let (left, right) = if earlier { (neighbor, range) } else { (range, neighbor) };
        let selected = if earlier { left.start } else { left.start + right.len() };
        if left.len() == 1
            && right.len() == 1
            && self.selected_group.is_none()
            && self.parent() == self.group_for(selected)
        {
            self.move_selected_shape(selected);
            return true;
        }
        self.shapes[left.start..right.end].rotate_left(left.len());
        self.styles.shapes[left.start..right.end].rotate_left(left.len());
        // Ancestors cover both siblings. Move the two complete subtrees
        // and keep equal-start group rows in their original preorder.
        let mut rows = Vec::new();
        for (i, mut g) in self.groups.iter().copied().enumerate() {
            if left.contains(&g.start) && g.range().end <= left.end {
                g.start += right.len();
            } else if right.contains(&g.start) && g.range().end <= right.end {
                g.start -= left.len();
            }
            rows.push((g, self.styles.groups[i], self.selected_group == Some(i)));
        }
        rows.sort_by_key(|(g, _, _)| g.start);
        for (i, (g, style, active)) in rows.into_iter().enumerate() {
            self.groups[i] = g;
            self.styles.groups[i] = style;
            if active {
                self.selected_group = Some(i);
            }
        }
        self.reindex_group_parents();
        self.selected = selected;
        true
    }

    pub(super) fn remove_selection(&mut self) {
        let range = self.selection_range();
        for i in (0..self.groups.len()).rev() {
            let g = &mut self.groups[i];
            let overlap = g.range().end.min(range.end).saturating_sub(g.start.max(range.start));
            if overlap == g.count {
                self.groups.remove(i);
                remove_styles(&mut self.styles.groups, i..i + 1);
            } else if g.start >= range.end {
                g.start -= range.len();
            } else {
                g.count -= overlap;
            }
        }
        self.reindex_group_parents();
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
    let mut changed = boolean_controls(
        ui,
        &mut group.operation,
        &mut group.blend,
        &mut group.blend_profile,
        &mut group.relief_edge,
        &mut group.enabled,
        &mut draft.styles.groups[i],
    );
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
    let ends = draft.group_ends();
    if !ends.is_empty() {
        ui.menu_button("Group through", |ui| {
            for i in ends {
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
    profile: &mut BlendProfile,
    relief_edge: &mut Option<ReliefEdge>,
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
            for value in [
                Operation::Add,
                Operation::Subtract,
                Operation::Intersect,
                Operation::Emboss { height: 0.1 },
                Operation::Engrave { depth: 0.1 },
            ] {
                let selected = std::mem::discriminant(operation) == std::mem::discriminant(&value);
                if ui.selectable_label(selected, operation_name(value)).clicked() && !selected {
                    *operation = match (*operation, value) {
                        (Operation::Emboss { height }, Operation::Engrave { .. }) => {
                            Operation::Engrave { depth: height }
                        }
                        (Operation::Engrave { depth }, Operation::Emboss { .. }) => Operation::Emboss { height: depth },
                        (_, other) => other,
                    };
                    if !operation.is_relief() {
                        *relief_edge = None;
                    }
                    changed = true;
                }
            }
        });
    });
    let relief = operation.is_relief() && !style.paint_only;
    if relief {
        let (label, value) = match operation {
            Operation::Emboss { height } => ("Height", height),
            Operation::Engrave { depth } => ("Depth", depth),
            _ => unreachable!(),
        };
        changed |= dimension(ui, label, value, 0.0..=sdf_model::MAX_SIZE);
    }
    let emboss = matches!(operation, Operation::Emboss { .. });
    ui.horizontal_wrapped(|ui| {
        changed |= ui.checkbox(enabled, "Enabled").on_hover_text("Include this row in the result.").changed();
        ui.label(if style.paint_only {
            "Feather"
        } else if !relief {
            "Blend"
        } else if emboss {
            "Base"
        } else {
            "Rim"
        });
        changed |= ui
            .add(egui::DragValue::new(blend).speed(0.01).range(0.0..=sdf_model::MAX_SIZE))
            .on_hover_text("Width in model units. Zero gives a sharp edge.")
            .changed();
    });
    if relief {
        changed |= profile_controls(ui, profile);
        let mut on = relief_edge.is_some();
        let label = if emboss { "Top edge" } else { "Floor edge" };
        if ui
            .checkbox(&mut on, label)
            .on_hover_text("Off keeps this edge sharp. The width is limited by height or depth.")
            .changed()
        {
            *relief_edge =
                on.then(|| ReliefEdge { width: operation.relief_amount() * 0.25, profile: BlendProfile::Smooth });
            changed = true;
        }
        if let Some(edge) = relief_edge {
            changed |= dimension(ui, "Width", &mut edge.width, 0.0..=sdf_model::MAX_SIZE);
            changed |= profile_controls(ui, &mut edge.profile);
            if edge.width > operation.relief_amount() {
                ui.small(format!("Effective width {:.3}", operation.relief_amount()));
            }
        }
    }
    changed
}

fn profile_controls(ui: &mut Ui, profile: &mut BlendProfile) -> bool {
    ui.horizontal(|ui| {
        let smooth = ui.selectable_value(profile, BlendProfile::Smooth, "Smooth");
        let chamfer = ui.selectable_value(profile, BlendProfile::Chamfer, "Chamfer");
        smooth.changed() || chamfer.changed()
    })
    .inner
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

pub(super) fn drag_group(group: Group, parent: GroupTransform, mode: GizmoMode, transform: pose::Transform) -> Group {
    let mut g = group;
    match mode {
        GizmoMode::Move => {
            let limit = Vec3::splat(sdf_model::MAX_POSITION);
            g.center = (g.center + parent.inverse_delta(transform.translate)).clamp(-limit, limit);
        }
        GizmoMode::Scale if transform.linear != Mat3::IDENTITY => {
            let range = Group::SCALE_RANGE;
            g.scale = (g.scale * transform.linear.x_axis.length()).clamp(*range.start(), *range.end());
        }
        GizmoMode::Rotate if transform.linear != Mat3::IDENTITY => {
            g.degrees = super::euler_degrees(
                parent.rotation.conjugate() * glam::Quat::from_mat3(&transform.linear) * parent.rotation * g.rotation(),
            );
        }
        _ => {}
    }
    g
}
