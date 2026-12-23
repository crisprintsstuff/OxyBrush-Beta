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
        relief_edge: Some(ReliefEdge { width: 0.13, profile: BlendProfile::Smooth }),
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

#[test]
fn relief_independent_edges_preserve_the_field_limits() {
    for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        let edge = |width| Some(ReliefEdge { width, profile });
        for base in [BlendProfile::Smooth, BlendProfile::Chamfer] {
            let emboss = Operation::Emboss { height: 0.25 };
            let engrave = Operation::Engrave { depth: 0.25 };
            for width in [0., 0.1] {
                let eval = |f, s, e| compose_edge(f, s, emboss, width, base, e);
                assert_eq!(eval(0., 0., edge(0.1)), eval(0., 0., None));
                assert_eq!(eval(0.25, 0., None), 0.);
                assert_eq!(eval(0.25, 0., edge(0.1)), if profile == BlendProfile::Smooth { 0.025 } else { 0.05 });
                for i in -16..=16 {
                    let f = i as f32 / 16.;
                    for s in [-1., -0.1, 0., 0.1, 1.] {
                        assert_eq!(eval(f, s, None).to_bits(), eval(f, s, edge(0.)).to_bits());
                        assert_eq!(compose_edge(f, s, Operation::Emboss { height: 0. }, width, base, edge(0.2)), f);
                        assert_eq!(compose_edge(f, s, Operation::Engrave { depth: 0. }, width, base, edge(0.2)), f);
                        let capped = eval(f, s, edge(1000.));
                        assert_eq!(capped, eval(f, s, edge(0.25)));
                        assert!((f - 0.25..=f).contains(&capped));
                        assert_eq!(capped, -compose_edge(-f, s, engrave, width, base, edge(1000.)));
                    }
                }
            }
        }
    }
}

#[test]
fn relief_on_a_curved_surface_matches_the_baked_profile() {
    for operation in [Operation::Emboss { height: 0.25 }, Operation::Engrave { depth: 0.25 }] {
        let shapes = [
            Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add),
            Primitive {
                blend: 0.035,
                relief_edge: Some(ReliefEdge { width: 0.16, profile: BlendProfile::Chamfer }),
                ..footprint(Vec3::X, operation)
            },
        ];
        let stack = Stack::flat(&shapes);
        let prepared = stack.prepare(Vec3::ZERO);
        let mesh = bake_stack(None, stack, &[], 96, false).unwrap().unwrap();
        for y in [0., 0.33, 0.39, 0.6] {
            let x = hit_x(&mesh, y);
            assert!(sample(&prepared, x, y).abs() < 0.025);
            if y == 0.39 {
                let mut sharp = shapes;
                sharp[1].relief_edge = None;
                assert!(sample(&Stack::flat(&sharp).prepare(Vec3::ZERO), x, y).abs() > 0.035);
            }
        }
    }
}

#[test]
fn relief_member_arrays_keep_scaled_edges_and_invalidate_styled_previews() {
    let mut shapes = [
        body(),
        Primitive {
            array: Some(LinearArray { enabled: true, count: 2, spacing: Vec3::Y * 1.3, space: ArraySpace::World }),
            symmetry: OperandSymmetry::Radial { axis: oxy_mesh::symmetry::Axis::Y, repetitions: 2 },
            ..footprint(Vec3::new(1., -0.42, 0.), Operation::Emboss { height: 0.24 })
        },
        Primitive { enabled: false, ..body() },
        body(),
    ];
    let groups = [Group { scale: 1.5, degrees: Vec3::X * 15., ..Group::new(0, 3, Vec3::ZERO) }];
    let mut styles = OperandStyles::default();
    styles.shapes[1].color = Some([255, 0, 0]);
    styles.shapes[3] = OperandStyle { color: Some([0, 255, 0]), paint_only: true };
    let mut cache = StrokePreviewCache::default();
    let mut results = Vec::new();
    for width in [0., 0.21] {
        shapes[1].relief_edge = Some(ReliefEdge { width, profile: BlendProfile::Chamfer });
        let stack = Stack { primitives: &shapes, groups: &groups };
        let prepared = stack.prepare(Vec3::ZERO);
        for i in [1, 2] {
            assert_eq!(prepared.shapes[i].0.relief_edge.unwrap().width, width * 1.5);
        }
        let preview = cache.mesh_with_styles(None, stack, &styles, &[], None, 40, false).unwrap().unwrap();
        let bake = bake_stack_with_styles(None, stack, &styles, &[], 40, false).unwrap().unwrap();
        assert!(preview.to_data() == bake.to_data());
        results.push(preview.positions);
    }
    assert!(!results[0].is_empty());
    assert!(results[0] != results[1]);
    for width in [f32::NAN, -1., f32::INFINITY] {
        shapes[2].relief_edge = Some(ReliefEdge { width, profile: BlendProfile::Smooth });
        assert!(!Stack { primitives: &shapes, groups: &groups }.valid());
    }
}
