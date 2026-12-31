// Sky pass: fullscreen triangle, evaluated per pixel in HDR.
//
// Model: zenith/horizon gradient driven by the sun elevation (the viewer
// supplies both colours), a warm twilight glow around the sun's azimuth, a sun
// disk reddened at low elevation and by haze, and the moon with its phase
// (0 = new, 0.5 = full) dimmed/reddened near the horizon and in poor
// visibility. It is a "look-alike" model, not Preetham: the parameters live in
// `Camera` so they can be tuned against FG's screenshots with the A/B bench.
//
// Visibility: `u.sky.w` is the exponential fog density; visibility = 4.605 / w
// (FG's `-ln(0.01)` constant). `haze` = 0 at the 55 km default, 1 at very poor
// visibility: it lifts/desaturates the horizon, reddens and dims the sun, and
// makes the moon paler — the weather tab and METAR change the sky too.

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
    /// direction towards the moon (xyz) + illuminated fraction (w)
    moon_dir: vec4<f32>,
    /// moon phase (0 new .. 0.5 full .. 1 new)
    moon_phase: vec4<f32>,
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
    let moon = normalize(u.moon_dir.xyz);
    let sun_h = dot(sun, up);
    let h = dot(dir, up);

    // Visibility from the fog density (same constant as `fg_sim::weather`).
    let vis_m = 4.60517 / max(u.sky.w, 1.0e-7);
    let haze = clamp(1.0 - vis_m / 55000.0, 0.0, 1.0);

    // Base gradient; haze lifts and desaturates the horizon band.
    // Exponential falloff keeps the horizon band low: the upper sky stays
    // blue while the warm glow lives near the horizon.
    let t = 1.0 - exp(-4.5 * max(h, 0.0));
    let horizon_grey = dot(u.sky.xyz, vec3<f32>(0.30, 0.50, 0.20)) * 0.85 + 0.06;
    let horizon = mix(u.sky.xyz, vec3<f32>(horizon_grey), haze * 0.6);
    var col = mix(horizon, u.zenith.xyz, t);

    // Golden hour: a warm band around the horizon on the sun's side, plus a
    // fainter whole-horizon orange wash. Peaks with the sun at the horizon and
    // fades before full day and into astronomical twilight.
    let sun_flat = sun - up * sun_h;
    let dir_flat = dir - up * h;
    let sun_len = length(sun_flat);
    let dir_len = length(dir_flat);
    var az_cos = 0.0;
    if (sun_len > 1.0e-4 && dir_len > 1.0e-4) {
        az_cos = max(dot(dir_flat / dir_len, sun_flat / sun_len), 0.0);
    }
    let twilight = smoothstep(-0.18, -0.02, sun_h) * (1.0 - smoothstep(0.02, 0.30, sun_h));
    let band = exp(-max(h, 0.0) * 5.0);
    let warm = mix(vec3<f32>(1.0, 0.30, 0.06), vec3<f32>(1.0, 0.62, 0.25), smoothstep(-0.02, 0.28, sun_h));
    col += warm * (pow(az_cos, 4.0) * twilight * band * (1.05 + 0.45 * haze));
    col += vec3<f32>(0.90, 0.34, 0.16) * (twilight * exp(-max(h, 0.0) * 10.0) * 0.06);

    // Below the horizon (only a sliver: the ground covers it) fade to haze.
    if (h < 0.0) {
        // Gentle below-horizon haze (continuous at h = 0): a steep darkening
        // painted a visible seam where the terrain tiles end.
        col = mix(horizon, horizon * 0.55, clamp(-h * 2.5, 0.0, 1.0));
    }

    // Sun disk + glow: reddened near the horizon and damped by haze.
    let sd = max(dot(dir, sun), 0.0);
    let low = 1.0 - smoothstep(0.0, 0.35, sun_h);
    let sun_col = mix(vec3<f32>(1.0, 0.95, 0.86), vec3<f32>(1.0, 0.36, 0.09), low);
    let disk_hide = smoothstep(-0.03, 0.01, sun_h);
    let disk = pow(sd, 2200.0) * 14.0 * disk_hide * (1.0 - 0.55 * haze);
    let glow = pow(sd, 24.0) * (0.10 + 0.35 * low + 0.25 * haze);
    col += sun_col * (disk + glow) * u.zenith.w;

    // Moon: phase-shaped disk + faint halo, dimmed/reddened near the horizon
    // and in haze. Lit if dot(normal, sun_at_moon) > 0 on the visible disk.
    let moon_illum = clamp(u.moon_dir.w, 0.0, 1.0);
    let moon_h = dot(moon, up);
    if (moon_illum > 0.002 && moon_h > -0.05) {
        let md = max(dot(dir, moon), 0.0);
        let moon_r = 0.012;
        let right_raw = cross(up, moon);
        let right = normalize(select(vec3<f32>(1.0, 0.0, 0.0), right_raw, length(right_raw) > 1.0e-4));
        let mup = normalize(cross(moon, right));
        let d = dir - moon * md;
        let px = dot(d, right) / moon_r;
        let py = dot(d, mup) / moon_r;
        let r2 = px * px + py * py;
        let alpha = 2.0 * 3.14159265 * u.moon_phase.x;
        let sun_m = sun - moon * dot(sun, moon);
        let sun_ml = length(sun_m);
        var sx = 0.0;
        var sy = 0.0;
        if (sun_ml > 1.0e-5) {
            sx = dot(sun_m / sun_ml, right);
            sy = dot(sun_m / sun_ml, mup);
        }
        var lit = 0.0;
        if (r2 <= 1.0) {
            let z = sqrt(max(1.0 - r2, 0.0));
            let along = px * sx + py * sy;
            let sun_side = along * sin(alpha) - z * cos(alpha);
            lit = smoothstep(-0.04, 0.04, sun_side);
        }
        let moon_col = mix(
            vec3<f32>(0.95, 0.96, 1.0),
            vec3<f32>(1.0, 0.72, 0.45),
            clamp(1.0 - moon_h * 4.0, 0.0, 1.0),
        );
        let moon_dim = (1.0 - 0.6 * haze)
            * smoothstep(-0.02, 0.06, moon_h)
            * (0.35 + 0.65 * moon_illum);
        let halo = pow(md, 600.0) * 0.10 + pow(md, 40.0) * 0.012;
        col += moon_col * (lit * (1.0 - haze * 0.4) + halo * (0.5 + haze)) * moon_dim * 1.6;
    }

    return vec4<f32>(col, 1.0);
}
