//! `search.scrollback`: regex search over the live scrollback of every pane (v0.3).
//!
//! Runs on a blocking thread, never on the I/O loop or the parser. Each pane is read in chunks
//! of `CHUNK` rows: the terminal lock is held only to copy those rows' text, and the regex
//! runs after it is released, so output keeps flowing while a 100k-line scrollback is searched.

use crate::server::{ApiErr, ApiResult, Server};
use serde_json::{Value, json};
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
    let src = if literal {
        regex::escape(pattern)
    } else {
        pattern.to_owned()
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
                if let Some(m) = re.find(text) {
                    let col = text[..m.start()].chars().count();
                    matches.push(json!({
                        "pane": id,
                        "session": session,
                        "line": line,
                        "col": col,
                        "text": clip_around(text, m.start(), m.end()),
                    }));
                    if matches.len() >= limit {
                        truncated = true;
                        break 'panes;
                    }
                }
            }
            if t0.elapsed() > BUDGET {
                truncated = true;
                break 'panes;
            }
        }
    }
    Ok(json!({
        "matches": matches,
        "host": srv.hostname,
        "panes": panes.len(),
        "lines": lines,
        "truncated": truncated,
        "ms": t0.elapsed().as_secs_f64() * 1000.0,
    }))
}

/// At most `MAX_TEXT` bytes of a line, keeping the match in view.
fn clip_around(text: &str, start: usize, end: usize) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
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
    s.push_str(&text[a..b]);
    if b < text.len() {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::clip_around;

    #[test]
    fn clip_keeps_match() {
        let t = format!("{}NEEDLE{}", "a".repeat(1000), "b".repeat(1000));
        let c = clip_around(&t, 1000, 1006);
        assert!(c.contains("NEEDLE") && c.len() < 420, "{}", c.len());
        assert_eq!(clip_around("short", 0, 1), "short");
        let u = "é".repeat(600);
        let c = clip_around(&u, 600, 602);
        assert!(c.starts_with('…'));
    }
}
