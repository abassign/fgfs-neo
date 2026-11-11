// Sky pass: fullscreen triangle, evaluated per pixel in HDR.
//
// Model: zenith/horizon gradient driven by the sun elevation (the viewer
// supplies both colours), plus a sun disk/glow. It is a "look-alike" model,
// not Preetham: the parameters live in `Camera` so they can be tuned against
// FG's screenshots with the A/B bench.

struct Uniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
    sun_dir: vec4<f32>,
    /// horizon rgb, fog density
    sky: vec4<f32>,
    /// zenith rgb, sun intensity
    zenith: vec4<f32>,
    /// local vertical (xyz)
    sky_up: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    var xy = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.ndc = xy * 2.0 - 1.0;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Ray through the pixel: inverse view-projection of the far plane.
    let far = u.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w - u.camera_pos.xyz);
    let up = normalize(u.sky_up.xyz);
    let sun = normalize(u.sun_dir.xyz);

    let h = dot(dir, up);              // -1 nadir .. +1 zenith
    let t = pow(clamp(h, 0.0, 1.0), 0.45);
    var col = mix(u.sky.xyz, u.zenith.xyz, t);

    // Below the horizon (only a sliver: the ground covers it) fade to haze.
    if (h < 0.0) {
        col = mix(u.sky.xyz, u.sky.xyz * 0.4, clamp(-h * 6.0, 0.0, 1.0));
    }

    // Sun disk + glow. Energy kept low so the tone mapper does not clip badly.
    let sd = max(dot(dir, sun), 0.0);
    let disk = pow(sd, 1200.0) * 12.0;
    let glow = pow(sd, 8.0) * 0.10;
    col += vec3<f32>(1.0, 0.86, 0.62) * (disk + glow) * u.zenith.w;

    return vec4<f32>(col, 1.0);
}
