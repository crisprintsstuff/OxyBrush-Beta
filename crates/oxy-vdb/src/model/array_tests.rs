use super::*;
use oxy_mesh::{
    sdf::{OperandStyle, OperandStyles},
    symmetry::Axis,
};

#[test]
fn sdf_array_cutters_blends_and_radial_copies_match_explicit_fields() {
    let body = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
    let cutter = Primitive {
        blend: 0.06,
        blend_profile: BlendProfile::Chamfer,
        ..Primitive::new(
            Shape::Box { size: Vec3::new(0.52, 0.38, 1.0), degrees: Vec3::Z * 30.0 },
            Vec3::new(0.55, 0.15, 0.6),
            Operation::Subtract,
        )
        .with_local_scale(Vec3::new(1.2, 0.9, 1.5))
        .with_symmetry(OperandSymmetry::Radial { axis: Axis::Z, repetitions: 3 })
    };
    for spacing in [Vec3::ZERO, Vec3::new(-0.25, 0.1, 0.0)] {
        let array = LinearArray { enabled: true, count: 3, space: ArraySpace::Local, spacing };
        let rows = [body, cutter.with_array(array)];
        let step = cutter.shape.rotation() * spacing;
        let explicit = [
            body,
            cutter,
            Primitive { center: cutter.center + step, ..cutter },
            Primitive { center: cutter.center + step * 2.0, ..cutter },
        ];
        let origin = Vec3::new(0.13, 0.62, -1.0);
        let a = Stack::flat(&rows).prepare(origin);
        let b = Stack::flat(&explicit).prepare(origin);
        assert_eq!(a.bounds(Aabb::EMPTY), b.bounds(Aabb::EMPTY));
        for x in -9..=9 {
            for y in -9..=9 {
                let p = Vec3::new(x as f32 * 0.1, y as f32 * 0.1, 0.6) - origin;
                assert_eq!(compose_stack(f32::INFINITY, &a, p), compose_stack(f32::INFINITY, &b, p));
            }
        }
        assert!(compose_stack(f32::INFINITY, &a, cutter.center - origin) > 0.0);
    }
}

#[test]
fn sdf_array_masks_and_volume_strokes_match_one_pass_after_the_stack() {
    let array = LinearArray { enabled: true, count: 2, space: ArraySpace::World, spacing: Vec3::NEG_X * 0.62 };
    let body =
        Primitive { blend: 0.12, ..Primitive::new(Shape::Sphere { radius: 0.41 }, Vec3::X * 0.31, Operation::Add) };
    let paint = Primitive::new(Shape::Sphere { radius: 0.24 }, body.center + Vec3::Z * 0.41, Operation::Add);
    let rows = [body.with_array(array), paint.with_array(array)];
    let shift = |p: Primitive| Primitive { center: p.center + array.spacing, ..p };
    let explicit = [body, shift(body), paint, shift(paint)];
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.shapes[1] = OperandStyle { color: Some([0, 0, 255]), paint_only: true };
    let mut repeated = styles;
    repeated.shapes[..2].fill(styles.shapes[0]);
    repeated.shapes[2..4].fill(styles.shapes[1]);
    let strokes = [
        BrushStroke::new(BrushOperation::PaintMask, 0.18, 0.0, vec![body.center + Vec3::Y * 0.41]),
        BrushStroke::new(BrushOperation::HeightAdd, 0.2, 0.4, vec![body.center - Vec3::Y * 0.41]),
    ];
    let cube = oxy_mesh::primitives::cube(1, 0.4);
    let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
    let expected =
        bake_stack_with_styles(Some(&source), Stack::flat(&explicit), &repeated, &strokes, 32, false).unwrap().unwrap();
    let mut cache = StrokePreviewCache::default();
    let preview =
        cache.mesh_with_styles(Some(&source), Stack::flat(&rows), &styles, &strokes, None, 32, false).unwrap().unwrap();
    assert!(preview.color.iter().any(|c| c.z > 0.9 && c.x < 0.1));
    assert!(preview.to_data() == expected.to_data());
    let plain = bake_stack(Some(&source), Stack::flat(&rows[..1]), &strokes, 32, false).unwrap().unwrap();
    assert!(plain.positions == preview.positions && plain.triangles == preview.triangles);
    let copies = body.with_array(LinearArray { count: 16, ..array });
    let invalid = [copies, copies, copies, copies, paint];
    assert!(bake_stack_with_styles(None, Stack::flat(&invalid), &styles, &[], 32, false).is_err());
}
