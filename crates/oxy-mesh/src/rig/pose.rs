//! Joint offsets rotate at the joint. Bone offsets rotate a single child
//! branch at its parent before placing the child joint.

use super::{Rig, valid_angles};
use glam::{EulerRot, Mat4, Quat, Vec3};

#[derive(Debug, Clone, PartialEq)]
pub struct RigPose {
    pub joint_angles: Vec<Vec3>,
    /// Local XYZ angles for the incoming bone of each joint. Roots use zero.
    pub bone_angles: Vec<Vec3>,
}

impl RigPose {
    pub fn rest(joints: usize) -> Self {
        Self { joint_angles: vec![Vec3::ZERO; joints], bone_angles: vec![Vec3::ZERO; joints] }
    }

    pub fn has_bone_offsets(&self) -> bool {
        self.bone_angles.iter().any(|&angles| angles != Vec3::ZERO)
    }
}

impl Rig {
    pub fn angles(&self) -> &[Vec3] {
        &self.pose.joint_angles
    }

    pub fn set_angles(&mut self, angles: Vec<Vec3>) -> bool {
        if angles.len() != self.angles().len() || angles.iter().any(|&angle| !valid_angles(angle)) {
            return false;
        }
        self.pose.joint_angles = angles;
        true
    }

    pub fn pose(&self) -> &RigPose {
        &self.pose
    }

    pub fn set_pose(&mut self, pose: RigPose) -> bool {
        if !self.valid_pose(&pose) {
            return false;
        }
        self.pose = pose;
        true
    }

    pub(super) fn valid_pose(&self, pose: &RigPose) -> bool {
        let count = self.skeleton.bones.len();
        pose.joint_angles.len() == count
            && pose.bone_angles.len() == count
            && pose.joint_angles.iter().copied().all(valid_angles)
            && pose
                .bone_angles
                .iter()
                .enumerate()
                .all(|(joint, &angle)| angle == Vec3::ZERO || (valid_angles(angle) && self.bone_basis(joint).is_some()))
    }

    /// A nonzero incoming bone has a pivot and a direction in the parent frame.
    fn bone_basis(&self, index: usize) -> Option<(usize, Quat)> {
        let bone = self.skeleton.bones.get(index)?;
        let parent = bone.parent?;
        let parent_bind = self.skeleton.bones[parent].bind;
        let axis = parent_bind.inverse().transform_point3(bone.bind.w_axis.truncate()).try_normalize()?;
        Some((parent, Quat::from_rotation_arc(Vec3::Y, axis)))
    }

    /// Gizmo frame at the parent end of the selected bone. Local Y follows
    /// the posed bone and local X/Z follow the bone's roll.
    pub fn bone_frame(&self, index: usize) -> Option<Mat4> {
        let (parent, basis) = self.bone_basis(index)?;
        let angle = self.pose.bone_angles[index];
        Some(self.world_from_bind * self.posed_frames()[parent] * Mat4::from_quat(basis * rotation(angle)))
    }

    pub fn has_bone(&self, index: usize) -> bool {
        self.bone_basis(index).is_some()
    }

    /// Display a joint's local gizmo along its incoming bone. Angles still
    /// use the joint's authored basis, so existing poses keep their meaning.
    pub fn joint_gizmo_frame(&self, index: usize) -> Option<Mat4> {
        let joint = self.joint_frame(index)?;
        Some(self.bone_frame(index).map_or(joint, |bone| Mat4 { w_axis: joint.w_axis, ..bone }))
    }

    pub(super) fn posed_frames(&self) -> Vec<Mat4> {
        let mut posed = Vec::with_capacity(self.skeleton.bones.len());
        for (index, bone) in self.skeleton.bones.iter().enumerate() {
            let frame = bone.parent.map_or(bone.bind, |parent| {
                let parent_bind = self.skeleton.bones[parent].bind.inverse();
                let angle = self.pose.bone_angles[index];
                if angle == Vec3::ZERO {
                    return posed[parent] * parent_bind * bone.bind;
                }
                let (_, basis) = self.bone_basis(index).expect("validated bone offset");
                let offset = basis * rotation(angle) * basis.inverse();
                posed[parent] * Mat4::from_quat(offset) * parent_bind * bone.bind
            });
            posed.push(frame * Mat4::from_quat(bone.base * rotation(self.pose.joint_angles[index])));
        }
        posed
    }
}

fn rotation(angle: Vec3) -> Quat {
    let [x, y, z] = angle.to_array().map(f32::to_radians);
    Quat::from_euler(EulerRot::XYZ, x, y, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{armature::Armature, primitives};

    #[test]
    fn incoming_bone_turns_its_subtree_about_the_parent_and_round_trips() {
        let mut guide = Armature::new(Vec3::ZERO, 0.2, None);
        let right = guide.add_child(0, Vec3::X * 0.6, 0.2);
        guide.add_child(right, Vec3::X * 0.95, 0.2);
        let left = guide.add_child(0, Vec3::NEG_X * 0.6, 0.2);
        guide.add_child(left, Vec3::NEG_X * 0.95, 0.2);
        let mesh = primitives::icosphere(3, 1.0);
        let rig = Rig::from_armature(&guide, &mesh).unwrap();
        let rest = rig.joints();
        let index = |x: f32| rest.iter().position(|&(point, _)| (point.x - x).abs() < 1e-6).unwrap();
        let (left, left_tip, right, right_tip) = (index(-0.6), index(-0.95), index(0.6), index(0.95));

        let legacy = rig.encode();
        assert_eq!(legacy[0], 1);
        assert_eq!(Rig::decode(&legacy, mesh.vertex_count()).unwrap().pose(), rig.pose());

        let mut first = rig.clone();
        let mut pose = rig.pose().clone();
        pose.bone_angles[left] = Vec3::Z * 35.0;
        assert!(first.set_pose(pose));
        let joints = first.joints();
        let turn = Quat::from_rotation_z(35.0_f32.to_radians());
        assert_eq!(joints[0], rest[0]);
        assert_eq!(joints[right], rest[right]);
        assert_eq!(joints[right_tip], rest[right_tip]);
        for i in [left, left_tip] {
            assert!(joints[i].0.abs_diff_eq(turn * rest[i].0, 1e-5));
        }
        let skin = rig.reposed(&first, &mesh.positions).unwrap();
        for (&old, &new) in mesh.positions.iter().zip(&skin) {
            if old.x > 0.9 {
                assert_eq!(old, new);
            } else if old.x < -0.99 {
                assert!(new.abs_diff_eq(turn * old, 1e-5));
            }
        }

        let mut second = first.clone();
        let mut pose = first.pose().clone();
        pose.bone_angles[right] = Vec3::Z * -20.0;
        assert!(second.set_pose(pose));
        let both = second.joints();
        assert_eq!(both[left], joints[left]);
        assert_ne!(both[right_tip], joints[right_tip]);

        let encoded = second.encode();
        assert_eq!(encoded[0], 2);
        let decoded = Rig::decode(&encoded, mesh.vertex_count()).unwrap();
        assert_eq!(decoded.pose(), second.pose());
        assert_eq!(decoded.joints(), both);
        assert!(Rig::decode(&encoded[..encoded.len() - 1], mesh.vertex_count()).is_none());
        let mut invalid = second.pose().clone();
        invalid.bone_angles[0] = Vec3::X;
        assert!(!second.set_pose(invalid));
    }
}
