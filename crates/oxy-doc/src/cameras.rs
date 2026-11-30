//! Saved shot data and film gate geometry (RFC 0066).

use glam::Vec3;

pub const MAX_SHOTS: usize = 64;
pub const MAX_SHOT_NAME: usize = 256;
pub const MAX_OUTPUT_SIDE: u32 = 8192;

#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub id: u32,
    pub name: String,
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub focal_mm: f32,
    pub orthographic: bool,
    pub ortho_height: f32,
    pub output: [u32; 2],
    pub focus_depth: f32,
    pub depth_of_field: bool,
    pub f_number: f32,
    pub exposure: f32,
    /// Use the viewport light rig when rendering this shot.
    pub use_viewport_lights: bool,
    pub scene_unit_mm: f32,
}

impl Default for Shot {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Camera".into(),
            target: Vec3::ZERO,
            distance: 4.0,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            focal_mm: 50.0,
            orthographic: false,
            ortho_height: 2.0,
            output: [1920, 1080],
            focus_depth: 4.0,
            depth_of_field: false,
            f_number: 5.6,
            exposure: 0.0,
            use_viewport_lights: false,
            scene_unit_mm: 10.0,
        }
    }
}

impl Shot {
    pub fn aspect(&self) -> f32 {
        self.output[0] as f32 / self.output[1] as f32
    }

    /// Centered output gate inside the 36 × 24 mm sensor.
    pub fn gate_height_mm(&self) -> f32 {
        24.0_f32.min(36.0 / self.aspect())
    }

    pub fn fov_y(&self) -> f32 {
        2.0 * (self.gate_height_mm() / (2.0 * self.focal_mm)).atan()
    }

    /// Fit the output rectangle inside [left, top, width, height].
    pub fn gate(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let width = w.min(h * self.aspect());
        let height = h.min(w / self.aspect());
        [x + (w - width) * 0.5, y + (h - height) * 0.5, width, height]
    }

    pub fn valid(&self) -> bool {
        self.id > 0
            && !self.name.trim().is_empty()
            && self.name.len() <= MAX_SHOT_NAME
            && self.target.is_finite()
            && [self.yaw, self.pitch, self.roll].iter().all(|angle| angle.is_finite())
            && (0.001..=100_000.0).contains(&self.distance)
            && (1.0..=2000.0).contains(&self.focal_mm)
            && (0.001..=1_000_000.0).contains(&self.ortho_height)
            && self.output.iter().all(|side| (16..=MAX_OUTPUT_SIDE).contains(side))
            && (0.001..=1_000_000.0).contains(&self.focus_depth)
            && (0.5..=64.0).contains(&self.f_number)
            && (-12.0..=12.0).contains(&self.exposure)
            && (0.001..=100_000.0).contains(&self.scene_unit_mm)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShotCameras {
    pub shots: Vec<Shot>,
    pub selected: Option<u32>,
}

impl ShotCameras {
    pub fn active(&self) -> Option<&Shot> {
        self.shots.iter().find(|shot| Some(shot.id) == self.selected).or(self.shots.first())
    }

    pub fn valid(&self) -> bool {
        self.shots.len() <= MAX_SHOTS
            && self
                .shots
                .iter()
                .enumerate()
                .all(|(index, shot)| shot.valid() && !self.shots[..index].iter().any(|earlier| earlier.id == shot.id))
            && self.selected.is_none_or(|id| self.shots.iter().any(|shot| shot.id == id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_and_landscape_use_the_same_sensor() {
        let mut shot = Shot::default();
        assert!((shot.gate_height_mm() - 20.25).abs() < 1e-5);
        assert_eq!(shot.gate([10.0, 20.0, 800.0, 800.0]), [10.0, 195.0, 800.0, 450.0]);
        shot.output = [1080, 1920];
        assert_eq!(shot.gate_height_mm(), 24.0);
        assert_eq!(shot.gate([10.0, 20.0, 800.0, 800.0]), [185.0, 20.0, 450.0, 800.0]);
    }
}
