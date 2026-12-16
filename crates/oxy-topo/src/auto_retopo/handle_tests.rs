use super::{AutoRetopoMethod, AutoRetopoOptions, OrientationConstraint, auto_retopo_with_report, closed_euler};
use crate::sdf_model::{self, Operation, Primitive, Shape};
use glam::Vec3;
use oxy_mesh::Mesh;

pub(super) fn sdf_handle() -> Mesh {
    let shapes = [
        Primitive { center: Vec3::ZERO, operation: Operation::Add, shape: Shape::Sphere { radius: 1.25 } },
        Primitive {
            center: Vec3::ZERO,
            operation: Operation::Subtract,
            shape: Shape::Box { size: Vec3::new(1.05, 3.0, 1.05), degrees: Vec3::ZERO },
        },
    ];
    sdf_model::mesh(&shapes, 40).unwrap().unwrap()
}

fn guided(source: &Mesh, left: f32, right: f32) -> Mesh {
    let guides = [(-0.84, left), (0.84, right)]
        .into_iter()
        .flat_map(|(x, angle)| {
            let (sin, cos) = angle.sin_cos();
            let along = Vec3::new(cos, 0.0, sin);
            let sample = move |t: f32| source.raycast(Vec3::new(x, 3.0, 0.0) + along * t, -Vec3::Y).unwrap().point;
            (0..7).map(move |i| {
                let t = (i as f32 - 3.0) * 0.062;
                let position = sample(t);
                OrientationConstraint { position, direction: sample(t + 0.05) - position }
            })
        })
        .collect();
    let result = auto_retopo_with_report(
        source,
        AutoRetopoOptions {
            orientation_constraints: guides,
            target_faces: 1800,
            iterations_per_level: 2,
            prefer_source_mesh: true,
            resample: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        matches!(result.method, AutoRetopoMethod::Field | AutoRetopoMethod::GuidePairs { .. }),
        "{:?}",
        result.method
    );
    assert!(crate::check_watertight(&result.mesh));
    assert_eq!(closed_euler(&result.mesh), 0);
    let (quads, triangles) = result.mesh.quad_and_triangle_counts();
    assert_eq!(triangles, 0);
    assert!((900..=1800).contains(&quads), "{quads} quads");
    assert_clear_opening(&result.mesh);
    result.mesh
}

fn alignment(mesh: &Mesh, x: f32, angle: f32) -> f32 {
    let mut total = 0.0;
    let mut score = 0.0;
    for &[a, b, c] in &mesh.triangles {
        for [u, v] in [[a, b], [b, c], [c, a]] {
            if u > v || mesh.is_inner_edge([u, v]) {
                continue;
            }
            let [p, q] = [mesh.positions[u as usize], mesh.positions[v as usize]];
            let mid = (p + q) * 0.5;
            if mid.y < 0.16 || (mid.x - x).hypot(mid.z) > 0.25 {
                continue;
            }
            let edge = q - p;
            let len = edge.x.hypot(edge.z);
            score += (4.0 * (edge.z.atan2(edge.x) - angle)).cos() * len;
            total += len;
        }
    }
    score / total
}

fn assert_clear_opening(mesh: &Mesh) {
    for offset in [Vec3::ZERO, Vec3::X * 0.2, Vec3::NEG_X * 0.2, Vec3::Z * 0.2, Vec3::NEG_Z * 0.2] {
        assert!(mesh.raycast(offset + Vec3::Y * 3.0, Vec3::NEG_Y).is_none(), "opening blocked at {offset}");
    }
}

#[test]
fn guide_regions_follow_independent_directions_around_through_holes() {
    let (a, b) = (0.1, 0.65);
    for (name, source) in [("torus", oxy_mesh::primitives::torus(64, 32, 0.84, 0.33)), ("SDF handle", sdf_handle())] {
        assert!(crate::check_watertight(&source), "{name}");
        assert_eq!(closed_euler(&source), 0, "{name}");
        assert_clear_opening(&source);

        let base = guided(&source, a, b);
        let left = guided(&source, b, b);
        let right = guided(&source, a, a);
        for (x, angle, original_angle, moved) in [(-0.84, b, a, &left), (0.84, a, b, &right)] {
            let measured_gain = alignment(moved, x, angle) - alignment(&base, x, angle);
            assert!(measured_gain > 0.1, "{name} guide at {x} gained {measured_gain}");
            let unchanged = alignment(moved, -x, angle) - alignment(&base, -x, angle);
            assert!(unchanged.abs() < 0.08, "{name} opposite region changed by {unchanged}");
            let old_alignment = alignment(&base, x, original_angle) - alignment(moved, x, original_angle);
            assert!(old_alignment > 0.1, "{name} guide at {x} retained {old_alignment} of its old alignment");
        }
    }
}
