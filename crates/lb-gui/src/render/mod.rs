//! wgpu renderer: one pipeline of instanced quads (cell backgrounds, glyphs, chrome shapes),
//! two glyph atlases (alpha + colour), persistent per-pane instance buffers.

pub mod atlas;
pub mod boxdraw;
pub mod glyphs;
pub mod painter;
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
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    size: [f32; 2],
    gamma: [f32; 2],
}

pub struct FrameStats {
    pub cpu_us: u64,
    pub uploaded_bytes: usize,
    pub instances: usize,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    globals: wgpu::Buffer,
    mask_tex: wgpu::Texture,
    color_tex: wgpu::Texture,
    pub glyphs: GlyphCache,
    pub present_mode: wgpu::PresentMode,
    pub gamma: [f32; 2],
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

impl Renderer {
    pub fn new(window: Arc<Window>, glyphs_fonts: text::Fonts) -> anyhow::Result<Renderer> {
        let size = window.inner_size();
        let tr = std::env::var_os("LADYBIRD_STARTUP").is_some();
        let t = Instant::now();
        let lap = |what: &str| {
            if tr {
                eprintln!(
                    "lb-trace   gpu.{what} {:.1} ms",
                    t.elapsed().as_secs_f64() * 1e3
                );
            }
        };
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else {
            wgpu::Backends::PRIMARY
        };
        desc.flags = wgpu::InstanceFlags::empty();
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window)?;
        lap("instance+surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            apply_limit_buckets: false,
        }))?;
        lap("adapter");
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        let max_tex = limits.max_texture_dimension_2d.min(8192);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ladybird"),
                required_features: wgpu::Features::empty(),
                required_limits: limits,
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))?;
        lap("device");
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
            color_space: Default::default(),
        };
        surface.configure(&device, &config);

        lap("configure");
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
        lap("pipeline");
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glyphs = GlyphCache::new(glyphs_fonts, 1024, max_tex, 512, max_tex.min(4096));
        let mask_tex = make_tex(&device, glyphs.mask_size(), wgpu::TextureFormat::R8Unorm);
        let color_tex = make_tex(
            &device,
            glyphs.color_size(),
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let bind = Self::make_bind(&device, &layout, &globals, &mask_tex, &color_tex);
        Ok(Renderer {
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            bind,
            globals,
            mask_tex,
            color_tex,
            glyphs,
            present_mode,
            gamma: [0.82, 1.12],
        })
    }

    fn make_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        mask: &wgpu::Texture,
        color: &wgpu::Texture,
    ) -> wgpu::BindGroup {
        let mv = mask.create_view(&Default::default());
        let cv = color.create_view(&Default::default());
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
            self.surface.configure(&self.device, &self.config);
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
        if rebind {
            self.bind = Self::make_bind(
                &self.device,
                &self.layout,
                &self.globals,
                &self.mask_tex,
                &self.color_tex,
            );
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
        let g = Globals {
            size: [self.config.width as f32, self.config.height as f32],
            gamma: self.gamma,
        };
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        let mut instances = 0;
        for b in batches.iter_mut() {
            uploaded += b.upload(&self.device, &self.queue);
            instances += b.insts.len();
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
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
        };
        let view = frame.texture.create_view(&Default::default());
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
                match b.scissor {
                    Some([x, y, w, h]) => {
                        let x = x.min(fw);
                        let y = y.min(fh);
                        let w = w.min(fw - x);
                        let h = h.min(fh - y);
                        if w == 0 || h == 0 {
                            continue;
                        }
                        pass.set_scissor_rect(x, y, w, h);
                    }
                    None => pass.set_scissor_rect(0, 0, fw, fh),
                }
                pass.set_vertex_buffer(0, buf.slice(..(n * std::mem::size_of::<Inst>()) as u64));
                pass.draw(0..4, 0..n as u32);
            }
        }
        self.queue.submit([enc.finish()]);
        let cpu_us = t0.elapsed().as_micros() as u64;
        self.queue.present(frame);
        // Reclaim finished submissions now (freed buffers, staging chunks) instead of at the
        // next frame, which may be minutes away when idle.
        let _ = self.device.poll(wgpu::PollType::Poll);
        FrameStats {
            cpu_us,
            uploaded_bytes: uploaded,
            instances,
        }
    }
}
