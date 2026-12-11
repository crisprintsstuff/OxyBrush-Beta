//! Isosurface extraction from VDB level sets to polygon meshes (`volume_to_mesh`).
//!
//! Implements Dual Contouring (Ju, Losasso, Schaefer, Warren, "Dual Contouring of Hermite Data",
//! ACM SIGGRAPH 2002), with a vertex per surface piece in each cell as in Manifold Dual
//! Contouring (Schaefer, Ju, Warren, IEEE TVCG 2007), so close surfaces stay apart and the
//! result is a watertight quad and triangle mesh without pinched edges.

use crate::tree::{LEAF_VOXELS, LeafNode, Transform, VdbFloatGrid};
use glam::{IVec3, Vec3};
use oxy_mesh::Mesh;
use rayon::prelude::*;
use rustc_hash::{FxHashMap as HashMap, FxHashSet};

mod adaptive;
pub(crate) mod tiled;

#[derive(Debug, Clone, Copy)]
pub struct VolumeToMeshOptions {
    /// Isosurface threshold (standard level set isosurface is at 0.0).
    pub isovalue: f32,
    /// Adaptivity factor in [0.0, 1.0].
    /// - 0.0: Uniform polygon size.
    /// - >0.0: Simplifies flat planar regions while retaining detail in high curvature.
    pub adaptivity: f32,
    /// Smoothing relaxation passes on the extracted surface.
    pub smooth_passes: u32,
}

impl Default for VolumeToMeshOptions {
    fn default() -> Self {
        Self { isovalue: 0.0, adaptivity: 0.0, smooth_passes: 1 }
    }
}

/// No vertex (in the per-edge tables of [`cell_pieces`]).
pub const NO_VERTEX: u8 = u8::MAX;

/// The pieces of surface in a dual cell whose 8 corner values are `vals`
/// (negative inside; corner `i` at `(i & 1, i >> 1 & 1, i >> 2 & 1)`), for
/// dual contouring with a vertex per piece (see step 1 of
/// [`volume_to_mesh`]). Only edges `a b` for which `use_edge` says yes are
/// counted.
///
/// RETURNS: one point per piece, the average of its edge crossings in cell
/// coordinates (0..=1 on each axis), and for each of the 12 cell edges
/// ([`CELL_EDGES`] order) which piece crosses it, or [`NO_VERTEX`].
pub fn cell_pieces(vals: &[f32; 8], use_edge: impl Fn(usize, usize) -> bool) -> CellPieces {
    cell_pieces_inner(vals, &use_edge)
}

/// The pieces of surface in one cell (see [`cell_pieces`]). A cell has at
/// most four (as many as marching cubes makes in a cube).
#[derive(Debug, Clone, Copy)]
pub struct CellPieces {
    /// One point per piece, in cell coordinates; the first `count` are used.
    pub points: [Vec3; MAX_PIECES],
    pub count: u8,
    /// For each of the 12 cell edges, the piece crossing it, or [`NO_VERTEX`].
    pub edges: [u8; 12],
}

/// The most pieces of surface a cell can hold.
pub const MAX_PIECES: usize = 4;

/// Whether one of the cell's faces is ambiguous (inside corners on one
/// diagonal, outside on the other). Only such faces can leave two sheets
/// sharing an edge (a tunnel through the cell), so a mesher checks for
/// pinches only around these cells (`oxy_mesh::topo::split_pinched_edges_among`).
pub fn has_ambiguous_face(vals: &[f32; 8]) -> bool {
    FACES.iter().any(|&[a, b, c, d]| {
        let i = |k: usize| vals[k] < 0.0;
        i(a) == i(c) && i(b) == i(d) && i(a) != i(b)
    })
}

fn cell_pieces_inner(vals: &[f32; 8], use_edge: &dyn Fn(usize, usize) -> bool) -> CellPieces {
    let group = corner_groups(vals);
    // Pieces: the pair of the inside and outside groups each separates
    // (`8 * in + out`), in the order first met, with their crossings' sum.
    let mut keys = [0u8; 12];
    let mut sums = [(Vec3::ZERO, 0u32); 12];
    let mut found = 0usize;
    let mut edge_piece = [NO_VERTEX; 12];
    for (e, (a, b)) in EDGES.into_iter().enumerate() {
        let (va, vb) = (vals[a], vals[b]);
        if (va < 0.0) != (vb < 0.0) && use_edge(a, b) {
            let t = va / (va - vb);
            let crossing = CORNERS[a].as_vec3().lerp(CORNERS[b].as_vec3(), t);
            let (inner, outer) = if va < 0.0 { (a, b) } else { (b, a) };
            let key = 8 * group[inner] + group[outer];
            let k = keys[..found].iter().position(|&x| x == key).unwrap_or_else(|| {
                keys[found] = key;
                found += 1;
                found - 1
            });
            sums[k].0 += crossing;
            sums[k].1 += 1;
            edge_piece[e] = k as u8;
        }
    }
    // One vertex per piece. (Never more than four; were there more, the
    // extra ones would share the last.)
    let mut points = [Vec3::ZERO; MAX_PIECES];
    let mut weights = [0u32; MAX_PIECES];
    for (k, &(sum, n)) in sums.iter().enumerate().take(found) {
        let slot = k.min(MAX_PIECES - 1);
        points[slot] += sum;
        weights[slot] += n;
    }
    let count = found.min(MAX_PIECES);
    for (p, &w) in points.iter_mut().zip(&weights).take(count) {
        *p /= w as f32;
    }
    let edges = edge_piece.map(|k| if k == NO_VERTEX { NO_VERTEX } else { k.min(MAX_PIECES as u8 - 1) });
    CellPieces { points, count: count as u8, edges }
}

/// The cell edge, in [`CELL_EDGES`] order, that a grid edge from cell corner
/// `from` (offset 0 or 1 per axis) one step along an axis is.
pub fn cell_edge(from: IVec3, step: IVec3) -> usize {
    edge_index(corner_index(from), corner_index(from + step))
}

/// The 12 edges of a cell as corner pairs.
pub const CELL_EDGES: [(usize, usize); 12] = EDGES;

/// A cell's vertices: one per piece of surface in it, and for each of its
/// 12 edges which of them (`NO_VERTEX` if the surface doesn't cross it).
struct CellVertices {
    base: IVec3,
    pieces: CellPieces,
    /// The cell has an ambiguous face (where pinches can be left).
    ambiguous: bool,
}

/// Corner offsets of a dual cell: corner `i` is `(i & 1, i >> 1 & 1, i >> 2 & 1)`.
const CORNERS: [IVec3; 8] = [
    IVec3::new(0, 0, 0),
    IVec3::new(1, 0, 0),
    IVec3::new(0, 1, 0),
    IVec3::new(1, 1, 0),
    IVec3::new(0, 0, 1),
    IVec3::new(1, 0, 1),
    IVec3::new(0, 1, 1),
    IVec3::new(1, 1, 1),
];

const EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7), // X edges
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7), // Y edges
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7), // Z edges
];

/// The six faces of a cell, each as its corners in order around it.
const FACES: [[usize; 4]; 6] = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];

fn corner_index(o: IVec3) -> usize {
    (o.x + 2 * o.y + 4 * o.z) as usize
}

fn edge_index(a: usize, b: usize) -> usize {
    EDGES.iter().position(|&(x, y)| (x, y) == (a.min(b), a.max(b))).expect("a cell edge")
}

/// Which corners of a cell are joined (see step 1 of [`volume_to_mesh`]):
/// for each corner, the lowest corner of its group. Inside corners join
/// along edges, and across an ambiguous face when its saddle is inside;
/// outside corners likewise, when it's outside. A piece of surface is then
/// a pair of an inside and an outside group (an inside slab between two
/// separate outside regions has two sheets, and gets two vertices).
fn corner_groups(vals: &[f32; 8]) -> [u8; 8] {
    let mut parent: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
    fn root(p: &mut [u8; 8], mut x: u8) -> u8 {
        while p[x as usize] != x {
            x = p[x as usize];
        }
        x
    }
    let join = |p: &mut [u8; 8], a: usize, b: usize| {
        let (ra, rb) = (root(p, a as u8), root(p, b as u8));
        p[ra.max(rb) as usize] = ra.min(rb);
    };
    let inside = |i: usize| vals[i] < 0.0;
    for (a, b) in EDGES {
        if inside(a) == inside(b) {
            join(&mut parent, a, b);
        }
    }
    for [a, b, c, d] in FACES {
        // Ambiguous: inside on one diagonal, outside on the other.
        let diag = |x: usize, y: usize, u: usize, v: usize| inside(x) && inside(y) && !inside(u) && !inside(v);
        let (x, y, u, v) = if diag(a, c, b, d) {
            (a, c, b, d)
        } else if diag(b, d, a, c) {
            (b, d, a, c)
        } else {
            continue;
        };
        // Bilinear saddle value of the face (Nielson & Hamann 1991).
        let (va, vb, vc, vd) = (vals[a], vals[b], vals[c], vals[d]);
        let denom = va + vc - vb - vd;
        let saddle = if denom.abs() > f32::EPSILON { (va * vc - vb * vd) / denom } else { 0.0 };
        if saddle < 0.0 {
            join(&mut parent, x, y);
        } else {
            join(&mut parent, u, v);
        }
    }
    let mut out = [0u8; 8];
    for (i, o) in out.iter_mut().enumerate() {
        *o = root(&mut parent, i as u8);
    }
    out
}

fn cell_key(c: IVec3) -> u64 {
    // 21 bits per axis, biased by 1 << 20 to support negative coords
    let x = (c.x + (1 << 20)) as u64 & 0x1f_ffff;
    let y = (c.y + (1 << 20)) as u64 & 0x1f_ffff;
    let z = (c.z + (1 << 20)) as u64 & 0x1f_ffff;
    x | (y << 21) | (z << 42)
}

/// Converts a VDB level-set grid to a triangle `Mesh`.
pub fn volume_to_mesh(grid: &VdbFloatGrid, opts: VolumeToMeshOptions) -> Option<Mesh> {
    volume_to_mesh_with_detail(grid, opts, None)
}

pub(crate) fn volume_to_mesh_with_detail(
    grid: &VdbFloatGrid,
    opts: VolumeToMeshOptions,
    fine_tiles: Option<&FxHashSet<IVec3>>,
) -> Option<Mesh> {
    if grid.leaves.is_empty() {
        return None;
    }

    let isoval = opts.isovalue;

    // 1. Find all cells in the active leaves containing an isosurface sign
    // change, with one vertex per separate piece of surface in the cell.
    //
    // A cell holding a single vertex for everything (plain dual contouring)
    // pinches two surfaces that pass through the same cell, such as the two
    // sides of a gap narrower than about two voxels between fingers, into
    // one vertex: the result has edges shared by four faces, joining parts
    // that should stay apart. Following Manifold Dual Contouring (Schaefer,
    // Ju & Warren, "Manifold Dual Contouring", IEEE TVCG 2007), each cell
    // gets one vertex per surface component of its marching-cubes patch,
    // and each sign-changing edge uses the vertex of the component it
    // belongs to. Components are groups of inside corners joined along cube
    // edges, and across a face where the face is ambiguous (inside corners
    // on one diagonal, outside on the other) only when the face's bilinear
    // saddle is inside: the asymptotic decider (Nielson & Hamann, "The
    // asymptotic decider", IEEE Visualization 1991). The decision depends
    // only on the face's four values, so the two cells sharing a face agree
    // and the surface stays closed.
    let leaves_vec: Vec<_> = grid.leaves.values().collect();

    let cells: Vec<CellVertices> =
        leaves_vec.into_par_iter().flat_map_iter(|leaf| contour_leaf(grid, leaf, isoval)).collect();

    if cells.is_empty() {
        return None;
    }

    let mut positions = Vec::with_capacity(cells.len());
    // Per cell: its first vertex and which of its vertices each edge uses.
    let mut key_to_cell: HashMap<u64, (u32, [u8; 12])> =
        HashMap::with_capacity_and_hasher(cells.len(), Default::default());
    let mut active_coords = Vec::with_capacity(cells.len());
    let mut suspect: Vec<bool> = Vec::with_capacity(cells.len());

    for c in cells {
        let key = cell_key(c.base);
        if key_to_cell.contains_key(&key) {
            continue;
        }
        key_to_cell.insert(key, (positions.len() as u32, c.pieces.edges));
        let n = c.pieces.count as usize;
        suspect.extend(std::iter::repeat_n(c.ambiguous, n));
        positions.extend_from_slice(&c.pieces.points[..n]);
        active_coords.push(c.base);
    }

    // 2. Generate quads/triangles for each sign-changing grid edge, from the
    // vertex each of its four cells keeps for that edge.
    let vertex = |coord: IVec3, edge: usize| -> Option<(u32, Vec3)> {
        let (first, map) = key_to_cell.get(&cell_key(coord))?;
        let k = map[edge];
        let index = first + k as u32;
        (k != NO_VERTEX).then(|| (index, positions[index as usize]))
    };

    let triangles = active_coords
        .par_iter()
        .flat_map_iter(|&base| {
            let mut triangles = Vec::new();
            contour_edges(grid, base, isoval, vertex, &mut triangles);
            triangles
        })
        .collect();
    let mut mesh = assemble_mesh(positions, triangles, &suspect, grid.transform, fine_tiles)?;

    // Apply Laplacian relaxation
    for _ in 0..opts.smooth_passes {
        relax_mesh(&mut mesh, 0.4);
    }
    if opts.smooth_passes > 0 {
        mesh.refresh_all();
    }

    Some(mesh)
}

/// Extract one leaf's cells; corners on its high side can belong to the next leaf.
fn contour_leaf(grid: &VdbFloatGrid, leaf: &LeafNode, isoval: f32) -> Vec<CellVertices> {
    // A voxel at the background distance is too far from the isosurface
    // to participate in a cell crossing in a narrow-band field.
    let deep = grid.background.abs() * 0.999;
    let skip_deep = isoval.abs() < 1e-6 && deep > 0.0;
    let mut cells = Vec::new();
    if skip_deep && leaf.values.iter().all(|v| v.abs() >= deep) {
        return cells;
    }
    for offset in 0..LEAF_VOXELS {
        if !leaf.mask.is_set(offset) || (skip_deep && leaf.values[offset].abs() >= deep) {
            continue;
        }
        let base = leaf.coord_of(offset);
        let vals = CORNERS.map(|corner| grid.get_value(base + corner) - isoval);
        let neg = vals.iter().filter(|&&v| v < 0.0).count();
        if neg == 0 || neg == 8 {
            continue;
        }
        let mut pieces =
            cell_pieces(&vals, |a, b| grid.is_active(base + CORNERS[a]) && grid.is_active(base + CORNERS[b]));
        if pieces.count == 0 {
            continue;
        }
        for p in &mut pieces.points[..pieces.count as usize] {
            *p = grid.transform.index_to_world_f(base.as_vec3() + *p);
        }
        cells.push(CellVertices { base, pieces, ambiguous: has_ambiguous_face(&vals) });
    }
    cells
}

/// Each outgoing grid edge owns two triangles. The four cell vertices can
/// come from the current tile or its neighbors.
fn contour_edges(
    grid: &VdbFloatGrid,
    base: IVec3,
    isoval: f32,
    vertex: impl Fn(IVec3, usize) -> Option<(u32, Vec3)>,
    triangles: &mut Vec<[u32; 3]>,
) {
    const AXES: [IVec3; 3] = [IVec3::X, IVec3::Y, IVec3::Z];
    const RINGS: [[IVec3; 4]; 3] = [
        [IVec3::new(0, -1, -1), IVec3::new(0, 0, -1), IVec3::ZERO, IVec3::new(0, -1, 0)],
        [IVec3::new(-1, 0, -1), IVec3::new(-1, 0, 0), IVec3::ZERO, IVec3::new(0, 0, -1)],
        [IVec3::new(-1, -1, 0), IVec3::new(0, -1, 0), IVec3::ZERO, IVec3::new(-1, 0, 0)],
    ];
    let v0 = grid.get_value(base) - isoval;
    for (step, ring) in AXES.into_iter().zip(RINGS) {
        let neighbor = base + step;
        let v1 = grid.get_value(neighbor) - isoval;
        if (v0 < 0.0) == (v1 < 0.0) || !grid.is_active(base) || !grid.is_active(neighbor) {
            continue;
        }
        let [Some(a), Some(mut b), Some(c), Some(mut d)] = ring.map(|o| vertex(base + o, cell_edge(-o, step))) else {
            continue;
        };
        // Face normals point from negative to positive.
        if v0 >= 0.0 {
            std::mem::swap(&mut b, &mut d);
        }
        // Split along the shorter diagonal.
        if a.1.distance_squared(c.1) <= b.1.distance_squared(d.1) {
            triangles.extend([[a.0, b.0, c.0], [a.0, c.0, d.0]]);
        } else {
            triangles.extend([[a.0, b.0, d.0], [b.0, c.0, d.0]]);
        }
    }
}

fn assemble_mesh(
    mut positions: Vec<Vec3>,
    mut triangles: Vec<[u32; 3]>,
    suspect: &[bool],
    transform: Transform,
    fine_tiles: Option<&FxHashSet<IVec3>>,
) -> Option<Mesh> {
    if triangles.is_empty() {
        return None;
    }
    // Where a cell couldn't tell two sheets apart, separate them.
    oxy_mesh::topo::split_pinched_edges_among(&mut positions, &mut triangles, Some(suspect));
    // Ignore specks smaller than the field can resolve.
    oxy_mesh::topo::drop_specks(&mut positions, &mut triangles, 2.0 * transform.voxel_size);
    if let Some(fine_tiles) = fine_tiles {
        adaptive::coarsen(&mut positions, &mut triangles, transform, fine_tiles);
    }
    Some(Mesh::new(positions, triangles))
}

fn relax_mesh(mesh: &mut Mesh, amount: f32) {
    let prev = mesh.positions.clone();
    let m: &Mesh = mesh;
    let new_positions: Vec<Vec3> = (0..m.vertex_count() as u32)
        .into_par_iter()
        .map(|v| {
            let neighbors = m.neighbors(v);
            if neighbors.is_empty() {
                return prev[v as usize];
            }
            let avg = neighbors.iter().map(|&i| prev[i as usize]).sum::<Vec3>() / neighbors.len() as f32;
            prev[v as usize].lerp(avg, amount)
        })
        .collect();
    mesh.positions = new_positions;
}
