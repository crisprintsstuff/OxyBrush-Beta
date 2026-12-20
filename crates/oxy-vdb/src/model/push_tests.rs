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
