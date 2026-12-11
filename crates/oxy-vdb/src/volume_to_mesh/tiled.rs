//! Local triangle regeneration for SDF previews, as in Kizamu §6.2
//! (Perry & Frisken, SIGGRAPH 2001). Boundary vertices belong to their
//! dual cells, so faces from different tiles share the same vertices.

use super::{CellVertices, MAX_PIECES, NO_VERTEX, assemble_mesh, contour_edges, contour_leaf};
use crate::tree::{LEAF_DIM, LEAF_VOXELS, LeafNode, Transform, VdbFloatGrid};
use glam::{IVec3, Vec3};
use oxy_mesh::Mesh;
use rayon::prelude::*;
use rustc_hash::FxHashSet;

const VERTICES_PER_TILE: u32 = (LEAF_VOXELS * MAX_PIECES) as u32;

struct Tile {
    cells: Vec<CellVertices>,
    vertex_offsets: Vec<u16>,
    cell_indices: Box<[u16; LEAF_VOXELS]>,
    triangles: Vec<[u32; 3]>,
}

impl Tile {
    fn new(cells: Vec<CellVertices>) -> Option<Self> {
        if cells.is_empty() {
            return None;
        }
        let mut cell_indices = Box::new([u16::MAX; LEAF_VOXELS]);
        let mut vertex_offsets = Vec::with_capacity(cells.len());
        let mut next = 0;
        for (index, cell) in cells.iter().enumerate() {
            cell_indices[LeafNode::offset_of(cell.base)] = index as u16;
            vertex_offsets.push(next);
            next += u16::from(cell.pieces.count);
        }
        Some(Self { cells, vertex_offsets, cell_indices, triangles: Vec::new() })
    }
}

/// The lattice size is fixed for the lifetime of this cache. References in
/// cached triangles pack a tile index and an index into that tile's vertices.
pub(crate) struct TileContour {
    blocks: IVec3,
    tiles: Vec<Option<Tile>>,
}

impl TileContour {
    pub(crate) fn new(blocks: IVec3) -> Self {
        let count = (blocks.x * blocks.y * blocks.z) as usize;
        Self { blocks, tiles: std::iter::repeat_with(|| None).take(count).collect() }
    }

    fn tile_index(&self, origin: IVec3) -> Option<usize> {
        let c = origin / LEAF_DIM;
        if c.cmplt(IVec3::ZERO).any() || c.cmpge(self.blocks).any() {
            return None;
        }
        Some((c.x + self.blocks.x * (c.y + self.blocks.y * c.z)) as usize)
    }

    #[cfg(test)]
    pub(crate) fn tile_cells_address(&self, origin: IVec3) -> Option<usize> {
        let tile = self.tiles[self.tile_index(origin)?].as_ref()?;
        Some(tile.cells.as_ptr() as usize)
    }

    fn vertex(&self, base: IVec3, edge: usize) -> Option<(u32, Vec3)> {
        let tile_index = self.tile_index(VdbFloatGrid::leaf_origin(base))?;
        let tile = self.tiles[tile_index].as_ref()?;
        let cell_index = tile.cell_indices[LeafNode::offset_of(base)] as usize;
        let cell = tile.cells.get(cell_index)?;
        let piece = cell.pieces.edges[edge];
        if piece == NO_VERTEX {
            return None;
        }
        let index =
            tile_index as u32 * VERTICES_PER_TILE + u32::from(tile.vertex_offsets[cell_index]) + u32::from(piece);
        Some((index, cell.pieces.points[piece as usize]))
    }

    pub(crate) fn update(&mut self, grid: &VdbFloatGrid, changed: &FxHashSet<IVec3>) {
        // A changed sample can be a corner of a cell in the preceding
        // tile on each axis. Those cells must be ready before faces use them.
        let changed_cells = halo(changed, -1);
        let cells: Vec<_> = changed_cells
            .par_iter()
            .filter_map(|&origin| {
                let index = self.tile_index(origin)?;
                let tile = grid.leaves.get(&origin).and_then(|leaf| Tile::new(contour_leaf(grid, leaf, 0.0)));
                Some((index, tile))
            })
            .collect();
        for (index, tile) in cells {
            self.tiles[index] = tile;
        }

        // An edge's face owner lies in or above its four cells. Referencing
        // even a moved vertex can change which diagonal is shorter.
        let changed_faces = halo(&changed_cells, 1);
        let faces: Vec<_> = changed_faces
            .par_iter()
            .filter_map(|&origin| {
                let index = self.tile_index(origin)?;
                let tile = self.tiles[index].as_ref()?;
                let mut triangles = Vec::new();
                for cell in &tile.cells {
                    contour_edges(grid, cell.base, 0.0, |base, edge| self.vertex(base, edge), &mut triangles);
                }
                Some((index, triangles))
            })
            .collect();
        for (index, faces) in faces {
            self.tiles[index].as_mut().unwrap().triangles = faces;
        }
    }

    pub(crate) fn mesh(&self, transform: Transform, fine_tiles: Option<&FxHashSet<IVec3>>) -> Option<Mesh> {
        let mut offsets = vec![0; self.tiles.len()];
        let mut positions = Vec::new();
        let mut suspect = Vec::new();
        for (index, tile) in self.tiles.iter().enumerate().filter_map(|(i, t)| Some((i, t.as_ref()?))) {
            offsets[index] = positions.len() as u32;
            for cell in &tile.cells {
                let n = cell.pieces.count as usize;
                positions.extend_from_slice(&cell.pieces.points[..n]);
                suspect.extend(std::iter::repeat_n(cell.ambiguous, n));
            }
        }
        let triangles = self
            .tiles
            .par_iter()
            .filter_map(Option::as_ref)
            .flat_map_iter(|tile| {
                tile.triangles.iter().map(|face| {
                    face.map(|index| offsets[(index / VERTICES_PER_TILE) as usize] + index % VERTICES_PER_TILE)
                })
            })
            .collect();
        assemble_mesh(positions, triangles, &suspect, transform, fine_tiles)
    }
}

/// The tile itself and the neighbors for every combination of stepped axes.
fn halo(origins: &FxHashSet<IVec3>, step: i32) -> FxHashSet<IVec3> {
    let mut tiles = FxHashSet::default();
    for &origin in origins {
        for mask in 0..8 {
            let axes = IVec3::new(mask & 1, (mask >> 1) & 1, mask >> 2);
            tiles.insert(origin + axes * (step * LEAF_DIM));
        }
    }
    tiles
}
