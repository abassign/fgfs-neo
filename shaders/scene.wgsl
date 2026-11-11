// F0/F2 scene shader: one directional light + ambient, optional diffuse texture.
// Meshes are in their own local space; `model` (per draw group) places them.

// Must match `Uniforms` in fg-render/src/lib.rs (same order and sizes).
struct Uniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    sun_dir: vec4<f32>,
    /// horizon rgb + fog density
    sky: vec4<f32>,
    /// zenith rgb + sun intensity
    zenith: vec4<f32>,
    /// local vertical
    sky_up: vec4<f32>,
    /// Light view-projection per cascade.
    cascades: array<mat4x4<f32>, 3>,
    /// Cascade far distances (xyz) + shadows enabled (w).
    splits: vec4<f32>,
    /// 1/shadow_map_size, depth bias, unused, unused.
    shadow_params: vec4<f32>,
    /// x = quante luci usare (C79).
    light_count: vec4<u32>,
    /// Luci dell'aereo: posizione+raggio, colore+intensità,
    /// direzione+tipo spot, attenuazione (c,l,q)+esponente spot.
    lights: array<Light, 8>,
};

struct Light {
    position: vec4<f32>,
    color: vec4<f32>,
    direction: vec4<f32>,
    attenuation: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var t_diffuse: texture_2d<f32>;
@group(1) @binding(1) var s_diffuse: sampler;
// Per-mesh pose (F2 animations + material): local transform, then
// p0 = (alpha, emission rgb), p1 = (diffuse multiplier rgb).
struct Object {
    model: mat4x4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    /// (uv offset u/v, cos, sin): `textranslate` / `texrotate`
    p2: vec4<f32>,
    /// (uv center u/v, rotazione in gradi, 0)
    p3: vec4<f32>,
};
@group(2) @binding(0) var<storage, read> objects: array<Object>;
@group(3) @binding(0) var t_shadow: texture_depth_2d_array;
@group(3) @binding(1) var s_shadow: sampler_comparison;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec3<f32>,
    @builtin(instance_index) instance: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec3<f32>,
    // (alpha, emission rgb) and the diffuse multiplier, from the mesh pose.
    @location(4) params: vec4<f32>,
    @location(5) diffuse: vec3<f32>,
    /// Object-ID probe: the mesh index, so a pixel says "which piece".
    @location(6) @interpolate(flat) id: u32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let object = objects[in.instance];
    let m = u.model * object.model;
    let world = m * vec4<f32>(in.position, 1.0);
    out.clip = u.view_proj * world;
    // Tie-break for coplanar surfaces (C96): every mesh has a stable rank, so
    // "who is in front" is decided by data/order, not by depth rounding.
    // eps is tiny (1e-7 NDC): it only breaks exact ties. The big-world noise of
    // the instrument panel was f32 precision and is fixed by the f64 floating
    // origin (C97, docs/world-precision.md).
    out.clip.z = out.clip.z - object.p3.w * 1.0e-7 * out.clip.w;
    out.world = world.xyz;
    // Rigid transforms: the 3x3 part is fine for normals.
    out.normal = (m * vec4<f32>(in.normal, 0.0)).xyz;
    // UV animate (quadranti, tamburi, aghi): traslazione e rotazione attorno al
    // centro, come `SGTextranslateAnimation`/`SGTexRotateAnimation` (C92).
    var uv = in.uv;
    if (object.p3.z != 0.0) {
        let c = object.p3.xy;
        let d = uv - c;
        uv = vec2<f32>(d.x * object.p2.z - d.y * object.p2.w,
                       d.x * object.p2.w + d.y * object.p2.z) + c;
    }
    out.uv = uv + object.p2.xy;
    out.color = in.color;
    out.params = object.p0;
    out.diffuse = object.p1.xyz;
    out.id = in.instance;
    return out;
}

/// 3x3 PCF against the cascade that covers this view distance.
fn shadow_factor(world: vec3<f32>, normal: vec3<f32>, view_distance: f32) -> f32 {
    if (u.splits.w < 0.5) {
        return 1.0;
    }
    var cascade = -1;
    if (view_distance <= u.splits.x) {
        cascade = 0;
    } else if (view_distance <= u.splits.y) {
        cascade = 1;
    } else if (view_distance <= u.splits.z) {
        cascade = 2;
    }
    if (cascade < 0) {
        return 1.0;
    }

    // Normal offset: cheaper and more stable than a large depth bias.
    let offset_world = normal * (u.shadow_params.y * 8.0);
    let lp = u.cascades[cascade] * vec4<f32>(world + offset_world, 1.0);
    let ndc = lp.xyz / lp.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return 1.0;
    }
    let depth = ndc.z - u.shadow_params.y;
    let texel = u.shadow_params.x;
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let o = vec2<f32>(f32(x), f32(y)) * texel;
            sum += textureSampleCompareLevel(t_shadow, s_shadow, uv + o, cascade, depth);
        }
    }
    return sum / 9.0;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // OBJECT-ID PROBE (`--probe-objects`): every mesh with a unique colour,
    // then read the pixel and map it back to the name. shadow_params.w = 1.
    if (u.shadow_params.w > 0.5) {
        let k = in.id;
        return vec4<f32>(
            f32(k & 255u) / 255.0,
            f32((k >> 8u) & 255u) / 255.0,
            f32((k >> 16u) & 255u) / 255.0,
            1.0,
        );
    }
    // SONDA fronte/retro (FG_PROBE_FACES=1): verde = faccia front, rosso = back.
    if (u.shadow_params.z > 0.5) {
        return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), vec4<f32>(0.0, 1.0, 0.0, 1.0), front);
    }
    let texel = textureSample(t_diffuse, s_diffuse, in.uv).rgb;
    let albedo = texel * in.color * in.diffuse;

    var n = in.normal;
    // Hidden/zero-scaled meshes give a zero normal; keep the shader finite.
    if (length(n) < 1e-6) {
        n = vec3<f32>(0.0, 0.0, 1.0);
    }
    n = normalize(n);
    if (!front) {
        n = -n;
    }
    let l = normalize(-u.light_dir.xyz);
    let v = normalize(u.camera_pos.xyz - in.world);
    let h = normalize(l + v);

    let ndl = max(dot(n, l), 0.0);
    let spec = pow(max(dot(n, h), 0.0), 32.0) * 0.15;
    let ambient = 0.25;

    // Shadows only damp the direct sun term, never the ambient/emissive.
    let view_distance = length(u.camera_pos.xyz - in.world);
    let shadow = shadow_factor(in.world, n, view_distance);
    var c = albedo * (ambient + ndl * 0.9 * shadow)
        + vec3<f32>(spec) * shadow
        + in.params.yzw;

    // Aircraft lights (`<light>` in the model XMLs): point/spot with the OSG
    // attenuation 1/(c + l·d + q·d²). Positions are in model space, so the draw
    // group matrix brings them into the world (C79).
    let count = min(u.light_count.x, 8u);
    for (var i = 0u; i < count; i = i + 1u) {
        let light = u.lights[i];
        let lp = (u.model * vec4<f32>(light.position.xyz, 1.0)).xyz;
        let to_light = lp - in.world;
        let dist = max(length(to_light), 1e-4);
        let dir = to_light / dist;
        var spot = 1.0;
        if (light.direction.w > 0.5) {
            // `<direction>` è il verso in cui la luce illumina: il cono si apre
            // *dal* faro verso il frammento, quindi (frammento − luce).
            let spot_dir = normalize((u.model * vec4<f32>(light.direction.xyz, 0.0)).xyz);
            let cos_angle = max(dot(normalize(in.world - lp), spot_dir), 0.0);
            spot = pow(cos_angle, max(light.attenuation.w, 1.0));
        }
        let att = light.attenuation.x
            + light.attenuation.y * dist
            + light.attenuation.z * dist * dist;
        let lit = max(dot(n, dir), 0.0) * spot / max(att, 1e-4);
        c += albedo * light.color.rgb * (light.color.w * lit);
    }

    // Distance fog towards the horizon colour, so terrain melts into the sky.
    let dist = length(u.camera_pos.xyz - in.world);
    let fog = 1.0 - exp(-dist * u.sky.w);
    c = mix(c, u.sky.xyz, clamp(fog, 0.0, 1.0));
    return vec4<f32>(c, in.params.x);
}
