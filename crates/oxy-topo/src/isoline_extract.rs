//! Autoremesher-style UV-isoline quad extraction (MIT-inspired).
//!
//! Instant Meshes dual-graph face walks leave Swiss-cheese holes on closed
//! characters (#551). Autoremesher ([huxingyi/autoremesher](https://github.com/huxingyi/autoremesher),
//! MIT) extracts quads from integer isolines of a per-triangle UV field, then
//! collapses short edges, fills short holes, and drops non-manifold faces.
//!
//! UVs are supplied by the caller (Instant Meshes integer-jump chart). Pure
//! Rust; Instant Meshes reference C++ was not opened (GPL). See `CLEAN_ROOM.md`.

use glam::{Vec2, Vec3};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Oriented polygon loops in output vertex indices.
pub struct IsolineMesh {
    pub positions: Vec<Vec3>,
    pub faces: Vec<Vec<u32>>,
}

/// Autoremesher-style polygon cleanup for Instant Meshes dual extracts.
///
/// Fills short boundary holes with quads, drops non-manifold faces, and keeps
/// the largest island — the minimal Swiss-cheese repair set from Autoremesher's
/// `QuadExtractor` (MIT), without needing UV isolines or Eigen.
pub fn repair_polygon_mesh(positions: &[Vec3], mut faces: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
    if faces.is_empty() || positions.len() < 3 {
        return faces;
    }
    // Hole-fill only at the polygon stage. Instant Meshes dual extracts are
    // often many weakly-connected patches; keep_largest here would discard
    // most of the surface before holes can be closed. Island cleanup happens
    // after triangulation via keep_largest_component.
    for _ in 0..8 {
        let mut half_edges = rebuild_half_edges(&faces);
        let before = faces.len();
        fix_short_holes(positions, &mut faces, &mut half_edges);
        if faces.len() == before {
            break;
        }
    }
    let before_nm = faces.len();
    let cleaned = remove_nonmanifold_faces(faces.clone());
    if !cleaned.is_empty() && cleaned.len() * 2 >= before_nm {
        faces = cleaned;
        for _ in 0..4 {
            let mut half_edges = rebuild_half_edges(&faces);
            let before = faces.len();
            fix_short_holes(positions, &mut faces, &mut half_edges);
            if faces.len() == before {
                break;
            }
        }
    }
    faces
}

/// Extract a quad-dominant mesh from vertex UVs via Autoremesher-style isolines.
pub fn extract_isoline_mesh(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    vertex_uvs: &[Vec2],
    rho: f32,
) -> Option<IsolineMesh> {
    if vertex_uvs.len() != positions.len() {
        return None;
    }
    let corner_uvs: Vec<_> = triangles.iter().map(|t| t.map(|v| vertex_uvs[v as usize])).collect();
    extract_chart_graph(positions, triangles, &corner_uvs, rho, false)
}

/// Extract using one UV per triangle corner. Neighboring triangles may use
/// different integer grid frames at a seam. Reject charts that do not
/// align along a shared edge before attempting to weld their isolines.
pub fn extract_corner_isolines(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    corner_uvs: &[[Vec2; 3]],
    rho: f32,
) -> Option<IsolineMesh> {
    if !charts_share_integer_grid(triangles, corner_uvs) {
        return None;
    }
    extract_chart_graph(positions, triangles, corner_uvs, rho, false)
}

/// Extract grid cells without treating an isoline's crossings of source
/// triangle edges as extra polygon corners.
pub(crate) fn extract_shared_grid_isolines(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    corner_uvs: &[[Vec2; 3]],
    rho: f32,
) -> Option<IsolineMesh> {
    charts_share_integer_grid(triangles, corner_uvs)
        .then(|| extract_chart_graph(positions, triangles, corner_uvs, rho, true))
        .flatten()
}

fn charts_share_integer_grid(triangles: &[[u32; 3]], corner_uvs: &[[Vec2; 3]]) -> bool {
    if triangles.len() != corner_uvs.len() {
        return false;
    }
    let mut edge_charts = HashMap::with_capacity(triangles.len());
    for (tri, uv) in triangles.iter().zip(corner_uvs) {
        if uv.iter().any(|p| !p.is_finite()) {
            return false;
        }
        for i in 0..3 {
            let j = (i + 1) % 3;
            // Order both copies by mesh vertex ID to compare the same endpoints.
            let (edge, chart) =
                if tri[i] < tri[j] { ([tri[i], tri[j]], [uv[i], uv[j]]) } else { ([tri[j], tri[i]], [uv[j], uv[i]]) };
            match edge_charts.entry(edge) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(chart);
                }
                std::collections::hash_map::Entry::Occupied(entry) => {
                    if !edge_charts_align(*entry.get(), chart) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn edge_charts_align([a, b]: [Vec2; 2], mut other: [Vec2; 2]) -> bool {
    const UV_EPS: f32 = 1e-4;
    for _ in 0..4 {
        let translation = a - other[0];
        let integer = translation.round();
        if (translation - integer).abs().max_element() <= UV_EPS
            && (b - other[1] - integer).abs().max_element() <= UV_EPS
        {
            return true;
        }
        other = other.map(|p| Vec2::new(-p.y, p.x));
    }
    false
}

fn extract_chart_graph(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    corner_uvs: &[[Vec2; 3]],
    rho: f32,
    merge_grid_segments: bool,
) -> Option<IsolineMesh> {
    if positions.len() < 3 || triangles.is_empty() || corner_uvs.len() != triangles.len() || rho <= 1e-8 {
        return None;
    }

    let mut cross_points: Vec<Vec3> = Vec::new();
    let mut cross_src: Vec<usize> = Vec::new();
    let mut point_key: HashMap<[i64; 3], u32> = HashMap::new();
    // Tighter weld than Autoremesher's default proximity — a loose quant +
    // short-edge collapse merged the whole isoline graph into a handful of points.
    let quant = (rho * 0.002).max(1e-7);

    let mut add_point = |p: Vec3, tri: usize| -> u32 {
        let key = [(p.x / quant).round() as i64, (p.y / quant).round() as i64, (p.z / quant).round() as i64];
        if let Some(&idx) = point_key.get(&key) {
            return idx;
        }
        let idx = cross_points.len() as u32;
        point_key.insert(key, idx);
        cross_points.push(p);
        cross_src.push(tri);
        idx
    };

    let mut connections: HashSet<(u32, u32)> = HashSet::new();
    for (ti, tri) in triangles.iter().enumerate() {
        let uvs = corner_uvs[ti];
        let verts = [positions[tri[0] as usize], positions[tri[1] as usize], positions[tri[2] as usize]];
        extract_triangle_connections(verts, uvs, ti, &mut add_point, &mut connections);
    }
    if connections.is_empty() || cross_points.len() < 4 {
        return None;
    }

    let mut adj: Vec<HashSet<u32>> = vec![HashSet::new(); cross_points.len()];
    for &(a, b) in &connections {
        if a == b {
            continue;
        }
        adj[a as usize].insert(b);
        adj[b as usize].insert(a);
    }

    collapse_short_edges(&mut cross_points, &mut adj, (rho * 0.02).max(1e-7));
    // One dangling pass only — aggressive pruning starved face cycles.
    remove_dangling(&mut adj);
    if merge_grid_segments {
        join_grid_segments(&cross_points, &mut adj, rho);
    }

    let mut faces = extract_cycles(&cross_points, &adj, &cross_src, triangles, positions);
    if faces.is_empty() {
        return None;
    }

    let mut half_edges = rebuild_half_edges(&faces);
    fix_short_holes(&cross_points, &mut faces, &mut half_edges);
    faces = keep_largest_faces(faces);
    faces = remove_nonmanifold_faces(faces);
    if faces.is_empty() {
        return None;
    }

    let mut used = vec![false; cross_points.len()];
    for f in &faces {
        for &v in f {
            used[v as usize] = true;
        }
    }
    let mut remap = vec![u32::MAX; cross_points.len()];
    let mut new_pos = Vec::new();
    for (i, &u) in used.iter().enumerate() {
        if !u {
            continue;
        }
        remap[i] = new_pos.len() as u32;
        new_pos.push(cross_points[i]);
    }
    for f in &mut faces {
        for v in f.iter_mut() {
            *v = remap[*v as usize];
        }
        f.retain(|&v| v != u32::MAX);
    }
    faces.retain(|f| f.len() >= 3);

    if faces.is_empty() || new_pos.len() < 4 {
        return None;
    }
    Some(IsolineMesh { positions: new_pos, faces })
}

fn uv_comp(uv: Vec2, coord: usize) -> f32 {
    if coord == 0 { uv.x } else { uv.y }
}

fn extract_triangle_connections(
    verts: [Vec3; 3],
    uvs: [Vec2; 3],
    tri: usize,
    add_point: &mut impl FnMut(Vec3, usize) -> u32,
    connections: &mut HashSet<(u32, u32)>,
) {
    // A distorted or non-finite chart must not create an unbounded number
    // of connections before the caller can reject the extract.
    let min = uvs[0].min(uvs[1]).min(uvs[2]);
    let max = uvs[0].max(uvs[1]).max(uvs[2]);
    if uvs.iter().any(|uv| !uv.is_finite()) || (max - min).max_element() > 64.0 {
        return;
    }
    for coord in 0..2 {
        let mut hits: BTreeMap<i32, Vec<(Vec3, Vec2)>> = BTreeMap::new();
        for e in 0..3 {
            let j = (e + 1) % 3;
            let (ua, ub) = (uv_comp(uvs[e], coord), uv_comp(uvs[j], coord));
            let (pa, pb) = (verts[e], verts[j]);
            let (uva, uvb) = (uvs[e], uvs[j]);
            if (ua - ua.round()).abs() < 1e-4 && (ua - ub).abs() < 1e-4 {
                let integer = ua.round() as i32;
                hits.entry(integer).or_default().push((pa, uva));
                hits.entry(integer).or_default().push((pb, uvb));
                continue;
            }
            let lo = ua.min(ub);
            let hi = ua.max(ub);
            for k in lo.ceil() as i32..=hi.floor() as i32 {
                let denom = ub - ua;
                if denom.abs() < 1e-8 {
                    break;
                }
                let t = (k as f32 - ua) / denom;
                if (-1e-4..=1.0 + 1e-4).contains(&t) {
                    let t = t.clamp(0.0, 1.0);
                    let p = pa.lerp(pb, t);
                    let uv = uva.lerp(uvb, t);
                    hits.entry(k).or_default().push((p, uv));
                }
            }
        }
        for mut points in hits.into_values() {
            if points.len() < 2 {
                continue;
            }
            let other = 1 - coord;
            points.sort_by(|a, b| uv_comp(a.1, other).total_cmp(&uv_comp(b.1, other)));
            let (start, start_uv) = points[0];
            let (end, end_uv) = points[points.len() - 1];
            let lo = uv_comp(start_uv, other);
            let hi = uv_comp(end_uv, other);
            let mut prev = add_point(start, tri);
            let mut connect = |position| {
                let next = add_point(position, tri);
                if prev != next {
                    connections.insert((prev.min(next), prev.max(next)));
                }
                prev = next;
            };
            // In a triangle the UV-to-surface map is affine. Interpolate at
            // every crossing of the perpendicular integer grid before welding.
            if hi - lo > 1e-6 {
                for k in lo.ceil() as i32..=hi.floor() as i32 {
                    let t = (k as f32 - lo) / (hi - lo);
                    if t > 0.0 && t < 1.0 {
                        connect(start.lerp(end, t));
                    }
                }
            }
            connect(end);
        }
    }
}

fn join_grid_segments(points: &[Vec3], adj: &mut [HashSet<u32>], rho: f32) {
    for i in 0..adj.len() as u32 {
        let mut neighbors = adj[i as usize].iter().copied();
        let (Some(a), Some(b), None) = (neighbors.next(), neighbors.next(), neighbors.next()) else {
            continue;
        };
        let [a_pos, center, b_pos] = [a, i, b].map(|v| points[v as usize]);
        let before = (center - a_pos).normalize_or_zero();
        let after = (b_pos - center).normalize_or_zero();
        if before.dot(after) < 0.8
            || adj[a as usize].contains(&b)
            || a_pos.distance_squared(b_pos) > (3.0 * rho).powi(2)
        {
            continue;
        }
        adj[i as usize].clear();
        adj[a as usize].remove(&i);
        adj[b as usize].remove(&i);
        adj[a as usize].insert(b);
        adj[b as usize].insert(a);
    }
}

fn collapse_short_edges(points: &mut [Vec3], adj: &mut [HashSet<u32>], eps: f32) {
    let eps2 = eps * eps;
    let n = points.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    let find = |parent: &mut [u32], mut x: u32| {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    };
    let mut short: Vec<(f32, u32, u32)> = Vec::new();
    for (i, nbrs) in adj.iter().enumerate().take(n) {
        for &j in nbrs {
            if (i as u32) < j {
                let d = points[i].distance_squared(points[j as usize]);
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
        if pa != pb {
            parent[pa as usize] = pb;
            let mid = (points[pa as usize] + points[pb as usize]) * 0.5;
            points[pb as usize] = mid;
        }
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

fn remove_dangling(adj: &mut [HashSet<u32>]) {
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..adj.len() {
            if adj[i].len() == 1 {
                let n = *adj[i].iter().next().unwrap();
                adj[i].clear();
                adj[n as usize].remove(&(i as u32));
                changed = true;
            }
        }
    }
}

fn extract_cycles(
    points: &[Vec3],
    adj: &[HashSet<u32>],
    cross_src: &[usize],
    triangles: &[[u32; 3]],
    mesh_pos: &[Vec3],
) -> Vec<Vec<u32>> {
    let n = points.len();
    let mut normals = vec![Vec3::Y; n];
    for (i, &ti) in cross_src.iter().enumerate().take(n) {
        if let Some(t) = triangles.get(ti) {
            let (a, b, c) = (mesh_pos[t[0] as usize], mesh_pos[t[1] as usize], mesh_pos[t[2] as usize]);
            normals[i] = (b - a).cross(c - a).normalize_or_zero();
            if normals[i] == Vec3::ZERO {
                normals[i] = Vec3::Y;
            }
        }
    }

    let mut faces = Vec::new();
    let mut used: HashSet<(u32, u32)> = HashSet::new();
    for start in 0..n as u32 {
        let neighbors: Vec<u32> = adj[start as usize].iter().copied().collect();
        for next in neighbors {
            if used.contains(&(start, next)) {
                continue;
            }
            let mut face = vec![start];
            let mut walk = Vec::new();
            let mut prev = start;
            let mut cur = next;
            walk.push((prev, cur));
            let mut closed = false;
            for _ in 0..16 {
                if cur == start && face.len() >= 3 {
                    closed = true;
                    break;
                }
                if face.len() > 1 && face[1..].contains(&cur) {
                    break;
                }
                face.push(cur);
                let nml = normals[cur as usize];
                let incoming = (points[cur as usize] - points[prev as usize]).normalize_or_zero();
                let mut best = None;
                let mut best_score = f32::MIN;
                for &cand in &adj[cur as usize] {
                    if cand == prev {
                        continue;
                    }
                    if used.contains(&(cur, cand)) && cand != start {
                        continue;
                    }
                    let outgoing = (points[cand as usize] - points[cur as usize]).normalize_or_zero();
                    let cross = incoming.cross(outgoing).dot(nml);
                    let dot = incoming.dot(outgoing).clamp(-1.0, 1.0);
                    let score = cross.atan2(dot);
                    if score > best_score {
                        best_score = score;
                        best = Some(cand);
                    }
                }
                let Some(nxt) = best else { break };
                prev = cur;
                cur = nxt;
                walk.push((prev, cur));
            }
            if closed && (3..=6).contains(&face.len()) {
                let mut area_n = Vec3::ZERO;
                for i in 0..face.len() {
                    let a = points[face[i] as usize];
                    let b = points[face[(i + 1) % face.len()] as usize];
                    area_n += a.cross(b);
                }
                let src_n = normals[face[0] as usize];
                if area_n.dot(src_n) < 0.0 {
                    face.reverse();
                    walk = walk.into_iter().map(|(a, b)| (b, a)).rev().collect();
                }
                for e in walk {
                    used.insert(e);
                }
                faces.push(face);
            }
        }
    }
    faces
}

fn rebuild_half_edges(faces: &[Vec<u32>]) -> HashSet<(u32, u32)> {
    let mut he = HashSet::new();
    for f in faces {
        let n = f.len();
        for i in 0..n {
            he.insert((f[i], f[(i + 1) % n]));
        }
    }
    he
}

fn fix_short_holes(points: &[Vec3], faces: &mut Vec<Vec<u32>>, half_edges: &mut HashSet<(u32, u32)>) {
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in half_edges.iter() {
        if !half_edges.contains(&(b, a)) {
            next.entry(a).or_default().push(b);
        }
    }
    let mut visited: HashSet<u32> = HashSet::new();
    let keys: Vec<u32> = next.keys().copied().collect();
    for start in keys {
        if visited.contains(&start) {
            continue;
        }
        let mut loop_v = Vec::new();
        let mut cur = start;
        let mut ok = false;
        for _ in 0..66 {
            if visited.contains(&cur) {
                break;
            }
            visited.insert(cur);
            loop_v.push(cur);
            let Some(nbrs) = next.get(&cur) else { break };
            if nbrs.len() != 1 {
                break;
            }
            let nxt = nbrs[0];
            if nxt == start && loop_v.len() >= 3 {
                ok = true;
                break;
            }
            cur = nxt;
        }
        if !ok || loop_v.len() > 64 {
            continue;
        }
        fill_hole_with_quads(points, &mut loop_v, faces, half_edges);
    }
}

fn fill_hole_with_quads(
    points: &[Vec3],
    hole: &mut Vec<u32>,
    faces: &mut Vec<Vec<u32>>,
    half_edges: &mut HashSet<(u32, u32)>,
) {
    while hole.len() > 2 {
        if hole.len() == 3 {
            let f = vec![hole[2], hole[1], hole[0]];
            record_face(&f, faces, half_edges);
            return;
        }
        if hole.len() == 4 {
            let f = vec![hole[3], hole[2], hole[1], hole[0]];
            record_face(&f, faces, half_edges);
            return;
        }
        let mut scores: Vec<(usize, f32)> = Vec::with_capacity(hole.len());
        for i in 0..hole.len() {
            let h = (i + hole.len() - 1) % hole.len();
            let j = (i + 1) % hole.len();
            let k = (j + 1) % hole.len();
            let left = (points[hole[h] as usize] - points[hole[i] as usize]).normalize_or_zero();
            let right = (points[hole[k] as usize] - points[hole[j] as usize]).normalize_or_zero();
            scores.push((i, left.dot(right)));
        }
        scores.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let mut changed = false;
        for &(i, score) in scores.iter().rev() {
            if score <= 0.0 {
                break;
            }
            let h = (i + hole.len() - 1) % hole.len();
            let j = (i + 1) % hole.len();
            let k = (j + 1) % hole.len();
            let candidate = [hole[k], hole[j], hole[i], hole[h]];
            let edges = [
                (candidate[0], candidate[1]),
                (candidate[1], candidate[2]),
                (candidate[2], candidate[3]),
                (candidate[3], candidate[0]),
            ];
            if edges.iter().any(|e| half_edges.contains(e)) {
                continue;
            }
            record_face(&candidate, faces, half_edges);
            let mut new_hole = Vec::with_capacity(hole.len() - 2);
            for (w, &v) in hole.iter().enumerate() {
                if w != i && w != j {
                    new_hole.push(v);
                }
            }
            *hole = new_hole;
            changed = true;
            break;
        }
        if !changed {
            break;
        }
    }
}

fn record_face(face: &[u32], faces: &mut Vec<Vec<u32>>, half_edges: &mut HashSet<(u32, u32)>) {
    let n = face.len();
    for i in 0..n {
        half_edges.insert((face[i], face[(i + 1) % n]));
    }
    faces.push(face.to_vec());
}

fn keep_largest_faces(faces: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
    if faces.is_empty() {
        return faces;
    }
    let n = faces.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let find = |parent: &mut [usize], mut x: usize| {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    };
    let mut edge_face: HashMap<[u32; 2], usize> = HashMap::new();
    for (fi, f) in faces.iter().enumerate() {
        for i in 0..f.len() {
            let a = f[i];
            let b = f[(i + 1) % f.len()];
            let key = [a.min(b), a.max(b)];
            if let Some(&other) = edge_face.get(&key) {
                let (pa, pb) = (find(&mut parent, fi), find(&mut parent, other));
                parent[pa] = pb;
            } else {
                edge_face.insert(key, fi);
            }
        }
    }
    let mut sizes: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        *sizes.entry(find(&mut parent, i)).or_default() += 1;
    }
    let (main, _) = sizes.into_iter().max_by_key(|(_, s)| *s).unwrap();
    faces.into_iter().enumerate().filter(|(i, _)| find(&mut parent, *i) == main).map(|(_, f)| f).collect()
}

fn remove_nonmanifold_faces(faces: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
    let mut edge_count: HashMap<[u32; 2], u32> = HashMap::new();
    for f in &faces {
        for i in 0..f.len() {
            let a = f[i];
            let b = f[(i + 1) % f.len()];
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
    faces.into_iter().filter(|f| !f.iter().any(|v| open_at.get(v).copied().unwrap_or(0) > 2)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_fills_quad_hole_and_keeps_shell() {
        // Unit cube shell with the +Z face missing → one 4-cycle boundary hole.
        let positions = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(0.0, 1.0, 1.0),
        ];
        let faces = vec![
            vec![0, 3, 2, 1], // -Z
            vec![0, 1, 5, 4], // -Y
            vec![1, 2, 6, 5], // +X
            vec![2, 3, 7, 6], // +Y
            vec![3, 0, 4, 7], // -X
                              // missing +Z: 4,5,6,7
        ];
        let repaired = repair_polygon_mesh(&positions, faces);
        assert_eq!(repaired.len(), 6, "hole fill should add the missing +Z face");
        assert!(repaired.iter().all(|f| f.len() == 4));
    }

    #[test]
    fn isolines_share_an_interior_integer_crossing() {
        let uv = [Vec2::new(0.2, 0.2), Vec2::new(3.2, 0.2), Vec2::new(0.2, 3.2)];
        let mut nodes = Vec::<Vec3>::new();
        let mut edges = HashSet::new();
        let mut weld = |point: Vec3, _| {
            if let Some(index) = nodes.iter().position(|p| p.distance_squared(point) < 1e-10) {
                index as u32
            } else {
                nodes.push(point);
                (nodes.len() - 1) as u32
            }
        };
        extract_triangle_connections(uv.map(|p| p.extend(0.0)), uv, 0, &mut weld, &mut edges);
        let center = nodes.iter().position(|p| p.distance_squared(Vec3::new(1.0, 1.0, 0.0)) < 1e-10).unwrap() as u32;
        assert_eq!(edges.iter().filter(|&&(a, b)| a == center || b == center).count(), 4);
    }

    #[test]
    fn extracts_a_quad_wholly_inside_a_triangle() {
        let chart = [Vec2::new(0.2, 0.2), Vec2::new(4.2, 0.2), Vec2::new(0.2, 4.2)];
        let positions = chart.map(|p| p.extend(0.0));
        // A quarter turn and integer offset preserve the same surface lattice.
        for uv in [chart, chart.map(|p| Vec2::new(-p.y, p.x) + Vec2::new(7.0, -3.0))] {
            let out = extract_corner_isolines(&positions, &[[0, 1, 2]], &[uv], 1.0).expect("interior cells");
            let corners = [
                Vec3::new(1.0, 1.0, 0.0),
                Vec3::new(2.0, 1.0, 0.0),
                Vec3::new(2.0, 2.0, 0.0),
                Vec3::new(1.0, 2.0, 0.0),
            ];
            assert!(out.faces.iter().any(|face| {
                face.len() == 4
                    && corners
                        .iter()
                        .all(|&corner| face.iter().any(|&v| out.positions[v as usize].distance_squared(corner) < 1e-10))
            }));
        }
    }

    #[test]
    fn shared_grid_joins_a_quad_across_a_rotated_chart_seam() {
        let uv = [
            Vec2::new(0.2, 0.2),
            Vec2::new(2.2, 0.2),
            Vec2::new(4.2, 0.2),
            Vec2::new(0.2, 4.2),
            Vec2::new(2.2, 4.2),
            Vec2::new(4.2, 4.2),
        ];
        let positions = uv.map(|p| p.extend(0.0));
        let triangles = [[0, 1, 3], [1, 4, 3], [1, 2, 4], [2, 5, 4]];
        let mut charts = triangles.map(|tri| tri.map(|i| uv[i as usize]));
        for chart in &mut charts[2..] {
            *chart = chart.map(|p| Vec2::new(-p.y, p.x) + Vec2::new(6.0, -3.0));
        }
        let out = extract_shared_grid_isolines(&positions, &triangles, &charts, 1.0).unwrap();
        let corners =
            [Vec3::new(2.0, 2.0, 0.0), Vec3::new(3.0, 2.0, 0.0), Vec3::new(3.0, 3.0, 0.0), Vec3::new(2.0, 3.0, 0.0)];
        assert!(out.faces.iter().any(|face| {
            face.len() == 4
                && corners
                    .iter()
                    .all(|&corner| face.iter().any(|&vertex| out.positions[vertex as usize].distance(corner) < 1e-4))
        }));
    }

    #[test]
    fn folded_strip_accepts_integer_seams_and_rejects_chart_drift() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Z, Vec3::Y, Vec3::X + Vec3::Y, Vec3::ONE];
        let triangles = [[0, 1, 3], [1, 4, 3], [1, 2, 4], [2, 5, 4]];
        let uv = [Vec2::ZERO, Vec2::X, Vec2::X * 2.0, Vec2::Y, Vec2::ONE, Vec2::new(2.0, 1.0)];
        let mut charts = triangles.map(|tri| tri.map(|i| uv[i as usize]));
        for chart in &mut charts[2..] {
            *chart = chart.map(|p| Vec2::new(-p.y, p.x) + Vec2::new(5.0, -3.0));
        }
        let out = extract_corner_isolines(&positions, &triangles, &charts, 1.0).expect("connected strip");
        assert!(out.faces.iter().any(|face| face.iter().any(|&i| out.positions[i as usize].x < 0.5)));
        assert!(out.faces.iter().any(|face| face.iter().any(|&i| out.positions[i as usize].z > 0.5)));

        for chart in &mut charts[2..] {
            *chart = chart.map(|p| p + Vec2::new(0.25, 0.0));
        }
        assert!(extract_corner_isolines(&positions, &triangles, &charts, 1.0).is_none());
    }

    #[test]
    fn closed_cube_grid_agrees_across_each_face_seam() {
        let faces = [[0, 3, 2, 1], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7], [4, 5, 6, 7]];
        let mut triangles = Vec::new();
        let mut charts = Vec::new();
        let uv = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
        for (i, face) in faces.into_iter().enumerate() {
            let chart = uv.map(|p| p + Vec2::new(i as f32 * 3.0, i as f32));
            triangles.extend([[face[0], face[1], face[2]], [face[0], face[2], face[3]]]);
            charts.extend([[chart[0], chart[1], chart[2]], [chart[0], chart[2], chart[3]]]);
        }
        assert!(charts_share_integer_grid(&triangles, &charts));
        // An integer translation at one endpoint is insufficient when the
        // other endpoint disagrees under that same transform.
        charts[11][2] += Vec2::X;
        assert!(!charts_share_integer_grid(&triangles, &charts));
    }

    #[test]
    fn isoline_on_flat_grid_makes_faces() {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        for y in 0..3 {
            for x in 0..3 {
                positions.push(Vec3::new(x as f32, y as f32, 0.0));
                uvs.push(Vec2::new(x as f32, y as f32));
            }
        }
        let mut tris = Vec::new();
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 3 + x) as u32;
                tris.push([i, i + 1, i + 3]);
                tris.push([i + 1, i + 4, i + 3]);
            }
        }
        let out = extract_isoline_mesh(&positions, &tris, &uvs, 1.0);
        assert!(out.is_some(), "expected isoline faces on a flat grid");
        assert!(!out.unwrap().faces.is_empty());
    }
}
