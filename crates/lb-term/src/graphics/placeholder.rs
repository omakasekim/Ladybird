//! Kitty unicode placeholders (U+10EEEE + row/column diacritics).
//!
//! Reference: <https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders>
//! Diacritics: `gen/rowcolumn-diacritics.txt` from kitty (297 code points, 0-based index).

use crate::Color;

/// The placeholder character.
pub const PLACEHOLDER: char = '\u{10EEEE}';

/// Sorted table of kitty's 297 row/column diacritics (0-based index is the value).
const DIACRITICS: [char; 297] = [
    '\u{0305}',
    '\u{030D}',
    '\u{030E}',
    '\u{0310}',
    '\u{0312}',
    '\u{033D}',
    '\u{033E}',
    '\u{033F}',
    '\u{0346}',
    '\u{034A}',
    '\u{034B}',
    '\u{034C}',
    '\u{0350}',
    '\u{0351}',
    '\u{0352}',
    '\u{0357}',
    '\u{035B}',
    '\u{0363}',
    '\u{0364}',
    '\u{0365}',
    '\u{0366}',
    '\u{0367}',
    '\u{0368}',
    '\u{0369}',
    '\u{036A}',
    '\u{036B}',
    '\u{036C}',
    '\u{036D}',
    '\u{036E}',
    '\u{036F}',
    '\u{0483}',
    '\u{0484}',
    '\u{0485}',
    '\u{0486}',
    '\u{0487}',
    '\u{0592}',
    '\u{0593}',
    '\u{0594}',
    '\u{0595}',
    '\u{0597}',
    '\u{0598}',
    '\u{0599}',
    '\u{059C}',
    '\u{059D}',
    '\u{059E}',
    '\u{059F}',
    '\u{05A0}',
    '\u{05A1}',
    '\u{05A8}',
    '\u{05A9}',
    '\u{05AB}',
    '\u{05AC}',
    '\u{05AF}',
    '\u{05C4}',
    '\u{0610}',
    '\u{0611}',
    '\u{0612}',
    '\u{0613}',
    '\u{0614}',
    '\u{0615}',
    '\u{0616}',
    '\u{0617}',
    '\u{0657}',
    '\u{0658}',
    '\u{0659}',
    '\u{065A}',
    '\u{065B}',
    '\u{065D}',
    '\u{065E}',
    '\u{06D6}',
    '\u{06D7}',
    '\u{06D8}',
    '\u{06D9}',
    '\u{06DA}',
    '\u{06DB}',
    '\u{06DC}',
    '\u{06DF}',
    '\u{06E0}',
    '\u{06E1}',
    '\u{06E2}',
    '\u{06E4}',
    '\u{06E7}',
    '\u{06E8}',
    '\u{06EB}',
    '\u{06EC}',
    '\u{0730}',
    '\u{0732}',
    '\u{0733}',
    '\u{0735}',
    '\u{0736}',
    '\u{073A}',
    '\u{073D}',
    '\u{073F}',
    '\u{0740}',
    '\u{0741}',
    '\u{0743}',
    '\u{0745}',
    '\u{0747}',
    '\u{0749}',
    '\u{074A}',
    '\u{07EB}',
    '\u{07EC}',
    '\u{07ED}',
    '\u{07EE}',
    '\u{07EF}',
    '\u{07F0}',
    '\u{07F1}',
    '\u{07F3}',
    '\u{0816}',
    '\u{0817}',
    '\u{0818}',
    '\u{0819}',
    '\u{081B}',
    '\u{081C}',
    '\u{081D}',
    '\u{081E}',
    '\u{081F}',
    '\u{0820}',
    '\u{0821}',
    '\u{0822}',
    '\u{0823}',
    '\u{0825}',
    '\u{0826}',
    '\u{0827}',
    '\u{0829}',
    '\u{082A}',
    '\u{082B}',
    '\u{082C}',
    '\u{082D}',
    '\u{0951}',
    '\u{0953}',
    '\u{0954}',
    '\u{0F82}',
    '\u{0F83}',
    '\u{0F86}',
    '\u{0F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

/// One decoded placeholder cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceholderCell {
    /// Viewport column of the cell.
    pub col: usize,
    pub image_id: u32,
    /// 0 = any virtual placement of the image.
    pub placement_id: u32,
    /// Row and column of the image grid this cell shows.
    pub row: u32,
    pub img_col: u32,
}

/// Value of a row/column diacritic, if `c` is one.
pub fn diacritic_value(c: char) -> Option<u32> {
    DIACRITICS.binary_search(&c).ok().map(|i| i as u32)
}

#[inline]
fn color_to_id(c: Color) -> u32 {
    match c {
        Color::Indexed(n) => u32::from(n),
        Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        Color::Fg | Color::Bg => 0,
    }
}

#[derive(Clone, Copy)]
struct PrevCell {
    fg: Color,
    underline: Option<Color>,
    row: u32,
    img_col: u32,
    msb: u32,
}

/// Decode one row: `(c, zerowidth, fg, underline colour)` for each cell, left to right
/// (spacer cells included). Applies the inheritance rules for missing diacritics.
pub fn decode_row<'a>(
    cells: impl Iterator<Item = (char, &'a [char], Color, Option<Color>)>,
) -> Vec<PlaceholderCell> {
    let mut out = Vec::new();
    let mut prev: Option<PrevCell> = None;

    for (col, (c, zerowidth, fg, underline)) in cells.enumerate() {
        if c != PLACEHOLDER {
            prev = None;
            continue;
        }
        let base_id = color_to_id(fg);
        if base_id == 0 {
            prev = None;
            continue;
        }

        let d_row = zerowidth.first().copied().and_then(diacritic_value);
        let d_col = zerowidth.get(1).copied().and_then(diacritic_value);
        let d_msb = zerowidth
            .get(2)
            .copied()
            .and_then(diacritic_value)
            .filter(|&v| v <= 0xff);

        let usable_prev = prev.filter(|p| p.fg == fg && p.underline == underline);

        let (row, img_col, msb) = match (d_row, d_col, d_msb) {
            (None, None, None) => match usable_prev {
                Some(p) => (p.row, p.img_col.saturating_add(1), p.msb),
                None => (0, 0, 0),
            },
            (Some(r), None, m) => match usable_prev {
                Some(p) if p.row == r => (r, p.img_col.saturating_add(1), m.unwrap_or(p.msb)),
                _ => (r, 0, m.unwrap_or(0)),
            },
            (Some(r), Some(ic), Some(m)) => (r, ic, m),
            (Some(r), Some(ic), None) => {
                let m = match usable_prev {
                    Some(p) if p.row == r && p.img_col.saturating_add(1) == ic => p.msb,
                    _ => 0,
                };
                (r, ic, m)
            }
            (None, Some(ic), m) => (0, ic, m.unwrap_or(0)),
            (None, None, Some(m)) => (0, 0, m),
        };

        let image_id = base_id | (msb << 24);
        let placement_id = underline.map_or(0, color_to_id);

        prev = Some(PrevCell {
            fg,
            underline,
            row,
            img_col,
            msb,
        });

        out.push(PlaceholderCell {
            col,
            image_id,
            placement_id,
            row,
            img_col,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const D0: char = '\u{0305}'; // 0
    const D1: char = '\u{030D}'; // 1
    const D2: char = '\u{030E}'; // 2

    #[test]
    fn diacritics_table_is_sorted_and_indexed() {
        assert_eq!(DIACRITICS.len(), 297);
        for w in DIACRITICS.windows(2) {
            assert!(
                w[0] < w[1],
                "table not strictly sorted: {:?} >= {:?}",
                w[0],
                w[1]
            );
        }
        assert_eq!(diacritic_value(D0), Some(0));
        assert_eq!(diacritic_value(D1), Some(1));
        assert_eq!(diacritic_value(D2), Some(2));
        assert_eq!(diacritic_value('\u{1D244}'), Some(296));
        assert_eq!(diacritic_value('a'), None);
        assert_eq!(diacritic_value('\u{0300}'), None);
        for (i, &ch) in DIACRITICS.iter().enumerate() {
            assert_eq!(diacritic_value(ch), Some(i as u32));
        }
    }

    #[test]
    fn spec_2x2_example() {
        // Row 0 of the spec example: image id 42, (0,0) and (0,1).
        let r0 = [
            (PLACEHOLDER, [D0, D0].as_slice(), Color::Indexed(42), None),
            (PLACEHOLDER, [D0, D1].as_slice(), Color::Indexed(42), None),
        ];
        assert_eq!(
            decode_row(r0.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 42,
                    placement_id: 0,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 42,
                    placement_id: 0,
                    row: 0,
                    img_col: 1
                },
            ]
        );

        // Row 1: (1,0) and (1,1).
        let r1 = [
            (PLACEHOLDER, [D1, D0].as_slice(), Color::Indexed(42), None),
            (PLACEHOLDER, [D1, D1].as_slice(), Color::Indexed(42), None),
        ];
        assert_eq!(
            decode_row(r1.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 42,
                    placement_id: 0,
                    row: 1,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 42,
                    placement_id: 0,
                    row: 1,
                    img_col: 1
                },
            ]
        );
    }

    #[test]
    fn spec_msb_example() {
        // Spec example: 33554474 = 42 + (2 << 24).
        let cells = [
            (
                PLACEHOLDER,
                [D0, D0, D2].as_slice(),
                Color::Indexed(42),
                None,
            ),
            (
                PLACEHOLDER,
                [D0, D1, D2].as_slice(),
                Color::Indexed(42),
                None,
            ),
        ];
        assert_eq!(
            decode_row(cells.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 33554474,
                    placement_id: 0,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 33554474,
                    placement_id: 0,
                    row: 0,
                    img_col: 1
                },
            ]
        );
    }

    #[test]
    fn spec_omitted_diacritics_inheritance() {
        // Spec example: only row diacritic on first column, rest empty.
        let r0 = [
            (PLACEHOLDER, [D0].as_slice(), Color::Indexed(42), None),
            (PLACEHOLDER, [].as_slice(), Color::Indexed(42), None),
            (PLACEHOLDER, [].as_slice(), Color::Indexed(42), None),
        ];
        assert_eq!(
            decode_row(r0.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 42,
                    placement_id: 0,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 42,
                    placement_id: 0,
                    row: 0,
                    img_col: 1
                },
                PlaceholderCell {
                    col: 2,
                    image_id: 42,
                    placement_id: 0,
                    row: 0,
                    img_col: 2
                },
            ]
        );
    }

    #[test]
    fn inheritance_all_cases() {
        let id = 42 | (2 << 24);
        let cells = [
            // Anchor with row=1, col=2, msb=2.
            (
                PLACEHOLDER,
                [D1, D2, D2].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // No diacritics -> inherits row=1, col=3, msb=2.
            (
                PLACEHOLDER,
                [].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Only row=1 (matches left row) -> col=4, msb=2.
            (
                PLACEHOLDER,
                [D1].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Only row=0 (differs from left row) -> col=0, msb=0.
            (
                PLACEHOLDER,
                [D0].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Re-anchor with row=0, col=1, msb=2.
            (
                PLACEHOLDER,
                [D0, D1, D2].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Row=0, col=2 (contiguous) -> inherits msb=2.
            (
                PLACEHOLDER,
                [D0, D2].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Row=0, col=0 (not col+1) -> does NOT inherit msb.
            (
                PLACEHOLDER,
                [D0, D0].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            // Re-anchor with msb=2, then break via non-placeholder.
            (
                PLACEHOLDER,
                [D0, D0, D2].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            (
                'x',
                [].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
            (
                PLACEHOLDER,
                [].as_slice(),
                Color::Indexed(42),
                Some(Color::Indexed(7)),
            ),
        ];
        let got = decode_row(cells.into_iter());
        assert_eq!(
            got,
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: id,
                    placement_id: 7,
                    row: 1,
                    img_col: 2
                },
                PlaceholderCell {
                    col: 1,
                    image_id: id,
                    placement_id: 7,
                    row: 1,
                    img_col: 3
                },
                PlaceholderCell {
                    col: 2,
                    image_id: id,
                    placement_id: 7,
                    row: 1,
                    img_col: 4
                },
                PlaceholderCell {
                    col: 3,
                    image_id: 42,
                    placement_id: 7,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 4,
                    image_id: id,
                    placement_id: 7,
                    row: 0,
                    img_col: 1
                },
                PlaceholderCell {
                    col: 5,
                    image_id: id,
                    placement_id: 7,
                    row: 0,
                    img_col: 2
                },
                PlaceholderCell {
                    col: 6,
                    image_id: 42,
                    placement_id: 7,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 7,
                    image_id: id,
                    placement_id: 7,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 9,
                    image_id: 42,
                    placement_id: 7,
                    row: 0,
                    img_col: 0
                },
            ]
        );
    }

    #[test]
    fn inheritance_breaks_on_color_change_and_skips_fg_bg() {
        let cells = [
            (
                PLACEHOLDER,
                [D1, D1, D2].as_slice(),
                Color::Indexed(10),
                Some(Color::Indexed(1)),
            ),
            // Different underline colour -> no inheritance.
            (
                PLACEHOLDER,
                [].as_slice(),
                Color::Indexed(10),
                Some(Color::Indexed(2)),
            ),
            // Different fg colour -> no inheritance.
            (
                PLACEHOLDER,
                [].as_slice(),
                Color::Indexed(11),
                Some(Color::Indexed(2)),
            ),
            // Default fg / bg -> skipped (not an image).
            (PLACEHOLDER, [D0, D0].as_slice(), Color::Fg, None),
            (PLACEHOLDER, [D0, D0].as_slice(), Color::Bg, None),
            (PLACEHOLDER, [D0, D0].as_slice(), Color::Indexed(0), None),
        ];
        assert_eq!(
            decode_row(cells.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 10 | (2 << 24),
                    placement_id: 1,
                    row: 1,
                    img_col: 1
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 10,
                    placement_id: 2,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 2,
                    image_id: 11,
                    placement_id: 2,
                    row: 0,
                    img_col: 0
                },
            ]
        );
    }

    #[test]
    fn truecolor_ids_and_placement_ids_with_msb() {
        let fg = Color::Rgb(0x12, 0x34, 0x56);
        let ul = Some(Color::Rgb(0xAB, 0xCD, 0xEF));
        let cells = [
            (PLACEHOLDER, [D0, D0, DIACRITICS[0x78]].as_slice(), fg, ul),
            (PLACEHOLDER, [].as_slice(), fg, ul),
        ];
        assert_eq!(
            decode_row(cells.into_iter()),
            vec![
                PlaceholderCell {
                    col: 0,
                    image_id: 0x7812_3456,
                    placement_id: 0x00AB_CDEF,
                    row: 0,
                    img_col: 0
                },
                PlaceholderCell {
                    col: 1,
                    image_id: 0x7812_3456,
                    placement_id: 0x00AB_CDEF,
                    row: 0,
                    img_col: 1
                },
            ]
        );
    }

    #[test]
    fn msb_out_of_byte_range_ignored() {
        // Index 256 does not fit in a byte.
        let d256 = DIACRITICS[256];
        let zw = [D0, D0, d256];
        let cells = [(PLACEHOLDER, zw.as_slice(), Color::Indexed(5), None)];
        assert_eq!(
            decode_row(cells.into_iter()),
            vec![PlaceholderCell {
                col: 0,
                image_id: 5,
                placement_id: 0,
                row: 0,
                img_col: 0
            }]
        );
    }
}
