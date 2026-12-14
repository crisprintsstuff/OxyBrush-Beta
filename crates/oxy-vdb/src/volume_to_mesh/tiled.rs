//! Local triangle regeneration for SDF previews, as in Kizamu §6.2
//! (Perry & Frisken, SIGGRAPH 2001). Boundary vertices belong to their
//! dual cells, so faces from different tiles share the same vertices.

use super::{CellVertices, MAX_PIECES, NO_VERTEX, assemble_mesh, contour_edges, contour_leaf};
use crate::tree::{LEAF_DIM, LEAF_VOXELS, LeafNode, Transform, VdbFloatGrid};
use glam::{IVec3, Vec3};
use oxy_mesh::Mesh;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

const VERTICES_PER_TILE: u32 = (LEAF_VOXELS * MAX_PIECES) as u32;
const PAGE_LEAVES: i32 = 4;
const PAGE_DIM: i32 = LEAF_DIM * PAGE_LEAVES;

fn page_origin(tile: IVec3) -> IVec3 {
    tile & IVec3::splat(!(PAGE_DIM - 1))
}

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

/// References in cached triangles pack a slot and a vertex within that tile.
/// The starting lattice supports direct indexing. Surface tiles outside it
/// get slots on demand.
pub(crate) struct TileContour {
    blocks: IVec3,
    tiles: Vec<Option<Tile>>,
    outside: FxHashMap<IVec3, usize>,
    vacant: Vec<usize>,
    pages_initialized: bool,
    dirty_pages: FxHashSet<IVec3>,
}

impl TileContour {
    pub(crate) fn new(blocks: IVec3) -> Self {
        let count = (blocks.x * blocks.y * blocks.z) as usize;
        Self {
            blocks,
            tiles: std::iter::repeat_with(|| None).take(count).collect(),
            outside: FxHashMap::default(),
            vacant: Vec::new(),
            pages_initialized: false,
            dirty_pages: FxHashSet::default(),
        }
    }

    fn fixed_slot(&self, origin: IVec3) -> Option<usize> {
        let c = origin / LEAF_DIM;
        (c.cmpge(IVec3::ZERO).all() && c.cmplt(self.blocks).all())
            .then(|| (c.x + self.blocks.x * (c.y + self.blocks.y * c.z)) as usize)
    }

    fn slot(&self, origin: IVec3) -> Option<usize> {
        self.fixed_slot(origin).or_else(|| self.outside.get(&origin).copied())
    }

    fn replace(&mut self, origin: IVec3, tile: Option<Tile>) {
        if let Some(slot) = self.fixed_slot(origin) {
            self.tiles[slot] = tile;
        } else if let Some(tile) = tile {
            let slot = self.outside.entry(origin).or_insert_with(|| {
                self.vacant.pop().unwrap_or_else(|| {
                    self.tiles.push(None);
                    self.tiles.len() - 1
                })
            });
            self.tiles[*slot] = Some(tile);
        } else if let Some(slot) = self.outside.remove(&origin) {
            self.tiles[slot] = None;
            self.vacant.push(slot);
        }
    }

    #[cfg(test)]
    pub(crate) fn tile_cells_address(&self, origin: IVec3) -> Option<usize> {
        let tile = self.tiles[self.slot(origin)?].as_ref()?;
        Some(tile.cells.as_ptr() as usize)
    }

    fn vertex(&self, base: IVec3, edge: usize) -> Option<(u32, Vec3)> {
        let tile_index = self.slot(VdbFloatGrid::leaf_origin(base))?;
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
            .map(|&origin| {
                let tile = grid.leaves.get(&origin).and_then(|leaf| Tile::new(contour_leaf(grid, leaf, 0.0)));
                (origin, tile)
            })
            .collect();
        for (origin, tile) in cells {
            self.replace(origin, tile);
        }

        // An edge's face owner lies in or above its four cells. Referencing
        // even a moved vertex can change which diagonal is shorter.
        let changed_faces = halo(&changed_cells, 1);
        if self.pages_initialized {
            self.dirty_pages.extend(changed_faces.iter().copied().map(page_origin));
        }
        let faces: Vec<_> = changed_faces
            .par_iter()
            .filter_map(|&origin| {
                let index = self.slot(origin)?;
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

    pub(crate) fn take_pages(&mut self, grid: &VdbFloatGrid) -> crate::model::PreviewPages {
        let reset = !std::mem::replace(&mut self.pages_initialized, true);
        if reset {
            self.dirty_pages.extend(grid.leaves.keys().copied().map(page_origin));
        }
        let dirty = std::mem::take(&mut self.dirty_pages);
        let updates = dirty.into_par_iter().map(|origin| (origin.to_array(), self.page(grid, origin))).collect();
        crate::model::PreviewPages { reset, updates }
    }

    fn page(&self, grid: &VdbFloatGrid, origin: IVec3) -> Option<Mesh> {
        let mut ids = FxHashMap::default();
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for z in 0..PAGE_LEAVES {
            for y in 0..PAGE_LEAVES {
                for x in 0..PAGE_LEAVES {
                    let key = origin + IVec3::new(x, y, z) * LEAF_DIM;
                    let Some(tile) = self.slot(key).and_then(|id| self.tiles[id].as_ref()) else { continue };
                    triangles.extend(tile.triangles.iter().map(|face| {
                        face.map(|index| {
                            *ids.entry(index).or_insert_with(|| {
                                let owner = self.tiles[(index / VERTICES_PER_TILE) as usize].as_ref().unwrap();
                                let offset = (index % VERTICES_PER_TILE) as u16;
                                let cell = owner.vertex_offsets.partition_point(|&start| start <= offset) - 1;
                                let vertex = (offset - owner.vertex_offsets[cell]) as usize;
                                let id = positions.len() as u32;
                                positions.push(owner.cells[cell].pieces.points[vertex]);
                                id
                            })
                        })
                    }));
                }
            }
        }
        if triangles.is_empty() {
            return None;
        }
        let mut mesh = Mesh::new(positions, triangles);
        // Shared vertices use the same field normal in every GPU page, even
        // when their neighboring faces are drawn by a different page.
        for (normal, &point) in mesh.normals.iter_mut().zip(&mesh.positions) {
            let index = grid.transform.world_to_continuous_index(point);
            let base = index.floor().as_ivec3();
            let t = index - base.as_vec3();
            let [a, b, c, d, e, f, g, h] = [
                IVec3::ZERO,
                IVec3::X,
                IVec3::Y,
                IVec3::X + IVec3::Y,
                IVec3::Z,
                IVec3::X + IVec3::Z,
                IVec3::Y + IVec3::Z,
                IVec3::ONE,
            ]
            .map(|offset| grid.get_value(base + offset));
            let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let gradient = Vec3::new(
                lerp(lerp(b - a, d - c, t.y), lerp(f - e, h - g, t.y), t.z),
                lerp(lerp(c - a, d - b, t.x), lerp(g - e, h - f, t.x), t.z),
                lerp(lerp(e - a, f - b, t.x), lerp(g - c, h - d, t.x), t.y),
            );
            if let Some(value) = gradient.try_normalize() {
                *normal = value;
            }
        }
        Some(mesh)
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
