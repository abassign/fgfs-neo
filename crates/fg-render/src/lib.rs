//! wgpu renderer (F0): offscreen, single directional light, optional diffuse
//! texture. This is the seed of the 2026 renderer; the public API is kept
//! small so the backend (wgpu/ash) can evolve without touching asset code.

use std::path::Path;
use std::sync::mpsc;

use anyhow::{Context, anyhow, bail};
use bytemuck::{Pod, Zeroable};
use fg_scene::{Aabb, Blend, MeshPose, Scene};
use glam::camera::rh::{proj::directx, view::look_at_mat4};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

pub mod bloom;
pub mod dds;

mod texture;

pub mod hud;

mod lights;
mod sky;

pub mod taa;

const SHADER: &str = include_str!("../../../shaders/scene.wgsl");
const TONEMAP_SHADER: &str = include_str!("../../../shaders/tonemap.wgsl");
const SKY_SHADER: &str = include_str!("../../../shaders/sky.wgsl");
/// TAA blend weight for the current frame (1 - history weight).
const TAA_BLEND: f32 = 0.15;
/// Camera motion, in pixels, above which the TAA history is dropped.
///
/// The accumulation has **no reprojection**: the history is sampled at the same
/// UV, so while the camera moves the history is stale by the per-frame
/// displacement. Measured on the G91 cockpit (`fgviewer --move-per-frame
/// 0.02,0,0`, panel 0.6 m away): a 0.24 m crawl left 4.16% of the pixels more
/// than 20 levels away from the sharp render, against 0.63% when still, and the
/// engraved panel layers (0.55 mm apart) ended up blended into each other —
/// the "mixing" seen while taxiing. Variance clipping cannot help: the 3x3
/// window already contains both layers, so the stale history passes the clamp.
/// Above one pixel of motion the current frame wins (aliasing is invisible in
/// motion, ghosting is not); the threshold is one pixel of displacement of the
/// geometry right in front of the eye.
const TAA_MOTION_GATE_PX: f32 = 1.0;

/// HDR render target format (linear radiance) and MSAA sample count.
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float; // MSAA 4x
const MSAA_SAMPLES: u32 = 4;
/// Shadow cascades and shadow map resolution.
const SHADOW_CASCADES: usize = 3;
const SHADOW_SIZE: u32 = 2048;
/// Shadow passes only cover the first groups (slot budget: 16 uniforms).
const SHADOW_MAX_GROUPS: usize = 2;
/// Uniform slots reserved for the shadow passes.
const SHADOW_SLOT_BASE: usize = 8;
/// Passes measured by the GPU profiler.
const PASS_LABELS: [&str; 4] = ["shadow", "geometry", "taa", "tonemap"];

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 3],
    /// Per-vertex street-light spill weight (C230/C231), 0..1, neutral;
    /// tinted and scaled in the shader by the night-light sliders.
    night: [u8; 4],
}

const VERTEX_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x3,
    1 => Float32x3,
    2 => Float32x2,
    3 => Float32x3,
    4 => Unorm8x4,
];

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    /// Per-group root transform (identity for static scenery).
    model: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    /// Direction the light travels (from the sun).
    light_dir: [f32; 4],
    /// Direction towards the sun.
    sun_dir: [f32; 4],
    /// horizon rgb + fog density
    sky: [f32; 4],
    /// zenith rgb + sun intensity
    zenith: [f32; 4],
    /// local vertical
    sky_up: [f32; 4],
    /// direction towards the moon (xyz) + illuminated fraction (w)
    moon_dir: [f32; 4],
    /// moon phase (0 new .. 0.5 full .. 1 new), rest unused
    moon_phase: [f32; 4],
    /// Colour and density of the emitted night light (C231): lamps' mix x
    /// brightness, applied to night lightmaps and street-light spill.
    night_light: [f32; 4],
    /// Model matrix of the aircraft lights (their space, whatever the group)
    light_model: [[f32; 4]; 4],
    /// Light view-projection per cascade.
    cascades: [[[f32; 4]; 4]; SHADOW_CASCADES],
    /// Cascade far distances (xyz) + shadow enabled (w).
    splits: [f32; 4],
    /// 1/shadow_map_size, depth bias, unused, unused.
    shadow_params: [f32; 4],
    /// x = numero di luci attive (C79).
    light_count: [u32; 4],
    /// Luci dell'aereo (`<light>` negli XML): posizione, colore+intensità,
    /// direzione+esponente spot, attenuazione (c, l, q) + tipo.
    lights: [GpuLight; MAX_LIGHTS],
}

/// Una luce come la vede lo shader (16 byte per vettore, come WGSL).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuLight {
    /// xyz position, w = range
    position: [f32; 4],
    /// diffuse rgb, w = intensity
    color: [f32; 4],
    /// ambient rgb, w unused
    ambient: [f32; 4],
    /// specular rgb, w unused
    specular: [f32; 4],
    /// xyz direction, w = spot flag
    direction: [f32; 4],
    /// x = cos(spot-cutoff), y = spot exponent, z/w unused
    spot: [f32; 4],
    /// xyz = c, l, q attenuation coefficients (FG legacy)
    attenuation: [f32; 4],
}

/// Quante luci entrano nel frame (uniform da 32 × 64 byte = 2 KB per draw group).
///
/// Era 8: il G91 ne dichiara 37, quindi la notte era illuminata "a chiazze" —
/// le luci che perdevano il punteggio non esistevano, e non c'era modo di
/// distinguerlo da una luce spenta. Con 32 il tetto non taglia più una cabina.
pub const MAX_LIGHTS: usize = 32;

/// GPU layout of one object: local transform + material parameters.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ObjectData {
    model: [[f32; 4]; 4],
    /// (alpha, emission rgb)
    p0: [f32; 4],
    /// (diffuse multiplier rgb, unused)
    p1: [f32; 4],
    /// (uv offset u/v, cos, sin della rotazione UV) — `textranslate`/`texrotate`
    p2: [f32; 4],
    /// (uv centre u/v, rotation in degrees, depth layer)
    p3: [f32; 4],
    /// (ambient rgb, diffuse replaces the AC3D colour)
    p4: [f32; 4],
    /// (specular rgb, shininess)
    p5: [f32; 4],
}

impl ObjectData {
    fn neutral() -> Self {
        Self {
            model: Mat4::IDENTITY.to_cols_array_2d(),
            p0: [1.0, 0.0, 0.0, 0.0],
            p1: [1.0, 1.0, 1.0, 0.0],
            p2: [0.0, 0.0, 1.0, 0.0],
            p3: [0.5, 0.5, 0.0, 0.0],
            p4: [1.0, 1.0, 1.0, 0.0],
            p5: [0.0, 0.0, 0.0, 1.0],
        }
    }

    fn from_pose(pose: &MeshPose, mesh: &GpuMesh) -> Self {
        let ambient = pose.ambient_colour(mesh.material_ambient);
        let specular = pose.specular_colour(mesh.material_specular);
        Self {
            model: pose.model.to_cols_array_2d(),
            p0: [
                pose.alpha,
                pose.emission[0],
                pose.emission[1],
                pose.emission[2],
            ],
            // w = use the texture alpha (transparent meshes, FG model_transparent)
            p1: [
                pose.diffuse[0],
                pose.diffuse[1],
                pose.diffuse[2],
                match mesh.blend {
                    Blend::Alpha => 1.0,
                    Blend::Cutout => 2.0,
                    _ => 0.0,
                },
            ],
            p2: [
                pose.uv_offset[0],
                pose.uv_offset[1],
                pose.uv_rotate_deg.to_radians().cos(),
                pose.uv_rotate_deg.to_radians().sin(),
            ],
            p3: [
                pose.uv_center[0],
                pose.uv_center[1],
                pose.uv_rotate_deg,
                pose.layer,
            ],
            p4: [
                ambient[0],
                ambient[1],
                ambient[2],
                if pose.diffuse_replace { 1.0 } else { 0.0 },
            ],
            p5: [
                specular[0],
                specular[1],
                specular[2],
                mesh.material_shininess,
            ],
        }
    }
}

/// How many draw groups (model matrices) one frame can contain.
pub const MAX_DRAW_GROUPS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub view_proj: Mat4,
    pub eye: Vec3,
    /// Direction the light travels (from the sun).
    pub light_dir: Vec3,
    /// Direction towards the sun (sky pass).
    pub sun_dir: Vec3,
    /// Direction towards the moon (sky pass / night light).
    pub moon_dir: Vec3,
    /// Illuminated fraction of the moon, 0..1 (0 = new, 1 = full).
    pub moon_illumination: f32,
    /// Moon phase, 0..1 (0 = new, 0.25 first quarter, 0.5 full, 0.75 last).
    pub moon_phase: f32,
    /// Local vertical at the camera (sky gradient reference).
    pub sky_up: Vec3,
    /// Fog density per metre (matches the horizon colour).
    pub fog_density: f32,
    /// Colour and density of the emitted night light (C231): the three lamp
    /// families mixed and scaled by the six `/sim/rendering/osm/night/*`
    /// sliders. Applied to the night lightmaps and the street-light spill.
    pub night_light: [f32; 3],
    /// Draw the sky pass. Disabled for mask renders (magenta background).
    pub sky_visible: bool,
    /// Shadow casting on/off (A/B and cheap mode).
    pub shadows: bool,
    /// Vertical FOV, aspect and clip range (needed to fit the shadow cascades).
    pub fov_deg: f32,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
    /// Camera basis in world space.
    pub forward: Vec3,
    pub up: Vec3,
    pub right: Vec3,
}

impl Camera {
    /// Orbit camera fitted to the scene bounds.
    pub fn orbit(bounds: &Aabb, aspect: f32, yaw_deg: f32, pitch_deg: f32, zoom: f32) -> Self {
        let (center, radius) = if bounds.is_empty() {
            (Vec3::ZERO, 1.0)
        } else {
            (bounds.center(), bounds.radius().max(0.1))
        };
        Self::orbit_around(center, radius, aspect, yaw_deg, pitch_deg, zoom)
    }

    /// Orbit camera around an explicit center/radius.
    pub fn orbit_around(
        center: Vec3,
        radius: f32,
        aspect: f32,
        yaw_deg: f32,
        pitch_deg: f32,
        zoom: f32,
    ) -> Self {
        let yaw = yaw_deg.to_radians();
        let pitch = pitch_deg.to_radians();
        let dir = Vec3::new(
            yaw.cos() * pitch.cos(),
            pitch.sin(),
            yaw.sin() * pitch.cos(),
        );
        let eye = center + dir * radius * zoom.max(0.05);
        let near = (radius * 0.01).max(0.01);
        let far = (radius * 100.0).max(near + 1.0);
        Self::look_at(eye, center, Vec3::Z, aspect, near, far)
    }

    /// Camera from an explicit eye/target/up (e.g. an ENU azimuth).
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3, aspect: f32, near: f32, far: f32) -> Self {
        Self::look_at_fov(eye, target, up, 45.0, aspect, near, far)
    }

    /// Camera from an explicit eye, forward and up (FG's view quaternion).
    #[allow(clippy::too_many_arguments)]
    pub fn look_dir(
        eye: Vec3,
        forward: Vec3,
        up: Vec3,
        fov_deg: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let fwd = forward.normalize_or(Vec3::NEG_Z);
        let up = up.normalize_or(Vec3::Y);
        Self::look_at_fov(eye, eye + fwd, up, fov_deg, aspect, near, far)
    }

    /// The same camera moved by `delta` (shifted world frame), keeping the pass
    /// parameters (sky, fog, lights, shadows).
    ///
    /// Measured need (C97/TAA): a still render cannot show what the live window
    /// sees *while moving*, and the temporal accumulation is the suspect when
    /// coplanar panel layers mix during taxiing. `fgviewer --move-per-frame`
    /// uses this to advance the camera between accumulated frames, so the A/B
    /// runs on the same final pose (see `docs/world-precision.md` §9).
    pub fn translated(&self, delta: Vec3) -> Self {
        if delta == Vec3::ZERO {
            return *self;
        }
        let mut moved = Self::look_dir(
            self.eye + delta,
            self.forward,
            self.up,
            self.fov_deg,
            self.aspect,
            self.near,
            self.far,
        );
        moved.light_dir = self.light_dir;
        moved.sun_dir = self.sun_dir;
        moved.moon_dir = self.moon_dir;
        moved.moon_illumination = self.moon_illumination;
        moved.moon_phase = self.moon_phase;
        moved.sky_up = self.sky_up;
        moved.fog_density = self.fog_density;
        moved.night_light = self.night_light;
        moved.sky_visible = self.sky_visible;
        moved.shadows = self.shadows;
        moved
    }

    /// Same, with an explicit vertical field of view (FG reports its own).
    pub fn look_at_fov(
        eye: Vec3,
        target: Vec3,
        up: Vec3,
        fov_deg: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Self {
        let view = look_at_mat4(eye, target, up);
        let proj = directx::perspective(fov_deg.to_radians(), aspect.max(0.1), near, far);
        let light_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        let up = up.normalize_or(Vec3::Y);
        let right = forward.cross(up).normalize_or(Vec3::X);
        Self {
            view_proj: proj * view,
            eye,
            forward,
            up,
            right,
            fov_deg,
            aspect,
            near,
            far,
            light_dir,
            sun_dir: -light_dir,
            moon_dir: Vec3::new(0.0, 0.0, -1.0),
            moon_illumination: 0.0,
            moon_phase: 0.5,
            sky_up: Vec3::Z,
            fog_density: 1.0 / 12_000.0,
            night_light: [0.91, 0.76, 0.638],
            sky_visible: true,
            shadows: true,
        }
    }
}

pub struct GpuMesh {
    pub name: String,
    /// Which of the scene's shared buffers holds this mesh (a mesh never spans
    /// two: the packer starts a new buffer instead).
    pub vertex_chunk: u16,
    pub index_chunk: u16,
    /// Where this mesh starts in that chunk's buffer.
    pub first_index: u32,
    /// Every vertex is fetched as `base_vertex + i` from the chunk's buffer.
    pub base_vertex: i32,
    pub index_count: u32,
    pub texture_bind_group: wgpu::BindGroup,
    pub lightmap_bind_group: wgpu::BindGroup,
    pub triangles: usize,
    /// Transparency class (decided by the loader).
    pub blend: Blend,
    /// Local-space centre, for back-to-front sorting of transparent meshes.
    pub local_center: Vec3,
    /// Casts shadows (`false` for FG `<noshadow>` objects).
    pub casts_shadow: bool,
    /// Local bounding box, for per-cascade culling.
    pub local_bounds: Aabb,
    /// Draw both faces; otherwise back faces are culled.
    pub double_sided: bool,
    /// AC3D material channels the shader needs per object (the pose replaces
    /// them when a `<material>` animation supplies the same channel).
    pub material_ambient: [f32; 3],
    pub material_emissive: [f32; 3],
    pub material_specular: [f32; 3],
    pub material_shininess: f32,
}

pub struct GpuScene {
    pub meshes: Vec<GpuMesh>,
    pub bounds: Aabb,
    /// The whole scene in a few big buffers — a buffer per mesh was 6444 driver
    /// allocations for the G91 (3222 meshes, 15 M vertices), and a windowed
    /// render ended in `wgpu error: Out of Memory`. Chunked by the device's
    /// `max_buffer_size` (256 MiB by default), never by mesh.
    pub(crate) vertex_buffers: Vec<wgpu::Buffer>,
    pub(crate) index_buffers: Vec<wgpu::Buffer>,
    /// Per-mesh local transform (storage buffer, one `mat4x4` per mesh).
    object_buffer: wgpu::Buffer,
    object_bind_group: wgpu::BindGroup,
}

impl GpuScene {
    pub fn triangle_count(&self) -> usize {
        self.meshes.iter().map(|m| m.triangles).sum()
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }
}

/// A set of meshes drawn with the same root transform.
///
/// F2 uses one group for the scenery (`model` identity) and one for the
/// aircraft (`model` from FG position/attitude), so the aircraft can move
/// without re-uploading its vertices.
#[derive(Clone, Copy)]
pub struct DrawGroup<'a> {
    pub scene: &'a GpuScene,
    pub model: Mat4,
    /// Moving geometry (aircraft): never culled from the shadow passes, its
    /// meshes may leave their rest-pose bounds while animating.
    pub dynamic: bool,
}

impl<'a> DrawGroup<'a> {
    pub fn new(scene: &'a GpuScene, model: Mat4) -> Self {
        Self {
            scene,
            model,
            dynamic: true,
        }
    }

    pub fn static_scene(scene: &'a GpuScene) -> Self {
        Self {
            scene,
            model: Mat4::IDENTITY,
            dynamic: false,
        }
    }
}

/// Pipelines for the surface format: opaque and blended.
pub struct Pipelines {
    pub opaque: wgpu::RenderPipeline,
    /// Same as `opaque`, but back faces are culled (single-sided AC3D surfaces).
    pub opaque_culled: wgpu::RenderPipeline,
    pub transparent: wgpu::RenderPipeline,
    pub additive: wgpu::RenderPipeline,
    /// Coplanar decals: alpha blended, `LessEqual` + negative depth bias.
    pub decal: wgpu::RenderPipeline,
}

pub struct Renderer {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
    width: u32,
    height: u32,
    /// Final 8-bit target (offscreen PNG / readback).
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    /// Internal HDR chain (always present, MSAA 4x + resolved 1x).
    targets: Targets,
    pipelines: Pipelines,
    tonemap_pipeline: wgpu::RenderPipeline,
    tonemap_layout: wgpu::BindGroupLayout,
    tonemap_shader: wgpu::ShaderModule,
    /// Tone map input: the bloom composite (TAA output + glow).
    tonemap_source: wgpu::BindGroup,
    /// Logarithmic visual sensitivity in EV stops (`/sim/rendering/exposure-ev`).
    exposure_ev: std::cell::Cell<f32>,
    exposure_buffer: wgpu::Buffer,
    /// Emissive glow (C97 follow-up: FG's `<effect>` quads, our own chain).
    bloom: bloom::Bloom,
    taa_pipeline: wgpu::RenderPipeline,
    taa_layout: wgpu::BindGroupLayout,
    taa_bind_group: [wgpu::BindGroup; 2],
    taa_params: wgpu::Buffer,
    /// Frame counter for the TAA jitter sequence (interior mutability: the
    /// render functions take `&self`).
    frame: std::cell::Cell<u32>,
    /// How stale the TAA history is (C97, `TAA_MOTION_GATE_PX`).
    taa_motion: taa::MotionGate,
    /// Set after a resize: the first frame has no usable history.
    taa_reset: std::cell::Cell<bool>,
    sky_pipeline: wgpu::RenderPipeline,
    /// Shadow map (depth array, one layer per cascade) and its sampling.
    shadow_layers: Vec<wgpu::TextureView>,
    shadow_bind_group: wgpu::BindGroup,
    /// 1x1xN depth stand-in bound while a cascade is the render target (a
    /// texture cannot be attachment and sampled texture at the same time).
    shadow_dummy: wgpu::BindGroup,
    shadow_pipeline: wgpu::RenderPipeline,
    timestamps: Timestamps,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    /// Stride between per-group uniform slots (dynamic offsets).
    uniform_stride: u64,
    /// Luci dell'aereo per il frame corrente (uniform, C79).
    frame_lights: [GpuLight; MAX_LIGHTS],
    light_count: [u32; 4],
    /// Somma delle intensità dell'ultimo frame (per loggare i cambiamenti).
    light_total: f32,
    /// Model matrix of the aircraft lights (set with `set_lights`).
    light_model: Mat4,
    texture_layout: wgpu::BindGroupLayout,
    lightmap_layout: wgpu::BindGroupLayout,
    black_lightmap_bind_group: wgpu::BindGroup,
    lightmaps: texture::Cache,
    object_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Clamp-to-edge sampler for FG decals (`<wrapu>false</wrapu>`).
    clamp_sampler: wgpu::Sampler,
    white_view: wgpu::TextureView,
    /// Object-ID probe: every mesh drawn with a unique colour (the mesh index),
    /// to go from a pixel back to the piece (`--probe-objects`).
    pub probe_ids: bool,
    /// FlightGear's 2D HUD overlay (the drawing list comes from `fgviewer`).
    hud: hud::Resources,
    /// Persistent texture cache: paging the terrain must not re-decode/re-upload
    /// the orthophotos of the tiles that stayed loaded.
    textures: texture::Cache,
}

impl Renderer {
    pub fn new_offscreen(width: u32, height: u32) -> anyhow::Result<Self> {
        if width == 0 || height == 0 {
            bail!("dimensione richiesta non valida: {width}x{height}");
        }

        let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
        instance_desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
        let instance = wgpu::Instance::new(instance_desc);

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))?;

        let adapter_info = adapter.get_info();
        log::info!(
            "adapter: {} [{}] backend={:?}",
            adapter_info.name,
            adapter_info.driver,
            adapter_info.backend
        );

        // Timestamp queries are optional: used by the GPU profiler.
        let mut features = wgpu::Features::empty();
        if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            features |= wgpu::Features::TIMESTAMP_QUERY;
        }
        // Compressed GPU textures (orthophotos DXT1/DXT3/DXT5): 512 MB decoded
        // would not fit next to the aircraft; uploaded compressed it is 1/8.
        if adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
        {
            features |= wgpu::Features::TEXTURE_COMPRESSION_BC;
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("fg-render"),
                required_features: features,
                // The adapter's own limits: wgpu's defaults cap a single buffer
                // at 256 MiB, and one LOWI tile + the G91 is 660 MB of vertices.
                required_limits: adapter.limits(),
                experimental_features: Default::default(),
                memory_hints: Default::default(),
                trace: wgpu::Trace::Off,
            }))?;

        let color = create_color_target(&device, width, height);
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let targets = create_targets(&device, width, height);

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<Uniforms>() as u64),
                },
                count: None,
            }],
        });

        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let lightmap_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lightmap layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // Dynamic-offset uniform buffer: one slot per draw group per frame.
        // Dynamic offsets need a 256-byte multiple: the uniform struct grew
        // past 256 bytes (HDR sky parameters), so the stride is rounded up.
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment);
        let size = std::mem::size_of::<Uniforms>() as u64;
        let uniform_stride = size.div_ceil(align.max(1)) * align.max(1);
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniforms"),
            size: uniform_stride * MAX_DRAW_GROUPS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniforms"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                // One slot per draw group: the binding size must stay at the
                // single-slot size, the dynamic offset picks the slot.
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(std::mem::size_of::<Uniforms>() as u64),
                }),
            }],
        });

        // One `mat4x4` per mesh: the per-mesh local transform (F2 animations).
        let object_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("diffuse sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            // Terrain is seen at grazing angles: without anisotropy the mips
            // alone still look blurry/streaky.
            anisotropy_clamp: 8,
            ..Default::default()
        });

        let clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("diffuse sampler (clamp)"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });

        // 1x1 white fallback texture for meshes without a texture.
        let white = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("white"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            white.as_image_copy(),
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let white_view = white.create_view(&wgpu::TextureViewDescriptor::default());

        // 1x1 black fallback lightmap (meshes without a night lightmap).
        let black = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("black lightmap"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            black.as_image_copy(),
            &[0, 0, 0, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let black_lightmap_view = black.create_view(&wgpu::TextureViewDescriptor::default());
        let black_lightmap_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("black lightmap"),
            layout: &lightmap_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&black_lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        // Tone-mapping pass: HDR resolve texture -> 8-bit display target.
        let tonemap_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tonemap layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let exposure_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("exposure"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&exposure_buffer, 0, bytemuck::bytes_of(&[0.0f32; 4]));
        let tonemap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tonemap"),
            source: wgpu::ShaderSource::Wgsl(TONEMAP_SHADER.into()),
        });
        let tonemap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tonemap sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // Bloom: the tone mapper reads its composite, not the TAA output.
        let mut bloom = bloom::Bloom::new(&device, &queue, width, height);
        bloom.set_sources(
            &device,
            [&targets.taa[0], &targets.taa[1]],
            &tonemap_sampler,
        );
        let tonemap_source = make_tonemap_bind_group(
            &device,
            &tonemap_layout,
            bloom.composite(),
            &tonemap_sampler,
            &exposure_buffer,
        );
        let tonemap_pipeline = tonemap_pipeline(
            &device,
            &tonemap_shader,
            &tonemap_layout,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        // TAA: fullscreen blend of the jittered frame with its history.
        let taa_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("taa"),
            source: wgpu::ShaderSource::Wgsl(taa::SHADER.into()),
        });
        let taa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("taa layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let taa_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("taa params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let taa_bind_group = [
            taa::bind_group(
                &device,
                &taa_layout,
                &targets.resolved_view,
                &targets.taa[0],
                &tonemap_sampler,
                &taa_params,
            ),
            taa::bind_group(
                &device,
                &taa_layout,
                &targets.resolved_view,
                &targets.taa[1],
                &tonemap_sampler,
                &taa_params,
            ),
        ];
        let taa_pipeline = taa::pipeline(&device, &taa_shader, &taa_layout, HDR_FORMAT);
        let timestamps = Timestamps::new(&device, &queue);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        // Group 3: shadow map (depth array) + comparison sampler.
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow map"),
            size: wgpu::Extent3d {
                width: SHADOW_SIZE,
                height: SHADOW_SIZE,
                depth_or_array_layers: SHADOW_CASCADES as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_layers: Vec<wgpu::TextureView> = (0..SHADOW_CASCADES)
            .map(|i| {
                shadow_texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("shadow layer"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: i as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("shadow array"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_bind_group_img =
            shadow_bind_group(&device, &shadow_layout, &shadow_view, &shadow_sampler);
        let dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: SHADOW_CASCADES as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("shadow dummy array"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_dummy = shadow_bind_group(&device, &shadow_layout, &dummy_view, &shadow_sampler);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene layout"),
            bind_group_layouts: &[
                Some(&uniform_layout),
                Some(&texture_layout),
                Some(&object_layout),
                Some(&shadow_layout),
                Some(&lightmap_layout),
            ],
            immediate_size: 0,
        });

        let pipelines = pipelines_for(&device, &shader, &pipeline_layout, HDR_FORMAT);
        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky"),
            source: wgpu::ShaderSource::Wgsl(SKY_SHADER.into()),
        });
        let sky_pipeline = sky_pipeline(&device, &sky_shader, &uniform_layout, HDR_FORMAT);
        let shadow_pipeline = shadow_pipeline(&device, &shader, &pipeline_layout);
        let hud = hud::Resources::new(&device, &queue);

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            adapter_info,
            width,
            height,
            color,
            color_view,
            targets,
            pipelines,
            tonemap_pipeline,
            tonemap_layout,
            tonemap_shader,
            tonemap_source,
            exposure_ev: std::cell::Cell::new(0.0),
            exposure_buffer,
            bloom,
            taa_pipeline,
            taa_layout,
            taa_bind_group,
            taa_params,
            frame: std::cell::Cell::new(0),
            taa_motion: taa::MotionGate::new(),
            taa_reset: std::cell::Cell::new(true),
            sky_pipeline,
            shadow_layers,
            shadow_bind_group: shadow_bind_group_img,
            shadow_dummy,
            shadow_pipeline,
            timestamps,
            uniform_buffer,
            uniform_bind_group,
            uniform_stride,
            frame_lights: [GpuLight::default(); MAX_LIGHTS],
            light_count: [0; 4],
            light_total: -1.0,
            light_model: Mat4::IDENTITY,
            texture_layout,
            lightmap_layout,
            black_lightmap_bind_group,
            lightmaps: texture::Cache::new(),
            object_layout,
            sampler,
            clamp_sampler,
            white_view,
            probe_ids: false,
            hud,
            textures: texture::Cache::new(),
        })
    }

    /// Upload a CPU scene to GPU buffers. Texture files are cached per call.
    pub fn upload(&self, scene: &Scene) -> anyhow::Result<GpuScene> {
        self.textures.begin_upload();
        self.lightmaps.begin_upload();
        let mut meshes = Vec::with_capacity(scene.meshes.len());
        // The whole scene in two buffers (see `GpuScene::vertex_buffer`).
        let vertex_bytes: usize = scene
            .meshes
            .iter()
            .map(|m| m.positions.len() * std::mem::size_of::<Vertex>())
            .sum();
        let index_bytes: usize = scene
            .meshes
            .iter()
            .map(|m| m.indices.len() * std::mem::size_of::<u32>())
            .sum();
        // `FG_RENDER_MAX_BUFFER_MB` forces the chunk size: it exercises the
        // multi-buffer path, and it is the knob for a GPU whose driver wants
        // smaller allocations than the ones it advertises.
        let limit = self.device.limits().max_buffer_size as usize;
        let max_buffer = std::env::var("FG_RENDER_MAX_BUFFER_MB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .map(|mb| (mb * 1024 * 1024).clamp(4 * 1024 * 1024, limit))
            .unwrap_or(limit);
        let sizes: Vec<(usize, usize)> = scene
            .meshes
            .iter()
            .map(|m| (m.positions.len(), m.indices.len()))
            .collect();
        let (plan, vertex_counts, index_counts) = pack_arena(&sizes, max_buffer);
        // Exact capacities: growing by doubling a 15 M-vertex chunk would need
        // twice the memory for a moment.
        let mut vertex_chunks: Vec<Vec<Vertex>> = vertex_counts
            .iter()
            .map(|n| Vec::with_capacity(*n))
            .collect();
        let mut index_chunks: Vec<Vec<u32>> = index_counts
            .iter()
            .map(|n| Vec::with_capacity(*n))
            .collect();

        for (mesh_index, mesh) in scene.meshes.iter().enumerate() {
            let has_texture = mesh
                .texture
                .as_deref()
                .map(|p| !texture::texture_is_placeholder(p))
                .unwrap_or(false);
            // Untextured/placeholder parts (G91 fuel panels, fans, ...) would
            // otherwise be pure white; a neutral grey blends with the livery.
            let color = if has_texture || mesh.material.diffuse != [1.0, 1.0, 1.0] {
                mesh.material.diffuse
            } else {
                // G91 AC3D materials are white; untextured parts (fuel
                // panels, fan, ...) would be pure white without this.
                [0.35, 0.35, 0.35]
            };
            let packed = plan[mesh_index];
            let vertex_chunk = packed.vertex_chunk;
            let index_chunk = packed.index_chunk;
            let base_vertex = packed.base_vertex;
            let arena = &mut vertex_chunks[vertex_chunk as usize];
            let indices = &mut index_chunks[index_chunk as usize];
            debug_assert_eq!(arena.len() as i32, base_vertex);
            debug_assert_eq!(indices.len() as u32, packed.first_index);
            for i in 0..mesh.positions.len() {
                let night = mesh.night_color.get(i).copied().unwrap_or([0.0; 3]);
                arena.push(Vertex {
                    position: mesh.positions[i],
                    normal: mesh.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                    uv: mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                    color,
                    night: [
                        (night[0].clamp(0.0, 1.0) * 255.0) as u8,
                        (night[1].clamp(0.0, 1.0) * 255.0) as u8,
                        (night[2].clamp(0.0, 1.0) * 255.0) as u8,
                        255,
                    ],
                });
            }

            let texture_bind_group = match &mesh.texture {
                Some(path) => self.textures.bind_group(self, path, mesh.wrap)?,
                None => texture::white_bind_group(self),
            };

            let lightmap_bind_group = match mesh.texture.as_deref().and_then(lightmap_path) {
                Some(path) => self.lightmaps.lightmap_group(self, &path, mesh.wrap),
                None => self.black_lightmap_bind_group.clone(),
            };

            let first_index = packed.first_index;
            indices.extend_from_slice(&mesh.indices);

            meshes.push(GpuMesh {
                name: mesh.name.clone(),
                vertex_chunk,
                index_chunk,
                first_index,
                base_vertex,
                index_count: mesh.indices.len() as u32,
                texture_bind_group,
                lightmap_bind_group,
                triangles: mesh.triangle_count(),
                blend: mesh.blend,
                local_center: mesh.center(),
                casts_shadow: mesh.casts_shadow,
                local_bounds: mesh.bounds(),
                double_sided: mesh.double_sided,
                material_ambient: mesh.material.ambient,
                material_emissive: mesh.material.emissive,
                material_specular: mesh.material.specular,
                material_shininess: mesh.material.shininess,
            });
        }

        // Out of memory here used to panic inside wgpu; the error scope turns it
        // into a message the launcher can show (with the scene's size).
        if vertex_chunks.is_empty() {
            vertex_chunks.push(Vec::new());
        }
        if index_chunks.is_empty() {
            index_chunks.push(Vec::new());
        }
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let vertex_buffers = upload_arena(
            &self.device,
            "scene vertices",
            &vertex_chunks,
            wgpu::BufferUsages::VERTEX,
        );
        let index_buffers = upload_arena(
            &self.device,
            "scene indices",
            &index_chunks,
            wgpu::BufferUsages::INDEX,
        );
        if let Some(error) = pollster::block_on(scope.pop()) {
            anyhow::bail!(
                "memoria GPU insufficiente: {} MB di vertici + {} MB di indici non entrano \
                 nei buffer ({error})",
                vertex_bytes / (1024 * 1024),
                index_bytes / (1024 * 1024)
            );
        }
        let vertices: usize = vertex_chunks.iter().map(Vec::len).sum();
        let total_indices: usize = index_chunks.iter().map(Vec::len).sum();
        log::info!(
            "upload: {} mesh, {} vertici ({} MB) e {} indici ({} MB) in {} + {} buffer",
            meshes.len(),
            vertices,
            vertex_bytes / (1024 * 1024),
            total_indices,
            index_bytes / (1024 * 1024),
            vertex_buffers.len(),
            index_buffers.len()
        );

        let (object_buffer, object_bind_group) = self.create_objects(&meshes);
        self.textures.end_upload();
        self.lightmaps.end_upload();
        Ok(GpuScene {
            meshes,
            bounds: scene.bounds,
            vertex_buffers,
            index_buffers,
            object_buffer,
            object_bind_group,
        })
    }

    fn create_objects(&self, meshes: &[GpuMesh]) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh models"),
            size: (meshes.len().max(1) as u64) * std::mem::size_of::<ObjectData>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh models"),
            layout: &self.object_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        // Start with the neutral pose: static scenes never need an update.
        let data: Vec<ObjectData> = if meshes.is_empty() {
            vec![ObjectData::neutral()]
        } else {
            meshes
                .iter()
                .map(|mesh| {
                    // Static scenery has no animation plan: its AC3D/material
                    // emission (C232 airport lamp lenses, static models) is the
                    // base pose.
                    let pose = MeshPose {
                        emission: mesh.material_emissive,
                        ..MeshPose::default()
                    };
                    ObjectData::from_pose(&pose, mesh)
                })
                .collect()
        };
        self.queue
            .write_buffer(&buffer, 0, bytemuck::cast_slice(&data));
        (buffer, bind_group)
    }

    /// Replace the per-mesh poses (transform + material) of `scene`.
    pub fn update_mesh_state(&self, scene: &GpuScene, poses: &[MeshPose]) -> anyhow::Result<()> {
        if poses.len() != scene.meshes.len() {
            bail!(
                "pose per-mesh: {} pose per {} mesh",
                poses.len(),
                scene.meshes.len()
            );
        }
        let data: Vec<ObjectData> = poses
            .iter()
            .zip(&scene.meshes)
            .map(|(pose, mesh)| ObjectData::from_pose(pose, mesh))
            .collect();
        self.queue
            .write_buffer(&scene.object_buffer, 0, bytemuck::cast_slice(&data));
        Ok(())
    }

    /// Convenience for scenes that only move (no material animation).
    pub fn update_mesh_models(&self, scene: &GpuScene, models: &[Mat4]) -> anyhow::Result<()> {
        let poses: Vec<MeshPose> = models.iter().map(|m| MeshPose::from_model(*m)).collect();
        self.update_mesh_state(scene, &poses)
    }

    /// Replace the texture of one uploaded mesh (live Canvas surface, C215):
    /// geometry, blend class and transforms stay where they are.
    pub fn set_mesh_texture(
        &self,
        scene: &mut GpuScene,
        mesh_index: usize,
        image: &image::RgbaImage,
        wrap: bool,
    ) {
        if let Some(mesh) = scene.meshes.get_mut(mesh_index) {
            mesh.texture_bind_group = texture::bind_group_for_image(self, image, wrap);
        }
    }

    /// Replace the texture of one uploaded mesh with an image file (live
    /// livery switch, C216): goes through the same file cache as `upload`.
    pub fn set_mesh_texture_file(
        &self,
        scene: &mut GpuScene,
        mesh_index: usize,
        path: &Path,
        wrap: bool,
    ) -> anyhow::Result<()> {
        let bind_group = self.textures.bind_group(self, path, wrap)?;
        if let Some(mesh) = scene.meshes.get_mut(mesh_index) {
            mesh.texture_bind_group = bind_group;
        }
        Ok(())
    }

    /// Fullscreen tone-mapping pipeline for an explicit target format
    /// (the window surface differs from the offscreen target).
    pub fn create_tonemap_pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        tonemap_pipeline(
            &self.device,
            &self.tonemap_shader,
            &self.tonemap_layout,
            format,
        )
    }

    /// Visual sensitivity in EV stops: +1 doubles the tone-map input, -1 halves
    /// it. Clamped to ±8 EV so a bad property cannot blank or white-out a frame.
    pub fn set_exposure(&self, ev: f32) {
        self.exposure_ev.set(ev.clamp(-8.0, 8.0));
    }

    pub fn exposure(&self) -> f32 {
        self.exposure_ev.get()
    }

    /// Recreate the internal HDR targets (window resize).
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || (width == self.width && height == self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.color = create_color_target(&self.device, width, height);
        self.color_view = self
            .color
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.targets = create_targets(&self.device, width, height);
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tonemap sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        self.bloom.resize(
            &self.device,
            [&self.targets.taa[0], &self.targets.taa[1]],
            &sampler,
            width,
            height,
        );
        self.tonemap_source = make_tonemap_bind_group(
            &self.device,
            &self.tonemap_layout,
            self.bloom.composite(),
            &sampler,
            &self.exposure_buffer,
        );
        self.taa_bind_group = [
            taa::bind_group(
                &self.device,
                &self.taa_layout,
                &self.targets.resolved_view,
                &self.targets.taa[0],
                &sampler,
                &self.taa_params,
            ),
            taa::bind_group(
                &self.device,
                &self.taa_layout,
                &self.targets.resolved_view,
                &self.targets.taa[1],
                &sampler,
                &self.taa_params,
            ),
        ];
        self.taa_reset.set(true);
        self.taa_motion.reset();
        self.tonemap_pipeline = tonemap_pipeline(
            &self.device,
            &self.tonemap_shader,
            &self.tonemap_layout,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
    }

    /// GPU milliseconds of the last frame, per pass (needs TIMESTAMP_QUERY).
    pub fn gpu_timings(&self) -> Option<Vec<(&'static str, f32)>> {
        self.timestamps.read(&self.device)
    }

    fn encode_into(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        tonemap: Option<&wgpu::RenderPipeline>,
        groups: &[DrawGroup<'_>],
        camera: &Camera,
    ) {
        let pipelines = &self.pipelines;
        debug_assert!(
            groups.len() <= MAX_DRAW_GROUPS,
            "troppi draw group: {} > {MAX_DRAW_GROUPS}",
            groups.len()
        );
        // Sub-pixel jitter (Halton 2,3) for TAA; the history buffer removes it —
        // so the jitter is only applied when a history is actually blended in.
        let frame = self.frame.get();
        self.frame.set(frame.wrapping_add(1));
        let reset = self.taa_reset.replace(false);
        // The history has no reprojection, so a moving camera must drop it:
        // otherwise the stale frame is averaged in and two coplanar panel layers
        // show blended into each other (measured: `TAA_MOTION_GATE_PX`).
        let motion_px = self.taa_motion.update(camera, self.width, self.height);
        let keep_history = !reset && motion_px <= TAA_MOTION_GATE_PX;
        // Without a history nothing averages the jitter: it would shift the whole
        // image by a random sub-pixel amount every frame and the engraving would
        // shimmer (measured: two runs on the same pose, 1.456% of pixels apart).
        // Jitter only when it is averaged.
        let (jx, jy) = if keep_history {
            (
                2.0 * (taa::halton(frame + 1, 2) - 0.5) / self.width.max(1) as f32,
                2.0 * (taa::halton(frame + 1, 3) - 0.5) / self.height.max(1) as f32,
            )
        } else {
            (0.0, 0.0)
        };
        let jitter = Mat4::from_translation(Vec3::new(jx, jy, 0.0));
        let view_proj = jitter * camera.view_proj;
        let inv_view_proj = view_proj.inverse();
        let taa_index = (frame % 2) as usize;
        let taa_out = 1 - taa_index;

        let (sky, zenith) = sky::sky_colors(camera);
        let (cascade_matrices, cascade_splits) = cascade_matrices(camera);
        let cascades = cascade_matrices.map(|m| m.to_cols_array_2d());
        let splits = [
            cascade_splits[0],
            cascade_splits[1],
            cascade_splits[2],
            if camera.shadows { 1.0 } else { 0.0 },
        ];
        // .z = sonda fronte/retro (FG_PROBE_FACES=1): vedi shaders/scene.wgsl
        let probe = if std::env::var_os("FG_PROBE_FACES").is_some() {
            1.0
        } else {
            0.0
        };
        let shadow_params = [
            1.0 / SHADOW_SIZE as f32,
            0.0015,
            probe,
            if self.probe_ids { 1.0 } else { 0.0 },
        ];
        let base = Uniforms {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: inv_view_proj.to_cols_array_2d(),
            model: Mat4::IDENTITY.to_cols_array_2d(),
            camera_pos: [camera.eye.x, camera.eye.y, camera.eye.z, 1.0],
            light_dir: [
                camera.light_dir.x,
                camera.light_dir.y,
                camera.light_dir.z,
                0.0,
            ],
            sun_dir: [camera.sun_dir.x, camera.sun_dir.y, camera.sun_dir.z, 0.0],
            sky,
            zenith,
            sky_up: [camera.sky_up.x, camera.sky_up.y, camera.sky_up.z, 0.0],
            moon_dir: [
                camera.moon_dir.x,
                camera.moon_dir.y,
                camera.moon_dir.z,
                camera.moon_illumination,
            ],
            moon_phase: [camera.moon_phase, 0.0, 0.0, 0.0],
            night_light: [
                camera.night_light[0],
                camera.night_light[1],
                camera.night_light[2],
                0.0,
            ],
            light_model: self.light_model.to_cols_array_2d(),
            cascades,
            splits,
            shadow_params,
            light_count: self.light_count,
            lights: self.frame_lights,
        };
        // Slot 0 is also the "global" slot used by the sky pass.
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&base));

        for (i, group) in groups.iter().take(MAX_DRAW_GROUPS).enumerate() {
            let uniforms = Uniforms {
                view_proj: view_proj.to_cols_array_2d(),
                inv_view_proj: inv_view_proj.to_cols_array_2d(),
                model: group.model.to_cols_array_2d(),
                camera_pos: [camera.eye.x, camera.eye.y, camera.eye.z, 1.0],
                light_dir: [
                    camera.light_dir.x,
                    camera.light_dir.y,
                    camera.light_dir.z,
                    0.0,
                ],
                sun_dir: [camera.sun_dir.x, camera.sun_dir.y, camera.sun_dir.z, 0.0],
                sky,
                zenith,
                sky_up: [camera.sky_up.x, camera.sky_up.y, camera.sky_up.z, 0.0],
                moon_dir: [
                    camera.moon_dir.x,
                    camera.moon_dir.y,
                    camera.moon_dir.z,
                    camera.moon_illumination,
                ],
                moon_phase: [camera.moon_phase, 0.0, 0.0, 0.0],
                night_light: [
                    camera.night_light[0],
                    camera.night_light[1],
                    camera.night_light[2],
                    0.0,
                ],
                light_model: self.light_model.to_cols_array_2d(),
                cascades,
                splits,
                shadow_params,
                light_count: self.light_count,
                lights: self.frame_lights,
            };
            self.queue.write_buffer(
                &self.uniform_buffer,
                i as u64 * self.uniform_stride,
                bytemuck::bytes_of(&uniforms),
            );
        }

        // Shadow maps: one depth-only pass per cascade (opaque geometry only).
        if camera.shadows {
            for (c, layer_view) in self.shadow_layers.iter().enumerate() {
                for (gi, group) in groups.iter().take(SHADOW_MAX_GROUPS).enumerate() {
                    let uniforms = Uniforms {
                        view_proj: cascades[c],
                        inv_view_proj: cascade_matrices[c].inverse().to_cols_array_2d(),
                        model: group.model.to_cols_array_2d(),
                        camera_pos: [camera.eye.x, camera.eye.y, camera.eye.z, 1.0],
                        light_dir: [
                            camera.light_dir.x,
                            camera.light_dir.y,
                            camera.light_dir.z,
                            0.0,
                        ],
                        sun_dir: [camera.sun_dir.x, camera.sun_dir.y, camera.sun_dir.z, 0.0],
                        sky,
                        zenith,
                        sky_up: [camera.sky_up.x, camera.sky_up.y, camera.sky_up.z, 0.0],
                        moon_dir: [
                            camera.moon_dir.x,
                            camera.moon_dir.y,
                            camera.moon_dir.z,
                            camera.moon_illumination,
                        ],
                        moon_phase: [camera.moon_phase, 0.0, 0.0, 0.0],
                        night_light: [
                            camera.night_light[0],
                            camera.night_light[1],
                            camera.night_light[2],
                            0.0,
                        ],
                        light_model: self.light_model.to_cols_array_2d(),
                        cascades,
                        splits,
                        shadow_params,
                        light_count: [0; 4],
                        lights: [GpuLight::default(); MAX_LIGHTS],
                    };
                    let slot = SHADOW_SLOT_BASE + c * SHADOW_MAX_GROUPS + gi;
                    self.queue.write_buffer(
                        &self.uniform_buffer,
                        slot as u64 * self.uniform_stride,
                        bytemuck::bytes_of(&uniforms),
                    );
                }
                let timestamp_writes = match c {
                    0 => self.timestamps.writes(Some(0), None),
                    x if x == SHADOW_CASCADES - 1 => self.timestamps.writes(None, Some(1)),
                    _ => None,
                };
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shadow"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: layer_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.shadow_pipeline);
                pass.set_bind_group(3, &self.shadow_dummy, &[]);
                let planes = frustum_planes(&cascade_matrices[c]);
                for (gi, group) in groups.iter().take(SHADOW_MAX_GROUPS).enumerate() {
                    let slot = SHADOW_SLOT_BASE + c * SHADOW_MAX_GROUPS + gi;
                    let offset = (slot as u64 * self.uniform_stride) as u32;
                    pass.set_bind_group(0, &self.uniform_bind_group, &[offset]);
                    pass.set_bind_group(2, &group.scene.object_bind_group, &[]);
                    for (mi, mesh) in group.scene.meshes.iter().enumerate() {
                        if mesh.blend != Blend::Opaque || !mesh.casts_shadow {
                            continue;
                        }
                        // Static geometry is culled per cascade; the aircraft is
                        // never culled (animated parts leave their rest bounds).
                        if !group.dynamic
                            && !aabb_in_frustum(&mesh.local_bounds, &group.model, &planes)
                        {
                            continue;
                        }
                        draw_mesh(&mut pass, group.scene, mesh, mi);
                    }
                }
            }
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene (hdr)"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets.msaa_view,
                depth_slice: None,
                resolve_target: Some(&self.targets.resolved_view),
                ops: wgpu::Operations {
                    // The sky pass overwrites everything; for mask renders the
                    // background is magenta so the aircraft is easy to extract.
                    load: wgpu::LoadOp::Clear(if camera.sky_visible {
                        wgpu::Color {
                            r: 0.18,
                            g: 0.38,
                            b: 0.85,
                            a: 1.0,
                        }
                    } else {
                        wgpu::Color {
                            r: 1.0,
                            g: 0.0,
                            b: 1.0,
                            a: 1.0,
                        }
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.targets.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: self.timestamps.pass_writes(1),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // 0) sky (fullscreen, no depth write): background before geometry.
        if camera.sky_visible {
            pass.set_pipeline(&self.sky_pipeline);
            pass.set_bind_group(0, &self.uniform_bind_group, &[0]);
            pass.draw(0..3, 0..1);
        }

        // 1) opaque geometry (depth write on). AC3D single-sided surfaces are
        //    culled like SimGear does; two-sided ones use the unculled pipeline.
        pass.set_pipeline(&pipelines.opaque);
        let mut culled = false;
        pass.set_bind_group(3, &self.shadow_bind_group, &[]);
        for (i, group) in groups.iter().take(MAX_DRAW_GROUPS).enumerate() {
            let offset = (i as u64 * self.uniform_stride) as u32;
            pass.set_bind_group(0, &self.uniform_bind_group, &[offset]);
            pass.set_bind_group(2, &group.scene.object_bind_group, &[]);
            for (mesh_index, mesh) in group.scene.meshes.iter().enumerate() {
                if !matches!(mesh.blend, Blend::Opaque | Blend::Cutout) {
                    continue;
                }
                let want_cull = !mesh.double_sided;
                if want_cull != culled {
                    pass.set_pipeline(if want_cull {
                        &pipelines.opaque_culled
                    } else {
                        &pipelines.opaque
                    });
                    culled = want_cull;
                }
                draw_mesh(&mut pass, group.scene, mesh, mesh_index);
            }
        }

        // 2) transparent geometry, back to front, no depth write.
        //    Additive and alpha meshes share the same sorting pass.
        let mut order: Vec<(f32, usize, usize, Blend)> = Vec::new();
        for (gi, group) in groups.iter().take(MAX_DRAW_GROUPS).enumerate() {
            for (mi, mesh) in group.scene.meshes.iter().enumerate() {
                if matches!(mesh.blend, Blend::Opaque | Blend::Cutout) {
                    continue;
                }
                let center = group.model.transform_point3(mesh.local_center);
                order.push(((camera.eye - center).length(), gi, mi, mesh.blend));
            }
        }
        order.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut current = Blend::Opaque;
        for (_, gi, mi, blend) in order {
            if blend != current {
                pass.set_pipeline(match blend {
                    Blend::Additive => &pipelines.additive,
                    Blend::Decal => &pipelines.decal,
                    _ => &pipelines.transparent,
                });
                current = blend;
            }
            let group = &groups[gi];
            let offset = (gi as u64 * self.uniform_stride) as u32;
            pass.set_bind_group(0, &self.uniform_bind_group, &[offset]);
            pass.set_bind_group(2, &group.scene.object_bind_group, &[]);
            let group = &groups[gi];
            draw_mesh(&mut pass, group.scene, &group.scene.meshes[mi], mi);
        }
        drop(pass);

        // Temporal accumulation: blend the jittered frame with the history.
        let blend = if keep_history { TAA_BLEND } else { 1.0 };
        let params = [
            blend,
            1.0 / self.width.max(1) as f32,
            1.0 / self.height.max(1) as f32,
            if reset { 1.0 } else { 0.0 },
        ];
        self.queue
            .write_buffer(&self.taa_params, 0, bytemuck::bytes_of(&params));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("taa"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets.taa[taa_out],
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: self.timestamps.pass_writes(2),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.taa_pipeline);
        pass.set_bind_group(0, &self.taa_bind_group[taa_index], &[]);
        pass.draw(0..3, 0..1);
        drop(pass);

        // Emissive glow: HDR + bright pass, before the tone mapper.
        self.bloom.encode(encoder, taa_out);

        // Tone mapping into the display target. The EV parameter is written
        // once per frame (it can change live through the property tree).
        let ev = self.exposure_ev.get().clamp(-8.0, 8.0);
        self.queue.write_buffer(
            &self.exposure_buffer,
            0,
            bytemuck::bytes_of(&[ev, 0.0, 0.0, 0.0]),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tonemap"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: self.timestamps.pass_writes(3),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(pipeline) = tonemap {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.tonemap_source, &[]);
            pass.draw(0..3, 0..1);
        }
        drop(pass);
        self.timestamps.resolve(encoder);
    }

    /// Encode one frame into an existing texture view (window surface).
    /// `tonemap` is a fullscreen pipeline built for that view's format
    /// (see [`Renderer::create_tonemap_pipeline`]).
    pub fn render_to_view(
        &self,
        color_view: &wgpu::TextureView,
        tonemap: &wgpu::RenderPipeline,
        groups: &[DrawGroup<'_>],
        camera: &Camera,
    ) -> wgpu::CommandBuffer {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        self.encode_into(&mut encoder, color_view, Some(tonemap), groups, camera);
        encoder.finish()
    }

    /// Render one scene with an identity root transform.
    pub fn render(&self, scene: &GpuScene, camera: &Camera) -> anyhow::Result<()> {
        self.render_groups(&[DrawGroup::static_scene(scene)], camera)
    }

    /// Render several draw groups (terrain + moving aircraft).
    pub fn render_groups(&self, groups: &[DrawGroup<'_>], camera: &Camera) -> anyhow::Result<()> {
        let cb = self.render_to_view(&self.color_view, &self.tonemap_pipeline, groups, camera);
        self.queue.submit(Some(cb));
        Ok(())
    }

    /// Render groups and read the frame back as RGBA8.
    pub fn render_groups_rgba(
        &self,
        groups: &[DrawGroup<'_>],
        camera: &Camera,
    ) -> anyhow::Result<Vec<u8>> {
        self.render_groups(groups, camera)?;
        self.read_rgba()
    }

    /// Read the last rendered frame as tightly packed RGBA8 pixels.
    pub fn read_rgba(&self) -> anyhow::Result<Vec<u8>> {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback"),
            });

        let bytes_per_pixel = 4u32;
        let unpadded = self.width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded * self.height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            self.color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );

        self.queue.submit(Some(encoder.finish()));

        let slice = buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| anyhow!("device poll: {e}"))?;
        rx.recv()
            .map_err(|e| anyhow!("map channel: {e}"))?
            .map_err(|e| anyhow!("map buffer: {e}"))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| anyhow!("map range: {e}"))?;
        let mut rgba = Vec::with_capacity((unpadded * self.height) as usize);
        for row in 0..self.height {
            let start = (row * padded) as usize;
            let end = start + unpadded as usize;
            rgba.extend_from_slice(&data[start..end]);
        }
        drop(data);
        buffer.unmap();

        Ok(rgba)
    }

    /// Block until the GPU has finished all submitted work.
    pub fn wait_idle(&self) -> anyhow::Result<()> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| anyhow!("device poll: {e}"))?;
        if let Some(timings) = self.gpu_timings() {
            let text: Vec<String> = timings
                .iter()
                .map(|(label, ms)| format!("{label}={ms:.3}"))
                .collect();
            log::debug!("PERF gpu {}", text.join(" "));
        }
        Ok(())
    }

    /// Render one frame and return tightly packed RGBA8 pixels.
    pub fn render_rgba(&self, scene: &GpuScene, camera: &Camera) -> anyhow::Result<Vec<u8>> {
        self.render_groups_rgba(&[DrawGroup::static_scene(scene)], camera)
    }

    pub fn save_png(&self, scene: &GpuScene, camera: &Camera, path: &Path) -> anyhow::Result<()> {
        let rgba = self.render_rgba(scene, camera)?;
        self.save_rgba(&rgba, path)
    }

    pub fn save_rgba(&self, rgba: &[u8], path: &Path) -> anyhow::Result<()> {
        image::save_buffer(path, rgba, self.width, self.height, image::ColorType::Rgba8)
            .with_context(|| format!("salvataggio PNG: {}", path.display()))?;
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Internal HDR chain: multisampled colour, resolved colour, depth.
struct Targets {
    msaa_view: wgpu::TextureView,
    resolved_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    /// TAA ping-pong history (HDR, single sample).
    taa: [wgpu::TextureView; 2],
}

fn create_color_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("display color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn create_targets(device: &wgpu::Device, width: u32, height: u32) -> Targets {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let msaa = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hdr msaa"),
        size,
        mip_level_count: 1,
        sample_count: MSAA_SAMPLES,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let resolved = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hdr resolved"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let make_taa = |label: &str| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    };
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene depth"),
        size,
        mip_level_count: 1,
        sample_count: MSAA_SAMPLES,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    // Views keep the textures alive for the lifetime of the chain.
    Targets {
        msaa_view: msaa.create_view(&wgpu::TextureViewDescriptor::default()),
        resolved_view: resolved.create_view(&wgpu::TextureViewDescriptor::default()),
        depth_view: depth.create_view(&wgpu::TextureViewDescriptor::default()),
        taa: [make_taa("taa history 0"), make_taa("taa history 1")],
    }
}

fn make_tonemap_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resolved: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    exposure: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tonemap"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(resolved),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: exposure.as_entire_binding(),
            },
        ],
    })
}

fn tonemap_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("tonemap layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("tonemap"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// GPU timestamps for the two render passes (geometry, tonemap).
struct Timestamps {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
    enabled: bool,
}

impl Timestamps {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let enabled = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: (PASS_LABELS.len() * 2) as u32,
        });
        let size = (PASS_LABELS.len() * 2 * 8) as u64;
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamps resolve"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamps readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            set,
            resolve,
            readback,
            period_ns: queue.get_timestamp_period(),
            enabled,
        }
    }

    /// Timestamps around one pass (no `write_timestamp` between encoders,
    /// which would need TIMESTAMP_QUERY_INSIDE_ENCODERS).
    fn pass_writes(&self, slot: u32) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.writes(Some(slot * 2), Some(slot * 2 + 1))
    }

    fn writes(
        &self,
        begin: Option<u32>,
        end: Option<u32>,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.enabled.then_some(wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: begin,
            end_of_pass_write_index: end,
        })
    }

    fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        if !self.enabled {
            return;
        }
        let count = (PASS_LABELS.len() * 2) as u32;
        encoder.resolve_query_set(&self.set, 0..count, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, (count * 8) as u64);
    }

    fn read(&self, device: &wgpu::Device) -> Option<Vec<(&'static str, f32)>> {
        if !self.enabled {
            return None;
        }
        let slice = self.readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut ticks = vec![0u64; PASS_LABELS.len() * 2];
        for (i, tick) in ticks.iter_mut().enumerate() {
            let o = i * 8;
            *tick = u64::from_le_bytes(data[o..o + 8].try_into().ok()?);
        }
        drop(data);
        self.readback.unmap();
        let mut out = Vec::with_capacity(PASS_LABELS.len());
        for (i, label) in PASS_LABELS.iter().enumerate() {
            let start = ticks[i * 2];
            let end = ticks[i * 2 + 1];
            let ms = end.saturating_sub(start) as f32 * self.period_ns / 1e6;
            out.push((*label, ms));
        }
        Some(out)
    }
}

fn sky_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    uniforms: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    // The sky only needs the camera uniforms (group 0).
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sky layout"),
        bind_group_layouts: &[Some(uniforms)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: MSAA_SAMPLES,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Cascade splits, logarithmic like FG's `HDR/hdr.xml` CSM passes.
///
/// FG's four cascades stop at **500 m** (0.1–2 / 2–40 / 40–150 / 150–500 m);
/// beyond that shadows fall back to lit. With the old practical split
/// (lambda 0.7, log/uniform mix) and a 120 km far plane, cascade 0 ended at
/// **12 km**: its texel was 12 m and the bias ~70 m, so nothing inside the
/// cockpit could ever be shadowed by the hull (measured: `--no-shadows` was
/// pixel-identical in the cockpit). Pure log over `near .. min(far, 500)`
/// gives 0.1 → 1.7 / 29 / 500 m — close to FG's ranges with three layers.
fn cascade_splits(camera: &Camera) -> [f32; SHADOW_CASCADES] {
    let near = camera.near.max(0.01);
    let far = camera.far.clamp(near * 4.0, 500.0);
    let n = SHADOW_CASCADES as f32;
    let mut splits = [0.0f32; SHADOW_CASCADES];
    for (i, split) in splits.iter_mut().enumerate() {
        let p = (i + 1) as f32 / n;
        *split = near * (far / near).powf(p);
    }
    splits
}

/// Light view-projection per cascade, fitted to the camera frustum slices.
fn cascade_matrices(camera: &Camera) -> ([Mat4; SHADOW_CASCADES], [f32; SHADOW_CASCADES]) {
    let splits = cascade_splits(camera);
    let tan_half = (camera.fov_deg.to_radians() * 0.5).tan();
    let aspect = camera.aspect.max(0.1);
    let near = camera.near.max(0.1);
    let mut matrices = [Mat4::IDENTITY; SHADOW_CASCADES];
    let previous = near;
    for (i, split) in splits.iter().enumerate() {
        let slice_near = if i == 0 { previous } else { splits[i - 1] };
        // 8 corners of the slice in world space.
        let mut corners = [Vec3::ZERO; 8];
        let mut k = 0;
        for d in [slice_near, *split] {
            let half_h = tan_half * d;
            let half_w = half_h * aspect;
            let center = camera.eye + camera.forward * d;
            for sy in [-1.0, 1.0] {
                for sx in [-1.0, 1.0] {
                    corners[k] = center + camera.right * (sx * half_w) + camera.up * (sy * half_h);
                    k += 1;
                }
            }
        }
        let mut center = Vec3::ZERO;
        for c in &corners {
            center += *c;
        }
        center /= corners.len() as f32;
        let mut radius: f32 = 0.0;
        for c in &corners {
            radius = radius.max((*c - center).length());
        }
        let radius = radius.max(0.5);
        // Shadow caster direction: the sun by day, the moon once the sun is
        // below the horizon (C209). Sampling a sun shadow map for the moon put
        // moonlit occluders in the wrong space, so moonlight leaked inside the
        // cockpit.
        let sun_el = camera.sun_dir.dot(camera.sky_up);
        let moon_el = camera.moon_dir.dot(camera.sky_up);
        let to_sun = if sun_el < -0.02 && camera.moon_illumination > 0.02 && moon_el > 0.0 {
            camera.moon_dir.normalize_or(Vec3::Y)
        } else {
            camera.sun_dir.normalize_or(Vec3::Y)
        };
        let eye = center + to_sun * (radius * 2.0);
        let up = if to_sun.cross(Vec3::Z).length() > 0.1 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let view = glam::camera::rh::view::look_at_mat4(eye, center, up);
        let proj = glam::camera::rh::proj::directx::orthographic(
            -radius,
            radius,
            -radius,
            radius,
            0.0,
            radius * 4.0,
        );
        let mut m = proj * view;
        // Texel snapping keeps the shadows stable while the camera moves.
        let texel = (2.0 * radius) / SHADOW_SIZE as f32;
        let origin = m.transform_point3(Vec3::ZERO);
        let dx = (origin.x / texel).round() * texel - origin.x;
        let dy = (origin.y / texel).round() * texel - origin.y;
        m = Mat4::from_translation(Vec3::new(dx, dy, 0.0)) * m;
        matrices[i] = m;
    }
    (matrices, splits)
}

fn shadow_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shadow"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn shadow_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shadow (depth only)"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERTEX_ATTRS,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 2.0,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: None,
        multiview_mask: None,
        cache: None,
    })
}

/// Frustum planes (pointing inwards) from a DirectX-style view-projection.
fn frustum_planes(m: &Mat4) -> [glam::Vec4; 6] {
    let row = |i: usize| -> glam::Vec4 {
        glam::Vec4::new(m.x_axis[i], m.y_axis[i], m.z_axis[i], m.w_axis[i])
    };
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    // wgpu/directx depth is 0..1, so the near plane is r2 and far is r3 - r2.
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2]
}

/// Conservative test of a local AABB (placed by `model`) against the planes.
fn aabb_in_frustum(bounds: &Aabb, model: &Mat4, planes: &[glam::Vec4; 6]) -> bool {
    if bounds.is_empty() {
        return true;
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 {
                bounds.min.x
            } else {
                bounds.max.x
            },
            if i & 2 == 0 {
                bounds.min.y
            } else {
                bounds.max.y
            },
            if i & 4 == 0 {
                bounds.min.z
            } else {
                bounds.max.z
            },
        );
        let p = model.transform_point3(corner);
        min = min.min(p);
        max = max.max(p);
    }
    for plane in planes {
        // Positive vertex: the corner most likely to be inside.
        let pv = Vec3::new(
            if plane.x >= 0.0 { max.x } else { min.x },
            if plane.y >= 0.0 { max.y } else { min.y },
            if plane.z >= 0.0 { max.z } else { min.z },
        );
        if plane.truncate().dot(pv) + plane.w < 0.0 {
            return false;
        }
    }
    true
}

/// Where one mesh lives in the scene's buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Packed {
    vertex_chunk: u16,
    base_vertex: i32,
    index_chunk: u16,
    first_index: u32,
}

/// Pack the meshes into chunks of at most `max_bytes`, **never splitting a
/// mesh** (a draw reads one buffer). Returns the placement of every mesh and the
/// element count of each chunk, so the buffers can be allocated exactly.
///
/// The G91 + a LOWI tile is 15 M vertices: one buffer is over the device's
/// `max_buffer_size` (256 MiB by wgpu default), and a buffer per mesh was 6444
/// driver allocations that ended in `wgpu error: Out of Memory` with a window.
fn pack_arena(sizes: &[(usize, usize)], max_bytes: usize) -> (Vec<Packed>, Vec<usize>, Vec<usize>) {
    let mut vertex_counts: Vec<usize> = Vec::new();
    let mut index_counts: Vec<usize> = Vec::new();
    let mut plan = Vec::with_capacity(sizes.len());
    let place = |counts: &mut Vec<usize>, n: usize, unit: usize| -> (u16, usize) {
        let offset = counts.last().copied().unwrap_or(0);
        let fits = !counts.is_empty() && (offset + n) * unit <= max_bytes;
        if fits {
            *counts.last_mut().expect("non-empty: `fits` needs a chunk") = offset + n;
            (counts.len() as u16 - 1, offset)
        } else {
            counts.push(n);
            (counts.len() as u16 - 1, 0)
        }
    };
    for &(vertices, indices) in sizes {
        let (vertex_chunk, base_vertex) =
            place(&mut vertex_counts, vertices, std::mem::size_of::<Vertex>());
        let (index_chunk, first_index) =
            place(&mut index_counts, indices, std::mem::size_of::<u32>());
        plan.push(Packed {
            vertex_chunk,
            base_vertex: base_vertex as i32,
            index_chunk,
            first_index: first_index as u32,
        });
    }
    if vertex_counts.is_empty() {
        vertex_counts.push(0);
    }
    if index_counts.is_empty() {
        index_counts.push(0);
    }
    (plan, vertex_counts, index_counts)
}

/// One GPU buffer per chunk, filled in one go. An empty chunk becomes a single
/// element: a zero-sized buffer is legal but pointless to bind.
fn upload_arena<T: bytemuck::Pod + bytemuck::Zeroable>(
    device: &wgpu::Device,
    label: &str,
    chunks: &[Vec<T>],
    usage: wgpu::BufferUsages,
) -> Vec<wgpu::Buffer> {
    let fallback = [T::zeroed()];
    chunks
        .iter()
        .map(|chunk| {
            let data: &[T] = if chunk.is_empty() { &fallback } else { chunk };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(data),
                usage,
            })
        })
        .collect()
}

/// C229: FG night lightmap associated with a scenery texture: osm2city
/// building/road atlases carry `_LM.png`, procedural buildings use
/// `buildings-lightmap.png`. Anything else stays unlit at night.
fn lightmap_path(texture: &Path) -> Option<std::path::PathBuf> {
    let name = texture.file_name()?.to_str()?;
    let s = texture.to_string_lossy();
    let lm = if name == "buildings.png" {
        texture.with_file_name("buildings-lightmap.png")
    } else if name == "buildings-caribbean.png" {
        texture.with_file_name("buildings-caribbean-lightmap.png")
    } else if s.contains("/osm2city/") && name.ends_with(".png") {
        let stem = name.strip_suffix(".png")?;
        texture.with_file_name(format!("{stem}_LM.png"))
    } else {
        return None;
    };
    lm.is_file().then_some(lm)
}

fn draw_mesh(pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene, mesh: &GpuMesh, index: usize) {
    let vertex_buffer = &scene.vertex_buffers[mesh.vertex_chunk as usize];
    let index_buffer = &scene.index_buffers[mesh.index_chunk as usize];
    pass.set_bind_group(1, &mesh.texture_bind_group, &[]);
    pass.set_bind_group(4, &mesh.lightmap_bind_group, &[]);
    pass.set_vertex_buffer(0, vertex_buffer.slice(..));
    pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    // One instance per mesh: the shader reads the pose from the object
    // storage buffer through `instance_index`.
    let instance = index as u32;
    pass.draw_indexed(
        mesh.first_index..mesh.first_index + mesh.index_count,
        mesh.base_vertex,
        instance..instance + 1,
    );
}

fn pipelines_for(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> Pipelines {
    let additive_blend = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    };
    Pipelines {
        opaque: build_pipeline(
            device,
            shader,
            layout,
            format,
            "opaque",
            None,
            true,
            MSAA_SAMPLES,
            false,
        ),
        opaque_culled: build_pipeline(
            device,
            shader,
            layout,
            format,
            "opaque-culled",
            None,
            true,
            MSAA_SAMPLES,
            true,
        ),
        transparent: build_pipeline(
            device,
            shader,
            layout,
            format,
            "transparent",
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
            MSAA_SAMPLES,
            false,
        ),
        additive: build_pipeline(
            device,
            shader,
            layout,
            format,
            "additive",
            Some(additive_blend),
            false,
            MSAA_SAMPLES,
            false,
        ),
        decal: build_pipeline(
            device,
            shader,
            layout,
            format,
            "decal",
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
            MSAA_SAMPLES,
            false,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    label: &str,
    blend: Option<wgpu::BlendState>,
    depth_write: bool,
    samples: u32,
    cull: bool,
) -> wgpu::RenderPipeline {
    let decal = label == "decal";
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERTEX_ATTRS,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: if cull { Some(wgpu::Face::Back) } else { None },
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(depth_write),
            // **`LessEqual` anche per l'opaco**: è il default di OSG, quindi in
            // FG fra due superfici complanari vince quella disegnata dopo (le
            // "pellicole di colore" degli strumenti sopra la pelle dell'oggetto).
            // Con `Less` vinceva la prima, e lo strato di colore spariva o
            // affiorava a chiazze (C90).
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if decal {
                wgpu::DepthBiasState {
                    constant: -4,
                    slope_scale: -1.0,
                    clamp: 0.0,
                }
            } else {
                wgpu::DepthBiasState::default()
            },
        }),
        multisample: wgpu::MultisampleState {
            count: samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: usize = std::mem::size_of::<Vertex>();
    const I: usize = std::mem::size_of::<u32>();

    #[test]
    fn small_meshes_share_one_chunk() {
        // Two meshes that fit together: one chunk, offsets that add up.
        let max = 100 * V.max(I);
        let (plan, vcounts, icounts) = pack_arena(&[(10, 30), (20, 40)], max);
        assert_eq!(vcounts, vec![30]);
        assert_eq!(icounts, vec![70]);
        assert_eq!(
            plan,
            vec![
                Packed {
                    vertex_chunk: 0,
                    base_vertex: 0,
                    index_chunk: 0,
                    first_index: 0
                },
                Packed {
                    vertex_chunk: 0,
                    base_vertex: 10,
                    index_chunk: 0,
                    first_index: 30
                },
            ]
        );
    }

    #[test]
    fn a_mesh_that_does_not_fit_starts_a_new_chunk_and_is_never_split() {
        // `max` holds 100 vertices: 60 + 60 does not fit, so the second mesh
        // opens chunk 1 and the third one stays there.
        let max = 100 * V;
        let (plan, vcounts, _) = pack_arena(&[(60, 0), (60, 0), (10, 0)], max);
        assert_eq!(vcounts, vec![60, 70]);
        let chunks: Vec<u16> = plan.iter().map(|p| p.vertex_chunk).collect();
        let offsets: Vec<i32> = plan.iter().map(|p| p.base_vertex).collect();
        assert_eq!(chunks, vec![0, 1, 1]);
        assert_eq!(offsets, vec![0, 0, 60]);
    }

    #[test]
    fn a_single_mesh_bigger_than_the_limit_is_kept_whole() {
        // It cannot be split (one draw reads one buffer): it gets its own chunk
        // and the driver is the one that will complain, loudly.
        let max = 100 * V;
        let (plan, vcounts, _) = pack_arena(&[(10, 0), (500, 0)], max);
        assert_eq!(vcounts, vec![10, 500]);
        assert_eq!(plan[1].vertex_chunk, 1);
        assert_eq!(plan[1].base_vertex, 0);
    }

    #[test]
    fn offsets_never_overlap() {
        let max = 64 * V;
        let sizes: Vec<(usize, usize)> = (1..40).map(|n| (n * 3, n * 7)).collect();
        let (plan, vcounts, icounts) = pack_arena(&sizes, max);
        // Sum of the elements per chunk equals the total, chunk by chunk.
        let vertices: usize = sizes.iter().map(|s| s.0).sum();
        let indices: usize = sizes.iter().map(|s| s.1).sum();
        assert_eq!(vcounts.iter().sum::<usize>(), vertices);
        assert_eq!(icounts.iter().sum::<usize>(), indices);
        // Every chunk stays inside the limit, except a single oversized mesh.
        for (i, count) in vcounts.iter().enumerate() {
            let largest = sizes
                .iter()
                .zip(&plan)
                .filter(|(_, p)| p.vertex_chunk as usize == i)
                .map(|(s, _)| s.0)
                .max()
                .unwrap_or(0);
            assert!(*count * V <= max.max(largest * V), "chunk {i} overflow");
        }
    }

    #[test]
    fn an_empty_scene_still_has_one_chunk() {
        let (plan, vcounts, icounts) = pack_arena(&[], 1024);
        assert!(plan.is_empty());
        assert_eq!(vcounts, vec![0]);
        assert_eq!(icounts, vec![0]);
    }

    #[test]
    fn the_near_shadow_cascade_resolves_the_cockpit() {
        // Human-scale near field: before C206 cascade 0 ended at 12 km
        // (texel 12 m, depth bias ~70 m), so nothing inside the cockpit could
        // ever be shadowed. FG's HDR cascades end at 500 m; the first one has
        // to be metres, not kilometres.
        let cockpit = Camera::look_dir(Vec3::ZERO, Vec3::NEG_Z, Vec3::Z, 75.0, 1.5, 0.1, 120_000.0);
        let splits = cascade_splits(&cockpit);
        assert!(splits[0] > 1.0 && splits[0] < 5.0, "{splits:?}");
        assert!(splits[1] > 10.0 && splits[1] < 60.0, "{splits:?}");
        assert_eq!(splits[2], 500.0);
        // A short far plane is not stretched to 500 m.
        let close = Camera::look_dir(Vec3::ZERO, Vec3::NEG_Z, Vec3::Z, 45.0, 1.0, 0.05, 10.0);
        let splits = cascade_splits(&close);
        assert!(splits[2] <= 10.0, "{splits:?}");
    }

    #[test]
    fn the_shadow_caster_follows_the_moon_at_night() {
        // A sun shadow map sampled for the moon leaked moonlight into the
        // cockpit; below the horizon the caster direction is the moon (C209).
        let day = Camera::look_dir(Vec3::ZERO, Vec3::NEG_Z, Vec3::Z, 75.0, 1.5, 0.1, 500.0);
        let (sun_by_day, _) = cascade_matrices(&day);
        let mut night = day;
        night.sun_dir = Vec3::new(0.0, 0.0, -1.0);
        night.moon_illumination = 1.0;
        night.moon_dir = Vec3::new(0.6, 0.0, 0.8);
        let (moon_right, _) = cascade_matrices(&night);
        night.moon_dir = Vec3::new(-0.6, 0.0, 0.8);
        let (moon_left, _) = cascade_matrices(&night);
        assert_ne!(moon_right[0], moon_left[0]);
        // By day the moon does not move the shadow map.
        let mut day_moon = day;
        day_moon.moon_dir = Vec3::new(0.6, 0.0, 0.8);
        day_moon.moon_illumination = 1.0;
        let (sun_with_moon, _) = cascade_matrices(&day_moon);
        assert_eq!(sun_by_day[0], sun_with_moon[0]);
    }
    #[test]
    fn lightmaps_follow_the_fg_texture_names() {
        let dir = std::env::temp_dir().join(format!("fglm-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("osm2city"));
        std::fs::write(dir.join("buildings.png"), b"x").unwrap();
        std::fs::write(dir.join("buildings-lightmap.png"), b"x").unwrap();
        std::fs::write(dir.join("osm2city/roads.png"), b"x").unwrap();
        std::fs::write(dir.join("osm2city/roads_LM.png"), b"x").unwrap();
        assert!(
            lightmap_path(&dir.join("buildings.png"))
                .is_some_and(|p| p.ends_with("buildings-lightmap.png"))
        );
        assert!(
            lightmap_path(&dir.join("osm2city/roads.png"))
                .is_some_and(|p| p.ends_with("roads_LM.png"))
        );
        assert!(lightmap_path(&dir.join("other.png")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
