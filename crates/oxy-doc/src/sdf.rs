//! Source, primitive, and brush recipe accompanying a generated SDF piece.

use glam::Vec3;
use oxy_mesh::sdf::{BrushStroke, Group, MeshSource, OperandStyles, Primitive};
use oxy_mesh::{Mesh, MeshData};
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct SdfModel {
    pub source: Option<Arc<MeshSource>>,
    pub primitives: Vec<Primitive>,
    pub groups: Vec<Group>,
    pub styles: OperandStyles,
    pub color_blend_mode: oxy_mesh::sdf::ColorBlendMode,
    pub brush_strokes: Vec<BrushStroke>,
    pub resolution: u32,
    pub adaptive_detail: bool,
    pub bake_options: oxy_mesh::sdf::BakeOptions,
    pub(crate) vertices: u32,
    pub(crate) triangles: u32,
    /// Digest of the generated positions and faces in the current mesh order.
    pub(crate) surface: [u8; 32],
    /// Colors generated with the recipe, before any separate vertex painting.
    pub(crate) baked_colors: Option<[u8; 32]>,
}

impl SdfModel {
    pub fn new(primitives: Vec<Primitive>, resolution: u32, mesh: &Mesh) -> Self {
        Self {
            source: None,
            primitives,
            groups: Vec::new(),
            styles: OperandStyles::default(),
            // Legacy for callers using the original bake functions.
            color_blend_mode: oxy_mesh::sdf::ColorBlendMode::Legacy,
            brush_strokes: Vec::new(),
            resolution,
            adaptive_detail: false,
            bake_options: Default::default(),
            vertices: mesh.vertex_count() as u32,
            triangles: mesh.triangle_count() as u32,
            surface: surface(&mesh.positions, &mesh.triangles),
            baked_colors: None,
        }
    }

    /// Pair a recipe with its color mode. Use Continuous for new projects.
    pub fn with_color_blend_mode(mut self, mode: oxy_mesh::sdf::ColorBlendMode) -> Self {
        self.color_blend_mode = mode;
        self
    }

    /// Store styles and remember the contour's vertex colors for in-place editing.
    pub fn with_styles(mut self, styles: OperandStyles, mesh: &Mesh) -> Self {
        self.styles = styles;
        self.baked_colors = (!styles.is_empty() && mesh.is_painted()).then(|| color_digest(&mesh.color));
        self
    }

    /// Check whether the baked colors can be replaced without discarding later paint edits.
    pub fn matches_baked_colors(&self, mesh: &Mesh) -> bool {
        self.baked_colors.map_or_else(|| !mesh.is_painted(), |saved| saved == color_digest(&mesh.color))
    }

    pub fn matches(&self, mesh: &Mesh) -> bool {
        self.matches_geometry(&mesh.positions, &mesh.triangles)
    }

    /// Remember whether the saved recipe was still current before the mesh
    /// loader reorders the vertices. Keep a stale recipe available as a copy.
    pub(crate) fn matches_data(&self, data: &MeshData) -> bool {
        self.matches_geometry(&data.positions, &data.triangles)
    }

    pub(crate) fn matches_saved_colors(&self, colors: &[Vec3]) -> bool {
        self.baked_colors.is_some_and(|saved| saved == color_digest(colors))
    }

    pub(crate) fn rebind(&mut self, mesh: &Mesh, colors_match: bool) {
        self.vertices = mesh.vertex_count() as u32;
        self.triangles = mesh.triangle_count() as u32;
        self.surface = surface(&mesh.positions, &mesh.triangles);
        if colors_match {
            self.baked_colors = Some(color_digest(&mesh.color));
        }
    }

    fn matches_geometry(&self, positions: &[Vec3], triangles: &[[u32; 3]]) -> bool {
        positions.len() == self.vertices as usize
            && triangles.len() == self.triangles as usize
            && self.surface == surface(positions, triangles)
    }
}

fn color_digest(colors: &[Vec3]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for value in colors.iter().flat_map(|color| color.to_array()) {
        hash.update(value.to_le_bytes());
    }
    hash.finalize().into()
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
