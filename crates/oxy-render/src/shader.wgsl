// Matcap viewport shader. `//PRIM` lines are enabled only when the GPU
// supports `primitive_index` (exact per-face group colors); otherwise the
// flat per-vertex group color is used.
//PRIM enable primitive_index;

struct Uniforms {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // x: flat shading, y: mask overlay strength, z: viewport aspect,
    // w: flat background (1) or gradient (0)
    params: vec4<f32>,
    mask_color: vec4<f32>,
    bg_center: vec4<f32>,
    bg_edge: vec4<f32>,
    wireframe_color: vec4<f32>,
    // Floor grid: height, cell size, fade radius, opacity (0 = off).
    floor: vec4<f32>,
    // Floor grid: center x, center z; z: show vertex color (1) or not.
    floor_center: vec4<f32>,
    // Viewport lights (see lighting.rs, GpuLighting).
    lighting: Lighting,
};

// One light, five vec4s (see lighting.rs, GpuLight):
// a: sun direction or position (view space), w: kind (0 sun, 1 point, 2 spot, 3 area)
// b: color * intensity, w: falloff exponent
// c: spot/area direction (view space), w: cos(outer half-angle)
// d: x cos(inner half-angle), y shadow layer (-1 none), z softness (texels), w reference distance
// e: x area radius (world), y terminator softness (sine), z/w shadow map near/far
struct Light {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
    e: vec4<f32>,
};

struct Lighting {
    // x: matcap (0), lit (1) or matcap lit by the lights (2), y: light count, z: exposure, w: rim
    params: vec4<f32>,
    // rgb surface color, w roughness
    surface: vec4<f32>,
    // rgb sky light, w specular
    sky: vec4<f32>,
    // rgb ground light, w shadow map size
    ground: vec4<f32>,
    // xyz view-space up, w: orthographic (1)
    up: vec4<f32>,
    lights: array<Light, 4>,
    shadow_matrices: array<mat4x4<f32>, 4>,
};

struct Piece {
    // x: show face groups, y: 1 = active piece
    flags: vec4<f32>,
    // x: matcap layer (0: the scene's matcap, 1+: a piece material),
    // y: inactive look (0 off, 1 grey out, 2 darken, 3 tint), z: strength
    material: vec4<f32>,
    // rgb: the Tint look's color (linear)
    inactive_color: vec4<f32>,
    glass_tint: vec4<f32>,
    // x: roughness, y: encoded frost seed, z: absorption per scene unit, w: exit refraction
    glass_surface: vec4<f32>,
    fur_root: vec4<f32>,
    fur_tip: vec4<f32>,
    matcap_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var matcap_tex: texture_2d_array<f32>;
@group(0) @binding(2) var matcap_sampler: sampler;
@group(0) @binding(3) var shadow_maps: texture_depth_2d_array;
@group(0) @binding(4) var shadow_sampler: sampler_comparison;
@group(1) @binding(0) var<uniform> piece: Piece;
//PRIM @group(1) @binding(1) var<storage, read> face_colors: array<u32>;
@group(2) @binding(4) var base_color_map: texture_2d<f32>;
@group(2) @binding(5) var base_color_sampler: sampler;
@group(2) @binding(6) var<uniform> uv_display: vec4<u32>;
@group(2) @binding(7) var material_map: texture_2d<f32>;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) mask: f32,
    @location(3) group_color: u32,
    @location(4) paint: u32,
};

// An instance's model matrix (surface instances), for the *_instanced
// entry points only: ordinary pieces don't read it.
struct InstIn {
    @location(5) m0: vec4<f32>,
    @location(6) m1: vec4<f32>,
    @location(7) m2: vec4<f32>,
    @location(8) m3: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) view_normal: vec3<f32>,
    @location(1) mask: f32,
    @location(2) @interpolate(flat) group_color: u32,
    @location(3) view_depth: f32,
    @location(4) view_pos: vec3<f32>,
    @location(5) paint: vec3<f32>,
    @location(6) world_pos: vec3<f32>,
    @location(7) world_normal: vec3<f32>,
    @location(8) surface_uv: vec2<f32>,
    @location(9) @interpolate(flat) uv_island: u32,
};

// Two targets: the shaded color, and view normal (xyz) + linear depth (w)
// for the screen-space shading passes (shading.wgsl).
struct FsOut {
    @location(0) color: vec4<f32>,
    @location(1) normal_depth: vec4<f32>,
};

fn mesh_vertex(v: VsIn) -> VsOut {
    var o: VsOut;
    o.clip = u.view_proj * vec4<f32>(v.position, 1.0);
    o.view_normal = (u.view * vec4<f32>(v.normal, 0.0)).xyz;
    o.mask = v.mask;
    o.group_color = v.group_color;
    let vp = (u.view * vec4<f32>(v.position, 1.0)).xyz;
    o.view_depth = -vp.z;
    o.view_pos = vp;
    o.paint = linear_vertex_paint(v.paint);
    o.world_pos = v.position;
    o.world_normal = v.normal;
    return o;
}

@vertex
fn vs_main(v: VsIn) -> VsOut {
    return mesh_vertex(v);
}

@vertex
fn vs_uv(v: VsIn, @location(9) uv: vec2<f32>, @location(10) island: u32) -> VsOut {
    var o = mesh_vertex(v);
    o.surface_uv = uv;
    o.uv_island = island;
    return o;
}

// The same for a copy (surface instances): the copy's model matrix first.
@vertex
fn vs_main_instanced(v: VsIn, inst: InstIn) -> VsOut {
    var o: VsOut;
    // Copies scale evenly, so the matrix turns normals too.
    let model = mat4x4<f32>(inst.m0, inst.m1, inst.m2, inst.m3);
    let wp = (model * vec4<f32>(v.position, 1.0)).xyz;
    let wn = normalize((model * vec4<f32>(v.normal, 0.0)).xyz);
    o.clip = u.view_proj * vec4<f32>(wp, 1.0);
    o.view_normal = (u.view * vec4<f32>(wn, 0.0)).xyz;
    o.mask = v.mask;
    o.group_color = v.group_color;
    let vp = (u.view * vec4<f32>(wp, 1.0)).xyz;
    o.view_depth = -vp.z;
    o.view_pos = vp;
    if (piece.fur_root.w > 0.5) {
        // Interpolate strand position so the gradient works between ribbon vertices.
        o.paint = vec3<f32>(v.position.y, 0.0, 0.0);
    } else {
        o.paint = linear_vertex_paint(v.paint);
    }
    o.world_pos = wp;
    o.world_normal = wn;
    return o;
}

const PI: f32 = 3.14159265;

// Points on a disk for soft shadow edges (a 12-sample Poisson-like set).
const DISK = array<vec2<f32>, 12>(
    vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
    vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
    vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893), vec2<f32>(0.507, 0.064),
    vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598),
);

// How much of a light reaches `wp` (1 = all), from its shadow map.
fn shadow_factor(light: Light, wp: vec3<f32>, wn: vec3<f32>, n_dot_l: f32) -> f32 {
    let layer = i32(light.d.y + 0.5);
    if (light.d.y < -0.5) {
        return 1.0;
    }
    let size = max(u.lighting.ground.w, 1.0);
    let m = u.lighting.shadow_matrices[layer];
    // Push the lookup off the surface a little (more at grazing angles), so
    // a surface doesn't shadow itself.
    let probe = m * vec4<f32>(wp, 1.0);
    let texel_world = 2.0 / (size * max(length(m[0].xyz), 1e-6));
    let offset = wn * texel_world * (1.5 + 2.0 * (1.0 - n_dot_l));
    let clip = m * vec4<f32>(wp + offset, 1.0);
    if (clip.w <= 0.0 || probe.w <= 0.0) {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0) {
        return 1.0;
    }
    let depth = ndc.z - 0.0005;
    let radius = light.d.z / size;
    var lit = 0.0;
    for (var k = 0; k < 12; k++) {
        lit += textureSampleCompareLevel(shadow_maps, shadow_sampler, uv + DISK[k] * radius, layer, depth);
    }
    return lit / 12.0;
}

// Linear distance from the light of a perspective shadow map's depth
// (lighting.rs `perspective`: depth = far (d - near) / (d (far - near))).
fn shadow_distance(depth: f32, near: f32, far: f32) -> f32 {
    return far * near / max(far - depth * (far - near), 1e-6);
}

// The inverse: the map's depth at distance `d` from the light.
fn shadow_depth(d: f32, near: f32, far: f32) -> f32 {
    return far * (d - near) / max(d * (far - near), 1e-6);
}

// Sample k of n spread evenly over a unit disk (Vogel's golden-angle
// spiral), turned by `angle`.
fn vogel(k: i32, n: f32, angle: f32) -> vec2<f32> {
    let r = sqrt((f32(k) + 0.5) / n);
    let t = f32(k) * 2.39996323 + angle;
    return vec2<f32>(cos(t), sin(t)) * r;
}

// A point's place on a perspective shadow map: uv, and its distance
// along the map's axis (clip w).
fn shadow_uvd(m: mat4x4<f32>, p: vec3<f32>) -> vec3<f32> {
    let c = m * vec4<f32>(p, 1.0);
    let ndc = c.xy / max(c.w, 1e-6);
    return vec3<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, c.w);
}

// An area light's shadow: percentage-closer soft shadows (Fernando,
// "Percentage-Closer Soft Shadows", NVIDIA 2005). Find the average depth of
// what blocks the light near this point, estimate the penumbra from the
// light's size by similar triangles, then filter over that width: sharp
// where an object touches the surface, softer further away.
fn area_shadow_factor(light: Light, wp: vec3<f32>, wn: vec3<f32>, n_dot_l: f32, pix: vec2<f32>) -> f32 {
    let layer = i32(light.d.y + 0.5);
    if (light.d.y < -0.5) {
        return 1.0;
    }
    let size = max(u.lighting.ground.w, 1.0);
    let m = u.lighting.shadow_matrices[layer];
    let probe = m * vec4<f32>(wp, 1.0);
    if (probe.w <= 0.0) {
        return 1.0;
    }
    // 1 / tan(half the map's field of view): the length of the matrix's first row.
    let f = length(vec3<f32>(m[0].x, m[1].x, m[2].x));
    // World size of one texel at this distance.
    let texel_world = 2.0 * probe.w / (f * size);
    let p = wp + wn * texel_world * 1.5;
    let here = shadow_uvd(m, p);
    let uv = here.xy;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return 1.0;
    }
    let near = light.e.z;
    let far = light.e.w;
    let d_recv = here.z;
    if (d_recv > far) {
        return 1.0;
    }
    // How this surface's own distance from the light changes across the
    // map (receiver plane depth bias, Isidoro, "Shadow Mapping: GPU-based
    // Tips and Techniques", GDC 2006): each sample is compared with the
    // surface where that sample lands, not with this point, so a wide
    // search doesn't find the surface itself. Found by projecting two
    // nearby points of the tangent plane.
    var t1 = cross(wn, vec3<f32>(0.0, 1.0, 0.0));
    if (dot(t1, t1) < 1e-4) {
        t1 = cross(wn, vec3<f32>(1.0, 0.0, 0.0));
    }
    t1 = normalize(t1);
    let t2 = cross(wn, t1);
    let step = texel_world * 4.0;
    let a = shadow_uvd(m, p + t1 * step) - here;
    let b = shadow_uvd(m, p + t2 * step) - here;
    let det = a.x * b.y - a.y * b.x;
    var grad = vec2<f32>(0.0);
    if (abs(det) > 1e-12) {
        grad = vec2<f32>(a.z * b.y - b.z * a.y, a.x * b.z - b.x * a.z) / det;
    }
    // Seen edge-on the plane is no help: cap the slope.
    let max_slope = d_recv * 8.0;
    if (length(grad) > max_slope) {
        grad = grad / length(grad) * max_slope;
    }
    let bias = texel_world * 2.0;
    let radius = light.e.x;
    // Blocker search: the light's disk as seen from here, on the map.
    let world_to_uv = f / (2.0 * d_recv);
    let search = clamp(radius * world_to_uv, 1.0 / size, 0.08);
    // The sample spiral turned by a different angle at each pixel
    // (interleaved gradient noise, Jimenez, "Next Generation Post Processing
    // in Call of Duty: Advanced Warfare", SIGGRAPH 2014): fine grain instead
    // of the bands a fixed pattern would leave in a wide penumbra.
    let angle = 6.2831853 * fract(52.9829189 * fract(dot(pix, vec2<f32>(0.06711056, 0.00583715))));
    var blockers = 0.0;
    var sum = 0.0;
    let texels = vec2<f32>(size);
    for (var k = 0; k < 12; k++) {
        let o = vogel(k, 12.0, angle) * search;
        let q = clamp((uv + o) * texels, vec2<f32>(0.0), texels - 1.0);
        let d = shadow_distance(textureLoad(shadow_maps, vec2<i32>(q), layer, 0), near, far);
        if (d < d_recv + dot(grad, o) - bias) {
            blockers += 1.0;
            sum += d;
        }
    }
    if (blockers < 0.5) {
        return 1.0;
    }
    // Penumbra width by similar triangles: (receiver - blocker) / blocker,
    // times the light's diameter.
    let d_block = sum / blockers;
    let penumbra = (d_recv - d_block) * 2.0 * radius / max(d_block, 1e-4);
    let filter_r = clamp(penumbra * world_to_uv, light.d.z / size, 0.06);
    var lit = 0.0;
    for (var k = 0; k < 16; k++) {
        let o = vogel(k, 16.0, angle) * filter_r;
        let reference = shadow_depth(d_recv + dot(grad, o) - bias, near, far);
        lit += textureSampleCompareLevel(shadow_maps, shadow_sampler, uv + o, layer, reference);
    }
    return lit / 16.0;
}

// How much light a surface gets when it turns `n_dot_l` toward a light,
// fading out over `h` (a sine) on both sides of the terminator instead of
// stopping there. Exact for a round light of angular radius asin(h) when
// the surface faces it (n_dot_l >= h), and a smooth quadratic through the
// horizon, as for sphere lights in Lagarde and de Rousiers, "Moving
// Frostbite to Physically Based Rendering" (2014).
fn soft_n_dot_l(n_dot_l: f32, h: f32) -> f32 {
    if (n_dot_l >= h) {
        return n_dot_l;
    }
    if (n_dot_l <= -h) {
        return 0.0;
    }
    return (n_dot_l + h) * (n_dot_l + h) / (4.0 * h);
}

// What the lights do to a white surface, before tone mapping: sky and
// ground light, the lights' diffuse (times 1 - Fresnel) and their specular.
struct LightSum {
    ambient: vec3<f32>,
    diffuse: vec3<f32>,
    spec: vec3<f32>,
    n_dot_v: f32,
};

fn light_sum(n: vec3<f32>, vp: vec3<f32>, wp: vec3<f32>, wn_in: vec3<f32>, front: bool, pix: vec2<f32>,
    roughness: f32, f0: vec3<f32>) -> LightSum {
    let L = u.lighting;
    var view_dir = normalize(-vp);
    if (L.up.w > 0.5) {
        view_dir = vec3<f32>(0.0, 0.0, 1.0);
    }
    var wn = normalize(wn_in);
    if (!front) {
        wn = -wn;
    }
    let rough = clamp(roughness, 0.04, 1.0);
    let alpha = rough * rough;
    let n_dot_v = max(dot(n, view_dir), 1e-4);
    let hemi = dot(n, L.up.xyz) * 0.5 + 0.5;
    var out: LightSum;
    out.ambient = mix(L.ground.rgb, L.sky.rgb, hemi);
    out.diffuse = vec3<f32>(0.0);
    out.spec = vec3<f32>(0.0);
    out.n_dot_v = n_dot_v;
    let count = i32(L.params.y + 0.5);
    for (var i = 0; i < 4; i++) {
        if (i >= count) {
            break;
        }
        let light = L.lights[i];
        var to_light: vec3<f32>;
        var atten = 1.0;
        var h = light.e.y;
        // Where the highlight comes from, and how much wider it gets.
        var spec_dir: vec3<f32>;
        var spec_norm = 1.0;
        var a_spec = alpha;
        if (light.a.w < 0.5) {
            to_light = normalize(light.a.xyz);
            spec_dir = to_light;
        } else {
            let d = light.a.xyz - vp;
            let dist = max(length(d), 1e-5);
            to_light = d / dist;
            spec_dir = to_light;
            atten = min(pow(light.d.w / dist, light.b.w), 64.0);
            if (light.a.w > 2.5) {
                // Area: a disk facing c.xyz lights the half in front of it,
                // most straight ahead.
                atten *= max(dot(-to_light, normalize(light.c.xyz)), 0.0);
                let radius = light.e.x;
                // The disk as seen from here softens the terminator ...
                h = clamp(max(h, radius / dist), 0.0, 0.95);
                // ... and its highlight is the closest point of the light
                // to the reflected ray, with the lobe widened to keep the
                // energy (the "representative point" of Karis, "Real
                // Shading in Unreal Engine 4", SIGGRAPH 2013).
                let r = reflect(-view_dir, n);
                let to_ray = dot(d, r) * r - d;
                let closest = d + to_ray * clamp(radius / max(length(to_ray), 1e-5), 0.0, 1.0);
                spec_dir = normalize(closest);
                a_spec = clamp(alpha + radius / (2.0 * dist), 0.0, 1.0);
                spec_norm = (alpha / a_spec) * (alpha / a_spec);
            } else if (light.a.w > 1.5) {
                let c = dot(-to_light, normalize(light.c.xyz));
                atten *= smoothstep(light.c.w, max(light.d.x, light.c.w + 1e-4), c);
            }
        }
        let n_dot_l = dot(n, to_light);
        let soft = soft_n_dot_l(n_dot_l, h);
        if (soft <= 0.0 || atten <= 0.0) {
            continue;
        }
        var shadow = 1.0;
        if (light.a.w > 2.5) {
            shadow = area_shadow_factor(light, wp, wn, max(n_dot_l, 0.0), pix);
        } else {
            shadow = shadow_factor(light, wp, wn, max(n_dot_l, 0.0));
        }
        let lit = light.b.rgb * atten * shadow;
        let hv = normalize(spec_dir + view_dir);
        let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - max(dot(hv, view_dir), 0.0), 5.0);
        out.diffuse += (vec3<f32>(1.0) - fresnel) * lit * soft;
        let s_dot_l = dot(n, spec_dir);
        if (s_dot_l > 0.0) {
            let n_dot_h = max(dot(n, hv), 0.0);
            let a2 = a_spec * a_spec;
            let dd = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
            let ndf = a2 / (PI * dd * dd);
            let k = a_spec * 0.5;
            let vis = 1.0 / ((s_dot_l * (1.0 - k) + k) * (n_dot_v * (1.0 - k) + k));
            let spec = ndf * vis * 0.25 * fresnel * L.sky.w * 4.0 * spec_norm;
            out.spec += spec * lit * s_dot_l;
        }
    }
    return out;
}

// Narkowicz's fit of the ACES tone curve (2015).
fn tone_map(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

// The matcap lit by the lights (RFC 0024): the matcap stays the material,
// each light brightens it where it shines and its shadows darken it. A
// surface facing the default key light comes out about as the matcap
// alone; where only the sky and fill reach, darker.
fn lit_matcap(matcap: vec3<f32>, s: LightSum) -> vec3<f32> {
    let exposure = u.lighting.params.z;
    let light = (s.ambient + s.diffuse) * exposure * 0.8;
    // Ease highlights above the matcap's own brightness instead of clipping.
    let gain = light / (1.0 + max(light - vec3<f32>(1.0), vec3<f32>(0.0)) * 0.5);
    return clamp(matcap * gain + s.spec * exposure * 0.5, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The surface under the viewport lights: diffuse plus GGX specular
// (Walter et al., "Microfacet Models for Refraction through Rough
// Surfaces", EGSR 2007) with Schlick's Fresnel and Smith-Schlick
// visibility, sky/ground light and a rim, tone mapped with Narkowicz's
// fit of the ACES curve (2015).
fn lit_color(n: vec3<f32>, vp: vec3<f32>, wp: vec3<f32>, wn_in: vec3<f32>, front: bool, pix: vec2<f32>) -> vec3<f32> {
    let L = u.lighting;
    let s = light_sum(n, vp, wp, wn_in, front, pix, L.surface.w, vec3<f32>(mix(0.02, 0.08, L.sky.w)));
    var color = (s.ambient + s.diffuse) * L.surface.rgb + s.spec;
    // Rim: edges turning away from the viewer catch a little sky light.
    let rim = pow(1.0 - s.n_dot_v, 3.0) * L.params.w;
    color += rim * mix(L.sky.rgb, vec3<f32>(1.0), 0.5);
    return tone_map(color * L.params.z);
}

fn unpack(c: u32) -> vec3<f32> {
    return vec3<f32>(f32(c & 255u), f32((c >> 8u) & 255u), f32((c >> 16u) & 255u)) / 255.0;
}

fn linear_vertex_paint(c: u32) -> vec3<f32> {
    // Unpainted vertices store white, which is already linear white.
    if ((c & 0x00ffffffu) == 0x00ffffffu) {
        return vec3<f32>(1.0);
    }
    return pow(unpack(c), vec3<f32>(2.2));
}

@fragment
fn fs_main(
    i: VsOut,
    @builtin(front_facing) front: bool,
    //PRIM @builtin(primitive_index) prim: u32,
) -> FsOut {
    var gc = i.group_color;
    //PRIM if (piece.flags.x > 0.5) { gc = face_colors[min(prim, arrayLength(&face_colors) - 1u)]; }
    return shade_mesh(i, front, gc, vec4<f32>(0.0), false, vec2<f32>(-1.0));
}

@fragment
fn fs_uv(
    i: VsOut,
    @builtin(front_facing) front: bool,
    //PRIM @builtin(primitive_index) prim: u32,
) -> FsOut {
    var gc = i.group_color;
    //PRIM if (piece.flags.x > 0.5) { gc = face_colors[min(prim, arrayLength(&face_colors) - 1u)]; }
    var base = vec4<f32>(0.0);
    if (uv_display.x != 0u) {
        base = textureSample(base_color_map, base_color_sampler, vec2<f32>(i.surface_uv.x, 1.0 - i.surface_uv.y));
    }
    let uv = i.surface_uv * 10.0;
    let frequency = max(fwidth(uv.x), fwidth(uv.y));
    if (uv_display.y == 1u && i.uv_island != 0u) {
        let parity = (i32(floor(uv.x)) ^ i32(floor(uv.y))) & 1;
        // Fade to the average where the checker is too fine to resolve.
        let fade = smoothstep(0.25, 0.9, frequency);
        let gray = mix(select(0.13, 0.86, parity == 0), 0.495, fade);
        base = vec4<f32>(vec3<f32>(gray), 1.0);
    }
    var material = vec2<f32>(-1.0);
    if ((uv_display.w & 2u) != 0u && uv_display.y == 0u) {
        material = textureSample(material_map, base_color_sampler, vec2<f32>(i.surface_uv.x, 1.0 - i.surface_uv.y)).gb;
    }
    var shaded = shade_mesh(i, front, gc, base, (uv_display.w & 1u) != 0u, material);
    if (uv_display.y == 2u) {
        // Spread consecutive region IDs around the hue wheel. Preserve
        // surface lighting while suppressing the material's original tint.
        // SeamRegionPreview::checked_label reserves the two high bits.
        let region = i.uv_island & 0x3fffffffu;
        let phase = fract(f32(region) * 0.618034) * 6.2831853;
        var tint = vec3<f32>(0.44) + 0.38 * cos(vec3<f32>(phase) + vec3<f32>(0.0, 2.0944, 4.1888));
        if ((i.uv_island & 0x80000000u) != 0u) {
            tint = vec3<f32>(0.98, 0.078, 0.17);
        } else if ((i.uv_island & 0x40000000u) != 0u) {
            tint = vec3<f32>(0.13, 0.29, 0.38);
        }
        let light = dot(shaded.color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        let dim = uv_display.z != 0u && uv_display.z != region;
        shaded.color = vec4<f32>(select(tint, vec3<f32>(0.085), dim) * (0.38 + 1.35 * light), shaded.color.a);
    } else if ((uv_display.w & 8u) != 0u && i.uv_island > 1u) {
        let tint = linear_vertex_paint(i.uv_island);
        shaded.color = vec4<f32>(mix(shaded.color.rgb, tint, 0.62), shaded.color.a);
    } else if (i.uv_island != 0u && i.uv_island == uv_display.z) {
        // Keep the surface legible behind selected points or edges.
        let component_fill = (uv_display.w & 4u) != 0u;
        let tint = select(vec3<f32>(0.08, 0.53, 0.95), vec3<f32>(1.0, 0.30, 0.014), component_fill);
        shaded.color = vec4<f32>(mix(shaded.color.rgb, tint, select(0.45, 0.16, component_fill)), shaded.color.a);
    }
    return shaded;
}

fn matcap_uv(n: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(n.x * 0.49 + 0.5, 0.5 - n.y * 0.49);
}

// Keep the texture's luminance detail and ease the tint out of baked highlights.
fn tint_matcap(cap: vec3<f32>, adjustment: vec4<f32>) -> vec3<f32> {
    if (all(adjustment == vec4<f32>(1.0))) {
        return cap;
    }
    let lum = dot(cap, vec3<f32>(0.2126, 0.7152, 0.0722));
    let tint = smoothstep(0.0, 0.9, distance(adjustment.rgb, vec3<f32>(1.0)));
    let color = mix(cap, adjustment.rgb * lum * (1.0 + 0.55 * tint), tint * (1.0 - smoothstep(0.5, 0.95, lum)));
    let peak = max(color.r, max(color.g, color.b));
    let brightness = adjustment.w / (1.0 + peak * max(adjustment.w - 1.0, 0.0));
    return color * brightness;
}

fn light_viewport_matcap(cap: vec3<f32>, n: vec3<f32>, vp: vec3<f32>, wp: vec3<f32>, wn: vec3<f32>, front: bool, pix: vec2<f32>) -> vec3<f32> {
    if (u.lighting.params.x > 1.5) {
        let f0 = vec3<f32>(mix(0.02, 0.08, u.lighting.sky.w));
        return lit_matcap(cap, light_sum(n, vp, wp, wn, front, pix, u.lighting.surface.w, f0));
    }
    if (u.lighting.params.x > 0.5) {
        return lit_color(n, vp, wp, wn, front, pix);
    }
    return cap;
}

// Blue glaze distinguishes a modeling draft from a saved piece.
fn preview_glaze(color: vec3<f32>) -> vec3<f32> {
    let lum = dot(color, vec3<f32>(0.299, 0.587, 0.114));
    return mix(color, vec3<f32>(0.42, 0.66, 1.0) * (0.35 + lum), 0.6);
}

fn shade_mesh(i: VsOut, front: bool, gc: u32, base: vec4<f32>, baked_vertex_color: bool, material: vec2<f32>) -> FsOut {
    var n = normalize(i.view_normal);
    if (!front) {
        n = -n;
    }
    if (u.params.x > 0.5) {
        // Flat shading: the triangle's own normal from screen-space
        // derivatives of the view position. It always faces the viewer, so
        // back faces need no flip.
        n = normalize(cross(dpdy(i.view_pos), dpdx(i.view_pos)));
    }
    // Sampled in uniform control flow either way, then replaced when lit.
    var color = textureSample(matcap_tex, matcap_sampler, matcap_uv(n), i32(piece.material.x + 0.5)).rgb;
    if (material.x < 0.0) {
        color = light_viewport_matcap(tint_matcap(color, piece.matcap_color), n, i.view_pos, i.world_pos, i.world_normal, front, i.clip.xy);
    }
    // Vertex color: tint by the paint while keeping the material's shading.
    // White (unpainted) leaves the material exactly as it is.
    // View > Show vertex color off: the plain material.
    //
    // The weight ramps smoothly over the whole distance from white, and the
    // brightening that keeps strong colors vivid grows with it. At a
    // stroke's edge the color fades from the paint to white, so a pale
    // in-between used to get the full weight and the full boost, and
    // came out brighter than both sides: a bright outline around every
    // painted area. Now the edge eases from the material into the color.
    let color_map = piece.material.w > 0.5;
    let has_fur_colors = piece.fur_root.w > 0.5;
    var paint = i.paint;
    if (has_fur_colors) {
        let center = piece.fur_root.w - 1.0;
        let t = clamp((i.paint.x - center) / piece.fur_tip.w + 0.5, 0.0, 1.0);
        paint = mix(piece.fur_root.rgb, piece.fur_tip.rgb, t);
    }
    let paint_w = smoothstep(0.0, 0.9, distance(paint, vec3<f32>(1.0))) * u.floor_center.z;
    if (material.x < 0.0 && paint_w > 0.0 && !has_fur_colors && !baked_vertex_color) {
        let lum = dot(color, vec3<f32>(0.299, 0.587, 0.114));
        color = mix(color, paint * lum * (1.0 + 0.6 * paint_w), paint_w);
    }
    if (material.x < 0.0 && (base.a > 0.0 || has_fur_colors)) {
        let lum = dot(color, vec3<f32>(0.299, 0.587, 0.114));
        color = select(base.rgb, paint, has_fur_colors) * lum;
    }
    if (material.x >= 0.0) {
        let L = u.lighting;
        let vertex_tint = select(mix(vec3<f32>(1.0), paint, u.floor_center.z), vec3<f32>(1.0), baked_vertex_color);
        let tint = select(vertex_tint, paint, has_fur_colors);
        let albedo = select(L.surface.rgb, base.rgb, base.a > 0.0) * tint;
        let metal = material.y;
        let f0 = mix(vec3<f32>(0.04), albedo, metal);
        let lights = light_sum(n, i.view_pos, i.world_pos, i.world_normal, front, i.clip.xy, material.x, f0);
        let reflected_sky = L.sky.rgb * f0 * metal;
        color = tone_map(((lights.ambient + lights.diffuse) * albedo * (1.0 - metal)
            + lights.spec + reflected_sky) * L.params.z);
    }
    if (piece.flags.x > 0.5 && !has_fur_colors) {
        let g = unpack(gc);
        // Tint by group color while keeping the matcap's shading.
        let lum = dot(color, vec3<f32>(0.299, 0.587, 0.114));
        color = mix(color, g * lum * 1.6, 0.75);
    }
    if (piece.flags.y > 1.5) {
        color = preview_glaze(color);
    }
    if (piece.flags.y < 0.5) {
        // Inactive pieces (View > Inactive pieces), at strength s.
        let look = piece.material.y;
        let s = piece.material.z;
        let lum = dot(color, vec3<f32>(0.299, 0.587, 0.114));
        if (look > 2.5) {
            // Tint: washed with a color, keeping the shading.
            color = mix(color, piece.inactive_color.rgb * (0.35 + lum), 0.6 * s);
        } else if (look > 1.5) {
            // Darken: colors and materials kept, just darker.
            color = color * (1.0 - 0.55 * s);
        } else if (look > 0.5) {
            // Grey out: desaturated and a little darker (at s = 1, the
            // look OxyBrush always had).
            color = mix(color, vec3<f32>(lum), 0.6 * s) * (1.0 - 0.25 * s);
        }
    }
    if (!front) {
        color = color * vec3<f32>(0.35, 0.35, 0.45);
    }
    let m = clamp(i.mask, 0.0, 1.0) * u.params.y;
    color = mix(color, color * u.mask_color.rgb, m);
    if (color_map) {
        // Keep enough geometric shading to see the form, using the same
        // palette even when a mask or face-group display is enabled.
        let shade = 0.4 + 0.6 * max(n.z, 0.0);
        color = paint * shade;
    }
    var out: FsOut;
    out.color = vec4<f32>(color, 1.0);
    out.normal_depth = vec4<f32>(n, i.view_depth);
    return out;
}

// Viewport background. A gradient is a soft radial falloff, slightly above
// center, so the model reads well against it. Flat uses the edge color alone.
struct BgOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) p: vec2<f32>,
};

@vertex
fn vs_background(@builtin(vertex_index) i: u32) -> BgOut {
    // Fullscreen triangle covering the viewport.
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var o: BgOut;
    o.clip = vec4<f32>(p, 1.0, 1.0);
    o.p = p;
    return o;
}

@fragment
fn fs_background(i: BgOut) -> FsOut {
    let d = length(vec2<f32>(i.p.x * max(u.params.z, 0.1) * 0.7, i.p.y - 0.2));
    // params.w > 0.5 forces t = 1, so the backdrop is the edge color only.
    // With the flag off this is the same smoothstep as before.
    let t = select(smoothstep(0.0, 1.35, d), 1.0, u.params.w > 0.5);
    var out: FsOut;
    out.color = vec4<f32>(mix(u.bg_center.rgb, u.bg_edge.rgb, t), 1.0);
    out.normal_depth = vec4<f32>(0.0);
    return out;
}

// ---- Floor grid ----

struct FloorOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec2<f32>,
};

@vertex
fn vs_floor(@builtin(vertex_index) i: u32) -> FloorOut {
    // Two triangles covering the grid's square.
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let xz = u.floor_center.xy + corners[i] * u.floor.z;
    var o: FloorOut;
    var world = vec3<f32>(xz.x, u.floor.x, xz.y);
    if u.floor.w == 2.0 {
        world = vec3<f32>(xz.x, xz.y, u.floor.x);
    } else if u.floor.w == 3.0 {
        world = vec3<f32>(u.floor.x, xz.y, xz.x);
    }
    o.clip = u.view_proj * vec4<f32>(world, 1.0);
    o.world = xz;
    return o;
}

// Antialiased grid lines: distance to the nearest line in pixels.
fn grid_line(p: vec2<f32>, cell: f32, width: f32) -> f32 {
    let g = p / cell;
    let d = abs(fract(g - 0.5) - 0.5) / max(fwidth(g), vec2<f32>(1e-6));
    return 1.0 - clamp(min(d.x, d.y) - (width - 1.0) * 0.5, 0.0, 1.0);
}

@fragment
fn fs_floor(i: FloorOut) -> FsOut {
    let cell = u.floor.y;
    let minor = grid_line(i.world, cell, 1.0);
    let major = grid_line(i.world, cell * 10.0, 1.3);
    // Fade out towards the edge of the grid and where minor lines get
    // denser than a few pixels (far away or at grazing angles).
    let r = length(i.world - u.floor_center.xy) / u.floor.z;
    let edge = 1.0 - smoothstep(0.45, 1.0, r);
    let density = 1.0 - smoothstep(0.15, 0.45, max(fwidth(i.world.x), fwidth(i.world.y)) / cell);
    let a = max(minor * 0.10 * density, major * 0.22) * edge;
    // Light lines on dark backgrounds, dark lines on light ones.
    let bg = dot(u.bg_center.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let line = select(vec3<f32>(0.5), vec3<f32>(0.1), bg > 0.3);
    var out: FsOut;
    out.color = vec4<f32>(line, a);
    out.normal_depth = vec4<f32>(0.0);
    return out;
}

// Glass samples the opaque pass. The bindings share the existing post layout.
struct GlassViewport {
    proj: vec4<f32>,
    rect: vec4<f32>,
    params: vec4<f32>,
};
@group(2) @binding(0) var<uniform> glass_view: GlassViewport;
@group(2) @binding(1) var glass_scene: texture_2d<f32>;
@group(2) @binding(2) var glass_scene_depth: texture_2d<f32>;
@group(2) @binding(3) var glass_back: texture_2d<f32>;

struct GlassBack {
    @builtin(position) clip: vec4<f32>,
    @location(0) view_depth: f32,
};

@vertex
fn vs_glass_back(v: VsIn) -> GlassBack {
    let pos = vec4<f32>(v.position, 1.0);
    return GlassBack(u.view_proj * pos, -(u.view * pos).z);
}

@fragment
fn fs_glass_back(i: GlassBack) -> @location(0) f32 {
    return i.view_depth;
}

struct GlassExitSurface {
    @builtin(position) clip: vec4<f32>,
    @location(0) view_depth: f32,
    @location(1) view_normal: vec3<f32>,
};

@vertex
fn vs_glass_exit(v: VsIn) -> GlassExitSurface {
    let pos = vec4<f32>(v.position, 1.0);
    return GlassExitSurface(u.view_proj * pos, -(u.view * pos).z, (u.view * vec4<f32>(v.normal, 0.0)).xyz);
}

@fragment
fn fs_glass_exit(i: GlassExitSurface) -> @location(0) vec4<f32> {
    return vec4<f32>(i.view_depth, i.view_normal);
}

fn glass_project(pos: vec3<f32>) -> vec2<f32> {
    let scale = select(-pos.z, 1.0, glass_view.proj.z > 0.5);
    let ndc = pos.xy / (glass_view.proj.xy * scale);
    return glass_view.rect.xy + (vec2<f32>(0.5) + ndc * vec2<f32>(0.5, -0.5)) * glass_view.rect.zw;
}

fn glass_unproject(pixel: vec2<f32>, depth: f32) -> vec3<f32> {
    let scale = select(depth, 1.0, glass_view.proj.z > 0.5);
    let ndc = ((pixel - glass_view.rect.xy) / glass_view.rect.zw - vec2<f32>(0.5)) * vec2<f32>(2.0, -2.0);
    return vec3<f32>(ndc * glass_view.proj.xy * scale, -depth);
}

struct GlassExit {
    pixel: vec2<f32>,
    path: f32,
    total_internal_reflection: bool,
};

// The back buffer belongs to this piece. Intersect the inside ray with the
// sampled exit surface's tangent plane, and check that it projects back
// into the same texel. A few refinements let the lookup follow curved glass.
fn glass_trace_exit(i: VsOut, inside: vec3<f32>, ior: f32, first: vec4<f32>) -> GlassExit {
    let miss = GlassExit(i.clip.xy, 0.0, false);
    if (first.r == 0.0 || first.r <= i.view_depth || inside.z >= -0.05) {
        return miss;
    }
    var pixel = i.clip.xy;
    var surface = first;
    for (var step = 0; step < 4; step++) {
        let texel_center = floor(pixel) + vec2<f32>(0.5);
        let normal = normalize(surface.gba);
        let approach = dot(inside, normal);
        if (surface.r == 0.0 || surface.r <= i.view_depth || !(approach > 0.05)) {
            return miss;
        }
        let point = glass_unproject(texel_center, surface.r);
        let path = dot(point - i.view_pos, normal) / approach;
        if (path <= 0.00001) {
            return miss;
        }
        let exit = i.view_pos + inside * path;
        pixel = glass_project(exit);
        if (any(pixel < glass_view.rect.xy) || any(pixel >= glass_view.rect.xy + glass_view.rect.zw)) {
            return miss;
        }
        let error = abs(pixel - texel_center);
        if (max(error.x, error.y) <= 0.65) {
            let depth = -exit.z;
            let background_depth = textureLoad(glass_scene_depth, vec2<i32>(i.clip.xy), 0).w;
            if (background_depth > i.view_depth && background_depth <= depth) {
                return miss;
            }
            // Snell's law with the ratio reversed (glass to air).
            let outside = refract(inside, -normal, ior);
            if (dot(outside, outside) < 0.01) {
                return GlassExit(pixel, path, true);
            }
            if (outside.z >= -0.05) {
                return miss;
            }
            // Reference images and the clear color have no scene depth.
            let backdrop = select(depth + glass_view.params.w * 0.25, background_depth, background_depth > depth);
            let screen = glass_project(exit + outside * ((backdrop - depth) / -outside.z));
            let limit = vec2<f32>(glass_view.rect.w * 0.176);
            return GlassExit(i.clip.xy + clamp(screen - i.clip.xy, -limit, limit), path, false);
        }
        surface = textureLoad(glass_back, vec2<i32>(pixel), 0);
    }
    return miss;
}

fn glass_behind(pixel: vec2<f32>, fallback: vec2<f32>, depth: f32) -> vec3<f32> {
    let lo = glass_view.rect.xy;
    let hi = lo + glass_view.rect.zw - vec2<f32>(1.0);
    let sample_px = vec2<i32>(clamp(pixel, lo, hi));
    let background_depth = textureLoad(glass_scene_depth, sample_px, 0).w;
    // An offset ray must never bring a foreground opaque piece inside the glass.
    let obstructed = background_depth > 0.0 && background_depth < depth - 0.001;
    let base_px = vec2<i32>(clamp(fallback, lo, hi));
    return textureLoad(glass_scene, select(sample_px, base_px, obstructed), 0).rgb;
}

fn frost_cell(position: vec3<f32>, seed: f32) -> f32 {
    let cell = vec3<i32>(floor(position));
    let f = smoothstep(vec3<f32>(0.0), vec3<f32>(1.0), fract(position));
    var value = 0.0;
    for (var z = 0; z < 2; z++) {
        for (var y = 0; y < 2; y++) {
            for (var x = 0; x < 2; x++) {
                let corner = vec3<i32>(x, y, z);
                let p = bitcast<vec3<u32>>(cell + corner);
                var h = p.x * 73856093u ^ p.y * 19349663u ^ p.z * 83492791u ^ u32(seed) * 2654435761u;
                h = (h ^ (h >> 16u)) * 2246822519u;
                h = (h ^ (h >> 13u)) * 3266489917u;
                let random = f32((h ^ (h >> 16u)) & 65535u) / 65535.0;
                let w = mix(vec3<f32>(1.0) - f, f, vec3<f32>(corner));
                value += random * w.x * w.y * w.z;
            }
        }
    }
    return value;
}

const FROST_TAPS = array(
    vec2<f32>(1.0, 0.0), vec2<f32>(0.7071, 0.7071),
    vec2<f32>(0.0, 1.0), vec2<f32>(-0.7071, 0.7071),
    vec2<f32>(-1.0, 0.0), vec2<f32>(-0.7071, -0.7071),
    vec2<f32>(0.0, -1.0), vec2<f32>(0.7071, -0.7071),
);

// Dielectric Fresnel (Schlick approximation) and a screen-space footprint.
// The exit surface is optional. Multiple bounces would need another ray.
@fragment
fn fs_glass(i: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let n = normalize(select(-i.view_normal, i.view_normal, front));
    let view = select(normalize(-i.view_pos), vec3<f32>(0.0, 0.0, 1.0), glass_view.proj.z > 0.5);
    let ior = piece.glass_tint.w;
    let ray = refract(-view, n, 1.0 / ior);
    let slope = ray.xy / max(abs(ray.z), 0.25) + view.xy / max(abs(view.z), 0.25);
    let shift = clamp(slope * vec2<f32>(1.0, -1.0), vec2<f32>(-0.8), vec2<f32>(0.8));
    var screen = i.clip.xy + shift * glass_view.rect.w * 0.22;
    var tint = piece.glass_tint.rgb;
    var internal_reflection = false;
    if (front && (piece.glass_surface.z > 0.0 || piece.glass_surface.w > 0.0)) {
        let back = textureLoad(glass_back, vec2<i32>(i.clip.xy), 0);
        var path = select(0.0, (back.r - i.view_depth) / max(view.z, 0.25), back.r != 0.0);
        if (piece.glass_surface.w > 0.0) {
            let hit = glass_trace_exit(i, ray, ior, back);
            if (hit.path > 0.0) {
                path = hit.path;
                screen = hit.pixel;
                internal_reflection = hit.total_internal_reflection;
            }
        }
        if (path > 0.00001 && piece.glass_surface.z > 0.0) {
            // Beer–Lambert transmittance uses the picked tint at one unit.
            tint = pow(tint, vec3<f32>(path * piece.glass_surface.z));
        }
    }
    var roughness = piece.glass_surface.x;
    if (piece.glass_surface.y > 0.0) {
        let noise = frost_cell(i.world_pos * 22.0, piece.glass_surface.y);
        roughness = clamp(roughness * (0.65 + 0.7 * noise), 0.0, 1.0);
    }
    let radius = roughness * roughness * glass_view.rect.w * 0.045;
    var transmitted = glass_behind(screen, i.clip.xy, i.view_depth) * 2.0;
    if (radius >= 0.5) {
        for (var k = 0; k < 8; k++) {
            transmitted += glass_behind(screen + FROST_TAPS[k] * radius, i.clip.xy, i.view_depth);
        }
        transmitted *= 0.1;
    } else {
        transmitted *= 0.5;
    }
    let f = (ior - 1.0) / (ior + 1.0);
    let facing = clamp(dot(view, n), 0.0, 1.0);
    let fresnel = select(0.0, f * f + (1.0 - f * f) * pow(1.0 - facing, 5.0), ior > 1.001);
    let reflection = select(fresnel, 1.0, internal_reflection);
    let reflected = reflect(-view, n);
    let studio = mix(0.16, 0.8, smoothstep(-0.45, 0.65, reflected.y));
    let key = pow(max(dot(reflected, normalize(vec3<f32>(-0.35, 0.55, 0.65))), 0.0), mix(110.0, 8.0, roughness));
    var color = mix(transmitted * tint, vec3<f32>(studio + key), reflection);
    color = mix(color, color * u.mask_color.rgb, clamp(i.mask, 0.0, 1.0) * u.params.y);
    return vec4<f32>(color, 1.0);
}
