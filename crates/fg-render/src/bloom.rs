//! Emissive glow (bloom): the replacement for FG's `<effect>` light quads.
//!
//! FG reference: none — deliberately. FG draws a **2 m quad** per cockpit light
//! (`Models/.../Effects/lights/procedural_light.ac`) and its `.eff`
//! (`Effects/procedural-light`: additive, no depth write, radial falloff) turns
//! it into a glow, because OSG has no HDR stage to bleed an emissive value
//! into. Copying that would import the workaround. Here the same *result* comes
//! from our own chain, and the quad stays skipped
//! (`fg-assets/src/live.rs`, "effetto" path filter).
//!
//! Contract
//! --------
//! * input: the tone-map source, linear HDR (`Rgba16Float`), and its size.
//! * output: [`Bloom::composite`], the same HDR with the bright pass added
//!   back: `out = hdr + strength * pyramid(hdr)`. The tone mapper reads only
//!   this.
//! * invariant: only luminance above [`THRESHOLD`] glows, and it glows in
//!   *proportion to the excess* (a lamp keeps its colour; a value of 2.0 is not
//!   clipped to a flat plateau before the ACES curve).
//!
//! Why it exists: the G91's oil/fuel low-pressure lamps have `<emission><red>`
//! `2.0</red>` (`lg_low_oil_pressure.xml`), i.e. twice white. Without bloom the
//! tone mapper turns them into **flat 218-233 slabs** that read as "a solid grey
//! panel invading the cabin". Measured before/after in
//! `docs/world-precision.md` §10 and `scripts/bloom-check.sh`.
//!
//! Supported: any target size (the pyramid is rebuilt on resize), threshold and
//! strength in [`PARAMS`].
//! Not supported: FG's `Effects/procedural-light` *parameters* (angles,
//! `intensity_scale`) — those are `.eff` shader assembly; the *light* itself
//! comes from the model XML (`fg-assets/src/lights.rs`, our light list).

use bytemuck::{Pod, Zeroable};

use crate::HDR_FORMAT;

/// Pyramid levels (half resolution down to ~1/32). 5 is the sweet spot at
/// 1440p: the last level is a few dozen texels, and one more costs a pass for
/// nothing visible.
pub const LEVELS: usize = 5;
/// Luminance above which a pixel glows, in linear radiance.
///
/// 1.4, not 1.0: once the material channels and the near shadows are right, a
/// sunlit white panel reaches ~1.3 in linear radiance (ACES maps it to 238/255
/// sRGB), and a 1.0 threshold made the panel itself bloom and bleed into the
/// frame (C206, `bloom-check` outside 0.093%). The lamps are at 2.0.
pub const THRESHOLD: f32 = 1.4;
/// How much of the pyramid is added back. 1.0 spreads a lamp over ~20 px
/// without fogging the panel (the threshold is 1.4, so the excess of a 2.0
/// lamp is 0.6 instead of the old 1.0: the strength keeps the same halo).
pub const STRENGTH: f32 = 1.0;

const SHADER: &str = include_str!("../../../shaders/bloom.wgsl");

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    /// (threshold, strength, unused, unused)
    values: [f32; 4],
}

pub struct Bloom {
    /// `FG_NO_BLOOM=1`: pass the HDR through untouched. A/B knob, like
    /// `FG_NO_LIGHTS`/`FG_LIGHT_GAIN`: the glow is a *look*, and a comparison
    /// has to be able to turn it off without rebuilding.
    enabled: bool,
    levels: Vec<wgpu::TextureView>,
    composite: wgpu::TextureView,
    /// Bind groups over the two TAA history textures (the tone-map source
    /// ping-pongs, so the first pass and the composite need both).
    first: Vec<wgpu::BindGroup>,
    composite_bg: Vec<wgpu::BindGroup>,
    /// The same composite with strength 0: the `FG_NO_BLOOM` bypass (a copy of
    /// the source into the tone-map input).
    composite_off: Vec<wgpu::BindGroup>,
    /// `down[i]`: level `i-1` -> level `i` (i >= 1); `up[i]`: level `i` ->
    /// level `i-1`, additive.
    down: Vec<wgpu::BindGroup>,
    up: Vec<wgpu::BindGroup>,
    threshold: wgpu::RenderPipeline,
    plain: wgpu::RenderPipeline,
    tent: wgpu::RenderPipeline,
    blend: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    blend_layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    params_off: wgpu::Buffer,
}

impl Bloom {
    /// Textures, pipelines and parameters; the source bind groups are built by
    /// [`Bloom::set_sources`] because the tone-map source belongs to the caller.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom layout"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blend_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom composite layout"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(3),
            ],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bloom params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &params,
            0,
            bytemuck::bytes_of(&Params {
                values: [THRESHOLD, STRENGTH, 0.0, 0.0],
            }),
        );
        let params_off = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bloom params off"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &params_off,
            0,
            bytemuck::bytes_of(&Params {
                values: [THRESHOLD, 0.0, 0.0, 0.0],
            }),
        );
        let mut bloom = Self {
            enabled: std::env::var_os("FG_NO_BLOOM").is_none(),
            levels: Vec::new(),
            composite: create_level(device, width, height, "bloom composite"),
            first: Vec::new(),
            composite_bg: Vec::new(),
            composite_off: Vec::new(),
            down: Vec::new(),
            up: Vec::new(),
            threshold: pipeline(device, &shader, &layout, "fs_threshold", false),
            plain: pipeline(device, &shader, &layout, "fs_down", false),
            tent: pipeline(device, &shader, &layout, "fs_up", true),
            blend: pipeline(device, &shader, &blend_layout, "fs_composite", false),
            layout,
            blend_layout,
            params,
            params_off,
        };
        bloom.build(device, width, height);
        bloom
    }

    /// Rebuild the pyramid for a new target size (and re-bind the sources).
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        sources: [&wgpu::TextureView; 2],
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) {
        self.composite = create_level(device, width, height, "bloom composite");
        self.build(device, width, height);
        self.set_sources(device, sources, sampler);
    }

    /// The source textures (the two TAA history textures) can only be bound by
    /// the owner: call after [`Bloom::new`] and after every [`Bloom::resize`].
    pub fn set_sources(
        &mut self,
        device: &wgpu::Device,
        sources: [&wgpu::TextureView; 2],
        sampler: &wgpu::Sampler,
    ) {
        self.first = sources
            .iter()
            .map(|source| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("bloom first"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.params.as_entire_binding(),
                        },
                    ],
                })
            })
            .collect();
        self.composite_bg = sources
            .iter()
            .map(|source| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("bloom composite"),
                    layout: &self.blend_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&self.levels[0]),
                        },
                    ],
                })
            })
            .collect();

        self.composite_off = sources
            .iter()
            .map(|source| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("bloom composite off"),
                    layout: &self.blend_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.params_off.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&self.levels[0]),
                        },
                    ],
                })
            })
            .collect();
    }

    /// The HDR texture the tone mapper must read.
    pub fn composite(&self) -> &wgpu::TextureView {
        &self.composite
    }

    /// Record the pyramid and the composite. `source` selects which of the two
    /// tone-map sources is current (the TAA ping-pong index).
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, source: usize) {
        if !self.enabled {
            // Still produce the tone mapper's input, just without the glow.
            self.pass(
                encoder,
                "bloom bypass",
                &self.blend,
                &self.composite_off[source],
                &self.composite,
                false,
            );
            return;
        }
        // Down: bright pass from the source, then halve.
        self.pass(
            encoder,
            "bloom threshold",
            &self.threshold,
            &self.first[source],
            &self.levels[0],
            false,
        );
        for i in 1..self.levels.len() {
            self.pass(
                encoder,
                "bloom down",
                &self.plain,
                &self.down[i - 1],
                &self.levels[i],
                false,
            );
        }
        // Up: the smaller level bleeds additively into the next larger one.
        for i in (1..self.levels.len()).rev() {
            self.pass(
                encoder,
                "bloom up",
                &self.tent,
                &self.up[i - 1],
                &self.levels[i - 1],
                true,
            );
        }
        // Composite: source + strength * level 0, into the tone-map input.
        self.pass(
            encoder,
            "bloom composite",
            &self.blend,
            &self.composite_bg[source],
            &self.composite,
            false,
        );
    }

    fn pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        label: &str,
        pipeline: &wgpu::RenderPipeline,
        bind: &wgpu::BindGroup,
        target: &wgpu::TextureView,
        keep: bool,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // The upsample *adds* to what is already in the level.
                    load: if keep {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Pyramid textures and their internal bind groups (size dependent).
    fn build(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.levels.clear();
        let (mut w, mut h) = ((width / 2).max(1), (height / 2).max(1));
        for _ in 0..LEVELS {
            self.levels.push(create_level(device, w, h, "bloom level"));
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        // `down[i]` reads level `i` and writes level `i + 1`.
        self.down = (0..LEVELS - 1)
            .map(|i| self.group(device, &self.levels[i]))
            .collect();
        // `up[i]` reads level `i + 1` and adds into level `i`.
        self.up = (0..LEVELS - 1)
            .map(|i| self.group(device, &self.levels[i + 1]))
            .collect();
    }

    fn group(&self, device: &wgpu::Device, source: &wgpu::TextureView) -> wgpu::BindGroup {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom level"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.params.as_entire_binding(),
                },
            ],
        })
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn create_level(device: &wgpu::Device, width: u32, height: u32, label: &str) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    entry: &str,
    additive: bool,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("bloom layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(if additive {
                    wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::OVER,
                    }
                } else {
                    wgpu::BlendState::REPLACE
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
