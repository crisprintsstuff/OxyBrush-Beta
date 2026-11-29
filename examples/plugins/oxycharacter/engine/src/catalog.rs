//! Shared order for the manifest and its WebAssembly guest parameters.

pub const MORPHS: [(&str, &str); 8] = [
    ("gender", "Body shape"),
    ("muscle", "Muscle"),
    ("weight", "Weight"),
    ("torso/torso-scale-horiz-decr-incr", "Torso width"),
    ("torso/torso-scale-depth-decr-incr", "Torso depth"),
    ("hip/hip-scale-horiz-decr-incr", "Hip width"),
    ("head/head-scale-horiz-decr-incr", "Head width"),
    ("nose/nose-scale-horiz-decr-incr", "Nose width"),
];

pub const OUTFIT: [(&str, &str); 4] = [
    (character_fit::wardrobe::TEE, "T-shirt"),
    (character_fit::wardrobe::PANTS, "Trousers"),
    (character_fit::wardrobe::SKIRT, "Skirt"),
    (character_fit::wardrobe::HAIR, "Hair"),
];

pub const MORPH_START: usize = 3;
pub const POSE: usize = MORPH_START + MORPHS.len() + 1;
pub const BONE: usize = POSE + 1;
pub const ROTATION: usize = BONE + 1;
pub const CLOTHING: usize = ROTATION + 4;
pub const TIGHTNESS: usize = CLOTHING + OUTFIT.len();
pub const PARAM_COUNT: usize = TIGHTNESS + 1;
