//! Save a starter draft as a native OxyCharacter document. The desktop chooses
//! what to open locally, with no process access exposed to WebAssembly.

use oxy_plugin::{Manifest, ParamKind, Plugin};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

const TEMPLATE: &str = include_str!("../../../examples/plugins/oxycharacter/Starter.oxyc");

/// The official starter catalog uses a pinned OxyCharacter base. Keep
/// older packages and other plug-ins on their declared workspace controls.
pub(crate) fn starter_params(key: &str, manifest: &Manifest) -> Option<usize> {
    if key != "oxycharacter" || manifest.name != "OxyCharacter" || manifest.version != "0.5.1" {
        return None;
    }
    let mut params = manifest.params.iter();
    if params.next()?.id != "height" || params.next()?.id != "offset" {
        return None;
    }
    params.position(|param| param.id == "rig").filter(|&count| count > 0).map(|count| count + 2)
}

pub(crate) fn project_bytes(plugin: &Plugin, end: usize) -> Vec<u8> {
    let mut project: serde_json::Value = serde_json::from_str(TEMPLATE).expect("pinned OxyCharacter starter document");
    // Height and offset in the original workspace are world placement
    // controls. The standalone editor receives the underlying body morphs.
    let params: serde_json::Map<_, _> = plugin.manifest.params[2..end]
        .iter()
        .zip(&plugin.params[2..end])
        .filter(|(param, _)| matches!(param.kind, ParamKind::Slider { .. }))
        .map(|(param, &value)| (param.id.clone(), serde_json::Value::from(value)))
        .collect();
    project["params"] = serde_json::Value::Object(params);
    serde_json::to_vec_pretty(&project).expect("OxyCharacter starter document serializes")
}

pub(crate) fn save_and_open(mut path: PathBuf, project: &[u8]) -> Result<(PathBuf, bool), String> {
    match path.extension().and_then(|ext| ext.to_str()) {
        None if path.extension().is_none() => {
            path.set_extension("oxyc");
        }
        Some(ext) if ext.eq_ignore_ascii_case("oxyc") => {}
        _ => return Err("Use the .oxyc extension for an OxyCharacter project".into()),
    }
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    oxy_io::write_atomic(&path, project).map_err(|error| error.to_string())?;
    let opened = match Command::new(character_program()).arg("--open").arg(&path).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    };
    Ok((path, opened))
}

fn character_program() -> OsString {
    if let Some(path) = std::env::var_os("OXYCHARACTER_BIN") {
        return path;
    }
    #[cfg(target_os = "windows")]
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        let path = PathBuf::from(dir).join("OxyCharacter").join("oxycharacter.exe");
        if path.is_file() {
            return path.into_os_string();
        }
    }
    #[cfg(target_os = "macos")]
    {
        let path = PathBuf::from("/Applications/OxyCharacter.app/Contents/MacOS/oxycharacter");
        if path.is_file() {
            return path.into_os_string();
        }
    }
    "oxycharacter".into()
}
