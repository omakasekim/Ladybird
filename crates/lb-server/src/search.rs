//! `search.scrollback`: regex search over the live scrollback of every pane (v0.3).
//!
//! Runs on a blocking thread, never on the I/O loop or the parser. Each pane is read in chunks
//! of `CHUNK` rows: the terminal lock is held only to copy those rows' text, and the regex
//! runs after it is released, so output keeps flowing while a 100k-line scrollback is searched.

use crate::server::{ApiErr, ApiResult, Server};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const CHUNK: i64 = 2048;
const MAX_LIMIT: usize = 10_000;
const MAX_TEXT: usize = 400;
/// Whole search budget; past it the result says `truncated`.
const BUDGET: Duration = Duration::from_secs(10);

pub fn scrollback(srv: &Server, p: &Value) -> ApiResult<Value> {
    let t0 = Instant::now();
    let pattern = p
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiErr::bad("missing string param `pattern`"))?;
    let case = p
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let literal = p.get("literal").and_then(Value::as_bool).unwrap_or(false);
    // macOS writes file names with accents and Korean syllables taken apart; pattern and text are
    // both compared composed, as in the search of one pane.
    let pattern = lb_term::compose::pattern(pattern, false);
    let src = if literal {
        regex::escape(&pattern)
    } else {
        pattern.into_owned()
    };
    let re = regex::RegexBuilder::new(&src)
        .case_insensitive(!case)
        .size_limit(1 << 22)
        .build()
        .map_err(|e| ApiErr::bad(format!("bad regex: {e}")))?;
    let limit = p
        .get("limit")
        .and_then(Value::as_u64)
        .map(|l| l as usize)
        .unwrap_or(200)
        .clamp(1, MAX_LIMIT);
    // The newest hits of every pane instead of the oldest of all: one noisy pane hides no other.
    let per_pane = p
        .get("per_pane")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_LIMIT));
    let wanted: Option<Vec<u32>> = match p.get("panes") {
        Some(Value::Array(a)) => Some(
            a.iter()
                .filter_map(Value::as_str)
                .map(|t| srv.resolve(t))
                .collect::<ApiResult<_>>()?,
        ),
        _ => None,
    };
    let session = p.get("session").and_then(Value::as_str).map(String::from);
    // (pane num, pane id, session name), in layout order.
    let panes: Vec<(u32, String, Option<String>)> = {
        let m = srv.model.lock();
        let mut v = Vec::new();
        for s in &m.sessions {
            if session.as_deref().is_some_and(|w| w != s.id && w != s.name) {
                continue;
            }
            for t in &s.tabs {
                let mut ids = Vec::new();
                crate::layout::leaves(&t.layout, &mut ids);
                for id in ids {
                    if let Some(n) = lb_proto::model::pane_number(&id)
                        && wanted.as_ref().is_none_or(|w| w.contains(&n))
                    {
                        v.push((n, id, Some(s.name.clone())));
                    }
                }
            }
        }
        v
    };
    let mut matches = Vec::new();
    let mut counts = serde_json::Map::new();
    let mut lines = 0u64;
    let mut truncated = false;
    let mut buf: Vec<(i64, String)> = Vec::with_capacity(CHUNK as usize);
    'panes: for (num, id, session) in &panes {
        let Some(rt) = srv.pane_rt(*num) else {
            continue;
        };
        let (mut at, last) = {
            let g = rt.inner.lock();
            (g.term.first_abs_line(), g.term.cursor_abs_line())
        };
        let mut newest: VecDeque<Value> = VecDeque::new();
        let mut count = 0usize;
        while at <= last {
            buf.clear();
            {
                let g = rt.inner.lock();
                // Output may have scrolled the start away meanwhile.
                at = at.max(g.term.first_abs_line());
                at = g
                    .term
                    .for_each_line_abs(at, at + CHUNK - 1, |l, txt| buf.push((l, txt.to_owned())));
            }
            for (line, text) in &buf {
                lines += 1;
                let (composed, origin) = lb_term::compose::text(text);
                if let Some(m) = re.find(&composed) {
                    // The answer has the line as the program wrote it.
                    let (start, end) = (origin.of(m.start(), false), origin.of(m.end(), true));
                    let col = text[..start].chars().count();
                    let (text, a, b) = clip_around(text, start, end);
                    let hit = json!({
                        "pane": id,
                        "session": session,
                        "line": line,
                        "col": col,
                        "text": text,
                        // Where the hit is in `text`, in bytes.
                        "span": [a, b],
                    });
                    if let Some(n) = per_pane {
                        count += 1;
                        if newest.len() == n {
                            newest.pop_front();
                        }
                        newest.push_back(hit);
                        continue;
                    }
                    matches.push(hit);
                    if matches.len() >= limit {
                        truncated = true;
                        break 'panes;
                    }
                }
            }
            if t0.elapsed() > BUDGET {
                truncated = true;
                break;
            }
        }
        if count > 0 {
            truncated |= count > newest.len();
            counts.insert(id.clone(), json!(count));
            matches.extend(newest);
        }
        if t0.elapsed() > BUDGET {
            break;
        }
    }
    Ok(json!({
        "matches": matches,
        "counts": counts,
        "host": srv.hostname,
        "panes": panes.len(),
        "lines": lines,
        "truncated": truncated,
        "ms": t0.elapsed().as_secs_f64() * 1000.0,
    }))
}

/// At most `MAX_TEXT` bytes of a line, keeping the match in view, and the match's bytes in it.
fn clip_around(text: &str, start: usize, end: usize) -> (String, usize, usize) {
    if text.len() <= MAX_TEXT {
        return (text.to_owned(), start, end);
    }
    let mut a = start.saturating_sub(MAX_TEXT / 3);
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = (a + MAX_TEXT).min(text.len()).max(end.min(text.len()));
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    let mut s = String::new();
    if a > 0 {
        s.push('…');
    }
    let shift = s.len();
    s.push_str(&text[a..b]);
    if b < text.len() {
        s.push('…');
    }
    (s, start - a + shift, end.min(b) - a + shift)
}

#[cfg(test)]
mod tests {
    use super::clip_around;

    #[test]
    fn clip_keeps_match() {
        let t = format!("{}NEEDLE{}", "a".repeat(1000), "b".repeat(1000));
        let (c, a, b) = clip_around(&t, 1000, 1006);
        assert_eq!(&c[a..b], "NEEDLE");
        assert!(c.contains("NEEDLE") && c.len() < 420, "{}", c.len());
        assert_eq!(clip_around("short", 0, 1), ("short".into(), 0, 1));
        let u = "é".repeat(600);
        let (c, a, b) = clip_around(&u, 600, 602);
        assert!(c.starts_with('…'));
        assert_eq!(&c[a..b], "é");
        // A hit longer than the text shown.
        let (c, a, b) = clip_around(&u, 0, 1200);
        assert_eq!((a, c.get(a..b).is_some()), (0, true));
    }
}
