//! Nearest-surface attachment for Gaussian scans (RFC 0021).
use crate::transfer::SurfaceLookup;
use glam::{Affine3A, Vec3};
use oxy_mesh::{
    Aabb,
    splat::{Anchor, BindingData, FREE_SPLAT, Gaussian, MAX_BIND_TRIANGLES, MAX_BIND_VERTICES, PosedGaussian},
};
use rayon::prelude::*;

/// Bind the selected crop to triangles within 10% of the host's longest side.
/// Retain the more distant samples as stationary parts of the reference.
pub fn bind(
    points: &[Gaussian],
    source_center: Vec3,
    crop: Aabb,
    to_world: Affine3A,
    rest: Vec<Vec3>,
    triangles: &[[u32; 3]],
) -> Result<BindingData, &'static str> {
    let (lookup, reach) = lookup(&rest, triangles)?;
    let anchors: Vec<_> = points
        .par_iter()
        .enumerate()
        .filter_map(|(i, point)| {
            let center = point.center - source_center;
            crop.contains(center).then(|| Anchor {
                point: i as u32,
                triangle: lookup.closest(to_world.transform_point3(center), reach).map_or(FREE_SPLAT, |p| p.vertices),
            })
        })
        .collect();
    let data = BindingData { rest, anchors, baseline: None };
    if !data.valid(points.len()) {
        return Err("No splats near the piece. Align the scan and choose a crop around the piece.");
    }
    Ok(data)
}

/// Keep the previous crop and world pose while replacing its host triangles.
/// Samples that were already far from the old host remain free.
pub fn reattach(
    source: &BindingData,
    posed: &[PosedGaussian],
    point_count: usize,
    rest: &[Vec3],
    triangles: &[[u32; 3]],
) -> Result<BindingData, &'static str> {
    let (lookup, reach) = lookup(rest, triangles)?;
    let anchors = source
        .anchors
        .par_iter()
        .zip(posed)
        .map(|(old, pose)| Anchor {
            point: old.point,
            triangle: if old.triangle == FREE_SPLAT {
                FREE_SPLAT
            } else {
                lookup.closest(pose.center, reach).map_or(FREE_SPLAT, |hit| hit.vertices)
            },
        })
        .collect();
    let baseline = Some(posed.par_iter().map(|p| p.shape()).collect());
    let data = BindingData { rest: rest.to_vec(), anchors, baseline };
    if !data.valid(point_count) {
        return Err("No compatible attachment on the rebuilt mesh.");
    }
    Ok(data)
}

fn lookup<'a>(rest: &'a [Vec3], triangles: &[[u32; 3]]) -> Result<(SurfaceLookup<'a>, f32), &'static str> {
    if rest.len() > MAX_BIND_VERTICES || triangles.len() > MAX_BIND_TRIANGLES {
        return Err("Choose a host with at most 250,000 vertices and 500,000 triangles.");
    }
    let reach = Aabb::from_points(rest.iter().copied()).extent().max_element() * 0.1;
    if !reach.is_finite() || reach <= 0.0 {
        return Err("The selected piece needs a usable surface.");
    }
    let lookup = SurfaceLookup::new(rest, triangles).ok_or("The selected piece needs a usable surface.")?;
    Ok((lookup, reach))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    #[test]
    fn nearby_splats_follow_translation_and_stretch_and_distant_splats_stay_put() {
        let point = |center| Gaussian {
            center,
            radius: Vec3::splat(0.1),
            rotation: Quat::IDENTITY,
            color: Vec3::X,
            opacity: 0.75,
        };
        let points =
            [point(Vec3::new(0.25, 0.25, 0.03)), point(Vec3::new(0.25, 0.25, 1.0)), point(Vec3::new(0.25, 0.25, 5.0))];
        let crop = Aabb { min: -Vec3::splat(2.0), max: Vec3::splat(2.0) };
        let rest = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        let binding = bind(&points, Vec3::ZERO, crop, Affine3A::IDENTITY, rest.clone(), &[[0, 1, 2]]).unwrap();
        let pose = binding.pose(
            &points,
            Vec3::ZERO,
            Affine3A::IDENTITY,
            &[Vec3::Z, Vec3::X * 2.0 + Vec3::Z, Vec3::Y * 0.5 + Vec3::Z],
        );
        assert_eq!(pose.len(), 2);
        assert!(pose[0].center.abs_diff_eq(Vec3::new(0.5, 0.125, 1.03), 1e-6));
        assert!(pose[0].axes[0].abs_diff_eq(Vec3::X * 0.2, 1e-6));
        assert!(pose[0].axes[1].abs_diff_eq(Vec3::Y * 0.05, 1e-6));
        assert_eq!((pose[0].color, pose[0].opacity), (Vec3::X, 0.75));
        assert_eq!(pose[1].center, points[1].center);
        let reset = binding.pose(&points, Vec3::ZERO, Affine3A::IDENTITY, &rest);
        assert_eq!(reset[0].center, points[0].center);
    }
}
