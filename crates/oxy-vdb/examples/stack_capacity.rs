//! Compare a fixed 8-column cutter pattern at each expanded slot budget.
//! cargo run --release -p oxy-vdb --example stack_capacity
use glam::Vec3;
use oxy_mesh::sdf::OperandStyles;
use oxy_vdb::model::*;
use std::time::Instant;

fn main() {
    for count in [16, 32, 64] {
        let mut rows = vec![Primitive::new(
            Shape::Box { size: Vec3::new(2.0, 1.6, 0.7), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        )];
        let cutter = Primitive::new(
            Shape::Cylinder { radius: 0.064, height: 1.1, degrees: Vec3::X * 90. },
            Vec3::new(-0.84, -0.68, 0.),
            Operation::Subtract,
        );
        for i in 0..count - 1 {
            rows.push(Primitive {
                center: cutter.center + Vec3::new((i % 8) as f32 * 0.24, (i / 8) as f32 * 0.19, 0.),
                ..cutter
            });
        }
        let stack = Stack::flat(&rows);
        let mut styles = OperandStyles::default();
        styles.shapes[0].color = Some([190, 80, 20]);
        styles.shapes[1..count].fill(oxy_mesh::sdf::OperandStyle { color: Some([60, 90, 220]), paint_only: false });
        let bake = || bake_stack_with_styles(None, stack, &styles, &[], 48, false).unwrap().unwrap();
        let reference = bake();
        let mut times = [0; 5];
        for time in &mut times {
            let start = Instant::now();
            let mesh = bake();
            *time = start.elapsed().as_micros();
            assert_eq!(mesh.triangle_count(), reference.triangle_count());
        }
        times.sort_unstable();
        println!("{count} slots, {} triangles, median {} us", reference.triangle_count(), times[2]);
    }
}
