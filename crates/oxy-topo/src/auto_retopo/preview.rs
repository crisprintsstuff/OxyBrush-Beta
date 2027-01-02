//! Sample where the output's polygon edges follow guides and source creases.

use super::{AutoRetopoOptions, OrientationConstraint, surface_area};
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{EdgeSet, Mesh};

const MAX_SOURCE_FACES: usize = 100_000;
const MAX_HIGHLIGHTS: usize = 2048;
pub(super) const MIN_ALIGNMENT: f32 = 0.866_025_4; // cos(30°), in either edge direction
pub(super) const EDGE_MATCH_RADIUS: f32 = 0.4;

#[derive(Default)]
pub struct Quality {
    pub guides: Vec<Option<u8>>,
    pub connected_guides: Vec<Option<u8>>,
    pub sharp_edges: Option<u8>,
    pub missed_sharp_edges: Vec<MissedEdge>,
    pub junctions: Junctions,
}

#[derive(Default)]
pub struct Junctions {
    pub three_way: usize,
    pub five_plus: usize,
    pub markers: Vec<Junction>,
    /// Connected sets of two or more interior junctions, counted before sampling.
    pub clusters: usize,
    pub largest_cluster: usize,
    pub clustered: usize,
    pub cluster_markers: Vec<Junction>,
}

impl Junctions {
    /// Share of all preview vertices represented by the interior junctions.
    pub fn irregular_percent(&self, vertex_count: usize) -> f64 {
        100.0 * (self.three_way + self.five_plus) as f64 / vertex_count.max(1) as f64
    }
}

#[derive(Clone, Copy)]
pub struct Junction {
    pub vertex: u32,
    pub three_way: bool,
}

fn junctions(mesh: &Mesh, clusters: bool) -> Junctions {
    let mut report = Junctions::default();
    for vertex in 0..mesh.vertex_count() as u32 {
        let degree = mesh.polygon_neighbors(vertex).len();
        if degree < 3 || degree == 4 {
            continue;
        }
        // An open boundary vertex can have three neighbors in a regular grid.
        // In a closed triangle fan, the incident triangle and edge counts agree.
        if mesh.vertex_triangles(vertex).len() != mesh.neighbors(vertex).len() {
            continue;
        }
        let three_way = degree == 3;
        if three_way {
            report.three_way += 1;
        } else {
            report.five_plus += 1;
        }
        report.markers.push(Junction { vertex, three_way });
    }
    if clusters {
        collect_clusters(mesh, &mut report);
    }
    // Sample each set independently after counting the full mesh.
    for markers in [&mut report.markers, &mut report.cluster_markers] {
        let stride = markers.len().div_ceil(MAX_HIGHLIGHTS);
        if stride > 1 {
            let mut index = 0usize;
            markers.retain(|_| {
                let keep = index.is_multiple_of(stride);
                index += 1;
                keep
            });
            markers.shrink_to_fit();
        }
    }
    report
}

fn collect_clusters(mesh: &Mesh, report: &mut Junctions) {
    // Traverse polygon edges only. Triangulation diagonals and open
    // boundaries must not join separate concentrations of irregularity.
    if report.markers.is_empty() {
        return;
    }
    let mut pending = vec![None; mesh.vertex_count()];
    for marker in &report.markers {
        pending[marker.vertex as usize] = Some(*marker);
    }
    let mut component = Vec::new();
    for marker in &report.markers {
        let Some(seed) = pending[marker.vertex as usize].take() else { continue };
        component.clear();
        component.push(seed);
        let mut cursor = 0;
        while cursor < component.len() {
            let vertex = component[cursor].vertex;
            cursor += 1;
            for &neighbor in &mesh.polygon_neighbors(vertex) {
                if let Some(next) = pending[neighbor as usize].take() {
                    component.push(next);
                    continue;
                }
                // Refinement inserts a regular midpoint between the original
                // junctions. Follow the same row through at most one such point.
                let row = mesh.polygon_neighbors(neighbor);
                if row.len() != 4 || mesh.vertex_triangles(neighbor).len() != mesh.neighbors(neighbor).len() {
                    continue;
                }
                for &b in &row {
                    if pending[b as usize].is_some() {
                        let mid = mesh.positions[neighbor as usize];
                        let u = (mesh.positions[vertex as usize] - mid).normalize_or_zero();
                        let v = (mesh.positions[b as usize] - mid).normalize_or_zero();
                        if u.dot(v) <= -MIN_ALIGNMENT
                            && let Some(next) = pending[b as usize].take()
                        {
                            component.push(next);
                        }
                    }
                }
            }
        }
        if component.len() >= 2 {
            report.clusters += 1;
            report.clustered += component.len();
            report.largest_cluster = report.largest_cluster.max(component.len());
            report.cluster_markers.extend_from_slice(&component);
        }
    }
}

pub struct MissedEdge {
    pub points: [Vec3; 2],
    pub normal: Vec3,
}

/// Final preview diagnostics, including the longest connected edge row per guide.
pub fn measure_with_continuity(
    source: &Mesh,
    output: &Mesh,
    guides: &[Vec<Vec3>],
    options: &AutoRetopoOptions,
) -> Quality {
    with_rows(source, output, guides, options, false)
}

/// Include cluster counts only on the final preview. Intermediate solver
/// candidates also use continuity checks and do not need the extra traversal.
pub fn measure_for_preview(source: &Mesh, output: &Mesh, guides: &[Vec<Vec3>], options: &AutoRetopoOptions) -> Quality {
    with_rows(source, output, guides, options, true)
}

fn with_rows(
    source: &Mesh,
    output: &Mesh,
    guides: &[Vec<Vec3>],
    options: &AutoRetopoOptions,
    clusters: bool,
) -> Quality {
    let mut quality = measure_core(source, output, guides, options, clusters);
    let spacing = (surface_area(source).max(1e-8) / options.target_faces.max(4) as f32).sqrt();
    quality.connected_guides =
        guides.iter().map(|guide| super::locked_loop::open::connected_percent(output, guide, spacing)).collect();
    quality
}

pub fn measure(source: &Mesh, output: &Mesh, guides: &[Vec<Vec3>], options: &AutoRetopoOptions) -> Quality {
    measure_core(source, output, guides, options, false)
}

fn measure_core(
    source: &Mesh,
    output: &Mesh,
    guides: &[Vec<Vec3>],
    options: &AutoRetopoOptions,
    clusters: bool,
) -> Quality {
    let Some(lookup) = SurfaceLookup::new(&output.positions, &output.triangles) else {
        return Quality::default();
    };
    let spacing = (surface_area(source).max(1e-8) / options.target_faces.max(4) as f32).sqrt();
    let angle = oxy_mesh::hard_edges::clamp_split_angle(options.sharp_angle_deg);
    let mut quality = Quality { junctions: junctions(output, clusters), ..Quality::default() };
    for guide in guides {
        let mut coverage = Coverage::default();
        for points in guide.windows(2) {
            coverage.sample([points[0], points[1]], spacing, &lookup, output, None, |_| true);
        }
        quality.guides.push(coverage.percent());
    }
    if angle < 180.0 {
        let cos_sharp = angle.to_radians().cos();
        let source_stride = source.triangle_count().div_ceil(MAX_SOURCE_FACES).max(1);
        let mut output_sharp = EdgeSet::new();
        for_each_crease(output, 1, cos_sharp, |edge, _| {
            output_sharp.insert(edge);
        });
        let mut coverage = Coverage::default();
        for_each_crease(source, source_stride, cos_sharp, |edge, normal| {
            let points = edge.map(|v| source.positions[v as usize]);
            coverage.sample(points, spacing, &lookup, output, Some(&output_sharp), |hit| {
                if let Err(points) = hit
                    && quality.missed_sharp_edges.len() < MAX_HIGHLIGHTS
                {
                    quality.missed_sharp_edges.push(MissedEdge { points, normal });
                }
                true
            });
        });
        quality.sharp_edges = coverage.percent();
    }
    quality
}

pub(super) fn guides_improved(
    original: &Mesh,
    candidate: &Mesh,
    guides: &[OrientationConstraint],
    spacing: f32,
) -> bool {
    guide_change(original, candidate, guides, spacing) == Some(true)
}

pub(super) fn guides_preserved(
    original: &Mesh,
    candidate: &Mesh,
    guides: &[OrientationConstraint],
    spacing: f32,
) -> bool {
    guide_change(original, candidate, guides, spacing).is_some()
}

// Keep both incident normals of each matched sharp edge, including
// the corners opposite the edge, when relaxing nearby faces.
pub(super) fn hold_crease_matches(source: &Mesh, mesh: &Mesh, spacing: f32, angle: f32, fixed: &mut [bool]) {
    let angle = oxy_mesh::hard_edges::clamp_split_angle(angle);
    if angle >= 180.0 {
        return;
    }
    let cos = angle.to_radians().cos();
    let Some(lookup) = SurfaceLookup::new(&mesh.positions, &mesh.triangles) else {
        fixed.fill(true);
        return;
    };
    let mut sharp = EdgeSet::new();
    for_each_crease(mesh, 1, cos, |edge, _| {
        sharp.insert(edge);
    });
    let mut coverage = Coverage::default();
    for_each_crease(source, 1, cos, |edge, _| {
        let points = edge.map(|v| source.positions[v as usize]);
        coverage.sample(points, spacing, &lookup, mesh, Some(&sharp), |hit| {
            if let Ok([a, b]) = hit {
                for f in mesh.vertex_triangles(a) {
                    let tri = mesh.triangles[f as usize];
                    if tri.contains(&b) {
                        for v in tri {
                            fixed[v as usize] = true;
                        }
                    }
                }
            }
            true
        });
    });
}

pub(super) fn hold_guide_matches(mesh: &Mesh, guides: &[OrientationConstraint], spacing: f32, fixed: &mut [bool]) {
    if guides.is_empty() {
        return;
    }
    let Some(lookup) = SurfaceLookup::new(&mesh.positions, &mesh.triangles) else { return };
    // A sample can have several compatible edges. Hold all of them so
    // relaxing the nearby quads keeps the connections between matches.
    let mut coverage = Coverage::default();
    for guide in guides {
        coverage.sample([guide.position, guide.position + guide.direction], spacing, &lookup, mesh, None, |hit| {
            if let Ok([a, b]) = hit {
                fixed[a as usize] = true;
                fixed[b as usize] = true;
            }
            false
        });
    }
}

fn guide_change(original: &Mesh, candidate: &Mesh, guides: &[OrientationConstraint], spacing: f32) -> Option<bool> {
    if guides.is_empty() {
        return Some(false);
    }
    let original_lookup = SurfaceLookup::new(&original.positions, &original.triangles)?;
    let candidate_lookup = SurfaceLookup::new(&candidate.positions, &candidate.triangles)?;
    // The editor passes consecutive segments of each stroke in order.
    // Compare separate strokes so a gain on one cannot hide a loss on another.
    let strokes =
        guides.chunk_by(|a, b| (a.position + a.direction).distance_squared(b.position) < (spacing * 0.25).powi(2));
    let mut improved = false;
    for stroke in strokes {
        let coverage = |mesh, lookup| {
            let mut coverage = Coverage::default();
            for guide in stroke {
                coverage.sample(
                    [guide.position, guide.position + guide.direction],
                    spacing,
                    lookup,
                    mesh,
                    None,
                    |_| true,
                );
            }
            coverage.matched
        };
        let before = coverage(original, &original_lookup);
        let after = coverage(candidate, &candidate_lookup);
        if after < before {
            return None;
        }
        improved |= after > before;
    }
    Some(improved)
}

#[derive(Default)]
struct Coverage {
    total: f32,
    matched: f32,
}

impl Coverage {
    fn percent(&self) -> Option<u8> {
        (self.total > 0.0).then(|| ((100.0 * self.matched / self.total).round() as u8).min(100))
    }

    fn sample(
        &mut self,
        [start, end]: [Vec3; 2],
        spacing: f32,
        lookup: &SurfaceLookup<'_>,
        output: &Mesh,
        sharp_edges: Option<&EdgeSet>,
        mut record: impl FnMut(Result<[u32; 2], [Vec3; 2]>) -> bool,
    ) {
        let span = end - start;
        let Some(direction) = span.try_normalize() else { return };
        let length = span.length();
        let count = (length / (spacing * 0.5)).ceil().clamp(1.0, 16.0) as u32;
        let step = count as f32;
        let reach_sq = (spacing * EDGE_MATCH_RADIUS).powi(2);
        let weight = length / step;
        for i in 0..count {
            let point = start.lerp(end, (i as f32 + 0.5) / step);
            let mut matched = false;
            lookup.any_face_near(point, reach_sq, |[a, b, c]| {
                [[a, b], [b, c], [c, a]].into_iter().any(|[u, v]| {
                    let edge = [u.min(v), u.max(v)];
                    if sharp_edges.map_or_else(|| output.is_inner_edge(edge), |edges| !edges.contains(&edge)) {
                        return false;
                    }
                    let [p, q] = edge.map(|v| output.positions[v as usize]);
                    let span = q - p;
                    let Some(tangent) = span.try_normalize() else { return false };
                    let along = (point - p).dot(tangent).clamp(0.0, span.length());
                    if direction.dot(tangent).abs() >= MIN_ALIGNMENT
                        && point.distance_squared(p + tangent * along) <= reach_sq
                    {
                        matched = true;
                        record(Ok(edge))
                    } else {
                        false
                    }
                })
            });
            self.total += weight;
            if matched {
                self.matched += weight;
            } else {
                record(Err([start.lerp(end, i as f32 / step), start.lerp(end, (i + 1) as f32 / step)]));
            }
        }
    }
}

pub(super) fn for_each_crease(mesh: &Mesh, stride: usize, cos_sharp: f32, mut visit: impl FnMut([u32; 2], Vec3)) {
    let polygons = mesh.known_polygons();
    for (face, &[a, b, c]) in mesh.triangles.iter().enumerate().step_by(stride) {
        let Some(normal) = mesh.face_normal_unnormalized(face as u32).try_normalize() else { continue };
        for [u, v] in [[a, b], [b, c], [c, a]] {
            let edge = [u.min(v), u.max(v)];
            if polygons.is_some_and(|(quads, ngons)| quads.contains(&edge) || ngons.contains(&edge)) {
                continue;
            }
            let mut incident = mesh
                .vertex_triangles(u)
                .into_iter()
                .map(|i| i as usize)
                .filter(|&i| i != face && mesh.triangles[i].contains(&v));
            let Some(other) = incident.next() else { continue };
            // Compare the two incident faces once. Open and non-manifold
            // edges have no single dihedral angle to assess here.
            if (other < face && other.is_multiple_of(stride)) || incident.next().is_some() {
                continue;
            }
            if let Some(across) = mesh.face_normal_unnormalized(other as u32).try_normalize()
                && normal.dot(across) + 1e-5 < cos_sharp
            {
                visit(edge, (normal + across).normalize_or(normal));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn crease_match_holds_both_face_normals_but_leaves_unmatched_edges_free() {
        let mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z], vec![[0, 1, 2], [1, 0, 3]]);
        mesh.set_quad_diagonals(Default::default());
        mesh.set_ngon_edges(Default::default());
        let mut fixed = [false; 4];
        hold_crease_matches(&mesh, &mesh, 1.0, 45.0, &mut fixed);
        assert_eq!(fixed, [true; 4]);

        let mut other = mesh.clone();
        other.replace_positions(mesh.positions.iter().map(|p| *p + Vec3::splat(5.0)).collect());
        fixed.fill(false);
        hold_crease_matches(&other, &mesh, 1.0, 45.0, &mut fixed);
        assert_eq!(fixed, [false; 4]);
    }

    #[test]
    fn preview_compares_polygon_edges_and_reports_missing_creases() {
        let cube = primitives::cube(1, 2.0);
        let options = AutoRetopoOptions { target_faces: 48, ..Default::default() };
        let edge = |a, b| vec![Vec3::from_array(a), Vec3::from_array(b)];
        let guides = [edge([-1.0, 1.0, 1.0], [1.0, 1.0, 1.0]), edge([-0.55, -0.55, 1.0], [0.55, 0.55, 1.0])];
        let exact = measure(&cube, &cube, &guides, &options);
        assert_eq!(exact.guides, [Some(100), Some(0)]);
        assert_eq!(exact.sharp_edges, Some(100));
        assert!(exact.missed_sharp_edges.is_empty());
        let smooth = primitives::icosphere(2, 1.3);
        let missed = measure(&cube, &smooth, &guides, &options);
        assert_eq!(missed.sharp_edges, Some(0));
        assert!(!missed.missed_sharp_edges.is_empty());
        assert!(
            missed.missed_sharp_edges.iter().all(|edge| {
                edge.points.iter().all(|p| p.to_array().iter().filter(|v| v.abs() == 1.0).count() >= 2)
            })
        );
    }

    #[test]
    fn junction_clusters_cross_one_aligned_regular_midpoint() {
        let source = primitives::cube(6, 1.);
        let options = AutoRetopoOptions { target_faces: 24, ..Default::default() };
        let refined = super::super::box_charts::extract(&source, &options).unwrap();
        let report = measure_for_preview(&source, &refined, &[], &options);
        assert_eq!(report.junctions.three_way, 8);
        assert_eq!(report.junctions.clusters, 1);
        assert_eq!(report.junctions.largest_cluster, 8);
        let fast = measure_with_continuity(&source, &refined, &[], &options);
        assert!(fast.junctions.cluster_markers.is_empty());
        assert_eq!(fast.sharp_edges, report.sharp_edges);
    }

    #[test]
    fn junction_clusters_count_all_members_before_marker_sampling() {
        let a = primitives::icosphere(4, 1.);
        let mut positions = a.positions.clone();
        positions.extend(a.positions.iter().map(|p| *p + Vec3::X * 4.));
        let mut triangles = a.triangles.clone();
        triangles.extend(a.triangles.iter().map(|t| t.map(|v| v + a.vertex_count() as u32)));
        let mesh = Mesh::new(positions, triangles);
        let before = mesh.to_data();
        let report = junctions(&mesh, true);
        assert_eq!(report.clusters, 2);
        assert_eq!(report.clustered, mesh.vertex_count());
        assert_eq!(report.largest_cluster, a.vertex_count());
        assert!(report.clustered > MAX_HIGHLIGHTS);
        assert!((1..=MAX_HIGHLIGHTS).contains(&report.cluster_markers.len()));
        assert_eq!(mesh.to_data(), before);
    }

    #[test]
    fn junctions_count_polygon_edges_and_exclude_open_borders() {
        let cube = primitives::cube(6, 1.0);
        let options = AutoRetopoOptions { target_faces: 216, ..Default::default() };
        let closed_mesh = super::super::box_charts::extract(&cube, &options).unwrap();
        let closed = junctions(&closed_mesh, true);
        assert_eq!((closed.three_way, closed.five_plus), (8, 0));
        assert_eq!(closed.markers.len(), 8);
        assert_eq!((closed.clusters, closed.clustered, closed.largest_cluster), (0, 0, 0));
        assert!(closed.cluster_markers.is_empty());
        assert!((closed.irregular_percent(closed_mesh.vertex_count()) - 800.0 / 218.0).abs() < 1e-9);
        let plane = primitives::plane(8, 1.0);
        plane.set_ngon_edges(Default::default());
        let open = junctions(&plane, true);
        assert!(open.markers.is_empty());
        assert_eq!(open.irregular_percent(plane.vertex_count()), 0.0);
        let triangles = junctions(&primitives::icosphere(1, 1.0), true);
        assert_eq!(triangles.three_way, 0);
        assert_eq!(triangles.five_plus, triangles.markers.len());
        assert!(triangles.five_plus > 0);
        assert_eq!(triangles.clusters, 1);
        assert_eq!(triangles.largest_cluster, triangles.five_plus);
        assert_eq!(triangles.cluster_markers.len(), triangles.five_plus);
    }
}
