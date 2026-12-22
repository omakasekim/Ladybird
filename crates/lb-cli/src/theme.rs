//! `lb theme list` and `lb theme import FILE`: convert iTerm2 (.itermcolors), Ghostty, kitty
//! (.conf) and Alacritty (.toml) colour schemes into Ladybird's theme JSON in
//! `$LADYBIRD_HOME/themes/`, with a WCAG contrast check.
//!
//! The contrast maths is the same as the GUI's (`crates/lb-gui/src/theme/contrast.rs`): sRGB
//! relative luminance and the (L1 + 0.05) / (L2 + 0.05) ratio, with its thresholds of 4.5:1 for
//! body text and 3:1 for ANSI and UI colours.

use crate::Ctx;
use anyhow::{Context, Result, anyhow, bail};
use clap::{Subcommand, ValueEnum};
use lb_proto::{Appearance, Theme, ThemeUi};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum ThemeCmd {
    /// List built-in and custom themes (custom ones live in $LADYBIRD_HOME/themes/*.json).
    #[command(alias = "ls")]
    List,
    /// Convert an iTerm2, Ghostty, kitty or Alacritty theme into $LADYBIRD_HOME/themes/.
    Import {
        /// .itermcolors, a Ghostty theme file, kitty .conf or Alacritty .toml.
        file: PathBuf,
        /// Theme name (default: the file's own name, else its file name).
        #[arg(long, short)]
        name: Option<String>,
        /// Input format (default: from the extension, else sniffed from the content).
        #[arg(long, value_enum)]
        format: Option<Format>,
        /// Print the theme JSON instead of writing it.
        #[arg(long)]
        stdout: bool,
        /// Overwrite an existing theme file.
        #[arg(long, short)]
        force: bool,
        /// Also make it the active theme (writes settings.lua).
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Iterm,
    Ghostty,
    Kitty,
    Alacritty,
}

impl Format {
    fn label(self) -> &'static str {
        match self {
            Format::Iterm => "iTerm2",
            Format::Ghostty => "Ghostty",
            Format::Kitty => "kitty",
            Format::Alacritty => "Alacritty",
        }
    }
}

pub fn run(ctx: &Ctx, cmd: ThemeCmd) -> Result<i32> {
    match cmd {
        ThemeCmd::List => list(ctx),
        ThemeCmd::Import {
            file,
            name,
            format,
            stdout,
            force,
            apply,
        } => import(ctx, &file, name, format, stdout, force, apply),
    }
}

fn list(ctx: &Ctx) -> Result<i32> {
    let home = ctx.home()?;
    let builtin: Vec<String> = lb_config::themes::builtin()
        .into_iter()
        .map(|t| t.name)
        .collect();
    let (user, errors) = lb_config::themes::user_themes(&home);
    let v = json!({
        "builtin": builtin,
        "custom": user.iter().map(|t| &t.name).collect::<Vec<_>>(),
        "errors": errors,
    });
    ctx.out(&v, || {
        let mut s = String::new();
        for n in &builtin {
            let replaced = user.iter().any(|u| &u.name == n);
            s.push_str(&format!(
                "{n}{}\n",
                if replaced { "  (custom override)" } else { "" }
            ));
        }
        for t in user.iter().filter(|u| !builtin.contains(&u.name)) {
            s.push_str(&format!("{}  (custom)\n", t.name));
        }
        for e in &errors {
            s.push_str(&format!("error: {e}\n"));
        }
        s
    })?;
    Ok(if errors.is_empty() { 0 } else { 1 })
}

fn import(
    ctx: &Ctx,
    file: &Path,
    name: Option<String>,
    format: Option<Format>,
    stdout: bool,
    force: bool,
    apply: bool,
) -> Result<i32> {
    let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    if bytes.starts_with(b"bplist") {
        bail!(
            "{} is a binary plist; convert it first: plutil -convert xml1 -o out.itermcolors {}",
            file.display(),
            file.display()
        );
    }
    let text =
        String::from_utf8(bytes).map_err(|_| anyhow!("{} is not UTF-8 text", file.display()))?;
    let format = format.unwrap_or_else(|| detect(file, &text));
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Imported".into());
    let conv = convert(&text, format, name.as_deref(), &stem)?;
    let theme = &conv.theme;
    lb_config::themes::validate(theme).map_err(|e| anyhow!(e))?;
    let pretty = serde_json::to_string_pretty(theme)? + "\n";
    if stdout {
        print!("{pretty}");
        for w in &conv.warnings {
            eprintln!("warning: {w}");
        }
        return Ok(0);
    }
    let home = ctx.home()?;
    let dir = home.join("themes");
    let path = dir.join(format!("{}.json", slug(&theme.name)));
    if path.exists() && !force {
        bail!("{} exists (pass --force to replace it)", path.display());
    }
    if !home.exists() {
        std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700));
        }
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, &pretty).with_context(|| format!("writing {}", path.display()))?;
    let overrides_builtin = lb_config::themes::builtin()
        .iter()
        .any(|b| b.name == theme.name);
    if apply {
        lb_config::overrides::set(&home, "theme", json!(theme.name))
            .with_context(|| "writing settings.lua")?;
    }
    let v = json!({
        "path": path,
        "name": theme.name,
        "format": format.label(),
        "appearance": theme.appearance,
        "warnings": conv.warnings,
        "applied": apply,
        "replaces_builtin": overrides_builtin,
    });
    ctx.out(&v, || {
        let mut s = format!(
            "imported {} theme \"{}\" ({}) -> {}\n",
            format.label(),
            theme.name,
            match theme.appearance {
                Appearance::Dark => "dark",
                Appearance::Light => "light",
            },
            path.display()
        );
        if overrides_builtin {
            s.push_str("note: it replaces the built-in theme of the same name\n");
        }
        for w in &conv.warnings {
            s.push_str(&format!("warning: {w}\n"));
        }
        if apply {
            s.push_str("now active (settings.lua)\n");
        } else {
            s.push_str(&format!(
                "use it: lb config set theme {:?}   (or lb.set {{ theme = {:?} }} in init.lua)\n",
                theme.name, theme.name
            ));
        }
        s
    })?;
    Ok(0)
}

/// File name for a theme: lowercase ASCII letters, digits and dashes.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { "imported".into() } else { s }
}

/// From the extension, else from the content.
pub fn detect(path: &Path, text: &str) -> Format {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("itermcolors") => return Format::Iterm,
        Some("toml") => return Format::Alacritty,
        _ => {}
    }
    if text.contains("<plist") || text.contains("Ansi 0 Color") {
        return Format::Iterm;
    }
    if text.contains("[colors") {
        return Format::Alacritty;
    }
    let mut ghostty = 0;
    let mut kitty = 0;
    for line in text.lines().map(str::trim) {
        if line.starts_with("palette") && line.contains('=') {
            ghostty += 2;
        } else if line.starts_with("color") && !line.contains('=') {
            kitty += 2;
        } else if line.contains('=') {
            ghostty += 1;
        } else if line.starts_with("background ") || line.starts_with("foreground ") {
            kitty += 1;
        }
    }
    if kitty > ghostty {
        Format::Kitty
    } else {
        Format::Ghostty
    }
}

type Rgb = [f32; 3];

/// Colours read from a source file; anything missing is derived.
#[derive(Default, Debug)]
pub struct Scheme {
    pub name: Option<String>,
    pub background: Option<Rgb>,
    pub foreground: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub selection: Option<Rgb>,
    pub ansi: [Option<Rgb>; 16],
}

pub struct Converted {
    pub theme: Theme,
    pub warnings: Vec<String>,
}

/// Parse `text` in `format` and build a theme named `name`, else the file's own name, else `stem`.
pub fn convert(text: &str, format: Format, name: Option<&str>, stem: &str) -> Result<Converted> {
    let scheme = match format {
        Format::Iterm => parse_iterm(text)?,
        Format::Ghostty => parse_ghostty(text),
        Format::Kitty => parse_kitty(text),
        Format::Alacritty => parse_alacritty(text)?,
    };
    let name = name
        .map(str::to_string)
        .or_else(|| scheme.name.clone())
        .unwrap_or_else(|| stem.to_string());
    build(scheme, name.trim(), format)
}

/// `#rgb`, `#rrggbb`, `rrggbb` or `0xrrggbb`; alpha suffixes (`#rrggbbaa`) are dropped.
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_matches(|c| c == '\'' || c == '"');
    let h = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix("0x"))
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b) = match h.len() {
        3 => {
            let n = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
            (n(0)?, n(1)?, n(2)?)
        }
        6 | 8 => (byte(0)?, byte(2)?, byte(4)?),
        _ => return None,
    };
    Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0])
}

fn hex(c: Rgb) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
}

fn parse_iterm(text: &str) -> Result<Scheme> {
    let entry = regex::Regex::new(r"(?s)<key>\s*([^<]+?)\s*</key>\s*<dict>(.*?)</dict>")
        .map_err(|e| anyhow!("{e}"))?;
    let comp = regex::Regex::new(
        r"(?s)<key>\s*(Red|Green|Blue) Component\s*</key>\s*<(?:real|integer)>\s*([^<]+?)\s*</(?:real|integer)>",
    )
    .map_err(|e| anyhow!("{e}"))?;
    let mut s = Scheme::default();
    let mut found = 0;
    for cap in entry.captures_iter(text) {
        let mut rgb = [None; 3];
        for c in comp.captures_iter(&cap[2]) {
            let i = match &c[1] {
                "Red" => 0,
                "Green" => 1,
                _ => 2,
            };
            rgb[i] = c[2].parse::<f32>().ok().filter(|v| v.is_finite());
        }
        let (Some(r), Some(g), Some(b)) = (rgb[0], rgb[1], rgb[2]) else {
            continue;
        };
        let c = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)];
        let key = cap[1].trim();
        let slot = match key {
            "Background Color" => &mut s.background,
            "Foreground Color" => &mut s.foreground,
            "Cursor Color" => &mut s.cursor,
            "Selection Color" => &mut s.selection,
            _ => match key
                .strip_prefix("Ansi ")
                .and_then(|k| k.strip_suffix(" Color"))
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| *n < 16)
            {
                Some(n) => &mut s.ansi[n],
                None => continue,
            },
        };
        *slot = Some(c);
        found += 1;
    }
    if found == 0 {
        bail!("no iTerm2 colours found (expected <key>Ansi 0 Color</key> entries in an XML plist)");
    }
    Ok(s)
}

/// `key = value` (Ghostty) or `key value` (kitty) lines, `#` comments.
fn kv_lines(text: &str, sep_eq: bool) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(move |l| {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            return None;
        }
        let (k, v) = if sep_eq {
            l.split_once('=')?
        } else {
            l.split_once(char::is_whitespace)?
        };
        Some((k.trim(), v.trim()))
    })
}

fn parse_ghostty(text: &str) -> Scheme {
    let mut s = Scheme::default();
    for (k, v) in kv_lines(text, true) {
        match k {
            "background" => s.background = parse_hex(v),
            "foreground" => s.foreground = parse_hex(v),
            "cursor-color" => s.cursor = parse_hex(v),
            "selection-background" => s.selection = parse_hex(v),
            "palette" => {
                if let Some((n, c)) = v.split_once('=')
                    && let Ok(n) = n.trim().parse::<usize>()
                    && n < 16
                {
                    s.ansi[n] = parse_hex(c);
                }
            }
            _ => {}
        }
    }
    s
}

fn parse_kitty(text: &str) -> Scheme {
    let mut s = Scheme::default();
    for line in text.lines() {
        // Theme files from kitty-themes carry `## name: Tokyo Night`.
        if let Some(n) = line.trim().strip_prefix("## name:") {
            let n = n.trim();
            if !n.is_empty() {
                s.name = Some(n.to_string());
            }
        }
    }
    for (k, v) in kv_lines(text, false) {
        let v = v.split_whitespace().next().unwrap_or("");
        match k {
            "background" => s.background = parse_hex(v),
            "foreground" => s.foreground = parse_hex(v),
            "cursor" => s.cursor = parse_hex(v),
            "selection_background" => s.selection = parse_hex(v),
            _ => {
                if let Some(n) = k
                    .strip_prefix("color")
                    .and_then(|n| n.parse::<usize>().ok())
                    && n < 16
                {
                    s.ansi[n] = parse_hex(v);
                }
            }
        }
    }
    s
}

fn parse_alacritty(text: &str) -> Result<Scheme> {
    let v: toml::Table = toml::from_str(text).context("parsing Alacritty TOML")?;
    let colors = v
        .get("colors")
        .and_then(|c| c.as_table())
        .ok_or_else(|| anyhow!("no [colors] table (old .yml configs are not supported)"))?;
    let get = |table: &str, key: &str| -> Option<Rgb> {
        colors
            .get(table)?
            .as_table()?
            .get(key)?
            .as_str()
            .and_then(parse_hex)
    };
    let mut s = Scheme {
        background: get("primary", "background"),
        foreground: get("primary", "foreground"),
        cursor: get("cursor", "cursor"),
        selection: get("selection", "background"),
        ..Scheme::default()
    };
    const NAMES: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    for (i, n) in NAMES.iter().enumerate() {
        s.ansi[i] = get("normal", n);
        s.ansi[i + 8] = get("bright", n);
    }
    Ok(s)
}

// ---- contrast (same maths as lb-gui/src/theme/contrast.rs) ----

fn linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(c: Rgb) -> f32 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// WCAG contrast ratio, 1..=21.
pub fn ratio(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Body text (WCAG AA, normal text).
const MIN_TEXT: f32 = 4.5;
/// ANSI and UI colours (WCAG AA, large text and UI components).
const MIN_UI: f32 = 3.0;

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Move `c` toward `toward` in small steps until it reaches `min` against `bg`.
fn lift(c: Rgb, toward: Rgb, bg: Rgb, min: f32) -> Rgb {
    if ratio(c, bg) >= min {
        return c;
    }
    for i in 1..=20 {
        let m = mix(c, toward, i as f32 / 20.0);
        if ratio(m, bg) >= min {
            return m;
        }
    }
    toward
}

const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright black",
    "bright red",
    "bright green",
    "bright yellow",
    "bright blue",
    "bright magenta",
    "bright cyan",
    "bright white",
];

fn build(s: Scheme, name: &str, format: Format) -> Result<Converted> {
    if name.is_empty() {
        bail!("the theme needs a name (--name)");
    }
    let mut warnings = Vec::new();
    let bg = s
        .background
        .ok_or_else(|| anyhow!("no background colour in the {} file", format.label()))?;
    let fg = s
        .foreground
        .ok_or_else(|| anyhow!("no foreground colour in the {} file", format.label()))?;
    let missing: Vec<usize> = (0..8).filter(|i| s.ansi[*i].is_none()).collect();
    if !missing.is_empty() {
        bail!(
            "the {} file defines only {} of the 8 base ANSI colours (missing {})",
            format.label(),
            8 - missing.len(),
            missing
                .iter()
                .map(|i| ANSI_NAMES[*i])
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let mut ansi = [[0.0f32; 3]; 16];
    let mut copied_bright = false;
    for i in 0..16 {
        ansi[i] = match s.ansi[i] {
            Some(c) => c,
            None => {
                copied_bright = true;
                s.ansi[i - 8].unwrap_or(fg)
            }
        };
    }
    if copied_bright {
        warnings.push("bright colours 8-15 missing; copied from 0-7".into());
    }
    let dark = luminance(bg) < luminance(fg);
    let cursor = s.cursor.unwrap_or(fg);
    let selection = s.selection.unwrap_or_else(|| mix(bg, fg, 0.22));

    // Contrast warnings on the colours as imported (the GUI already fixes selected text).
    let r = ratio(fg, bg);
    if r < MIN_TEXT {
        warnings.push(format!(
            "foreground on background is {r:.2}:1, below {MIN_TEXT}:1 (WCAG AA); text will be hard to read"
        ));
    }
    let r = ratio(fg, selection);
    if r < MIN_TEXT {
        warnings.push(format!(
            "foreground on the selection is {r:.2}:1, below {MIN_TEXT}:1; Ladybird adjusts selected text, other programs may not"
        ));
    }
    let r = ratio(cursor, bg);
    if r < MIN_UI {
        warnings.push(format!(
            "cursor on background is {r:.2}:1, below {MIN_UI}:1"
        ));
    }
    // Colour 0 on dark themes and 7/15 on light themes are meant to blend with the background;
    // everything else is text.
    let low: Vec<String> = (0..16)
        .filter(|i| {
            let blends = if dark {
                matches!(i, 0 | 8)
            } else {
                matches!(i, 7 | 15)
            };
            !blends && ratio(ansi[*i], bg) < MIN_UI
        })
        .map(|i| format!("{} ({:.2}:1)", ANSI_NAMES[i], ratio(ansi[i], bg)))
        .collect();
    if !low.is_empty() {
        warnings.push(format!(
            "low contrast on the background, below {MIN_UI}:1: {}",
            low.join(", ")
        ));
    }

    // UI colours are derived, and kept readable.
    let sidebar = mix(bg, [0.0; 3], if dark { 0.18 } else { 0.035 });
    let border = mix(bg, fg, 0.13);
    let muted = lift(mix(bg, fg, 0.5), fg, bg, MIN_UI);
    let status = |c: Rgb| hex(lift(c, fg, bg, MIN_UI));
    let theme = Theme {
        name: name.to_string(),
        appearance: if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        },
        background: hex(bg),
        foreground: hex(fg),
        cursor: hex(cursor),
        selection: hex(selection),
        ansi: ansi.iter().map(|c| hex(*c)).collect(),
        ui: ThemeUi {
            accent: status(ansi[4]),
            sidebar: hex(sidebar),
            border: hex(border),
            muted: hex(muted),
            working: status(ansi[4]),
            waiting: status(ansi[3]),
            done: status(ansi[2]),
            failed: status(ansi[1]),
        },
    };
    Ok(Converted { theme, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/themes");

    fn fixture(name: &str) -> (PathBuf, String) {
        let p = Path::new(FIX).join(name);
        let t = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        (p, t)
    }

    fn conv(name: &str) -> Converted {
        let (p, t) = fixture(name);
        let f = detect(&p, &t);
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned());
        convert(&t, f, None, stem.as_deref().unwrap_or("x"))
            .unwrap_or_else(|e| panic!("{name}: {e:#}"))
    }

    #[test]
    fn hex_forms() {
        assert_eq!(parse_hex("#ffffff"), Some([1.0, 1.0, 1.0]));
        assert_eq!(parse_hex("000000"), Some([0.0, 0.0, 0.0]));
        assert_eq!(parse_hex("0xff0000"), Some([1.0, 0.0, 0.0]));
        assert_eq!(parse_hex("'#0f0'"), Some([0.0, 1.0, 0.0]));
        assert_eq!(parse_hex("#11223380").map(hex), Some("#112233".into()));
        assert_eq!(parse_hex("none"), None);
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#ééé"), None);
    }

    #[test]
    fn contrast_matches_wcag() {
        assert!((ratio([0.0; 3], [1.0; 3]) - 21.0).abs() < 0.01);
        assert!((ratio([0.5; 3], [0.5; 3]) - 1.0).abs() < 1e-6);
        // #777777 on white is the classic 4.48:1.
        let g = parse_hex("#777777").unwrap_or_default();
        assert!((ratio(g, [1.0; 3]) - 4.48).abs() < 0.01);
    }

    #[test]
    fn detects_formats() {
        for (f, want) in [
            ("dusk.itermcolors", Format::Iterm),
            ("Dusk Ghostty", Format::Ghostty),
            ("dusk-kitty.conf", Format::Kitty),
            ("dusk-alacritty.toml", Format::Alacritty),
            ("paper-light.conf", Format::Kitty),
        ] {
            let (p, t) = fixture(f);
            assert_eq!(detect(&p, &t), want, "{f}");
        }
        // Without a telling extension, content decides.
        let (_, t) = fixture("dusk-kitty.conf");
        assert_eq!(detect(Path::new("x"), &t), Format::Kitty);
        let (_, t) = fixture("dusk.itermcolors");
        assert_eq!(detect(Path::new("x"), &t), Format::Iterm);
        let (_, t) = fixture("dusk-alacritty.toml");
        assert_eq!(detect(Path::new("x"), &t), Format::Alacritty);
    }

    /// All four fixtures describe the same "Dusk" palette, so they convert to the same colours.
    #[test]
    fn four_formats_agree() {
        let all = [
            "dusk.itermcolors",
            "Dusk Ghostty",
            "dusk-kitty.conf",
            "dusk-alacritty.toml",
        ]
        .map(|f| conv(f).theme);
        for t in &all {
            lb_config::themes::validate(t).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(t.appearance, Appearance::Dark);
            assert_eq!(t.background, "#1c1e26", "{}", t.name);
            assert_eq!(t.foreground, "#d5d8e0", "{}", t.name);
            assert_eq!(t.ansi[1], "#e2707a", "{}", t.name);
            assert_eq!(t.ansi[12], "#82aaff", "{}", t.name);
            assert_eq!(t.ansi, all[0].ansi, "{}", t.name);
        }
        assert_eq!(all[2].name, "Dusk Kitty Edition", "kitty `## name:` wins");
        assert_eq!(all[1].name, "Dusk Ghostty", "Ghostty uses the file name");
        assert_eq!(all[0].selection, "#33384a");
    }

    #[test]
    fn light_theme_and_missing_brights() {
        let c = conv("paper-light.conf");
        assert_eq!(c.theme.appearance, Appearance::Light);
        assert_eq!(
            c.theme.ansi[9], c.theme.ansi[1],
            "bright red copied from red"
        );
        assert!(c.warnings.iter().any(|w| w.contains("bright colours")));
        // No cursor / selection in the file: derived.
        assert_eq!(c.theme.cursor, c.theme.foreground);
        assert_ne!(c.theme.selection, c.theme.background);
    }

    #[test]
    fn warns_on_low_contrast_and_keeps_ui_readable() {
        let c = conv("murky.conf");
        let joined = c.warnings.join("\n");
        assert!(joined.contains("foreground on background"), "{joined}");
        assert!(joined.contains("blue"), "{joined}");
        // Derived UI colours reach 3:1 (or as far as the foreground itself goes).
        let bg = parse_hex(&c.theme.background).unwrap_or_default();
        let fg = parse_hex(&c.theme.foreground).unwrap_or_default();
        let best = ratio(fg, bg).min(MIN_UI) - 0.01;
        for ui in [&c.theme.ui.muted, &c.theme.ui.failed, &c.theme.ui.working] {
            let u = parse_hex(ui).unwrap_or_default();
            assert!(ratio(u, bg) >= best, "{ui}");
        }
        // A well-made theme has no warnings.
        assert!(
            conv("dusk-kitty.conf").warnings.is_empty(),
            "{:?}",
            conv("dusk-kitty.conf").warnings
        );
    }

    #[test]
    fn errors_are_clear() {
        let e = convert(
            "palette = 0=#000000\nbackground = 000000\n",
            Format::Ghostty,
            None,
            "x",
        );
        assert!(e.is_err());
        let msg = format!("{:#}", e.err().map(|e| e.to_string()).unwrap_or_default());
        assert!(msg.contains("foreground"), "{msg}");
        let e = convert(
            "background #000\nforeground #fff\ncolor0 #000\n",
            Format::Kitty,
            None,
            "x",
        );
        assert!(
            e.err()
                .is_some_and(|e| e.to_string().contains("missing red"))
        );
        assert!(convert("<plist></plist>", Format::Iterm, None, "x").is_err());
        assert!(convert("[font]\nsize = 3\n", Format::Alacritty, None, "x").is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Tokyo Night"), "tokyo-night");
        assert_eq!(slug("  Rosé  Pine!! "), "ros-pine");
        assert_eq!(slug("../../etc/passwd"), "etc-passwd");
        assert_eq!(slug("日本"), "imported");
    }
}
