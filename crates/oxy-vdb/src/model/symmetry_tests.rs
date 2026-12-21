use super::*;
use glam::Quat;
use oxy_mesh::{sdf::OperandStyles, symmetry::Axis};

fn radial(axis: Axis, repetitions: u8) -> OperandSymmetry {
    OperandSymmetry::Radial { axis, repetitions }
}

#[test]
fn radial_copies_rotate_the_world_transform_on_each_axis_and_cut_as_one_operand() {
    let body = Primitive::new(Shape::Sphere { radius: 1.2 }, Vec3::ZERO, Operation::Add);
    let shape = Shape::Box { size: Vec3::new(0.3, 0.5, 0.3), degrees: Vec3::Y * 28.0 };
    let origin = Vec3::new(1.3, -2.1, 0.9);
    for (axis, center) in [(Axis::X, Vec3::Y), (Axis::Y, Vec3::Z), (Axis::Z, Vec3::X)] {
        let cutter = Primitive::new(shape, center * 0.7, Operation::Subtract)
            .with_local_scale(Vec3::new(1.7, 0.6, 0.9))
            .with_symmetry(radial(axis, 4));
        let shapes = [body, cutter];
        let stack = Stack::flat(&shapes);
        let prepared = stack.prepare(origin);
        assert_eq!(prepared.shapes.len(), 2);
        assert_eq!(stack.bounds(Aabb::EMPTY), body.bounds());
        let first = cutter.center + cutter.shape.rotation() * (Vec3::X * 0.2);
        for i in 0..4 {
            let turn = Quat::from_axis_angle(axis.vector(), i as f32 * std::f32::consts::FRAC_PI_2);
            for point in [cutter.center, first] {
                assert!(compose_stack(f32::INFINITY, &prepared, turn * point - origin) > 0.04);
            }
        }
        assert!(compose_stack(f32::INFINITY, &prepared, -origin) < -0.25);
    }
}

#[test]
fn mirror_profiles_are_independent_of_boolean_blend_and_hard_mirror_matches_legacy() {
    let shape = Shape::Sphere { radius: 0.4 };
    let plain = Primitive::new(shape, Vec3::X * 0.46, Operation::Add);
    let mut legacy = OperandMirrors::default();
    legacy.shapes[0] = Some(Axis::X);
    let legacy = Stack::flat(&[plain]).prepare_with_mirrors(Vec3::ZERO, legacy);
    for (width, profile, expected) in
        [(0.0, BlendProfile::Smooth, 0.06), (0.32, BlendProfile::Smooth, -0.02), (0.32, BlendProfile::Chamfer, -0.10)]
    {
        let symmetry = OperandSymmetry::Mirror { axis: Axis::X, width, profile };
        let shape = plain.with_symmetry(symmetry);
        let prepared = Stack::flat(&[shape]).prepare(Vec3::ZERO);
        let distance = compose_stack(f32::INFINITY, &prepared, Vec3::ZERO);
        assert!((distance - expected).abs() < 1e-6);
        assert_eq!(shape.blend, 0.0);
        if width == 0.0 {
            for pos in [Vec3::ZERO, plain.center, -plain.center, Vec3::Y] {
                assert_eq!(operand_distance(&prepared, 0, pos), operand_distance(&legacy, 0, pos));
            }
        }
    }
    // Group scaling moves and scales the member, while its mirror width is in model units.
    let member = Primitive::new(shape, Vec3::X * 0.23, Operation::Add).with_symmetry(OperandSymmetry::Mirror {
        axis: Axis::X,
        width: 0.32,
        profile: BlendProfile::Smooth,
    });
    let groups = [Group { scale: 2.0, ..Group::new(0, 1, Vec3::ZERO) }];
    let prepared = Stack { primitives: &[member], groups: &groups }.prepare(Vec3::ZERO);
    assert!((compose_stack(f32::INFINITY, &prepared, Vec3::ZERO) + 0.42).abs() < 1e-6);
}

#[test]
fn a_radial_group_repeats_its_symmetrized_boolean_members_and_bakes_colors() {
    let base =
        Primitive::new(Shape::Sphere { radius: 0.31 }, Vec3::ZERO, Operation::Add).with_symmetry(radial(Axis::X, 2));
    let cut = Primitive::new(Shape::Sphere { radius: 0.14 }, Vec3::Z * 0.36, Operation::Subtract);
    let insert = Primitive::new(Shape::Sphere { radius: 0.15 }, Vec3::Z * 0.33, Operation::Add)
        .with_local_scale(Vec3::new(1.3, 0.9, 1.0));
    let groups = [Group {
        center: Vec3::new(0.85, 0.13, 0.05),
        degrees: Vec3::Y * 13.0,
        scale: 1.2,
        ..Group::new(0, 3, Vec3::ZERO).with_symmetry(radial(Axis::Z, 3))
    }];
    let shapes = [base, cut, insert];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let prepared = stack.prepare(Vec3::ZERO);
    let fields = |p| compose_stack(f32::INFINITY, &prepared, p);
    let point = groups[0].to_world(Vec3::ZERO);
    for i in 0..3 {
        let angle = std::f32::consts::TAU * i as f32 / 3.0;
        assert!(fields(Quat::from_rotation_z(angle) * point) < -0.2);
    }

    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([240, 30, 30]);
    styles.shapes[2].color = Some([30, 30, 240]);
    let mesh = bake_colored_stack(stack, OperandMirrors::default(), &styles, 80, false).unwrap().unwrap();
    let bounds = stack.bounds(Aabb::EMPTY);
    assert!(mesh.bounds().min.cmpge(bounds.min - Vec3::splat(0.01)).all());
    assert!(mesh.bounds().max.cmple(bounds.max + Vec3::splat(0.01)).all());
    let mean_error = mesh.positions.iter().map(|&p| fields(p).abs()).sum::<f32>() / mesh.vertex_count() as f32;
    assert!(mean_error < 0.002, "mean surface residual {mean_error}");
    assert!(mesh.color.iter().any(|c| c.x > c.z * 2.0));
    assert!(mesh.color.iter().any(|c| c.z > c.x * 2.0));
}

#[test]
#[ignore = "timing sample"]
fn benchmark_operand_symmetry() {
    use std::{hint::black_box, time::Instant};

    let samples: Vec<_> =
        (0..64 * 64).map(|i| Vec3::new((i % 64) as f32 / 23.0 - 1.4, (i / 64) as f32 / 19.0 - 1.7, 0.11)).collect();
    for (operands, repetitions) in [(1, 1), (1, 4), (1, 8), (1, 12), (16, 1), (16, 4), (16, 12)] {
        let shapes: Vec<_> = (0..operands)
            .map(|i| {
                let p = Primitive::new(
                    Shape::Sphere { radius: 0.35 },
                    Vec3::new(0.8, i as f32 * 0.07 - 0.5, 0.1),
                    Operation::Add,
                );
                if repetitions == 1 { p } else { p.with_symmetry(radial(Axis::Y, repetitions)) }
            })
            .collect();
        let stack = Stack::flat(&shapes);
        assert!(stack.valid());
        let prepared = stack.prepare(Vec3::ZERO);
        let start = Instant::now();
        let runs = 64;
        for _ in 0..runs {
            for &p in &samples {
                black_box(compose_stack(f32::INFINITY, black_box(&prepared), black_box(p)));
            }
        }
        eprintln!(
            "{operands:2} operands x {repetitions:2} copies: {:.1} ns/sample",
            start.elapsed().as_nanos() as f64 / (samples.len() * runs) as f64
        );
    }
}
