//! An integer grid across six radial charts on a closed, star-shaped shell.

use super::{AutoRetopoOptions, OrientationConstraint, covers_source_samples, tangent_basis};
use glam::{Mat3, Quat, Vec2, Vec3};
use oxy_mesh::Mesh;
use oxy_mesh::raycast::RaycastIndex;
use rayon::prelude::*;

/// Fit the guides together in one frame, then sample the joined chart grid
/// directly on the source. The shared cube edges use the same integer
/// vertices on both sides, including the eight three-way corners.
pub(super) fn extract(source: &Mesh, opts: &AutoRetopoOptions, spacing: f32) -> Option<Mesh> {
    if !opts.singularity_attractors.is_empty() || opts.adaptivity > 0.0 || opts.anisotropy > 0.0 {
        return None;
    }
    let bounds = source.bounds();
    let center = bounds.center();
    let frame = guide_frame(center, &opts.orientation_constraints)?;
    // A radial chart represents one surface point per direction. Reject
    // faces whose projection reverses orientation before casting any rays.
    if source.vertex_count() != source.triangle_count() / 2 + 2
        || source.triangles.iter().any(|&tri| {
            let [a, b, c] = tri.map(|i| source.positions[i as usize] - center);
            (b - a).cross(c - a).dot(a) <= 0.0
        })
    {
        return None;
    }

    let divisions = ((opts.target_faces as f32 / 6.0).sqrt().round() as u32).clamp(1, 130);
    let index = RaycastIndex::new(source);
    let reach = bounds.extent().length();
    let mut output = oxy_mesh::primitives::quad_sphere(divisions, 1.0);
    let positions = output
        .positions
        .par_iter()
        .map(|&p| index.first_view_hit(source, center, (frame * p).normalize(), reach).map(|hit| hit.point))
        .collect::<Option<Vec<_>>>()?;
    output.replace_positions(positions);
    covers_source_samples(source, &output, spacing).then_some(output)
}

fn guide_frame(center: Vec3, constraints: &[OrientationConstraint]) -> Option<Mat3> {
    let normal = constraints
        .iter()
        .map(|c| (c.position - center).normalize_or_zero() * c.direction.length())
        .sum::<Vec3>()
        .try_normalize()?;
    let (u, v) = tangent_basis(normal);
    let mut harmonic = Vec2::ZERO;
    let mut weight = 0.0;
    for c in constraints.iter().filter(|c| c.direction.length_squared() > 1e-12) {
        let radial = (c.position - center).try_normalize()?;
        // One chart orientation is suited to guides on the same side of a
        // shell. Leave wider distributions to the local field and pairing.
        if radial.dot(normal) < 0.5 {
            return None;
        }
        let tangent = Quat::from_rotation_arc(radial, normal) * c.direction;
        let tip = Vec2::new(tangent.dot(u), tangent.dot(v));
        let length = tip.length();
        let (sin, cos) = (4.0 * tip.y.atan2(tip.x)).sin_cos();
        harmonic += Vec2::new(cos, sin) * length;
        weight += length;
    }
    if weight <= 1e-6 || harmonic.length() < weight * 0.65 {
        return None;
    }
    let (sin, cos) = (harmonic.y.atan2(harmonic.x) * 0.25).sin_cos();
    let x = u * cos + v * sin;
    Some(Mat3::from_cols(x, normal.cross(x), normal))
}
