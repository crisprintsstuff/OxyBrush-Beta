// The fixed-topology Draw calculation in oxy-sculpt: smooth falloff,
// (1 - mask), optional front-face fade, then displacement on the weighted
// area normal. CPU code supplies the same dense chunk candidates and saves
// Undo before committing the returned positions.
struct Candidate {
    position_mask: vec4<f32>,
    normal_weight: vec4<f32>,
}

struct Dab {
    center_radius: vec4<f32>,
    normal_amount: vec4<f32>,
    counts_and_facing: vec4<u32>,
}

@group(0) @binding(0) var<uniform> dab: Dab;
@group(0) @binding(1) var<storage, read_write> vertices: array<Candidate>;
@group(0) @binding(2) var<storage, read_write> sums: array<vec4<f32>>;
var<workgroup> local_sums: array<vec3<f32>, 64>;

fn reduce_normals(lane: u32, value: vec3<f32>) -> vec3<f32> {
    local_sums[lane] = value;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride /= 2u) {
        if lane < stride {
            local_sums[lane] += local_sums[lane + stride];
        }
        workgroupBarrier();
    }
    return local_sums[0];
}

fn smooth_falloff(x: f32) -> f32 {
    return x * x * (3.0 - 2.0 * x);
}

@compute @workgroup_size(64)
fn weigh(@builtin(global_invocation_id) id: vec3<u32>,
         @builtin(local_invocation_index) lane: u32,
         @builtin(workgroup_id) group: vec3<u32>) {
    var weighted_normal = vec3<f32>(0.0);
    if id.x < dab.counts_and_facing.x {
        let v = vertices[id.x];
        let distance = length(v.position_mask.xyz - dab.center_radius.xyz);
        let x = clamp(1.0 - distance / dab.center_radius.w, 0.0, 1.0);
        var facing = 1.0;
        if dab.counts_and_facing.z != 0u {
            facing = smooth_falloff(clamp(dot(v.normal_weight.xyz, dab.normal_amount.xyz) / 0.3, 0.0, 1.0));
        }
        let weight = smooth_falloff(x) * facing * (1.0 - v.position_mask.w);
        vertices[id.x].normal_weight.w = weight;
        weighted_normal = v.normal_weight.xyz * weight;
    }
    let sum = reduce_normals(lane, weighted_normal);
    if lane == 0u {
        sums[group.x] = vec4<f32>(sum, 0.0);
    }
}

@compute @workgroup_size(64)
fn area_normal(@builtin(local_invocation_index) lane: u32) {
    var partial = vec3<f32>(0.0);
    for (var i = lane; i < dab.counts_and_facing.y; i += 64u) {
        partial += sums[i].xyz;
    }
    let sum = reduce_normals(lane, partial);
    if lane == 0u {
        var direction = dab.normal_amount.xyz;
        if dot(sum, sum) > 1e-20 {
            direction = normalize(sum);
        }
        sums[0] = vec4<f32>(direction, 0.0);
    }
}

@compute @workgroup_size(64)
fn move_vertices(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < dab.counts_and_facing.x && vertices[id.x].normal_weight.w > 0.0 {
        let v = vertices[id.x];
        let position = v.position_mask.xyz + sums[0].xyz * (dab.normal_amount.w * v.normal_weight.w);
        vertices[id.x].position_mask = vec4<f32>(position, v.position_mask.w);
    }
}
