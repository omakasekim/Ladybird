//! Tests for kitty animation (`a=f`, `a=a`, `a=c`), relative placements (`P=`/`Q=`), DECSDM,
//! animated GIFs (iTerm2) and the cross-terminal image budget.

use base64::Engine as _;

use super::{AnimState, Budget};
use crate::{TermEvent, Terminal};

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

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

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// Image 1: 4x4 red, placed at the cursor, plus a green and a blue frame.
fn three_frames() -> Terminal {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=T,f=32,s=4,v=4,i=1,q=2", &rgba(4, 4, RED)));
    t.feed(&apc("a=f,f=32,s=4,v=4,i=1,z=100,q=2", &rgba(4, 4, GREEN)));
    t.feed(&apc("a=f,f=32,s=4,v=4,i=1,z=200,q=2", &rgba(4, 4, BLUE)));
    t
}

fn px0(t: &Terminal, id: u32) -> [u8; 4] {
    let d = &t.graphics().image(id).unwrap().data.rgba;
    [d[0], d[1], d[2], d[3]]
}

fn anim(t: &Terminal, id: u32) -> &super::Anim {
    t.graphics().image(id).unwrap().anim.as_deref().unwrap()
}

#[test]
fn frames_load_with_gaps_and_reply() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=t,f=32,s=4,v=4,i=1,q=2", &rgba(4, 4, RED)));
    let ev = t.feed(&apc("a=f,f=32,s=4,v=4,i=1", &rgba(4, 4, GREEN)));
    assert_eq!(replies(&ev), vec!["\x1b_Gi=1;OK\x1b\\"]);
    let a = anim(&t, 1);
    assert_eq!(a.frames.len(), 2);
    assert_eq!((a.frames[0].gap, a.frames[1].gap), (0, 40));
    assert_eq!(a.state, AnimState::Stopped);
    // The shown frame is still the root.
    assert_eq!(px0(&t, 1), RED);
    // Unknown image / frame.
    let ev = t.feed(&apc("a=f,f=32,s=4,v=4,i=9", &rgba(4, 4, GREEN)));
    assert!(replies(&ev)[0].contains("ENOENT"));
    let ev = t.feed(&apc("a=f,f=32,s=4,v=4,i=1,r=5", &rgba(4, 4, GREEN)));
    assert!(replies(&ev)[0].contains("ENOENT"));
    // Frame data by image number.
    let ev = t.feed(&apc("a=t,f=32,s=1,v=1,I=7", &RED));
    let id: u32 = replies(&ev)[0]
        .split(['=', ','])
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap();
    t.feed(&apc("a=f,f=32,s=1,v=1,I=7,q=2", &BLUE));
    assert_eq!(anim(&t, id).frames.len(), 2);
}

#[test]
fn partial_frame_over_background_colour_and_base_frame() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=t,f=32,s=4,v=4,i=1,q=2", &rgba(4, 4, RED)));
    // A 2x2 green block at (2, 2) over opaque blue (Y = 0x0000ffff).
    t.feed(&apc(
        "a=f,f=32,s=2,v=2,x=2,y=2,i=1,Y=65535,q=2",
        &rgba(2, 2, GREEN),
    ));
    let f = &anim(&t, 1).frames[1].rgba;
    assert_eq!(&f[..4], &BLUE);
    let at = |x: usize, y: usize| &f[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
    assert_eq!(at(2, 2), &GREEN);
    assert_eq!(at(1, 1), &BLUE);
    // c=1: the root as the base; half-transparent white blended over it.
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,c=1,q=2", &[255, 255, 255, 128]));
    let f = &anim(&t, 1).frames[2].rgba;
    assert_eq!(f[0], 255);
    assert!((120..=135).contains(&f[1]));
    assert_eq!(&f[4..8], &RED);
    // X=1 replaces instead of blending.
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,r=3,X=1,q=2", &[1, 2, 3, 4]));
    assert_eq!(&anim(&t, 1).frames[2].rgba[..4], &[1, 2, 3, 4]);
    // Out of bounds.
    let ev = t.feed(&apc("a=f,f=32,s=1,v=1,i=1,x=4", &RED));
    assert!(replies(&ev)[0].contains("EINVAL"));
}

#[test]
fn edit_frame_and_png_frames() {
    let mut t = three_frames();
    // Edit frame 2 (green) with a red pixel, new gap.
    t.feed(&apc("a=f,f=24,s=1,v=1,i=1,r=2,z=77,q=2", &[255, 0, 0]));
    let a = anim(&t, 1);
    assert_eq!(&a.frames[1].rgba[..4], &RED);
    assert_eq!(&a.frames[1].rgba[4..8], &GREEN);
    assert_eq!(a.frames[1].gap, 77);
    // A PNG frame.
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 4, 4);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&rgba(4, 4, BLUE)).unwrap();
    }
    t.feed(&apc("a=f,f=100,i=1,q=2", &png_bytes));
    assert_eq!(&anim(&t, 1).frames[3].rgba[..4], &BLUE);
}

#[test]
fn chunked_frame() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=t,f=32,s=4,v=4,i=1,q=2", &rgba(4, 4, RED)));
    let enc = b64(&rgba(4, 4, GREEN));
    let (a, b) = enc.split_at(20);
    t.feed(format!("\x1b_Ga=f,f=32,s=4,v=4,i=1,q=2,m=1;{a}\x1b\\").as_bytes());
    t.feed(format!("\x1b_Ga=f,m=0;{b}\x1b\\").as_bytes());
    assert_eq!(&anim(&t, 1).frames[1].rgba[..4], &GREEN);
}

#[test]
fn control_plays_loops_and_sets_current() {
    let mut t = three_frames();
    // Stopped: nothing to do, no wakeup.
    assert_eq!(t.animate(0, false), None);
    t.feed(&apc("a=a,i=1,r=1,z=50,q=2", b""));
    t.feed(&apc("a=a,i=1,s=3,q=2", b""));
    let g0 = t.graphics().image(1).unwrap().generation;
    let rev0 = t.graphics().revision();
    assert_eq!(t.animate(1000, false), Some(1050));
    assert_eq!(px0(&t, 1), RED);
    assert_eq!(t.animate(1050, false), Some(1150));
    assert_eq!(px0(&t, 1), GREEN);
    assert!(t.graphics().image(1).unwrap().generation > g0);
    assert!(t.graphics().revision() > rev0);
    assert_eq!(t.animate(1150, false), Some(1350));
    assert_eq!(px0(&t, 1), BLUE);
    assert_eq!(t.animate(1350, false), Some(1400));
    assert_eq!(px0(&t, 1), RED);
    // c= jumps; s=1 stops.
    t.feed(&apc("a=a,i=1,c=3,s=1,q=2", b""));
    assert_eq!(px0(&t, 1), BLUE);
    assert_eq!(t.animate(5000, false), None);
    // v=2: play twice, then stop at the last frame with no more wakeups.
    t.feed(&apc("a=a,i=1,c=1,v=2,s=3,q=2", b""));
    let mut now = 10_000;
    let mut next = t.animate(now, false);
    let mut wakeups = 0;
    while let Some(n) = next {
        now = n;
        next = t.animate(now, false);
        wakeups += 1;
        assert!(wakeups < 20);
    }
    assert_eq!(wakeups, 6);
    assert_eq!(px0(&t, 1), BLUE);
    // Errors.
    let ev = t.feed(&apc("a=a,i=1,c=9", b""));
    assert!(replies(&ev)[0].contains("ENOENT"));
    let ev = t.feed(&apc("a=a,i=5,s=3", b""));
    assert!(replies(&ev)[0].contains("ENOENT"));
}

#[test]
fn loading_mode_waits_for_frames() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=T,f=32,s=1,v=1,i=1,q=2", &RED));
    t.feed(&apc("a=a,i=1,r=1,z=10,s=2,q=2", b""));
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,z=10,q=2", &GREEN));
    assert_eq!(t.animate(0, false), Some(10));
    assert_eq!(t.animate(10, false), Some(20));
    assert_eq!(px0(&t, 1), GREEN);
    // At the end: parked, no wakeups.
    assert_eq!(t.animate(20, false), None);
    assert_eq!(t.animate(500, false), None);
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,z=10,q=2", &BLUE));
    assert_eq!(t.animate(600, false), Some(610));
    t.animate(610, false);
    assert_eq!(px0(&t, 1), BLUE);
}

#[test]
fn compose_frames() {
    let mut t = three_frames();
    // The 2x2 top-left of frame 3 (blue) onto frame 2 (green) at (2, 2).
    t.feed(&apc("a=c,i=1,r=3,c=2,w=2,h=2,x=2,y=2,q=2", b""));
    let f = &anim(&t, 1).frames[1].rgba;
    assert_eq!(&f[(2 * 4 + 2) * 4..(2 * 4 + 2) * 4 + 4], &BLUE);
    assert_eq!(&f[..4], &GREEN);
    // Composing onto the shown frame updates the image.
    t.feed(&apc("a=c,i=1,r=2,c=1,w=1,h=1,C=1,q=2", b""));
    assert_eq!(px0(&t, 1), GREEN);
    let ev = t.feed(&apc("a=c,i=1,r=2,c=1,w=5,h=1", b""));
    assert!(replies(&ev)[0].contains("EINVAL"));
    let ev = t.feed(&apc("a=c,i=1,r=2,c=2,w=2,h=2,x=1,y=1", b""));
    assert!(replies(&ev)[0].contains("EINVAL"), "overlap");
    let ev = t.feed(&apc("a=c,i=1,r=7,c=2", b""));
    assert!(replies(&ev)[0].contains("ENOENT"));
}

#[test]
fn frame_caps() {
    let mut t = Terminal::new(40, 10, 100);
    let mut lim = super::Limits {
        max_frames: 3,
        ..Default::default()
    };
    t.set_graphics_limits(lim);
    t.feed(&apc("a=t,f=32,s=1,v=1,i=1,q=2", &RED));
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,q=2", &RED));
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,q=2", &RED));
    let ev = t.feed(&apc("a=f,f=32,s=1,v=1,i=1", &RED));
    assert!(replies(&ev)[0].contains("ENOSPC"));
    assert_eq!(anim(&t, 1).frames.len(), 3);
    // Memory: frames count; a full per-terminal cap evicts older images first.
    lim.max_frames = 100;
    lim.max_total_bytes = 64 * 4 * 3;
    t.set_graphics_limits(lim);
    t.feed(&apc("a=t,f=32,s=8,v=8,i=2,q=2", &rgba(8, 8, RED)));
    t.feed(&apc("a=f,f=32,s=8,v=8,i=2,q=2", &rgba(8, 8, RED)));
    assert!(t.graphics().image(1).is_some());
    t.feed(&apc("a=f,f=32,s=8,v=8,i=2,q=2", &rgba(8, 8, RED)));
    assert!(t.graphics().image(1).is_none(), "evicted for frames");
    assert!(t.graphics().total_bytes() <= lim.max_total_bytes);
    let ev = t.feed(&apc("a=f,f=32,s=8,v=8,i=2", &rgba(8, 8, RED)));
    assert!(replies(&ev)[0].contains("ENOSPC"));
}

#[test]
fn only_visible_images_animate_and_idle_needs_no_wakeups() {
    let mut t = Terminal::new(40, 5, 100);
    // A still image: never a wakeup.
    t.feed(&apc("a=T,f=32,s=8,v=16,i=9,q=2", &rgba(8, 16, RED)));
    assert_eq!(t.animate(0, true), None);
    assert_eq!(t.animate(0, false), None);
    t.feed(b"\r\n");
    t.feed(&apc("a=T,f=32,s=8,v=16,i=1,q=2", &rgba(8, 16, RED)));
    t.feed(&apc("a=f,f=32,s=8,v=16,i=1,z=10,q=2", &rgba(8, 16, GREEN)));
    t.feed(&apc("a=a,i=1,r=1,z=10,s=3,q=2", b""));
    assert_eq!(t.animate(0, true), Some(10));
    t.animate(10, true);
    assert_eq!(px0(&t, 1), GREEN);
    // Scroll the image out of the viewport (into the scrollback): it stops moving and asks
    // for no wakeups, then resumes when scrolled back.
    t.feed(&b"\r\n".repeat(10));
    assert_eq!(t.animate(20, true), None);
    assert_eq!(t.animate(1000, true), None);
    assert_eq!(px0(&t, 1), GREEN);
    // Without visibility the same image does move.
    assert_eq!(t.animate(2000, false), Some(2010));
    t.animate(2010, false);
    assert_eq!(px0(&t, 1), RED);
}

#[test]
fn placeholder_images_count_as_visible() {
    let mut t = Terminal::new(40, 5, 100);
    t.feed(&apc("a=t,f=32,s=1,v=1,i=1,q=2", &RED));
    t.feed(&apc("a=f,f=32,s=1,v=1,i=1,z=10,q=2", &GREEN));
    t.feed(&apc("a=a,i=1,r=1,z=10,s=3,q=2", b""));
    t.feed(&apc("a=p,U=1,i=1,c=1,r=1,q=2", b""));
    // Not on screen yet.
    assert_eq!(t.animate(0, true), None);
    // Foreground colour 1 = image id 1, then U+10EEEE.
    t.feed("\x1b[38;5;1m\u{10EEEE}\x1b[m".as_bytes());
    assert_eq!(t.animate(0, true), Some(10));
}

#[test]
fn snapshot_round_trip_keeps_frames_and_playback() {
    let mut t = three_frames();
    t.feed(&apc("a=a,i=1,r=1,z=50,v=3,s=3,c=2,q=2", b""));
    let snap = t.snapshot();
    let mut u = Terminal::new(t.cols(), t.rows(), t.scrollback_limit());
    let ev = u.feed(&snap);
    assert!(replies(&ev).is_empty(), "snapshots are quiet");
    let (a, b) = (anim(&t, 1), anim(&u, 1));
    assert_eq!(a.frames.len(), b.frames.len());
    for (x, y) in a.frames.iter().zip(&b.frames) {
        assert_eq!(x.gap, y.gap);
        assert_eq!(x.rgba, y.rgba);
    }
    assert_eq!((b.current, b.state, b.loops), (1, AnimState::Running, 3));
    assert_eq!(px0(&u, 1), GREEN);
    // And it plays on from there.
    assert_eq!(u.animate(0, true), Some(100));
    u.animate(100, true);
    assert_eq!(px0(&u, 1), BLUE);
    assert_eq!(
        t.graphics().placements()[0].line,
        u.graphics().placements()[0].line
    );
}

#[test]
fn relative_placements() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(b"\x1b[3;5H");
    t.feed(&apc("a=T,f=32,s=16,v=16,i=1,p=1,q=2", &rgba(16, 16, RED)));
    let cur = cursor(&t);
    t.feed(&apc("a=t,f=32,s=8,v=16,i=2,q=2", &rgba(8, 16, GREEN)));
    // Child 3 cells right and 1 up of the parent's top-left; the cursor does not move.
    let ev = t.feed(&apc("a=p,i=2,p=5,P=1,Q=1,H=3,V=-1", b""));
    assert_eq!(replies(&ev), vec!["\x1b_Gi=2,p=5;OK\x1b\\"]);
    assert_eq!(cursor(&t), cur);
    let find = |t: &Terminal, i: u32| {
        t.graphics()
            .placements()
            .iter()
            .find(|p| p.image_id == i)
            .map(|p| (p.line, p.col))
    };
    let (pl, pc) = find(&t, 1).unwrap();
    assert_eq!(find(&t, 2), Some((pl - 1, pc + 3)));
    // A grandchild.
    t.feed(&apc("a=p,i=2,p=6,P=2,Q=5,H=-1,V=2,q=2", b""));
    let gc = t
        .graphics()
        .placements()
        .iter()
        .find(|p| p.id == 6)
        .map(|p| (p.line, p.col));
    assert_eq!(gc, Some((pl + 1, pc + 2)));
    // Moving the parent moves the group.
    t.feed(b"\x1b[5;1H");
    t.feed(&apc("a=p,i=1,p=1,C=1,q=2", b""));
    let (nl, nc) = find(&t, 1).unwrap();
    assert_eq!((nc, find(&t, 2)), (0, Some((nl - 1, 3))));
    // Snapshot keeps the links.
    let snap = t.snapshot();
    let mut u = Terminal::new(40, 10, 100);
    u.feed(&snap);
    let key = |t: &Terminal| {
        let mut v: Vec<_> = t
            .graphics()
            .placements()
            .iter()
            .map(|p| (p.image_id, p.id, p.line, p.col, p.parent, p.rel))
            .collect();
        v.sort();
        v
    };
    assert_eq!(key(&t), key(&u));
    // Errors.
    let ev = t.feed(&apc("a=p,i=2,p=7,P=1,Q=99", b""));
    assert!(replies(&ev)[0].contains("ENOPARENT"));
    let ev = t.feed(&apc("a=p,i=1,p=1,P=2,Q=6", b""));
    assert!(replies(&ev)[0].contains("ECYCLE"));
    let ev = t.feed(&apc("a=p,i=2,p=8,U=1,P=1,Q=1", b""));
    assert!(replies(&ev)[0].contains("EINVAL"));
    // Deleting the parent deletes the group (and with D=I the child's image).
    t.feed(&apc("a=d,d=I,i=1,q=2", b""));
    assert!(t.graphics().placements().is_empty());
    assert!(t.graphics().image(2).is_none());
}

#[test]
fn relative_chain_depth_is_limited() {
    let mut t = Terminal::new(40, 10, 100);
    t.feed(&apc("a=T,f=32,s=1,v=1,i=1,p=1,q=2", &RED));
    let mut last = String::new();
    for p in 2..=12 {
        let ev = t.feed(&apc(&format!("a=p,i=1,p={p},P=1,Q={}", p - 1), b""));
        last = replies(&ev).pop().unwrap();
        if last.contains("ETOODEEP") {
            assert!(p >= 10, "chains of 8 relative placements work");
            break;
        }
    }
    assert!(last.contains("ETOODEEP"));
}

fn sixel_red() -> &'static [u8] {
    b"\x1bPq#1;2;100;0;0#1~~~~-~~~~\x1b\\"
}

#[test]
fn decsdm_survives_a_snapshot_without_images() {
    let mut t = Terminal::new(40, 10, 50);
    t.feed(b"\x1b[?80h");
    let snap = t.snapshot();
    let mut u = Terminal::new(40, 10, 50);
    u.feed(&snap);
    assert_eq!(replies(&u.feed(b"\x1b[?80$p")), vec!["\x1b[?80;1$y"]);
    assert_eq!(replies(&t.feed(b"\x1bc\x1b[?80$p")), vec!["\x1b[?80;2$y"]);
}

#[test]
fn decsdm_draws_sixels_at_the_top_left_without_moving_the_cursor() {
    let mut t = Terminal::new(40, 10, 50);
    t.feed(b"\x1b[5;7H\x1b[?80h");
    let ev = t.feed(b"\x1b[?80$p");
    assert_eq!(replies(&ev), vec!["\x1b[?80;1$y"]);
    t.feed(sixel_red());
    assert_eq!(cursor(&t), (4, 6));
    let p = t.graphics().placements()[0].clone();
    assert_eq!(p.col, 0);
    assert_eq!(t.visible_images()[0].row, 0);
    // Snapshot keeps the mode.
    let snap = t.snapshot();
    let mut u = Terminal::new(40, 10, 50);
    u.feed(&snap);
    let ev = u.feed(b"\x1b[?80$p");
    assert_eq!(replies(&ev), vec!["\x1b[?80;1$y"]);
    // Reset: scrolling again.
    t.feed(b"\x1b[?80l");
    t.feed(sixel_red());
    assert_eq!(cursor(&t), (5, 6));
}

fn gif(frames: &[[u8; 3]], delay: u16, repeat: Option<gif::Repeat>) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let palette: Vec<u8> = frames.iter().flatten().copied().collect();
        let mut enc = gif::Encoder::new(&mut buf, 2, 2, &palette).unwrap();
        if let Some(r) = repeat {
            enc.set_repeat(r).unwrap();
        }
        for i in 0..frames.len() {
            let f = gif::Frame {
                width: 2,
                height: 2,
                delay,
                buffer: std::borrow::Cow::Owned(vec![i as u8; 4]),
                ..gif::Frame::default()
            };
            enc.write_frame(&f).unwrap();
        }
    }
    buf
}

#[test]
fn iterm_gif_animates() {
    let mut t = Terminal::new(40, 10, 50);
    let g = gif(
        &[[255, 0, 0], [0, 255, 0], [0, 0, 255]],
        5,
        Some(gif::Repeat::Infinite),
    );
    t.feed(format!("\x1b]1337;File=inline=1:{}\x07", b64(&g)).as_bytes());
    let id = t.graphics().placements()[0].image_id;
    let a = anim(&t, id);
    assert_eq!(a.frames.len(), 3);
    assert_eq!(a.frames[0].gap, 50);
    assert_eq!((a.state, a.loops), (AnimState::Running, 1));
    assert_eq!(px0(&t, id), RED);
    assert_eq!(t.animate(0, true), Some(50));
    t.animate(50, true);
    assert_eq!(px0(&t, id), GREEN);
    // No loop extension: plays once, then no wakeups.
    let g = gif(&[[255, 0, 0], [0, 255, 0]], 0, None);
    let mut t = Terminal::new(40, 10, 50);
    t.feed(format!("\x1b]1337;File=inline=1:{}\x07", b64(&g)).as_bytes());
    let id = t.graphics().placements()[0].image_id;
    assert_eq!(anim(&t, id).frames[0].gap, 100, "0 delay becomes 100 ms");
    assert_eq!(t.animate(0, true), Some(100));
    t.animate(100, true);
    assert_eq!(px0(&t, id), GREEN);
    assert_eq!(t.animate(200, true), None);
    // Snapshot of a decoded GIF (no PNG kept) round-trips its frames.
    let snap = t.snapshot();
    let mut u = Terminal::new(40, 10, 50);
    u.feed(&snap);
    assert_eq!(anim(&u, id).frames.len(), 2);
}

#[test]
fn global_budget_evicts_least_recently_used_across_terminals() {
    let b = Budget::new(3 * 64 * 4);
    let mut t1 = Terminal::new(40, 10, 50);
    let mut t2 = Terminal::new(40, 10, 50);
    t1.set_graphics_budget(b.clone());
    t2.set_graphics_budget(b.clone());
    t1.feed(&apc("a=T,f=32,s=8,v=8,i=1,q=2", &rgba(8, 8, RED)));
    t1.feed(&apc("a=T,f=32,s=8,v=8,i=2,q=2", &rgba(8, 8, RED)));
    t2.feed(&apc("a=T,f=32,s=8,v=8,i=1,q=2", &rgba(8, 8, RED)));
    assert_eq!(b.total(), 3 * 256);
    // A fourth image in t2: t1's image 1 is the oldest; t1 frees it on its next parse.
    t2.feed(&apc("a=T,f=32,s=8,v=8,i=2,q=2", &rgba(8, 8, RED)));
    assert_eq!(b.total(), 3 * 256);
    assert!(t1.graphics().image(1).is_some());
    t1.feed(b"x");
    assert!(t1.graphics().image(1).is_none());
    assert!(t1.graphics().image(2).is_some());
    assert_eq!(t1.graphics().total_bytes(), 256);
    // Memory pressure: trim to one image.
    b.trim_to(256);
    t1.feed(b"x");
    t2.animate(0, true);
    let left = t1.graphics().images().count() + t2.graphics().images().count();
    assert_eq!(left, 1);
    // A dropped terminal leaves the ledger.
    drop(t2);
    assert_eq!(b.total(), t1.graphics().total_bytes());
}
