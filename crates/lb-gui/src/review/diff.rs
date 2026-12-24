//! Unified diff parser for the review overlay (`git diff` output, as `lb review --json` sends
//! it). Pure: text in, files/hunks/lines out.
//!
//! Handles renames and copies (`rename from`/`similarity index`), binary files (`Binary files
//! ... differ`, `GIT binary patch`), mode changes, CRLF line endings (the `\r` is stripped and
//! remembered), `\ No newline at end of file`, git's C-quoted paths (`"\355\225\234.txt"` is
//! `한.txt`), and caps on lines per file and in total so a huge diff stays cheap to draw: what
//! was cut is counted and shown as a notice.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
    /// `\ No newline at end of file` (applies to the line before).
    NoNewline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// Line numbers in the old and new file (None on the side that lacks the line).
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Text without the `+`/`-`/` ` marker and without a trailing `\r`; control characters
    /// other than tab are replaced, so a diff can never smuggle escapes into a label.
    pub text: String,
    /// The line ended in CRLF.
    pub crlf: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    /// Text after the second `@@` (the enclosing function, when git found one).
    pub section: String,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
}

impl Status {
    pub fn letter(self) -> &'static str {
        match self {
            Status::Modified => "M",
            Status::Added => "A",
            Status::Deleted => "D",
            Status::Renamed => "R",
            Status::Copied => "C",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    /// Path before (None for an added file), without git's `a/` prefix.
    pub old_path: Option<String>,
    /// Path after (None for a deleted file), without `b/`.
    pub new_path: Option<String>,
    pub status: Status,
    pub binary: bool,
    /// `similarity index N%` of a rename or copy.
    pub similarity: Option<u8>,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub hunks: Vec<Hunk>,
    pub adds: u32,
    pub dels: u32,
    /// Diff lines of this file that were not kept (the per-file or total cap).
    pub cut_lines: u32,
    /// The path is absolute or climbs out with `..` (see [`safe_rel`]): shown with a warning,
    /// never joined onto a directory.
    pub unsafe_path: bool,
    /// Some line ended in CRLF.
    pub crlf: bool,
}

impl FileDiff {
    fn new() -> Self {
        FileDiff {
            old_path: None,
            new_path: None,
            status: Status::Modified,
            binary: false,
            similarity: None,
            old_mode: None,
            new_mode: None,
            hunks: Vec::new(),
            adds: 0,
            dels: 0,
            cut_lines: 0,
            unsafe_path: false,
            crlf: false,
        }
    }

    /// The path to show: the new one, or the old one for a deletion.
    pub fn path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("?")
    }

    /// `old → new` for renames and copies, else the path.
    pub fn display(&self) -> String {
        match (self.status, &self.old_path, &self.new_path) {
            (Status::Renamed | Status::Copied, Some(a), Some(b)) if a != b => {
                format!("{a} → {b}")
            }
            _ => self.path().to_string(),
        }
    }

    /// Whether unchanged lines around the changes exist that `lb review --context` could show.
    pub fn has_context(&self) -> bool {
        !self.binary
            && !self.unsafe_path
            && !self.hunks.is_empty()
            && !matches!(self.status, Status::Added | Status::Deleted)
    }

    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len()).sum()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
    /// Lines dropped in total (all caps together).
    pub cut_lines: u64,
    /// The producer (`lb review`) cut the text itself (`# lb review: ...` notice line, or
    /// `truncated: true` in its JSON).
    pub truncated: Option<String>,
}

impl Diff {
    /// Anything left out (by us or by the producer).
    pub fn is_truncated(&self) -> bool {
        self.cut_lines > 0 || self.truncated.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub per_file: usize,
    pub total: usize,
    /// Longest line kept (chars); the rest is cut with `…`.
    pub line_chars: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            per_file: 20_000,
            total: 200_000,
            line_chars: 10_000,
        }
    }
}

/// Is `p` a relative path that stays inside its root (no absolute path, drive, `..`, NUL)?
pub fn safe_rel(p: &str) -> bool {
    if p.is_empty() || p.contains('\0') || p.starts_with('/') || p.starts_with('\\') {
        return false;
    }
    // Windows drive (`C:`) or UNC-ish prefixes.
    let b = p.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return false;
    }
    !p.split(['/', '\\']).any(|c| c == "..")
}

/// Replaces control characters (except tab) and bidi overrides with U+FFFD: a line must not read
/// differently from what it does ("Trojan Source").
pub fn clean(s: &str) -> String {
    let bad = |c: char| {
        (c.is_control() && c != '\t')
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !s.chars().any(bad) {
        return s.to_string();
    }
    s.chars()
        .map(|c| if bad(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Decodes a git path token: C-quoted (`"a/\303\244 b"`) or bare.
pub fn unquote(s: &str) -> String {
    let s = s.trim_end_matches(['\r', '\n']);
    let Some(inner) = s.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
        return s.to_string();
    };
    let b = inner.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let c = b[i + 1];
        match c {
            b'0'..=b'7' => {
                let mut v: u32 = 0;
                let mut n = 0;
                while n < 3 && i + 1 + n < b.len() && (b'0'..=b'7').contains(&b[i + 1 + n]) {
                    v = v * 8 + u32::from(b[i + 1 + n] - b'0');
                    n += 1;
                }
                out.push((v & 0xff) as u8);
                i += 1 + n;
                continue;
            }
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'v' => out.push(11),
            other => out.push(other),
        }
        i += 2;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Strips git's `a/` / `b/` prefix; `/dev/null` is None.
fn strip_side(p: &str) -> Option<String> {
    let p = unquote(p);
    if p == "/dev/null" {
        return None;
    }
    Some(
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(&p)
            .to_string(),
    )
}

/// `diff --git a/x b/y` → (x, y). Quoted forms are split exactly; for bare paths with spaces
/// the header is split where both halves name the same path (the common, non-rename case).
fn parse_git_header(rest: &str) -> (Option<String>, Option<String>) {
    let rest = rest.trim_end_matches('\r');
    if rest.starts_with('"') {
        // "a/..." then a space then the second token.
        let mut esc = false;
        for (i, ch) in rest.char_indices().skip(1) {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                let (a, b) = rest.split_at(i + 1);
                return (strip_side(a), strip_side(b.trim_start()));
            }
        }
        return (strip_side(rest), None);
    }
    if let Some(pos) = rest.find(" \"") {
        return (strip_side(&rest[..pos]), strip_side(&rest[pos + 1..]));
    }
    // Bare: "a/P b/P". Try the middle split first, then the first " b/".
    let n = rest.len();
    if n % 2 == 1 {
        let mid = n / 2;
        if rest.is_char_boundary(mid) && rest.as_bytes()[mid] == b' ' {
            let (a, b) = (&rest[..mid], &rest[mid + 1..]);
            if a.strip_prefix("a/") == b.strip_prefix("b/") {
                return (strip_side(a), strip_side(b));
            }
        }
    }
    match rest.find(" b/") {
        Some(pos) => (strip_side(&rest[..pos]), strip_side(&rest[pos + 1..])),
        None => (strip_side(rest), None),
    }
}

/// `@@ -a,b +c,d @@ section`
fn parse_hunk_header(l: &str) -> Option<Hunk> {
    let rest = l.strip_prefix("@@ -")?;
    let end = rest.find(" @@")?;
    let (ranges, section) = (&rest[..end], &rest[end + 3..]);
    let (old, new) = ranges.split_once(" +")?;
    let range = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (old_start, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some(Hunk {
        old_start,
        old_len,
        new_start,
        new_len,
        section: clean(section.trim()),
        lines: Vec::new(),
    })
}

fn cut_line(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((end, _)) => {
            let mut out = clean(&s[..end]);
            out.push('…');
            out
        }
        None => clean(s),
    }
}

struct Parser {
    lim: Limits,
    out: Diff,
    cur: Option<FileDiff>,
    kept_total: usize,
    kept_file: usize,
    // Counters inside the current hunk.
    old_no: u32,
    new_no: u32,
    old_left: u32,
    new_left: u32,
    in_hunk: bool,
}

impl Parser {
    fn finish_file(&mut self) {
        if let Some(mut f) = self.cur.take() {
            f.unsafe_path = [&f.old_path, &f.new_path]
                .into_iter()
                .flatten()
                .any(|p| !safe_rel(p));
            f.old_path = f.old_path.map(|p| clean(&p));
            f.new_path = f.new_path.map(|p| clean(&p));
            if f.old_path.is_none() && f.new_path.is_some() {
                f.status = Status::Added;
            } else if f.new_path.is_none() && f.old_path.is_some() {
                f.status = Status::Deleted;
            }
            self.out.files.push(f);
        }
        self.in_hunk = false;
        self.kept_file = 0;
    }

    fn file(&mut self) -> &mut FileDiff {
        self.cur.get_or_insert_with(FileDiff::new)
    }

    fn header_line(&mut self, l: &str) {
        let f = self.file();
        if let Some(r) = l.strip_prefix("rename from ") {
            f.old_path = Some(unquote(r));
            f.status = Status::Renamed;
        } else if let Some(r) = l.strip_prefix("rename to ") {
            f.new_path = Some(unquote(r));
            f.status = Status::Renamed;
        } else if let Some(r) = l.strip_prefix("copy from ") {
            f.old_path = Some(unquote(r));
            f.status = Status::Copied;
        } else if let Some(r) = l.strip_prefix("copy to ") {
            f.new_path = Some(unquote(r));
            f.status = Status::Copied;
        } else if let Some(r) = l.strip_prefix("similarity index ") {
            f.similarity = r.trim_end_matches('%').parse().ok();
        } else if let Some(r) = l.strip_prefix("new file mode ") {
            f.status = Status::Added;
            f.new_mode = Some(r.to_string());
            f.old_path = None;
        } else if let Some(r) = l.strip_prefix("deleted file mode ") {
            f.status = Status::Deleted;
            f.old_mode = Some(r.to_string());
            f.new_path = None;
        } else if let Some(r) = l.strip_prefix("old mode ") {
            f.old_mode = Some(r.to_string());
        } else if let Some(r) = l.strip_prefix("new mode ") {
            f.new_mode = Some(r.to_string());
        } else if l.starts_with("Binary files ") || l == "GIT binary patch" {
            f.binary = true;
            if let Some(r) = l.strip_prefix("Binary files ")
                && let Some(r) = r.strip_suffix(" differ")
                && let Some((a, b)) = r.split_once(" and ")
            {
                // Fills paths when there was no `diff --git` header (plain `diff`).
                if f.old_path.is_none() && f.new_path.is_none() {
                    f.old_path = strip_side(a);
                    f.new_path = strip_side(b);
                }
            }
        } else if let Some(r) = l.strip_prefix("--- ") {
            let p = strip_side(r.split('\t').next().unwrap_or(r));
            if f.status != Status::Renamed && f.status != Status::Copied {
                f.old_path = p;
            }
        } else if let Some(r) = l.strip_prefix("+++ ") {
            let p = strip_side(r.split('\t').next().unwrap_or(r));
            if f.status != Status::Renamed && f.status != Status::Copied {
                f.new_path = p;
            }
        }
        // `index ...`, `dissimilarity index`, binary patch data: nothing to keep.
    }

    fn body_line(&mut self, raw: &str) {
        let (line, crlf) = match raw.strip_suffix('\r') {
            Some(s) => (s, true),
            None => (raw, false),
        };
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Add, &line[1..]),
            Some(b'-') => (LineKind::Del, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            Some(b'\\') => (LineKind::NoNewline, line),
            // An empty line inside a hunk is an empty context line (some tools strip the space).
            None => (LineKind::Context, ""),
            _ => {
                self.in_hunk = false;
                self.header_line(raw);
                return;
            }
        };
        let (old, new) = match kind {
            LineKind::Context => {
                let v = (Some(self.old_no), Some(self.new_no));
                self.old_no = self.old_no.saturating_add(1);
                self.new_no = self.new_no.saturating_add(1);
                self.old_left = self.old_left.saturating_sub(1);
                self.new_left = self.new_left.saturating_sub(1);
                v
            }
            LineKind::Add => {
                let v = (None, Some(self.new_no));
                self.new_no = self.new_no.saturating_add(1);
                self.new_left = self.new_left.saturating_sub(1);
                v
            }
            LineKind::Del => {
                let v = (Some(self.old_no), None);
                self.old_no = self.old_no.saturating_add(1);
                self.old_left = self.old_left.saturating_sub(1);
                v
            }
            LineKind::NoNewline => (None, None),
        };
        let lim = self.lim;
        let keep = self.kept_file < lim.per_file && self.kept_total < lim.total;
        let f = self.cur.get_or_insert_with(FileDiff::new);
        match kind {
            LineKind::Add => f.adds += 1,
            LineKind::Del => f.dels += 1,
            _ => {}
        }
        f.crlf |= crlf;
        if keep {
            if let Some(h) = f.hunks.last_mut() {
                h.lines.push(Line {
                    kind,
                    old,
                    new,
                    text: cut_line(text, lim.line_chars),
                    crlf,
                });
            }
            self.kept_file += 1;
            self.kept_total += 1;
        } else {
            f.cut_lines += 1;
            self.out.cut_lines += 1;
        }
        if self.old_left == 0 && self.new_left == 0 && kind != LineKind::NoNewline {
            // Hunk complete; a following `\ No newline` is still accepted.
            self.in_hunk = false;
        }
    }
}

/// Parses `text` (one or more `git diff` outputs, concatenated).
pub fn parse(text: &str, lim: Limits) -> Diff {
    let mut p = Parser {
        lim,
        out: Diff::default(),
        cur: None,
        kept_total: 0,
        kept_file: 0,
        old_no: 0,
        new_no: 0,
        old_left: 0,
        new_left: 0,
        in_hunk: false,
    };
    for raw in text.split('\n') {
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            p.finish_file();
            let (a, b) = parse_git_header(rest);
            let f = p.file();
            f.old_path = a;
            f.new_path = b;
            continue;
        }
        if let Some(note) = raw.strip_prefix("# lb review: ") {
            p.out.truncated = Some(clean(note.trim_end()));
            continue;
        }
        if raw.starts_with("@@ ")
            && p.cur.is_some()
            && let Some(h) = parse_hunk_header(raw.trim_end_matches('\r'))
        {
            p.old_no = h.old_start;
            p.new_no = h.new_start;
            p.old_left = h.old_len;
            p.new_left = h.new_len;
            p.in_hunk = true;
            p.file().hunks.push(h);
            continue;
        }
        if p.in_hunk || raw == "\\ No newline at end of file" {
            p.body_line(raw);
        } else if !raw.is_empty() {
            if raw.starts_with("--- ") && p.cur.as_ref().is_some_and(|f| !f.hunks.is_empty()) {
                // Plain `diff -u` output: a new file starts without `diff --git`.
                p.finish_file();
            }
            p.header_line(raw);
        }
    }
    p.finish_file();
    p.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Diff {
        parse(s, Limits::default())
    }

    const MOD: &str = "diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,4 +1,5 @@ fn main() {
 fn main() {
-    println!(\"hi\");
+    println!(\"hello\");
+    println!(\"world\");
 }

@@ -10,2 +11,2 @@
 a
-b
+c
";

    #[test]
    fn modified_file_with_two_hunks() {
        let d = p(MOD);
        assert_eq!(d.files.len(), 1);
        let f = &d.files[0];
        assert_eq!(f.path(), "src/main.rs");
        assert_eq!(f.status, Status::Modified);
        assert_eq!((f.adds, f.dels), (3, 2));
        assert_eq!(f.hunks.len(), 2);
        assert_eq!(f.hunks[0].section, "fn main() {");
        let l = &f.hunks[0].lines;
        assert_eq!(l[0].kind, LineKind::Context);
        assert_eq!((l[0].old, l[0].new), (Some(1), Some(1)));
        assert_eq!(l[1].kind, LineKind::Del);
        assert_eq!(l[1].old, Some(2));
        assert_eq!(l[2].new, Some(2));
        assert_eq!(l[3].new, Some(3));
        assert_eq!((l[4].old, l[4].new), (Some(3), Some(4)));
        // The empty context line (" ") is kept.
        assert_eq!(l.len(), 6);
        assert_eq!(f.hunks[1].lines[2].new, Some(12));
        assert!(!d.is_truncated());
    }

    #[test]
    fn rename_with_and_without_changes() {
        let d = p("diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/a.rs b/b.rs
similarity index 90%
rename from a.rs
rename to b.rs
index 1..2 100644
--- a/a.rs
+++ b/b.rs
@@ -1 +1 @@
-x
+y
");
        assert_eq!(d.files.len(), 2);
        let f = &d.files[0];
        assert_eq!(f.status, Status::Renamed);
        assert_eq!(f.old_path.as_deref(), Some("old name.txt"));
        assert_eq!(f.new_path.as_deref(), Some("new name.txt"));
        assert_eq!(f.similarity, Some(100));
        assert!(f.hunks.is_empty());
        assert_eq!(f.display(), "old name.txt → new name.txt");
        let g = &d.files[1];
        assert_eq!(g.status, Status::Renamed);
        assert_eq!(g.similarity, Some(90));
        assert_eq!((g.adds, g.dels), (1, 1));
    }

    #[test]
    fn binary_added_deleted_and_mode() {
        let d = p("diff --git a/logo.png b/logo.png
new file mode 100644
index 0000000..1234567
Binary files /dev/null and b/logo.png differ
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 1234567..0000000
--- a/gone.txt
+++ /dev/null
@@ -1,2 +0,0 @@
-one
-two
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git a/blob.bin b/blob.bin
index 1..2 100644
GIT binary patch
literal 10
RcmZQzKn0Wl00000

literal 0
HcmV?d00001

");
        assert_eq!(d.files.len(), 4);
        assert_eq!(d.files[0].status, Status::Added);
        assert!(d.files[0].binary);
        assert_eq!(d.files[0].path(), "logo.png");
        assert_eq!(d.files[1].status, Status::Deleted);
        assert_eq!(d.files[1].path(), "gone.txt");
        assert_eq!(d.files[1].dels, 2);
        assert_eq!(d.files[2].old_mode.as_deref(), Some("100644"));
        assert_eq!(d.files[2].new_mode.as_deref(), Some("100755"));
        assert!(d.files[3].binary);
        assert!(d.files[3].hunks.is_empty());
    }

    #[test]
    fn crlf_lines_are_stripped_and_flagged() {
        let d = p(
            "diff --git a/w.txt b/w.txt\r\n--- a/w.txt\r\n+++ b/w.txt\r\n@@ -1,2 +1,2 @@\r\n keep\r\n-old\r\n+new\r\n",
        );
        let f = &d.files[0];
        assert_eq!(f.path(), "w.txt");
        assert!(f.crlf);
        let l = &f.hunks[0].lines;
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].text, "old");
        assert!(l[2].crlf);
        assert!(!l[2].text.contains('\r'));
    }

    #[test]
    fn korean_filenames_quoted_and_raw() {
        // core.quotePath=true (git's default) octal-escapes UTF-8.
        let d = p("diff --git \"a/\\355\\225\\234\\352\\270\\200.txt\" \"b/\\355\\225\\234\\352\\270\\200.txt\"
new file mode 100644
--- /dev/null
+++ \"b/\\355\\225\\234\\352\\270\\200.txt\"
@@ -0,0 +1 @@
+안녕
diff --git a/문서/메모.md b/문서/메모.md
--- a/문서/메모.md
+++ b/문서/메모.md
@@ -1 +1 @@
-가
+나
");
        assert_eq!(d.files.len(), 2);
        assert_eq!(d.files[0].path(), "한글.txt");
        assert_eq!(d.files[0].status, Status::Added);
        assert_eq!(d.files[0].hunks[0].lines[0].text, "안녕");
        assert_eq!(d.files[1].path(), "문서/메모.md");
        assert!(!d.files[1].unsafe_path);
    }

    #[test]
    fn spaces_and_quotes_in_paths() {
        let d = p("diff --git a/my file.txt b/my file.txt
--- a/my file.txt
+++ b/my file.txt
@@ -1 +1 @@
-a
+b
diff --git \"a/tab\\there\" \"b/tab\\there\"
--- \"a/tab\\there\"
+++ \"b/tab\\there\"
@@ -1 +1 @@
-a
+b
");
        assert_eq!(d.files[0].path(), "my file.txt");
        assert_eq!(d.files[1].path(), "tab\there");
    }

    #[test]
    fn no_newline_marker() {
        let d = p("diff --git a/x b/x
--- a/x
+++ b/x
@@ -1 +1 @@
-a
\\ No newline at end of file
+a
");
        let l = &d.files[0].hunks[0].lines;
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].kind, LineKind::NoNewline);
    }

    #[test]
    fn huge_diff_is_capped_with_counts() {
        let mut s =
            String::from("diff --git a/big b/big\n--- a/big\n+++ b/big\n@@ -0,0 +1,20000 @@\n");
        for i in 0..20_000 {
            s.push_str(&format!("+line {i}\n"));
        }
        s.push_str("diff --git a/small b/small\n--- a/small\n+++ b/small\n@@ -1 +1 @@\n-a\n+b\n");
        let lim = Limits {
            per_file: 1_000,
            total: 1_001,
            line_chars: 50,
        };
        let d = parse(&s, lim);
        assert_eq!(d.files.len(), 2, "files after the cap are still listed");
        let big = &d.files[0];
        assert_eq!(big.adds, 20_000, "counts cover the whole file");
        assert_eq!(big.line_count(), 1_000);
        assert_eq!(big.cut_lines, 19_000);
        let small = &d.files[1];
        assert_eq!(small.line_count(), 1, "the total cap leaves one line");
        assert_eq!(small.cut_lines, 1);
        assert_eq!(d.cut_lines, 19_001);
        assert!(d.is_truncated());
    }

    #[test]
    fn producer_truncation_notice() {
        let d = p(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n# lb review: diff truncated at 100 bytes (5000 bytes in all)\n",
        );
        assert_eq!(
            d.truncated.as_deref(),
            Some("diff truncated at 100 bytes (5000 bytes in all)")
        );
        assert!(d.is_truncated());
        assert_eq!(d.files.len(), 1);
    }

    #[test]
    fn long_lines_and_control_chars_are_cleaned() {
        let max = Limits::default().line_chars;
        let long = "x".repeat(max * 5);
        let d = p(&format!(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n-a\n+{long}\n+\x1b[31mred\x07\n"
        ));
        let l = &d.files[0].hunks[0].lines;
        assert!(l[1].text.chars().count() <= max + 1);
        assert!(l[1].text.ends_with('…'));
        assert_eq!(l[2].text, "\u{fffd}[31mred\u{fffd}");
    }

    #[test]
    fn traversal_paths_are_flagged() {
        let d = p("diff --git a/../../etc/passwd b/../../etc/passwd
--- a/../../etc/passwd
+++ b/../../etc/passwd
@@ -1 +1 @@
-a
+b
diff --git a/ok/x b/ok/x
--- /dev/null
+++ b//abs/path
@@ -0,0 +1 @@
+x
");
        assert!(d.files[0].unsafe_path);
        assert!(d.files[1].unsafe_path, "{:?}", d.files[1].new_path);
        for bad in [
            "/etc/x",
            "..",
            "a/../../b",
            "C:\\x",
            "a\0b",
            "",
            "\\\\srv\\x",
        ] {
            assert!(!safe_rel(bad), "{bad:?}");
        }
        for good in ["a", "a/b.c", "..a/b", "a..b", "한글/파일.txt", ".hidden"] {
            assert!(safe_rel(good), "{good:?}");
        }
    }

    #[test]
    fn garbage_does_not_panic() {
        for s in [
            "",
            "@@ -1 +1 @@\n+x",
            "diff --git ",
            "diff --git \"a/unterminated",
            "diff --git a/x b/x\n@@ -a,b +c,d @@\n+x",
            "diff --git a/x b/x\n@@ -1,99999999999 +1 @@\n+x",
            "\\ No newline at end of file",
            "diff --git \"a/\\3\" \"b/\\",
        ] {
            let _ = p(s);
        }
    }

    #[test]
    fn plain_diff_u_without_git_header() {
        let d = p("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n--- a/y\n+++ b/y\n@@ -1 +1 @@\n-c\n+d\n");
        assert_eq!(d.files.len(), 2);
        assert_eq!(d.files[1].path(), "y");
    }

    #[test]
    fn untracked_no_index_diff() {
        // `git diff --no-index -- /dev/null new.txt` as lb review emits for untracked files.
        let d = p("diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..e69de29
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+one
+two
");
        assert_eq!(d.files[0].status, Status::Added);
        assert_eq!(d.files[0].old_path, None);
        assert_eq!(d.files[0].adds, 2);
    }
}
