//! `lb-probe`: headless hardware/font probe for `lb doctor`. Kept out of `lb` itself so the CLI
//! never links the GPU stack (startup time). Prints one JSON object and exits:
//! `{ "gpu": { "ok", "name", "backend", "device_type", "driver" } | { "ok": false, "error" },
//!    "fonts": { "families": { "<name>": bool }, "monospace_faces": N, "faces": N } }`.
//!
//! The GPU check asks wgpu for an adapter with no surface and no window (nothing appears on
//! screen); the font check scans the system font database like the GUI does.
//!
//! Usage: `lb-probe [--font FAMILY]... [--no-gpu] [--no-fonts]`.

use serde_json::{Value, json};

fn gpu() -> Value {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = if cfg!(target_os = "macos") {
        wgpu::Backends::METAL
    } else {
        wgpu::Backends::all()
    }
    .with_env();
    let instance = wgpu::Instance::new(desc);
    match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    })) {
        Ok(a) => {
            let i = a.get_info();
            json!({
                "ok": true,
                "name": i.name,
                "backend": format!("{:?}", i.backend),
                "device_type": format!("{:?}", i.device_type),
                "driver": format!("{} {}", i.driver, i.driver_info).trim().to_string(),
            })
        }
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

fn fonts(families: &[String]) -> Value {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut faces = 0usize;
    let mut mono = 0usize;
    let mut found = serde_json::Map::new();
    for f in families {
        found.insert(f.clone(), Value::Bool(false));
    }
    for face in db.faces() {
        faces += 1;
        if face.monospaced {
            mono += 1;
        }
        for (name, _) in &face.families {
            for f in families {
                if name.eq_ignore_ascii_case(f) {
                    found.insert(f.clone(), Value::Bool(true));
                }
            }
        }
    }
    // Generic names resolve to any monospaced face.
    for g in ["monospace", "mono"] {
        if let Some(v) = found.get_mut(g) {
            *v = Value::Bool(mono > 0);
        }
    }
    json!({ "families": found, "monospace_faces": mono, "faces": faces })
}

fn main() {
    let mut fams = Vec::new();
    let (mut want_gpu, mut want_fonts) = (true, true);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--font" => {
                if let Some(f) = args.next() {
                    fams.push(f);
                }
            }
            "--no-gpu" => want_gpu = false,
            "--no-fonts" => want_fonts = false,
            "--version" => {
                println!("lb-probe {}", lb_proto::VERSION);
                return;
            }
            _ => {
                eprintln!("usage: lb-probe [--font FAMILY]... [--no-gpu] [--no-fonts]");
                std::process::exit(2);
            }
        }
    }
    let mut out = serde_json::Map::new();
    if want_gpu {
        out.insert("gpu".into(), gpu());
    }
    if want_fonts {
        out.insert("fonts".into(), fonts(&fams));
    }
    println!("{}", Value::Object(out));
}
