//! A local snapshot for comparing dense-mesh behavior between builds.

use crate::editor::Editor;
use crate::navigation_preview::Revision;
use crate::navigation_timing::Profiler;
use oxy_render::diagnostics::{ProcessMemory, process_memory};
use oxy_render::{MeshBufferProfile, ViewportRenderer};
use std::fmt::Write;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Open(Duration),
    Duplicate { elapsed: Duration, mirrored: bool },
    Orbit,
    Stroke,
    Undo,
    Redo,
}

impl Operation {
    fn label(self) -> &'static str {
        match self {
            Self::Open(_) => "Open project",
            Self::Duplicate { mirrored: false, .. } => "Duplicate Object",
            Self::Duplicate { mirrored: true, .. } => "Mirror duplicate",
            Self::Orbit => "Orbit",
            Self::Stroke => "Brush stroke",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
        }
    }

    fn elapsed(self) -> Option<Duration> {
        match self {
            Self::Open(elapsed) | Self::Duplicate { elapsed, .. } => Some(elapsed),
            _ => None,
        }
    }
}

pub(crate) fn update_copy(
    ctx: &egui::Context,
    ed: &mut Editor,
    renderer: &ViewportRenderer,
    device: &wgpu::Device,
    navigation_timing: Option<&Profiler>,
    pending: &mut Option<Receiver<String>>,
    output: &mut egui::PlatformOutput,
) {
    if let Some(receiver) = pending.take() {
        match receiver.try_recv() {
            Ok(text) => {
                output.commands.push(egui::OutputCommand::CopyText(text));
                ed.status = "Performance report copied to the clipboard".into();
            }
            Err(TryRecvError::Empty) => *pending = Some(receiver),
            Err(TryRecvError::Disconnected) => ed.status = "Could not collect the performance report".into(),
        }
    }
    if !std::mem::take(&mut ed.copy_performance_report) || pending.is_some() {
        return;
    }

    let mut report = snapshot(ed, renderer.mesh_buffer_profile(), device.limits().max_buffer_size);
    if let Some(timing) = navigation_timing {
        if let Some(piece) = ed.scene.try_active() {
            timing.write_report(&mut report, Revision::of(ed.id, piece));
        }
        if let Some(allocator) = device.generate_allocator_report() {
            let _ = writeln!(
                report,
                "GPU allocator snapshot: {:.2} MiB allocated, {:.2} MiB reserved",
                mib(allocator.total_allocated_bytes),
                mib(allocator.total_reserved_bytes),
            );
        }
    }
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    // PowerShell and ps can take time to start. Keep the app responsive while
    // collecting the process snapshot, then wake the normal clipboard path.
    match std::thread::Builder::new().name("performance report".into()).spawn(move || {
        append_process_memory(&mut report, process_memory());
        let _ = tx.send(report);
        ctx.request_repaint();
    }) {
        Ok(_) => {
            *pending = Some(rx);
            ed.status = "Collecting performance report…".into();
        }
        Err(_) => ed.status = "Could not start the performance report".into(),
    }
}

fn snapshot(ed: &Editor, buffers: MeshBufferProfile, buffer_limit: u64) -> String {
    let scene = &ed.scene;
    let triangles: u64 = scene.pieces.iter().map(|piece| piece.mesh.triangle_count() as u64).sum();
    let mut report = format!(
        "OxyBrush {} performance report\nOS: {}\nGPU: {}\n",
        env!("CARGO_PKG_VERSION"),
        crate::support::SystemInfo::os(),
        ed.system_info.gpu_summary(),
    );
    if let Some(driver) = &ed.system_info.gpu_driver {
        let _ = writeln!(report, "GPU driver: {driver}");
    }
    let _ = writeln!(report, "Scene: {} pieces, {triangles} triangles at their current levels", scene.pieces.len());
    if let Some(piece) = scene.try_active() {
        let _ = writeln!(
            report,
            "Active mesh: {} vertices, {} triangles",
            piece.mesh.vertex_count(),
            piece.mesh.triangle_count(),
        );
        if let Some(levels) = &piece.multires {
            let _ = writeln!(report, "Active subdivision level: {} of {}", levels.active() + 1, levels.level_count());
        }
    }
    if let Some(op) = ed.performance_operation {
        let _ = writeln!(report, "Last tracked operation in this tab: {}", op.label());
        if let Some(elapsed) = op.elapsed() {
            let _ = writeln!(report, "Operation time before viewport upload: {:.2} ms", elapsed.as_secs_f64() * 1000.0);
        }
    } else {
        report.push_str("Last tracked operation in this tab: none\n");
    }
    let _ = writeln!(
        report,
        "Viewport mesh buffers: {:.2} MiB across {} cached meshes; largest {:.2} MiB; device buffer limit {:.2} MiB",
        mib(buffers.bytes),
        buffers.meshes,
        mib(buffers.largest),
        mib(buffer_limit),
    );
    if buffers.tracked_pages > 0 {
        let _ = writeln!(
            report,
            "Viewport page cache: {} resident of {} tracked",
            buffers.resident_pages, buffers.tracked_pages,
        );
    }
    let _ = writeln!(
        report,
        "Current brush: {}, {}; spacing {:.3}; accumulate {}; pen pressure strength {}; pen pressure radius {}",
        ed.brush_kind.label(),
        ed.stroke_mode.label(),
        ed.spacing,
        ed.brush_accumulates(ed.brush_kind),
        ed.pressure_strength,
        ed.pressure_radius,
    );
    report
}

fn append_process_memory(report: &mut String, memory: Option<ProcessMemory>) {
    if let Some(memory) = memory {
        let _ = writeln!(report, "Process resident memory: {:.2} MiB", mib(memory.resident));
        if let Some(peak) = memory.peak {
            let _ = writeln!(report, "Process peak resident memory: {:.2} MiB", mib(peak));
        }
        if let Some(commit) = memory.private_commit {
            let _ = writeln!(report, "Process private commit: {:.2} MiB", mib(commit));
        }
    } else {
        report.push_str("Process memory: unavailable\n");
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_doc::{Piece, Scene};

    #[test]
    fn report_uses_the_latest_operation_without_including_project_names_or_paths() {
        let mut ed = Editor::for_tests();
        ed.replace_document(
            Scene::new(Piece::new("private mesh name", oxy_mesh::primitives::cube(1, 1.0))),
            Some("/private/example.oxb".into()),
        );
        ed.duplicate_active(None);
        let render = |ed: &Editor| {
            snapshot(
                ed,
                MeshBufferProfile {
                    bytes: 1024 * 1024,
                    meshes: 2,
                    largest: 512 * 1024,
                    resident_pages: 3,
                    tracked_pages: 8,
                },
                1 << 30,
            )
        };
        let report = render(&ed);
        assert!(report.contains("Active mesh: 8 vertices, 12 triangles"));
        assert!(report.contains("Scene: 2 pieces, 24 triangles"));
        assert!(report.contains("Last tracked operation in this tab: Duplicate Object"));
        assert!(report.contains("Viewport mesh buffers: 1.00 MiB across 2 cached meshes"));
        assert!(report.contains("device buffer limit 1024.00 MiB"));
        assert!(report.contains("Viewport page cache: 3 resident of 8 tracked"));
        assert!(!report.contains("private"));
        ed.undo_scene();
        assert!(render(&ed).contains("Last tracked operation in this tab: Undo"));
        ed.redo_scene();
        assert!(render(&ed).contains("Last tracked operation in this tab: Redo"));
        ed.replace_document(Scene::empty(), None);
        let report = render(&ed);
        assert!(report.contains("Scene: 0 pieces, 0 triangles"));
        assert!(report.contains("Last tracked operation in this tab: none"));
    }

    #[test]
    fn the_report_is_available_from_the_shared_help_menu() {
        let mut ed = Editor::for_tests();
        let state = egui::Context::default();
        let menus = crate::menu_model::menus(&ed);
        let help = menus.iter().find(|menu| menu.title == "Help").unwrap();
        let id = crate::menu_model::MenuId::Cmd(crate::tips::Cmd::CopyPerformanceReport);
        assert!(help.items.iter().any(|node| matches!(node, crate::menu_model::Node::Item(item) if item.id == id)));
        assert!(crate::menu_model::activate(&mut ed, &state, id).is_none());
        assert!(ed.copy_performance_report);
    }
}
