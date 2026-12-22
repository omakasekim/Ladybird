//! Markdown runbooks (v0.5, runbooks): the pure part shared by `lb runbook` and the GUI panel.
//!
//! A runbook is a Markdown file whose fenced code blocks tagged `sh`, `bash`, `zsh` or `console`
//! are steps. The info string may carry attributes:
//!
//! ````text
//! ```bash {name=build cwd=api env=FOO=1 timeout=10m expect_exit=0 confirm}
//! cargo build
//! ```
//! ````
//!
//! - [`parse`] turns the text into [`Step`]s (CommonMark fences: backticks or tildes, any
//!   length, nested fences, list indentation, CRLF, BOM).
//! - [`substitute`] fills `{{var}}` placeholders; [`is_secret`] says which are masked.
//! - [`step_script`] builds the shell script a step runs as (`<shell> -e script`).
//! - [`Sidecar`] is the `.runbook.json` results file next to the runbook.
//!
//! Nothing here runs a process: the CLI (`lb runbook`) and the GUI do that.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Most steps in one runbook.
pub const MAX_STEPS: usize = 500;
/// Largest runbook we read.
pub const MAX_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Sh,
    Bash,
    Zsh,
    /// A `console` (or `shell-session`) block: only the `$ ` lines run.
    Console,
}

impl Lang {
    pub fn from_tag(tag: &str) -> Option<Lang> {
        match tag.to_ascii_lowercase().as_str() {
            "sh" | "shell" => Some(Lang::Sh),
            "bash" => Some(Lang::Bash),
            "zsh" => Some(Lang::Zsh),
            "console" | "shell-session" | "shellsession" => Some(Lang::Console),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Sh => "sh",
            Lang::Bash => "bash",
            Lang::Zsh => "zsh",
            Lang::Console => "console",
        }
    }

    /// The interpreter for this step. `default` is the user's shell name, used for `console`
    /// blocks (bash or zsh; anything else runs as sh).
    pub fn shell(self, default: &str) -> &'static str {
        match self {
            Lang::Sh => "sh",
            Lang::Bash => "bash",
            Lang::Zsh => "zsh",
            Lang::Console => match default {
                "bash" => "bash",
                "zsh" => "zsh",
                _ => "sh",
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// 1-based position among the steps.
    pub index: usize,
    /// Unique within the runbook: `name=`, else a slug of the nearest heading, else `step-N`.
    pub name: String,
    /// The nearest heading above the block, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub lang: Lang,
    /// 1-based line of the opening fence.
    pub line: usize,
    /// What runs (for `console`, the `$ ` commands only), with `{{var}}` still in it.
    pub script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
    /// Seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    /// Exit codes that count as success (default `[0]`).
    pub expect_exit: Vec<i32>,
    /// Ask before running this step.
    #[serde(default)]
    pub confirm: bool,
    /// Listed, never run.
    #[serde(default)]
    pub skip: bool,
}

impl Step {
    /// The variables this step uses (script, cwd and env values), in order of first use.
    pub fn vars(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut add = |s: &str| {
            for v in placeholders(s) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        };
        add(&self.script);
        if let Some(c) = &self.cwd {
            add(c);
        }
        for (_, v) in &self.env {
            add(v);
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Runbook {
    /// The first `# ` heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub steps: Vec<Step>,
}

impl Runbook {
    /// Every variable used by any step, in order of first use.
    pub fn vars(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.steps {
            for v in s.vars() {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// A step by 1-based number or name (case-insensitive).
    pub fn find(&self, key: &str) -> Option<usize> {
        let key = key.trim();
        if let Ok(n) = key.parse::<usize>() {
            return (n >= 1 && n <= self.steps.len()).then(|| n - 1);
        }
        self.steps
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(key))
    }
}

/// A parse error with its 1-based line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

fn err(line: usize, message: impl Into<String>) -> ParseError {
    ParseError {
        line,
        message: message.into(),
    }
}

/// An open fence: its char, length and indentation.
struct Fence {
    ch: char,
    len: usize,
    indent: usize,
}

/// `(indent, char, len, rest)` when `line` opens or closes a fence.
fn fence_marker(line: &str) -> Option<(usize, char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let t = &line[indent..];
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = t.len() - t.trim_start_matches(ch).len();
    if len < 3 {
        return None;
    }
    Some((indent, ch, len, &t[len..]))
}

/// Normalize line endings (CRLF and lone CR) and drop a BOM.
pub fn normalize(src: &str) -> String {
    let s = src.strip_prefix('\u{feff}').unwrap_or(src);
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Parse a runbook.
pub fn parse(src: &str) -> Result<Runbook, ParseError> {
    if src.len() > MAX_BYTES {
        return Err(err(1, "runbook is larger than 1 MiB"));
    }
    let text = normalize(src);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut title = None;
    let mut heading: Option<String> = None;
    let mut steps: Vec<Step> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let Some((indent, ch, len, rest)) = fence_marker(line) else {
            if let Some(h) = atx_heading(line) {
                if title.is_none() && line.trim_start().starts_with("# ") {
                    title = Some(h.clone());
                }
                heading = Some(h);
            }
            i += 1;
            continue;
        };
        // A backtick fence's info string may not contain a backtick (CommonMark).
        if ch == '`' && rest.contains('`') {
            i += 1;
            continue;
        }
        let open_line = i + 1;
        let fence = Fence { ch, len, indent };
        let mut body = Vec::new();
        i += 1;
        while i < lines.len() {
            let l = lines[i];
            if let Some((_, c, n, after)) = fence_marker(l)
                && c == fence.ch
                && n >= fence.len
                && after.trim().is_empty()
            {
                break;
            }
            body.push(strip_indent(l, fence.indent));
            i += 1;
        }
        i += 1; // the closing fence (or EOF: an unclosed fence runs to the end, like CommonMark)
        let info = rest.trim();
        let (tag, attrs) = split_info(info);
        let Some(lang) = Lang::from_tag(tag) else {
            continue;
        };
        let script = match lang {
            Lang::Console => console_commands(&body),
            _ => body.join("\n"),
        };
        let script = script.trim_matches('\n').to_string();
        if script.trim().is_empty() {
            continue;
        }
        if steps.len() >= MAX_STEPS {
            return Err(err(open_line, format!("more than {MAX_STEPS} steps")));
        }
        let mut step = Step {
            index: steps.len() + 1,
            name: String::new(),
            heading: heading.clone(),
            lang,
            line: open_line,
            script,
            cwd: None,
            env: Vec::new(),
            timeout: None,
            expect_exit: vec![0],
            confirm: false,
            skip: false,
        };
        let mut name = None;
        if let Some(a) = attrs {
            for (k, v) in parse_attrs(a).map_err(|m| err(open_line, m))? {
                match (k.as_str(), v) {
                    ("name" | "id", Some(v)) => name = Some(v),
                    ("cwd" | "dir", Some(v)) => step.cwd = Some(v),
                    ("env", Some(v)) => {
                        let (ek, ev) = v.split_once('=').ok_or_else(|| {
                            err(open_line, format!("env={v}: use env=NAME=value"))
                        })?;
                        if !valid_env_name(ek) {
                            return Err(err(open_line, format!("env: bad variable name {ek:?}")));
                        }
                        step.env.push((ek.to_string(), ev.to_string()));
                    }
                    ("timeout", Some(v)) => {
                        step.timeout = Some(parse_duration(&v).ok_or_else(|| {
                            err(open_line, format!("timeout={v}: use 90, 30s, 10m or 1h30m"))
                        })?)
                    }
                    ("expect_exit" | "exit", Some(v)) => {
                        let codes: Result<Vec<i32>, _> =
                            v.split(',').map(|c| c.trim().parse::<i32>()).collect();
                        step.expect_exit =
                            codes.ok().filter(|c| !c.is_empty()).ok_or_else(|| {
                                err(open_line, format!("expect_exit={v}: use 0 or 0,1"))
                            })?;
                    }
                    ("confirm", None) => step.confirm = true,
                    ("skip", None) => step.skip = true,
                    ("confirm" | "skip", Some(v)) => match v.as_str() {
                        "true" | "yes" | "1" => {
                            if k == "confirm" {
                                step.confirm = true
                            } else {
                                step.skip = true
                            }
                        }
                        "false" | "no" | "0" => {}
                        _ => return Err(err(open_line, format!("{k}={v}: use true or false"))),
                    },
                    (k, None) => {
                        return Err(err(open_line, format!("attribute {k} needs a value")));
                    }
                    (k, Some(_)) => return Err(err(open_line, format!("unknown attribute {k:?}"))),
                }
            }
        }
        step.name = match name {
            Some(n) => {
                let n = n.trim().to_string();
                if n.is_empty() || n.parse::<usize>().is_ok() {
                    return Err(err(open_line, "name must be non-empty and not a number"));
                }
                if steps.iter().any(|s| s.name.eq_ignore_ascii_case(&n)) {
                    return Err(err(open_line, format!("duplicate step name {n:?}")));
                }
                n
            }
            None => String::new(),
        };
        steps.push(step);
    }
    // Default names, after explicit ones are known (so a slug never takes an explicit name).
    for k in 0..steps.len() {
        if !steps[k].name.is_empty() {
            continue;
        }
        let base = steps[k]
            .heading
            .as_deref()
            .map(slug)
            .filter(|s| !s.is_empty() && s.parse::<usize>().is_err())
            .unwrap_or_else(|| format!("step-{}", k + 1));
        let mut n = base.clone();
        let mut j = 2;
        while steps.iter().any(|s| s.name.eq_ignore_ascii_case(&n)) {
            n = format!("{base}-{j}");
            j += 1;
        }
        steps[k].name = n;
    }
    Ok(Runbook { title, steps })
}

fn strip_indent(line: &str, indent: usize) -> String {
    for (n, (i, c)) in line.char_indices().enumerate() {
        if n >= indent || !(c == ' ' || c == '\t') {
            return line[i..].to_string();
        }
    }
    String::new()
}

fn atx_heading(line: &str) -> Option<String> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let hashes = t.len() - t.trim_start_matches('#').len();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let h = rest.trim().trim_end_matches('#').trim().to_string();
    (!h.is_empty()).then_some(h)
}

/// `release notes` → `release-notes`; keeps letters of any script (Korean headings stay
/// readable), turns everything else into single dashes.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    out.chars()
        .take(48)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

/// `bash {name=x}`, `bash{name=x}`, `{.bash name=x}` → (tag, attrs).
fn split_info(info: &str) -> (&str, Option<&str>) {
    if let Some(inner) = info.strip_prefix('{') {
        let inner = inner.strip_suffix('}').unwrap_or(inner).trim();
        let (first, rest) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
        return (first.trim_start_matches('.'), Some(rest));
    }
    match info.find('{') {
        Some(p) => {
            let tag = info[..p].trim();
            let a = info[p + 1..].trim_end();
            (tag, Some(a.strip_suffix('}').unwrap_or(a)))
        }
        None => (info.split_whitespace().next().unwrap_or(""), None),
    }
}

/// `name=build env="A=b c" confirm` → pairs. Values may be double- or single-quoted.
fn parse_attrs(s: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    loop {
        while it.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            it.next();
        }
        if it.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(&c) = it.peek() {
            if c == '=' || c.is_whitespace() {
                break;
            }
            key.push(c);
            it.next();
        }
        if key.starts_with('.') {
            continue; // pandoc class
        }
        if let Some(name) = key.strip_prefix('#') {
            out.push(("name".into(), Some(name.to_string())));
            continue;
        }
        if it.peek() != Some(&'=') {
            out.push((key, None));
            continue;
        }
        it.next();
        let mut val = String::new();
        match it.peek().copied() {
            Some(q @ ('"' | '\'')) => {
                it.next();
                let mut closed = false;
                while let Some(c) = it.next() {
                    if c == '\\' && q == '"' {
                        if let Some(n) = it.next() {
                            val.push(n);
                        }
                        continue;
                    }
                    if c == q {
                        closed = true;
                        break;
                    }
                    val.push(c);
                }
                if !closed {
                    return Err(format!("{key}: unclosed quote"));
                }
            }
            _ => {
                while let Some(&c) = it.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    val.push(c);
                    it.next();
                }
            }
        }
        out.push((key, Some(val)));
    }
    Ok(out)
}

fn valid_env_name(k: &str) -> bool {
    let mut c = k.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// `90`, `90s`, `10m`, `1h30m`, `1.5h` → seconds.
pub fn parse_duration(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<f64>() {
        return (n > 0.0 && n.is_finite()).then_some(n);
    }
    let mut total = 0.0;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        total += n * match c {
            's' => 1.0,
            'm' => 60.0,
            'h' => 3600.0,
            'd' => 86400.0,
            _ => return None,
        };
    }
    if !num.is_empty() {
        return None;
    }
    (total > 0.0 && total.is_finite()).then_some(total)
}

/// The commands of a console block: `$ ` lines, with `\` continuations (the next line, minus a
/// `> ` prompt).
fn console_commands(body: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut cont = false;
    for l in body {
        let t = l.trim_end();
        if cont {
            let c = t
                .trim_start()
                .strip_prefix("> ")
                .unwrap_or(t.trim_start_matches('>'));
            if let Some(last) = out.last_mut() {
                last.push('\n');
                last.push_str(c);
            }
            cont = t.ends_with('\\');
            continue;
        }
        let lead = t.trim_start();
        let cmd = if lead == "$" {
            Some("")
        } else {
            lead.strip_prefix("$ ")
        };
        if let Some(c) = cmd
            && !c.trim().is_empty()
        {
            out.push(c.to_string());
            cont = c.ends_with('\\');
        }
    }
    out.join("\n")
}

// ------------------------------------------------------------------ variables

/// Masked when prompted, never saved: the name contains secret, token or password.
pub fn is_secret(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["secret", "token", "password", "passwd"]
        .iter()
        .any(|w| n.contains(w))
}

fn valid_var(n: &str) -> bool {
    let mut c = n.chars();
    c.next().is_some_and(|f| f.is_alphabetic() || f == '_')
        && c.all(|x| x.is_alphanumeric() || matches!(x, '_' | '-' | '.'))
}

/// Each `{{name}}` occurrence: (byte range, name). `${{ … }}` (GitHub Actions) and `\{{` are
/// left alone.
fn scan(s: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while let Some(p) = s[i..].find("{{") {
        let start = i + p;
        if start > 0 && (b[start - 1] == b'$' || b[start - 1] == b'\\') {
            i = start + 2;
            continue;
        }
        let Some(q) = s[start + 2..].find("}}") else {
            break;
        };
        let end = start + 2 + q + 2;
        let name = s[start + 2..end - 2].trim();
        if valid_var(name) {
            out.push((start..end, name.to_string()));
            i = end;
        } else {
            i = start + 2;
        }
    }
    out
}

/// The variable names in `s`, in order (repeats included).
pub fn placeholders(s: &str) -> Vec<String> {
    scan(s).into_iter().map(|(_, n)| n).collect()
}

/// Replace every `{{name}}`; `\{{` becomes a literal `{{`. Err: the first missing name.
pub fn substitute(s: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for (r, name) in scan(s) {
        out.push_str(&s[last..r.start]);
        out.push_str(vars.get(&name).ok_or_else(|| name.clone())?);
        last = r.end;
    }
    out.push_str(&s[last..]);
    Ok(out.replace("\\{{", "{{"))
}

/// Single-quote for sh (`'it'\''s'`).
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// What a step needs to run, resolved.
pub struct Prepared {
    /// The interpreter (`sh`, `bash`, `zsh`).
    pub shell: &'static str,
    /// The script body: delete itself, cd, exports, then the step. Run as `<shell> -e FILE`.
    pub script: String,
    /// The working directory, absolute.
    pub cwd: PathBuf,
}

/// Build the script for `step`. `base` is the runbook's directory (relative `cwd=` resolves
/// there), `default_shell` the user's shell name (for `console` blocks), `header` prints a dim
/// `# [i/n] name` line plus the commands (with placeholders, so secrets never show) first.
pub fn step_script(
    step: &Step,
    total: usize,
    vars: &BTreeMap<String, String>,
    base: &Path,
    default_shell: &str,
    header: bool,
) -> Result<Prepared, String> {
    let cwd = match &step.cwd {
        None => base.to_path_buf(),
        Some(c) => {
            let c = substitute(c, vars).map_err(|v| format!("missing variable {v}"))?;
            let c = if c == "~" { "~/".to_string() } else { c };
            let p = match c.strip_prefix("~/") {
                Some(rest) => std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join(rest))
                    .unwrap_or_else(|| PathBuf::from(&c)),
                None => PathBuf::from(&c),
            };
            if p.is_absolute() { p } else { base.join(p) }
        }
    };
    let body = substitute(&step.script, vars).map_err(|v| format!("missing variable {v}"))?;
    let mut s = String::new();
    // The file holds substituted values (maybe secrets): it removes itself first. The shell
    // keeps reading through its open descriptor.
    s.push_str("rm -f -- \"$0\" 2>/dev/null\n");
    if header {
        let mut h = format!("# [{}/{}] {}", step.index, total, step.name);
        for l in step.script.lines() {
            h.push_str("\n  ");
            h.push_str(l);
        }
        s.push_str(&format!(
            "printf '\\033[2m%s\\033[0m\\n' {}\n",
            sh_quote(&h)
        ));
    }
    s.push_str(&format!(
        "cd -- {} || exit 1\n",
        sh_quote(&cwd.to_string_lossy())
    ));
    for (k, v) in &step.env {
        let v = substitute(v, vars).map_err(|v| format!("missing variable {v}"))?;
        s.push_str(&format!("export {k}={}\n", sh_quote(&v)));
    }
    s.push_str(&body);
    s.push('\n');
    Ok(Prepared {
        shell: step.lang.shell(default_shell),
        script: s,
        cwd,
    })
}

// ------------------------------------------------------------------ sidecar

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Pending,
    Running,
    Ok,
    Failed,
    Skipped,
}

impl StepState {
    pub fn as_str(self) -> &'static str {
        match self {
            StepState::Pending => "pending",
            StepState::Running => "running",
            StepState::Ok => "ok",
            StepState::Failed => "failed",
            StepState::Skipped => "skipped",
        }
    }

    pub fn mark(self) -> &'static str {
        match self {
            StepState::Pending => "·",
            StepState::Running => "▶",
            StepState::Ok => "✓",
            StepState::Failed => "✗",
            StepState::Skipped => "-",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub index: usize,
    pub name: String,
    pub line: usize,
    pub state: StepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `release.runbook.json`: the last run of `release.md`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    pub version: u32,
    /// The runbook, absolute.
    pub file: String,
    /// SHA-256 of the bytes that ran.
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// running, succeeded, failed, cancelled.
    pub state: String,
    /// pane or inline.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    pub started_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    /// The process that runs it (for "is it still running").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_pid: Option<u32>,
    /// Values given for non-secret variables (secrets are never stored).
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    pub steps: Vec<StepResult>,
}

impl Sidecar {
    pub fn new(file: &Path, sha256: &str, rb: &Runbook, mode: &str, now: f64) -> Sidecar {
        Sidecar {
            version: 1,
            file: file.to_string_lossy().into_owned(),
            sha256: sha256.to_string(),
            title: rb.title.clone(),
            state: "running".into(),
            mode: mode.into(),
            pane: None,
            started_at: now,
            finished_at: None,
            runner_pid: None,
            vars: BTreeMap::new(),
            steps: rb
                .steps
                .iter()
                .map(|s| StepResult {
                    index: s.index,
                    name: s.name.clone(),
                    line: s.line,
                    state: if s.skip {
                        StepState::Skipped
                    } else {
                        StepState::Pending
                    },
                    exit_code: None,
                    duration_ms: None,
                    started_at: None,
                    reason: s.skip.then(|| "skip".to_string()),
                })
                .collect(),
        }
    }

    /// The first step that is neither ok nor skipped (where a resume starts).
    pub fn next_pending(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|s| !matches!(s.state, StepState::Ok | StepState::Skipped))
    }
}

/// `dir/release.md` → `dir/release.runbook.json`.
pub fn sidecar_path(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "runbook".into());
    file.with_file_name(format!("{stem}.runbook.json"))
}

/// Where the sidecar goes when the runbook's directory is read-only:
/// `$LADYBIRD_HOME/runbooks/<12 hex of the path hash>.runbook.json`.
pub fn fallback_sidecar_path(home: &Path, file: &Path) -> PathBuf {
    let h = crate::hash::hex(&crate::hash::sha256(file.to_string_lossy().as_bytes()));
    home.join("runbooks")
        .join(format!("{}.runbook.json", &h[..12]))
}

/// Read a sidecar from either place (the newer one wins).
pub fn load_sidecar(home: &Path, file: &Path) -> Option<Sidecar> {
    let mut best: Option<Sidecar> = None;
    for p in [sidecar_path(file), fallback_sidecar_path(home, file)] {
        if let Some(s) = std::fs::read(&p)
            .ok()
            .and_then(|b| serde_json::from_slice::<Sidecar>(&b).ok())
            && best.as_ref().is_none_or(|b| s.started_at > b.started_at)
        {
            best = Some(s);
        }
    }
    best
}

#[cfg(test)]
#[path = "runbook_tests.rs"]
mod tests;
