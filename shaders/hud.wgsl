// FlightGear's HUD overlay: screen-space glyph quads, alpha blended.
//
// The HUD plane is 640x480 in FG (README.xmlhud); the caller maps it to the
// target's NDC, so this shader only passes positions and colours through. The
// atlas is `R8Unorm` (one byte of coverage per pixel, see
// `crates/fg-render/src/hud.rs::build_atlas`), sampled **nearest** because a
// filtered cell would bleed into its neighbour.

struct HudOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
) -> HudOut {
    var out: HudOut;
    out.position = vec4<f32>(pos, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    return out;
}

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@fragment
fn fs_main(in: HudOut) -> @location(0) vec4<f32> {
    let coverage = textureSample(atlas, atlas_sampler, in.uv).r;
    return vec4<f32>(in.color.rgb, in.color.a * coverage);
}
