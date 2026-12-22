//! Case registry, runner and scoreboard.

use std::fmt::Write as _;
use std::panic;
use std::sync::{Arc, Mutex};

/// Coverage areas, in scoreboard order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    /// CUP/HVP/CUU/CUD/CUF/CUB/CNL/CPL/CHA/HPA/HPR/VPA/VPR, BS/CR/LF/IND/NEL/RI, DECSC/DECRC.
    Cursor,
    /// DECSTBM, DECOM, DECSLRM/DECLRMM, scrolling (SU/SD) inside margins.
    Margins,
    /// ED, EL, ECH, ICH, DCH, IL, DL, REP, IRM, DECALN.
    EraseInsert,
    /// HT, HTS, TBC, CHT, CBT.
    Tabs,
    /// SCS (G0-G3), SI/SO, DEC special graphics.
    Charsets,
    /// SGR, including underline styles and colours 58/59.
    Sgr,
    /// DECSET/DECRST and SM/RM behaviour.
    Modes,
    /// DECRQM replies.
    Decrqm,
    /// DA1/DA2/DA3, DSR/CPR/DECXCPR, XTVERSION, DECRQSS.
    Reports,
    /// OSC 4/10/11/12/104/110-112 colour queries and sets.
    Colors,
    /// XTWINOPS (CSI t) policy, title stack.
    Winops,
    /// Bracketed paste, focus events, mouse encodings.
    Input,
    /// Kitty keyboard protocol flags.
    Kitty,
    /// Synchronized output (mode 2026).
    Sync,
    /// Character width and grapheme clusters (Unicode tables).
    Width,
    /// RIS, DECSTR.
    Reset,
    /// vttest-style whole-screen checks.
    Vttest,
    /// Round trips through a real kernel PTY.
    Pty,
}

impl Area {
    pub const ALL: [Area; 18] = [
        Area::Cursor,
        Area::Margins,
        Area::EraseInsert,
        Area::Tabs,
        Area::Charsets,
        Area::Sgr,
        Area::Modes,
        Area::Decrqm,
        Area::Reports,
        Area::Colors,
        Area::Winops,
        Area::Input,
        Area::Kitty,
        Area::Sync,
        Area::Width,
        Area::Reset,
        Area::Vttest,
        Area::Pty,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Area::Cursor => "Cursor movement",
            Area::Margins => "Margins and scrolling (DECSTBM, DECOM, DECSLRM)",
            Area::EraseInsert => "Erase / insert / delete",
            Area::Tabs => "Tabs",
            Area::Charsets => "Character sets",
            Area::Sgr => "SGR (incl. underline styles, 58/59)",
            Area::Modes => "DECSET / SM modes",
            Area::Decrqm => "DECRQM",
            Area::Reports => "Device reports (DA, DSR, CPR, XTVERSION, DECRQSS)",
            Area::Colors => "OSC colour queries and sets",
            Area::Winops => "XTWINOPS policy",
            Area::Input => "Paste, focus, mouse encodings",
            Area::Kitty => "Kitty keyboard flags",
            Area::Sync => "Synchronized output (2026)",
            Area::Width => "Character width and graphemes",
            Area::Reset => "RIS / DECSTR",
            Area::Vttest => "vttest-style screens",
            Area::Pty => "Real PTY round trips",
        }
    }
}

/// What a case is expected to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    /// Must pass; xterm behaviour.
    Pass,
    /// Must pass; checks a deliberate difference from xterm (security rule or documented
    /// choice). The text says which.
    Policy(&'static str),
    /// The feature is not supported. The case checks the documented fallback (the sequence is
    /// ignored without side effects, DECRQM says 0, ...), so it must pass too.
    Unsupported(&'static str),
    /// A real failure we know about and have not fixed. Must fail; if it starts passing the
    /// runner says so, so it gets promoted.
    KnownFail(&'static str),
}

pub struct Case {
    pub area: Area,
    pub name: &'static str,
    pub expect: Expect,
    pub run: fn(),
}

/// `case!(Area, Expect, fn_name)`.
#[macro_export]
macro_rules! case {
    ($area:ident, $expect:expr, $f:ident) => {
        $crate::suite::Case {
            area: $crate::suite::Area::$area,
            name: stringify!($f),
            expect: $expect,
            run: $f,
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail,
}

pub struct Result {
    pub area: Area,
    pub name: &'static str,
    pub expect: Expect,
    pub outcome: Outcome,
    pub message: String,
}

impl Result {
    /// Does the outcome match the expectation?
    pub fn ok(&self) -> bool {
        match self.expect {
            Expect::KnownFail(_) => self.outcome == Outcome::Fail,
            _ => self.outcome == Outcome::Pass,
        }
    }
}

/// Run one case, catching its panic message.
pub fn run_case(c: &Case) -> Result {
    let msg: Arc<Mutex<String>> = Arc::default();
    let sink = msg.clone();
    let prev = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let text = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_owned()
        };
        let at = info
            .location()
            .map(|l| format!(" at {}:{}", l.file(), l.line()))
            .unwrap_or_default();
        if let Ok(mut m) = sink.lock() {
            *m = format!("{text}{at}");
        }
    }));
    let outcome = match panic::catch_unwind(c.run) {
        Ok(()) => Outcome::Pass,
        Err(_) => Outcome::Fail,
    };
    panic::set_hook(prev);
    let message = msg.lock().map(|m| m.clone()).unwrap_or_default();
    Result {
        area: c.area,
        name: c.name,
        expect: c.expect,
        outcome,
        message,
    }
}

#[derive(Default, Clone, Copy)]
pub struct Tally {
    pub pass: usize,
    pub policy: usize,
    pub fail: usize,
    pub unsupported: usize,
}

pub fn tally(results: &[Result], area: Area) -> Tally {
    let mut t = Tally::default();
    for r in results.iter().filter(|r| r.area == area) {
        match (r.expect, r.outcome) {
            (Expect::Pass, Outcome::Pass) => t.pass += 1,
            (Expect::Policy(_), Outcome::Pass) => t.policy += 1,
            (Expect::Unsupported(_), Outcome::Pass) => t.unsupported += 1,
            // A known failure, or anything not behaving as expected, counts as failed.
            (Expect::KnownFail(_), Outcome::Pass) => t.pass += 1,
            _ => t.fail += 1,
        }
    }
    t
}

/// Markdown scoreboard (the generated part of docs/conformance.md).
pub fn scoreboard(results: &[Result]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "| Area | Passed | Passed (policy) | Failed | Not supported | Cases |\n|---|---:|---:|---:|---:|---:|"
    );
    let mut all = Tally::default();
    for area in Area::ALL {
        let t = tally(results, area);
        let n = t.pass + t.policy + t.fail + t.unsupported;
        if n == 0 {
            continue;
        }
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} | {n} |",
            area.title(),
            t.pass,
            t.policy,
            t.fail,
            t.unsupported
        );
        all.pass += t.pass;
        all.policy += t.policy;
        all.fail += t.fail;
        all.unsupported += t.unsupported;
    }
    let n = all.pass + all.policy + all.fail + all.unsupported;
    let _ = writeln!(
        s,
        "| **Total** | **{}** | **{}** | **{}** | **{}** | **{n}** |",
        all.pass, all.policy, all.fail, all.unsupported
    );
    for (head, pick) in [
        ("Known failures", 0u8),
        ("Not supported (the fallback is tested)", 1),
        ("Deliberate differences from xterm (policy)", 2),
    ] {
        let rows: Vec<&Result> = results
            .iter()
            .filter(|r| {
                matches!(
                    (pick, r.expect),
                    (0, Expect::KnownFail(_))
                        | (1, Expect::Unsupported(_))
                        | (2, Expect::Policy(_))
                )
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(s, "\n**{head}**\n");
        for area in Area::ALL {
            for r in rows.iter().filter(|r| r.area == area) {
                let why = match r.expect {
                    Expect::KnownFail(w) | Expect::Unsupported(w) | Expect::Policy(w) => w,
                    Expect::Pass => "",
                };
                let _ = writeln!(s, "- {} `{}`: {why}", area.title(), r.name);
            }
        }
    }
    s
}

pub const START: &str = "<!-- scoreboard:start (generated by `LB_CONFORMANCE_WRITE=1 cargo test -p lb_conformance`) -->";
pub const END: &str = "<!-- scoreboard:end -->";

/// Replace the generated section of `doc` (between the markers) with `board`.
pub fn splice(doc: &str, board: &str) -> Option<String> {
    let a = doc.find(START)?;
    let b = doc.find(END)?;
    if b < a {
        return None;
    }
    Some(format!("{}{START}\n\n{board}\n{}", &doc[..a], &doc[b..]))
}
