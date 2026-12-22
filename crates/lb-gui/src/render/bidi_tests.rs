//! Offscreen render tests for bidi display and complex-script shaping (bidi agent;
//! docs/bidi.md). Renders to a texture (no window, no surface) and writes PNG strips to
//! `.scratch/bidi/` for inspection. Needs the macOS fonts Geeza Pro, Arial Hebrew, Kohinoor
//! Devanagari and Thonburi (or any face the fallback finds); a missing script skips with a note.

use std::path::PathBuf;

use lb_term::SelectionKind;

use crate::render::text::{Fonts, Style, shaping_script};
use crate::render::{Batch, Renderer};
use crate::term::{PaneView, ViewStyle};
use crate::ui::Rect;

const FONT_PX: f32 = 28.0;
const BG: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const SEL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

struct Shot {
    w: u32,
    h: u32,
    px: Vec<u8>,
    cw: f32,
    ch: f32,
}

fn style() -> ViewStyle {
    let c = [0.5, 0.5, 0.5, 1.0];
    ViewStyle {
        selection: SEL,
        search_match: c,
        search_current: c,
        cursor: c,
        cursor_text: c,
        link: c,
        failed: c,
        pad_x: 0.0,
        pad_y: 0.0,
    }
}

/// Render `text` in a `cols`x`rows` pane. `bidi` = setting `text.bidi` implicit (true) or off.
/// `prep` runs on the pane before the frame (selection, ...).
fn shot_with(
    cols: u16,
    rows: u16,
    text: &str,
    bidi: bool,
    prep: impl FnOnce(&mut PaneView),
) -> Option<(Shot, PaneView)> {
    let fonts = Fonts::new("Menlo", FONT_PX, None);
    let cell = fonts.cell;
    let w = (cell.w * f32::from(cols)).ceil() as u32;
    let h = (cell.h * f32::from(rows)).ceil() as u32;
    let mut r = match Renderer::new_offscreen(w, h, fonts) {
        Ok(r) => r,
        Err(e) => {
            println!("SKIP: no GPU adapter for offscreen rendering ({e})");
            return None;
        }
    };
    let theme = crate::theme::builtin().into_iter().next()?;
    let mut pal = lb_term::palette::Palette::from_theme(&theme);
    pal.fg = [255, 255, 255];
    pal.bg = [0, 0, 0];
    let mut v = PaneView::new("local", "p1", cols, rows, pal);
    v.rect = Rect {
        x: 0.0,
        y: 0.0,
        w: f32::from(cols) * cell.w,
        h: f32::from(rows) * cell.h,
    };
    v.set_bidi(bidi);
    // Hide the cursor: it would differ between otherwise identical frames.
    v.term.lock().feed(b"\x1b[?25l");
    v.term.lock().feed(text.as_bytes());
    prep(&mut v);
    let st = style();
    v.build(&mut r.glyphs, &st, false, false, &[]);
    let mut list: Vec<&mut Batch> = vec![&mut v.batch];
    r.render(BG, &mut list);
    let px = r.read_pixels().expect("read pixels");
    Some((
        Shot {
            w,
            h,
            px,
            cw: cell.w,
            ch: cell.h,
        },
        v,
    ))
}

fn shot(cols: u16, text: &str, bidi: bool) -> Option<Shot> {
    shot_with(cols, 1, text, bidi, |_| {}).map(|s| s.0)
}

impl Shot {
    fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }

    /// Lit (text) pixels in the column span `[x0, x1)`.
    fn ink(&self, x0: u32, x1: u32) -> usize {
        let mut n = 0;
        for y in 0..self.h {
            for x in x0..x1.min(self.w) {
                let p = self.px(x, y);
                if p[0].max(p[1]).max(p[2]) > 96 {
                    n += 1;
                }
            }
        }
        n
    }

    /// Ink in visual cell `col`.
    fn cell_ink(&self, col: usize) -> usize {
        let x0 = (self.cw * col as f32).round() as u32;
        let x1 = (self.cw * (col + 1) as f32).round() as u32;
        self.ink(x0, x1)
    }
}

fn scratch_dir() -> PathBuf {
    let d = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.scratch/bidi"));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Stack shots (same width) into one PNG, 2x zoom, grey gaps.
fn save_strip(name: &str, shots: &[&Shot]) {
    let Some(first) = shots.first() else { return };
    let z = 2usize;
    let w = shots.iter().map(|s| s.w).max().unwrap_or(first.w) as usize;
    let gap = 6usize;
    let oh: usize = shots.iter().map(|s| s.h as usize * z + gap).sum();
    let ow = w * z;
    let mut out = vec![90u8; ow * oh * 4];
    let mut top = 0;
    for s in shots {
        for y in 0..s.h as usize * z {
            for x in 0..s.w as usize * z {
                let p = s.px((x / z) as u32, (y / z) as u32);
                let d = ((top + y) * ow + x) * 4;
                out[d..d + 4].copy_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        top += s.h as usize * z + gap;
    }
    if let Some(size) = tiny_skia::IntSize::from_wh(ow as u32, oh as u32)
        && let Some(p) = tiny_skia::Pixmap::from_vec(out, size)
    {
        let _ = p.save_png(scratch_dir().join(format!("{name}.png")));
    }
}

/// Family of the face that draws `c` (to skip when the script has no font here).
fn face_family(c: char) -> Option<String> {
    let mut f = Fonts::new("Menlo", FONT_PX, None);
    let (fi, _) = f.resolve(
        c,
        Style {
            bold: false,
            italic: false,
        },
    )?;
    let face = f.faces.get(fi)?;
    let font = face.font();
    font.localized_strings()
        .find(|s| s.id() == swash::StringId::Family)
        .map(|s| s.to_string())
}

fn have(c: char, what: &str) -> bool {
    match face_family(c) {
        Some(f) => {
            println!("{what}: {f}");
            true
        }
        None => {
            println!("SKIP: no font for {what} (U+{:04X})", c as u32);
            false
        }
    }
}

fn diff(a: &Shot, b: &Shot) -> usize {
    a.px.iter()
        .zip(&b.px)
        .filter(|(x, y)| x.abs_diff(**y) > 8)
        .count()
}

/// Implicit mode draws logical Hebrew exactly like the visual string with bidi off.
#[test]
fn hebrew_implicit_matches_visual_order() {
    if !have('\u{5e9}', "Hebrew") {
        return;
    }
    // "abc שלום def" and "(א)" mirrored.
    let Some(a) = shot(
        20,
        "abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} def \u{5d0}(\u{5d1})",
        true,
    ) else {
        return;
    };
    let b = shot(
        20,
        "abc \u{5dd}\u{5d5}\u{5dc}\u{5e9} def (\u{5d1})\u{5d0}",
        false,
    )
    .unwrap();
    let off = shot(
        20,
        "abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} def \u{5d0}(\u{5d1})",
        false,
    )
    .unwrap();
    save_strip("hebrew", &[&a, &b, &off]);
    assert!(a.ink(0, a.w) > 200, "blank frame");
    assert_eq!(diff(&a, &b), 0, "implicit != visual-order text");
    assert!(diff(&a, &off) > 100, "text.bidi = off must not reorder");
}

/// Mixed LTR/RTL with European and Arabic-Indic numbers.
#[test]
fn mixed_numbers_implicit_matches_visual_order() {
    if !have('\u{5e9}', "Hebrew") {
        return;
    }
    // "שלום 123 עולם": the digits stay left to right between the swapped words.
    let Some(a) = shot(
        24,
        "x \u{5e9}\u{5dc}\u{5d5}\u{5dd} 123 \u{5e2}\u{5d5}\u{5dc}\u{5dd} 4.5",
        true,
    ) else {
        return;
    };
    let b = shot(
        24,
        // UAX #9: "4.5" follows the Hebrew (no L before it), so it joins the RTL run.
        "x 4.5 \u{5dd}\u{5dc}\u{5d5}\u{5e2} 123 \u{5dd}\u{5d5}\u{5dc}\u{5e9}",
        false,
    )
    .unwrap();
    save_strip("mixed-numbers", &[&a, &b]);
    assert_eq!(diff(&a, &b), 0);
}

/// Arabic letters join across cells: medial beh forms touch at every cell edge, while a row
/// of spaced isolated behs leaves gaps.
#[test]
fn arabic_letters_join_across_cells() {
    if !have('\u{628}', "Arabic") {
        return;
    }
    let Some(joined) = shot(12, "\u{628}\u{628}\u{628}\u{628}\u{628}\u{628}", true) else {
        return;
    };
    let Some(isolated) = shot(12, "\u{628} \u{628} \u{628}", true) else {
        return;
    };
    let word = shot(
        12,
        "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{644}\u{627}",
        true,
    )
    .unwrap();
    let word_off = shot(
        12,
        "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{644}\u{627}",
        false,
    )
    .unwrap();
    save_strip("arabic", &[&joined, &isolated, &word, &word_off]);
    // Ink right at the boundaries between the six cells (the joining stroke).
    let mut touching = 0;
    for k in 1..6 {
        let x = (joined.cw * k as f32).round() as u32;
        if joined.ink(x - 1, x + 1) > 0 {
            touching += 1;
        }
    }
    assert_eq!(
        touching, 5,
        "every joined cell edge carries the connecting stroke"
    );
    // Joining changes the glyphs: the medial beh (cell 2) is not the isolated one (cell 0 of
    // the spaced row), pixel for pixel.
    let cw = joined.cw.round() as u32;
    let mut differ = 0;
    for y in 0..joined.h {
        for x in 0..cw {
            let a = joined.px(2 * cw + x, y)[0] > 96;
            let b = isolated.px(x, y)[0] > 96;
            differ += usize::from(a != b);
        }
    }
    assert!(
        differ > 40,
        "medial and isolated beh look the same ({differ} px differ)"
    );
}

/// Lam + alef shape to one ligature over both cells.
#[test]
fn lam_alef_is_one_cluster_over_two_cells() {
    if !have('\u{644}', "Arabic") {
        return;
    }
    let mut f = Fonts::new("Menlo", FONT_PX, None);
    let st = Style {
        bold: false,
        italic: false,
    };
    let (face, _) = f.resolve('\u{644}', st).unwrap();
    let (script, _) = shaping_script('\u{644}').unwrap();
    let cl = f.shape_cells(&[('\u{644}', &[]), ('\u{627}', &[])], face, script, st);
    assert_eq!(cl.len(), 1, "{cl:?}");
    assert_eq!((cl[0].start, cl[0].cells), (0, 2));
}

/// Devanagari: the vowel sign I (its own cell per wcwidth) is drawn before its consonant, and
/// "क्ष" is one conjunct over two cells.
#[test]
fn devanagari_clusters_fill_their_cells() {
    if !have('\u{915}', "Devanagari") {
        return;
    }
    let mut f = Fonts::new("Menlo", FONT_PX, None);
    let st = Style {
        bold: false,
        italic: false,
    };
    let (face, _) = f.resolve('\u{915}', st).unwrap();
    let (script, _) = shaping_script('\u{915}').unwrap();
    // कि
    let cl = f.shape_cells(&[('\u{915}', &[]), ('\u{93f}', &[])], face, script, st);
    assert_eq!(cl.len(), 1, "{cl:?}");
    assert_eq!(cl[0].cells, 2);
    // क्ष: KA+virama in one cell, SSA in the next.
    let cl = f.shape_cells(
        &[('\u{915}', &['\u{94d}']), ('\u{937}', &[])],
        face,
        script,
        st,
    );
    assert_eq!(cl.len(), 1, "{cl:?}");
    assert_eq!(cl[0].cells, 2);
    // नमस्ते, किताब, क्षमा: pixels for inspection; ink in every cell of the word.
    let Some(a) = shot(
        20,
        "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947} \u{915}\u{93f}\u{924}\u{93e}\u{92c} \u{915}\u{94d}\u{937}\u{92e}\u{93e}",
        true,
    ) else {
        return;
    };
    save_strip("devanagari", &[&a]);
    for col in 0..5 {
        assert!(a.cell_ink(col) > 0, "cell {col} blank");
    }
}

/// Thai: marks stack on their consonant, SARA AM keeps its cell.
#[test]
fn thai_renders_per_cell() {
    if !have('\u{e2a}', "Thai") {
        return;
    }
    // สวัสดี น้ำ ภาษาไทย
    let Some(a) = shot(
        20,
        "\u{e2a}\u{e27}\u{e31}\u{e2a}\u{e14}\u{e35} \u{e19}\u{e49}\u{e33} \u{e20}\u{e32}\u{e29}\u{e32}\u{e44}\u{e17}\u{e22}",
        true,
    ) else {
        return;
    };
    save_strip("thai", &[&a]);
    for col in [0, 1, 2, 3, 5, 6] {
        assert!(a.cell_ink(col) > 0, "cell {col} blank");
    }
}

/// Selection stays logical: selecting the logical cell of alef highlights its visual cell, and
/// a click on a visual cell maps back to the logical one.
#[test]
fn selection_maps_between_visual_and_logical() {
    if !have('\u{5d0}', "Hebrew") {
        return;
    }
    // Logical: a b c _ א ב ג ; visual: a b c _ ג ב א.
    let Some((s, v)) = shot_with(12, 1, "abc \u{5d0}\u{5d1}\u{5d2}", true, |v| {
        let mut t = v.term.lock();
        t.selection_start(SelectionKind::Simple, 0, 4, false);
        t.selection_update(0, 4, true);
    }) else {
        return;
    };
    save_strip("selection", &[&s]);
    let blue = |col: usize| {
        let p = s.px((s.cw * (col as f32 + 0.1)) as u32, (s.ch * 0.1) as u32);
        // read_pixels gives RGBA.
        p[2] > 200 && p[0] < 60
    };
    assert!(blue(6), "logical col 4 is drawn at visual col 6");
    assert!(!blue(4) && !blue(5));
    assert_eq!(v.term.lock().selection_text().as_deref(), Some("\u{5d0}"));
    // Clicks: visual col 6 -> logical 4; left half of an RTL cell is its logical end.
    let cell = Fonts::new("Menlo", FONT_PX, None).cell;
    let st = style();
    let at = |vis: f32| v.cell_at((s.cw * vis, s.ch * 0.5), &cell, &st);
    assert_eq!(at(6.2), (0, 4, true));
    assert_eq!(at(6.8), (0, 4, false));
    assert_eq!(at(4.2), (0, 6, true));
    assert_eq!(at(1.2), (0, 1, false), "LTR cells map to themselves");
    // Dragging over the visual Hebrew word selects it logically.
    {
        let (r0, c0, h0) = at(4.1);
        let (r1, c1, h1) = at(6.9);
        let mut t = v.term.lock();
        let (a, b) = if c0 <= c1 {
            ((r0, c0, h0), (r1, c1, h1))
        } else {
            ((r1, c1, h1), (r0, c0, h0))
        };
        t.selection_start(SelectionKind::Simple, a.0, a.1, a.2);
        t.selection_update(b.0, b.1, b.2);
        assert_eq!(t.selection_text().as_deref(), Some("\u{5d0}\u{5d1}\u{5d2}"));
    }
}

/// The cursor stays on its logical cell and is drawn at that cell's visual position.
#[test]
fn cursor_draws_at_the_visual_cell() {
    if !have('\u{5d0}', "Hebrew") {
        return;
    }
    // Cursor back onto logical col 4 (alef), shown at visual col 6.
    let fonts = Fonts::new("Menlo", FONT_PX, None);
    let cell = fonts.cell;
    let mut r =
        match Renderer::new_offscreen((cell.w * 12.0).ceil() as u32, cell.h.ceil() as u32, fonts) {
            Ok(r) => r,
            Err(e) => {
                println!("SKIP: no GPU ({e})");
                return;
            }
        };
    let theme = crate::theme::builtin().into_iter().next().unwrap();
    let pal = lb_term::palette::Palette::from_theme(&theme);
    let mut v = PaneView::new("local", "p1", 12, 1, pal);
    v.rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 12.0 * cell.w,
        h: cell.h,
    };
    v.term
        .lock()
        .feed("abc \u{5d0}\u{5d1}\u{5d2}\x1b[5G".as_bytes());
    let st = ViewStyle {
        cursor: [1.0, 0.0, 1.0, 1.0],
        cursor_text: [0.0, 0.0, 0.0, 1.0],
        ..style()
    };
    v.build(&mut r.glyphs, &st, true, true, &[]);
    let x = 6.0 * cell.w;
    let cursor = v
        .batch
        .insts
        .iter()
        .rev()
        .find(|i| i.color == st.cursor && (i.rect[1] - 0.0).abs() < 0.5)
        .expect("cursor instance");
    assert!(
        (cursor.rect[0] - x).abs() < 0.5,
        "cursor at x {} not {x}",
        cursor.rect[0]
    );
}

/// One strip with every case, for a look at the PNG (.scratch/bidi/overview.png). The bidi
/// modes are terminal-wide, so each mode gets its own pane: implicit LTR (pointed Hebrew, Arabic
/// with numbers and a lam-alef), explicit mode (the program sends visual order), an RTL
/// paragraph (SCP) with mirrored box drawing, autodetect, then Devanagari and Thai.
#[test]
fn overview_strip() {
    if !have('\u{5d0}', "Hebrew") || !have('\u{628}', "Arabic") {
        return;
    }
    let rows = [
        "pointed: \u{5e9}\u{5b8}\u{5c1}\u{5dc}\u{5d5}\u{5b9}\u{5dd} \u{5e2}\u{5d5}\u{5b9}\u{5dc}\u{5b8}\u{5dd}",
        "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629} 2024 (\u{663}\u{664}) \u{644}\u{627} \u{2190} ok",
        // Explicit: the program already wrote "abj" right to left (visual order).
        "\x1b[8lexplicit: \u{62c}\u{628}\u{627}",
        "\x1b[2 k\x1b[?2500h\u{250c}\u{2500} \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{2500}\u{2524} rtl",
        "\x1b[?2501h\u{5e9}\u{5dc}\u{5d5}\u{5dd} (autodetect) abc",
        "\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947} \u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940} | \u{e2a}\u{e27}\u{e31}\u{e2a}\u{e14}\u{e35} \u{e19}\u{e49}\u{e33}",
    ];
    let shots: Vec<Shot> = rows.iter().filter_map(|t| shot(40, t, true)).collect();
    if shots.len() != rows.len() {
        return;
    }
    save_strip("overview", &shots.iter().collect::<Vec<_>>());
    // The RTL paragraph is right-aligned: nothing in the left quarter.
    let rtl = &shots[3];
    assert_eq!(rtl.ink(0, rtl.w / 4), 0);
    assert!(rtl.ink(rtl.w / 2, rtl.w) > 100);
}

/// The Linux path: DejaVu Sans Mono (+ DejaVu Sans as fallback), the only fonts in the
/// ladybird-live image. Set LB_DEJAVU_DIR to a folder with both files (copied out of the image
/// with `docker cp`; default `.scratch/bidi/dejavu`); skips when they are not there.
#[test]
fn dejavu_hebrew_and_arabic() {
    let dir = std::env::var_os("LB_DEJAVU_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../.scratch/bidi/dejavu"
            ))
        });
    let (mono, sans) = (dir.join("DejaVuSansMono.ttf"), dir.join("DejaVuSans.ttf"));
    if !mono.exists() || !sans.exists() {
        println!("SKIP: no DejaVu fonts in {}", dir.display());
        return;
    }
    let mut db = fontdb::Database::new();
    let _ = db.load_font_file(&mono);
    let _ = db.load_font_file(&sans);
    let db = std::sync::Arc::new(db);
    let mut shots = Vec::new();
    for text in [
        "abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} 123 \u{5e2}\u{5d5}\u{5dc}\u{5dd} (x)",
        "\u{5e9}\u{5b8}\u{5c1}\u{5dc}\u{5d5}\u{5b9}\u{5dd} \u{5d1}\u{5bc}\u{5b0}\u{5e8}\u{5b5}\u{5d0}\u{5e9}\u{5b4}\u{5c1}\u{5d9}\u{5ea} \u{628}\u{64e}\u{64a}\u{652}\u{62a}",
        "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645} \u{644}\u{627} 42",
    ] {
        let mut fonts = Fonts::new("DejaVu Sans Mono", FONT_PX, Some(db.clone()));
        let missing = fonts.set_fallback_families(&["DejaVu Sans".to_owned()]);
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(fonts.family, "DejaVu Sans Mono");
        let cell = fonts.cell;
        let (cols, w, h) = (30u16, (cell.w * 30.0).ceil() as u32, cell.h.ceil() as u32);
        let Ok(mut r) = Renderer::new_offscreen(w, h, fonts) else {
            println!("SKIP: no GPU");
            return;
        };
        let theme = crate::theme::builtin().into_iter().next().unwrap();
        let mut pal = lb_term::palette::Palette::from_theme(&theme);
        pal.fg = [255, 255, 255];
        pal.bg = [0, 0, 0];
        let mut v = PaneView::new("local", "p1", cols, 1, pal);
        v.rect = Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        };
        v.term.lock().feed(format!("\x1b[?25l{text}").as_bytes());
        v.build(&mut r.glyphs, &style(), false, false, &[]);
        let mut list: Vec<&mut Batch> = vec![&mut v.batch];
        r.render(BG, &mut list);
        let px = r.read_pixels().expect("pixels");
        shots.push(Shot {
            w,
            h,
            px,
            cw: cell.w,
            ch: cell.h,
        });
    }
    save_strip("dejavu", &shots.iter().collect::<Vec<_>>());
    assert!(shots.iter().all(|s| s.ink(0, s.w) > 200));
}

/// Cost of the bidi and complex-script checks on Latin/CJK text (release, offscreen):
/// `cargo test --release -p lb_gui --bin ladybird perf_bidi_row_overhead -- --ignored --nocapture`.
/// Builds a full 1920x1200 screen of the perfbench corpus (no RTL) with text.bidi implicit and
/// off, times the per-row scans alone, then a screen where every row has Hebrew and Arabic.
#[test]
#[ignore]
fn perf_bidi_row_overhead() {
    use std::time::Instant;
    let corpus = std::fs::read(crate::perfbench::corpus_path()).unwrap_or_default();
    if corpus.len() < 4 << 20 {
        println!("SKIP: no perfbench corpus");
        return;
    }
    let fonts = Fonts::new("Menlo", 26.0, None);
    let cell = fonts.cell;
    let Ok(mut r) = Renderer::new_offscreen(1920, 1200, fonts) else {
        println!("SKIP: no GPU");
        return;
    };
    let theme = crate::theme::builtin().into_iter().next().unwrap();
    let pal = lb_term::palette::Palette::from_theme(&theme);
    let (cols, rows) = ((1920.0 / cell.w) as u16, (1200.0 / cell.h) as u16);
    let st = style();
    let mut screen = |text: &[u8], bidi: bool, n: usize| -> (f64, PaneView) {
        let mut v = PaneView::new("local", "p1", cols, rows, pal.clone());
        v.rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1200.0,
        };
        v.set_bidi(bidi);
        v.term.lock().feed(text);
        v.build(&mut r.glyphs, &st, false, false, &[]);
        let t0 = Instant::now();
        for _ in 0..n {
            v.invalidate();
            v.build(&mut r.glyphs, &st, false, false, &[]);
        }
        (t0.elapsed().as_secs_f64() * 1e3 / n as f64, v)
    };
    let latin = &corpus[..4 << 20];
    let n = 300;
    let mut on = Vec::new();
    let mut off = Vec::new();
    for _ in 0..3 {
        on.push(screen(latin, true, n).0);
        off.push(screen(latin, false, n).0);
    }
    let (_, v) = screen(latin, true, 1);
    let t = v.term.lock();
    let mode = t.bidi_mode();
    let reordered = (0..rows as usize)
        .filter(|&i| t.row_layout(i).is_some())
        .count();
    let t0 = Instant::now();
    let mut hits = 0;
    for _ in 0..n {
        for i in 0..rows as usize {
            let raw = t.row_cells(i);
            hits += usize::from(lb_term::bidi::row_needs_bidi(raw, &mode));
            hits += usize::from(crate::term::shape_row::row_has_complex(raw));
        }
    }
    let scan = t0.elapsed().as_secs_f64() * 1e3 / n as f64;
    drop(t);
    let mut rtl = Vec::new();
    for i in 0..rows {
        rtl.extend_from_slice(
            format!(
                "{i:3} build \u{5e9}\u{5dc}\u{5d5}\u{5dd} 123 \u{645}\u{631}\u{62d}\u{628}\u{627} \u{644}\u{627} ok (x) \u{5e2}\u{5d5}\u{5dc}\u{5dd}\r\n"
            )
            .as_bytes(),
        );
    }
    let (rtl_ms, _) = screen(&rtl, true, 100);
    let (rtl_off_ms, _) = screen(&rtl, false, 100);
    let min = |v: &[f64]| v.iter().cloned().fold(f64::MAX, f64::min);
    println!("grid {cols}x{rows}; Latin/CJK screen: rows reordered {reordered}, scan hits {hits}");
    println!(
        "latin full build ms: implicit {:.3} (runs {on:.3?}) | off {:.3} (runs {off:.3?})",
        min(&on),
        min(&off)
    );
    println!("latin per-row scans (row_needs_bidi + row_has_complex), whole screen: {scan:.4} ms");
    println!("rtl screen full build ms: implicit {rtl_ms:.3} | off {rtl_off_ms:.3}");
    assert_eq!(reordered, 0);
}
