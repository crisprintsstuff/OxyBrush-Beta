//! glTF metallic-roughness using a Lambertian diffuse and a GGX specular lobe.

use super::{Random, linear_from_srgb};
use glam::Vec3;
use oxy_mesh::render_material::RenderMaterial;
use std::f32::consts::PI;

#[derive(Clone, Copy)]
pub(super) struct Material {
    pub(super) color: Vec3,
    pub(super) alpha: f32,
    pub(super) metallic: f32,
    pub(super) emission: f32,
}

impl From<RenderMaterial> for Material {
    fn from(material: RenderMaterial) -> Self {
        Self {
            color: linear_from_srgb(Vec3::from_array(material.base_color.map(|c| f32::from(c) / 255.0))),
            alpha: material.roughness.powi(2),
            metallic: material.metallic,
            emission: material.emission,
        }
    }
}

impl Material {
    pub(super) fn surface(self, paint: Vec3, normal: Vec3, outgoing: Vec3) -> Surface {
        let color = self.color * paint;
        let f0 = Vec3::splat(0.04).lerp(color, self.metallic);
        Surface {
            normal,
            outgoing,
            alpha: self.alpha,
            f0,
            diffuse: color * (1.0 - self.metallic),
            // Reserve more scattering samples for metals, while maintaining
            // support for diffuse and reflected energy on mixed surfaces.
            specular_weight: 0.25 + 0.75 * self.metallic,
            emission: self.color * self.emission,
        }
    }
}

pub(super) struct Surface {
    normal: Vec3,
    outgoing: Vec3,
    alpha: f32,
    f0: Vec3,
    diffuse: Vec3,
    specular_weight: f32,
    pub emission: Vec3,
}

impl Surface {
    /// Reflectance times the incident cosine and the mixture PDF. Use the
    /// correlated Smith masking term and Schlick Fresnel from the glTF
    /// metallic-roughness model.
    pub fn evaluate(&self, incoming: Vec3) -> (Vec3, f32) {
        let nv = self.normal.dot(self.outgoing).max(0.0);
        let nl = self.normal.dot(incoming).max(0.0);
        if nv <= 0.0 || nl <= 0.0 {
            return (Vec3::ZERO, 0.0);
        }
        let half = (incoming + self.outgoing).normalize_or(self.normal);
        let nh = self.normal.dot(half).clamp(0.0, 1.0);
        let vh = self.outgoing.dot(half).clamp(0.0, 1.0);
        let a2 = self.alpha * self.alpha;
        // Rearranged to keep the a2 term when N·H is nearly 1.
        let d = 1.0 - nh * nh + a2 * nh * nh;
        let distribution = a2 / (PI * d * d);
        let smith = |cos: f32| (a2 + (1.0 - a2) * cos * cos).sqrt();
        let visibility = 0.5 / (nl * smith(nv) + nv * smith(nl));
        let fresnel = self.f0 + (Vec3::ONE - self.f0) * (1.0 - vh).powi(5);
        let diffuse = self.diffuse * (Vec3::ONE - fresnel) / PI;
        let specular = distribution * visibility * fresnel;
        // The visible-normal half-vector PDF includes Smith G1(v). The
        // reflection Jacobian cancels v·h, leaving D / (2(n·v + Smith(v))).
        let spec_pdf = distribution * (0.5 / (nv + smith(nv)));
        let pdf = (nl / PI) * (1.0 - self.specular_weight) + spec_pdf * self.specular_weight;
        ((diffuse + specular) * nl, pdf)
    }

    pub fn sample(&self, random: &mut Random) -> Vec3 {
        let specular = random.next() < self.specular_weight;
        let (radius, angle) = random.disk();
        let (x, y) = (radius * angle.cos(), radius * angle.sin());
        let (tangent, bitangent) = self.normal.any_orthonormal_pair();
        let world = |v: Vec3| tangent * v.x + bitangent * v.y + self.normal * v.z;
        if !specular {
            return world(Vec3::new(x, y, (1.0 - radius * radius).sqrt()));
        }

        let half = visible_normal(self.normal, self.outgoing, self.alpha, [x, y]);
        2.0 * self.outgoing.dot(half) * half - self.outgoing
    }
}

pub(super) fn visible_normal(normal: Vec3, outgoing: Vec3, alpha: f32, [x, y]: [f32; 2]) -> Vec3 {
    let (tangent, bitangent) = normal.any_orthonormal_pair();
    let world = |v: Vec3| tangent * v.x + bitangent * v.y + normal * v.z;
    // Heitz, "Sampling the GGX Distribution of Visible Normals" (2018),
    // https://jcgt.org/published/0007/04/01/. Stretch the view, sample the projected
    // hemisphere, then undo the stretch on the sampled normal.
    let v = Vec3::new(alpha * tangent.dot(outgoing), alpha * bitangent.dot(outgoing), normal.dot(outgoing))
        .normalize_or(Vec3::Z);
    let t1 = Vec3::new(-v.y, v.x, 0.0).normalize_or(Vec3::X);
    let t2 = v.cross(t1);
    let blend = 0.5 * (1.0 + v.z);
    let y = (1.0 - blend) * (1.0 - x * x).sqrt() + blend * y;
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    let h = t1 * x + t2 * y + v * z;
    world(Vec3::new(h.x * alpha, h.y * alpha, h.z.max(0.0)).normalize_or(Vec3::Z))
}
