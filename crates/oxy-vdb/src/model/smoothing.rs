//! Relax the assembled contour, before sampling any vertex colors.
//! Only incident triangles participate, so close sheets cannot attract each other.
use super::{BakeOptions, Mesh, Vec3};
use rayon::prelude::*;

pub(super) fn apply(mesh: Option<Mesh>, options: BakeOptions) -> Option<Mesh> {
    let mut mesh = mesh?;
    if options.smooth_passes == 0 {
        return Some(mesh);
    }
    // Freeze boundaries and creases on the original mesh. The shortest
    // edge caps cumulative travel, including across adaptive transitions.
    let limits: Vec<_> = (0..mesh.vertex_count())
        .into_par_iter()
        .map(|i| {
            let v = i as u32;
            let faces = mesh.vertex_triangles(v);
            let ring = mesh.neighbors(v);
            if ring.len() < 3
                || faces.len() != ring.len()
                || faces.iter().any(|t| {
                    let normal = mesh.face_normal_unnormalized(t).normalize_or_zero();
                    normal.dot(mesh.normals[i]) < 0.96
                })
            {
                return 0.;
            }
            let mut shortest = f32::INFINITY;
            for &j in ring.iter() {
                let j = j as usize;
                if mesh.normals[i].dot(mesh.normals[j]) < 0.9 {
                    return 0.;
                }
                shortest = shortest.min(mesh.positions[i].distance_squared(mesh.positions[j]));
            }
            0.2 * shortest.sqrt()
        })
        .collect();
    let original = mesh.positions.clone();
    let mut next = original.clone();
    for _ in 0..options.smooth_passes {
        next.par_iter_mut().enumerate().for_each(|(i, out)| {
            if limits[i] == 0. {
                return;
            }
            let p = mesh.positions[i];
            let n = mesh.normals[i];
            let ring = mesh.neighbors(i as u32);
            // On a sphere the chord is perpendicular to the mean normal.
            // Removing this curvature term from the normal displacement
            // avoids the systematic inward pull of Laplacian smoothing.
            let mut sum = Vec3::ZERO;
            for &j in ring.iter() {
                let j = j as usize;
                let d = mesh.positions[j] - p;
                sum += d + n * (0.5 * d.dot(mesh.normals[j] - n));
            }
            let delta = sum * (0.4 / ring.len() as f32);
            *out = original[i] + (p - original[i] + delta).clamp_length_max(limits[i]);
        });
        // Validate the simultaneous move, including both ends of each edge.
        // Discard the entire pass if rounding would fold or collapse a face.
        if mesh.triangles.par_iter().enumerate().any(|(i, t)| {
            let [a, b, c] = t.map(|v| next[v as usize]);
            let normal = mesh.face_normal_unnormalized(i as u32);
            (b - a).cross(c - a).dot(normal) <= 0.25 * normal.length_squared()
        }) {
            break;
        }
        std::mem::swap(&mut mesh.positions, &mut next);
    }
    mesh.refresh_all();
    Some(mesh)
}

#[cfg(test)]
mod tests {
    use crate::model::*;
    use oxy_mesh::sdf::{OperandStyle, OperandStyles};
    use std::time::Instant;

    fn check_mesh(before: &Mesh, after: &Mesh) {
        assert_eq!(before.triangles, after.triangles);
        assert_eq!(before.vertex_count(), after.vertex_count());
        for i in 0..before.triangle_count() as u32 {
            assert!(before.face_normal_unnormalized(i).dot(after.face_normal_unnormalized(i)) > 0.);
        }
        let change = (after.signed_volume() / before.signed_volume() - 1.).abs();
        eprintln!("volume change {change:.7}");
        assert!(change < 0.002);
    }

    #[test]
    fn smoothing_reduces_sphere_noise_without_changing_topology() {
        let shapes = [Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add)];
        let stack = Stack::flat(&shapes);
        let mut styles = OperandStyles::default();
        styles.shapes[0].color = Some([210, 92, 54]);
        let bake = |smooth_passes| {
            bake_colored_stack_with_options(
                stack,
                OperandMirrors::default(),
                &styles,
                64,
                false,
                BakeOptions { smooth_passes },
            )
        };
        assert!(bake(5).is_err());
        let start = Instant::now();
        let plain = bake(0).unwrap().unwrap();
        let baseline = start.elapsed();
        assert_eq!(plain.positions, mesh(&shapes, 64).unwrap().unwrap().positions);
        let error =
            |m: &Mesh| m.positions.iter().map(|p| (p.length() - 1.).powi(2)).sum::<f32>() / m.vertex_count() as f32;
        let normal_error = |m: &Mesh| {
            m.positions.iter().zip(&m.normals).map(|(p, n)| p.normalize().distance_squared(*n)).sum::<f32>()
                / m.vertex_count() as f32
        };
        for passes in [2, 4] {
            let start = Instant::now();
            let smooth = bake(passes).unwrap().unwrap();
            eprintln!(
                "sphere {} vertices passes {passes} bake {baseline:?} -> {:?}, RMS radius {:.7} -> {:.7}, RMS normal {:.7} -> {:.7}",
                plain.vertex_count(),
                start.elapsed(),
                error(&plain).sqrt(),
                error(&smooth).sqrt(),
                normal_error(&plain).sqrt(),
                normal_error(&smooth).sqrt()
            );
            check_mesh(&plain, &smooth);
            assert_eq!(plain.color, smooth.color);
            assert!(normal_error(&smooth) < normal_error(&plain));
        }
    }

    #[test]
    fn smoothing_preserves_a_bore_chamfers_relief_and_an_insert_gap() {
        let body = Primitive::new(
            Shape::ChamferedBox { size: Vec3::new(2., 1.4, 0.4), width: 0.08, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let bore = Primitive::new(
            Shape::Cylinder { radius: 0.22, height: 1., degrees: Vec3::X * 90. },
            Vec3::NEG_X * 0.5,
            Operation::Subtract,
        );
        let eye = Primitive::new(
            Shape::Sphere { radius: 0.16 },
            Vec3::new(0.45, 0., 0.2),
            Operation::RetainedPush { gap: 0.08 },
        );
        let stamp = Primitive::new(
            Shape::Box { size: Vec3::new(0.3, 0.2, 0.5), degrees: Vec3::ZERO },
            Vec3::new(0., 0.4, 0.2),
            Operation::Emboss { height: 0.1 },
        );
        let shapes = [body, bore, eye, stamp];
        let stack = Stack::flat(&shapes);
        let styles = OperandStyles::default();
        let zero = bake_stack(None, stack, &[], 80, false).unwrap().unwrap();
        let smooth =
            bake_stack_with_styles_and_options(None, stack, &styles, &[], 80, false, BakeOptions { smooth_passes: 4 })
                .unwrap()
                .unwrap();
        check_mesh(&zero, &smooth);
        for m in [&zero, &smooth] {
            let hit = |x, y| m.raycast(Vec3::new(x, y, 2.), Vec3::NEG_Z).map(|hit| hit.point.z);
            assert!(hit(-0.5, 0.).is_none());
            for (x, y, z) in [(0.45, 0., 0.36), (0., 0.4, 0.3), (0.96, 0., 0.16), (0., 0., 0.2)] {
                assert!((hit(x, y).unwrap() - z).abs() < 0.025);
            }
            assert!(hit(0.65, 0.).unwrap() < 0.12);
        }
    }

    #[test]
    fn smoothing_keeps_both_sides_of_a_thin_wall() {
        let sphere = Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add);
        let shapes = [sphere, Primitive { operation: Operation::Shell { thickness: 0.09 }, ..sphere }];
        let stack = Stack::flat(&shapes);
        let styles = OperandStyles::default();
        let mesh =
            bake_stack_with_styles_and_options(None, stack, &styles, &[], 64, false, BakeOptions { smooth_passes: 4 })
                .unwrap()
                .unwrap();
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let outer = mesh.raycast(axis * 2., -axis).unwrap();
            let inner = mesh.raycast(Vec3::ZERO, axis).unwrap();
            assert!((outer.point.distance(inner.point) - 0.09).abs() < 0.003);
            assert!(outer.normal.dot(inner.normal) < -0.99);
        }
    }

    #[test]
    fn smoothing_uses_final_adaptive_contour_before_paint() {
        let cube = oxy_mesh::primitives::cube(1, 1.);
        let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
        let shapes = [Primitive::new(Shape::Sphere { radius: 0.32 }, Vec3::Z * 0.5, Operation::Add)];
        let strokes = [BrushStroke::new(BrushOperation::HeightAdd, 0.22, 0.3, vec![Vec3::X * 0.5])];
        let mut styles = OperandStyles::default();
        styles.shapes[0] = OperandStyle { color: Some([0, 0, 255]), paint_only: true };
        let stack = Stack::flat(&shapes);
        let mut cache = StrokePreviewCache::default();
        for smooth_passes in [0, 2] {
            let options = BakeOptions { smooth_passes };
            let fresh = bake_stack_with_styles_and_options(Some(&source), stack, &styles, &strokes, 48, true, options)
                .unwrap()
                .unwrap();
            let preview = cache
                .mesh_with_styles_and_options(Some(&source), stack, &styles, &[], Some(&strokes[0]), 48, true, options)
                .unwrap()
                .unwrap();
            assert!(fresh.to_data() == preview.to_data());
            assert!(fresh.color.iter().any(|c| c.x < 0.1 && c.z > 0.9));
            if smooth_passes == 0 {
                let old = bake_stack_with_styles(Some(&source), stack, &styles, &strokes, 48, true).unwrap().unwrap();
                assert!(old.to_data() == fresh.to_data());
            }
        }
    }
}
