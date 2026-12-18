//! A stroke's recipe: what was drawn, so the stroke can be made again
//! (RFC 0025). Living strokes keep the change a stroke made to each point;
//! the recipe keeps its inputs, which don't depend on the mesh, so the
//! stroke can later be re-sculpted with other settings, along another path
//! or on another surface.
//!
//! [`Stroke`] is deterministic given its inputs, with one exception: the
//! dab budget widens spacing when dabs are slow, so how many dabs a sample
//! placed depends on the machine's speed at the time. The recipe therefore
//! records the plan each sample was applied with, and a replay uses that
//! instead of timing dabs.

use crate::{Alpha, AlphaStamp, Axis, BrushSettings, Stroke, StrokeSample, Symmetry, preset};
use glam::Vec3;
use oxy_mesh::Mesh;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct VdmStampRecipe {
    pub map: Arc<crate::vdm::VdmMap>,
    /// Camera up projected into the stamp frame at replay time.
    pub up: Vec3,
    pub angle: f32,
}

/// One input to a stroke, in the order they came.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RecipeEvent {
    /// A pointer sample, and the dab plan it was applied with: the
    /// `spacing` and `strength` scales and the most dabs it could place.
    Sample { sample: StrokeSample, spacing: f32, strength: f32, max_dabs: u32 },
    /// A stamp: one dab applied `repeats` times in place.
    Stamp { sample: StrokeSample, repeats: u32 },
    /// Size and strength multipliers for the samples that follow.
    Modulation { size: f32, strength: f32 },
}

/// Everything needed to make a stroke again.
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeRecipe {
    pub settings: BrushSettings,
    pub invert: bool,
    pub symmetry: Symmetry,
    /// The point symmetry mirrors and turns about.
    pub center: Vec3,
    /// Camera forward (zero when it wasn't given).
    pub view: Vec3,
    pub grab_through: bool,
    /// Paint brush color (sRGB).
    pub paint: Vec3,
    pub paint_jitter: crate::PaintJitter,
    pub paint_seed: u64,
    /// Seed for alpha rotate jitter (version 8+).
    pub rotate_jitter_seed: u64,
    /// Retain the old initial dab and edge filtering when replaying saved strokes.
    pub legacy_alpha: bool,
    pub alpha: Option<AlphaStamp>,
    pub vdm: Option<VdmStampRecipe>,
    pub events: Vec<RecipeEvent>,
}

/// How a saved recipe names its alpha.
#[derive(Debug, Clone, Copy)]
pub enum AlphaLookup<'a> {
    /// Recipe version 1: the name, the size, and a fingerprint of up to
    /// 4096 raw sample bits. Kept so a project saved by the first recipe
    /// build still finds a built-in alpha.
    Legacy { name: &'a str, size: u32, fingerprint: u64 },
    /// Recipe version 2: the size and a hash of every pixel quantized the
    /// way a project stores it. The name is not an identity.
    Content { size: u32, id: u64 },
}

impl AlphaLookup<'_> {
    /// Whether `alpha` is the one this lookup names.
    pub fn matches(&self, alpha: &Alpha) -> bool {
        match *self {
            AlphaLookup::Legacy { name, size, fingerprint } => {
                alpha.name == name && alpha.size == size && legacy_alpha_fingerprint(alpha) == fingerprint
            }
            AlphaLookup::Content { size, id } => alpha.size == size && alpha_fingerprint(alpha) == id,
        }
    }
}

/// Looks an alpha up from how the recipe named it.
pub type AlphaFinder<'a> = dyn Fn(AlphaLookup<'_>) -> Option<Arc<Alpha>> + 'a;

/// Bytes a saved recipe starts with, and the layout version after them.
const MAGIC: &[u8; 4] = b"OXSR";
/// 1 named an alpha by name plus a sample of raw bits. 2 names it by a
/// hash of every pixel as stored (16-bit), and does not use the name. 3
/// adds the alpha's invert flag; 4 the pressure curves (#305); 5 uses
/// flag bit 6 to disable buildup. 6 adds Paint jitter and its seed.
/// 7 smooth paint. 8 alpha tile / roll / rotate jitter (+ seed).
/// 11 delays the initial directional dab and uses continuous alpha repeats.
/// 12 records the Kelvin Grab mode.
/// 14 begins with a VDM map and its stamp orientation.
/// 15 records an alpha's neutral gray.
/// 16 replays Paint with travel-based coverage.
const VDM_VERSION: u8 = 14;
const ALPHA_MID_VALUE_VERSION: u8 = 15;
const PAINT_COVERAGE_VERSION: u8 = 16;
const VERSION: u8 = PAINT_COVERAGE_VERSION;
/// Most events a saved recipe may claim (a sanity bound for damaged files).
const MAX_EVENTS: usize = 4_000_000;

impl StrokeRecipe {
    /// A stroke set up as the recorded one was, before its first sample.
    pub fn stroke(&self) -> Stroke {
        Stroke::new(self.settings, self.symmetry, self.invert)
            .with_view(self.view)
            .with_grab_through(self.grab_through)
            .with_paint_color(self.paint)
            .with_paint_jitter(self.paint_jitter, self.paint_seed)
            .with_rotate_jitter_seed(self.rotate_jitter_seed)
            .with_alpha(self.alpha.clone())
            .with_legacy_alpha(self.legacy_alpha)
            .with_symmetry_center(self.center)
    }

    fn alpha_needs_v8(a: &AlphaStamp) -> bool {
        a.tile
            || a.roll
            || (a.tile_repeats - 1.0).abs() > 1e-6
            || (a.roll_distance - 1.0).abs() > 1e-6
            || a.rotate_jitter != 0.0
            || a.rotate_jitter_per_dab
    }

    /// Make the stroke again on `mesh`. `touch(mesh, chunk)` is called
    /// before a chunk is first changed, as for a live stroke.
    pub fn replay(&self, mesh: &mut Mesh, touch: &mut dyn FnMut(&Mesh, u32)) {
        let mut stroke = self.stroke();
        for e in &self.events {
            match *e {
                RecipeEvent::Sample { sample, spacing, strength, max_dabs } => {
                    stroke.add_sample_planned(mesh, sample, Some((spacing, strength, max_dabs)), touch)
                }
                RecipeEvent::Stamp { sample, repeats } => {
                    if let Some(stamp) = &self.vdm {
                        stroke.stamp_vdm(mesh, sample, &stamp.map, stamp.up, stamp.angle, touch);
                    } else {
                        stroke.stamp(mesh, sample, repeats, touch);
                    }
                }
                RecipeEvent::Modulation { size, strength } => stroke.set_modulation(size, strength),
            }
        }
        stroke.finish(mesh, touch);
    }

    /// Memory the recipe takes, for the living strokes budget (the alpha
    /// image is shared and not counted).
    pub fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.events.len() * std::mem::size_of::<RecipeEvent>()
            + self.vdm.as_ref().map_or(0, |stamp| stamp.map.bytes())
    }

    pub fn is_vdm_encoding(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC) && bytes.get(4) == Some(&VDM_VERSION)
    }

    /// Uncompressed map size, available before allocating or inflating any pixels.
    pub fn encoded_vdm_map_bytes(bytes: &[u8]) -> Option<usize> {
        if !Self::is_vdm_encoding(bytes) {
            return None;
        }
        let width = u32::from_le_bytes(bytes.get(5..9)?.try_into().ok()?);
        let height = u32::from_le_bytes(bytes.get(9..13)?.try_into().ok()?);
        crate::vdm::VdmMap::decoded_bytes([width, height])
    }

    /// The recipe as bytes, for saving.
    ///
    /// ```text
    /// "OXSR"  version:u8 (1 through 16)
    /// [version 14: width:u32 height:u32 up:f32*3 angle:f32 size:u32 pixels:u8*size]
    ///   Pixels are row-major signed RGB float32, little endian.
    ///   If size is below width*height*12, the pixels are raw DEFLATE.
    /// brush:text  falloff:text  shape:text          keys as in brush presets
    /// radius strength focal_shift spacing auto_smooth gravity spray
    ///   noise_scale crease_pinch : f32 each
    /// flags:u8      1 pressure_strength, 2 pressure_radius, 4 front_faces_only,
    ///               8 invert, 16 grab_through, 32 has alpha, 64 no accumulation (version 5), 128 smooth paint (version 7)
    /// [version 9+: also_paint:u8]
    /// [version 10: rgb_strength:f32; version 11+: has_rgb_strength:u8, optional rgb_strength:f32]
    /// [version 12+: kelvin_grab_mode:text]
    /// [version 13+: smooth_mode:text, bounded multipass Smooth strengths]
    /// symmetry:u8   1 x, 2 y, 4 z, 8 polygon smoothing;  radial:u32  radial_axis:u8 (0 x, 1 y, 2 z)
    /// center:f32*3  view:f32*3  paint:f32*3
    /// [version 4+: strength_curve:f32*4 size_curve:f32*4]
    /// [version 6+: hue:f32 saturation:f32 value:f32 per_dab:u8 seed:u64]
    /// [alpha: name:text size:u32 id:u64 rotation:f32 follow:u8 up:f32*3]
    /// [version 15+, with alpha: mid_value:f32 compatibility:u8 after the tiling fields]
    /// events:u32 then per event  tag:u8
    ///   0 sample:   position:f32*3 normal:f32*3 pressure:f32 spacing:f32 strength:f32 max_dabs:u32
    ///   1 stamp:    position:f32*3 normal:f32*3 pressure:f32 repeats:u32
    ///   2 modulate: size:f32 strength:f32
    /// ```
    /// `text` is `len:u32` then UTF-8. The alpha's image isn't stored.
    /// Version 2's `id` is [`alpha_fingerprint`] (every pixel as stored);
    /// the name is kept for the error text and is not part of the identity.
    /// Version 1's `id` is a sample of the raw sample bits, matched with
    /// the name ([`AlphaLookup::Legacy`]).
    pub fn to_bytes(&self) -> Vec<u8> {
        let version = if self.vdm.is_some() {
            VDM_VERSION
        } else if self.settings.kind == crate::BrushKind::Paint && !self.settings.legacy_paint_coverage {
            PAINT_COVERAGE_VERSION
        } else if self.alpha.as_ref().is_some_and(|a| a.mid_value != 0.0) {
            ALPHA_MID_VALUE_VERSION
        } else if self.settings.kind == crate::BrushKind::Smooth && !self.settings.legacy_smooth_strength {
            13
        } else if self.settings.kind == crate::BrushKind::KelvinGrab
            && self.settings.kelvin_grab_mode != crate::KelvinGrabMode::Adaptive
        {
            12
        } else if !self.legacy_alpha && self.alpha.as_ref().is_some_and(|a| a.follow_stroke || a.roll || a.tile) {
            11
        } else if self.settings.also_paint && self.settings.rgb_strength.is_some() {
            10
        } else if self.settings.also_paint {
            9
        } else if self.rotate_jitter_seed != 0 || self.alpha.as_ref().is_some_and(Self::alpha_needs_v8) {
            8
        } else if self.settings.smooth_paint {
            7
        } else if self.paint_jitter != crate::PaintJitter::default() || self.paint_seed != 0 {
            6
        } else if self.settings.accumulate {
            4
        } else {
            5
        };
        self.encode(version)
    }

    /// Tests use earlier versions to verify compatibility.
    fn encode(&self, version: u8) -> Vec<u8> {
        let mut b = Vec::with_capacity(96 + self.events.len() * 41);
        b.extend_from_slice(MAGIC);
        b.push(version);
        if version == VDM_VERSION {
            let stamp = self.vdm.as_ref().expect("VDM recipe");
            for side in stamp.map.size() {
                b.extend_from_slice(&side.to_le_bytes());
            }
            put_vec3(&mut b, stamp.up);
            put_f32(&mut b, stamp.angle);
            let pixels = stamp.map.recipe_pixels();
            b.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
            b.extend_from_slice(pixels);
        }
        let s = &self.settings;
        for key in [preset::kind_key(s.kind), preset::falloff_key(s.falloff), preset::shape_key(s.insert_shape)] {
            put_text(&mut b, key);
        }
        for x in [
            s.radius,
            s.strength,
            s.focal_shift,
            s.spacing,
            s.auto_smooth,
            s.gravity,
            s.spray,
            s.noise_scale,
            s.crease_pinch,
        ] {
            put_f32(&mut b, x);
        }
        b.push(
            u8::from(s.pressure_strength)
                | u8::from(s.pressure_radius) << 1
                | u8::from(s.front_faces_only) << 2
                | u8::from(self.invert) << 3
                | u8::from(self.grab_through) << 4
                | u8::from(self.alpha.is_some()) << 5
                | u8::from(version >= 5 && !s.accumulate) << 6
                | u8::from(version >= 7 && s.smooth_paint) << 7,
        );
        if version >= 9 {
            b.push(u8::from(s.also_paint));
        }
        if version >= 11 {
            b.push(u8::from(s.rgb_strength.is_some()));
            if let Some(strength) = s.rgb_strength {
                put_f32(&mut b, strength);
            }
        } else if version == 10 {
            put_f32(&mut b, s.rgb_strength.unwrap_or(s.strength));
        }
        if version >= 12 {
            put_text(&mut b, s.kelvin_grab_mode.key());
        }
        if version >= 13 {
            put_text(&mut b, s.smooth_mode.key());
        }
        let y = &self.symmetry;
        // Older writers left bit 3 clear and readers mask the mirror bits.
        b.push(u8::from(y.x) | u8::from(y.y) << 1 | u8::from(y.z) << 2 | u8::from(!s.legacy_triangle_smooth) << 3);
        b.extend_from_slice(&y.radial.to_le_bytes());
        b.push(match y.radial_axis {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
        });
        for v in [self.center, self.view, self.paint] {
            put_vec3(&mut b, v);
        }
        if version >= 4 {
            for x in self.settings.pressure_curves.iter().flatten() {
                put_f32(&mut b, *x);
            }
        }
        if version >= 6 {
            for amount in [self.paint_jitter.hue, self.paint_jitter.saturation, self.paint_jitter.value] {
                put_f32(&mut b, amount);
            }
            b.push(u8::from(self.paint_jitter.per_dab));
            b.extend_from_slice(&self.paint_seed.to_le_bytes());
        }
        if let Some(a) = &self.alpha {
            put_text(&mut b, &a.alpha.name);
            b.extend_from_slice(&a.alpha.size.to_le_bytes());
            let id = if version <= 1 { legacy_alpha_fingerprint(&a.alpha) } else { alpha_fingerprint(&a.alpha) };
            b.extend_from_slice(&id.to_le_bytes());
            put_f32(&mut b, a.rotation);
            b.push(u8::from(a.follow_stroke));
            put_vec3(&mut b, a.up);
            if version >= 3 {
                b.push(u8::from(a.invert));
            }
            if version >= 8 {
                b.push(u8::from(a.tile));
                put_f32(&mut b, a.tile_repeats);
                b.push(u8::from(a.roll));
                put_f32(&mut b, a.roll_distance);
                put_f32(&mut b, a.rotate_jitter);
                b.push(u8::from(a.rotate_jitter_per_dab));
            }
            if version >= ALPHA_MID_VALUE_VERSION {
                put_f32(&mut b, a.mid_value);
                b.push(u8::from(self.legacy_alpha) | (u8::from(s.legacy_smooth_strength) << 1));
            }
        }
        if version >= 8 {
            b.extend_from_slice(&self.rotate_jitter_seed.to_le_bytes());
        }
        b.extend_from_slice(&(self.events.len() as u32).to_le_bytes());
        let put_sample = |b: &mut Vec<u8>, s: &StrokeSample| {
            put_vec3(b, s.position);
            put_vec3(b, s.normal);
            put_f32(b, s.pressure);
        };
        for e in &self.events {
            match e {
                RecipeEvent::Sample { sample, spacing, strength, max_dabs } => {
                    b.push(0);
                    put_sample(&mut b, sample);
                    put_f32(&mut b, *spacing);
                    put_f32(&mut b, *strength);
                    b.extend_from_slice(&max_dabs.to_le_bytes());
                }
                RecipeEvent::Stamp { sample, repeats } => {
                    b.push(1);
                    put_sample(&mut b, sample);
                    b.extend_from_slice(&repeats.to_le_bytes());
                }
                RecipeEvent::Modulation { size, strength } => {
                    b.push(2);
                    put_f32(&mut b, *size);
                    put_f32(&mut b, *strength);
                }
            }
        }
        b
    }

    /// Read a recipe written by [`StrokeRecipe::to_bytes`]. `find_alpha`
    /// looks an alpha up from [`AlphaLookup`].
    ///
    /// RETURNS: an error for damaged bytes, a newer layout, a brush this
    /// version doesn't know, or an alpha that can't be found (the stroke
    /// then simply has no recipe). Version 1 and version 2 are both read.
    pub fn from_bytes(bytes: &[u8], find_alpha: &AlphaFinder) -> Result<StrokeRecipe, String> {
        let mut r = Reader { data: bytes, pos: 0 };
        if r.take(4)? != MAGIC {
            return Err("not a stroke recipe".into());
        }
        let version = r.u8()?;
        if !(1..=VERSION).contains(&version) {
            return Err(format!("stroke recipe version {version} is newer than this version reads"));
        }
        let vdm = if version == VDM_VERSION {
            let size = [r.u32()?, r.u32()?];
            let up = r.vec3()?;
            let angle = r.f32()?;
            if !up.length_squared().is_finite() || up.length_squared() < 1e-6 {
                return Err("Invalid VDM stamp orientation".into());
            }
            let n = r.u32()? as usize;
            let map = crate::vdm::VdmMap::from_recipe_pixels(size, r.take(n)?)?;
            Some(VdmStampRecipe { map: Arc::new(map), up, angle })
        } else {
            None
        };
        let kind = preset::kind_from_key(&r.text()?).ok_or("unknown brush")?;
        if vdm.is_some() && kind != crate::BrushKind::Draw {
            return Err("Invalid brush for a VDM stamp recipe".into());
        }
        let falloff = preset::falloff_from_key(&r.text()?).ok_or("unknown falloff")?;
        let insert_shape = preset::shape_from_key(&r.text()?).ok_or("unknown insert shape")?;
        let mut f = [0.0f32; 9];
        for x in &mut f {
            *x = r.f32()?;
        }
        let [radius, strength, focal_shift, spacing, auto_smooth, gravity, spray, noise_scale, crease_pinch] = f;
        if radius <= 0.0 || spacing <= 0.0 {
            return Err("invalid brush size or spacing".into());
        }
        let flags = r.u8()?;
        let also_paint = version >= 9 && r.u8()? != 0;
        let has_rgb_strength = version == 10 || (version >= 11 && r.u8()? != 0);
        let rgb_strength = if has_rgb_strength { Some(r.f32()?.clamp(0.0, 1.0)) } else { None };
        let kelvin_grab_mode = if version >= 12 {
            crate::KelvinGrabMode::from_key(&r.text()?).ok_or("unknown Kelvin Grab mode")?
        } else {
            crate::KelvinGrabMode::Adaptive
        };
        let smooth_mode = if version >= 13 {
            crate::SmoothMode::from_key(&r.text()?).ok_or("unknown Smooth mode")?
        } else {
            crate::SmoothMode::Standard
        };
        let sym = r.u8()?;
        let mut settings = BrushSettings {
            kind,
            radius,
            strength,
            falloff,
            focal_shift,
            spacing,
            pressure_strength: flags & 1 != 0,
            pressure_radius: flags & 2 != 0,
            front_faces_only: flags & 4 != 0,
            accumulate: version < 5 || flags & 64 == 0,
            kelvin_grab_mode,
            smooth_mode,
            smooth_paint: version >= 7 && flags & 128 != 0,
            also_paint,
            rgb_strength,
            auto_smooth,
            legacy_triangle_smooth: sym & 8 == 0,
            legacy_smooth_strength: kind == crate::BrushKind::Smooth && version < 13,
            legacy_paint_coverage: kind == crate::BrushKind::Paint && version < PAINT_COVERAGE_VERSION,
            gravity,
            spray,
            noise_scale,
            crease_pinch,
            insert_shape,
            pressure_curves: [crate::LINEAR_PRESSURE_SHAPE; 2],
        };
        let radial = r.u32()?;
        let radial_axis = match r.u8()? {
            0 => Axis::X,
            1 => Axis::Y,
            2 => Axis::Z,
            _ => return Err("invalid symmetry axis".into()),
        };
        let symmetry = Symmetry { x: sym & 1 != 0, y: sym & 2 != 0, z: sym & 4 != 0, radial, radial_axis };
        let (center, view, paint) = (r.vec3()?, r.vec3()?, r.vec3()?);
        // Older recipes saved pressure already shaped: straight curves.
        if version >= 4 {
            for curve in &mut settings.pressure_curves {
                for x in curve.iter_mut() {
                    *x = r.f32()?;
                }
            }
        }
        let (paint_jitter, paint_seed) = if version >= 6 {
            let jitter = crate::PaintJitter {
                hue: r.f32()?.clamp(0.0, 180.0),
                saturation: r.f32()?.clamp(0.0, 100.0),
                value: r.f32()?.clamp(0.0, 100.0),
                per_dab: r.u8()? != 0,
            };
            (jitter, r.u64()?)
        } else {
            (crate::PaintJitter::default(), 0)
        };
        let mut legacy_alpha = false;
        let alpha = if flags & 32 != 0 {
            let name = r.text()?;
            let size = r.u32()?;
            let fingerprint = r.u64()?;
            let rotation = r.f32()?;
            let follow_stroke = r.u8()? != 0;
            let up = r.vec3()?;
            let invert = if version >= 3 { r.u8()? != 0 } else { false };
            let (tile, tile_repeats, roll, roll_distance, rotate_jitter, rotate_jitter_per_dab) = if version >= 8 {
                (
                    r.u8()? != 0,
                    r.f32()?.clamp(0.05, 32.0),
                    r.u8()? != 0,
                    r.f32()?.clamp(0.05, 32.0),
                    r.f32()?.max(0.0),
                    r.u8()? != 0,
                )
            } else {
                (false, 1.0, false, 1.0, 0.0, false)
            };
            let lookup = if version == 1 {
                AlphaLookup::Legacy { name: &name, size, fingerprint }
            } else {
                AlphaLookup::Content { size, id: fingerprint }
            };
            let alpha = find_alpha(lookup).ok_or_else(|| format!("alpha {name:?} not found"))?;
            let mid_value = if version >= ALPHA_MID_VALUE_VERSION {
                let mid_value = r.f32()?.clamp(0.0, 1.0);
                let compatibility = r.u8()?;
                legacy_alpha = compatibility & 1 != 0;
                settings.legacy_smooth_strength = compatibility & 2 != 0;
                mid_value
            } else {
                legacy_alpha = version < 11 && (follow_stroke || roll || tile);
                0.0
            };
            Some(AlphaStamp {
                alpha,
                rotation,
                follow_stroke,
                invert,
                mid_value,
                up,
                tile,
                tile_repeats,
                roll,
                roll_distance,
                rotate_jitter,
                rotate_jitter_per_dab,
            })
        } else {
            None
        };
        let rotate_jitter_seed = if version >= 8 { r.u64()? } else { 0 };
        let n = r.u32()? as usize;
        if vdm.is_some() && n != 1 {
            return Err("A VDM recipe must contain a single stamp".into());
        }
        // The smallest event is 9 bytes.
        if n > MAX_EVENTS || n * 9 > bytes.len() {
            return Err("invalid event count".into());
        }
        let mut events = Vec::with_capacity(n);
        for _ in 0..n {
            let tag = r.u8()?;
            let mut sample = || -> Result<StrokeSample, String> {
                Ok(StrokeSample { position: r.vec3()?, normal: r.vec3()?, pressure: r.f32()? })
            };
            events.push(match tag {
                0 => {
                    let sample = sample()?;
                    let (spacing, strength) = (r.f32()?, r.f32()?);
                    if spacing <= 0.0 {
                        return Err("invalid dab spacing".into());
                    }
                    RecipeEvent::Sample { sample, spacing, strength, max_dabs: r.u32()? }
                }
                1 => RecipeEvent::Stamp { sample: sample()?, repeats: r.u32()? },
                2 => RecipeEvent::Modulation { size: r.f32()?, strength: r.f32()? },
                _ => return Err("unknown event".into()),
            });
        }
        if vdm.is_some() && !matches!(events.as_slice(), [RecipeEvent::Stamp { repeats: 1, .. }]) {
            return Err("Invalid VDM stamp recipe event".into());
        }
        Ok(StrokeRecipe {
            settings,
            invert: flags & 8 != 0,
            symmetry,
            center,
            view,
            grab_through: flags & 16 != 0,
            paint,
            paint_jitter,
            paint_seed,
            rotate_jitter_seed,
            legacy_alpha,
            alpha,
            vdm,
            events,
        })
    }

    /// After the brush size or spacing changes, raise each sample's dab cap
    /// by the factor the step shrank, so the new spacing can place the dabs
    /// it asks for. A cap that was unlimited stays unlimited. Call this once
    /// on the edited recipe, from the settings it had before the edit.
    pub fn retarget_plan(&mut self, previous: &BrushSettings) {
        let old_step = (previous.radius * previous.spacing).max(1e-6);
        let new_step = (self.settings.radius * self.settings.spacing).max(1e-6);
        let scale = old_step / new_step;
        if (scale - 1.0).abs() < 1e-3 {
            return;
        }
        for event in &mut self.events {
            if let RecipeEvent::Sample { max_dabs, .. } = event
                && *max_dabs != u32::MAX
            {
                let n = (*max_dabs as f32 * scale).ceil().clamp(1.0, 1_000_000.0);
                *max_dabs = n as u32;
            }
        }
    }
}

/// What a stroke did to the surface: the points it changed, and the full
/// position and color change at each (not scaled by a fade).
#[derive(Clone, Debug, PartialEq)]
pub struct StoredChange {
    pub vertices: Vec<u32>,
    pub deltas: Vec<Vec3>,
    pub colors: Vec<Vec3>,
}

/// A stored change and how much of it is on the surface now (its fade times
/// its group's strength).
#[derive(Clone, Debug)]
pub struct SurfaceChange {
    pub vertices: Vec<u32>,
    pub deltas: Vec<Vec3>,
    pub colors: Vec<Vec3>,
    pub applied: f32,
}

/// A rough upper bound on how long [`StrokeRecipe::replay`] takes, in
/// milliseconds. About half a millisecond a dab, which is what a large mesh
/// costs; a smaller mesh finishes sooner. A sample whose dab cap was
/// unlimited counts as one dab (freehand samples are already close together).
pub fn replay_estimate_ms(recipe: &StrokeRecipe) -> f32 {
    let dabs: u64 = recipe
        .events
        .iter()
        .map(|event| match event {
            RecipeEvent::Sample { max_dabs, .. } => {
                if *max_dabs == u32::MAX {
                    1
                } else {
                    u64::from((*max_dabs).max(1))
                }
            }
            RecipeEvent::Stamp { repeats, .. } => u64::from((*repeats).max(1)),
            RecipeEvent::Modulation { .. } => 0,
        })
        .sum();
    dabs as f32 * 0.5
}

/// Re-sculpt `recipe` in place of one stroke (RFC 0025).
///
/// `mesh` is the surface as it is now. `stroke` is the change being
/// replaced, and `later` are the strokes made after it, each with the share
/// currently on the surface. Those shares are subtracted, `recipe` is run,
/// and the later shares are added back unchanged. The difference the replay
/// made is the new stored change. `applied` is how much of that new change
/// stays on the surface (1 keeps the whole replay).
///
/// `touch(mesh, chunk)` runs before a chunk is first changed, including the
/// sparse adds, so undo can snapshot the surface from before the edit.
///
/// RETURNS: the new stored change, at full strength.
pub fn resculpt(
    mesh: &mut Mesh,
    stroke: &SurfaceChange,
    later: &[SurfaceChange],
    applied: f32,
    recipe: &StrokeRecipe,
    touch: &mut dyn FnMut(&Mesh, u32),
) -> StoredChange {
    let mut seen = HashSet::new();
    touch_vertices(mesh, &stroke.vertices, touch, &mut seen);
    for share in later {
        touch_vertices(mesh, &share.vertices, touch, &mut seen);
    }
    add_share(mesh, stroke, -stroke.applied);
    for share in later {
        add_share(mesh, share, -share.applied);
    }

    // Chunks as they were after the subtract and before the replay: the
    // surface the new stroke is sculpted on.
    let mut before: HashMap<u32, (Vec<Vec3>, Vec<Vec3>)> = HashMap::new();
    {
        let mut on_touch = |mesh: &Mesh, chunk: u32| {
            touch(mesh, chunk);
            before.entry(chunk).or_insert_with(|| snapshot_chunk(mesh, chunk));
        };
        recipe.replay(mesh, &mut on_touch);
    }

    let painted = mesh.color.len() == mesh.positions.len();
    let mut rows: Vec<(u32, Vec3, Vec3)> = Vec::new();
    for (chunk, (positions, colors)) in &before {
        let range = mesh.chunks[*chunk as usize].vertices.clone();
        for (k, v) in range.enumerate() {
            let delta = mesh.positions[v as usize] - positions[k];
            let color = if painted && colors.len() == positions.len() {
                mesh.color[v as usize] - colors[k]
            } else {
                Vec3::ZERO
            };
            if delta != Vec3::ZERO || color != Vec3::ZERO {
                rows.push((v, delta, color));
            }
        }
    }
    rows.sort_unstable_by_key(|row| row.0);

    // A fade other than 1 keeps that share of the new stroke, written from
    // the pre-replay positions so it doesn't depend on adding the change twice.
    if (applied - 1.0).abs() > 1e-5 {
        let by_vertex: HashMap<u32, (Vec3, Vec3)> = rows.iter().map(|row| (row.0, (row.1, row.2))).collect();
        for (chunk, (positions, colors)) in &before {
            let range = mesh.chunks[*chunk as usize].vertices.clone();
            for (k, v) in range.enumerate() {
                let (delta, color) = by_vertex.get(&v).copied().unwrap_or((Vec3::ZERO, Vec3::ZERO));
                mesh.positions[v as usize] = positions[k] + delta * applied;
                if painted && colors.len() == positions.len() {
                    mesh.color[v as usize] = (colors[k] + color * applied).clamp(Vec3::ZERO, Vec3::ONE);
                }
            }
        }
    }

    for share in later {
        add_share(mesh, share, share.applied);
    }

    let mut moved = stroke.vertices.clone();
    moved.extend(rows.iter().map(|row| row.0));
    for share in later {
        moved.extend_from_slice(&share.vertices);
    }
    moved.sort_unstable();
    moved.dedup();
    mesh.update_after_move(&moved);
    if rows.iter().any(|row| row.2 != Vec3::ZERO) {
        mesh.mark_all_dirty();
    }
    mesh.tighten_bounds();

    let any_color = rows.iter().any(|row| row.2 != Vec3::ZERO);
    StoredChange {
        vertices: rows.iter().map(|row| row.0).collect(),
        deltas: rows.iter().map(|row| row.1).collect(),
        colors: if any_color { rows.iter().map(|row| row.2).collect() } else { Vec::new() },
    }
}

fn touch_vertices(mesh: &Mesh, vertices: &[u32], touch: &mut dyn FnMut(&Mesh, u32), seen: &mut HashSet<u32>) {
    for &v in vertices {
        if let Some(&chunk) = mesh.vertex_chunk_of(v)
            && seen.insert(chunk)
        {
            touch(mesh, chunk);
        }
    }
}

fn snapshot_chunk(mesh: &Mesh, chunk: u32) -> (Vec<Vec3>, Vec<Vec3>) {
    let range = mesh.chunks[chunk as usize].vertices.clone();
    let range = range.start as usize..range.end as usize;
    let colors = if mesh.color.len() == mesh.positions.len() { mesh.color[range.clone()].to_vec() } else { Vec::new() };
    (mesh.positions[range].to_vec(), colors)
}

fn add_share(mesh: &mut Mesh, share: &SurfaceChange, scale: f32) {
    if scale == 0.0 {
        return;
    }
    for (j, &v) in share.vertices.iter().enumerate() {
        let index = v as usize;
        if index >= mesh.positions.len() {
            continue;
        }
        mesh.positions[index] += share.deltas[j] * scale;
        if let Some(color) = share.colors.get(j)
            && index < mesh.color.len()
        {
            mesh.color[index] = (mesh.color[index] + *color * scale).clamp(Vec3::ZERO, Vec3::ONE);
        }
    }
}

/// Identity of an alpha by the pixels a project actually stores: FNV-1a
/// over every value quantized to 16-bit, then the size. The name is not
/// included. A captured or imported alpha still matches after save and
/// open, because those files store the same 16-bit values and read them
/// back with `u16 as f32 / 65535`.
pub fn alpha_fingerprint(alpha: &Alpha) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &v in &alpha.data {
        for byte in Alpha::quantize_u16(v).to_le_bytes() {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h ^= u64::from(alpha.size);
    h.wrapping_mul(0x0000_0100_0000_01b3)
}

/// Recipe version 1's fingerprint: FNV-1a over up to 4096 evenly spaced
/// raw sample bits. It does not survive the 16-bit save of a custom alpha,
/// which is why version 2 replaced it. Built-in alphas are regenerated, so
/// a version 1 recipe of one of those still matches.
fn legacy_alpha_fingerprint(alpha: &Alpha) -> u64 {
    let step = (alpha.data.len() / 4096).max(1);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in alpha.data.iter().step_by(step) {
        for byte in v.to_bits().to_le_bytes() {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn put_f32(b: &mut Vec<u8>, x: f32) {
    b.extend_from_slice(&x.to_le_bytes());
}

fn put_vec3(b: &mut Vec<u8>, v: Vec3) {
    v.to_array().into_iter().for_each(|x| put_f32(b, x));
}

fn put_text(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u32).to_le_bytes());
    b.extend_from_slice(s.as_bytes());
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len()).ok_or("stroke recipe is cut short")?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four bytes")))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("eight bytes")))
    }

    /// A finite number.
    fn f32(&mut self) -> Result<f32, String> {
        let x = f32::from_le_bytes(self.take(4)?.try_into().expect("four bytes"));
        if x.is_finite() { Ok(x) } else { Err("stroke recipe has a value that isn't a number".into()) }
    }

    fn vec3(&mut self) -> Result<Vec3, String> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }

    fn text(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "stroke recipe text is not UTF-8".to_string())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn vdm_recipe_preserves_signed_pixels_and_replays_with_the_stamp_frame() {
        use crate::vdm::VdmMap;

        let map = Arc::new(VdmMap::new([8, 10], vec![Vec3::new(-0.625, 0.2, 0.7); 80]).unwrap());
        let sample = StrokeSample { position: Vec3::ZERO, normal: Vec3::Y, pressure: 0.7 };
        let settings = BrushSettings { radius: 0.75, strength: 0.8, ..Default::default() };
        let stroke = Stroke::new(settings, Symmetry::default(), false);
        let angle = std::f32::consts::FRAC_PI_3;
        let recipe = stroke.vdm_recipe(sample, map.clone(), Vec3::NEG_Z, angle);
        let bytes = recipe.to_bytes();
        assert_eq!(StrokeRecipe::encoded_vdm_map_bytes(&bytes), Some(80 * 12));
        let decoded = StrokeRecipe::from_bytes(&bytes, &|_| None).unwrap();
        assert_eq!(decoded, recipe);

        let mut live = primitives::plane(16, 2.0);
        let mut replayed = live.clone();
        stroke.stamp_vdm(&mut live, sample, &map, Vec3::NEG_Z, angle, &mut |_, _| {});
        decoded.replay(&mut replayed, &mut |_, _| {});
        assert_eq!(replayed.positions, live.positions);
        let mut invalid = bytes.clone();
        invalid[5..9].copy_from_slice(&2049_u32.to_le_bytes());
        assert!(StrokeRecipe::from_bytes(&invalid, &|_| None).unwrap_err().contains("dimensions"));
        assert!(StrokeRecipe::from_bytes(&bytes[..bytes.len() - 1], &|_| None).is_err());
    }

    use super::*;
    use crate::{BrushKind, BuiltinAlpha};
    use oxy_mesh::primitives;

    /// A wavy path of samples over the top of a unit sphere.
    fn path(n: usize) -> Vec<StrokeSample> {
        (0..n)
            .map(|i| {
                let t = i as f32 / (n - 1) as f32;
                let p = Vec3::new(-0.5 + t, 1.0, 0.25 * (t * 9.0).sin()).normalize();
                StrokeSample { position: p, normal: p, pressure: 0.4 + 0.6 * t }
            })
            .collect()
    }

    fn sculpt(stroke: &mut Stroke, mesh: &mut Mesh, samples: &[StrokeSample]) {
        for &s in samples {
            stroke.add_sample(mesh, s, &mut |_, _| {});
        }
    }

    #[test]
    fn version_eleven_keeps_directional_clicks_and_legacy_replay_distinct() {
        let alpha = Arc::new(BuiltinAlpha::Stripes.generate(32));
        let stamp = AlphaStamp { follow_stroke: true, rotation: 0.2, ..AlphaStamp::new(alpha.clone()) };
        let settings =
            BrushSettings { also_paint: true, rgb_strength: None, legacy_triangle_smooth: true, ..Default::default() };
        let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_alpha(Some(stamp)).with_recording();
        let mut mesh = primitives::icosphere(3, 1.0);
        let original = mesh.clone();
        stroke.add_sample(&mut mesh, path(2)[0], &mut |_, _| {});
        assert_eq!(stroke.dab_count(), 0);
        stroke.finish(&mut mesh, &mut |_, _| {});
        assert_eq!(stroke.dab_count(), 1);
        let recipe = stroke.take_recipe().unwrap();
        let find = |look: AlphaLookup<'_>| look.matches(&alpha).then(|| alpha.clone());
        let after = StrokeRecipe::from_bytes(&recipe.to_bytes(), &find).unwrap();
        assert!(!after.legacy_alpha);
        assert_eq!(after.settings.rgb_strength, None);
        assert!(after.settings.legacy_triangle_smooth);
        let older = StrokeRecipe::from_bytes(&recipe.encode(9), &find).unwrap();
        assert!(older.legacy_alpha);
        let mut current = original.clone();
        let mut legacy = original;
        after.replay(&mut current, &mut |_, _| {});
        older.replay(&mut legacy, &mut |_, _| {});
        assert_eq!(current.positions, mesh.positions);
        assert_eq!(current.positions, legacy.positions, "a stationary click keeps its former orientation");
    }

    #[test]
    fn smooth_recipe_replays_surface_mode_and_preserves_legacy_strength() {
        use crate::SmoothMode;
        let mut base = primitives::icosphere(3, 1.0);
        let pinned = base.positions.iter().position(|p| p.z > 0.98).unwrap();
        base.mask[pinned] = 1.0;
        let settings = BrushSettings {
            kind: BrushKind::Smooth,
            radius: 0.5,
            strength: 2.75,
            smooth_mode: SmoothMode::Surface,
            ..Default::default()
        };
        let sample = StrokeSample { position: Vec3::Z, normal: Vec3::Z, pressure: 1.0 };
        let mut live = base.clone();
        let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_recording();
        stroke.add_sample(&mut live, sample, &mut |_, _| {});
        let recipe = stroke.take_recipe().unwrap();
        let decoded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_| None).unwrap();
        assert_eq!(decoded.settings, settings);
        let mut replayed = base.clone();
        decoded.replay(&mut replayed, &mut |_, _| {});
        assert_ne!(live.positions, base.positions);
        assert_eq!(replayed.positions, live.positions);
        assert_eq!(replayed.positions[pinned], base.positions[pinned]);

        let old = StrokeRecipe::from_bytes(&recipe.encode(12), &|_| None).unwrap();
        assert!(old.settings.legacy_smooth_strength);
        assert_eq!(old.settings.smooth_mode, SmoothMode::Standard);
        assert_eq!(StrokeRecipe::from_bytes(&old.to_bytes(), &|_| None).unwrap().settings, old.settings);
    }

    #[test]
    fn kelvin_grab_recipes_keep_the_mode_and_old_recipes_use_adaptive() {
        use crate::KelvinGrabMode;

        let base = primitives::icosphere(3, 1.0);
        for mode in KelvinGrabMode::ALL {
            let settings = BrushSettings {
                kind: BrushKind::KelvinGrab,
                kelvin_grab_mode: mode,
                radius: 0.5,
                strength: 1.0,
                ..Default::default()
            };
            let mut original = base.clone();
            let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_recording();
            for position in [Vec3::Z, Vec3::new(0.15, 0.07, 1.0)] {
                stroke.add_sample(
                    &mut original,
                    StrokeSample { position, normal: Vec3::Z, pressure: 1.0 },
                    &mut |_, _| {},
                );
            }
            let recipe = stroke.take_recipe().unwrap();
            let bytes = recipe.to_bytes();
            assert_eq!(bytes[4], if mode == KelvinGrabMode::Adaptive { 4 } else { 12 });
            let decoded = StrokeRecipe::from_bytes(&bytes, &|_| None).unwrap();
            assert_eq!(decoded.settings.kelvin_grab_mode, mode);
            let mut replay = base.clone();
            decoded.replay(&mut replay, &mut |_, _| {});
            assert_ne!(original.positions, base.positions);
            assert_eq!(replay.positions, original.positions);
            let legacy = StrokeRecipe::from_bytes(&recipe.encode(11), &|_| None).unwrap();
            assert_eq!(legacy.settings.kelvin_grab_mode, KelvinGrabMode::Adaptive);
        }
    }

    #[test]
    fn replaying_a_recipe_makes_the_same_stroke() {
        let base = primitives::icosphere(5, 1.0);
        let samples = path(40);
        for kind in [
            BrushKind::Draw,
            BrushKind::Clay,
            BrushKind::ClayStrips,
            BrushKind::Smooth,
            BrushKind::Inflate,
            BrushKind::Crease,
            BrushKind::Layer,
            BrushKind::Noise,
            BrushKind::Grab,
            BrushKind::SnakeHook,
            BrushKind::KelvinGrab,
        ] {
            let settings = BrushSettings {
                kind,
                radius: 0.18,
                strength: 0.6,
                spray: 0.3,
                gravity: 0.4,
                auto_smooth: 0.2,
                pressure_radius: true,
                pressure_curves: [[0.6, 0.1, 0.8, 0.4], [0.2, 0.7, 0.4, 0.95]],
                ..Default::default()
            };
            let symmetry = Symmetry { x: true, ..Default::default() };
            let alpha = AlphaStamp {
                rotation: 0.3,
                follow_stroke: true,
                ..AlphaStamp::new(Arc::new(BuiltinAlpha::Scales.generate(64)))
            };
            let mut live = base.clone();
            // A budget, as the app uses: its plan depends on how fast the
            // dabs ran here, which the recipe must carry.
            let mut stroke = Stroke::new(settings, symmetry, false)
                .with_view(Vec3::NEG_Y)
                .with_alpha(Some(alpha))
                .with_budget(0.05)
                .with_recording();
            stroke.set_modulation(1.2, 0.8);
            sculpt(&mut stroke, &mut live, &samples);
            let recipe = stroke.take_recipe().expect("recorded");
            assert!(stroke.take_recipe().is_none(), "taken once");
            assert_ne!(live.positions, base.positions, "{kind:?} did something");

            let mut again = base.clone();
            let mut touched = Vec::new();
            recipe.replay(&mut again, &mut |_, c| touched.push(c));
            assert!(!touched.is_empty());
            assert_eq!(again.positions, live.positions, "{kind:?} replays exactly");

            // And after a trip through bytes.
            let bytes = recipe.to_bytes();
            let find = |q: AlphaLookup| {
                let a = BuiltinAlpha::Scales.generate(64);
                q.matches(&a).then(|| Arc::new(a))
            };
            let loaded = StrokeRecipe::from_bytes(&bytes, &find).expect("reads back");
            assert_eq!(loaded.events, recipe.events);
            assert_eq!(loaded.settings, recipe.settings);
            let mut third = base.clone();
            loaded.replay(&mut third, &mut |_, _| {});
            assert_eq!(third.positions, live.positions, "{kind:?} replays exactly from bytes");
            // A version 3 recipe (before the curves) reads with straight ones.
            let old = StrokeRecipe::from_bytes(&recipe.encode(3), &find).expect("reads back");
            assert_eq!(old.settings.pressure_curves, [crate::LINEAR_PRESSURE_SHAPE; 2]);
            assert_eq!(old.events, recipe.events);
        }
    }

    #[test]
    fn saved_smoothing_replays_with_its_original_neighborhood() {
        let base = primitives::cylinder_with(24, 8, 1.0, 2.0, false);
        let sample = StrokeSample { position: Vec3::Z, normal: Vec3::Z, pressure: 1.0 };
        let mut results = Vec::new();
        for legacy_triangle_smooth in [false, true] {
            let settings =
                BrushSettings { kind: BrushKind::Smooth, radius: 0.4, legacy_triangle_smooth, ..Default::default() };
            let mut live = base.clone();
            let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_recording();
            stroke.stamp(&mut live, sample, 1, &mut |_, _| {});
            let recipe = stroke.take_recipe().unwrap();
            let loaded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_| None).unwrap();
            assert_eq!(loaded.settings.legacy_triangle_smooth, legacy_triangle_smooth);
            let mut replayed = base.clone();
            loaded.replay(&mut replayed, &mut |_, _| {});
            assert_eq!(live.positions, replayed.positions);
            results.push(live.positions);
        }
        assert_ne!(results[0], results[1], "recorded smoothing modes differ on the same quad cage");
    }

    #[test]
    fn stamps_replay_and_a_rebuilt_mesh_ends_the_recording() {
        let base = primitives::icosphere(4, 1.0);
        let s = path(3)[1];
        let mut live = base.clone();
        let mut stroke = Stroke::new(BrushSettings::default(), Symmetry::default(), true).with_recording();
        stroke.stamp(&mut live, s, 6, &mut |_, _| {});
        let recipe = stroke.take_recipe().unwrap();
        assert_eq!(recipe.events, vec![RecipeEvent::Stamp { sample: s, repeats: 6 }]);
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, live.positions);
        // Dynamic detail rebuilt the mesh mid-stroke: no recipe.
        let mut stroke = Stroke::new(BrushSettings::default(), Symmetry::default(), false).with_recording();
        stroke.add_sample(&mut live, s, &mut |_, _| {});
        stroke.remap_vertices(&[], 0);
        assert!(stroke.take_recipe().is_none());
        // Not recording: none either.
        assert!(Stroke::new(BrushSettings::default(), Symmetry::default(), false).take_recipe().is_none());
    }

    #[test]
    fn damaged_recipes_are_refused() {
        let recipe = StrokeRecipe {
            settings: BrushSettings::default(),
            invert: false,
            symmetry: Symmetry::default(),
            center: Vec3::ZERO,
            view: Vec3::ZERO,
            grab_through: false,
            paint: Vec3::ONE,
            paint_jitter: Default::default(),
            paint_seed: 0,
            rotate_jitter_seed: 0,
            legacy_alpha: false,
            alpha: None,
            vdm: None,
            events: vec![RecipeEvent::Modulation { size: 1.0, strength: 1.0 }],
        };
        let bytes = recipe.to_bytes();
        let none = |_: AlphaLookup| None;
        assert!(StrokeRecipe::from_bytes(&bytes, &none).is_ok());
        assert!(StrokeRecipe::from_bytes(&bytes[..bytes.len() - 3], &none).is_err(), "cut short");
        let mut newer = bytes.clone();
        newer[4] = 9;
        assert!(StrokeRecipe::from_bytes(&newer, &none).is_err(), "a newer layout");
        let mut junk = bytes.clone();
        junk[0] = b'X';
        assert!(StrokeRecipe::from_bytes(&junk, &none).is_err());
        // An alpha that can't be found: no recipe.
        let with_alpha =
            StrokeRecipe { alpha: Some(AlphaStamp::new(Arc::new(BuiltinAlpha::Noise.generate(32)))), ..recipe };
        assert!(StrokeRecipe::from_bytes(&with_alpha.to_bytes(), &none).is_err());
    }

    /// Replay `stroke` (already recorded, samples not yet added) over `samples`
    /// and check a second run from the recipe, and from its bytes, matches.
    fn assert_replays(mut stroke: Stroke, base: &Mesh, samples: &[StrokeSample]) {
        let mut live = base.clone();
        sculpt(&mut stroke, &mut live, samples);
        let recipe = stroke.take_recipe().expect("recorded");
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, live.positions);
        assert_eq!(again.color, live.color);
        assert_eq!(again.mask, live.mask);
        let find = |_: AlphaLookup| None;
        let loaded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &find).expect("reads back");
        let mut third = base.clone();
        loaded.replay(&mut third, &mut |_, _| {});
        assert_eq!(third.positions, live.positions);
        assert_eq!(third.color, live.color);
        assert_eq!(third.mask, live.mask);
    }

    #[test]
    fn capped_freehand_reaches_the_latest_sample_and_replays_with_modulation() {
        let base = primitives::plane(60, 2.0);
        let settings = BrushSettings { radius: 0.12, spacing: 0.1, ..Default::default() };
        let start = StrokeSample { position: Vec3::X * -0.6, normal: Vec3::Y, pressure: 0.25 };
        let end = StrokeSample { position: Vec3::X * 0.4, normal: Vec3::Y, pressure: 0.85 };
        for (estimated_ms, cap) in [(50.0, 1), (0.31, 3), (0.1, 8)] {
            let mut live = base.clone();
            let mut stroke = Stroke::new(settings, Symmetry::default(), false)
                .with_budget(1.0)
                .without_dab_backlog()
                .with_recording();
            stroke.add_sample(&mut live, start, &mut |_, _| {});
            stroke.assume_dab_ms(estimated_ms);
            stroke.set_modulation(0.75, 0.65);
            stroke.add_sample(&mut live, end, &mut |_, _| {});
            assert_eq!(stroke.dab_count(), 1 + cap);
            assert!(stroke.last_position().unwrap().distance(end.position) < 1e-5);
            assert!(!stroke.has_pending_dabs());
            stroke.finish(&mut live, &mut |_, _| {});
            assert_eq!(stroke.dab_count(), 1 + cap);
            let recipe = stroke.take_recipe().unwrap();
            assert!(matches!(
                recipe.events.last(),
                Some(RecipeEvent::Sample { sample, strength: 1.5, max_dabs, .. })
                    if sample.pressure == end.pressure && *max_dabs == cap
            ));
            let decoded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_| None).unwrap();
            let mut replay = base.clone();
            decoded.replay(&mut replay, &mut |_, _| {});
            assert_eq!(replay.positions, live.positions);
        }
    }

    #[test]
    fn budgeted_fast_samples_keep_coverage_pressure_and_exact_recipe_geometry() {
        let base = primitives::plane(100, 2.0);
        let settings = BrushSettings { radius: 0.12, strength: 0.4, spacing: 0.15, ..Default::default() };
        let mut live = base.clone();
        let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_budget(1.0).with_recording();
        let points = [
            StrokeSample { position: Vec3::X * -0.6, normal: Vec3::Y, pressure: 0.25 },
            StrokeSample { position: Vec3::X * 0.34, normal: Vec3::Y, pressure: 0.8 },
            StrokeSample { position: Vec3::X * 0.6, normal: Vec3::Y, pressure: 1.0 },
        ];
        stroke.add_sample(&mut live, points[0], &mut |_, _| {});
        stroke.assume_dab_ms(50.0);
        stroke.add_sample(&mut live, points[1], &mut |_, _| {});
        assert_eq!(stroke.dab_count(), 2);
        assert!(stroke.has_pending_dabs());
        stroke.set_modulation(0.85, 0.65);
        stroke.assume_dab_ms(50.0);
        stroke.add_sample(&mut live, points[2], &mut |_, _| {});
        assert_eq!(stroke.dab_count(), 3);
        assert!(stroke.has_pending_dabs(), "the later sample waits behind the unfinished segment");

        for _ in 0..8 {
            stroke.assume_dab_ms(50.0);
            let before = stroke.dab_count();
            assert!(stroke.flush_pending_dabs(&mut live, &mut |_, _| {}));
            assert_eq!(stroke.dab_count() - before, 1);
        }
        stroke.finish(&mut live, &mut |_, _| {});
        assert!(!stroke.has_pending_dabs());
        for x in [-0.4, 0.1, 0.35, 0.56] {
            assert!(
                live.positions.iter().any(|p| (p.x - x).abs() < 0.018 && p.z.abs() < 0.018 && p.y > 0.001),
                "gaps near {x}"
            );
        }

        let recipe = stroke.take_recipe().unwrap();
        let decoded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_| None).unwrap();
        let mut replay = base.clone();
        decoded.replay(&mut replay, &mut |_, _| {});
        assert_eq!(replay.positions, live.positions);
        assert_eq!(replay.normals, live.normals);
        let pressures: Vec<_> = decoded
            .events
            .iter()
            .filter_map(|event| match event {
                RecipeEvent::Sample { sample, .. } => Some(sample.pressure),
                _ => None,
            })
            .collect();
        assert_eq!(pressures, [0.25, 0.8, 1.0]);
        assert!(replay_estimate_ms(&decoded) >= stroke.dab_count() as f32 * 0.5);
    }

    #[test]
    fn discarding_queued_dabs_replays_just_the_applied_part() {
        let base = primitives::plane(64, 2.0);
        let mut mesh = base.clone();
        let settings = BrushSettings { radius: 0.12, spacing: 0.15, ..Default::default() };
        let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_budget(1.0).with_recording();
        let sample = |x| StrokeSample { position: Vec3::X * x, normal: Vec3::Y, pressure: 1.0 };
        stroke.add_sample(&mut mesh, sample(-0.5), &mut |_, _| {});
        stroke.assume_dab_ms(50.0);
        stroke.add_sample(&mut mesh, sample(0.5), &mut |_, _| {});
        assert!(stroke.has_pending_dabs());
        let applied = mesh.positions.clone();
        stroke.discard_pending_dabs();
        stroke.finish(&mut mesh, &mut |_, _| {});
        assert_eq!(mesh.positions, applied);
        let mut replay = base;
        stroke.take_recipe().unwrap().replay(&mut replay, &mut |_, _| {});
        assert_eq!(replay.positions, applied);
    }

    #[test]
    fn a_widened_spacing_scale_is_what_gets_replayed() {
        let base = primitives::icosphere(5, 1.0);
        let settings =
            BrushSettings { radius: 0.25, spacing: 0.1, strength: 0.8, pressure_strength: false, ..Default::default() };
        let a = StrokeSample { position: Vec3::Y, normal: Vec3::Y, pressure: 1.0 };
        let b = StrokeSample { position: Vec3::new(0.55, 0.8, 0.0).normalize(), normal: Vec3::Y, pressure: 1.0 };
        let run = |force_slow: bool| {
            let mut mesh = base.clone();
            let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_recording();
            if force_slow {
                stroke = stroke.with_budget(1.0);
                stroke.assume_dab_ms(50.0);
            }
            sculpt(&mut stroke, &mut mesh, &[a, b]);
            (mesh, stroke.dab_count(), stroke.take_recipe().expect("recorded"))
        };
        let (wide_mesh, wide_dabs, recipe) = run(true);
        let (plain_mesh, plain_dabs, _) = run(false);
        let scales: Vec<f32> = recipe
            .events
            .iter()
            .filter_map(|e| match e {
                RecipeEvent::Sample { spacing, .. } => Some(*spacing),
                _ => None,
            })
            .collect();
        assert!(scales.iter().any(|k| *k > 1.0), "spacing was widened: {scales:?}");
        assert!(wide_dabs < plain_dabs, "widening placed fewer dabs: {wide_dabs} vs {plain_dabs}");
        assert_ne!(wide_mesh.positions, plain_mesh.positions, "widening changed the stroke");
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, wide_mesh.positions);
        let loaded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_: AlphaLookup| None).unwrap();
        let mut third = base.clone();
        loaded.replay(&mut third, &mut |_, _| {});
        assert_eq!(third.positions, wide_mesh.positions);
    }

    #[test]
    fn paint_coverage_round_trips_and_older_recipes_keep_peak_blending() {
        use crate::{BrushKind, BuiltinAlpha};

        let mut base = primitives::icosphere(4, 1.0);
        base.color.fill(Vec3::X);
        let settings = BrushSettings {
            kind: BrushKind::Paint,
            radius: 0.35,
            strength: 0.85,
            pressure_strength: false,
            pressure_radius: false,
            ..Default::default()
        };
        let alpha = Arc::new(BuiltinAlpha::Square.generate(32));
        let find_alpha = |lookup: AlphaLookup<'_>| lookup.matches(&alpha).then(|| Arc::clone(&alpha));
        let mut live = base.clone();
        let mut stroke = Stroke::new(settings, Symmetry { x: true, ..Default::default() }, false)
            .with_paint_color(Vec3::Y)
            .with_alpha(Some(AlphaStamp::new(Arc::clone(&alpha))))
            .with_recording();
        for i in 0..40 {
            let p = (Vec3::Z + Vec3::Y * (i as f32 * 0.035 - 0.7)).normalize();
            stroke.add_sample(&mut live, StrokeSample { position: p, normal: p, pressure: 1.0 }, &mut |_, _| {});
        }
        stroke.finish(&mut live, &mut |_, _| {});
        let recipe = stroke.take_recipe().unwrap();
        let decoded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &find_alpha).unwrap();
        assert!(!decoded.settings.legacy_paint_coverage);
        let mut replayed = base.clone();
        decoded.replay(&mut replayed, &mut |_, _| {});
        assert_eq!(replayed.color, live.color);

        let old = StrokeRecipe::from_bytes(&recipe.encode(13), &find_alpha).unwrap();
        assert!(old.settings.legacy_paint_coverage);
        let mut legacy = base.clone();
        old.replay(&mut legacy, &mut |_, _| {});
        assert_ne!(legacy.color, live.color);
        let resaved = StrokeRecipe::from_bytes(&old.to_bytes(), &find_alpha).unwrap();
        assert!(resaved.settings.legacy_paint_coverage);
        resaved.replay(&mut base, &mut |_, _| {});
        assert_eq!(base.color, legacy.color);
    }

    #[test]
    fn jittered_paint_recipe_preserves_the_seed_and_replays_vertex_colors() {
        let jitter = crate::PaintJitter { hue: 25.0, saturation: 18.0, value: 18.0, per_dab: true };
        let base = primitives::icosphere(4, 1.0);
        let mut live = base.clone();
        let mut stroke = Stroke::new(
            BrushSettings { kind: BrushKind::Paint, radius: 0.3, strength: 1.0, ..Default::default() },
            Symmetry { x: true, ..Default::default() },
            false,
        )
        .with_paint_color(Vec3::new(0.75, 0.22, 0.18))
        .with_paint_jitter(jitter, 12345)
        .with_recording();
        sculpt(&mut stroke, &mut live, &path(12));
        let recipe = stroke.take_recipe().unwrap();
        assert_eq!(recipe.paint_seed, 12345);
        assert_eq!(recipe.paint_jitter, jitter);
        let decoded = StrokeRecipe::from_bytes(&recipe.to_bytes(), &|_| None).unwrap();
        assert_eq!(decoded, recipe);
        let mut replayed = base.clone();
        decoded.replay(&mut replayed, &mut |_, _| {});
        assert_eq!(replayed.color, live.color);
        assert_eq!(live.positions, base.positions);

        let old = StrokeRecipe::from_bytes(&recipe.encode(5), &|_| None).unwrap();
        assert_eq!(old.paint_jitter, crate::PaintJitter::default());
        assert_eq!(old.paint_seed, 0);
        let mut flat = base;
        old.replay(&mut flat, &mut |_, _| {});
        assert_ne!(flat.color, live.color);
    }

    #[test]
    fn paint_mask_symmetry_and_grab_brushes_replay() {
        let base = primitives::icosphere(4, 1.0);
        let samples = path(12);
        // Paint changes color and not position.
        let paint = Stroke::new(
            BrushSettings { kind: BrushKind::Paint, radius: 0.3, strength: 1.0, ..Default::default() },
            Symmetry::default(),
            false,
        )
        .with_paint_color(Vec3::new(0.15, 0.4, 0.85))
        .with_recording();
        let mut painted = base.clone();
        let mut stroke = paint;
        sculpt(&mut stroke, &mut painted, &samples);
        assert!(painted.color.iter().any(|c| c.x < 0.5), "the color landed");
        assert_eq!(painted.positions, base.positions, "paint does not move the surface");
        let recipe = stroke.take_recipe().unwrap();
        assert_eq!(recipe.paint, Vec3::new(0.15, 0.4, 0.85));
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.color, painted.color);
        assert_eq!(again.positions, painted.positions);

        // A mask holds the masked side still, and the mask itself is unchanged.
        let mut masked = base.clone();
        for (v, m) in masked.mask.iter_mut().enumerate() {
            if masked.positions[v].x > 0.0 {
                *m = 1.0;
            }
        }
        let mask_before = masked.mask.clone();
        let mut held = masked.clone();
        let mut stroke = Stroke::new(
            BrushSettings { radius: 0.35, strength: 1.0, ..Default::default() },
            Symmetry::default(),
            false,
        )
        .with_recording();
        sculpt(&mut stroke, &mut held, &samples);
        assert_eq!(held.mask, mask_before, "a Draw stroke does not change the mask");
        assert!(
            mask_before.iter().enumerate().all(|(v, m)| *m < 1.0 || held.positions[v] == masked.positions[v]),
            "fully masked points stay put"
        );
        let recipe = stroke.take_recipe().unwrap();
        let mut again = masked.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, held.positions);
        assert_eq!(again.mask, held.mask);
        let _ = mask_before;

        // The Mask brush changes the mask.
        assert_replays(
            Stroke::new(
                BrushSettings { kind: BrushKind::Mask, radius: 0.3, strength: 1.0, ..Default::default() },
                Symmetry::default(),
                false,
            )
            .with_recording(),
            &base,
            &samples,
        );

        // Mirror about a centre that is not the origin.
        let center = Vec3::new(2.5, -0.4, 0.7);
        let mut data = base.to_data();
        for p in &mut data.positions {
            *p += center;
        }
        let off = Mesh::from_data(data);
        let off_samples: Vec<StrokeSample> = samples
            .iter()
            .map(|s| StrokeSample { position: s.position + center, normal: s.normal, pressure: s.pressure })
            .collect();
        let mut live = off.clone();
        let mut stroke = Stroke::new(
            BrushSettings { radius: 0.3, strength: 0.8, ..Default::default() },
            Symmetry { x: true, ..Default::default() },
            false,
        )
        .with_symmetry_center(center)
        .with_recording();
        sculpt(&mut stroke, &mut live, &off_samples);
        let recipe = stroke.take_recipe().unwrap();
        assert_eq!(recipe.center, center);
        let moved = |side: f32| {
            live.positions
                .iter()
                .zip(&off.positions)
                .any(|(p, o)| (p.x - center.x) * side > 0.05 && p.distance(*o) > 1e-4)
        };
        assert!(moved(1.0) && moved(-1.0), "both sides of the off-centre mirror moved");
        let mut again = off.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, live.positions);

        // Radial copies around Y.
        let mut live = base.clone();
        let mut stroke = Stroke::new(
            BrushSettings { radius: 0.22, strength: 0.9, ..Default::default() },
            Symmetry { radial: 6, radial_axis: Axis::Y, ..Default::default() },
            false,
        )
        .with_recording();
        sculpt(&mut stroke, &mut live, &samples);
        let recipe = stroke.take_recipe().unwrap();
        assert_eq!(recipe.symmetry.radial, 6);
        let mut plain = base.clone();
        let mut one = Stroke::new(
            BrushSettings { radius: 0.22, strength: 0.9, ..Default::default() },
            Symmetry::default(),
            false,
        );
        sculpt(&mut one, &mut plain, &samples);
        let moved_points = |m: &Mesh, from: &Mesh| -> usize {
            (0..m.positions.len()).filter(|&i| m.positions[i].distance(from.positions[i]) > 1e-5).count()
        };
        assert!(moved_points(&live, &base) > moved_points(&plain, &base), "radial copies reach more of the surface");
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        assert_eq!(again.positions, live.positions);

        // Grab-like brushes: the drag between samples is the stroke.
        let drag = [
            StrokeSample { position: Vec3::Y, normal: Vec3::Y, pressure: 1.0 },
            StrokeSample { position: Vec3::new(0.25, 0.95, 0.05).normalize(), normal: Vec3::Y, pressure: 1.0 },
        ];
        for kind in [BrushKind::TopoMove, BrushKind::KelvinTwist, BrushKind::KelvinScale] {
            let mut live = base.clone();
            let mut stroke = Stroke::new(
                BrushSettings { kind, radius: 0.4, strength: 1.0, ..Default::default() },
                Symmetry::default(),
                false,
            )
            .with_view(Vec3::NEG_Z)
            .with_recording();
            sculpt(&mut stroke, &mut live, &drag);
            assert_ne!(live.positions, base.positions, "{kind:?} moved the surface");
            let recipe = stroke.take_recipe().unwrap();
            let mut again = base.clone();
            recipe.replay(&mut again, &mut |_, _| {});
            assert_eq!(again.positions, live.positions, "{kind:?} replays exactly");
        }
    }

    #[test]
    fn a_saved_alpha_matches_after_quantizing_and_renaming() {
        let mut raw = vec![0.1f32; 64];
        raw[0] = 0.1234567;
        raw[9] = 0.987654;
        raw[40] = 0.5;
        let original = Alpha { name: "Capture 1".into(), size: 8, data: raw.clone() };
        let id = alpha_fingerprint(&original);
        let mut renamed = original.clone();
        renamed.name = "Not the saved name".into();
        assert_eq!(alpha_fingerprint(&renamed), id, "the name is not part of the identity");
        // What opening the project does: store u16, read back as f32.
        let stored: Vec<f32> = raw.iter().map(|&v| Alpha::quantize_u16(v) as f32 / 65535.0).collect();
        let loaded_alpha = Alpha { name: "Capture 1".into(), size: 8, data: stored };
        assert_eq!(alpha_fingerprint(&loaded_alpha), id, "the stored pixels still match");
        assert_ne!(
            legacy_alpha_fingerprint(&original),
            legacy_alpha_fingerprint(&loaded_alpha),
            "the old raw-bit fingerprint does not survive the save"
        );
        // Every stored code round-trips, so the hash can't drift on open.
        for q in 0u32..=65535 {
            let v = q as f32 / 65535.0;
            assert_eq!(u32::from(Alpha::quantize_u16(v)), q);
        }
        let recipe = StrokeRecipe {
            settings: BrushSettings::default(),
            invert: false,
            symmetry: Symmetry::default(),
            center: Vec3::ZERO,
            view: Vec3::ZERO,
            grab_through: false,
            paint: Vec3::ONE,
            paint_jitter: Default::default(),
            paint_seed: 0,
            rotate_jitter_seed: 0,
            legacy_alpha: false,
            alpha: Some(AlphaStamp {
                rotation: 0.2,
                follow_stroke: true,
                invert: true,
                ..AlphaStamp::new(Arc::new(original.clone()))
            }),
            vdm: None,
            events: vec![],
        };
        let found = Arc::new(loaded_alpha);
        let find = |q: AlphaLookup| q.matches(&found).then(|| found.clone());
        let back = StrokeRecipe::from_bytes(&recipe.to_bytes(), &find).expect("version 3 finds the renamed pixels");
        assert!(back.alpha.as_ref().is_some_and(|a| a.invert));
        // Version 2 encodes without invert byte and decodes with invert = false.
        let v2 = recipe.encode(2);
        let back_v2 = StrokeRecipe::from_bytes(&v2, &find).expect("version 2 reads");
        assert_eq!(back_v2.alpha.as_ref().map(|a| a.invert), Some(false));
        // Version 1 still reads, and still needs the name plus the old fingerprint.
        let v1 = recipe.encode(1);
        assert_eq!(v1[4], 1);
        assert!(StrokeRecipe::from_bytes(&v1, &find).is_err(), "version 1 does not match the quantized image");
        let exact = Arc::new(original);
        let find_v1 = |q: AlphaLookup| q.matches(&exact).then(|| exact.clone());
        assert!(StrokeRecipe::from_bytes(&v1, &find_v1).is_ok(), "version 1 still reads the original image");
    }

    /// Positions after a stroke, minus the positions before it, for the
    /// points that moved.
    fn stored(before: &Mesh, after: &Mesh) -> SurfaceChange {
        let mut rows: Vec<(u32, Vec3)> = before
            .positions
            .iter()
            .zip(&after.positions)
            .enumerate()
            .filter(|(_, (a, b))| *a != *b)
            .map(|(i, (a, b))| (i as u32, *b - *a))
            .collect();
        rows.sort_unstable_by_key(|row| row.0);
        SurfaceChange {
            vertices: rows.iter().map(|row| row.0).collect(),
            deltas: rows.iter().map(|row| row.1).collect(),
            colors: Vec::new(),
            applied: 1.0,
        }
    }

    #[test]
    fn resculpting_one_stroke_leaves_the_later_stroke_stored() {
        let base = primitives::icosphere(4, 1.0);
        let samples = path(24);
        let settings = BrushSettings { radius: 0.22, strength: 0.8, ..Default::default() };
        let mut mesh = base.clone();
        let mut stroke = Stroke::new(settings, Symmetry::default(), false).with_recording();
        sculpt(&mut stroke, &mut mesh, &samples);
        let recipe = stroke.take_recipe().unwrap();
        let first = stored(&base, &mesh);
        let after_first = mesh.clone();

        let later_samples: Vec<StrokeSample> = samples
            .iter()
            .map(|sample| StrokeSample {
                position: (sample.position + Vec3::new(0.0, 0.05, 0.2)).normalize(),
                normal: (sample.position + Vec3::new(0.0, 0.05, 0.2)).normalize(),
                pressure: sample.pressure,
            })
            .collect();
        let mut second = Stroke::new(settings, Symmetry::default(), false);
        sculpt(&mut second, &mut mesh, &later_samples);
        let later = stored(&after_first, &mesh);
        assert!(!later.vertices.is_empty());

        let mut edited = recipe.clone();
        edited.settings.radius = 0.4;
        edited.settings.strength = 0.3;
        edited.retarget_plan(&recipe.settings);
        let mut peeled = mesh.clone();
        super::add_share(&mut peeled, &first, -1.0);
        super::add_share(&mut peeled, &later, -1.0);
        let peel = peeled.positions.iter().zip(&base.positions).map(|(a, b)| (*a - *b).length()).fold(0.0f32, f32::max);
        let mut again = mesh.clone();
        let new = resculpt(&mut again, &first, std::slice::from_ref(&later), 1.0, &edited, &mut |_, _| {});
        assert_ne!(new.deltas, first.deltas);

        assert!(peel < 1e-5, "taking the strokes off returns the surface they were drawn on (worst {peel})");
        // Replay on that surface, not on a saved copy: a few ulps in the base
        // can move a vertex across a dab's edge.
        let mut fresh = peeled;
        edited.replay(&mut fresh, &mut |_, _| {});
        super::add_share(&mut fresh, &later, later.applied);
        fresh.update_after_move(&new.vertices);
        for (a, b) in fresh.positions.iter().zip(&again.positions) {
            assert!((*a - *b).length() < 1e-5, "re-sculpt matches a fresh replay plus the later stroke");
        }
    }
}
