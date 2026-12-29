struct View {
    transform: vec4f,
    style: vec4f,
}
@group(0) @binding(0) var<uniform> view: View;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec3f,
    @location(2) barycentric: vec3f,
    @location(3) height: f32,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, @location(0) point: vec3f, @location(1) color: vec4f, @location(2) height: f32) -> Vertex {
    let xy = (point.xy - view.transform.xy) * view.transform.zw;
    var weights = vec3f(0.);
    weights[index % 3u] = 1.;
    return Vertex(vec4f(xy, point.z, 1.), point.xy, color.rgb, weights, height);
}

@fragment
fn fragment(v: Vertex) -> @location(0) vec4f {
    let pattern = fract(v.uv * 8.) < vec2f(0.5);
    let checker = select(0.52, 0.88, pattern.x == pattern.y);
    // Shade signed displacement relative to entry. Derivatives in UV units
    // keep the light fixed as the user zooms. Exaggerate shallow relief only in sculpt mode.
    let slope = vec2f(dpdx(v.height), dpdy(v.height)) / max(fwidth(v.uv), vec2f(1e-8));
    let light = dot(normalize(vec3f(slope * 6., 1.)), vec3f(0.5, 0.7, 0.));
    let sculpt = view.style.z > 0.;
    let relief = clamp(light + sign(v.height) * sqrt(abs(v.height) * 80.), -0.6, 0.6);
    let base = v.color * select(0.87, checker, view.style.y > 0.);
    let shaded = mix(base * 0.75, vec3f(select(0., 1., relief > 0.)), abs(relief));
    let fill = select(base, shaded, sculpt);
    let distance = v.barycentric / max(fwidth(v.barycentric), vec3f(1e-8));
    let edge = min(distance.x, min(distance.y, distance.z));
    let coverage = 1. - smoothstep(0., max(0.01, 0.85 * view.style.x), edge);
    return vec4f(mix(fill, vec3f(0.11, 0.17, 0.21), select(0., coverage, view.style.x > 0.)), 1.);
}
