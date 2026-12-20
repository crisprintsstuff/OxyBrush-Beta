use super::*;
use oxy_mesh::sdf::{OperandStyle, OperandStyles};

fn body() -> Primitive {
    Primitive::new(Shape::Box { size: Vec3::splat(2.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
}

fn shell(thickness: f32) -> Primitive {
    Primitive::new(Shape::Sphere { radius: 0.2 }, Vec3::X * 4.0, Operation::Shell { thickness })
}

fn surface(mesh: &Mesh, from: Vec3, direction: Vec3, expected_x: f32, tolerance: f32) {
    let hit = mesh.raycast(from, direction).unwrap();
    assert!((hit.point.x - expected_x).abs() < tolerance, "hit {:?}, expected x={expected_x}", hit.point);
    assert!(hit.normal.dot(direction) < -0.95);
}

#[test]
fn shell_preserves_the_outer_surface_and_moves_the_inner_wall() {
    for thickness in [0.2, 0.44] {
        let shapes = [body(), shell(thickness)];
        let stack = Stack::flat(&shapes);
        let prepared = stack.prepare(Vec3::ZERO);
        let distance = |x| compose_stack(f32::INFINITY, &prepared, Vec3::X * x);
        assert_eq!(distance(1.0), 0.0);
        assert!(distance(1.0 - thickness).abs() < 1e-6);
        assert!(distance(1.0 - thickness * 0.5) < 0.0);
        assert!(distance(0.0) > 0.0);

        let baked = bake_stack(None, stack, &[], 80, false).unwrap().unwrap();
        surface(&baked, Vec3::X * 3.0, Vec3::NEG_X, 1.0, 0.025);
        surface(&baked, Vec3::ZERO, Vec3::X, 1.0 - thickness, 0.025);
        assert!(oxy_mesh::topo::inspect_import(&baked).topology.is_manifold);
    }

    let plain = mesh(&[body()], 64).unwrap().unwrap();
    let zero = mesh(&[body(), shell(0.0)], 64).unwrap().unwrap();
    assert_eq!(plain.positions, zero.positions);
    assert_eq!(plain.triangles, zero.triangles);
    assert!(mesh(&[shell(0.25)], 64).unwrap().is_none());
}

#[test]
fn shell_keeps_prefix_colors_and_scales_member_walls() {
    let shapes = [body(), body()];
    let groups = [Group {
        center: Vec3::Y * 4.0,
        degrees: Vec3::Z * 31.0,
        scale: 1.5,
        operation: Operation::Shell { thickness: 0.3 },
        ..Group::new(1, 1, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let mut mirrors = OperandMirrors::default();
    mirrors.groups[0] = Some(oxy_mesh::symmetry::Axis::X);
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([255, 0, 0]);
    styles.groups[0] = OperandStyle { color: Some([0, 0, 255]), paint_only: false };
    let baked = bake_colored_stack(stack, mirrors, &styles, 72, false).unwrap().unwrap();
    surface(&baked, Vec3::ZERO, Vec3::X, 0.7, 0.025);
    assert!(baked.color.iter().all(|color| color.distance(Vec3::X) < 1e-5));

    let shapes = [body(), shell(0.2)];
    let groups = [Group { scale: 1.5, ..Group::new(0, 2, Vec3::ZERO) }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let baked = bake_stack(None, stack, &[], 72, false).unwrap().unwrap();
    surface(&baked, Vec3::X * 3.0, Vec3::NEG_X, 1.5, 0.025);
    surface(&baked, Vec3::ZERO, Vec3::X, 1.2, 0.025);
}

#[test]
fn shell_can_read_beyond_a_mesh_sources_narrow_band() {
    let cube = oxy_mesh::primitives::cube(2, 2.0);
    let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
    let baked = bake_stack(Some(&source), Stack::flat(&[shell(0.42)]), &[], 72, false).unwrap().unwrap();
    surface(&baked, Vec3::X * 3.0, Vec3::NEG_X, 1.0, 0.03);
    surface(&baked, Vec3::ZERO, Vec3::X, 0.58, 0.03);
}
