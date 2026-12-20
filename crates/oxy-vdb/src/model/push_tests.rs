use super::*;
use oxy_mesh::sdf::{OperandStyle, OperandStyles};
use oxy_mesh::symmetry::Axis;

fn body() -> Primitive {
    Primitive::new(Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
}

fn cutter(center: Vec3, operation: Operation) -> Primitive {
    Primitive::new(Shape::Box { size: Vec3::new(0.8, 0.44, 0.44), degrees: Vec3::ZERO }, center, operation)
}

fn assert_cut(prepared: &PreparedStack, baked: &Mesh, y: f32, expected_x: f32) {
    let field = |x| compose_stack(f32::INFINITY, prepared, Vec3::new(x, y, 0.0));
    assert!(field(expected_x).abs() < 1e-5);
    assert!(field(expected_x - 0.02) < 0.0 && field(expected_x + 0.02) > 0.0);
    let hit = baked.raycast(Vec3::new(3.0, y, 0.0), Vec3::NEG_X).unwrap();
    assert!((hit.point.x - expected_x).abs() < 0.025, "at y={y}: {:?}", hit.point);
}

#[test]
fn push_matches_subtract_at_zero_and_offsets_the_operand_before_blending() {
    for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        for width in [0.0, 0.18] {
            for (field, d) in [(-0.1, 0.2), (0.03, 0.0), (-0.15, 0.14)] {
                for clearance in [0.0, 0.16] {
                    assert_eq!(
                        compose(field, d, Operation::Push { clearance }, width, profile),
                        compose(field, d - clearance, Operation::Subtract, width, profile)
                    );
                }
            }
        }
    }

    let mut shapes = [body(), cutter(Vec3::X * 1.25, Operation::Push { clearance: 0.2 })];
    let stack = Stack::flat(&shapes);
    let baked = bake_stack(None, stack, &[], 80, false).unwrap().unwrap();
    let prepared = stack.prepare(Vec3::ZERO);
    assert_cut(&prepared, &baked, 0.0, 0.65);
    assert_cut(&prepared, &baked, 0.6, 1.0);
    assert!(oxy_mesh::topo::inspect_import(&baked).topology.is_manifold);

    shapes[1].operation = Operation::Push { clearance: 0.0 };
    shapes[1].blend = 0.14;
    shapes[1].blend_profile = BlendProfile::Chamfer;
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.shapes[1].color = Some([0, 0, 255]);
    let zero =
        bake_colored_stack(Stack::flat(&shapes), OperandMirrors::default(), &styles, 64, false).unwrap().unwrap();
    shapes[1].operation = Operation::Subtract;
    let subtract =
        bake_colored_stack(Stack::flat(&shapes), OperandMirrors::default(), &styles, 64, false).unwrap().unwrap();
    assert_eq!(zero.positions, subtract.positions);
    assert_eq!(zero.triangles, subtract.triangles);
    assert_eq!(zero.color, subtract.color);
}

#[test]
fn push_uses_model_units_for_mirrored_groups_and_scales_their_members() {
    let shapes = [body(), cutter(Vec3::ZERO, Operation::Add)];
    let groups = [Group {
        center: Vec3::new(1.15, 0.57, 0.0),
        scale: 0.75,
        degrees: Vec3::X * 25.0,
        operation: Operation::Push { clearance: 0.16 },
        blend: 0.05,
        blend_profile: BlendProfile::Chamfer,
        ..Group::new(1, 1, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let mut mirrors = OperandMirrors::default();
    mirrors.groups[0] = Some(Axis::Y);
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.groups[0] = OperandStyle { color: Some([0, 0, 255]), paint_only: false };
    let baked = bake_colored_stack(stack, mirrors, &styles, 96, false).unwrap().unwrap();
    let prepared = stack.prepare_with_mirrors(Vec3::ZERO, mirrors);
    for (y, x, expected) in [(0.57, 0.69, Vec3::Z), (-0.57, 0.69, Vec3::Z), (0.0, 1.0, Vec3::X)] {
        assert_cut(&prepared, &baked, y, x);
        let target = Vec3::new(x, y, 0.0);
        let i = baked
            .positions
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.distance_squared(target).total_cmp(&b.distance_squared(target)))
            .unwrap()
            .0;
        assert!(baked.color[i].distance(expected) < 1e-4);
    }

    let shapes = [body(), cutter(Vec3::X * 1.25, Operation::Push { clearance: 0.2 })];
    let groups = [Group { scale: 1.5, center: Vec3::NEG_X * 0.25, ..Group::new(0, 2, Vec3::ZERO) }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let prepared = stack.prepare(Vec3::ZERO);
    let baked = bake_stack(None, stack, &[], 96, false).unwrap().unwrap();
    assert_cut(&prepared, &baked, 0.0, 0.725);
}

#[test]
fn retained_push_keeps_insert_and_socket_colors_and_does_not_blend_across_the_gap() {
    let center = Vec3::X * 0.85;
    let gap = 0.14;
    let operation = Operation::RetainedPush { gap };
    let mut insert = cutter(center, operation);
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.shapes[1].color = Some([0, 0, 255]);
    for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        insert.blend = 0.18;
        insert.blend_profile = profile;
        let shapes = [body(), insert];
        let stack = Stack::flat(&shapes);
        let prepared = stack.prepare(Vec3::ZERO);
        let field = |p| compose_stack(f32::INFINITY, &prepared, p);
        assert!(field(center) < 0.0);
        assert!(field(Vec3::X * 0.38) > 0.04);
        assert!(field(Vec3::X * 0.25) < -0.04);
        assert!(field(Vec3::X * 1.25).abs() < 1e-6);
        let rim = Vec3::new(1.0, 0.22 + gap, 0.0);
        assert!(field(rim) > 0.0);
        assert!(compose(0.0, gap, operation, 0.0, profile).abs() < 1e-6);

        let baked = bake_colored_stack(stack, OperandMirrors::default(), &styles, 96, true).unwrap().unwrap();
        let tip = baked.raycast(Vec3::X * 2.0, Vec3::NEG_X).unwrap().point;
        let socket = baked.raycast(Vec3::X * 0.38, Vec3::NEG_X).unwrap().point;
        assert!((tip.x - 1.25).abs() < 0.025, "{tip:?}");
        assert!((socket.x - 0.31).abs() < 0.025, "{socket:?}");
        for (point, expected) in [(tip, Vec3::Z), (socket, Vec3::X)] {
            let i = baked
                .positions
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a.distance_squared(point).total_cmp(&b.distance_squared(point)))
                .unwrap()
                .0;
            assert!(baked.color[i].distance(expected) < 1e-4);
        }
    }
}

#[test]
fn retained_push_zero_gap_is_a_hard_union_without_an_internal_surface() {
    let insert = Primitive {
        blend: 0.3,
        blend_profile: BlendProfile::Chamfer,
        ..cutter(Vec3::X * 0.85, Operation::RetainedPush { gap: 0.0 })
    };
    let shapes = [body(), insert];
    let stack = Stack::flat(&shapes);
    let prepared = stack.prepare(Vec3::ZERO);
    assert!(compose_stack(f32::INFINITY, &prepared, Vec3::X * 0.45) < -0.5);
    let bake = |shapes| bake_stack(None, Stack::flat(shapes), &[], 64, false).unwrap().unwrap();
    let retained = bake(&shapes);
    let hard_union = bake(&[body(), Primitive { blend: 0.0, operation: Operation::Add, ..insert }]);
    assert_eq!(retained.positions, hard_union.positions);
    assert_eq!(retained.triangles, hard_union.triangles);
}

#[test]
fn retained_push_uses_the_combined_group_field_and_retains_mirrored_bounds() {
    let shapes = [
        body(),
        Primitive::new(
            Shape::Box { size: Vec3::splat(0.72), degrees: Vec3::Y * 24.0 },
            Vec3::ZERO,
            Operation::RetainedPush { gap: 0.10 },
        )
        .with_local_scale(Vec3::new(1.3, 0.8, 1.0)),
        Primitive::new(Shape::Sphere { radius: 0.15 }, Vec3::ZERO, Operation::Subtract),
    ];
    let group = Group {
        center: Vec3::new(0.79, 0.51, 0.0),
        scale: 1.4,
        degrees: Vec3::Z * 29.0,
        operation: Operation::RetainedPush { gap: 0.09 },
        blend: 0.05,
        blend_profile: BlendProfile::Chamfer,
        ..Group::new(1, 2, Vec3::ZERO)
    };
    let stack = Stack { primitives: &shapes, groups: &[group] };
    let mut mirrors = OperandMirrors::default();
    mirrors.groups[0] = Some(Axis::Y);
    let prepared = stack.prepare_with_mirrors(Vec3::ZERO, mirrors);
    assert_eq!(prepared.shapes[1].0.operation, Operation::RetainedPush { gap: 0.10 * group.scale });
    assert_eq!(prepared.groups[0].operation, group.operation);
    let bounds = prepared.bounds(Aabb::EMPTY);
    assert!(bounds.max.x > 1.3 && bounds.max.y > 1.0 && bounds.min.y == -bounds.max.y);
    let field = |p| compose_stack(f32::INFINITY, &prepared, p);
    let mirror = Vec3::new(1.0, -1.0, 1.0);
    let point_in_insert = group.to_world(Vec3::Z * 0.25);
    let point_in_gap = group.to_world(Vec3::Z * 0.12);
    for sign in [Vec3::ONE, mirror] {
        assert!(field(group.center * sign) < -0.05, "base remains in the wide center of the hole");
        assert!(field(point_in_gap * sign) > 0.02, "gap follows the inside wall of the group hole");
        assert!(field(point_in_insert * sign) < -0.04);
    }
    let baked = bake_mirrored_stack(stack, mirrors, 96, false).unwrap().unwrap();
    assert!(baked.bounds().max.x > 1.15 && baked.bounds().min.y < -1.0);
    assert!(baked.positions.iter().all(|&p| field(p).abs() < 0.025));
}
