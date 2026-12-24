//! Golden-image tests of the whole window, rendered offscreen (v0.6, goldens).
//!
//! Each scene builds an `AppState` + `Chrome` + terminal panes, composes one frame the way
//! `App::frame` does (workspace background and dividers, pane batches, the overlay layer with
//! dimming, quick-select hints and the copy-mode cursor, then the chrome with its modals) and
//! renders it with the real wgpu renderer into an offscreen texture: no window, no surface.
//! The pixels are compared with a PNG under `tests/goldens/<os>/` with a per-pixel tolerance, and
//! the average colour of every 8 px of a row or column, which has to be almost exact.
//!
//! - `LB_GOLDENS=update` (re)writes the PNGs instead of comparing.
//! - `LB_GOLDENS_ONLY=name,name` runs only those scenes.
//! - Mismatches write `actual.png` and `diff.png` per scene to `.scratch/goldens/`.
//! - `LB_GOLDENS_OUT=dir` also writes every full frame there (for looking at them).
//!
//! Goldens are platform-specific (system fonts, GPU rasterisation): a platform without its
//! directory, or without a GPU adapter, skips with a message. See docs/goldens.md.

pub mod scenes;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::chrome::Chrome;
use crate::layout;
use crate::model::AppState;
use crate::render::text::Fonts;
use crate::render::{Batch, Renderer};
use crate::term::{PaneView, SearchState, ViewStyle};
use crate::ui::{Icon, Input, Painter, Rect, Rgba, Weight};

/// A channel may differ by this much before a pixel counts as different.
pub const CHANNEL_TOL: u8 = 24;
/// At most this fraction of pixels may differ.
pub const MAX_DIFF_FRACTION: f64 = 0.002;
/// Side of the squares (px) that are also checked on their own, one every half side. A small
/// control is far less than `MAX_DIFF_FRACTION` of a window, but not of the square it is in.
pub const TILE: u32 = 16;
/// At most this many pixels of one tile may differ.
pub const MAX_TILE_DIFF: usize = 8;

/// Length of the pieces (px) of every row and column whose average colours are compared too. A faint
/// fill, a hairline, a dot, or text that moved by a pixel is within the tolerances above.
pub const STRIP: usize = 8;
/// A channel of such an average may differ by this many levels.
pub const STRIP_TOL: u32 = 1;
/// The same on another macOS than the goldens were made with: the system font draws a few signs differently
/// there (⌘ of macOS 15 and 27: 11.4 levels).
pub const STRIP_TOL_ELSEWHERE: u32 = 16;

/// Extra drawing on the overlay layer of one scene.
#[derive(Clone, Debug, Default)]
pub enum Mode {
    #[default]
    None,
    /// Quick select over every visible pane (labels as `hints.open` would assign them).
    Hints,
    /// Copy mode in the focused pane, after these vi keys.
    Copy(&'static str),
    /// The focused pane, searched for this.
    Find(&'static str),
}

/// One window to render.
pub struct Scene {
    pub name: String,
    pub state: AppState,
    pub chrome: Chrome,
    /// Logical window size.
    pub size: (f32, f32),
    /// Bytes fed to each pane (by pane id) after it is sized.
    pub feeds: HashMap<String, Vec<u8>>,
    pub mode: Mode,
    pub ligatures: bool,
    /// Physical px every pane is scrolled up by a trackpad.
    pub scrolled: f32,
    /// Part of the frame (logical px) kept in the golden; `None` = the whole window.
    pub crop: Option<Rect>,
    /// UI language (English unless set).
    pub locale: crate::i18n::Locale,
    /// The chrome frames up to the one that is kept (the last).
    pub frames: Vec<Input>,
    /// Do this to one rectangle, border, text or icon of the chrome (counted in drawing order), to
    /// check that the comparison notices.
    pub fault: Option<(usize, Fault)>,
}

/// What can be wrong with something that is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Missing,
    /// Moved by logical px.
    Moved(f32, f32),
    /// Every channel of its colour is this many levels brighter (or darker).
    Tinted(i32),
    /// So much of its opacity is left.
    Paler(f32),
}

/// One frame with the mouse outside the window.
pub fn still() -> Vec<Input> {
    vec![Input {
        mouse: (-1e6, -1e6),
        ..Default::default()
    }]
}

pub struct Image {
    pub w: u32,
    pub h: u32,
    /// RGB8.
    pub rgb: Vec<u8>,
}

impl Image {
    fn crop(&self, r: Rect, scale: f32) -> Image {
        let x0 = ((r.x * scale) as u32).min(self.w);
        let y0 = ((r.y * scale) as u32).min(self.h);
        let w = ((r.w * scale) as u32).min(self.w - x0);
        let h = ((r.h * scale) as u32).min(self.h - y0);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in y0..y0 + h {
            let s = ((y * self.w + x0) * 3) as usize;
            rgb.extend_from_slice(&self.rgb[s..s + (w * 3) as usize]);
        }
        Image { w, h, rgb }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut e = png::Encoder::new(f, self.w, self.h);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Best);
        // At most 256 colours (close-ups of plain surfaces): an indexed PNG, a third of
        // the data before compression.
        let data = match self.palette() {
            Some((pal, idx)) => {
                e.set_color(png::ColorType::Indexed);
                e.set_palette(pal);
                e.set_filter(png::FilterType::NoFilter);
                idx
            }
            None => {
                e.set_color(png::ColorType::Rgb);
                e.set_filter(png::FilterType::Paeth);
                e.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
                self.rgb.clone()
            }
        };
        let mut w = e.write_header()?;
        w.write_image_data(&data)?;
        w.finish()?;
        Ok(())
    }

    /// (palette, one index per pixel) when the image has at most 256 colours.
    fn palette(&self) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut map: HashMap<[u8; 3], u8> = HashMap::new();
        let mut pal = Vec::new();
        let mut idx = Vec::with_capacity((self.w * self.h) as usize);
        for p in self.rgb.as_chunks::<3>().0 {
            let c = [p[0], p[1], p[2]];
            let i = match map.get(&c) {
                Some(&i) => i,
                None => {
                    let i = u8::try_from(map.len()).ok()?;
                    map.insert(c, i);
                    pal.extend_from_slice(&c);
                    i
                }
            };
            idx.push(i);
        }
        Some((pal, idx))
    }

    pub fn load(path: &Path) -> anyhow::Result<Image> {
        let mut d = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
        d.set_transformations(png::Transformations::EXPAND);
        let mut r = d.read_info()?;
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf)?;
        buf.truncate(info.buffer_size());
        let rgb = match info.color_type {
            png::ColorType::Rgb => buf,
            png::ColorType::Rgba => buf
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
            other => anyhow::bail!("unsupported PNG color type {other:?}"),
        };
        Ok(Image {
            w: info.width,
            h: info.height,
            rgb,
        })
    }
}

/// How two images differ.
#[derive(Debug, PartialEq)]
pub struct Diff {
    pub pixels: usize,
    pub total: usize,
    pub max_delta: u8,
    /// Differing pixels in the worst tile, and its top left corner.
    pub tile: usize,
    pub tile_at: (u32, u32),
}

impl Diff {
    pub fn ok(&self) -> bool {
        (self.pixels as f64) <= self.total as f64 * MAX_DIFF_FRACTION && self.tile <= MAX_TILE_DIFF
    }
}

/// The fullest `TILE` square of counts taken in squares of half its side, `cols` in a row.
fn worst_tile(half: &[usize], cols: usize) -> (usize, (u32, u32)) {
    let at = |x: usize, y: usize| {
        if x < cols {
            half.get(y * cols + x).copied().unwrap_or(0)
        } else {
            0
        }
    };
    let mut worst = (0, (0, 0));
    for i in 0..half.len() {
        let (x, y) = (i % cols, i / cols);
        let n = at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1);
        if n > worst.0 {
            worst = (n, (x as u32 * TILE / 2, y as u32 * TILE / 2));
        }
    }
    worst
}

/// Pixels whose largest channel difference is over `CHANNEL_TOL`; `None` when the sizes differ.
pub fn compare(a: &Image, b: &Image) -> Option<(Diff, Image)> {
    if (a.w, a.h) != (b.w, b.h) {
        return None;
    }
    let mut pixels = 0;
    let mut max_delta = 0;
    let cols = a.w.div_ceil(TILE / 2).max(1) as usize;
    let mut half = vec![0; cols * a.h.div_ceil(TILE / 2) as usize];
    let mut vis = Vec::with_capacity(a.rgb.len());
    for (i, (pa, pb)) in a
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(b.rgb.as_chunks::<3>().0)
        .enumerate()
    {
        let d = (0..3).map(|i| pa[i].abs_diff(pb[i])).max().unwrap_or(0);
        max_delta = max_delta.max(d);
        if d > CHANNEL_TOL {
            pixels += 1;
            let (x, y) = (i as u32 % a.w, i as u32 / a.w);
            half[(y / (TILE / 2)) as usize * cols + (x / (TILE / 2)) as usize] += 1;
            vis.extend_from_slice(&[255, 0, 255]);
        } else {
            // Faded actual, so the differences stand out.
            vis.extend(pa.iter().map(|c| c / 4));
        }
    }
    let (tile, tile_at) = worst_tile(&half, cols);
    Some((
        Diff {
            pixels,
            total: (a.w * a.h) as usize,
            max_delta,
            tile,
            tile_at,
        },
        Image {
            w: a.w,
            h: a.h,
            rgb: vis,
        },
    ))
}

/// The first strip of `STRIP` px in a row or column whose average colour is over `STRIP_TOL` off:
/// where it begins, how far off it is, and how many there are.
pub fn compare_strips(a: &Image, b: &Image) -> Option<((u32, u32), u32, usize)> {
    compare_strips_within(a, b, STRIP_TOL)
}

fn compare_strips_within(a: &Image, b: &Image, tol: u32) -> Option<((u32, u32), u32, usize)> {
    let (w, h) = (a.w as usize, a.h as usize);
    if (a.w, a.h) != (b.w, b.h) {
        return Some(((0, 0), 255, 1));
    }
    let mut first = None;
    let mut bad = 0;
    // `len` pixels from `at`, `step` apart.
    let mut strip = |at: usize, step: usize, len: usize| {
        let off = (0..3)
            .map(|c| {
                let of = |img: &Image| -> u32 {
                    (0..len)
                        .map(|k| u32::from(img.rgb[(at + k * step) * 3 + c]))
                        .sum()
                };
                of(a).abs_diff(of(b))
            })
            .max()
            .unwrap_or(0);
        if off > tol * len as u32 {
            bad += 1;
            first.get_or_insert((((at % w) as u32, (at / w) as u32), off.div_ceil(len as u32)));
        }
    };
    for y in 0..h {
        for x in (0..w).step_by(STRIP) {
            strip(y * w + x, 1, STRIP.min(w - x));
        }
    }
    for y in (0..h).step_by(STRIP) {
        for x in 0..w {
            strip(y * w + x, w, STRIP.min(h - y));
        }
    }
    first.map(|(at, by)| (at, by, bad))
}

pub fn workspace_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn goldens_dir() -> PathBuf {
    workspace_dir()
        .join("tests/goldens")
        .join(std::env::consts::OS)
}

fn view_style(t: &crate::theme::Resolved, s: f32) -> ViewStyle {
    ViewStyle {
        selection: t.selection.0,
        search_match: t.search_match.0,
        search_current: t.search_current.0,
        cursor: t.cursor.0,
        cursor_text: t.cursor_text.0,
        link: t.link.0,
        failed: t.gutter_failed.0,
        pad_x: (10.0 * s).round(),
        pad_y: (8.0 * s).round(),
    }
}

/// Renders `scene`; `Err` when there is no GPU adapter.
pub fn render(scene: &mut Scene) -> anyhow::Result<Image> {
    // The locale is per thread: set it for this frame, restore it after.
    let prev = crate::i18n::current();
    crate::i18n::set(scene.locale);
    let r = render_frame(scene);
    crate::i18n::set(prev);
    r
}

/// Draws everything, the `nth` rectangle, border, text or icon with a fault.
struct Faulty<'a> {
    p: &'a mut dyn Painter,
    nth: usize,
    fault: Fault,
}

impl Faulty<'_> {
    /// Whether the next operation is the one.
    fn hit(&mut self) -> bool {
        let this = self.nth == 0;
        self.nth = self.nth.wrapping_sub(1);
        this
    }

    /// Where to draw and in which colour, or `None` for not at all.
    fn next(&mut self, r: Rect, color: Rgba) -> Option<(Rect, Rgba)> {
        if !self.hit() {
            return Some((r, color));
        }
        let [red, green, blue, alpha] = color.0;
        match self.fault {
            Fault::Missing => None,
            Fault::Moved(x, y) => Some((Rect::new(r.x + x, r.y + y, r.w, r.h), color)),
            Fault::Tinted(by) => {
                let t = |c: f32| (c + by as f32 / 255.0).clamp(0.0, 1.0);
                Some((r, Rgba([t(red), t(green), t(blue), alpha])))
            }
            Fault::Paler(left) => Some((r, Rgba([red, green, blue, alpha * left]))),
        }
    }
}

impl Painter for Faulty<'_> {
    fn rect(&mut self, r: Rect, radius: f32, fill: Rgba) {
        if let Some((r, fill)) = self.next(r, fill) {
            self.p.rect(r, radius, fill);
        }
    }
    fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba) {
        if let Some((r, color)) = self.next(r, color) {
            self.p.border(r, radius, width, color);
        }
    }
    fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba) {
        self.p.shadow(r, radius, blur, color);
    }
    fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32 {
        match self.next(Rect::new(x, y, 0.0, 0.0), color) {
            Some((at, color)) => self.p.text(at.x, at.y, text, size, weight, color),
            None => self.p.measure(text, size, weight).0,
        }
    }
    fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32) {
        self.p.measure(text, size, weight)
    }
    fn icon(&mut self, r: Rect, icon: Icon, color: Rgba) {
        if let Some((r, color)) = self.next(r, color) {
            self.p.icon(r, icon, color);
        }
    }
    fn push_clip(&mut self, r: Rect) {
        self.p.push_clip(r);
    }
    fn pop_clip(&mut self) {
        self.p.pop_clip();
    }
}

fn render_frame(scene: &mut Scene) -> anyhow::Result<Image> {
    let s = scene.state.scale;
    let (lw, lh) = scene.size;
    let (w, h) = ((lw * s).round() as u32, (lh * s).round() as u32);
    let family = scene
        .state
        .config
        .as_ref()
        .map(|c| c.font.family.clone())
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "Menlo".into());
    let fonts = Fonts::new(&family, (scene.state.font_size * s).max(4.0), None);
    let mut r = Renderer::new_offscreen(w, h, fonts)?;
    r.set_scale_factor(s);
    let cell = r.glyphs.fonts.cell;

    let chrome = &mut scene.chrome;
    let resolved = chrome.theme(&scene.state).clone();
    let st = view_style(&resolved, s);
    let win = Rect::new(0.0, 0.0, lw, lh);
    let cl = chrome.layout(win, &scene.state);
    let ws = cl.workspace;
    let area = Rect::new(
        (ws.x * s).round(),
        (ws.y * s).round(),
        (ws.w * s).round(),
        (ws.h * s).round(),
    );
    let focus = scene.state.focus.clone();
    let tab = focus.as_ref().and_then(|f| {
        scene
            .state
            .servers
            .get(&f.server)?
            .sessions
            .iter()
            .find(|x| x.id == f.session)?
            .tabs
            .iter()
            .find(|t| t.id == f.tab)
            .cloned()
    });
    let lay = match &tab {
        Some(t) => layout::compute(t, area, s.round().max(1.0), (4.0 * s).round()),
        None => layout::Layout::default(),
    };
    let focused_pane = focus.as_ref().map(|f| f.pane.clone());
    scene.state.focused_pane_rect = lay
        .panes
        .iter()
        .find(|p| Some(&p.pane) == focused_pane.as_ref())
        .map(|p| Rect::new(p.rect.x / s, p.rect.y / s, p.rect.w / s, p.rect.h / s));

    // Panes.
    let pal = lb_term::palette::Palette::from_theme(&scene.state.theme);
    let mut views: Vec<PaneView> = Vec::new();
    let mut copy_view = None;
    for pr in &lay.panes {
        let (cols, rows) = layout::grid(pr.rect, cell.w, cell.h, st.pad_x, st.pad_y);
        let mut v = PaneView::new("local", &pr.pane, cols, rows, pal.clone());
        v.rect = pr.rect;
        {
            let mut t = v.term.lock();
            t.set_cell_pixels(
                cell.w.round().clamp(1.0, 1024.0) as u16,
                cell.h.round().clamp(1.0, 1024.0) as u16,
            );
            if let Some(b) = scene.feeds.get(&pr.pane) {
                t.feed(b);
            }
        }
        let focused = Some(&pr.pane) == focused_pane.as_ref();
        // Copy mode moves the selection before the frame is built (as in the app).
        if let (Mode::Copy(keys), true) = (&scene.mode, focused) {
            use crate::term::copymode::{CopyMode, Input as CmIn, KeySet};
            let mut t = v.term.lock();
            let mut cm = CopyMode::new(&mut t, KeySet::Vi);
            for c in keys.chars() {
                cm.key(&mut t, CmIn::ch(c));
            }
            copy_view = Some(cm.view(&t));
        }
        if let (Mode::Find(what), true) = (&scene.mode, focused) {
            let mut t = v.term.lock();
            let find = lb_term::search::Search::new(what, None).map_err(anyhow::Error::msg)?;
            let mut s = SearchState::new(find, &t);
            s.search.run(&t);
            s.finish(&mut t);
            drop(t);
            v.search = Some(s);
        }
        if scene.scrolled != 0.0 {
            let now = std::time::Instant::now();
            v.scroll.pixels(scene.scrolled, now);
            let shared = v.term.clone_handle();
            let refresh = std::time::Duration::from_millis(8);
            v.glide(&mut shared.lock(), cell.h, false, now, refresh);
        }
        v.set_ligatures(scene.ligatures || r.glyphs.fonts.features_shape_runs());
        v.build(&mut r.glyphs, &st, focused, true, &[]);
        v.build_images(&mut r.images, &cell, &st);
        views.push(v);
    }

    // Core layer: workspace background and dividers.
    let mut core = Batch::default();
    {
        let mut p = crate::render::painter::UiPainter::new(&mut r.glyphs, &mut core.insts, s);
        p.rect(ws, 0.0, resolved.bg);
        for d in &lay.dividers {
            let rr = d.rect;
            p.rect(
                Rect::new(rr.x / s, rr.y / s, rr.w / s, rr.h / s),
                0.0,
                resolved.hairline,
            );
        }
    }
    // Overlay layer: dimming of unfocused panes, hints, copy mode.
    let mut over = Batch::default();
    {
        let mut p = crate::render::painter::UiPainter::new(&mut r.glyphs, &mut over.insts, s);
        let logical = |r: Rect| Rect::new(r.x / s, r.y / s, r.w / s, r.h / s);
        if views.len() > 1 {
            for v in &views {
                if Some(&v.id) != focused_pane.as_ref() {
                    p.rect(
                        logical(v.rect),
                        0.0,
                        crate::theme::with_alpha(resolved.bg, 0.28),
                    );
                }
            }
        }
        let cellv = (cell.w / s, cell.h / s);
        match scene.mode {
            Mode::None | Mode::Find(_) => {}
            Mode::Hints => {
                let pats = crate::term::hints::Patterns::from_settings(None);
                let mut all = Vec::new();
                for (i, v) in views.iter().enumerate() {
                    for f in crate::term::hints::find(&v.term.lock(), &pats) {
                        all.push((i, f));
                    }
                }
                let found: Vec<_> = all.iter().map(|(_, f)| f.clone()).collect();
                let labels = crate::term::hints::assign(&found);
                for (i, v) in views.iter().enumerate() {
                    let items: Vec<_> = all
                        .iter()
                        .zip(&labels)
                        .filter(|((pi, _), _)| *pi == i)
                        .map(|((_, f), l)| (f, l.as_str()))
                        .collect();
                    let cols = usize::from(v.term.lock().cols());
                    crate::term::hints::draw(
                        &mut p,
                        ((v.rect.x + st.pad_x) / s, (v.rect.y + st.pad_y) / s),
                        cellv,
                        cols,
                        &items,
                        "",
                        &resolved,
                    );
                }
                if let Some(v) = views.iter().find(|v| Some(&v.id) == focused_pane.as_ref()) {
                    let text = crate::i18n::f(crate::i18n::K::HintsOpen, &["⇧"]);
                    crate::term::hints::draw_pill(&mut p, logical(v.rect), &text, &resolved);
                }
            }
            Mode::Copy(_) => {
                if let (Some(view), Some(v)) = (
                    &copy_view,
                    views.iter().find(|v| Some(&v.id) == focused_pane.as_ref()),
                ) {
                    crate::term::copymode::draw(
                        &mut p,
                        logical(v.rect),
                        ((v.rect.x + st.pad_x) / s, (v.rect.y + st.pad_y) / s),
                        cellv,
                        view,
                        &resolved,
                    );
                }
            }
        }
    }
    // Chrome (and its modals).
    let mut chrome_b = Batch::default();
    {
        for input in &scene.frames {
            chrome_b.insts.clear();
            let mut p =
                crate::render::painter::UiPainter::new(&mut r.glyphs, &mut chrome_b.insts, s);
            let mut faulty;
            let p: &mut dyn Painter = match scene.fault {
                None => &mut p,
                Some((nth, fault)) => {
                    faulty = Faulty {
                        p: &mut p,
                        nth,
                        fault,
                    };
                    &mut faulty
                }
            };
            chrome.draw(p, input, &scene.state, &cl);
        }
    }
    core.mark_all();
    over.mark_all();
    chrome_b.mark_all();
    let mut list: Vec<&mut Batch> = Vec::with_capacity(views.len() + 3);
    list.push(&mut core);
    for v in views.iter_mut() {
        list.push(&mut v.batch);
    }
    list.push(&mut over);
    list.push(&mut chrome_b);
    r.render(resolved.chrome_bg.0, &mut list);
    let rgba = r.read_pixels()?;
    let rgb = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok(Image { w, h, rgb })
}

/// What the chrome of `scene` says, without a GPU (translation test, i18n/fit_tests.rs).
pub fn texts(scene: &mut Scene) -> Vec<String> {
    let mut rec = crate::chrome::testing::Recorder::default();
    let win = Rect::new(0.0, 0.0, scene.size.0, scene.size.1);
    let prev = crate::i18n::current();
    crate::i18n::set(scene.locale);
    let cl = scene.chrome.layout(win, &scene.state);
    for input in &scene.frames {
        rec.clear();
        scene.chrome.draw(&mut rec, input, &scene.state, &cl);
    }
    crate::i18n::set(prev);
    rec.texts().into_iter().map(str::to_owned).collect()
}

/// The major version of macOS; nothing on other systems, whose goldens carry no version.
fn system() -> String {
    if !cfg!(target_os = "macos") {
        return String::new();
    }
    let out = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .expect("sw_vers");
    let version = String::from_utf8_lossy(&out.stdout);
    version.trim().split('.').next().unwrap_or("").to_string()
}

/// Renders every scene and compares (or, with `LB_GOLDENS=update`, writes) its golden.
/// Returns the failures.
pub fn run(scenes: Vec<Scene>) -> Vec<String> {
    let update = std::env::var("LB_GOLDENS").is_ok_and(|v| v == "update");
    let only: Option<Vec<String>> = std::env::var("LB_GOLDENS_ONLY")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| v.split(',').map(str::to_string).collect());
    let out_all = std::env::var_os("LB_GOLDENS_OUT").map(PathBuf::from);
    let extra = std::env::var_os("LB_GOLDENS_EXTRA").is_some();
    let dir = goldens_dir();
    if !update && !dir.is_dir() {
        println!(
            "SKIP: no goldens for {} ({} missing)",
            std::env::consts::OS,
            dir.display()
        );
        return Vec::new();
    }
    let here = system();
    let made_on = std::fs::read_to_string(dir.join("SYSTEM")).unwrap_or_default();
    let made_on = made_on.trim();
    let same = made_on == here;
    if update && only.is_some() && !same {
        return vec![format!(
            "the goldens are of macOS {made_on}, this is {here}: update all of them, not a few"
        )];
    }
    if !update && !same {
        println!("goldens of macOS {made_on} on macOS {here}: compared loosely");
    }
    let tol = if same { STRIP_TOL } else { STRIP_TOL_ELSEWHERE };
    let scratch = workspace_dir().join(".scratch/goldens");
    let mut fails = Vec::new();
    for mut sc in scenes {
        if only.as_ref().is_some_and(|o| !o.contains(&sc.name)) {
            continue;
        }
        let full = match render(&mut sc) {
            Ok(i) => i,
            Err(e) => {
                println!("SKIP: no GPU adapter for offscreen rendering ({e})");
                return Vec::new();
            }
        };
        if let Some(d) = &out_all {
            let _ = full.save(&d.join(format!("{}.png", sc.name)));
        }
        let img = match sc.crop {
            Some(c) => full.crop(c, sc.state.scale),
            None => full,
        };
        let path = dir.join(format!("{}.png", sc.name));
        if update {
            if let Err(e) = img.save(&path) {
                fails.push(format!("{}: write {}: {e}", sc.name, path.display()));
            }
            continue;
        }
        let golden = match Image::load(&path) {
            Ok(golden) => golden,
            // LB_GOLDENS_EXTRA scenes are for looking at (LB_GOLDENS_OUT); none are stored.
            Err(_) if extra => continue,
            Err(e) => {
                fails.push(format!(
                    "{}: no golden at {} ({e}); run with LB_GOLDENS=update",
                    sc.name,
                    path.display()
                ));
                continue;
            }
        };
        let bad = match compare(&img, &golden) {
            None => Some(format!(
                "{}: size {}x{} vs golden {}x{}",
                sc.name, img.w, img.h, golden.w, golden.h
            )),
            Some((d, vis)) if !d.ok() => {
                let _ = vis.save(&scratch.join(format!("{}.diff.png", sc.name)));
                Some(format!(
                    "{}: {} of {} pixels differ (max channel delta {}), {} of them in one \
                     {TILE}x{TILE} square at {:?}",
                    sc.name, d.pixels, d.total, d.max_delta, d.tile, d.tile_at
                ))
            }
            Some((_, vis)) => compare_strips_within(&img, &golden, tol).map(|(at, by, n)| {
                let _ = vis.save(&scratch.join(format!("{}.diff.png", sc.name)));
                format!(
                    "{}: the average colour of {n} strips of {STRIP} px is off, by {by} levels in \
                     the first one, at {at:?}",
                    sc.name
                )
            }),
        };
        if let Some(b) = bad {
            let _ = img.save(&scratch.join(format!("{}.actual.png", sc.name)));
            fails.push(b);
        }
    }
    if update
        && only.is_none()
        && let Err(e) = std::fs::write(dir.join("SYSTEM"), format!("{here}\n"))
    {
        fails.push(format!("write {}: {e}", dir.join("SYSTEM").display()));
    }
    fails
}
