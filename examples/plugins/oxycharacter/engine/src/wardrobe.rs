#[cfg(target_arch = "wasm32")]
use character_fit::GarmentMesh;
use character_fit::{FitSettings, GarmentBind};
use character_rig::Influence;
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// The prepared wardrobe stores OxyCharacter's binding and skin weights.
#[derive(Deserialize, Serialize)]
pub struct Garment {
    pub id: String,
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    pub binding: GarmentBind,
    pub skin: Vec<Influence>,
    pub settings: FitSettings,
}

#[cfg(target_arch = "wasm32")]
impl Garment {
    pub fn mesh(&self) -> GarmentMesh {
        GarmentMesh::from_parts(self.positions.clone(), self.triangles.clone(), Vec::new())
    }
}
