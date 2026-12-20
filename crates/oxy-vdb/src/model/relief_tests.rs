use super::*;
use oxy_mesh::sdf::{Group, OperandStyle, OperandStyles};

fn body() -> Primitive {
    Primitive::new(Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
}

fn footprint(center: Vec3, operation: Operation) -> Primitive {
    Primitive::new(Shape::Box { size: Vec3::new(1.6, 0.9, 0.9), degrees: Vec3::ZERO }, center, operation)
}

fn sample(stack: &PreparedStack, x: f32, y: f32) -> f32 {
    compose_stack(f32::INFINITY, stack, Vec3::new(x, y, 0.0))
}

fn hit_x(mesh: &Mesh, y: f32) -> f32 {
    mesh.raycast(Vec3::new(3.0, y, 0.0), Vec3::NEG_X).unwrap().point.x
}

#[test]
fn relief_caps_the_height_and_depth_inside_a_hard_footprint() {
    for (operation, surface) in [(Operation::Emboss { height: 0.25 }, 1.25), (Operation::Engrave { depth: 0.35 }, 0.65)]
    {
        let stamp = footprint(Vec3::X, operation);
        let shapes = [body(), stamp];
        let stack = Stack::flat(&shapes);
        let prepared = stack.prepare(Vec3::ZERO);
        assert!(sample(&prepared, surface, 0.0).abs() < 1e-6);
        assert!(sample(&prepared, surface - 0.03, 0.0) < 0.0);
        assert!(sample(&prepared, surface + 0.03, 0.0) > 0.0);
        assert!(sample(&prepared, (surface + 1.0) * 0.5, 0.45).abs() < 1e-6);
        assert_eq!(sample(&prepared, 1.0, 0.7), 0.0);
        assert!(bake_stack(None, Stack::flat(&[stamp]), &[], 64, false).unwrap().is_none());

        let baked = bake_stack(None, stack, &[], 112, false).unwrap().unwrap();
        assert!((hit_x(&baked, 0.0) - surface).abs() < 0.025);
        assert!((hit_x(&baked, 0.7) - 1.0).abs() < 0.025);
        assert!(oxy_mesh::topo::inspect_import(&baked).topology.is_manifold);
    }
}

#[test]
fn overlapping_relief_is_evaluated_in_stack_order_and_zero_is_inert() {
    let shapes = [
        body(),
        footprint(Vec3::new(1.0, -0.2, 0.0), Operation::Emboss { height: 0.20 }),
        footprint(Vec3::new(1.0, 0.2, 0.0), Operation::Emboss { height: 0.25 }),
        footprint(Vec3::new(1.0, 0.1, 0.0), Operation::Engrave { depth: 0.14 }),
        Primitive { blend: 0.3, ..footprint(Vec3::X, Operation::Engrave { depth: 0.0 }) },
    ];
    let prepared = Stack::flat(&shapes).prepare(Vec3::ZERO);
    assert!(sample(&prepared, 1.31, 0.0).abs() < 1e-6);
    assert!((sample(&prepared, 1.2, -0.5)).abs() < 1e-6);
    assert_eq!(sample(&prepared, 1.0, 0.8), 0.0);

    let baked = bake_stack(None, Stack::flat(&shapes), &[], 112, false).unwrap().unwrap();
    assert!((hit_x(&baked, 0.0) - 1.31).abs() < 0.025);
}

#[test]
fn relief_blends_the_boundary_without_exceeding_the_cap() {
    let f = 0.02;
    let g = 0.03;
    let emboss = Operation::Emboss { height: 0.1 };
    let engrave = Operation::Engrave { depth: 0.1 };
    assert_eq!(compose(f, g, emboss, 0.0, BlendProfile::Smooth), f);
    let smooth = compose(f, g, emboss, 0.16, BlendProfile::Smooth);
    let chamfer = compose(f, g, emboss, 0.16, BlendProfile::Chamfer);
    assert!(chamfer < smooth && smooth < 0.0);
    for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        let added = compose(f, g, emboss, 0.16, profile);
        assert_eq!(compose(-f, g, engrave, 0.16, profile), -added);
        assert_eq!(compose(f, -1.0, emboss, 0.5, profile), f - 0.1);
        assert_eq!(compose(-f, -1.0, engrave, 0.5, profile), -f + 0.1);
    }
}

#[test]
fn transformed_mirrored_relief_group_has_the_same_depth_in_the_color_bake() {
    let shapes = [body(), footprint(Vec3::ZERO, Operation::Add)];
    let groups = [Group {
        center: Vec3::new(1.0, 0.58, 0.0),
        degrees: Vec3::X * 30.0,
        scale: 0.75,
        operation: Operation::Engrave { depth: 0.28 },
        blend: 0.06,
        blend_profile: BlendProfile::Chamfer,
        ..Group::new(1, 1, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let mut mirrors = OperandMirrors::default();
    mirrors.groups[0] = Some(oxy_mesh::symmetry::Axis::Y);
    let prepared = stack.prepare_with_mirrors(Vec3::ZERO, mirrors);
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.groups[0] = OperandStyle { color: Some([0, 0, 255]), paint_only: false };
    let bake = bake_colored_stack(stack, mirrors, &styles, 112, false).unwrap().unwrap();
    for (y, x, expected) in [(0.58, 0.72, Vec3::Z), (-0.58, 0.72, Vec3::Z), (0.0, 1.0, Vec3::X)] {
        assert!(sample(&prepared, x, y).abs() < 1e-6);
        assert!((hit_x(&bake, y) - x).abs() < 0.025);
        let i = bake
            .positions
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let target = Vec3::new(x, y, 0.0);
                a.distance_squared(target).total_cmp(&b.distance_squared(target))
            })
            .unwrap()
            .0;
        assert!(bake.color[i].distance(expected) < 1e-4);
    }
}

#[test]
fn relief_bakes_beyond_a_converted_mesh_six_cell_band() {
    let mesh = oxy_mesh::primitives::cube(2, 2.0);
    let face = mesh.bounds().max.x;
    let source = Arc::new(MeshSource::new(mesh.positions, mesh.triangles).unwrap());
    for (operation, shift) in [(Operation::Emboss { height: 0.32 }, 0.32), (Operation::Engrave { depth: 0.42 }, -0.42)]
    {
        let shape = footprint(Vec3::X * face, operation);
        let baked = bake_stack(Some(&source), Stack::flat(&[shape]), &[], 80, false).unwrap().unwrap();
        assert!((hit_x(&baked, 0.0) - (face + shift)).abs() < 0.035);
        assert!((hit_x(&baked, 0.7) - face).abs() < 0.035);
    }
}
