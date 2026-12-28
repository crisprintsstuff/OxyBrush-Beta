//! Voxel remeshing: rebuild a mesh (or the union of several meshes) as a
//! clean, uniformly dense surface.
//!
//! 1. Narrow-band unsigned distance to the nearest triangle on a regular grid
//!    (triangles rasterize in parallel into an atomic grid; each cell keeps
//!    the nearest distance and triangle id, packed into one `u64`).
//! 2. Sign: band cells use the nearest triangle's normal; a flood fill from
//!    the grid border marks the outside, so everything enclosed is inside.
//!    Surfaces with holes have them patched first (see `patched`). With [`RemeshOptions::shell`], the signed distance is folded
//!    into a wall of the chosen thickness and side instead of being filled.
//!    Where parts of one mesh overlap (a primitive added into a piece, two
//!    pieces joined, a fold sculpted through the model), voxels next to the
//!    triangles buried inside the solid are signed by winding number
//!    instead ([`crate::winding`]): the buried surface used to count as a
//!    boundary, which left holes and thin walls. So are voxels next to
//!    triangles facing into an inside-out pocket (winding -1), where skin
//!    folded back through itself (a rigged toe bent down, a crease) or the
//!    whole mesh faces inward: there the normals point the wrong way.
//! 3. Surface nets extract the zero level set as quads, split into triangles.

use glam::{UVec3, Vec3};
use oxy_mesh::{Aabb, Mesh};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The seam blend [`boolean_union`] and friends use, in voxels: enough
/// to take the sawtooth off the crease, small enough to keep it crisp.
pub const DEFAULT_BOOLEAN_BLEND: f32 = 2.0;

/// Largest supported resolution for dense regular grid mode.
pub const MAX_RESOLUTION: u32 = 320;

/// Largest supported resolution for sparse ordered Boolean stacks.
pub const MAX_BOOLEAN_STACK_RESOLUTION: u32 = 512;

/// Volumetric engine used for remeshing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemeshEngine {
    /// Hierarchical sparse OpenVDB-style level set remesher (sparse leaf tree, low memory, scales past 1024).
    #[default]
    Vdb,
    /// Dense regular grid narrow-band remesher (legacy, capped at MAX_RESOLUTION).
    RegularGrid,
}

impl RemeshEngine {
    /// Interactive rebuild budget, including requests with explicit spacing.
    pub fn max_resolution(self) -> u32 {
        match self {
            Self::Vdb => 1024,
            Self::RegularGrid => MAX_RESOLUTION,
        }
    }

    pub fn min_voxel_size(self) -> f32 {
        match self {
            Self::Vdb => 1e-5,
            Self::RegularGrid => 1e-6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemeshOptions {
    /// Voxels along the longest bounding-box axis.
    pub resolution: u32,
    /// Laplacian relaxation passes on the result.
    pub smooth_passes: u32,
    /// Adaptivity factor (0.0 = uniform grid; >0.0 simplifies flat regions).
    pub adaptivity: f32,
    /// Which volumetric engine to use.
    pub engine: RemeshEngine,
    /// Make a wall of this thickness around the surface instead of filling
    /// it (None: closed surfaces are filled, holes closed).
    pub shell: Option<Shell>,
    /// Preserve volume: compensate for discretization and smoothing shrinkage
    /// so the remeshed model maintains its original enclosed volume and silhouette.
    pub preserve_volume: bool,
}

impl Default for RemeshOptions {
    fn default() -> Self {
        Self {
            resolution: 128,
            smooth_passes: 1,
            adaptivity: 0.0,
            engine: RemeshEngine::Vdb,
            shell: None,
            preserve_volume: false,
        }
    }
}

/// A wall around the surface, for a remesh that makes a shell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shell {
    /// Wall thickness, in scene units.
    pub thickness: f32,
    pub side: ShellSide,
}

/// Which side of the surface the shell's wall goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellSide {
    /// Out from the surface (it stays the inside of the wall).
    Outward,
    /// Half on each side.
    #[default]
    Both,
    /// In from the surface (it stays the outside of the wall: a hollowed model).
    Inward,
}

impl ShellSide {
    pub const ALL: [ShellSide; 3] = [ShellSide::Outward, ShellSide::Both, ShellSide::Inward];

    pub fn label(self) -> &'static str {
        match self {
            ShellSide::Outward => "Outward",
            ShellSide::Both => "Both sides",
            ShellSide::Inward => "Inward",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ShellSide::Outward => "outward",
            ShellSide::Both => "both",
            ShellSide::Inward => "inward",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == k)
    }

    /// The shell's signed distance, from the surface's signed distance `d`
    /// (negative inside): negative in the wall.
    fn fold(self, d: f32, thickness: f32) -> f32 {
        match self {
            ShellSide::Outward => (-d).max(d - thickness),
            ShellSide::Both => d.abs() - thickness * 0.5,
            ShellSide::Inward => d.max(-d - thickness),
        }
    }
}

/// Options specifically for sparse VDB remeshing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VdbRemeshOptions {
    /// Voxel size in world units (if specified, overrides resolution).
    pub voxel_size: Option<f32>,
    /// Voxels along longest axis (used if voxel_size is None).
    pub resolution: u32,
    /// Adaptivity factor in [0.0, 1.0].
    pub adaptivity: f32,
    /// Laplacian relaxation passes.
    pub smooth_passes: u32,
    /// Surface offset dilation (>0) or erosion (<0).
    pub offset: f32,
    /// See [`RemeshOptions::shell`].
    pub shell: Option<Shell>,
    /// See [`RemeshOptions::preserve_volume`].
    pub preserve_volume: bool,
}

impl Default for VdbRemeshOptions {
    fn default() -> Self {
        Self {
            voxel_size: None,
            resolution: 128,
            adaptivity: 0.0,
            smooth_passes: 1,
            offset: 0.0,
            shell: None,
            preserve_volume: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemeshError {
    Empty,
    NoSurface,
    /// Nothing to fill: an open sheet, with Shell off.
    NotClosed,
    BooleanRasterBudget,
    /// Explicit spacing is invalid or would exceed the interactive grid budget.
    VoxelSize {
        max_resolution: u32,
    },
}

impl std::fmt::Display for RemeshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemeshError::Empty => write!(f, "nothing to remesh"),
            RemeshError::NoSurface => write!(f, "remesh produced no surface (try a higher resolution)"),
            RemeshError::NotClosed => {
                write!(f, "this surface doesn't enclose anything to fill: turn on Shell to give it a thickness")
            }
            RemeshError::VoxelSize { max_resolution } => {
                write!(f, "Voxel spacing needs 8–{max_resolution} cells across. Adjust Resolution or use Fit to piece.")
            }
            RemeshError::BooleanRasterBudget => {
                write!(f, "This Boolean exceeds the raster budget. Choose a lower bake resolution.")
            }
        }
    }
}

impl std::error::Error for RemeshError {}

pub(crate) struct Grid {
    pub(crate) origin: Vec3,
    pub(crate) h: f32,
    pub(crate) dims: UVec3,
}

impl Grid {
    pub(crate) fn index(&self, i: u32, j: u32, k: u32) -> usize {
        (i as usize) + self.dims.x as usize * (j as usize + self.dims.y as usize * k as usize)
    }

    pub(crate) fn point(&self, i: u32, j: u32, k: u32) -> Vec3 {
        self.origin + Vec3::new(i as f32, j as f32, k as f32) * self.h
    }

    pub(crate) fn len(&self) -> usize {
        self.dims.x as usize * self.dims.y as usize * self.dims.z as usize
    }
}

/// Remesh the union of `meshes`. Hidden triangles are included; masks and
/// face groups are reset.
/// Vertex color, mask and face groups carry over from `meshes` (see
/// [`crate::transfer_attributes`]).
pub fn voxel_remesh(meshes: &[&Mesh], opts: RemeshOptions) -> Result<Mesh, RemeshError> {
    let mut out = voxel_remesh_geometry(meshes, opts)?;
    crate::transfer_attributes(meshes, &mut out);
    Ok(out)
}

impl RemeshOptions {
    /// Validate before allocating a grid. Never silently rescale a fixed pitch.
    pub fn check_voxel_size(self, extent: f32, size: f32) -> Result<(), RemeshError> {
        let max = self.engine.max_resolution();
        let cells = extent / size;
        // Allow small rounding errors at the two inclusive limits.
        if !size.is_finite()
            || size < self.engine.min_voxel_size()
            || !(8.0 - 1e-5..=max as f32 + 0.001).contains(&cells)
        {
            return Err(RemeshError::VoxelSize { max_resolution: max });
        }
        Ok(())
    }
}

/// As [`voxel_remesh`], with a fixed voxel edge length in model units
/// instead of a resolution relative to the input bounds.
pub fn voxel_remesh_at_size(meshes: &[&Mesh], opts: RemeshOptions, size: f32) -> Result<Mesh, RemeshError> {
    let bounds = meshes.iter().fold(Aabb::EMPTY, |a, m| a.union(&m.bounds()));
    if bounds.is_empty() {
        return Err(RemeshError::Empty);
    }
    opts.check_voxel_size(bounds.extent().max_element(), size)?;
    let mut out = rebuild_geometry(meshes, opts, Some(size))?;
    crate::transfer_attributes(meshes, &mut out);
    Ok(out)
}

/// Rebuild just the geometry for callers that still need to process the result.
pub(crate) fn voxel_remesh_geometry(meshes: &[&Mesh], opts: RemeshOptions) -> Result<Mesh, RemeshError> {
    rebuild_geometry(meshes, opts, None)
}

fn rebuild_geometry(meshes: &[&Mesh], opts: RemeshOptions, voxel_size: Option<f32>) -> Result<Mesh, RemeshError> {
    let copies = patched(meshes, opts.shell)?;
    let filled: Vec<&Mesh> = meshes.iter().zip(&copies).map(|(m, c)| c.as_ref().unwrap_or(m)).collect();
    match opts.engine {
        RemeshEngine::Vdb => vdb_remesh(
            &filled,
            VdbRemeshOptions {
                voxel_size,
                resolution: opts.resolution,
                adaptivity: opts.adaptivity,
                smooth_passes: opts.smooth_passes,
                offset: 0.0,
                shell: opts.shell,
                preserve_volume: opts.preserve_volume,
            },
        ),
        RemeshEngine::RegularGrid => regular_grid_with_size(&filled, opts, voxel_size),
    }
}

/// Calls `f` with the sign override for one mesh.
///
/// Why: the sign of a voxel comes from its nearest triangle. Where parts of
/// one mesh overlap (two spheres joined into one piece, a primitive added
/// with the Insert brush, a fold sculpted through the model), the triangles
/// buried inside the solid are nearest to voxels inside it and mark them
/// "outside", so the remesh got inner walls, holes and thin shells (issue
/// #174). The same goes for triangles facing into a pocket where the winding
/// number is -1: skin that folded back through itself, as under a rigged
/// toe bent down (a posed game character's feet tore apart), or a mesh
/// with flipped normals. Inside is where the winding number is 1 or more,
/// or -1 or less.
/// Those triangles, and two rings of triangles around them (which reach
/// across the lines where the surface crosses itself), get their side from
/// the winding number instead ([`crate::winding`]). `None` when nothing is
/// buried, which costs one winding query per 8 triangles.
fn with_sign_override<R>(positions: &[Vec3], triangles: &[[u32; 3]], f: impl FnOnce(&oxy_vdb::Signing) -> R) -> R {
    let winding = crate::winding::Winding::new(positions, triangles);
    let buried = winding.buried();
    if !buried.contains(&true) {
        return f(&oxy_vdb::Signing { thin_wall_if_open: false, ..Default::default() });
    }
    let suspect = crate::winding::grow_triangles(triangles, &buried, 2);
    let inside = |p: Vec3| winding.at(p).abs() > 0.5;
    f(&oxy_vdb::Signing {
        sign: Some(oxy_vdb::SignOverride { suspect: &suspect, inside: &inside }),
        thin_wall_if_open: false,
    })
}

/// Without a shell, a mesh with holes has them patched first (as Mesh >
/// Close holes does), on a copy: a fill from outside would leak in through
/// them and leave only a thin wall around the surface. A surface that
/// encloses nothing (a sheet; see [`crate::winding::Winding::encloses`])
/// can't be filled.
///
/// RETURNS: per mesh, its patched copy (None: use it as it is).
fn patched(meshes: &[&Mesh], shell: Option<Shell>) -> Result<Vec<Option<Mesh>>, RemeshError> {
    meshes
        .iter()
        .map(|m| {
            if shell.is_some() || m.triangle_count() == 0 || !is_open(&m.triangles) {
                return Ok(None);
            }
            if !crate::winding::Winding::new(&m.positions, &m.triangles).encloses() {
                return Err(RemeshError::NotClosed);
            }
            let mut data = m.to_data();
            oxy_mesh::topo::close_holes(&mut data);
            Ok(Some(Mesh::from_data(data)))
        })
        .collect()
}

/// Whether the mesh has holes (or is an open surface): some edge belongs to
/// one triangle only. Edges are packed into `u64`s and sorted in parallel,
/// which is several times faster than a hash map on a million triangles.
fn is_open(triangles: &[[u32; 3]]) -> bool {
    let mut edges: Vec<u64> = triangles
        .par_iter()
        .flat_map_iter(|t| {
            (0..3).map(move |i| {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                ((a.min(b) as u64) << 32) | a.max(b) as u64
            })
        })
        .collect();
    edges.par_sort_unstable();
    let n = edges.len();
    (0..n).into_par_iter().any(|i| {
        let e = edges[i];
        (i == 0 || edges[i - 1] != e) && (i + 1 == n || edges[i + 1] != e)
    })
}

/// Fold a solid's level set into a shell of `shell`'s thickness and side.
fn fold_shell(grid: &mut oxy_vdb::VdbFloatGrid, shell: Shell) {
    let bg = grid.background;
    grid.leaves.par_iter_mut().for_each(|(_, leaf)| {
        for o in 0..oxy_vdb::LEAF_VOXELS {
            let v = shell.side.fold(leaf.values[o], shell.thickness).clamp(-bg, bg);
            leaf.values[o] = v;
            if v.abs() < bg {
                leaf.mask.set_on(o);
            }
        }
    });
}

/// The union of `meshes` as one narrow-band level set. Without a shell,
/// open meshes have their holes closed; with one, the band is wide enough
/// for the wall.
pub(crate) fn union_level_set(
    meshes: &[&Mesh],
    h: f32,
    shell: Option<Shell>,
) -> Result<oxy_vdb::VdbFloatGrid, RemeshError> {
    union_level_set_band(meshes, h, shell, 3.5)
}

/// [`union_level_set`] with a band at least `min_half_width` voxels wide.
fn union_level_set_band(
    meshes: &[&Mesh],
    h: f32,
    shell: Option<Shell>,
    min_half_width: f32,
) -> Result<oxy_vdb::VdbFloatGrid, RemeshError> {
    let half_width = shell.map_or(3.5, |s| (s.thickness / h + 3.0).max(3.5)).max(min_half_width);
    let mut combined: Option<oxy_vdb::VdbFloatGrid> = None;
    for m in meshes {
        let (positions, triangles) = (&m.positions, &m.triangles);
        if triangles.is_empty() {
            continue;
        }
        let grid = with_sign_override(positions, triangles, |signing| {
            oxy_vdb::mesh_to_level_set_signed(
                positions,
                triangles,
                oxy_vdb::MeshToVolumeOptions { voxel_size: h, half_width },
                signing,
            )
        });
        match &mut combined {
            Some(target) => oxy_vdb::csg_union(target, &grid),
            None => combined = Some(grid),
        }
    }
    combined.ok_or(RemeshError::Empty)
}

/// Sparse OpenVDB-style hierarchical voxel remeshing.
pub fn vdb_remesh(meshes: &[&Mesh], opts: VdbRemeshOptions) -> Result<Mesh, RemeshError> {
    let bounds = meshes.iter().fold(Aabb::EMPTY, |a, m| a.union(&m.bounds()));
    if bounds.is_empty() || meshes.iter().all(|m| m.triangle_count() == 0) {
        return Err(RemeshError::Empty);
    }

    let h = opts.voxel_size.unwrap_or_else(|| {
        let res = opts.resolution.clamp(8, 2048);
        (bounds.extent().max_element() / res as f32).max(1e-5)
    });

    let mut grid = union_level_set(meshes, h, opts.shell)?;
    match opts.shell {
        Some(shell) => fold_shell(&mut grid, Shell { thickness: shell.thickness.max(h * 0.5), ..shell }),
        None => {
            let filled = grid
                .leaves
                .par_iter()
                .any(|(_, leaf)| (0..oxy_vdb::LEAF_VOXELS).any(|o| leaf.mask.is_set(o) && leaf.values[o] < 0.0));
            if !filled {
                return Err(RemeshError::NotClosed);
            }
        }
    }

    if opts.offset.abs() > 1e-5 {
        oxy_vdb::offset(&mut grid, opts.offset);
    }

    let mut mesh = oxy_vdb::volume_to_mesh(
        &grid,
        oxy_vdb::VolumeToMeshOptions { isovalue: 0.0, adaptivity: 0.0, smooth_passes: opts.smooth_passes },
    )
    .ok_or(RemeshError::NoSurface)?;

    if opts.preserve_volume && opts.shell.is_none() {
        mesh.refresh_all();
        // 1. Project vertices to level set zero crossing
        mesh.positions.par_iter_mut().zip(&mesh.normals).for_each(|(p, n)| {
            let d = grid.eval_trilinear(*p);
            *p -= *n * d;
        });
        mesh.refresh_all();

        // 2. Volume-calibrated normal adjustment for discretization chord loss
        let target_vol: f32 = meshes.iter().map(|m| m.signed_volume()).sum();
        if target_vol > 0.0 {
            restore_volume(&mut mesh, target_vol, 0.5 * h);
        }
    }

    if opts.adaptivity > 0.0 {
        let decimate_ratio = (1.0 - opts.adaptivity * 0.7).clamp(0.2, 0.99);
        let target_tris = ((mesh.triangle_count() as f32 * decimate_ratio) as usize).max(4);
        mesh = crate::decimate(&mesh, target_tris);
    }

    Ok(mesh)
}

/// CSG volumetric Boolean operation between two meshes (Union, Difference,
/// Intersection), with the seam rounded over `blend` voxels (0: a sharp
/// crease, which the voxels can only follow as a sawtooth; see
/// [`oxy_vdb::csg_operation_blended`]).
pub fn boolean_mesh(
    target: &Mesh,
    tool: &Mesh,
    op: oxy_vdb::BooleanOp,
    voxel_size: Option<f32>,
    blend: f32,
) -> Result<Mesh, RemeshError> {
    if target.triangle_count() == 0 || tool.triangle_count() == 0 {
        return Err(RemeshError::Empty);
    }

    let h = voxel_size.unwrap_or_else(|| {
        let extent = target.bounds().union(&tool.bounds()).extent();
        (extent.max_element() / 128.0).max(1e-5)
    });

    // The band must reach past the fillet, or its values are clamped.
    let blend = blend.max(0.0);
    // It also tells how far each result vertex is from either input, out
    // to past where `keep_away_from_seam` hands over.
    let band = blend + 3.5;
    let target_grid = union_level_set_band(&[target], h, None, band)?;
    let tool_grid = union_level_set_band(&[tool], h, None, band)?;
    finish_boolean_pair([target, tool], [&target_grid, &tool_grid], op, h, blend)
}

fn finish_boolean_pair(
    meshes: [&Mesh; 2],
    fields: [&oxy_vdb::VdbFloatGrid; 2],
    op: oxy_vdb::BooleanOp,
    h: f32,
    blend: f32,
) -> Result<Mesh, RemeshError> {
    let mut combined = fields[0].clone();
    oxy_vdb::csg_operation_blended(&mut combined, fields[1], op, blend * h);
    let mut mesh = contour_boolean(&combined)?;
    keep_away_from_seam(&mut mesh, meshes, fields, h, blend);
    crate::transfer_attributes(&meshes, &mut mesh);
    Ok(mesh)
}

/// Evaluate an ordered stack once. Use [`BooleanStackCache`] for repeated previews.
pub fn boolean_stack(
    base: &Mesh,
    operations: &[(&Mesh, oxy_vdb::BooleanOp)],
    resolution: u32,
) -> Result<Mesh, RemeshError> {
    if operations.is_empty() {
        return Err(RemeshError::Empty);
    }
    let h = stack_spacing(base, operations.iter().map(|&(mesh, _)| mesh), resolution);
    for mesh in std::iter::once(base).chain(operations.iter().map(|&(mesh, _)| mesh)) {
        check_boolean_raster_budget(mesh, h)?;
    }
    let input = |mesh| (std::ptr::from_ref(mesh), mesh);
    let operations: Vec<_> = operations.iter().map(|&(mesh, op)| (input(mesh), op)).collect();
    BooleanStackCache { budget: 0, ..BooleanStackCache::default() }.evaluate_at(input(base), &operations, h)
}

fn stack_spacing<'a>(base: &Mesh, tools: impl Iterator<Item = &'a Mesh>, resolution: u32) -> f32 {
    let bounds = tools.fold(base.bounds(), |bounds, mesh| bounds.union(&mesh.bounds()));
    (bounds.extent().max_element() / resolution.clamp(8, MAX_BOOLEAN_STACK_RESOLUTION) as f32).max(1e-5)
}

fn check_boolean_raster_budget(mesh: &Mesh, h: f32) -> Result<(), RemeshError> {
    // A long triangle can touch many leaves, even in a low-poly mesh. Bound
    // the triangle-to-leaf list before the rasterizer allocates it. Its two
    // cells of padding on each side and any leaf alignment fit this bound.
    const MAX_PAIRS: f32 = 8_000_000.0;
    let mut pairs = 0.0;
    for face in &mesh.triangles {
        let [a, b, c] = face.map(|v| mesh.positions[v as usize]);
        let extent = a.max(b).max(c) - a.min(b).min(c);
        let leaves = ((extent / h + Vec3::splat(4.0)) / oxy_vdb::LEAF_DIM as f32).ceil() + Vec3::ONE;
        pairs += leaves.element_product();
        if pairs > MAX_PAIRS {
            return Err(RemeshError::BooleanRasterBudget);
        }
    }
    Ok(())
}

const BOOLEAN_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Keep the last preview spacing within this factor of the requested spacing.
const PREVIEW_SPACING_RATIO: f32 = 1.125;

struct CachedBooleanField<K> {
    version: K,
    field: Arc<oxy_vdb::VdbFloatGrid>,
    bytes: usize,
}

/// Retains the individual operands' fields between evaluations on the same lattice.
/// Keys must identify both the operand and its geometry revision. The caller
/// owns the cache for one live preview, and changes the key if a mesh changes.
pub struct BooleanStackCache<K> {
    budget: usize,
    resolution: u32,
    voxel_size: f32,
    fields: Vec<CachedBooleanField<K>>,
}

impl<K> Default for BooleanStackCache<K> {
    fn default() -> Self {
        Self { budget: BOOLEAN_CACHE_BYTES, resolution: 0, voxel_size: 0.0, fields: Vec::new() }
    }
}

impl<K: Copy + Eq> BooleanStackCache<K> {
    fn field(&mut self, version: K, mesh: &Mesh) -> Result<Arc<oxy_vdb::VdbFloatGrid>, RemeshError> {
        if let Some(entry) = self.fields.iter().find(|entry| entry.version == version) {
            return Ok(Arc::clone(&entry.field));
        }
        let field = Arc::new(union_level_set(&[mesh], self.voxel_size, None)?);
        let bytes = std::mem::size_of::<oxy_vdb::VdbFloatGrid>()
            + field.leaves.capacity() * (std::mem::size_of::<(glam::IVec3, oxy_vdb::LeafNode)>() + 1)
            + field.leaf_count() * std::mem::size_of::<[f32; oxy_vdb::LEAF_VOXELS]>();
        if bytes + self.fields.iter().map(|entry| entry.bytes).sum::<usize>() <= self.budget {
            self.fields.push(CachedBooleanField { version, field: Arc::clone(&field), bytes });
        }
        Ok(field)
    }

    /// Evaluate a live preview. Keep the same spacing through small changes
    /// to the bounds so moving one operand usually only rasterizes that operand.
    pub fn evaluate(
        &mut self,
        base: (K, &Mesh),
        operations: &[((K, &Mesh), oxy_vdb::BooleanOp)],
        resolution: u32,
    ) -> Result<Mesh, RemeshError> {
        if operations.is_empty() {
            return Err(RemeshError::Empty);
        }
        let resolution = resolution.clamp(8, MAX_BOOLEAN_STACK_RESOLUTION);
        let requested = stack_spacing(base.1, operations.iter().map(|&((_, mesh), _)| mesh), resolution);
        let reusable = self.voxel_size / PREVIEW_SPACING_RATIO..=self.voxel_size * PREVIEW_SPACING_RATIO;
        // Fields share a world-space lattice. Sparse leaves can extend in
        // any direction without moving its origin or clipping to old bounds.
        let spacing =
            if self.resolution == resolution && reusable.contains(&requested) { self.voxel_size } else { requested };
        self.resolution = resolution;
        self.evaluate_at(base, operations, spacing)
    }

    /// Fold the operations in order and contour the final field once. A later
    /// Union can add geometry after an earlier intersection leaves no surface.
    fn evaluate_at(
        &mut self,
        (base_version, base): (K, &Mesh),
        operations: &[((K, &Mesh), oxy_vdb::BooleanOp)],
        h: f32,
    ) -> Result<Mesh, RemeshError> {
        if h != self.voxel_size {
            self.fields.clear();
            self.voxel_size = h;
        } else {
            self.fields.retain(|entry| {
                entry.version == base_version || operations.iter().any(|((version, _), _)| *version == entry.version)
            });
        }
        let base_field = self.field(base_version, base)?;
        if let [((version, tool), op)] = operations {
            let tool_field = self.field(*version, tool)?;
            return finish_boolean_pair([base, tool], [&base_field, &tool_field], *op, h, 0.0);
        }

        let mut grid = Arc::unwrap_or_clone(base_field);
        let mut sources = vec![base];
        for &((version, tool), op) in operations {
            let field = self.field(version, tool)?;
            oxy_vdb::csg_operation(&mut grid, &field, op);
            if !sources.iter().any(|&mesh| std::ptr::eq(mesh, tool)) {
                sources.push(tool);
            }
        }
        let mut mesh = contour_boolean(&grid)?;
        crate::transfer_attributes(&sources, &mut mesh);
        Ok(mesh)
    }
}

fn contour_boolean(grid: &oxy_vdb::VdbFloatGrid) -> Result<Mesh, RemeshError> {
    oxy_vdb::volume_to_mesh(grid, oxy_vdb::VolumeToMeshOptions { isovalue: 0.0, adaptivity: 0.0, smooth_passes: 1 })
        .ok_or(RemeshError::NoSurface)
}

/// Put the parts of a Boolean's result away from the new seam back where
/// they were: each vertex further than the fillet from one input moves
/// onto the other input's surface, along its own normal (so it can't
/// slide over its neighbours), by at most a voxel (the most the voxel
/// surface is off; a larger move means the closest point found isn't the
/// right one). Near the seam the voxel result stays, with a smooth
/// hand-over between.
///
/// Why: the result is rebuilt from voxels everywhere, and smoothing it
/// rounds concave spots out a little each time, so an earlier seam (or
/// any detail) blurred with every later Boolean (#285).
///
/// `inputs` are the two meshes and `fields` their distance grids (the
/// distance to each, out to their band).
fn keep_away_from_seam(mesh: &mut Mesh, inputs: [&Mesh; 2], fields: [&oxy_vdb::VdbFloatGrid; 2], h: f32, blend: f32) {
    let ([a], [b]) = ([inputs[0]], [inputs[1]]);
    let (sa, sb) = ([a], [b]);
    let projectors = [crate::SurfaceProjector::new(&sa), crate::SurfaceProjector::new(&sb)];
    // Fully kept beyond `far` from the other surface, untouched within `near`.
    let near = (blend + 1.0) * h;
    let far = (blend + 3.0) * h;
    let moved: Vec<Vec3> = mesh
        .positions
        .par_iter()
        .zip(mesh.normals.par_iter())
        .map(|(&p, &n)| {
            let (da, db) = (fields[0].eval_trilinear(p).abs(), fields[1].eval_trilinear(p).abs());
            let (own, other) = if da <= db { (0, db) } else { (1, da) };
            let t = ((other - near) / (far - near)).clamp(0.0, 1.0);
            if t <= 0.0 {
                return p;
            }
            let Some(q) = projectors[own].closest_point(p) else { return p };
            let w = t * t * (3.0 - 2.0 * t);
            let along = (q - p).dot(n);
            if along.abs() > h {
                return p;
            }
            p + n * (along * w)
        })
        .collect();
    mesh.positions = moved;
    mesh.refresh_all();
}

pub fn boolean_union(a: &Mesh, b: &Mesh) -> Result<Mesh, RemeshError> {
    boolean_mesh(a, b, oxy_vdb::BooleanOp::Union, None, DEFAULT_BOOLEAN_BLEND)
}

pub fn boolean_difference(target: &Mesh, tool: &Mesh) -> Result<Mesh, RemeshError> {
    boolean_mesh(target, tool, oxy_vdb::BooleanOp::Difference, None, DEFAULT_BOOLEAN_BLEND)
}

pub fn boolean_intersection(a: &Mesh, b: &Mesh) -> Result<Mesh, RemeshError> {
    boolean_mesh(a, b, oxy_vdb::BooleanOp::Intersection, None, DEFAULT_BOOLEAN_BLEND)
}

/// Dense regular-grid remesher (legacy narrow-band array).
pub fn regular_grid_remesh(meshes: &[&Mesh], opts: RemeshOptions) -> Result<Mesh, RemeshError> {
    regular_grid_with_size(meshes, opts, None)
}

fn regular_grid_with_size(meshes: &[&Mesh], opts: RemeshOptions, voxel_size: Option<f32>) -> Result<Mesh, RemeshError> {
    let bounds = meshes.iter().fold(Aabb::EMPTY, |a, m| a.union(&m.bounds()));
    if bounds.is_empty() || meshes.iter().all(|m| m.triangle_count() == 0) {
        return Err(RemeshError::Empty);
    }
    let res = opts.resolution.clamp(8, MAX_RESOLUTION);
    let h = voxel_size.unwrap_or_else(|| (bounds.extent().max_element() / res as f32).max(1e-6));
    // The band must reach past a shell's wall.
    let band = opts.shell.map_or(2.0 * h, |s| s.thickness.max(h * 0.5) + 2.0 * h);
    let pad = (band / h).ceil() + 1.0;
    let origin = bounds.min - Vec3::splat(pad * h);
    let dims = ((bounds.extent() / h).ceil() + Vec3::splat(2.0 * pad + 1.0)).as_uvec3();
    let grid = Grid { origin, h, dims };

    // Union: each mesh gets its own signed distance field (so one mesh's
    // surface can't flip signs inside another), combined with `min`.
    let mut sdf = vec![f32::MAX; grid.len()];
    for m in meshes {
        let (positions, triangles) = (&m.positions, &m.triangles);
        let tris: Vec<[Vec3; 3]> = triangles.iter().map(|t| t.map(|i| positions[i as usize])).collect();
        if tris.is_empty() {
            continue;
        }
        let (part, filled) =
            with_sign_override(positions, triangles, |signing| mesh_sdf(&grid, &tris, signing.sign.as_ref(), band));
        // A surface with holes whose fill reaches nothing (it leaks out, or
        // it's a sheet) can't be filled. (`voxel_remesh` patches holes
        // first; this is for direct callers.) A closed surface thinner than
        // the band is trusted: its sides come from the triangles' normals.
        if opts.shell.is_none() && !filled && is_open(triangles) {
            return Err(RemeshError::NotClosed);
        }
        sdf.par_iter_mut().zip(part.par_iter()).for_each(|(a, &b)| *a = a.min(b));
    }
    if let Some(shell) = opts.shell {
        let t = shell.thickness.max(h * 0.5);
        sdf.par_iter_mut().for_each(|v| *v = shell.side.fold(*v, t).min(band));
    }

    // 3. Surface nets.
    let (positions, triangles) = surface_nets(&grid, &sdf);
    if triangles.is_empty() {
        return Err(RemeshError::NoSurface);
    }
    let mut mesh = Mesh::new(positions, triangles);
    for _ in 0..opts.smooth_passes {
        relax(&mut mesh, 0.5);
    }
    if opts.smooth_passes > 0 {
        mesh.refresh_all();
    }
    if opts.preserve_volume && opts.shell.is_none() {
        let target_vol: f32 = meshes.iter().map(|m| m.signed_volume()).sum();
        if target_vol > 0.0 {
            restore_volume(&mut mesh, target_vol, 0.5 * h);
        }
    }
    Ok(mesh)
}

/// Adjust vertices along their normals so the mesh's signed volume matches
/// `target_volume` (compensating for voxel chord loss and smoothing shrinkage).
fn restore_volume(mesh: &mut Mesh, target_volume: f32, max_step: f32) {
    for _ in 0..3 {
        let current_vol = mesh.signed_volume();
        let diff = target_volume - current_vol;
        if diff.abs() < 1e-4 * target_volume {
            break;
        }
        let area = mesh.surface_area();
        if area <= 1e-6 {
            break;
        }
        let delta = (diff / area).clamp(-max_step, max_step);
        mesh.positions.par_iter_mut().zip(&mesh.normals).for_each(|(p, n)| {
            *p += *n * delta;
        });
        mesh.refresh_all();
    }
}

/// Narrow-band signed distance for one triangle soup (band-clamped).
/// RETURNS: the distances, and whether any space beyond the band was enclosed.
fn mesh_sdf(grid: &Grid, tris: &[[Vec3; 3]], sign: Option<&oxy_vdb::SignOverride>, band: f32) -> (Vec<f32>, bool) {
    let (origin, h, dims) = (grid.origin, grid.h, grid.dims);
    // 1. Narrow-band distance + nearest triangle.
    let cells: Vec<AtomicU64> = (0..grid.len()).map(|_| AtomicU64::new(u64::MAX)).collect();
    tris.par_iter().enumerate().for_each(|(ti, t)| {
        let lo = ((t[0].min(t[1]).min(t[2]) - Vec3::splat(band) - origin) / h).ceil().max(Vec3::ZERO).as_uvec3();
        let hi = ((t[0].max(t[1]).max(t[2]) + Vec3::splat(band) - origin) / h).floor().as_uvec3().min(dims - 1);
        for k in lo.z..=hi.z {
            for j in lo.y..=hi.y {
                for i in lo.x..=hi.x {
                    let p = grid.point(i, j, k);
                    let d = (closest_point_on_triangle(p, t[0], t[1], t[2]) - p).length();
                    if d <= band {
                        // Positive floats order like their bit patterns.
                        let key = ((d.to_bits() as u64) << 32) | ti as u64;
                        cells[grid.index(i, j, k)].fetch_min(key, Ordering::Relaxed);
                    }
                }
            }
        }
    });
    let cells: Vec<u64> = cells.into_iter().map(AtomicU64::into_inner).collect();

    // 2. Signs. Band cells: side of the nearest triangle.
    let band_sign = |idx: usize, p: Vec3| -> Option<(f32, bool)> {
        let key = cells[idx];
        if key == u64::MAX {
            return None;
        }
        let d = f32::from_bits((key >> 32) as u32);
        let ti = (key & 0xffff_ffff) as usize;
        if let Some(s) = sign
            && s.suspect[ti]
        {
            // Inside next to a buried triangle is never on the surface (see oxy-vdb).
            let inside = (s.inside)(p);
            return Some((if inside { d.max(h * 1e-3) } else { d }, !inside));
        }
        let t = &tris[ti];
        let n = (t[1] - t[0]).cross(t[2] - t[0]);
        let c = closest_point_on_triangle(p, t[0], t[1], t[2]);
        Some((d, (p - c).dot(n) >= 0.0))
    };
    let mut sdf = vec![0f32; grid.len()];
    let mut passable = vec![false; grid.len()];
    sdf.par_chunks_mut(dims.x as usize * dims.y as usize)
        .zip(passable.par_chunks_mut(dims.x as usize * dims.y as usize))
        .enumerate()
        .for_each(|(k, (sdf_slice, pass_slice))| {
            for j in 0..dims.y {
                for i in 0..dims.x {
                    let local = (i + j * dims.x) as usize;
                    let idx = grid.index(i, j, k as u32);
                    match band_sign(idx, grid.point(i, j, k as u32)) {
                        Some((d, outside)) => {
                            sdf_slice[local] = d;
                            pass_slice[local] = outside;
                        }
                        None => {
                            sdf_slice[local] = band;
                            pass_slice[local] = true;
                        }
                    }
                }
            }
        });

    // Flood fill the outside from the border.
    let mut outside = vec![false; grid.len()];
    let mut stack: Vec<(u32, u32, u32)> = Vec::new();
    let push = |i: u32, j: u32, k: u32, outside: &mut Vec<bool>, stack: &mut Vec<(u32, u32, u32)>| {
        let idx = grid.index(i, j, k);
        if !outside[idx] && passable[idx] {
            outside[idx] = true;
            stack.push((i, j, k));
        }
    };
    for k in 0..dims.z {
        for j in 0..dims.y {
            for i in 0..dims.x {
                let border = i == 0 || j == 0 || k == 0 || i == dims.x - 1 || j == dims.y - 1 || k == dims.z - 1;
                if border {
                    push(i, j, k, &mut outside, &mut stack);
                }
            }
        }
    }
    while let Some((i, j, k)) = stack.pop() {
        if i > 0 {
            push(i - 1, j, k, &mut outside, &mut stack);
        }
        if j > 0 {
            push(i, j - 1, k, &mut outside, &mut stack);
        }
        if k > 0 {
            push(i, j, k - 1, &mut outside, &mut stack);
        }
        if i + 1 < dims.x {
            push(i + 1, j, k, &mut outside, &mut stack);
        }
        if j + 1 < dims.y {
            push(i, j + 1, k, &mut outside, &mut stack);
        }
        if k + 1 < dims.z {
            push(i, j, k + 1, &mut outside, &mut stack);
        }
    }

    // Filled: some space the fill could pass through (beyond the band, or
    // on a triangle's outer side) wasn't reached from outside. (A sheet's
    // back side is only band, which used to count as enclosed, so a sheet
    // came out as a slab two voxels thick.)
    let filled = outside.par_iter().zip(passable.par_iter()).any(|(&o, &p)| !o && p);
    let enclosed = outside.iter().any(|&o| !o);
    if enclosed {
        sdf.par_iter_mut().zip(outside.par_iter()).for_each(|(v, &o)| {
            if !o {
                *v = -*v;
            }
        });
    } else {
        // An open sheet (only reached with a shell, which folds it): each
        // side of it by its nearest triangle's normal.
        sdf.par_iter_mut().zip(passable.par_iter()).for_each(|(v, &out)| {
            if !out {
                *v = -*v;
            }
        });
    }

    (sdf, filled)
}

/// Dual contouring of the regular grid, with a vertex per piece of surface
/// in each cell so close surfaces aren't pinched together (the same rules
/// as the VDB engine: `oxy_vdb::volume_to_mesh::cell_pieces`), then any
/// pinch left (a tunnel through a cell) split.
pub(crate) fn surface_nets(grid: &Grid, sdf: &[f32]) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    use glam::IVec3;
    use oxy_vdb::volume_to_mesh::{NO_VERTEX, cell_edge, cell_pieces, has_ambiguous_face};
    let d = grid.dims;
    let cell_count_x = d.x - 1;
    let cell_count_y = d.y - 1;
    // Vertices per sign-changing cell, computed in parallel per z-slab.
    let corners: [UVec3; 8] =
        std::array::from_fn(|c| UVec3::new(c as u32 & 1, (c as u32 >> 1) & 1, (c as u32 >> 2) & 1));
    type Cell = (u64, oxy_vdb::volume_to_mesh::CellPieces, bool);
    let slabs: Vec<Vec<Cell>> = (0..d.z - 1)
        .into_par_iter()
        .map(|k| {
            let mut out = Vec::new();
            for j in 0..cell_count_y {
                for i in 0..cell_count_x {
                    let v: [f32; 8] = std::array::from_fn(|c| {
                        let o = corners[c];
                        sdf[grid.index(i + o.x, j + o.y, k + o.z)]
                    });
                    let neg = v.iter().filter(|&&x| x < 0.0).count();
                    if neg == 0 || neg == 8 {
                        continue;
                    }
                    let mut pieces = cell_pieces(&v, |_, _| true);
                    let origin = grid.point(i, j, k);
                    for p in &mut pieces.points[..pieces.count as usize] {
                        *p = origin + *p * grid.h;
                    }
                    out.push((cell_key(i, j, k), pieces, has_ambiguous_face(&v)));
                }
            }
            out
        })
        .collect();

    let mut positions = Vec::new();
    let mut index: HashMap<u64, (u32, [u8; 12])> = HashMap::new();
    let mut suspect: Vec<bool> = Vec::new();
    for slab in slabs {
        for (key, pieces, ambiguous) in slab {
            index.insert(key, (positions.len() as u32, pieces.edges));
            let n = pieces.count as usize;
            suspect.extend(std::iter::repeat_n(ambiguous, n));
            positions.extend_from_slice(&pieces.points[..n]);
        }
    }

    // One quad per sign-changing grid edge, joining the 4 cells around it,
    // each through the vertex of its piece that crosses this edge.
    let mut triangles = Vec::new();
    let cell = |i: u32, j: u32, k: u32, edge: usize| {
        let (first, map) = index.get(&cell_key(i, j, k))?;
        (map[edge] != NO_VERTEX).then(|| first + map[edge] as u32)
    };
    for k in 1..d.z - 1 {
        for j in 1..d.y - 1 {
            for i in 1..d.x - 1 {
                let v0 = sdf[grid.index(i, j, k)];
                for axis in 0..3 {
                    let (ni, nj, nk) = match axis {
                        0 => (i + 1, j, k),
                        1 => (i, j + 1, k),
                        _ => (i, j, k + 1),
                    };
                    if ni >= d.x || nj >= d.y || nk >= d.z {
                        continue;
                    }
                    let v1 = sdf[grid.index(ni, nj, nk)];
                    if (v0 < 0.0) == (v1 < 0.0) {
                        continue;
                    }
                    let step = IVec3::new((ni - i) as i32, (nj - j) as i32, (nk - k) as i32);
                    // The four cells sharing this edge, in a consistent cycle.
                    let offsets = match axis {
                        0 => [IVec3::new(0, -1, -1), IVec3::new(0, 0, -1), IVec3::ZERO, IVec3::new(0, -1, 0)],
                        1 => [IVec3::new(-1, 0, -1), IVec3::new(-1, 0, 0), IVec3::ZERO, IVec3::new(0, 0, -1)],
                        _ => [IVec3::new(-1, -1, 0), IVec3::new(0, -1, 0), IVec3::ZERO, IVec3::new(-1, 0, 0)],
                    };
                    let quad = offsets.map(|o| {
                        let c = IVec3::new(i as i32, j as i32, k as i32) + o;
                        cell(c.x as u32, c.y as u32, c.z as u32, cell_edge(-o, step))
                    });
                    let [Some(a), Some(b), Some(c), Some(e)] = quad else { continue };
                    // Orient so normals point from inside (negative) to outside.
                    let (a, b, c, e) = if v0 < 0.0 { (a, b, c, e) } else { (a, e, c, b) };
                    // Split along the shorter diagonal.
                    let (pa, pb, pc, pe) =
                        (positions[a as usize], positions[b as usize], positions[c as usize], positions[e as usize]);
                    if pa.distance_squared(pc) <= pb.distance_squared(pe) {
                        triangles.push([a, b, c]);
                        triangles.push([a, c, e]);
                    } else {
                        triangles.push([a, b, e]);
                        triangles.push([b, c, e]);
                    }
                }
            }
        }
    }
    oxy_mesh::topo::split_pinched_edges_among(&mut positions, &mut triangles, Some(&suspect));
    // Specks under two voxels across (a corner joined only through a cell's
    // middle) can't be part of the model: drop them.
    oxy_mesh::topo::drop_specks(&mut positions, &mut triangles, 2.0 * grid.h);
    (positions, triangles)
}

fn cell_key(i: u32, j: u32, k: u32) -> u64 {
    (i as u64) | ((j as u64) << 21) | ((k as u64) << 42)
}

/// One pass of Laplacian relaxation (positions only).
pub(crate) fn relax(mesh: &mut Mesh, amount: f32) {
    let prev = mesh.positions.clone();
    let m: &Mesh = mesh;
    let new: Vec<Vec3> = (0..m.vertex_count() as u32)
        .into_par_iter()
        .map(|v| {
            let n = m.neighbors(v);
            if n.is_empty() {
                return prev[v as usize];
            }
            let avg = n.iter().map(|&i| prev[i as usize]).sum::<Vec3>() / n.len() as f32;
            prev[v as usize].lerp(avg, amount)
        })
        .collect();
    mesh.positions = new;
}

/// Closest point on triangle (Ericson, Real-Time Collision Detection 5.1.5).
pub fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;
    use oxy_vdb::BooleanOp;

    fn euler(m: &Mesh) -> i64 {
        let mut edges = std::collections::HashSet::new();
        for t in &m.triangles {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.insert((a.min(b), a.max(b)));
            }
        }
        m.vertex_count() as i64 - edges.len() as i64 + m.triangle_count() as i64
    }

    #[test]
    fn fixed_voxel_spacing_scales_surface_density_on_both_engines() {
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let opts = RemeshOptions { engine, resolution: 24, ..Default::default() };
            let mut counts = Vec::new();
            for scale in [0.5, 1.0, 1.625, 2.0] {
                let mesh = primitives::icosphere(2, scale);
                let fixed = voxel_remesh_at_size(&[&mesh], opts, 2.0 / 24.0).unwrap();
                let relative = voxel_remesh(&[&mesh], opts).unwrap();
                let count = fixed.triangle_count();
                eprintln!("{engine:?} scale {scale} relative {} fixed {count}", relative.triangle_count());
                if scale == 1.0 {
                    assert_eq!(relative.positions, fixed.positions);
                    assert_eq!(relative.triangles, fixed.triangles);
                }
                counts.push(count as f32 / (scale * scale));
            }
            assert!(counts.iter().all(|n| (n / counts[1] - 1.0).abs() < 0.12), "{engine:?} {counts:?}");
        }
    }

    #[test]
    fn fixed_voxel_spacing_rejects_invalid_and_over_budget_requests() {
        let mesh = primitives::icosphere(1, 1.0);
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let opts = RemeshOptions { engine, ..Default::default() };
            let max = engine.max_resolution() as f32;
            for size in [0.0, -1.0, f32::NAN, f32::INFINITY, 1.0, 2.0 / (max + 1.0)] {
                assert!(matches!(voxel_remesh_at_size(&[&mesh], opts, size), Err(RemeshError::VoxelSize { .. })));
            }
            assert!(opts.check_voxel_size(2.0, 2.0 / max).is_ok());
            assert!(opts.check_voxel_size(2.0, 2.0 / 8.0).is_ok());
        }
    }

    #[test]
    fn remesh_preserve_volume_prevents_shrinkage() {
        let sphere = primitives::icosphere(4, 1.0);
        let orig_vol = sphere.signed_volume();

        // Without volume preservation: successive remeshes steadily lose volume
        let mut unpreserved = sphere.clone();
        for _ in 0..5 {
            unpreserved = voxel_remesh(
                &[&unpreserved],
                RemeshOptions { resolution: 32, smooth_passes: 1, preserve_volume: false, ..Default::default() },
            )
            .unwrap();
        }
        let unpreserved_vol = unpreserved.signed_volume();
        assert!(
            unpreserved_vol < orig_vol * 0.98,
            "without volume preservation, repeated remeshing should shrink: {unpreserved_vol} vs {orig_vol}"
        );

        // With volume preservation: volume is retained across repeated remeshes
        let mut preserved = sphere.clone();
        for _ in 0..5 {
            preserved = voxel_remesh(
                &[&preserved],
                RemeshOptions { resolution: 32, smooth_passes: 1, preserve_volume: true, ..Default::default() },
            )
            .unwrap();
        }
        let preserved_vol = preserved.signed_volume();
        let diff = (preserved_vol - orig_vol).abs() / orig_vol;
        assert!(
            diff < 0.005,
            "with volume preservation, volume error should be < 0.5%: diff={diff}, preserved={preserved_vol}, orig={orig_vol}"
        );
    }

    #[test]
    fn remesh_preserve_volume_works_on_both_engines() {
        let cyl = primitives::cylinder(16, 0.5, 2.0);
        let orig_vol = cyl.signed_volume();

        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let res = if engine == RemeshEngine::Vdb { 64 } else { 48 };
            let r = voxel_remesh(
                &[&cyl],
                RemeshOptions {
                    resolution: res,
                    smooth_passes: 1,
                    engine,
                    preserve_volume: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let vol = r.signed_volume();
            let diff = (vol - orig_vol).abs() / orig_vol;
            assert!(
                diff < 0.015,
                "{engine:?} cylinder volume preservation error should be < 1.5%: diff={diff}, vol={vol}, orig={orig_vol}"
            );
        }
    }
    #[test]
    fn sphere_remesh_is_closed_and_outward() {
        let s = primitives::icosphere(3, 1.0);
        let r = voxel_remesh(&[&s], RemeshOptions { resolution: 48, smooth_passes: 0, ..Default::default() }).unwrap();
        assert_eq!(euler(&r), 2, "remeshed sphere should be a closed genus-0 surface");
        for (p, n) in r.positions.iter().zip(&r.normals) {
            assert!((p.length() - 1.0).abs() < 0.06, "vertex off surface: {}", p.length());
            assert!(p.dot(*n) > 0.0, "inward normal");
        }
    }

    #[test]
    fn union_of_overlapping_spheres() {
        let a = primitives::icosphere(3, 1.0);
        let mut d = primitives::icosphere(3, 1.0).to_data();
        d.positions.iter_mut().for_each(|p| *p += Vec3::X * 1.2);
        let b = Mesh::from_data(d);
        let r =
            voxel_remesh(&[&a, &b], RemeshOptions { resolution: 64, smooth_passes: 1, ..Default::default() }).unwrap();
        assert_eq!(euler(&r), 2, "union should be one closed surface");
        // No vertex buried inside the other sphere.
        for p in &r.positions {
            assert!(p.length() > 0.9 || p.distance(Vec3::X * 1.2) > 0.9);
        }
    }

    /// Two overlapping spheres in one mesh, as Join or the Insert brush
    /// make them; with `tied`, one sliver triangle joins them into one
    /// connected surface, as when a fold is sculpted through the model.
    /// Separate pieces of the result (by shared points).
    fn pieces(m: &Mesh) -> usize {
        let mut parent: Vec<u32> = (0..m.vertex_count() as u32).collect();
        fn root(p: &mut [u32], mut x: u32) -> u32 {
            while p[x as usize] != x {
                p[x as usize] = p[p[x as usize] as usize];
                x = p[x as usize];
            }
            x
        }
        for t in &m.triangles {
            for &v in &t[1..] {
                let (a, b) = (root(&mut parent, t[0]), root(&mut parent, v));
                parent[a as usize] = b;
            }
        }
        (0..m.vertex_count() as u32).filter(|&v| root(&mut parent, v) == v).count()
    }

    #[test]
    fn parts_a_voxel_apart_stay_apart_and_clean() {
        // Two long blocks side by side with a gap of about one voxel, at an
        // angle to the grid, like two fingers: the old dual contouring
        // pinched the two surfaces into shared edges along the gap (four
        // triangles on one edge), joining them.
        let turn = glam::Quat::from_rotation_z(0.5) * glam::Quat::from_rotation_y(0.3);
        let block = |x: f32| {
            let c = primitives::cube(8, 1.0).to_data();
            let positions = c.positions.iter().map(|p| turn * (*p * Vec3::new(0.3, 2.0, 0.3) + Vec3::X * x)).collect();
            (positions, c.triangles)
        };
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            for gap in [1.2f32, 1.6, 2.0] {
                let res = 64;
                let h = 2.2 / res as f32;
                let (pa, ta): (Vec<Vec3>, Vec<[u32; 3]>) = block(0.0);
                let (pb, tb): (Vec<Vec3>, Vec<[u32; 3]>) = block(0.3 + gap * h);
                let mut d = oxy_mesh::MeshData { positions: pa, triangles: ta, ..Default::default() };
                let n = d.positions.len() as u32;
                d.positions.extend(pb);
                d.triangles.extend(tb.iter().map(|t| t.map(|i| i + n)));
                let two = Mesh::from_data(d);
                let out =
                    voxel_remesh(&[&two], RemeshOptions { resolution: res, engine, ..Default::default() }).unwrap();
                let report = oxy_mesh::topo::check_manifold(&out);
                assert_eq!(report.non_manifold_edge_count, 0, "{engine:?}, gap {gap} voxels: pinched edges");
                assert_eq!(report.boundary_edge_count, 0, "{engine:?}, gap {gap} voxels: holes");
                assert_eq!(pieces(&out), 2, "{engine:?}, gap {gap} voxels: the blocks stay apart");
            }
        }
    }

    fn joined_spheres(tied: bool) -> Mesh {
        let a = primitives::icosphere(4, 1.0).to_data();
        let mut d = a.clone();
        let n = a.positions.len() as u32;
        d.positions.extend(a.positions.iter().map(|p| *p + Vec3::X * 1.2));
        d.triangles.extend(a.triangles.iter().map(|t| t.map(|i| i + n)));
        if tied {
            // A small triangle where the two surfaces cross (the circle
            // x = 0.6, radius 0.8), from a point of one sphere to an edge
            // of the other.
            let p = Vec3::new(0.6, 0.8, 0.0);
            let nearest = |range: std::ops::Range<u32>| {
                range
                    .min_by(|&a, &b| {
                        d.positions[a as usize].distance(p).total_cmp(&d.positions[b as usize].distance(p))
                    })
                    .unwrap()
            };
            let (i, j) = (nearest(0..n), nearest(n..2 * n));
            let k = d.triangles.iter().skip(a.triangles.len()).find(|t| t.contains(&j)).unwrap();
            let k = *k.iter().find(|&&v| v != j).unwrap();
            d.triangles.push([i, j, k]);
        }
        d.mask = vec![0.0; d.positions.len()];
        d.groups = vec![0; d.triangles.len()];
        d.hidden = vec![false; d.triangles.len()];
        Mesh::from_data(d)
    }

    fn volume(m: &Mesh) -> f32 {
        m.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|v| m.positions[v as usize]);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    #[test]
    fn overlapping_parts_of_one_mesh_remesh_as_their_union() {
        // Issue #174: inner walls, holes and thin shells.
        let m = joined_spheres(false);
        // Union of two unit spheres 1.2 apart: 2 · 4/3 π − lens π(4 + 1.2)(2 − 1.2)² / 12.
        let expected = 2.0 * 4.0 / 3.0 * std::f32::consts::PI - std::f32::consts::PI * 5.2 * 0.64 / 12.0;
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let r = voxel_remesh(&[&m], RemeshOptions { resolution: 96, engine, ..Default::default() }).unwrap();
            assert_eq!(euler(&r), 2, "{engine:?}: one closed surface, no holes or inner walls");
            let v = volume(&r);
            assert!((v - expected).abs() / expected < 0.05, "{engine:?}: volume {v}, expected about {expected}");
            for p in &r.positions {
                assert!(p.length() > 0.9 || p.distance(Vec3::X * 1.2) > 0.9, "{engine:?}: point inside the union");
            }
        }
    }

    #[test]
    fn a_surface_passing_through_itself_remeshes_as_the_outside() {
        let m = joined_spheres(true);
        let expected = 2.0 * 4.0 / 3.0 * std::f32::consts::PI - std::f32::consts::PI * 5.2 * 0.64 / 12.0;
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let r = voxel_remesh(&[&m], RemeshOptions { resolution: 96, engine, ..Default::default() }).unwrap();
            let v = volume(&r);
            assert!((v - expected).abs() / expected < 0.05, "{engine:?}: volume {v}, expected about {expected}");
            assert_eq!(euler(&r), 2, "{engine:?}: one closed surface");
        }
    }

    /// A capped tube along X bent down by `angle` at x = 0 with linear
    /// blend skinning over a short joint, the way a rig bends a toe: the
    /// skin under the joint is squeezed through itself, leaving a thin
    /// pocket where the winding number is -1.
    fn bent_toe(angle: f32) -> Mesh {
        let mut d = primitives::cylinder_with(48, 64, 0.5, 4.0, true).to_data();
        // The cylinder stands along Y: lay it along X.
        for p in &mut d.positions {
            *p = Vec3::new(p.y, p.x, p.z);
        }
        // Flip the winding to keep the normals outward after the swap.
        for t in &mut d.triangles {
            t.swap(1, 2);
        }
        let pivot = Vec3::new(0.0, 0.5, 0.0);
        let rot = glam::Quat::from_rotation_z(-angle);
        for p in &mut d.positions {
            let w = ((p.x + 0.15) / 0.3).clamp(0.0, 1.0);
            let w = w * w * (3.0 - 2.0 * w);
            *p = p.lerp(pivot + rot * (*p - pivot), w);
        }
        Mesh::from_data(d)
    }

    #[test]
    fn a_skin_fold_that_turns_inside_out_remeshes_solid() {
        // The Ork model's toes: the crease under each toe folded through the
        // sole. Voxels in the pocket used to take their side from the
        // inverted triangles' normals, which pointed the wrong way, and the
        // toes came out hollow and torn.
        // Sharper bends (about 85 degrees and more over this short joint)
        // can still leave small tunnels where the pocket and an overlap
        // cancel out (winding 0), which the winding number alone can't tell
        // from a real cavity.
        for angle in [0.6, 1.2] {
            let m = bent_toe(angle);
            let w = crate::winding::Winding::new(&m.positions, &m.triangles);
            let inverted = m
                .triangles
                .iter()
                .filter(|t| {
                    let [a, b, c] = t.map(|v| m.positions[v as usize]);
                    let n = (b - a).cross(c - a);
                    n.length() > 0.0 && w.at((a + b + c) / 3.0 + n.normalize() * 1e-3) < -0.5
                })
                .count();
            assert!(inverted > 0, "the test shape folds through itself");
            for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
                let r = voxel_remesh(&[&m], RemeshOptions { resolution: 96, engine, ..Default::default() }).unwrap();
                assert_eq!(euler(&r), 2, "{engine:?}: one closed surface, no holes or torn pockets");
                assert_eq!(pieces(&r), 1, "{engine:?}: no loose bits");
                // Every new point lies near the original surface.
                // Points near the original surface (checked on every 5th).
                let far = r
                    .positions
                    .iter()
                    .step_by(5)
                    .filter(|p| {
                        let d = m.triangles.iter().fold(f32::MAX, |d, t| {
                            let [a, b, c] = t.map(|v| m.positions[v as usize]);
                            d.min(oxy_vdb::closest_point_on_triangle(**p, a, b, c).distance(**p))
                        });
                        d > 0.1
                    })
                    .count();
                assert_eq!(far, 0, "{engine:?}: {far} points far off the tube's surface");
            }
        }
    }

    #[test]
    fn an_inside_out_mesh_remeshes_as_the_solid_it_encloses() {
        // Flipped normals (some exports do this): every triangle faces in.
        let mut d = primitives::icosphere(4, 1.0).to_data();
        d.triangles.iter_mut().for_each(|t| t.swap(1, 2));
        let m = Mesh::from_data(d);
        let r = voxel_remesh(&[&m], RemeshOptions { resolution: 64, ..Default::default() }).unwrap();
        assert_eq!(euler(&r), 2);
        let v = volume(&r);
        assert!((v - 4.0 / 3.0 * std::f32::consts::PI).abs() < 0.1, "volume {v}: outward and whole");
    }

    #[test]
    fn a_hollow_shell_keeps_its_cavity() {
        // An outer sphere and an inner one facing inwards (a hollowed model):
        // the inner surface isn't buried, so the cavity stays.
        let outer = primitives::icosphere(4, 1.0).to_data();
        let inner = primitives::icosphere(4, 0.6).to_data();
        let mut d = outer.clone();
        let n = outer.positions.len() as u32;
        d.positions.extend(inner.positions);
        d.triangles.extend(inner.triangles.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
        d.mask = vec![0.0; d.positions.len()];
        d.groups = vec![0; d.triangles.len()];
        d.hidden = vec![false; d.triangles.len()];
        let m = Mesh::from_data(d);
        let expected = 4.0 / 3.0 * std::f32::consts::PI * (1.0 - 0.216);
        // (The regular-grid engine fills anything enclosed, cavities too.)
        let r = voxel_remesh(&[&m], RemeshOptions { resolution: 96, ..Default::default() }).unwrap();
        let v = volume(&r);
        assert!((v - expected).abs() / expected < 0.05, "volume {v}, expected about {expected}");
        assert_eq!(euler(&r), 4, "two closed surfaces");
    }

    #[test]
    fn an_open_sheet_needs_a_shell_and_gets_its_thickness() {
        let p = primitives::plane(10, 2.0);
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let opts = RemeshOptions { resolution: 64, smooth_passes: 0, engine, ..Default::default() };
            let Err(err) = voxel_remesh(&[&p], opts) else { panic!("{engine:?}: an open sheet was filled") };
            assert_eq!(err, RemeshError::NotClosed, "{engine:?}");
            // Both sides: a slab 0.2 thick, centred on the plane (y = 0).
            let both = Shell { thickness: 0.2, side: ShellSide::Both };
            let r = voxel_remesh(&[&p], RemeshOptions { shell: Some(both), ..opts }).unwrap();
            let b = r.bounds();
            assert!((b.extent().y - 0.2).abs() < 0.06, "{engine:?}: {}", b.extent().y);
            assert!(b.min.y.abs() - 0.1 < 0.04 && (b.min.y + b.max.y).abs() < 0.04, "{engine:?}: centred");
            assert_eq!(euler(&r), 2, "{engine:?}: one closed slab");
            // Outward: on the plane's front (its normal is +Y).
            let out = Shell { thickness: 0.2, side: ShellSide::Outward };
            let b = voxel_remesh(&[&p], RemeshOptions { shell: Some(out), ..opts }).unwrap().bounds();
            assert!(b.min.y > -0.05 && (b.max.y - 0.2).abs() < 0.05, "{engine:?}: {:?}", (b.min.y, b.max.y));
        }
    }

    #[test]
    fn holes_are_closed_without_a_shell() {
        // A sphere with a cap cut off remeshes as a whole ball (it used to
        // come out as a thin hollow wall).
        let d = primitives::icosphere(4, 1.0).to_data();
        let triangles: Vec<[u32; 3]> = d
            .triangles
            .iter()
            .copied()
            .filter(|t| t.iter().map(|&v| d.positions[v as usize].y).sum::<f32>() / 3.0 < 0.8)
            .collect();
        let n = triangles.len();
        let m = Mesh::new(d.positions.clone(), triangles);
        assert!(n < 5120, "a hole was cut");
        let ball = 4.0 / 3.0 * std::f32::consts::PI;
        for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
            let r = voxel_remesh(&[&m], RemeshOptions { resolution: 96, engine, ..Default::default() }).unwrap();
            if engine == RemeshEngine::Vdb {
                assert_eq!(euler(&r), 2, "{engine:?}");
            } else {
                // The older engine can leave a speck of a few points where
                // the patch meets the rim; the surface itself is one piece.
                assert!(euler(&r) <= 4, "{engine:?}: {}", euler(&r));
            }
            let v = volume(&r);
            // The cap above y = 0.8 is closed (nearly flat), so a little less than a ball.
            assert!(v > ball * 0.9 && v < ball * 1.02, "{engine:?}: volume {v}");
        }
    }

    #[test]
    fn a_shell_of_a_closed_model_is_hollow() {
        let s = primitives::icosphere(4, 1.0);
        let pi43 = 4.0 / 3.0 * std::f32::consts::PI;
        for (side, outer, inner) in
            [(ShellSide::Inward, 1.0f32, 0.8f32), (ShellSide::Outward, 1.2, 1.0), (ShellSide::Both, 1.1, 0.9)]
        {
            for engine in [RemeshEngine::Vdb, RemeshEngine::RegularGrid] {
                let opts = RemeshOptions {
                    resolution: 96,
                    engine,
                    shell: Some(Shell { thickness: 0.2, side }),
                    ..Default::default()
                };
                let r = voxel_remesh(&[&s], opts).unwrap();
                assert_eq!(euler(&r), 4, "{side:?} {engine:?}: an outer and an inner surface");
                let want = pi43 * (outer.powi(3) - inner.powi(3));
                let v = volume(&r);
                assert!((v - want).abs() / want < 0.08, "{side:?} {engine:?}: volume {v}, want {want}");
                let far = r.positions.iter().map(|p| p.length()).fold(0.0f32, f32::max);
                assert!((far - outer).abs() < 0.04, "{side:?} {engine:?}: outer radius {far}");
            }
        }
    }

    #[test]
    fn ordered_boolean_stack_keeps_two_cuts_in_the_final_mesh() {
        let base = oxy_mesh::primitives::cube(4, 2.0);
        let make_tool = |x| {
            let mut tool = oxy_mesh::primitives::cylinder(32, 0.24, 3.0);
            for p in &mut tool.positions {
                p.x += x;
            }
            tool.refresh_all();
            tool
        };
        let left = make_tool(-0.45);
        let right = make_tool(0.45);
        let cut = oxy_vdb::BooleanOp::Difference;
        let mesh = boolean_stack(&base, &[(&left, cut), (&right, cut)], 64).unwrap();
        for x in [-0.45, 0.45] {
            assert!(mesh.raycast(Vec3::new(x, 2.0, 0.0), Vec3::NEG_Y).is_none(), "cut at {x} should be open");
        }
        assert!(mesh.raycast(Vec3::new(0.0, 2.0, 0.0), Vec3::NEG_Y).is_some(), "the wall between the cuts remains");
    }

    #[test]
    fn high_resolution_boolean_rejects_a_raster_that_would_exceed_its_budget() {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..48 {
            let first = positions.len() as u32;
            let offset = Vec3::splat(i as f32 * 0.0001);
            positions.extend([offset, Vec3::new(1.0, 1.0, 0.0) + offset, Vec3::new(0.0, 1.0, 1.0) + offset]);
            triangles.push([first, first + 1, first + 2]);
        }
        let mesh = Mesh::new(positions, triangles);
        let result = boolean_stack(&mesh, &[(&mesh, oxy_vdb::BooleanOp::Union)], MAX_BOOLEAN_STACK_RESOLUTION);
        assert_eq!(result.err(), Some(RemeshError::BooleanRasterBudget));
    }

    #[test]
    fn boolean_cache_reuses_only_current_operand_fields_on_the_same_lattice() {
        let base = primitives::cube(4, 2.0);
        let cutter = |x| {
            let mut mesh = primitives::cylinder(24, 0.22, 2.8);
            for vertex in &mut mesh.positions {
                vertex.x += x;
            }
            mesh.refresh_all();
            mesh
        };
        let cut = oxy_vdb::BooleanOp::Difference;
        let fixed = cutter(-0.5);
        let first = cutter(0.25);
        let moved = cutter(0.65);
        let mut cache = BooleanStackCache::default();
        cache.evaluate((0, &base), &[((1, &fixed), cut), ((2, &first), cut)], 48).unwrap();
        let old_fields: Vec<_> = cache.fields.iter().map(|entry| Arc::clone(&entry.field)).collect();
        let same_field = |cache: &BooleanStackCache<_>, i: usize| {
            cache.fields.iter().any(|entry| Arc::ptr_eq(&old_fields[i], &entry.field))
        };

        cache.evaluate((0, &base), &[((2, &first), cut), ((1, &fixed), cut)], 48).unwrap();
        assert!((0..3).all(|i| same_field(&cache, i)), "reordering can reuse every operand field");

        let stack = [((3, &moved), cut), ((1, &fixed), cut)];
        let result = cache.evaluate((0, &base), &stack, 48).unwrap();
        assert!(same_field(&cache, 0) && same_field(&cache, 1));
        assert!(!same_field(&cache, 2), "a revised cutter must be voxelized again");
        let hits = |x| result.raycast(Vec3::new(x, 2.0, 0.0), Vec3::NEG_Y).is_some();
        assert!(hits(0.25) && !hits(0.65) && !hits(-0.5));
        let rebuilt = boolean_stack(&base, &[(&moved, cut), (&fixed, cut)], 48).unwrap();
        assert_eq!(result.triangle_count(), rebuilt.triangle_count());
        assert!((result.signed_volume() - rebuilt.signed_volume()).abs() < 1e-5);

        cache.evaluate((0, &base), &stack, 64).unwrap();
        assert!((0..3).all(|i| !same_field(&cache, i)), "changing the lattice invalidates all fields");
    }

    #[test]
    fn boolean_preview_keeps_its_spacing_and_extends_past_old_bounds() {
        let base = primitives::cube(4, 2.0);
        let cutter = |x| {
            let mut mesh = primitives::icosphere(3, 0.5);
            let positions = mesh.positions.iter().map(|p| *p + Vec3::X * x).collect();
            mesh.replace_positions(positions);
            mesh
        };
        let first = cutter(0.45);
        let moved = cutter(0.70);
        let union = oxy_vdb::BooleanOp::Union;
        let mut cache = BooleanStackCache::default();
        let initial = cache.evaluate((0, &base), &[((1, &first), union)], 64).unwrap();
        let base_field = Arc::clone(&cache.fields[0].field);
        let initial_spacing = cache.voxel_size;

        let stack = [((2, &moved), union)];
        let preview = cache.evaluate((0, &base), &stack, 64).unwrap();
        assert_eq!(cache.voxel_size, initial_spacing);
        assert!(Arc::ptr_eq(&cache.fields[0].field, &base_field));
        assert!(preview.bounds().max.x > initial.bounds().max.x + 0.15);
        assert!(!is_open(&preview.triangles));
        assert!(preview.raycast(Vec3::new(1.1, 2.0, 0.0), Vec3::NEG_Y).is_some());

        let baked = boolean_stack(&base, &[(&moved, union)], 64).unwrap();
        assert!(!is_open(&baked.triangles));
        assert!(preview.bounds().max.abs_diff_eq(baked.bounds().max, initial_spacing));
        assert!((preview.signed_volume() - baked.signed_volume()).abs() < 0.02 * baked.signed_volume());

        cache.evaluate((0, &base), &stack, 68).unwrap();
        assert_eq!(cache.voxel_size, stack_spacing(&base, [&moved].into_iter(), 68));
        assert!(!Arc::ptr_eq(&cache.fields[0].field, &base_field));

        let far = cutter(2.0);
        let base_field = Arc::clone(&cache.fields[0].field);
        let preview = cache.evaluate((0, &base), &[((3, &far), union)], 68).unwrap();
        assert_eq!(cache.voxel_size, stack_spacing(&base, [&far].into_iter(), 68));
        assert!(!Arc::ptr_eq(&cache.fields[0].field, &base_field));
        assert!(preview.bounds().max.x > 2.45);
    }

    #[test]
    fn boolean_difference_cuts_hole() {
        let target = primitives::icosphere(3, 1.0);
        let mut d = primitives::icosphere(3, 0.6).to_data();
        d.positions.iter_mut().for_each(|p| *p += Vec3::X * 0.7);
        let tool = Mesh::from_data(d);

        let result = boolean_difference(&target, &tool).unwrap();
        assert!(result.vertex_count() > 50);
        assert!(result.triangle_count() > 50);
    }

    /// A unit sphere at `c`, fine enough that its facets are well under a voxel.
    fn ball(c: Vec3, r: f32) -> Mesh {
        let mut d = primitives::icosphere(5, r).to_data();
        d.positions.iter_mut().for_each(|p| *p += c);
        Mesh::from_data(d)
    }

    /// How the result's vertices near the seam of two spheres spread about
    /// the (blended) surface, in voxels: max minus min.
    fn seam_spread(m: &Mesh, [ca, cb]: [Vec3; 2], h: f32, blend: f32, skip: Option<(Vec3, f32)>) -> f32 {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for p in &m.positions {
            let (da, db) = (p.distance(ca) - 1.0, p.distance(cb) - 1.0);
            let clear = skip.is_none_or(|(c, r)| p.distance(c) - r > 4.0 * h);
            if (da - db).abs() < 2.0 * h && clear {
                let e = oxy_vdb::smooth_min(da, db, blend * h) / h;
                (lo, hi) = (lo.min(e), hi.max(e));
            }
        }
        hi - lo
    }

    #[test]
    fn a_blended_seam_is_smoother_and_a_later_boolean_leaves_it_alone() {
        // #285: two overlapping spheres. The hard crease comes out as a
        // sawtooth; the blend rounds it into a fillet the voxels follow.
        let centres = [Vec3::new(-0.7, 0.0, 0.0), Vec3::new(0.7, 0.2, 0.1)];
        let (a, b) = (ball(centres[0], 1.0), ball(centres[1], 1.0));
        let h = 3.6 / 64.0;
        let hard = boolean_mesh(&a, &b, BooleanOp::Union, Some(h), 0.0).unwrap();
        let soft = boolean_mesh(&a, &b, BooleanOp::Union, Some(h), DEFAULT_BOOLEAN_BLEND).unwrap();
        let (hard_spread, soft_spread) =
            (seam_spread(&hard, centres, h, 0.0, None), seam_spread(&soft, centres, h, DEFAULT_BOOLEAN_BLEND, None));
        assert!(soft_spread < 0.6 * hard_spread, "seam spread {hard_spread} -> {soft_spread} voxels");
        // Away from the seam the surface is where it was.
        let off = soft
            .positions
            .iter()
            .map(|p| (p.distance(centres[0]) - 1.0, p.distance(centres[1]) - 1.0))
            .filter(|(da, db)| (da - db).abs() > (DEFAULT_BOOLEAN_BLEND + 3.0) * h)
            .map(|(da, db)| da.min(db).abs())
            .fold(0.0, f32::max);
        assert!(off < 0.05 * h, "away from the seam it's where it was: {off}");

        // A second Boolean elsewhere leaves the first seam as it was.
        let third = (Vec3::new(0.0, -1.5, 0.0), 0.5);
        let again =
            boolean_mesh(&soft, &ball(third.0, third.1), BooleanOp::Union, Some(h), DEFAULT_BOOLEAN_BLEND).unwrap();
        let after = seam_spread(&again, centres, h, DEFAULT_BOOLEAN_BLEND, Some(third));
        assert!(after < soft_spread * 1.25 + 0.02, "first seam spread {soft_spread} -> {after} voxels");
        let away: f32 = again
            .positions
            .iter()
            .filter(|p| p.distance(third.0) - third.1 > 4.0 * h)
            .map(|p| (p.distance(centres[0]) - 1.0, p.distance(centres[1]) - 1.0))
            .filter(|(da, db)| (da - db).abs() > (DEFAULT_BOOLEAN_BLEND + 3.0) * h)
            .map(|(da, db)| da.min(db).abs())
            .fold(0.0, f32::max);
        assert!(away < 0.05 * h, "the rest stays put: {away}");
    }

    #[test]
    fn smooth_min_is_min_away_from_the_crease_and_rounds_it() {
        assert_eq!(oxy_vdb::smooth_min(0.3, -0.2, 0.0), -0.2);
        assert_eq!(oxy_vdb::smooth_min(1.0, -0.5, 0.4), -0.5, "exact when far apart");
        assert!((oxy_vdb::smooth_min(0.0, 0.0, 0.4) + 0.1).abs() < 1e-6, "k/4 below at the crease");
    }

    #[test]
    fn closest_point_regions() {
        let (a, b, c) = (Vec3::ZERO, Vec3::X, Vec3::Y);
        assert_eq!(closest_point_on_triangle(Vec3::new(-1.0, -1.0, 0.0), a, b, c), a);
        let f = closest_point_on_triangle(Vec3::new(0.2, 0.2, 5.0), a, b, c);
        assert!(f.distance(Vec3::new(0.2, 0.2, 0.0)) < 1e-6);
        let e = closest_point_on_triangle(Vec3::new(0.5, -1.0, 0.0), a, b, c);
        assert!(e.distance(Vec3::new(0.5, 0.0, 0.0)) < 1e-6);
    }
}
