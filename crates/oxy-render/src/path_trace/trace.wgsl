// Presentation preview. The BVH and linear snapshot are shared with the CPU tracer.
// See path_trace.rs, bsdf.rs and light.rs for transport, GGX and light sampling.

struct Params {
    origin_half_height: vec4<f32>,
    right_aspect: vec4<f32>,
    up_aperture: vec4<f32>,
    forward_focus: vec4<f32>,
    sky_studio: vec4<f32>,
    ground_ortho: vec4<f32>,
    offsets: vec4<u32>, // triangles, BVH nodes, materials, lights
    counts: vec4<u32>,  // lights, BVH nodes
    frame: vec4<u32>,   // width, height, sample index, first row
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> scene: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read_write> film: array<vec4<f32>>;

const PI = 3.141592653589793;
const TAU = 2.0 * PI;
const NONE = 0xffffffffu;
const FAR = 3.4e38;
const LEAF = 0x80000000u;
const KEY = vec3<f32>(-0.48110782, 0.7517310, 0.4510386);
const FILL = vec3<f32>(0.8307896, 0.4404186, -0.34032345);

struct Ray {
    origin: vec3<f32>,
    direction: vec3<f32>,
}
struct Hit {
    id: u32,
    distance: f32,
    weights: vec3<f32>,
}
struct Response {
    value: vec3<f32>,
    pdf: f32,
}
struct Surface {
    normal: vec3<f32>,
    outgoing: vec3<f32>,
    f0: vec3<f32>,
    diffuse: vec3<f32>,
    alpha: f32,
    specular_weight: f32,
}
struct LightSample {
    direction: vec3<f32>,
    distance: f32,
    radiance: vec3<f32>,
    pdf: f32, // zero for delta lights
}

fn scene_float(i: u32) -> vec4<f32> { return bitcast<vec4<f32>>(scene[i]); }

fn unit(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let square = dot(v, v);
    if square > 1e-20 { return v * inverseSqrt(square); }
    return fallback;
}

fn basis(n: vec3<f32>) -> mat3x3<f32> {
    // Same branch-free orthonormal frame used by glam.
    let sign = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (sign + n.z);
    let b = n.x * n.y * a;
    return mat3x3<f32>(
        vec3(1.0 + sign * n.x * n.x * a, sign * b, -sign * n.x),
        vec3(b, sign + n.y * n.y * a, -n.y),
        n,
    );
}

fn random(seed: ptr<function, u32>) -> f32 {
    var s = *seed;
    s = s ^ (s << 13u);
    s = s ^ (s >> 17u);
    s = s ^ (s << 5u);
    *seed = s;
    return f32(s >> 8u) * (1.0 / 16777216.0);
}

fn disk(seed: ptr<function, u32>) -> vec2<f32> {
    let radius = sqrt(random(seed));
    let phi = TAU * random(seed);
    return vec2(cos(phi), sin(phi)) * radius;
}

fn power_weight(p: f32, q: f32) -> f32 {
    let r = q / p;
    return 1.0 / (1.0 + r * r);
}

fn triangle_hit(ray: Ray, id: u32) -> Hit {
    let indices = scene[params.offsets.x + id].xyz * 3u;
    let a = scene_float(indices.x).xyz;
    let ab = scene_float(indices.y).xyz - a;
    let ac = scene_float(indices.z).xyz - a;
    let p = cross(ray.direction, ac);
    let determinant = dot(ab, p);
    if determinant == 0.0 { return Hit(NONE, FAR, vec3(0.0)); }
    let offset = ray.origin - a;
    let inverse = 1.0 / determinant;
    let u = dot(offset, p) * inverse;
    let q = cross(offset, ab);
    let v = dot(ray.direction, q) * inverse;
    let distance = dot(ac, q) * inverse;
    if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && distance > 0.0 && distance < FAR {
        return Hit(id, distance, vec3(1.0 - u - v, u, v));
    }
    return Hit(NONE, FAR, vec3(0.0));
}

fn entry(ray: Ray, node: u32, limit: f32) -> f32 {
    let base = params.offsets.y + node * 2u;
    let low = scene_float(base).xyz;
    let high = scene_float(base + 1u).xyz;
    var near = 0.0;
    var far = limit;
    for (var axis = 0u; axis < 3u; axis++) {
        if ray.direction[axis] == 0.0 {
            if ray.origin[axis] < low[axis] || ray.origin[axis] > high[axis] { return FAR; }
        } else {
            let t0 = (low[axis] - ray.origin[axis]) / ray.direction[axis];
            let t1 = (high[axis] - ray.origin[axis]) / ray.direction[axis];
            near = max(near, min(t0, t1));
            far = min(far, max(t0, t1));
        }
    }
    return select(FAR, near, near <= far);
}

fn closest(ray: Ray, limit: f32, any_hit: bool) -> Hit {
    var best = Hit(NONE, limit, vec3(0.0));
    if params.counts.y == 0u { return best; }
    // Median-split BVH over at most a million triangles has depth below 20.
    var stack: array<u32, 32>;
    stack[0] = 0u;
    var count = 1u;
    while count > 0u {
        count -= 1u;
        let node = stack[count];
        if entry(ray, node, best.distance) >= best.distance { continue; }
        let base = params.offsets.y + node * 2u;
        let first = scene[base].w;
        let end = scene[base + 1u].w;
        if (end & LEAF) != 0u {
            for (var i = 0u; i < (end & ~LEAF); i++) {
                let candidate = triangle_hit(ray, first + i);
                if candidate.distance < best.distance {
                    if any_hit { return candidate; }
                    best = candidate;
                }
            }
        } else {
            let left = entry(ray, first, best.distance);
            let right = entry(ray, end, best.distance);
            if left < best.distance && right < best.distance {
                stack[count] = select(first, end, left <= right);
                stack[count + 1u] = select(end, first, left <= right);
                count += 2u;
            } else if min(left, right) < best.distance {
                stack[count] = select(end, first, left <= right);
                count += 1u;
            }
        }
    }
    return best;
}

fn evaluate(surface: Surface, incoming: vec3<f32>) -> Response {
    let nv = max(0.0, dot(surface.normal, surface.outgoing));
    let nl = max(0.0, dot(surface.normal, incoming));
    if nv <= 0.0 || nl <= 0.0 { return Response(vec3(0.0), 0.0); }
    let half_dir = unit(incoming + surface.outgoing, surface.normal);
    let nh = clamp(dot(surface.normal, half_dir), 0.0, 1.0);
    let vh = clamp(dot(surface.outgoing, half_dir), 0.0, 1.0);
    let a2 = surface.alpha * surface.alpha;
    let d = 1.0 - nh * nh + a2 * nh * nh;
    let distribution = a2 / (PI * d * d);
    let smith_v = sqrt(a2 + (1.0 - a2) * nv * nv);
    let smith_l = sqrt(a2 + (1.0 - a2) * nl * nl);
    let visibility = 0.5 / (nl * smith_v + nv * smith_l);
    let fresnel = surface.f0 + (vec3(1.0) - surface.f0) * pow(1.0 - vh, 5.0);
    let diffuse = surface.diffuse * (vec3(1.0) - fresnel) / PI;
    let specular = distribution * visibility * fresnel;
    let pdf = mix(nl / PI, distribution * (0.5 / (nv + smith_v)), surface.specular_weight);
    return Response((diffuse + specular) * nl, pdf);
}

fn scatter(surface: Surface, seed: ptr<function, u32>) -> vec3<f32> {
    let specular = random(seed) < surface.specular_weight;
    let xy = disk(seed);
    let frame = basis(surface.normal);
    if !specular { return frame * vec3(xy, sqrt(max(0.0, 1.0 - dot(xy, xy)))); }
    let local = transpose(frame) * surface.outgoing;
    let v = unit(local * vec3(surface.alpha, surface.alpha, 1.0), vec3(0.0, 0.0, 1.0));
    let t1 = unit(vec3(-v.y, v.x, 0.0), vec3(1.0, 0.0, 0.0));
    let t2 = cross(v, t1);
    let y = mix(sqrt(max(0.0, 1.0 - xy.x * xy.x)), xy.y, 0.5 * (1.0 + v.z));
    let z = sqrt(max(0.0, 1.0 - xy.x * xy.x - y * y));
    let h = t1 * xy.x + t2 * y + v * z;
    let half_dir = frame * unit(vec3(h.xy * surface.alpha, max(0.0, h.z)), vec3(0.0, 0.0, 1.0));
    return reflect(-surface.outgoing, half_dir);
}

fn environment(direction: vec3<f32>) -> vec3<f32> {
    if params.sky_studio.w == 0.0 {
        return mix(params.ground_ortho.xyz, params.sky_studio.xyz, 0.5 * (1.0 + direction.y));
    }
    let key = pow(max(0.0, dot(direction, KEY)), 8.0);
    let fill = pow(max(0.0, dot(direction, FILL)), 4.0);
    return vec3(0.10 + 0.20 * max(0.0, direction.y) + 2.8 * key + 0.65 * fill);
}

fn environment_pdf(direction: vec3<f32>) -> f32 {
    let uniform = 1.0 / (4.0 * PI);
    if params.sky_studio.w == 0.0 { return uniform; }
    return 0.25 * uniform + 0.25 * max(0.0, direction.y) / PI
        + 0.40 * (9.0 / TAU) * pow(max(0.0, dot(direction, KEY)), 8.0)
        + 0.10 * (5.0 / TAU) * pow(max(0.0, dot(direction, FILL)), 4.0);
}

fn direction_about(axis: vec3<f32>, cosine: f32, phi: f32) -> vec3<f32> {
    let sine = sqrt(max(0.0, 1.0 - cosine * cosine));
    return basis(axis) * vec3(sine * cos(phi), sine * sin(phi), cosine);
}

fn environment_direction(seed: ptr<function, u32>) -> vec3<f32> {
    let up = vec3(0.0, 1.0, 0.0);
    if params.sky_studio.w == 0.0 {
        let z = random(seed);
        return direction_about(up, 2.0 * z - 1.0, TAU * random(seed));
    }
    let choose = random(seed);
    let z = random(seed);
    let phi = TAU * random(seed);
    if choose < 0.25 { return direction_about(up, 2.0 * z - 1.0, phi); }
    if choose < 0.50 { return direction_about(up, sqrt(z), phi); }
    if choose < 0.90 { return direction_about(KEY, pow(z, 1.0 / 9.0), phi); }
    return direction_about(FILL, pow(z, 1.0 / 5.0), phi);
}

fn from_light(i: u32, point: vec3<f32>, seed: ptr<function, u32>) -> LightSample {
    let base = params.offsets.w + i * 4u;
    let location = scene_float(base).xyz;
    let kind = scene[base].w;
    let axis = scene_float(base + 1u);
    let power = scene_float(base + 2u);
    let config = scene_float(base + 3u);
    if kind == 0u { return LightSample(axis.xyz, FAR, power.xyz, 0.0); }
    var position = location;
    if axis.w > 0.0 { position += basis(axis.xyz) * vec3(disk(seed) * axis.w, 0.0); }
    let offset = position - point;
    let distance = length(offset);
    if distance <= 1e-6 { return LightSample(axis.xyz, 0.0, vec3(0.0), 0.0); }
    let direction = offset / distance;
    let facing = dot(axis.xyz, -direction);
    if axis.w > 0.0 {
        if facing <= 0.0 { return LightSample(direction, distance, vec3(0.0), 0.0); }
        let area = PI * axis.w * axis.w;
        return LightSample(direction, distance, power.xyz * (power.w * power.w / area),
            distance * distance / (area * facing));
    }
    var cone = 1.0;
    if kind == 2u {
        if config.z > config.y {
            cone = smoothstep(config.y, config.z, facing);
        } else {
            cone = select(0.0, 1.0, facing >= config.y);
        }
    } else if kind == 3u {
        cone = max(0.0, facing);
    }
    let attenuation = pow(max(0.02, distance / power.w), -config.x);
    return LightSample(direction, distance, power.xyz * (cone * attenuation), 0.0);
}

fn hit_light(ray: Ray, limit: f32) -> LightSample {
    var result = LightSample(ray.direction, limit, vec3(0.0), 0.0);
    for (var i = 0u; i < params.counts.x; i++) {
        let base = params.offsets.w + i * 4u;
        let axis = scene_float(base + 1u);
        if axis.w <= 0.0 || scene_float(base + 3u).w == 0.0 { continue; }
        let facing = dot(axis.xyz, -ray.direction);
        if facing <= 0.0 { continue; }
        let position = scene_float(base).xyz;
        let distance = dot(ray.origin - position, axis.xyz) / facing;
        if distance <= 0.0 || distance >= result.distance { continue; }
        let offset = ray.origin + ray.direction * distance - position;
        if dot(offset, offset) > axis.w * axis.w { continue; }
        let area = PI * axis.w * axis.w;
        let power = scene_float(base + 2u);
        result = LightSample(ray.direction, distance, power.xyz * (power.w * power.w / area),
            distance * distance / (area * facing));
    }
    return result;
}

fn blocked(ray: Ray, limit: f32) -> bool {
    return closest(ray, limit, true).id != NONE || hit_light(ray, limit).pdf > 0.0;
}

fn direct(surface: Surface, origin: vec3<f32>, geometric: vec3<f32>, seed: ptr<function, u32>) -> vec3<f32> {
    var value = vec3(0.0);
    for (var i = 0u; i < params.counts.x; i++) {
        let light = from_light(i, origin, seed);
        if dot(geometric, light.direction) <= 0.0 || dot(light.radiance, light.radiance) == 0.0 { continue; }
        let response = evaluate(surface, light.direction);
        if response.pdf <= 0.0 { continue; }
        let shadows = scene_float(params.offsets.w + i * 4u + 3u).w != 0.0;
        if shadows && blocked(Ray(origin, light.direction), light.distance * (1.0 - 4.7683716e-7)) { continue; }
        var weight = 1.0;
        if light.pdf > 0.0 {
            weight = select(1.0, power_weight(light.pdf, response.pdf), shadows) / light.pdf;
        }
        value += response.value * light.radiance * weight;
    }
    let direction = environment_direction(seed);
    if dot(geometric, direction) > 0.0 {
        let response = evaluate(surface, direction);
        if response.pdf > 0.0 && !blocked(Ray(origin, direction), FAR) {
            let pdf = environment_pdf(direction);
            value += response.value * environment(direction) * (power_weight(pdf, response.pdf) / pdf);
        }
    }
    return value;
}

fn trace(initial: Ray, seed: ptr<function, u32>) -> vec3<f32> {
    var ray = initial;
    var radiance = vec3(0.0);
    var throughput = vec3(1.0);
    var scatter_pdf = 0.0;
    for (var bounce = 0u; bounce <= 4u; bounce++) {
        let hit = closest(ray, FAR, false);
        if bounce > 0u {
            let light = hit_light(ray, hit.distance);
            if light.pdf > 0.0 {
                radiance += throughput * light.radiance * power_weight(scatter_pdf, light.pdf);
                break;
            }
        }
        if hit.id == NONE {
            var weight = 1.0;
            if bounce > 0u { weight = power_weight(scatter_pdf, environment_pdf(ray.direction)); }
            radiance += throughput * environment(ray.direction) * weight;
            break;
        }
        if bounce == 4u { break; }
        let face = scene[params.offsets.x + hit.id];
        let v = face.xyz * 3u;
        let a = scene_float(v.x).xyz;
        var geometric = unit(cross(scene_float(v.y).xyz - a, scene_float(v.z).xyz - a), vec3(0.0));
        if dot(geometric, ray.direction) > 0.0 { geometric = -geometric; }
        let w = hit.weights;
        var normal = unit(scene_float(v.x + 1u).xyz * w.x + scene_float(v.y + 1u).xyz * w.y + scene_float(v.z + 1u).xyz * w.z, geometric);
        if dot(normal, geometric) < 0.0 { normal = -normal; }
        if dot(normal, ray.direction) >= 0.0 { normal = geometric; }
        let paint = scene_float(v.x + 2u).xyz * w.x + scene_float(v.y + 2u).xyz * w.y + scene_float(v.z + 2u).xyz * w.z;
        let material = scene_float(params.offsets.z + face.w * 2u);
        let properties = scene_float(params.offsets.z + face.w * 2u + 1u);
        let color = material.xyz * paint;
        let surface = Surface(normal, -ray.direction, mix(vec3(0.04), color, properties.x),
            color * (1.0 - properties.x), material.w, 0.25 + 0.75 * properties.x);
        let point = ray.origin + ray.direction * hit.distance;
        let absolute = abs(point);
        let epsilon = max(1e-6, max(absolute.x, max(absolute.y, absolute.z)) * 4.7683716e-7);
        let origin = point + geometric * epsilon;
        radiance += throughput * (material.xyz * properties.y + direct(surface, origin, geometric, seed));
        let direction = scatter(surface, seed);
        let response = evaluate(surface, direction);
        if dot(direction, geometric) <= 0.0 || response.pdf <= 0.0
            || max(response.value.x, max(response.value.y, response.value.z)) <= 0.0 { break; }
        throughput *= response.value / response.pdf;
        scatter_pdf = response.pdf;
        ray = Ray(origin, direction);
    }
    return radiance;
}

fn camera_ray(uv: vec2<f32>, seed: ptr<function, u32>) -> Ray {
    let right = params.right_aspect.xyz;
    let up = params.up_aperture.xyz;
    let screen = right * ((uv.x * 2.0 - 1.0) * params.right_aspect.w) + up * (1.0 - uv.y * 2.0);
    let origin = params.origin_half_height.xyz;
    let projected = screen * params.origin_half_height.w;
    let forward = params.forward_focus.xyz;
    if params.ground_ortho.w != 0.0 { return Ray(origin + projected, forward); }
    let direction = forward + projected;
    let aperture = params.up_aperture.w;
    if aperture <= 0.0 { return Ray(origin, normalize(direction)); }
    let xy = disk(seed) * aperture;
    let offset = right * xy.x + up * xy.y;
    return Ray(origin + offset, normalize(direction * params.forward_focus.w - offset));
}

@compute @workgroup_size(8, 8)
fn trace_pixels(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let x = invocation.x;
    let y = invocation.y + params.frame.w;
    let dimensions = params.frame.xy;
    if x >= dimensions.x || y >= dimensions.y { return; }
    let pixel = y * dimensions.x + x;
    var seed = pixel + params.frame.z * 0x9e3779b9u;
    seed = (seed ^ (seed >> 16u)) * 0x7feb352du;
    seed = (seed ^ (seed >> 15u)) * 0x846ca68bu;
    seed = max(seed ^ (seed >> 16u), 1u);
    let u = random(&seed);
    let v = random(&seed);
    let uv = (vec2<f32>(f32(x), f32(y)) + vec2(u, v)) / vec2<f32>(dimensions);
    let ray = camera_ray(uv, &seed);
    let value = vec4(trace(ray, &seed), 0.0);
    if params.frame.z == 0u {
        film[pixel] = value;
    } else {
        film[pixel] += value;
    }
}
