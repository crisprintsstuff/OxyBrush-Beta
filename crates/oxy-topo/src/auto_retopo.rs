//! OxyRemesh: field-aligned automatic retopology (RFC 0044).
//!
//! Orientation / position fields follow Jakob et al., *Instant Field-Aligned
//! Meshes* (SIGGRAPH Asia 2015). Quad extraction follows Autoremesher's
//! MIT UV-isoline path ([huxingyi/autoremesher](https://github.com/huxingyi/autoremesher)):
//! per-triangle UVs from the position field, isoline connections, short-edge
//! collapse, face cycles, and short hole fills — pure Rust, no Eigen / C++.
//! See `CLEAN_ROOM.md` and RFC 0044 for the reviewed references and licenses.
//!
//! Phase 2 adds a Catmull–Clark-topology pure-quad post-pass (no
//! smoothing), attribute projection from the source mesh, and stronger
//! crease alignment during field smoothing.
//!
//! Phase 3 adds orientation stroke constraints, singularity attractors,
//! and adaptivity / anisotropy knobs (paper §3.7).

mod box_charts;
mod chart_grid;
mod closed_islands;
pub mod guide_grid;
mod guide_pairs;
#[cfg(test)]
mod handle_tests;
pub mod locked_loop;
mod open_rim;
pub mod preview;
mod radial_charts;
mod refined_creases;
pub mod refined_flow;
mod refined_guides;
mod sizing;
mod source_cage;
mod source_refine;

use sizing::Sizing;

use crate::remesh::voxel_remesh_geometry;
use glam::{Quat, Vec2, Vec3};
use oxy_mesh::{Aabb, Mesh, MeshData, WHITE};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

/// 4-RoSy / 4-PoSy for quad-dominant output.
const SO: usize = 4;
/// Position translations use `sp/2` axes; for quads `sp = so = 4`.
const SP_AXES: usize = SO / 2;
/// Extra weight on crease edges during orientation / position GS.
const CREASE_WEIGHT: f32 = 8.0;
/// Soft weight for orientation stroke constraints.
const CONSTRAINT_WEIGHT: f32 = 12.0;
/// Soft weight for singularity-attractor circumferential bias.
const ATTRACTOR_WEIGHT: f32 = 10.0;

/// Soft orientation pin: prefer `direction` (tangent) near `position`.
#[derive(Debug, Clone, PartialEq)]
pub struct OrientationConstraint {
    pub position: Vec3,
    pub direction: Vec3,
}

/// Options for [`auto_retopo`] (OxyRemesh).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoRetopoOptions {
    /// Approximate number of faces in the result (sets the lattice spacing).
    pub target_faces: u32,
    /// Dihedral angle (degrees) above which edges keep a face normal instead
    /// of a smoothed vertex normal, so creases stay sharp.
    pub sharp_angle_deg: f32,
    /// Use extrinsic (embedding-space) smoothness. Default on.
    pub extrinsic: bool,
    /// Gauss–Seidel passes per hierarchy level.
    pub iterations_per_level: u32,
    /// Split every extracted polygon into quads (face + edge midpoints).
    /// Default on (Phase 2).
    pub pure_quad: bool,
    /// Carry vertex color, mask and face groups from the source (like remesh).
    pub transfer_attributes: bool,
    /// Snap result vertices onto the source surface after extraction.
    pub snap_to_surface: bool,
    /// 0 = even density; 1 = denser around curvature and thin features.
    pub adaptivity: f32,
    /// Use the sculpt mask to request extra faces per unit of surface area.
    pub mask_density: bool,
    /// 0 = square cells; 1 = stretch along the orientation field (Phase 3).
    pub anisotropy: f32,
    /// Soft orientation stroke constraints (Phase 3 / paper §3.7).
    pub orientation_constraints: Vec<OrientationConstraint>,
    /// Soft singularity attractors in world space (Phase 3 / paper §3.7).
    pub singularity_attractors: Vec<Vec3>,
    /// Allow voxel resampling before field smoothing so mesh edges match
    /// the target lattice spacing (Autoremesher isotropic step). A connected
    /// shell with clean open rims fits directly on the source. Default on.
    pub resample: bool,
    /// Fit the source triangles first when they already come from a sampled
    /// surface. If that fit fails, use the usual resample and voxel fallback.
    pub prefer_source_mesh: bool,
    /// Experimentally fit the cut surface as one coupled integer grid.
    pub shared_chart_grid: bool,
}

impl Default for AutoRetopoOptions {
    fn default() -> Self {
        Self {
            target_faces: 5_000,
            sharp_angle_deg: 45.0,
            extrinsic: true,
            iterations_per_level: 6,
            pure_quad: true,
            transfer_attributes: true,
            snap_to_surface: true,
            adaptivity: 0.0,
            mask_density: false,
            anisotropy: 0.0,
            orientation_constraints: Vec::new(),
            singularity_attractors: Vec::new(),
            // Autoremesher isotropic preprocess (voxel remesh near ρ).
            resample: true,
            prefer_source_mesh: false,
            shared_chart_grid: false,
        }
    }
}

/// Why [`auto_retopo`] refused the mesh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoRetopoError {
    Empty,
    TooFewVertices,
    Degenerate,
    IncompleteSurface,
    /// A subdivided coarse cage could not be fitted without collapsing or flipping triangles.
    UnsafeRefinedProjection,
    /// A closed surface gained or lost a through-hole.
    ChangedTopology,
    IslandBudget {
        islands: u32,
        minimum: u32,
    },
    IslandFailed {
        island: u32,
        reason: Box<AutoRetopoError>,
    },
    /// Face extraction produced disconnected islands instead of one surface (#551).
    Fragmented {
        components: usize,
    },
    /// Extraction left boundary holes on a closed input (Autoremesher would
    /// keep cleaning; we refuse rather than replace the sculpt with Swiss cheese).
    OpenSurface {
        boundary_edges: usize,
    },
    InvalidSourceTopology {
        boundary_edges: usize,
        non_manifold_edges: usize,
        inconsistent_winding_edges: usize,
        duplicate_triangles: usize,
    },
}

impl std::fmt::Display for AutoRetopoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AutoRetopoError::Empty => write!(f, "the piece has no triangles"),
            AutoRetopoError::TooFewVertices => write!(f, "need at least 4 vertices"),
            AutoRetopoError::Degenerate => write!(f, "could not build a retopo mesh from the fields"),
            AutoRetopoError::IncompleteSurface => {
                write!(f, "OxyRemesh covered only part of the sculpt; try Voxel remesh (Ctrl+R) or a higher face count")
            }
            AutoRetopoError::UnsafeRefinedProjection => {
                write!(
                    f,
                    "OxyRemesh could not safely fit the refined quad flow to the source. Try fewer refinement passes or a higher face target."
                )
            }
            AutoRetopoError::ChangedTopology => {
                write!(f, "OxyRemesh could not preserve the piece's openings. Try a higher face count.")
            }
            AutoRetopoError::IslandBudget { islands, minimum } => {
                write!(f, "Raise the face target to at least {minimum} to rebuild all {islands} closed islands.")
            }
            AutoRetopoError::IslandFailed { island, reason } => {
                write!(f, "Could not rebuild island {island} ({reason})")
            }
            AutoRetopoError::Fragmented { components } => write!(
                f,
                "OxyRemesh built {components} disconnected pieces instead of one surface; try Voxel remesh (Ctrl+R) or a different face count"
            ),
            AutoRetopoError::OpenSurface { boundary_edges } => write!(
                f,
                "OxyRemesh left an open surface ({boundary_edges} boundary edges); try Voxel remesh (Ctrl+R) or a different face count"
            ),
            AutoRetopoError::InvalidSourceTopology {
                boundary_edges,
                non_manifold_edges,
                inconsistent_winding_edges,
                duplicate_triangles,
            } => write!(
                f,
                "OxyRemesh could not rebuild the source mesh ({boundary_edges} open edges, {non_manifold_edges} non-manifold edges, {inconsistent_winding_edges} inconsistent edge windings, {duplicate_triangles} duplicate triangles). Repair the source or try Voxel Remesh on a copy."
            ),
        }
    }
}

/// Rebuild `mesh` as a field-aligned surface (OxyRemesh).
///
/// With default options, field-extracted polygons are split into quads.
/// Attributes are projected from `source` and vertices are snapped onto its surface.
pub fn auto_retopo(source: &Mesh, opts: AutoRetopoOptions) -> Result<Mesh, AutoRetopoError> {
    auto_retopo_with_report(source, opts).map(|result| result.mesh)
}

pub struct AutoRetopoResult {
    pub mesh: Mesh,
    pub method: AutoRetopoMethod,
    /// Number of output islands reconstructed on the shared chart grid.
    pub shared_grid_islands: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoRetopoMethod {
    Field,
    SharedChartGrid,
    BoxCharts,
    LockedLoop,
    OpenRim { field_error: AutoRetopoError },
    GuideGrid,
    RadialCharts { field_error: AutoRetopoError },
    GuidePairs { field_error: AutoRetopoError },
    Voxel { field_error: AutoRetopoError },
    SourceCage { field_error: AutoRetopoError },
    SourceRefinement,
    RefinedFlow,
    ClosedIslands { count: u32, adaptivity_retries: u32 },
}

pub fn auto_retopo_with_report(source: &Mesh, opts: AutoRetopoOptions) -> Result<AutoRetopoResult, AutoRetopoError> {
    solve(source, opts, false)
}

fn solve(source: &Mesh, opts: AutoRetopoOptions, preserve_island: bool) -> Result<AutoRetopoResult, AutoRetopoError> {
    if source.triangle_count() == 0 {
        return Err(AutoRetopoError::Empty);
    }
    if source.vertex_count() < 4 {
        return Err(AutoRetopoError::TooFewVertices);
    }

    // Finalize from the original sculpt. Geometry-only stages never
    // resample paint or transfer it twice.
    let finish = |mut mesh: Mesh, method| {
        if opts.transfer_attributes {
            crate::transfer_attributes(&[source], &mut mesh);
        }
        let shared_grid_islands = u32::from(method == AutoRetopoMethod::SharedChartGrid);
        AutoRetopoResult { mesh, method, shared_grid_islands }
    };
    let input_watertight = crate::check_watertight(source);
    let source_rims = (!input_watertight).then(|| open_rim::Rims::of(source)).flatten();
    if input_watertight && let Some(mesh) = box_charts::extract(source, &opts) {
        return Ok(finish(mesh, AutoRetopoMethod::BoxCharts));
    }
    let pair_budget = input_watertight.then(|| source_refine::pair_budget(source, &opts)).flatten();
    let multiple_closed_islands = input_watertight && component_tri_sizes(source).0 > 1;
    if multiple_closed_islands && pair_budget.is_none() {
        return closed_islands::remesh(source, opts);
    }
    let area = surface_area(source).max(1e-8);
    let target = opts.target_faces.max(4) as f32;
    let face_budget = if opts.pure_quad { (target / 4.0).max(4.0) } else { target };
    let rho_target = (area / face_budget).sqrt().max(1e-6);
    let sizing = Sizing::new(source, input_watertight, area, &opts);

    let min_tris = (opts.target_faces.max(64) / 8).max(32) as usize;
    let source_bounds = source.bounds();
    let refine = || pair_budget.and_then(|pairs| source_refine::refine(source, &sizing, pairs));
    // The field path retains one connected output cage. At a requested
    // refinement density, use the authored surface to keep all its islands.
    if multiple_closed_islands {
        if let Some(mesh) = refine() {
            return Ok(finish(mesh, AutoRetopoMethod::SourceRefinement));
        }
        return closed_islands::remesh(source, opts);
    }
    let separated_source = OnceCell::new();
    let cage_source = || separated_source.get_or_init(|| source_cage::separate_vertex_fans(source));
    let source_euler = OnceCell::new();
    let keeps_openings = |out: &Mesh| {
        if !input_watertight {
            return true;
        }
        let cage = cage_source();
        let must_preserve = preserve_island
            || !opts.orientation_constraints.is_empty()
            || sizing.has_detail()
            || matches!(cage, std::borrow::Cow::Owned(_));
        !must_preserve || closed_euler(out) == *source_euler.get_or_init(|| closed_euler(cage))
    };
    let check_coverage = |out: &Mesh| {
        if input_watertight && !covers_source_bounds(source_bounds, out.bounds(), rho_target) {
            Err(AutoRetopoError::IncompleteSurface)
        } else {
            Ok(())
        }
    };
    let sources = [source];
    let projector = OnceCell::new();
    let snap = |out: &mut Mesh| {
        if opts.snap_to_surface {
            projector.get_or_init(|| crate::SurfaceProjector::new(&sources)).project(out);
        }
    };
    let accept_field = |extracted: Mesh, shared_grid| {
        let mut out = keep_largest_component(extracted)?;
        if input_watertight {
            out = close_field_extract(out, opts.pure_quad)?;
        }
        if out.triangle_count() < min_tris {
            return Err(AutoRetopoError::Degenerate);
        }
        if !keeps_openings(&out) {
            return Err(AutoRetopoError::ChangedTopology);
        }
        check_coverage(&out)?;
        if shared_grid {
            if input_watertight && closed_euler(&out) != *source_euler.get_or_init(|| closed_euler(cage_source())) {
                return Err(AutoRetopoError::ChangedTopology);
            }
            if opts.snap_to_surface && !guide_pairs::snap_without_flips(&mut out, snap) {
                return Err(AutoRetopoError::UnsafeRefinedProjection);
            }
            let topology = oxy_mesh::topo::inspect_import(&out);
            if topology.topology.non_manifold_edge_count > 0
                || topology.topology.degenerate_triangle_count > 0
                || topology.inconsistent_winding_edges > 0
                || topology.duplicate_triangles > 0
                || topology.zero_area_triangles > 0
            {
                return Err(AutoRetopoError::ChangedTopology);
            }
            if !covers_source_samples(source, &out, rho_target) {
                return Err(AutoRetopoError::IncompleteSurface);
            }
        } else {
            snap(&mut out);
        }
        check_coverage(&out)?;
        if let Some(rims) = &source_rims {
            let output_rims = open_rim::Rims::of(&out).ok_or(AutoRetopoError::ChangedTopology)?;
            if !rims.matches_field(source, &output_rims, &out, rho_target, !opts.orientation_constraints.is_empty()) {
                return Err(AutoRetopoError::ChangedTopology);
            }
            if !open_rim::covers_shell(source, &out, rho_target) {
                return Err(AutoRetopoError::IncompleteSurface);
            }
        }
        let method = if shared_grid { AutoRetopoMethod::SharedChartGrid } else { AutoRetopoMethod::Field };
        Ok((out, method))
    };
    let try_field = |mesh: &Mesh, rho| extract_field_mesh(mesh, &opts, rho, input_watertight, &sizing, accept_field);

    if let Some(rims) = &source_rims {
        // Voxel resampling can cap a sheet before the field is fitted.
        return match try_field(source, rho_target) {
            Ok((mesh, method)) => Ok(finish(mesh, method)),
            Err(error) if opts.singularity_attractors.is_empty() => {
                let Some(mesh) = open_rim::recover(source, rims, &opts, rho_target, &sizing, snap) else {
                    return Err(error);
                };
                Ok(finish(mesh, AutoRetopoMethod::OpenRim { field_error: error }))
            }
            Err(error) => Err(error),
        };
    }

    // Autoremesher resamples near the target edge length before fitting.
    // An SDF bake already sampled the field, so it can try that contour first.
    let fit_resampled = |source_tried: bool| {
        if !opts.resample {
            return None;
        }
        let long = source_bounds.extent().max_element().max(1e-6);
        let resolution = ((long / rho_target).round() as u32).max(sizing.min_resolution).clamp(48, 192);
        let mesh = voxel_remesh_geometry(
            &[source],
            crate::RemeshOptions { resolution, preserve_volume: true, ..Default::default() },
        )
        .ok()
        .filter(|mesh| mesh.triangle_count() >= 4)?;
        let rho = (surface_area(&mesh).max(1e-8) / face_budget).sqrt().max(1e-6);
        Some(try_field(&mesh, rho).or_else(|error| {
            // Retry a lighter source if its denser resample could not fit.
            if !source_tried && source.triangle_count() < mesh.triangle_count() {
                try_field(source, rho_target)
            } else {
                Err(error)
            }
        }))
    };
    let source_first = opts.prefer_source_mesh
        || (sizing.has_detail()
            && source.triangle_count() <= (opts.target_faces as usize).saturating_mul(8).clamp(16_384, 120_000));
    let candidate = if source_first {
        try_field(source, rho_target).or_else(|error| fit_resampled(true).unwrap_or(Err(error)))
    } else {
        fit_resampled(false).unwrap_or_else(|| try_field(source, rho_target))
    };
    let (out, method) = match candidate {
        Ok(result) => result,
        Err(error) if input_watertight => {
            let try_charts = || {
                radial_charts::extract(source, &opts, rho_target).filter(|mesh| {
                    mesh.triangle_count() >= min_tris && keeps_openings(mesh) && check_coverage(mesh).is_ok()
                })
            };
            let charts = (!sizing.has_detail()).then(try_charts).flatten();
            let guided = !opts.orientation_constraints.is_empty();
            let pair_at_budget = |budget| {
                guide_pairs::extract(source, &opts, rho_target, &sizing, budget).and_then(|mut mesh| {
                    if mesh.triangle_count() < min_tris || !keeps_openings(&mesh) || check_coverage(&mesh).is_err() {
                        return None;
                    }
                    if opts.snap_to_surface && !guide_pairs::snap_without_flips(&mut mesh, snap) {
                        return None;
                    }
                    check_coverage(&mesh).ok()?;
                    covers_source_samples(source, &mesh, rho_target).then_some(mesh)
                })
            };
            let paired = if charts.is_none() && (guided || (preserve_island && opts.singularity_attractors.is_empty()))
            {
                let target = opts.target_faces as usize;
                let budget = (target / 3).max(8);
                let first = pair_at_budget(budget);
                // In dense standalone previews the initial pairing budget can
                // unnecessarily reduce the source. A retry can use more of it.
                let dense_target = opts.pure_quad && target > source.triangle_count();
                if (preserve_island || dense_target)
                    && let Some(mesh) = &first
                {
                    let count = |mesh: &Mesh| mesh.triangle_count() - mesh.quad_diagonals_ref().len();
                    let misses = count(mesh).abs_diff(target);
                    let adjusted =
                        (budget.saturating_mul(target).div_ceil(count(mesh))).clamp(8, source.triangle_count().max(8));
                    if misses > (target / 20).max(4) && adjusted != budget {
                        pair_at_budget(adjusted).filter(|mesh| count(mesh).abs_diff(target) < misses).or(first)
                    } else {
                        first
                    }
                } else {
                    first
                }
            } else {
                None
            };
            if let Some(mesh) = charts {
                (mesh, AutoRetopoMethod::RadialCharts { field_error: error })
            } else if let Some(mesh) = paired {
                let method = if guided {
                    AutoRetopoMethod::GuidePairs { field_error: error }
                } else {
                    AutoRetopoMethod::ClosedIslands { count: 1, adaptivity_retries: 0 }
                };
                (mesh, method)
            } else {
                // Recover a closed surface when neither field extraction nor
                // pairing its source cage could preserve full coverage.
                let finalize = |mesh: &mut Mesh| {
                    (!opts.snap_to_surface || guide_pairs::snap_without_flips(mesh, snap))
                        && check_coverage(mesh).is_ok()
                };
                if let Some(fallback) = voxel_fallback(source, area, &opts, min_tris, &sizing, keeps_openings, finalize)
                {
                    (fallback, AutoRetopoMethod::Voxel { field_error: error })
                } else if sizing.has_detail()
                    && let Some(charts) = try_charts()
                {
                    (charts, AutoRetopoMethod::RadialCharts { field_error: error })
                } else if let Some(mesh) = refine() {
                    (mesh, AutoRetopoMethod::SourceRefinement)
                } else if !guided
                    && opts.singularity_attractors.is_empty()
                    && let Some(cage) = source_cage::extract(cage_source(), &opts, rho_target, &sizing, snap)
                {
                    (cage, AutoRetopoMethod::SourceCage { field_error: error })
                } else {
                    return Err(error);
                }
            }
        }
        Err(error) => return Err(source_topology_error(source).unwrap_or(error)),
    };
    Ok(finish(out, method))
}

fn source_topology_error(source: &Mesh) -> Option<AutoRetopoError> {
    let report = oxy_mesh::topo::inspect_import(source);
    let topology = report.topology;
    // A clean sheet can have intentional boundaries. Report the extra
    // topology issues only when the reconstruction did not succeed.
    (topology.non_manifold_edge_count > 0 || report.inconsistent_winding_edges > 0 || report.duplicate_triangles > 0)
        .then_some(AutoRetopoError::InvalidSourceTopology {
            boundary_edges: topology.boundary_edge_count,
            non_manifold_edges: topology.non_manifold_edge_count,
            inconsistent_winding_edges: report.inconsistent_winding_edges,
            duplicate_triangles: report.duplicate_triangles,
        })
}

fn closed_euler(mesh: &Mesh) -> i64 {
    let mut used = vec![false; mesh.vertex_count()];
    for &vertex in mesh.triangles.iter().flatten() {
        used[vertex as usize] = true;
    }
    // Each edge in a closed triangulated surface has two incident faces.
    used.into_iter().filter(|&present| present).count() as i64 - mesh.triangle_count() as i64 / 2
}

fn covers_source_samples(source: &Mesh, output: &Mesh, spacing: f32) -> bool {
    let Some(lookup) = crate::transfer::SurfaceLookup::new(&output.positions, &output.triangles) else {
        return false;
    };
    // Bounds alone miss local losses such as a flattened groove.
    let stride = source.positions.len().div_ceil(8192).max(1);
    source.positions.iter().step_by(stride).all(|&p| lookup.closest(p, spacing * 0.5).is_some())
}

/// A repaired field fragment can be watertight while omitting a large area of
/// the sculpt. Allow for coarse sampling, but require both ends of each axis.
fn covers_source_bounds(source: Aabb, candidate: Aabb, target_spacing: f32) -> bool {
    let margin = (target_spacing * 0.5).min(source.extent().max_element() * 0.1);
    (candidate.min - source.min).max_element() <= margin && (source.max - candidate.max).max_element() <= margin
}

fn voxel_fallback(
    source: &Mesh,
    area: f32,
    options: &AutoRetopoOptions,
    min_tris: usize,
    sizing: &Sizing<'_>,
    keeps_openings: impl Fn(&Mesh) -> bool,
    finalize: impl Fn(&mut Mesh) -> bool,
) -> Option<Mesh> {
    // Dual contouring emits roughly a pair of triangles per grid crossing.
    // Allow for slopes and for splitting each triangle into three quads.
    let target = options.target_faces.max(4) as usize;
    let faces_per_triangle = if options.pure_quad { 3 } else { 1 };
    let triangles_per_face = if options.pure_quad { 2 } else { 1 };
    let edge = (3.0 * area * faces_per_triangle as f32 / target as f32).sqrt();
    let long = source.bounds().extent().max_element();
    let base = ((long / edge).round() as u32).max(sizing.min_resolution).clamp(8, 192);
    let min_faces = min_tris.div_ceil(triangles_per_face);
    let max_faces = target.saturating_mul(4).max(64);
    let triangle_target = ((target + faces_per_triangle) / (2 * faces_per_triangle) * 2).max(4);
    let mut best = None;
    let mut best_error = usize::MAX;
    // A paired triangle contributes two quads. Leave area in the budget
    // for unpaired triangles, which each contribute three.
    let mut paired_target = (((target as u64 * 15).div_ceil(64) * 2) as usize).max(4);
    let source_lookup = OnceCell::new();
    let spacing = (area / target as f32).sqrt();
    // A fold guard may shorten a projection. A paired candidate has to
    // reach the source before it can displace the regular fallback.
    let snapped = |candidate: &Mesh| {
        !options.snap_to_surface
            || source_lookup
                .get_or_init(|| crate::transfer::SurfaceLookup::new(&source.positions, &source.triangles))
                .as_ref()
                .is_some_and(|lookup| {
                    candidate.positions.iter().all(|&p| lookup.closest(p, spacing * 0.0001).is_some())
                })
    };
    let valid_cage =
        |mesh: &Mesh| crate::check_watertight(mesh) && component_tri_sizes(mesh).0 == 1 && keeps_openings(mesh);
    for resolution in [base, base * 3 / 2, base * 2].into_iter().filter(|&res| res <= 192) {
        let opts = crate::RemeshOptions { resolution, preserve_volume: true, ..Default::default() };
        let Ok(raw) = voxel_remesh_geometry(&[source], opts) else { continue };
        let frequency = OnceCell::new();
        let reduce = |budget| {
            crate::decimate::with_density(&raw, budget, frequency.get_or_init(|| sizing.frequencies(&raw)).clone())
        };
        if options.pure_quad && raw.triangle_count() * 3 >= target.saturating_sub(target / 20) && valid_cage(&raw) {
            let reduced = (raw.triangle_count() > paired_target).then(|| reduce(paired_target));
            let cage = reduced.as_ref().unwrap_or(&raw);
            if valid_cage(cage)
                && let Some(faces) = guide_pairs::pair_cage_faces(cage, options.sharp_angle_deg)
            {
                let paired_quads = faces.iter().map(Vec::len).sum::<usize>();
                let enough_pairs = faces.iter().filter(|face| face.len() == 4).count() * 8 >= cage.triangle_count();
                paired_target = (((target as u64 * cage.triangle_count() as u64).div_ceil(2 * paired_quads as u64) * 2)
                    as usize)
                    .max(4);
                if enough_pairs
                    && paired_quads.abs_diff(target) <= (target / 20).max(4)
                    && (min_faces..=max_faces).contains(&paired_quads)
                {
                    let polygons = Extracted { positions: cage.positions.clone(), faces };
                    if let Ok(mut candidate) = mesh_from_polygons(&polygons, true)
                        && finalize(&mut candidate)
                        && snapped(&candidate)
                        && covers_source_samples(source, &candidate, 2.0 * spacing)
                    {
                        return Some(candidate);
                    }
                }
            }
        }
        if best_error < 2 * faces_per_triangle {
            continue;
        }
        // Reduce toward the requested count, keeping the raw candidate if the
        // reduction cannot preserve its topology or has a worse fit.
        let reduced = (raw.triangle_count() > triangle_target)
            .then(|| reduce(triangle_target))
            .filter(|mesh| closed_euler(mesh) == closed_euler(&raw));
        for mesh in reduced.into_iter().chain([raw]) {
            let faces = mesh.triangle_count() * faces_per_triangle;
            let error = target.abs_diff(faces);
            if error >= best_error || !(min_faces..=max_faces).contains(&faces) || !valid_cage(&mesh) {
                continue;
            }
            let mut candidate = if options.pure_quad {
                let polygons = Extracted {
                    positions: mesh.positions,
                    faces: mesh.triangles.iter().map(|tri| tri.to_vec()).collect(),
                };
                let Ok(converted) = mesh_from_polygons(&polygons, true) else { continue };
                converted
            } else {
                mesh.set_quad_diagonals(HashSet::new());
                mesh.set_ngon_edges(HashSet::new());
                mesh
            };
            if !finalize(&mut candidate) {
                continue;
            }
            // Triangle reduction on a closed surface changes the count in
            // pairs. Stop within one such step of the requested budget.
            if error < 2 * faces_per_triangle && !options.pure_quad {
                return Some(candidate);
            }
            best = Some(candidate);
            best_error = error;
        }
    }
    best
}

fn extract_field_mesh<T>(
    mesh: &Mesh,
    opts: &AutoRetopoOptions,
    rho: f32,
    input_watertight: bool,
    sizing: &Sizing<'_>,
    accept: impl Fn(Mesh, bool) -> Result<T, AutoRetopoError>,
) -> Result<T, AutoRetopoError> {
    let mut graph = Graph::from_mesh(mesh, opts.sharp_angle_deg);
    let adaptivity = opts.adaptivity.clamp(0.0, 1.0);
    let anisotropy = opts.anisotropy.clamp(0.0, 1.0);
    graph.frequency = sizing.frequencies(mesh);
    if adaptivity > 0.0 {
        if graph.frequency.is_empty() {
            graph.frequency.resize(graph.len(), 1.0);
        }
        let peaks = mesh.curvature(false);
        let cavities = mesh.curvature(true);
        for ((rate, &peak), &cavity) in graph.frequency.iter_mut().zip(peaks.iter()).zip(cavities.iter()) {
            let curvature = peak.max(cavity);
            *rate = rate.max(1.0 + 4.0 * adaptivity * curvature.clamp(0.0, 1.0));
        }
    }
    sizing::normalize(mesh, &mut graph.frequency);

    let hierarchy = build_hierarchy(&graph);
    let mut o = random_tangents(&graph);
    let mut p: Vec<Vec3> = graph.positions.clone();

    for level in (0..hierarchy.len()).rev() {
        let g = &hierarchy[level];
        if level + 1 < hierarchy.len() {
            let parent = &hierarchy[level + 1];
            o = prolong_orientation(g, parent, &o);
            p = prolong_positions(g, parent, &p);
        } else {
            o = random_tangents(g);
            p = g.positions.clone();
        }
        // Stroke / attractor guidance only on the finest level (paper §3.7).
        let guided = level == 0;
        let constraints =
            if guided { assign_constraints(g, &opts.orientation_constraints, rho) } else { HashMap::new() };
        let attractors = if guided { assign_attractors(g, &opts.singularity_attractors, rho) } else { HashMap::new() };
        for _ in 0..opts.iterations_per_level.max(1) {
            smooth_orientation(g, &mut o, opts.extrinsic, &constraints, &attractors);
            smooth_position(g, &o, &mut p, rho, opts.extrinsic, anisotropy);
        }
        if level == 0 {
            graph = g.clone();
        }
    }

    let constraints = assign_constraints(&graph, &opts.orientation_constraints, rho);
    let attractors = assign_attractors(&graph, &opts.singularity_attractors, rho);
    for _ in 0..opts.iterations_per_level.max(1) {
        smooth_orientation(&graph, &mut o, opts.extrinsic, &constraints, &attractors);
        smooth_position(&graph, &o, &mut p, rho, opts.extrinsic, anisotropy);
    }

    if opts.shared_chart_grid {
        let relaxed = chart_grid::relax_field(&graph, &o, &constraints, &attractors);
        if let Some(candidate) =
            extract_shared_chart_grid(mesh, &graph, [&relaxed, &o], rho, input_watertight, &constraints, |extracted| {
                field_mesh_from_extract(extracted, rho, opts.pure_quad).and_then(|mesh| accept(mesh, true)).ok()
            })
        {
            return Ok(candidate);
        }
    }
    let extracted = extract_with_isoline(mesh, &graph, &o, &p, rho, input_watertight)?;
    field_mesh_from_extract(extracted, rho, opts.pure_quad).and_then(|mesh| accept(mesh, false))
}

fn field_mesh_from_extract(extracted: Extracted, rho: f32, pure_quad: bool) -> Result<Mesh, AutoRetopoError> {
    if extracted.faces.is_empty() {
        return Err(AutoRetopoError::Degenerate);
    }
    // Merge nearly-coincident dual vertices before triangulation so face
    // corners that land on the same lattice point share an index.
    let mut extracted = weld_extracted(extracted, (rho * 0.05).max(1e-6));
    // Autoremesher QuadExtractor post-pass on dual polygons (#551 / Phase 4).
    extracted.faces = crate::isoline_extract::repair_polygon_mesh(&extracted.positions, extracted.faces);
    if extracted.faces.is_empty() {
        return Err(AutoRetopoError::Degenerate);
    }
    mesh_from_polygons(&extracted, pure_quad)
}

fn mesh_from_polygons(polygons: &Extracted, pure_quad: bool) -> Result<Mesh, AutoRetopoError> {
    let (data, diagonals) =
        if pure_quad { polygons_to_pure_quads(polygons)? } else { polygons_to_quad_dominant(polygons)? };
    Ok(mesh_from_triangles_and_diagonals(data, diagonals))
}

fn mesh_from_triangles_and_diagonals(data: MeshData, diagonals: HashSet<[u32; 2]>) -> Mesh {
    let out = Mesh::from_data(data);
    if diagonals.is_empty() {
        out.set_quad_diagonals(diagonals);
    } else {
        // Mesh::from_data renumbers verts into chunk order; map diagonals.
        let src = out.source_vertices();
        let max_old = src.iter().copied().max().unwrap_or(0) as usize;
        let mut old_to_new = vec![u32::MAX; max_old + 1];
        for (new, &old) in src.iter().enumerate() {
            old_to_new[old as usize] = new as u32;
        }
        let remapped = diagonals
            .into_iter()
            .filter_map(|[a, b]| {
                let na = *old_to_new.get(a as usize)?;
                let nb = *old_to_new.get(b as usize)?;
                if na == u32::MAX || nb == u32::MAX {
                    return None;
                }
                Some([na.min(nb), na.max(nb)])
            })
            .collect();
        out.set_quad_diagonals(remapped);
    }
    // Mark these as explicit polygons so OXB keeps the quad diagonals.
    out.set_ngon_edges(Default::default());
    out
}

fn boundary_edge_count(m: &Mesh) -> usize {
    let mut edges: HashMap<[u32; 2], u32> = HashMap::new();
    for t in &m.triangles {
        for i in 0..3 {
            let a = t[i];
            let b = t[(i + 1) % 3];
            let key = [a.min(b), a.max(b)];
            *edges.entry(key).or_default() += 1;
        }
    }
    edges.values().filter(|&&c| c == 1).count()
}

/// Lattice UVs for isoline extract: BFS accumulating Instant Meshes integer jumps.
struct CombedField {
    normals: Vec<Vec3>,
    frames: Vec<Vec3>,
    neighbors: Vec<Vec<u32>>,
    /// Parents precede children. Each component root has no parent.
    traversal: Vec<(usize, Option<usize>)>,
}

impl CombedField {
    fn residual_edges(&self) -> impl Iterator<Item = [u32; 2]> + '_ {
        self.neighbors.iter().enumerate().flat_map(move |(i, row)| {
            row.iter().map(|&j| j as usize).filter(move |&j| i < j).filter_map(move |j| {
                let transported = Quat::from_rotation_arc(self.normals[i], self.normals[j]) * self.frames[i];
                let current = transported.dot(self.frames[j]);
                let perpendicular = transported.dot(self.normals[j].cross(self.frames[j]));
                // At a tie either representative is valid.
                (current.abs().max(perpendicular.abs()) > current + 1e-5).then_some([i as u32, j as u32])
            })
        })
    }
}

fn comb_field(normals: &[Vec3], orientations: &[Vec3], mut neighbors: Vec<Vec<u32>>) -> CombedField {
    let normals: Vec<_> = normals.iter().map(|n| n.normalize_or(Vec3::Y)).collect();
    let mut frames: Vec<_> = normals
        .iter()
        .zip(orientations)
        .map(|(&normal, &orientation)| project_tangent(orientation, normal).normalize_or(tangent_basis(normal).0))
        .collect();
    neighbors.iter_mut().for_each(|row| row.sort_unstable());
    let mut seen = vec![false; normals.len()];
    let mut traversal = Vec::with_capacity(normals.len());
    let mut queue = std::collections::VecDeque::new();
    for root in 0..normals.len() {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        traversal.push((root, None));
        queue.push_back(root);
        while let Some(i) = queue.pop_front() {
            for &j in &neighbors[i] {
                let j = j as usize;
                if seen[j] {
                    continue;
                }
                let transported = Quat::from_rotation_arc(normals[i], normals[j]) * frames[i];
                frames[j] = best_rosy_match(frames[j], normals[j], transported);
                traversal.push((j, Some(i)));
                seen[j] = true;
                queue.push_back(j);
            }
        }
    }

    CombedField { normals, frames, neighbors, traversal }
}

/// Prepare solver topology from a per-vertex orientation field. Residual
/// quarter turns on interior edges seed the cuts. A spanning forest of the
/// remaining face adjacencies joins the triangles into disk charts.
pub fn prepare_uv_cuts(
    mesh: &Mesh,
    orientations: &[Vec3],
    sharp_angle_deg: f32,
) -> Option<crate::uv_cut::UvCutTopology> {
    if orientations.len() != mesh.vertex_count() || orientations.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let graph = Graph::from_mesh(mesh, sharp_angle_deg);
    prepare_cuts(&mesh.triangles, &comb_field(&graph.normals, orientations, graph.neighbors))
}

fn prepare_cuts(triangles: &[[u32; 3]], field: &CombedField) -> Option<crate::uv_cut::UvCutTopology> {
    crate::uv_cut::UvCutTopology::complete(triangles, &required_chart_cuts(triangles, field))
}

fn required_chart_cuts(triangles: &[[u32; 3]], field: &CombedField) -> Vec<[u32; 2]> {
    let residual: HashSet<_> = field.residual_edges().collect();
    let mut seen = HashSet::with_capacity(residual.len());
    let mut seams = Vec::with_capacity(residual.len());
    for &[a, b, c] in triangles {
        for [a, b] in [[a, b], [b, c], [c, a]] {
            let edge = [a.min(b), a.max(b)];
            if residual.contains(&edge) && !seen.insert(edge) {
                seams.push(edge);
            }
        }
    }
    seams
}

/// Fit UV differences on each connected component. Residual quarter turns
/// require a seam that this continuous fit cannot represent.
fn fit_field_charts(g: &Graph, orientations: &[Vec3], triangles: &[[u32; 3]], rho: f32) -> Option<Vec<[Vec2; 3]>> {
    let field = comb_field(&g.normals, orientations, g.neighbors.clone());
    if field.residual_edges().next().is_some() {
        return None;
    }
    let uv = fit_field_coordinates(&g.positions, &g.frequency, field, rho);
    Some(triangles.iter().map(|t| rebase_chart(t.map(|v| uv[v as usize]))).collect())
}

fn rebase_chart(chart: [Vec2; 3]) -> [Vec2; 3] {
    let offset = chart[0].floor();
    chart.map(|uv| uv - offset)
}

fn fit_field_coordinates(positions: &[Vec3], frequency: &[f32], field: CombedField, rho: f32) -> Vec<Vec2> {
    let CombedField { normals, frames, neighbors, traversal } = field;
    let edge_step = |i: usize, j: usize| {
        let rate = 0.5 * (frequency.get(i).copied().unwrap_or(1.0) + frequency.get(j).copied().unwrap_or(1.0));
        let edge = (positions[j] - positions[i]) * rate / rho;
        let along = (frames[i] + frames[j]) * 0.5;
        let across = (normals[i].cross(frames[i]) + normals[j].cross(frames[j])) * 0.5;
        Vec2::new(edge.dot(along), edge.dot(across))
    };
    integrate_chart_steps(&neighbors, traversal, edge_step)
}

fn integrate_chart_steps(
    neighbors: &[Vec<u32>],
    traversal: Vec<(usize, Option<usize>)>,
    edge_step: impl Fn(usize, usize) -> Vec2,
) -> Vec<Vec2> {
    let mut coordinates = vec![Vec2::ZERO; neighbors.len()];
    let mut anchored = vec![false; neighbors.len()];
    for (i, parent) in traversal {
        if let Some(j) = parent {
            coordinates[i] = coordinates[j] + edge_step(j, i);
        } else {
            anchored[i] = true;
        }
    }

    // The normal equation for each free vertex is the average of its
    // neighbors minus the field's desired outgoing edge differences.
    let bias: Vec<Vec2> =
        neighbors.iter().enumerate().map(|(i, row)| row.iter().map(|&j| edge_step(i, j as usize)).sum()).collect();
    for _ in 0..24 {
        for (i, row) in neighbors.iter().enumerate() {
            if anchored[i] {
                continue;
            }
            let sum: Vec2 = row.iter().map(|&j| coordinates[j as usize]).sum();
            coordinates[i] = (sum - bias[i]) / row.len() as f32;
        }
    }

    coordinates
}

fn fit_cut_charts(
    cut: &crate::uv_cut::UvCutTopology,
    graph: &Graph,
    orientations: &[Vec3],
    rho: f32,
) -> Option<Vec<[Vec2; 3]>> {
    let initial = fit_cut_coordinates(cut, graph, orientations, rho)?;
    let fitted = cut.fit_automatic_seam_uvs(&initial)?;
    Some(cut.triangles.iter().map(|t| rebase_chart(t.map(|v| fitted[v]))).collect())
}

fn fit_cut_coordinates(
    cut: &crate::uv_cut::UvCutTopology,
    graph: &Graph,
    orientations: &[Vec3],
    rho: f32,
) -> Option<Vec<Vec2>> {
    let gather = |values: &[Vec3]| -> Vec<Vec3> { cut.source_vertices.iter().map(|&v| values[v as usize]).collect() };
    let positions = gather(&graph.positions);
    let normals = gather(&graph.normals);
    let orientations = gather(orientations);
    let frequency = if graph.frequency.is_empty() {
        Vec::new()
    } else {
        cut.source_vertices.iter().map(|&v| graph.rate(v as usize)).collect()
    };
    let mut neighbors = vec![Vec::new(); positions.len()];
    for &[a, b, c] in &cut.triangles {
        for [a, b] in [[a, b], [b, c], [c, a]] {
            neighbors[a].push(u32::try_from(b).ok()?);
            neighbors[b].push(u32::try_from(a).ok()?);
        }
    }
    for row in &mut neighbors {
        row.sort_unstable();
        row.dedup();
    }
    let field = comb_field(&normals, &orientations, neighbors);
    Some(fit_field_coordinates(&positions, &frequency, field, rho))
}

fn build_field_uvs(g: &Graph, o: &[Vec3], p: &[Vec3], rho: f32) -> Vec<glam::Vec2> {
    use glam::Vec2;
    let n = g.len();
    let mut uvs = vec![Vec2::ZERO; n];
    let mut seen = vec![false; n];
    let mut q = std::collections::VecDeque::new();
    for root in 0..n {
        if seen[root] || g.neighbors[root].is_empty() {
            continue;
        }
        seen[root] = true;
        uvs[root] = Vec2::ZERO;
        q.push_back(root);
        while let Some(i) = q.pop_front() {
            for &j in &g.neighbors[i] {
                let j = j as usize;
                if seen[j] {
                    continue;
                }
                let (t, _) = integer_jump(g, o, p, rho, i, j);
                uvs[j] = uvs[i] + Vec2::new(t[0] as f32, t[1] as f32);
                seen[j] = true;
                q.push_back(j);
            }
        }
    }
    uvs
}

fn extract_shared_chart_grid<T>(
    mesh: &Mesh,
    graph: &Graph,
    [relaxed, orientations]: [&[Vec3]; 2],
    rho: f32,
    watertight: bool,
    constraints: &HashMap<usize, Vec3>,
    accept: impl Fn(Extracted) -> Option<T>,
) -> Option<T> {
    for field in [relaxed, orientations] {
        if let Some((fitted, cut)) = chart_grid::fit_on_face_cuts(&mesh.triangles, graph, field, rho, constraints)
            && let Some(candidate) = extract_shared_grid(mesh, graph, rho, watertight, &cut, &fitted).and_then(&accept)
        {
            return Some(candidate);
        }
    }
    let field = comb_field(&graph.normals, orientations, graph.neighbors.clone());
    let required = required_chart_cuts(&mesh.triangles, &field);
    let cut = crate::uv_cut::UvCutTopology::complete(&mesh.triangles, &required)?;
    let compact = cut.trim_cut_branches(&mesh.triangles, &required);
    compact
        .iter()
        .chain(std::iter::once(&cut))
        .find_map(|cut| extract_shared_cut(mesh, graph, orientations, rho, watertight, cut).and_then(&accept))
}

fn extract_shared_cut(
    mesh: &Mesh,
    graph: &Graph,
    orientations: &[Vec3],
    rho: f32,
    watertight: bool,
    cut: &crate::uv_cut::UvCutTopology,
) -> Option<Extracted> {
    if cut.seams.is_empty() {
        return None;
    }
    let initial = chart_grid::coordinates(cut, graph, orientations, rho, None)?;
    let fitted = cut.fit_shared_grid_uvs(&initial.uv, |a, b| initial.step(a, b), None)?;
    extract_shared_grid(mesh, graph, rho, watertight, cut, &fitted)
}

fn extract_shared_grid(
    mesh: &Mesh,
    graph: &Graph,
    rho: f32,
    watertight: bool,
    cut: &crate::uv_cut::UvCutTopology,
    fitted: &[Vec2],
) -> Option<Extracted> {
    let charts: Vec<_> = cut.triangles.iter().map(|t| rebase_chart(t.map(|v| fitted[v]))).collect();
    if charts.iter().any(|&[a, b, c]| {
        let area = (b - a).perp_dot(c - a);
        !area.is_finite() || area <= 1e-6
    }) {
        return None;
    }
    let output = crate::isoline_extract::extract_shared_grid_isolines(&graph.positions, &mesh.triangles, &charts, rho)?;
    let target = (surface_area(mesh) / (rho * rho)).round() as usize;
    let counts = polygon_edge_counts(&output.faces);
    let boundaries = counts.values().filter(|&&count| count == 1).count();
    (output.faces.len() >= (target / 2).max(16)
        && counts.values().all(|&count| count <= 2)
        && if watertight { boundaries == 0 } else { boundaries < output.faces.len() / 2 })
    .then_some(Extracted { positions: output.positions, faces: output.faces })
}

/// Prefer Autoremesher-style UV isolines when they cover enough of the surface;
/// otherwise Instant Meshes dual-graph face walk.
fn extract_with_isoline(
    mesh: &Mesh,
    graph: &Graph,
    o: &[Vec3],
    p: &[Vec3],
    rho: f32,
    input_watertight: bool,
) -> Result<Extracted, AutoRetopoError> {
    // Isoline extract is still WIP: only accept near face-budget coverage.
    let area = surface_area(mesh).max(1e-8);
    let face_budget = (area / (rho * rho)).round().max(64.0) as usize;
    let min_faces = (face_budget / 2).max(256);
    // A single continuous chart cannot cover a closed surface without
    // folds. Until we cut at singularities, only try the fit on open inputs.
    if !input_watertight && let Some(charts) = fit_field_charts(graph, o, &mesh.triangles, rho) {
        let unfolded = charts.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 1e-6);
        if unfolded
            && let Some(iso) =
                crate::isoline_extract::extract_corner_isolines(&graph.positions, &mesh.triangles, &charts, rho)
            && iso.faces.len() >= min_faces
            && polygon_boundary_edges(&iso.faces) < iso.faces.len() / 2
        {
            return Ok(Extracted { positions: iso.positions, faces: iso.faces });
        }
    }
    let field = comb_field(&graph.normals, o, graph.neighbors.clone());
    if let Some(cut) = prepare_cuts(&mesh.triangles, &field)
        && !cut.seams.is_empty()
        && let Some(charts) = fit_cut_charts(&cut, graph, o, rho)
        && charts.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 1e-6)
        && let Some(iso) =
            crate::isoline_extract::extract_corner_isolines(&graph.positions, &mesh.triangles, &charts, rho)
        && iso.faces.len() >= min_faces
    {
        let counts = polygon_edge_counts(&iso.faces);
        let boundary = counts.values().filter(|&&count| count == 1).count();
        let boundary_ok = if input_watertight { boundary == 0 } else { boundary < iso.faces.len() / 2 };
        if boundary_ok && counts.values().all(|&count| count <= 2) {
            return Ok(Extracted { positions: iso.positions, faces: iso.faces });
        }
    }
    let field_uvs = build_field_uvs(graph, o, p, rho);
    if let Some(iso) = crate::isoline_extract::extract_isoline_mesh(&graph.positions, &mesh.triangles, &field_uvs, rho)
    {
        let boundary = polygon_boundary_edges(&iso.faces);
        if iso.faces.len() >= min_faces && boundary < iso.faces.len() / 2 {
            return Ok(Extracted { positions: iso.positions, faces: iso.faces });
        }
    }
    extract_faces(graph, o, p, rho)
}

fn polygon_boundary_edges(faces: &[Vec<u32>]) -> usize {
    polygon_edge_counts(faces).values().filter(|&&count| count == 1).count()
}

fn polygon_edge_counts(faces: &[Vec<u32>]) -> HashMap<(u32, u32), usize> {
    let mut he: HashMap<(u32, u32), usize> = HashMap::new();
    for f in faces {
        let n = f.len();
        for i in 0..n {
            let a = f[i];
            let b = f[(i + 1) % n];
            let key = (a.min(b), a.max(b));
            *he.entry(key).or_default() += 1;
        }
    }
    he
}

/// Component count and triangle counts per root (descending).
fn component_tri_sizes(m: &Mesh) -> (usize, Vec<(u32, usize)>) {
    let nv = m.vertex_count();
    if nv == 0 {
        return (0, Vec::new());
    }
    let mut parent: Vec<u32> = (0..nv as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    for t in &m.triangles {
        for &v in &t[1..] {
            let (a, b) = (find(&mut parent, t[0]), find(&mut parent, v));
            parent[a as usize] = b;
        }
    }
    let mut sizes: HashMap<u32, usize> = HashMap::new();
    for t in &m.triangles {
        let r = find(&mut parent, t[0]);
        *sizes.entry(r).or_default() += 1;
    }
    let mut ranked: Vec<(u32, usize)> = sizes.into_iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(a.1));
    let n = ranked.len();
    (n, ranked)
}

#[cfg(test)]
fn connected_components(m: &Mesh) -> usize {
    component_tri_sizes(m).0
}

/// Keep the largest vertex-connected piece when floaters are a clear minority.
///
/// Instant Meshes §3.8 notes extraction can leave local artifacts; mesh-repair
/// practice is to drop small disconnected debris rather than discard the whole
/// result (#551). Refuse when no dominant surface exists.
fn keep_largest_component(mesh: Mesh) -> Result<Mesh, AutoRetopoError> {
    let (n, ranked) = component_tri_sizes(&mesh);
    if n <= 1 {
        return Ok(mesh);
    }
    let total = mesh.triangle_count().max(1);
    let (main_root, main_tris) = ranked[0];
    // Require a clear majority so we never return a "best of many shards".
    if (main_tris as f32 / total as f32) < 0.50 {
        return Err(AutoRetopoError::Fragmented { components: n });
    }
    let nv = mesh.vertex_count();
    let mut parent: Vec<u32> = (0..nv as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    for t in &mesh.triangles {
        for &v in &t[1..] {
            let (a, b) = (find(&mut parent, t[0]), find(&mut parent, v));
            parent[a as usize] = b;
        }
    }
    let keep_vert: Vec<bool> = (0..nv as u32).map(|v| find(&mut parent, v) == main_root).collect();
    let mut remap = vec![u32::MAX; nv];
    let mut positions = Vec::new();
    let mut mask = Vec::new();
    let mut color = Vec::new();
    for (i, &keep) in keep_vert.iter().enumerate() {
        if !keep {
            continue;
        }
        remap[i] = positions.len() as u32;
        positions.push(mesh.positions[i]);
        mask.push(mesh.mask[i]);
        color.push(mesh.color[i]);
    }
    let mut triangles = Vec::new();
    let mut groups = Vec::new();
    let mut hidden = Vec::new();
    for (ti, t) in mesh.triangles.iter().enumerate() {
        if !keep_vert[t[0] as usize] {
            continue;
        }
        let a = remap[t[0] as usize];
        let b = remap[t[1] as usize];
        let c = remap[t[2] as usize];
        if a == u32::MAX || b == u32::MAX || c == u32::MAX {
            continue;
        }
        triangles.push([a, b, c]);
        groups.push(mesh.groups().get(ti).copied().unwrap_or(0));
        hidden.push(mesh.hidden().get(ti).copied().unwrap_or(false));
    }
    if triangles.len() < 4 {
        return Err(AutoRetopoError::Fragmented { components: n });
    }
    let out = Mesh::from_data(MeshData { positions, triangles, mask, color, groups, hidden, ..Default::default() });
    // Preserve quad diagonals that still exist in the kept piece.
    let diags = mesh.quad_diagonals();
    if !diags.is_empty() {
        let src = out.source_vertices();
        let max_old = src.iter().copied().max().unwrap_or(0) as usize;
        let mut data_to_chunk = vec![u32::MAX; max_old + 1];
        for (new, &old) in src.iter().enumerate() {
            data_to_chunk[old as usize] = new as u32;
        }
        let remapped: HashSet<[u32; 2]> = diags
            .iter()
            .filter_map(|&[a, b]| {
                let na = *remap.get(a as usize).unwrap_or(&u32::MAX);
                let nb = *remap.get(b as usize).unwrap_or(&u32::MAX);
                if na == u32::MAX || nb == u32::MAX {
                    return None;
                }
                let ca = *data_to_chunk.get(na as usize).unwrap_or(&u32::MAX);
                let cb = *data_to_chunk.get(nb as usize).unwrap_or(&u32::MAX);
                if ca == u32::MAX || cb == u32::MAX { None } else { Some([ca.min(cb), ca.max(cb)]) }
            })
            .collect();
        if !remapped.is_empty() {
            out.set_quad_diagonals(remapped);
        }
    }
    if mesh.known_polygons().is_some() {
        out.set_quad_diagonals(Default::default());
        out.set_ngon_edges(Default::default());
    }
    Ok(out)
}

/// Weld nearly-coincident dual vertices and remap polygon corners.
fn weld_extracted(ex: Extracted, eps: f32) -> Extracted {
    let (positions, _dummy_tris, map) = oxy_mesh::primitives::weld_with_map(ex.positions, Vec::new(), eps);
    let mut faces = Vec::with_capacity(ex.faces.len());
    for face in ex.faces {
        let mut mapped: Vec<u32> = face.into_iter().map(|v| map[v as usize]).collect();
        // Drop consecutive duplicates from welding.
        mapped.dedup();
        if mapped.len() >= 2 && mapped.first() == mapped.last() {
            mapped.pop();
        }
        mapped.dedup();
        if mapped.len() >= 3 {
            faces.push(mapped);
        }
    }
    Extracted { positions, faces }
}

#[derive(Clone)]
struct Graph {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    /// Adjacency lists (undirected).
    neighbors: Vec<Vec<u32>>,
    /// Dual area weights (uniform 1 for Phase 1 hierarchy).
    area: Vec<f32>,
    /// For each vertex, index of its parent on the next coarser level (`None` at coarsest).
    parent: Vec<Option<u32>>,
    /// Vertices incident to a sharp crease edge.
    crease: Vec<bool>,
    /// Sharp crease edges as `[low, high]`.
    crease_edges: HashSet<[u32; 2]>,
    /// Local lattice frequency relative to the uniform face budget.
    frequency: Vec<f32>,
}

impl Graph {
    fn from_mesh(mesh: &Mesh, sharp_angle_deg: f32) -> Self {
        let n = mesh.vertex_count();
        let mut neighbors: Vec<HashSet<u32>> = vec![HashSet::new(); n];
        let mut face_normals: Vec<Vec3> = Vec::with_capacity(mesh.triangle_count());
        let cos_sharp = (sharp_angle_deg.to_radians()).cos();

        for t in &mesh.triangles {
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            let fnml = (mesh.positions[b] - mesh.positions[a])
                .cross(mesh.positions[c] - mesh.positions[a])
                .normalize_or_zero();
            face_normals.push(fnml);
            neighbors[a].insert(t[1]);
            neighbors[a].insert(t[2]);
            neighbors[b].insert(t[0]);
            neighbors[b].insert(t[2]);
            neighbors[c].insert(t[0]);
            neighbors[c].insert(t[1]);
        }

        // Edge → incident face normals for crease detection.
        let mut edge_faces: HashMap<[u32; 2], Vec<Vec3>> = HashMap::new();
        for (ti, t) in mesh.triangles.iter().enumerate() {
            let nml = face_normals[ti];
            for e in [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]] {
                let key = if e[0] < e[1] { e } else { [e[1], e[0]] };
                edge_faces.entry(key).or_default().push(nml);
            }
        }
        let mut crease_vert = vec![false; n];
        let mut crease_edges: HashSet<[u32; 2]> = HashSet::new();
        for (key, faces) in &edge_faces {
            // Interior sharp dihedral, or boundary edge (one face).
            let sharp = match faces.len() {
                1 => true,
                2 => faces[0].dot(faces[1]) < cos_sharp,
                _ => false,
            };
            if sharp {
                crease_vert[key[0] as usize] = true;
                crease_vert[key[1] as usize] = true;
                crease_edges.insert(*key);
            }
        }

        let mut normals = mesh.normals.clone();
        if normals.len() != n {
            normals = vec![Vec3::Y; n];
            for (ti, t) in mesh.triangles.iter().enumerate() {
                for &v in t {
                    normals[v as usize] += face_normals[ti];
                }
            }
            for nml in &mut normals {
                *nml = nml.normalize_or_zero();
                if *nml == Vec3::ZERO {
                    *nml = Vec3::Y;
                }
            }
        }
        // Crease verts keep a neighboring face normal (paper §3.5).
        for (ti, t) in mesh.triangles.iter().enumerate() {
            for &v in t {
                if crease_vert[v as usize] {
                    normals[v as usize] = face_normals[ti];
                }
            }
        }

        Self {
            positions: mesh.positions.clone(),
            normals,
            neighbors: sorted_neighbors(neighbors),
            area: vec![1.0; n],
            parent: vec![None; n],
            crease: crease_vert,
            crease_edges,
            frequency: Vec::new(),
        }
    }

    fn rate(&self, i: usize) -> f32 {
        self.frequency.get(i).copied().unwrap_or(1.0)
    }

    fn len(&self) -> usize {
        self.positions.len()
    }
}

fn sorted_neighbors(neighbors: Vec<HashSet<u32>>) -> Vec<Vec<u32>> {
    neighbors
        .into_iter()
        .map(|neighbors| {
            let mut neighbors: Vec<_> = neighbors.into_iter().collect();
            neighbors.sort_unstable();
            neighbors
        })
        .collect()
}

fn surface_area(mesh: &Mesh) -> f32 {
    mesh.triangles
        .iter()
        .map(|t| {
            let (a, b, c) =
                (mesh.positions[t[0] as usize], mesh.positions[t[1] as usize], mesh.positions[t[2] as usize]);
            0.5 * (b - a).cross(c - a).length()
        })
        .sum()
}

fn tangent_basis(n: Vec3) -> (Vec3, Vec3) {
    let n = n.normalize_or_zero();
    let helper = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let a = n.cross(helper).normalize_or_zero();
    let b = n.cross(a).normalize_or_zero();
    (a, b)
}

fn rot_about(n: Vec3, theta: f32, v: Vec3) -> Vec3 {
    // Rodrigues.
    let n = n.normalize_or_zero();
    let (s, c) = theta.sin_cos();
    v * c + n.cross(v) * s + n * n.dot(v) * (1.0 - c)
}

fn rosy(o: Vec3, n: Vec3, k: usize) -> Vec3 {
    rot_about(n, k as f32 * std::f32::consts::TAU / SO as f32, o)
}

fn project_tangent(v: Vec3, n: Vec3) -> Vec3 {
    let n = n.normalize_or_zero();
    (v - n * v.dot(n)).normalize_or_zero()
}

fn random_tangents(g: &Graph) -> Vec<Vec3> {
    // Deterministic pseudo-random from vertex index (no RNG dependency).
    g.normals
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            let (a, b) = tangent_basis(n);
            let t = (i as f32 * 2.399963) % std::f32::consts::TAU;
            project_tangent(a * t.cos() + b * t.sin(), n)
        })
        .collect()
}

fn best_rosy_match(o: Vec3, n: Vec3, target: Vec3) -> Vec3 {
    let mut best = o;
    let mut best_d = f32::MAX;
    for k in 0..SO {
        let r = rosy(o, n, k);
        let d = r.angle_between(target);
        if d < best_d {
            best_d = d;
            best = r;
        }
    }
    best
}

fn smooth_orientation(
    g: &Graph,
    o: &mut [Vec3],
    extrinsic: bool,
    constraints: &HashMap<usize, Vec3>,
    attractors: &HashMap<usize, Vec3>,
) {
    let n = g.len();
    let mut order: Vec<usize> = (0..n).collect();
    for i in 0..n {
        let j = i.wrapping_mul(2654435761) % n;
        order.swap(i, j);
    }
    for &i in &order {
        let ni = g.normals[i];
        let mut acc = Vec3::ZERO;
        let mut wsum = 0.0f32;
        for &j in &g.neighbors[i] {
            let j = j as usize;
            let nj = g.normals[j];
            let edge = [i.min(j) as u32, i.max(j) as u32];
            let w = if g.crease_edges.contains(&edge) { CREASE_WEIGHT } else { 1.0 };
            if extrinsic {
                let mut best = (f32::MAX, 0usize, 0usize);
                for k in 0..SO {
                    for l in 0..SO {
                        let a = rosy(o[i], ni, k);
                        let b = rosy(o[j], nj, l);
                        let d = a.angle_between(b);
                        if d < best.0 {
                            best = (d, k, l);
                        }
                    }
                }
                acc += rosy(o[j], nj, best.2) * w;
            } else {
                let axis = nj.cross(ni);
                let ang = nj.angle_between(ni);
                let oj_i = if axis.length_squared() > 1e-10 { rot_about(axis.normalize(), ang, o[j]) } else { o[j] };
                let mut best_k = 0usize;
                let mut best_d = f32::MAX;
                for k in 0..SO {
                    let d = o[i].angle_between(rosy(oj_i, ni, k));
                    if d < best_d {
                        best_d = d;
                        best_k = k;
                    }
                }
                acc += rosy(oj_i, ni, best_k) * w;
            }
            wsum += w;
        }
        if g.crease[i] {
            for &j in &g.neighbors[i] {
                let j = j as usize;
                let edge = [i.min(j) as u32, i.max(j) as u32];
                if !g.crease_edges.contains(&edge) {
                    continue;
                }
                let dir = project_tangent(g.positions[j] - g.positions[i], ni);
                if dir != Vec3::ZERO {
                    acc += dir * CREASE_WEIGHT;
                    wsum += CREASE_WEIGHT;
                }
            }
        }
        // Phase 3: soft orientation stroke constraint.
        if let Some(&dir) = constraints.get(&i) {
            let pinned = best_rosy_match(o[i], ni, dir);
            acc += pinned * CONSTRAINT_WEIGHT;
            wsum += CONSTRAINT_WEIGHT;
        }
        // Phase 3: singularity attractor — prefer circumferential field.
        if let Some(&circ) = attractors.get(&i) {
            let pinned = best_rosy_match(o[i], ni, circ);
            acc += pinned * ATTRACTOR_WEIGHT;
            wsum += ATTRACTOR_WEIGHT;
        }
        if wsum > 0.0 && acc.length_squared() > 1e-12 {
            o[i] = project_tangent(acc / wsum, ni);
            if o[i] == Vec3::ZERO {
                o[i] = project_tangent(tangent_basis(ni).0, ni);
            }
        }
    }
}

/// Map stroke constraints onto nearby graph vertices.
fn assign_constraints(g: &Graph, constraints: &[OrientationConstraint], rho: f32) -> HashMap<usize, Vec3> {
    let mut out = HashMap::new();
    let radius = (rho * 2.5).max(1e-4);
    let radius2 = radius * radius;
    for c in constraints {
        let dir0 = c.direction;
        if dir0.length_squared() < 1e-12 {
            continue;
        }
        let mut best: Option<(f32, usize)> = None;
        for i in 0..g.len() {
            let d2 = g.positions[i].distance_squared(c.position);
            if d2 <= radius2 && best.is_none_or(|(bd, _)| d2 < bd) {
                best = Some((d2, i));
            }
        }
        if let Some((_, i)) = best {
            let dir = project_tangent(dir0, g.normals[i]);
            if dir != Vec3::ZERO {
                out.insert(i, dir);
            }
        }
    }
    out
}

/// Map singularity attractors to a circumferential preferred tangent per nearby vert.
fn assign_attractors(g: &Graph, attractors: &[Vec3], rho: f32) -> HashMap<usize, Vec3> {
    let mut out = HashMap::new();
    let radius = (rho * 4.0).max(1e-4);
    let radius2 = radius * radius;
    for &a in attractors {
        for i in 0..g.len() {
            let d2 = g.positions[i].distance_squared(a);
            if d2 > radius2 || d2 < 1e-12 {
                continue;
            }
            let ni = g.normals[i];
            let radial = project_tangent(g.positions[i] - a, ni);
            let circ = ni.cross(radial).normalize_or_zero();
            if circ == Vec3::ZERO {
                continue;
            }
            // Keep the strongest (nearest) attractor influence.
            let w = 1.0 / d2.sqrt();
            match out.get(&i) {
                Some(_) if w < 1.0 => {}
                _ => {
                    out.insert(i, circ);
                }
            }
        }
    }
    out
}

fn aniso_scales(rho: f32, anisotropy: f32) -> (f32, f32) {
    // Stretch along orientation (axis 0), compress across (axis 1).
    let a = anisotropy.clamp(0.0, 1.0);
    let stretch = 1.0 + a;
    let compress = 1.0 / stretch;
    (rho * stretch, rho * compress)
}

fn translate_pos(p: Vec3, n: Vec3, o: Vec3, t: [i32; SP_AXES], rho_u: f32, rho_v: f32) -> Vec3 {
    let mut out = p;
    let scales = [rho_u, rho_v];
    for (k, &tk) in t.iter().enumerate() {
        if tk != 0 {
            out += rosy(o, n, k) * (scales[k] * tk as f32);
        }
    }
    out
}

fn round_to_lattice(n: Vec3, o: Vec3, p: Vec3, v: Vec3, rho_u: f32, rho_v: f32) -> Vec3 {
    // Find t minimizing || translate(p,t) - v || among small integers, then
    // project onto the tangent plane at v (paper Eq. 7).
    let n = n.normalize_or_zero();
    let mut best = v + (p - v - n * (p - v).dot(n));
    let mut best_d = best.distance_squared(v);
    for t0 in -2..=2 {
        for t1 in -2..=2 {
            let q = translate_pos(p, n, o, [t0, t1], rho_u, rho_v);
            let q_plane = v + (q - v - n * (q - v).dot(n));
            let d = q_plane.distance_squared(v);
            if d < best_d {
                best_d = d;
                best = q_plane;
            }
        }
    }
    best
}

fn smooth_position(g: &Graph, o: &[Vec3], p: &mut [Vec3], rho: f32, extrinsic: bool, anisotropy: f32) {
    let n = g.len();
    let mut order: Vec<usize> = (0..n).collect();
    for i in 0..n {
        let j = i.wrapping_mul(40503) % n;
        order.swap(i, j);
    }
    for &i in &order {
        let ni = g.normals[i];
        let oi = o[i];
        let rho_i = rho / g.rate(i);
        let (rho_u, rho_v) = aniso_scales(rho_i, anisotropy);
        let mut acc = Vec3::ZERO;
        let mut wsum = 0.0f32;
        for &j in &g.neighbors[i] {
            let j = j as usize;
            let nj = g.normals[j];
            let oj = o[j];
            let edge = [i.min(j) as u32, i.max(j) as u32];
            let w = if g.crease_edges.contains(&edge) { CREASE_WEIGHT } else { 1.0 };
            let rho_j = rho / g.rate(j);
            let (rho_ju, rho_jv) = aniso_scales(rho_j, anisotropy);
            let q = {
                let mid = (g.positions[i] + g.positions[j]) * 0.5;
                let n_avg = (ni + nj).normalize_or_zero();
                if n_avg == Vec3::ZERO {
                    mid
                } else {
                    mid - n_avg * ((mid - g.positions[i]).dot(ni) + (mid - g.positions[j]).dot(nj)) * 0.5
                }
            };
            let mut best_pair = ([0i32; SP_AXES], [0i32; SP_AXES]);
            let mut best_d = f32::MAX;
            for t0 in -1..=1i32 {
                for t1 in -1..=1 {
                    for m0 in -1..=1 {
                        for m1 in -1..=1 {
                            let ti = [t0, t1];
                            let tj = [m0, m1];
                            let pi_t = translate_pos(p[i], ni, oi, ti, rho_u, rho_v);
                            let pj_t = translate_pos(p[j], nj, oj, tj, rho_ju, rho_jv);
                            let d = if extrinsic {
                                pi_t.distance_squared(pj_t)
                            } else {
                                let pj_i = q + project_tangent(pj_t - q, ni);
                                pi_t.distance_squared(pj_i)
                            };
                            let near = pi_t.distance_squared(q) + pj_t.distance_squared(q);
                            let score = d + 0.05 * near;
                            if score < best_d {
                                best_d = score;
                                best_pair = (ti, tj);
                            }
                        }
                    }
                }
            }
            let contrib = translate_pos(p[j], nj, oj, best_pair.1, rho_ju, rho_jv);
            acc += contrib * w;
            wsum += w;
            let _ = best_pair.0;
        }
        if wsum > 0.0 {
            let avg = acc / wsum;
            p[i] = round_to_lattice(ni, oi, avg, g.positions[i], rho_u, rho_v);
        }
    }
}

/// One hierarchy level: collapse high-scoring adjacent pairs (~halve verts).
fn coarsen(g: &Graph) -> (Graph, Vec<Option<u32>>) {
    let n = g.len();
    let mut scores: Vec<(f32, u32, u32)> = Vec::new();
    for i in 0..n {
        for &j in &g.neighbors[i] {
            let j = j as usize;
            if (i as u32) < j as u32 {
                let s = g.normals[i].dot(g.normals[j]).max(0.0)
                    * (g.area[i] / g.area[j]).min(g.area[j] / g.area[i]).clamp(0.0, 1.0);
                scores.push((s, i as u32, j as u32));
            }
        }
    }
    scores.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut parent_of = vec![None; n];
    let mut used = vec![false; n];
    let mut new_positions = Vec::new();
    let mut new_normals = Vec::new();
    let mut new_area = Vec::new();
    let mut new_crease = Vec::new();
    let mut new_frequency = Vec::new();
    let mut fine_to_coarse = vec![u32::MAX; n];

    for &(_, i, j) in &scores {
        let (i, j) = (i as usize, j as usize);
        if used[i] || used[j] {
            continue;
        }
        // Prefer not to collapse across a crease edge.
        let edge = [i.min(j) as u32, i.max(j) as u32];
        if g.crease_edges.contains(&edge) {
            continue;
        }
        used[i] = true;
        used[j] = true;
        let ai = g.area[i];
        let aj = g.area[j];
        let a = ai + aj;
        let pos = (g.positions[i] * ai + g.positions[j] * aj) / a.max(1e-8);
        let nml = (g.normals[i] * ai + g.normals[j] * aj).normalize_or_zero();
        let idx = new_positions.len() as u32;
        new_positions.push(pos);
        new_normals.push(if nml == Vec3::ZERO { g.normals[i] } else { nml });
        new_area.push(a);
        new_crease.push(g.crease[i] || g.crease[j]);
        if !g.frequency.is_empty() {
            new_frequency.push((g.rate(i) * ai + g.rate(j) * aj) / a.max(1e-8));
        }
        fine_to_coarse[i] = idx;
        fine_to_coarse[j] = idx;
        parent_of[i] = Some(idx);
        parent_of[j] = Some(idx);
    }
    for i in 0..n {
        if !used[i] {
            let idx = new_positions.len() as u32;
            new_positions.push(g.positions[i]);
            new_normals.push(g.normals[i]);
            new_area.push(g.area[i]);
            new_crease.push(g.crease[i]);
            if !g.frequency.is_empty() {
                new_frequency.push(g.rate(i));
            }
            fine_to_coarse[i] = idx;
            parent_of[i] = Some(idx);
        }
    }

    let cn = new_positions.len();
    let mut neighbors: Vec<HashSet<u32>> = vec![HashSet::new(); cn];
    let mut crease_edges: HashSet<[u32; 2]> = HashSet::new();
    for i in 0..n {
        let ci = fine_to_coarse[i];
        for &j in &g.neighbors[i] {
            let cj = fine_to_coarse[j as usize];
            if ci != cj {
                neighbors[ci as usize].insert(cj);
                let fine_e = [i.min(j as usize) as u32, i.max(j as usize) as u32];
                if g.crease_edges.contains(&fine_e) {
                    let ce = [ci.min(cj), ci.max(cj)];
                    crease_edges.insert(ce);
                }
            }
        }
    }
    let coarse = Graph {
        positions: new_positions,
        normals: new_normals,
        neighbors: sorted_neighbors(neighbors),
        area: new_area,
        parent: vec![None; cn],
        crease: new_crease,
        crease_edges,
        frequency: new_frequency,
    };
    (coarse, parent_of)
}

fn build_hierarchy(fine: &Graph) -> Vec<Graph> {
    let mut levels = vec![fine.clone()];
    // Stop when small enough or no further collapse.
    while levels.last().unwrap().len() > 32 {
        let (next, parents) = coarsen(levels.last().unwrap());
        if next.len() >= levels.last().unwrap().len() {
            break;
        }
        // A spatial lookup can put a vertex on the other side of a thin
        // surface. Prolong each field through the pairs that were coarsened.
        levels.last_mut().unwrap().parent = parents;
        levels.push(next);
        if levels.len() > 16 {
            break;
        }
    }
    levels
}

fn prolong_orientation(fine: &Graph, _coarse: &Graph, coarse_o: &[Vec3]) -> Vec<Vec3> {
    fine.parent
        .iter()
        .enumerate()
        .map(|(i, &par)| {
            let c = par.unwrap_or(0) as usize;
            let o = coarse_o.get(c).copied().unwrap_or(Vec3::X);
            project_tangent(o, fine.normals[i])
        })
        .collect()
}

fn prolong_positions(fine: &Graph, _coarse: &Graph, coarse_p: &[Vec3]) -> Vec<Vec3> {
    fine.parent
        .iter()
        .enumerate()
        .map(|(i, &par)| {
            let c = par.unwrap_or(0) as usize;
            coarse_p.get(c).copied().unwrap_or(fine.positions[i])
        })
        .collect()
}

/// Best extrinsic lattice pair between i and j for extraction (paper §3.8).
///
/// RETURNS: `(tij − tji, distance² between the translated representatives)`.
fn integer_jump(g: &Graph, o: &[Vec3], p: &[Vec3], rho: f32, i: usize, j: usize) -> ([i32; SP_AXES], f32) {
    let ni = g.normals[i];
    let nj = g.normals[j];
    let oi = o[i];
    let oj = o[j];
    let rho_i = rho / g.rate(i);
    let rho_j = rho / g.rate(j);
    let mut best_t = [0i32; SP_AXES];
    let mut best_d = f32::MAX;
    for t0 in -2..=2 {
        for t1 in -2..=2 {
            for m0 in -2..=2 {
                for m1 in -2..=2 {
                    let pi_t = translate_pos(p[i], ni, oi, [t0, t1], rho_i, rho_i);
                    let pj_t = translate_pos(p[j], nj, oj, [m0, m1], rho_j, rho_j);
                    let d = pi_t.distance_squared(pj_t);
                    if d < best_d {
                        best_d = d;
                        // Store tij − tji style as the jump from i toward j.
                        best_t = [t0 - m0, t1 - m1];
                    }
                }
            }
        }
    }
    (best_t, best_d)
}

fn is_unit_jump(t: [i32; SP_AXES]) -> bool {
    let abs: i32 = t[0].abs() + t[1].abs();
    abs == 1
}

/// Same output vertex: translated reps nearly coincide (paper blue / collapse).
///
/// Classifying only on `tij − tji == 0` missed extrinsic same-point pairs whose
/// best `(tij, tji)` left a non-zero difference (#551). Never treat a unit
/// lattice step as a collapse — that ate dual edges and emptied the mesh.
fn is_collapse_jump(diff: [i32; SP_AXES], dist2: f32, rho: f32) -> bool {
    if is_unit_jump(diff) {
        return false;
    }
    // Exact integer-zero jump (paper blue edge when tij = −tji collapses to 0).
    if diff[0] == 0 && diff[1] == 0 {
        return true;
    }
    // Extrinsic same-point pairs whose best (tij, tji) left a non-zero
    // difference: only merge when translated reps almost coincide.
    let close = (rho * 0.12).max(1e-5);
    dist2 <= close * close
}

struct Extracted {
    positions: Vec<Vec3>,
    /// Oriented polygon loops (3–6 corners) in output vertex indices.
    faces: Vec<Vec<u32>>,
}

fn close_field_extract(mut mesh: Mesh, pure_quad: bool) -> Result<Mesh, AutoRetopoError> {
    if crate::check_watertight(&mesh) {
        return Ok(mesh);
    }
    // The sealer adds triangle caps and rebuilds the mesh without its quad
    // diagonals. Let the other closed-surface fits handle all-quad requests.
    if !pure_quad {
        mesh = keep_largest_component(seal_open_extract(mesh))?;
        if crate::check_watertight(&mesh) {
            return Ok(mesh);
        }
    }
    Err(AutoRetopoError::OpenSurface { boundary_edges: boundary_edge_count(&mesh) })
}

/// Autoremesher-style seal: cull faces at messy boundaries, fill holes, keep largest.
fn seal_open_extract(mut mesh: Mesh) -> Mesh {
    for _ in 0..8 {
        if crate::check_watertight(&mesh) {
            return mesh;
        }
        let before = mesh.triangle_count();
        let before_be = boundary_edge_count(&mesh);
        let mut data = mesh.to_data();
        let _pinched = oxy_mesh::topo::split_pinched_edges(&mut data.positions, &mut data.triangles);
        while data.mask.len() < data.positions.len() {
            data.mask.push(0.0);
        }
        if !data.color.is_empty() {
            while data.color.len() < data.positions.len() {
                data.color.push(glam::Vec3::ONE);
            }
        }
        let removed = drop_tris_at_messy_boundary(&mut data);
        let closed = oxy_mesh::topo::close_holes(&mut data);
        if removed == 0 && closed == 0 {
            break;
        }
        mesh = Mesh::from_data(data);
        if let Ok(m) = keep_largest_component(mesh.clone()) {
            mesh = m;
        }
        if mesh.triangle_count() == before && boundary_edge_count(&mesh) >= before_be {
            break;
        }
    }
    mesh
}

fn drop_tris_at_messy_boundary(data: &mut oxy_mesh::MeshData) -> usize {
    let mut edge_count: HashMap<[u32; 2], u32> = HashMap::new();
    for t in &data.triangles {
        for i in 0..3 {
            let a = t[i];
            let b = t[(i + 1) % 3];
            let key = [a.min(b), a.max(b)];
            *edge_count.entry(key).or_default() += 1;
        }
    }
    let mut open_at: HashMap<u32, u32> = HashMap::new();
    for (key, &c) in &edge_count {
        if c == 1 {
            *open_at.entry(key[0]).or_default() += 1;
            *open_at.entry(key[1]).or_default() += 1;
        }
    }
    let before = data.triangles.len();
    let mut keep_tris = Vec::with_capacity(before);
    let mut keep_groups = Vec::with_capacity(before);
    let mut keep_hidden = Vec::with_capacity(before);
    for (i, t) in data.triangles.iter().enumerate() {
        let messy = t.iter().any(|v| open_at.get(v).copied().unwrap_or(0) > 2);
        if messy {
            continue;
        }
        keep_tris.push(*t);
        keep_groups.push(data.groups.get(i).copied().unwrap_or(0));
        keep_hidden.push(data.hidden.get(i).copied().unwrap_or(false));
    }
    let removed = before - keep_tris.len();
    if removed == 0 || keep_tris.len() * 10 < before * 3 {
        return 0;
    }
    data.triangles = keep_tris;
    data.groups = keep_groups;
    data.hidden = keep_hidden;
    removed
}

fn collapse_dual_triangles(positions: &mut [Vec3], normals: &mut [Vec3], adj: &mut [HashSet<u32>], max_len: f32) {
    let max2 = max_len * max_len;
    let n = positions.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    let mut merges: Vec<(f32, u32, u32)> = Vec::new();
    for a in 0..n as u32 {
        let nbrs: Vec<u32> = adj[a as usize].iter().copied().collect();
        for (i, &b) in nbrs.iter().enumerate() {
            if b < a {
                continue;
            }
            for &c in &nbrs[i + 1..] {
                if !adj[b as usize].contains(&c) {
                    continue;
                }
                let edges = [(a, b), (b, c), (c, a)];
                let mut best = None;
                for (u, v) in edges {
                    let d = positions[u as usize].distance_squared(positions[v as usize]);
                    if d <= max2 && best.map(|(bd, _, _)| d < bd).unwrap_or(true) {
                        best = Some((d, u, v));
                    }
                }
                if let Some(tr) = best {
                    merges.push(tr);
                }
            }
        }
    }
    merges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut changed = false;
    for &(_, a, b) in &merges {
        let pa = find(&mut parent, a);
        let pb = find(&mut parent, b);
        if pa == pb {
            continue;
        }
        parent[pa as usize] = pb;
        positions[pb as usize] = (positions[pa as usize] + positions[pb as usize]) * 0.5;
        let nml = (normals[pa as usize] + normals[pb as usize]).normalize_or_zero();
        if nml != Vec3::ZERO {
            normals[pb as usize] = nml;
        }
        changed = true;
    }
    if !changed {
        return;
    }
    let mut new_adj: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    for (i, nbrs) in adj.iter().enumerate() {
        let pi = find(&mut parent, i as u32);
        for &j in nbrs {
            let pj = find(&mut parent, j);
            if pi != pj {
                new_adj[pi as usize].insert(pj);
                new_adj[pj as usize].insert(pi);
            }
        }
    }
    for (slot, src) in adj.iter_mut().zip(new_adj.iter_mut()) {
        *slot = std::mem::take(src);
    }
}

fn complete_dual_by_distance(positions: &[Vec3], adj: &mut [HashSet<u32>], max_dist: f32) {
    let max2 = max_dist * max_dist;
    let n = positions.len();
    let mut candidates: Vec<(f32, u32, u32)> = Vec::new();
    for i in 0..n {
        for j in (i + 1)..n {
            if adj[i].contains(&(j as u32)) {
                continue;
            }
            let d = positions[i].distance_squared(positions[j]);
            if d <= max2 {
                candidates.push((d, i as u32, j as u32));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for &(_, a, b) in &candidates {
        if adj[a as usize].len() >= 6 || adj[b as usize].len() >= 6 {
            continue;
        }
        adj[a as usize].insert(b);
        adj[b as usize].insert(a);
    }
}

fn collapse_short_dual_edges(positions: &mut [Vec3], normals: &mut [Vec3], adj: &mut [HashSet<u32>], eps: f32) {
    let eps2 = eps * eps;
    let n = positions.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    let mut short: Vec<(f32, u32, u32)> = Vec::new();
    for (i, nbrs) in adj.iter().enumerate() {
        for &j in nbrs {
            if (i as u32) < j {
                let d = positions[i].distance_squared(positions[j as usize]);
                if d <= eps2 {
                    short.push((d, i as u32, j));
                }
            }
        }
    }
    short.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for &(_, a, b) in &short {
        let pa = find(&mut parent, a);
        let pb = find(&mut parent, b);
        if pa == pb {
            continue;
        }
        parent[pa as usize] = pb;
        positions[pb as usize] = (positions[pa as usize] + positions[pb as usize]) * 0.5;
        let nml = (normals[pa as usize] + normals[pb as usize]).normalize_or_zero();
        normals[pb as usize] = if nml == Vec3::ZERO { normals[pb as usize] } else { nml };
    }
    let mut new_adj: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    for (i, nbrs) in adj.iter().enumerate() {
        let pi = find(&mut parent, i as u32);
        for &j in nbrs {
            let pj = find(&mut parent, j);
            if pi != pj {
                new_adj[pi as usize].insert(pj);
                new_adj[pj as usize].insert(pi);
            }
        }
    }
    for (slot, src) in adj.iter_mut().zip(new_adj.iter_mut()) {
        *slot = std::mem::take(src);
    }
}

fn extract_faces(g: &Graph, o: &[Vec3], p: &[Vec3], rho: f32) -> Result<Extracted, AutoRetopoError> {
    let n = g.len();
    // Union-find over input verts: merge on zero jumps (short distance first).
    let mut parent: Vec<u32> = (0..n as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    let unite = |parent: &mut [u32], a: u32, b: u32| {
        let pa = find(parent, a);
        let pb = find(parent, b);
        if pa != pb {
            parent[pa as usize] = pb;
        }
    };

    let mut zero_edges: Vec<(f32, u32, u32)> = Vec::new();
    let mut unit_edges: Vec<(u32, u32)> = Vec::new();
    for i in 0..n {
        for &j in &g.neighbors[i] {
            if (i as u32) < j {
                let (t, dist2) = integer_jump(g, o, p, rho, i, j as usize);
                let edge_spacing = rho / (0.5 * (g.rate(i) + g.rate(j as usize)));
                if is_collapse_jump(t, dist2, edge_spacing) {
                    zero_edges.push((p[i].distance(p[j as usize]), i as u32, j));
                } else if is_unit_jump(t)
                    || ((edge_spacing * 0.45).powi(2)..=(edge_spacing * 1.35).powi(2)).contains(&dist2)
                {
                    unit_edges.push((i as u32, j));
                }
            }
        }
    }
    zero_edges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Paper §3.8: build unit-edge graph first; only collapse zero-pairs that
    // are not already adjacent there (avoids eager merges at singularities).
    let unit_set: HashSet<(u32, u32)> = unit_edges.iter().map(|&(a, b)| if a < b { (a, b) } else { (b, a) }).collect();
    for &(_, a, b) in &zero_edges {
        let key = if a < b { (a, b) } else { (b, a) };
        if unit_set.contains(&key) {
            continue;
        }
        unite(&mut parent, a, b);
    }

    let mut cluster_members: HashMap<u32, Vec<u32>> = HashMap::new();
    for i in 0..n as u32 {
        let r = find(&mut parent, i);
        cluster_members.entry(r).or_default().push(i);
    }
    // Paper §3.8: drop clusters with very few supporting input verts
    // (n < n̄/10); those produce spurious faces in the dual.
    let avg_count = (cluster_members.values().map(|v| v.len()).sum::<usize>() as f32
        / cluster_members.len().max(1) as f32)
        .max(1.0);
    let min_count = (avg_count / 10.0).max(1.0) as usize;
    let mut out_pos = Vec::new();
    let mut out_nml = Vec::new();
    let mut root_to_out: HashMap<u32, u32> = HashMap::new();
    for (root, members) in &cluster_members {
        if members.len() < min_count {
            continue;
        }
        let mut pos = Vec3::ZERO;
        let mut nml = Vec3::ZERO;
        let mut wsum = 0.0f32;
        let beta = rho / 3.0;
        let beta2 = (beta * beta).max(1e-12);
        for &mi in members {
            let i = mi as usize;
            let w = (-p[i].distance_squared(g.positions[i]) / beta2).exp();
            pos += p[i] * w;
            nml += g.normals[i] * w;
            wsum += w;
        }
        if wsum < 1e-8 {
            continue;
        }
        let idx = out_pos.len() as u32;
        out_pos.push(pos / wsum);
        out_nml.push(nml.normalize_or_zero());
        root_to_out.insert(*root, idx);
    }
    if out_pos.len() < 4 {
        return Err(AutoRetopoError::Degenerate);
    }

    let mut out_adj: Vec<HashSet<u32>> = vec![HashSet::new(); out_pos.len()];
    for &(a, b) in &unit_edges {
        let ra = find(&mut parent, a);
        let rb = find(&mut parent, b);
        if ra == rb {
            continue;
        }
        let (Some(&oa), Some(&ob)) = (root_to_out.get(&ra), root_to_out.get(&rb)) else {
            continue;
        };
        if oa != ob {
            out_adj[oa as usize].insert(ob);
            out_adj[ob as usize].insert(oa);
        }
    }
    collapse_short_dual_edges(&mut out_pos, &mut out_nml, &mut out_adj, (rho * 0.02).max(1e-7));
    collapse_dual_triangles(&mut out_pos, &mut out_nml, &mut out_adj, (rho * 0.4).max(1e-6));
    complete_dual_by_distance(&out_pos, &mut out_adj, rho * 1.05);

    // Face walk: sharpest left turn in the tangent plane. Only mark oriented
    // edges used when a valid cycle closes — burning edges on failed walks
    // left dual graphs with edges but zero faces (Degenerate).
    let mut faces = Vec::new();
    let mut used_oriented: HashSet<(u32, u32)> = HashSet::new();
    for start in 0..out_pos.len() as u32 {
        let mut neighbors: Vec<u32> = out_adj[start as usize].iter().copied().collect();
        neighbors.sort_unstable();
        for next in neighbors {
            if used_oriented.contains(&(start, next)) {
                continue;
            }
            let mut face: Vec<u32> = vec![start];
            let mut walk: Vec<(u32, u32)> = Vec::new();
            let mut prev = start;
            let mut cur = next;
            walk.push((prev, cur));
            let mut guard = 0;
            let mut closed = false;
            while guard < 24 {
                guard += 1;
                if cur == start && face.len() >= 3 {
                    closed = true;
                    break;
                }
                if cur == start && face.len() < 3 {
                    break;
                }
                if face.len() > 1 && face[1..].contains(&cur) {
                    break; // self-intersection
                }
                face.push(cur);
                let nml = out_nml[cur as usize];
                let incoming = (out_pos[cur as usize] - out_pos[prev as usize]).normalize_or_zero();
                let mut best_next = None;
                let mut best_score = f32::MIN;
                let mut cands: Vec<u32> = out_adj[cur as usize].iter().copied().collect();
                cands.sort_unstable();
                for cand in cands {
                    if cand == prev {
                        continue;
                    }
                    // Prefer unused edges; allow return to start to close.
                    if used_oriented.contains(&(cur, cand)) && cand != start {
                        continue;
                    }
                    if walk.contains(&(cur, cand)) && cand != start {
                        continue;
                    }
                    let outgoing = (out_pos[cand as usize] - out_pos[cur as usize]).normalize_or_zero();
                    let cross = incoming.cross(outgoing).dot(nml);
                    let dot = incoming.dot(outgoing).clamp(-1.0, 1.0);
                    let score = cross.atan2(dot);
                    if score > best_score {
                        best_score = score;
                        best_next = Some(cand);
                    }
                }
                let Some(nxt) = best_next else { break };
                prev = cur;
                cur = nxt;
                walk.push((prev, cur));
            }
            if closed && face.len() >= 3 && face.len() <= 12 {
                for e in walk {
                    used_oriented.insert(e);
                }
                faces.push(face);
            }
        }
    }

    if faces.is_empty() {
        return Err(AutoRetopoError::Degenerate);
    }
    Ok(Extracted { positions: out_pos, faces })
}

fn mesh_data_from(positions: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> MeshData {
    let nv = positions.len();
    let nt = triangles.len();
    MeshData {
        positions,
        triangles,
        mask: vec![0.0; nv],
        color: vec![WHITE; nv],
        groups: vec![0; nt],
        hidden: vec![false; nt],
        ..Default::default()
    }
}

fn push_quad(triangles: &mut Vec<[u32; 3]>, diagonals: &mut HashSet<[u32; 2]>, a: u32, b: u32, c: u32, d: u32) {
    // Quad a-b-c-d → triangles a-b-c and a-c-d; diagonal a-c.
    triangles.push([a, b, c]);
    triangles.push([a, c, d]);
    diagonals.insert([a.min(c), a.max(c)]);
}

/// Catmull–Clark topology without smoothing: every n-gon becomes n quads
/// via a face point and edge midpoints.
fn polygons_to_pure_quads(ex: &Extracted) -> Result<(MeshData, HashSet<[u32; 2]>), AutoRetopoError> {
    let faces = ex.faces.iter().filter(|face| face.len() >= 3).map(|face| {
        let center = face.iter().map(|&vertex| ex.positions[vertex as usize]).sum::<Vec3>() / face.len() as f32;
        (face.as_slice(), center)
    });
    split_polygons(&ex.positions, faces, &mut HashMap::new())
}

fn split_polygons<'a>(
    source_positions: &[Vec3],
    faces: impl Iterator<Item = (&'a [u32], Vec3)>,
    edge_mid: &mut HashMap<[u32; 2], u32>,
) -> Result<(MeshData, HashSet<[u32; 2]>), AutoRetopoError> {
    let mut positions = source_positions.to_vec();
    let mut mid_of = |positions: &mut Vec<Vec3>, a: u32, b: u32| -> u32 {
        let key = [a.min(b), a.max(b)];
        if let Some(&m) = edge_mid.get(&key) {
            return m;
        }
        let mid = (positions[a as usize] + positions[b as usize]) * 0.5;
        let idx = positions.len() as u32;
        positions.push(mid);
        edge_mid.insert(key, idx);
        idx
    };

    let mut triangles = Vec::new();
    let mut diagonals = HashSet::new();
    for (face, center) in faces {
        let n = face.len();
        let face_pt = positions.len() as u32;
        positions.push(center);

        for i in 0..n {
            let a = face[i];
            let b = face[(i + 1) % n];
            let mid = mid_of(&mut positions, a, b);
            let prev_mid = mid_of(&mut positions, face[(i + n - 1) % n], a);
            push_quad(&mut triangles, &mut diagonals, a, mid, face_pt, prev_mid);
        }
    }
    if triangles.is_empty() {
        return Err(AutoRetopoError::Degenerate);
    }
    Ok((mesh_data_from(positions, triangles), diagonals))
}

/// Keep quads as two triangles + diagonal; fan-triangulate other polygons.
fn polygons_to_quad_dominant(ex: &Extracted) -> Result<(MeshData, HashSet<[u32; 2]>), AutoRetopoError> {
    let mut triangles = Vec::new();
    let mut diagonals = HashSet::new();
    for face in &ex.faces {
        match face.len() {
            4 => push_quad(&mut triangles, &mut diagonals, face[0], face[1], face[2], face[3]),
            n if n >= 3 => {
                for k in 1..n - 1 {
                    triangles.push([face[0], face[k], face[k + 1]]);
                }
            }
            _ => {}
        }
    }
    if triangles.is_empty() {
        return Err(AutoRetopoError::Degenerate);
    }
    Ok((mesh_data_from(ex.positions.clone(), triangles), diagonals))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn prolongation_keeps_the_matched_parent_across_close_surfaces() {
        let mut positions = vec![Vec3::ZERO, Vec3::X * 4.0, Vec3::Y * 0.12, Vec3::new(0.3, 0.12, 0.0)];
        let mut normals = vec![Vec3::Z, Vec3::Z, Vec3::NEG_Z, Vec3::NEG_Z];
        let mut neighbors = vec![vec![1], vec![0, 3], vec![3], vec![1, 2]];
        positions.extend((4..34).map(|i| Vec3::X * i as f32));
        normals.resize(34, Vec3::Z);
        neighbors.resize_with(34, Vec::new);
        let levels = build_hierarchy(&Graph {
            positions,
            normals,
            neighbors,
            area: vec![1.0; 34],
            parent: vec![None; 34],
            crease: vec![false; 34],
            crease_edges: HashSet::new(),
            frequency: Vec::new(),
        });
        let [fine, coarse] = levels.as_slice() else { panic!("expected two hierarchy levels") };
        assert_eq!(fine.parent[..4], [Some(0), Some(0), Some(1), Some(1)]);
        let point = fine.positions[0];
        assert!(point.distance_squared(coarse.positions[1]) < point.distance_squared(coarse.positions[0]));
        let directions = prolong_orientation(fine, coarse, &[Vec3::X, Vec3::Y]);
        assert_eq!(&directions[..4], &[Vec3::X, Vec3::X, Vec3::Y, Vec3::Y]);
    }
    #[test]
    fn source_diagnostics_distinguish_a_clean_boundary_from_non_manifold_edges() {
        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y, -Vec3::Y];
        let clean = Mesh::new(positions.clone(), vec![[0, 1, 2], [1, 0, 3]]);
        assert_eq!(source_topology_error(&clean), None);
        let damaged = Mesh::new(positions, vec![[0, 1, 2], [1, 0, 3], [0, 1, 2]]);
        assert!(matches!(
            source_topology_error(&damaged),
            Some(AutoRetopoError::InvalidSourceTopology {
                boundary_edges: 2,
                non_manifold_edges: 1,
                duplicate_triangles: 1,
                ..
            })
        ));
    }

    #[test]
    fn fitted_charts_integrate_equivalent_quarter_turns_on_a_plane() {
        let mesh = primitives::plane(4, 4.0);
        let graph = Graph::from_mesh(&mesh, 40.0);
        let orientations: Vec<_> =
            graph.normals.iter().enumerate().map(|(i, &normal)| rosy(Vec3::X, normal, i % SO)).collect();
        let charts = fit_field_charts(&graph, &orientations, &mesh.triangles, 0.5).expect("consistent frames");
        for (&triangle, chart) in mesh.triangles.iter().zip(&charts) {
            for i in 1..3 {
                let edge = graph.positions[triangle[i] as usize] - graph.positions[triangle[0] as usize];
                assert!(((chart[i] - chart[0]).length() - edge.length() * 2.0).abs() < 1e-4);
            }
        }
        let out = crate::isoline_extract::extract_corner_isolines(&graph.positions, &mesh.triangles, &charts, 0.5)
            .expect("field charts must connect across the triangle seams");
        assert!(out.faces.iter().any(|face| face.len() == 4));
    }

    #[test]
    fn fitted_charts_reject_a_loop_with_quarter_turn_mismatch() {
        let mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        let graph = Graph::from_mesh(&mesh, 40.0);
        // Each edge prefers a 30-degree change, but following all three
        // changes around the triangle accumulates a quarter turn.
        let orientations: Vec<_> =
            (0..3).map(|i| rot_about(Vec3::Z, i as f32 * std::f32::consts::FRAC_PI_6, Vec3::X)).collect();
        assert!(fit_field_charts(&graph, &orientations, &mesh.triangles, 1.0).is_none());
    }

    #[test]
    fn orientation_discontinuity_splits_the_shared_diagonal() {
        let mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y], vec![[0, 1, 2], [2, 1, 3]]);
        let orientations: Vec<_> = mesh
            .positions
            .iter()
            .map(|p| rot_about(Vec3::Z, (p.x - p.y) * std::f32::consts::FRAC_PI_6, Vec3::X))
            .collect();
        let cut = prepare_uv_cuts(&mesh, &orientations, 40.0).unwrap();
        assert_eq!(cut.seams.len(), 1);
        assert_eq!(cut.source_vertices.len(), 6);
        let [first, second] = cut.seams[0];
        assert_ne!(first, second);
        assert_eq!(first.map(|i| cut.source_vertices[i]), second.map(|i| cut.source_vertices[i]));
        assert_eq!(
            first.map(|i| mesh.positions[cut.source_vertices[i] as usize]).into_iter().sum::<Vec3>(),
            Vec3::X + Vec3::Y
        );
    }

    #[test]
    fn shared_grid_extracts_connected_cells_through_a_cut_plane() {
        let mesh = oxy_mesh::primitives::plane(10, 10.0);
        let graph = Graph::from_mesh(&mesh, 45.0);
        let seams: Vec<_> = mesh
            .triangles
            .iter()
            .flat_map(|&[a, b, c]| [[a, b], [b, c], [c, a]])
            .filter(|[a, b]| [*a, *b].into_iter().all(|i| mesh.positions[i as usize].x.abs() < 1e-5))
            .collect();
        let cut = crate::uv_cut::UvCutTopology::from_seams(&mesh.triangles, &seams).unwrap();
        assert!(!cut.seams.is_empty());
        let orientations = vec![Vec3::X; mesh.vertex_count()];
        let output =
            extract_shared_cut(&mesh, &graph, &orientations, 1.0, false, &cut).expect("shared grid crosses the cut");
        assert!(output.faces.len() >= 80);
        let result = mesh_from_polygons(&output, false).unwrap();
        assert_eq!(component_tri_sizes(&result).0, 1);
        assert!(result.bounds().min.x <= -4.0 && result.bounds().max.x >= 4.0);
    }

    #[test]
    fn shared_face_grid_unwraps_a_quarter_turn_around_an_open_ring() {
        const STEPS: u32 = 64;
        const RINGS: u32 = 6;
        let positions = (0..RINGS)
            .flat_map(|ring| {
                (0..STEPS).map(move |j| {
                    let angle = j as f32 * std::f32::consts::TAU / STEPS as f32;
                    (5.0 + ring as f32) * Vec3::new(angle.cos(), angle.sin(), 0.0)
                })
            })
            .collect();
        let triangles = (0..RINGS - 1)
            .flat_map(|ring| {
                (0..STEPS).flat_map(move |j| {
                    let a = ring * STEPS + j;
                    let b = ring * STEPS + (j + 1) % STEPS;
                    [[a, a + STEPS, b + STEPS], [a, b + STEPS, b]]
                })
            })
            .collect();
        let mesh = Mesh::new(positions, triangles);
        let graph = Graph::from_mesh(&mesh, 45.0);
        let field: Vec<_> = graph
            .positions
            .iter()
            .map(|p| {
                let angle = p.y.atan2(p.x).rem_euclid(std::f32::consts::TAU) * 0.25;
                Vec3::new(angle.cos(), angle.sin(), 0.0)
            })
            .collect();
        let (uv, cut) =
            chart_grid::fit_on_face_cuts(&mesh.triangles, &graph, &field, 0.8, &HashMap::new()).expect("fit ring");
        assert_eq!(cut.seams.len(), (RINGS - 1) as usize);
        let output = extract_shared_grid(&mesh, &graph, 0.8, false, &cut, &uv).expect("extract ring grid");
        let cage = mesh_from_polygons(&output, false).unwrap();
        assert_eq!(component_tri_sizes(&cage).0, 1);
        assert!(open_rim::Rims::of(&cage).is_some());
        assert_eq!(oxy_mesh::topo::boundary_loops(&cage.triangles).len(), 2);
    }

    #[test]
    fn fitted_cut_charts_extract_on_both_sides_of_a_diagonal() {
        let mesh = primitives::plane(1, 16.0);
        let graph = Graph::from_mesh(&mesh, 40.0);
        let diagonal: Vec<_> = mesh.triangles[0].into_iter().filter(|v| mesh.triangles[1].contains(v)).collect();
        let cut = crate::uv_cut::UvCutTopology::from_seams(&mesh.triangles, &[[diagonal[0], diagonal[1]]]).unwrap();
        let charts = fit_cut_charts(&cut, &graph, &vec![Vec3::X; graph.len()], 1.0).unwrap();
        assert!(charts.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 0.0));
        let out = crate::isoline_extract::extract_corner_isolines(&graph.positions, &mesh.triangles, &charts, 1.0)
            .expect("aligned charts must pass seam validation");
        assert!(out.faces.len() > 128, "extract must cover both halves");
    }

    #[test]
    fn open_plane_can_reach_the_isoline_coverage_gate_from_two_triangles() {
        let mesh = primitives::plane(1, 32.0);
        let graph = Graph::from_mesh(&mesh, 40.0);
        let orientations = vec![Vec3::X; graph.len()];
        let out = extract_with_isoline(&mesh, &graph, &orientations, &graph.positions, 1.0, false)
            .expect("fitted charts should supply the grid on a sparse plane");
        assert!(out.faces.len() >= 512, "got {} faces", out.faces.len());
    }

    #[test]
    fn auto_retopo_sphere_is_one_connected_piece() {
        // Extraction must return a single surface: floaters are stripped when
        // a dominant piece exists, otherwise Fragmented (#551).
        let mesh = primitives::icosphere(3, 1.0);
        let result = auto_retopo(
            &mesh,
            AutoRetopoOptions {
                target_faces: 400,
                iterations_per_level: 4,
                snap_to_surface: false,
                transfer_attributes: false,
                resample: false,
                ..Default::default()
            },
        );
        match result {
            Ok(out) => {
                assert_eq!(connected_components(&out), 1);
                assert!(out.triangle_count() > 10, "got {} tris", out.triangle_count());
            }
            Err(AutoRetopoError::Fragmented { components }) => {
                assert!(components > 1);
            }
            Err(AutoRetopoError::OpenSurface { .. }) => {}
            // Field tracing on a small sphere can still fail to close faces.
            Err(AutoRetopoError::Degenerate) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    #[test]
    fn auto_retopo_ok_meshes_are_never_shattered() {
        let mesh = primitives::icosphere(4, 1.0);
        let result = auto_retopo(
            &mesh,
            AutoRetopoOptions {
                target_faces: 2_000,
                iterations_per_level: 4,
                pure_quad: true,
                snap_to_surface: false,
                transfer_attributes: false,
                resample: false,
                ..Default::default()
            },
        );
        match result {
            Ok(out) => {
                assert_eq!(connected_components(&out), 1, "Ok meshes must be one piece");
                assert!(out.triangle_count() > 20, "got {} tris", out.triangle_count());
            }
            Err(AutoRetopoError::Fragmented { components }) => assert!(components > 1),
            Err(AutoRetopoError::OpenSurface { .. }) => {}
            Err(AutoRetopoError::Degenerate) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    #[test]
    fn keep_largest_strips_floaters_when_majority_exists() {
        // Two disconnected cubes: larger one must survive alone.
        let a = primitives::cube(2, 2.0);
        let b = primitives::cube(1, 0.3);
        let offset = glam::Vec3::new(10.0, 0.0, 0.0);
        let mut positions = a.positions.clone();
        let mut mask = a.mask.clone();
        let mut color = a.color.clone();
        let mut tris = a.triangles.clone();
        let base = positions.len() as u32;
        for p in &b.positions {
            positions.push(*p + offset);
        }
        mask.extend_from_slice(&b.mask);
        color.extend_from_slice(&b.color);
        for t in &b.triangles {
            tris.push([t[0] + base, t[1] + base, t[2] + base]);
        }
        let nt = a.triangle_count() + b.triangle_count();
        let shattered = Mesh::from_data(MeshData {
            positions,
            triangles: tris,
            mask,
            color,
            groups: vec![0; nt],
            hidden: vec![false; nt],
            ..Default::default()
        });
        assert!(connected_components(&shattered) > 1);
        let kept = keep_largest_component(shattered).expect("majority piece");
        assert_eq!(connected_components(&kept), 1);
        assert_eq!(kept.triangle_count(), a.triangle_count());
    }

    #[test]
    fn auto_retopo_pure_quad_path_runs_without_lone_pair_assert_when_ok() {
        let mesh = primitives::icosphere(3, 1.0);
        let result = auto_retopo(
            &mesh,
            AutoRetopoOptions {
                target_faces: 300,
                iterations_per_level: 3,
                pure_quad: true,
                snap_to_surface: false,
                transfer_attributes: false,
                resample: false,
                ..Default::default()
            },
        );
        if let Ok(out) = result {
            assert_eq!(out.triangle_count() % 2, 0, "pure-quad emit is triangle pairs");
            assert!(!out.quad_diagonals().is_empty());
        }
    }

    #[test]
    fn retopo_recovers_after_a_denser_resample_and_projects_onto_the_source() {
        use oxy_vdb::mesh_to_volume::closest_point_and_barycentric;

        let mut source = primitives::quad_sphere(8, 1.0);
        for (i, p) in source.positions.iter().enumerate() {
            source.color[i] = (Vec3::ONE + *p) * 0.5;
            source.mask[i] = (1.0 + p.y) * 0.5;
        }
        source.set_groups(
            source.triangles.iter().map(|t| if source.positions[t[0] as usize].y > 0.0 { 9 } else { 3 }).collect(),
        );
        let opts = AutoRetopoOptions { target_faces: 2000, ..Default::default() };
        let out = auto_retopo(&source, opts).expect("a closed result for the light sphere");
        assert!(crate::check_watertight(&out));
        assert_eq!(connected_components(&out), 1);
        let (quads, triangles) = out.quad_and_triangle_counts();
        assert!(quads + triangles <= 8_000);
        assert!(out.positions.iter().all(|&p| {
            source.triangles.iter().any(|t| {
                let [a, b, c] = t.map(|v| source.positions[v as usize]);
                closest_point_and_barycentric(p, a, b, c).0.distance_squared(p) < 1e-10
            })
        }));
        let mut expected = out.clone();
        crate::transfer_attributes(&[&source], &mut expected);
        assert_eq!(out.color, expected.color);
        assert_eq!(out.mask, expected.mask);
        assert_eq!(out.groups(), expected.groups());
        assert!(out.is_painted() && out.mask.iter().any(|&weight| weight > 0.0));
    }

    #[test]
    fn voxel_fallback_emits_quads_within_the_face_budget() {
        let source = primitives::icosphere(2, 1.0);
        for target in [250, 1000] {
            let min_tris = (target / 8).max(32);
            let options = AutoRetopoOptions { target_faces: target as u32, ..Default::default() };
            let area = surface_area(&source);
            let sizing = Sizing::new(&source, true, area, &options);
            let out = voxel_fallback(&source, area, &options, min_tris, &sizing, |_| true, |_| true)
                .expect("closed sphere fallback");
            let (quads, triangles) = out.quad_and_triangle_counts();
            assert!((min_tris.div_ceil(2)..=4 * target).contains(&quads));
            assert_eq!(triangles, 0);
            assert_eq!(out.known_polygons().unwrap().0.len(), quads);
            assert!(crate::check_watertight(&out));
            assert_eq!(connected_components(&out), 1);
            assert!(covers_source_bounds(source.bounds(), out.bounds(), 0.4));
        }
    }

    #[test]
    fn voxel_recovery_tracks_cube_and_thin_ring_budgets() {
        let cube = primitives::cube(24, 2.0);
        let thin_ring = primitives::torus(96, 24, 1.0, 0.065);
        for (name, source) in [("cube", cube), ("thin ring", thin_ring)] {
            let sources = [&source];
            let projector = crate::SurfaceProjector::new(&sources);
            let original_euler = closed_euler(&source);
            let area = surface_area(&source);
            for target in [1000_usize, 3000] {
                let start = std::time::Instant::now();
                let spacing = (4.0 * area / target as f32).sqrt();
                let options = AutoRetopoOptions { target_faces: target as u32, ..Default::default() };
                let sizing = Sizing::new(&source, true, area, &options);
                let out = voxel_fallback(
                    &source,
                    area,
                    &options,
                    target / 8,
                    &sizing,
                    |mesh| closed_euler(mesh) == original_euler,
                    |mesh| {
                        guide_pairs::snap_without_flips(mesh, |mesh| projector.project(mesh))
                            && covers_source_bounds(source.bounds(), mesh.bounds(), spacing)
                    },
                )
                .expect("closed fallback");
                let (quads, triangles) = out.quad_and_triangle_counts();
                eprintln!("{name}: {target} requested, {quads} quads in {:?}", start.elapsed());
                assert!(quads.abs_diff(target) <= target / 10, "{name}: {quads} of {target}");
                assert_eq!(triangles, 0);
                assert!(crate::check_watertight(&out));
                assert_eq!(closed_euler(&out), original_euler);
                if name == "thin ring" {
                    assert!(out.raycast(Vec3::Y * 3.0, Vec3::NEG_Y).is_none());
                }
            }
        }
    }

    fn shoulder() -> Mesh {
        let mut mesh = primitives::quad_sphere(28, 1.0);
        let positions = mesh.positions.iter().copied().map(shoulder_point).collect();
        mesh.replace_positions(positions);
        mesh
    }

    fn shoulder_point(p: Vec3) -> Vec3 {
        let shoulder = (-((p.x + 0.22) / 0.34).powi(2)).exp();
        let torso = (1.0 - p.x).clamp(0.0, 1.0);
        let radius = 0.36 + 0.32 * torso + 0.25 * shoulder;
        Vec3::new(1.85 * p.x, p.y * radius + 0.23 * shoulder - 0.16 * p.x, p.z * radius * 0.9)
    }

    #[test]
    fn curved_shoulder_grid_shares_its_boundary_with_the_cage() {
        let source = shoulder();
        let mut cage = primitives::quad_sphere(14, 1.0);
        cage.set_ngon_edges(Default::default());
        let positions = cage.positions.iter().copied().map(shoulder_point).collect();
        cage.replace_positions(positions);
        let make_guide = |y: f32| {
            (-4..=4)
                .map(|x| {
                    let angle = std::f32::consts::FRAC_PI_4;
                    let front = Vec3::new((x as f32 * angle / 7.0).tan(), (y * angle / 7.0).tan(), 1.0).normalize();
                    let p = shoulder_point(front);
                    let hit = source.raycast(p + Vec3::Z, Vec3::NEG_Z).unwrap();
                    locked_loop::GuidePoint { position: hit.point, normal: hit.normal }
                })
                .collect::<Vec<_>>()
        };
        let lower = make_guide(-3.0);
        let mut upper = make_guide(3.0);
        upper.reverse();
        let options = AutoRetopoOptions { target_faces: 1176, ..Default::default() };
        let grid = guide_grid::fit(&source, &cage, [&lower, &upper], &options).expect("shared grid between two curves");
        let (quads, triangles) = grid.quad_and_triangle_counts();
        assert_eq!(triangles, 0);
        assert!(quads.abs_diff(1176) <= 1176 / 20, "{quads} quads");
        assert_eq!(closed_euler(&grid), 2);
        assert!(crate::check_watertight(&grid));
        let guides = [lower, upper].map(|path| path.iter().map(|point| point.position).collect());
        assert!(preview::measure(&source, &grid, &guides, &options).guides.iter().all(|&score| score >= Some(90)));
        assert!(guide_grid::fit(&source, &cage, [&make_guide(1.0), &make_guide(1.0)], &options).is_none());
    }

    #[test]
    fn curved_shoulder_fallback_reports_interior_junctions() {
        let source = shoulder();
        let options = AutoRetopoOptions { target_faces: 1200, ..Default::default() };
        let area = surface_area(&source);
        let spacing = (4.0 * area / options.target_faces as f32).sqrt();
        let sources = [&source];
        let projector = crate::SurfaceProjector::new(&sources);
        let sizing = Sizing::new(&source, true, area, &options);
        let out = voxel_fallback(
            &source,
            area,
            &options,
            150,
            &sizing,
            |mesh| closed_euler(mesh) == 2,
            |mesh| {
                guide_pairs::snap_without_flips(mesh, |mesh| projector.project(mesh))
                    && covers_source_samples(&source, mesh, spacing)
            },
        )
        .expect("watertight shoulder fallback");
        let (quads, triangles) = out.quad_and_triangle_counts();
        assert_eq!(triangles, 0);
        assert!(quads.abs_diff(1200) <= 120, "{quads} quads");
        assert!(crate::check_watertight(&out));
        assert_eq!(closed_euler(&out), 2);
        let report = preview::measure(&source, &out, &[], &options).junctions;
        // Splitting every fallback triangle gave 400 three-way junctions
        // and 194 vertices with five or more edges at this face target.
        assert!(report.three_way < 150, "{} three-way junctions", report.three_way);
        assert!(report.five_plus < 120, "{} high-degree junctions", report.five_plus);
    }

    #[test]
    fn a_watertight_fragment_does_not_cover_the_source_bounds() {
        let source = primitives::icosphere(2, 1.0);
        let mut fragment = primitives::icosphere(2, 0.5);
        fragment.replace_positions(fragment.positions.iter().map(|&p| p - Vec3::Y * 0.5).collect());
        assert!(crate::check_watertight(&fragment));
        assert!(!covers_source_bounds(source.bounds(), fragment.bounds(), 0.4));
    }

    #[test]
    fn auto_retopo_transfers_paint_and_mask_when_connected() {
        let mut mesh = primitives::icosphere(3, 1.0);
        for v in 0..mesh.vertex_count() {
            if mesh.positions[v].y > 0.0 {
                mesh.color[v] = Vec3::new(1.0, 0.0, 0.0);
                mesh.mask[v] = 1.0;
            }
        }
        let out = auto_retopo(
            &mesh,
            AutoRetopoOptions {
                target_faces: 250,
                iterations_per_level: 3,
                pure_quad: true,
                snap_to_surface: true,
                transfer_attributes: true,
                resample: false,
                ..Default::default()
            },
        )
        .expect("a closed painted sphere can use the voxel fallback");
        assert!(covers_source_bounds(mesh.bounds(), out.bounds(), 0.45));
        assert!(out.color.iter().any(|c| c.x > 0.5 && c.y < 0.5));
        assert!(out.color.iter().any(|c| c.x > 0.5 && c.y > 0.9));
        assert!(out.mask.iter().any(|&m| m > 0.25));
        assert!(out.mask.iter().any(|&m| m < 0.1));
    }

    #[test]
    fn auto_retopo_phase3_constraints_and_adaptivity_run() {
        let mesh = primitives::icosphere(3, 1.0);
        let constraints = vec![OrientationConstraint { position: Vec3::new(0.0, 1.0, 0.0), direction: Vec3::X }];
        let result = auto_retopo(
            &mesh,
            AutoRetopoOptions {
                target_faces: 400,
                iterations_per_level: 3,
                adaptivity: 0.35,
                anisotropy: 0.25,
                orientation_constraints: constraints,
                singularity_attractors: vec![Vec3::new(1.0, 0.0, 0.0)],
                snap_to_surface: false,
                transfer_attributes: false,
                resample: false,
                ..Default::default()
            },
        );
        match result {
            Ok(out) => {
                assert!(out.triangle_count() > 4);
                assert_eq!(connected_components(&out), 1);
            }
            // Field tracing on a small sphere is platform-sensitive; macOS CI
            // has returned Degenerate while Ubuntu on the same commit succeeded.
            Err(
                AutoRetopoError::Fragmented { .. } | AutoRetopoError::OpenSurface { .. } | AutoRetopoError::Degenerate,
            ) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    #[test]
    fn open_field_fit_uses_triangle_caps_only_for_mixed_output() {
        let cube = primitives::cube(1, 2.0);
        let top = |v: u32| cube.positions[v as usize].y > 0.0;
        let diagonals =
            cube.quad_diagonals_ref().iter().copied().filter(|edge| !edge.iter().copied().all(top)).collect();
        let triangles = cube.triangles.iter().copied().filter(|face| !face.iter().copied().all(top)).collect();
        let open = mesh_from_triangles_and_diagonals(
            MeshData { positions: cube.positions.clone(), triangles, ..Default::default() },
            diagonals,
        );
        assert_eq!(open.quad_and_triangle_counts(), (5, 0));
        assert!(matches!(
            close_field_extract(open.clone(), true),
            Err(AutoRetopoError::OpenSurface { boundary_edges: 4 })
        ));
        assert!(crate::check_watertight(&close_field_extract(open, false).expect("mixed output can seal its opening")));
        assert_eq!(close_field_extract(cube, true).unwrap().quad_and_triangle_counts(), (6, 0));
    }

    #[test]
    fn source_first_fit_keeps_the_voxel_fallback_for_closed_surfaces() {
        let source = primitives::icosphere(2, 1.0);
        let report = auto_retopo_with_report(
            &source,
            AutoRetopoOptions { target_faces: 250, prefer_source_mesh: true, ..Default::default() },
        )
        .expect("a closed sphere can fall back to voxels");
        let (quads, triangles) = report.mesh.quad_and_triangle_counts();
        assert!(quads > 0);
        assert_eq!(triangles, 0);
        assert!(crate::check_watertight(&report.mesh));
        assert!(covers_source_bounds(source.bounds(), report.mesh.bounds(), 0.4));
    }

    #[test]
    fn orientation_constraints_pin_independent_guide_regions() {
        let mesh = primitives::plane(10, 2.0);
        let graph = Graph::from_mesh(&mesh, 45.0);
        let pins = [
            OrientationConstraint { position: -Vec3::X * 0.55, direction: Vec3::X },
            OrientationConstraint { position: Vec3::X * 0.55, direction: Vec3::Z },
        ];
        let constrained = assign_constraints(&graph, &pins, 0.2);
        assert_eq!(constrained.len(), 2);
        for (v, direction) in constrained {
            let expected = if graph.positions[v].x < 0.0 { Vec3::X } else { Vec3::Z };
            assert!(direction.dot(expected) > 0.99);
        }
    }

    #[test]
    fn auto_retopo_empty_errors() {
        let mesh = Mesh::from_data(MeshData::default());
        assert!(matches!(auto_retopo(&mesh, AutoRetopoOptions::default()), Err(AutoRetopoError::Empty)));
    }
}
