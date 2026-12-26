use glam::Vec3;

use super::MAX_SHAPES;

/// Boolean join color policy. Independent of the distance field and mesh smoothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorBlendMode {
    /// All older recipes and the compatibility APIs.
    #[default]
    Legacy,
    /// Smooth transitions through the full width of either blend profile.
    Continuous,
}

/// Borrow the stack's original style indices together with a recipe-wide color mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance<'a> {
    pub styles: &'a OperandStyles,
    pub mode: ColorBlendMode,
}

/// A saved sRGB swatch and whether this operand paints the preceding solid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OperandStyle {
    pub color: Option<[u8; 3]>,
    pub paint_only: bool,
}

impl OperandStyle {
    pub fn linear_color(self) -> Option<Vec3> {
        self.color.map(|rgb| {
            Vec3::from_array(rgb.map(|c| {
                let c = f32::from(c) / 255.0;
                if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
            }))
        })
    }
}

/// Styles indexed by original stack order, including disabled operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperandStyles {
    pub shapes: [OperandStyle; MAX_SHAPES],
    pub groups: [OperandStyle; MAX_SHAPES],
}

impl Default for OperandStyles {
    fn default() -> Self {
        Self { shapes: [OperandStyle::default(); MAX_SHAPES], groups: [OperandStyle::default(); MAX_SHAPES] }
    }
}

impl OperandStyles {
    pub fn appearance(&self, mode: ColorBlendMode) -> Appearance<'_> {
        Appearance { styles: self, mode }
    }

    pub fn is_empty(&self) -> bool {
        self.shapes.iter().chain(&self.groups).all(|s| s.color.is_none() && !s.paint_only)
    }
}
