// Signed distances match the analytic primitives in oxy-vdb's model evaluator.
struct SdfShape {
    center_blend: vec4<f32>,
    inverse_rotation: vec4<f32>,
    parameters: vec4<f32>,
    codes: vec4<u32>,
};

struct SdfUniforms {
    inverse: mat4x4<f32>,
    lower: vec4<f32>,
    upper: vec4<f32>,
    origin_pixel: vec4<f32>,
    rect: vec4<f32>,
    flags: vec4<u32>,
    shapes: array<SdfShape, 16>,
};

@group(1) @binding(8) var<uniform> sdf: SdfUniforms;

struct SdfVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sdf(@builtin(vertex_index) index: u32) -> SdfVertex {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0, 0), vec2<f32>(1, 0), vec2<f32>(1, 1),
        vec2<f32>(0, 0), vec2<f32>(1, 1), vec2<f32>(0, 1)
    );
    let ndc = mix(sdf.rect.xy, sdf.rect.zw, corners[index]);
    return SdfVertex(vec4<f32>(ndc, 0.0, 1.0), ndc);
}

fn sdf_distance(shape: SdfShape, point: vec3<f32>) -> f32 {
    let offset = point - shape.center_blend.xyz;
    let q = shape.inverse_rotation;
    let p = offset + 2.0 * cross(q.xyz, cross(q.xyz, offset) + q.w * offset);
    let size = shape.parameters;
    switch shape.codes.x {
        case 0u: { return length(p) - size.x; }
        case 2u: {
            let d = vec2<f32>(length(p.xz), abs(p.y)) - size.xy;
            return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
        }
        case 3u: {
            let d = p - vec3<f32>(0, clamp(p.y, -size.y, size.y), 0);
            return length(d) - size.x;
        }
        default: {
            // A plain box carries a zero corner radius.
            let d = abs(p) - size.xyz + size.w;
            return length(max(d, vec3<f32>(0.0))) + min(max(d.x, max(d.y, d.z)), 0.0) - size.w;
        }
    }
}

fn sdf_smooth_min(a: f32, b: f32, width: f32) -> f32 {
    let hard = min(a, b);
    let overlap = width - abs(a - b);
    if (overlap > 0.0) {
        return hard - (0.25 * overlap) * (overlap / width);
    }
    return hard;
}

fn sdf_field(p: vec3<f32>) -> f32 {
    // The CPU skips operations before the first enabled Add.
    var field = sdf_distance(sdf.shapes[0], p);
    for (var i = 1u; i < sdf.flags.x; i++) {
        let shape = sdf.shapes[i];
        let d = sdf_distance(shape, p);
        let width = shape.center_blend.w;
        switch shape.codes.y {
            case 1u: { field = -sdf_smooth_min(-field, d, width); }
            case 2u: { field = -sdf_smooth_min(-field, -d, width); }
            default: { field = sdf_smooth_min(field, d, width); }
        }
    }
    return field;
}

fn sdf_interval(near: vec3<f32>, dir: vec3<f32>, limit: f32) -> vec2<f32> {
    var start = 0.0;
    var end = limit;
    for (var axis = 0u; axis < 3u; axis++) {
        let lo = sdf.lower[axis] - near[axis];
        let hi = sdf.upper[axis] - near[axis];
        if (abs(dir[axis]) < 1e-8) {
            if (lo > 0.0 || hi < 0.0) {
                return vec2<f32>(1.0, 0.0);
            }
        } else {
            let a = lo / dir[axis];
            let b = hi / dir[axis];
            start = max(start, min(a, b));
            end = min(end, max(a, b));
        }
    }
    return vec2<f32>(start, end);
}

struct SdfFragment {
    @location(0) color: vec4<f32>,
    @location(1) normal_depth: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_sdf(input: SdfVertex) -> SdfFragment {
    let a = sdf.inverse * vec4<f32>(input.ndc, 0.0, 1.0);
    let b = sdf.inverse * vec4<f32>(input.ndc, 1.0, 1.0);
    let near = a.xyz / a.w;
    let ray = b.xyz / b.w - near;
    let limit = length(ray);
    let dir = ray / limit;
    let interval = sdf_interval(near, dir, limit);
    let world_origin = sdf.origin_pixel.xyz;
    let view_near = -(u.view * vec4<f32>(near + world_origin, 1.0)).z;
    let depth_per_step = -(u.view * vec4<f32>(dir, 0.0)).z;
    let epsilon = sdf.lower.w;
    var t = interval.x;
    for (var step = 0u; step < 160u && t <= interval.y; step++) {
        let p = near + dir * t;
        let pixel_scale = sdf.origin_pixel.w * select(max(view_near + t * depth_per_step, 0.0), 1.0, u.lighting.up.w > 0.5);
        let tolerance = max(epsilon, min(0.15 * pixel_scale, 0.001));
        let d = sdf_field(p);
        if (abs(d) <= tolerance) {
            let h = 2.0 * tolerance;
            let axes = mat3x3<f32>(vec3<f32>(h, 0, 0), vec3<f32>(0, h, 0), vec3<f32>(0, 0, h));
            let gradient = vec3<f32>(
                sdf_field(p + axes[0]) - sdf_field(p - axes[0]),
                sdf_field(p + axes[1]) - sdf_field(p - axes[1]),
                sdf_field(p + axes[2]) - sdf_field(p - axes[2])
            );
            // A zero without any interior is not a surface, such as two
            // identical solids in a hard subtraction.
            let g2 = dot(gradient, gradient);
            if (g2 > tolerance * tolerance * 0.01) {
                let normal = gradient * inverseSqrt(g2);
                if (d < 0.0 || sdf_field(p - normal * h) < 0.0) {
                    let world = p + world_origin;
                    let clip = u.view_proj * vec4<f32>(world, 1.0);
                    let view = (u.view * vec4<f32>(world, 1.0)).xyz;
                    let front = dot(normal, dir) <= 0.0;
                    let n = normalize((u.view * vec4<f32>(select(-normal, normal, front), 0.0)).xyz);
                    let cap = textureSampleLevel(matcap_tex, matcap_sampler, matcap_uv(n), i32(sdf.flags.y), 0.0).rgb;
                    var color = light_viewport_matcap(cap, n, view, world, normal, front, input.clip.xy);
                    if (sdf.flags.z != 0u) {
                        color = preview_glaze(color);
                    }
                    if (!front) {
                        color *= vec3<f32>(0.35, 0.35, 0.45);
                    }
                    return SdfFragment(vec4<f32>(color, 1.0), vec4<f32>(n, -view.z), clamp(clip.z / clip.w, 0.0, 1.0));
                }
            }
            t += 2.0 * tolerance;
        } else {
            // Smooth min and max remain Lipschitz. The margin covers f32
            // error and works both outside and inside a solid.
            t += 0.9 * abs(d);
        }
    }
    discard;
}
