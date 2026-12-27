//! Compact GNM recipe. The user supplies the matching archive only on explicit edit.
use glam::Vec3;

#[derive(Clone, Debug, PartialEq)]
pub struct GnmRecipe {
    pub archive: [u8; 32],
    pub translation: Vec3,
    pub weights: Vec<f32>,
}

impl GnmRecipe {
    pub(crate) const MAX_BYTES: usize = 45 + 4 * 768;

    pub(crate) fn valid(&self) -> bool {
        self.translation.is_finite()
            && (1..=768).contains(&self.weights.len())
            && self.weights.iter().all(|x| x.abs() <= 3.0)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut raw = vec![1];
        raw.extend(self.archive);
        for x in self.translation.to_array().iter().chain(&self.weights) {
            raw.extend(x.to_le_bytes());
        }
        raw
    }

    pub(crate) fn decode(raw: &[u8]) -> Option<Self> {
        if !(49..=Self::MAX_BYTES).contains(&raw.len()) || raw[0] != 1 {
            return None;
        }
        let (values, tail) = raw[33..].as_chunks::<4>();
        if !tail.is_empty() {
            return None;
        }
        let mut floats = values.iter().copied().map(f32::from_le_bytes);
        let recipe = Self {
            archive: raw[1..33].try_into().ok()?,
            translation: Vec3::new(floats.next()?, floats.next()?, floats.next()?),
            weights: floats.collect(),
        };
        recipe.valid().then_some(recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnm_recipe_is_bounded_and_versioned() {
        let recipe = GnmRecipe { archive: [42; 32], translation: Vec3::X, weights: vec![-3.; 768] };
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
