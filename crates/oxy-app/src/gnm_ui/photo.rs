//! Isolate the optional local LiteRT runtime from the editor and document.
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

pub(super) const HEAD: &str = "89bfb586614cf9baf7afbbe552877d6e96ea9d1877117fb8d01ebca0b0a2fc44";

pub(super) fn directory() -> Option<PathBuf> {
    std::env::var_os("OXYFORM_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::plugins::app_data_dir().map(|p| p.join("OxyForm")))
}

fn decode(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() != (253 + 383) * 4 {
        return Err("Incomplete GMR Head prediction.".into());
    }
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| {
            let v = f32::from_le_bytes(b);
            if !v.is_finite() {
                return Err("Invalid GMR Head coefficient.".into());
            }
            Ok(v.clamp(-3., 3.))
        })
        .collect()
}

pub(super) fn predict(root: &Path, image: &Path, archive: [u8; 32]) -> Result<Vec<f32>, String> {
    if archive.iter().map(|b| format!("{b:02x}")).collect::<String>() != HEAD {
        return Err("Photo prediction requires the original Google v4.0 gnm_head.npz.".into());
    }
    static RUNNING: Mutex<()> = Mutex::new(());
    let _guard = RUNNING.try_lock().map_err(|_| "Another local photo prediction is finishing.")?;
    let model = root.join("model.tflite");
    if !model.is_file() {
        return Err("Install Google GMR Head v4.0 model.tflite first.".into());
    }
    let python = crate::plugins::find_python().ok_or("Set OXYBRUSH_PYTHON to your Python 3.12 interpreter.")?;
    let mut cmd = Command::new(python);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let result = cmd
        .args(["-I", "-c", include_str!("../../../../python/oxyform_head.py")])
        .arg(model)
        .arg(image)
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        let message = String::from_utf8_lossy(&result.stderr);
        return Err(message
            .lines()
            .last()
            .unwrap_or("Local GMR process stopped. Check available memory.")
            .chars()
            .take(200)
            .collect());
    }
    decode(&result.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gnm_prediction_checks_size_finiteness_and_bounds() {
        let mut data = vec![0; 636 * 4];
        assert!(decode(&data[1..]).is_err());
        data[0..4].copy_from_slice(&4f32.to_le_bytes());
        data[253 * 4..254 * 4].copy_from_slice(&(-2f32).to_le_bytes());
        let w = decode(&data).unwrap();
        assert_eq!((w[0], w[253]), (3., -2.));
        data[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode(&data).is_err());
    }
}
