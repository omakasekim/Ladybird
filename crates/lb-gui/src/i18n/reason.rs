//! Why a pane or an attempt is in its state, as the server says it. What an agent asks or a program tells
//! stays as it is; the server's own words, which are English, are shown in the user's language.

use super::{K, Locale, current, f, t};
use lb_proto::model::{RESTORED, WHICH};
use std::borrow::Cow;

/// The server's own words, as `Status.reason` and a fleet's attempts have them.
const OWN: &[(&str, K)] = &[
    (RESTORED, K::WhyRestored),
    (WHICH, K::WhyWhich),
    ("permission", K::AtApproval),
    ("bell", K::AtBell),
    ("could not start", K::WhyNoStart),
    ("its pane was closed", K::WhyPaneClosed),
    ("stopped before it started", K::WhyStoppedEarly),
    ("stopped", K::WhyStopped),
    (
        "the server restarted; the agent has its conversation back, tell it to go on",
        K::WhyRestartGoOn,
    ),
    ("the server restarted while it was working", K::WhyRestart),
    (
        "the server restarted while it was working, and its pane is gone",
        K::WhyRestartGone,
    ),
];

/// Those with something behind them.
const WITH: &[(&str, K)] = &[
    ("exit ", K::AtFailed),
    ("could not start: ", K::WhyNoStartFor),
    ("stopped after ", K::WhyStoppedAfter),
];

/// `said` for the user: translated where the words are the server's own.
pub fn reason(said: &str) -> Cow<'_, str> {
    if let Some((_, k)) = OWN.iter().find(|(s, _)| *s == said) {
        return Cow::Borrowed(t(*k));
    }
    for (start, k) in WITH {
        let Some(rest) = said.strip_prefix(start) else {
            continue;
        };
        // "exit 1", not a sentence of a program that begins like it.
        if *k == K::AtFailed && rest.parse::<i64>().is_err() {
            continue;
        }
        let rest = match k {
            K::WhyStoppedAfter => limit(rest),
            _ => Cow::Borrowed(rest),
        };
        return Cow::Owned(f(*k, &[&rest]));
    }
    Cow::Borrowed(said)
}

/// A time limit, which the server writes as "30 min" or "10 s".
fn limit(said: &str) -> Cow<'_, str> {
    match said.split_once(' ') {
        _ if current() == Locale::En => Cow::Borrowed(said),
        Some((n, "min")) => Cow::Owned(f(K::AgoMinutes, &[n])),
        Some((n, "s")) => Cow::Owned(f(K::DurS, &[n])),
        _ => Cow::Borrowed(said),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Locale, set, text};
    use super::*;

    /// Whoever reads English sees what the documentation and `lb agent` say, word for word.
    #[test]
    fn english_is_what_the_server_says() {
        for (said, k) in OWN {
            if !matches!(k, K::AtApproval | K::AtBell) {
                assert_eq!(text(Locale::En, *k), *said);
            }
            assert_eq!(reason(said), text(Locale::En, *k));
        }
        for said in [
            "exit 101",
            "could not start: no such file",
            "stopped after 30 min",
        ] {
            assert_eq!(reason(said), said);
        }
    }

    #[test]
    fn the_servers_own_words_are_translated_and_nothing_else() {
        set(Locale::Ko);
        for (said, _) in OWN {
            assert_ne!(reason(said), *said, "{said}");
        }
        assert_eq!(reason(RESTORED), "재시작 후 대화 복원됨");
        assert_eq!(reason(WHICH), "어느 대화를 이어 갈까요?");
        assert_eq!(reason("exit 101"), "종료 101");
        assert_eq!(reason("exit -9"), "종료 -9");
        assert_eq!(reason("stopped after 30 min"), "30분 뒤 중지됨");
        assert_eq!(reason("stopped after 2.5 s"), "2.5초 뒤 중지됨");
        for said in [
            "Do you want to go on?",
            "exit the program?",
            "exit ",
            "",
            "Stopped",
        ] {
            assert_eq!(reason(said), said);
        }
    }

    /// They are the server's: when it says something else, this list has to follow.
    #[test]
    fn the_server_still_says_so() {
        let source = [
            include_str!("../../../lb-proto/src/model.rs"),
            include_str!("../../../lb-server/src/server.rs"),
            include_str!("../../../lb-server/src/closed.rs"),
            include_str!("../../../lb-server/src/fleet/mod.rs"),
            include_str!("../../../lb-server/src/fleet/sched.rs"),
            include_str!("../../../lb-server/src/fleet/ops.rs"),
            include_str!("../../../lb-term/src/status.rs"),
        ]
        .concat();
        for (said, _) in OWN {
            assert!(source.contains(&format!("\"{said}\"")), "{said}");
        }
        for (start, _) in WITH {
            assert!(source.contains(&format!("\"{start}{{")), "{start}");
        }
        for time in ["{} min", "{s} s"] {
            assert!(source.contains(&format!("\"{time}\"")), "{time}");
        }
    }
}
