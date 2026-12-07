//! Shape local OpenType text and convert its visible outlines to solid geometry.
use crate::{
    Error,
    svg::{self, StrokeAlignment},
};
use glam::Vec2;
use oxy_mesh::Mesh;
use std::{io::Read, path::Path};
use ttf_parser::{Face, GlyphId, OutlineBuilder};
use usvg::tiny_skia_path::{Path as VectorPath, PathBuilder, Transform};

pub const MAX_TEXT_BYTES: usize = 4096;
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;
const CURVE_SAMPLES: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Baseline {
    #[default]
    Straight,
    Circle {
        sweep_degrees: f32,
    },
    Curve {
        left_height: f32,
        right_height: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub width_em: f32,
    pub alignment: StrokeAlignment,
}

impl Default for Outline {
    fn default() -> Self {
        Self { width_em: 0.06, alignment: StrokeAlignment::Centered }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    pub alignment: Alignment,
    /// Extra spacing between shaped clusters, in ems.
    pub spacing: f32,
    pub baseline: Baseline,
    pub outline: Option<Outline>,
}

pub fn read_text(path: &Path) -> Result<String, Error> {
    let mut text = String::new();
    std::fs::File::open(path)?.take(MAX_TEXT_BYTES as u64 + 1).read_to_string(&mut text)?;
    validate_text(&text)?;
    Ok(text)
}

pub fn read_font(path: &Path) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes)?;
    font_face(&bytes)?;
    Ok(bytes)
}

fn validate_text(text: &str) -> Result<(), Error> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(Error::Format("Text exceeds the 4 KiB limit".into()));
    }
    Ok(())
}

fn font_face(font: &[u8]) -> Result<Face<'_>, Error> {
    if font.len() as u64 > MAX_FONT_BYTES {
        return Err(Error::Format("Font exceeds the 32 MiB limit".into()));
    }
    Face::parse(font, 0).map_err(|error| Error::Format(format!("Could not read OpenType font: {error}")))
}

struct GlyphOutline(PathBuilder);

impl OutlineBuilder for GlyphOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }

    fn close(&mut self) {
        self.0.close();
    }
}

pub(crate) enum Track {
    Straight,
    Circle(f32),
    Curve(Vec<(f32, Vec2)>),
}

impl Track {
    pub(crate) fn new(baseline: Baseline, width: f32) -> Result<Self, Error> {
        match baseline {
            Baseline::Straight => Ok(Self::Straight),
            Baseline::Circle { sweep_degrees } if (15.0..=330.0).contains(&sweep_degrees) => {
                Ok(Self::Circle(width / sweep_degrees.to_radians()))
            }
            Baseline::Curve { left_height, right_height }
                if (-1.0..=1.0).contains(&left_height) && (-1.0..=1.0).contains(&right_height) =>
            {
                let mut distance = 0.0;
                let mut previous = Vec2::new(-0.5, 0.0);
                let mut samples = Vec::with_capacity(CURVE_SAMPLES + 1);
                for step in 0..=CURVE_SAMPLES {
                    let t = step as f32 / CURVE_SAMPLES as f32;
                    let u = 1.0 - t;
                    let point = Vec2::new(t - 0.5, 3.0 * t * u * (u * left_height + t * right_height));
                    distance += point.distance(previous);
                    samples.push((distance, point));
                    previous = point;
                }
                let scale = width / distance;
                for (s, point) in &mut samples {
                    *s *= scale;
                    *point *= scale;
                }
                Ok(Self::Curve(samples))
            }
            _ => Err(Error::Format("Invalid text baseline".into())),
        }
    }

    pub(crate) fn sample(&self, distance: f32, width: f32) -> (Vec2, Vec2) {
        match self {
            Self::Straight => (Vec2::new(distance - width * 0.5, 0.0), Vec2::X),
            Self::Circle(radius) => {
                let angle = (distance - width * 0.5) / radius;
                let (sin, cos) = angle.sin_cos();
                (Vec2::new(radius * sin, radius * (cos - 1.0)), Vec2::new(cos, -sin))
            }
            Self::Curve(samples) => {
                let next = samples.partition_point(|(s, _)| *s < distance).clamp(1, samples.len() - 1);
                let (a, start) = samples[next - 1];
                let (b, end) = samples[next];
                (start.lerp(end, (distance - a) / (b - a)), (end - start).normalize())
            }
        }
    }
}

/// Build the draft in the same normalized XY frame and Z range as SVG.
pub fn extrude(text: &str, font: &[u8], layout: Layout) -> Result<Mesh, Error> {
    if layout.outline.is_some_and(|style| !(0.001..=1.0).contains(&style.width_em)) {
        return Err(Error::Format("Text stroke width must be between 0.001 and 1 em".into()));
    }
    let (paths, _, em) = outlines(text, font, layout)?;
    svg::font_paths(&paths, layout.outline.map(|style| (em * style.width_em, style.alignment)))
}

fn outlines(text: &str, font: &[u8], layout: Layout) -> Result<(Vec<VectorPath>, f32, f32), Error> {
    validate_text(text)?;
    if !(-0.25..=2.0).contains(&layout.spacing) {
        return Err(Error::Format("Invalid letter spacing".into()));
    }
    let face = font_face(font)?;
    let font = harfrust::FontRef::new(font).map_err(|error| Error::Format(error.to_string()))?;
    let shaper_data = harfrust::ShaperData::new(&font);
    let shaper = shaper_data.shaper(&font).build();
    let em = f32::from(face.units_per_em());
    let gap = layout.spacing * em;
    let line_height = f32::from(face.height()) + f32::from(face.line_gap());
    let mut lines = Vec::new();
    let mut width = 0.0_f32;
    for line in text.lines() {
        let mut buffer = harfrust::UnicodeBuffer::new();
        buffer.push_str(line);
        buffer.guess_segment_properties();
        let shaped = shaper.shape(buffer, harfrust::ShapeOptions::new());
        let mut glyphs = Vec::new();
        let mut pen_x = 0.0_f32;
        let mut pen_y = 0.0_f32;
        let mut previous = None;
        let mut pivot = 0.0;
        for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            if info.glyph_id == 0 {
                let ch = line.get(info.cluster as usize..).and_then(|tail| tail.chars().next());
                let glyph = ch.map_or_else(|| "the requested glyph".into(), |ch| format!("{ch:?}"));
                return Err(Error::Format(format!("The selected font does not contain {glyph}")));
            }
            if previous != Some(info.cluster) {
                if previous.is_some() {
                    pen_x += gap;
                }
                // A combining mark uses the same tangent as its base glyph.
                pivot = pen_x + pos.x_advance as f32 * 0.5;
                previous = Some(info.cluster);
            }
            glyphs.push((
                GlyphId(info.glyph_id as u16),
                Vec2::new(pen_x + pos.x_offset as f32, pen_y + pos.y_offset as f32),
                pivot,
            ));
            pen_x += pos.x_advance as f32;
            pen_y += pos.y_advance as f32;
        }
        width = width.max(pen_x);
        lines.push((pen_x, glyphs));
    }

    let track = Track::new(layout.baseline, width.max(em * 0.25))?;
    let mut paths = Vec::new();
    for (row, (line_width, glyphs)) in lines.into_iter().enumerate() {
        let shift = match layout.alignment {
            Alignment::Left => 0.0,
            Alignment::Center => (width - line_width) * 0.5,
            Alignment::Right => width - line_width,
        };
        for (glyph, offset, pivot) in glyphs {
            let mut outline = GlyphOutline(PathBuilder::new());
            if face.outline_glyph(glyph, &mut outline).is_none() {
                continue;
            }
            let (origin, tangent) = track.sample(shift + pivot, width.max(em * 0.25));
            let normal = tangent.perp();
            let origin = origin + (offset.x - pivot) * tangent + (offset.y - row as f32 * line_height) * normal;
            let transform = Transform::from_row(tangent.x, tangent.y, normal.x, normal.y, origin.x, origin.y);
            if let Some(path) = outline.0.finish().and_then(|path| path.transform(transform)) {
                paths.push(path);
            }
        }
    }
    Ok((paths, width, em))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../../oxy-app/assets/fonts/Inter-Regular.ttf");

    #[test]
    fn shapes_and_caps_text_with_open_counters() {
        let mesh = extrude("AOB", FONT, Layout::default()).unwrap();
        assert!(!oxy_mesh::topo::inspect_import(&mesh).has_findings());
        // Three disconnected glyphs and four counters yield Euler characteristic -2.
        let vertices = mesh.positions.len() as isize;
        let triangles = mesh.triangles.len() as isize;
        assert_eq!(vertices - triangles / 2, -2);
        let (_, kerned, _) = outlines("AV", FONT, Layout::default()).unwrap();
        let (_, a, _) = outlines("A", FONT, Layout::default()).unwrap();
        let (_, v, _) = outlines("V", FONT, Layout::default()).unwrap();
        assert!(kerned < a + v);
    }

    #[test]
    fn arc_and_curve_change_the_text_outline() {
        let flat = extrude("A B O", FONT, Layout::default()).unwrap();
        for baseline in
            [Baseline::Circle { sweep_degrees: 80.0 }, Baseline::Curve { left_height: 0.2, right_height: -0.3 }]
        {
            let mesh = extrude("A B O", FONT, Layout { baseline, ..Layout::default() }).unwrap();
            assert_ne!(mesh.positions, flat.positions);
            assert!(!oxy_mesh::topo::inspect_import(&mesh).has_findings());
        }
    }

    #[test]
    fn outlined_text_bands_follow_the_selected_alignment() {
        let fill = extrude("O", FONT, Layout::default()).unwrap();
        let mut spans = Vec::new();
        for alignment in [StrokeAlignment::Inside, StrokeAlignment::Centered, StrokeAlignment::Outside] {
            let layout = Layout { outline: Some(Outline { width_em: 0.03, alignment }), ..Layout::default() };
            let mesh = extrude("O", FONT, layout).unwrap();
            assert!(!oxy_mesh::topo::inspect_import(&mesh).has_findings());
            assert!(mesh.signed_volume() < fill.signed_volume());
            spans.push(mesh.bounds().extent().max_element());
        }
        assert!(spans[0] < spans[1] && spans[1] < spans[2], "{spans:?}");
    }

    #[test]
    fn invalid_text_and_fonts_are_rejected() {
        assert!(extrude(" ", FONT, Layout::default()).is_err());
        assert!(extrude("ABC", b"invalid", Layout::default()).is_err());
        assert!(extrude("\u{1f984}", FONT, Layout::default()).is_err());
    }
}
