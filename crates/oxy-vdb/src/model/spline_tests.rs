use super::*;
use oxy_mesh::sdf::SplinePoints;
use oxy_mesh::symmetry::Axis;

fn spline(controls: SplinePoints, radius: f32) -> Primitive {
    Primitive::new(Shape::Spline { controls, radius, degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
}

#[test]
fn uniform_spline_bakes_identically_with_an_explicit_equal_radius_profile() {
    let controls = SplinePoints::new(&[Vec3::NEG_X, Vec3::Y * 0.4, Vec3::X, Vec3::X]).unwrap();
    let uniform = mesh(&[spline(controls, 0.24)], 64).unwrap().unwrap();
    let explicit = mesh(&[spline(controls.with_radii(&[0.24; 4]).unwrap(), 0.10)], 64).unwrap().unwrap();
    assert_eq!(uniform.positions, explicit.positions);
    assert_eq!(uniform.triangles, explicit.triangles);
}

#[test]
fn tapered_spline_surfaces_and_bounds_agree_after_group_transform_scale_and_mirror() {
    let controls =
        SplinePoints::new(&[Vec3::NEG_X, Vec3::ZERO, Vec3::X]).unwrap().with_radii(&[0.13, 0.21, 0.38]).unwrap();
    let shape = spline(controls, 0.11);
    let prepared = Stack::flat(&[shape]).prepare(Vec3::ZERO);
    let field = |p| compose_stack(f32::INFINITY, &prepared, p);
    assert!(field(Vec3::X * -1.13).abs() < 1e-6);
    assert!(field(Vec3::X * 1.38).abs() < 1e-6);
    assert!(field(Vec3::NEG_X + Vec3::Y * 0.24) > 0.1);
    assert!(field(Vec3::X + Vec3::Y * 0.24) < -0.12);

    let shapes = [shape.with_local_scale(Vec3::new(1.15, 0.8, 1.1))];
    let groups = [Group {
        center: Vec3::new(0.0, 0.83, -0.12),
        scale: 1.35,
        degrees: Vec3::new(16.0, -14.0, 12.0),
        ..Group::new(0, 1, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &groups };
    let mut mirrors = OperandMirrors::default();
    mirrors.groups[0] = Some(Axis::Y);
    let prepared = stack.prepare_with_mirrors(Vec3::ZERO, mirrors);
    let Shape::Spline { controls, .. } = prepared.shapes[0].0.shape else { unreachable!() };
    assert_eq!(controls.radius_at(2, 0.11), Some(0.38 * groups[0].scale));
    let bounds = prepared.bounds(Aabb::EMPTY);
    let baked = bake_mirrored_stack(stack, mirrors, 96, false).unwrap().unwrap();
    let surface = baked.bounds();
    assert!(surface.min.cmpge(bounds.min - Vec3::splat(0.01)).all());
    assert!(surface.max.cmple(bounds.max + Vec3::splat(0.01)).all());
    assert!((surface.min.y + surface.max.y).abs() < 0.02);
    let spacing = bounds.extent().max_element() / 96.0;
    assert!(baked.positions.iter().all(|&p| compose_stack(f32::INFINITY, &prepared, p).abs() < spacing * 0.75));
}
