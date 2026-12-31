// Emissive glow: bright-pass, downsample pyramid, tent upsample, composite.
//
// FG reaches the same look with a `<effect>` on a fake quad (a 2 m plate under
// `Effects/`, additive with a radial falloff) because OSG has no HDR stage.
// Here the glow comes from our own chain on the HDR target: everything above
// the threshold bleeds into its neighbourhood before the tone mapper, so an
// emissive value of 2.0 reads as a lamp instead of a flat white slab.
//
// One bind group per pass: source texture, sampler, parameters (threshold,
// strength). `fs_composite` also reads the bloom pyramid's level 0.
// Texel sizes are taken from `textureDimensions`, so no per-level uniform.

@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var s_src: sampler;
@group(0) @binding(2) var<uniform> params: vec4<f32>;
@group(0) @binding(3) var t_bloom: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    var xy = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return out;
}

/// 2x2 box at the corners of the source texel: halves the resolution without
/// aliasing the bright spots the light comes from.
fn downsample(uv: vec2<f32>) -> vec3<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(t_src));
    var sum = textureSample(t_src, s_src, uv + vec2<f32>(-0.5, -0.5) * t).rgb;
    sum += textureSample(t_src, s_src, uv + vec2<f32>(0.5, -0.5) * t).rgb;
    sum += textureSample(t_src, s_src, uv + vec2<f32>(-0.5, 0.5) * t).rgb;
    sum += textureSample(t_src, s_src, uv + vec2<f32>(0.5, 0.5) * t).rgb;
    return sum * 0.25;
}

/// Soft knee at `t`: what is below the threshold contributes nothing, above it
/// contributes the excess only (so a lamp keeps its colour, the scene keeps its
/// contrast).
fn brighten(c: vec3<f32>, t: f32) -> vec3<f32> {
    let l = max(c.r, max(c.g, c.b));
    let k = max(l - t, 0.0) / max(l, 1e-4);
    return c * k;
}

@fragment
fn fs_threshold(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(brighten(downsample(in.uv), params.x), 1.0);
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(downsample(in.uv), 1.0);
}

/// 3x3 tent (weights 1,2,1): smooth enough at these sizes and cheap.
@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(t_src));
    var sum = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let w = f32(2 - abs(x) - abs(y));
            sum += textureSample(t_src, s_src, in.uv + vec2<f32>(f32(x), f32(y)) * t).rgb * w;
            wsum += w;
        }
    }
    return vec4<f32>(sum / wsum, 1.0);
}

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(t_src, s_src, in.uv).rgb;
    let bloom = textureSample(t_bloom, s_src, in.uv).rgb;
    return vec4<f32>(hdr + bloom * params.y, 1.0);
}
