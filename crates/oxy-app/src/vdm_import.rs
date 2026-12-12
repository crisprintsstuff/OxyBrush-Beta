//! Import signed displacement vectors without applying a color transform.

use image::{DynamicImage, ImageDecoder, codecs::openexr::OpenExrDecoder};
use oxy_sculpt::vdm::VdmMap;
use std::io::{BufRead, BufReader, Seek};
use std::path::Path;

pub(crate) use oxy_sculpt::vdm::MAX_VDM_SIDE as MAX_SIDE;
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug)]
pub struct Loaded {
    pub name: String,
    pub map: std::sync::Arc<VdmMap>,
}

pub fn load(path: &Path) -> Result<Loaded, String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    if file.metadata().map_err(|err| err.to_string())?.len() > MAX_FILE_BYTES {
        return Err("File is larger than 128 MiB".into());
    }
    let map = decode(BufReader::new(file))?;
    let name = path.file_name().map_or_else(|| "VDM".into(), |name| name.to_string_lossy().into_owned());
    Ok(Loaded { name, map: map.into() })
}

fn decode(input: impl BufRead + Seek) -> Result<VdmMap, String> {
    let decoder = OpenExrDecoder::with_alpha_preference(input, Some(false)).map_err(|err| err.to_string())?;
    let (width, height) = decoder.dimensions();
    if !(2..=MAX_SIDE).contains(&width) || !(2..=MAX_SIDE).contains(&height) {
        return Err("EXR dimensions must be between 2 and 2048 pixels per axis".into());
    }
    let DynamicImage::ImageRgb32F(image) = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())? else {
        return Err("Expected floating-point RGB displacement channels".into());
    };
    let pixels = image.into_raw();
    let vectors = pixels.as_chunks::<3>().0.iter().copied().map(glam::Vec3::from_array).collect();
    VdmMap::new([width, height], vectors).ok_or_else(|| "EXR displacement values must be finite".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use image::{ExtendedColorType, ImageEncoder, codecs::openexr::OpenExrEncoder};
    use oxy_sculpt::{BrushSettings, Falloff, Stroke, StrokeSample, Symmetry};
    use std::io::Cursor;

    fn exr(rgb: [f32; 3], width: u32) -> Cursor<Vec<u8>> {
        let mut file = Cursor::new(Vec::new());
        let bytes: Vec<_> = rgb.into_iter().flat_map(f32::to_ne_bytes).cycle().take(width as usize * 24).collect();
        OpenExrEncoder::new(&mut file).write_image(&bytes, width, 2, ExtendedColorType::Rgb32F).unwrap();
        file.set_position(0);
        file
    }

    #[test]
    fn floating_point_exr_stamps_signed_rgb_without_color_conversion() {
        let map = decode(exr([-0.75, 0.25, 1.5], 2)).unwrap();
        let mut mesh = oxy_mesh::primitives::plane(10, 2.0);
        let center = mesh.positions.iter().position(|p| p.length_squared() < 1e-8).unwrap();
        let settings = BrushSettings { radius: 0.5, strength: 1.0, falloff: Falloff::Constant, ..Default::default() };
        let stroke = Stroke::new(settings, Symmetry::default(), false);
        let sample = StrokeSample { position: Vec3::ZERO, normal: Vec3::Y, pressure: 1.0 };
        stroke.stamp_vdm(&mut mesh, sample, &map, Vec3::NEG_Z, 0.0, &mut |_, _| {});
        assert!(mesh.positions[center].abs_diff_eq(Vec3::new(-0.375, 0.75, -0.125), 1e-6));
    }

    #[test]
    fn rejects_nonfinite_values_oversized_images_and_other_formats() {
        assert!(decode(exr([f32::NAN, 0.0, 0.0], 2)).is_err());
        assert!(decode(exr([0.0; 3], MAX_SIDE + 1)).unwrap_err().contains("dimensions"));
        assert!(decode(Cursor::new(b"not an exr")).is_err());
    }
}
