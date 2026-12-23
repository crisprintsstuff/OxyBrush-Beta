use super::*;
use oxy_mesh::sdf::OperandStyles;
use oxy_mesh::symmetry::Axis;

#[test]
fn nested_group_fields_match_independent_boolean_reference() {
    let ball = |r, x| Primitive::new(Shape::Sphere { radius: r }, Vec3::X * x, Operation::Add);
    let shapes = [
        ball(1., 0.),
        ball(0.5, 0.65),
        Primitive { operation: Operation::Intersect, ..ball(0.4, 0.8) },
        ball(0.12, 0.61),
        Primitive { enabled: false, ..ball(8., 0.) },
        ball(0.15, -1.),
    ];
    let mut groups = [
        Group::new(0, 5, Vec3::ZERO),
        Group { operation: Operation::Subtract, ..Group::new(1, 3, Vec3::ZERO).with_parent(0) },
        Group { operation: Operation::Subtract, ..Group::new(3, 1, Vec3::ZERO).with_parent(1) },
    ];
    let origin = Vec3::new(1.2, -0.25, 1.3);
    for enabled in [false, true] {
        groups[1].enabled = enabled;
        let stack = Stack { primitives: &shapes, groups: &groups }.prepare(origin);
        for x in -30..31 {
            let x = x as f32 * 0.05;
            let cut = ((x - 0.65).abs() - 0.5).max((x - 0.8).abs() - 0.4).max(0.12 - (x - 0.61).abs());
            let body = x.abs() - 1.;
            let expected = if enabled { body.max(-cut) } else { body };
            let expected = expected.min((x + 1.).abs() - 0.15);
            let actual = compose_stack(f32::INFINITY, &stack, Vec3::X * x - origin);
            assert!((actual - expected).abs() < 1e-5);
        }
    }
}

#[test]
fn nested_dimensions_and_symmetry_match_explicit_world_operands() {
    let body = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add);
    let stamp = Primitive::new(Shape::Sphere { radius: 0.12 }, Vec3::X * 0.45, Operation::Add);
    let mirror = OperandSymmetry::Mirror { axis: Axis::X, width: 0.12, profile: BlendProfile::Chamfer };
    let radial = OperandSymmetry::Radial { axis: Axis::Z, repetitions: 3 };
    for (operation, scaled) in [
        (Operation::Push { clearance: 0.02 }, Operation::Push { clearance: 0.06 }),
        (Operation::RetainedPush { gap: 0.02 }, Operation::RetainedPush { gap: 0.06 }),
        (Operation::Emboss { height: 0.02 }, Operation::Emboss { height: 0.06 }),
        (Operation::Engrave { depth: 0.02 }, Operation::Engrave { depth: 0.06 }),
        (Operation::Shell { thickness: 0.02 }, Operation::Shell { thickness: 0.06 }),
        (Operation::Intersect, Operation::Intersect),
    ] {
        let groups = [
            Group { scale: 2., ..Group::new(0, 2, Vec3::ZERO).with_symmetry(radial) },
            Group { scale: 1.5, ..Group::new(0, 2, Vec3::ZERO).with_parent(0) },
            Group {
                operation,
                relief_edge: operation
                    .is_relief()
                    .then_some(ReliefEdge { width: 0.015, profile: BlendProfile::Chamfer }),
                blend: 0.02,
                scale: 0.5,
                ..Group::new(1, 1, Vec3::ZERO).with_parent(1).with_symmetry(mirror)
            },
        ];
        let nested = Stack { primitives: &[body, stamp], groups: &groups }.prepare(Vec3::ZERO);
        let base = Primitive::new(Shape::Sphere { radius: 1.5 }, Vec3::ZERO, Operation::Add);
        let mut tool = Primitive::new(Shape::Sphere { radius: 0.18 }, Vec3::X * 0.675, scaled).with_symmetry(mirror);
        tool.blend = 0.06;
        tool.relief_edge = operation.is_relief().then_some(ReliefEdge { width: 0.045, profile: BlendProfile::Chamfer });
        let explicit =
            Stack { primitives: &[base, tool], groups: &[Group::new(0, 2, Vec3::ZERO).with_symmetry(radial)] }
                .prepare(Vec3::ZERO);
        for x in -20..21 {
            for y in -5..6 {
                let p = Vec3::new(x as f32 * 0.08, y as f32 * 0.24, 0.);
                let d = |s| compose_stack(f32::INFINITY, s, p);
                assert!((d(&nested) - d(&explicit)).abs() < 1e-5, "{operation:?} at {p:?}");
            }
        }
    }
}

#[test]
fn nested_styled_preview_replays_strokes_once_after_arrays() {
    let shape = Primitive::new(Shape::Sphere { radius: 0.42 }, Vec3::NEG_X * 0.32, Operation::Add);
    let array = LinearArray { enabled: true, count: 2, spacing: Vec3::X * 0.64, space: ArraySpace::World };
    let groups = [
        Group::new(0, 1, Vec3::ZERO).with_array(array),
        Group::new(0, 1, Vec3::ZERO).with_parent(0),
        Group::new(0, 1, Vec3::ZERO).with_parent(1),
    ];
    let stack = Stack { primitives: &[shape], groups: &groups };
    let mut styles = OperandStyles::default();
    styles.groups[2].color = Some([200, 120, 70]);
    let strokes = [BrushStroke::new(BrushOperation::HeightAdd, 0.23, 0.4, vec![shape.center + Vec3::Y * 0.42])];
    let preview = StrokePreviewCache::default()
        .mesh_with_styles(None, stack, &styles, &[], Some(&strokes[0]), 32, false)
        .unwrap()
        .unwrap();
    let mut plain = OperandStyles::default();
    plain.shapes[0] = styles.groups[2];
    let reference = bake_stack_with_styles(None, Stack::flat(&[shape.with_array(array)]), &plain, &strokes, 32, false)
        .unwrap()
        .unwrap();
    assert!(preview.to_data() == reference.to_data());
}
