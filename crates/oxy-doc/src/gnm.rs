//! Compact GNM recipe. The user supplies the matching archive only on explicit edit.
use glam::Vec3;

/// Local XYZ angles in degrees for neck, head, left eye and right eye.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadPose {
    pub degrees: [Vec3; 4],
    pub linked: bool,
}

impl Default for HeadPose {
    fn default() -> Self {
        Self { degrees: [Vec3::ZERO; 4], linked: true }
    }
}

/// Bone-local rotation vectors in degrees, indexed by the matched Body archive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyPose {
    pub degrees: [Vec3; 64],
    pub mirror: bool,
}

impl Default for BodyPose {
    fn default() -> Self {
        Self { degrees: [Vec3::ZERO; 64], mirror: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GnmRecipe {
    pub archive: [u8; 32],
    pub translation: Vec3,
    pub weights: Vec<f32>,
    pub pose: HeadPose,
    pub body: BodyPose,
}

impl GnmRecipe {
    const BODY_END: usize = 46 + 64 * 12;
    pub(crate) const MAX_BYTES: usize = Self::BODY_END + 4 * 768;

    pub(crate) fn valid(&self) -> bool {
        self.translation.is_finite()
            && (self.body == BodyPose::default() || self.pose == HeadPose::default())
            && self.body.degrees.iter().all(|v| v.is_finite() && v.length() <= 180.001)
            && (!self.pose.linked || self.pose.degrees[2] == self.pose.degrees[3])
            && self.pose.degrees.iter().all(|a| a.is_finite() && a.abs().max_element() <= 180.0)
            && (1..=768).contains(&self.weights.len())
            && self.weights.iter().all(|x| x.abs() <= 3.0)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let angles: Option<(u8, bool, &[Vec3])> = if self.body != BodyPose::default() {
            Some((3, self.body.mirror, &self.body.degrees))
        } else if self.pose != HeadPose::default() {
            Some((2, self.pose.linked, &self.pose.degrees))
        } else {
            None
        };
        let mut raw = vec![angles.map_or(1, |a| a.0)];
        raw.extend(self.archive);
        raw.extend(self.translation.to_array().into_iter().flat_map(f32::to_le_bytes));
        if let Some((_, flag, joints)) = angles {
            raw.push(u8::from(flag));
            for angles in joints {
                raw.extend(angles.to_array().into_iter().flat_map(f32::to_le_bytes));
            }
        }
        for x in &self.weights {
            raw.extend(x.to_le_bytes());
        }
        raw
    }

    pub(crate) fn decode(raw: &[u8]) -> Option<Self> {
        if !(49..=Self::MAX_BYTES).contains(&raw.len()) {
            return None;
        }
        let vector = |bytes: &[u8]| {
            let a = bytes.as_chunks::<4>().0;
            Vec3::new(f32::from_le_bytes(a[0]), f32::from_le_bytes(a[1]), f32::from_le_bytes(a[2]))
        };
        let mut pose = HeadPose::default();
        let mut body = BodyPose::default();
        let weights = match raw[0] {
            1 => &raw[45..],
            2 if raw.len() >= 98 && raw[45] <= 1 => {
                pose.linked = raw[45] == 1;
                for (angle, bytes) in pose.degrees.iter_mut().zip(raw[46..94].as_chunks::<12>().0) {
                    *angle = vector(bytes);
                }
                &raw[94..]
            }
            3 if raw.len() >= Self::BODY_END + 4 && raw[45] <= 1 => {
                body.mirror = raw[45] == 1;
                for (angle, bytes) in body.degrees.iter_mut().zip(raw[46..Self::BODY_END].as_chunks::<12>().0) {
                    *angle = vector(bytes);
                }
                &raw[Self::BODY_END..]
            }
            _ => return None,
        };
        let (values, tail) = weights.as_chunks::<4>();
        if !tail.is_empty() {
            return None;
        }
        let recipe = Self {
            archive: raw[1..33].try_into().ok()?,
            translation: vector(&raw[33..45]),
            weights: values.iter().copied().map(f32::from_le_bytes).collect(),
            pose,
            body,
        };
        recipe.valid().then_some(recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnm_body_pose_is_versioned_and_bounded() {
        let mut recipe = GnmRecipe {
            archive: [1; 32],
            translation: Vec3::ZERO,
            weights: vec![0.25; 735],
            pose: HeadPose::default(),
            body: BodyPose::default(),
        };
        let legacy = recipe.encode();
        assert_eq!(legacy[0], 1);
        assert_eq!(GnmRecipe::decode(&legacy).unwrap(), recipe);
        recipe.body.mirror = true;
        recipe.body.degrees[63] = Vec3::new(10., -45., 5.);
        let mut bytes = recipe.encode();
        assert_eq!(bytes[0], 3);
        assert_eq!(GnmRecipe::decode(&bytes).unwrap(), recipe);
        assert!(GnmRecipe::decode(&bytes[..GnmRecipe::BODY_END]).is_none());
        bytes[45] = 2;
        assert!(GnmRecipe::decode(&bytes).is_none());
        bytes[45] = 0;
        for value in [181_f32, f32::NAN, f32::INFINITY] {
            bytes[46..50].copy_from_slice(&value.to_le_bytes());
            assert!(GnmRecipe::decode(&bytes).is_none());
        }
        recipe.pose.linked = false;
        assert!(!recipe.valid());
    }

    #[test]
    fn gnm_pose_round_trip_and_legacy_default() {
        let pose = HeadPose::default();
        let mut recipe =
            GnmRecipe { archive: [5; 32], translation: Vec3::Y, weights: vec![0.5], pose, body: BodyPose::default() };
        let legacy = recipe.encode();
        assert_eq!(legacy[0], 1);
        assert_eq!(GnmRecipe::decode(&legacy).unwrap().pose, pose);
        recipe.pose.linked = false;
        recipe.pose.degrees[1].y = -20.;
        recipe.pose.degrees[2].x = 0.25;
        let mut raw = recipe.encode();
        assert_eq!(raw[0], 2);
        assert_eq!(GnmRecipe::decode(&raw), Some(recipe));
        for end in 0..raw.len() {
            assert!(GnmRecipe::decode(&raw[..end]).is_none());
        }
        raw[45] = 1;
        assert!(GnmRecipe::decode(&raw).is_none());
        raw[45] = 2;
        assert!(GnmRecipe::decode(&raw).is_none());
        raw[45] = 0;
        raw[46..50].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(GnmRecipe::decode(&raw).is_none());
    }

    #[test]
    fn gnm_recipe_is_bounded_and_versioned() {
        let pose = HeadPose::default();
        let recipe = GnmRecipe {
            archive: [42; 32],
            translation: Vec3::X,
            weights: vec![-3.; 768],
            pose,
            body: BodyPose::default(),
        };
        let raw = recipe.encode();
        assert_eq!(GnmRecipe::decode(&raw), Some(recipe));
        for bad in [&raw[..45], &raw[..46], &raw[..raw.len() - 1], &[0; 4000]] {
            assert_eq!(GnmRecipe::decode(bad), None);
        }
        for (offset, value) in [(33, f32::INFINITY), (45, f32::NAN), (49, 3.1)] {
            let mut bad = raw.clone();
            bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(GnmRecipe::decode(&bad), None);
        }
        let mut bad = raw;
        bad[0] = 2;
        assert_eq!(GnmRecipe::decode(&bad), None);
    }
}
