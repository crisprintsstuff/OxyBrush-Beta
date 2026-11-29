//! Reference data for 3D Gaussian captures.
use glam::{Quat, Vec3};

pub const MAX_SPLATS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaussian {
    pub center: Vec3,
    pub radius: Vec3,
    pub rotation: Quat,
    pub color: Vec3,
    pub opacity: f32,
}

impl Gaussian {
    pub fn valid(self) -> bool {
        self.center.is_finite()
            && self.center.abs().max_element() <= 1e8
            && self.radius.is_finite()
            && self.radius.min_element() > 0.0
            && self.radius.max_element() <= 1e6
            && self.rotation.is_finite()
            && (self.rotation.length_squared() - 1.0).abs() < 1e-3
            && self.color.cmpge(Vec3::ZERO).all()
            && self.color.cmple(Vec3::ONE).all()
            && (0.0..=1.0).contains(&self.opacity)
    }
}
