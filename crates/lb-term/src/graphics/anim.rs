//! Image animation: frames, gaps and playback state (kitty `a=f` / `a=a` / `a=c`, and GIFs sent
//! as iTerm2 inline images).
//!
//! Every frame is a full canvas (image width x height, RGBA). Frame 1 is the root image. The
//! terminal never advances frames on its own: renderers call [`Anim::advance`] (through
//! `Terminal::animate`) with their own clock, so a server terminal costs no wakeups and a GUI
//! only animates what it shows. Snapshots carry the frames and the playback state.

use std::sync::Arc;

/// Gap of a new frame when the program gives none (kitty).
pub const DEFAULT_GAP_MS: i32 = 40;

#[derive(Clone, Debug)]
pub struct Frame {
    pub rgba: Arc<[u8]>,
    /// Milliseconds this frame is shown. `<= 0`: gapless (skipped while playing).
    pub gap: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimState {
    /// `s=1` (and the initial state of kitty images).
    Stopped,
    /// `s=2`: plays, and waits at the last frame for more frames.
    Loading,
    /// `s=3`: plays and loops.
    Running,
}

impl AnimState {
    pub fn code(self) -> u32 {
        match self {
            AnimState::Stopped => 1,
            AnimState::Loading => 2,
            AnimState::Running => 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Anim {
    pub frames: Vec<Frame>,
    /// Index of the frame shown.
    pub current: usize,
    pub state: AnimState,
    /// kitty `v`: 0 = not set (infinite), 1 = infinite, n = loop n - 1 times.
    pub loops: u32,
    /// Times playback wrapped from the last frame to the first.
    pub loops_done: u32,
    /// When the current frame ends, on the caller's clock (ms). `None`: not scheduled yet.
    pub(crate) due: Option<u64>,
    /// Reached the end (loop count spent, or loading mode at the last frame): no wakeups until
    /// a frame or a control command arrives.
    pub(crate) parked: bool,
}

impl Anim {
    pub(crate) fn new(root: Arc<[u8]>) -> Anim {
        Anim {
            frames: vec![Frame { rgba: root, gap: 0 }],
            current: 0,
            state: AnimState::Stopped,
            loops: 0,
            loops_done: 0,
            due: None,
            parked: false,
        }
    }

    /// Bytes held by the frames.
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.rgba.len()).sum()
    }

    /// Whether advancing could ever change the frame (playing, and at least two frames with a
    /// gap, or one with a gap plus a gapless one to land on).
    pub fn playing(&self) -> bool {
        self.state != AnimState::Stopped
            && !self.parked
            && self.frames.len() > 1
            && self.frames.iter().any(|f| f.gap > 0)
    }

    /// Next frame index to show after `current`, skipping gapless frames, handling loops. `None`
    /// = stay (stopped at the end, waiting for more frames, or nothing to land on).
    fn next_index(&mut self) -> Option<usize> {
        let n = self.frames.len();
        let mut i = self.current;
        for _ in 0..n {
            if i + 1 >= n {
                match self.state {
                    AnimState::Stopped | AnimState::Loading => return None,
                    AnimState::Running => {
                        if self.loops > 1 && self.loops_done + 1 >= self.loops {
                            return None;
                        }
                        self.loops_done = self.loops_done.saturating_add(1);
                        i = 0;
                    }
                }
            } else {
                i += 1;
            }
            if self.frames[i].gap > 0 {
                return Some(i);
            }
        }
        None
    }

    fn gap_of(&self, i: usize) -> u64 {
        self.frames.get(i).map_or(0, |f| f.gap.max(0) as u64)
    }

    /// Advance to `now` (ms). Returns (frame changed, when to call again).
    pub fn advance(&mut self, now: u64) -> (bool, Option<u64>) {
        if !self.playing() {
            self.due = None;
            return (false, None);
        }
        let due = *self
            .due
            .get_or_insert_with(|| now + self.frames[self.current].gap.max(0) as u64);
        if now < due {
            return (false, Some(due));
        }
        let start = self.current;
        let mut t = due;
        let mut steps = 0usize;
        loop {
            let Some(i) = self.next_index() else {
                self.due = None;
                self.parked = true;
                return (self.current != start, None);
            };
            self.current = i;
            t += self.gap_of(i);
            steps += 1;
            if t > now {
                break;
            }
            if steps > self.frames.len() {
                // Far behind (the image was hidden, or the clock jumped): resync, don't race.
                t = now + self.gap_of(i);
                break;
            }
        }
        self.due = Some(t);
        (self.current != start, Some(t))
    }

    /// Forget the schedule (state changed, image hidden): the next `advance` starts afresh.
    pub(crate) fn reschedule(&mut self) {
        self.due = None;
        self.parked = false;
    }
}

/// Alpha-blend (straight alpha, "over") or copy `src` (`sw` x `sh`, starting at pixel
/// (`sx`, `sy`) of a `src_w`-wide buffer) onto `dst` (`dst_w` wide) at (`dx`, `dy`). `w` x `h`
/// is the rectangle; callers make sure it is inside both buffers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose(
    dst: &mut [u8],
    dst_w: u32,
    (dx, dy): (u32, u32),
    src: &[u8],
    src_w: u32,
    (sx, sy): (u32, u32),
    (w, h): (u32, u32),
    replace: bool,
) {
    let (dst_w, src_w) = (dst_w as usize, src_w as usize);
    for row in 0..h as usize {
        let d0 = ((dy as usize + row) * dst_w + dx as usize) * 4;
        let s0 = ((sy as usize + row) * src_w + sx as usize) * 4;
        let len = w as usize * 4;
        let (Some(d), Some(s)) = (dst.get_mut(d0..d0 + len), src.get(s0..s0 + len)) else {
            return;
        };
        if replace {
            d.copy_from_slice(s);
            continue;
        }
        for (dp, sp) in d
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(s.as_chunks::<4>().0)
        {
            blend(dp, sp);
        }
    }
}

/// `src` over `dst`, straight alpha, 8-bit.
#[inline]
fn blend(d: &mut [u8], s: &[u8]) {
    let sa = u32::from(s[3]);
    if sa == 255 {
        d.copy_from_slice(s);
        return;
    }
    if sa == 0 {
        return;
    }
    let da = u32::from(d[3]);
    // out_a = sa + da * (1 - sa), in 0..=255*255.
    let oa = sa * 255 + da * (255 - sa);
    if oa == 0 {
        d.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for k in 0..3 {
        let c = u32::from(s[k]) * sa * 255 + u32::from(d[k]) * da * (255 - sa);
        d[k] = ((c + oa / 2) / oa) as u8;
    }
    d[3] = ((oa + 127) / 255) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anim(gaps: &[i32]) -> Anim {
        let mut a = Anim::new(Arc::from(vec![0u8; 4]));
        a.frames[0].gap = gaps[0];
        for &g in &gaps[1..] {
            a.frames.push(Frame {
                rgba: Arc::from(vec![0u8; 4]),
                gap: g,
            });
        }
        a
    }

    #[test]
    fn stopped_never_schedules() {
        let mut a = anim(&[10, 10]);
        assert_eq!(a.advance(0), (false, None));
        assert_eq!(a.advance(1000), (false, None));
    }

    #[test]
    fn running_steps_by_gap_and_loops() {
        let mut a = anim(&[10, 20, 30]);
        a.state = AnimState::Running;
        assert_eq!(a.advance(0), (false, Some(10)));
        assert_eq!(a.advance(9), (false, Some(10)));
        assert_eq!(a.advance(10), (true, Some(30)));
        assert_eq!(a.current, 1);
        assert_eq!(a.advance(30), (true, Some(60)));
        assert_eq!(a.current, 2);
        assert_eq!(a.advance(60), (true, Some(70)));
        assert_eq!((a.current, a.loops_done), (0, 1));
    }

    #[test]
    fn gapless_frames_are_skipped() {
        let mut a = anim(&[10, -1, 0, 10]);
        a.state = AnimState::Running;
        a.advance(0);
        a.advance(10);
        assert_eq!(a.current, 3);
    }

    #[test]
    fn loop_count_stops_at_the_last_frame() {
        // v=2: loop once, i.e. play twice.
        let mut a = anim(&[10, 10]);
        a.state = AnimState::Running;
        a.loops = 2;
        let mut now = 0;
        let mut next = a.advance(now).1;
        while let Some(t) = next {
            now = t;
            next = a.advance(now).1;
            assert!(now < 1000);
        }
        assert_eq!((a.current, a.loops_done), (1, 1));
        assert_eq!(now, 40);
    }

    #[test]
    fn loading_waits_at_the_end() {
        let mut a = anim(&[10, 10]);
        a.state = AnimState::Loading;
        assert_eq!(a.advance(0), (false, Some(10)));
        assert_eq!(a.advance(10), (true, Some(20)));
        // At the end: nothing to wake up for until a frame arrives.
        assert_eq!(a.advance(100), (false, None));
        assert_eq!(a.advance(500), (false, None));
        a.frames.push(Frame {
            rgba: Arc::from(vec![0u8; 4]),
            gap: 10,
        });
        a.reschedule();
        assert_eq!(a.advance(600), (false, Some(610)));
        assert_eq!(a.advance(610), (true, Some(620)));
        assert_eq!(a.current, 2);
    }

    #[test]
    fn far_behind_resyncs_instead_of_racing() {
        let mut a = anim(&[10, 10, 10]);
        a.state = AnimState::Running;
        a.advance(0);
        let (_, next) = a.advance(1_000_000);
        assert_eq!(next, Some(1_000_010));
    }

    #[test]
    fn all_gapless_does_not_play() {
        let mut a = anim(&[0, -1]);
        a.state = AnimState::Running;
        assert_eq!(a.advance(0), (false, None));
    }

    #[test]
    fn blend_and_replace() {
        let mut d = vec![0, 0, 255, 255];
        compose(
            &mut d,
            1,
            (0, 0),
            &[255, 0, 0, 128],
            1,
            (0, 0),
            (1, 1),
            false,
        );
        assert!(d[0] > 120 && d[0] < 135 && d[2] > 120 && d[2] < 135 && d[3] == 255);
        compose(&mut d, 1, (0, 0), &[1, 2, 3, 0], 1, (0, 0), (1, 1), true);
        assert_eq!(d, vec![1, 2, 3, 0]);
        // Over transparent: the colour of the source, its alpha.
        let mut d = vec![0, 0, 0, 0];
        compose(
            &mut d,
            1,
            (0, 0),
            &[200, 100, 50, 100],
            1,
            (0, 0),
            (1, 1),
            false,
        );
        assert_eq!(d, vec![200, 100, 50, 100]);
    }
}
