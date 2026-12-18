//! Source, primitive, and brush recipe accompanying a generated SDF piece.

use glam::Vec3;
use oxy_mesh::sdf::{BrushStroke, Group, MeshSource, Primitive};
use oxy_mesh::{Mesh, MeshData};
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct SdfModel {
    pub source: Option<Arc<MeshSource>>,
    pub primitives: Vec<Primitive>,
    pub groups: Vec<Group>,
    pub brush_strokes: Vec<BrushStroke>,
    pub resolution: u32,
    pub adaptive_detail: bool,
    pub(crate) vertices: u32,
    pub(crate) triangles: u32,
    /// Digest of the generated positions and faces in the current mesh order.
    pub(crate) surface: [u8; 32],
}

impl SdfModel {
    pub fn new(primitives: Vec<Primitive>, resolution: u32, mesh: &Mesh) -> Self {
        Self {
            source: None,
            primitives,
            groups: Vec::new(),
            brush_strokes: Vec::new(),
            resolution,
            adaptive_detail: false,
            vertices: mesh.vertex_count() as u32,
            triangles: mesh.triangle_count() as u32,
            surface: surface(&mesh.positions, &mesh.triangles),
        }
    }

    pub fn matches(&self, mesh: &Mesh) -> bool {
        self.matches_geometry(&mesh.positions, &mesh.triangles)
    }

    /// Remember whether the saved recipe was still current before the mesh
    /// loader reorders the vertices. Keep a stale recipe available as a copy.
    pub(crate) fn matches_data(&self, data: &MeshData) -> bool {
        self.matches_geometry(&data.positions, &data.triangles)
    }

    pub(crate) fn rebind(&mut self, mesh: &Mesh) {
        self.vertices = mesh.vertex_count() as u32;
        self.triangles = mesh.triangle_count() as u32;
        self.surface = surface(&mesh.positions, &mesh.triangles);
    }

    fn matches_geometry(&self, positions: &[Vec3], triangles: &[[u32; 3]]) -> bool {
        positions.len() == self.vertices as usize
            && triangles.len() == self.triangles as usize
            && self.surface == surface(positions, triangles)
    }
}

fn surface(positions: &[Vec3], triangles: &[[u32; 3]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update((positions.len() as u64).to_le_bytes());
    hash.update((triangles.len() as u64).to_le_bytes());
    for value in positions.iter().flat_map(|p| p.to_array()) {
        hash.update(value.to_le_bytes());
    }
    for &index in triangles.iter().flatten() {
        hash.update(index.to_le_bytes());
    }
    hash.finalize().into()
}
