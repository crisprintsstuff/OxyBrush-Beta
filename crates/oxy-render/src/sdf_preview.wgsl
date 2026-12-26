// Signed distances match the analytic primitives in oxy-vdb's model evaluator.
struct SdfShape {
    center_blend: vec4<f32>,
    inverse_rotation: vec4<f32>,
    inverse_scale: vec4<f32>,
    scaled_half_size: vec4<f32>,
    parameters: vec4<f32>,
    bound_half: vec4<f32>,
    color_paint: vec4<f32>,
    codes: vec4<u32>,
    symmetry_blend: vec4<f32>,
};

struct SdfGroup {
    subtree_end: vec4<u32>,
    codes: vec4<u32>,
    blend: vec4<f32>,
    color_override: vec4<f32>,
    symmetry_blend: vec4<f32>,
};

struct SdfUniforms {
    inverse: mat4x4<f32>,
    lower: vec4<f32>,
    upper: vec4<f32>,
    origin_pixel: vec4<f32>,
    rect: vec4<f32>,
    depth_projection: vec4<f32>,
    flags: vec4<u32>,
    matcap_color: vec4<f32>,
    shapes: array<SdfShape, 64>,
    groups: array<SdfGroup, 64>,
    group_count: vec4<u32>,
};

@group(1) @binding(8) var<uniform> sdf: SdfUniforms;
@group(1) @binding(9) var sdf_spline_points: texture_2d<f32>;
@group(2) @binding(8) var sdf_coarse: texture_2d<f32>;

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

fn sdf_chamfer_2d(q: vec2<f32>, width: f32) -> f32 {
    let plane = max(max(q.x, q.y) - width, (q.x + q.y - width) * 0.70710678);
    if (plane <= 0.0) {
        return plane;
    }
    let positive = max(q, vec2<f32>(0.0));
    let excess = max(max(positive.x, positive.y) - width, (positive.x + positive.y - width) * 0.5);
    return length(min(positive, vec2<f32>(excess)));
}

fn sdf_chamfer_3d(q: vec3<f32>, width: f32) -> f32 {
    let sum = q.x + q.y + q.z;
    let lo = min(q.x, min(q.y, q.z));
    let hi = max(q.x, max(q.y, q.z));
    let plane = max(max(hi - width, (sum - lo - width) * 0.70710678), (sum - width) * 0.57735026);
    if (plane <= 0.0) {
        return plane;
    }
    let positive = max(q, vec3<f32>(0.0));
    let sum_pos = positive.x + positive.y + positive.z;
    let lo_pos = max(lo, 0.0);
    let hi_pos = max(hi, 0.0);
    let excess = max(max(hi_pos - width, (sum_pos - lo_pos - width) * 0.5), (sum_pos - width) / 3.0);
    return length(min(positive, vec3<f32>(excess)));
}

fn sdf_box_distance(p: vec3<f32>, half_size: vec3<f32>) -> f32 {
    let d = abs(p) - half_size;
    return length(max(d, vec3<f32>(0.0))) + min(max(d.x, max(d.y, d.z)), 0.0);
}

fn sdf_tapered_span(p: vec3<f32>, a: vec4<f32>, b: vec4<f32>) -> f32 {
    let delta = b.xyz - a.xyz;
    let span = length(delta);
    let rise = b.w - a.w;
    if (span <= abs(rise) || span < 1e-10) {
        return select(length(p - a.xyz) - a.w, length(p - b.xyz) - b.w, rise >= 0.0);
    }
    let direction = delta / span;
    let offset = p - a.xyz;
    let axial = dot(offset, direction);
    let radial = length(offset - direction * axial);
    let tangent = rise / sqrt((span - abs(rise)) * (span + abs(rise)));
    let along = clamp(axial + radial * tangent, 0.0, span);
    let t = along / span;
    return length(offset - direction * along) - (a.w * (1.0 - t) + b.w * t);
}

fn sdf_shape_distance(shape: SdfShape, p: vec3<f32>) -> f32 {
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
        case 5u: {
            // Same radial-height section as the CPU contourer. The caps
            // stay closed, including when one radius is zero.
            let radial = length(p.xz);
            let height = size.z;
            let half_height = height * 0.5;
            let from_bottom = vec2<f32>(radial - size.x, p.y + half_height);
            let side = vec2<f32>(size.y - size.x, height);
            let along = clamp(dot(from_bottom, side) / dot(side, side), 0.0, 1.0);
            let flank = from_bottom - side * along;
            let bottom = vec2<f32>(max(from_bottom.x, 0.0), from_bottom.y);
            let top = vec2<f32>(max(radial - size.y, 0.0), p.y - half_height);
            let distance = sqrt(min(dot(flank, flank), min(dot(bottom, bottom), dot(top, top))));
            let inside = abs(p.y) <= half_height && radial <= size.x + side.x * (from_bottom.y / height);
            return select(distance, -distance, inside);
        }
        case 6u: { return sdf_chamfer_3d(abs(p) - size.xyz + size.w, size.w); }
        case 7u, 8u: {
            let q = vec2<f32>(length(p.xz), abs(p.y)) - size.xy + size.z;
            if (shape.codes.x == 7u) {
                return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - size.z;
            }
            return sdf_chamfer_2d(q, size.z);
        }
        case 9u: {
            // All adjacent samples bound a continuous span of the sweep.
            let row = i32(size.y);
            let count = i32(size.z);
            let first = textureLoad(sdf_spline_points, vec2<i32>(0, row), 0);
            if (size.w > 0.5) {
                var previous = first;
                var best = length(p - first.xyz) - first.w;
                for (var i = 1; i < count; i += 1) {
                    let next = textureLoad(sdf_spline_points, vec2<i32>(i, row), 0);
                    best = min(best, sdf_tapered_span(p, previous, next));
                    previous = next;
                }
                return best;
            }
            var previous = first.xyz;
            let start = p - previous;
            var best = dot(start, start);
            for (var i = 1; i < count; i += 1) {
                let next = textureLoad(sdf_spline_points, vec2<i32>(i, row), 0).xyz;
                let offset = p - previous;
                let delta = next - previous;
                let along = clamp(dot(offset, delta) / max(dot(delta, delta), 1e-20), 0.0, 1.0);
                let d = offset - delta * along;
                best = min(best, dot(d, d));
                previous = next;
            }
            return sqrt(best) - size.x;
        }
        default: {
            return sdf_box_distance(p, size.xyz - size.w) - size.w;
        }
    }
}

fn sdf_distance(shape: SdfShape, offset: vec3<f32>) -> f32 {
    let q = shape.inverse_rotation;
    let local = offset + 2.0 * cross(q.xyz, cross(q.xyz, offset) + q.w * offset);
    let non_uniform = shape.scaled_half_size.w > 0.0;
    if (non_uniform && shape.codes.x == 1u) {
        return sdf_box_distance(local, shape.scaled_half_size.xyz);
    }
    let d = sdf_shape_distance(shape, local * shape.inverse_scale.xyz) * shape.inverse_scale.w;
    if (non_uniform) {
        // Match the CPU field's enclosing-box lower bound.
        return max(d, sdf_box_distance(local, shape.scaled_half_size.xyz));
    }
    return d;
}

fn sdf_blend_min(a: f32, b: f32, width: f32, chamfer: f32) -> f32 {
    let hard = min(a, b);
    if (chamfer > 0.5 && width > 0.0) {
        return min(hard, (a + b - width) * 0.5);
    }
    let overlap = width - abs(a - b);
    if (overlap > 0.0) {
        return hard - (0.25 * overlap) * (overlap / width);
    }
    return hard;
}

fn sdf_push_socket(field: f32, d: f32, gap: f32, width: f32, chamfer: f32) -> f32 {
    if (gap == 0.0) {
        return field;
    }
    return -sdf_blend_min(-field, d - gap, width, chamfer);
}

fn sdf_combine(field: f32, d: f32, operation: u32, width: f32, chamfer: f32, amount: f32, edge: vec2<f32>) -> f32 {
    switch operation {
        case 1u: { return -sdf_blend_min(-field, d, width, chamfer); }
        case 2u: { return -sdf_blend_min(-field, -d, width, chamfer); }
        case 3u, 4u: {
            if (amount == 0.0) { return field; }
            let base = select(field, -field, operation == 4u);
            let side = sdf_blend_min(base, d, width, chamfer);
            let cap = base - amount;
            var relief = max(side, cap);
            if (edge.x > 0.0) {
                relief = min(base, -sdf_blend_min(-side, -cap, min(edge.x, amount), edge.y));
            }
            return select(relief, -relief, operation == 4u);
        }
        case 5u: { return -sdf_blend_min(-field, d - amount, width, chamfer); }
        case 6u: { return select(field, max(field, -field - amount), amount > 0.0); }
        case 7u: { return min(sdf_push_socket(field, d, amount, width, chamfer), d); }
        default: { return sdf_blend_min(field, d, width, chamfer); }
    }
}

// Samples are relative to the trace origin, while the mirror planes
// pass through the world origin.
fn sdf_reflect(p: vec3<f32>, code: u32) -> vec3<f32> {
    var reflected = p;
    let axis = code - 1u;
    reflected[axis] = -p[axis] - 2.0 * sdf.origin_pixel[axis];
    return reflected;
}

fn sdf_rotate(p: vec3<f32>, axis: u32, turn: vec2<f32>) -> vec3<f32> {
    let c = turn.x;
    let s = turn.y;
    switch axis {
        case 1u: { return vec3<f32>(p.x, c * p.y - s * p.z, s * p.y + c * p.z); }
        case 2u: { return vec3<f32>(s * p.z + c * p.x, p.y, c * p.z - s * p.x); }
        default: { return vec3<f32>(c * p.x - s * p.y, s * p.x + c * p.y, p.z); }
    }
}

fn sdf_copy_count(code: u32) -> u32 {
    return max(select(1u, 2u, code != 0u), code >> 2u);
}

fn sdf_next_turn(turn: vec2<f32>, step: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(turn.x * step.x - turn.y * step.y, turn.y * step.x + turn.x * step.y);
}

fn sdf_copy_sample(p: vec3<f32>, code: u32, copy: u32, turn: vec2<f32>) -> vec3<f32> {
    if (copy == 0u) {
        return p;
    }
    if (code < 4u) {
        return sdf_reflect(p, code);
    }
    let axis = code & 3u;
    let origin = sdf.origin_pixel.xyz;
    return sdf_rotate(p, axis, turn) + (sdf_rotate(origin, axis, turn) - origin);
}

fn sdf_operand_distance(shape: SdfShape, p: vec3<f32>) -> f32 {
    let code = shape.codes.w;
    let count = sdf_copy_count(code);
    let blend = shape.symmetry_blend;
    var d = 1e30;
    var copy = 0u;
    var turn = vec2<f32>(1.0, 0.0);
    loop {
        let sample = sdf_copy_sample(p, code, copy, turn);
        let next = sdf_distance(shape, sample - shape.center_blend.xyz);
        if (copy == 0u) {
            d = next;
        } else {
            d = sdf_blend_min(d, next, blend.x, blend.y);
        }
        copy++;
        if (copy == count) {
            break;
        }
        turn = sdf_next_turn(turn, blend.zw);
    }
    return d;
}

fn sdf_fold(p: vec3<f32>, base: f32, start: u32, end: u32) -> f32 {
    var field = base;
    for (var i = start; i < end; i++) {
        let shape = sdf.shapes[i];
        if (shape.color_paint.w > 0.5) {
            continue;
        }
        let offset = p - shape.center_blend.xyz;
        if (sdf.flags.w != 0u && shape.codes.z != 0u) {
            // The signed distance to the enclosing box is a lower bound.
            // Its largest axis distance is a cheaper, looser lower bound.
            // The uploaded box includes the full blend width and f32 slack.
            let axis_dist = abs(offset) - shape.bound_half.xyz;
            let lower = max(axis_dist.x, max(axis_dist.y, axis_dist.z));
            let minuend = select(field, -field, shape.codes.y == 1u);
            if (lower > minuend) {
                continue;
            }
        }
        let d = sdf_operand_distance(shape, p);
        field = sdf_combine(field, d, shape.codes.y, shape.center_blend.w, shape.bound_half.w, shape.bound_half.x, shape.bound_half.yz);
    }
    return field;
}

fn sdf_field(p: vec3<f32>) -> f32 {
    if (sdf.group_count.x == 0u) {
        let first = sdf.shapes[0];
        return sdf_fold(p, sdf_operand_distance(first, p), 1u, sdf.flags.x);
    }

    return sdf_tree(p, false).w;
}

// RGB and signed distance. The same blend weights are used at baked vertices.
fn sdf_combine_color(base: vec4<f32>, operand: vec4<f32>, op: u32, width: f32, chamfer: f32, paint: bool, amount: f32, edge: vec2<f32>) -> vec4<f32> {
    if (paint) {
        var w = select(0.0, 1.0, operand.w <= 0.0);
        if (width > 0.0) {
            w = smoothstep(0.0, 1.0, 0.5 - operand.w / width);
        }
        return vec4<f32>(mix(base.rgb, operand.rgb, w), base.w);
    }
    if ((op == 3u || op == 4u) && amount == 0.0) {
        return base;
    }
    if (op == 6u) {
        return vec4<f32>(base.rgb, sdf_combine(base.w, operand.w, op, width, chamfer, amount, edge));
    }
    if (op == 7u) {
        let socket = sdf_push_socket(base.w, operand.w, amount, width, chamfer);
        return select(vec4<f32>(base.rgb, socket), operand, operand.w <= socket);
    }
    let a = select(base.w, -base.w, op != 0u && op != 3u);
    let b = select(select(operand.w, -operand.w, op == 2u), operand.w - amount, op == 5u);
    var w = select(0.0, 1.0, b <= a);
    if (width > 0.0) {
        if (sdf.group_count.z != 0u) {
            // Same normalized distance difference and cubic as Sample::combine.
            w = smoothstep(0.0, 1.0, 0.5 + 0.5 * (a - b) / width);
        } else if (chamfer > 0.5) {
            if ((a + b - width) * 0.5 < min(a, b)) {
                w = 0.5;
            }
        } else {
            w = clamp(0.5 + 0.5 * (a - b) / width, 0.0, 1.0);
        }
    }
    return vec4<f32>(mix(base.rgb, operand.rgb, w), sdf_combine(base.w, operand.w, op, width, chamfer, amount, edge));
}

fn sdf_color_fold(p: vec3<f32>, base: vec4<f32>, start: u32, end: u32) -> vec4<f32> {
    var surface = base;
    for (var i = start; i < end; i++) {
        let shape = sdf.shapes[i];
        let operand = vec4<f32>(shape.color_paint.rgb, sdf_operand_distance(shape, p));
        surface = sdf_combine_color(surface, operand, shape.codes.y, shape.center_blend.w, shape.bound_half.w, shape.color_paint.w > 0.5, shape.bound_half.x, shape.bound_half.yz);
    }
    return surface;
}

// Preorder traversal without shader recursion. Each frame saves its
// parent's sample and accumulator while a complete child is evaluated.
// The host validates depth and the total number of symmetry samples.
struct SdfFrame {
    point: vec3<f32>,
    parent: vec4<f32>,
    accumulated: vec4<f32>,
    index: u32,
    copy: u32,
    turn: vec2<f32>,
};

fn sdf_tree(point: vec3<f32>, colors: bool) -> vec4<f32> {
    let empty = vec4<f32>(1.0, 1.0, 1.0, 1e30);
    var frames: array<SdfFrame, 3>;
    var depth = 0u;
    var p = point;
    var surface = empty;
    var leaf = 0u;
    var i = 0u;
    loop {
        var end = sdf.flags.x;
        var after = sdf.group_count.x;
        if (depth != 0u) {
            let parent = sdf.groups[frames[depth - 1u].index];
            end = parent.codes.y;
            after = parent.subtree_end.x;
        }
        if (i < after) {
            end = sdf.groups[i].codes.x;
        }
        if (colors) {
            surface = sdf_color_fold(p, surface, leaf, end);
        } else {
            surface.w = sdf_fold(p, surface.w, leaf, end);
        }
        if (i < after) {
            let child = sdf.groups[i];
            if (!colors && child.blend.z > 0.5) {
                leaf = child.codes.y;
                i = child.subtree_end.x;
                continue;
            }
            frames[depth] = SdfFrame(p, surface, empty, i, 0u, vec2<f32>(1.0, 0.0));
            depth++;
            surface = empty;
            leaf = end;
            i++;
            continue;
        }
        if (depth == 0u) {
            break;
        }

        var frame = frames[depth - 1u];
        let g = sdf.groups[frame.index];
        let blend = g.symmetry_blend;
        if (frame.copy > 0u && blend.x > 0.0) {
            frame.accumulated = sdf_combine_color(frame.accumulated, surface, 0u, blend.x, blend.y, false, 0.0, vec2<f32>(0.0));
        } else if (frame.copy == 0u || surface.w < frame.accumulated.w) {
            frame.accumulated = surface;
        }
        frame.copy++;
        if (frame.copy < sdf_copy_count(g.codes.w)) {
            frame.turn = sdf_next_turn(frame.turn, blend.zw);
            frames[depth - 1u] = frame;
            p = sdf_copy_sample(frame.point, g.codes.w, frame.copy, frame.turn);
            surface = empty;
            i = frame.index + 1u;
            leaf = g.codes.x;
            continue;
        }
        depth--;
        p = frame.point;
        leaf = g.codes.y;
        let inner = frame.accumulated;
        let operand = vec4<f32>(select(inner.rgb, g.color_override.rgb, g.color_override.w > 0.5), inner.w);
        surface = sdf_combine_color(frame.parent, operand, g.codes.z, g.blend.x, g.blend.y, g.blend.z > 0.5, g.blend.w, bitcast<vec2<f32>>(g.subtree_end.yz));
    }
    return surface;
}

fn sdf_surface_color(p: vec3<f32>) -> vec3<f32> {
    return sdf_tree(p, true).rgb;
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

struct SdfHit {
    point: vec3<f32>,
    normal: vec3<f32>,
    front: bool,
};

fn sdf_trace(ndc: vec2<f32>) -> SdfHit {
    let a = sdf.inverse * vec4<f32>(ndc, 0.0, 1.0);
    let b = sdf.inverse * vec4<f32>(ndc, 1.0, 1.0);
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
    let trace_scale = sdf.upper.w;
    let max_steps = select(160u, 512u, trace_scale < 1.0);
    for (var step = 0u; step < max_steps && t <= interval.y; step++) {
        let p = near + dir * t;
        let pixel_scale = sdf.origin_pixel.w * select(max(view_near + t * depth_per_step, 0.0), 1.0, u.lighting.up.w > 0.5);
        let normal_step = max(epsilon, min(0.15 * pixel_scale, 0.001));
        // The conservative field can change more slowly along longer axes.
        let tolerance = normal_step * trace_scale;
        let d = sdf_field(p);
        if (abs(d) <= tolerance) {
            let h = 2.0 * normal_step;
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
                    return SdfHit(p, normal, dot(normal, dir) <= 0.0);
                }
            }
            t += 2.0 * normal_step;
        } else {
            // Smooth min and max remain Lipschitz. The margin covers f32
            // error and works both outside and inside a solid.
            t += 0.9 * abs(d);
        }
    }
    discard;
    return SdfHit(vec3<f32>(0.0), vec3<f32>(0.0), false);
}

fn sdf_shade(hit: SdfHit, pixel: vec2<f32>) -> SdfFragment {
    let world = hit.point + sdf.origin_pixel.xyz;
    let clip = u.view_proj * vec4<f32>(world, 1.0);
    let view = (u.view * vec4<f32>(world, 1.0)).xyz;
    let n = normalize((u.view * vec4<f32>(select(-hit.normal, hit.normal, hit.front), 0.0)).xyz);
    let cap = textureSampleLevel(matcap_tex, matcap_sampler, matcap_uv(n), i32(sdf.flags.y), 0.0).rgb;
    var material = tint_matcap(cap, sdf.matcap_color);
    if (sdf.group_count.y != 0u) {
        let light = dot(cap, vec3<f32>(0.2126, 0.7152, 0.0722));
        material = sdf_surface_color(hit.point) * light;
    }
    var color = light_viewport_matcap(material, n, view, world, hit.normal, hit.front, pixel);
    if (sdf.flags.z != 0u) {
        color = preview_glaze(color);
    }
    if (!hit.front) {
        color *= vec3<f32>(0.35, 0.35, 0.45);
    }
    return SdfFragment(vec4<f32>(color, 1.0), vec4<f32>(n, -view.z), clamp(clip.z / clip.w, 0.0, 1.0));
}

@fragment
fn fs_sdf(input: SdfVertex) -> SdfFragment {
    return sdf_shade(sdf_trace(input.ndc), input.clip.xy);
}

@fragment
fn fs_sdf_coarse(input: SdfVertex) -> @location(0) vec4<f32> {
    let hit = sdf_trace(input.ndc);
    let world = hit.point + sdf.origin_pixel.xyz;
    let z = -(u.view * vec4<f32>(world, 1.0)).z;
    return vec4<f32>(hit.normal, select(-z, z, hit.front));
}

@fragment
fn fs_sdf_resolve(input: SdfVertex) -> SdfFragment {
    let size = vec2<i32>(textureDimensions(sdf_coarse));
    let uv = input.ndc * vec2<f32>(0.5, -0.5) + 0.5;
    let coord = clamp(uv * vec2<f32>(size) - 0.5, vec2<f32>(0.0), vec2<f32>(size - 1));
    let lo = vec2<i32>(coord);
    let hi = min(lo + 1, size - 1);
    let weight = fract(coord);
    let a = textureLoad(sdf_coarse, lo, 0);
    let b = textureLoad(sdf_coarse, vec2<i32>(hi.x, lo.y), 0);
    let c = textureLoad(sdf_coarse, vec2<i32>(lo.x, hi.y), 0);
    let d = textureLoad(sdf_coarse, hi, 0);
    let signed_depths = vec4<f32>(a.w, b.w, c.w, d.w);
    let depths = abs(signed_depths);
    let near = min(min(depths.x, depths.y), min(depths.z, depths.w));
    let far = max(max(depths.x, depths.y), max(depths.z, depths.w));
    if (far == 0.0) {
        discard;
    }
    let ortho = u.lighting.up.w > 0.5;
    let pixel_scale = sdf.origin_pixel.w * select(near, 1.0, ortho);
    let front = all(signed_depths > vec4<f32>(0.0));
    let back = all(signed_depths < vec4<f32>(0.0));
    // Interpolate a continuous surface. Trace the original ray at the
    // silhouette, creases and depth breaks before writing mesh-testable depth.
    if ((front || back) && far - near <= 6.0 * pixel_scale
        && min(dot(a.xyz, b.xyz), min(dot(a.xyz, c.xyz), dot(a.xyz, d.xyz))) > 0.9) {
        let z = select(1.0 / depths, depths, ortho);
        let sample_z = mix(mix(z.x, z.y, weight.x), mix(z.z, z.w, weight.x), weight.y);
        let view_z = -select(1.0 / sample_z, sample_z, ortho);
        let clip_z = sdf.depth_projection.xy * view_z + sdf.depth_projection.zw;
        let p = sdf.inverse * vec4<f32>(input.ndc, clip_z.x / clip_z.y, 1.0);
        let n = normalize(mix(mix(a.xyz, b.xyz, weight.x), mix(c.xyz, d.xyz, weight.x), weight.y));
        return sdf_shade(SdfHit(p.xyz / p.w, n, front), input.clip.xy);
    }
    return sdf_shade(sdf_trace(input.ndc), input.clip.xy);
}
