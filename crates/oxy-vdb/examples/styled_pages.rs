//! Run with cargo run --release -p oxy-vdb --example styled_pages.
//! Linux reports scheduled CPU time across all live threads and process RSS.
use glam::Vec3;
use oxy_mesh::sdf::{OperandStyle, OperandStyles};
use oxy_vdb::model::*;
use std::{fs, sync::Arc, time::Instant};

fn cpu_ns() -> u64 {
    fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| fs::read_to_string(e.path().join("schedstat")).ok())
        .filter_map(|s| s.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}
fn main() {
    let _ = rayon::current_num_threads();
    let sphere = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
    let cut = Primitive::new(Shape::Sphere { radius: 0.18 }, Vec3::Z * 0.91, Operation::Subtract);
    let paint = Primitive { center: Vec3::X, operation: Operation::Add, ..cut };
    let mut rows = [sphere, cut, paint];
    let mut styles = OperandStyles::default();
    styles.shapes[0].color = Some([180, 120, 90]);
    styles.shapes[2] = OperandStyle { paint_only: true, color: Some([20, 40, 210]) };
    let stroke = BrushStroke::new(BrushOperation::Subtract, 0.15, 0., vec![Vec3::Y * 0.95]);
    let mut cache = StrokePreviewCache::default();
    let mut step = |name: &str,
                    rows: &[Primitive],
                    styles: &OperandStyles,
                    source: Option<&Arc<MeshSource>>,
                    strokes: &[BrushStroke],
                    pending| {
        let cpu = cpu_ns();
        let start = Instant::now();
        let delta = cache.pages_with_styles(source, Stack::flat(rows), styles, strokes, pending, 96, false).unwrap();
        let elapsed = start.elapsed();
        let cpu = cpu_ns().saturating_sub(cpu) as f64 / 1e6;
        let bytes: usize = delta
            .updates
            .iter()
            .filter_map(|(_, m)| m.as_ref())
            .map(|m| m.vertex_count() * 36 + m.triangle_count() * 12)
            .sum();
        let rss = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let rss = rss.lines().find(|s| s.starts_with("VmRSS")).unwrap_or("RSS unavailable");
        println!(
            "{name}: reset={} changed={} bytes={bytes} wall={elapsed:.2?} cpu={cpu:.2}ms {rss}",
            delta.reset,
            delta.updates.len()
        );
    };
    step("initial", &rows, &styles, None, &[], None);
    rows[1].center.x += 0.08;
    step("move", &rows, &styles, None, &[], None);
    styles.shapes[2].color = Some([30, 210, 40]);
    step("recolor", &rows, &styles, None, &[], None);
    step("pending", &rows, &styles, None, &[], Some(&stroke));
    step("commit", &rows, &styles, None, std::slice::from_ref(&stroke), None);
    step("undo", &rows, &styles, None, &[], None);
    let cube = oxy_mesh::primitives::cube(1, 0.35);
    let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
    step("document", &rows, &styles, Some(&source), &[], None);
}
