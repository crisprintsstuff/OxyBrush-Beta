//! A named collection of applied joint offsets owned by a scene armature.

use super::{MAX_BONES, Rig, RigPose, extend_floats, floats, take};
use glam::Vec3;
use std::sync::Arc;

pub const MAX_SAVED_POSES: usize = 64;
pub const MAX_POSE_NAME_BYTES: usize = 80;
pub const MAX_POSE_LIBRARY_BYTES: usize = 11 + MAX_SAVED_POSES * (1 + MAX_POSE_NAME_BYTES + MAX_BONES * 24 + 12);

#[derive(Debug, Clone, PartialEq)]
pub struct SavedPose {
    pub name: String,
    pub pose: Arc<RigPose>,
}

impl Rig {
    pub fn saved_poses(&self) -> &[SavedPose] {
        &self.saved_poses
    }

    pub fn save_pose(&mut self, name: &str) -> Result<(), &'static str> {
        if !self.is_unweighted() {
            return Err("Select the scene armature to save a pose");
        }
        if self.saved_poses.len() == MAX_SAVED_POSES {
            return Err("This armature's pose library is full");
        }
        let name = pose_name(name, self.saved_poses.iter())?;
        let mut poses = self.saved_poses.to_vec();
        poses.push(SavedPose { name, pose: Arc::new(self.pose().clone()) });
        self.saved_poses = poses.into();
        Ok(())
    }

    pub fn rename_saved_pose(&mut self, index: usize, name: &str) -> Result<bool, &'static str> {
        let current = self.saved_poses.get(index).ok_or("Select a saved pose")?;
        if current.name == name.trim() {
            return Ok(false);
        }
        let others = self.saved_poses.iter().enumerate().filter_map(|(i, pose)| (i != index).then_some(pose));
        let name = pose_name(name, others)?;
        Arc::make_mut(&mut self.saved_poses)[index].name = name;
        Ok(true)
    }

    pub fn update_saved_pose(&mut self, index: usize) -> bool {
        let Some(pose) = self.saved_poses.get(index) else { return false };
        if pose.pose.as_ref() == self.pose() {
            return false;
        }
        let pose = Arc::new(self.pose().clone());
        Arc::make_mut(&mut self.saved_poses)[index].pose = pose;
        true
    }

    pub fn remove_saved_pose(&mut self, index: usize) -> bool {
        if index >= self.saved_poses.len() {
            return false;
        }
        let mut poses = self.saved_poses.to_vec();
        poses.remove(index);
        self.saved_poses = poses.into();
        true
    }

    pub fn saved_pose_bytes(&self) -> usize {
        self.saved_poses
            .iter()
            .map(|pose| {
                size_of::<SavedPose>() + pose.name.len() + size_of::<RigPose>() + pose.pose.joint_angles.len() * 24
            })
            .sum()
    }

    /// RPOS, little-endian. Header: version (u8), layout fingerprint (u64),
    /// entry count (u16). Each entry holds a UTF-8 name (u8 length) and XYZ
    /// degrees for each joint. Version 2 appends the bone offsets. Version 3
    /// appends the root offset after the bone offsets of each entry.
    pub fn encode_pose_library(&self) -> Option<Vec<u8>> {
        if self.saved_poses.is_empty() {
            return None;
        }
        let version = self.saved_poses.iter().map(|entry| entry.pose.encoding_version()).max()?;
        let mut data = vec![version];
        data.extend(self.pose_layout().to_le_bytes());
        data.extend((self.saved_poses.len() as u16).to_le_bytes());
        for pose in self.saved_poses() {
            data.push(pose.name.len() as u8);
            data.extend(pose.name.as_bytes());
            extend_floats(&mut data, pose.pose.joint_angles.iter().flat_map(|angles| angles.to_array()));
            if version >= 2 {
                extend_floats(&mut data, pose.pose.bone_angles.iter().flat_map(|angles| angles.to_array()));
            }
            if version == 3 {
                extend_floats(&mut data, pose.pose.root_offset.to_array());
            }
        }
        Some(data)
    }

    /// Optional metadata must match the owning rig's bind frames and order.
    /// Leave the current library and applied pose intact on a malformed section.
    pub fn decode_pose_library(&mut self, mut data: &[u8]) -> Option<()> {
        if !self.is_unweighted() || !self.saved_poses.is_empty() || data.len() > MAX_POSE_LIBRARY_BYTES {
            return None;
        }
        let [version @ 1..=3] = take::<1>(&mut data)? else { return None };
        if u64::from_le_bytes(take(&mut data)?) != self.pose_layout() {
            return None;
        }
        let count = usize::from(u16::from_le_bytes(take(&mut data)?));
        if !(1..=MAX_SAVED_POSES).contains(&count) {
            return None;
        }
        let mut poses = Vec::with_capacity(count);
        for _ in 0..count {
            let [len] = take::<1>(&mut data)?;
            let (name, rest) = data.split_at_checked(usize::from(len))?;
            let name = pose_name(std::str::from_utf8(name).ok()?, poses.iter()).ok()?;
            data = rest;
            let mut pose = RigPose::rest(self.angles().len());
            for angle in &mut pose.joint_angles {
                *angle = Vec3::from_array(floats(&mut data)?);
            }
            if version >= 2 {
                for angle in &mut pose.bone_angles {
                    *angle = Vec3::from_array(floats(&mut data)?);
                }
            }
            if version == 3 {
                pose.root_offset = Vec3::from_array(floats(&mut data)?);
            }
            if !self.valid_pose(&pose) {
                return None;
            }
            poses.push(SavedPose { name, pose: Arc::new(pose) });
        }
        if !data.is_empty() {
            return None;
        }
        self.saved_poses = poses.into();
        Some(())
    }

    /// FNV-1a over the serialized parent indices and local bind frames.
    /// Names, placement, and skin weights are editable without changing the layout.
    fn pose_layout(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for bone in self.skeleton.bones.iter() {
            let parent = bone.parent.map_or(u16::MAX, |index| index as u16);
            let frames = bone.bind.to_cols_array().into_iter().chain(bone.base.to_array());
            for byte in parent.to_le_bytes().into_iter().chain(frames.flat_map(f32::to_le_bytes)) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
        }
        hash
    }
}

fn pose_name<'a>(name: &str, mut existing: impl Iterator<Item = &'a SavedPose>) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a pose name");
    }
    if name.len() > MAX_POSE_NAME_BYTES || name.chars().any(char::is_control) {
        return Err("Use a pose name up to 80 bytes with no control characters");
    }
    if existing.any(|pose| pose.name.eq_ignore_ascii_case(name)) {
        return Err("Choose a different pose name");
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{armature::Armature, primitives};
    use glam::Mat4;

    fn armature(tip: Vec3) -> Rig {
        let mut guide = Armature::new(Vec3::ZERO, 0.1, None);
        guide.add_child(0, tip, 0.1);
        Rig::from_armature(&guide, &primitives::icosphere(0, 1.0)).unwrap().unweighted()
    }

    #[test]
    fn pose_library_preserves_offsets_and_rejects_damaged_or_different_layouts() {
        let mut rig = armature(Vec3::Y);
        assert!(rig.encode_pose_library().is_none());
        let angles = vec![Vec3::ZERO, Vec3::X * 45.0];
        assert!(rig.set_angles(angles.clone()));
        rig.save_pose("  Reach  ").unwrap();
        assert!(rig.save_pose("reach").is_err());
        assert!(rig.save_pose(" ").is_err());
        assert!(rig.set_angles(vec![Vec3::ZERO; 2]));
        assert_eq!(rig.saved_poses()[0].pose.joint_angles.as_slice(), angles.as_slice());
        assert!(rig.rename_saved_pose(0, "Reach forward").unwrap());
        assert!(rig.rename_joint(1, "Shoulder").unwrap());
        assert!(rig.transform(Mat4::from_translation(Vec3::Z)));
        let bytes = rig.encode_pose_library().unwrap();
        let mut restored = Rig::decode_armature(&rig.encode()).unwrap();
        restored.decode_pose_library(&bytes).unwrap();
        assert_eq!(restored.saved_poses(), rig.saved_poses());
        assert_eq!(restored.angles(), &[Vec3::ZERO; 2]);
        assert!(restored.update_saved_pose(0));
        assert!(!restored.update_saved_pose(0));
        assert!(restored.remove_saved_pose(0));
        assert!(restored.saved_poses().is_empty());

        let mut different = armature(Vec3::X);
        assert!(different.decode_pose_library(&bytes).is_none());
        assert!(different.saved_poses().is_empty());

        let mut malformed = bytes.clone();
        let end = malformed.len();
        malformed[end - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(restored.decode_pose_library(&malformed).is_none());
        assert!(restored.decode_pose_library(&bytes[..bytes.len() - 1]).is_none());
        assert!(restored.saved_poses().is_empty());
    }
}
