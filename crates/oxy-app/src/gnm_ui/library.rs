//! Official, user-installed v4.0 archives. Only the browser opens download URLs.
use super::{Editor, Request, photo};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asset {
    Head,
    OpenXr,
    Body,
    Prediction,
}

impl Asset {
    const ALL: [Self; 4] = [Self::Head, Self::OpenXr, Self::Body, Self::Prediction];
    fn spec(self) -> (&'static str, u64, &'static str) {
        match self {
            Self::Head => ("gnm_head.npz", 53838789, photo::HEAD),
            Self::OpenXr => {
                ("gnm_openxr_head.npz", 33613623, "92b12b276fa9612c529ff58ff68847691ba31ec3551f498f8f7e32a5dc544229")
            }
            Self::Body => {
                ("gnm_body.npz", 78725750, "262c7a3ff1a3b28926b3b251324a58c465eace7a8d1950c9da28f41db3556353")
            }
            Self::Prediction => {
                ("model.tflite", 1872660656, "6ad55f8ce0404940b7ac1da758ec7a663f7b433de20f6d3146c41506ddf7e877")
            }
        }
    }

    pub(crate) fn filter(self) -> &'static str {
        if self == Self::Prediction { "tflite" } else { "npz" }
    }

    pub(crate) fn install(self, source: &Path) -> Result<String, String> {
        let dir = photo::directory().ok_or("No local OxyForm folder available.")?;
        let (name, size, digest) = self.spec();
        copy_verified(source, &dir.join(name), size, digest).map_err(|e| format!("Could not install {name}. {e}"))?;
        Ok(format!("Verified and installed {name}."))
    }
}

fn copy_verified(source: &Path, target: &Path, size: u64, expected: &str) -> io::Result<()> {
    let mut input = fs::File::open(source)?;
    if input.metadata()?.len() != size {
        return Err(io::Error::other("Wrong file size. Check the template and download."));
    }
    fs::create_dir_all(target.parent().unwrap())?;
    oxy_io::write_atomic_with(target, |out| {
        let mut sum = Sha256::new();
        let mut buf = vec![0; 128 * 1024];
        let mut left = size;
        while left != 0 {
            let n = left.min(buf.len() as u64) as usize;
            input.read_exact(&mut buf[..n])?;
            sum.update(&buf[..n]);
            out.write_all(&buf[..n])?;
            left -= n as u64;
        }
        if input.read(&mut buf[..1])? != 0 || format!("{:x}", sum.finalize()) != expected {
            return Err(io::Error::other("Checksum mismatch. Use the original Google v4.0 file."));
        }
        Ok(())
    })
}

fn key() -> egui::Id {
    egui::Id::unique("OxyForm installed archives")
}
pub(crate) fn refresh(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<[bool; 4]>(key()));
}

pub(super) fn show(ui: &mut egui::Ui, ed: &mut Editor) {
    ui.collapsing("Template manager", |ui| {
        let Some(dir) = photo::directory() else {
            ui.label("No local OxyForm folder available.");
            return;
        };
        ui.label("Download in your browser, then install the downloaded file. Photo prediction needs Head and GMR.");
        let key = key();
        let read = || Asset::ALL.map(|asset| dir.join(asset.spec().0).is_file());
        let present = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(key, read));
        for (asset, exists) in Asset::ALL.into_iter().zip(present) {
            let (name, size, _) = asset.spec();
            let repo = if asset == Asset::Prediction {
                "gmr-v4/resolve/main/v4_0/tflite/gmr_head"
            } else {
                "gnm-v4/resolve/main/v4_0"
            };
            ui.push_id(name, |ui| {
                let label = if asset == Asset::Prediction { "GMR Head" } else { name };
                ui.label(format!("{label} · {:.0} MB", size as f64 / 1e6));
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to("Download", format!("https://huggingface.co/google/{repo}/{name}?download=true"));
                    if ui.button(if exists { "Reinstall…" } else { "Install…" }).clicked() {
                        ed.request_gnm = Some(Request::Install(asset));
                    }
                    if exists && asset != Asset::Prediction && ui.button("Open").clicked() {
                        super::start(ed, dir.join(name));
                    } else if exists && asset == Asset::Prediction {
                        ui.label("Installed");
                    }
                });
            });
        }
        if ui.button("Refresh").clicked() {
            ui.data_mut(|data| data.remove::<[bool; 4]>(key));
        }
        ui.weak(dir.display().to_string());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gnm_install_checks_exact_contents_before_replacing_a_template() {
        let dir = std::env::temp_dir().join(format!("oxyform-install-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("download");
        let dst = dir.join("installed");
        fs::write(&dst, b"old").unwrap();
        fs::write(&src, b"new").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"new"));
        assert!(copy_verified(&src, &dst, 4, &hash).is_err());
        assert!(copy_verified(&src, &dst, 3, "bad").is_err());
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        copy_verified(&src, &dst, 3, &hash).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
