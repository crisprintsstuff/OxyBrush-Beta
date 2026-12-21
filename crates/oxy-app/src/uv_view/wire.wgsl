// xy converts pixels to clip space, z converts egui points to pixels.
@group(0) @binding(0) var<uniform> screen: vec4f;

struct Stroke {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
    @location(1) local: vec2f,
    @location(2) extent: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) vertex_id: u32, @location(0) a: vec2f,
          @location(1) b: vec2f, @location(2) radius: f32, @location(3) color: vec4f) -> Stroke {
    let delta = (b - a) * screen.z;
    let len = length(delta);
    // A point is a round stroke of length zero.
    let axis = select(vec2f(1.0, 0.0), delta / max(len, 0.0001), len > 0.0001);
    let r = radius * screen.z;
    let margin = r + 0.5;
    let local = vec2f(select(-margin, len + margin, vertex_id >= 2u),
                      select(-margin, margin, (vertex_id & 1u) != 0u));
    let pixel = a * screen.z + axis * local.x + vec2f(-axis.y, axis.x) * local.y;
    return Stroke(vec4f(pixel * screen.xy + vec2f(-1.0, 1.0), 0.0, 1.0), color, local, vec2f(len, r));
}

@fragment
fn fragment(in: Stroke) -> @location(0) vec4f {
    let nearest = vec2f(clamp(in.local.x, 0.0, in.extent.x), 0.0);
    let coverage = clamp(in.extent.y + 0.5 - distance(in.local, nearest), 0.0, 1.0);
    return in.color * coverage;
}
