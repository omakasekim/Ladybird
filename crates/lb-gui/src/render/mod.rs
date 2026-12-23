//! wgpu renderer: one pipeline of instanced quads (cell backgrounds, glyphs, chrome shapes),
//! two glyph atlases (alpha + colour), persistent per-pane instance buffers.

pub mod atlas;
#[cfg(test)]
mod bidi_tests;
pub mod boxdraw;
pub mod color;
mod display;
pub mod glyphs;
pub mod image;
pub mod mono;
pub mod painter;
pub(crate) mod prewarm;
#[cfg(test)]
mod quality_tests;
#[cfg(test)]
mod scroll_tests;
#[cfg(test)]
mod strict_test;
pub mod text;

use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use winit::window::Window;

pub use glyphs::{GlyphCache, GlyphEntry};

pub const K_FILL: f32 = 0.0;
pub const K_BORDER: f32 = 1.0;
pub const K_SHADOW: f32 = 2.0;
pub const K_MASK: f32 = 3.0;
pub const K_COLOR: f32 = 4.0;
pub const K_CURL: f32 = 5.0;
pub const K_LINE: f32 = 6.0;
/// Terminal image: `uv` is a texel rect in the image atlas (bilinear, clamped to the rect).
pub const K_IMAGE: f32 = 7.0;

pub const NO_CLIP: [f32; 4] = [-1e9, -1e9, 1e9, 1e9];

/// One quad. Physical pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Inst {
    pub rect: [f32; 4],
    /// Atlas texel rect for glyphs; segment endpoints for lines.
    pub uv: [f32; 4],
    /// sRGB, straight alpha.
    pub color: [f32; 4],
    /// radius, width/blur, kind, unused.
    pub p: [f32; 4],
    /// x0, y0, x1, y1.
    pub clip: [f32; 4],
}

impl Inst {
    pub fn fill(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> Inst {
        Inst {
            rect: [x, y, w, h],
            uv: [0.0; 4],
            color,
            p: [0.0, 0.0, K_FILL, 0.0],
            clip: NO_CLIP,
        }
    }
    pub fn glyph(x: f32, y: f32, e: &GlyphEntry, color: [f32; 4]) -> Inst {
        Inst {
            rect: [x + e.left, y - e.top, e.uv[2], e.uv[3]],
            uv: e.uv,
            color,
            p: [0.0, 0.0, if e.color { K_COLOR } else { K_MASK }, 0.0],
            clip: NO_CLIP,
        }
    }
}

/// A persistent GPU instance buffer. Callers rewrite `insts` and mark the first changed index;
/// `upload` sends only the tail from there.
pub struct Batch {
    pub insts: Vec<Inst>,
    buf: Option<wgpu::Buffer>,
    cap: usize,
    dirty_from: Option<usize>,
    uploaded_len: usize,
    pub scissor: Option<[u32; 4]>,
    /// Instances from this index on are clipped to this rectangle instead.
    pub clip: Option<(usize, [u32; 4])>,
}

impl Default for Batch {
    fn default() -> Self {
        Batch {
            insts: Vec::new(),
            buf: None,
            cap: 0,
            dirty_from: Some(0),
            uploaded_len: 0,
            scissor: None,
            clip: None,
        }
    }
}

impl Batch {
    pub fn mark(&mut self, from: usize) {
        self.dirty_from = Some(self.dirty_from.map_or(from, |d| d.min(from)));
    }
    pub fn mark_all(&mut self) {
        self.dirty_from = Some(0);
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> usize {
        let n = self.insts.len();
        if n > self.cap || self.buf.is_none() {
            let cap = n.next_power_of_two().max(256);
            self.buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("insts"),
                size: (cap * std::mem::size_of::<Inst>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.cap = cap;
            self.dirty_from = Some(0);
        } else if n < self.cap / 8 && self.cap > 4096 {
            // Shrink after a big burst (e.g. a full screen of glyphs that was cleared).
            self.buf = None;
            return self.upload(device, queue);
        }
        let mut sent = 0;
        if let (Some(from), Some(buf)) = (self.dirty_from.take(), &self.buf) {
            let from = from.min(n);
            if from < n {
                let bytes: &[u8] = bytemuck::cast_slice(&self.insts[from..]);
                queue.write_buffer(buf, (from * std::mem::size_of::<Inst>()) as u64, bytes);
                sent = bytes.len();
            }
        }
        self.uploaded_len = n;
        sent
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Pod, Zeroable)]
struct Globals {
    size: [f32; 2],
    gamma: [f32; 2],
    /// linear (1/0), contrast dark, contrast light, Display P3 target (1/0).
    text: [f32; 4],
    /// Default background under glyphs (output space).
    text_bg: [f32; 4],
}

pub struct FrameStats {
    pub cpu_us: u64,
    pub uploaded_bytes: usize,
    pub instances: usize,
}

enum Target {
    Surface(wgpu::Surface<'static>),
    #[cfg_attr(not(test), allow(dead_code))]
    Offscreen(wgpu::Texture),
}

#[cfg(test)]
pub(crate) struct OffscreenTimings {
    pub instance_ms: f64,
    pub adapter_ms: f64,
    pub device_ms: f64,
    pub pipeline_ms: f64,
    pub atlas_ms: f64,
    pub total_ms: f64,
}

struct GpuResources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    globals: wgpu::Buffer,
    mask_tex: wgpu::Texture,
    color_tex: wgpu::Texture,
    image_tex: wgpu::Texture,
    sampler: wgpu::Sampler,
    glyphs: GlyphCache,
    images: image::ImageAtlas,
}

pub struct Renderer {
    target: Target,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    globals: wgpu::Buffer,
    mask_tex: wgpu::Texture,
    color_tex: wgpu::Texture,
    image_tex: wgpu::Texture,
    sampler: wgpu::Sampler,
    pub glyphs: GlyphCache,
    /// Terminal images (kitty graphics, sixel, iTerm2), see `image.rs`.
    pub images: image::ImageAtlas,
    pub present_mode: wgpu::PresentMode,
    pub gamma: [f32; 2],
    /// Text blending (linear light + contrast), set from the display scale.
    pub text: color::TextTuning,
    /// The surface is Display P3: every sRGB colour is converted on output.
    pub p3: bool,
    /// Globals last written to the GPU: rewritten only when they change (perf).
    sent_globals: Option<Globals>,
}

/// No validation/debug layers. On Metal, `STRICT_WEBGPU_COMPLIANCE` also turns off wgpu 31's
/// indirect-command-buffer lowering, which we never use (plain instanced draws) but which
/// otherwise costs a probe draw with readback, extra compute pipelines and a second compile of
/// every render pipeline at device creation (perf; measured in perfbench `startup_offscreen`).
/// `LB_WGPU_STRICT=0` restores the old flags.
fn instance_flags() -> wgpu::InstanceFlags {
    #[cfg(test)]
    if let Some(f) = strict_test::FLAGS.with(|f| f.get()) {
        return f;
    }
    let strict =
        cfg!(target_os = "macos") && std::env::var_os("LB_WGPU_STRICT").is_none_or(|v| v != "0");
    if strict {
        wgpu::InstanceFlags::STRICT_WEBGPU_COMPLIANCE
    } else {
        wgpu::InstanceFlags::empty()
    }
}

fn make_instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = if cfg!(target_os = "macos") {
        wgpu::Backends::METAL
    } else {
        wgpu::Backends::PRIMARY
    };
    desc.flags = instance_flags();
    wgpu::Instance::new(desc)
}

/// Backends to try in order. macOS: Metal. Elsewhere the primary ones (Vulkan, DX12) first,
/// then OpenGL/GLES (EGL on Wayland/X11, WGL on Windows) for machines without a working
/// Vulkan driver (VMs, old GPUs, some containers). `WGPU_BACKEND=gl|vulkan|dx12` overrides.
fn backend_order() -> &'static [wgpu::Backends] {
    if cfg!(target_os = "macos") {
        &[wgpu::Backends::METAL]
    } else {
        &[wgpu::Backends::PRIMARY, wgpu::Backends::GL]
    }
}

/// Window surface plus a compatible adapter, falling back through `backend_order()`.
fn surface_adapter(window: Arc<Window>) -> anyhow::Result<(wgpu::Surface<'static>, wgpu::Adapter)> {
    let mut last: Option<anyhow::Error> = None;
    for &backends in backend_order() {
        let mut desc = if cfg!(target_os = "macos") {
            wgpu::InstanceDescriptor::new_without_display_handle()
        } else {
            // GLES needs the display (EGL on Wayland) to create a surface.
            wgpu::InstanceDescriptor::new_with_display_handle(Box::new(window.clone()))
        };
        desc.backends = backends.with_env();
        desc.flags = instance_flags();
        let instance = wgpu::Instance::new(desc);
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                last = Some(e.into());
                continue;
            }
        };
        match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            apply_limit_buckets: false,
        })) {
            Ok(a) => return Ok((surface, a)),
            Err(e) => last = Some(e.into()),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no GPU adapter")))
}

#[cfg_attr(not(test), allow(dead_code))]
/// Surface colour space: Display P3 on macOS when the display covers P3 and the surface
/// offers it for our format (theme colours are then converted in the shader), else Auto (sRGB).
/// `LADYBIRD_COLOR_SPACE=srgb` forces sRGB, `=p3` skips the display check (still needs support).
fn pick_color_space(
    macos: bool,
    supported: wgpu::SurfaceColorSpaces,
    gamut: Option<wgpu::DisplayGamut>,
    env: Option<&str>,
) -> wgpu::SurfaceColorSpace {
    let p3_ok = supported.contains(wgpu::SurfaceColorSpaces::DISPLAY_P3);
    let want = match env {
        Some("srgb") => false,
        Some("p3") => true,
        _ => macos && gamut == Some(wgpu::DisplayGamut::DisplayP3),
    };
    if want && p3_ok {
        wgpu::SurfaceColorSpace::DisplayP3
    } else {
        wgpu::SurfaceColorSpace::Auto
    }
}

fn make_offscreen_tex(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn make_tex(device: &wgpu::Device, size: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("atlas"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// The device request shared by the window, offscreen and prewarm paths.
fn device_desc(limits: &wgpu::Limits) -> wgpu::DeviceDescriptor<'static> {
    wgpu::DeviceDescriptor {
        label: Some("ladybird"),
        required_features: wgpu::Features::empty(),
        required_limits: limits.clone(),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }
}

impl Renderer {
    /// The quad pipeline and its bind group layout for `format` (shader compile: the slow
    /// part of GPU init on a cold shader cache).
    fn build_pipeline(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ladybird"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pl"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("quads"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        (pipeline, layout)
    }

    /// Everything else: buffers, atlases, bind group. `pre` is a pipeline already built for
    /// `format` (by the prewarm thread), else it is built here.
    fn build_resources(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        max_tex: u32,
        glyphs_fonts: text::Fonts,
        pre: Option<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>,
        lap: &mut dyn FnMut(&str),
    ) -> GpuResources {
        let (pipeline, layout) = match pre {
            Some(p) => p,
            None => Self::build_pipeline(device, format),
        };
        lap("pipeline");
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glyphs = GlyphCache::new(glyphs_fonts, 1024, max_tex, 512, max_tex.min(4096));
        let mask_tex = make_tex(device, glyphs.mask_size(), wgpu::TextureFormat::R8Unorm);
        let color_tex = make_tex(device, glyphs.color_size(), wgpu::TextureFormat::Rgba8Unorm);
        let images = image::ImageAtlas::new(512, max_tex);
        let image_tex = make_tex(device, images.size(), wgpu::TextureFormat::Rgba8Unorm);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("images"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind = Self::make_bind(
            device, &layout, &globals, &mask_tex, &color_tex, &image_tex, &sampler,
        );
        lap("atlas");
        GpuResources {
            pipeline,
            layout,
            bind,
            globals,
            mask_tex,
            color_tex,
            image_tex,
            sampler,
            glyphs,
            images,
        }
    }

    /// Join the prewarm thread and create the window surface from its instance. None (use
    /// the synchronous path) when it failed or its adapter cannot present to `window`.
    fn adopt_prewarm(
        p: prewarm::Pending,
        window: &Arc<Window>,
        tr: bool,
    ) -> Option<(wgpu::Surface<'static>, prewarm::Prewarmed)> {
        let since_start = p.started().elapsed();
        let (r, wait) = p.join();
        crate::timing::phase("gpu-join-wait", wait);
        let w = match r {
            Ok(w) => w,
            Err(e) => {
                if tr || crate::timing::on() {
                    eprintln!("lb-trace gpu prewarm failed ({e:#}); initializing synchronously");
                }
                return None;
            }
        };
        let l = w.laps;
        crate::timing::phase("gpu-instance", l.instance);
        crate::timing::phase("gpu-adapter", l.adapter);
        crate::timing::phase("gpu-device", l.device);
        crate::timing::phase("gpu-pipeline", l.pipeline);
        if tr {
            eprintln!(
                "lb-trace   gpu.prewarm started {:.1} ms before join, waited {:.1} ms",
                since_start.as_secs_f64() * 1e3,
                wait.as_secs_f64() * 1e3
            );
        }
        let surface = match w.instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                if tr || crate::timing::on() {
                    eprintln!("lb-trace gpu prewarm: surface failed ({e}); synchronous path");
                }
                return None;
            }
        };
        if !w.adapter.is_surface_supported(&surface) {
            if tr || crate::timing::on() {
                eprintln!("lb-trace gpu prewarm: adapter cannot present here; synchronous path");
            }
            return None;
        }
        Some((surface, w))
    }

    pub fn new(window: Arc<Window>, glyphs_fonts: text::Fonts) -> anyhow::Result<Renderer> {
        let size = window.inner_size();
        let tr = std::env::var_os("LADYBIRD_STARTUP").is_some();
        let t = Instant::now();
        let mut lap = |what: &str| {
            if tr {
                eprintln!(
                    "lb-trace   gpu.{what} {:.1} ms",
                    t.elapsed().as_secs_f64() * 1e3
                );
            }
        };
        let screen_p3 = display::screen_covers_p3(&window);
        // Instance, adapter, device and pipeline from the prewarm thread when it worked and
        // its adapter can present to this window; else the old synchronous path.
        let (surface, adapter, device, queue, limits, pre) = match prewarm::take()
            .and_then(|p| Self::adopt_prewarm(p, &window, tr))
        {
            Some((surface, w)) => {
                lap("prewarm-join+surface");
                (
                    surface,
                    w.adapter,
                    w.device,
                    w.queue,
                    w.limits,
                    Some(w.pipeline),
                )
            }
            None => {
                let (surface, adapter) = surface_adapter(window)?;
                lap("instance+surface+adapter");
                let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
                let (device, queue) =
                    pollster::block_on(adapter.request_device(&device_desc(&limits)))?;
                lap("device");
                (surface, adapter, device, queue, limits, None)
            }
        };
        if tr || std::env::var_os("LADYBIRD_TRACE").is_some() {
            let i = adapter.get_info();
            eprintln!(
                "lb-trace   gpu.adapter {:?} {:?} {} ({})",
                i.backend, i.device_type, i.name, i.driver_info
            );
        }
        let max_tex = limits.max_texture_dimension_2d.min(8192);
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow::anyhow!("surface has no formats"))?;
        let present_mode = if let Ok(m) = std::env::var("LADYBIRD_PRESENT") {
            match m.as_str() {
                "immediate" => wgpu::PresentMode::Immediate,
                "mailbox" => wgpu::PresentMode::Mailbox,
                _ => wgpu::PresentMode::Fifo,
            }
        } else {
            // Fifo: vsync'd, and on macOS ~90 MB less GPU memory than Immediate (no extra
            // drawables). Latency is fine because frames are drawn right after the events that
            // need them (see App::about_to_wait), not on AppKit's display cycle.
            wgpu::PresentMode::Fifo
        };
        let present_mode = if caps.present_modes.contains(&present_mode) {
            present_mode
        } else {
            wgpu::PresentMode::Fifo
        };
        if tr {
            eprintln!("lb-trace present modes {:?}", caps.present_modes);
        }
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        let gamut = surface
            .display_hdr_info(&adapter)
            .coarse
            .and_then(|c| c.gamut)
            .or(match screen_p3 {
                Some(true) => Some(wgpu::DisplayGamut::DisplayP3),
                Some(false) => Some(wgpu::DisplayGamut::Srgb),
                None => None,
            });
        let color_space = pick_color_space(
            cfg!(target_os = "macos"),
            caps.color_spaces(format),
            gamut,
            std::env::var("LADYBIRD_COLOR_SPACE").ok().as_deref(),
        );
        if tr {
            eprintln!("lb-trace color space {color_space:?} (display gamut {gamut:?})");
        }
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            // 2: with paced frames, acquiring the next drawable doesn't wait for the last one.
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space,
        };
        surface.configure(&device, &config);
        crate::timing::mark("surface-configured@");

        lap("configure");
        // The prewarmed pipeline is only valid for the format it was built for.
        let pre = pre.filter(|_| format == prewarm::GUESS_FORMAT);
        let res = Self::build_resources(&device, format, max_tex, glyphs_fonts, pre, &mut lap);
        Ok(Renderer {
            target: Target::Surface(surface),
            device,
            queue,
            config,
            pipeline: res.pipeline,
            layout: res.layout,
            bind: res.bind,
            globals: res.globals,
            mask_tex: res.mask_tex,
            color_tex: res.color_tex,
            image_tex: res.image_tex,
            sampler: res.sampler,
            glyphs: res.glyphs,
            images: res.images,
            present_mode,
            gamma: [0.82, 1.12],
            text: color::TextTuning::for_scale(1.0),
            p3: color_space == wgpu::SurfaceColorSpace::DisplayP3,
            sent_globals: None,
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new_offscreen(
        width: u32,
        height: u32,
        glyphs_fonts: text::Fonts,
    ) -> anyhow::Result<Renderer> {
        let mut _lap = |_what: &str| {};
        Self::new_offscreen_with_lap(width, height, glyphs_fonts, &mut _lap)
    }

    #[cfg(test)]
    pub(crate) fn new_offscreen_timed(
        width: u32,
        height: u32,
        glyphs_fonts: text::Fonts,
    ) -> anyhow::Result<(Renderer, OffscreenTimings)> {
        let t0 = Instant::now();
        let mut prev = t0;
        let mut timings = OffscreenTimings {
            instance_ms: 0.0,
            adapter_ms: 0.0,
            device_ms: 0.0,
            pipeline_ms: 0.0,
            atlas_ms: 0.0,
            total_ms: 0.0,
        };
        let mut lap = |what: &str| {
            let now = Instant::now();
            let dt = now.duration_since(prev).as_secs_f64() * 1e3;
            prev = now;
            match what {
                "instance" => timings.instance_ms = dt,
                "adapter" => timings.adapter_ms = dt,
                "device" => timings.device_ms = dt,
                "pipeline" => timings.pipeline_ms = dt,
                "atlas" => timings.atlas_ms = dt,
                _ => {}
            }
        };
        let r = Self::new_offscreen_with_lap(width, height, glyphs_fonts, &mut lap)?;
        timings.total_ms = t0.elapsed().as_secs_f64() * 1e3;
        Ok((r, timings))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn new_offscreen_with_lap(
        width: u32,
        height: u32,
        glyphs_fonts: text::Fonts,
        lap: &mut dyn FnMut(&str),
    ) -> anyhow::Result<Renderer> {
        let instance = make_instance();
        lap("instance");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))?;
        lap("adapter");
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        let (device, queue) = pollster::block_on(adapter.request_device(&device_desc(&limits)))?;
        lap("device");
        Ok(Self::offscreen_finish(
            width,
            height,
            glyphs_fonts,
            device,
            queue,
            &limits,
            None,
            lap,
        ))
    }

    /// Offscreen renderer from a prewarmed device and pipeline (what `Renderer::new` does
    /// with a window, minus the surface): used by perfbench to time the overlapped startup.
    #[cfg(test)]
    pub(crate) fn new_offscreen_prewarmed(
        width: u32,
        height: u32,
        glyphs_fonts: text::Fonts,
        w: prewarm::Prewarmed,
    ) -> Renderer {
        let pre = Some(w.pipeline);
        Self::offscreen_finish(
            width,
            height,
            glyphs_fonts,
            w.device,
            w.queue,
            &w.limits,
            pre,
            &mut |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(dead_code))]
    fn offscreen_finish(
        width: u32,
        height: u32,
        glyphs_fonts: text::Fonts,
        device: wgpu::Device,
        queue: wgpu::Queue,
        limits: &wgpu::Limits,
        pre: Option<(wgpu::RenderPipeline, wgpu::BindGroupLayout)>,
        lap: &mut dyn FnMut(&str),
    ) -> Renderer {
        let max_tex = limits.max_texture_dimension_2d.min(8192);
        let format = prewarm::GUESS_FORMAT;
        let width = width.max(1);
        let height = height.max(1);
        let tex = make_offscreen_tex(&device, width, height, format);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let res = Self::build_resources(&device, format, max_tex, glyphs_fonts, pre, lap);
        let present_mode = config.present_mode;
        Renderer {
            target: Target::Offscreen(tex),
            device,
            queue,
            config,
            pipeline: res.pipeline,
            layout: res.layout,
            bind: res.bind,
            globals: res.globals,
            mask_tex: res.mask_tex,
            color_tex: res.color_tex,
            image_tex: res.image_tex,
            sampler: res.sampler,
            glyphs: res.glyphs,
            images: res.images,
            present_mode,
            gamma: [0.82, 1.12],
            text: color::TextTuning::for_scale(1.0),
            p3: false,
            sent_globals: None,
        }
    }

    /// Retune text for the window's scale factor (Retina needs less contrast than 1x).
    pub fn set_scale_factor(&mut self, scale: f32) {
        self.text = color::TextTuning::for_scale(scale);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn wait_idle(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn make_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        mask: &wgpu::Texture,
        color: &wgpu::Texture,
        image: &wgpu::Texture,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let mv = mask.create_view(&Default::default());
        let cv = color.create_view(&Default::default());
        let iv = image.create_view(&Default::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&mv),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&cv),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&iv),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) != (self.config.width, self.config.height) {
            self.config.width = w;
            self.config.height = h;
            match &mut self.target {
                Target::Surface(s) => s.configure(&self.device, &self.config),
                Target::Offscreen(t) => {
                    *t = make_offscreen_tex(&self.device, w, h, self.config.format);
                }
            }
        }
    }

    /// Grow textures and upload pending glyph rasters.
    fn flush_glyphs(&mut self) -> usize {
        let mut sent = 0;
        let mut rebind = false;
        if let Some(n) = self.glyphs.take_mask_grow() {
            self.mask_tex = self.grow_tex(&self.mask_tex, n, wgpu::TextureFormat::R8Unorm);
            rebind = true;
        }
        if let Some(n) = self.glyphs.take_color_grow() {
            self.color_tex = self.grow_tex(&self.color_tex, n, wgpu::TextureFormat::Rgba8Unorm);
            rebind = true;
        }
        if let Some(n) = self.images.take_grow() {
            self.image_tex = self.grow_tex(&self.image_tex, n, wgpu::TextureFormat::Rgba8Unorm);
            rebind = true;
        }
        if rebind {
            self.bind = Self::make_bind(
                &self.device,
                &self.layout,
                &self.globals,
                &self.mask_tex,
                &self.color_tex,
                &self.image_tex,
                &self.sampler,
            );
        }
        for up in self.images.take_uploads() {
            if up.w == 0 || up.h == 0 {
                continue;
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.image_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: up.x,
                        y: up.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &up.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(up.w * 4),
                    rows_per_image: Some(up.h),
                },
                wgpu::Extent3d {
                    width: up.w,
                    height: up.h,
                    depth_or_array_layers: 1,
                },
            );
            sent += up.data.len();
        }
        for up in self.glyphs.take_uploads() {
            let (tex, bpp) = if up.color {
                (&self.color_tex, 4)
            } else {
                (&self.mask_tex, 1)
            };
            if up.w == 0 || up.h == 0 {
                continue;
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: up.x,
                        y: up.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &up.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(up.w * bpp),
                    rows_per_image: Some(up.h),
                },
                wgpu::Extent3d {
                    width: up.w,
                    height: up.h,
                    depth_or_array_layers: 1,
                },
            );
            sent += up.data.len();
        }
        sent
    }

    fn grow_tex(&self, old: &wgpu::Texture, n: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
        let new = make_tex(&self.device, n, format);
        let mut enc = self.device.create_command_encoder(&Default::default());
        let s = old.size();
        enc.copy_texture_to_texture(
            old.as_image_copy(),
            new.as_image_copy(),
            wgpu::Extent3d {
                width: s.width,
                height: s.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        new
    }

    /// Upload and draw the batches in order (later ones on top), then present.
    pub fn render(&mut self, clear: [f32; 4], batches: &mut [&mut Batch]) -> FrameStats {
        let t0 = Instant::now();
        let mut uploaded = self.flush_glyphs();
        let clear = if self.p3 {
            color::srgb_to_p3(clear)
        } else {
            clear
        };
        let t = &self.text;
        let g = Globals {
            size: [self.config.width as f32, self.config.height as f32],
            gamma: self.gamma,
            text: [
                if t.linear { 1.0 } else { 0.0 },
                t.contrast_dark,
                t.contrast_light,
                if self.p3 { 1.0 } else { 0.0 },
            ],
            text_bg: [clear[0], clear[1], clear[2], 1.0],
        };
        if self.sent_globals != Some(g) {
            self.queue
                .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
            self.sent_globals = Some(g);
        }
        let mut instances = 0;
        for b in batches.iter_mut() {
            uploaded += b.upload(&self.device, &self.queue);
            instances += b.insts.len();
        }
        let frame = match &self.target {
            Target::Surface(surface) => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(f)
                | wgpu::CurrentSurfaceTexture::Suboptimal(f) => Some(f),
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    surface.configure(&self.device, &self.config);
                    return FrameStats {
                        cpu_us: 0,
                        uploaded_bytes: uploaded,
                        instances,
                    };
                }
                _ => {
                    return FrameStats {
                        cpu_us: 0,
                        uploaded_bytes: uploaded,
                        instances,
                    };
                }
            },
            Target::Offscreen(_) => None,
        };
        let view = match (&frame, &self.target) {
            (Some(f), _) => f.texture.create_view(&Default::default()),
            (None, Target::Offscreen(tex)) => tex.create_view(&Default::default()),
            (None, Target::Surface(_)) => unreachable!(),
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64,
                            g: clear[1] as f64,
                            b: clear[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind, &[]);
            let (fw, fh) = (self.config.width, self.config.height);
            for b in batches.iter() {
                let (Some(buf), n) = (&b.buf, b.insts.len()) else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                pass.set_vertex_buffer(0, buf.slice(..(n * std::mem::size_of::<Inst>()) as u64));
                let full = b.scissor.unwrap_or([0, 0, fw, fh]);
                let (split, clip) = b.clip.map_or((n, full), |(i, c)| (i.min(n), c));
                for (range, [x, y, w, h]) in [(0..split, full), (split..n, clip)] {
                    let x = x.min(fw);
                    let y = y.min(fh);
                    let w = w.min(fw - x);
                    let h = h.min(fh - y);
                    if range.is_empty() || w == 0 || h == 0 {
                        continue;
                    }
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..4, range.start as u32..range.end as u32);
                }
            }
        }
        self.queue.submit([enc.finish()]);
        let cpu_us = t0.elapsed().as_micros() as u64;
        if let Some(frame) = frame {
            self.queue.present(frame);
        }
        // Reclaim finished submissions now (freed buffers, staging chunks) instead of at the
        // next frame, which may be minutes away when idle.
        let _ = self.device.poll(wgpu::PollType::Poll);
        FrameStats {
            cpu_us,
            uploaded_bytes: uploaded,
            instances,
        }
    }

    /// Offscreen renderers only: the last frame's pixels as RGBA8 rows of `width * 4` bytes.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn read_pixels(&self) -> anyhow::Result<Vec<u8>> {
        let Target::Offscreen(tex) = &self.target else {
            anyhow::bail!("not an offscreen renderer");
        };
        let (w, h) = (self.config.width, self.config.height);
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| anyhow::anyhow!("poll: {e:?}"))?;
        rx.recv()?.map_err(|e| anyhow::anyhow!("map: {e:?}"))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| anyhow::anyhow!("map range: {e:?}"))?;
        let bgra = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let start = y * row as usize;
            for px in data[start..start + w as usize * 4].as_chunks::<4>().0 {
                if bgra {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                } else {
                    out.extend_from_slice(px);
                }
            }
        }
        drop(data);
        buf.unmap();
        Ok(out)
    }
}
