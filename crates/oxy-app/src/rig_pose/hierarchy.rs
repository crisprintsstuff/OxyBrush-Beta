use egui::{
    ComboBox, PopupCloseBehavior, Ui,
    collapsing_header::{CollapsingState, paint_default_icon},
};
use oxy_mesh::rig::Rig;

const MAX_PICKER_HEIGHT: f32 = 360.0;

/// Pick from a collapsible outline without changing the skeleton's index order.
pub(super) fn joint_picker(ui: &mut Ui, salt: (&str, u64), rig: &Rig, selected: usize) -> Option<usize> {
    ComboBox::from_id_salt(salt)
        .selected_text(rig.names().nth(selected).unwrap_or_default())
        .truncate()
        .height(MAX_PICKER_HEIGHT)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            let names: Vec<_> = rig.names().collect();
            // Keep room in the popup when a branch is collapsed so reopening
            // it does not clip the children to the previously visible size.
            let row_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            ui.set_min_height((names.len() as f32 * row_height).min(MAX_PICKER_HEIGHT));
            let (roots, branches) = joint_branches(rig);
            let mut picked = None;
            for root in roots {
                joint_row(ui, root, &names, &branches, selected, &mut picked);
            }
            if picked.is_some() {
                ui.close();
            }
            picked
        })
        .inner
        .flatten()
}

fn joint_branches(rig: &Rig) -> (Vec<usize>, Vec<Vec<usize>>) {
    let mut roots = Vec::new();
    let mut branches = vec![Vec::new(); rig.angles().len()];
    for (index, parent) in rig.joint_parents().enumerate() {
        if let Some(parent) = parent {
            branches[parent].push(index);
        } else {
            roots.push(index);
        }
    }
    (roots, branches)
}

fn joint_row(
    ui: &mut Ui,
    index: usize,
    names: &[&str],
    branches: &[Vec<usize>],
    selected: usize,
    picked: &mut Option<usize>,
) {
    let children = &branches[index];
    let id = ui.make_persistent_id(("joint-branch", index));
    let mut branch = (!children.is_empty()).then(|| CollapsingState::load_with_default_open(ui.ctx(), id, true));
    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 0.0;
        if let Some(branch) = &mut branch {
            branch.show_toggle_button(ui, paint_default_icon);
        } else {
            ui.add_space(ui.spacing().indent);
        }
        ui.spacing_mut().item_spacing.x = spacing;
        if ui.selectable_label(index == selected, names[index]).clicked() {
            *picked = Some(index);
        }
    });
    if let Some(branch) = branch {
        branch.store(ui.ctx());
        if branch.is_open() {
            ui.indent(id, |ui| {
                for &child in children {
                    joint_row(ui, child, names, branches, selected, picked);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;
    use oxy_mesh::rig::BindJoint;

    #[test]
    fn joint_outline_groups_each_joint_under_its_parent() {
        let joints = [("Root", None), ("Shoulder", Some(0)), ("Hip", Some(0)), ("Elbow", Some(1)), ("Knee", Some(2))]
            .map(|(name, parent)| BindJoint { name: name.to_owned(), parent, frame: Mat4::IDENTITY });
        let rig = Rig::from_bind_joints(&joints).unwrap();
        let (roots, branches) = joint_branches(&rig);
        assert_eq!(roots, [0]);
        assert_eq!(branches, [vec![1, 2], vec![3], vec![4], vec![], vec![]]);
    }
}
