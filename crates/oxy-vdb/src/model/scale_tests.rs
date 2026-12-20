use super::*;
use oxy_mesh::topo::check_manifold;

fn cylinder() -> Primitive {
    Primitive::new(
        Shape::Cylinder { radius: 0.6, height: 1.6, degrees: Vec3::new(20.0, -35.0, 17.0) },
        Vec3::new(-0.26, 0.18, 0.07),
        Operation::Add,
    )
    .with_local_scale(Vec3::new(1.7, 0.63, 0.54))
}

fn eval(stack: &PreparedStack, p: Vec3) -> f32 {
    compose_stack(f32::INFINITY, stack, p)
}

#[test]
fn rotated_cylinder_keeps_elliptical_caps_and_sides_in_the_bake() {
    let primitive = cylinder();
    let shapes = [primitive];
    let stack = Stack::flat(&shapes);
    let prepared = stack.prepare(Vec3::ZERO);
    let to_world = |p| primitive.center + primitive.shape.rotation() * (p * primitive.local_scale);
    assert!(eval(&prepared, primitive.center) < 0.0);
    for p in [Vec3::X * 0.6, Vec3::Y * 0.8, Vec3::Z * 0.6, Vec3::new(0.36, 0.35, 0.48)] {
        assert!(eval(&prepared, to_world(p)).abs() < 1e-5);
        assert!(eval(&prepared, to_world(p * 0.98)) < 0.0);
        assert!(eval(&prepared, to_world(p * 1.02)) > 0.0);
    }

    let mesh = bake_stack(None, stack, &[], 64, true).unwrap().unwrap();
    assert!(check_manifold(&mesh).is_manifold);
    let inverse = primitive.shape.rotation().conjugate();
    let local = Aabb::from_points(mesh.positions.iter().map(|&p| inverse * (p - primitive.center)));
    assert!(local.max.abs_diff_eq(primitive.local_half_size(), 0.035), "{local:?}");
    assert!(local.min.abs_diff_eq(-primitive.local_half_size(), 0.035), "{local:?}");
    assert!(mesh.positions.iter().all(|&p| eval(&prepared, p).abs() < 0.025));
}

#[test]
fn scaled_group_members_keep_boolean_sign_and_member_rotation() {
    let root = Primitive::new(Shape::Sphere { radius: 1.65 }, Vec3::ZERO, Operation::Add);
    let body = Primitive::new(Shape::Sphere { radius: 1.2 }, Vec3::ZERO, Operation::Add);
    let cutter = Primitive { operation: Operation::Subtract, ..cylinder() };
    let shapes = [root, body, cutter];
    let groups = [Group {
        degrees: Vec3::new(16.0, 24.0, -31.0),
        center: Vec3::new(0.19, 0.1, 0.15),
        scale: 0.8,
        operation: Operation::Intersect,
        ..Group::new(1, 2, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let prepared = stack.prepare(Vec3::ZERO);
    let group = groups[0];
    let cutter_sample = |p| group.to_world(cutter.center + cutter.shape.rotation() * (p * cutter.local_scale));
    assert!(eval(&prepared, cutter_sample(Vec3::ZERO)) > 0.0);
    assert!(eval(&prepared, cutter_sample(Vec3::Z * 0.6)).abs() < 1e-5);
    assert!(eval(&prepared, cutter_sample(Vec3::Z * 0.7)) < 0.0);
    assert!(eval(&prepared, group.to_world(Vec3::Y * 1.3)) > 0.0);
    let mesh = bake_stack(None, stack, &[], 64, false).unwrap().unwrap();
    assert!(check_manifold(&mesh).is_manifold);
    assert!(mesh.positions.iter().all(|&p| eval(&prepared, p).abs() < 0.025));
}

#[test]
fn scaled_blend_cannot_grow_past_its_sampling_bounds() {
    let shape = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add)
        .with_local_scale(Vec3::new(2.5, 0.6, 1.4));
    for blend_profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        let shapes = [shape, Primitive { blend: 0.34, blend_profile, ..shape }];
        let stack = Stack::flat(&shapes);
        let bounds = stack.bounds(Aabb::EMPTY);
        let prepared = stack.prepare(Vec3::ZERO);
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let edge = axis * bounds.max;
            assert!(eval(&prepared, edge).abs() < 1e-5);
            assert!(eval(&prepared, edge + axis * 0.01) > 0.0);
        }
        assert!(check_manifold(&bake_stack(None, stack, &[], 48, false).unwrap().unwrap()).is_manifold);
    }
}
