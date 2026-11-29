// Project the three principal axes using the derivative of the perspective divide.
// Factor their 2D covariance into two ellipse axes (Kerbl et al. 2023, Eq. 5).

struct Placement {
    projection: mat4x4<f32>,
    crop_min_and_opacity: vec4<f32>,
    crop_max: vec4<f32>,
}

@group(1) @binding(0) var<uniform> placement: Placement;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
}

@vertex fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) center: vec3<f32>,
    @location(1) ax: vec3<f32>,
    @location(2) ay: vec3<f32>,
    @location(3) az: vec3<f32>,
    @location(4) rgba: vec4<f32>,
) -> VertexOut {
    let corners = array<vec2<f32>, 6>(
        vec2(-3.0, -3.0), vec2(3.0, -3.0), vec2(-3.0, 3.0),
        vec2(-3.0, 3.0), vec2(3.0, -3.0), vec2(3.0, 3.0)
    );
    let transform = placement.projection;
    let clip = transform * vec4(center, 1.0);
    var out: VertexOut;
    out.local = corners[index];
    out.color = rgba;
    if any(center < placement.crop_min_and_opacity.xyz) || any(center > placement.crop_max.xyz) || clip.w <= 0.0001 || clip.z <= 0.0 || clip.z >= clip.w {
        out.position = vec4(2.0, 2.0, 1.0, 1.0);
        return out;
    }
    let projected = clip.xy / clip.w;
    let px = transform * vec4(ax, 0.0);
    let py = transform * vec4(ay, 0.0);
    let pz = transform * vec4(az, 0.0);
    let dx = (px.xy - projected * px.w) / clip.w;
    let dy = (py.xy - projected * py.w) / clip.w;
    let dz = (pz.xy - projected * pz.w) / clip.w;
    let sx = vec3(dx.x, dy.x, dz.x);
    let sy = vec3(dx.y, dy.y, dz.y);
    let l00 = sqrt(max(dot(sx, sx), 1e-12));
    let l10 = dot(sx, sy) / l00;
    let l11 = sqrt(max(dot(sy, sy) - l10 * l10, 1e-12));
    let extent = vec2(l00 * out.local.x, l10 * out.local.x + l11 * out.local.y);
    out.position = vec4(clip.xy + clamp(extent, vec2(-6.0), vec2(6.0)) * clip.w, clip.z, clip.w);
    return out;
}

@fragment fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    let weight = placement.crop_min_and_opacity.w * input.color.a * exp(-0.5 * dot(input.local, input.local));
    if weight < 0.003 {
        discard;
    }
    return vec4(input.color.rgb, min(0.99, weight));
}
