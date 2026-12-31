//! Edit per-corner texture coordinates while retaining the source mesh.

use glam::{DVec2, Vec2};
use std::collections::{HashMap, HashSet, hash_map::Entry};

mod align;
mod average;
mod face_groups;
mod follow;
mod live;
mod merge;
mod partial;
mod pins;
mod projection;
mod region_unwrap;
mod regions;
mod relax;
mod relax_join;
mod reunwrap;
mod split;
mod stitch_chain;
mod transform;
pub use align::{AlignMode, align_components};
pub use average::{AveragedIslands, IslandScaleStats, average_island_scale};
pub use face_groups::{GroupUnwrap, unwrap_face_groups};
pub use follow::{FollowedQuads, QuadSelection, follow_active_quads};
pub use live::LiveUnwrap;
pub use merge::{MergeMode, merge_matching_points, merge_points};
pub use partial::{ComponentSplit, SplitSelection, SplitSelection as ComponentSelection, split_components};
pub use projection::{
    CylinderProjection, Projection, ProjectionAxis as CylinderAxis, ProjectionAxis, SphereProjection,
};
pub use region_unwrap::{auto_unwrap_selected_faces, project_cylinder, project_faces, unwrap_seam_region};
pub use regions::{SeamRegionGraph, SeamRegions};
pub(crate) use relax::minimize_chart;
pub use relax::{RelaxedSelection, relax, relax_selected, relax_with_pins};
pub use reunwrap::{ReunwrappedIsland, reunwrap_island, reunwrap_island_with_pins};
pub use split::{SplitFaces, split_selected_faces};
pub use stitch_chain::{StitchFailure, StitchMode, preview_stitch};
pub use stitch_chain::{StitchPreview, preview_stitch_chain, preview_stitch_fixed, preview_stitch_pair};
pub use stitch_chain::{StitchedChain, stitch_chain};
pub use transform::{
    IslandTransform, TransformedIslands, transform_corners, transform_corners_affine, transform_islands,
};

// Manual unwrapping with explicit permission to introduce additional cuts.
pub use face_groups::unwrap_face_groups_with_cuts;
pub use region_unwrap::unwrap_seam_region_with_cuts;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UvEdge {
    pub face: usize,
    /// Source point IDs in ascending order.
    pub vertices: [u32; 2],
}

#[derive(Debug, PartialEq, Eq)]
pub enum UvEditError {
    InvalidLayout,
    NonManifold,
    CutSelection,
    IncompleteCut,
    SplitSelection,
    SplitPoints,
    SplitGap,
    SplitPins,
    SplitPlacement,
    StitchSelection,
    StitchFold,
    StitchOverlap,
    StitchSelfOverlap,
    StitchPins,
    Collapsed,
    NoRelaxation,
    LiveUnsafe,
    IslandSelection,
    ScaleSelection,
    EqualDensity,
    IslandUnwrap(crate::unwrap::UnwrapError),
    IslandPlacement,
    PackFailed,
    PinConflict,
    TransformSelection,
    InvalidTransform,
    CollapsedTransform,
    NoTransformation,
    CylinderFit,
    SphereFit,
    QuadSelection,
    QuadConflict,
    QuadLocked,
    QuadUnsafe,
    AlignSelection,
    AlignPins,
    AlignUnsafe,
    StraightenRow,
    MergeSelection,
    MergeTarget,
    MergePins,
    MergeFold,
    NoMerge,
}

impl std::fmt::Display for UvEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidLayout => "UV editing needs a valid set of texture coordinates.",
            Self::NonManifold => "UV editing needs manifold mesh edges.",
            Self::CutSelection => "Select interior edges of a UV island to cut.",
            Self::IncompleteCut => "Extend the cut between island borders or close it into a loop.",
            Self::SplitSelection => "Select part of a UV shell. Whole shells are already separate.",
            Self::SplitPoints => "Select a UV point shared by several polygons.",
            Self::SplitGap => "Cannot open this seam safely. Extend the selection or try a different edge.",
            Self::SplitPins => "The split would move a pinned UV. Unpin it or change the selection.",
            Self::SplitPlacement => "Cannot safely separate these faces. Check for overlapping UVs or try a smaller patch.",
            Self::StitchSelection => "Select a continuous seam within one shell or between two shells. Pick one side or both matching sides along the entire run.",
            Self::StitchFold => "Stitching would fold the faces over the selected edge.",
            Self::StitchSelfOverlap => "Cannot verify a clean join inside the stitched shell. Try a shorter run or the opposite border.",
            Self::StitchOverlap => "No clear space for this stitch. Move nearby UVs or try the opposite border.",
            Self::StitchPins => "This stitch conflicts with pinned UVs. Try the other side or release the pins.",
            Self::Collapsed => "The edited island would have collapsed or flipped UV triangles.",
            Self::LiveUnsafe => "Live Unwrap could not verify a clear fit without changing seams. Try a smaller move.",
            Self::NoRelaxation => "No interior UVs could be relaxed with the current fixed points.",
            Self::IslandSelection => "Select an existing UV island to re-unwrap.",
            Self::ScaleSelection => "Average Island Scale needs at least two unpinned UV shells with surface area.",
            Self::EqualDensity => "These shells already have matching texel density.",
            Self::IslandUnwrap(error) => return error.fmt(f),
            Self::IslandPlacement => "The selected island could not be fitted without collapsing or overlapping UVs.",
            Self::PackFailed => "No safe fit in the base tile. Try packing all shells or freeing more space.",
            Self::PinConflict => "The pins prevent a valid unwrap here. Remove a pin and try again.",
            Self::TransformSelection => "Select at least one UV island to transform.",
            Self::InvalidTransform => "Use finite values and a positive UV scale.",
            Self::CollapsedTransform => "The transform would collapse a UV triangle.",
            Self::SphereFit => "Cannot open this sphere without folds. Try another pole axis, mark seams or select a rounder patch.",
            Self::CylinderFit => "Cannot open this cylinder without folds. Check the axis, mark a complete seam or select a shorter band.",
            Self::QuadSelection => "Shift-click a reference quad connected to another selected quad across an unmarked UV edge.",
            Self::QuadConflict => "The selection wraps around a pole or loop. Select a smaller patch or split the border.",
            Self::QuadLocked => "No free UVs. Select a wider patch, split the strip or check its pins.",
            Self::QuadUnsafe => "No safe grid fit. Try a smaller patch or a different reference quad.",
            Self::AlignSelection => "Select at least two UV points or one UV edge.",
            Self::AlignPins => "Selected pins disagree on this axis. Change the selection or unpin a point.",
            Self::AlignUnsafe => "Cannot align these UVs without a fold, seam change or possible overlap. Try a shorter row.",
            Self::StraightenRow => "Select open UV rows with at least three points each. Avoid branches and loops.",
            Self::MergeSelection => "Select at least two UV points to merge.",
            Self::MergeTarget => "Use finite cursor coordinates and a positive UV distance.",
            Self::MergePins => "The merge would move a pinned UV. Change the target or unpin it first.",
            Self::MergeFold => "The merge would collapse or flip a UV triangle. Select fewer points or reduce the distance.",
            Self::NoMerge => "No UV points to merge. Check the selection and distance.",
            Self::NoTransformation => "The transform leaves the UVs unchanged.",
        })
    }
}

impl std::error::Error for UvEditError {}

#[derive(Clone, Copy)]
struct Side {
    face: usize,
    corners: [usize; 2],
    opposite: usize,
}

impl Side {
    fn endpoints(self, uvs: &[[Vec2; 3]]) -> [Vec2; 2] {
        self.corners.map(|corner| uvs[self.face][corner])
    }
}

type Edges = HashMap<[u32; 2], (Side, Option<Side>)>;

struct Topology {
    edges: Edges,
    mapped: Vec<bool>,
}

impl Topology {
    fn new(triangles: &[[u32; 3]], uvs: &[[Vec2; 3]]) -> Result<Self, UvEditError> {
        if triangles.len() != uvs.len() || uvs.iter().flatten().any(|uv| !uv.is_finite()) {
            return Err(UvEditError::InvalidLayout);
        }
        let edges = Self::edges(triangles)?;
        Ok(Self { edges, mapped: uvs.iter().map(|&uv| signed_area(uv) != 0.0).collect() })
    }

    fn edges(triangles: &[[u32; 3]]) -> Result<Edges, UvEditError> {
        let mut edges = Edges::with_capacity(triangles.len());
        for (face, triangle) in triangles.iter().enumerate() {
            for i in 0..3 {
                let j = (i + 1) % 3;
                let (a, b) = if triangle[i] < triangle[j] { (i, j) } else { (j, i) };
                let side = Side { face, corners: [a, b], opposite: (i + 2) % 3 };
                if triangle[a] == triangle[b] {
                    return Err(UvEditError::NonManifold);
                }
                match edges.entry([triangle[a], triangle[b]]) {
                    Entry::Vacant(entry) => {
                        entry.insert((side, None));
                    }
                    Entry::Occupied(mut entry) => {
                        if entry.get_mut().1.replace(side).is_some() {
                            return Err(UvEditError::NonManifold);
                        }
                    }
                }
            }
        }
        Ok(edges)
    }

    fn pair(&self, selection: UvEdge) -> Option<(Side, Side)> {
        let &(a, Some(b)) = self.edges.get(&selection.vertices)? else { return None };
        if !self.mapped[a.face] || !self.mapped[b.face] {
            return None;
        }
        if selection.face == a.face {
            Some((a, b))
        } else if selection.face == b.face {
            Some((b, a))
        } else {
            None
        }
    }

    fn islands(&self, uvs: &[[Vec2; 3]], cuts: &HashSet<[u32; 2]>) -> Vec<usize> {
        let mut parent: Vec<_> = (0..uvs.len()).collect();
        for (edge, &(a, b)) in &self.edges {
            if let Some(b) = b
                && self.mapped[a.face]
                && self.mapped[b.face]
                && !cuts.contains(edge)
                && a.endpoints(uvs) == b.endpoints(uvs)
            {
                let (a, b) = (root(&mut parent, a.face), root(&mut parent, b.face));
                parent[a.max(b)] = a.min(b);
            }
        }
        (0..uvs.len()).map(|face| root(&mut parent, face)).collect()
    }
}

fn root(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

fn signed_area([a, b, c]: [Vec2; 3]) -> f64 {
    (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2())
}

fn valid_edit(before: [Vec2; 3], after: [Vec2; 3]) -> bool {
    let area = signed_area(after);
    area.is_finite() && area * signed_area(before) > 0.0
}

pub struct CutResult {
    pub corners: Vec<[Vec2; 3]>,
    pub outside_base_tile: bool,
}

/// Split the selected chart edges and place the detached parts in free space.
/// Relative UV size and orientation are retained for each part.
pub fn cut(triangles: &[[u32; 3]], uvs: &[[Vec2; 3]], selection: &[UvEdge]) -> Result<CutResult, UvEditError> {
    if selection.is_empty() {
        return Err(UvEditError::CutSelection);
    }
    let topology = Topology::new(triangles, uvs)?;
    let mut cuts = HashSet::with_capacity(selection.len());
    let mut sides = Vec::with_capacity(selection.len());
    for &edge in selection {
        let (a, b) = topology.pair(edge).ok_or(UvEditError::CutSelection)?;
        if a.endpoints(uvs) != b.endpoints(uvs) {
            return Err(UvEditError::CutSelection);
        }
        cuts.insert(edge.vertices);
        sides.push((a.face, b.face));
    }
    let original = topology.islands(uvs, &HashSet::new());
    let edited = topology.islands(uvs, &cuts);
    if sides.iter().any(|&(a, b)| edited[a] == edited[b]) {
        return Err(UvEditError::IncompleteCut);
    }

    let mut counts = vec![0usize; uvs.len()];
    let mut bounds = vec![Bounds::EMPTY; uvs.len()];
    let mut full_bounds = Bounds::EMPTY;
    for (&part, uv) in edited.iter().zip(uvs) {
        counts[part] += 1;
        for &point in uv {
            bounds[part].include(point.as_dvec2());
            full_bounds.include(point.as_dvec2());
        }
    }
    let mut keep = vec![None; uvs.len()];
    for (part, &count) in counts.iter().enumerate().filter(|(_, count)| **count > 0) {
        let largest = &mut keep[original[part]];
        if largest.is_none_or(|previous| count > counts[previous]) {
            *largest = Some(part);
        }
    }
    let in_base_tile = full_bounds.lo.cmpge(DVec2::ZERO).all() && full_bounds.hi.cmple(DVec2::ONE).all();
    let mut occupied = Tile::default();
    let mut detached = Vec::new();
    for (part, &count) in counts.iter().enumerate().filter(|(_, count)| **count > 0) {
        if keep[original[part]] == Some(part) {
            if in_base_tile {
                occupied.mark(bounds[part]);
            }
        } else {
            detached.push((part, count));
        }
    }
    let mut outside_base_tile = false;
    let mut next_u = full_bounds.hi.x.ceil().max(1.0);
    let corners = place_detached(uvs, &edited, detached, &bounds, |extent| {
        let open = in_base_tile.then(|| occupied.place(extent)).flatten();
        open.unwrap_or_else(|| {
            outside_base_tile = true;
            let p = DVec2::new(next_u + GUTTER, full_bounds.lo.y.floor().min(0.0) + GUTTER);
            next_u = (p.x + extent.x + GUTTER).ceil();
            p
        })
    })?;
    Ok(CutResult { corners, outside_base_tile })
}

fn place_detached(
    uvs: &[[Vec2; 3]],
    edited: &[usize],
    mut detached: Vec<(usize, usize)>,
    bounds: &[Bounds],
    mut place: impl FnMut(DVec2) -> DVec2,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    // Give the larger detached islands the first choice of available space.
    detached.sort_unstable_by_key(|&(part, count)| (std::cmp::Reverse(count), part));
    let mut offsets = vec![DVec2::ZERO; uvs.len()];
    for (part, _) in detached {
        let extent = bounds[part].hi - bounds[part].lo;
        offsets[part] = place(extent) - bounds[part].lo;
    }
    uvs.iter()
        .zip(edited)
        .map(|(&uv, &part)| {
            let offset = offsets[part];
            if offset == DVec2::ZERO {
                return Ok(uv);
            }
            let moved = uv.map(|p| (p.as_dvec2() + offset).as_vec2());
            valid_edit(uv, moved).then_some(moved).ok_or(UvEditError::Collapsed)
        })
        .collect()
}

/// Align the opposite island or close a single slit edge within one island.
/// The selected side stays fixed. The two sides match by source vertex, not UV proximity.
pub fn stitch(triangles: &[[u32; 3]], uvs: &[[Vec2; 3]], edge: UvEdge) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let topology = Topology::new(triangles, uvs)?;
    let (fixed, moving) = topology.pair(edge).ok_or(UvEditError::StitchSelection)?;
    let islands = topology.islands(uvs, &HashSet::new());
    if islands[fixed.face] == islands[moving.face] {
        return stitch_chain::stitch_slit_edge(&topology, uvs, edge);
    }
    let [a, b] = fixed.endpoints(uvs).map(|p| p.as_dvec2());
    let [c, d] = moving.endpoints(uvs).map(|p| p.as_dvec2());
    let (target, source) = (b - a, d - c);
    let fixed_side = target.perp_dot(uvs[fixed.face][fixed.opposite].as_dvec2() - a);
    let moving_side = source.perp_dot(uvs[moving.face][moving.opposite].as_dvec2() - c);
    if fixed_side * moving_side >= 0.0 {
        return Err(UvEditError::StitchFold);
    }
    let across = DVec2::new(-target.y, target.x);
    let scale = source.length_squared().recip();
    let align = |p: Vec2| {
        let p = p.as_dvec2();
        // Keep every occurrence of the welded endpoints bit-for-bit equal.
        if p == c {
            a.as_vec2()
        } else if p == d {
            b.as_vec2()
        } else {
            let delta = p - c;
            (a + scale * (delta.dot(source) * target + source.perp_dot(delta) * across)).as_vec2()
        }
    };
    uvs.iter()
        .zip(&islands)
        .map(|(&uv, &id)| {
            if id != islands[moving.face] {
                return Ok(uv);
            }
            let moved = uv.map(align);
            valid_edit(uv, moved).then_some(moved).ok_or(UvEditError::Collapsed)
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Bounds {
    lo: DVec2,
    hi: DVec2,
}

impl Bounds {
    const EMPTY: Self = Self { lo: DVec2::splat(f64::INFINITY), hi: DVec2::splat(f64::NEG_INFINITY) };

    fn include(&mut self, point: DVec2) {
        self.lo = self.lo.min(point);
        self.hi = self.hi.max(point);
    }
}

const CELLS: u32 = 32;
const GUTTER: f64 = 1.0 / 1024.0;

/// Conservative placement inside the base tile. Grid cells touched by an
/// existing chart's bounding rectangle stay occupied.
#[derive(Default)]
struct Tile([u64; CELLS as usize]);

impl Tile {
    fn mark(&mut self, bounds: Bounds) {
        let [x0, y0] = (bounds.lo * f64::from(CELLS)).floor().as_uvec2().to_array();
        let [x1, y1] = (bounds.hi * f64::from(CELLS)).ceil().as_uvec2().to_array();
        let mask = ((1u64 << (x1 - x0)) - 1) << x0;
        for row in &mut self.0[y0 as usize..y1 as usize] {
            *row |= mask;
        }
    }

    fn place(&mut self, extent: DVec2) -> Option<DVec2> {
        let [width, height] = ((extent + 2.0 * GUTTER) * f64::from(CELLS)).ceil().as_uvec2().to_array();
        if width > CELLS || height > CELLS {
            return None;
        }
        let mask = (1u64 << width) - 1;
        for y in 0..=CELLS - height {
            let rows = &mut self.0[y as usize..(y + height) as usize];
            let used = rows.iter().fold(0, |used, &row| used | row);
            for x in 0..=CELLS - width {
                let mask = mask << x;
                if used & mask == 0 {
                    for row in rows {
                        *row |= mask;
                    }
                    return Some(DVec2::new(f64::from(x), f64::from(y)) / f64::from(CELLS) + GUTTER);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_detaches_in_free_uv_space_and_stitch_restores_the_border() {
        let triangles = [[0, 1, 2], [2, 1, 3], [4, 5, 6]];
        let a = Vec2::splat(0.125);
        let b = Vec2::new(0.375, 0.125);
        let c = Vec2::new(0.125, 0.375);
        let d = Vec2::splat(0.375);
        let uvs = [[a, b, c], [c, b, d], [Vec2::splat(0.625), Vec2::new(0.875, 0.625), Vec2::new(0.625, 0.875)]];
        let edge = UvEdge { face: 0, vertices: [1, 2] };
        let result = cut(&triangles, &uvs, &[edge]).unwrap();
        assert!(!result.outside_base_tile);
        assert_eq!(result.corners[0], uvs[0]);
        assert_ne!(result.corners[1], uvs[1]);
        assert_eq!(result.corners[2], uvs[2]);
        assert_eq!(stitch(&triangles, &result.corners, edge).unwrap(), uvs);
    }

    #[test]
    fn a_cut_path_must_separate_the_island() {
        let triangles = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
        let points = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y, Vec2::splat(0.5)];
        let uvs = triangles.map(|tri| tri.map(|v| points[v as usize]));
        let first = UvEdge { face: 0, vertices: [1, 4] };
        assert_eq!(cut(&triangles, &uvs, &[first]).err(), Some(UvEditError::IncompleteCut));
        let second = UvEdge { face: 2, vertices: [3, 4] };
        let result = cut(&triangles, &uvs, &[first, second]).unwrap();
        assert!(result.outside_base_tile);
        assert_eq!(result.corners[0], uvs[0]);
        assert_eq!(result.corners[3], uvs[3]);
        assert!(result.corners[1..3].iter().flatten().all(|p| p.x > 1.0));
    }

    #[test]
    fn stitch_rejects_faces_on_the_same_side_of_the_aligned_border() {
        let triangles = [[0, 1, 2], [1, 0, 3]];
        let uvs = [[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::splat(3.0), Vec2::new(2.0, 3.0), Vec2::new(2.0, 4.0)]];
        let edge = UvEdge { face: 0, vertices: [0, 1] };
        assert_eq!(stitch(&triangles, &uvs, edge), Err(UvEditError::StitchFold));
    }
}
