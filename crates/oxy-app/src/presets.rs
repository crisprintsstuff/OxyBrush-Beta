//! The user's brush preset library: one `.oxbrush` file per preset in the
//! per-user data folder (`…/oxybrush/brushes`, or `%LOCALAPPDATA%\OxyBrush\
//! brushes` on Windows). Writes are atomic (temp file + rename).

use glam::Vec3;
use oxy_sculpt::preset::EXTENSION;
use oxy_sculpt::vdm::VdmMap;
use oxy_sculpt::{BrushKind, BrushPreset};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const VDM_HEADER: &[u8] = b"OXYVDM1\n";
const MAX_SETTINGS_BYTES: usize = 64 * 1024;

pub fn library_dir() -> Option<PathBuf> {
    let app = if cfg!(windows) { "OxyBrush" } else { "oxybrush" };
    Some(dirs::data_local_dir()?.join(app).join("brushes"))
}

/// A file name for a preset name: letters, digits, spaces, `-` and `_` kept.
pub fn file_name(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
    let clean = clean.trim();
    let clean = if clean.is_empty() { "brush" } else { clean };
    format!("{}.{EXTENSION}", clean.chars().take(80).collect::<String>())
}

/// All presets in `dir`, sorted by name. Unreadable files are skipped.
pub fn load_all(dir: &Path) -> Vec<BrushPreset> {
    let mut out: Vec<BrushPreset> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == EXTENSION))
        .filter_map(|e| read_file(&e.path()).ok())
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// Write a preset atomically. VDM files add a binary payload so the signed
/// vectors retain full precision without a separate EXR.
pub fn write_file(preset: &BrushPreset, path: &Path) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{EXTENSION}.{}.{id}.tmp", std::process::id()));
    let file = File::create_new(&tmp)?;
    let result = write_preset(preset, BufWriter::new(file)).and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn write_preset(preset: &BrushPreset, mut file: impl Write) -> io::Result<()> {
    let text = preset.to_text();
    if text.len() > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Brush settings exceed 64 KiB"));
    }
    if let Some(map) = &preset.vdm {
        let size = map.size();
        if preset.kind != BrushKind::Draw || size.into_iter().any(|n| !(2..=crate::vdm_import::MAX_SIDE).contains(&n)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid VDM brush or image dimensions"));
        }
        file.write_all(VDM_HEADER)?;
        for value in [text.len() as u32, size[0], size[1]] {
            file.write_all(&value.to_le_bytes())?;
        }
        file.write_all(text.as_bytes())?;
        for vector in map.vectors() {
            for value in vector.to_array() {
                file.write_all(&value.to_le_bytes())?;
            }
        }
    } else {
        file.write_all(text.as_bytes())?;
    }
    file.flush()
}

/// Save into the library, replacing a preset of the same name.
pub fn save(dir: &Path, preset: &BrushPreset) -> std::io::Result<PathBuf> {
    let path = dir.join(file_name(&preset.name));
    write_file(preset, &path)?;
    Ok(path)
}

/// Remove a preset from the library (by name).
pub fn delete(dir: &Path, name: &str) -> std::io::Result<()> {
    std::fs::remove_file(dir.join(file_name(name)))
}

/// Rename a preset file; fails if the new name already exists on disk.
pub fn rename(dir: &Path, old: &str, new: &str) -> std::io::Result<()> {
    let from = dir.join(file_name(old));
    let to = dir.join(file_name(new));
    if to.exists() && to != from {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a preset with that name already exists"));
    }
    let mut preset = read_file(&from).map_err(std::io::Error::other)?;
    preset.name = new.to_string();
    write_file(&preset, &to)?;
    if to != from {
        let _ = std::fs::remove_file(from);
    }
    Ok(())
}

/// Read a preset file chosen by the user (`.oxbrush`).
pub fn read_file(path: &Path) -> Result<BrushPreset, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut input = BufReader::new(file);
    if input.fill_buf().map_err(|e| e.to_string())?.starts_with(VDM_HEADER) {
        input.consume(VDM_HEADER.len());
        return read_vdm(input, size);
    }
    let mut text = String::new();
    input.take(MAX_SETTINGS_BYTES as u64 + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() > MAX_SETTINGS_BYTES {
        return Err("Brush settings exceed 64 KiB".into());
    }
    BrushPreset::from_text(&text)
}

fn read_vdm(mut input: impl Read, file_bytes: u64) -> Result<BrushPreset, String> {
    let mut word = || {
        let mut bytes = [0; 4];
        input.read_exact(&mut bytes).map(|()| u32::from_le_bytes(bytes)).map_err(|e| e.to_string())
    };
    let text_bytes = word()? as usize;
    let size = [word()?, word()?];
    if text_bytes > MAX_SETTINGS_BYTES || size.into_iter().any(|n| !(2..=crate::vdm_import::MAX_SIDE).contains(&n)) {
        return Err("Invalid VDM preset dimensions or settings length".into());
    }
    let count = (size[0] * size[1]) as usize;
    if file_bytes != (VDM_HEADER.len() + 12 + text_bytes + count * 12) as u64 {
        return Err("VDM preset length does not match its header".into());
    }
    let mut text = vec![0; text_bytes];
    input.read_exact(&mut text).map_err(|e| e.to_string())?;
    let mut preset = BrushPreset::from_text(std::str::from_utf8(&text).map_err(|e| e.to_string())?)?;
    if preset.kind != BrushKind::Draw {
        return Err("VDM presets must use Draw".into());
    }
    let mut vectors = Vec::with_capacity(count);
    let mut pixel = [0; 12];
    for _ in 0..count {
        input.read_exact(&mut pixel).map_err(|e| e.to_string())?;
        let components = pixel.as_chunks::<4>().0;
        vectors.push(Vec3::new(
            f32::from_le_bytes(components[0]),
            f32::from_le_bytes(components[1]),
            f32::from_le_bytes(components[2]),
        ));
    }
    let map = VdmMap::new(size, vectors).ok_or("VDM displacement values must be finite")?;
    preset.vdm = Some(map.into());
    preset.stroke_mode = crate::editor::StrokeMode::VdmStamp.key().into();
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdm_preset_is_self_contained_and_rejects_truncated_or_invalid_vectors() {
        let mut preset = BrushPreset::new("Signed stamp", BrushKind::Draw);
        preset.stroke_mode = "vdm-stamp".into();
        let vector = Vec3::new(-1.5, 0.25, 11.0);
        preset.vdm = Some(VdmMap::new([2, 3], vec![vector; 6]).unwrap().into());
        let mut bytes = Vec::new();
        write_preset(&preset, &mut bytes).unwrap();
        let read = |data: &[u8]| read_vdm(&data[VDM_HEADER.len()..], data.len() as u64);
        assert_eq!(read(&bytes).unwrap(), preset);
        assert!(read(&bytes[..bytes.len() - 1]).unwrap_err().contains("length"));
        let last = bytes.len() - 4;
        bytes[last..].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(read(&bytes).unwrap_err().contains("finite"));
    }

    #[test]
    fn library_save_load_replace_delete() {
        let dir = std::env::temp_dir().join(format!("oxy-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_all(&dir).is_empty(), "missing folder = empty library");
        let mut a = BrushPreset::new("Zeta clay", BrushKind::Clay);
        let b = BrushPreset::new("alpha/../../escape", BrushKind::Draw);
        save(&dir, &a).unwrap();
        let path_b = save(&dir, &b).unwrap();
        assert_eq!(path_b.parent().unwrap(), dir, "names can't leave the library folder");
        a.strength = 0.9;
        save(&dir, &a).unwrap(); // replaces
        std::fs::write(dir.join("junk.oxbrush"), "not a preset").unwrap();
        let all = load_all(&dir);
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["alpha/../../escape", "Zeta clay"]);
        assert_eq!(all[1].strength, 0.9);
        assert_eq!(read_file(&path_b).unwrap(), b);
        delete(&dir, "Zeta clay").unwrap();
        assert_eq!(load_all(&dir).len(), 1);
        assert!(!dir.join("Zeta clay.oxbrush.tmp").exists());
        rename(&dir, "alpha/../../escape", "Safe name").unwrap();
        let all = load_all(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Safe name");
        assert!(!dir.join(file_name("alpha/../../escape")).exists());
        std::fs::remove_dir_all(dir).ok();
    }
}
