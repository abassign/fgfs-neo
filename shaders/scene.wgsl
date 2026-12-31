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
    /// direction towards the moon (xyz) + illuminated fraction (w)
    moon_dir: vec4<f32>,
    /// moon phase (0 new .. 0.5 full .. 1 new)
    moon_phase: vec4<f32>,
    /// Colour and density of the emitted night light (C231): the lamp mix and
    /// brightness sliders, shared by lightmaps and street-light spill.
    night_light: vec4<f32>,
    /// Model matrix of the aircraft lights (their space, whatever the group)
    light_model: mat4x4<f32>,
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
    lights: array<Light, 32>,
};

struct Light {
    /// xyz position, w = range
    position: vec4<f32>,
    /// diffuse rgb, w = intensity
    color: vec4<f32>,
    /// ambient rgb
    ambient: vec4<f32>,
    /// specular rgb
    specular: vec4<f32>,
    /// xyz direction, w = 1 for spot
    direction: vec4<f32>,
    /// x = cos(spot-cutoff), y = spot exponent
    spot: vec4<f32>,
    /// xyz = c, l, q attenuation coefficients (FG legacy)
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
    /// (rgb: ambient, w: `<diffuse>` replaces the AC3D colour)
    p4: vec4<f32>,
    /// (rgb: specular, w: shininess)
    p5: vec4<f32>,
};
@group(2) @binding(0) var<storage, read> objects: array<Object>;
@group(3) @binding(0) var t_shadow: texture_depth_2d_array;
@group(3) @binding(1) var s_shadow: sampler_comparison;
// C229: FG night lightmap (buildings-lightmap, atlas_facades_LM, roads_LM).
@group(4) @binding(0) var t_lightmap: texture_2d<f32>;
@group(4) @binding(1) var s_lightmap: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec3<f32>,
    /// Per-vertex street-light spill RGB (C230).
    @location(4) night: vec4<f32>,
    @builtin(instance_index) instance: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec3<f32>,
    // (alpha, emission rgb) and the diffuse multiplier, from the mesh pose;
    // diffuse.w = 1 for transparent meshes (multiply alpha by the texture alpha).
    @location(4) params: vec4<f32>,
    @location(5) diffuse: vec4<f32>,
    /// Object-ID probe: the mesh index, so a pixel says "which piece".
    @location(6) @interpolate(flat) id: u32,
    /// (rgb: ambient, w: `<diffuse>` replaces the AC3D colour)
    @location(7) @interpolate(flat) mat_a: vec4<f32>,
    /// (rgb: specular, w: shininess)
    @location(8) @interpolate(flat) mat_s: vec4<f32>,
    /// Per-vertex street-light spill RGB (C230).
    @location(9) night: vec4<f32>,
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
    out.diffuse = object.p1;
    out.id = in.instance;
    out.mat_a = object.p4;
    out.mat_s = object.p5;
    out.night = in.night;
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
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    let lm = textureSample(t_lightmap, s_lightmap, in.uv).rgb;
    let lm_lum = max(max(lm.r, lm.g), lm.b);
    // FG material animation: `<diffuse>` replaces the AC3D material colour;
    // multiplying it left the SVG-imported plates black (0 * 0.5 = 0).
    let base = select(in.color * in.diffuse.xyz, in.diffuse.xyz, in.mat_a.w > 0.5);
    let albedo = tex.rgb * base;
    let specular_color = in.mat_s.rgb;
    let shininess = max(in.mat_s.w, 1.0);
    // FG's HDR model uses the material `<ambient>` as an occlusion factor on
    // the ambient light (`ambient_factor` -> gbuffer occlusion), not as a
    // colour: the AC3D default 0.8 is neutral, 0 is the darkest (0.5 here:
    // our material set was authored for the old fixed-function path).
    let material_ao = clamp(dot(in.mat_a.rgb, vec3<f32>(0.3333)) / 0.8, 0.0, 1.0);
    let ao = 0.5 + 0.5 * material_ao;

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
    let spec = pow(max(dot(n, h), 0.0), shininess) * specular_color;
    // Sun elevation as the sky pass computes it: 1 by day, 0 at night (C171d).
    // By day this is exactly the previous lighting; at night the ambient drops
    // and the direct sun disappears, so the lamps and the emissive materials are
    // the only light there is.
    let sun = clamp(u.zenith.w, 0.0, 1.0);
    // Moonlight at night: cool, weak, only its upward direction counts. Scaled
    // by (1 - sun) so the daytime image is exactly the previous one.
    let moon_dir = normalize(u.moon_dir.xyz);
    let moon_h = max(dot(moon_dir, normalize(u.sky_up.xyz)), 0.0);
    let moon_amt = clamp(u.moon_dir.w, 0.0, 1.0) * moon_h * (1.0 - sun);
    let ndl_m = max(dot(n, moon_dir), 0.0);
    let moon_tint = vec3<f32>(0.55, 0.66, 0.95);
    // Ambient comes only from the sun's elevation: day ~0.22, twilight fades
    // to **exactly 0** below astronomical twilight (C209). Any night floor is a
    // bias on unlit surfaces (the gauges' backgrounds glowed in total darkness);
    // the moon acts only as a directional light, shadowed by the hull.
    let up = normalize(u.sky_up.xyz);
    let sun_el = dot(normalize(u.sun_dir.xyz), up);
    let daylight = smoothstep(-0.25, 0.05, sun_el);
    let ambient = 0.22 * daylight;
    // Sky hemisphere: upward faces get the sky, downward ones stay darker.
    // Cheap stand-in for FG's environment ambient (`shading_opaque.glsl`).
    let hemi = 0.7 + 0.3 * max(dot(n, normalize(u.sky_up.xyz)), 0.0);

    // Shadows only damp the direct sun/moon terms, never the ambient/emissive.
    let view_distance = length(u.camera_pos.xyz - in.world);
    let shadow = shadow_factor(in.world, n, view_distance);
    var c = albedo
            * (ambient * ao * hemi
                + ndl * 0.9 * sun * shadow
                + ndl_m * 0.06 * moon_amt * shadow * moon_tint)
        + spec * 0.9 * sun * shadow
        + in.params.yzw
        // C229: FG lightmaps glow at night (exactly 0 by day, so no daylight
        // change). Gate the low facade base and pull the osm2city green-tinted
        // facade LM toward warm window light (buildings-lightmap is warm already).
        // C229/C231: FG night lightmaps tinted and scaled by the lamp mix and
        // brightness sliders (exactly 0 by day).
        + mix(vec3<f32>(lm_lum), lm, 0.08) * u.night_light.rgb
            * smoothstep(0.06, 0.25, lm_lum) * (1.0 - daylight) * 1.8
        // C230/C231: street-light spill baked neutral per building vertex,
        // coloured and scaled by the same slider colour (exactly 0 by day).
        + albedo * in.night.rgb * u.night_light.rgb * (1.0 - daylight);

    // Aircraft lights (`<light>` in the model XMLs). Positions are in model
    // space (`u.light_model`, the aircraft's matrix, C182), and the G91's
    // exterior beams use FG's legacy attenuation 1/(c + l·d + q·d²) with a
    // window at `<range-m>` (C175/C182).
    let count = min(u.light_count.x, 32u);
    for (var i = 0u; i < count; i = i + 1u) {
        let light = u.lights[i];
        let lp = (u.light_model * vec4<f32>(light.position.xyz, 1.0)).xyz;
        let to_light = lp - in.world;
        let dist = max(length(to_light), 1e-4);
        let dir = to_light / dist;
        // FG's spot cone (`clustered.glsl`): zero outside `spot-cutoff`,
        // `cos^exponent` inside (the direction points from the lamp outwards).
        var spot = 1.0;
        if (light.direction.w > 0.5) {
            let spot_dir = normalize((u.light_model * vec4<f32>(light.direction.xyz, 0.0)).xyz);
            let cd = dot(normalize(in.world - lp), spot_dir);
            if (cd >= light.spot.x) {
                spot = pow(max(cd, 0.0), max(light.spot.y, 0.0));
            } else {
                spot = 0.0;
            }
        }
        let range = max(light.position.w, 0.5);
        let win = clamp(1.0 - pow(dist / range, 4.0), 0.0, 1.0);
        // FG legacy attenuation 1/(c + l·d + q·d²), zero past `<range-m>`: the
        // G91 exterior lights are calibrated for it (diffuse 30 with
        // c=1, l=0.022, q=0.0019); pure inverse-square hid the landing beam.
        let denom = max(
            light.attenuation.x
                + light.attenuation.y * dist
                + light.attenuation.z * dist * dist,
            1.0e-4,
        );
        let att = (win * win) / denom * spot * light.color.w;
        // Legacy channels: ambient is uniform, diffuse follows N·L, specular a
        // small Blinn highlight (the G91's `canopy-ambient-gray-specular` is a
        // specular-only light).
        let ndl_l = max(dot(n, dir), 0.0);
        let h_l = normalize(dir + v);
        let spec_l = pow(max(dot(n, h_l), 0.0), shininess) * specular_color;
        c += albedo
                * (light.ambient.rgb * ao * hemi + light.color.rgb * ndl_l)
                * att
            + spec_l * light.specular.rgb * att * 0.5;
    }

    // Distance fog towards the horizon colour, so terrain melts into the sky.
    let dist = length(u.camera_pos.xyz - in.world);
    let fog = 1.0 - exp(-dist * u.sky.w);
    c = mix(c, u.sky.xyz, clamp(fog, 0.0, 1.0));
    // FG `model_transparent.frag`: alpha = texture alpha * material alpha.
    // The SFOM disk textures carry their graduations in the alpha channel;
    // ignoring it painted the whole quad as a solid emissive green disk (C190).
    var alpha = in.params.x;
    if (in.diffuse.w > 1.5) {
        // Blend::Cutout (foliage): alpha-tested, drawn opaque.
        if (alpha * tex.a < 0.5) {
            discard;
        }
        alpha = 1.0;
    } else if (in.diffuse.w > 0.5) {
        alpha = alpha * tex.a;
    }
    return vec4<f32>(c, alpha);
}
