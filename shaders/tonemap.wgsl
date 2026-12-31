// Fullscreen tone mapping: HDR (Rgba16Float) -> display-referred sRGB.
// One fullscreen triangle, no vertex buffer. Kept deliberately simple: the
// HDR pipeline stores linear radiance, this pass maps it to [0,1].

@group(0) @binding(0) var t_hdr: texture_2d<f32>;
@group(0) @binding(1) var s_hdr: sampler;
/// x = visual sensitivity in EV stops (log2 exposure, C208).
@group(0) @binding(2) var<uniform> eye: vec4<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    // (0,0) (2,0) (0,2) in clip space -> covers the viewport.
    var xy = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return out;
}

// Narkowicz ACES approximation: cheap, monotonic, good enough to compare with
// FG's HDR output.
fn aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(t_hdr, s_hdr, in.uv).rgb;
    // Logarithmic visual sensitivity: +1 EV doubles the radiance, -1 halves it.
    // Stored in `/sim/rendering/exposure-ev` (launcher memory `options.exposure_ev`).
    let exposed = hdr * exp2(eye.x);
    return vec4<f32>(aces(exposed), 1.0);
}
