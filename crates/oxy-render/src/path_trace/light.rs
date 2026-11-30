//! Light capture and direct-light sampling for the Presentation tracer.

use super::{Random, Ray};
use crate::{
    Camera,
    lighting::{CameraFrame, LightKind, Lighting, SceneFrame},
};
use glam::Vec3;
use oxy_mesh::Aabb;
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Environment {
    Studio,
    Viewport { sky: Vec3, ground: Vec3 },
}

#[derive(Clone, PartialEq)]
pub struct TraceLighting {
    pub(super) lights: Vec<Light>,
    pub(super) environment: Environment,
}

impl Default for TraceLighting {
    fn default() -> Self {
        Self { lights: Vec::new(), environment: Environment::Studio }
    }
}

impl TraceLighting {
    /// Reuse the viewport rig's world positions, colors and scene-relative
    /// power. Camera-relative lights use the saved shot's camera frame.
    pub fn from_viewport(rig: &Lighting, bounds: Aabb, camera: &Camera) -> Self {
        if !rig.enabled {
            return Self::default();
        }
        let scene = SceneFrame::from_bounds(bounds.min, bounds.max);
        let frame = CameraFrame::new(camera.forward(), camera.up());
        let lights = rig
            .lights
            .iter()
            .filter(|light| light.on && light.intensity > 0.0)
            .map(|light| {
                let position = light.world_position(&scene, &frame);
                let radius =
                    if light.kind == LightKind::Area { light.size.clamp(0.0, 4.0) * scene.size * 0.5 } else { 0.0 };
                let cone = light.cone.clamp(1.0, 89.0).to_radians();
                Light {
                    kind: light.kind,
                    position,
                    axis: if light.kind == LightKind::Sun {
                        light.sun_direction(&frame)
                    } else {
                        (light.world_aim(&scene, &frame) - position).normalize_or(Vec3::NEG_Y)
                    },
                    power: Vec3::from_array(light.color) * light.intensity,
                    radius,
                    scale: scene.size,
                    falloff: light.falloff.clamp(0.0, 4.0),
                    outer: cone.cos(),
                    inner: (cone * (1.0 - light.cone_edge.clamp(0.0, 1.0))).cos(),
                    shadows: rig.shadows && light.shadows,
                }
            })
            .collect();
        let environment = Environment::Viewport {
            sky: Vec3::from_array(rig.sky) * rig.ambient,
            ground: Vec3::from_array(rig.ground) * rig.ambient,
        };
        Self { lights, environment }
    }

    pub(super) fn environment(&self, direction: Vec3) -> Vec3 {
        match self.environment {
            Environment::Studio => {
                let key = direction.dot(studio_key()).max(0.0).powi(8);
                let fill = direction.dot(studio_fill()).max(0.0).powi(4);
                Vec3::splat(0.10 + 0.20 * direction.y.max(0.0) + 2.8 * key + 0.65 * fill)
            }
            Environment::Viewport { sky, ground } => ground.lerp(sky, 0.5 * (1.0 + direction.y)),
        }
    }

    pub(super) fn sample_environment(&self, random: &mut Random) -> Vec3 {
        if self.environment != Environment::Studio {
            return direction_about(Vec3::Y, 2.0 * random.next() - 1.0, TAU * random.next());
        }
        let choose = random.next();
        let u = random.next();
        let angle = TAU * random.next();
        if choose < 0.25 {
            direction_about(Vec3::Y, 2.0 * u - 1.0, angle)
        } else if choose < 0.50 {
            direction_about(Vec3::Y, u.sqrt(), angle)
        } else if choose < 0.90 {
            direction_about(studio_key(), u.powf(1.0 / 9.0), angle)
        } else {
            direction_about(studio_fill(), u.powf(1.0 / 5.0), angle)
        }
    }

    pub(super) fn environment_pdf(&self, direction: Vec3) -> f32 {
        let uniform = 1.0 / (4.0 * PI);
        if self.environment != Environment::Studio {
            return uniform;
        }
        0.25 * uniform
            + 0.25 * direction.y.max(0.0) / PI
            + 0.40 * (9.0 / TAU) * direction.dot(studio_key()).max(0.0).powi(8)
            + 0.10 * (5.0 / TAU) * direction.dot(studio_fill()).max(0.0).powi(4)
    }
}

// Unit axes for the procedural studio's key and fill lobes.
fn studio_key() -> Vec3 {
    Vec3::new(-0.48, 0.75, 0.45).normalize()
}

fn studio_fill() -> Vec3 {
    Vec3::new(0.83, 0.44, -0.34).normalize()
}

fn direction_about(axis: Vec3, cosine: f32, phi: f32) -> Vec3 {
    let (tangent, bitangent) = axis.any_orthonormal_pair();
    let sine = (1.0 - cosine * cosine).max(0.0).sqrt();
    let (sin, cos) = phi.sin_cos();
    axis * cosine + (tangent * cos + bitangent * sin) * sine
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Light {
    pub(super) kind: LightKind,
    pub(super) position: Vec3,
    pub(super) axis: Vec3,
    pub(super) power: Vec3,
    pub(super) radius: f32,
    pub(super) scale: f32,
    pub(super) falloff: f32,
    pub(super) outer: f32,
    pub(super) inner: f32,
    pub shadows: bool,
}

pub(super) struct LightSample {
    pub direction: Vec3,
    pub distance: f32,
    pub radiance: Vec3,
    /// Solid-angle density for a finite disk, or zero for a delta light.
    pub pdf: f32,
}

impl Light {
    pub fn sample(self, point: Vec3, random: &mut Random) -> Option<LightSample> {
        if self.kind == LightKind::Sun {
            return Some(LightSample { direction: self.axis, distance: f32::INFINITY, radiance: self.power, pdf: 0.0 });
        }
        let mut position = self.position;
        if self.radius > 0.0 {
            let (radius, angle) = random.disk();
            let (tangent, bitangent) = self.axis.any_orthonormal_pair();
            let (sin, cos) = angle.sin_cos();
            position += (tangent * cos + bitangent * sin) * (radius * self.radius);
        }
        let offset = position - point;
        let distance = offset.length();
        if distance <= 1e-6 {
            return None;
        }
        let direction = offset / distance;
        let facing = self.axis.dot(-direction);
        if self.radius > 0.0 {
            let (radiance, pdf) = self.disk_emission(distance, facing)?;
            return Some(LightSample { direction, distance, radiance, pdf });
        }
        let cone = match self.kind {
            LightKind::Spot if self.inner > self.outer => {
                let t = ((facing - self.outer) / (self.inner - self.outer)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
            LightKind::Spot => {
                if facing >= self.outer {
                    1.0
                } else {
                    0.0
                }
            }
            LightKind::Area => facing.max(0.0),
            _ => 1.0,
        };
        let attenuation = (distance / self.scale).max(0.02).powf(-self.falloff);
        Some(LightSample { direction, distance, radiance: self.power * (cone * attenuation), pdf: 0.0 })
    }

    /// A scattered ray can find the same disk as direct light sampling.
    /// Lights themselves sit outside the visible sculpt geometry.
    pub fn intersect(self, ray: Ray, limit: f32) -> Option<(f32, Vec3, f32)> {
        if self.radius <= 0.0 || !self.shadows {
            return None;
        }
        let facing = self.axis.dot(-ray.direction);
        if facing <= 0.0 {
            return None;
        }
        let distance = (ray.origin - self.position).dot(self.axis) / facing;
        if !(0.0 < distance && distance < limit)
            || (ray.origin + ray.direction * distance).distance_squared(self.position) > self.radius * self.radius
        {
            return None;
        }
        let (radiance, pdf) = self.disk_emission(distance, facing)?;
        Some((distance, radiance, pdf))
    }

    fn disk_emission(self, distance: f32, facing: f32) -> Option<(Vec3, f32)> {
        if facing <= 0.0 {
            return None;
        }
        let area = PI * self.radius * self.radius;
        let radiance = self.power * (self.scale * self.scale / area);
        let pdf = distance * distance / (area * facing);
        (pdf.is_finite() && pdf > 0.0 && radiance.is_finite()).then_some((radiance, pdf))
    }
}
