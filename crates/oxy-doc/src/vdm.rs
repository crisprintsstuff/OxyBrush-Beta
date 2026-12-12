//! Captured VDM bake plane, in the saved target mesh's vertex order.

use glam::Vec3;
use oxy_mesh::MeshData;

pub const MAX_VDM_PLANE_SIZE: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct SavedVdmBase {
    pub piece: u32,
    pub signature: u64,
    pub positions: Vec<Vec3>,
}

impl SavedVdmBase {
    pub fn signature(mesh: &MeshData) -> u64 {
        let topology = oxy_mesh::fur::topology_signature(mesh.positions.len(), &mesh.triangles);
        mesh.uv
            .iter()
            .flatten()
            .flat_map(|uv| uv.to_array())
            .fold(topology, |hash, value| (hash ^ u64::from(value.to_bits())).wrapping_mul(0x100_0000_01b3))
    }

    pub fn matches(&self, mesh: &MeshData) -> bool {
        self.positions.len() == mesh.positions.len()
            && self.positions.len() <= MAX_VDM_PLANE_SIZE
            && !mesh.triangles.is_empty()
            && mesh.triangles.len() <= MAX_VDM_PLANE_SIZE
            && self.signature == Self::signature(mesh)
    }
}
