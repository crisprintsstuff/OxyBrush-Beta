//! OxyBrush: an open-source digital sculpting application.

// Release builds on Windows are GUI apps: no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agent;
mod alpha_library;
mod app;
mod bridge;
mod brush_looks;
mod brush_shelves;
mod character_handoff;
mod cloth_ui;
mod color_filter_ui;
mod custom_menus;
mod decimate_ui;
mod deform_ui;
mod discord_presence;
mod document;
mod editor;
mod fur;
mod gizmo_ops;
mod gnm_ui;
mod group_paint;
mod guide;
mod instances;
mod instances_ui;
mod keymap;
mod lighter;
mod lights_ui;
mod links;
mod live_boolean_ui;
mod living;
mod living_ui;
mod matcap_color_ui;
mod matcaps;
mod measure_ui;
mod menu_dock;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod menu_model;
#[cfg(target_os = "macos")]
mod native_menu;
mod navigation_preview;
mod navigation_timing;
mod oxymorph;
mod oxyremesh_ui;
mod oxyspheres;
mod oxyspheres_ui;
mod palette;
mod parts;
mod parts_ui;
mod performance_report;
mod pieces_ops;
mod plugins;
mod polyedit;
mod polyedit_ui;
mod polyknife;
mod pose;
mod presets;
mod primitive_ui;
mod references;
mod retopo;
mod retopo_ui;
mod rig_pose;
mod scale_cover_ui;
mod sdf_ui;
mod select_shapes;
mod settings;
mod shot_camera;
mod shot_preview;
mod snapshot;
mod splat_ui;
mod split_view;
mod subdivide_project_ui;
mod support;
mod surface_noise_ui;
mod svg_ui;
mod text_geometry_ui;
mod texture_bake;
mod texture_paint;
mod texture_projection;
mod texture_raster;
mod texture_retouch;
mod texture_stencil;
mod tips;
mod title_bar;
mod tube;
mod tube_ui;
mod ui;
mod updates;
mod uv_view;
mod vdm_bake;
mod vdm_import;
mod viewport_image;
mod wasm_plugins;
mod widgets;
mod workspace;

use std::path::PathBuf;

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendChoice {
    Auto,
    X11,
    Wayland,
}

#[cfg(target_os = "linux")]
fn detect_linux_tablet() -> Option<String> {
    if let Ok(content) = std::fs::read_to_string("/proc/bus/input/devices") {
        for line in content.lines() {
            if line.starts_with("N: Name=") {
                let lower = line.to_ascii_lowercase();
                if lower.contains("wacom")
                    || lower.contains("huion")
                    || lower.contains("kamvas")
                    || lower.contains("xp-pen")
                    || lower.contains("xppen")
                    || lower.contains("gaomon")
                    || lower.contains("ugee")
                    || lower.contains("pen tablet")
                    || lower.contains("tablet monitor")
                    || lower.contains("stylus")
                    || (lower.contains("pen") && lower.contains("tablet"))
                {
                    let name = line.strip_prefix("N: Name=").unwrap_or(line).trim_matches('"');
                    return Some(name.to_string());
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir("/sys/class/input") {
        for entry in entries.flatten() {
            let name_path = entry.path().join("device/name");
            if let Ok(name) = std::fs::read_to_string(name_path) {
                let lower = name.to_ascii_lowercase();
                if lower.contains("wacom")
                    || lower.contains("huion")
                    || lower.contains("kamvas")
                    || lower.contains("xp-pen")
                    || lower.contains("xppen")
                    || lower.contains("gaomon")
                    || lower.contains("ugee")
                    || lower.contains("pen tablet")
                    || lower.contains("tablet monitor")
                    || lower.contains("stylus")
                {
                    return Some(name.trim().to_string());
                }
            }
        }
    }
    None
}

fn main() {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut link_launch = false;
    let mut auto = app::AutoRun::default();
    #[cfg(target_os = "linux")]
    let mut backend_choice = BackendChoice::Auto;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" | "-V" => {
                println!("oxybrush {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: oxybrush [PROJECT.oxb|MESH.obj|MESH.stl]... [--layout standard|compact|touch|workstation|focus|workspaces] [--backend x11|wayland] [--x11] [--set KEY=VALUE]... [--profile-navigation] [--screenshot OUT.png] [--demo] [--open-keymap [mmb|right-drag|pen]] [--link MANIFEST]\n\nPROJECT.oxb opens the project (a .oxylink.json next to it marks a document from OxyCharacter, which File > Send back to OxyCharacter returns to); a mesh file is imported\n--backend selects windowing backend on Linux (x11 or wayland)\n--x11 shortcut for --backend x11 (fallback for compositors without tablet-v2)\n--set changes a setting for this start, e.g. --set shelf=bottom (keys as in settings.txt)\n--profile-navigation includes dense navigation timings in Help > Copy performance report\n--open-keymap opens Settings > Keymap (add mmb for the middle-mouse preset)\n--link opens an *.oxylink.json link manifest in the running OxyBrush window, or starts one"
                );
                return;
            }
            "--backend" => {
                let v = args.next().unwrap_or_default();
                #[cfg(target_os = "linux")]
                {
                    match v.to_ascii_lowercase().as_str() {
                        "x11" => backend_choice = BackendChoice::X11,
                        "wayland" => backend_choice = BackendChoice::Wayland,
                        _ => {
                            eprintln!("unknown backend {v:?}: use x11 or wayland");
                            return;
                        }
                    }
                }
            }
            "--x11" => {
                #[cfg(target_os = "linux")]
                {
                    backend_choice = BackendChoice::X11;
                }
            }
            "--screenshot" => auto.screenshot = args.next().map(PathBuf::from),
            "--demo" => auto.demo = true,
            "--profile-navigation" => auto.profile_navigation = true,
            "--link" => {
                if let Some(p) = args.next().map(PathBuf::from) {
                    link_launch = true;
                    files.push(p);
                }
            }
            "--set" => auto.overrides.extend(args.next()),
            "--open-keymap" => {
                auto.open_keymap = Some(match args.peek().map(String::as_str) {
                    Some("mmb") => {
                        args.next();
                        keymap::Preset::MmbOrbit
                    }
                    Some("right-drag" | "zbrush") => {
                        args.next();
                        keymap::Preset::RightDrag
                    }
                    Some("oxybrush") => {
                        args.next();
                        keymap::Preset::OxyBrush
                    }
                    Some("pen") => {
                        args.next();
                        keymap::Preset::Pen
                    }
                    _ => keymap::Preset::OxyBrush,
                });
            }
            "--layout" => {
                let v = args.next().unwrap_or_default();
                match settings::UiLayout::ALL.into_iter().find(|l| format!("{l:?}").eq_ignore_ascii_case(&v)) {
                    Some(l) => auto.layout = Some(l),
                    None => {
                        eprintln!(
                            "unknown layout {v:?}: use standard, compact, touch, workstation, focus or workspaces"
                        );
                        return;
                    }
                }
            }
            _ => files.push(PathBuf::from(a)),
        }
    }

    #[cfg(target_os = "linux")]
    if backend_choice == BackendChoice::Auto
        && let Ok(env_b) = std::env::var("OXY_BACKEND")
    {
        match env_b.to_ascii_lowercase().as_str() {
            "x11" => backend_choice = BackendChoice::X11,
            "wayland" => backend_choice = BackendChoice::Wayland,
            _ => {}
        }
    }

    // Read the listener preference before taking the receiver lock or
    // forwarding an explicit --link launch. Reuse the settings in App.
    let settings_path = if auto.screenshot.is_none() { settings::Settings::default_path() } else { None };
    // Seed Beta from existing preferences once. The public app can
    // rewrite its settings without dropping Beta's workspace layout.
    let loaded = settings_path.as_deref().and_then(|path| {
        settings::Settings::load(path).or_else(|| settings::Settings::load(&path.with_file_name("settings.txt")))
    });
    let registration = if auto.screenshot.is_none() && !auto.demo && loaded.as_ref().is_none_or(|s| s.bridge_listen) {
        let outgoing = (link_launch && files.len() == 1 && bridge::is_manifest(&files[0])).then(|| files[0].as_path());
        bridge::Inbox::register(outgoing)
    } else {
        Ok(bridge::Registration::OtherWindow)
    };
    if matches!(registration, Ok(bridge::Registration::Forwarded)) {
        return;
    }
    let log_path = support::init_logging();
    let bridge_inbox = match registration {
        Ok(bridge::Registration::Receiver(inbox)) => Some(inbox),
        Ok(_) => None,
        Err(error) => {
            log::warn!("bridge inbox unavailable: {error}");
            None
        }
    };
    // Finder shows `.oxb` projects with OxyBrush's icon only once macOS has
    // registered the app; not in automated runs.
    #[cfg(target_os = "macos")]
    if auto.screenshot.is_none() {
        support::register_document_types();
    }

    let mut builder = winit::event_loop::EventLoop::builder();
    // OxyBrush puts its own menus in the macOS menu bar (RFC 0028).
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_default_menu(false);
    }

    #[cfg(target_os = "linux")]
    {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;

        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let has_x11 = std::env::var_os("DISPLAY").is_some();

        let choice = match backend_choice {
            BackendChoice::X11 => BackendChoice::X11,
            BackendChoice::Wayland => BackendChoice::Wayland,
            BackendChoice::Auto => {
                if has_wayland && has_x11 {
                    if let Some(tablet_name) = detect_linux_tablet() {
                        if winit::platform::wayland::tablet_v2_available() {
                            log::info!("Detected {tablet_name}, using native Wayland tablet input");
                            BackendChoice::Wayland
                        } else {
                            log::info!("Detected {tablet_name} without Wayland tablet-v2, using X11/XWayland");
                            BackendChoice::X11
                        }
                    } else {
                        BackendChoice::Auto
                    }
                } else {
                    BackendChoice::Auto
                }
            }
        };

        match choice {
            BackendChoice::X11 => {
                if has_x11 {
                    log::info!("Configuring event loop for X11 backend");
                    builder.with_x11();
                } else {
                    log::warn!("X11 backend requested, but DISPLAY is not set; proceeding with default");
                }
            }
            BackendChoice::Wayland => {
                if has_wayland {
                    log::info!("Configuring event loop for Wayland backend");
                    builder.with_wayland();
                } else {
                    log::warn!("Wayland backend requested, but WAYLAND_DISPLAY is not set; proceeding with default");
                }
            }
            BackendChoice::Auto => {}
        }
    }

    let event_loop = match builder.build() {
        Ok(e) => e,
        Err(e) => {
            log::error!("could not create event loop: {e}");
            std::process::exit(1);
        }
    };
    if (auto.screenshot.is_some() || auto.demo) && files.len() > 1 {
        files.truncate(1);
    }
    let mut app = app::App::new(files, auto, log_path, loaded);
    app.set_event_proxy(event_loop.create_proxy());
    app.bridge_inbox = bridge_inbox;
    if let Err(e) = event_loop.run_app(&mut app) {
        log::error!("event loop failed: {e}");
        std::process::exit(1);
    }
}
