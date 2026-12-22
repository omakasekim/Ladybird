//! GPU initialization off the main thread, overlapped with event-loop and window creation.
//!
//! `start()` runs first thing in `app::run`: a background thread creates the wgpu instance,
//! requests an adapter (no surface yet: `compatible_surface: None`), the device, and the quad
//! pipeline for the format the surface will most likely use. `Renderer::new` takes the result
//! (`take()`), creates the surface from the window and checks `is_surface_supported`; on any
//! mismatch or failure it falls back to the old synchronous path, so behaviour never depends
//! on the guess. The first launch after install pays a Metal shader compile of hundreds of ms
//! in `pipeline`, which this hides behind window creation as well.
//!
//! `LB_GPU_PREWARM=0` turns it off.

use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The format `Renderer::new` picks on every surface we have seen (Metal, Vulkan, DX12).
pub(crate) const GUESS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub(crate) struct Prewarmed {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub limits: wgpu::Limits,
    /// Pipeline and bind group layout built for `GUESS_FORMAT`.
    pub pipeline: (wgpu::RenderPipeline, wgpu::BindGroupLayout),
    pub laps: Laps,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Laps {
    pub instance: Duration,
    pub adapter: Duration,
    pub device: Duration,
    pub pipeline: Duration,
}

pub(crate) struct Pending {
    handle: JoinHandle<anyhow::Result<Prewarmed>>,
    started: Instant,
}

impl Pending {
    /// Wait for the thread. `Err` when it failed or panicked (the caller then initializes
    /// synchronously). Also returns how long this call blocked.
    pub fn join(self) -> (anyhow::Result<Prewarmed>, Duration) {
        let t = Instant::now();
        let r = match self.handle.join() {
            Ok(r) => r,
            Err(_) => Err(anyhow::anyhow!("GPU prewarm thread panicked")),
        };
        (r, t.elapsed())
    }

    pub fn started(&self) -> Instant {
        self.started
    }
}

static SLOT: Mutex<Option<Pending>> = Mutex::new(None);

pub(crate) fn enabled() -> bool {
    std::env::var_os("LB_GPU_PREWARM").is_none_or(|v| v != "0")
}

/// Start the background init (no-op when disabled or already started).
pub(crate) fn start() {
    if !enabled() {
        return;
    }
    let Ok(mut slot) = SLOT.lock() else { return };
    if slot.is_some() {
        return;
    }
    *slot = spawn();
}

/// Spawn the init thread; None if the thread cannot be created.
pub(crate) fn spawn() -> Option<Pending> {
    let started = Instant::now();
    let handle = std::thread::Builder::new()
        .name("gpu-init".into())
        .spawn(run)
        .ok()?;
    Some(Pending { handle, started })
}

/// The pending init, if `start()` ran and nobody took it yet.
pub(crate) fn take() -> Option<Pending> {
    SLOT.lock().ok()?.take()
}

/// Instance for the first backend in `backend_order()` (with `WGPU_BACKEND` applied), without
/// a display handle: enough for Metal, Vulkan and DX12 surfaces. GL needs the window's display
/// and stays on the synchronous fallback path.
fn instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    let first = super::backend_order()
        .first()
        .copied()
        .unwrap_or(wgpu::Backends::PRIMARY);
    desc.backends = first.with_env();
    desc.flags = super::instance_flags();
    wgpu::Instance::new(desc)
}

fn run() -> anyhow::Result<Prewarmed> {
    let mut laps = Laps::default();
    let t = Instant::now();
    let instance = instance();
    laps.instance = t.elapsed();
    let t = Instant::now();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))?;
    laps.adapter = t.elapsed();
    let t = Instant::now();
    let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
    let (device, queue) = pollster::block_on(adapter.request_device(&super::device_desc(&limits)))?;
    laps.device = t.elapsed();
    let t = Instant::now();
    let pipeline = super::Renderer::build_pipeline(&device, GUESS_FORMAT);
    laps.pipeline = t.elapsed();
    Ok(Prewarmed {
        instance,
        adapter,
        device,
        queue,
        limits,
        pipeline,
        laps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prewarm_thread_yields_a_device_or_an_error() {
        let Some(p) = spawn() else { return };
        let (r, _wait) = p.join();
        match r {
            Ok(w) => {
                assert!(w.limits.max_texture_dimension_2d >= 2048);
                // The prewarmed device is usable for real work.
                let _ = super::super::Renderer::build_pipeline(&w.device, GUESS_FORMAT);
            }
            Err(e) => eprintln!("prewarm: no GPU adapter here ({e})"),
        }
    }
}
