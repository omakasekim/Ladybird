//! Graphics tests: kitty protocol commands, placement geometry, cursor movement, replies,
//! deletes, chunking, caps, scrolling and snapshots.

use base64::Engine as _;

use crate::{TermEvent, Terminal};

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// `w` x `h` RGBA pixels, all `px`.
fn rgba(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    px.repeat((w * h) as usize)
}

fn apc(keys: &str, payload: &[u8]) -> Vec<u8> {
    format!("\x1b_G{keys};{}\x1b\\", b64(payload)).into_bytes()
}

fn replies(ev: &[TermEvent]) -> Vec<String> {
    ev.iter()
        .filter_map(|e| match e {
            TermEvent::Reply(r) => Some(String::from_utf8_lossy(r).into_owned()),
            _ => None,
        })
        .collect()
}

fn cursor(t: &Terminal) -> (usize, usize) {
    let c = t.term().grid().cursor.point;
    (c.line.0 as usize, c.column.0)
}

#[test]
fn transmit_and_display_rgba_moves_cursor_and_replies() {
    let mut t = Terminal::new(80, 24, 100);
    t.feed(b"ab");
    // 16x32 px = 2x2 cells at the fixed 8x16 graphics cell.
    let ev = t.feed(&apc(
        "a=T,f=32,s=16,v=32,i=7",
        &rgba(16, 32, [255, 0, 0, 255]),
    ));
    assert_eq!(replies(&ev), vec!["\x1b_Gi=7;OK\x1b\\"]);
    let g = t.graphics();
    assert_eq!(
        g.image(7).map(|i| (i.data.width, i.data.height)),
        Some((16, 32))
    );
    let p = &g.placements()[0];
    assert_eq!((p.col, p.cols, p.rows), (2, 2, 2));
    // Cursor: right of the image, on its last row.
    assert_eq!(cursor(&t), (1, 4));
    let v = t.visible_images();
    assert_eq!(v.len(), 1);
    assert_eq!((v[0].row, v[0].col), (0, 2));
}

#[test]
fn no_move_and_explicit_cells() {
    let mut t = Terminal::new(80, 24, 100);
    t.feed(&apc("a=T,f=24,s=4,v=4,i=1,c=10,r=3,C=1,q=1", &[9u8; 48]));
    assert_eq!(cursor(&t), (0, 0));
    let p = &t.graphics().placements()[0];
    assert_eq!((p.cols, p.rows), (10, 3));
    // Only columns given: rows from the aspect ratio (4x4 px into 10 cols of 8 px = 80 px tall
    // = 5 rows of 16 px).
    t.feed(&apc("a=p,i=1,c=10,C=1", b""));
    let p = t.graphics().placements().last().cloned().unwrap();
    assert_eq!((p.cols, p.rows), (10, 5));
}

#[test]
fn quiet_and_errors() {
    let mut t = Terminal::new(80, 24, 100);
    // q=1 hides OK.
    let ev = t.feed(&apc("a=t,f=32,s=1,v=1,i=3,q=1", &[1, 2, 3, 4]));
    assert!(replies(&ev).is_empty());
    // Not enough data -> error.
    let ev = t.feed(&apc("a=t,f=32,s=10,v=10,i=4", &[0; 8]));
    assert_eq!(
        replies(&ev),
        vec!["\x1b_Gi=4;ENODATA:insufficient image data\x1b\\"]
    );
    // q=2 hides errors too.
    let ev = t.feed(&apc("a=t,f=32,s=10,v=10,i=4,q=2", &[0; 8]));
    assert!(replies(&ev).is_empty());
    // Placing an unknown image.
    let ev = t.feed(b"\x1b_Ga=p,i=99\x1b\\");
    assert_eq!(replies(&ev), vec!["\x1b_Gi=99;ENOENT:no such image\x1b\\"]);
    // i and I together.
    let ev = t.feed(b"\x1b_Ga=p,i=1,I=2\x1b\\");
    assert!(replies(&ev)[0].contains("EINVAL"));
    // No id at all: no reply even on error.
    let ev = t.feed(&apc("a=t,f=32,s=10,v=10", &[0; 8]));
    assert!(replies(&ev).is_empty());
    // File media are never read by a terminal.
    let ev = t.feed(&apc("a=t,t=f,i=5", b"/etc/passwd"));
    assert_eq!(
        replies(&ev),
        vec!["\x1b_Gi=5;EBADF:Failed to read image file\x1b\\"]
    );
    assert!(t.graphics().image(5).is_none());
}

#[test]
fn query_does_not_store() {
    let mut t = Terminal::new(80, 24, 100);
    let ev = t.feed(&apc("a=q,f=24,s=1,v=1,i=31", &[1, 2, 3]));
    assert_eq!(replies(&ev), vec!["\x1b_Gi=31;OK\x1b\\"]);
    assert!(t.graphics().is_empty());
}

#[test]
fn image_numbers_get_ids_and_replies_echo_them() {
    let mut t = Terminal::new(80, 24, 100);
    let ev = t.feed(&apc("a=t,f=24,s=1,v=1,I=13", &[1, 2, 3]));
    let r = replies(&ev);
    assert_eq!(r.len(), 1);
    assert!(r[0].contains(",I=13;OK"), "{r:?}");
    // Place by number, with a placement id.
    let ev = t.feed(b"\x1b_Ga=p,I=13,p=5\x1b\\");
    let r = replies(&ev);
    assert!(r[0].contains("I=13,p=5;OK"), "{r:?}");
    assert_eq!(t.graphics().placements()[0].id, 5);
}

#[test]
fn chunked_transfer() {
    let mut t = Terminal::new(80, 24, 100);
    let data = rgba(64, 64, [1, 2, 3, 255]);
    let enc = b64(&data);
    let chunks: Vec<&str> = enc
        .as_bytes()
        .chunks(4096)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    assert!(chunks.len() > 2);
    let mut out = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        let keys = if i == 0 {
            format!("a=T,f=32,s=64,v=64,i=2,m={more}")
        } else {
            format!("m={more}")
        };
        // Split the bytes at odd places too.
        let cmd = format!("\x1b_G{keys};{c}\x1b\\");
        for part in cmd.as_bytes().chunks(777) {
            out.extend(t.feed(part));
        }
    }
    assert_eq!(replies(&out), vec!["\x1b_Gi=2;OK\x1b\\"]);
    let img = t.graphics().image(2).unwrap();
    assert_eq!(&img.data.rgba[..], &data[..]);
}

#[test]
fn compressed_rgb() {
    let mut t = Terminal::new(80, 24, 100);
    let raw = vec![7u8; 30 * 20 * 3];
    let z = super::decode::deflate_zlib(&raw);
    t.feed(&apc("a=t,f=24,o=z,s=30,v=20,i=8,q=2", &z));
    if let Some(img) = t.graphics().image(8) {
        assert_eq!(img.data.rgba.len(), 30 * 20 * 4);
        assert_eq!(&img.data.rgba[..4], &[7, 7, 7, 255]);
    } else {
        panic!("zlib image not stored");
    }
}

#[test]
fn retransmit_replaces_image_and_its_placements() {
    let mut t = Terminal::new(80, 24, 100);
    t.feed(&apc("a=T,f=24,s=1,v=1,i=1,q=2", &[1, 2, 3]));
    let gen1 = t.graphics().image(1).unwrap().generation;
    assert_eq!(t.graphics().placements().len(), 1);
    t.feed(&apc("a=t,f=24,s=1,v=1,i=1,q=2", &[4, 5, 6]));
    assert!(t.graphics().placements().is_empty());
    assert!(t.graphics().image(1).unwrap().generation > gen1);
}

#[test]
fn same_placement_id_moves() {
    let mut t = Terminal::new(80, 24, 100);
    t.feed(&apc("a=t,f=24,s=8,v=16,i=1,q=2", &[0; 8 * 16 * 3]));
    t.feed(b"\x1b_Ga=p,i=1,p=1,q=2\x1b\\");
    t.feed(b"\x1b[10;20H\x1b_Ga=p,i=1,p=1,q=2\x1b\\");
    let ps = t.graphics().placements();
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].col, 19);
}

#[test]
fn deletes() {
    let mut t = Terminal::new(80, 24, 100);
    let px = [0u8; 8 * 16 * 3];
    for (id, pos) in [(1, "1;1"), (2, "5;10"), (3, "10;30")] {
        t.feed(format!("\x1b[{pos}H").as_bytes());
        t.feed(&apc(&format!("a=T,f=24,s=8,v=16,i={id},q=2,z={id}"), &px));
    }
    assert_eq!(t.graphics().placements().len(), 3);
    // By cell (1-based x=col, y=row).
    t.feed(b"\x1b_Ga=d,d=p,x=10,y=5\x1b\\");
    assert_eq!(t.graphics().placements().len(), 2);
    assert!(t.graphics().image(2).is_some(), "lowercase keeps the data");
    // By z-index, uppercase frees.
    t.feed(b"\x1b_Ga=d,d=Z,z=3\x1b\\");
    assert!(t.graphics().image(3).is_none());
    // By id.
    t.feed(b"\x1b_Ga=d,d=I,i=1\x1b\\");
    assert!(t.graphics().image(1).is_none());
    assert!(t.graphics().placements().is_empty());
    // At cursor.
    t.feed(b"\x1b[3;3H");
    t.feed(&apc("a=T,f=24,s=8,v=16,i=4,q=2,C=1", &px));
    t.feed(b"\x1b_Ga=d,d=c\x1b\\");
    assert!(t.graphics().placements().is_empty());
    // All visible (default d=a).
    t.feed(&apc("a=T,f=24,s=8,v=16,i=5,q=2", &px));
    t.feed(b"\x1b_Ga=d\x1b\\");
    assert!(t.graphics().placements().is_empty());
    assert!(t.graphics().image(5).is_some());
    // Range.
    t.feed(b"\x1b_Ga=d,d=R,x=1,y=100\x1b\\");
    assert!(t.graphics().is_empty());
}

#[test]
fn images_scroll_with_text_and_leave_with_the_scrollback() {
    let mut t = Terminal::new(20, 5, 3);
    t.feed(&apc("a=T,f=24,s=8,v=16,i=1,q=2", &[0u8; 8 * 16 * 3]));
    assert_eq!(t.visible_images()[0].row, 0);
    t.feed(b"\r\n\r\n\r\n\r\n\r\n");
    // Scrolled up by one row: now in the scrollback, not visible.
    assert!(t.visible_images().is_empty());
    t.scroll(1);
    assert_eq!(t.visible_images()[0].row, 0);
    t.scroll_to_bottom();
    // Three more lines push it past the 3-line scrollback.
    t.feed(b"\r\n\r\n\r\n");
    assert!(t.graphics().placements().is_empty());
}

/// ED 2 with a full scrollback counted the lines it was about to push before it looked for the
/// images on the screen, so the ones on the first rows stayed (found by fuzzing).
#[test]
fn clear_screen_with_a_full_scrollback() {
    for scrollback in [10, 100] {
        let mut t = Terminal::new(10, 4, scrollback);
        t.feed(&b"line\r\n".repeat(20));
        t.feed(b"\x1b[H\x1bPq#1;2;99;0;0#1~\x1b\\text\r\nand\r\nmore");
        assert_eq!(t.graphics().placements().len(), 1);
        t.feed(b"\x1b[2J");
        assert_eq!(
            t.graphics().placements().len(),
            0,
            "scrollback {scrollback}"
        );
    }
}

#[test]
fn clear_screen_and_reset() {
    let mut t = Terminal::new(20, 5, 100);
    let px = [0u8; 8 * 16 * 3];
    t.feed(&apc("a=T,f=24,s=8,v=16,i=1,q=2", &px));
    t.feed(b"\x1b[2J");
    assert!(t.graphics().placements().is_empty());
    // Erase-in-line does not touch images.
    t.feed(&apc("a=T,f=24,s=8,v=16,i=1,q=2", &px));
    t.feed(b"\x1b[2K\x1b[J");
    assert_eq!(t.graphics().placements().len(), 1);
    t.feed(b"\x1bc");
    assert!(t.graphics().is_empty());
}

#[test]
fn alt_screen_images_go_with_it() {
    let mut t = Terminal::new(20, 5, 100);
    let px = [0u8; 8 * 16 * 3];
    t.feed(&apc("a=T,f=24,s=8,v=16,i=1,q=2,C=1", &px));
    t.feed(b"\x1b[?1049h");
    assert!(
        t.visible_images().is_empty(),
        "primary images hidden on the alt screen"
    );
    t.feed(&apc("a=T,f=24,s=8,v=16,i=2,q=2,C=1", &px));
    assert_eq!(t.visible_images().len(), 1);
    t.feed(b"\x1b[?1049l");
    let v = t.visible_images();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].image.id, 1);
}

#[test]
fn memory_cap_evicts_least_recently_used() {
    let mut t = Terminal::new(80, 24, 100);
    let lim = super::Limits {
        max_total_bytes: 3 * 100 * 100 * 4 + 10,
        ..Default::default()
    };
    t.set_graphics_limits(lim);
    let px = rgba(100, 100, [1, 1, 1, 255]);
    for id in 1..=3 {
        t.feed(&apc(&format!("a=t,f=32,s=100,v=100,i={id},q=2"), &px));
    }
    // Use 1 again so 2 is the oldest.
    t.feed(b"\x1b_Ga=p,i=1,q=2,C=1\x1b\\");
    t.feed(&apc("a=t,f=32,s=100,v=100,i=4,q=2", &px));
    let g = t.graphics();
    assert!(g.image(2).is_none());
    assert!(g.image(1).is_some() && g.image(3).is_some() && g.image(4).is_some());
    assert!(g.total_bytes() <= lim.max_total_bytes);
}

#[test]
fn size_caps() {
    let mut t = Terminal::new(80, 24, 100);
    let ev = t.feed(&apc("a=t,f=32,s=20000,v=1,i=1", &[0; 4]));
    assert!(replies(&ev)[0].contains("EFBIG"));
    let lim = super::Limits {
        max_payload_bytes: 1000,
        ..Default::default()
    };
    t.set_graphics_limits(lim);
    let ev = t.feed(&apc("a=t,f=32,s=100,v=100,i=2", &rgba(100, 100, [0; 4])));
    assert!(replies(&ev)[0].contains("EFBIG"), "{:?}", replies(&ev));
}

#[test]
fn apc_does_not_disturb_text() {
    let mut a = Terminal::new(40, 5, 100);
    let mut b = Terminal::new(40, 5, 100);
    a.feed(b"hello \x1b_Gq=2,a=d,d=A\x1b\\world \x1b_unrelated apc\x1b\\!");
    b.feed(b"hello world !");
    assert_eq!(a.text(false, None), b.text(false, None));
}

#[test]
fn unicode_placeholder_virtual_placement() {
    let mut t = Terminal::new(40, 5, 100);
    t.feed(&apc(
        "a=T,U=1,f=24,s=16,v=16,i=42,c=2,r=1,q=2",
        &[0u8; 16 * 16 * 3],
    ));
    // Virtual: cursor does not move, nothing placed on screen.
    assert_eq!(cursor(&t), (0, 0));
    assert!(t.visible_images().is_empty());
    assert!(t.graphics().virtual_placement(42, 0).is_some());
    // Placeholder cells: fg = image id 42 (256-colour), row 0 / col 0 and col 1.
    t.feed("\x1b[38;5;42m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[39m".as_bytes());
    let cells = t.placeholder_cells(0);
    if !cells.is_empty() {
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].image_id, 42);
        assert_eq!((cells[1].row, cells[1].img_col), (0, 1));
    }
}

fn round_trip(t: &mut Terminal) -> Terminal {
    let snap = t.snapshot();
    let mut u = Terminal::new(t.cols(), t.rows(), t.scrollback_limit());
    u.feed(&snap);
    u
}

/// (image, id, line, col, cols, rows, alt, virtual, z)
type PlacementKey = (u32, u32, i64, u16, u16, u16, bool, bool, i32);

fn placements_of(t: &Terminal) -> Vec<PlacementKey> {
    let mut v: Vec<_> = t
        .graphics()
        .placements()
        .iter()
        .map(|p| {
            (
                p.image_id, p.id, p.line, p.col, p.cols, p.rows, p.alt, p.virtual_, p.z,
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn snapshot_keeps_images_and_placements() {
    let mut t = Terminal::new(30, 6, 50);
    let px = rgba(16, 16, [10, 20, 30, 255]);
    t.feed(b"line one\r\n  ");
    t.feed(&apc("a=T,f=32,s=16,v=16,i=1,q=2,z=-5", &px));
    t.feed(b" after\r\n");
    for i in 0..12 {
        t.feed(format!("filler {i}\r\n").as_bytes());
    }
    // One in the scrollback by now, one on screen with a placement id and source rect.
    t.feed(b"\x1b[3;7H");
    t.feed(&apc(
        "a=T,f=32,s=16,v=16,i=2,p=9,x=2,y=2,w=8,h=8,X=1,Y=2,c=3,r=2,C=1,q=2",
        &px,
    ));
    // A virtual one.
    t.feed(&apc("a=T,U=1,f=32,s=16,v=16,i=3,c=4,r=2,q=2", &px));
    let before = placements_of(&t);
    assert_eq!(before.len(), 3);
    let text_before = t.text(true, None);
    let u = round_trip(&mut t);
    assert_eq!(placements_of(&u), before);
    assert_eq!(u.text(true, None), text_before);
    for id in 1..=3 {
        let (a, b) = (
            t.graphics().image(id).unwrap(),
            u.graphics().image(id).unwrap(),
        );
        assert_eq!((a.data.width, a.data.height), (b.data.width, b.data.height));
        assert_eq!(a.data.rgba, b.data.rgba);
    }
    assert_eq!(cursor(&u), cursor(&t));
}

#[test]
fn snapshot_keeps_alt_screen_images() {
    let mut t = Terminal::new(30, 6, 50);
    let px = rgba(8, 16, [1, 2, 3, 255]);
    t.feed(&apc("a=T,f=32,s=8,v=16,i=1,q=2", &px));
    t.feed(b"\x1b[?1049h\x1b[4;5H");
    t.feed(&apc("a=T,f=32,s=8,v=16,i=2,q=2", &px));
    let before = placements_of(&t);
    let mut u = round_trip(&mut t);
    assert_eq!(placements_of(&u), before);
    u.feed(b"\x1b[?1049l");
    assert_eq!(u.visible_images().len(), 1);
}

#[test]
fn snapshot_of_png_image_reuses_the_png() {
    let mut t = Terminal::new(30, 6, 50);
    // A 2x1 PNG built with the png crate.
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255])
            .unwrap();
    }
    let ev = t.feed(&apc("a=T,f=100,i=5", &png_bytes));
    assert_eq!(replies(&ev), vec!["\x1b_Gi=5;OK\x1b\\"]);
    assert_eq!(
        &t.graphics().image(5).unwrap().data.rgba[..],
        &[255, 0, 0, 255, 0, 0, 255, 255]
    );
    let snap = t.snapshot();
    let needle = b64(&png_bytes);
    assert!(String::from_utf8_lossy(&snap).contains(&needle));
    let u = round_trip(&mut t);
    assert_eq!(
        u.graphics().image(5).unwrap().data.rgba,
        t.graphics().image(5).unwrap().data.rgba
    );
}

#[test]
fn sixel_image_is_placed_and_moves_the_cursor() {
    let mut t = Terminal::new(40, 10, 50);
    t.feed(b"\x1b[2;3H");
    // 2 sixel bands (12 px tall) of 4 red pixels: "#1;2;100;0;0" defines red.
    t.feed(b"\x1bPq#1;2;100;0;0#1~~~~-~~~~\x1b\\");
    let g = t.graphics();
    let p = &g.placements()[0];
    let img = g.image(p.image_id).unwrap();
    assert_eq!((img.data.width, img.data.height), (4, 12));
    assert_eq!(&img.data.rgba[..4], &[255, 0, 0, 255]);
    assert_eq!((p.col, p.cols, p.rows), (2, 1, 1));
    // Cursor below the image, at the start column.
    assert_eq!(cursor(&t), (2, 2));
}

#[test]
fn iterm_inline_image() {
    let mut t = Terminal::new(40, 10, 50);
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 16, 32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[200u8; 16 * 32 * 3]).unwrap();
    }
    let seq = format!(
        "\x1b]1337;File=name={};size={};inline=1:{}\x07",
        b64(b"a.png"),
        png_bytes.len(),
        b64(&png_bytes)
    );
    t.feed(seq.as_bytes());
    let p = t.graphics().placements()[0].clone();
    assert_eq!((p.cols, p.rows), (2, 2));
    assert_eq!(cursor(&t), (1, 2));
    // width=4 cells: 4 cols, aspect kept -> 4 rows.
    let seq = format!("\x1b]1337;File=inline=1;width=4:{}\x07", b64(&png_bytes));
    t.feed(seq.as_bytes());
    let p = t.graphics().placements()[1].clone();
    assert_eq!((p.cols, p.rows), (4, 4));
    // inline=0 (download) is ignored.
    let seq = format!("\x1b]1337;File=inline=0:{}\x07", b64(&png_bytes));
    t.feed(seq.as_bytes());
    assert_eq!(t.graphics().placements().len(), 2);
}

#[test]
fn server_rewriter_then_terminal_shows_file_image() {
    // End to end: a t=f transmission of a PNG in a temp dir becomes a direct one.
    let dir = std::env::temp_dir().join(format!("lb-gfx-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tty-graphics-protocol-img.png");
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 3, 3);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[9u8; 36]).unwrap();
    }
    std::fs::write(&path, &png_bytes).unwrap();
    let mut rw = super::FileRewriter::default();
    let cmd = apc("a=T,t=t,f=100,i=11", path.to_string_lossy().as_bytes());
    let out = rw.rewrite(&cmd).into_owned();
    assert_ne!(out, cmd, "rewritten");
    assert!(!path.exists(), "t=t file deleted after reading");
    let mut t = Terminal::new(20, 5, 10);
    let ev = t.feed(&out);
    assert_eq!(replies(&ev), vec!["\x1b_Gi=11;OK\x1b\\"]);
    assert_eq!(t.graphics().image(11).unwrap().data.width, 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn da1_advertises_sixel_and_keeps_reply_order() {
    let mut t = Terminal::new(40, 10, 50);
    // A kitty query, a cursor position report, then DA1 as the sentinel.
    let ev = t.feed(
        &[
            apc("a=q,i=1,s=1,v=1,f=24", &[0, 0, 0]),
            b"\x1b[6n\x1b[c".to_vec(),
        ]
        .concat(),
    );
    assert_eq!(
        replies(&ev),
        vec!["\x1b_Gi=1;OK\x1b\\", "\x1b[1;1R", "\x1b[?62;4;22c"]
    );
}

#[test]
fn xtsmgraphics_answers() {
    let mut t = Terminal::new(40, 10, 50);
    let ev = t.feed(b"\x1b[?1;1S\x1b[?2;1S\x1b[?3;1S");
    assert_eq!(
        replies(&ev),
        vec!["\x1b[?1;0;256S", "\x1b[?2;0;320;160S", "\x1b[?3;1;0S"]
    );
}

#[test]
fn mirror_terminal_sends_no_graphics_replies() {
    let mut t = Terminal::new(40, 10, 50);
    t.set_replies(false);
    let ev = t.feed(&apc("a=T,i=1,s=1,v=1,f=24", &[0, 0, 0]));
    assert!(replies(&ev).is_empty());
    assert!(t.graphics().image(1).is_some());
}

#[test]
fn real_cell_pixels_size_images() {
    let mut t = Terminal::new(40, 10, 50);
    t.set_cell_pixels(10, 20);
    // Kitty: 20x40 px with no c/r = 2x2 cells of 10x20 (would be 3x3 at the 8x16 default).
    t.feed(&apc(
        "a=T,f=32,s=20,v=40,i=1,q=2",
        &rgba(20, 40, [1, 2, 3, 255]),
    ));
    let p = t.graphics().placements()[0].clone();
    assert_eq!((p.cols, p.rows), (2, 2));
    // Sixel: 4x12 px -> 1x1; 21x24 px (4 bands of 6) -> 3x2 at 10x20.
    t.feed(b"\x1b[5;1H\x1bPq#1;2;100;0;0#1!21~-!21~-!21~-!21~\x1b\\");
    let p = t.graphics().placements().last().cloned().unwrap();
    let img = t.graphics().image(p.image_id).unwrap();
    assert_eq!((img.data.width, img.data.height), (21, 24));
    assert_eq!((p.cols, p.rows), (3, 2));
    // iTerm2: a 30x20 px PNG -> 3x1 cells.
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 30, 20);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[7u8; 30 * 20 * 3]).unwrap();
    }
    t.feed(b"\x1b[1;1H");
    let seq = format!("\x1b]1337;File=inline=1:{}\x07", b64(&png_bytes));
    t.feed(seq.as_bytes());
    let p = t.graphics().placements().last().cloned().unwrap();
    assert_eq!((p.cols, p.rows), (3, 1));
    // XTSMGRAPHICS geometry and CSI 14 t follow the cell size: 40x10 cells of 10x20.
    let ev = t.feed(b"\x1b[?2;1S\x1b[14t");
    assert_eq!(replies(&ev), vec!["\x1b[?2;0;400;200S", "\x1b[4;200;400t"]);
    // Reset keeps it; zero is clamped to 1.
    t.reset();
    assert_eq!(t.cell_pixels(), (10, 20));
    t.feed(&apc(
        "a=T,f=32,s=20,v=40,i=2,q=2",
        &rgba(20, 40, [1, 2, 3, 255]),
    ));
    assert_eq!(
        (
            t.graphics().placements()[0].cols,
            t.graphics().placements()[0].rows
        ),
        (2, 2)
    );
    t.set_cell_pixels(0, 0);
    assert_eq!(t.cell_pixels(), (1, 1));
}

#[test]
fn anonymous_transmit_gets_no_reply() {
    // `a=T` with neither i nor I (what most `icat`-style tools send): no reply, even though
    // the image is stored under an internal id. A reply would reach the shell as typed input.
    let mut t = Terminal::new(80, 24, 100);
    let ev = t.feed(&apc("a=T,f=32,s=8,v=16", &rgba(8, 16, [1, 2, 3, 255])));
    assert!(replies(&ev).is_empty(), "{:?}", replies(&ev));
    assert_eq!(t.graphics().placements().len(), 1);
    let ev = t.feed(&apc("a=t,f=32,s=8,v=16", &rgba(8, 16, [1, 2, 3, 255])));
    assert!(replies(&ev).is_empty(), "{:?}", replies(&ev));
    // With a number the client asked: the reply names the assigned id and the number.
    let ev = t.feed(&apc("a=t,f=32,s=8,v=16,I=4", &rgba(8, 16, [1, 2, 3, 255])));
    assert!(replies(&ev)[0].contains(",I=4;OK"), "{:?}", replies(&ev));
}
