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
        .chain(legacy_chars())
}

fn legacy_chars() -> impl Iterator<Item = char> {
    ('\u{1FB00}'..='\u{1FBFF}')
        .chain('\u{1CC00}'..='\u{1CEFF}')
        .filter(|&c| handles(c))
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

/// The union and overlap of characters that together fill a cell.
fn assert_tiles(chars: &[char]) {
    for &(w, h, line) in &SIZES[1..] {
        let masks: Vec<Vec<u8>> = chars
            .iter()
            .map(|&c| rasterize(c, w, h, line).unwrap())
            .collect();
        for i in 0..(w * h) as usize {
            let sum: u32 = masks.iter().map(|m| u32::from(m[i])).sum();
            // Anti-aliased edges may round by one step each.
            let slack = chars.len() as u32;
            assert!(
                sum.abs_diff(255) <= slack,
                "{chars:?} at {w}x{h}: pixel {i} sums to {sum}"
            );
        }
    }
}

#[test]
fn legacy_coverage() {
    // 60 sextants, 230 octants, and the shapes between them.
    let n = |a: char, b: char| (a..=b).filter(|&c| handles(c)).count();
    assert_eq!(n('\u{1FB00}', '\u{1FB3B}'), 60);
    assert_eq!(n('\u{1CD00}', '\u{1CDE5}'), 230);
    assert_eq!(
        n('\u{1FB3C}', '\u{1FBAE}'),
        114,
        "all but the unassigned 1FB93"
    );
    for c in ['\u{1FB93}', '\u{1FBF0}', '\u{1CDE6}', '\u{1CC00}'] {
        assert!(!handles(c), "{c:?}");
    }
    // Everything handled draws something.
    for c in legacy_chars() {
        for &(w, h, line) in &SIZES[1..] {
            let m = rasterize(c, w, h, line).unwrap();
            assert!(m.iter().any(|&v| v > 0), "{c:?} is empty at {w}x{h}");
            assert!(
                m.iter().any(|&v| v < 255),
                "{c:?} is a full block at {w}x{h}"
            );
        }
    }
}

#[test]
fn blocks_that_complete_each_other_meet_exactly() {
    // Sextants: 1 with 23456, 12 with 3456, 135 is ▌.
    assert_tiles(&['\u{1FB00}', '\u{1FB3B}']);
    assert_tiles(&['\u{1FB02}', '\u{1FB39}']);
    assert_tiles(&['\u{1FB0B}', '\u{1FB30}']);
    // Octants: 3 with 1245678, 1 with 2345678; quarters with each other.
    assert_tiles(&['\u{1CD00}', '\u{1CDE3}']);
    assert_tiles(&['\u{1CEA8}', '\u{1CDE5}']);
    assert_tiles(&['\u{1FB82}', '\u{2586}']);
    assert_tiles(&['\u{1FB85}', '\u{2582}']);
    assert_tiles(&['\u{1FBE6}', '\u{1FBE7}', '\u{1FB82}', '\u{2582}']);
    // Upper k eighths with lower 8 - k, right with left.
    for (upper, lower) in [
        ('\u{1FB83}', '\u{2585}'),
        ('\u{1FB84}', '\u{2583}'),
        ('\u{1FB86}', '\u{2581}'),
        ('\u{1FB87}', '\u{258A}'),
        ('\u{1FB88}', '\u{258B}'),
        ('\u{1FB89}', '\u{258D}'),
        ('\u{1FB8A}', '\u{258E}'),
        ('\u{1FB8B}', '\u{258F}'),
    ] {
        assert_tiles(&[upper, lower]);
    }
    // Wedges with the same line: 1FB3C fills under it, 1FB52 over it.
    for k in 0..22u32 {
        let c = |v: u32| char::from_u32(v).unwrap();
        assert_tiles(&[c(0x1FB3C + k), c(0x1FB52 + k)]);
    }
    // The four triangles; three quarters with the quarter it lacks.
    assert_tiles(&['\u{1FB6C}', '\u{1FB6D}', '\u{1FB6E}', '\u{1FB6F}']);
    for k in 0..4u32 {
        let c = |v: u32| char::from_u32(v).unwrap();
        assert_tiles(&[c(0x1FB68 + k), c(0x1FB6C + k)]);
    }
    assert_tiles(&['\u{1FB9A}', '\u{1FB9B}']);
    assert_tiles(&['\u{1FB95}', '\u{1FB96}']);
    assert_tiles(&['\u{1FB8C}', '\u{1FB8D}', '\u{1FB90}']);
}

#[test]
fn sextants_and_octants_have_the_named_cells_set() {
    let (w, h) = (16, 48);
    let at = |m: &[u8], x: u32, y: u32| m[(y * w + x) as usize] == 255;
    // Which of the 2 x `rows` boxes are filled, as the digits in the character's name.
    let digits = |c: char, rows: u32| -> String {
        let m = rasterize(c, w, h, 1).unwrap();
        (0..rows * 2)
            .filter(|i| {
                let (col, row) = (i % 2, i / 2);
                at(&m, w / 4 + col * w / 2, h / rows * row + h / rows / 2)
            })
            .map(|i| (i + 1).to_string())
            .collect()
    };
    for (c, want) in [
        ('\u{1FB00}', "1"),
        ('\u{1FB13}', "35"),
        ('\u{1FB14}', "235"),
        ('\u{1FB27}', "146"),
        ('\u{1FB28}', "1246"),
        ('\u{1FB3B}', "23456"),
    ] {
        assert_eq!(digits(c, 3), want, "{c:?}");
    }
    for (c, want) in [
        ('\u{1CD00}', "3"),
        ('\u{1CD01}', "23"),
        ('\u{1CD05}', "124"),
        ('\u{1CDE5}', "2345678"),
        ('\u{1CEA8}', "1"),
        ('\u{1CEAB}', "2"),
        ('\u{1CEA3}', "7"),
        ('\u{1CEA0}', "8"),
        ('\u{1FBE6}', "35"),
        ('\u{1FBE7}', "46"),
    ] {
        assert_eq!(digits(c, 4), want, "{c:?}");
    }
}

/// Lines and stripes that leave a cell enter the next one at the same place.
#[test]
fn strokes_run_on_into_the_next_cell() {
    for &(w, h, line) in &SIZES[1..] {
        let m = |c: char| rasterize(c, w, h, line).unwrap();
        let col =
            |m: &[u8], x: u32| -> Vec<u8> { (0..h).map(|y| m[(y * w + x) as usize]).collect() };
        let row = |m: &[u8], y: u32| m[(y * w) as usize..((y + 1) * w) as usize].to_vec();
        // Middle of the coverage along an edge, in pixels.
        let centre = |v: &[u8]| {
            let sum: f32 = v.iter().map(|&x| f32::from(x)).sum();
            let at: f32 = v
                .iter()
                .enumerate()
                .map(|(i, &x)| (i as f32 + 0.5) * f32::from(x))
                .sum();
            at / sum
        };
        // A zigzag: up to the right, down to the right.
        let (up, down) = (m('\u{1FBA7}'), m('\u{1FBA6}'));
        assert!((centre(&col(&up, w - 1)) - centre(&col(&up, 0))).abs() < 0.01);
        assert!((centre(&col(&down, w - 1)) - centre(&col(&down, 0))).abs() < 0.01);
        // Within what the slope moves over one pixel.
        let slope = h as f32 / w as f32;
        assert!((centre(&col(&up, 0)) - h as f32 / 2.0).abs() <= slope);
        assert!((centre(&row(&up, 0)) - w as f32 / 2.0).abs() < 0.01);
        // Diagonal fill: the first column after the last one, half a pixel on each side.
        for c in ['\u{1FB98}', '\u{1FB99}'] {
            let f = m(c);
            let share = f.iter().map(|&v| f32::from(v)).sum::<f32>() / (255.0 * (w * h) as f32);
            assert!(
                (share - 0.5).abs() < 0.05,
                "{c:?} covers {share} at {w}x{h}"
            );
        }
    }
}
