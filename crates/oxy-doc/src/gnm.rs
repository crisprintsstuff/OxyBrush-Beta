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

#[derive(Clone, Debug, PartialEq)]
pub struct GnmRecipe {
    pub archive: [u8; 32],
    pub translation: Vec3,
    pub weights: Vec<f32>,
    pub pose: HeadPose,
}

impl GnmRecipe {
    pub(crate) const MAX_BYTES: usize = 45 + 49 + 4 * 768;

    pub(crate) fn valid(&self) -> bool {
        self.translation.is_finite()
            && (!self.pose.linked || self.pose.degrees[2] == self.pose.degrees[3])
            && self.pose.degrees.iter().all(|a| a.is_finite() && a.abs().max_element() <= 180.0)
            && (1..=768).contains(&self.weights.len())
            && self.weights.iter().all(|x| x.abs() <= 3.0)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let posed = self.pose != HeadPose::default();
        let mut raw = vec![if posed { 2 } else { 1 }];
        raw.extend(self.archive);
        raw.extend(self.translation.to_array().into_iter().flat_map(f32::to_le_bytes));
        if posed {
            raw.push(u8::from(self.pose.linked));
            for angles in self.pose.degrees {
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
        let weights = match raw[0] {
            1 => &raw[45..],
            2 if raw.len() >= 98 && raw[45] <= 1 => {
                pose.linked = raw[45] == 1;
                for (angle, bytes) in pose.degrees.iter_mut().zip(raw[46..94].as_chunks::<12>().0) {
                    *angle = vector(bytes);
                }
                &raw[94..]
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
        };
        recipe.valid().then_some(recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnm_pose_round_trip_and_legacy_default() {
        let pose = HeadPose::default();
        let mut recipe = GnmRecipe { archive: [5; 32], translation: Vec3::Y, weights: vec![0.5], pose };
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
        let recipe = GnmRecipe { archive: [42; 32], translation: Vec3::X, weights: vec![-3.; 768], pose };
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
