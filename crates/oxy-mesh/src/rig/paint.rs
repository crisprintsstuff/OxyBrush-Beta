//! Brush edits on the active base mesh's authored skin weights.

use super::{MAX_BYTES, MAX_VERTICES, Rig, Skeleton};
use crate::{Mesh, multires::Multires};
use std::sync::Arc;

/// Captured weight rows in the source skin's base order.
pub struct CopiedWeights {
    skeleton: Arc<Skeleton>,
    topology: u64,
}

fn base_surface(mesh: &Mesh, stack: Option<&Multires>) -> Option<(usize, u64)> {
    let count = stack.map_or(mesh.vertex_count(), |stack| stack.base_positions().len());
    if !(1..=MAX_VERTICES).contains(&count) || stack.is_some_and(|stack| !stack.is_bound_to(mesh)) {
        return None;
    }
    let topology =
        stack.map_or_else(|| crate::fur::topology_signature(count, &mesh.triangles), Multires::rig_base_signature);
    Some((count, topology))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeightPaintMode {
    #[default]
    Add,
    Subtract,
    /// Subtract from the selected joint and give the removed weight to this joint.
    TransferTo(usize),
    Smooth,
}

impl Rig {
    pub fn copy_weights(&self, mesh: &Mesh, stack: Option<&Multires>) -> Option<CopiedWeights> {
        if !self.fits_surface(mesh, stack) {
            return None;
        }
        let (_, topology) = base_surface(mesh, stack)?;
        Some(CopiedWeights { skeleton: Arc::clone(&self.skeleton), topology })
    }

    /// Replace weights on an identical ordered base, keeping this rig's
    /// placement, labels and pose. The active display levels may differ.
    pub fn with_copied_weights(&self, mesh: &Mesh, stack: Option<&Multires>, copied: &CopiedWeights) -> Option<Self> {
        let (count, topology) = base_surface(mesh, stack)?;
        if copied.topology != topology
            || copied.skeleton.weights.len() != count
            || copied.skeleton.bones != self.skeleton.bones
        {
            return None;
        }
        self.with_base_weights(mesh, stack, Arc::clone(&copied.skeleton))
    }

    /// Initialize the skin for weight painting with no assigned influences.
    /// A table of empty rows still identifies a skin in the existing format.
    pub fn with_empty_weights(&self, mesh: &Mesh, stack: Option<&Multires>) -> Option<Self> {
        let (count, _) = base_surface(mesh, stack)?;
        let skeleton = Arc::new(Skeleton { bones: Arc::clone(&self.skeleton.bones), weights: vec![Vec::new(); count] });
        self.with_base_weights(mesh, stack, skeleton)
    }

    fn with_base_weights(&self, mesh: &Mesh, stack: Option<&Multires>, skeleton: Arc<Skeleton>) -> Option<Self> {
        let mut rig = self.clone();
        if rig.is_unweighted() {
            rig.saved_poses = Arc::default();
        }
        rig.skeleton = skeleton;
        rig.topology = mesh.topology_version();
        rig.level_base = stack.map(Multires::rig_base_signature);
        rig.weights_fit_file().then_some(rig)
    }

    /// Map visible base vertices to weight rows. With subdivision levels the
    /// rows are in level order, which may differ from chunk order.
    pub fn weight_paint_order(&self, mesh: &Mesh, stack: Option<&Multires>) -> Option<Vec<u32>> {
        if self.is_unweighted() || !self.fits_surface(mesh, stack) {
            return None;
        }
        match stack {
            Some(stack) if stack.active() == 0 => Some(stack.level_indices(mesh)),
            Some(_) => None,
            None => Some((0..mesh.vertex_count() as u32).collect()),
        }
    }

    /// Apply one dab. Each input is a unique mesh vertex and its coverage in
    /// 0..=1. Smooth samples the pre-dab weights of the visible one-ring.
    /// Return the changed mesh vertices and new joint values for the overlay.
    pub fn paint_joint_weights(
        &mut self,
        mesh: &Mesh,
        order: &[u32],
        joint: usize,
        mode: WeightPaintMode,
        dab: &[(u32, f32)],
    ) -> Vec<(u32, f32)> {
        let bones = &self.skeleton.bones;
        if joint >= bones.len() || order.len() != mesh.vertex_count() {
            return Vec::new();
        }
        let single_joint = bones.len() == 1;
        let recipient = match mode {
            WeightPaintMode::TransferTo(to) if to < bones.len() && to != joint => Some(to as u16),
            WeightPaintMode::TransferTo(_) => return Vec::new(),
            _ => None,
        };
        let joint = joint as u16;
        // A fully assigned vertex still needs another influence when removing
        // weight. Prefer the nearest joint in the hierarchy.
        let fallback = bones[joint as usize]
            .parent
            .or_else(|| bones.iter().position(|bone| bone.parent == Some(joint as usize)))
            .unwrap_or(if joint == 0 { 1 } else { 0 }) as u16;

        let weights = &self.skeleton.weights;
        let row_index = |v: u32| order.get(v as usize).map(|&row| row as usize);
        let value = |v| weights.get(row_index(v)?).map(|row| joint_weight(row, joint));
        let changes: Vec<_> = dab
            .iter()
            .filter_map(|&(v, amount)| {
                let index = row_index(v)?;
                let coverage = amount.clamp(0.0, 1.0) * (1.0 - mesh.mask[v as usize].clamp(0.0, 1.0));
                if !coverage.is_finite() || coverage <= 0.0 || mesh.is_vertex_hidden(v) {
                    return None;
                }
                let before = value(v)?;
                let target = match mode {
                    WeightPaintMode::Add => 1.0,
                    WeightPaintMode::Subtract | WeightPaintMode::TransferTo(_) => 0.0,
                    WeightPaintMode::Smooth => {
                        let (sum, n) = mesh
                            .neighbors(v)
                            .iter()
                            .copied()
                            .filter(|&nb| !mesh.is_vertex_hidden(nb))
                            .filter_map(value)
                            .fold((0.0, 0u32), |(sum, n), w| (sum + w, n + 1));
                        if n == 0 { before } else { sum / n as f32 }
                    }
                };
                let after = (before + (target - before) * coverage).clamp(0.0, 1.0);
                if let Some(to) = recipient {
                    let row = &weights[index];
                    // When a partial transfer needs another slot in a full
                    // imported row, leave its existing influences in place.
                    if after > 0.0 && row.len() == usize::from(u8::MAX) && joint_weight(row, to) == 0.0 {
                        return None;
                    }
                }
                ((after - before).abs() > 1e-6).then_some((v, index, before, after))
            })
            .collect();
        if changes.is_empty() {
            return Vec::new();
        }
        let weights = &mut Arc::make_mut(&mut self.skeleton).weights;
        changes
            .into_iter()
            .map(|(vertex, row, before, after)| {
                let row = &mut weights[row];
                if single_joint {
                    // A one-joint skin can either follow that joint or stay unweighted.
                    row.clear();
                    let assigned = if after > before { 1.0 } else { 0.0 };
                    if assigned > 0.0 {
                        row.push((joint, assigned));
                    }
                    return (vertex, assigned);
                }
                // A previously unweighted vertex has no other influence to
                // normalize against. Its first assigned joint owns the row.
                let after = if row.is_empty() && after > 0.0 { 1.0 } else { after };
                if let Some(to) = recipient {
                    let received = joint_weight(row, to) + (before - after);
                    row.retain(|&(bone, weight)| bone != joint && bone != to && weight > 0.0);
                    row.push((to, received));
                    if after > 0.0 {
                        row.push((joint, after));
                    }
                } else {
                    replace_weight(row, joint, after, fallback);
                }
                (vertex, after)
            })
            .collect()
    }

    /// Storage owned by a weight table separated by a paint edit.
    pub fn weight_memory_bytes(&self) -> usize {
        self.skeleton.weights.capacity() * size_of::<Vec<(u16, f32)>>()
            + self.skeleton.weights.iter().map(|row| row.capacity() * size_of::<(u16, f32)>()).sum::<usize>()
    }

    /// An edited skin must still fit the existing RIGG/RIGM payload budget.
    pub fn weights_fit_file(&self) -> bool {
        self.header_bytes() + self.skeleton.weights.iter().map(|row| 1 + 6 * row.len()).sum::<usize>() <= MAX_BYTES
    }
}

pub(super) fn joint_weight(row: &[(u16, f32)], joint: u16) -> f32 {
    row.iter().filter(|&&(bone, _)| bone == joint).map(|&(_, weight)| weight).sum::<f32>().clamp(0.0, 1.0)
}

fn replace_weight(row: &mut Vec<(u16, f32)>, joint: u16, weight: f32, fallback: u16) {
    row.retain(|&(bone, amount)| bone != joint && amount > 0.0 && weight < 1.0);
    // The rig format stores the influence count in one byte. Preserve
    // imported rows at that limit by replacing their smallest influence.
    if weight > 0.0
        && row.len() == usize::from(u8::MAX)
        && let Some((smallest, _)) = row.iter().enumerate().min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1))
    {
        row.swap_remove(smallest);
    }
    if weight < 1.0 {
        let sum = row.iter().map(|&(_, amount)| amount).sum::<f32>();
        if sum <= f32::EPSILON {
            row.clear();
            row.push((fallback, 1.0 - weight));
        } else {
            for (_, amount) in row.iter_mut() {
                *amount = *amount / sum * (1.0 - weight);
            }
        }
    }
    if weight > 0.0 {
        row.push((joint, weight));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{armature::Armature, primitives};
    use glam::Vec3;

    #[test]
    fn copied_weights_match_the_ordered_base_and_empty_rows_can_be_painted() {
        let mesh = primitives::icosphere(1, 1.0);
        let mut guide = Armature::new(Vec3::NEG_Y, 0.2, None);
        guide.add_child(0, Vec3::Y, 0.2);
        let skin = Rig::from_armature(&guide, &mesh).unwrap();
        let copied = skin.copy_weights(&mesh, None).unwrap();
        let mut empty = skin.with_empty_weights(&mesh, None).unwrap();
        assert!(empty.mesh_weights(&mesh).unwrap().iter().all(Vec::is_empty));
        let order = empty.weight_paint_order(&mesh, None).unwrap();
        assert_eq!(empty.paint_joint_weights(&mesh, &order, 1, WeightPaintMode::Add, &[(0, 0.5)]), [(0, 1.0)]);
        assert!(empty.weights_fit_file());

        let mut levels = Multires::new(&mesh);
        let prepared = levels.prepare(&mesh);
        let fine = Mesh::from_data(levels.add_level_prepared_with(prepared, true));
        levels.bind(&fine);
        let mut target = skin.with_empty_weights(&fine, Some(&levels)).unwrap();
        assert!(target.set_angles(vec![Vec3::ZERO, Vec3::X * 20.0]));
        let pasted = target.with_copied_weights(&fine, Some(&levels), &copied).unwrap();
        assert!(pasted.fits_surface(&fine, Some(&levels)));
        assert_eq!(pasted.skeleton.weights, skin.skeleton.weights);
        assert_eq!(pasted.pose(), target.pose());

        let mut data = mesh.to_data();
        data.triangles.reverse();
        data.triangles[0].swap(0, 1);
        let different = Mesh::from_data(data);
        assert!(target.with_copied_weights(&different, None, &copied).is_none());
        guide.spheres[1].center = Vec3::X;
        let another_rig = Rig::from_armature(&guide, &mesh).unwrap();
        assert!(another_rig.with_copied_weights(&mesh, None, &copied).is_none());

        let root = super::super::BindJoint { name: "Root".into(), parent: None, frame: glam::Mat4::IDENTITY };
        let mut one = Rig::from_bind_joints(&[root]).unwrap().with_empty_weights(&mesh, None).unwrap();
        assert_eq!(one.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::Add, &[(0, 0.5)]), [(0, 1.0)]);
        assert_eq!(one.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::Subtract, &[(0, 0.5)]), [(0, 0.0)]);
    }

    #[test]
    fn paint_modes_scale_other_influences_and_respect_masks_and_hidden_vertices() {
        let mut mesh = primitives::icosphere(0, 1.0);
        let mut guide = Armature::new(Vec3::ZERO, 0.2, None);
        guide.add_child(0, Vec3::X, 0.2);
        guide.add_child(0, Vec3::Y, 0.2);
        let mut rig = Rig::from_armature(&guide, &mesh).unwrap();
        Arc::make_mut(&mut rig.skeleton).weights.fill(vec![(0, 0.25), (1, 0.25), (2, 0.5)]);
        let order = rig.weight_paint_order(&mesh, None).unwrap();

        let masked = 0;
        let hidden = 1;
        let target = 2;
        mesh.mask[masked as usize] = 1.0;
        let mut visibility = vec![false; mesh.triangle_count()];
        for face in mesh.vertex_triangles(hidden) {
            visibility[face as usize] = true;
        }
        mesh.set_hidden(visibility);
        assert!(mesh.is_vertex_hidden(hidden));
        let dab = [(masked, 1.0), (hidden, 1.0), (target, 0.5)];
        let changed = rig.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::Add, &dab);
        assert_eq!(changed, [(target, 0.625)]);
        let get = |rig: &Rig, vertex: u32, joint| joint_weight(&rig.skeleton.weights[vertex as usize], joint);
        assert_eq!(get(&rig, masked, 0), 0.25);
        assert_eq!(get(&rig, hidden, 0), 0.25);
        assert!((get(&rig, target, 2) - 0.25).abs() < 1e-6);
        let changed = rig.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::Smooth, &[(target, 1.0)]);
        assert_eq!(changed, [(target, 0.25)]);
        let changed = rig.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::Subtract, &[(target, 1.0)]);
        assert_eq!(changed, [(target, 0.0)]);
        let row = &rig.skeleton.weights[target as usize];
        assert!((row.iter().map(|(_, w)| w).sum::<f32>() - 1.0).abs() < 1e-6);
        assert!(Rig::decode(&rig.encode(), mesh.vertex_count()).is_some());
    }

    #[test]
    fn transferring_two_joint_weights_keeps_both_cleared() {
        let mesh = primitives::icosphere(0, 1.0);
        let mut guide = Armature::new(Vec3::ZERO, 0.2, None);
        for point in [Vec3::X, Vec3::Y, Vec3::Z] {
            guide.add_child(0, point, 0.2);
        }
        let mut rig = Rig::from_armature(&guide, &mesh).unwrap();
        Arc::make_mut(&mut rig.skeleton).weights[0] = vec![(0, 0.25), (1, 0.25), (3, 0.5)];
        let order = rig.weight_paint_order(&mesh, None).unwrap();
        assert!(rig.paint_joint_weights(&mesh, &order, 0, WeightPaintMode::TransferTo(0), &[(0, 1.0)]).is_empty());
        for (joint, coverage) in [(0, 0.5), (0, 1.0), (1, 1.0)] {
            let changed =
                rig.paint_joint_weights(&mesh, &order, joint, WeightPaintMode::TransferTo(2), &[(0, coverage)]);
            assert_eq!(changed, [(0, if coverage == 0.5 { 0.125 } else { 0.0 })]);
        }
        let row = &rig.skeleton.weights[0];
        assert_eq!(joint_weight(row, 0), 0.0);
        assert_eq!(joint_weight(row, 1), 0.0);
        assert_eq!(joint_weight(row, 2), 0.5);
        assert_eq!(joint_weight(row, 3), 0.5);
    }

    #[test]
    fn removing_the_only_influence_uses_the_fallback_and_full_rows_stay_encodable() {
        let mut single = vec![(1, 1.0)];
        replace_weight(&mut single, 1, 0.25, 0);
        assert_eq!(single, [(0, 0.75), (1, 0.25)]);
        let mut full = (0..255).map(|joint| (joint, 1.0 / 255.0)).collect::<Vec<_>>();
        replace_weight(&mut full, 255, 0.5, 0);
        assert_eq!(full.len(), 255);
        assert_eq!(joint_weight(&full, 255), 0.5);
        assert!((full.iter().map(|(_, w)| w).sum::<f32>() - 1.0).abs() < 1e-5);
    }
}
