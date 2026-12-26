//! Chunked triangle mesh for sculpting.
//!
//! Triangles are sorted spatially (Morton order) and split into chunks of
//! roughly [`CHUNK_TRIANGLES`] triangles. Every vertex is *owned* by exactly one
//! chunk, and vertices are renumbered so each chunk owns a contiguous index
//! range. A brush stroke therefore only touches, re-normalizes, re-uploads and
//! snapshots the chunks it actually affects.

mod aabb;
mod adjacency;
pub use adjacency::{Neighbors, VertexFaces};
pub mod armature;
pub mod catmull_clark;
pub mod cloth;
pub mod color_filter;
pub mod contour;
pub mod deform;
pub mod dyntopo;
pub mod fur;
pub mod hard_edges;
pub mod instances;
pub mod knife;
pub mod morph;
pub mod multires;
pub mod scale_plates;
pub mod screen_cut;
pub mod splat;
pub mod surface_noise;
pub mod symmetry;
pub mod unsubdivide;

pub mod polyedit;
pub mod polyshape;
pub mod primitives;
pub mod raycast;
pub mod render_material;
pub mod retopo;
pub mod rig;
pub mod sdf;
pub mod topo;

pub use aabb::Aabb;
pub use glam::{Vec2, Vec3};

use adjacency::{Csr, TriangleAdjacency};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static NEXT_TOPOLOGY_VERSION: AtomicU64 = AtomicU64::new(1);

/// Generation stamps for parallel dedup. Cloning gives a fresh zeroed set:
/// stamps are scratch, not state. (Needed because AtomicU32 isn't Clone and
/// Mesh derives Clone.)
#[derive(Debug, Default)]
struct Stamps(Vec<AtomicU32>);

impl Stamps {
    fn new(n: usize) -> Self {
        Stamps((0..n).map(|_| AtomicU32::new(0)).collect())
    }

    fn reset(&mut self) {
        self.0.iter_mut().for_each(|a| *a.get_mut() = 0);
    }

    /// True for exactly one caller per (id, stamp), even across threads.
    #[inline]
    fn claim(&self, id: u32, stamp: u32) -> bool {
        let a = &self.0[id as usize];
        a.load(Ordering::Relaxed) != stamp && a.swap(stamp, Ordering::Relaxed) != stamp
    }
}

impl Clone for Stamps {
    fn clone(&self) -> Self {
        Stamps::new(self.0.len())
    }
}

/// Target number of triangles per chunk.
pub const CHUNK_TRIANGLES: usize = 1024;

/// A spatially coherent group of triangles plus the vertices it owns.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Vertices owned by this chunk (contiguous in the mesh arrays).
    pub vertices: Range<u32>,
    /// Triangles belonging to this chunk (contiguous in [`Mesh::triangles`]).
    pub triangles: Range<u32>,
    /// Bounds of the chunk's triangles. Always contains its owned vertices.
    pub aabb: Aabb,
}

/// Result of a successful raycast.
#[derive(Debug, Clone, Copy)]
pub struct RayHit {
    pub t: f32,
    pub point: Vec3,
    pub triangle: u32,
    /// Geometric normal of the hit triangle.
    pub normal: Vec3,
}

/// Color of unpainted vertices.
pub const WHITE: Vec3 = Vec3::ONE;

/// Plain mesh data, e.g. for file I/O or topology operations. Optional
/// attribute vectors may be empty (meaning default values).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeshData {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Per vertex.
    pub mask: Vec<f32>,
    /// Per triangle face group id.
    pub groups: Vec<u32>,
    /// Per triangle visibility.
    pub hidden: Vec<bool>,
    /// Per vertex color (sRGB, 0..=1); empty means unpainted (white).
    pub color: Vec<Vec3>,
    /// Texture coordinates per triangle corner (RFC 0020), so a point on a
    /// UV seam can have a different UV in each of its faces. Empty: no UVs.
    /// A length other than the triangle count (an operation that added
    /// triangles without UVs) drops them.
    pub uv: Vec<[Vec2; 3]>,
    /// Edges marked for a future UV unwrap, in the mesh's point numbering.
    pub uv_seams: Vec<[u32; 2]>,
    /// Pinned UV corners, encoded as triangle index times three plus corner.
    pub uv_pins: Vec<u32>,
}

fn uv_pins_on_face(pins: &[u32], face: usize) -> &[u32] {
    let start = pins.partition_point(|&pin| ((pin / 3) as usize) < face);
    let len = pins[start..].partition_point(|&pin| (pin / 3) as usize == face);
    &pins[start..start + len]
}

fn remap_uv_pins(pins: &[u32], order: impl Iterator<Item = usize>) -> Vec<u32> {
    if pins.is_empty() {
        return Vec::new();
    }
    order
        .enumerate()
        .flat_map(|(new, old)| {
            let base = u32::try_from(new).ok().and_then(|f| f.checked_mul(3));
            uv_pins_on_face(pins, old).iter().filter_map(move |&pin| base.and_then(|v| v.checked_add(pin % 3)))
        })
        .collect()
}

impl MeshData {
    /// Keep only the triangles where `keep[t]`, with their face groups,
    /// visibility and UVs (points stay; unused ones are dropped on build).
    pub fn retain_triangles(&mut self, keep: &[bool]) {
        fn retain<T>(v: &mut Vec<T>, keep: &[bool]) {
            if v.len() == keep.len() {
                let mut k = keep.iter();
                v.retain(|_| *k.next().unwrap_or(&true));
            }
        }
        if !self.uv_pins.is_empty() && self.triangles.len() == keep.len() {
            self.uv_pins.sort_unstable();
            self.uv_pins =
                remap_uv_pins(&self.uv_pins, keep.iter().enumerate().filter_map(|(face, keep)| keep.then_some(face)));
        }
        retain(&mut self.triangles, keep);
        retain(&mut self.groups, keep);
        retain(&mut self.hidden, keep);
        retain(&mut self.uv, keep);
    }

    /// Reverse every triangle's winding (and its corner UVs with it).
    pub fn flip_winding(&mut self) {
        self.triangles.iter_mut().for_each(|t| t.swap(1, 2));
        self.uv.iter_mut().for_each(|u| u.swap(1, 2));
        for pin in &mut self.uv_pins {
            let corner = *pin % 3;
            if corner > 0 {
                *pin = *pin - corner + 3 - corner;
            }
        }
        self.uv_pins.sort_unstable();
    }

    /// Enclosed signed volume (positive when faces point outward; zero for
    /// open or flat surfaces).
    pub fn signed_volume(&self) -> f32 {
        self.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| self.positions[v as usize]);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    /// Total surface area of all triangles.
    pub fn surface_area(&self) -> f32 {
        self.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| self.positions[v as usize]);
                (b - a).cross(c - a).length() * 0.5
            })
            .sum()
    }

    /// Put several meshes side by side in one, unchanged: no welding, no
    /// remeshing. Every part keeps its triangles, mask, visibility and vertex
    /// color, and its face groups move up past the previous parts' so no two
    /// parts share a group (each part can still be selected or hidden on its
    /// own). Missing attributes take their defaults: unmasked, shown, white.
    pub fn join(parts: &[MeshData]) -> MeshData {
        let mut out = MeshData::default();
        let painted = parts.iter().any(|p| !p.color.is_empty());
        let mapped = parts.iter().any(|p| !p.uv.is_empty() && p.uv.len() == p.triangles.len());
        let mut group_offset = 0u32;
        for p in parts {
            let base = out.positions.len() as u32;
            let (nv, nt) = (p.positions.len(), p.triangles.len());
            if p.uv.len() == nt
                && let Some(base_corner) = u32::try_from(out.triangles.len()).ok().and_then(|n| n.checked_mul(3))
            {
                out.uv_pins.extend(
                    p.uv_pins
                        .iter()
                        .filter(|&&pin| ((pin / 3) as usize) < nt)
                        .filter_map(|&pin| base_corner.checked_add(pin)),
                );
            }
            out.positions.extend_from_slice(&p.positions);
            out.triangles.extend(p.triangles.iter().map(|t| t.map(|v| v + base)));
            out.uv_seams.extend(
                p.uv_seams
                    .iter()
                    .filter(|edge| edge.iter().all(|&v| (v as usize) < nv))
                    .map(|edge| edge.map(|v| v + base)),
            );
            if p.mask.len() == nv {
                out.mask.extend_from_slice(&p.mask);
            } else {
                out.mask.extend(std::iter::repeat_n(0.0, nv));
            }
            if p.hidden.len() == nt {
                out.hidden.extend_from_slice(&p.hidden);
            } else {
                out.hidden.extend(std::iter::repeat_n(false, nt));
            }
            if painted {
                if p.color.len() == nv {
                    out.color.extend_from_slice(&p.color);
                } else {
                    out.color.extend(std::iter::repeat_n(WHITE, nv));
                }
            }
            if mapped {
                if p.uv.len() == nt {
                    out.uv.extend_from_slice(&p.uv);
                } else {
                    out.uv.extend(std::iter::repeat_n([Vec2::ZERO; 3], nt));
                }
            }
            let groups: Vec<u32> = if p.groups.len() == nt { p.groups.clone() } else { vec![0; nt] };
            let top = groups.iter().copied().max().map_or(0, |g| g + 1);
            out.groups.extend(groups.iter().map(|g| g + group_offset));
            group_offset += top;
        }
        out
    }
}

/// A set of edges as point pairs `[low, high]`.
pub type EdgeSet = std::collections::HashSet<[u32; 2]>;

/// Accumulated local normal and bounds work from sculpt dabs.
#[cfg(feature = "profile-moves")]
#[derive(Debug, Default, Clone)]
pub struct MoveProfile {
    pub elapsed: std::time::Duration,
    /// Cumulative moved vertices, counting a vertex again on each dab.
    pub moved_vertices: usize,
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Per-vertex mask in `0..=1`; 1 means fully protected from brushes.
    pub mask: Vec<f32>,
    /// Per-vertex color (sRGB, 0..=1). Unpainted vertices are
    /// [`WHITE`], which leaves the viewport material unchanged.
    pub color: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    pub chunks: Vec<Chunk>,
    /// Per-triangle face group id.
    groups: Vec<u32>,
    /// Per-triangle hidden flag.
    hidden: Vec<bool>,
    /// UVs per triangle corner; empty when the mesh has none.
    uv: Vec<[Vec2; 3]>,
    uv_version: u64,
    uv_seams: Vec<[u32; 2]>,
    uv_seam_version: u64,
    uv_pins: Vec<u32>,
    uv_pin_version: u64,
    /// A vertex is hidden when all of its triangles are hidden. Empty
    /// when no faces are hidden, so an unmasked sculpt pays no per-vertex cost.
    vertex_hidden: Vec<bool>,
    face_version: u64,
    /// Index of each vertex / triangle in the `MeshData` it was built from
    /// (construction reorders both for locality).
    source_vertex: Arc<Vec<u32>>,
    source_triangle: Arc<Vec<u32>>,
    // These topology tables are rebuilt with the mesh. Editable duplicates
    // share them while keeping their positions, attributes and bounds independent.
    vertex_triangles: Arc<TriangleAdjacency>,
    vertex_chunk: Arc<Vec<u32>>,
    dirty: Vec<bool>,
    /// Chunks whose bounds were only grown during a stroke (still correct,
    /// possibly loose); `tighten_bounds` recomputes them exactly.
    loose_bounds: Vec<bool>,
    topology_version: u64,
    vert_stamp: Stamps,
    stamp: u32,
    /// Counts in-place edits (anything that marks a chunk for re-upload).
    edits: u64,
    /// Assigned when making an editable duplicate and cleared before changing its vertices.
    viewport_share: Option<u64>,
    #[cfg(feature = "profile-moves")]
    move_profile: MoveProfile,
    /// This primitive was constructed with two consecutive source faces per quad.
    quads_in_source_pairs: bool,
    quad_cache: std::sync::OnceLock<(usize, std::sync::Arc<std::collections::HashSet<[u32; 2]>>)>,
    /// Edges inside polygons of more than four corners (between the
    /// triangles an n-gon was split into), when the mesh was built from
    /// polygons. Like quad diagonals, a wireframe leaves them out.
    ngon_edges: std::sync::OnceLock<std::sync::Arc<std::collections::HashSet<[u32; 2]>>>,
    /// Lazily indexed by endpoint for polygon-aware smoothing.
    polygon_inner_neighbors: std::sync::OnceLock<Option<std::sync::Arc<Csr>>>,
}

impl Mesh {
    /// Build a mesh from raw positions and triangles. Unreferenced vertices and
    /// degenerate (repeated-index) triangles are dropped.
    pub fn new(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> Self {
        Self::from_data(MeshData { positions, triangles, ..Default::default() })
    }

    /// Build from [`MeshData`]. Triangles and vertices are reordered for
    /// locality; per-triangle and per-vertex attributes follow them.
    pub fn from_data(data: MeshData) -> Self {
        Self::from_data_in_order(data, None)
    }

    /// [`Self::from_data`] with the triangles in the order `order` gives
    /// (indices into `data.triangles`, as [`Self::source_triangles`] of an
    /// earlier build returns): the same order makes the same points, chunks
    /// and numbering, so a mesh rebuilt from the same level of a level stack
    /// lines up with the one before, whatever moved since. An `order` that
    /// isn't exactly the valid triangles, each once, is ignored (the usual
    /// spatial order is used).
    pub fn from_data_in_order(data: MeshData, order: Option<&[u32]>) -> Self {
        let MeshData {
            positions,
            triangles: mut input_triangles,
            mask,
            groups: input_groups,
            hidden: input_hidden,
            color,
            uv,
            mut uv_seams,
            mut uv_pins,
        } = data;
        let uv = (uv.len() == input_triangles.len()).then_some(uv);
        let mask = (mask.len() == positions.len()).then_some(mask);
        // Valid triangles (no repeated or out-of-range corners), keyed by the
        // Morton code of their centroid for a spatial sort. Sorting packed
        // (key, index) u64s in parallel is far cheaper than sorting the full
        // records; the records are gathered in sorted order afterwards.
        let valid = |t: &[u32; 3]| {
            t[0] != t[1] && t[1] != t[2] && t[0] != t[2] && t.iter().all(|&i| (i as usize) < positions.len())
        };
        let bounds = Aabb::from_points(positions.iter().copied());
        let extent = bounds.extent().max(Vec3::splat(1e-12));
        let mut keyed: Vec<u64> = input_triangles
            .par_iter()
            .enumerate()
            .filter(|(_, t)| valid(t))
            .map(|(i, t)| {
                let c = (positions[t[0] as usize] + positions[t[1] as usize] + positions[t[2] as usize]) / 3.0;
                let n = ((c - bounds.min) / extent).clamp(Vec3::ZERO, Vec3::ONE);
                ((morton3(n) as u64) << 32) | i as u64
            })
            .collect();
        keyed.par_sort_unstable();
        let spatial: Vec<u32> = keyed.par_iter().map(|&k| k as u32).collect();
        drop(keyed);
        // The given order, when it holds exactly the same triangles.
        let source_triangle: Vec<u32> = match order {
            Some(o) if o.len() == spatial.len() => {
                let mut seen = vec![false; input_triangles.len()];
                let fits = o.iter().all(|&i| {
                    let i = i as usize;
                    i < input_triangles.len() && valid(&input_triangles[i]) && !std::mem::replace(&mut seen[i], true)
                });
                if fits { o.to_vec() } else { spatial }
            }
            _ => spatial,
        };
        // Keep the allocation on very large valid meshes. A visited bit
        // per face costs much less than a second full triangle array.
        const IN_PLACE_ABOVE: usize = 64 * 1024 * 1024;
        let mut triangles = if input_triangles.len() >= IN_PLACE_ABOVE && source_triangle.len() == input_triangles.len()
        {
            reorder_triangles_in_place(&mut input_triangles, &source_triangle);
            input_triangles
        } else {
            let reordered = source_triangle.par_iter().map(|&i| input_triangles[i as usize]).collect();
            drop(input_triangles);
            reordered
        };
        let groups: Vec<u32> = if input_groups.is_empty() {
            vec![0; triangles.len()]
        } else {
            source_triangle.par_iter().map(|&i| input_groups.get(i as usize).copied().unwrap_or(0)).collect()
        };
        drop(input_groups);
        let hidden: Vec<bool> = if input_hidden.is_empty() {
            vec![false; triangles.len()]
        } else {
            source_triangle.par_iter().map(|&i| input_hidden.get(i as usize).copied().unwrap_or(false)).collect()
        };
        drop(input_hidden);
        let uv: Vec<[Vec2; 3]> =
            uv.map_or(Vec::new(), |uv| source_triangle.par_iter().map(|&i| uv[i as usize]).collect());
        if uv.is_empty() {
            uv_pins.clear();
        } else if !uv_pins.is_empty() {
            uv_pins.sort_unstable();
            uv_pins.dedup();
            uv_pins = remap_uv_pins(&uv_pins, source_triangle.iter().map(|&face| face as usize));
        }

        // Assign vertex ownership in chunk order and renumber.
        let chunk_count = triangles.len().div_ceil(CHUNK_TRIANGLES).max(1);
        let mut remap = vec![u32::MAX; positions.len()];
        let mut new_positions = Vec::with_capacity(positions.len());
        let mut new_mask = if mask.is_some() { Vec::with_capacity(positions.len()) } else { Vec::new() };
        let mut new_color = Vec::with_capacity(positions.len());
        let mut source_vertex = Vec::with_capacity(positions.len());
        let mut chunks = Vec::with_capacity(chunk_count);
        for c in 0..chunk_count {
            let t0 = c * CHUNK_TRIANGLES;
            let t1 = ((c + 1) * CHUNK_TRIANGLES).min(triangles.len());
            let v0 = new_positions.len() as u32;
            for tri in &mut triangles[t0..t1] {
                for i in tri.iter_mut() {
                    let old = *i as usize;
                    if remap[old] == u32::MAX {
                        remap[old] = new_positions.len() as u32;
                        new_positions.push(positions[old]);
                        if let Some(mask) = &mask {
                            new_mask.push(mask[old]);
                        }
                        new_color.push(color.get(old).copied().unwrap_or(WHITE));
                        source_vertex.push(old as u32);
                    }
                    *i = remap[old];
                }
            }
            chunks.push(Chunk {
                vertices: v0..new_positions.len() as u32,
                triangles: t0 as u32..t1 as u32,
                aabb: Aabb::EMPTY,
            });
        }

        drop(positions);
        let zero_mask = mask.is_none();
        drop(mask);
        drop(color);
        uv_seams.retain_mut(|[a, b]| {
            let Some((&a_new, &b_new)) = remap.get(*a as usize).zip(remap.get(*b as usize)) else {
                return false;
            };
            [*a, *b] = [a_new.min(b_new), a_new.max(b_new)];
            true
        });
        drop(remap);

        let vcount = new_positions.len();
        if zero_mask {
            new_mask = vec![0.0; vcount];
        }
        let mut vertex_chunk = vec![0u32; vcount];
        for (ci, c) in chunks.iter().enumerate() {
            vertex_chunk[c.vertices.start as usize..c.vertices.end as usize].fill(ci as u32);
        }

        let vertex_triangles = TriangleAdjacency::new(vcount, &triangles);

        let mut mesh = Mesh {
            normals: Vec::new(),
            positions: new_positions,
            mask: new_mask,
            color: new_color,
            groups,
            hidden,
            uv,
            uv_version: 0,
            uv_seams: Vec::new(),
            uv_seam_version: 0,
            uv_pins,
            uv_pin_version: 0,
            vertex_hidden: Vec::new(),
            face_version: 0,
            source_vertex: Arc::new(source_vertex),
            source_triangle: Arc::new(source_triangle),
            dirty: vec![true; chunks.len()],
            loose_bounds: vec![false; chunks.len()],
            chunks,
            triangles,
            vertex_triangles: Arc::new(vertex_triangles),
            vertex_chunk: Arc::new(vertex_chunk),
            topology_version: NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed),
            vert_stamp: Stamps::new(vcount),
            stamp: 0,
            edits: 0,
            viewport_share: None,
            #[cfg(feature = "profile-moves")]
            move_profile: MoveProfile::default(),
            quads_in_source_pairs: false,
            quad_cache: std::sync::OnceLock::new(),
            ngon_edges: std::sync::OnceLock::new(),
            polygon_inner_neighbors: std::sync::OnceLock::new(),
        };
        uv_seams.retain(|&edge| mesh.is_uv_seam_edge(edge));
        uv_seams.sort_unstable();
        uv_seams.dedup();
        mesh.uv_seams = uv_seams;
        mesh.recompute_all_normals();
        let bounds: Vec<Aabb> = (0..mesh.chunks.len()).into_par_iter().map(|c| mesh.chunk_bounds(c)).collect();
        for (chunk, aabb) in mesh.chunks.iter_mut().zip(bounds) {
            chunk.aabb = aabb;
        }
        mesh.faces_changed();
        mesh
    }

    /// Build a mesh carrying a per-vertex mask (indexed like `positions`).
    pub fn with_mask(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>, mask: Vec<f32>) -> Self {
        assert_eq!(positions.len(), mask.len());
        Self::from_data(MeshData { positions, triangles, mask, ..Default::default() })
    }

    /// Make an independent CPU copy whose identical geometry can share a
    /// viewport allocation. Every dirty edit clears the sharing token.
    pub fn clone_for_viewport(&mut self) -> Self {
        self.viewport_share.get_or_insert_with(|| NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed));
        self.clone()
    }

    /// Identity of a shared vertex snapshot. The renderer also checks
    /// topology and face versions before reusing draw buffers.
    pub fn viewport_share(&self) -> Option<u64> {
        self.viewport_share
    }

    /// Copy out plain data (in this mesh's vertex/triangle order).
    pub fn to_data(&self) -> MeshData {
        MeshData {
            positions: self.positions.clone(),
            triangles: self.triangles.clone(),
            mask: self.mask.clone(),
            groups: self.groups.clone(),
            hidden: self.hidden.clone(),
            color: if self.is_painted() { self.color.clone() } else { Vec::new() },
            uv: self.uv.clone(),
            uv_seams: self.uv_seams.clone(),
            uv_pins: self.uv_pins.clone(),
        }
    }

    /// Enclosed signed volume (positive when faces point outward; zero for
    /// open or flat surfaces). Computed via the divergence theorem over all
    /// triangles.
    pub fn signed_volume(&self) -> f32 {
        self.triangles
            .par_iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| self.positions[v as usize]);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    /// Total surface area of all triangles.
    pub fn surface_area(&self) -> f32 {
        self.triangles
            .par_iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| self.positions[v as usize]);
                (b - a).cross(c - a).length() * 0.5
            })
            .sum()
    }

    // ---- UVs (RFC 0020) ----

    /// UVs per triangle corner, in this mesh's triangle order; empty when
    /// the mesh has none.
    pub fn uvs(&self) -> &[[Vec2; 3]] {
        &self.uv
    }

    pub fn has_uvs(&self) -> bool {
        !self.uv.is_empty()
    }

    /// Changes when the corner UV layout is replaced without changing topology.
    pub fn uv_version(&self) -> u64 {
        self.uv_version
    }

    /// Swap coordinates in triangle order, leaving the old layout in `uvs` for Undo.
    pub fn swap_uvs(&mut self, uvs: &mut Vec<[Vec2; 3]>) -> bool {
        if !uvs.is_empty() && uvs.len() != self.triangle_count() {
            return false;
        }
        std::mem::swap(&mut self.uv, uvs);
        self.uv_version += 1;
        true
    }

    /// Sorted pairs of endpoints marked for cutting by a future unwrap.
    pub fn uv_seams(&self) -> &[[u32; 2]] {
        &self.uv_seams
    }

    /// Changes when a seam guide needs updating, independently of geometry.
    pub fn uv_seam_version(&self) -> u64 {
        self.uv_seam_version
    }

    pub fn uv_pins(&self) -> &[u32] {
        &self.uv_pins
    }

    pub fn uv_pin_version(&self) -> u64 {
        self.uv_pin_version
    }

    /// Swap the sorted pin list, leaving the former pins in `pins` for Undo.
    pub fn swap_uv_pins(&mut self, pins: &mut Vec<u32>) -> bool {
        if pins.windows(2).any(|pair| pair[0] >= pair[1])
            || pins.last().is_some_and(|&pin| (pin / 3) as usize >= self.triangle_count())
        {
            return false;
        }
        std::mem::swap(&mut self.uv_pins, pins);
        self.uv_pin_version += 1;
        true
    }
    /// Only edges with two incident triangles need a cut. Mesh borders are
    /// already open and a non-manifold edge has no unambiguous pair of sides.
    pub fn is_uv_seam_edge(&self, [a, b]: [u32; 2]) -> bool {
        a != b
            && (a as usize) < self.vertex_count()
            && (b as usize) < self.vertex_count()
            && self.vertex_triangles(a).iter().filter(|&t| self.triangles[t as usize].contains(&b)).take(3).count() == 2
    }

    /// Swap a complete set of sorted, unique interior edges in one edit.
    /// Validate before swapping so invalid or stale sets never partly apply.
    pub fn swap_uv_seams(&mut self, seams: &mut Vec<[u32; 2]>) -> bool {
        if !seams.windows(2).all(|w| w[0] < w[1]) || seams.iter().any(|&[a, b]| a >= b || !self.is_uv_seam_edge([a, b]))
        {
            return false;
        }
        std::mem::swap(&mut self.uv_seams, seams);
        self.uv_seam_version += 1;
        true
    }

    /// Set a seam mark. Return true only when the mark changed.
    pub fn set_uv_seam(&mut self, [a, b]: [u32; 2], mark: bool) -> bool {
        let edge = [a.min(b), a.max(b)];
        match (self.uv_seams.binary_search(&edge), mark) {
            (Ok(i), false) => {
                self.uv_seams.remove(i);
            }
            (Err(i), true) if self.is_uv_seam_edge(edge) => self.uv_seams.insert(i, edge),
            _ => return false,
        }
        self.uv_seam_version += 1;
        true
    }

    // ---- vertex color ----

    /// Whether any vertex has a color other than white.
    pub fn is_painted(&self) -> bool {
        self.color.iter().any(|&c| c != WHITE)
    }

    /// Blend `color` into every visible vertex, weighted by `strength` and
    /// held back by the mask (a fully masked vertex keeps its color).
    pub fn fill_color(&mut self, color: Vec3, strength: f32) {
        let s = strength.clamp(0.0, 1.0);
        for v in 0..self.color.len() {
            if !self.is_vertex_hidden(v as u32) {
                let w = s * (1.0 - self.mask[v]);
                self.color[v] = self.color[v].lerp(color, w);
            }
        }
        self.mark_all_dirty();
    }

    /// Like [`fill_color`](Self::fill_color), but only into cavities
    /// (creases, pores, folds) in proportion to how deep they are, or into
    /// peaks (ridges, edges) when `cavities` is false. Good for dirt in the
    /// folds or worn, lighter edges.
    pub fn fill_color_by_curvature(&mut self, color: Vec3, strength: f32, cavities: bool) {
        let s = strength.clamp(0.0, 1.0);
        let curv = self.curvature(cavities);
        for (v, c) in curv.into_iter().enumerate() {
            if !self.is_vertex_hidden(v as u32) {
                let w = s * c * (1.0 - self.mask[v]);
                self.color[v] = self.color[v].lerp(color, w);
            }
        }
        self.mark_all_dirty();
    }

    /// Reset every visible, unmasked vertex to white.
    pub fn clear_color(&mut self) {
        self.fill_color(WHITE, 1.0);
    }

    // ---- mask operations (all respect hidden vertices: they are left alone) ----

    /// Average each visible vertex's mask with its neighbors' (`passes` times).
    pub fn blur_mask(&mut self, passes: u32) {
        for _ in 0..passes {
            let prev = self.mask.clone();
            for v in 0..self.positions.len() {
                if self.is_vertex_hidden(v as u32) {
                    continue;
                }
                let n = self.neighbors(v as u32);
                if !n.is_empty() {
                    let avg = n.iter().map(|&i| prev[i as usize]).sum::<f32>() / n.len() as f32;
                    self.mask[v] = (prev[v] + avg) * 0.5;
                }
            }
        }
    }

    /// Push mask values toward 0 or 1 (inverse of blur).
    pub fn sharpen_mask(&mut self) {
        let hidden = &self.vertex_hidden;
        for (v, m) in self.mask.iter_mut().enumerate() {
            if hidden.is_empty() || !hidden[v] {
                *m = ((*m - 0.5) * 2.0 + 0.5).clamp(0.0, 1.0);
            }
        }
    }

    /// Grow (`grow = true`) or shrink the masked area by one ring of vertices.
    pub fn grow_mask(&mut self, grow: bool) {
        let prev = self.mask.clone();
        for v in 0..self.positions.len() {
            if self.is_vertex_hidden(v as u32) {
                continue;
            }
            let n = self.neighbors(v as u32);
            let n = n.iter().map(|&i| prev[i as usize]);
            self.mask[v] = if grow { n.fold(prev[v], f32::max) } else { n.fold(prev[v], f32::min) };
        }
    }

    /// Fully mask each welded island with any nonzero mask.
    pub fn grow_all_mask(&mut self) {
        let masked = self.connected_vertices(self.mask.iter().map(|&mask| mask > 0.0).collect());
        for (mask, connected) in self.mask.iter_mut().zip(masked) {
            if connected {
                *mask = 1.0;
            }
        }
    }

    /// Walk the mesh's vertex adjacency once from all seeded vertices.
    fn connected_vertices(&self, mut reached: Vec<bool>) -> Vec<bool> {
        if reached.iter().all(|&value| value) {
            return reached;
        }
        let mut stack: Vec<u32> =
            reached.iter().enumerate().filter_map(|(v, &seed)| seed.then_some(v as u32)).collect();
        while let Some(v) = stack.pop() {
            for neighbor in self.vertex_triangles.get(v as usize).iter().flat_map(|face| self.triangles[face as usize])
            {
                let seen = &mut reached[neighbor as usize];
                if !*seen {
                    *seen = true;
                    stack.push(neighbor);
                }
            }
        }
        reached
    }

    /// Mask by surface curvature: `cavities = true` masks concave areas
    /// (creases, pores), otherwise convex peaks. Strength is normalised so
    /// the strongest 5% of the mesh reaches a full mask.
    pub fn mask_by_curvature(&mut self, cavities: bool) {
        for (v, c) in self.curvature(cavities).into_iter().enumerate() {
            if !self.is_vertex_hidden(v as u32) {
                self.mask[v] = c;
            }
        }
    }

    /// Mask the points on the visible border of the mesh, and unmask the
    /// other visible points: the edge of an open surface, and the edge of
    /// what's left visible when part of the mesh is hidden. A border edge is
    /// an edge with exactly one visible triangle on it. Hidden points keep
    /// their mask. Returns how many points were masked.
    pub fn mask_border(&mut self) -> usize {
        // Every visible triangle's edges as packed (low, high) keys, sorted
        // so that copies of an edge sit together: an edge that appears once
        // has a single visible triangle. Sorting is much faster than a hash
        // map on millions of edges.
        let mut keys: Vec<u64> = self
            .triangles
            .par_iter()
            .zip(self.hidden.par_iter())
            .filter(|(_, h)| !**h)
            .flat_map_iter(|(tri, _)| {
                (0..3).map(move |i| {
                    let (a, b) = (tri[i], tri[(i + 1) % 3]);
                    ((a.min(b) as u64) << 32) | a.max(b) as u64
                })
            })
            .collect();
        keys.par_sort_unstable();
        let mut on_border = vec![false; self.positions.len()];
        for run in keys.chunk_by(|a, b| a == b) {
            if run.len() == 1 {
                on_border[(run[0] >> 32) as usize] = true;
                on_border[(run[0] & 0xffff_ffff) as usize] = true;
            }
        }
        self.set_visible_mask(&on_border)
    }

    /// Mask the points where face groups meet, and unmask the other visible
    /// points: a point counts when the visible triangles around it belong
    /// to more than one group. Hidden triangles don't count, so a group
    /// next to a hidden one has no border there. Returns how many points
    /// were masked.
    pub fn mask_group_borders(&mut self) -> usize {
        const NONE: u32 = u32::MAX;
        const MANY: u32 = u32::MAX - 1;
        // The one group seen around each point so far, or MANY.
        let mut seen = vec![NONE; self.positions.len()];
        for (t, tri) in self.triangles.iter().enumerate() {
            if self.hidden[t] {
                continue;
            }
            let g = self.groups[t];
            for &v in tri {
                let s = &mut seen[v as usize];
                if *s == NONE {
                    *s = g;
                } else if *s != g {
                    *s = MANY;
                }
            }
        }
        let on_border: Vec<bool> = seen.iter().map(|&s| s == MANY).collect();
        self.set_visible_mask(&on_border)
    }

    /// Mask exactly the visible points in `on`, unmask the other visible
    /// points, and leave hidden points alone. Returns how many were masked.
    fn set_visible_mask(&mut self, on: &[bool]) -> usize {
        let mut count = 0;
        for (v, &b) in on.iter().enumerate() {
            if !self.is_vertex_hidden(v as u32) {
                self.mask[v] = if b { 1.0 } else { 0.0 };
                count += usize::from(b);
            }
        }
        count
    }

    /// Per-vertex concavity (or convexity when `cavities` is false) in
    /// `0..=1`, normalised so the strongest 5% of the mesh reaches 1.
    pub fn curvature(&self, cavities: bool) -> Vec<f32> {
        // Signed mean-curvature proxy: how far the neighbor average lies
        // above (concave) or below (convex) the vertex along its normal,
        // relative to the local edge length.
        let curv: Vec<f32> = (0..self.positions.len())
            .map(|v| {
                let n = self.neighbors(v as u32);
                if n.is_empty() {
                    return 0.0;
                }
                let p = self.positions[v];
                let avg = n.iter().map(|&i| self.positions[i as usize]).sum::<Vec3>() / n.len() as f32;
                let edge = n.iter().map(|&i| self.positions[i as usize].distance(p)).sum::<f32>() / n.len() as f32;
                let c = (avg - p).dot(self.normals[v]) / edge.max(1e-12);
                if cavities { c } else { -c }
            })
            .collect();
        let mut sorted: Vec<f32> = curv.iter().copied().filter(|&c| c > 0.0).collect();
        sorted.sort_unstable_by(f32::total_cmp);
        let scale = sorted.get(sorted.len().saturating_sub(1) * 95 / 100).copied().unwrap_or(1.0).max(1e-6);
        curv.into_iter().map(|c| (c / scale).clamp(0.0, 1.0)).collect()
    }

    /// Fully mask every vertex of face group `group`; unmask the rest.
    pub fn mask_group(&mut self, group: u32) {
        let mut in_group = vec![false; self.positions.len()];
        for (t, tri) in self.triangles.iter().enumerate() {
            if self.groups[t] == group {
                for &v in tri {
                    in_group[v as usize] = true;
                }
            }
        }
        for (v, &g) in in_group.iter().enumerate() {
            if !self.is_vertex_hidden(v as u32) {
                self.mask[v] = if g { 1.0 } else { 0.0 };
            }
        }
    }

    // ---- face groups and visibility ----

    /// Reveal every face on each welded island with a visible face.
    pub fn grow_all_visible(&mut self) {
        if self.hidden.iter().all(|&h| h) || self.hidden.iter().all(|&h| !h) {
            return;
        }
        let mut visible = vec![false; self.positions.len()];
        for (triangle, &hidden) in self.triangles.iter().zip(&self.hidden) {
            if !hidden {
                for &vertex in triangle {
                    visible[vertex as usize] = true;
                }
            }
        }
        let visible = self.connected_vertices(visible);
        self.set_hidden(self.triangles.iter().map(|triangle| !visible[triangle[0] as usize]).collect());
    }

    /// Grow the visible area by one ring of triangles (`grow = true`) or
    /// shrink it by hiding triangles on its border.
    pub fn grow_visible(&mut self, grow: bool) {
        let n = self.positions.len();
        // Vertices touching at least one visible / at least one hidden triangle.
        let mut touches_visible = vec![false; n];
        let mut touches_hidden = vec![false; n];
        for (t, tri) in self.triangles.iter().enumerate() {
            for &v in tri {
                if self.hidden[t] {
                    touches_hidden[v as usize] = true;
                } else {
                    touches_visible[v as usize] = true;
                }
            }
        }
        let hidden = self
            .triangles
            .iter()
            .zip(&self.hidden)
            .map(|(tri, &h)| {
                if grow {
                    h && !tri.iter().any(|&v| touches_visible[v as usize])
                } else {
                    h || tri.iter().any(|&v| touches_hidden[v as usize])
                }
            })
            .collect();
        self.set_hidden(hidden);
    }

    /// For each vertex, its index in the `MeshData` this mesh was built from.
    pub fn source_vertices(&self) -> &[u32] {
        &self.source_vertex
    }

    /// For each triangle, its index in the `MeshData` this mesh was built from.
    pub fn source_triangles(&self) -> &[u32] {
        &self.source_triangle
    }

    /// Changes whenever face groups or visibility change (globally unique).
    pub fn face_version(&self) -> u64 {
        self.face_version
    }

    fn faces_changed(&mut self) {
        self.vertex_hidden = if self.hidden.iter().any(|&h| h) {
            (0..self.positions.len())
                .into_par_iter()
                .map(|v| {
                    let ts = self.vertex_triangles.get(v);
                    !ts.is_empty() && ts.iter().all(|t| self.hidden[t as usize])
                })
                .collect()
        } else {
            Vec::new()
        };
        self.face_version = NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed);
    }

    pub fn groups(&self) -> &[u32] {
        &self.groups
    }

    pub fn hidden(&self) -> &[bool] {
        &self.hidden
    }

    pub fn is_vertex_hidden(&self, v: u32) -> bool {
        !self.vertex_hidden.is_empty() && self.vertex_hidden[v as usize]
    }

    pub fn any_hidden(&self) -> bool {
        !self.vertex_hidden.is_empty()
    }

    pub fn set_groups(&mut self, groups: Vec<u32>) {
        assert_eq!(groups.len(), self.triangles.len());
        self.groups = groups;
        self.face_version = NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed);
    }

    /// Paint face group `group` onto the visible triangles whose centre is
    /// within `radius` of `center` (the Paint Groups brush). With
    /// `facing`, only triangles whose normal points towards it (against
    /// the view ray) are painted, so a stroke doesn't reach through to the
    /// back of a thin part. Only chunks the sphere touches are visited.
    /// RETURNS: whether any triangle changed group.
    pub fn paint_group(&mut self, center: Vec3, radius: f32, facing: Option<Vec3>, group: u32) -> bool {
        let r2 = radius * radius;
        let reach = Aabb { min: center - Vec3::splat(radius), max: center + Vec3::splat(radius) };
        let mut changed = false;
        for c in 0..self.chunks.len() {
            let b = &self.chunks[c].aabb;
            let overlaps = b.min.x <= reach.max.x
                && b.max.x >= reach.min.x
                && b.min.y <= reach.max.y
                && b.max.y >= reach.min.y
                && b.min.z <= reach.max.z
                && b.max.z >= reach.min.z;
            if !overlaps && !self.loose_bounds[c] {
                continue;
            }
            for t in self.chunks[c].triangles.clone() {
                let t = t as usize;
                if self.hidden[t] || self.groups[t] == group {
                    continue;
                }
                let [a, b, d] = self.triangles[t].map(|v| self.positions[v as usize]);
                if ((a + b + d) / 3.0).distance_squared(center) > r2 {
                    continue;
                }
                if let Some(dir) = facing
                    && (b - a).cross(d - a).dot(dir) >= 0.0
                {
                    continue;
                }
                self.groups[t] = group;
                changed = true;
            }
        }
        if changed {
            // Only groups changed: visibility (and so hidden points) is as before.
            self.face_version = NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed);
        }
        changed
    }

    /// Smooth face group borders within `radius` of `center` (#303): a
    /// visible face that has at least two of its edge neighbours in one
    /// other group joins that group, which takes off spikes and fills
    /// notches along a jagged border. `facing`: only faces turned towards
    /// the viewer (its look direction), as "Front faces only". Hidden faces
    /// are left alone and don't count. RETURNS: whether any face changed.
    pub fn relax_groups(&mut self, center: Vec3, radius: f32, facing: Option<Vec3>) -> bool {
        let r2 = radius * radius;
        let reach = Aabb { min: center - Vec3::splat(radius), max: center + Vec3::splat(radius) };
        let mut changes: Vec<(usize, u32)> = Vec::new();
        for c in 0..self.chunks.len() {
            let b = &self.chunks[c].aabb;
            let overlaps = b.min.cmple(reach.max).all() && b.max.cmpge(reach.min).all();
            if !overlaps && !self.loose_bounds[c] {
                continue;
            }
            for t in self.chunks[c].triangles.clone() {
                let t = t as usize;
                if self.hidden[t] {
                    continue;
                }
                let tri = self.triangles[t];
                let [a, b, d] = tri.map(|v| self.positions[v as usize]);
                if ((a + b + d) / 3.0).distance_squared(center) > r2 {
                    continue;
                }
                if let Some(dir) = facing
                    && (b - a).cross(d - a).dot(dir) >= 0.0
                {
                    continue;
                }
                // The group of each edge neighbour (visible ones only).
                let mut around = [u32::MAX; 3];
                for i in 0..3 {
                    let (x, y) = (tri[i], tri[(i + 1) % 3]);
                    let ty = self.vertex_triangles(y);
                    if let Some(n) = self
                        .vertex_triangles(x)
                        .iter()
                        .find(|&n| n as usize != t && ty.contains(&n) && !self.hidden[n as usize])
                    {
                        around[i] = self.groups[n as usize];
                    }
                }
                let own = self.groups[t];
                let wins = around
                    .iter()
                    .copied()
                    .filter(|&g| g != u32::MAX && g != own)
                    .find(|&g| around.iter().filter(|&&h| h == g).count() >= 2);
                if let Some(g) = wins {
                    changes.push((t, g));
                }
            }
        }
        // All at once, so the result doesn't depend on the order faces are seen.
        for &(t, g) in &changes {
            self.groups[t] = g;
        }
        if !changes.is_empty() {
            self.face_version = NEXT_TOPOLOGY_VERSION.fetch_add(1, Ordering::Relaxed);
        }
        !changes.is_empty()
    }

    /// Smooth the borders between face groups within `radius` of `center`
    /// by moving points, as Deform's "Polish, keep group edges" does (#440):
    /// a point on a border between two groups slides toward the middle of
    /// its two neighbours along that border, which straightens a jagged
    /// (stair-stepped) border, and the points around it even out. Points
    /// move along the surface only (the change is taken off along the
    /// normal), fading out toward the edge of the brush, by `strength`
    /// (0 to 1) of the way per dab. `facing`: only faces turned toward
    /// this direction's opposite count (Front faces only). `touch` is
    /// called with each chunk before its points change (undo snapshots,
    /// architecture invariant 2).
    ///
    /// RETURNS: whether any point moved.
    pub fn smooth_group_borders(
        &mut self,
        center: Vec3,
        radius: f32,
        strength: f32,
        facing: Option<Vec3>,
        mut touch: impl FnMut(&Mesh, u32),
    ) -> bool {
        let r2 = radius * radius;
        let visible = |m: &Mesh, t: u32| {
            if m.hidden[t as usize] {
                return false;
            }
            let Some(dir) = facing else { return true };
            let [a, b, d] = m.triangles[t as usize].map(|v| m.positions[v as usize]);
            (b - a).cross(d - a).dot(dir) < 0.0
        };
        // The points under the brush, and the groups of their visible faces.
        let mut under: Vec<u32> = Vec::new();
        for c in 0..self.chunks.len() {
            let b = &self.chunks[c].aabb;
            let reach = Aabb { min: center - Vec3::splat(radius), max: center + Vec3::splat(radius) };
            if !(b.min.cmple(reach.max).all() && b.max.cmpge(reach.min).all()) {
                continue;
            }
            let vs = self.chunks[c].vertices.clone();
            under.extend(vs.filter(|&v| self.positions[v as usize].distance_squared(center) <= r2));
        }
        // Whether edge (a, b) is a border: its two visible faces are in
        // different groups.
        let border_edge = |m: &Mesh, a: u32, b: u32| {
            let tb = m.vertex_triangles(b);
            let mut gs = m
                .vertex_triangles(a)
                .iter()
                .filter(|&t| tb.contains(&t) && visible(m, t))
                .map(|t| m.groups[t as usize]);
            match (gs.next(), gs.next()) {
                (Some(x), Some(y)) => x != y,
                _ => false,
            }
        };
        let mut moves: Vec<(u32, Vec3)> = Vec::new();
        for &v in &under {
            let ts: Vec<u32> = self.vertex_triangles(v).iter().filter(|&t| visible(self, t)).collect();
            if ts.is_empty() {
                continue;
            }
            let p = self.positions[v as usize];
            let ns: Vec<u32> = self.neighbors(v).iter().copied().collect();
            if ns.is_empty() {
                continue;
            }
            let first = self.groups[ts[0] as usize];
            let on_border = ts.iter().any(|&t| self.groups[t as usize] != first);
            let target = if on_border {
                // Along the border: only its two neighbours on it (a point
                // where three groups meet, or a border that ends, stays).
                let along: Vec<u32> = ns.iter().copied().filter(|&u| border_edge(self, v, u)).collect();
                if along.len() != 2 {
                    continue;
                }
                (self.positions[along[0] as usize] + self.positions[along[1] as usize]) * 0.5
            } else {
                ns.iter().map(|&u| self.positions[u as usize]).sum::<Vec3>() / ns.len() as f32
            };
            let n = self.normals[v as usize];
            let mut d = target - p;
            d -= n * d.dot(n);
            let fall = 1.0 - p.distance(center) / radius;
            let w = strength.clamp(0.0, 1.0) * fall * fall * (3.0 - 2.0 * fall);
            if w > 0.0 && d.length_squared() > 0.0 {
                moves.push((v, p + d * w));
            }
        }
        if moves.is_empty() {
            return false;
        }
        let mut chunks: Vec<u32> = moves.iter().map(|&(v, _)| self.vertex_chunk(v)).collect();
        chunks.sort_unstable();
        chunks.dedup();
        for &c in &chunks {
            touch(self, c);
        }
        let moved: Vec<u32> = moves.iter().map(|&(v, _)| v).collect();
        for (v, q) in moves {
            self.positions[v as usize] = q;
        }
        self.update_after_move(&moved);
        true
    }

    pub fn set_hidden(&mut self, hidden: Vec<bool>) {
        assert_eq!(hidden.len(), self.triangles.len());
        self.hidden = hidden;
        self.faces_changed();
    }

    /// Show only triangles of `group`.
    pub fn isolate_group(&mut self, group: u32) {
        let hidden = self.groups.iter().map(|&g| g != group).collect();
        self.set_hidden(hidden);
    }

    /// Hide triangles of `group`, keeping everything else as is.
    pub fn hide_group(&mut self, group: u32) {
        let hidden = self.groups.iter().zip(&self.hidden).map(|(&g, &h)| h || g == group).collect();
        self.set_hidden(hidden);
    }

    pub fn show_all(&mut self) {
        self.set_hidden(vec![false; self.triangles.len()]);
    }

    /// Swap hidden and visible triangles.
    pub fn invert_visibility(&mut self) {
        let hidden = self.hidden.iter().map(|&h| !h).collect();
        self.set_hidden(hidden);
    }

    /// Hide the masked triangles (see [`Mesh::masked_faces`]); already hidden
    /// ones stay hidden.
    pub fn hide_masked(&mut self) {
        let masked = self.masked_faces();
        let hidden = self.hidden.iter().zip(masked).map(|(&h, m)| h || m).collect();
        self.set_hidden(hidden);
    }

    /// Delete hidden triangles (a topology change).
    pub fn delete_hidden(&self) -> Mesh {
        let mut d = self.to_data();
        let keep: Vec<bool> = d.hidden.iter().map(|&h| !h).collect();
        d.retain_triangles(&keep);
        d.hidden.clear();
        Mesh::from_data(d)
    }

    pub fn next_free_group(&self) -> u32 {
        self.groups.iter().max().map_or(0, |m| m + 1)
    }

    /// Remove zero-area and degenerate triangles.
    pub fn clean_degenerate_triangles(&mut self) -> usize {
        let mut d = self.to_data();
        let before = d.triangles.len();
        let mut keep = Vec::with_capacity(before);
        for &tri in &d.triangles {
            let [a, b, c] = tri;
            if a == b || b == c || c == a {
                keep.push(false);
                continue;
            }
            let pa = d.positions[a as usize];
            let pb = d.positions[b as usize];
            let pc = d.positions[c as usize];
            let area_sq = (pb - pa).cross(pc - pa).length_squared();
            keep.push(area_sq >= 1e-12);
        }
        d.retain_triangles(&keep);
        let removed = before - d.triangles.len();
        if removed > 0 {
            *self = Mesh::from_data(d);
        }
        removed
    }

    /// Assign a new group to visible triangles whose vertices are all masked above 0.5.
    pub fn group_from_mask(&mut self) {
        let g = self.next_free_group();
        let mut groups = self.groups.clone();
        for (t, tri) in self.triangles.iter().enumerate() {
            if !self.hidden[t] && tri.iter().all(|&v| self.mask[v as usize] > 0.5) {
                groups[t] = g;
            }
        }
        self.set_groups(groups);
    }

    /// Extract the masked region into a new piece mesh.
    ///
    /// Triangles with average mask >= 0.5 (or >= half of max mask if softly masked) are extracted.
    /// If `thickness > 0.0`, the surface is extruded outward along its normals by `thickness`
    /// and stitched along the boundary with closed side walls to create a watertight solid.
    /// If `thickness <= 0.0`, an open single-sided surface is returned.
    /// `smooth_border` applies Laplacian smoothing iterations to boundary vertices
    /// to eliminate jagged stepping along the rim.
    pub fn extract_mask(&self, thickness: f32, smooth_border: usize) -> Option<MeshData> {
        let max_mask = self.mask.iter().copied().fold(0.0_f32, f32::max);
        if max_mask < 0.05 {
            return None;
        }
        let threshold = 0.5_f32.min(max_mask * 0.7);

        let mut remap = vec![u32::MAX; self.positions.len()];
        let mut front_pos = Vec::new();
        let mut front_normals = Vec::new();
        let mut front_colors = Vec::new();
        let mut front_tris = Vec::new();
        let painted = self.is_painted();

        for (t, &tri) in self.triangles.iter().enumerate() {
            if self.hidden[t] {
                continue;
            }
            let avg_mask = (self.mask[tri[0] as usize] + self.mask[tri[1] as usize] + self.mask[tri[2] as usize]) / 3.0;
            if avg_mask < threshold {
                continue;
            }
            let mapped = tri.map(|v| {
                let r = &mut remap[v as usize];
                if *r == u32::MAX {
                    *r = front_pos.len() as u32;
                    front_pos.push(self.positions[v as usize]);
                    front_normals.push(self.normals[v as usize]);
                    if painted {
                        front_colors.push(self.color[v as usize]);
                    }
                }
                *r
            });
            front_tris.push(mapped);
        }

        if front_tris.is_empty() {
            return None;
        }

        // Identify boundary edges (edges incident to only one triangle in front_tris).
        let mut edge_counts: HashMap<[u32; 2], u32> = HashMap::new();
        for &[a, b, c] in &front_tris {
            for &[u, v] in &[[a, b], [b, c], [c, a]] {
                let key = if u < v { [u, v] } else { [v, u] };
                *edge_counts.entry(key).or_insert(0) += 1;
            }
        }

        let mut boundary_edges = Vec::new();
        for &[a, b, c] in &front_tris {
            for &[u, v] in &[[a, b], [b, c], [c, a]] {
                let key = if u < v { [u, v] } else { [v, u] };
                if edge_counts.get(&key).copied().unwrap_or(0) == 1 {
                    boundary_edges.push([u, v]);
                }
            }
        }

        // Smooth boundary vertices if requested.
        if smooth_border > 0 && !boundary_edges.is_empty() {
            let mut b_adj: HashMap<u32, Vec<u32>> = HashMap::new();
            for &[u, v] in &boundary_edges {
                b_adj.entry(u).or_default().push(v);
                b_adj.entry(v).or_default().push(u);
            }
            for _ in 0..smooth_border {
                let mut smoothed = front_pos.clone();
                for (&v, nbrs) in &b_adj {
                    if !nbrs.is_empty() {
                        let avg: Vec3 =
                            nbrs.iter().map(|&nb| front_pos[nb as usize]).sum::<Vec3>() / (nbrs.len() as f32);
                        smoothed[v as usize] = front_pos[v as usize].lerp(avg, 0.5);
                    }
                }
                front_pos = smoothed;
            }
        }

        if thickness <= 0.0 {
            let n_verts = front_pos.len();
            let n_tris = front_tris.len();
            return Some(MeshData {
                positions: front_pos,
                triangles: front_tris,
                mask: vec![0.0; n_verts],
                color: front_colors,
                uv: Vec::new(),
                groups: vec![0; n_tris],
                hidden: vec![false; n_tris],
                uv_seams: Vec::new(),
                uv_pins: Vec::new(),
            });
        }

        let n = front_pos.len() as u32;
        let mut positions = Vec::with_capacity((n * 2) as usize);
        // Outer / front surface: offset along vertex normals by thickness.
        for (&p, &norm) in front_pos.iter().zip(&front_normals) {
            positions.push(p + norm * thickness);
        }
        // Inner / back surface: original surface positions.
        positions.extend_from_slice(&front_pos);

        let mut triangles = Vec::with_capacity(front_tris.len() * 2 + boundary_edges.len() * 2);
        let mut groups = Vec::with_capacity(triangles.capacity());

        // Front faces (group 0)
        for tri in &front_tris {
            triangles.push(*tri);
            groups.push(0);
        }

        // Back faces with reversed winding (group 1)
        for &[a, b, c] in &front_tris {
            triangles.push([c + n, b + n, a + n]);
            groups.push(1);
        }

        // Side / rim wall faces (group 2)
        for &[u, v] in &boundary_edges {
            // Quad connecting front edge (u -> v) to back edge (v+n -> u+n)
            triangles.push([v, u, u + n]);
            triangles.push([v, u + n, v + n]);
            groups.push(2);
            groups.push(2);
        }

        let color = if painted {
            let mut c = front_colors.clone();
            c.extend_from_slice(&front_colors);
            c
        } else {
            Vec::new()
        };

        let total_verts = positions.len();
        let total_tris = triangles.len();

        Some(MeshData {
            positions,
            triangles,
            mask: vec![0.0; total_verts],
            color,
            uv: Vec::new(),
            groups,
            hidden: vec![false; total_tris],
            uv_seams: Vec::new(),
            uv_pins: Vec::new(),
        })
    }

    /// Duplicate unmasked geometry within the mesh.
    ///
    /// Visible triangles whose non-hidden vertices are unmasked (`mask < 0.99`) are duplicated.
    /// Original unmasked vertices become masked (`mask = 1.0`), while duplicated vertices
    /// are completely unmasked (`mask = 0.0`). The duplicated triangles are assigned a new
    /// unique face group.
    pub fn duplicate_unmasked(&self) -> Option<Mesh> {
        let is_unmasked =
            |v: usize| self.mask.get(v).copied().unwrap_or(0.0) < 0.99 && !self.is_vertex_hidden(v as u32);

        let unmasked_tris: Vec<usize> = self
            .triangles
            .iter()
            .enumerate()
            .filter(|&(ti, tri)| {
                !self.hidden.get(ti).copied().unwrap_or(false)
                    && is_unmasked(tri[0] as usize)
                    && is_unmasked(tri[1] as usize)
                    && is_unmasked(tri[2] as usize)
            })
            .map(|(ti, _)| ti)
            .collect();

        if unmasked_tris.is_empty() {
            return None;
        }

        let mut data = self.to_data();
        let new_group = self.next_free_group();
        let mut old_to_new = vec![u32::MAX; data.positions.len()];

        if data.color.len() != data.positions.len() {
            data.color = vec![WHITE; data.positions.len()];
        }
        if data.mask.len() != data.positions.len() {
            data.mask = vec![0.0; data.positions.len()];
        }

        // Mask the original vertices that will be duplicated so they remain stationary
        for &ti in &unmasked_tris {
            let tri = data.triangles[ti];
            for &v in &tri {
                data.mask[v as usize] = 1.0;
            }
        }

        // Clone unmasked vertices and construct new triangles
        for &ti in &unmasked_tris {
            let orig_tri = data.triangles[ti];
            let mut new_tri = [0u32; 3];
            for (k, &orig_v) in orig_tri.iter().enumerate() {
                let ov = orig_v as usize;
                if old_to_new[ov] == u32::MAX {
                    let nv = data.positions.len() as u32;
                    old_to_new[ov] = nv;
                    data.positions.push(data.positions[ov]);
                    data.mask.push(0.0);
                    let col = data.color.get(ov).copied().unwrap_or(WHITE);
                    data.color.push(col);
                }
                new_tri[k] = old_to_new[ov];
            }
            data.triangles.push(new_tri);
            data.groups.push(new_group);
            data.hidden.push(false);
        }

        Some(Mesh::from_data(data))
    }

    /// Insert another mesh into this mesh, transforming the inserted vertices by `transform`.
    ///
    /// Pre-existing vertices have `mask` set to `1.0` (fully masked), while the newly inserted
    /// primitive's vertices have `mask` set to `0.0` (unmasked).
    /// The inserted triangles are assigned a new unique face group id.
    pub fn insert_mesh(&self, primitive: &Mesh, transform: glam::Affine3A) -> Mesh {
        let mut data = self.to_data();
        let new_group = self.next_free_group();

        if data.color.len() != data.positions.len() {
            data.color = vec![WHITE; data.positions.len()];
        }
        // Auto-mask all pre-existing vertices
        data.mask = vec![1.0; data.positions.len()];

        let base_v = data.positions.len() as u32;

        for p in &primitive.positions {
            let p_world = transform.transform_point3(*p);
            data.positions.push(p_world);
            data.mask.push(0.0);
            data.color.push(WHITE);
        }

        for tri in &primitive.triangles {
            data.triangles.push([tri[0] + base_v, tri[1] + base_v, tri[2] + base_v]);
            data.groups.push(new_group);
            data.hidden.push(false);
        }

        Mesh::from_data(data)
    }

    /// Project/clamp all unmasked vertices on the negative side of the plane
    /// ((p - plane_point).dot(plane_normal) < 0) onto the plane.
    /// Returns the indices of vertices that were moved.
    pub fn clip_plane(&mut self, plane_point: Vec3, plane_normal: Vec3) -> Vec<u32> {
        let n = plane_normal.normalize_or_zero();
        if n.length_squared() < 1e-4 {
            return Vec::new();
        }
        let mut moved = Vec::new();
        for (i, p) in self.positions.iter_mut().enumerate() {
            let signed_dist = (*p - plane_point).dot(n);
            if signed_dist < 0.0 {
                let mask = self.mask.get(i).copied().unwrap_or(0.0);
                let w = (1.0 - mask).clamp(0.0, 1.0);
                if w > 1e-4 {
                    *p -= n * (signed_dist * w);
                    moved.push(i as u32);
                }
            }
        }
        if !moved.is_empty() {
            self.update_after_move(&moved);
        }
        moved
    }

    /// Bisect the mesh along the given plane, assigning a new face group id
    /// to all triangles on the negative side ((p - plane_point).dot(plane_normal) < 0).
    /// Watertight topology is strictly preserved.
    pub fn slice_plane(&self, plane_point: Vec3, plane_normal: Vec3) -> Mesh {
        let n = plane_normal.normalize_or_zero();
        if n.length_squared() < 1e-4 {
            return self.clone();
        }

        let mut data = self.to_data();
        let new_group = self.next_free_group();
        if data.color.len() != data.positions.len() {
            data.color = vec![WHITE; data.positions.len()];
        }
        if data.mask.len() != data.positions.len() {
            data.mask = vec![0.0; data.positions.len()];
        }

        let dists: Vec<f32> = data
            .positions
            .iter()
            .map(|&p| {
                let d = (p - plane_point).dot(n);
                if d == 0.0 { 1e-12 } else { d }
            })
            .collect();

        let mut new_triangles = Vec::with_capacity(data.triangles.len() + 64);
        let mut new_groups = Vec::with_capacity(data.groups.len() + 64);
        let mut new_hidden = Vec::with_capacity(data.hidden.len() + 64);

        let mut edge_cache: HashMap<[u32; 2], u32> = HashMap::new();

        let mut get_interp_vertex = |u: u32,
                                     v: u32,
                                     du: f32,
                                     dv: f32,
                                     positions: &mut Vec<Vec3>,
                                     mask: &mut Vec<f32>,
                                     color: &mut Vec<Vec3>|
         -> u32 {
            let key = if u < v { [u, v] } else { [v, u] };
            if let Some(&idx) = edge_cache.get(&key) {
                return idx;
            }
            let denom = dv - du;
            let t = if denom.abs() > 1e-9 { (-du / denom).clamp(0.0, 1.0) } else { 0.5 };
            let pu = positions[u as usize];
            let pv = positions[v as usize];
            let p_new = pu.lerp(pv, t);
            let mu = mask[u as usize];
            let mv = mask[v as usize];
            let m_new = mu + t * (mv - mu);
            let cu = color[u as usize];
            let cv = color[v as usize];
            let c_new = cu.lerp(cv, t);

            let new_idx = positions.len() as u32;
            positions.push(p_new);
            mask.push(m_new);
            color.push(c_new);
            edge_cache.insert(key, new_idx);
            new_idx
        };

        for (ti, &tri) in data.triangles.iter().enumerate() {
            let orig_group = data.groups.get(ti).copied().unwrap_or(0);
            let is_hid = data.hidden.get(ti).copied().unwrap_or(false);

            let d0 = dists[tri[0] as usize];
            let d1 = dists[tri[1] as usize];
            let d2 = dists[tri[2] as usize];

            let pos_count = (d0 > 0.0) as u8 + (d1 > 0.0) as u8 + (d2 > 0.0) as u8;

            if pos_count == 3 {
                new_triangles.push(tri);
                new_groups.push(orig_group);
                new_hidden.push(is_hid);
            } else if pos_count == 0 {
                new_triangles.push(tri);
                new_groups.push(new_group);
                new_hidden.push(is_hid);
            } else {
                let (va, vb, vc, da, db, dc) = if (pos_count == 1 && d0 > 0.0) || (pos_count == 2 && d0 < 0.0) {
                    (tri[0], tri[1], tri[2], d0, d1, d2)
                } else if (pos_count == 1 && d1 > 0.0) || (pos_count == 2 && d1 < 0.0) {
                    (tri[1], tri[2], tri[0], d1, d2, d0)
                } else {
                    (tri[2], tri[0], tri[1], d2, d0, d1)
                };

                let i_ab = get_interp_vertex(va, vb, da, db, &mut data.positions, &mut data.mask, &mut data.color);
                let i_ca = get_interp_vertex(vc, va, dc, da, &mut data.positions, &mut data.mask, &mut data.color);

                let a_group = if da < 0.0 { new_group } else { orig_group };
                let bc_group = if da < 0.0 { orig_group } else { new_group };

                new_triangles.push([va, i_ab, i_ca]);
                new_groups.push(a_group);
                new_hidden.push(is_hid);

                new_triangles.push([i_ab, vb, vc]);
                new_groups.push(bc_group);
                new_hidden.push(is_hid);

                new_triangles.push([i_ab, vc, i_ca]);
                new_groups.push(bc_group);
                new_hidden.push(is_hid);
            }
        }

        data.triangles = new_triangles;
        data.uv_pins.clear();
        data.groups = new_groups;
        data.hidden = new_hidden;

        Mesh::from_data(data)
    }

    /// Cut away geometry on the negative side of the plane ((p - plane_point).dot(plane_normal) < 0),
    /// and cap the resulting planar hole with watertight triangles.
    pub fn trim_plane(&self, plane_point: Vec3, plane_normal: Vec3) -> Mesh {
        let n = plane_normal.normalize_or_zero();
        if n.length_squared() < 1e-4 {
            return self.clone();
        }

        let mut data = self.to_data();
        let cap_group = self.next_free_group();
        if data.color.len() != data.positions.len() {
            data.color = vec![WHITE; data.positions.len()];
        }
        if data.mask.len() != data.positions.len() {
            data.mask = vec![0.0; data.positions.len()];
        }

        let dists: Vec<f32> = data
            .positions
            .iter()
            .map(|&p| {
                let d = (p - plane_point).dot(n);
                if d == 0.0 { 1e-12 } else { d }
            })
            .collect();

        let mut new_triangles = Vec::with_capacity(data.triangles.len());
        let mut new_groups = Vec::with_capacity(data.groups.len());
        let mut new_hidden = Vec::with_capacity(data.hidden.len());

        let mut edge_cache: HashMap<[u32; 2], u32> = HashMap::new();
        let mut cut_segments: Vec<(u32, u32)> = Vec::new();

        let mut get_interp_vertex = |u: u32,
                                     v: u32,
                                     du: f32,
                                     dv: f32,
                                     positions: &mut Vec<Vec3>,
                                     mask: &mut Vec<f32>,
                                     color: &mut Vec<Vec3>|
         -> u32 {
            let key = if u < v { [u, v] } else { [v, u] };
            if let Some(&idx) = edge_cache.get(&key) {
                return idx;
            }
            let denom = dv - du;
            let t = if denom.abs() > 1e-9 { (-du / denom).clamp(0.0, 1.0) } else { 0.5 };
            let pu = positions[u as usize];
            let pv = positions[v as usize];
            let p_new = pu.lerp(pv, t);
            let mu = mask[u as usize];
            let mv = mask[v as usize];
            let m_new = mu + t * (mv - mu);
            let cu = color[u as usize];
            let cv = color[v as usize];
            let c_new = cu.lerp(cv, t);

            let new_idx = positions.len() as u32;
            positions.push(p_new);
            mask.push(m_new);
            color.push(c_new);
            edge_cache.insert(key, new_idx);
            new_idx
        };

        for (ti, &tri) in data.triangles.iter().enumerate() {
            let orig_group = data.groups.get(ti).copied().unwrap_or(0);
            let is_hid = data.hidden.get(ti).copied().unwrap_or(false);

            let d0 = dists[tri[0] as usize];
            let d1 = dists[tri[1] as usize];
            let d2 = dists[tri[2] as usize];

            let pos_count = (d0 > 0.0) as u8 + (d1 > 0.0) as u8 + (d2 > 0.0) as u8;

            if pos_count == 3 {
                new_triangles.push(tri);
                new_groups.push(orig_group);
                new_hidden.push(is_hid);
            } else if pos_count == 0 {
                // Discarded
            } else {
                let (va, vb, vc, da, db, dc) = if (pos_count == 1 && d0 > 0.0) || (pos_count == 2 && d0 < 0.0) {
                    (tri[0], tri[1], tri[2], d0, d1, d2)
                } else if (pos_count == 1 && d1 > 0.0) || (pos_count == 2 && d1 < 0.0) {
                    (tri[1], tri[2], tri[0], d1, d2, d0)
                } else {
                    (tri[2], tri[0], tri[1], d2, d0, d1)
                };

                let i_ab = get_interp_vertex(va, vb, da, db, &mut data.positions, &mut data.mask, &mut data.color);
                let i_ca = get_interp_vertex(vc, va, dc, da, &mut data.positions, &mut data.mask, &mut data.color);

                if da > 0.0 {
                    new_triangles.push([va, i_ab, i_ca]);
                    new_groups.push(orig_group);
                    new_hidden.push(is_hid);
                    cut_segments.push((i_ca, i_ab));
                } else {
                    new_triangles.push([i_ab, vb, vc]);
                    new_groups.push(orig_group);
                    new_hidden.push(is_hid);

                    new_triangles.push([i_ab, vc, i_ca]);
                    new_groups.push(orig_group);
                    new_hidden.push(is_hid);
                    cut_segments.push((i_ab, i_ca));
                }
            }
        }

        if !cut_segments.is_empty() {
            let mut next_map: HashMap<u32, u32> = HashMap::new();
            for &(u, v) in &cut_segments {
                next_map.insert(u, v);
            }

            let mut visited = HashSet::new();
            for &start in next_map.keys() {
                if visited.contains(&start) {
                    continue;
                }
                let mut poly = Vec::new();
                let mut curr = start;
                while !visited.contains(&curr) {
                    visited.insert(curr);
                    poly.push(curr);
                    if let Some(&nxt) = next_map.get(&curr) {
                        curr = nxt;
                        if curr == start {
                            break;
                        }
                    } else {
                        break;
                    }
                }

                if poly.len() >= 3 {
                    triangulate_cap(&poly, &data.positions, n, &mut new_triangles);
                    while new_groups.len() < new_triangles.len() {
                        new_groups.push(cap_group);
                        new_hidden.push(false);
                    }
                }
            }
        }

        data.triangles = new_triangles;
        data.uv_pins.clear();
        data.groups = new_groups;
        data.hidden = new_hidden;

        Mesh::from_data(data)
    }

    /// One group per visible triangle set; hidden triangles keep their group.
    pub fn group_visible(&mut self) {
        let g = self.next_free_group();
        let groups = self.groups.iter().zip(&self.hidden).map(|(&old, &h)| if h { old } else { g }).collect();
        self.set_groups(groups);
    }

    /// One group per connected component of the visible triangles. Hidden
    /// triangles don't connect anything, so visible parts only joined
    /// through hidden ones are separate islands; hidden triangles keep their
    /// group. With nothing hidden the groups are numbered from 0.
    pub fn groups_from_islands(&mut self) {
        let first = if self.hidden.iter().any(|&h| h) { self.next_free_group() } else { 0 };
        let mut group = self.groups.clone();
        let mut next = first;
        let mut stack = Vec::new();
        let mut seen = self.hidden.clone();
        for seed in 0..self.triangles.len() {
            if seen[seed] {
                continue;
            }
            seen[seed] = true;
            group[seed] = next;
            stack.push(seed as u32);
            while let Some(t) = stack.pop() {
                for &v in &self.triangles[t as usize] {
                    for n in self.vertex_triangles.get(v as usize) {
                        if !seen[n as usize] {
                            seen[n as usize] = true;
                            group[n as usize] = next;
                            stack.push(n);
                        }
                    }
                }
            }
            next += 1;
        }
        self.set_groups(group);
    }

    /// Connected-component id of every triangle (triangles sharing a vertex
    /// are connected), numbered from 0 in order of first triangle.
    pub fn island_ids(&self) -> Vec<u32> {
        let mut group = vec![u32::MAX; self.triangles.len()];
        let mut next = 0;
        let mut stack = Vec::new();
        for seed in 0..self.triangles.len() {
            if group[seed] != u32::MAX {
                continue;
            }
            group[seed] = next;
            stack.push(seed as u32);
            while let Some(t) = stack.pop() {
                for &v in &self.triangles[t as usize] {
                    for n in self.vertex_triangles.get(v as usize) {
                        if group[n as usize] == u32::MAX {
                            group[n as usize] = next;
                            stack.push(n);
                        }
                    }
                }
            }
            next += 1;
        }
        group
    }

    /// Which triangles count as masked: those whose corners' mask averages
    /// at least one half. Used to split a piece along its mask, so a soft
    /// mask edge is cut through its middle.
    pub fn masked_faces(&self) -> Vec<bool> {
        self.triangles.iter().map(|t| t.iter().map(|&v| self.mask[v as usize]).sum::<f32>() >= 1.5).collect()
    }

    /// Plain data for the triangles where `keep(t)` holds, with unused
    /// vertices dropped (mask, groups and visibility carried along).
    pub fn extract(&self, keep: impl Fn(usize) -> bool) -> MeshData {
        let mut remap = vec![u32::MAX; self.positions.len()];
        self.extract_indices((0..self.triangles.len()).filter(|&t| keep(t)), &mut remap, self.is_painted())
    }

    fn extract_indices(&self, faces: impl Iterator<Item = usize>, remap: &mut [u32], painted: bool) -> MeshData {
        let mut out = MeshData::default();
        for t in faces {
            if !self.uv_pins.is_empty()
                && let Some(base) = u32::try_from(out.triangles.len()).ok().and_then(|f| f.checked_mul(3))
            {
                out.uv_pins
                    .extend(uv_pins_on_face(&self.uv_pins, t).iter().filter_map(|&pin| base.checked_add(pin % 3)));
            }
            let tri = self.triangles[t].map(|v| {
                let r = &mut remap[v as usize];
                if *r == u32::MAX {
                    *r = out.positions.len() as u32;
                    out.positions.push(self.positions[v as usize]);
                    out.mask.push(self.mask[v as usize]);
                    if painted {
                        out.color.push(self.color[v as usize]);
                    }
                }
                *r
            });
            out.triangles.push(tri);
            out.groups.push(self.groups[t]);
            out.hidden.push(self.hidden[t]);
            if let Some(uv) = self.uv.get(t) {
                out.uv.push(*uv);
            }
        }
        out.uv_seams = self
            .uv_seams
            .iter()
            .map(|edge| edge.map(|v| remap[v as usize]))
            .filter(|edge| !edge.contains(&u32::MAX))
            .collect();
        out
    }

    /// Split into one mesh per value of `key(t)` (e.g. face group or island),
    /// ordered by key. Returns (key, data) pairs.
    pub fn split_by(&self, key: &[u32]) -> Vec<(u32, MeshData)> {
        let mut by_key = std::collections::BTreeMap::<u32, Vec<usize>>::new();
        for (face, &key) in key.iter().enumerate() {
            by_key.entry(key).or_default().push(face);
        }
        let mut remap = vec![u32::MAX; self.positions.len()];
        let painted = self.is_painted();
        by_key
            .into_iter()
            .map(|(key, faces)| {
                let data = self.extract_indices(faces.iter().copied(), &mut remap, painted);
                for face in faces {
                    for &vertex in &self.triangles[face] {
                        remap[vertex as usize] = u32::MAX;
                    }
                }
                (key, data)
            })
            .collect()
    }

    pub fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    /// Say exactly which triangle pairs are quads (their shared diagonals),
    /// instead of guessing from the shape. Used for meshes built from
    /// explicit quads (a retopology cage), so quad counts and quad OBJ
    /// export are exact. No effect once the quads were already worked out.
    pub fn set_quad_diagonals(&self, diagonals: std::collections::HashSet<[u32; 2]>) {
        let _ = self.quad_cache.set((diagonals.len(), std::sync::Arc::new(diagonals)));
    }

    /// Say which edges lie inside n-gons (polygons of five or more
    /// corners) the mesh was built from, as `[low, high]` point pairs, so a
    /// wireframe shows the polygons and not how they were split. No effect
    /// once set.
    pub fn set_ngon_edges(&self, edges: std::collections::HashSet<[u32; 2]>) {
        let _ = self.ngon_edges.set(std::sync::Arc::new(edges));
    }

    /// Edges inside n-gons (see [`Self::set_ngon_edges`]); empty if the
    /// mesh wasn't built from polygons.
    pub fn ngon_edges(&self) -> &std::collections::HashSet<[u32; 2]> {
        static EMPTY: std::sync::OnceLock<std::collections::HashSet<[u32; 2]>> = std::sync::OnceLock::new();
        match self.ngon_edges.get() {
            Some(e) => e,
            None => EMPTY.get_or_init(Default::default),
        }
    }

    /// The quad diagonals and n-gon edges, when the mesh was told which
    /// polygons it was built from ([`Self::set_ngon_edges`] was called, as
    /// importing polygons and building from a cage do) rather than
    /// guessing its quads from the shape. Points are `[low, high]`.
    pub fn known_polygons(&self) -> Option<(&EdgeSet, &EdgeSet)> {
        let ngon = self.ngon_edges.get()?;
        Some((self.quad_diagonals_ref(), ngon))
    }

    /// Whether a wireframe should leave out edge `[low, high]`: a quad's
    /// diagonal or an edge inside an n-gon.
    pub fn is_inner_edge(&self, edge: [u32; 2]) -> bool {
        self.quad_diagonals_ref().contains(&edge) || self.ngon_edges().contains(&edge)
    }

    fn get_quad_cache(&self) -> &(usize, std::sync::Arc<std::collections::HashSet<[u32; 2]>>) {
        self.quad_cache.get_or_init(|| {
            let diagonals = if self.quads_in_source_pairs {
                // Morton ordering splits neighboring source faces up.
                // Recover the intended pairs only when an operation needs
                // their edges, avoiding this index for status-bar counts.
                let mut order = vec![0u32; self.triangles.len()];
                for (current, &source) in self.source_triangle.iter().enumerate() {
                    order[source as usize] = current as u32;
                }
                order
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[a, b]| {
                        let a = self.triangles[a as usize];
                        let b = self.triangles[b as usize];
                        let mut shared = a.into_iter().filter(|v| b.contains(v));
                        let x = shared.next().expect("first shared corner");
                        let y = shared.next().expect("second shared corner");
                        [x.min(y), x.max(y)]
                    })
                    .collect()
            } else {
                crate::topo::find_quad_diagonals(&self.positions, &self.triangles)
            };
            let count = diagonals.len();
            (count, std::sync::Arc::new(diagonals))
        })
    }

    /// Number of paired quads and remaining standalone triangles in the mesh (cached, O(1)).
    #[inline]
    pub fn quad_and_triangle_counts(&self) -> (usize, usize) {
        let quads = self.quad_count();
        let tris = self.triangles.len().saturating_sub(quads * 2);
        (quads, tris)
    }

    /// Number of paired quads in the mesh (cached, O(1)).
    #[inline]
    pub fn quad_count(&self) -> usize {
        if let Some((count, _)) = self.quad_cache.get() {
            *count
        } else if self.quads_in_source_pairs {
            self.triangle_count() / 2
        } else {
            self.get_quad_cache().0
        }
    }

    /// Set of internal diagonal edges `[min(u, v), max(u, v)]` for all paired quads (cached).
    #[inline]
    pub fn quad_diagonals(&self) -> std::collections::HashSet<[u32; 2]> {
        (*self.get_quad_cache().1).clone()
    }

    /// Reference to internal diagonal edges for all paired quads (cached, O(1)).
    #[inline]
    pub fn quad_diagonals_ref(&self) -> &std::collections::HashSet<[u32; 2]> {
        &self.get_quad_cache().1
    }

    /// Globally unique per topology; renderers rebuild index buffers when it changes.
    pub fn topology_version(&self) -> u64 {
        self.topology_version
    }

    /// Take topology version `v` back, for a mesh rebuilt with exactly the
    /// triangles, in the same order, that a mesh with version `v` had (a
    /// subdivision level shown again), so undo steps and anything else tied
    /// to that version still fit it. PRECONDITION: same triangles, same
    /// order; anything else makes those steps apply to the wrong points.
    pub fn adopt_topology_version(&mut self, v: u64) {
        self.topology_version = v;
        self.mark_all_dirty();
    }

    /// The chunk that owns point `v`.
    pub fn vertex_chunk_of(&self, v: u32) -> Option<&u32> {
        self.vertex_chunk.get(v as usize)
    }

    /// Changes whenever the mesh is edited in place (positions, normals,
    /// mask, color: anything that marks a chunk dirty). Together with
    /// [`Self::topology_version`] and [`Self::face_version`] it tells
    /// whether a mesh differs from one seen before. Compare for equality:
    /// undo can bring back an older mesh with older numbers.
    pub fn edit_version(&self) -> u64 {
        self.edits
    }

    /// Exact bounds of the mesh (chunks grown during a stroke are measured
    /// precisely here, so the result never includes stale extents).
    pub fn bounds(&self) -> Aabb {
        (0..self.chunks.len()).fold(Aabb::EMPTY, |a, c| {
            a.union(&if self.loose_bounds[c] { self.chunk_bounds(c) } else { self.chunks[c].aabb })
        })
    }

    pub fn neighbors(&self, v: u32) -> adjacency::Neighbors {
        adjacency::Neighbors::gather(v, self.vertex_triangles.get(v as usize), &self.triangles, |_| true)
    }

    /// One-ring neighbors across original polygon edges, when known.
    /// With only triangles, returns the same neighbors as [Self::neighbors].
    pub fn polygon_neighbors(&self, v: u32) -> adjacency::Neighbors {
        let Some(ngon) = self.ngon_edges.get() else { return self.neighbors(v) };
        let inner = self.polygon_inner_neighbors.get_or_init(|| {
            let quads = self.quad_diagonals_ref();
            (!quads.is_empty() || !ngon.is_empty()).then(|| {
                let edges = quads.iter().chain(ngon.iter()).copied();
                std::sync::Arc::new(Csr::edge_neighbors(self.vertex_count(), edges))
            })
        });
        let Some(inner) = inner else { return self.neighbors(v) };
        let excluded = inner.get(v as usize);
        adjacency::Neighbors::gather(v, self.vertex_triangles.get(v as usize), &self.triangles, |other| {
            !excluded.contains(&other)
        })
    }

    pub fn vertex_triangles(&self, v: u32) -> VertexFaces<'_> {
        self.vertex_triangles.get(v as usize)
    }

    pub fn vertex_chunk(&self, v: u32) -> u32 {
        self.vertex_chunk[v as usize]
    }

    /// The chunk that owns triangle `t`.
    #[inline(always)]
    pub fn triangle_chunk(&self, t: u32) -> u32 {
        (t as usize / CHUNK_TRIANGLES) as u32
    }

    /// Chunks whose bounds intersect the sphere. Owned vertices of other chunks
    /// are guaranteed to lie outside it.
    pub fn chunks_in_sphere(&self, center: Vec3, radius: f32) -> Vec<u32> {
        self.chunks
            .iter()
            .enumerate()
            .filter(|(_, c)| c.aabb.distance_sq(center) <= radius * radius)
            .map(|(i, _)| i as u32)
            .collect()
    }

    /// Mark a chunk as needing GPU re-upload.
    pub fn mark_dirty(&mut self, chunk: u32) {
        self.edits += 1;
        self.viewport_share = None;
        self.dirty[chunk as usize] = true;
    }

    /// Update chunk bounds and mark dirty after an interactive transform.
    pub fn update_chunk_bounds(&mut self, chunk: u32, aabb: Aabb) {
        let c = chunk as usize;
        self.edits += 1;
        self.viewport_share = None;
        self.chunks[c].aabb = aabb;
        self.dirty[c] = true;
        self.loose_bounds[c] = true;
    }

    /// Restore exact chunk bounds and mark dirty (e.g. after cancelling a transform).
    pub fn restore_chunk_bounds(&mut self, chunk: u32, aabb: Aabb) {
        let c = chunk as usize;
        self.edits += 1;
        self.viewport_share = None;
        self.chunks[c].aabb = aabb;
        self.dirty[c] = true;
        self.loose_bounds[c] = false;
    }

    pub fn mark_all_dirty(&mut self) {
        self.edits += 1;
        self.viewport_share = None;
        self.dirty.iter_mut().for_each(|d| *d = true);
    }

    /// Invalidate mesh caches after swapping in a snapshot. Its local edit
    /// counter can overlap the version of the mesh it replaced.
    pub fn mark_replaced(&mut self, previous: &Self) {
        self.edits = self.edits.max(previous.edits);
        self.mark_all_dirty();
    }

    /// Returns and clears the set of dirty chunks.
    pub fn take_dirty(&mut self) -> Vec<u32> {
        let mut out = Vec::new();
        for (i, d) in self.dirty.iter_mut().enumerate() {
            if *d {
                out.push(i as u32);
                *d = false;
            }
        }
        out
    }

    /// Recompute normals and bounds after the given vertices moved, and mark
    /// every affected chunk dirty.
    pub fn update_after_move(&mut self, moved: &[u32]) {
        if moved.is_empty() {
            return;
        }
        #[cfg(feature = "profile-moves")]
        let started = std::time::Instant::now();
        self.edits += 1;
        self.viewport_share = None;
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.vert_stamp.reset();
            self.stamp = 1;
        }
        let stamp = self.stamp;
        const PAR_ABOVE: usize = 2048;

        // 1. moved vertices + their neighbours, de-duplicated (parallel when large).
        let verts = collect_unique(
            moved,
            |&v| self.vertex_triangles.get(v as usize).iter().flat_map(|t| self.triangles[t as usize]),
            |&v| v,
            &self.vert_stamp,
            stamp,
        );

        // 2. Nearby vertices usually share faces. Dense jobs reuse those
        // cross products in worker-local scratch. Small dabs use the direct
        // calculation to avoid creating a cache or launching parallel work.
        let normals: Vec<Vec3> = if verts.len() > PAR_ABOVE {
            const CACHE_SIZE: usize = 256;
            verts
                .par_iter()
                .with_min_len(512)
                .map_init(
                    || ([u32::MAX; CACHE_SIZE], [Vec3::ZERO; CACHE_SIZE]),
                    |(ids, normals), &v| {
                        self.compute_vertex_normal_with(v, |triangle| {
                            let slot = triangle as usize % CACHE_SIZE;
                            if ids[slot] != triangle {
                                normals[slot] = self.face_normal_unnormalized(triangle);
                                ids[slot] = triangle;
                            }
                            normals[slot]
                        })
                    },
                )
                .collect()
        } else {
            verts.iter().map(|&v| self.compute_vertex_normal(v)).collect()
        };
        for (&v, n) in verts.iter().zip(normals) {
            self.normals[v as usize] = n;
            self.dirty[self.vertex_chunk[v as usize] as usize] = true;
        }

        // 3. bounds: grow each triangle's chunk by the moved corner only, sparse per thread.
        let grow = |part: &[u32]| -> Vec<(u32, Aabb)> {
            let mut acc: Vec<(u32, Aabb)> = Vec::new();
            let mut last = (u32::MAX, 0usize); // cache: neighbours are usually in one chunk
            for &v in part {
                let p = self.positions[v as usize];
                let mut previous_chunk = u32::MAX;
                for t in self.vertex_triangles.get(v as usize) {
                    let c = self.triangle_chunk(t);
                    // A moved vertex only expands each incident chunk once.
                    if c == previous_chunk {
                        continue;
                    }
                    previous_chunk = c;
                    if last.0 != c {
                        let i = acc.iter().position(|e| e.0 == c).unwrap_or_else(|| {
                            acc.push((c, Aabb::EMPTY));
                            acc.len() - 1
                        });
                        last = (c, i);
                    }
                    acc[last.1].1.grow(p);
                }
            }
            acc
        };
        let boxes: Vec<(u32, Aabb)> = if moved.len() > PAR_ABOVE {
            moved.par_chunks(1024).map(grow).flatten_iter().collect()
        } else {
            grow(moved)
        };
        for (c, b) in boxes {
            let chunk = &mut self.chunks[c as usize];
            chunk.aabb = chunk.aabb.union(&b);
            self.loose_bounds[c as usize] = true;
        }
        #[cfg(feature = "profile-moves")]
        {
            self.move_profile.elapsed += started.elapsed();
            self.move_profile.moved_vertices += moved.len();
        }
    }

    /// Get the move work since the last reset.
    #[cfg(feature = "profile-moves")]
    pub fn take_move_profile(&mut self) -> MoveProfile {
        std::mem::take(&mut self.move_profile)
    }

    /// Replace every position at once (same topology) and bring normals and
    /// bounds up to date. For whole-piece edits such as the Deform window:
    /// much faster than [`Mesh::update_after_move`] with every vertex,
    /// because each face normal is worked out once instead of once per
    /// corner, and there's no de-duplication to do. Bounds come out exact.
    ///
    /// PRECONDITION: `positions.len() == self.vertex_count()`.
    pub fn replace_positions(&mut self, positions: Vec<Vec3>) {
        assert_eq!(positions.len(), self.positions.len());
        self.positions = positions;
        self.refresh_positions();
    }

    /// Refresh normals and exact bounds after editing the whole position buffer.
    pub fn refresh_positions(&mut self) {
        self.edits += 1;
        self.viewport_share = None;
        let pos = &self.positions;
        let face: Vec<Vec3> = self
            .triangles
            .par_iter()
            .map(|&[a, b, c]| {
                let (a, b, c) = (pos[a as usize], pos[b as usize], pos[c as usize]);
                (b - a).cross(c - a)
            })
            .collect();
        let vt = &self.vertex_triangles;
        self.normals.par_iter_mut().enumerate().for_each(|(v, n)| {
            let sum: Vec3 = vt.get(v).iter().map(|t| face[t as usize]).sum();
            *n = sum.try_normalize().unwrap_or(Vec3::Z);
        });
        drop(face);
        let boxes: Vec<Aabb> = (0..self.chunks.len()).into_par_iter().map(|c| self.chunk_bounds(c)).collect();
        for (c, b) in boxes.into_iter().enumerate() {
            self.chunks[c].aabb = b;
            self.loose_bounds[c] = false;
        }
        self.dirty.iter_mut().for_each(|d| *d = true);
    }

    /// Recompute exact bounds for chunks that were only grown (call at the
    /// end of a stroke, so later strokes and ray casts test tight boxes).
    pub fn tighten_bounds(&mut self) {
        let loose: Vec<usize> = (0..self.chunks.len()).filter(|&c| self.loose_bounds[c]).collect();
        let boxes: Vec<Aabb> = loose.par_iter().map(|&c| self.chunk_bounds(c)).collect();
        for (c, b) in loose.into_iter().zip(boxes) {
            self.chunks[c].aabb = b;
            self.loose_bounds[c] = false;
        }
    }
}

/// Apply a full permutation from destination index to source index.
fn reorder_triangles_in_place(triangles: &mut [[u32; 3]], sources: &[u32]) {
    let mut visited = vec![0u64; triangles.len().div_ceil(64)];
    for start in 0..triangles.len() {
        if visited[start / 64] & (1 << (start % 64)) != 0 || sources[start] as usize == start {
            continue;
        }
        let first = triangles[start];
        let mut dst = start;
        loop {
            let source = sources[dst] as usize;
            visited[dst / 64] |= 1 << (dst % 64);
            if source == start {
                triangles[dst] = first;
                break;
            }
            triangles[dst] = triangles[source];
            dst = source;
        }
    }
}

/// Distinct ids among `items` (via `seed`) and what `expand` yields for them.
fn collect_unique<I: IntoIterator<Item = u32>>(
    items: &[u32],
    expand: impl Fn(&u32) -> I + Sync,
    seed: impl Fn(&u32) -> u32 + Sync,
    stamps: &Stamps,
    stamp: u32,
) -> Vec<u32> {
    const SERIAL_BELOW: usize = 4096;
    let run = |part: &[u32]| -> Vec<u32> {
        let mut out = Vec::with_capacity(part.len() * 2);
        for item in part {
            let s = seed(item);
            if stamps.claim(s, stamp) {
                out.push(s);
            }
            for id in expand(item) {
                if stamps.claim(id, stamp) {
                    out.push(id);
                }
            }
        }
        out
    };
    if items.len() <= SERIAL_BELOW {
        return run(items);
    }
    let parts: Vec<Vec<u32>> = items.par_chunks(1024).map(run).collect();
    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    parts.into_iter().for_each(|mut p| out.append(&mut p));
    out
}

impl Mesh {
    /// Capacity referenced by each part of the mesh, largest first.
    /// Shared topology is counted once per mesh in this breakdown.
    pub fn memory_breakdown(&self) -> Vec<(&'static str, usize)> {
        fn v<T>(x: &Vec<T>) -> usize {
            x.capacity() * std::mem::size_of::<T>()
        }
        let mut out = vec![
            ("positions", v(&self.positions)),
            ("normals", v(&self.normals)),
            ("mask", v(&self.mask)),
            ("color", v(&self.color)),
            ("triangles", v(&self.triangles)),
            ("chunks", v(&self.chunks)),
            ("groups", v(&self.groups)),
            ("hidden", v(&self.hidden)),
            ("vertex_hidden", v(&self.vertex_hidden)),
            ("source_vertex", v(&self.source_vertex)),
            ("source_triangle", v(&self.source_triangle)),
            ("vertex_triangles", self.vertex_triangles.bytes()),
            (
                "polygon_inner_neighbors",
                self.polygon_inner_neighbors.get().and_then(Option::as_deref).map_or(0, Csr::bytes),
            ),
            ("vertex_chunk", v(&self.vertex_chunk)),
            ("dirty", v(&self.dirty)),
            ("loose_bounds", v(&self.loose_bounds)),
            ("vert_stamp", v(&self.vert_stamp.0)),
        ];
        out.sort_by_key(|a| std::cmp::Reverse(a.1));
        out
    }
}

impl Mesh {
    /// Recompute normals and bounds for whole chunks (e.g. after undo).
    pub fn update_chunks(&mut self, chunks: &[u32]) {
        let moved: Vec<u32> = chunks.iter().flat_map(|&c| self.chunks[c as usize].vertices.clone()).collect();
        for &c in chunks {
            self.dirty[c as usize] = true;
        }
        self.update_after_move(&moved);
    }

    /// Recompute all normals and bounds and mark everything dirty, after
    /// positions were edited directly.
    pub fn refresh_all(&mut self) {
        self.recompute_all_normals();
        for c in 0..self.chunks.len() {
            self.refit_chunk(c);
        }
        self.mark_all_dirty();
    }

    pub fn recompute_all_normals(&mut self) {
        self.viewport_share = None;
        let normals: Vec<Vec3> =
            (0..self.positions.len() as u32).into_par_iter().map(|v| self.compute_vertex_normal(v)).collect();
        self.normals = normals;
    }

    fn compute_vertex_normal(&self, v: u32) -> Vec3 {
        self.compute_vertex_normal_with(v, |t| self.face_normal_unnormalized(t))
    }

    fn compute_vertex_normal_with(&self, v: u32, mut face: impl FnMut(u32) -> Vec3) -> Vec3 {
        // Unnormalized cross product = area-weighted face normal.
        let sum = self.vertex_triangles.get(v as usize).iter().fold(Vec3::ZERO, |n, t| n + face(t));
        sum.try_normalize().unwrap_or(Vec3::Z)
    }

    pub fn face_normal_unnormalized(&self, t: u32) -> Vec3 {
        let [a, b, c] = self.triangles[t as usize];
        let (a, b, c) = (self.positions[a as usize], self.positions[b as usize], self.positions[c as usize]);
        (b - a).cross(c - a)
    }

    fn refit_chunk(&mut self, c: usize) {
        self.chunks[c].aabb = self.chunk_bounds(c);
    }

    fn chunk_bounds(&self, c: usize) -> Aabb {
        let range = self.chunks[c].triangles.clone();
        let mut aabb = Aabb::EMPTY;
        for t in &self.triangles[range.start as usize..range.end as usize] {
            for &i in t {
                aabb.grow(self.positions[i as usize]);
            }
        }
        aabb
    }

    /// Closest intersection of a ray with the mesh (front and back faces).
    pub fn raycast(&self, origin: Vec3, dir: Vec3) -> Option<RayHit> {
        let inv = dir.recip();
        let mut candidates: Vec<(f32, usize)> =
            self.chunks.iter().enumerate().filter_map(|(i, c)| c.aabb.ray_entry(origin, inv).map(|t| (t, i))).collect();
        candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

        let mut best: Option<RayHit> = None;
        for (tmin, ci) in candidates {
            if best.is_some_and(|b| tmin > b.t) {
                break;
            }
            let r = self.chunks[ci].triangles.clone();
            for ti in r {
                if self.hidden[ti as usize] {
                    continue;
                }
                let [a, b, c] = self.triangles[ti as usize];
                let (a, b, c) = (self.positions[a as usize], self.positions[b as usize], self.positions[c as usize]);
                if let Some(t) = ray_triangle(origin, dir, a, b, c)
                    && best.is_none_or(|h| t < h.t)
                {
                    best = Some(RayHit {
                        t,
                        point: origin + dir * t,
                        triangle: ti,
                        normal: (b - a).cross(c - a).normalize_or_zero(),
                    });
                }
            }
        }
        best
    }

    /// Distance-weighted average of the vertex normals within `radius` of
    /// `point`, walked outward from `triangle`.
    ///
    /// A single triangle's geometric normal jumps from facet to facet on a
    /// dense mesh. Averaging the vertices under the brush, with a smooth
    /// falloff that is 1 at `point` and 0 at `radius`, stays put when the
    /// pointer steps onto the next tiny triangle and when a vertex crosses
    /// the rim of the disc.
    ///
    /// `toward` (the direction toward the camera) drops vertices that face
    /// the other way, so the two sides of a thin part are not blended into
    /// nothing. The walk stops after a few hundred vertices: further samples
    /// are the same neighborhood and only cost time on a dense mesh. This
    /// is a cursor query, not a brush dab.
    ///
    /// PRECONDITION: `triangle` indexes a triangle of this mesh. A radius of
    /// zero or less returns the normal at the hit point.
    ///
    /// RETURNS: a unit normal, facing `toward` when `toward` is not zero.
    /// When the neighborhood is empty or cancels out, the barycentric blend
    /// of the hit triangle's vertex normals, then that triangle's geometric
    /// normal.
    pub fn averaged_normal(&self, triangle: u32, point: Vec3, radius: f32, toward: Vec3) -> Vec3 {
        let toward = toward.normalize_or_zero();
        if triangle as usize >= self.triangles.len() {
            return orient_normal(Vec3::Y, toward);
        }
        let geometric = self.face_normal_unnormalized(triangle).normalize_or(Vec3::Y);
        let interpolated = self.interpolated_normal(triangle, point);
        let fallback = if interpolated.length_squared() > 0.5 { interpolated } else { geometric };
        if radius <= 1e-8 {
            return orient_normal(fallback, toward);
        }

        // The first rings around the hit decide the average. Capping the walk
        // keeps a large brush on a dense mesh to a few thousand neighbor lookups.
        const MAX_VERTICES: usize = 512;
        let radius_sq = radius * radius;
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        for v in self.triangles[triangle as usize] {
            if seen.insert(v) {
                queue.push_back(v);
            }
        }

        let mut sum = fallback;
        let mut weight = 1.0;
        let mut counted = 0usize;
        while let Some(v) = queue.pop_front() {
            let vi = v as usize;
            if vi >= self.positions.len() || self.is_vertex_hidden(v) {
                continue;
            }
            let dist_sq = self.positions[vi].distance_squared(point);
            if dist_sq > radius_sq {
                continue;
            }
            if counted >= MAX_VERTICES {
                break;
            }
            counted += 1;
            let n = self.normals[vi];
            if toward == Vec3::ZERO || n.dot(toward) > 0.0 {
                let t = (dist_sq.sqrt() / radius).clamp(0.0, 1.0);
                let u = 1.0 - t;
                // Smoothstep: zero slope at the hit and at the rim, so a vertex
                // sliding into the disc does not tug the average.
                let w = u * u * (3.0 - 2.0 * u);
                sum += n * w;
                weight += w;
            }
            for &nb in &self.neighbors(v) {
                if seen.insert(nb) {
                    queue.push_back(nb);
                }
            }
        }
        orient_normal((sum / weight).normalize_or(geometric), toward)
    }

    /// Barycentric blend of the triangle's vertex normals at `point`.
    fn interpolated_normal(&self, triangle: u32, point: Vec3) -> Vec3 {
        let [ia, ib, ic] = self.triangles[triangle as usize];
        let (a, b, c) = (self.positions[ia as usize], self.positions[ib as usize], self.positions[ic as usize]);
        let v0 = b - a;
        let v1 = c - a;
        let v2 = point - a;
        let d00 = v0.dot(v0);
        let d01 = v0.dot(v1);
        let d11 = v1.dot(v1);
        let denom = d00 * d11 - d01 * d01;
        if denom.abs() < 1e-20 {
            return self.normals[ia as usize].normalize_or_zero();
        }
        let d20 = v2.dot(v0);
        let d21 = v2.dot(v1);
        let bv = (d11 * d20 - d01 * d21) / denom;
        let bw = (d00 * d21 - d01 * d20) / denom;
        let bu = 1.0 - bv - bw;
        (self.normals[ia as usize] * bu + self.normals[ib as usize] * bv + self.normals[ic as usize] * bw)
            .normalize_or_zero()
    }
}

/// Flip `normal` so it points with `toward`. A zero `toward` leaves it alone.
fn orient_normal(normal: Vec3, toward: Vec3) -> Vec3 {
    if toward != Vec3::ZERO && normal.dot(toward) < 0.0 { -normal } else { normal }
}

/// Möller–Trumbore ray/triangle intersection, two-sided.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    line_triangle(o, d, a, b, c).filter(|&t| t > 0.0)
}

#[inline]
fn line_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    line_triangle_coordinates(o, d, a, b, c).map(|(t, _)| t)
}

#[inline]
fn line_triangle_coordinates(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<(f32, [f32; 3])> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some((e2.dot(q) * inv, [1.0 - (u + v), u, v]))
}

fn morton3(n: Vec3) -> u32 {
    fn spread(mut x: u32) -> u32 {
        x &= 0x3ff;
        x = (x | (x << 16)) & 0x030000ff;
        x = (x | (x << 8)) & 0x0300f00f;
        x = (x | (x << 4)) & 0x030c30c3;
        x = (x | (x << 2)) & 0x09249249;
        x
    }
    let q = (n * 1023.0).as_uvec3();
    spread(q.x) | (spread(q.y) << 1) | (spread(q.z) << 2)
}

fn triangulate_cap(poly: &[u32], positions: &[Vec3], normal: Vec3, triangles: &mut Vec<[u32; 3]>) {
    if poly.len() < 3 {
        return;
    }
    if poly.len() == 3 {
        triangles.push([poly[0], poly[1], poly[2]]);
        return;
    }

    let ex = if normal.y.abs() < 0.99 { normal.cross(Vec3::Y).normalize() } else { normal.cross(Vec3::X).normalize() };
    let ey = normal.cross(ex).normalize();

    let pts2d: Vec<glam::Vec2> = poly
        .iter()
        .map(|&idx| {
            let p = positions[idx as usize];
            glam::Vec2::new(p.dot(ex), p.dot(ey))
        })
        .collect();

    let mut indices: Vec<usize> = (0..poly.len()).collect();

    let mut area = 0.0;
    for i in 0..pts2d.len() {
        let j = (i + 1) % pts2d.len();
        area += pts2d[i].x * pts2d[j].y - pts2d[j].x * pts2d[i].y;
    }
    if area < 0.0 {
        indices.reverse();
    }

    let is_point_in_tri = |p: glam::Vec2, a: glam::Vec2, b: glam::Vec2, c: glam::Vec2| -> bool {
        let cross = |p1: glam::Vec2, p2: glam::Vec2, p3: glam::Vec2| {
            (p2.x - p1.x) * (p3.y - p1.y) - (p2.y - p1.y) * (p3.x - p1.x)
        };
        let c1 = cross(a, b, p);
        let c2 = cross(b, c, p);
        let c3 = cross(c, a, p);
        (c1 >= -1e-6 && c2 >= -1e-6 && c3 >= -1e-6) || (c1 <= 1e-6 && c2 <= 1e-6 && c3 <= 1e-6)
    };

    let mut iterations = 0;
    while indices.len() > 3 && iterations < poly.len() * 4 {
        iterations += 1;
        let mut ear_found = false;
        let n = indices.len();
        for i in 0..n {
            let prev = indices[(i + n - 1) % n];
            let curr = indices[i];
            let next = indices[(i + 1) % n];

            let a = pts2d[prev];
            let b = pts2d[curr];
            let c = pts2d[next];

            let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
            if cross <= 1e-6 {
                continue;
            }

            let mut has_inside = false;
            for (k, &idx) in indices.iter().enumerate() {
                if k == (i + n - 1) % n || k == i || k == (i + 1) % n {
                    continue;
                }
                if is_point_in_tri(pts2d[idx], a, b, c) {
                    has_inside = true;
                    break;
                }
            }

            if !has_inside {
                triangles.push([poly[prev], poly[curr], poly[next]]);
                indices.remove(i);
                ear_found = true;
                break;
            }
        }

        if !ear_found {
            let prev = indices[indices.len() - 1];
            let curr = indices[0];
            let next = indices[1];
            triangles.push([poly[prev], poly[curr], poly[next]]);
            indices.remove(0);
        }
    }

    if indices.len() == 3 {
        triangles.push([poly[indices[0]], poly[indices[1]], poly[indices[2]]]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn large_mesh_permutation_matches_indexed_gather() {
        let mut triangles: Vec<_> = (0..141).map(|i| [i, i + 1, i + 2]).collect();
        let permutation: Vec<_> = (0..141).map(|i| (i * 17 + 64) % 141).collect();
        let expected: Vec<_> = permutation.iter().map(|&i| triangles[i as usize]).collect();
        reorder_triangles_in_place(&mut triangles, &permutation);
        assert_eq!(triangles, expected);
    }

    #[test]
    fn fully_visible_mesh_needs_no_per_vertex_visibility_array() {
        let mut mesh = crate::primitives::cube(2, 1.0);
        assert!(mesh.vertex_hidden.is_empty());
        assert!(!mesh.any_hidden());
        mesh.mask.fill(0.3);
        mesh.sharpen_mask();
        assert!(mesh.mask.iter().all(|&value| (value - 0.1).abs() < 1e-6));
        mesh.set_hidden(vec![true; mesh.triangle_count()]);
        assert!(mesh.any_hidden());
        mesh.sharpen_mask();
        assert!(mesh.mask.iter().all(|&value| (value - 0.1).abs() < 1e-6));
        mesh.set_hidden(vec![false; mesh.triangle_count()]);
        assert!(mesh.vertex_hidden.is_empty());
        assert!(!mesh.any_hidden());
        mesh.sharpen_mask();
        assert!(mesh.mask.iter().all(|&value| value == 0.0));
    }

    #[cfg(feature = "profile-moves")]
    #[test]
    fn move_profile_counts_work_since_the_last_read() {
        let mut mesh = crate::primitives::plane(2, 1.0);
        mesh.update_after_move(&[0, 1]);
        mesh.update_after_move(&[]);
        mesh.update_after_move(&[1]);
        assert_eq!(mesh.take_move_profile().moved_vertices, 3);
        let empty = mesh.take_move_profile();
        assert_eq!(empty.moved_vertices, 0);
        assert_eq!(empty.elapsed, std::time::Duration::ZERO);
    }

    #[test]
    fn grow_all_uses_welded_islands_and_seeds_from_any_mask() {
        // Three faces in a chain, plus a disconnected face whose points
        // happen to sit at the same positions as the first face.
        let points = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ONE, Vec3::Z, Vec3::ZERO, Vec3::X, Vec3::Y];
        let triangles = vec![[0, 1, 2], [1, 2, 3], [2, 3, 4], [5, 6, 7]];
        let mut mesh = Mesh::new(points, triangles);
        let before: Vec<_> = mesh.source_triangles().iter().map(|&face| face != 0).collect();
        let expected: Vec<_> = mesh.source_triangles().iter().map(|&face| face == 3).collect();
        mesh.set_hidden(before.clone());
        let seed = mesh.source_vertices().iter().position(|&point| point == 4).unwrap();
        mesh.mask[seed] = 0.01;
        mesh.grow_all_mask();
        for (&mask, &original) in mesh.mask.iter().zip(mesh.source_vertices()) {
            assert_eq!(mask, if original < 5 { 1.0 } else { 0.0 });
        }
        assert_eq!(mesh.hidden(), before);
        mesh.grow_all_visible();
        assert_eq!(mesh.hidden(), expected);
    }

    #[test]
    fn relaxing_groups_takes_off_spikes_and_keeps_straight_borders() {
        // #303: Shift with the Paint Groups brush.
        let mut m = crate::primitives::plane(10, 2.0);
        let centre = |m: &Mesh, t: usize| m.triangles[t].iter().map(|&v| m.positions[v as usize]).sum::<Vec3>() / 3.0;
        let mut groups: Vec<u32> = (0..m.triangle_count()).map(|t| u32::from(centre(&m, t).x > 0.0)).collect();
        let straight = groups.clone();
        // A stray face of group 1 deep in group 0.
        let stray = (0..m.triangle_count()).find(|&t| centre(&m, t).x < -0.6 && centre(&m, t).z.abs() < 0.3).unwrap();
        groups[stray] = 1;
        m.set_groups(groups);
        let version = m.face_version();
        assert!(m.relax_groups(Vec3::ZERO, 5.0, None));
        assert_ne!(m.face_version(), version, "the renderer sees the change");
        assert_eq!(m.groups(), &straight[..], "the spike went, the straight border stayed");
        assert!(!m.relax_groups(Vec3::ZERO, 5.0, None), "nothing left to smooth");
        // Out of reach: unchanged.
        let mut g = straight.clone();
        g[stray] = 1;
        m.set_groups(g.clone());
        assert!(!m.relax_groups(Vec3::new(5.0, 0.0, 5.0), 0.5, None));
        assert_eq!(m.groups(), &g[..]);
    }

    #[test]
    fn smoothing_group_borders_straightens_a_stair_stepped_border() {
        // #440: a diagonal border on a grid follows the triangles' edges in
        // steps; smoothing slides its points onto a straight line, along
        // the surface (the plane stays flat), without changing any group.
        let mut m = crate::primitives::plane(16, 2.0);
        let centre = |m: &Mesh, t: usize| m.triangles[t].iter().map(|&v| m.positions[v as usize]).sum::<Vec3>() / 3.0;
        let groups: Vec<u32> =
            (0..m.triangle_count()).map(|t| u32::from(centre(&m, t).x > centre(&m, t).z + 0.05)).collect();
        m.set_groups(groups.clone());
        // How far the border's points are from the line x = z + 0.05,
        // away from the plane's edges.
        let wobble = |m: &Mesh| {
            let border: Vec<u32> = (0..m.vertex_count() as u32)
                .filter(|&v| {
                    let p = m.positions[v as usize];
                    let ts = m.vertex_triangles(v);
                    p.x.abs() < 0.7
                        && p.z.abs() < 0.7
                        && ts.iter().any(|t| m.groups()[t as usize] != m.groups()[ts.first().unwrap() as usize])
                })
                .collect();
            border.iter().map(|&v| (m.positions[v as usize].x - m.positions[v as usize].z - 0.05).abs()).sum::<f32>()
                / border.len() as f32
        };
        let before = wobble(&m);
        let mut touched = Vec::new();
        for _ in 0..30 {
            m.smooth_group_borders(Vec3::ZERO, 1.2, 0.5, None, |_, c| touched.push(c));
        }
        let after = wobble(&m);
        assert!(after < before * 0.5, "{before} -> {after}");
        assert!(!touched.is_empty(), "chunks are snapshotted before they change");
        assert!(m.positions.iter().all(|p| p.y.abs() < 1e-5), "points stay on the surface");
        assert_eq!(m.groups(), &groups[..], "groups are left alone");
        // Out of reach: nothing moves.
        let at = m.positions.clone();
        assert!(!m.smooth_group_borders(Vec3::new(5.0, 0.0, 5.0), 0.5, 0.5, None, |_, _| {}));
        assert_eq!(m.positions, at);
    }

    #[test]
    fn replace_positions_matches_moving_every_point() {
        let mut a = crate::primitives::icosphere(3, 1.0);
        let mut b = a.clone();
        let moved: Vec<glam::Vec3> =
            a.positions.iter().map(|p| glam::Vec3::new(p.x * 2.0 + p.y * 0.3, p.y, p.z - p.x * p.x)).collect();
        b.positions = moved.clone();
        let all: Vec<u32> = (0..b.vertex_count() as u32).collect();
        b.update_after_move(&all);
        b.tighten_bounds();
        a.replace_positions(moved);
        assert_eq!(a.positions, b.positions);
        for (x, y) in a.normals.iter().zip(&b.normals) {
            assert!((*x - *y).length() < 1e-5, "{x} vs {y}");
        }
        for (x, y) in a.chunks.iter().zip(&b.chunks) {
            assert!((x.aabb.min - y.aabb.min).length() < 1e-6 && (x.aabb.max - y.aabb.max).length() < 1e-6);
        }
    }

    use super::*;

    #[test]
    fn paint_group_reaches_only_the_sphere_and_front_faces() {
        let mut m = crate::primitives::icosphere(3, 1.0);
        let n = m.triangle_count();
        let v0 = m.face_version();
        // A ball of radius 0.3 at the front (+Z) of the sphere.
        assert!(m.paint_group(Vec3::new(0.0, 0.0, 1.0), 0.3, None, 7));
        assert_ne!(m.face_version(), v0, "the renderer sees the change");
        let painted = m.groups().iter().filter(|&&g| g == 7).count();
        assert!(painted > 0 && painted < n / 10, "{painted}");
        assert!(!m.paint_group(Vec3::new(0.0, 0.0, 1.0), 0.3, None, 7), "nothing new to paint");
        // Through the whole sphere, front faces only (looking down -Z): only the +Z half.
        let mut f = crate::primitives::icosphere(3, 1.0);
        assert!(f.paint_group(Vec3::ZERO, 2.0, Some(Vec3::NEG_Z), 3));
        for (t, &g) in f.triangles.iter().zip(f.groups()) {
            let c: Vec3 = t.iter().map(|&v| f.positions[v as usize]).sum::<Vec3>() / 3.0;
            assert_eq!(g == 3, c.z > 0.0, "{c:?}");
        }
    }

    /// A UV for corner `p` of a triangle with centre `c`: different in
    /// every face (so seams are real) and independent of point order.
    fn uv_of(p: Vec3, c: Vec3) -> Vec2 {
        Vec2::new(c.x * 10.0 + p.y, c.z * 10.0 + p.x)
    }

    #[test]
    fn uv_pins_follow_triangle_order_extraction_and_winding() {
        let mut data = MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z + Vec3::X, Vec3::Z + Vec3::Y, Vec3::Z],
            triangles: vec![[3, 4, 5], [0, 1, 2]],
            uv: vec![[Vec2::ONE, Vec2::Y, Vec2::X], [Vec2::ZERO, Vec2::X, Vec2::Y]],
            uv_pins: vec![1],
            ..Default::default()
        };
        let reordered = Mesh::from_data_in_order(data.clone(), Some(&[1, 0]));
        assert_eq!(reordered.uv_pins(), [4]);
        let extracted = reordered.extract(|face| face == 1);
        assert_eq!(extracted.uv_pins, [1]);
        let joined = MeshData::join(&[extracted.clone(), extracted]);
        assert_eq!(joined.uv_pins, [1, 4]);
        data.flip_winding();
        assert_eq!(data.uv_pins, [2]);
        assert_eq!(data.uv[0][2], Vec2::Y);
        data.retain_triangles(&[false, true]);
        assert!(data.uv_pins.is_empty());
    }

    #[test]
    fn marked_uv_seams_follow_reordered_vertices_and_reject_open_or_missing_edges() {
        let data = MeshData {
            positions: vec![Vec3::ONE, Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)],
            triangles: vec![[1, 2, 3], [2, 4, 3]],
            uv_seams: vec![[3, 2], [2, 3], [1, 2], [2, 0], [99, 2]],
            ..Default::default()
        };
        let mut mesh = Mesh::from_data(data.clone());
        let reversed = Mesh::from_data_in_order(data, Some(&[1, 0]));
        assert_eq!(reversed.source_triangles(), &[1, 0]);
        assert!(reversed.normals.iter().all(|&normal| normal == Vec3::Z));
        let &[reversed_edge] = reversed.uv_seams() else { panic!("only the shared edge is marked") };
        let mut edge_in_source = reversed_edge.map(|v| reversed.source_vertices()[v as usize]);
        edge_in_source.sort_unstable();
        assert_eq!(edge_in_source, [2, 3]);
        let &[edge] = mesh.uv_seams() else { panic!("only the shared edge is marked") };
        let mut endpoints = edge.map(|v| mesh.source_vertices()[v as usize]);
        endpoints.sort_unstable();
        assert_eq!(endpoints, [2, 3]);
        assert!(!mesh.set_uv_seam(edge, true));
        assert!(mesh.set_uv_seam(edge, false));
        assert!(mesh.uv_seams().is_empty());
        assert!(mesh.set_uv_seam(edge, true));
        assert_eq!(mesh.uv_seam_version(), 2);
        for mut invalid in [vec![edge, edge], vec![[edge[1], edge[0]]], vec![edge, [50, 51]]] {
            assert!(!mesh.swap_uv_seams(&mut invalid));
            assert_eq!(mesh.uv_seam_version(), 2);
            assert_eq!(mesh.uv_seams(), [edge]);
        }
        let mut saved = Vec::new();
        assert!(mesh.swap_uv_seams(&mut saved));
        assert!(mesh.uv_seams().is_empty());
        assert!(mesh.swap_uv_seams(&mut saved));
        assert_eq!(mesh.uv_seams(), [edge]);
        assert!(Mesh::from_data(mesh.extract(|face| face == 0)).uv_seams().is_empty());
        assert_eq!(Mesh::from_data(MeshData::join(&[mesh.to_data(), mesh.to_data()])).uv_seams().len(), 2);
    }

    fn with_uvs(mut d: MeshData) -> MeshData {
        d.uv = d
            .triangles
            .iter()
            .map(|t| {
                let p = t.map(|v| d.positions[v as usize]);
                let c = (p[0] + p[1] + p[2]) / 3.0;
                p.map(|q| uv_of(q, c))
            })
            .collect();
        d
    }

    fn uvs_follow_corners(m: &Mesh) -> bool {
        m.has_uvs()
            && m.triangles.iter().zip(m.uvs()).all(|(t, uv)| {
                let p = t.map(|v| m.positions[v as usize]);
                let c = (p[0] + p[1] + p[2]) / 3.0;
                (0..3).all(|k| uv[k].distance(uv_of(p[k], c)) < 1e-5)
            })
    }

    #[test]
    fn a_rebuild_in_the_old_order_numbers_points_the_same_after_they_move() {
        let data = primitives::icosphere(4, 1.0).to_data();
        let first = Mesh::from_data(data.clone());
        // Move points a lot: the spatial order would change.
        let mut moved = data.clone();
        moved.positions.iter_mut().for_each(|p| *p = Vec3::new(p.z * 3.0, -p.x, p.y * 0.5));
        let order = first.source_triangles().to_vec();
        let again = Mesh::from_data_in_order(moved.clone(), Some(&order));
        assert_eq!(again.triangles, first.triangles, "same triangles, same numbering");
        assert_eq!(again.source_vertices(), first.source_vertices());
        assert_ne!(Mesh::from_data(moved.clone()).triangles, first.triangles, "the usual build reorders");
        // An order that doesn't fit is ignored.
        let bad = vec![0u32; order.len()];
        assert_eq!(Mesh::from_data_in_order(moved.clone(), Some(&bad)).triangles, Mesh::from_data(moved).triangles);
    }

    #[test]
    fn uvs_stay_on_their_corners_through_rebuilds_and_edits() {
        let d = with_uvs(primitives::cube(4, 1.0).to_data());
        let m = Mesh::from_data(d);
        assert!(uvs_follow_corners(&m), "reordered with their triangles");
        assert!(uvs_follow_corners(&Mesh::from_data(m.to_data())), "to_data and back");
        // Removing triangles keeps the rest's UVs.
        let mut hidden = vec![false; m.triangle_count()];
        hidden.iter_mut().step_by(3).for_each(|h| *h = true);
        let mut h = m.clone();
        h.set_hidden(hidden);
        let deleted = h.delete_hidden();
        assert!(deleted.triangle_count() < m.triangle_count() && uvs_follow_corners(&deleted));
        let part = Mesh::from_data(m.extract(|t| t % 2 == 0));
        assert!(uvs_follow_corners(&part));
        // Flipping the winding flips the corner UVs with it.
        let mut f = m.to_data();
        f.flip_winding();
        assert!(uvs_follow_corners(&Mesh::from_data(f)));
        // Joining keeps each part's UVs; a part without gets zeros.
        let plain = primitives::icosphere(1, 0.5).to_data();
        let j = Mesh::from_data(MeshData::join(&[m.to_data(), plain]));
        assert!(j.has_uvs() && j.uvs().len() == j.triangle_count());
        // An operation that adds triangles without UVs drops them.
        let mut grown = m.to_data();
        grown.triangles.push([0, 1, 2]);
        assert!(!Mesh::from_data(grown).has_uvs());
        // Meshes without UVs pay nothing.
        assert!(primitives::cube(4, 1.0).uvs().is_empty());
    }

    #[test]
    fn vertex_color_survives_reorder_subdivision_and_levels() {
        let mut m = primitives::icosphere(2, 1.0);
        assert!(!m.is_painted() && m.to_data().color.is_empty(), "unpainted meshes carry no color data");
        for v in 0..m.vertex_count() {
            m.color[v] = if m.positions[v].x > 0.0 { Vec3::new(1.0, 0.0, 0.0) } else { WHITE };
        }
        // Rebuilding from data keeps each vertex's color with its position.
        let r = Mesh::from_data(m.to_data());
        for v in 0..r.vertex_count() {
            assert_eq!(r.color[v].y == 0.0, r.positions[v].x > 0.0);
        }
        // Subdivision: midpoints average their edge.
        let s = topo::subdivide(&m, 0);
        assert_eq!(s.color.len(), s.vertex_count());
        assert!(s.color.iter().any(|c| (c.y - 0.5).abs() < 1e-6), "edge midpoints across the boundary blend");
        // Subdivision levels carry color up and back down.
        let mut mr = multires::Multires::new(&m);
        let up = Mesh::from_data(mr.add_level(&m));
        assert!(up.is_painted() && up.color.len() == up.vertex_count());
        mr.bind(&up);
        let down = Mesh::from_data(mr.set_level(&up, 0));
        assert_eq!(down.color.len(), m.vertex_count());
        assert_eq!(down.color.iter().filter(|c| c.y == 0.0).count(), m.color.iter().filter(|c| c.y == 0.0).count());
    }

    #[test]
    fn color_fills_follow_curvature_and_mask() {
        let mut m = primitives::icosphere(4, 1.0);
        // A dent: push one vertex in.
        let dent = 0usize;
        m.positions[dent] *= 0.8;
        m.recompute_all_normals();
        let black = Vec3::ZERO;
        m.fill_color_by_curvature(black, 1.0, true);
        assert!(m.color[dent].x < 0.2, "the dent gets dirt: {}", m.color[dent]);
        let far = (0..m.vertex_count()).max_by(|&a, &b| {
            m.positions[a].distance(m.positions[dent]).total_cmp(&m.positions[b].distance(m.positions[dent]))
        });
        assert!(m.color[far.unwrap()].x > 0.8, "smooth areas stay clean");
        m.mask.iter_mut().for_each(|x| *x = 1.0);
        m.clear_color();
        assert!(m.color[dent].x < 0.2, "masked vertices keep their color");
        m.mask.iter_mut().for_each(|x| *x = 0.0);
        m.clear_color();
        assert!(!m.is_painted());
    }

    #[test]
    fn chunks_own_contiguous_vertices() {
        let m = primitives::icosphere(5, 1.0);
        let mut next = 0;
        for c in &m.chunks {
            assert_eq!(c.vertices.start, next);
            next = c.vertices.end;
            for v in c.vertices.clone() {
                assert!(c.aabb.contains(m.positions[v as usize]));
            }
        }
        assert_eq!(next as usize, m.vertex_count());
        assert!(m.chunks.len() > 1);
    }

    #[test]
    fn sphere_normals_point_outward() {
        let m = primitives::icosphere(3, 2.0);
        for (p, n) in m.positions.iter().zip(&m.normals) {
            assert!(p.normalize().dot(*n) > 0.99);
        }
    }

    #[test]
    fn raycast_hits_front_of_sphere() {
        let m = primitives::icosphere(4, 1.0);
        let hit = m.raycast(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z).unwrap();
        assert!((hit.t - 4.0).abs() < 0.01, "t = {}", hit.t);
        assert!(m.raycast(Vec3::new(5.0, 5.0, 5.0), Vec3::Z).is_none());
    }

    #[test]
    fn averaged_normal_follows_a_sphere_and_faces_the_camera() {
        let m = primitives::icosphere(4, 1.0);
        let hit = m.raycast(Vec3::new(0.2, 0.1, 4.0), -Vec3::Z).unwrap();
        let n = m.averaged_normal(hit.triangle, hit.point, 0.3, Vec3::Z);
        assert!((n.length() - 1.0).abs() < 1e-4, "{n}");
        assert!(n.dot(hit.point.normalize()) > 0.98, "outward: {n} vs {}", hit.point.normalize());
        // Samples that face away are dropped; the result still faces `toward`.
        let away = m.averaged_normal(hit.triangle, hit.point, 0.3, -Vec3::Z);
        assert!(away.dot(-Vec3::Z) > 0.5, "{away}");
        let at_point = m.averaged_normal(hit.triangle, hit.point, 0.0, Vec3::Z);
        assert!((at_point.length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn averaged_normal_stays_steady_across_bumps() {
        let mut data = primitives::plane(48, 2.0).to_data();
        for p in &mut data.positions {
            p.y += (p.x * 80.0).sin() * (p.z * 80.0).cos() * 0.05;
        }
        let m = Mesh::from_data(data);
        let h1 = m.raycast(Vec3::new(0.04, 3.0, 0.02), -Vec3::Y).unwrap();
        let h2 = m.raycast(Vec3::new(0.09, 3.0, 0.07), -Vec3::Y).unwrap();
        let a1 = m.averaged_normal(h1.triangle, h1.point, 0.35, Vec3::Y);
        let a2 = m.averaged_normal(h2.triangle, h2.point, 0.35, Vec3::Y);
        assert!(
            h1.normal.dot(h2.normal) < 0.995,
            "neighboring facets should actually tilt: {}",
            h1.normal.dot(h2.normal)
        );
        assert!(a1.dot(a2) > 0.999, "averaged normals twitched: {}", a1.dot(a2));
        assert!(a1.dot(Vec3::Y) > 0.95, "bumps leaked into the average: {a1}");
        assert!(a2.dot(Vec3::Y) > 0.95, "{a2}");
    }

    #[test]
    fn extract_mask_solid_and_flat() {
        let mut m = primitives::icosphere(3, 1.0);
        assert!(m.extract_mask(0.02, 1).is_none(), "no mask: returns None");

        // Mask the top hemisphere
        for (i, p) in m.positions.iter().enumerate() {
            if p.y > 0.3 {
                m.mask[i] = 1.0;
            }
        }

        // 1. Flat extraction (thickness = 0)
        let flat = m.extract_mask(0.0, 0).expect("should extract flat patch");
        assert!(!flat.positions.is_empty());
        assert!(!flat.triangles.is_empty());
        assert!(flat.positions.iter().all(|p| p.y > 0.2));
        assert!(flat.mask.iter().all(|&k| k == 0.0), "extracted mask is cleared for sculpting");

        // 2. Solid extraction with thickness
        let solid_data = m.extract_mask(0.05, 2).expect("should extract solid shell");
        let solid = Mesh::from_data(solid_data);
        assert!(solid.positions.len() > flat.positions.len());
        // Verify groups: 0 for front, 1 for back, 2 for rim
        assert!(solid.groups.contains(&0));
        assert!(solid.groups.contains(&1));
        assert!(solid.groups.contains(&2));
        // Verify the front vertices were extruded outward along normals
        let max_y = solid.positions.iter().map(|p| p.y).fold(0.0_f32, f32::max);
        assert!(max_y > 1.04, "top vertex should be extruded outward: {max_y}");
    }

    #[test]
    fn editable_clones_share_topology_tables_but_keep_local_edits() {
        let original = primitives::icosphere(1, 1.0);
        let mut copy = original.clone();

        assert!(Arc::ptr_eq(&original.source_vertex, &copy.source_vertex));
        assert!(Arc::ptr_eq(&original.source_triangle, &copy.source_triangle));
        assert!(Arc::ptr_eq(&original.vertex_triangles, &copy.vertex_triangles));
        assert!(Arc::ptr_eq(&original.vertex_chunk, &copy.vertex_chunk));

        copy.positions[0] += Vec3::X;
        copy.mask[0] = 0.75;
        copy.color[0] = Vec3::new(0.2, 0.4, 0.6);
        copy.update_after_move(&[0]);
        assert_ne!(original.positions[0], copy.positions[0]);
        assert_eq!(original.mask[0], 0.0);
        assert_eq!(original.color[0], WHITE);
        assert!(original.vertex_triangles(0).iter().eq(copy.vertex_triangles(0)));

        let rebuilt = Mesh::from_data(copy.to_data());
        assert!(!Arc::ptr_eq(&copy.vertex_triangles, &rebuilt.vertex_triangles));
    }

    #[test]
    fn attributes_follow_reordering() {
        let m = primitives::icosphere(3, 1.0);
        let mut d = m.to_data();
        // Group by hemisphere, hide the bottom.
        d.groups = d.triangles.iter().map(|t| u32::from(d.positions[t[0] as usize].y > 0.0)).collect();
        d.hidden = d.groups.iter().map(|&g| g == 0).collect();
        // Shuffle triangle order to force a real reorder.
        let n = d.triangles.len();
        let perm: Vec<usize> = (0..n).map(|i| (i * 7919) % n).collect();
        let d2 = MeshData {
            triangles: perm.iter().map(|&i| d.triangles[i]).collect(),
            groups: perm.iter().map(|&i| d.groups[i]).collect(),
            hidden: perm.iter().map(|&i| d.hidden[i]).collect(),
            ..d.clone()
        };
        let m2 = Mesh::from_data(d2);
        for (t, tri) in m2.triangles.iter().enumerate() {
            let up = m2.positions[tri[0] as usize].y > 0.0;
            assert_eq!(m2.groups()[t], u32::from(up));
            assert_eq!(m2.hidden()[t], !up);
        }
        // Rays hitting only hidden triangles miss.
        assert!(m2.raycast(Vec3::new(0.0, -5.0, 0.0), Vec3::Y).is_some_and(|h| h.point.y > 0.0));
    }

    #[test]
    fn islands_and_isolate() {
        let a = primitives::icosphere(1, 1.0).to_data();
        let mut b = a.clone();
        let off = a.positions.len() as u32;
        b.positions = a.positions.iter().map(|p| *p + Vec3::X * 3.0).collect();
        let mut d = a.clone();
        d.positions.extend(b.positions);
        d.triangles.extend(b.triangles.iter().map(|t| t.map(|i| i + off)));
        let mut m = Mesh::from_data(d);
        m.groups_from_islands();
        assert_eq!(m.next_free_group(), 2);
        let v0 = m.face_version();
        m.isolate_group(m.groups()[0]);
        assert_ne!(v0, m.face_version());
        assert_eq!(m.hidden().iter().filter(|&&h| h).count(), m.triangle_count() / 2);
        let trimmed = m.delete_hidden();
        assert_eq!(trimmed.triangle_count(), m.triangle_count() / 2);
    }

    #[test]
    fn group_by_islands_respects_hidden_triangles() {
        // A flat strip of triangles in one connected surface; hide the middle
        // so the visible ends are two islands, and the hidden part keeps its group.
        let mut m = primitives::plane(6, 6.0);
        let before = m.groups().to_vec();
        let hidden: Vec<bool> = (0..m.triangle_count())
            .map(|t| {
                let c = m.triangles[t].iter().map(|&v| m.positions[v as usize].x).sum::<f32>() / 3.0;
                c.abs() < 1.0
            })
            .collect();
        assert!(hidden.iter().any(|&h| h));
        m.set_hidden(hidden.clone());
        m.groups_from_islands();
        let left: std::collections::HashSet<u32> =
            (0..m.triangle_count()).filter(|&t| !hidden[t]).map(|t| m.groups()[t]).collect();
        assert_eq!(left.len(), 2, "the two visible sides are separate islands");
        for t in (0..m.triangle_count()).filter(|&t| hidden[t]) {
            assert_eq!(m.groups()[t], before[t], "hidden triangles keep their group");
            assert!(!left.contains(&m.groups()[t]));
        }
    }

    #[test]
    fn mask_operations() {
        let mut m = primitives::icosphere(3, 1.0);
        // Mask the top cap, then grow/shrink/blur/sharpen it.
        for (i, p) in m.positions.iter().enumerate() {
            m.mask[i] = if p.y > 0.8 { 1.0 } else { 0.0 };
        }
        let count = |m: &Mesh| m.mask.iter().filter(|&&x| x > 0.5).count();
        let base = count(&m);
        m.grow_mask(true);
        assert!(count(&m) > base);
        m.grow_mask(false);
        m.grow_mask(false);
        assert!(count(&m) < base);
        m.blur_mask(2);
        assert!(m.mask.iter().any(|&x| x > 0.0 && x < 1.0), "blur creates soft values");
        m.sharpen_mask();
        m.sharpen_mask();
        m.sharpen_mask();
        assert!(m.mask.iter().filter(|&&x| x > 0.05 && x < 0.95).count() < 10);
    }

    #[test]
    fn mask_border_finds_open_edges_and_the_edge_of_what_is_hidden() {
        // A closed sphere has no border.
        let mut m = primitives::icosphere(3, 1.0);
        assert_eq!(m.mask_border(), 0);
        assert!(m.mask.iter().all(|&x| x == 0.0));
        // Hide the top half: the ring where visible meets hidden is the border.
        let hidden: Vec<bool> =
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.0)).collect();
        m.set_hidden(hidden);
        m.mask[0] = 0.5; // some earlier mask
        let n = m.mask_border();
        assert!(n > 0);
        for v in 0..m.vertex_count() {
            if m.is_vertex_hidden(v as u32) {
                continue;
            }
            let on_ring = m.positions[v].y.abs() < 0.3;
            if m.mask[v] == 1.0 {
                assert!(on_ring, "border point far from the ring: {}", m.positions[v]);
            }
            if m.positions[v].y < -0.5 {
                assert_eq!(m.mask[v], 0.0, "visible points away from the border are unmasked");
            }
        }
        // An open plane: its outline is the border, the inside isn't.
        let mut p = primitives::plane(8, 2.0);
        let n = p.mask_border();
        assert_eq!(n, 4 * 8, "the outline of an 8×8 grid has 32 points");
        let inside =
            (0..p.vertex_count()).find(|&v| p.positions[v].x.abs() < 0.5 && p.positions[v].z.abs() < 0.5).unwrap();
        assert_eq!(p.mask[inside], 0.0);
    }

    #[test]
    fn mask_group_borders_follows_where_groups_meet() {
        let mut m = primitives::icosphere(3, 1.0);
        assert_eq!(m.mask_group_borders(), 0, "one group: no borders");
        let groups = m.triangles.iter().map(|t| u32::from(m.positions[t[0] as usize].x > 0.0)).collect();
        m.set_groups(groups);
        assert!(m.mask_group_borders() > 0);
        for v in 0..m.vertex_count() {
            if m.positions[v].x.abs() > 0.4 {
                assert_eq!(m.mask[v], 0.0, "{} is inside one group", m.positions[v]);
            }
        }
        let masked: Vec<usize> = (0..m.vertex_count()).filter(|&v| m.mask[v] == 1.0).collect();
        assert!(masked.iter().all(|&v| m.positions[v].x.abs() < 0.4));
        // Hiding one group leaves no group border among what's visible.
        let hidden = m.groups().iter().map(|&g| g == 1).collect();
        m.set_hidden(hidden);
        assert_eq!(m.mask_group_borders(), 0);
    }

    #[test]
    fn curvature_masks() {
        // A sphere with one vertex pushed in: the dent is a cavity, the rest is convex.
        let mut m = primitives::icosphere(3, 1.0);
        let dent = 0;
        m.positions[dent] *= 0.8;
        m.refresh_all();
        m.mask_by_curvature(true);
        assert!(m.mask[dent] > 0.9, "dent should be masked as a cavity: {}", m.mask[dent]);
        let far = (0..m.vertex_count())
            .max_by(|&a, &b| {
                m.positions[a].distance(m.positions[dent]).total_cmp(&m.positions[b].distance(m.positions[dent]))
            })
            .unwrap();
        assert!(m.mask[far] < 0.1);
        m.mask_by_curvature(false);
        assert!(m.mask[dent] < 0.1, "dent is not a peak");
    }

    #[test]
    fn group_mask_and_visibility_growth() {
        let mut m = primitives::icosphere(3, 1.0);
        let groups = m.triangles.iter().map(|t| u32::from(m.positions[t[0] as usize].x > 0.0)).collect();
        m.set_groups(groups);
        m.mask_group(1);
        assert!(m.positions.iter().zip(&m.mask).all(|(p, &k)| p.x <= 0.0 || k == 1.0 || p.x.abs() < 0.2));
        m.isolate_group(1);
        let visible = |m: &Mesh| m.hidden().iter().filter(|&&h| !h).count();
        let v0 = visible(&m);
        m.grow_visible(true);
        assert!(visible(&m) > v0);
        m.grow_visible(false);
        m.grow_visible(false);
        assert!(visible(&m) < v0);
        // Masking skips hidden vertices.
        let hidden_vertex = (0..m.vertex_count() as u32).find(|&v| m.is_vertex_hidden(v)).unwrap();
        let before = m.mask[hidden_vertex as usize];
        m.mask_by_curvature(true);
        assert_eq!(m.mask[hidden_vertex as usize], before);
    }

    #[test]
    fn join_keeps_every_part_and_their_groups_apart() {
        let a = primitives::icosphere(1, 1.0).to_data();
        let mut b = primitives::cube(1, 0.5).to_data();
        b.groups = vec![0; b.triangles.len()];
        b.groups[0] = 3;
        b.color = vec![Vec3::X; b.positions.len()];
        b.mask = vec![1.0; b.positions.len()];
        let j = MeshData::join(&[a.clone(), b.clone()]);
        assert_eq!(j.positions.len(), a.positions.len() + b.positions.len());
        assert_eq!(j.triangles.len(), a.triangles.len() + b.triangles.len());
        assert_eq!(j.triangles[a.triangles.len()], b.triangles[0].map(|v| v + a.positions.len() as u32));
        // Groups: the sphere's stay, the cube's move up past them.
        let top_a = a.groups.iter().copied().max().unwrap_or(0);
        let (ga, gb) = j.groups.split_at(a.triangles.len());
        assert!(ga.iter().all(|&g| g <= top_a));
        assert!(gb.iter().all(|&g| g > top_a));
        assert_eq!(gb[0] - gb[1], 3, "the cube's own groups stay distinct");
        // Paint and mask come along; the unpainted sphere is white.
        assert_eq!(j.color.len(), j.positions.len());
        assert!(j.color[..a.positions.len()].iter().all(|&c| c == WHITE));
        assert!(j.color[a.positions.len()..].iter().all(|&c| c == Vec3::X));
        assert_eq!(j.mask[a.positions.len()..].iter().sum::<f32>(), b.positions.len() as f32);
        assert_eq!(Mesh::from_data(j).triangle_count(), a.triangles.len() + b.triangles.len());
    }

    #[test]
    fn masked_faces_cut_through_the_middle_of_a_soft_mask() {
        let mut d = primitives::icosphere(2, 1.0).to_data();
        d.mask = d.positions.iter().map(|p| (p.x * 2.0 + 0.5).clamp(0.0, 1.0)).collect();
        let m = Mesh::from_data(d);
        let masked = m.masked_faces();
        for (t, &on) in m.triangles.iter().zip(&masked) {
            let x = t.iter().map(|&v| m.positions[v as usize].x).sum::<f32>() / 3.0;
            if x > 0.2 {
                assert!(on);
            }
            if x < -0.2 {
                assert!(!on);
            }
        }
        assert!(masked.iter().any(|&b| b) && masked.iter().any(|&b| !b));
    }

    #[test]
    fn extract_and_split_keep_attributes() {
        // Two separate spheres in one mesh.
        let a = primitives::icosphere(2, 1.0).to_data();
        let mut data = a.clone();
        let n = a.positions.len() as u32;
        data.positions.extend(a.positions.iter().map(|p| *p + Vec3::X * 5.0));
        data.triangles.extend(a.triangles.iter().map(|t| t.map(|v| v + n)));
        data.mask = vec![0.0; data.positions.len()];
        data.mask[0] = 1.0;
        // Paint the second sphere red.
        data.color = (0..data.positions.len()).map(|v| if v as u32 >= n { Vec3::X } else { WHITE }).collect();
        let m = Mesh::from_data(data);
        let islands = m.island_ids();
        let parts = m.split_by(&islands);
        assert_eq!(parts.len(), 2);
        for (_, d) in &parts {
            assert_eq!(d.triangles.len(), a.triangles.len());
            assert_eq!(d.positions.len(), a.positions.len(), "unused vertices dropped");
            assert!(d.triangles.iter().flatten().all(|&v| (v as usize) < d.positions.len()));
        }
        let masked: f32 = parts.iter().map(|(_, d)| d.mask.iter().sum::<f32>()).sum();
        assert_eq!(masked, 1.0, "mask carried to the right part");
        let red: Vec<bool> = parts.iter().map(|(_, d)| d.color.iter().all(|&c| c == Vec3::X)).collect();
        assert_eq!(red.iter().filter(|&&r| r).count(), 1, "paint carried to the right part");
        assert!(parts.iter().all(|(_, d)| d.color.len() == d.positions.len()));
        let interleaved: Vec<_> = (0..m.triangle_count()).map(|face| (face % 2) as u32).collect();
        for (key, part) in m.split_by(&interleaved) {
            assert_eq!(part, m.extract(|face| interleaved[face] == key));
        }
        assert!(m.extract(|_| false).triangles.is_empty());
    }

    #[test]
    fn bounds_grow_during_strokes_and_tighten_after() {
        let mut m = primitives::icosphere(5, 1.0);
        let exact: Vec<Aabb> = m.chunks.iter().map(|c| c.aabb).collect();
        // Pull a patch far out, then back: grown bounds stay large but valid.
        let patch: Vec<u32> = (0..m.vertex_count() as u32).filter(|&v| m.positions[v as usize].z > 0.95).collect();
        for &v in &patch {
            m.positions[v as usize] *= 2.0;
        }
        m.update_after_move(&patch);
        for &v in &patch {
            m.positions[v as usize] *= 0.5;
        }
        m.update_after_move(&patch);
        for (ci, c) in m.chunks.iter().enumerate() {
            for t in c.triangles.clone() {
                for v in m.triangles[t as usize] {
                    assert!(c.aabb.contains(m.positions[v as usize]), "chunk {ci} must contain its corners");
                }
            }
        }
        let grown = m.chunks.iter().zip(&exact).any(|(c, e)| c.aabb.max.z > e.max.z + 0.5);
        assert!(grown, "bounds were grown, not refit, during the stroke");
        m.tighten_bounds();
        for (c, e) in m.chunks.iter().zip(&exact) {
            assert!((c.aabb.min - e.min).length() < 1e-5 && (c.aabb.max - e.max).length() < 1e-5);
        }
    }

    #[test]
    fn polygon_neighbors_omit_ngon_diagonals() {
        let positions = (0..5)
            .map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 5.0;
                Vec3::new(angle.cos(), angle.sin(), 0.0)
            })
            .collect();
        let mesh = Mesh::new(positions, vec![[0, 1, 2], [0, 2, 3], [0, 3, 4]]);
        let vertex = |source| mesh.source_vertices().iter().position(|&v| v == source).unwrap() as u32;
        let corner = vertex(0);
        assert_eq!(mesh.polygon_neighbors(corner).len(), 4, "unmarked triangles keep their edges");
        mesh.set_quad_diagonals(Default::default());
        mesh.set_ngon_edges([2, 3].map(|v| [corner.min(vertex(v)), corner.max(vertex(v))]).into_iter().collect());
        let mut neighbors = [vertex(1), vertex(4)];
        neighbors.sort_unstable();
        assert_eq!(&*mesh.polygon_neighbors(corner), &neighbors);
    }

    #[test]
    fn triangle_chunk_matches_chunk_triangles() {
        let m = primitives::icosphere(5, 1.0);
        assert!(m.chunks.len() > 1);
        for (ci, chunk) in m.chunks.iter().enumerate() {
            for t in chunk.triangles.clone() {
                assert_eq!(m.triangle_chunk(t), ci as u32);
            }
        }
    }

    #[test]
    fn update_after_move_marks_dirty_and_refits() {
        let mut m = primitives::icosphere(5, 1.0);
        m.take_dirty();
        let v = 0u32;
        m.positions[v as usize] *= 3.0;
        m.update_after_move(&[v]);
        let dirty = m.take_dirty();
        assert!(dirty.contains(&m.vertex_chunk(v)));
        assert!(m.bounds().max.length() > 2.0 || m.bounds().min.length() > 2.0);
    }

    #[test]
    fn update_after_move_parallel_and_serial_equivalence() {
        let mut m = primitives::icosphere(6, 1.0);
        let vcount = m.vertex_count() as u32;

        for round in 0..6 {
            let count = match round % 3 {
                0 => 300,
                1 => 3_000,
                _ => 20_000,
            };
            let step = (vcount / count).max(1);
            let moved: Vec<u32> = (0..vcount).step_by(step as usize).take(count as usize).collect();

            for &v in &moved {
                m.positions[v as usize] += Vec3::new(0.01, 0.02, -0.01) * ((round + 1) as f32);
            }
            m.take_dirty();
            m.update_after_move(&moved);

            let dirty = m.take_dirty();
            let mut ref_mesh = m.clone();
            ref_mesh.recompute_all_normals();
            for &v in &moved {
                assert!(dirty.contains(&m.vertex_chunk(v)));
                for t in m.vertex_triangles(v) {
                    for &neighbor in &m.triangles[t as usize] {
                        assert!(dirty.contains(&m.vertex_chunk(neighbor)));
                    }
                }
            }
            for v in 0..vcount {
                let diff = (m.normals[v as usize] - ref_mesh.normals[v as usize]).length();
                assert!(diff < 1e-4, "normal mismatch at vertex {v} in round {round}: diff {diff}");
            }

            for (ci, c) in m.chunks.iter().enumerate() {
                for t in c.triangles.clone() {
                    for v in m.triangles[t as usize] {
                        assert!(c.aabb.contains(m.positions[v as usize]), "chunk {ci} must contain vertex {v}");
                    }
                }
            }
        }
    }

    #[test]
    fn cloned_mesh_updates_independently() {
        let mut m1 = primitives::icosphere(4, 1.0);
        let mut m2 = m1.clone();

        m1.positions[0] *= 2.0;
        m1.update_after_move(&[0]);

        assert_ne!(m1.normals[0], m2.normals[0]);
        m2.positions[0] *= 3.0;
        m2.update_after_move(&[0]);

        assert_ne!(m1.positions[0], m2.positions[0]);
        assert_ne!(m1.normals[0], m2.normals[0]);
    }

    #[test]
    fn test_duplicate_unmasked() {
        let m = primitives::cube(2, 1.0);
        let orig_tris = m.triangle_count();
        let orig_verts = m.vertex_count();

        // When unmasked, duplicating doubles the triangle count
        let dup = m.duplicate_unmasked().expect("should duplicate unmasked cube");
        assert_eq!(dup.triangle_count(), orig_tris * 2);
        assert_eq!(dup.vertex_count(), orig_verts * 2);

        // Original vertices are now masked (1.0), duplicate vertices are unmasked (0.0)
        let unmasked = dup.mask.iter().filter(|&&w| w < 0.01).count();
        let masked = dup.mask.iter().filter(|&&w| w > 0.99).count();
        assert_eq!(unmasked, orig_verts);
        assert_eq!(masked, orig_verts);

        // Duplicated triangles have a distinct face group
        let groups: std::collections::HashSet<u32> = dup.groups().iter().copied().collect();
        assert!(groups.len() >= 2);

        // Fully masked mesh returns None
        let mut fully_masked = m.clone();
        fully_masked.mask.fill(1.0);
        assert!(fully_masked.duplicate_unmasked().is_none());
    }

    #[test]
    fn test_insert_mesh() {
        let base = primitives::cube(2, 2.0);
        let prim = primitives::cone(8, 0.5, 1.0);
        let transform = glam::Affine3A::from_scale_rotation_translation(
            Vec3::splat(1.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, 1.0, 0.0),
        );
        let combined = base.insert_mesh(&prim, transform);
        assert_eq!(combined.vertex_count(), base.vertex_count() + prim.vertex_count());
        assert_eq!(combined.triangle_count(), base.triangle_count() + prim.triangle_count());

        // Pre-existing vertices masked (1.0), new vertices unmasked (0.0)
        let masked = combined.mask.iter().filter(|&&m| m > 0.99).count();
        let unmasked = combined.mask.iter().filter(|&&m| m < 0.01).count();
        assert_eq!(masked, base.vertex_count());
        assert_eq!(unmasked, prim.vertex_count());

        // Groups should have at least 2 distinct IDs
        let groups: std::collections::HashSet<u32> = combined.groups().iter().copied().collect();
        assert!(groups.len() >= 2);
    }

    #[test]
    fn test_clip_plane() {
        let mut m = primitives::cube(2, 2.0); // cube spanning [-1, 1] in x, y, z
        let orig_verts = m.vertex_count();
        let orig_tris = m.triangle_count();

        // Clip along Y = 0 facing +Y (so y < 0 is clamped onto y = 0)
        let moved = m.clip_plane(Vec3::ZERO, Vec3::Y);
        assert!(!moved.is_empty(), "some vertices moved");
        assert_eq!(m.vertex_count(), orig_verts, "vertex count unchanged");
        assert_eq!(m.triangle_count(), orig_tris, "triangle count unchanged");

        // No vertex should have y < -1e-5
        for p in &m.positions {
            assert!(p.y >= -1e-5, "vertex below plane: {p}");
        }
    }

    #[test]
    fn test_slice_plane() {
        let m = primitives::cube(2, 2.0);
        // Slice along Y = 0 facing +Y
        let sliced = m.slice_plane(Vec3::ZERO, Vec3::Y);
        assert!(sliced.triangle_count() > m.triangle_count(), "bisected triangles created");

        let groups: std::collections::HashSet<u32> = sliced.groups().iter().copied().collect();
        assert!(groups.len() >= 2, "at least 2 face groups created");
    }

    #[test]
    fn test_trim_plane() {
        let m = primitives::cube(2, 2.0);
        // Trim along Y = 0 facing +Y (negative side y < 0 is cut away and capped)
        let trimmed = m.trim_plane(Vec3::ZERO, Vec3::Y);
        assert!(trimmed.triangle_count() > 0, "trimmed mesh has triangles");

        // All vertices must have y >= -1e-5
        for p in &trimmed.positions {
            assert!(p.y >= -1e-5, "vertex below cut plane: {p}");
        }

        // Capped mesh should be closed: V - E + F = 2
        let f = trimmed.triangle_count() as i64;
        let e = f * 3 / 2;
        assert_eq!(trimmed.vertex_count() as i64 - e + f, 2, "trimmed capped mesh is a closed genus-0 manifold");
    }

    #[test]
    fn test_clean_degenerate_triangles() {
        let mut data = primitives::cube(1, 1.0).to_data();
        let orig_tris = data.triangles.len();
        // Add a zero-area triangle (collinear)
        let v0 = data.positions.len() as u32;
        data.positions.push(Vec3::new(10.0, 0.0, 0.0));
        data.positions.push(Vec3::new(11.0, 0.0, 0.0));
        data.positions.push(Vec3::new(12.0, 0.0, 0.0));
        data.triangles.push([v0, v0 + 1, v0 + 2]);
        if !data.groups.is_empty() {
            data.groups.push(0);
        }
        let mut m = Mesh::from_data(data);
        assert_eq!(m.triangle_count(), orig_tris + 1);

        let removed = m.clean_degenerate_triangles();
        assert_eq!(removed, 1);
        assert_eq!(m.triangle_count(), orig_tris);
    }
}
