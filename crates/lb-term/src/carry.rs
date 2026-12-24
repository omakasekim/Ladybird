//! What a [`snapshot`](Terminal::snapshot) does not tell, for a server that goes on with the terminals
//! of another one (docs/ARCHITECTURE.md, "Replacing the server while programs run").
//!
//! A snapshot is for a terminal of its own: lines are counted from its first one there, and command
//! blocks belong to whoever saw their marks. The next server has to go on counting where the last one
//! stopped, because clients, questions and plans know lines and blocks by their numbers.

use crate::{Block, MAX_BLOCKS, QueryColors, Terminal};
use serde::{Deserialize, Serialize};

/// See [`Terminal::carry`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Carry {
    /// Absolute number of the first row of the primary screen.
    pub top: i64,
    pub blocks: Vec<Block>,
    /// The command that runs, or is being typed.
    pub open: Option<Block>,
    pub next_block: u64,
    /// Where the text of the command being typed begins: line and column.
    pub command_at: Option<(i64, usize)>,
    /// The program speaks OSC 133.
    pub integration: bool,
    /// How often the scrollback was cleared.
    pub clears: u64,
    pub cell_px: Option<(u16, u16)>,
    pub colors: Option<QueryColors>,
}

impl Terminal {
    /// Everything about this terminal that is not in its [`snapshot`](Self::snapshot).
    pub fn carry(&self) -> Carry {
        Carry {
            top: self.top_abs(),
            blocks: self.shell.blocks.iter().cloned().collect(),
            open: self.shell.open.clone(),
            next_block: self.shell.next_id,
            command_at: self.shell.cmd_at,
            integration: self.shell.seen,
            clears: self.extra.clears,
            cell_px: Some(self.cell_px),
            colors: Some(self.query_colors),
        }
    }

    /// Go on as the terminal that `carry` is of. For one that was given the snapshot of the same moment
    /// ([`feed_snapshot`](Self::feed_snapshot)) and nothing else.
    ///
    /// ```
    /// use lb_term::Terminal;
    /// let mut a = Terminal::new(20, 2, 2);
    /// a.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07seq 9\r\n\x1b]133;C\x071\r\n2\r\n3\r\n4\r\n5\r\n6");
    /// let mut b = Terminal::new(20, 2, 2);
    /// b.feed_snapshot(&a.snapshot());
    /// b.take_on(a.carry());
    /// assert_eq!(b.first_abs_line(), a.first_abs_line());
    /// assert_eq!(b.blocks(), a.blocks());
    /// ```
    pub fn take_on(&mut self, carry: Carry) {
        if let Some((w, h)) = carry.cell_px {
            self.set_cell_pixels(w, h);
        }
        if let Some(c) = carry.colors {
            self.set_query_colors(c);
        }
        // Every line keeps its number. There cannot be more stored lines than were counted.
        let by = carry.top.saturating_sub(self.top_abs()).max(0);
        self.extra.evicted = self.extra.evicted.saturating_add_signed(by);
        self.gfx.shift_lines(by);
        self.extra.clears = carry.clears;
        let skip = carry.blocks.len().saturating_sub(MAX_BLOCKS);
        self.shell.blocks = carry.blocks.into_iter().skip(skip).collect();
        self.shell.open = carry.open;
        self.shell.next_id = carry.next_block;
        self.shell.cmd_at = carry.command_at;
        self.shell.seen = carry.integration;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal and the one that goes on with it, after the way through JSON.
    fn next(a: &mut Terminal, scrollback: usize) -> Terminal {
        let mut b = Terminal::new(a.cols(), a.rows(), scrollback);
        b.feed_snapshot(&a.snapshot());
        let carry = serde_json::to_string(&a.carry()).unwrap();
        b.take_on(serde_json::from_str(&carry).unwrap());
        b
    }

    /// The clock goes on between the two that are compared.
    fn without_times(blocks: Vec<Block>) -> Vec<Block> {
        let plain = |b: Block| Block {
            started_ms: b.started_ms.map(|_| 0),
            ended_ms: b.ended_ms.map(|_| 0),
            ..b
        };
        blocks.into_iter().map(plain).collect()
    }

    fn same(a: &mut Terminal, b: &mut Terminal, when: &str) {
        assert_eq!(a.difference(b, true), None, "{when}");
        let (x, y) = (without_times(a.blocks()), without_times(b.blocks()));
        assert_eq!(x, y, "{when}");
        assert_eq!(a.times_cleared(), b.times_cleared(), "{when}");
        assert_eq!(
            a.has_shell_integration(),
            b.has_shell_integration(),
            "{when}"
        );
    }

    /// One command after the other in a shell, some of them longer than the scrollback; an image and
    /// a full-screen program in between. Cut at every step, the terminal after the cut is the same,
    /// and stays the same with what comes then.
    #[test]
    fn lines_and_blocks_keep_their_numbers() {
        let mut steps: Vec<Vec<u8>> = Vec::new();
        for i in 0..12 {
            steps.push(b"\x1b]133;A\x07$ ".to_vec());
            steps.push(format!("\x1b]133;B\x07seq {i}").into_bytes());
            steps.push(b"\r\n\x1b]133;C\x07".to_vec());
            let lines: String = (0..i * 3).map(|n| format!("{i}.{n}\r\n")).collect();
            steps.push(lines.into_bytes());
            if i == 5 {
                // A sixel, 12 rows of pixels high.
                steps.push(b"\x1bPq#0;2;90;0;0#0!20~-!20~\x1b\\\r\n".to_vec());
            }
            if i == 7 {
                steps.push(b"\x1b[?1049h\x1b[2Jfull screen".to_vec());
                steps.push(b"\x1b[3;1Hmore\x1b[?1049l".to_vec());
            }
            if i == 9 {
                steps.push(b"\x1b[3J".to_vec());
            }
            steps.push(format!("\x1b]133;D;{}\x07", i % 3).into_bytes());
        }
        for cut in 0..steps.len() {
            let mut a = Terminal::new(30, 6, 20);
            for s in &steps[..cut] {
                a.feed(s);
            }
            let mut b = next(&mut a, 20);
            same(&mut a, &mut b, &format!("cut at {cut}"));
            for (i, s) in steps[cut..].iter().enumerate() {
                let (x, y) = (a.feed(s), b.feed(s));
                // The same events, with the same numbers of blocks.
                assert_eq!(x, y, "cut at {cut}, step {i}");
            }
            same(&mut a, &mut b, &format!("cut at {cut}, at the end"));
        }
    }

    #[test]
    fn what_programs_ask_for_gets_the_same_answer() {
        let mut a = Terminal::new(30, 6, 20);
        a.set_cell_pixels(9, 21);
        a.set_query_colors(QueryColors {
            fg: [1, 2, 3],
            ..QueryColors::default()
        });
        let mut b = next(&mut a, 20);
        for ask in [&b"\x1b[14t"[..], b"\x1b]10;?\x07", b"\x1b[16t"] {
            assert_eq!(a.feed(ask), b.feed(ask));
        }
        assert_eq!(b.cell_pixels(), (9, 21));
    }

    #[test]
    fn a_document_without_it_changes_nothing() {
        let mut a = Terminal::new(20, 3, 10);
        a.feed(b"one\r\ntwo\r\nthree\r\nfour");
        let mut b = Terminal::new(20, 3, 10);
        b.feed_snapshot(&a.snapshot());
        b.take_on(serde_json::from_str("{}").unwrap());
        assert_eq!(a.difference(&mut b, false), None);
        assert_eq!(b.cell_pixels(), (8, 16));
    }
}
