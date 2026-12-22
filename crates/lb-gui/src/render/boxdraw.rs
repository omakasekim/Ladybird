//! Procedural, pixel-perfect rasterization of box-drawing, block-element,
//! braille, and Powerline glyphs into 8-bit coverage masks.
//!
//! Straight strokes are hard-edged (0 or 255) and aligned to exact integer
//! positions so adjacent terminal cells join seamlessly without gaps.
//! Curved shapes and diagonals use 4x4 supersampled anti-aliasing.

/// Arm weights for box-drawing characters:
/// `0` = none, `1` = light, `2` = heavy, `3` = double.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Arms {
    left: u8,
    right: u8,
    up: u8,
    down: u8,
}

impl Arms {
    const fn new(left: u8, right: u8, up: u8, down: u8) -> Self {
        Self {
            left,
            right,
            up,
            down,
        }
    }
}

/// Stroke intervals along a single cell axis (`0..dim`).
#[derive(Clone, Copy, Debug)]
struct Axis {
    dim: u32,
    light: (u32, u32),
    heavy: (u32, u32),
    double: ((u32, u32), (u32, u32)),
}

impl Axis {
    fn new(dim: u32, line: u32) -> Self {
        let base = line.max(1);
        let light_t = base.min(dim);
        let l0 = (dim - light_t) / 2;
        let light = (l0, l0 + light_t);

        let heavy_t = base.saturating_mul(2).max(base.saturating_add(1)).min(dim);
        let h0 = (dim - heavy_t) / 2;
        let heavy = (h0, h0 + heavy_t);

        let double = if dim >= base.saturating_mul(3) {
            let d0_start = l0 - base;
            let d1_start = l0 + light_t;
            ((d0_start, d0_start + base), (d1_start, d1_start + base))
        } else if dim >= 3 {
            let stroke = (dim / 3).max(1);
            let total = stroke.saturating_mul(2).saturating_add(1);
            let gap = dim.saturating_sub(stroke.saturating_mul(2)).max(1);
            let span = stroke.saturating_mul(2).saturating_add(gap).min(dim);
            let s0 = (dim - span.max(total).min(dim)) / 2;
            let s1 = dim - s0 - stroke;
            ((s0, s0 + stroke), (s1, s1 + stroke))
        } else {
            ((0, dim), (0, dim))
        };

        Self {
            dim,
            light,
            heavy,
            double,
        }
    }

    fn band(self, weight: u8) -> (u32, u32) {
        if weight >= 2 { self.heavy } else { self.light }
    }
}

/// True if `rasterize` handles this char.
pub fn handles(c: char) -> bool {
    matches!(
        c,
        '\u{2500}'..='\u{257F}'
            | '\u{2580}'..='\u{259F}'
            | '\u{2800}'..='\u{28FF}'
            | '\u{E0B0}'..='\u{E0BF}'
    )
}

/// Coverage mask for `c` drawn into a cell of `w` x `h` pixels, row-major, top row first,
/// exactly `w * h` bytes, `0` = empty, `255` = full.
/// `line` is the light stroke thickness in pixels (>= 1); heavy is about `2 * line` (at least `line + 1`).
/// Returns `None` if `c` is not handled. Must never panic for any `w, h >= 1` and `line >= 1`.
pub fn rasterize(c: char, w: u32, h: u32, line: u32) -> Option<Vec<u8>> {
    if !handles(c) {
        return None;
    }

    let len = (w as usize).saturating_mul(h as usize);
    let mut buf = vec![0u8; len];
    if w == 0 || h == 0 {
        return Some(buf);
    }

    let line = line.max(1);
    match c {
        '\u{2500}'..='\u{257F}' => rasterize_box_drawing(&mut buf, w, h, line, c),
        '\u{2580}'..='\u{259F}' => rasterize_block_element(&mut buf, w, h, c),
        '\u{2800}'..='\u{28FF}' => rasterize_braille(&mut buf, w, h, c),
        '\u{E0B0}'..='\u{E0BF}' => rasterize_powerline(&mut buf, w, h, line, c),
        _ => return None,
    }

    Some(buf)
}

struct Canvas<'a> {
    buf: &'a mut [u8],
    w: u32,
    h: u32,
}

impl<'a> Canvas<'a> {
    fn new(buf: &'a mut [u8], w: u32, h: u32) -> Self {
        Self { buf, w, h }
    }

    fn fill_rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, val: u8) {
        let xs = x0.min(self.w);
        let xe = x1.min(self.w);
        let ys = y0.min(self.h);
        let ye = y1.min(self.h);
        let w = self.w as usize;
        for y in ys..ye {
            let row = y as usize * w;
            for x in xs..xe {
                let idx = row + x as usize;
                if let Some(px) = self.buf.get_mut(idx) {
                    *px = (*px).max(val);
                }
            }
        }
    }

    fn fill_all(&mut self, val: u8) {
        self.buf.fill(val);
    }

    fn supersample<F>(&mut self, mut inside: F)
    where
        F: FnMut(f32, f32) -> bool,
    {
        const SS: u32 = 4;
        const INV_SS: f32 = 1.0 / SS as f32;
        const SAMPLES: u32 = SS * SS;
        let w = self.w as usize;
        for y in 0..self.h {
            let row = y as usize * w;
            for x in 0..self.w {
                let mut hits = 0u32;
                for sy in 0..SS {
                    let py = y as f32 + (sy as f32 + 0.5) * INV_SS;
                    for sx in 0..SS {
                        let px = x as f32 + (sx as f32 + 0.5) * INV_SS;
                        if inside(px, py) {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    let cov = ((hits * 255 + SAMPLES / 2) / SAMPLES).min(255) as u8;
                    if let Some(px) = self.buf.get_mut(row + x as usize) {
                        *px = (*px).max(cov);
                    }
                }
            }
        }
    }
}

/// Arms table for box-drawing characters (U+2500..=U+257F).
/// Returns `None` for dashed, rounded, and diagonal special cases.
fn box_arms(c: char) -> Option<Arms> {
    let arms = match c {
        // Basic horizontal / vertical
        '\u{2500}' => Arms::new(1, 1, 0, 0), // ─
        '\u{2501}' => Arms::new(2, 2, 0, 0), // ━
        '\u{2502}' => Arms::new(0, 0, 1, 1), // │
        '\u{2503}' => Arms::new(0, 0, 2, 2), // ┃
        // Corners (U+250C..=U+251B)
        '\u{250C}' => Arms::new(0, 1, 0, 1), // ┌
        '\u{250D}' => Arms::new(0, 2, 0, 1), // ┍
        '\u{250E}' => Arms::new(0, 1, 0, 2), // ┎
        '\u{250F}' => Arms::new(0, 2, 0, 2), // ┏
        '\u{2510}' => Arms::new(1, 0, 0, 1), // ┐
        '\u{2511}' => Arms::new(2, 0, 0, 1), // ┑
        '\u{2512}' => Arms::new(1, 0, 0, 2), // ┒
        '\u{2513}' => Arms::new(2, 0, 0, 2), // ┓
        '\u{2514}' => Arms::new(0, 1, 1, 0), // └
        '\u{2515}' => Arms::new(0, 2, 1, 0), // ┕
        '\u{2516}' => Arms::new(0, 1, 2, 0), // ┖
        '\u{2517}' => Arms::new(0, 2, 2, 0), // ┗
        '\u{2518}' => Arms::new(1, 0, 1, 0), // ┘
        '\u{2519}' => Arms::new(2, 0, 1, 0), // ┙
        '\u{251A}' => Arms::new(1, 0, 2, 0), // ┚
        '\u{251B}' => Arms::new(2, 0, 2, 0), // ┛
        // Left tees (U+251C..=U+2523)
        '\u{251C}' => Arms::new(0, 1, 1, 1), // ├
        '\u{251D}' => Arms::new(0, 2, 1, 1), // ┝
        '\u{251E}' => Arms::new(0, 1, 2, 1), // ┞
        '\u{251F}' => Arms::new(0, 1, 1, 2), // ┟
        '\u{2520}' => Arms::new(0, 1, 2, 2), // ┠
        '\u{2521}' => Arms::new(0, 2, 2, 1), // ┡
        '\u{2522}' => Arms::new(0, 2, 1, 2), // ┢
        '\u{2523}' => Arms::new(0, 2, 2, 2), // ┣
        // Right tees (U+2524..=U+252B)
        '\u{2524}' => Arms::new(1, 0, 1, 1), // ┤
        '\u{2525}' => Arms::new(2, 0, 1, 1), // ┥
        '\u{2526}' => Arms::new(1, 0, 2, 1), // ┦
        '\u{2527}' => Arms::new(1, 0, 1, 2), // ┧
        '\u{2528}' => Arms::new(1, 0, 2, 2), // ┨
        '\u{2529}' => Arms::new(2, 0, 2, 1), // ┩
        '\u{252A}' => Arms::new(2, 0, 1, 2), // ┪
        '\u{252B}' => Arms::new(2, 0, 2, 2), // ┫
        // Top tees (U+252C..=U+2533)
        '\u{252C}' => Arms::new(1, 1, 0, 1), // ┬
        '\u{252D}' => Arms::new(2, 1, 0, 1), // ┭
        '\u{252E}' => Arms::new(1, 2, 0, 1), // ┮
        '\u{252F}' => Arms::new(2, 2, 0, 1), // ┯
        '\u{2530}' => Arms::new(1, 1, 0, 2), // ┰
        '\u{2531}' => Arms::new(2, 1, 0, 2), // ┱
        '\u{2532}' => Arms::new(1, 2, 0, 2), // ┲
        '\u{2533}' => Arms::new(2, 2, 0, 2), // ┳
        // Bottom tees (U+2534..=U+253B)
        '\u{2534}' => Arms::new(1, 1, 1, 0), // ┴
        '\u{2535}' => Arms::new(2, 1, 1, 0), // ┵
        '\u{2536}' => Arms::new(1, 2, 1, 0), // ┶
        '\u{2537}' => Arms::new(2, 2, 1, 0), // ┷
        '\u{2538}' => Arms::new(1, 1, 2, 0), // ┸
        '\u{2539}' => Arms::new(2, 1, 2, 0), // ┹
        '\u{253A}' => Arms::new(1, 2, 2, 0), // ┺
        '\u{253B}' => Arms::new(2, 2, 2, 0), // ┻
        // Crosses (U+253C..=U+254B)
        '\u{253C}' => Arms::new(1, 1, 1, 1), // ┼
        '\u{253D}' => Arms::new(2, 1, 1, 1), // ┽
        '\u{253E}' => Arms::new(1, 2, 1, 1), // ┾
        '\u{253F}' => Arms::new(2, 2, 1, 1), // ┿
        '\u{2540}' => Arms::new(1, 1, 2, 1), // ╀
        '\u{2541}' => Arms::new(1, 1, 1, 2), // ╁
        '\u{2542}' => Arms::new(1, 1, 2, 2), // ╂
        '\u{2543}' => Arms::new(2, 1, 2, 1), // ╃
        '\u{2544}' => Arms::new(1, 2, 2, 1), // ╄
        '\u{2545}' => Arms::new(2, 1, 1, 2), // ╅
        '\u{2546}' => Arms::new(1, 2, 1, 2), // ╆
        '\u{2547}' => Arms::new(2, 2, 2, 1), // ╇
        '\u{2548}' => Arms::new(2, 2, 1, 2), // ╈
        '\u{2549}' => Arms::new(2, 1, 2, 2), // ╉
        '\u{254A}' => Arms::new(1, 2, 2, 2), // ╊
        '\u{254B}' => Arms::new(2, 2, 2, 2), // ╋
        // Double and mixed single/double (U+2550..=U+256C)
        '\u{2550}' => Arms::new(3, 3, 0, 0), // ═
        '\u{2551}' => Arms::new(0, 0, 3, 3), // ║
        '\u{2552}' => Arms::new(0, 3, 0, 1), // ╒
        '\u{2553}' => Arms::new(0, 1, 0, 3), // ╓
        '\u{2554}' => Arms::new(0, 3, 0, 3), // ╔
        '\u{2555}' => Arms::new(3, 0, 0, 1), // ╕
        '\u{2556}' => Arms::new(1, 0, 0, 3), // ╖
        '\u{2557}' => Arms::new(3, 0, 0, 3), // ╗
        '\u{2558}' => Arms::new(0, 3, 1, 0), // ╘
        '\u{2559}' => Arms::new(0, 1, 3, 0), // ╙
        '\u{255A}' => Arms::new(0, 3, 3, 0), // ╚
        '\u{255B}' => Arms::new(3, 0, 1, 0), // ╛
        '\u{255C}' => Arms::new(1, 0, 3, 0), // ╜
        '\u{255D}' => Arms::new(3, 0, 3, 0), // ╝
        '\u{255E}' => Arms::new(0, 3, 1, 1), // ╞
        '\u{255F}' => Arms::new(0, 1, 3, 3), // ╟
        '\u{2560}' => Arms::new(0, 3, 3, 3), // ╠
        '\u{2561}' => Arms::new(3, 0, 1, 1), // ╡
        '\u{2562}' => Arms::new(1, 0, 3, 3), // ╢
        '\u{2563}' => Arms::new(3, 0, 3, 3), // ╣
        '\u{2564}' => Arms::new(3, 3, 0, 1), // ╤
        '\u{2565}' => Arms::new(1, 1, 0, 3), // ╥
        '\u{2566}' => Arms::new(3, 3, 0, 3), // ╦
        '\u{2567}' => Arms::new(3, 3, 1, 0), // ╧
        '\u{2568}' => Arms::new(1, 1, 3, 0), // ╨
        '\u{2569}' => Arms::new(3, 3, 3, 0), // ╩
        '\u{256A}' => Arms::new(3, 3, 1, 1), // ╪
        '\u{256B}' => Arms::new(1, 1, 3, 3), // ╫
        '\u{256C}' => Arms::new(3, 3, 3, 3), // ╬
        // Half lines and mixed light/heavy straights (U+2574..=U+257F)
        '\u{2574}' => Arms::new(1, 0, 0, 0), // ╴
        '\u{2575}' => Arms::new(0, 0, 1, 0), // ╵
        '\u{2576}' => Arms::new(0, 1, 0, 0), // ╶
        '\u{2577}' => Arms::new(0, 0, 0, 1), // ╷
        '\u{2578}' => Arms::new(2, 0, 0, 0), // ╸
        '\u{2579}' => Arms::new(0, 0, 2, 0), // ╹
        '\u{257A}' => Arms::new(0, 2, 0, 0), // ╺
        '\u{257B}' => Arms::new(0, 0, 0, 2), // ╻
        '\u{257C}' => Arms::new(1, 2, 0, 0), // ╼
        '\u{257D}' => Arms::new(0, 0, 1, 2), // ╽
        '\u{257E}' => Arms::new(2, 1, 0, 0), // ╾
        '\u{257F}' => Arms::new(0, 0, 2, 1), // ╿
        _ => return None,
    };
    Some(arms)
}

fn rasterize_box_drawing(buf: &mut [u8], w: u32, h: u32, line: u32, c: char) {
    let mut canvas = Canvas::new(buf, w, h);
    let ax = Axis::new(w, line);
    let ay = Axis::new(h, line);

    if let Some(arms) = box_arms(c) {
        if arms.left == 3 || arms.right == 3 || arms.up == 3 || arms.down == 3 {
            draw_double_arms(&mut canvas, ax, ay, arms);
        } else {
            draw_single_arms(&mut canvas, ax, ay, arms);
        }
        return;
    }

    match c {
        // Triple dash
        '\u{2504}' => draw_dashed_h(&mut canvas, ay.light, 3),
        '\u{2505}' => draw_dashed_h(&mut canvas, ay.heavy, 3),
        '\u{2506}' => draw_dashed_v(&mut canvas, ax.light, 3),
        '\u{2507}' => draw_dashed_v(&mut canvas, ax.heavy, 3),
        // Quadruple dash
        '\u{2508}' => draw_dashed_h(&mut canvas, ay.light, 4),
        '\u{2509}' => draw_dashed_h(&mut canvas, ay.heavy, 4),
        '\u{250A}' => draw_dashed_v(&mut canvas, ax.light, 4),
        '\u{250B}' => draw_dashed_v(&mut canvas, ax.heavy, 4),
        // Double dash
        '\u{254C}' => draw_dashed_h(&mut canvas, ay.light, 2),
        '\u{254D}' => draw_dashed_h(&mut canvas, ay.heavy, 2),
        '\u{254E}' => draw_dashed_v(&mut canvas, ax.light, 2),
        '\u{254F}' => draw_dashed_v(&mut canvas, ax.heavy, 2),
        // Rounded corners
        '\u{256D}' => draw_rounded_corner(&mut canvas, ax, ay, true, true), // ╭ down-right
        '\u{256E}' => draw_rounded_corner(&mut canvas, ax, ay, false, true), // ╮ down-left
        '\u{256F}' => draw_rounded_corner(&mut canvas, ax, ay, false, false), // ╯ up-left
        '\u{2570}' => draw_rounded_corner(&mut canvas, ax, ay, true, false), // ╰ up-right
        // Diagonals
        '\u{2571}' => draw_diagonal(&mut canvas, line, true, false), // ╱
        '\u{2572}' => draw_diagonal(&mut canvas, line, false, true), // ╲
        '\u{2573}' => draw_diagonal(&mut canvas, line, true, true),  // ╳
        _ => {}
    }
}

fn draw_single_arms(canvas: &mut Canvas<'_>, ax: Axis, ay: Axis, arms: Arms) {
    let horiz_max = arms.left.max(arms.right);
    let vert_max = arms.up.max(arms.down);

    if vert_max == 0 {
        if arms.left > 0 && arms.right > 0 {
            let mid = ax.dim / 2;
            let (ly0, ly1) = ay.band(arms.left);
            let (ry0, ry1) = ay.band(arms.right);
            canvas.fill_rect(0, ly0, mid, ly1, 255);
            canvas.fill_rect(mid, ry0, ax.dim, ry1, 255);
        } else if arms.left > 0 {
            let (_, x1) = ax.band(arms.left);
            let (y0, y1) = ay.band(arms.left);
            canvas.fill_rect(0, y0, x1, y1, 255);
        } else if arms.right > 0 {
            let (x0, _) = ax.band(arms.right);
            let (y0, y1) = ay.band(arms.right);
            canvas.fill_rect(x0, y0, ax.dim, y1, 255);
        }
        return;
    }

    if horiz_max == 0 {
        if arms.up > 0 && arms.down > 0 {
            let mid = ay.dim / 2;
            let (ux0, ux1) = ax.band(arms.up);
            let (dx0, dx1) = ax.band(arms.down);
            canvas.fill_rect(ux0, 0, ux1, mid, 255);
            canvas.fill_rect(dx0, mid, dx1, ay.dim, 255);
        } else if arms.up > 0 {
            let (x0, x1) = ax.band(arms.up);
            let (_, y1) = ay.band(arms.up);
            canvas.fill_rect(x0, 0, x1, y1, 255);
        } else if arms.down > 0 {
            let (x0, x1) = ax.band(arms.down);
            let (y0, _) = ay.band(arms.down);
            canvas.fill_rect(x0, y0, x1, ay.dim, 255);
        }
        return;
    }

    let (cx0, cx1) = ax.band(vert_max);
    let (cy0, cy1) = ay.band(horiz_max);

    if arms.left > 0 {
        let (y0, y1) = ay.band(arms.left);
        canvas.fill_rect(0, y0, cx1, y1, 255);
    }
    if arms.right > 0 {
        let (y0, y1) = ay.band(arms.right);
        canvas.fill_rect(cx0, y0, ax.dim, y1, 255);
    }
    if arms.up > 0 {
        let (x0, x1) = ax.band(arms.up);
        canvas.fill_rect(x0, 0, x1, cy1, 255);
    }
    if arms.down > 0 {
        let (x0, x1) = ax.band(arms.down);
        canvas.fill_rect(x0, cy0, x1, ay.dim, 255);
    }
}

fn draw_double_arms(canvas: &mut Canvas<'_>, ax: Axis, ay: Axis, arms: Arms) {
    let ((xd0s, xd0e), (xd1s, xd1e)) = ax.double;
    let ((yd0s, yd0e), (yd1s, yd1e)) = ay.double;
    let (xl0, xl1) = ax.light;
    let (yl0, yl1) = ay.light;

    let d_h = arms.left == 3 || arms.right == 3;
    let d_v = arms.up == 3 || arms.down == 3;

    if d_h && d_v {
        if arms.left == 3 {
            let end_top = if arms.up == 3 { xd0e } else { xd1e };
            let end_bot = if arms.down == 3 { xd0e } else { xd1e };
            canvas.fill_rect(0, yd0s, end_top, yd0e, 255);
            canvas.fill_rect(0, yd1s, end_bot, yd1e, 255);
        }
        if arms.right == 3 {
            let start_top = if arms.up == 3 { xd1s } else { xd0s };
            let start_bot = if arms.down == 3 { xd1s } else { xd0s };
            canvas.fill_rect(start_top, yd0s, ax.dim, yd0e, 255);
            canvas.fill_rect(start_bot, yd1s, ax.dim, yd1e, 255);
        }
        if arms.up == 3 {
            let end_left = if arms.left == 3 { yd0e } else { yd1e };
            let end_right = if arms.right == 3 { yd0e } else { yd1e };
            canvas.fill_rect(xd0s, 0, xd0e, end_left, 255);
            canvas.fill_rect(xd1s, 0, xd1e, end_right, 255);
        }
        if arms.down == 3 {
            let start_left = if arms.left == 3 { yd1s } else { yd0s };
            let start_right = if arms.right == 3 { yd1s } else { yd0s };
            canvas.fill_rect(xd0s, start_left, xd0e, ay.dim, 255);
            canvas.fill_rect(xd1s, start_right, xd1e, ay.dim, 255);
        }
        return;
    }

    if d_h {
        let has_v = arms.up == 1 || arms.down == 1;
        let (lx_end, rx_start) = if has_v { (xl1, xl0) } else { (ax.dim, 0) };
        if arms.left == 3 {
            canvas.fill_rect(0, yd0s, lx_end, yd0e, 255);
            canvas.fill_rect(0, yd1s, lx_end, yd1e, 255);
        }
        if arms.right == 3 {
            canvas.fill_rect(rx_start, yd0s, ax.dim, yd0e, 255);
            canvas.fill_rect(rx_start, yd1s, ax.dim, yd1e, 255);
        }
        if arms.up == 1 && arms.down == 1 {
            canvas.fill_rect(xl0, 0, xl1, ay.dim, 255);
        } else if arms.up == 1 {
            canvas.fill_rect(xl0, 0, xl1, yd1e, 255);
        } else if arms.down == 1 {
            canvas.fill_rect(xl0, yd0s, xl1, ay.dim, 255);
        }
    } else {
        let has_h = arms.left == 1 || arms.right == 1;
        let (uy_end, dy_start) = if has_h { (yl1, yl0) } else { (ay.dim, 0) };
        if arms.up == 3 {
            canvas.fill_rect(xd0s, 0, xd0e, uy_end, 255);
            canvas.fill_rect(xd1s, 0, xd1e, uy_end, 255);
        }
        if arms.down == 3 {
            canvas.fill_rect(xd0s, dy_start, xd0e, ay.dim, 255);
            canvas.fill_rect(xd1s, dy_start, xd1e, ay.dim, 255);
        }
        if arms.left == 1 && arms.right == 1 {
            canvas.fill_rect(0, yl0, ax.dim, yl1, 255);
        } else if arms.left == 1 {
            canvas.fill_rect(0, yl0, xd1e, yl1, 255);
        } else if arms.right == 1 {
            canvas.fill_rect(xd0s, yl0, ax.dim, yl1, 255);
        }
    }
}

fn draw_dashed_h(canvas: &mut Canvas<'_>, (y0, y1): (u32, u32), count: u32) {
    let len = canvas.w;
    for i in 0..count {
        let (s, e) = dash_span(len, count, i);
        canvas.fill_rect(s, y0, e, y1, 255);
    }
}

fn draw_dashed_v(canvas: &mut Canvas<'_>, (x0, x1): (u32, u32), count: u32) {
    let len = canvas.h;
    for i in 0..count {
        let (s, e) = dash_span(len, count, i);
        canvas.fill_rect(x0, s, x1, e, 255);
    }
}

fn dash_span(len: u32, count: u32, idx: u32) -> (u32, u32) {
    let p0 = idx * len / count;
    let p1 = (idx + 1) * len / count;
    let seg = p1 - p0;
    if seg <= 1 {
        return (p0, p1);
    }
    let gap = ((seg + 1) / 3).max(1);
    let left_pad = gap / 2;
    let right_pad = gap - left_pad;
    (p0 + left_pad, p1 - right_pad)
}

fn draw_rounded_corner(canvas: &mut Canvas<'_>, ax: Axis, ay: Axis, go_right: bool, go_down: bool) {
    let (x0, x1) = ax.light;
    let (y0, y1) = ay.light;
    let line_x = (x1 - x0) as f32;
    let line_y = (y1 - y0) as f32;
    let half = line_x.min(line_y) * 0.5;
    let cx = x0 as f32 + line_x * 0.5;
    let cy = y0 as f32 + line_y * 0.5;
    let w = canvas.w as f32;
    let h = canvas.h as f32;

    // Symmetrical radius across all four rounded corners while keeping
    // the straight tangent joins strictly inside the cell bounds.
    let r = cx.min(w - cx).min(cy).min(h - cy);
    let acx = if go_right { cx + r } else { cx - r };
    let acy = if go_down { cy + r } else { cy - r };

    let x0f = x0 as f32;
    let x1f = x1 as f32;
    let y0f = y0 as f32;
    let y1f = y1 as f32;

    canvas.supersample(|px, py| {
        let on_h_straight = py >= y0f && py < y1f && if go_right { px >= acx } else { px <= acx };
        if on_h_straight {
            return true;
        }
        let on_v_straight = px >= x0f && px < x1f && if go_down { py >= acy } else { py <= acy };
        if on_v_straight {
            return true;
        }
        let in_quad = (if go_right { px <= acx } else { px >= acx })
            && (if go_down { py <= acy } else { py >= acy });
        if !in_quad {
            return false;
        }
        let dist = (px - acx).hypot(py - acy);
        (dist - r).abs() <= half
    });
}

fn draw_diagonal(canvas: &mut Canvas<'_>, line: u32, slash: bool, backslash: bool) {
    let w = canvas.w as f32;
    let h = canvas.h as f32;
    let norm = w.hypot(h);
    let half = (line as f32) * 0.5;
    canvas.supersample(|px, py| {
        let hit_slash = slash && (w * py + h * px - w * h).abs() / norm <= half;
        let hit_back = backslash && (h * px - w * py).abs() / norm <= half;
        hit_slash || hit_back
    });
}

fn eighth(dim: u32, k: u32) -> u32 {
    (dim.saturating_mul(k) + 4) / 8
}

fn rasterize_block_element(buf: &mut [u8], w: u32, h: u32, c: char) {
    let mut canvas = Canvas::new(buf, w, h);
    let mx = eighth(w, 4);
    let my = eighth(h, 4);

    match c {
        // Upper half ▀
        '\u{2580}' => canvas.fill_rect(0, 0, w, my, 255),
        // Lower 1/8..=8/8 (▁..█)
        '\u{2581}'..='\u{2588}' => {
            let k = c as u32 - 0x2580; // 1..=8
            if k == 8 {
                canvas.fill_all(255);
            } else {
                let mut y0 = eighth(h, 8 - k);
                if k == 1 {
                    y0 = y0.min(h.saturating_sub(1));
                }
                canvas.fill_rect(0, y0, w, h, 255);
            }
        }
        // Left 7/8..=1/8 (▉..▏)
        '\u{2589}'..='\u{258F}' => {
            let k = 0x2590 - c as u32; // 7 down to 1
            let mut x1 = eighth(w, k);
            if k == 1 {
                x1 = x1.max(1).min(w);
            }
            canvas.fill_rect(0, 0, x1, h, 255);
        }
        // Right half ▐
        '\u{2590}' => canvas.fill_rect(mx, 0, w, h, 255),
        // Shades ░▒▓ (25% / 50% / 75%)
        '\u{2591}' => canvas.fill_all(64),
        '\u{2592}' => canvas.fill_all(128),
        '\u{2593}' => canvas.fill_all(191),
        // Upper 1/8 ▔
        '\u{2594}' => {
            let y1 = eighth(h, 1).max(1).min(h);
            canvas.fill_rect(0, 0, w, y1, 255);
        }
        // Right 1/8 ▕
        '\u{2595}' => {
            let x0 = eighth(w, 7).min(w.saturating_sub(1));
            canvas.fill_rect(x0, 0, w, h, 255);
        }
        // Quadrants (▖..▟)
        '\u{2596}'..='\u{259F}' => {
            let (tl, tr, bl, br) = match c {
                '\u{2596}' => (false, false, true, false), // ▖
                '\u{2597}' => (false, false, false, true), // ▗
                '\u{2598}' => (true, false, false, false), // ▘
                '\u{2599}' => (true, false, true, true),   // ▙
                '\u{259A}' => (true, false, false, true),  // ▚
                '\u{259B}' => (true, true, true, false),   // ▛
                '\u{259C}' => (true, true, false, true),   // ▜
                '\u{259D}' => (false, true, false, false), // ▝
                '\u{259E}' => (false, true, true, false),  // ▞
                '\u{259F}' => (false, true, true, true),   // ▟
                _ => (false, false, false, false),
            };
            if tl {
                canvas.fill_rect(0, 0, mx, my, 255);
            }
            if tr {
                canvas.fill_rect(mx, 0, w, my, 255);
            }
            if bl {
                canvas.fill_rect(0, my, mx, h, 255);
            }
            if br {
                canvas.fill_rect(mx, my, w, h, 255);
            }
        }
        _ => {}
    }
}

fn rasterize_braille(buf: &mut [u8], w: u32, h: u32, c: char) {
    let bits = (c as u32) - 0x2800;
    if bits == 0 {
        return;
    }

    // Standard ISO 11548-1 / Unicode braille dot positions: (col, row, bit)
    const DOTS: [(usize, usize, u32); 8] = [
        (0, 0, 0x01),
        (0, 1, 0x02),
        (0, 2, 0x04),
        (1, 0, 0x08),
        (1, 1, 0x10),
        (1, 2, 0x20),
        (0, 3, 0x40),
        (1, 3, 0x80),
    ];

    let wf = w as f32;
    let hf = h as f32;
    let radius = (wf * 0.25).min(hf * 0.125) * 0.50;
    let r2 = radius * radius;
    let mut canvas = Canvas::new(buf, w, h);

    canvas.supersample(|px, py| {
        for &(col, row, mask) in &DOTS {
            if bits & mask == 0 {
                continue;
            }
            let cx = (col as f32 + 0.5) * (wf * 0.5);
            let cy = (row as f32 + 0.5) * (hf * 0.25);
            let dx = px - cx;
            let dy = py - cy;
            if dx * dx + dy * dy <= r2 {
                return true;
            }
        }
        false
    });
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let denom = abx * abx + aby * aby;
    if denom <= 1e-6 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / denom).clamp(0.0, 1.0);
    let qx = ax + t * abx;
    let qy = ay + t * aby;
    (px - qx).hypot(py - qy)
}

fn ellipse_outline_dist(px: f32, py: f32, ecx: f32, ecy: f32, rx: f32, ry: f32) -> f32 {
    let nx = (px - ecx) / rx;
    let ny = (py - ecy) / ry;
    let r_norm = nx.hypot(ny);
    if r_norm <= 1e-6 {
        return rx.min(ry);
    }
    let grad = (nx / rx).hypot(ny / ry);
    if grad <= 1e-6 {
        return rx.min(ry);
    }
    (r_norm - 1.0).abs() * r_norm / grad
}

fn rasterize_powerline(buf: &mut [u8], w: u32, h: u32, line: u32, c: char) {
    let mut canvas = Canvas::new(buf, w, h);
    let wf = w as f32;
    let hf = h as f32;
    let hh = hf * 0.5;
    let half = (line as f32) * 0.5;
    let norm = wf.hypot(hf);

    match c {
        // Solid right-pointing triangle
        '\u{E0B0}' => {
            canvas.supersample(|px, py| {
                let t = (1.0 - (py - hh).abs() / hh).max(0.0);
                let edge = if w >= 2 { 1.0 + (wf - 1.0) * t } else { wf * t };
                px <= edge
            });
        }
        // Thin right-pointing chevron
        '\u{E0B1}' => {
            let tip_x = (wf - half).max(0.0);
            canvas.supersample(|px, py| {
                let d1 = dist_to_segment(px, py, 0.0, 0.0, tip_x, hh);
                let d2 = dist_to_segment(px, py, 0.0, hf, tip_x, hh);
                d1.min(d2) <= half
            });
        }
        // Solid left-pointing triangle
        '\u{E0B2}' => {
            canvas.supersample(|px, py| {
                let t = (1.0 - (py - hh).abs() / hh).max(0.0);
                let edge = if w >= 2 {
                    (wf - 1.0) * (1.0 - t)
                } else {
                    wf * (1.0 - t)
                };
                px >= edge
            });
        }
        // Thin left-pointing chevron
        '\u{E0B3}' => {
            let tip_x = half.min(wf);
            canvas.supersample(|px, py| {
                let d1 = dist_to_segment(px, py, wf, 0.0, tip_x, hh);
                let d2 = dist_to_segment(px, py, wf, hf, tip_x, hh);
                d1.min(d2) <= half
            });
        }
        // Solid right half-circle (semi-ellipse filling cell height)
        '\u{E0B4}' => {
            canvas.supersample(|px, py| {
                let nx = px / wf;
                let ny = (py - hh) / hh;
                nx * nx + ny * ny <= 1.0
            });
        }
        // Thin right half-circle
        '\u{E0B5}' => {
            let rx = (wf - half).max(0.5);
            let ry = (hh - half).max(0.5);
            canvas.supersample(|px, py| ellipse_outline_dist(px, py, 0.0, hh, rx, ry) <= half);
        }
        // Solid left half-circle (semi-ellipse filling cell height)
        '\u{E0B6}' => {
            canvas.supersample(|px, py| {
                let nx = (px - wf) / wf;
                let ny = (py - hh) / hh;
                nx * nx + ny * ny <= 1.0
            });
        }
        // Thin left half-circle
        '\u{E0B7}' => {
            let rx = (wf - half).max(0.5);
            let ry = (hh - half).max(0.5);
            canvas.supersample(|px, py| ellipse_outline_dist(px, py, wf, hh, rx, ry) <= half);
        }
        // Solid lower-left triangle (BL)
        '\u{E0B8}' => {
            canvas.supersample(|px, py| py * wf >= px * hf);
        }
        // Backslash separator (matches E0B8 / E0BE)
        '\u{E0B9}' | '\u{E0BF}' => {
            canvas.supersample(|px, py| (hf * px - wf * py).abs() / norm <= half);
        }
        // Solid lower-right triangle (BR)
        '\u{E0BA}' => {
            canvas.supersample(|px, py| px * hf + py * wf >= wf * hf);
        }
        // Forward-slash separator (matches E0BA / E0BC)
        '\u{E0BB}' | '\u{E0BD}' => {
            canvas.supersample(|px, py| (wf * py + hf * px - wf * hf).abs() / norm <= half);
        }
        // Solid upper-left triangle (TL)
        '\u{E0BC}' => {
            canvas.supersample(|px, py| px * hf + py * wf <= wf * hf);
        }
        // Solid upper-right triangle (TR)
        '\u{E0BE}' => {
            canvas.supersample(|px, py| py * wf <= px * hf);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const SIZES: [(u32, u32, u32); 7] = [
        (1, 1, 1),
        (7, 15, 1),
        (8, 17, 1),
        (9, 19, 1),
        (16, 34, 2),
        (17, 35, 2),
        (30, 62, 3),
    ];

    fn all_handled_chars() -> impl Iterator<Item = char> {
        ('\u{2500}'..='\u{257F}')
            .chain('\u{2580}'..='\u{259F}')
            .chain('\u{2800}'..='\u{28FF}')
            .chain('\u{E0B0}'..='\u{E0BF}')
    }

    fn count_components(mask: &[u8], w: u32, h: u32) -> usize {
        let wi = w as usize;
        let hi = h as usize;
        let mut seen = vec![false; wi * hi];
        let mut queue = VecDeque::new();
        let mut comps = 0;

        for y in 0..hi {
            for x in 0..wi {
                let start = y * wi + x;
                if seen[start] || mask[start] == 0 {
                    continue;
                }
                comps += 1;
                seen[start] = true;
                queue.push_back((x, y));
                while let Some((cx, cy)) = queue.pop_front() {
                    let neighbors = [
                        (cx.checked_sub(1), Some(cy)),
                        (Some(cx + 1).filter(|&nx| nx < wi), Some(cy)),
                        (Some(cx), cy.checked_sub(1)),
                        (Some(cx), Some(cy + 1).filter(|&ny| ny < hi)),
                    ];
                    for (nx, ny) in neighbors {
                        if let (Some(nx), Some(ny)) = (nx, ny) {
                            let idx = ny * wi + nx;
                            if !seen[idx] && mask[idx] > 0 {
                                seen[idx] = true;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }
            }
        }
        comps
    }

    #[test]
    fn all_handled_chars_rasterize_across_sizes() {
        for c in all_handled_chars() {
            assert!(handles(c), "expected handles({c:?}) == true");
            for &(w, h, line) in &SIZES {
                let mask = rasterize(c, w, h, line)
                    .unwrap_or_else(|| panic!("expected Some for {c:?} at ({w}, {h}, {line})"));
                assert_eq!(
                    mask.len(),
                    (w * h) as usize,
                    "wrong len for {c:?} at ({w}, {h}, {line})"
                );
            }
        }
    }

    #[test]
    fn thick_line_never_panics() {
        for c in all_handled_chars() {
            for &(w, h, line) in &[(1, 1, 5), (2, 2, 10), (3, 4, 8)] {
                let mask = rasterize(c, w, h, line).unwrap();
                assert_eq!(mask.len(), (w * h) as usize);
            }
        }
    }

    #[test]
    fn unhandled_chars_return_none() {
        for c in [
            ' ', 'a', 'Z', '0', '\u{24FF}', '\u{25A0}', '\u{27FF}', '\u{2900}', '\u{E0AF}',
            '\u{E0C0}',
        ] {
            assert!(!handles(c), "expected handles({c:?}) == false");
            assert_eq!(rasterize(c, 8, 17, 1), None);
        }
    }

    #[test]
    fn horizontal_vertical_and_cross_geometry() {
        for &(w, h, line) in &SIZES {
            let y0 = (h - line) / 2;
            let x0 = (w - line) / 2;

            let horiz = rasterize('\u{2500}', w, h, line).unwrap();
            for y in 0..h {
                let expected = if (y0..y0 + line).contains(&y) { 255 } else { 0 };
                for x in 0..w {
                    assert_eq!(
                        horiz[(y * w + x) as usize],
                        expected,
                        "─ mismatch at ({x}, {y}) for ({w}, {h}, {line})"
                    );
                }
            }

            let vert = rasterize('\u{2502}', w, h, line).unwrap();
            for y in 0..h {
                for x in 0..w {
                    let expected = if (x0..x0 + line).contains(&x) { 255 } else { 0 };
                    assert_eq!(
                        vert[(y * w + x) as usize],
                        expected,
                        "│ mismatch at ({x}, {y}) for ({w}, {h}, {line})"
                    );
                }
            }

            let cross = rasterize('\u{253C}', w, h, line).unwrap();
            for i in 0..cross.len() {
                assert_eq!(cross[i], horiz[i].max(vert[i]));
            }
        }
    }

    #[test]
    fn full_block_is_all_255() {
        for &(w, h, line) in &SIZES {
            let mask = rasterize('\u{2588}', w, h, line).unwrap();
            assert!(mask.iter().all(|&v| v == 255));
        }
    }

    #[test]
    fn straight_and_dashed_box_chars_are_hard_edged() {
        for c in ('\u{2500}'..='\u{256C}').chain('\u{2574}'..='\u{257F}') {
            for &(w, h, line) in &SIZES[1..] {
                let mask = rasterize(c, w, h, line).unwrap();
                assert!(
                    mask.iter().all(|&v| v == 0 || v == 255),
                    "non-binary pixel in {c:?} at ({w}, {h}, {line})"
                );
            }
        }
    }

    #[test]
    fn rounded_corners_meet_edges() {
        for &(w, h, line) in &SIZES[1..] {
            let x0 = (w - line) / 2;
            let y0 = (h - line) / 2;

            // ╭ meets right edge at y0..y0+line and bottom edge at x0..x0+line
            let tl = rasterize('\u{256D}', w, h, line).unwrap();
            for y in y0..y0 + line {
                assert_eq!(
                    tl[(y * w + (w - 1)) as usize],
                    255,
                    "╭ missing right edge at y={y} for ({w}, {h}, {line})"
                );
            }
            for x in x0..x0 + line {
                assert_eq!(
                    tl[((h - 1) * w + x) as usize],
                    255,
                    "╭ missing bottom edge at x={x} for ({w}, {h}, {line})"
                );
            }

            // ╮ meets left edge and bottom edge
            let tr = rasterize('\u{256E}', w, h, line).unwrap();
            assert_eq!(tr[(y0 * w) as usize], 255);
            assert_eq!(tr[((h - 1) * w + x0) as usize], 255);

            // ╯ meets left edge and top edge
            let br = rasterize('\u{256F}', w, h, line).unwrap();
            assert_eq!(br[(y0 * w) as usize], 255);
            assert_eq!(br[x0 as usize], 255);

            // ╰ meets right edge and top edge
            let bl = rasterize('\u{2570}', w, h, line).unwrap();
            assert_eq!(bl[(y0 * w + (w - 1)) as usize], 255);
            assert_eq!(bl[x0 as usize], 255);
        }
    }

    #[test]
    fn double_lines_have_open_gap() {
        let (w, h, line) = (16, 34, 2);
        let y0 = (h - line) / 2;
        let x0 = (w - line) / 2;

        let dh = rasterize('\u{2550}', w, h, line).unwrap();
        for x in 0..w {
            assert_eq!(dh[((y0 - line) * w + x) as usize], 255);
            assert_eq!(dh[(y0 * w + x) as usize], 0);
            assert_eq!(dh[((y0 + line) * w + x) as usize], 255);
        }

        let dc = rasterize('\u{256C}', w, h, line).unwrap();
        // Center gap between double strokes is empty.
        assert_eq!(dc[(y0 * w + x0) as usize], 0);
        // Outer double strokes join all 4 edges.
        assert_eq!(dc[((y0 - line) * w) as usize], 255);
        assert_eq!(dc[((y0 + line) * w + w - 1) as usize], 255);
        assert_eq!(dc[(x0 - line) as usize], 255);
        assert_eq!(dc[((h - 1) * w + x0 + line) as usize], 255);
    }

    #[test]
    fn braille_full_has_eight_separated_blobs() {
        for &(w, h, line) in &SIZES[1..] {
            let mask = rasterize('\u{28FF}', w, h, line).unwrap();
            assert_eq!(
                count_components(&mask, w, h),
                8,
                "expected 8 separated braille dots at ({w}, {h})"
            );
        }
        let empty = rasterize('\u{2800}', 8, 17, 1).unwrap();
        assert!(empty.iter().all(|&v| v == 0));
    }

    #[test]
    fn powerline_right_triangle_coverage() {
        for &(w, h, line) in &SIZES[1..] {
            let mask = rasterize('\u{E0B0}', w, h, line).unwrap();
            for y in 0..h {
                assert_eq!(
                    mask[(y * w) as usize],
                    255,
                    "E0B0 left column not 255 at y={y} for ({w}, {h}, {line})"
                );
            }
            assert!(
                mask[(w - 1) as usize] <= 16,
                "E0B0 top-right corner too high at ({w}, {h}, {line}): {}",
                mask[(w - 1) as usize]
            );
            assert!(
                mask[((h - 1) * w + w - 1) as usize] <= 16,
                "E0B0 bottom-right corner too high at ({w}, {h}, {line}): {}",
                mask[((h - 1) * w + w - 1) as usize]
            );
        }
    }

    #[test]
    fn powerline_left_triangle_and_corners() {
        let (w, h, line) = (16, 34, 2);
        let left = rasterize('\u{E0B2}', w, h, line).unwrap();
        for y in 0..h {
            assert_eq!(left[(y * w + w - 1) as usize], 255);
        }
        assert_eq!(left[0], 0);
        assert_eq!(left[((h - 1) * w) as usize], 0);

        let right_circle = rasterize('\u{E0B4}', w, h, line).unwrap();
        assert_eq!(right_circle[((h / 2) * w) as usize], 255);
        assert_eq!(right_circle[(w - 1) as usize], 0);

        let bl = rasterize('\u{E0B8}', w, h, line).unwrap();
        assert_eq!(bl[((h - 1) * w) as usize], 255);
        assert_eq!(bl[(w - 1) as usize], 0);

        let tr = rasterize('\u{E0BE}', w, h, line).unwrap();
        assert_eq!(tr[(w - 1) as usize], 255);
        assert_eq!(tr[((h - 1) * w) as usize], 0);
    }

    #[test]
    fn block_elements_complements_and_shades() {
        let (w, h, line) = (16, 34, 2);
        let upper = rasterize('\u{2580}', w, h, line).unwrap();
        let lower = rasterize('\u{2584}', w, h, line).unwrap();
        for i in 0..upper.len() {
            assert_eq!(upper[i].saturating_add(lower[i]), 255);
            assert!(upper[i] == 0 || upper[i] == 255);
        }

        let left = rasterize('\u{258C}', w, h, line).unwrap();
        let right = rasterize('\u{2590}', w, h, line).unwrap();
        for i in 0..left.len() {
            assert_eq!(left[i].saturating_add(right[i]), 255);
        }

        assert!(
            rasterize('\u{2591}', w, h, line)
                .unwrap()
                .iter()
                .all(|&v| v == 64)
        );
        assert!(
            rasterize('\u{2592}', w, h, line)
                .unwrap()
                .iter()
                .all(|&v| v == 128)
        );
        assert!(
            rasterize('\u{2593}', w, h, line)
                .unwrap()
                .iter()
                .all(|&v| v == 191)
        );
    }

    #[test]
    fn diagonals_are_antialiased() {
        let (w, h, line) = (16, 34, 2);
        for c in ['\u{2571}', '\u{2572}', '\u{2573}'] {
            let mask = rasterize(c, w, h, line).unwrap();
            assert!(
                mask.iter().any(|&v| v > 0 && v < 255),
                "expected AA for {c:?}"
            );
            assert!(mask.contains(&255), "expected full coverage for {c:?}");
        }
    }
}
