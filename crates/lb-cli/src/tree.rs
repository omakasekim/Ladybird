//! `lb tree`, `lb branch`, `lb session export|import`: the session tree (Pi-like forks) and
//! single-file session archives (JSON compressed with zstd).

use crate::{Ctx, insert_opt, pane_line, str_of, target_or_env};
use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use ruzstd::decoding::StreamingDecoder;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const EXPORT_FORMAT: &str = "ladybird.session";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const MAX_COMPRESSED: usize = 64 * 1024 * 1024;
const MAX_DECOMPRESSED: usize = 256 * 1024 * 1024;
const MAX_FRAME_DOC: usize = 15 * 1024 * 1024;

#[derive(Args)]
pub struct TreeArgs {
    /// Only this session (id or name).
    #[arg(long, short)]
    pub session: Option<String>,
}

#[derive(Args)]
pub struct BranchArgs {
    /// Pane to fork (default $LADYBIRD_PANE).
    pub target: Option<String>,
    /// Branch name; also the new pane's label.
    #[arg(long, short)]
    pub label: Option<String>,
    /// right, left, below or above.
    #[arg(long, short)]
    pub direction: Option<String>,
    /// Fork point: a block id or "last" (default: the parent's last finished block).
    #[arg(long)]
    pub block: Option<String>,
}

#[derive(Subcommand)]
pub enum SessionCmd {
    /// Save a session to one file (JSON + zstd).
    Export {
        /// Session id or name (default: the active session).
        session: Option<String>,
        /// Output file (default: <session name>.lbsession; - for stdout).
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Leave scrollback out.
        #[arg(long)]
        no_scrollback: bool,
    },
    /// Restore a session file as a new session.
    Import {
        /// The file (- for stdin).
        file: PathBuf,
        /// Name for the new session.
        #[arg(long)]
        name: Option<String>,
        /// Run the saved commands (default: start shells and show what each pane ran).
        #[arg(long)]
        run: bool,
    },
}

pub fn tree(ctx: &Ctx, a: TreeArgs) -> Result<i32> {
    let mut p = json!({});
    insert_opt(&mut p, "session", a.session.map(Value::String));
    let res = ctx.connect()?.call("session.tree", p)?;
    ctx.out(&res, || render_tree(&res))?;
    Ok(0)
}

pub fn branch(ctx: &Ctx, a: BranchArgs) -> Result<i32> {
    let mut p = json!({ "target": target_or_env(a.target)? });
    insert_opt(&mut p, "label", a.label.map(Value::String));
    insert_opt(&mut p, "direction", a.direction.map(Value::String));
    if let Some(b) = a.block.as_deref() {
        insert_opt(&mut p, "block", Some(parse_block(b)?));
    }
    let res = ctx.connect()?.call("pane.fork", p)?;
    ctx.out(&res, || pane_line(&res))?;
    Ok(0)
}

pub fn session(ctx: &Ctx, c: SessionCmd) -> Result<i32> {
    match c {
        SessionCmd::Export {
            session,
            output,
            no_scrollback,
        } => export_session(ctx, session, output, no_scrollback),
        SessionCmd::Import { file, name, run } => import_session(ctx, file, name, run),
    }
}

fn parse_block(b: &str) -> Result<Value> {
    if b == "last" {
        Ok(Value::String("last".into()))
    } else if !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit()) {
        let n: u64 = b
            .parse()
            .with_context(|| format!("invalid block id {b:?}"))?;
        Ok(json!(n))
    } else {
        bail!("--block must be \"last\" or a block id number, got {b:?}")
    }
}

fn export_session(
    ctx: &Ctx,
    session: Option<String>,
    output: Option<PathBuf>,
    no_scrollback: bool,
) -> Result<i32> {
    let mut p = json!({ "scrollback": !no_scrollback });
    insert_opt(&mut p, "session", session.clone().map(Value::String));
    let doc = ctx.connect()?.call("session.export", p)?;
    let encoded = encode_file(&doc)?;

    let to_stdout = output.as_deref() == Some(Path::new("-"));
    if to_stdout {
        let mut out = std::io::stdout().lock();
        out.write_all(&encoded)?;
        out.flush()?;
        return Ok(0);
    }

    let sess_name = doc
        .pointer("/session/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let path = match output {
        Some(p) => p,
        None => PathBuf::from(format!("{}.lbsession", sanitize_filename(sess_name))),
    };
    write_private_atomic(&path, &encoded)?;

    let sess_label = session
        .as_deref()
        .or((!sess_name.is_empty()).then_some(sess_name))
        .unwrap_or("session");
    let panes = doc
        .get("panes")
        .and_then(Value::as_object)
        .map_or(0, |m| m.len());
    let scrollback_bytes = doc
        .get("scrollback_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let bytes = encoded.len() as u64;
    let file_str = path.to_string_lossy().into_owned();
    let summary = json!({
        "file": file_str,
        "session": sess_label,
        "panes": panes,
        "bytes": bytes,
        "scrollback_bytes": scrollback_bytes,
    });
    let pane_word = if panes == 1 { "pane" } else { "panes" };
    ctx.out(&summary, || {
        format!(
            "exported {sess_label} ({panes} {pane_word}, {} scrollback) to {file_str} ({})",
            fmt_bytes(scrollback_bytes),
            fmt_bytes(bytes),
        )
    })?;
    Ok(0)
}

fn import_session(ctx: &Ctx, file: PathBuf, name: Option<String>, run: bool) -> Result<i32> {
    let raw = read_capped(&file, MAX_COMPRESSED)?;
    let mut doc = decode_file(&raw)?;
    if doc.get("format").and_then(Value::as_str) != Some(EXPORT_FORMAT) {
        bail!("not a Ladybird session file (missing format \"{EXPORT_FORMAT}\")");
    }

    let has_non_shell = doc
        .get("panes")
        .and_then(Value::as_object)
        .is_some_and(|panes| {
            panes
                .values()
                .any(|p| p.get("shell").and_then(Value::as_bool) == Some(false))
        });

    let dropped = trim_doc_to_fit(&mut doc, MAX_FRAME_DOC);
    if !dropped.is_empty() {
        eprintln!(
            "lb: warning: session exceeded {}; dropped scrollback from {} {}: {}",
            fmt_bytes(MAX_FRAME_DOC as u64),
            dropped.len(),
            if dropped.len() == 1 { "pane" } else { "panes" },
            dropped.join(", "),
        );
    }
    if serde_json::to_vec(&doc)?.len() > MAX_FRAME_DOC {
        bail!(
            "session document is still larger than {} after dropping scrollback",
            fmt_bytes(MAX_FRAME_DOC as u64)
        );
    }

    let mut p = json!({ "doc": doc, "run": run });
    insert_opt(&mut p, "name", name.map(Value::String));
    let res = ctx.connect()?.call("session.import", p)?;
    ctx.out(&res, || render_import(&res, run, has_non_shell))?;
    Ok(0)
}

fn render_import(res: &Value, run: bool, has_non_shell: bool) -> String {
    let (sid, sname) = match res.get("session") {
        Some(Value::Object(o)) => (
            o.get("id").and_then(Value::as_str).unwrap_or("?"),
            o.get("name").and_then(Value::as_str).unwrap_or(""),
        ),
        Some(Value::String(s)) => (s.as_str(), ""),
        _ => ("?", ""),
    };
    let panes = res
        .get("panes")
        .and_then(Value::as_object)
        .map_or(0, |m| m.len());
    let pane_word = if panes == 1 { "pane" } else { "panes" };
    let mut out = if sname.is_empty() {
        format!("imported as {sid} ({panes} {pane_word})\n")
    } else {
        format!("imported as {sid} {sname} ({panes} {pane_word})\n")
    };
    if !run && has_non_shell {
        out.push_str("commands were not run; rerun with --run to start them\n");
    }
    if let Some(failed) = res.get("failed").and_then(Value::as_array) {
        for f in failed {
            match f {
                Value::Object(o) => {
                    let pane = o.get("pane").and_then(Value::as_str).unwrap_or("?");
                    let err = o.get("error").and_then(Value::as_str).unwrap_or("failed");
                    let _ = writeln!(out, "failed to start {pane}: {err}");
                }
                other => {
                    let _ = writeln!(out, "failed: {other}");
                }
            }
        }
    }
    out
}

/// Render the response of `session.tree` with box-drawing characters.
pub fn render_tree(v: &Value) -> String {
    let empty = Vec::new();
    let sessions = v
        .get("sessions")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    if sessions.is_empty() {
        return "no sessions\n".to_string();
    }
    let mut out = String::new();
    for sess in sessions {
        let id = str_of(sess, "id");
        let name = str_of(sess, "name");
        if name.is_empty() {
            let _ = writeln!(out, "{id}");
        } else {
            let _ = writeln!(out, "{id} {name}");
        }
        let roots = sess
            .get("roots")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        for (i, root) in roots.iter().enumerate() {
            render_node(root, "", i + 1 == roots.len(), &mut out);
        }
    }
    out
}

fn render_node(node: &Value, prefix: &str, is_last: bool, out: &mut String) {
    let connector = if is_last { "└─ " } else { "├─ " };
    let child_prefix = if is_last {
        format!("{prefix}   ")
    } else {
        format!("{prefix}│  ")
    };

    let pane = match node.get("pane").and_then(Value::as_str) {
        Some(p) if !p.is_empty() => p,
        _ => "?",
    };
    let label = node
        .get("label")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let branch = node
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let agent = node
        .get("agent")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let title = str_of(node, "title");
    let status = node
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("idle");
    let block = node.get("block").and_then(Value::as_u64);
    let detached = node.get("detached").and_then(Value::as_bool) == Some(true);
    let parent = node
        .get("parent")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let origin = node
        .get("origin")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let mut line = format!("{prefix}{connector}{pane}");
    // The pane label (what commands target), then the branch name when it says something else.
    if let Some(l) = label {
        let _ = write!(line, " {l}");
    }
    if let Some(b) = branch
        && Some(b) != label
    {
        let _ = write!(line, " [{b}]");
    }
    if detached && let Some(par) = parent {
        match origin {
            Some(o) => {
                let _ = write!(line, " ↖{par}@{o}");
            }
            None => {
                let _ = write!(line, " ↖{par}");
            }
        }
    }
    let what = agent.unwrap_or(title);
    if !what.is_empty() {
        let _ = write!(line, "  {what}");
    }
    let _ = write!(line, "  {status}");
    if let Some(b) = block {
        let _ = write!(line, "  @{b}");
    }
    if let Some(wb) = node
        .pointer("/worktree/branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let wb: String = wb.chars().filter(|c| !c.is_control()).collect();
        let _ = write!(line, "  ⎇ {wb}");
    }
    out.push_str(&line);
    out.push('\n');

    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for (i, child) in children.iter().enumerate() {
            render_node(child, &child_prefix, i + 1 == children.len(), out);
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "session".to_string()
    } else {
        s
    }
}

fn fmt_bytes(b: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if b >= MIB {
        format!("{:.1} MiB", b as f64 / MIB as f64)
    } else if b >= KIB {
        format!("{} KiB", (b + KIB / 2) / KIB)
    } else {
        format!("{b} B")
    }
}

fn fmt_limit(limit: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if limit >= MIB && limit.is_multiple_of(MIB) {
        format!("{} MiB", limit / MIB)
    } else {
        fmt_bytes(limit as u64)
    }
}

fn encode_file(v: &Value) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(v)?;
    Ok(compress_to_vec(raw.as_slice(), CompressionLevel::Fastest))
}

fn decode_file(bytes: &[u8]) -> Result<Value> {
    decode_file_with_limit(bytes, MAX_DECOMPRESSED)
}

fn decode_file_with_limit(bytes: &[u8], max_decompressed: usize) -> Result<Value> {
    if bytes.starts_with(&ZSTD_MAGIC) {
        let decoder =
            StreamingDecoder::new(bytes).map_err(|e| anyhow!("invalid zstd stream: {e}"))?;
        let mut out = Vec::new();
        decoder
            .take(max_decompressed as u64 + 1)
            .read_to_end(&mut out)
            .context("decompressing session file")?;
        if out.len() > max_decompressed {
            bail!(
                "decompressed session is larger than {}",
                fmt_limit(max_decompressed)
            );
        }
        return serde_json::from_slice(&out).context("invalid JSON in session file");
    }
    if bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| *b == b'{')
    {
        return serde_json::from_slice(bytes).context("invalid JSON in session file");
    }
    bail!("not a Ladybird session file")
}

pub(crate) fn read_capped(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let label = if path == Path::new("-") {
        let stdin = std::io::stdin();
        stdin
            .lock()
            .take(limit as u64 + 1)
            .read_to_end(&mut buf)
            .context("reading stdin")?;
        "stdin".to_string()
    } else {
        let f = OpenOptions::new()
            .read(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        f.take(limit as u64 + 1)
            .read_to_end(&mut buf)
            .with_context(|| format!("reading {}", path.display()))?;
        path.display().to_string()
    };
    if buf.len() > limit {
        bail!("{label} is larger than {}", fmt_limit(limit));
    }
    Ok(buf)
}

fn write_private_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);

    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> Result<()> {
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("setting permissions on {}", tmp.display()))?;
        }
        f.write_all(data)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.flush()
            .with_context(|| format!("flushing {}", tmp.display()))?;
        drop(f);
        std::fs::rename(&tmp, path)
            .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res
}

/// Drop `scrollback_b64` from the largest panes until the serialized doc fits in `limit`.
/// Returns the pane ids whose scrollback was removed.
fn trim_doc_to_fit(doc: &mut Value, limit: usize) -> Vec<String> {
    let mut dropped = Vec::new();
    while serde_json::to_vec(doc).map(|b| b.len()).unwrap_or(0) > limit {
        let largest = doc
            .get("panes")
            .and_then(Value::as_object)
            .and_then(|panes| {
                panes
                    .iter()
                    .filter_map(|(id, p)| {
                        p.get("scrollback_b64")
                            .and_then(Value::as_str)
                            .map(|s| (id.clone(), s.len()))
                    })
                    .max_by_key(|(_, len)| *len)
            });
        let Some((id, _)) = largest else {
            break;
        };
        if let Some(pane) = doc
            .get_mut("panes")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut(&id))
            .and_then(Value::as_object_mut)
        {
            pane.remove("scrollback_b64");
        }
        dropped.push(id);
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn render_tree_nested_detached_origin_and_labels() {
        let v = json!({
            "sessions": [{
                "id": "s1",
                "name": "main",
                "roots": [
                    {
                        "pane": "p1",
                        "label": "build",
                        "title": "zsh",
                        "agent": "claude",
                        "status": "working",
                        "children": [
                            {
                                "pane": "p4",
                                "label": "exp-4",
                                "branch": "try-a",
                                "title": "zsh",
                                "agent": "claude",
                                "status": "waiting",
                                "block": 7,
                                "children": []
                            },
                            {
                                "pane": "p5",
                                "label": "try-b",
                                "branch": "try-b",
                                "title": "",
                                "agent": null,
                                "status": "idle",
                                "children": []
                            }
                        ]
                    },
                    {
                        "pane": "p2",
                        "label": null,
                        "title": "zsh",
                        "agent": null,
                        "status": "idle",
                        "children": [
                            {
                                "pane": "p6",
                                "label": null,
                                "title": "",
                                "agent": null,
                                "status": "idle",
                                "parent": "p9",
                                "detached": true,
                                "children": []
                            },
                            {
                                "pane": "p7",
                                "label": null,
                                "branch": "alt",
                                "title": "codex",
                                "agent": null,
                                "status": "done",
                                "parent": "p3",
                                "origin": "otherhost",
                                "detached": true,
                                "block": 12,
                                "children": []
                            }
                        ]
                    }
                ]
            }]
        });

        let expected = "\
s1 main
├─ p1 build  claude  working
│  ├─ p4 exp-4 [try-a]  claude  waiting  @7
│  └─ p5 try-b  idle
└─ p2  zsh  idle
   ├─ p6 ↖p9  idle
   └─ p7 [alt] ↖p3@otherhost  codex  done  @12
";
        assert_eq!(render_tree(&v), expected);
    }

    #[test]
    fn render_tree_empty() {
        assert_eq!(render_tree(&json!({"sessions": []})), "no sessions\n");
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_filename("main"), "main");
        assert_eq!(sanitize_filename("my_proj-1.2"), "my_proj-1.2");
        assert_eq!(sanitize_filename("feat/auth: test!"), "feat_auth__test_");
        assert_eq!(sanitize_filename(""), "session");
    }

    #[test]
    fn round_trip_zstd() {
        let doc = json!({
            "format": EXPORT_FORMAT,
            "version": 1,
            "session": { "name": "main", "tabs": [] },
            "panes": { "p1": { "title": "hello", "scrollback_b64": "AAAA".repeat(200) } },
            "scrollback_bytes": 600
        });
        let compressed = encode_file(&doc).unwrap();
        assert!(compressed.starts_with(&ZSTD_MAGIC));
        let decoded = decode_file(&compressed).unwrap();
        assert_eq!(decoded, doc);
    }

    #[test]
    fn decode_enforces_limit() {
        let doc = json!({
            "format": EXPORT_FORMAT,
            "data": "x".repeat(4096)
        });
        let compressed = encode_file(&doc).unwrap();
        assert!(compressed.starts_with(&ZSTD_MAGIC));
        let err = decode_file_with_limit(&compressed, 1024).unwrap_err();
        assert!(
            err.to_string()
                .contains("decompressed session is larger than"),
            "unexpected error: {err}"
        );
        // Verify exact wording for the 256 MiB constant formatting helper.
        assert_eq!(fmt_limit(MAX_DECOMPRESSED), "256 MiB");
    }

    #[test]
    fn decode_plain_json_and_bad_magic() {
        let plain = b"  \n\t{\"format\":\"ladybird.session\",\"version\":1}";
        let v = decode_file(plain).unwrap();
        assert_eq!(v["format"], EXPORT_FORMAT);

        let err = decode_file(b"not zstd or json").unwrap_err();
        assert_eq!(err.to_string(), "not a Ladybird session file");

        let err_empty = decode_file(b"   ").unwrap_err();
        assert_eq!(err_empty.to_string(), "not a Ladybird session file");
    }

    #[test]
    fn trim_drops_largest_first() {
        let mut doc = json!({
            "format": EXPORT_FORMAT,
            "panes": {
                "p1": { "label": "small", "scrollback_b64": "a".repeat(20) },
                "p2": { "label": "huge", "scrollback_b64": "b".repeat(500) },
                "p3": { "label": "medium", "scrollback_b64": "c".repeat(200) }
            }
        });
        let no_drop = trim_doc_to_fit(&mut doc, 10_000);
        assert!(no_drop.is_empty());

        let dropped = trim_doc_to_fit(&mut doc, 450);
        assert_eq!(dropped, vec!["p2"]);
        assert!(doc["panes"]["p2"].get("scrollback_b64").is_none());
        assert!(doc["panes"]["p1"].get("scrollback_b64").is_some());
        assert!(doc["panes"]["p3"].get("scrollback_b64").is_some());
        assert!(serde_json::to_vec(&doc).unwrap().len() <= 450);

        // Even with an impossibly small limit, it terminates once all scrollback is removed.
        let dropped_all = trim_doc_to_fit(&mut doc, 10);
        assert_eq!(dropped_all, vec!["p3", "p1"]);
        assert!(doc["panes"]["p1"].get("scrollback_b64").is_none());
        assert!(doc["panes"]["p3"].get("scrollback_b64").is_none());
    }

    #[test]
    fn parse_block_values() {
        assert_eq!(parse_block("last").unwrap(), json!("last"));
        assert_eq!(parse_block("0").unwrap(), json!(0));
        assert_eq!(parse_block("42").unwrap(), json!(42));
        assert!(parse_block("").is_err());
        assert!(parse_block("-1").is_err());
        assert!(parse_block("+5").is_err());
        assert!(parse_block("abc").is_err());
    }

    #[test]
    fn render_import_messages() {
        let res = json!({
            "session": { "id": "s4", "name": "main" },
            "panes": { "p1": "p10", "p2": "p11", "p3": "p12" },
            "failed": [{ "pane": "p3", "error": "spawn failed" }]
        });
        let out = render_import(&res, false, true);
        assert_eq!(
            out,
            "imported as s4 main (3 panes)\ncommands were not run; rerun with --run to start them\nfailed to start p3: spawn failed\n"
        );
        let out_run = render_import(&res, true, true);
        assert!(!out_run.contains("commands were not run"));
        let out_shells = render_import(&res, false, false);
        assert!(!out_shells.contains("commands were not run"));
    }
}
