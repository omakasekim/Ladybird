//! `lb init`: first-run setup. Adds a marked block to your shell's rc file (PATH when needed, and
//! tab completion), writes a commented starter init.lua when there is none, offers a theme and
//! ends with `lb doctor`.
//!
//! Idempotent: a second run finds the block and the file and changes nothing. The rc file is
//! only touched after it shows the exact lines and gets a yes (or with `--yes`). Prompts read
//! lines from stdin, so EOF (or a pipe with nothing in it) means "no".

use crate::Ctx;
use crate::completions::ShellArg;
use anyhow::{Context, Result, anyhow};
use clap::Args;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct InitArgs {
    /// Answer yes to everything (rc block, starter init.lua); keeps the current theme unless
    /// --theme is given.
    #[arg(long, short)]
    yes: bool,
    /// Shell to set up (default: from $SHELL).
    #[arg(long, value_enum)]
    shell: Option<ShellArg>,
    /// Theme to make active (written to settings.lua).
    #[arg(long)]
    theme: Option<String>,
    /// Leave shell rc files alone.
    #[arg(long)]
    no_rc: bool,
    /// Skip the GPU and font probe in the final `lb doctor`.
    #[arg(long)]
    no_probe: bool,
}

pub const BEGIN: &str = "# >>> ladybird >>>";
pub const END: &str = "# <<< ladybird <<<";

/// The commented starter config. Every line but the first is a comment, so it changes nothing
/// until you uncomment something; `lb config check` accepts it as is.
pub const STARTER_INIT: &str = r#"-- Ladybird configuration. Saved changes reload at once; errors show as a toast and the
-- last good config stays active. Check it offline with `lb config check`.
-- Every setting, action and default key: `lb config docs` (or docs/config.md).
-- Changes from the Settings panel go to settings.lua, which loads after this file.
local lb = ladybird

-- Look and feel. One theme for always, or one each for a light and a dark system.
-- lb.set { theme = "Ladybird Night", font = { family = "JetBrains Mono", size = 13 } }
-- lb.set { theme_dark = "Ladybird Night", theme_light = "Ladybird Day" }

-- Keys. "cmd" is the Command key on macOS and ctrl elsewhere.
-- lb.bind("cmd+d", "split.right")
-- lb.bind("cmd+shift+d", "split.below")

-- A resize mode: ctrl+a then r, arrows to resize, escape to leave.
-- lb.bind("ctrl+a r", "mode.enter", { name = "resize" })
-- lb.mode("resize", {
--   { "left", "pane.resize.left" }, { "right", "pane.resize.right" },
--   { "up", "pane.resize.up" }, { "down", "pane.resize.down" },
--   { "escape", "mode.exit" },
-- })

-- An action in the palette, with a picker.
-- lb.action("deploy", "Run deploy in a split", function(ctx)
--   local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
--   if env then lb.run { command = "make deploy ENV=" .. env, split = "below", label = "deploy" } end
-- end)

-- React to events: tell me when a pane fails.
-- lb.on("pane.status", function(ev)
--   if ev.status.state == "failed" then lb.notify { title = "Failed", body = ev.pane } end
-- end)

-- How to resume a program after a restart.
-- lb.resume_rule("claude", { "claude", "--continue" })
"#;

/// Where the block goes for `shell`, under `home` (the user's $HOME).
pub fn rc_path(shell: ShellArg, home: &Path, zdotdir: Option<&Path>) -> Option<PathBuf> {
    match shell {
        ShellArg::Zsh => Some(zdotdir.unwrap_or(home).join(".zshrc")),
        ShellArg::Bash => Some(home.join(".bashrc")),
        // A file of its own in conf.d: config.fish stays untouched.
        ShellArg::Fish => Some(home.join(".config/fish/conf.d/ladybird.fish")),
        ShellArg::Powershell => None,
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The marked rc block. zsh and bash keep the completion script in `cache` (regenerated when
/// `lb` is newer than it), so a new shell pays a stat instead of running `lb`; zsh loads it lazily
/// on the first TAB. `path_dir` is added to PATH when `lb` is not already on it, `man_dir` to
/// MANPATH when `man lb` would not find the pages (the app bundle's Resources/man).
pub fn block(
    shell: ShellArg,
    cache: &Path,
    path_dir: Option<&Path>,
    man_dir: Option<&Path>,
) -> String {
    let mut s = format!(
        "{BEGIN}\n# Added by `lb init`; delete this block to undo. Prompt marks, cwd and command\n\
         # blocks need nothing here: Ladybird injects them into its own panes.\n"
    );
    match shell {
        ShellArg::Fish => {
            if let Some(d) = path_dir {
                s.push_str(&format!(
                    "fish_add_path --global --append {}\n",
                    sh_quote(&d.to_string_lossy())
                ));
            }
            if let Some(m) = man_dir {
                // Splitting "$MANPATH" keeps an empty entry when it is unset: man's default path.
                s.push_str(&format!(
                    "contains -- {q} $MANPATH; or set -gx MANPATH (string split : -- \"$MANPATH\") {q}\n",
                    q = sh_quote(&m.to_string_lossy())
                ));
            }
            s.push_str("if command -q lb\n    lb completions fish | source\nend\n");
        }
        ShellArg::Zsh | ShellArg::Bash => {
            if let Some(d) = path_dir {
                let q = sh_quote(&d.to_string_lossy());
                s.push_str(&format!(
                    "case \":$PATH:\" in *:{q}:*) ;; *) export PATH=\"$PATH:\"{q} ;; esac\n"
                ));
            }
            if let Some(m) = man_dir {
                // `${MANPATH:-}:` keeps man's default search path (the empty entry).
                let q = sh_quote(&m.to_string_lossy());
                s.push_str(&format!(
                    "case \":${{MANPATH:-}}:\" in *:{q}:*) ;; *) export MANPATH=\"${{MANPATH:-}}:\"{q} ;; esac\n"
                ));
            }
            if shell == ShellArg::Zsh {
                let f = sh_quote(&cache.join("_lb").to_string_lossy());
                s.push_str(&format!(
                    "if (( $+commands[lb] )); then\n    \
                     _lb_comp={f}\n    \
                     if [[ ! -s $_lb_comp || $commands[lb] -nt $_lb_comp ]]; then\n        \
                     mkdir -p \"${{_lb_comp:h}}\" && lb completions zsh >| \"$_lb_comp\"\n    \
                     fi\n    \
                     fpath=(\"${{_lb_comp:h}}\" $fpath)\n    \
                     (( $+functions[compdef] )) || {{ autoload -Uz compinit && compinit -i; }}\n    \
                     autoload -Uz _lb && compdef _lb lb\n    \
                     unset _lb_comp\n\
                     fi\n"
                ));
            } else {
                let f = sh_quote(&cache.join("lb.bash").to_string_lossy());
                s.push_str(&format!(
                    "if command -v lb >/dev/null 2>&1; then\n    \
                     _lb_comp={f}\n    \
                     if [ ! -s \"$_lb_comp\" ] || [ \"$(command -v lb)\" -nt \"$_lb_comp\" ]; then\n        \
                     mkdir -p \"${{_lb_comp%/*}}\" && lb completions bash > \"$_lb_comp\"\n    \
                     fi\n    \
                     . \"$_lb_comp\"\n    \
                     unset _lb_comp\n\
                     fi\n"
                ));
            }
        }
        ShellArg::Powershell => {}
    }
    s.push_str(END);
    s.push('\n');
    s
}

/// What adding `block` to a file with `existing` content would do.
#[derive(Debug, PartialEq, Eq)]
pub enum RcPlan {
    /// The same block is already there.
    Present,
    /// Append the block (no block yet).
    Append(String),
    /// An older block is there: replace it.
    Replace(String),
}

pub fn plan_rc(existing: &str, block: &str) -> RcPlan {
    if let Some(start) = existing.find(BEGIN)
        && let Some(end_rel) = existing[start..].find(END)
    {
        let mut end = start + end_rel + END.len();
        if existing[end..].starts_with('\n') {
            end += 1;
        }
        if &existing[start..end] == block {
            return RcPlan::Present;
        }
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(block);
        out.push_str(&existing[end..]);
        return RcPlan::Replace(out);
    }
    let mut out = existing.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(block);
    RcPlan::Append(out)
}

/// Where zsh and bash keep the generated completion script: `$XDG_CACHE_HOME/ladybird` or
/// `~/.cache/ladybird`. A cache, so it can go anywhere and be deleted at any time.
fn cache_dir(user_home: &Path) -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| user_home.join(".cache"))
        .join("ladybird")
}

/// The user's shell from `$SHELL`.
fn detect_shell() -> Option<ShellArg> {
    let sh = std::env::var("SHELL").ok()?;
    let name = Path::new(&sh).file_name()?.to_string_lossy().into_owned();
    match name.as_str() {
        "zsh" => Some(ShellArg::Zsh),
        "bash" => Some(ShellArg::Bash),
        "fish" => Some(ShellArg::Fish),
        "pwsh" | "powershell" => Some(ShellArg::Powershell),
        _ => None,
    }
}

/// This `lb`'s directory when running `lb` from PATH would not find it (an app bundle or a
/// build directory), so the block can add it.
fn dir_needing_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent()?.to_path_buf();
    let path = std::env::var_os("PATH").unwrap_or_default();
    for p in std::env::split_paths(&path) {
        let cand = p.join(if cfg!(windows) { "lb.exe" } else { "lb" });
        if cand.is_file() {
            // Some lb is on PATH; keep it when it is this one (or a symlink to it).
            let real = std::fs::canonicalize(&cand).unwrap_or(cand);
            return if real == exe { None } else { Some(dir) };
        }
    }
    Some(dir)
}

/// The app bundle's man pages when `man lb` cannot find any.
fn man_dir_needed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let man = exe.parent()?.parent()?.join("Resources/man");
    if !man.join("man1/lb.1").is_file() {
        return None;
    }
    let found = lb_common::program::command("man")
        .args(["-w", "lb"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if found { None } else { Some(man) }
}

pub(crate) struct Prompter<'a> {
    pub(crate) yes: bool,
    pub(crate) input: Box<dyn BufRead + 'a>,
    pub(crate) out: Box<dyn Write + 'a>,
}

impl Prompter<'_> {
    pub(crate) fn say(&mut self, s: &str) {
        let _ = writeln!(self.out, "{s}");
    }

    /// A line of input (None on EOF).
    fn line(&mut self, q: &str) -> Option<String> {
        let _ = write!(self.out, "{q} ");
        let _ = self.out.flush();
        let mut l = String::new();
        match self.input.read_line(&mut l) {
            Ok(0) | Err(_) => {
                let _ = writeln!(self.out);
                None
            }
            Ok(_) => Some(l.trim().to_string()),
        }
    }

    pub(crate) fn confirm(&mut self, q: &str, default_yes: bool) -> bool {
        if self.yes {
            let _ = writeln!(self.out, "{q} yes (--yes)");
            return true;
        }
        let hint = if default_yes { "[Y/n]" } else { "[y/N]" };
        match self.line(&format!("{q} {hint}")) {
            Some(a) if a.is_empty() => default_yes,
            Some(a) => matches!(a.to_ascii_lowercase().as_str(), "y" | "yes"),
            None => false,
        }
    }
}

/// Writes in place (not by rename), so a symlinked dotfile stays a symlink.
fn write_in_place(path: &Path, content: &str) -> Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&target, content).with_context(|| format!("writing {}", target.display()))
}

fn tilde(p: &Path, user_home: &Path) -> String {
    match p.strip_prefix(user_home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

pub fn run(ctx: &Ctx, a: InitArgs) -> Result<i32> {
    let stdin = std::io::stdin();
    // With --json, prose goes to stderr so stdout is one JSON document.
    let out: Box<dyn Write> = if ctx.json_mode() {
        Box::new(std::io::stderr())
    } else {
        Box::new(std::io::stdout())
    };
    let mut p = Prompter {
        yes: a.yes,
        input: Box::new(stdin.lock()),
        out,
    };
    let home = ctx.home()?;
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME is not set"))?;
    let mut summary = serde_json::Map::new();
    p.say(&format!("Ladybird {} setup\n", lb_proto::VERSION));

    // 1. Shell rc block.
    let shell = a.shell.or_else(detect_shell);
    let rc = if a.no_rc {
        json!({ "status": "skipped" })
    } else {
        match shell {
            None => {
                p.say("Shell: unknown $SHELL; skipping the rc file (pass --shell zsh|bash|fish).");
                json!({ "status": "unknown_shell" })
            }
            Some(ShellArg::Powershell) => {
                p.say(
                    "Shell: PowerShell. Add this to your $PROFILE for completion:\n  \
                     lb completions powershell | Out-String | Invoke-Expression",
                );
                json!({ "status": "manual", "shell": "powershell" })
            }
            Some(sh) => rc_step(&mut p, sh, &user_home)?,
        }
    };
    summary.insert("rc".into(), rc);

    // 2. Starter init.lua.
    let init = home.join("init.lua");
    let init_status = if init.exists() {
        p.say(&format!(
            "\nConfig: {} exists; left as is.",
            tilde(&init, &user_home)
        ));
        "present"
    } else if p.confirm(
        &format!(
            "\nConfig: write a commented starter {}?",
            tilde(&init, &user_home)
        ),
        true,
    ) {
        std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700));
        }
        // create_new: never clobber a file that appeared meanwhile.
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Same mode as everything else in $LADYBIRD_HOME (lb doctor checks it).
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&init)
            .with_context(|| format!("creating {}", init.display()))?;
        f.write_all(STARTER_INIT.as_bytes())?;
        p.say(&format!("  wrote {}", tilde(&init, &user_home)));
        "written"
    } else {
        "declined"
    };
    summary.insert(
        "init_lua".into(),
        json!({ "path": init, "status": init_status }),
    );

    // 3. Theme.
    summary.insert(
        "theme".into(),
        theme_step(&mut p, &home, a.theme.as_deref())?,
    );

    // 4. Doctor.
    p.say("\nChecking the install (lb doctor):");
    let report = crate::doctor::diagnose(&home, !a.no_probe);
    let failed = report
        .checks
        .iter()
        .any(|c| c.level >= crate::doctor::Level::Fail);
    if ctx.json_mode() {
        summary.insert("doctor".into(), serde_json::to_value(&report)?);
    } else {
        let _ = write!(p.out, "{}", crate::doctor::human(&report));
    }
    p.say(
        "\nNext: open Ladybird (or run `lb run -- your-command`), `lb ls` to see panes,\n\
         `man lb` or `lb --help` for everything else.",
    );
    drop(p);
    if ctx.json_mode() {
        summary.insert("ok".into(), json!(!failed));
        println!("{}", Value::Object(summary));
    }
    Ok(if failed { 1 } else { 0 })
}

fn rc_step(p: &mut Prompter, sh: ShellArg, user_home: &Path) -> Result<Value> {
    let zdotdir = std::env::var_os("ZDOTDIR").map(PathBuf::from);
    let Some(path) = rc_path(sh, user_home, zdotdir.as_deref()) else {
        return Ok(json!({ "status": "manual" }));
    };
    let shown = tilde(&path, user_home);
    let block = block(
        sh,
        &cache_dir(user_home),
        dir_needing_path().as_deref(),
        man_dir_needed().as_deref(),
    );
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let name = match sh {
        ShellArg::Zsh => "zsh",
        ShellArg::Bash => "bash",
        ShellArg::Fish => "fish",
        ShellArg::Powershell => "powershell",
    };
    let (new, verb) = match plan_rc(&existing, &block) {
        RcPlan::Present => {
            p.say(&format!("Shell: {name}. {shown} is already set up."));
            return Ok(json!({ "status": "present", "path": path, "shell": name }));
        }
        RcPlan::Append(n) => (n, "Add"),
        RcPlan::Replace(n) => (n, "Update the Ladybird block in"),
    };
    p.say(&format!(
        "Shell: {name}. These lines set up PATH and tab completion (pane names included):\n"
    ));
    for l in block.lines() {
        p.say(&format!("    {l}"));
    }
    if !p.confirm(&format!("\n{verb} {shown}?"), false) {
        p.say("  left unchanged. You can paste the lines yourself.");
        return Ok(json!({ "status": "declined", "path": path, "shell": name }));
    }
    write_in_place(&path, &new)?;
    p.say(&format!("  updated {shown}; open a new shell to use it."));
    Ok(json!({ "status": "written", "path": path, "shell": name }))
}

fn theme_step(p: &mut Prompter, home: &Path, wanted: Option<&str>) -> Result<Value> {
    let all = lb_config::themes::themes(home);
    let current = lb_config::overrides::read(home)
        .get("theme")
        .and_then(Value::as_str)
        .map(str::to_string);
    let choice = match wanted {
        Some(w) => Some(
            lb_config::themes::find(&all, w)
                .ok_or_else(|| {
                    anyhow!(
                        "no theme named {w:?} (see `lb theme list`, or import one with `lb theme import`)"
                    )
                })?
                .name,
        ),
        None if p.yes => None,
        None => {
            p.say("\nTheme:");
            for (i, t) in all.iter().enumerate() {
                let mark = if current.as_deref() == Some(t.name.as_str()) {
                    "  (current)"
                } else {
                    ""
                };
                p.say(&format!("  {:>2}) {}{mark}", i + 1, t.name));
            }
            let pick = p.line("Pick a number, or press Enter to keep the current one:");
            pick.and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| all.get(i))
                .map(|t| t.name.clone())
        }
    };
    let Some(name) = choice else {
        return Ok(json!({ "status": "kept", "theme": current }));
    };
    if current.as_deref() == Some(name.as_str()) {
        p.say(&format!("Theme: {name} (already active)."));
        return Ok(json!({ "status": "kept", "theme": name }));
    }
    lb_config::overrides::set(home, "theme", json!(name)).context("writing settings.lua")?;
    p.say(&format!(
        "Theme: {name} (saved in settings.lua; a running Ladybird picks it up)."
    ));
    Ok(json!({ "status": "set", "theme": name }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c() -> &'static Path {
        Path::new("/h/it's/.ladybird/completions")
    }

    #[test]
    fn plan_is_idempotent_and_replaces_old_blocks() {
        let b = block(ShellArg::Zsh, c(), None, None);
        let RcPlan::Append(once) = plan_rc("export A=1", &b) else {
            panic!("expected append");
        };
        assert_eq!(once, format!("export A=1\n\n{b}"));
        assert_eq!(plan_rc(&once, &b), RcPlan::Present);
        let b2 = block(
            ShellArg::Zsh,
            c(),
            Some(Path::new("/Applications/Ladybird.app/Contents/MacOS")),
            None,
        );
        let RcPlan::Replace(twice) = plan_rc(&format!("{once}# after\n"), &b2) else {
            panic!("expected replace");
        };
        assert_eq!(twice.matches(BEGIN).count(), 1);
        assert!(twice.starts_with("export A=1\n\n"));
        assert!(twice.ends_with("# after\n"));
        assert!(twice.contains("Ladybird.app"));
        assert_eq!(plan_rc("", &b), RcPlan::Append(b.clone()));
    }

    #[test]
    fn blocks_per_shell() {
        let z = block(
            ShellArg::Zsh,
            c(),
            Some(Path::new("/opt/it's here")),
            Some(Path::new("/m")),
        );
        assert!(z.contains("lb completions zsh >| \"$_lb_comp\""), "{z}");
        assert!(
            z.contains(r"_lb_comp='/h/it'\''s/.ladybird/completions/_lb'"),
            "{z}"
        );
        assert!(z.contains("autoload -Uz _lb && compdef _lb lb"));
        assert!(z.contains(r"'/opt/it'\''s here'"));
        assert!(z.contains(r#"export MANPATH="${MANPATH:-}:"'/m'"#), "{z}");
        assert!(z.starts_with(BEGIN) && z.trim_end().ends_with(END));
        let b = block(ShellArg::Bash, c(), None, None);
        assert!(b.contains("lb completions bash >") && !b.contains("PATH"));
        assert!(b.contains("completions/lb.bash'"));
        let f = block(
            ShellArg::Fish,
            c(),
            Some(Path::new("/x")),
            Some(Path::new("/m")),
        );
        assert!(f.contains("lb completions fish | source") && f.contains("fish_add_path"));
    }

    #[test]
    fn rc_paths() {
        let h = Path::new("/home/u");
        assert_eq!(rc_path(ShellArg::Zsh, h, None), Some(h.join(".zshrc")));
        assert_eq!(
            rc_path(ShellArg::Zsh, h, Some(Path::new("/z"))),
            Some(PathBuf::from("/z/.zshrc"))
        );
        assert_eq!(rc_path(ShellArg::Bash, h, None), Some(h.join(".bashrc")));
        assert_eq!(
            rc_path(ShellArg::Fish, h, None),
            Some(h.join(".config/fish/conf.d/ladybird.fish"))
        );
        assert_eq!(rc_path(ShellArg::Powershell, h, None), None);
    }

    /// The block is valid shell: zsh -n / bash -n / fish -n accept it when installed.
    #[test]
    fn blocks_parse_in_their_shells() {
        for (sh, bin, flag) in [
            (ShellArg::Zsh, "zsh", "-n"),
            (ShellArg::Bash, "bash", "-n"),
            (ShellArg::Fish, "fish", "--no-execute"),
        ] {
            let b = block(
                sh,
                c(),
                Some(Path::new("/tmp/lb dir")),
                Some(Path::new("/tmp/lb man")),
            );
            let out = std::process::Command::new(bin)
                .args([flag, "-c", &b])
                .output();
            let Ok(out) = out else { continue };
            assert!(
                out.status.success(),
                "{bin}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
