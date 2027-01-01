//! Join matching UV borders between shells or along a slit in one shell.
mod opening;
mod slit;
use super::{Bounds, GUTTER, Side, Tile, Topology, UvEdge, UvEditError, pins::stitch_seed, root, valid_edit};
use crate::{
    unwrap::{check_overlaps, clear_of_unselected_uvs},
    uv_cut::UvCutTopology,
};
use glam::{DVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

pub struct StitchedChain {
    pub corners: Vec<[Vec2; 3]>,
    /// Welded source edges in sorted order for preview overlays.
    pub edges: Vec<[u32; 2]>,
}

/// Hold the selected side fixed. One edge grows along both matching border
/// fans. Multiple edges specify an exact continuous run on the same side.
/// Fit the opposite island or, within one shell, only the opposite split points.
/// Pins are zero-based source corner indices (face * 3 + corner).
pub fn stitch_chain(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
) -> Result<StitchedChain, UvEditError> {
    preview_stitch(positions, triangles, uvs, selection, pins, StitchMode::Fixed)
        // Fixed fits historically report either kind as StitchOverlap.
        .map_err(|failure| match failure.error {
            UvEditError::StitchSelfOverlap => UvEditError::StitchOverlap,
            other => other,
        })
        .map(|preview| preview.joined)
}

pub struct StitchPreview {
    pub joined: StitchedChain,
    /// Exact original copies of the welded edges, reference side first.
    /// Pass either run to preview_stitch_fixed with the original UV layout.
    pub borders: [Vec<UvEdge>; 2],
    /// Both shells moved. A paired edge can also open both charts to clear a collision.
    pub relocated: bool,
    /// Full edge count when SuggestChain recovered only part of the border.
    pub original_count: Option<usize>,
    /// Open runs left by a partial fit. Each source edge contributes its
    /// two UV copies consecutively, suitable for a paired pick on the model.
    pub remaining: Vec<Vec<UvEdge>>,
}

/// Prefer the same anchored result as [`stitch_chain`]. If another shell
/// obstructs the join, offer a translated pair for review before applying.
/// A pin on either side always rules out translation. A model pick supplies
/// both UV sides of every selected mesh edge. One such pair grows just like
/// one border edge, while multiple pairs limit the join to the selected run.
pub fn preview_stitch_chain(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    preview_stitch(positions, triangles, uvs, selection, pins, StitchMode::Chain).map_err(|failure| failure.error)
}

/// Preview exactly one seam edge picked on the model, without following
/// the rest of the border. Both UV copies must belong to that same edge.
pub fn preview_stitch_pair(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    pair: [UvEdge; 2],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    preview_stitch(positions, triangles, uvs, &pair, pins, StitchMode::Pair).map_err(|failure| failure.error)
}

/// Hold the chosen side at its original coordinates. Fit exactly this run,
/// even for a single edge. Never relocate the pair or switch anchors.
pub fn preview_stitch_fixed(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    border: &[UvEdge],
    pins: &[u32],
) -> Result<StitchPreview, UvEditError> {
    preview_stitch(positions, triangles, uvs, border, pins, StitchMode::Hold).map_err(|failure| failure.error)
}

/// A rejected preview references the original mesh, never a partially welded layout.
#[derive(Debug, PartialEq, Eq)]
pub struct StitchFailure {
    pub error: UvEditError,
    /// One disconnected or folded face, or two conflicting source triangles.
    /// For overlap the moving face comes first.
    pub faces: Vec<usize>,
    /// A pin directly conflicting with a target (source face * 3 + corner).
    pub pin: Option<u32>,
    /// A full chain failed and its ordered border admits shorter trials.
    pub can_shorten: bool,
}

impl From<UvEditError> for StitchFailure {
    fn from(error: UvEditError) -> Self {
        Self { error, faces: Vec::new(), pin: None, can_shorten: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StitchMode {
    /// Grow one edge into a chain, keeping the original reference fixed.
    Fixed,
    /// Use only the specified edges and keep the reference fixed.
    Hold,
    /// Allow relocation of an unpinned pair and grow a single seed.
    Chain,
    /// Like Chain, but also check shorter joins if the full run fails.
    SuggestChain,
    /// Exactly the two copies of one edge picked in the viewport.
    Pair,
}

/// As the individual preview functions, with source locations for a rejected fit.
pub fn preview_stitch(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    selection: &[UvEdge],
    pins: &[u32],
    mode: StitchMode,
) -> Result<StitchPreview, StitchFailure> {
    if triangles.iter().flatten().any(|&v| v as usize >= positions.len()) {
        return Err(UvEditError::InvalidLayout.into());
    }
    let suggest = mode == StitchMode::SuggestChain;
    let mode = if suggest { StitchMode::Chain } else { mode };
    let topology = Topology::new(triangles, uvs)?;
    let &seed = selection.first().ok_or(UvEditError::StitchSelection)?;
    let (fixed, opposite) = topology.pair(seed).ok_or(UvEditError::StitchSelection)?;
    let islands = topology.islands(uvs, &HashSet::new());
    let (fixed, moving) = (islands[fixed.face], islands[opposite.face]);
    let paired = matches!(mode, StitchMode::Chain | StitchMode::Pair)
        && selection.contains(&UvEdge { face: opposite.face, ..seed });
    if mode == StitchMode::Pair && (!paired || selection.len() != 2) {
        return Err(UvEditError::StitchSelection.into());
    }
    let (fans, mut pairs) = border_pairs(&topology, uvs, &islands, fixed, moving);
    if fixed == moving {
        slit::orient(&mut pairs, &fans, seed)?;
    }
    // Count each source edge once, but require exactly the requested sides.
    // Dropping duplicate vertex keys alone would accept partial or mixed picks.
    let invalid_side = |edge: &UvEdge| StitchFailure {
        faces: topology.pair(*edge).map(|(side, _)| side.face).into_iter().collect(),
        ..UvEditError::StitchSelection.into()
    };
    let mut sides = HashMap::new();
    for edge in selection {
        let &(a, b) = pairs.get(&edge.vertices).ok_or_else(|| invalid_side(edge))?;
        let bit = if edge.face == a.face {
            1
        } else if paired && edge.face == b.face {
            2
        } else {
            return Err(invalid_side(edge));
        };
        let mask = sides.entry(edge.vertices).or_insert(0);
        if *mask & bit != 0 {
            return Err(invalid_side(edge));
        }
        *mask |= bit;
    }
    if paired && let Some(edge) = selection.iter().find(|edge| sides[&edge.vertices] != 3) {
        return Err(invalid_side(edge));
    }
    let explicit = matches!(mode, StitchMode::Pair | StitchMode::Hold) || sides.len() > 1;
    if explicit {
        pairs.retain(|edge, _| sides.contains_key(edge));
    }
    let edges = connected_edges(&pairs, &fans, seed.vertices);
    if explicit
        && edges.len() != sides.len()
        && let Some(edge) = selection.iter().find(|edge| edges.binary_search(&edge.vertices).is_err())
    {
        return Err(invalid_side(edge));
    }

    let input = Join { positions, triangles, uvs, pins, topology: &topology, islands: &islands, fans: &fans };
    // A viewport pick has no preferred side. Anchor the pinned shell,
    // otherwise the larger shell, breaking ties by its first source face.
    let priority = |id| {
        (
            pins.iter().any(|&p| islands.get(p as usize / 3) == Some(&id)),
            islands.iter().filter(|&&i| i == id).count(),
            std::cmp::Reverse(id),
        )
    };
    let reverse = |pairs: &mut BorderPairs| {
        for (a, b) in pairs.values_mut() {
            std::mem::swap(a, b);
        }
    };
    let (fixed, moving) = if paired && priority(moving) > priority(fixed) {
        reverse(&mut pairs);
        (moving, fixed)
    } else {
        (fixed, moving)
    };
    let mut first = fit_border(&input, [fixed, moving], &pairs, &edges, mode, explicit, None);
    if paired && !matches!(&first, Ok(p) if !p.relocated) {
        // Exhaust both directions on the original run before suggesting a subset.
        reverse(&mut pairs);
        if let Ok(other) = fit_border(&input, [moving, fixed], &pairs, &edges, mode, explicit, None)
            && (!other.relocated || first.is_err())
        {
            return Ok(other);
        }
        reverse(&mut pairs);
    }
    // Keep every successful anchored or translated fit. Only a paired
    // single edge has two free shells and an unambiguous common axis.
    if mode == StitchMode::Pair
        && fixed != moving
        && let Err(failure) = &first
        && matches!(failure.error, UvEditError::StitchOverlap | UvEditError::StitchSelfOverlap)
        && let Some(preview) = opening::fit(&input, seed.vertices, pairs[&seed.vertices])
    {
        return Ok(preview);
    }
    if mode == StitchMode::Chain
        && edges.len() > 1
        && let Err(failure) = &mut first
        && matches!(
            failure.error,
            UvEditError::StitchPins
                | UvEditError::StitchFold
                | UvEditError::StitchOverlap
                | UvEditError::StitchSelfOverlap
        )
        && let Some(path) = ordered_border(&pairs, &fans, &edges)
    {
        failure.can_shorten = true;
        if !suggest {
            return first;
        }
        let mut partial = shorter_fit(&input, [fixed, moving], &pairs, &path, 0);
        if paired {
            reverse(&mut pairs);
            let best = partial.as_ref().map_or(0, |p| p.joined.edges.len());
            if let Some(other) = shorter_fit(&input, [moving, fixed], &pairs, &path, best) {
                partial = Some(other);
            }
        }
        if let Some(mut preview) = partial {
            preview.original_count = Some(edges.len());
            preview.remaining = remaining_runs(pairs, &fans, &edges, &preview.joined.edges);
            return Ok(preview);
        }
    }
    first
}

struct Join<'a> {
    positions: &'a [Vec3],
    triangles: &'a [[u32; 3]],
    uvs: &'a [[Vec2; 3]],
    pins: &'a [u32],
    topology: &'a Topology,
    islands: &'a [usize],
    fans: &'a [usize],
}

// Source vertex numbers do not describe border order. Walk paired UV fans
// so a candidate cannot jump a slit. Skip ambiguous branches. For a loop
// choose a deterministic break at the smallest paired endpoint.
fn ordered_border(pairs: &BorderPairs, fans: &[usize], edges: &[[u32; 2]]) -> Option<Vec<[u32; 2]>> {
    let mut links = HashMap::<_, Vec<_>>::new();
    for &edge in edges {
        let [a, b] = border_ends(pairs[&edge], fans);
        links.entry(a).or_default().push((edge, b));
        links.entry(b).or_default().push((edge, a));
    }
    if links.values().any(|next| next.len() > 2) {
        return None;
    }
    let mut at = *links.keys().min_by_key(|&end| (links[end].len(), *end))?;
    let mut path = Vec::with_capacity(edges.len());
    while path.len() < edges.len() {
        let &(edge, next) = links[&at].iter().find(|(edge, _)| Some(edge) != path.last())?;
        path.push(edge);
        at = next;
    }
    Some(path)
}

// Removing a continuous section leaves at most two runs. Reuse paired
// fan connectivity so a closed loop stays one run across its ordering cut.
// The full candidate map can include other seams between the same shells.
fn remaining_runs(
    mut pairs: BorderPairs,
    fans: &[usize],
    requested: &[[u32; 2]],
    joined: &[[u32; 2]],
) -> Vec<Vec<UvEdge>> {
    pairs.retain(|edge, _| requested.binary_search(edge).is_ok() && joined.binary_search(edge).is_err());
    let mut runs = Vec::new();
    for &seed in requested {
        if !pairs.contains_key(&seed) {
            continue;
        }
        let mut run = Vec::new();
        for vertices in connected_edges(&pairs, fans, seed) {
            let (a, b) = pairs.remove(&vertices).unwrap();
            // A paired preview may have tried both holds. Use a stable
            // face order independent of which direction was tried last.
            let mut faces = [a.face, b.face];
            faces.sort_unstable();
            run.extend(faces.map(|face| UvEdge { face, vertices }));
        }
        runs.push(run);
    }
    runs
}

// Favor stretches that face outwards on BOTH charts. An interior turn can
// put most of the moving shell across the held one. Sample the border in
// linear time and use the score only to choose trials, never to accept one.
fn border_scores(pairs: &BorderPairs, path: &[[u32; 2]], uvs: &[[Vec2; 3]]) -> Vec<f64> {
    let samples: Vec<_> = path
        .iter()
        .step_by(path.len().div_ceil(48))
        .map(|edge| {
            let (a, b) = pairs[edge];
            [a, b].map(|side| side.endpoints(uvs)[0].as_dvec2())
        })
        .collect();
    let mut prefix = vec![0.];
    for edge in path {
        let (a, b) = pairs[edge];
        let mut cost = 0.;
        for (i, side) in [a, b].into_iter().enumerate() {
            let [x, y] = side.endpoints(uvs).map(|p| p.as_dvec2());
            let inward = (y - x).perp().normalize_or_zero();
            let inward = inward * inward.dot(uvs[side.face][side.opposite].as_dvec2() - x).signum();
            for pair in &samples {
                let dir = (x - pair[i]).normalize_or_zero();
                cost += inward.dot(dir);
            }
        }
        prefix.push(prefix.last().unwrap() + cost);
    }
    prefix
}

// Safety is not monotone with length. Prefer longer runs, but bound the
// number of trials independently of mesh density.
fn shorter_fit(
    input: &Join<'_>,
    ids: [usize; 2],
    pairs: &BorderPairs,
    path: &[[u32; 2]],
    best: usize,
) -> Option<StitchPreview> {
    let n = path.len();
    if best >= n - 1 {
        return None;
    }
    let search = |clear: Option<Clearance<'_>>| {
        let scores = border_scores(pairs, path, input.uvs);
        let mut lengths = vec![n - 1, 3 * n / 4, n / 2, n / 4, n / 8, n / 16, 4, 2, 1];
        lengths.sort_unstable_by(|a, b| b.cmp(a));
        lengths.dedup();
        for len in lengths.into_iter().filter(|&len| len > best && len < n) {
            let cost = |i: usize| scores[i + len] - scores[i];
            let best_start = (0..=n - len).min_by(|&a, &b| cost(a).total_cmp(&cost(b))).unwrap();
            let mut starts = vec![best_start, 0, n - len];
            starts.sort_unstable();
            starts.dedup();
            for start in starts {
                let mut run = path[start..start + len].to_vec();
                run.sort_unstable();
                if let Ok(fit) = fit_border(input, ids, pairs, &run, StitchMode::Chain, true, clear) {
                    return Some(fit);
                }
            }
        }
        None
    };
    if ids[0] == ids[1] {
        // Slit trials each move a different set of faces inside the shell.
        return search(None);
    }
    let moving: Vec<_> = input.islands.iter().map(|&i| i == ids[1]).collect();
    crate::unwrap::with_placement_check(input.uvs, &moving, |clear| search(Some(clear)))
}

type Clearance<'a> = &'a dyn Fn(&[[Vec2; 3]]) -> bool;

fn fit_border(
    &Join { positions, triangles, uvs, pins, topology, islands, fans }: &Join<'_>,
    [fixed, moving]: [usize; 2],
    pairs: &BorderPairs,
    edges: &[[u32; 2]],
    mode: StitchMode,
    explicit: bool,
    trial: Option<Clearance<'_>>,
) -> Result<StitchPreview, StitchFailure> {
    let finish = |corners, relocated| {
        let mut borders = [Vec::with_capacity(edges.len()), Vec::with_capacity(edges.len())];
        for &vertices in edges {
            let (a, b) = pairs[&vertices];
            borders[0].push(UvEdge { face: a.face, vertices });
            borders[1].push(UvEdge { face: b.face, vertices });
        }
        StitchPreview {
            joined: StitchedChain { corners, edges: edges.to_vec() },
            borders,
            relocated,
            original_count: None,
            remaining: Vec::new(),
        }
    };
    if fixed == moving {
        return slit::close(topology, uvs, fans, pairs, edges, pins).map(|corners| finish(corners, false));
    }
    let selected: Vec<_> = islands.iter().map(|&i| i == moving).collect();
    let mut targets = HashMap::new();
    for edge in edges {
        let (a, b) = pairs[edge];
        for (c, target) in b.corners.into_iter().zip(a.endpoints(uvs)) {
            if targets.insert(fans[3 * b.face + c], target).is_some_and(|old| old != target) {
                return Err(StitchFailure { faces: vec![b.face, a.face], ..UvEditError::StitchFold.into() });
            }
        }
    }
    let mut has_pins = false;
    for &pin in pins {
        let index = pin as usize;
        let &fan = fans.get(index).ok_or(UvEditError::InvalidLayout)?;
        if selected[index / 3] {
            has_pins = true;
            let point = uvs[index / 3][index % 3];
            if targets.insert(fan, point).is_some_and(|old| old != point) {
                return Err(StitchFailure { pin: Some(pin), ..UvEditError::StitchPins.into() });
            }
        }
    }

    // Compact only the moving chart. The fit first removes rotation and
    // scale, then spreads the residual of a curved join harmonically.
    let mut cut = UvCutTopology { triangles: Vec::new(), source_vertices: Vec::new(), seams: Vec::new() };
    let mut local = HashMap::new();
    let mut before = Vec::new();
    let mut desired = Vec::new();
    let mut anchors = Vec::new();
    for (i, &move_face) in selected.iter().enumerate() {
        if !move_face {
            continue;
        }
        let mut uv = uvs[i];
        let ids = std::array::from_fn(|c| {
            let fan = fans[i * 3 + c];
            if let Some(&point) = targets.get(&fan) {
                anchors.push(before.len() * 3 + c);
                uv[c] = point;
            }
            *local.entry(fan).or_insert_with(|| {
                cut.source_vertices.push(triangles[i][c]);
                cut.source_vertices.len() - 1
            })
        });
        cut.triangles.push(ids);
        before.push(uvs[i]);
        desired.push(uv);
    }
    let fitted = stitch_seed(&cut, &before, &desired, &anchors).ok_or(if has_pins {
        UvEditError::StitchPins
    } else {
        UvEditError::StitchFold
    })?;
    let valid = |uv: &[[Vec2; 3]]| before.iter().zip(uv).all(|(&old, &new)| valid_edit(old, new));
    let mut fits = Vec::new();
    if valid(&fitted) {
        if let Ok(relaxed) = super::relax::relax_stitch(positions, &cut, &fitted, &anchors) {
            fits.push(relaxed);
        }
        fits.push(fitted.clone());
    }
    // A single edge determines a similarity. For curved joins, retry if
    // the harmonic displacement folds the chart or introduces stretch.
    if edges.len() > 1 {
        let source: Vec<_> = cut.triangles.iter().map(|t| t.map(|i| cut.source_vertices[i])).collect();
        let score = |uv: &[[Vec2; 3]]| crate::unwrap::stretch_count(positions, &source, uv);
        if (fits.is_empty() || score(&fitted) > score(&before))
            && let Some(repaired) = repair_border(positions, &cut, &fitted, &anchors, &before)
        {
            fits.push(repaired);
            fits.sort_by_cached_key(|uv| score(uv));
        }
    }
    if fits.is_empty() {
        let faces = selected
            .iter()
            .enumerate()
            .filter_map(|(i, &m)| m.then_some(i))
            .zip(before.iter().zip(&fitted))
            .find_map(|(face, (&old, &new))| (!valid_edit(old, new)).then_some(face));
        let error = if has_pins { UvEditError::StitchPins } else { UvEditError::StitchFold };
        return Err(StitchFailure { faces: faces.into_iter().collect(), ..error.into() });
    }
    let mut corners = uvs.to_vec();
    let mut weld_conflict = None;
    let can_move = matches!(mode, StitchMode::Chain | StitchMode::Pair)
        && !has_pins
        && !pins.iter().any(|&p| islands[p as usize / 3] == fixed);
    let pair: Vec<_> = islands.iter().map(|&id| id == fixed || id == moving).collect();
    let mut blocked = None;
    let mut try_fit = |candidate: &[[Vec2; 3]], blocked: &mut Option<Vec<[Vec2; 3]>>| {
        if !valid(candidate) {
            return false;
        }
        for (dst, src) in corners.iter_mut().zip(&selected).filter_map(|(face, &m)| m.then_some(face)).zip(candidate) {
            *dst = *src;
        }
        for &pin in pins {
            let i = pin as usize;
            corners[i / 3][i % 3] = uvs[i / 3][i % 3];
        }
        // A coincident edge elsewhere could close a slit or join a third shell.
        weld_conflict = conflicting_join(topology, edges, uvs, &corners, &selected);
        if weld_conflict.is_some() {
            return false;
        }
        let clear = match trial {
            Some(check) => check(candidate),
            None => clear_of_unselected_uvs(uvs, &selected, candidate),
        };
        if clear && clear_inside(candidate) {
            return true;
        }
        if can_move && blocked.is_none() {
            let joined: Vec<_> = corners.iter().zip(&pair).filter_map(|(&uv, &both)| both.then_some(uv)).collect();
            if clear_inside(&joined) {
                *blocked = Some(corners.clone());
            }
        }
        false
    };
    // Exhaust anchored fits before considering a change in placement.
    if fits.iter().any(|fit| try_fit(fit, &mut blocked)) {
        return Ok(finish(corners, false));
    }
    if mode != StitchMode::Fixed && !has_pins && explicit && blocked.is_none() && valid(&fitted) {
        let sides = edges.iter().map(|e| pairs[e].0);
        let found = open_ends(sides, uvs, &fitted).any(|opened| blocked.is_none() && try_fit(&opened, &mut blocked));
        if found {
            return Ok(finish(corners, false));
        }
    }
    // Rejected shorter runs never replace the original diagnostic.
    if trial.is_some() && blocked.is_none() {
        return Err(UvEditError::StitchOverlap.into());
    }
    // Only look up a witness once all safe alternatives have failed.
    let obstruction = |trial: &[[Vec2; 3]]| {
        let faces = crate::unwrap::first_moving_overlap(trial, &selected);
        let error = if faces.is_some_and(|[_, other]| pair[other]) {
            UvEditError::StitchSelfOverlap
        } else {
            UvEditError::StitchOverlap
        };
        StitchFailure { error, faces: faces.into_iter().flatten().collect(), pin: None, can_shorten: false }
    };
    let Some(blocked) = blocked else {
        if let Some(faces) = weld_conflict {
            return Err(StitchFailure { faces: faces.to_vec(), ..UvEditError::StitchFold.into() });
        }
        return Err(obstruction(&corners));
    };
    let corners = place_pair(&blocked, &pair, |trial| exact_join(topology, edges, uvs, trial, &pair))
        .map_err(|_| obstruction(&blocked))?;
    Ok(finish(corners, true))
}

// Rebalance a local band using the same surface metric as chart flattening.
// A free outline can improve curved borders considerably, but can also close
// gaps between fingers. If that happens, constrain the more distant rim.
fn repair_border(
    positions: &[Vec3],
    cut: &UvCutTopology,
    seed: &[[Vec2; 3]],
    anchors: &[usize],
    before: &[[Vec2; 3]],
) -> Option<Vec<[Vec2; 3]>> {
    let points: Vec<_> = cut.source_vertices.iter().map(|&v| positions[v as usize].as_dvec3()).collect();
    let mut fixed = vec![false; points.len()];
    for &i in anchors {
        fixed[cut.triangles[i / 3][i % 3]] = true;
    }
    // The metric solver assumes positive winding. Reflect a clockwise
    // chart for the solve and undo that reflection before validation.
    let sign = super::signed_area(before[0]).signum();
    let reflect = |p: DVec2| DVec2::new(p.x, p.y * sign);
    let mut initial = vec![DVec2::ZERO; points.len()];
    let mut rim = HashSet::new();
    for (&face, uv) in cut.triangles.iter().zip(seed) {
        for i in 0..3 {
            let (a, b) = (face[i], face[(i + 1) % 3]);
            initial[a] = reflect(uv[i].as_dvec2());
            if !rim.remove(&(b, a)) {
                rim.insert((a, b));
            }
        }
    }
    let mut distance: Vec<_> = fixed.iter().map(|&pin| if pin { 0 } else { usize::MAX }).collect();
    // Freeze the rest of large charts. Advance a whole ring at a time
    // so the solve is independent of triangle order.
    for ring in 1..=24 {
        for face in &cut.triangles {
            if face.iter().any(|&v| distance[v] < ring) {
                for &v in face {
                    distance[v] = distance[v].min(ring);
                }
            }
        }
    }
    for (radius, constrain) in [(24, false), (12, true)] {
        for (v, &d) in distance.iter().enumerate() {
            fixed[v] = d == 0 || d > radius;
        }
        if constrain {
            for &(a, b) in &rim {
                fixed[a] |= distance[a] > 3;
                fixed[b] |= distance[b] > 3;
            }
        }
        // Bound each attempt separately so a large chart cannot consume
        // the second solve’s budget before its rim is constrained.
        let mut budget = 800_000;
        let solved = crate::unwrap::balance_density(&points, &cut.triangles, initial.clone(), &fixed, &mut budget)?;
        let corners: Vec<_> = cut.triangles.iter().map(|face| face.map(|i| reflect(solved[i]).as_vec2())).collect();
        if !before.iter().zip(&corners).all(|(&old, &new)| valid_edit(old, new)) || !clear_inside(&corners) {
            continue;
        }
        let locked: Vec<_> =
            cut.triangles.iter().flatten().enumerate().filter_map(|(corner, &v)| fixed[v].then_some(corner)).collect();
        if let Ok(relaxed) = super::relax::relax_stitch(positions, cut, &corners, &locked)
            && clear_inside(&relaxed)
        {
            return Some(relaxed);
        }
        return Some(corners);
    }
    None
}

// A short selection can leave the next border edges sitting on top of
// each other. Shear the free ends outwards, leaving the entire projection
// of the requested run unchanged. Use the length-weighted outward normal
// so the direction is independent of which edge the artist clicked first.
fn open_ends(
    sides: impl Iterator<Item = Side> + Clone,
    uvs: &[[Vec2; 3]],
    fitted: &[[Vec2; 3]],
) -> impl Iterator<Item = Vec<[Vec2; 3]>> {
    let normal = sides
        .clone()
        .map(|side| {
            let [a, b] = side.endpoints(uvs).map(|p| p.as_dvec2());
            let n = (b - a).perp();
            n * (a - uvs[side.face][side.opposite].as_dvec2()).dot(n).signum()
        })
        .sum::<DVec2>()
        .normalize_or_zero();
    let axis = normal.perp();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in sides.flat_map(|side| side.endpoints(uvs)) {
        let t = p.as_dvec2().dot(axis);
        lo = lo.min(t);
        hi = hi.max(t);
    }
    // Try a narrow opening first. Limit the shear to about 19 degrees.
    [0.04, 0.15, 0.35].into_iter().filter_map(move |slope| {
        let mut changed = false;
        let mut opened = Vec::with_capacity(fitted.len());
        for &tri in fitted {
            let after = tri.map(|p| {
                let t = p.as_dvec2().dot(axis);
                let distance = (lo - t).max(t - hi);
                if distance > 0. { (p.as_dvec2() + normal * (slope * distance)).as_vec2() } else { p }
            });
            if !valid_edit(tri, after) {
                return None;
            }
            changed |= tri != after;
            opened.push(after);
        }
        changed.then_some(opened)
    })
}

pub(super) fn exact_join(
    topology: &Topology,
    edges: &[[u32; 2]],
    uvs: &[[Vec2; 3]],
    corners: &[[Vec2; 3]],
    affected: &[bool],
) -> bool {
    conflicting_join(topology, edges, uvs, corners, affected).is_none()
}

fn conflicting_join(
    topology: &Topology,
    edges: &[[u32; 2]],
    uvs: &[[Vec2; 3]],
    corners: &[[Vec2; 3]],
    affected: &[bool],
) -> Option<[usize; 2]> {
    topology.edges.iter().find_map(|(edge, &(a, b))| {
        let b = b?;
        if !affected[a.face] && !affected[b.face] {
            return None;
        }
        let shared = a.endpoints(corners) == b.endpoints(corners);
        let intended = a.endpoints(uvs) == b.endpoints(uvs) || edges.binary_search(edge).is_ok();
        (shared != intended).then_some([a.face, b.face])
    })
}

fn clear_inside(corners: &[[Vec2; 3]]) -> bool {
    let (overlap, complete) = check_overlaps(corners);
    complete && overlap.is_empty()
}

// Translate the entire pair by a single offset, with no rescaling. Reserve
// stationary triangles in the same tile grid as Cut. When the tile is
// crowded, try a separate staging area to the right of all occupied UVs.
fn place_pair(
    corners: &[[Vec2; 3]],
    pair: &[bool],
    preserves_welds: impl Fn(&[[Vec2; 3]]) -> bool,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let mut bounds = Bounds::EMPTY;
    let mut tile = Tile::default();
    let mut right = 1.0_f64;
    for (face, &joined) in corners.iter().zip(pair) {
        if joined {
            for p in face {
                bounds.include(p.as_dvec2());
            }
        } else {
            let mut obstacle = Bounds::EMPTY;
            for p in face {
                right = right.max(f64::from(p.x));
                obstacle.include(p.as_dvec2().clamp(DVec2::ZERO, DVec2::ONE));
            }
            tile.mark(obstacle);
        }
    }
    let in_tile = tile.place(bounds.hi - bounds.lo);
    // Adding a large positive U offset can round a thin triangle through
    // zero area. Retry near zero on the opposite side, always translating
    // from the untouched pair and checking every stationary triangle.
    let right = DVec2::new(right.ceil() + GUTTER, GUTTER);
    let left = DVec2::new(bounds.lo.x - bounds.hi.x - GUTTER, GUTTER);
    let mut error = UvEditError::StitchOverlap;
    for origin in in_tile.into_iter().chain([right, left]) {
        let mut trial = corners.to_vec();
        match translate_pair(&mut trial, pair, origin - bounds.lo) {
            Ok(()) if preserves_welds(&trial) => return Ok(trial),
            Ok(()) => error = UvEditError::StitchFold,
            Err(reason) => error = reason,
        }
    }
    Err(error)
}

fn translate_pair(corners: &mut [[Vec2; 3]], pair: &[bool], offset: DVec2) -> Result<(), UvEditError> {
    let mut moved = Vec::new();
    for (face, &joined) in corners.iter_mut().zip(pair) {
        if joined {
            let after = face.map(|p| (p.as_dvec2() + offset).as_vec2());
            if !valid_edit(*face, after) {
                return Err(UvEditError::StitchFold);
            }
            moved.push(after);
            *face = after;
        }
    }
    if !clear_inside(&moved) {
        return Err(UvEditError::StitchSelfOverlap);
    }
    if !clear_of_unselected_uvs(corners, pair, &moved) {
        return Err(UvEditError::StitchOverlap);
    }
    Ok(())
}

pub(super) fn stitch_slit_edge(
    topology: &Topology,
    uvs: &[[Vec2; 3]],
    edge: UvEdge,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let pair = topology.pair(edge).ok_or(UvEditError::StitchSelection)?;
    if pair.0.endpoints(uvs) == pair.1.endpoints(uvs) {
        return Err(UvEditError::StitchSelection);
    }
    let fans = super::partial::fans(topology, uvs, &Default::default());
    slit::close(topology, uvs, &fans, &HashMap::from([(edge.vertices, pair)]), &[edge.vertices], &[])
        .map_err(|e| e.error)
}

type BorderPairs = HashMap<[u32; 2], (Side, Side)>;

fn border_pairs(
    topology: &Topology,
    uvs: &[[Vec2; 3]],
    islands: &[usize],
    fixed: usize,
    moving: usize,
) -> (Vec<usize>, BorderPairs) {
    let mut fans: Vec<_> = (0..3 * uvs.len()).collect();
    let mut pairs = HashMap::new();
    for (&edge, &(a, b)) in &topology.edges {
        let Some(b) = b else { continue };
        let (i, j) = (islands[a.face], islands[b.face]);
        if i == j && (i == fixed || i == moving) && a.endpoints(uvs) == b.endpoints(uvs) {
            for (x, y) in a.corners.into_iter().zip(b.corners) {
                let x = root(&mut fans, a.face * 3 + x);
                let y = root(&mut fans, b.face * 3 + y);
                fans[x.max(y)] = x.min(y);
            }
        } else if (i, j) == (fixed, moving) {
            pairs.insert(edge, (a, b));
        } else if (i, j) == (moving, fixed) {
            pairs.insert(edge, (b, a));
        }
    }
    for i in 0..fans.len() {
        fans[i] = root(&mut fans, i);
    }
    (fans, pairs)
}

fn border_ends((a, b): (Side, Side), fans: &[usize]) -> [(usize, usize); 2] {
    [0, 1].map(|i| (fans[3 * a.face + a.corners[i]], fans[3 * b.face + b.corners[i]]))
}

// A shared mesh vertex alone is insufficient at a slit or a bow tie.
// Require continuity of the UV corner fan on *both* sides of each step.
fn connected_edges(pairs: &BorderPairs, fans: &[usize], seed: [u32; 2]) -> Vec<[u32; 2]> {
    let mut links = HashMap::new();
    for (&edge, &pair) in pairs {
        for end in border_ends(pair, fans) {
            links.entry(end).or_insert_with(Vec::new).push(edge);
        }
    }
    let mut pending = vec![seed];
    let mut seen = HashSet::new();
    while let Some(edge) = pending.pop() {
        if seen.insert(edge) {
            for end in border_ends(pairs[&edge], fans) {
                if let Some(next) = links.remove(&end) {
                    pending.extend(next);
                }
            }
        }
    }
    let mut result: Vec<_> = seen.into_iter().collect();
    result.sort_unstable();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Strip {
        positions: Vec<Vec3>,
        triangles: Vec<[u32; 3]>,
        uv: Vec<[Vec2; 3]>,
        border: Vec<UvEdge>,
    }

    // Two strips, each three squares tall. A slight bend in one border
    // prevents a single similarity transform from aligning all endpoints.
    fn strip() -> Strip {
        let positions: Vec<_> = (0..12).map(|v| Vec3::new((v % 3) as f32, (v / 3) as f32, 0.)).collect();
        let mut triangles = Vec::new();
        let mut uv = Vec::new();
        let mut border = Vec::new();
        for column in 0..2 {
            for row in 0..3 {
                let a = 3 * row + column;
                if column == 0 {
                    border.push(UvEdge { face: triangles.len(), vertices: [a + 1, a + 4] });
                }
                for face in [[a, a + 1, a + 4], [a, a + 4, a + 3]] {
                    triangles.push(face);
                    uv.push(face.map(|i| {
                        let p = positions[i as usize].truncate();
                        if column == 0 { p } else { p + Vec2::X * if i == 4 { 0.38 } else { 0.3 } }
                    }));
                }
            }
        }
        Strip { positions, triangles, uv, border }
    }

    #[test]
    fn curved_uv_stitch_repairs_a_folded_seed_in_both_windings() {
        for sign in [1., -1.] {
            let Strip { mut positions, mut triangles, mut uv, border } = strip();
            for (f, t) in triangles.iter().enumerate() {
                for (p, &v) in uv[f].iter_mut().zip(t) {
                    *p = positions[v as usize].truncate();
                    p.y *= sign;
                    if f >= 6 {
                        p.x += 4.;
                    } else if v == 4 {
                        p.x += 2.5;
                    }
                }
            }
            // The moving strip is one cell wide. Harmonic displacement
            // alone pulls the seam through its far edge at the sharp bend.
            let cut = UvCutTopology::from_seams(&triangles[6..], &[]).unwrap();
            let mut targets = uv[6..].to_vec();
            let mut anchors = Vec::new();
            for (f, t) in triangles[6..].iter().enumerate() {
                for (i, &v) in t.iter().enumerate() {
                    if v % 3 == 1 {
                        anchors.push(f * 3 + i);
                        targets[f][i].x = if v == 4 { 3.5 } else { 1.0 };
                    }
                }
            }
            let seed = stitch_seed(&cut, &uv[6..], &targets, &anchors).unwrap();
            assert!(seed.iter().zip(&uv[6..]).any(|(&new, &old)| !valid_edit(old, new)));
            positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
            triangles.push([12, 13, 14]);
            uv.push([Vec2::new(-0., -8.), Vec2::new(-1., -8.), Vec2::new(-1., -7.)]);
            let preview = preview_stitch_fixed(&positions, &triangles, &uv, &border, &[0, 36]).unwrap();
            let joined = &preview.joined.corners;
            assert!(!preview.relocated);
            assert_eq!(preview.joined.edges, [[1, 4], [4, 7], [7, 10]]);
            assert_eq!(&joined[..6], &uv[..6]);
            assert_eq!(
                joined[12].map(|p| p.to_array().map(f32::to_bits)),
                uv[12].map(|p| p.to_array().map(f32::to_bits))
            );
            assert!(joined.iter().zip(&uv).all(|(&new, &old)| valid_edit(old, new)));
            assert!(clear_inside(joined));
            for i in anchors {
                assert_eq!(joined[6 + i / 3][i % 3], targets[i / 3][i % 3]);
            }
            assert!(matches!(
                preview_stitch_fixed(&positions, &triangles, &uv, &border, &[18]),
                Err(UvEditError::StitchPins)
            ));
        }
    }

    #[test]
    fn uv_stitch_retries_translation_when_rounding_collapses_a_thin_tip() {
        // A unit-tall pair cannot fit inside the base tile. The tip is
        // narrower than an f32 step above one, but representable near zero.
        let tip = [Vec2::ZERO, Vec2::new(1e-8, 0.), Vec2::new(0., 1.)];
        let other = [Vec2::X, Vec2::ONE, Vec2::new(0.5, 0.5)];
        let mut faces = [tip, other];
        assert_eq!(
            translate_pair(&mut faces, &[true, false], DVec2::new(1. + GUTTER, GUTTER)),
            Err(UvEditError::StitchFold)
        );
        let faces = place_pair(&[tip, other], &[true, false], |_| true).unwrap();
        assert!(valid_edit(tip, faces[0]));
        assert!(faces[0].iter().all(|p| p.x < 0.));
        assert_eq!(faces[1], other);
    }

    #[test]
    fn fixed_stitch_replays_the_exact_run_from_either_side() {
        let Strip { positions, triangles, mut uv, border } = strip();
        // Allow either side to turn away after the requested run.
        for (tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (&v, point) in tri.iter().zip(face) {
                if v == 10 {
                    point.x = 0.75;
                }
            }
        }
        let hold = |edges: &[UvEdge], pins: &[u32]| preview_stitch_fixed(&positions, &triangles, &uv, edges, pins);
        for len in [1, 2, 3] {
            let a = hold(&border[..len], &[]).unwrap();
            let b = hold(&a.borders[1], &[]).unwrap();
            assert_eq!(a.joined.edges.len(), len);
            assert_eq!(a.joined.edges, b.joined.edges);
            assert!(!a.relocated && !b.relocated);
            assert_eq!(a.borders[0], b.borders[1]);
            assert_eq!(&a.joined.corners[..6], &uv[..6]);
            assert_eq!(&b.joined.corners[6..], &uv[6..]);
            assert_ne!(a.joined.corners, b.joined.corners);
            assert_eq!(hold(&b.borders[1], &[]).unwrap().joined.corners, a.joined.corners);
            // The opposite shell cannot move its pinned seam endpoint.
            assert!(matches!(hold(&a.borders[1], &[1]), Err(UvEditError::StitchPins)));
        }
    }

    #[test]
    fn uv_stitch_pair_opens_wrapped_shells_without_touching_a_pinned_neighbor() {
        // The wings on the right cross when the two copies of 0–1
        // coincide. Neither direction clears with an ordinary end shear.
        let triangles = [[0, 1, 2], [1, 3, 2], [1, 0, 4], [1, 4, 5], [6, 7, 8]];
        let positions =
            [[-1., 0.], [1., 0.], [0., 1.], [3., -0.5], [0., -1.], [3., 0.5], [7., 7.], [7.5, 7.], [7., 7.5]]
                .map(|[x, y]| Vec3::new(x, y, 0.));
        let pair = [0, 2].map(|face| UvEdge { face, vertices: [0, 1] });
        for sign in [1., -1.] {
            let mut uv =
                triangles.map(|tri| tri.map(|v| positions[v as usize].truncate() * Vec2::new(0.1, sign * 0.1)));
            for face in &mut uv[2..4] {
                for p in face {
                    *p += Vec2::splat(0.5);
                }
            }
            let fixed = |edge| preview_stitch_fixed(&positions, &triangles, &uv, &[edge], &[12]);
            assert!(fixed(pair[0]).is_err() && fixed(pair[1]).is_err());
            let preview = |pins: &[u32]| preview_stitch_pair(&positions, &triangles, &uv, pair, pins);
            for pin in [0, 6] {
                assert!(preview(&[pin, 12]).is_err());
            }
            // An interior pin can itself constrain a valid ordinary fit.
            // Either reject or keep that pin exact without moving both shells.
            for pin in [2, 8] {
                if let Ok(fit) = preview(&[pin, 12]) {
                    assert!(!fit.relocated);
                    let i = pin as usize;
                    let bits = |p: Vec2| p.to_array().map(f32::to_bits);
                    assert_eq!(bits(fit.joined.corners.as_flattened()[i]), bits(uv.as_flattened()[i]));
                }
            }
            let result = preview(&[12]).unwrap();
            assert!(result.relocated);
            assert_eq!(result.joined.edges, [[0, 1]]);
            let after = &result.joined.corners;
            assert_eq!(after[0][0], after[2][1]);
            assert_eq!(after[0][1], after[2][0]);
            assert_eq!(after[4].map(|p| p.to_array().map(f32::to_bits)), uv[4].map(|p| p.to_array().map(f32::to_bits)));
            assert!(uv.iter().zip(after).all(|(&a, &b)| valid_edit(a, b)));
            let area =
                |faces: &[[Vec2; 3]]| faces[..4].iter().map(|&f| super::super::signed_area(f).abs()).sum::<f64>();
            assert!((area(after) / area(&uv) - 1.).abs() < 1e-4);
            let review = crate::unwrap::review_layout(&positions, &triangles, after);
            assert!(review.overlap_complete && review.overlapping.is_empty() && review.stretched.is_empty());
            assert_eq!(preview(&[12]).unwrap().joined.corners, *after);

            // An inside-out shell puts both faces on the same side of the weld.
            for p in uv[2..4].iter_mut().flatten() {
                p.y = 1. - p.y;
            }
            assert!(preview_stitch_pair(&positions, &triangles, &uv, pair, &[12]).is_err());
        }
    }

    #[test]
    fn viewport_pair_distinguishes_one_edge_from_following_the_border() {
        let Strip { positions, triangles, uv, border } = strip();
        let topology = Topology::new(&triangles, &uv).unwrap();
        let pair =
            border.iter().map(|&e| [e, UvEdge { face: topology.pair(e).unwrap().1.face, ..e }]).collect::<Vec<_>>();
        let preview = |edges: &[UvEdge]| preview_stitch_chain(&positions, &triangles, &uv, edges, &[]);
        let single = preview_stitch_pair(&positions, &triangles, &uv, pair[0], &[]).unwrap();
        assert_eq!(single.joined.edges, [border[0].vertices]);
        assert_eq!(preview(&pair[0]).unwrap().joined.edges, border.iter().map(|e| e.vertices).collect::<Vec<_>>());
        let mut run = [pair[0][0], pair[1][1], pair[0][1], pair[1][0]];
        let joined = preview(&run).unwrap().joined;
        assert_eq!(joined.edges, [[1, 4], [4, 7]]);
        run.reverse();
        assert_eq!(preview(&run).unwrap().joined.corners, joined.corners);
        let pinned = preview_stitch_chain(&positions, &triangles, &uv, &pair[0], &[21]).unwrap();
        assert_eq!(pinned.joined.corners[6..], uv[6..]);
        assert_ne!(pinned.joined.corners[..6], uv[..6]);
        for invalid in [
            vec![pair[0][0], pair[0][1], pair[1][0]],
            vec![pair[0][0], pair[0][1], pair[0][1]],
            vec![pair[0][0], pair[1][1]],
            vec![pair[0][0], pair[0][1], pair[2][0], pair[2][1]],
        ] {
            assert!(matches!(preview(&invalid), Err(UvEditError::StitchSelection)));
        }
        assert!(matches!(
            preview_stitch_pair(&positions, &triangles, &uv, [border[0], border[1]], &[]),
            Err(UvEditError::StitchSelection)
        ));
    }

    #[test]
    fn stitch_chain_fits_both_directions_and_holds_pins_and_other_shells() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        triangles.push([12, 13, 14]);
        uv.push([Vec2::NEG_X, Vec2::new(-0.0, 0.), Vec2::Y]);
        // Pin a free point on the moving side as well as the held shell.
        let result = stitch_chain(&positions, &triangles, &uv, &border[1..2], &[1, 19]).unwrap();
        assert_eq!(result.edges, [[1, 4], [4, 7], [7, 10]]);
        assert_eq!(&result.corners[..6], &uv[..6]);
        assert_eq!(result.corners[6][1], uv[6][1]);
        assert_eq!(
            result.corners[12].map(|v| v.to_array().map(f32::to_bits)),
            uv[12].map(|v| v.to_array().map(f32::to_bits))
        );
        let topology = Topology::new(&triangles, &result.corners).unwrap();
        for edge in border {
            let (a, b) = topology.pair(edge).unwrap();
            assert_eq!(a.endpoints(&result.corners), b.endpoints(&result.corners));
        }
        assert!(uv.iter().zip(&result.corners).all(|(&a, &b)| super::super::valid_edit(a, b)));
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
    }

    #[test]
    fn stitch_chain_respects_an_explicit_run_and_rejects_gaps_or_wrong_sides() {
        let Strip { positions, triangles, mut uv, border } = strip();
        // The unselected end of the fixed border turns away from the join.
        for (tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (&v, point) in tri.iter().zip(face) {
                if v == 10 {
                    point.x = 0.75;
                }
            }
        }
        let join = |sel: &[UvEdge]| stitch_chain(&positions, &triangles, &uv, sel, &[]);
        let result = join(&border[..2]).unwrap();
        assert_eq!(result.edges, [[1, 4], [4, 7]]);
        let (a, b) = Topology::new(&triangles, &uv).unwrap().pair(border[2]).unwrap();
        assert_ne!(a.endpoints(&result.corners), b.endpoints(&result.corners));
        let gap =
            preview_stitch(&positions, &triangles, &uv, &[border[0], border[2]], &[], StitchMode::Chain).err().unwrap();
        assert_eq!(gap.error, UvEditError::StitchSelection);
        assert_eq!(gap.faces, [border[2].face]);
        for invalid in [
            vec![],
            vec![border[0], border[2]],
            vec![border[1], UvEdge { face: b.face, ..border[2] }],
            vec![border[0], border[0]],
            vec![UvEdge { face: 0, vertices: [0, 4] }],
        ] {
            assert!(matches!(join(&invalid), Err(UvEditError::StitchSelection)));
        }
    }

    #[test]
    fn partial_stitch_opens_only_the_unselected_end_of_a_bent_border() {
        let Strip { positions, triangles, mut uv, border } = strip();
        for (&tri, face) in triangles.iter().zip(&mut uv).take(6) {
            for (v, point) in tri.into_iter().zip(face) {
                if v == 10 {
                    point.x = 1.1;
                }
            }
        }
        let run = &border[..2];
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, run, &[]), Err(UvEditError::StitchOverlap)));
        let preview = preview_stitch_chain(&positions, &triangles, &uv, run, &[]).unwrap();
        assert!(!preview.relocated);
        let joined = preview.joined;
        assert_eq!(joined.edges, [[1, 4], [4, 7]]);
        assert_eq!(joined.corners[..6], uv[..6]);
        assert_eq!(check_overlaps(&joined.corners), (vec![], true));
        let topology = Topology::new(&triangles, &joined.corners).unwrap();
        let (a, b) = topology.pair(border[2]).unwrap();
        assert_ne!(a.endpoints(&joined.corners), b.endpoints(&joined.corners));
        let reverse = preview_stitch_chain(&positions, &triangles, &uv, &[run[1], run[0]], &[]).unwrap();
        assert_eq!(joined.corners, reverse.joined.corners);
    }

    #[test]
    fn stitch_chain_does_not_cross_a_split_fan() {
        // Both borders reach vertex 1. Only the fixed side is continuous.
        let side = |face| Side { face, corners: [0, 1], opposite: 2 };
        let pairs = HashMap::from([([0, 1], (side(0), side(1))), ([1, 2], (side(2), side(3)))]);
        let mut fans: Vec<_> = (0..12).collect();
        fans[6] = 1;
        assert_eq!(connected_edges(&pairs, &fans, [0, 1]), [[0, 1]]);
        fans[9] = 4;
        assert_eq!(connected_edges(&pairs, &fans, [0, 1]), [[0, 1], [1, 2]]);
    }

    #[test]
    fn stitch_remaining_runs_respect_gaps_loop_closure_and_explicit_ends() {
        let side = |face| Side { face, corners: [0, 1], opposite: 2 };
        let keys = [[0, 1], [1, 2], [2, 3], [3, 4]];
        let pairs: BorderPairs =
            keys.into_iter().enumerate().map(|(i, edge)| (edge, (side(2 * i), side(2 * i + 1)))).collect();
        let mut fans: Vec<_> = (0..24).collect();
        for i in 1..4 {
            for offset in [0, 3] {
                fans[6 * i + offset] = 6 * (i - 1) + offset + 1;
            }
        }
        let open = remaining_runs(pairs.clone(), &fans, &keys[..3], &keys[1..2]);
        assert_eq!(open.len(), 2);
        assert_eq!(open[0][0].vertices, keys[0]);
        assert_eq!(open[1][0].vertices, keys[2]);
        assert!(open.iter().all(|run| run.len() == 2));
        fans[19] = fans[0];
        fans[22] = fans[3];
        let closed = remaining_runs(pairs, &fans, &keys, &keys[1..3]);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].len(), 4);
    }

    #[test]
    fn partial_stitch_suggests_an_exact_run_without_releasing_pins() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        positions.extend([Vec3::Z, Vec3::Z + Vec3::X, Vec3::Z + Vec3::Y]);
        triangles.push([12, 13, 14]);
        uv.push([Vec2::new(-0., 6.), Vec2::new(1., 6.), Vec2::new(0., 7.)]);
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        // Pin both bottom seam copies and an unrelated tip. The upper two
        // edges can meet without closing the pinned edge.
        let pins = [1, 18, 36];
        let solve = |selection: &[UvEdge], mode| preview_stitch(&positions, &triangles, &uv, selection, &pins, mode);
        let original = solve(&border, StitchMode::Chain).err().unwrap();
        assert_eq!(original.error, UvEditError::StitchPins);
        assert!(original.can_shorten);
        let topology = Topology::new(&triangles, &uv).unwrap();
        let mut paired = border.clone();
        for &edge in &border {
            let (_, b) = topology.pair(edge).unwrap();
            paired.push(UvEdge { face: b.face, ..edge });
        }
        for selection in [&border[..1], &border, &paired] {
            let preview = solve(selection, StitchMode::SuggestChain).unwrap();
            assert_eq!(preview.original_count, Some(3));
            assert_eq!(preview.remaining, [vec![paired[0], paired[3]]]);
            assert!(!preview.relocated);
            assert_eq!(preview.joined.edges, [[4, 7], [7, 10]]);
            let after = preview.joined.corners;
            for pin in pins {
                let i = pin as usize;
                assert_eq!(bits(uv[i / 3][i % 3]), bits(after[i / 3][i % 3]));
            }
            assert_eq!(uv[12].map(bits), after[12].map(bits));
            assert_eq!(check_overlaps(&after), (vec![], true));
            let (a, b) = topology.pair(border[0]).unwrap();
            assert_ne!(a.endpoints(&after), b.endpoints(&after));
        }
        let single =
            |selection: &[UvEdge], mode| preview_stitch(&positions, &triangles, &uv, selection, &[18, 35], mode);
        let partial = single(&border[..2], StitchMode::SuggestChain).unwrap();
        assert_eq!(partial.original_count, Some(2));
        assert_eq!(partial.remaining, [vec![paired[0], paired[3]]]);
        assert_eq!(partial.borders[0], [border[1]]);
        assert_eq!(partial.joined.edges, [[4, 7]]);
    }

    #[test]
    fn partial_stitch_never_replaces_a_full_fit_or_repairs_invalid_selection() {
        let Strip { positions, triangles, uv, border } = strip();
        let solve = |selection: &[UvEdge], mode| preview_stitch(&positions, &triangles, &uv, selection, &[], mode);
        let expected = solve(&border, StitchMode::Chain).unwrap();
        let actual = solve(&border, StitchMode::SuggestChain).unwrap();
        assert!(actual.remaining.is_empty());
        assert_eq!(actual.joined.corners, expected.joined.corners);
        assert_eq!(actual.joined.edges, expected.joined.edges);
        let gap = solve(&[border[0], border[2]], StitchMode::SuggestChain).err().unwrap();
        assert!(!gap.can_shorten);
        assert_eq!(gap.error, UvEditError::StitchSelection);
        let blocked = preview_stitch(&positions, &triangles, &uv, &border, &[18, 24, 30], StitchMode::SuggestChain)
            .err()
            .unwrap();
        assert_eq!(
            blocked,
            preview_stitch(&positions, &triangles, &uv, &border, &[18, 24, 30], StitchMode::Chain).err().unwrap()
        );
    }

    #[test]
    fn stitch_diagnostics_locate_the_conflicting_pin_or_obstacle_only() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        // Two unrelated faces already overlap. Neither is in the path of the stitch.
        for x in [8., 8., 1.1] {
            let v = positions.len() as u32;
            positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
            triangles.push([v, v + 1, v + 2]);
            uv.push([Vec2::new(x, 0.1), Vec2::new(x + 0.1, 0.1), Vec2::new(x, 0.2)]);
        }
        let diagnose =
            |pins: &[u32], mode| preview_stitch(&positions, &triangles, &uv, &border, pins, mode).err().unwrap();
        let pin = diagnose(&[0, 18, 36], StitchMode::Chain);
        assert_eq!(pin.error, UvEditError::StitchPins);
        assert_eq!(pin.pin, Some(18));
        assert!(pin.faces.is_empty());
        for mode in [StitchMode::Chain, StitchMode::Hold] {
            let blocked = diagnose(&[0, 36, 42], mode);
            assert_eq!(blocked.error, UvEditError::StitchOverlap);
            assert_eq!(blocked.pin, None);
            assert!(matches!(blocked.faces.as_slice(), [6..=11, 14]));
        }
    }

    #[test]
    fn stitch_chain_rejects_obstacles_and_conflicting_pins() {
        let Strip { mut positions, mut triangles, mut uv, border } = strip();
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[18]), Err(UvEditError::StitchPins)));
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[36]), Err(UvEditError::InvalidLayout)));
        positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        triangles.push([12, 13, 14]);
        uv.push([Vec2::new(1.1, 0.1), Vec2::new(1.2, 0.1), Vec2::new(1.1, 0.2)]);
        assert!(matches!(stitch_chain(&positions, &triangles, &uv, &border, &[]), Err(UvEditError::StitchOverlap)));
        // An explicit hold also rules out relocating the joined pair.
        assert!(matches!(
            preview_stitch_fixed(&positions, &triangles, &uv, &border, &[]),
            Err(UvEditError::StitchOverlap)
        ));
        // A pin on either shell prevents relocating the joined pair.
        for pin in [0, 19] {
            assert!(matches!(
                preview_stitch_chain(&positions, &triangles, &uv, &border, &[pin]),
                Err(UvEditError::StitchOverlap)
            ));
        }
        // A pinned third shell blocks the join, but stays exactly in place.
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[36]).unwrap();
        assert!(preview.relocated);
        let joined = preview.joined;
        assert_eq!(joined.corners[12], uv[12]);
        assert!(joined.corners[..12].iter().flatten().all(|p| p.x > 1.2));
        assert_eq!(check_overlaps(&joined.corners), (vec![], true));
        assert!(uv.iter().zip(&joined.corners).all(|(&a, &b)| valid_edit(a, b)));
        let topology = Topology::new(&triangles, &joined.corners).unwrap();
        for edge in &border {
            let (a, b) = topology.pair(*edge).unwrap();
            assert_eq!(a.endpoints(&joined.corners), b.endpoints(&joined.corners));
        }
        // A smaller pair can use a gap in the same tile without rescaling.
        for point in uv.iter_mut().flatten() {
            *point = *point * 0.2 + Vec2::splat(0.1);
        }
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        assert!(preview.relocated);
        let placed = preview.joined.corners;
        assert_eq!(placed[12], uv[12]);
        assert!(placed.iter().flatten().all(|p| p.min_element() >= 0. && p.max_element() <= 1.));
        assert_eq!(check_overlaps(&placed), (vec![], true));
        let delta = placed[0][0] - uv[0][0];
        for (a, b) in placed[..6].iter().flatten().zip(uv.iter().flatten()) {
            assert!((*a - *b - delta).length() < 1e-6);
        }
    }

    #[test]
    fn stitch_preview_prefers_the_anchored_fit_and_never_moves_away_a_self_overlap() {
        let Strip { positions, triangles, mut uv, border } = strip();
        let anchored = stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        let preview = preview_stitch_chain(&positions, &triangles, &uv, &border, &[]).unwrap();
        assert!(!preview.relocated);
        assert_eq!(preview.joined.corners, anchored.corners);
        // The other island faces back over the held side after alignment.
        for p in uv[6..].iter_mut().flatten() {
            p.x = 4. - p.x;
        }
        let failure = preview_stitch(&positions, &triangles, &uv, &border, &[0], StitchMode::Hold).err().unwrap();
        assert_eq!(failure.error, UvEditError::StitchSelfOverlap);
        assert!(matches!(failure.faces.as_slice(), [6..=11, 0..=5]));
        assert!(matches!(
            preview_stitch_chain(&positions, &triangles, &uv, &border, &[]),
            Err(UvEditError::StitchSelfOverlap)
        ));
    }
}
