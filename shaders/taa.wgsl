// Temporal anti-aliasing: blend the jittered current frame with the history,
// clamping the history to the 3x3 neighbourhood of the current pixel
// (variance clipping). Without motion vectors this is what keeps moving
// geometry from ghosting.

@group(0) @binding(0) var t_current: texture_2d<f32>;
@group(0) @binding(1) var t_history: texture_2d<f32>;
@group(0) @binding(2) var s_linear: sampler;
@group(0) @binding(3) var<uniform> params: vec4<f32>; // (blend, texel x, texel y, reset)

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(params.y, params.z);
    let current = textureSample(t_current, s_linear, in.uv).rgb;
    if (params.w > 0.5) {
        // First frame after a resize: no usable history.
        return vec4<f32>(current, 1.0);
    }

    var lo = current;
    var hi = current;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let c = textureSample(t_current, s_linear, in.uv + vec2<f32>(f32(x), f32(y)) * texel).rgb;
            lo = min(lo, c);
            hi = max(hi, c);
        }
    }
    let history = textureSample(t_history, s_linear, in.uv).rgb;
    let clamped = clamp(history, lo, hi);
    return vec4<f32>(mix(clamped, current, params.x), 1.0);
}
