#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

const USAGE: &str = "usage: icon-render <input.svg> <out.png> <size_px> [--padding-frac F]";

struct Args {
    input: PathBuf,
    output: PathBuf,
    size_px: u32,
    padding_frac: f32,
}

fn parse_padding_frac(raw: &str) -> Result<f32, String> {
    let value: f32 = raw
        .parse()
        .map_err(|_| format!("invalid --padding-frac value '{raw}': expected a number"))?;
    if !value.is_finite() || !(0.0..0.5).contains(&value) {
        return Err(format!(
            "invalid --padding-frac value '{raw}': must be finite and in [0.0, 0.5)"
        ));
    }
    Ok(value)
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut positional = Vec::new();
    let mut padding_frac = 0.0_f32;
    let mut args = env::args().skip(1);
    let mut after_double_dash = false;

    while let Some(arg) = args.next() {
        if after_double_dash {
            positional.push(arg);
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--" => after_double_dash = true,
            "--padding-frac" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "missing value for --padding-frac".to_string())?;
                padding_frac = parse_padding_frac(&raw)?;
            }
            _ if arg.starts_with("--padding-frac=") => {
                let raw = &arg["--padding-frac=".len()..];
                padding_frac = parse_padding_frac(raw)?;
            }
            _ if arg.starts_with('-') && arg != "-" => {
                return Err(format!("unknown option '{arg}'\n{USAGE}"));
            }
            _ => positional.push(arg),
        }
    }

    if positional.len() != 3 {
        return Err(format!(
            "expected 3 positional arguments, got {}\n{USAGE}",
            positional.len()
        ));
    }

    let size_raw = &positional[2];
    let size_px: u32 = size_raw
        .parse()
        .map_err(|_| format!("invalid size_px '{size_raw}': expected a positive integer"))?;
    if size_px == 0 {
        return Err("invalid size_px '0': must be greater than zero".to_string());
    }

    Ok(Some(Args {
        input: PathBuf::from(&positional[0]),
        output: PathBuf::from(&positional[1]),
        size_px,
        padding_frac,
    }))
}

fn load_svg(path: &Path) -> Result<Tree, String> {
    let data = fs::read(path)
        .map_err(|err| format!("failed to read input SVG '{}': {err}", path.display()))?;

    let mut options = Options {
        resources_dir: path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf),
        ..Options::default()
    };
    options.fontdb_mut().load_system_fonts();

    Tree::from_data(&data, &options)
        .map_err(|err| format!("failed to parse SVG '{}': {err}", path.display()))
}

fn render_png(tree: &Tree, size_px: u32, padding_frac: f32) -> Result<Vec<u8>, String> {
    let src_size = tree.size();
    let src_w = src_size.width();
    let src_h = src_size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return Err(format!("SVG has invalid dimensions: {src_w}x{src_h}"));
    }

    let mut pixmap = Pixmap::new(size_px, size_px)
        .ok_or_else(|| format!("failed to allocate {size_px}x{size_px} pixel buffer"))?;

    let canvas = size_px as f32;
    let available = canvas * (1.0 - 2.0 * padding_frac);
    let scale = (available / src_w).min(available / src_h);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(format!(
            "computed invalid render scale ({scale}) for SVG {src_w}x{src_h} at {size_px}px"
        ));
    }

    let tx = (canvas - src_w * scale) * 0.5;
    let ty = (canvas - src_h * scale) * 0.5;
    let transform = Transform::from_scale(scale, scale).post_translate(tx, ty);

    resvg::render(tree, transform, &mut pixmap.as_mut());

    pixmap
        .encode_png()
        .map_err(|err| format!("failed to encode PNG: {err}"))
}

fn run() -> Result<(), String> {
    let Some(args) = parse_args()? else {
        println!("{USAGE}");
        return Ok(());
    };

    let tree = load_svg(&args.input)?;
    let png_bytes = render_png(&tree, args.size_px, args.padding_frac)?;

    fs::write(&args.output, png_bytes).map_err(|err| {
        format!(
            "failed to write output PNG '{}': {err}",
            args.output.display()
        )
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("icon-render: {err}");
            ExitCode::FAILURE
        }
    }
}
