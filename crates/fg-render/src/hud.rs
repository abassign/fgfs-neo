//! # Mechanism: FlightGear's 2D HUD overlay (the drawing half)
//!
//! FlightGear's HUD is a **2D overlay** in a fixed 640x480 plane, described by
//! XML (`$FG_ROOT/Huds/*.xml`, `$FG_ROOT/Docs/README.hud`): origin at the centre
//! of that plane, `x` right, `y` **up**, items placed by `<x>`/`<y>`. The aircraft
//! does not get a special case; the data says what is shown and where.
//!
//! This module is the renderer side: an alpha-blended screen-space pass (no
//! depth, drawn **after** tone mapping, like FG's `DISPLAY` subsystem) with one
//! texture — the bitmap font of [`font`] — and a vertex buffer of glyph quads.
//! It knows nothing about properties or XML: [`fgviewer`] turns the HUD file into
//! a [`Hud`] draw list each frame.
//!
//! Contract:
//! * [`Hud`] holds quads in **overlay coordinates** (640x480, centre origin,
//!   `y` up) — no pixels, no aspect: the pass scales by
//!   `min(width/640, height/480)` and centres the plane, so a HUD looks the same
//!   at any resolution (FG's overlay is always 640x480);
//! * [`Resources::encode`] draws whatever is in the list into an existing colour
//!   target with `load`, so it never clears the frame under it;
//! * the pipeline is built **per target format** (the offscreen target is
//!   `Rgba8UnormSrgb`, a swapchain may be `Bgra8UnormSrgb`) and cached;
//! * text is a monospace 8x12 cell: FG uses OSG's font, we have no font engine
//!   (a declared approximation, `docs/hud.md`).
//!
//! Not implemented yet (declared, never silent): `<tape>`, `<gauge>`, `<dial>`,
//! `<ladder>` and the 3D (`<enable3d>`) placement — those items are counted and
//! logged by the caller.
//!
//! FG reference: `src/HUD/hud.cxx` (`/sim/hud/path`, `/sim/hud/visibility[n]`),
//! `$FG_ROOT/Huds/` (the item definitions), `$FG_ROOT/Docs/README.hud`.
//! Verified by: `text_is_laid_out_in_the_overlay_plane`,
//! `the_plane_is_scaled_and_centred`, `every_ascii_glyph_has_its_rows`.

use std::sync::Mutex;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

pub mod font;

/// FlightGear's HUD overlay plane: always 640x480 (`README.xmlhud`, "About
/// Instrument Placement").
pub const OVERLAY_W: f32 = 640.0;
pub const OVERLAY_H: f32 = 480.0;

const SHADER: &str = include_str!("../../../shaders/hud.wgsl");

/// The atlas is the font in cells of `GLYPH_W`x`GLYPH_H`, plus one white cell
/// (used for solid fills, e.g. a future gauge tape).
const ATLAS_COLS: u32 = 16;
const ATLAS_ROWS: u32 = (font::COUNT as u32).div_ceil(ATLAS_COLS);
const CELL_W: u32 = font::GLYPH_W as u32;
const CELL_H: u32 = font::GLYPH_H as u32;
const ATLAS_W: u32 = ATLAS_COLS * CELL_W;
const ATLAS_H: u32 = (ATLAS_ROWS + 1) * CELL_H;
/// The white cell is the first cell of the row after the glyphs.
const WHITE_CELL: [f32; 2] = [0.0, ATLAS_ROWS as f32 * CELL_H as f32];

/// How a line of text is anchored at its `<x>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

impl Align {
    /// FG's spelling (`<halign>left</halign>`), as it appears in `Huds/*.xml`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "center" | "centre" => Some(Self::Center),
            "right" => Some(Self::Right),
            _ => None,
        }
    }
}

/// One textured quad, in the 640x480 overlay plane, `y` up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Top-left corner in the atlas, texels.
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// The four corners, bottom-left first, for quads that are **not** axis
    /// aligned (a rotated pitch-ladder rung). `None` = use `x`/`y`/`w`/`h`.
    pub corners: Option<[[f32; 2]; 4]>,
}

/// The HUD drawing list of one frame.
#[derive(Clone, Debug, Default)]
pub struct Hud {
    quads: Vec<Quad>,
}

impl Hud {
    pub fn clear(&mut self) {
        self.quads.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    /// Width of a line in overlay pixels (the font is monospace).
    pub fn text_width(text: &str) -> f32 {
        text.chars().count() as f32 * font::GLYPH_W as f32
    }

    /// A line of text whose cell starts at `y` (the text sits **above** `y`,
    /// which is how FG's HUD fonts place it: `y` grows upwards).
    pub fn text(&mut self, x: f32, y: f32, align: Align, color: [f32; 4], text: &str) {
        let width = Self::text_width(text);
        let mut pen = match align {
            Align::Left => x,
            Align::Center => x - width * 0.5,
            Align::Right => x - width,
        };
        for ch in text.chars() {
            let code = ch as u32;
            // Anything outside ASCII 32..126 is drawn as '?': a HUD label is
            // numbers and a few words, and a missing glyph must not shift the
            // line (FG's font falls back the same way).
            let code =
                if (font::FIRST as u32..font::FIRST as u32 + font::COUNT as u32).contains(&code) {
                    code
                } else {
                    b'?' as u32
                };
            let cell = code - font::FIRST as u32;
            let col = cell % ATLAS_COLS;
            let row = cell / ATLAS_COLS;
            self.quads.push(Quad {
                x: pen,
                y,
                w: font::GLYPH_W as f32,
                h: font::GLYPH_H as f32,
                uv: [(col * CELL_W) as f32, (row * CELL_H) as f32],
                color,
                corners: None,
            });
            pen += font::GLYPH_W as f32;
        }
    }

    /// A solid rectangle (the white atlas cell): the building block for the
    /// tapes/ladders that are not implemented yet.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
        self.quads.push(Quad {
            x,
            y,
            w,
            h,
            uv: WHITE_CELL,
            color,
            corners: None,
        });
    }

    /// A straight line between two points of the plane (`thickness` in plane
    /// pixels), as one rotated quad. This is the primitive the pitch ladder and
    /// the scales need: [`Hud::rect`] can only draw axis-aligned boxes.
    pub fn line(&mut self, from: [f32; 2], to: [f32; 2], thickness: f32, color: [f32; 4]) {
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-6 {
            return;
        }
        // Half the thickness along the normal on both sides.
        let (nx, ny) = (-dy / len * thickness * 0.5, dx / len * thickness * 0.5);
        self.quads.push(Quad {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            uv: WHITE_CELL,
            color,
            // A free quad: the four corners, instead of x/y/w/h.
            corners: Some([
                [from[0] + nx, from[1] + ny],
                [to[0] + nx, to[1] + ny],
                [to[0] - nx, to[1] - ny],
                [from[0] - nx, from[1] - ny],
            ]),
        });
    }

    /// Overlay coordinates -> normalised device coordinates, for a target of
    /// `width`x`height`: the 640x480 plane scaled by the smaller ratio and
    /// centred (FG's overlay keeps its own size, it never stretches).
    pub fn to_ndc(&self, q: &Quad, width: u32, height: u32) -> [[f32; 2]; 4] {
        let (w, h) = (width as f32, height as f32);
        let scale = (w / OVERLAY_W).min(h / OVERLAY_H);
        let ox = (w - OVERLAY_W * scale) * 0.5;
        let oy = (h - OVERLAY_H * scale) * 0.5;
        // Overlay: centre origin, y up. Pixels: top-left origin, y down.
        let px = |x: f32| ox + (OVERLAY_W * 0.5 + x) * scale;
        let py = |y: f32| oy + (OVERLAY_H * 0.5 - y) * scale;
        if let Some(c) = &q.corners {
            let ndc = |p: [f32; 2]| [px(p[0]) / w * 2.0 - 1.0, 1.0 - py(p[1]) / h * 2.0];
            return [ndc(c[0]), ndc(c[1]), ndc(c[2]), ndc(c[3])];
        }
        let x0 = px(q.x);
        let x1 = px(q.x + q.w);
        // `y` is the bottom of the cell (text sits above it).
        let y0 = py(q.y);
        let y1 = py(q.y + q.h);
        let ndc = |x: f32, y: f32| [x / w * 2.0 - 1.0, 1.0 - y / h * 2.0];
        [ndc(x0, y0), ndc(x1, y0), ndc(x1, y1), ndc(x0, y1)]
    }
}

/// The HUD methods of the renderer live here so `lib.rs` does not grow: they are
/// an `impl` on [`crate::Renderer`] from a child module, which Rust allows and
/// the file-size rule of `docs/adr/0004` §4 asks for.
impl crate::Renderer {
    /// Draw FlightGear's HUD overlay into an existing colour view, as its own
    /// pass (the frame under it is loaded, never cleared).
    pub fn hud_to_view(&self, target: Target<'_>, hud: &Hud) -> wgpu::CommandBuffer {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("hud") });
        self.hud
            .encode(&self.device, &self.queue, &mut encoder, target, hud);
        encoder.finish()
    }

    /// Draw the HUD into the offscreen target (the PNG/readback path).
    pub fn draw_hud(&self, hud: &Hud) {
        let target = Target {
            view: &self.color_view,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            size: (self.width, self.height),
        };
        let cb = self.hud_to_view(target, hud);
        self.queue.submit(Some(cb));
    }

    /// Render groups with a HUD overlay and read the frame back as RGBA8.
    pub fn render_groups_rgba_hud(
        &self,
        groups: &[crate::DrawGroup<'_>],
        camera: &crate::Camera,
        hud: &Hud,
    ) -> anyhow::Result<Vec<u8>> {
        self.render_groups(groups, camera)?;
        self.draw_hud(hud);
        self.read_rgba()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

const VERTEX_ATTRS: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4];

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRS,
    }
}

struct Slots {
    buffer: wgpu::Buffer,
    capacity: u64,
}

/// Where the overlay is drawn: the colour view, its format and its size in
/// pixels (the pipeline is built for the format, the plane is fitted to the size).
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub view: &'a wgpu::TextureView,
    pub format: wgpu::TextureFormat,
    pub size: (u32, u32),
}

/// GPU resources of the overlay: the font atlas, the shared bind group, the
/// vertex buffer and one pipeline per target format.
pub struct Resources {
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    slots: Mutex<Slots>,
    pipelines: Mutex<Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>>,
}

impl Resources {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let atlas = build_atlas();
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("hud font"),
                size: wgpu::Extent3d {
                    width: ATLAS_W,
                    height: ATLAS_H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &atlas,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        // Nearest: the glyphs are already pixels of the overlay plane and a
        // filtered cell bleeds into its neighbour in the atlas.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hud sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hud"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                    count: None,
                },
            ],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hud"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hud vertices"),
            size: 64 * 1024,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            layout,
            bind_group,
            slots: Mutex::new(Slots {
                buffer,
                capacity: 64 * 1024,
            }),
            pipelines: Mutex::new(Vec::new()),
        }
    }

    /// Build (once) the pipeline for a colour target format.
    pub fn pipeline(
        &self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let mut pipelines = self.pipelines.lock().expect("hud pipelines");
        if let Some((_, p)) = pipelines.iter().find(|(f, _)| *f == format) {
            return p.clone();
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hud"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hud"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hud"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        pipelines.push((format, pipeline.clone()));
        pipeline
    }

    /// Draw the list into `color_view` (an extra pass with `load`: whatever is
    /// already there — the tone-mapped frame — stays).
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: Target<'_>,
        hud: &Hud,
    ) {
        if hud.is_empty() {
            return;
        }
        let mut verts: Vec<Vertex> = Vec::with_capacity(hud.quads.len() * 6);
        for q in hud.quads() {
            let ndc = hud.to_ndc(q, target.size.0, target.size.1);
            let uv0 = [q.uv[0] / ATLAS_W as f32, q.uv[1] / ATLAS_H as f32];
            let uv1 = [
                (q.uv[0] + CELL_W as f32) / ATLAS_W as f32,
                (q.uv[1] + CELL_H as f32) / ATLAS_H as f32,
            ];
            // Vertex 0 is the bottom-left corner in *pixels*, so it takes the
            // bottom row of the atlas cell: the glyph must not be upside down.
            let corner = [
                ([ndc[0][0], ndc[0][1]], [uv0[0], uv1[1]]),
                ([ndc[1][0], ndc[1][1]], [uv1[0], uv1[1]]),
                ([ndc[2][0], ndc[2][1]], [uv1[0], uv0[1]]),
                ([ndc[3][0], ndc[3][1]], [uv0[0], uv0[1]]),
            ];
            for i in [0, 1, 2, 0, 2, 3] {
                verts.push(Vertex {
                    pos: corner[i].0,
                    uv: corner[i].1,
                    color: q.color,
                });
            }
        }
        let bytes: &[u8] = bytemuck::cast_slice(&verts);
        let mut slots = self.slots.lock().expect("hud vertices");
        if bytes.len() as u64 > slots.capacity {
            slots.capacity = (bytes.len() as u64).next_power_of_two();
            slots.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hud vertices"),
                size: slots.capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&slots.buffer, 0, bytes);
        let pipeline = {
            drop(slots);
            self.pipeline(device, target.format)
        };
        let slots = self.slots.lock().expect("hud vertices");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hud"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, slots.buffer.slice(..bytes.len() as u64));
        pass.draw(0..verts.len() as u32, 0..1);
    }
}

/// The font atlas: the generated glyphs, one byte per pixel, plus a white cell
/// in the row after them.
fn build_atlas() -> Vec<u8> {
    let mut pixels = vec![0_u8; (ATLAS_W * ATLAS_H) as usize];
    for glyph in 0..font::COUNT {
        let col = (glyph as u32) % ATLAS_COLS;
        let row = (glyph as u32) / ATLAS_COLS;
        for y in 0..CELL_H {
            let bits = font::GLYPHS[glyph * font::GLYPH_H + y as usize];
            for x in 0..CELL_W {
                if bits & (0x80 >> x) != 0 {
                    let px = col * CELL_W + x;
                    let py = row * CELL_H + y;
                    pixels[(py * ATLAS_W + px) as usize] = 255;
                }
            }
        }
    }
    for y in 0..CELL_H {
        for x in 0..CELL_W {
            let px = x;
            let py = ATLAS_ROWS * CELL_H + y;
            pixels[(py * ATLAS_W + px) as usize] = 255;
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white() -> [f32; 4] {
        [0.0, 1.0, 0.0, 1.0]
    }

    #[test]
    fn text_is_laid_out_in_the_overlay_plane() {
        let mut hud = Hud::default();
        hud.text(0.0, 0.0, Align::Center, white(), "AB");
        let quads = hud.quads();
        assert_eq!(quads.len(), 2, "one glyph per character");
        // Centred: the two cells straddle x = 0.
        assert_eq!(quads[0].x, -8.0);
        assert_eq!(quads[1].x, 0.0);
        assert_eq!(quads[0].y, 0.0);
        // Left and right anchoring.
        let mut left = Hud::default();
        left.text(10.0, 0.0, Align::Left, white(), "AB");
        assert_eq!(left.quads()[0].x, 10.0);
        let mut right = Hud::default();
        right.text(10.0, 0.0, Align::Right, white(), "AB");
        assert_eq!(right.quads()[0].x, -6.0);
        // The atlas cell follows the character, not the position.
        assert_ne!(quads[0].uv, quads[1].uv);
    }

    #[test]
    fn the_plane_is_scaled_and_centred() {
        let mut hud = Hud::default();
        hud.rect(
            -OVERLAY_W * 0.5,
            -OVERLAY_H * 0.5,
            OVERLAY_W,
            OVERLAY_H,
            white(),
        );
        let q = hud.quads()[0];
        // At the overlay's own size the full plane is the full frame.
        let ndc = hud.to_ndc(&q, 640, 480);
        // NDC: y grows upwards, so the plane's bottom-left is (-1, -1).
        assert!((ndc[0][0] + 1.0).abs() < 1e-6 && (ndc[0][1] + 1.0).abs() < 1e-6);
        assert!((ndc[2][0] - 1.0).abs() < 1e-6 && (ndc[2][1] - 1.0).abs() < 1e-6);
        // A 1280x480 target keeps the plane 480 tall and centres it: the first
        // column of the plane is a third of the way in, not at the left edge.
        let wide = hud.to_ndc(&q, 1280, 480);
        assert!((wide[0][0] - (-1.0 + 2.0 * 320.0 / 1280.0)).abs() < 1e-6);
        assert!((wide[0][1] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_character_outside_ascii_is_drawn_as_a_question_mark() {
        let mut hud = Hud::default();
        hud.text(0.0, 0.0, Align::Left, white(), "°");
        let mut question = Hud::default();
        question.text(0.0, 0.0, Align::Left, white(), "?");
        assert_eq!(hud.quads()[0].uv, question.quads()[0].uv);
    }

    #[test]
    fn align_names_are_flightgears() {
        assert_eq!(Align::from_name("left"), Some(Align::Left));
        assert_eq!(Align::from_name(" Center "), Some(Align::Center));
        assert_eq!(Align::from_name("right"), Some(Align::Right));
        assert_eq!(Align::from_name("justify"), None);
    }
}
