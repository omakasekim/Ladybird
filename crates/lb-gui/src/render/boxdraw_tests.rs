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
        ' ', 'a', 'Z', '0', '\u{24FF}', '\u{25A0}', '\u{27FF}', '\u{2900}', '\u{E0AF}', '\u{E0C0}',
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
