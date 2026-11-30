//! Dielectric reflection and refraction for Presentation renders.
//! Fresnel, thin dielectric and visible-normal sampling follow PBRT 4e,
//! "Specular Reflection and Transmission", "Dielectric BSDF".

use super::{Random, bsdf::visible_normal, linear_from_srgb};
use crate::GlassMaterial;
use glam::Vec3;

#[derive(Clone, Copy)]
pub(super) struct Dielectric {
    ior: f32,
    alpha: f32,
    tint: Vec3,
    extinction: Vec3,
    closed: bool,
}

impl From<GlassMaterial> for Dielectric {
    fn from(glass: GlassMaterial) -> Self {
        let tint = linear_from_srgb(Vec3::from_array(glass.tint.map(|channel| f32::from(channel) / 255.0)));
        Self {
            ior: glass.ior,
            alpha: glass.roughness.powi(2),
            tint: if glass.exit_refraction && glass.absorption > 0.0 { Vec3::ONE } else { tint },
            extinction: -tint.max(Vec3::splat(1e-5)).map(f32::ln) * glass.absorption,
            closed: glass.exit_refraction,
        }
    }
}

pub(super) struct Interface {
    pub material: u32,
    pub front: bool,
    pub normal: Vec3,
    pub geometric: Vec3,
    pub incoming: Vec3,
}

#[derive(Default)]
pub(super) struct Mediums {
    // No allocations on the ray path. The tracer takes at most eight steps.
    stack: [Option<(u32, Dielectric)>; 8],
    count: usize,
}

impl Mediums {
    pub(super) fn attenuation(&self, distance: f32) -> Vec3 {
        self.at(self.count.checked_sub(1))
            .map_or(Vec3::ONE, |(_, medium)| (-medium.extinction * distance).map(f32::exp))
    }

    fn at(&self, index: Option<usize>) -> Option<(u32, Dielectric)> {
        self.stack[index?]
    }

    fn ior(&self, level: Option<usize>) -> f32 {
        self.at(level).map_or(1.0, |(_, medium)| medium.ior)
    }

    pub(super) fn scatter(
        &mut self,
        glass: Dielectric,
        interface: Interface,
        random: &mut Random,
    ) -> Option<(Vec3, Vec3)> {
        let Interface { material, front, normal, geometric, incoming } = interface;
        let top = self.count.checked_sub(1);
        let exiting = !front && self.at(top).is_some_and(|(id, _)| id == material);
        let outside = self.ior(if exiting { self.count.checked_sub(2) } else { top });
        let eta = if !glass.closed || front { outside / glass.ior } else { glass.ior / outside };
        let half = if glass.alpha > 0.0 {
            let (radius, angle) = random.disk();
            visible_normal(normal, -incoming, glass.alpha, [radius * angle.cos(), radius * angle.sin()])
        } else {
            normal
        };
        let cosine = (-incoming).dot(half).clamp(0.0, 1.0);
        let transmission = refract(incoming, half, eta, cosine);
        let reflectance = transmission.map_or(1.0, |(_, cos_t)| fresnel(cosine, cos_t, eta));
        let probability = if glass.closed { reflectance } else { 2.0 * reflectance / (1.0 + reflectance) };
        if random.next() < probability {
            let direction = incoming + 2.0 * cosine * half;
            if direction.dot(geometric) <= 0.0 {
                return None;
            }
            return Some((direction, masking(normal, incoming, direction, glass.alpha)));
        }
        let (direction, _) = transmission?;
        let direction = if glass.closed {
            direction
        } else {
            // A thin surface returns to the surrounding medium at the same
            // point. The rough front and planar back spread transmitted rays.
            let cosine = (-direction).dot(normal).clamp(0.0, 1.0);
            refract(direction, normal, eta.recip(), cosine)?.0
        };
        if direction.dot(geometric) >= 0.0 {
            return None;
        }
        let color = if !glass.closed || front { glass.tint } else { Vec3::ONE };
        if glass.closed {
            if front && self.count < self.stack.len() {
                self.stack[self.count] = Some((material, glass));
                self.count += 1;
            } else if exiting {
                self.count -= 1;
            }
        }
        let radiance = if glass.closed { eta * eta } else { 1.0 };
        Some((direction, color * radiance * masking(normal, incoming, direction, glass.alpha)))
    }
}

fn refract(incoming: Vec3, normal: Vec3, eta: f32, cosine: f32) -> Option<(Vec3, f32)> {
    let sin2 = eta * eta * (1.0 - cosine * cosine).max(0.0);
    if sin2 >= 1.0 {
        return None;
    }
    let out_cosine = (1.0 - sin2).sqrt();
    let direction = (eta * incoming + (eta * cosine - out_cosine) * normal).normalize_or(incoming);
    Some((direction, out_cosine))
}

fn fresnel(incident: f32, transmitted: f32, eta: f32) -> f32 {
    if (eta - 1.0).abs() <= f32::EPSILON {
        return 0.0;
    }
    let perpendicular = (eta * incident - transmitted) / (eta * incident + transmitted);
    let parallel = (incident - eta * transmitted) / (incident + eta * transmitted);
    0.5 * (perpendicular * perpendicular + parallel * parallel)
}

fn masking(normal: Vec3, incoming: Vec3, outgoing: Vec3, alpha: f32) -> Vec3 {
    // G2/G1 for sampling the visible microfacet distribution.
    let i = normal.dot(-incoming).abs();
    let o = normal.dot(outgoing).abs();
    let a2 = alpha * alpha;
    let smith = |cos: f32| (a2 + (1.0 - a2) * cos * cos).sqrt();
    let value = (i + smith(i)) * o / (i * smith(o) + o * smith(i));
    Vec3::splat(value.clamp(0.0, 1.0))
}
