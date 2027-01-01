//! What a program says about itself with OSC 7501, the Program Status Protocol (revision 0.4).
//!
//! Claude Code, the Antigravity CLI and others send it by themselves, in every terminal that answers
//! their question for it (docs/attention.md, "What a program says about itself"):
//!
//! ```text
//! ESC ] 7501 ; state=blocked:kind=permission:msg=<base64> ESC \      a report
//! ESC ] 7501 ; ? ESC \                                               do you know this?
//! ```
//!
//! [`read`] takes one sequence apart. [`Records`] keeps what was said: one record for the program itself and
//! one for each of its parts (`id=build/test`), each as its last report left it. Everything in a report was
//! written by a program, so it is checked as a whole before any of it counts, and text goes through
//! [`clean_text`].

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use lb_proto::model::StatusState;
use serde::{Deserialize, Serialize};

use crate::clean_text;

/// What a terminal says to `OSC 7501 ; ?`. Nothing of a report is ever sent back.
pub(crate) const ANSWER: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// From `ESC ]` to the end of `ESC \` or BEL.
pub(crate) const MAX_SEQUENCE: usize = 4096;
/// `ESC ] 7501 ;`
pub(crate) const HEAD_LEN: usize = 7;
const MAX_KEY: usize = 16;
const MAX_ID: usize = 128;
const MAX_SEGMENT: usize = 32;
const MAX_DEPTH: usize = 8;
/// The longest text, as base64 and as it is.
const MSG: (usize, usize) = (2732, 2048);
const TITLE: (usize, usize) = (256, 192);
/// So many records are kept for a pane. One more takes the place of the one that was quiet for longest.
const MAX_RECORDS: usize = 256;
/// Of a text so many characters are kept: it is shown in one row.
const SHOWN: usize = 200;

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// What a program is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Doing {
    Idle,
    Working,
    /// It cannot go on without the user.
    Blocked,
    Done,
    Error,
}

/// What a blocked program needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

/// One report: the record with this `id` is from now on exactly this. The program itself has no id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub doing: Doing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
}

/// What one sequence says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Report(Report),
    /// `state=clear`: the record with this id is gone, and all below it. Without an id, every record.
    Clear(String),
    /// `?`: the program asks whether the terminal knows the protocol.
    Question,
}

/// Reads what stands between `ESC ] 7501 ;` and the end of the sequence. `None`: it does not count.
///
/// ```
/// use lb_term::report::{Doing, Said, read};
/// let Some(Said::Report(r)) = read(b"state=working:title=QnVpbGQ=") else { panic!() };
/// assert_eq!((r.doing, r.title.as_deref()), (Doing::Working, Some("Build")));
/// assert_eq!(read(b"?"), Some(Said::Question));
/// assert_eq!(read(b"state=dancing"), None);
/// ```
pub fn read(body: &[u8]) -> Option<Said> {
    let body = body.trim_ascii();
    if body == b"?" {
        return Some(Said::Question);
    }
    if body.first() == Some(&b'?') {
        // The answer of a terminal, echoed or printed by somebody.
        return None;
    }
    let (mut state, mut id, mut kind, mut title, mut msg) = (None, None, None, None, None);
    for pair in body.split(|b| *b == b':') {
        let Some(eq) = pair.iter().position(|b| *b == b'=') else {
            continue;
        };
        let (key, value) = (pair[..eq].trim_ascii(), pair[eq + 1..].trim_ascii());
        if key.len() > MAX_KEY {
            return None;
        }
        // A key that comes twice counts as it came last. Whether a value is one is seen below: a bad `id` must not
        // turn the report into one of the program itself.
        match key {
            b"state" => state = Some(value),
            b"id" => id = Some(value),
            b"kind" => kind = Some(value),
            b"title" => title = Some(value),
            b"msg" => msg = Some(value),
            _ => {}
        }
    }
    let id = match id {
        Some(id) => read_id(id)?,
        None => String::new(),
    };
    let title = read_text(title, TITLE)?;
    let msg = read_text(msg, MSG)?;
    let doing = match state? {
        b"idle" => Doing::Idle,
        b"working" => Doing::Working,
        b"blocked" => Doing::Blocked,
        b"done" => Doing::Done,
        b"error" => Doing::Error,
        b"clear" => return Some(Said::Clear(id)),
        _ => return None,
    };
    let kind = kind.filter(|_| doing == Doing::Blocked);
    let kind = kind.and_then(|k| match k {
        b"permission" => Some(Kind::Permission),
        b"question" => Some(Kind::Question),
        b"auth" => Some(Kind::Auth),
        _ => None,
    });
    Some(Said::Report(Report {
        id,
        doing,
        kind,
        title,
        msg,
    }))
}

/// `build/test`. A report with an id that is none counts for nobody, and not for the program itself.
fn read_id(id: &[u8]) -> Option<String> {
    let segment = |s: &[u8]| {
        let fits = |b: &u8| b.is_ascii_alphanumeric() || b"_.+-".contains(b);
        (1..=MAX_SEGMENT).contains(&s.len()) && s.iter().all(fits)
    };
    let fits = id.len() <= MAX_ID && id.split(|b| *b == b'/').count() <= MAX_DEPTH;
    (fits && id.split(|b| *b == b'/').all(segment))
        .then(|| String::from_utf8(id.to_vec()).ok())
        .flatten()
}

/// `Some(None)`: there is no text. `None`: there is one that must not be shown.
fn read_text(value: Option<&[u8]>, (encoded, plain): (usize, usize)) -> Option<Option<String>> {
    let Some(value) = value else {
        return Some(None);
    };
    if value.len() > encoded {
        return None;
    }
    let text = String::from_utf8(BASE64.decode(value).ok()?).ok()?;
    if text.len() > plain || text.chars().any(char::is_control) {
        return None;
    }
    let shown: String = clean_text(&text).trim().chars().take(SHOWN).collect();
    Some((!shown.is_empty()).then_some(shown))
}

/// What a pane has to show for all of its records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub state: StatusState,
    pub kind: Option<Kind>,
    pub reason: Option<String>,
}

/// What the program in a pane has said, in the order in which it said it last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Records(Vec<Report>);

impl Records {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn put(&mut self, r: Report) {
        if let Some(at) = self.0.iter().position(|x| x.id == r.id) {
            self.0.remove(at);
        } else if self.0.len() >= MAX_RECORDS {
            self.0.remove(0);
        }
        self.0.push(r);
    }

    /// Takes away the record `id` and all below it; without an id, every one.
    pub fn remove(&mut self, id: &str) {
        let below = |x: &str| {
            x.strip_prefix(id)
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        };
        self.0.retain(|x| !id.is_empty() && !below(&x.id));
    }

    /// The state of all together. Whoever waits for the user comes first, also when it is only a part of the
    /// program and the rest works on; of several, the one that waits for longest. Then it is what the program says
    /// of itself, and where it says nothing of itself, what its parts do.
    pub fn standing(&self) -> Option<Standing> {
        let first = |doing: Doing| self.0.iter().find(|r| r.doing == doing);
        let whole = || self.0.iter().find(|r| r.id.is_empty());
        let r = first(Doing::Blocked)
            .or_else(whole)
            .or_else(|| first(Doing::Working))
            .or_else(|| first(Doing::Error))
            .or_else(|| first(Doing::Done))
            .or_else(|| first(Doing::Idle))?;
        let state = match r.doing {
            Doing::Idle => StatusState::Idle,
            Doing::Working => StatusState::Working,
            Doing::Blocked => StatusState::Waiting,
            Doing::Done => StatusState::Done,
            Doing::Error => StatusState::Failed,
        };
        Some(Standing {
            state,
            kind: r.kind,
            reason: r.reason(),
        })
    }

    /// The program has ended, or its shell shows a prompt: nothing works or waits there any more. What came out of
    /// it stays said.
    pub fn result(&self) -> Option<Standing> {
        let ended = |r: &&Report| matches!(r.doing, Doing::Done | Doing::Error);
        Records(self.0.iter().filter(ended).cloned().collect()).standing()
    }
}

impl Report {
    /// What is shown beside the state: the message, and of a part its name too.
    fn reason(&self) -> Option<String> {
        let name = self.title.as_deref();
        if self.id.is_empty() {
            return self.msg.as_deref().or(name).map(String::from);
        }
        let name = name.unwrap_or_else(|| self.id.rsplit('/').next().unwrap_or(&self.id));
        Some(match &self.msg {
            Some(msg) => format!("{name}: {msg}"),
            None => name.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    fn report(body: &str) -> Option<Report> {
        match read(body.as_bytes()) {
            Some(Said::Report(r)) => Some(r),
            _ => None,
        }
    }

    fn records(bodies: &[&str]) -> Records {
        let mut all = Records::default();
        for b in bodies {
            match read(b.as_bytes()).expect(b) {
                Said::Report(r) => all.put(r),
                Said::Clear(id) => all.remove(&id),
                Said::Question => {}
            }
        }
        all
    }

    fn standing(bodies: &[&str]) -> Option<(StatusState, Option<String>)> {
        records(bodies).standing().map(|s| (s.state, s.reason))
    }

    #[test]
    fn a_report_is_read() {
        let msg = STANDARD.encode("Überschreiben? 덮어쓸까요?");
        let r = report(&format!(
            "state=blocked:kind=question:id=build/test:app=demo:msg={msg}"
        ));
        let r = r.unwrap();
        assert_eq!((r.id.as_str(), r.doing), ("build/test", Doing::Blocked));
        assert_eq!(r.kind, Some(Kind::Question));
        assert_eq!(r.msg.as_deref(), Some("Überschreiben? 덮어쓸까요?"));
        // Padding may be left out, and space around keys and values does not count.
        let r = report(" state = done : title = QnVpbGQ ").unwrap();
        assert_eq!((r.doing, r.title.as_deref()), (Doing::Done, Some("Build")));
        // The last one counts.
        assert_eq!(report("state=idle:state=done").unwrap().doing, Doing::Done);
        for (body, said) in [
            ("?", Said::Question),
            ("state=clear", Said::Clear(String::new())),
            ("state=clear:id=a/b", Said::Clear("a/b".into())),
        ] {
            assert_eq!(read(body.as_bytes()), Some(said), "{body}");
        }
    }

    #[test]
    fn what_is_not_known_is_left_out() {
        let r = report("state=blocked:kind=coffee:nonsense::=x:future=1:progress=7").unwrap();
        assert_eq!((r.doing, r.kind), (Doing::Blocked, None));
        // A kind only says something about one that is blocked.
        assert_eq!(report("state=working:kind=auth").unwrap().kind, None);
        assert_eq!(report("state=done:kind=\u{e9}").unwrap().doing, Doing::Done);
    }

    #[test]
    fn what_breaks_a_rule_does_not_count_at_all() {
        let text = |n: usize| STANDARD.encode("x".repeat(n));
        assert!(report(&format!("state=done:msg={}", text(2048))).is_some());
        assert!(report(&format!("state=done:title={}", text(192))).is_some());
        let segment = "s".repeat(32);
        let deep = ["a"; 8].join("/");
        for id in [&segment, &deep, &[segment.as_str(); 3].join("/")] {
            assert!(report(&format!("state=done:id={id}")).is_some(), "{id}");
        }
        for bad in [
            String::new(),
            "kind=auth".into(),
            "state=".into(),
            "state=Working".into(),
            // The answer of a terminal must not be taken for a question: two of them would go on for ever.
            "?:states=idle,working".into(),
            format!("state=done:msg={}", text(2049)),
            format!("state=done:title={}", text(193)),
            "state=done:msg=%%%".into(),
            format!("state=done:msg={}", STANDARD.encode(b"\xff\xfe")),
            format!("state=done:msg={}", STANDARD.encode("two\nlines")),
            format!("state=done:title={}", STANDARD.encode("\u{1b}[31m")),
            format!("state=done:msg={}", STANDARD.encode("c1 \u{9b}")),
            "state=done:id=".into(),
            "state=done:id=a//b".into(),
            "state=done:id=/a".into(),
            "state=done:id=a b".into(),
            "state=done:id=\u{e9}".into(),
            "state=done:msg=\u{e9}".into(),
            format!("state=done:id={segment}s"),
            format!("state=done:id={deep}/a"),
            format!("state=done:id={}", [segment.as_str(); 4].join("/")),
            format!("state=done:{}=1", "k".repeat(17)),
        ] {
            assert_eq!(read(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn text_is_fit_to_be_shown() {
        let evil = STANDARD.encode("rm \u{202e}gpj.exe\u{2069} ");
        let r = report(&format!("state=done:msg={evil}")).unwrap();
        assert_eq!(r.msg.as_deref(), Some("rm gpj.exe"));
        let long = STANDARD.encode("한".repeat(600));
        let r = report(&format!("state=done:msg={long}")).unwrap();
        assert_eq!(r.msg.unwrap().chars().count(), SHOWN);
        let blank = STANDARD.encode("   ");
        assert_eq!(
            report(&format!("state=done:msg={blank}")).unwrap().msg,
            None
        );
    }

    #[test]
    fn a_report_takes_the_place_of_the_one_before() {
        let build = STANDARD.encode("build");
        let first = format!("state=working:msg={build}");
        let all = records(&[&first, "state=working"]);
        assert_eq!(all.0.len(), 1);
        assert_eq!(all.standing().unwrap().reason, None);
    }

    #[test]
    fn whoever_waits_comes_first() {
        use StatusState::*;
        assert_eq!(standing(&[]), None);
        let of = |bodies: &[&str]| standing(bodies).unwrap().0;
        assert_eq!(of(&["state=working", "state=blocked:id=a"]), Waiting);
        assert_eq!(of(&["state=done", "state=blocked:id=a/b"]), Waiting);
        // Else the program speaks for itself, whatever its parts do.
        assert_eq!(of(&["state=done", "state=working:id=server"]), Done);
        assert_eq!(of(&["state=error:id=a", "state=working"]), Working);
        // And if it does not:
        assert_eq!(of(&["state=done:id=a", "state=working:id=b"]), Working);
        assert_eq!(of(&["state=done:id=a", "state=error:id=b"]), Failed);
        assert_eq!(of(&["state=idle:id=a", "state=done:id=b"]), Done);
        assert_eq!(of(&["state=idle:id=a"]), Idle);
        // Of two that wait, the one that has waited for longer.
        let (x, y) = (STANDARD.encode("x?"), STANDARD.encode("y?"));
        let two = [
            format!("state=blocked:id=a/one:msg={x}"),
            format!("state=blocked:id=b:title={y}"),
        ];
        let mut two: Vec<&str> = two.iter().map(String::as_str).collect();
        assert_eq!(standing(&two), Some((Waiting, Some("one: x?".into()))));
        two.push("state=working:id=a/one");
        assert_eq!(standing(&two), Some((Waiting, Some("y?".into()))));
    }

    #[test]
    fn clear_takes_what_is_below_too() {
        let all = [
            "state=working",
            "state=done:id=a",
            "state=done:id=a/b",
            "state=done:id=ab",
        ];
        let ids = |bodies: &[&str]| -> Vec<String> {
            records(bodies).0.into_iter().map(|r| r.id).collect()
        };
        assert_eq!(ids(&[&all[..], &["state=clear:id=a"]].concat()), ["", "ab"]);
        assert_eq!(ids(&[&all[..], &["state=clear:id=c"]].concat()).len(), 4);
        assert!(ids(&[&all[..], &["state=clear"]].concat()).is_empty());
    }

    #[test]
    fn the_result_outlives_the_program() {
        let of = |bodies: &[&str]| records(bodies).result().map(|s| s.state);
        assert_eq!(of(&["state=working", "state=blocked:id=a"]), None);
        assert_eq!(of(&["state=done"]), Some(StatusState::Done));
        assert_eq!(
            of(&["state=working", "state=error:id=a"]),
            Some(StatusState::Failed)
        );
    }

    #[test]
    fn there_is_an_end_to_what_is_kept() {
        let mut all = Records::default();
        for i in 0..1000 {
            let id = format!("state=working:id=job{i}");
            let Some(Said::Report(r)) = read(id.as_bytes()) else {
                panic!("{id}");
            };
            all.put(r);
            if let Some(Said::Report(r)) = read(b"state=working") {
                all.put(r);
            }
        }
        assert_eq!(all.0.len(), MAX_RECORDS);
        assert!(
            all.0.iter().any(|r| r.id.is_empty()),
            "it is never the oldest"
        );
        assert!(all.0.iter().any(|r| r.id == "job999") && !all.0.iter().any(|r| r.id == "job0"));
    }
}
