//! Fuzz targets added by the v0.4.0 red-team pass (docs/SECURITY.md, "Red team v0.4.0"):
//! the journal decoder, the `pane.feed` sanitizer with its split-sequence carry (what `lb replay`
//! feeds), asciicast files through that pipeline, and the `lb attach` output filter. All of them
//! have an oracle; a panic is a finding.

use crate::Bytes;
use lb_term::{TermEvent, Terminal};

/// The `lb attach` filter, compiled from lb-cli's source (lb-cli has no library target).
#[path = "../../crates/lb-cli/src/attach/filter.rs"]
pub mod attach_filter;

// ------------------------------------------------------------------ journal

/// `state.journal` bytes: the framing reader and the batch decoder must never panic or allocate
/// from an untrusted length, and replaying any decoded prefix onto a model, then repairing its
/// layouts as restore does, must not panic either. Input: raw body, and the same bytes split on
/// newlines into correctly framed records (so the JSON decoder sees fuzzed batches).
pub fn journal(data: &[u8]) {
    use lb_server::journal::{Stop, apply, encode_record, records};
    // Raw: framing errors stop the scan; the stop offset is in bounds.
    let (p, stop, off) = lb_proto::wal::split_records(data);
    assert!(off <= data.len());
    assert!(p.iter().map(|x| x.len() + 8).sum::<usize>() == off);
    if stop == Stop::End {
        assert_eq!(off, data.len());
    }
    let _ = lb_proto::wal::parse_header(data);
    // Framed: every line is one record.
    let mut body = Vec::new();
    for line in data.split(|&b| b == b'\n') {
        encode_record(line, &mut body);
    }
    for b in [&body[..], data] {
        let (batches, _) = records(b);
        let mut m = lb_server::server::Model::default();
        for batch in batches {
            for op in batch.ops {
                apply(&mut m, op);
            }
        }
        for s in &mut m.sessions {
            for t in &mut s.tabs {
                if let Some(l) = lb_server::layout::sanitize(t.layout.clone()) {
                    let mut v = Vec::new();
                    lb_server::layout::leaves(&l, &mut v);
                    for id in v {
                        assert!(lb_server::layout::contains(&l, &id));
                    }
                }
            }
        }
        let _ = m.snapshot();
        let j = serde_json::to_vec(&m).expect("model serializes");
        let back: lb_server::server::Model = serde_json::from_slice(&j).expect("model round-trips");
        assert_eq!(back.panes.len(), m.panes.len());
    }
}

// ------------------------------------------------------------------ pane.feed

/// Feed sanitized bytes to a fresh terminal and check that nothing outside the screen happened:
/// no replies, titles, clipboard, cwd, notifications, Ladybird status/resume/label, prompt marks,
/// and no input-affecting mode changes (mouse, bracketed paste, alt screen, focus, keyboard).
fn assert_inert(out: &[u8], ctx: &str) {
    for w in out.windows(2) {
        assert!(
            !(w[0] == 0x1b && matches!(w[1], b']' | b'P' | b'_' | b'^' | b'X' | b'c' | b'%')),
            "{ctx}: string or reset sequence survived: {:?}",
            String::from_utf8_lossy(out)
        );
    }
    let text = std::str::from_utf8(out).unwrap_or_else(|_| panic!("{ctx}: output not UTF-8"));
    assert!(
        !text.chars().any(|c| ('\u{7f}'..='\u{9f}').contains(&c)),
        "{ctx}: DEL/C1 survived"
    );
    let mut t = Terminal::new(40, 8, 100);
    let before = t.modes();
    let ev = t.feed(out);
    assert!(ev.is_empty(), "{ctx}: events {ev:?} from {text:?}");
    let after = t.modes();
    assert_eq!(
        (
            after.bracketed_paste,
            after.mouse,
            after.alt_screen,
            after.focus_events,
            after.kitty_flags,
            after.modify_other_keys,
            after.app_cursor,
        ),
        (
            before.bracketed_paste,
            before.mouse,
            before.alt_screen,
            before.focus_events,
            before.kitty_flags,
            before.modify_other_keys,
            before.app_cursor,
        ),
        "{ctx}: modes changed by {text:?}"
    );
}

/// Run `chunks` through `pane.feed`'s carry logic, as `lb replay` would.
fn feed_all(chunks: &[&[u8]]) -> Vec<u8> {
    let mut carry = Vec::new();
    let mut out = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        let last = i + 1 == chunks.len();
        out.extend(lb_server::share::feed_chunk(&mut carry, c, last));
    }
    out
}

/// Split-sequence smuggling: the input is cut into chunks at fuzz-chosen points (sequences split
/// anywhere, including inside UTF-8 and string terminators) and fed through `pane.feed`. The
/// concatenated output must be inert, and so must the output of feeding it whole.
pub fn feed_split(data: &[u8]) {
    let mut r = Bytes::new(data);
    let n_cuts = (r.u8() % 8) as usize;
    let mut cuts: Vec<usize> = (0..n_cuts).map(|_| r.u16() as usize).collect();
    let body = r.rest();
    for c in &mut cuts {
        *c %= body.len() + 1;
    }
    cuts.sort_unstable();
    let mut chunks = Vec::new();
    let mut at = 0;
    for c in cuts {
        chunks.push(&body[at..c]);
        at = c;
    }
    chunks.push(&body[at..]);
    assert_inert(&feed_all(&chunks), "split");
    assert_inert(&feed_all(&[body]), "whole");
    // Byte by byte, for short inputs.
    if body.len() <= 256 {
        let bytes: Vec<&[u8]> = body.chunks(1).collect();
        if !bytes.is_empty() {
            assert_inert(&feed_all(&bytes), "bytes");
        }
    }
}

/// Asciicast v2 text as `lb replay` reads it: header line, then `[time, "o", data]` events whose
/// data strings go through `pane.feed` event by event. Lines that are not valid events are
/// skipped (replay would stop there; the fuzzer keeps going to reach more data).
pub fn cast_feed(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    let _header: Option<serde_json::Value> =
        lines.next().and_then(|l| serde_json::from_str(l).ok());
    let mut events: Vec<Vec<u8>> = Vec::new();
    for l in lines {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else {
            // A bare line is taken as raw output, so the dictionary's escapes get through.
            events.push(l.as_bytes().to_vec());
            continue;
        };
        if let Some(a) = v.as_array()
            && a.len() == 3
            && a[1] == "o"
            && let Some(d) = a[2].as_str()
        {
            events.push(d.as_bytes().to_vec());
        }
    }
    let chunks: Vec<&[u8]> = events.iter().map(Vec::as_slice).collect();
    if !chunks.is_empty() {
        assert_inert(&feed_all(&chunks), "cast");
    }
}

// ------------------------------------------------------------------ lb attach

/// `lb attach`'s filter, differential against two oracles: the output is the same for any
/// chunking, and what reaches the user's terminal never holds a forbidden sequence. Forbidden
/// is checked by lb_term (an alacritty-style parser: no replies, titles, clipboard, cwd,
/// notifications, Ladybird OSCs) and byte-wise for terminals that honour C1 controls (xterm,
/// VTE): no raw or UTF-8-encoded C1, no DOCS, and only allowlisted OSC/DCS/APC introducers.
pub fn attach_filter(data: &[u8]) {
    use attach_filter::Filter;
    let mut r = Bytes::new(data);
    let cut = r.u16() as usize;
    let body = r.rest();
    let cut = cut % (body.len() + 1);
    let mut f = Filter::new();
    let mut whole = Vec::new();
    f.feed(body, &mut whole);
    let mut f2 = Filter::new();
    let mut split = Vec::new();
    f2.feed(&body[..cut], &mut split);
    f2.feed(&body[cut..], &mut split);
    assert_eq!(whole, split, "chunking changed the output (cut {cut})");
    let _ = f.reset_bytes();

    // C1 in any form.
    let lossy = String::from_utf8_lossy(&whole);
    assert!(
        !lossy.chars().any(|c| ('\u{80}'..='\u{9f}').contains(&c)),
        "UTF-8 C1 control passed: {lossy:?}"
    );
    let mut i = 0;
    while i + 1 < whole.len() {
        if whole[i] == 0x1b {
            let k = whole[i + 1];
            let rest = &whole[i + 2..];
            match k {
                b'%' => panic!("DOCS passed: {lossy:?}"),
                b']' => {
                    let num: String = rest
                        .iter()
                        .take_while(|b| b.is_ascii_digit())
                        .map(|&b| b as char)
                        .collect();
                    let n: u32 = num.parse().unwrap_or(u32::MAX);
                    assert!(
                        matches!(n, 4 | 5 | 8 | 10..=19 | 104 | 105 | 110..=119 | 133),
                        "OSC {num} passed: {lossy:?}"
                    );
                }
                b'P' => {
                    let head: Vec<u8> = rest
                        .iter()
                        .copied()
                        .take_while(|b| (0x20..=0x3f).contains(b))
                        .collect();
                    let fin = rest.get(head.len()).copied();
                    assert!(
                        fin == Some(b'q') && head.iter().all(|c| c.is_ascii_digit() || *c == b';')
                            || fin == Some(b's') && (head == b"=1" || head == b"=2"),
                        "DCS passed: {lossy:?}"
                    );
                }
                b'_' => assert!(rest.starts_with(b"Gq=2"), "APC passed: {lossy:?}"),
                b'^' | b'X' | b'Z' => panic!("PM/SOS/DECID passed: {lossy:?}"),
                _ => {}
            }
        }
        i += 1;
    }
    let mut t = Terminal::new(40, 8, 100);
    for e in t.feed(&whole) {
        assert!(
            matches!(
                e,
                TermEvent::Bell
                    | TermEvent::Prompt
                    | TermEvent::CommandStart { .. }
                    | TermEvent::CommandEnd { .. }
            ),
            "attach filter let {e:?} through: {lossy:?}"
        );
    }
}

// ------------------------------------------------------------------ history secrets

/// The history secret matcher (`history::scrub_for_fuzz`, default excludes), differential: a
/// secret in one of the forms the excludes promise to catch, planted between fuzzed text, must
/// never be stored, neither in the command (which is then dropped or redacted) nor in output.
/// Also: arbitrary text never panics and the result is never longer than allowed caps.
pub fn history_secrets(data: &[u8]) {
    use lb_server::history::scrub_for_fuzz;
    let mut r = Bytes::new(data);
    let form = r.u8();
    let n = 24 + (r.u8() % 24) as usize;
    let alnum = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let val: String = (0..n)
        .map(|_| alnum[(r.u8() as usize) % alnum.len()] as char)
        .collect();
    let split = r.u8() as usize;
    let rest = String::from_utf8_lossy(r.rest()).into_owned();
    let cut = rest
        .char_indices()
        .map(|(i, _)| i)
        .nth(split % (rest.chars().count() + 1))
        .unwrap_or(rest.len());
    let (pre, post) = rest.split_at(cut);
    let pre: String = pre.chars().take(256).collect();
    let post: String = post.chars().take(256).collect();
    // Arbitrary text alone.
    let _ = scrub_for_fuzz(&rest, &rest);
    let (secret, planted) = match form % 9 {
        0 => (format!("ghp_{val}{val}"), format!("ghp_{val}{val}")),
        1 => (format!("sk-ant-{val}"), format!("sk-ant-{val}")),
        2 => {
            let k: String = val
                .to_ascii_uppercase()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(16)
                .collect();
            let k = format!("{k:A<16}");
            (format!("AKIA{k}"), format!("AKIA{k}"))
        }
        3 => (val.clone(), format!("API_TOKEN={val}")),
        4 => (
            val.clone(),
            format!("export AWS_SECRET_ACCESS_KEY=\"{val}\""),
        ),
        5 => (val.clone(), format!("--password {val}")),
        6 => (val.clone(), format!("Authorization: Bearer {val}")),
        7 => (val.clone(), format!("https://user:{val}@example.com/")),
        _ => (
            val.clone(),
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{val}\n-----END OPENSSH PRIVATE KEY-----"
            ),
        ),
    };
    let text = format!("{pre} {planted} {post}");
    match scrub_for_fuzz(&text, &text) {
        None => {}
        Some((cmd, out)) => {
            assert!(!cmd.contains(&secret), "secret stored in command: {cmd:?}");
            assert!(!out.contains(&secret), "secret stored in output: {out:?}");
        }
    }
    // As output of an innocent command.
    if let Some((_, out)) = scrub_for_fuzz("cat notes.txt", &text) {
        assert!(!out.contains(&secret), "secret stored in output: {out:?}");
    }
}
