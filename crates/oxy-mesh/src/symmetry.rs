use glam::{Mat3, Vec3};

/// Axis for radial symmetry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Axis {
    X,
    #[default]
    Y,
    Z,
}

impl Axis {
    pub fn vector(self) -> Vec3 {
        match self {
            Axis::X => Vec3::X,
            Axis::Y => Vec3::Y,
            Axis::Z => Vec3::Z,
        }
    }
}

/// Mirror planes and the number and axis of radial copies. Callers apply
/// the transforms relative to the piece's symmetry centre.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Symmetry {
    pub x: bool,
    pub y: bool,
    pub z: bool,
    /// Number of radial copies around `radial_axis`; 0 or 1 disables.
    pub radial: u32,
    pub radial_axis: Axis,
}

impl Symmetry {
    /// True if any mirror plane or radial symmetry copy is active.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.x || self.y || self.z || self.radial > 1
    }

    /// Every symmetry transform, the identity first.
    pub fn transforms(&self) -> Vec<Mat3> {
        let n = self.radial.clamp(1, 64);
        let mut out: Vec<Mat3> = (0..n)
            .map(|k| Mat3::from_axis_angle(self.radial_axis.vector(), k as f32 * std::f32::consts::TAU / n as f32))
            .collect();
        for (on, s) in [
            (self.x, Vec3::new(-1.0, 1.0, 1.0)),
            (self.y, Vec3::new(1.0, -1.0, 1.0)),
            (self.z, Vec3::new(1.0, 1.0, -1.0)),
        ] {
            if on {
                let mirror = Mat3::from_diagonal(s);
                let len = out.len();
                for i in 0..len {
                    out.push(mirror * out[i]);
                }
            }
        }
        out
    }
}
