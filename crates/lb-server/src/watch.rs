//! Config hot reload: watch `$LADYBIRD_HOME` for saves of `init.lua`, `settings.lua`,
//! `themes/*.json` and `lua/**/*.lua`, debounce, then reload the config exactly like
//! `config.reload` and emit `config.changed { ok, error? }`.
//!
//! Uses the OS file events (FSEvents on macOS, inotify on Linux) through `notify`, so an idle
//! server does no polling. Editors that save by rename (vim, VS Code) are covered because the
//! directory is watched, not the file. A save produces a burst of events; reloads wait for
//! [`DEBOUNCE`] of quiet and run only when a watched file's (mtime, size) actually changed, so
//! touching an unrelated file or a `config.set` that already reloaded does not reload twice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use notify::{RecursiveMode, Watcher};
use serde_json::json;

use crate::server::Server;

pub const DEBOUNCE: Duration = Duration::from_millis(200);

/// (mtime, len) of every watched file, to tell real changes from noise.
pub type Stamp = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

static LAST: Mutex<Option<(PathBuf, Stamp)>> = Mutex::new(None);

/// Is `path` (inside `home`) a file whose change should reload the config?
pub fn relevant(home: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(home) else {
        return false;
    };
    let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy());
    let first = parts.next().unwrap_or_default();
    let rest: Vec<_> = parts.collect();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match (first.as_ref(), rest.len()) {
        ("init.lua" | "settings.lua", 0) => true,
        ("themes", 1) => ext == "json",
        ("lua", n) if n >= 1 => ext == "lua",
        _ => false,
    }
}

/// Current stamp of every relevant file under `home`.
pub fn stamp(home: &Path) -> Stamp {
    let mut out = Stamp::new();
    let mut add = |p: PathBuf| {
        if let Ok(m) = std::fs::metadata(&p)
            && m.is_file()
        {
            out.insert(p, (m.modified().ok(), m.len()));
        }
    };
    add(home.join("init.lua"));
    add(home.join("settings.lua"));
    for dir in [home.join("themes"), home.join("lua")] {
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    // themes/ is flat; lua/ may nest (require "x.y").
                    if p.starts_with(home.join("lua")) && stack.len() < 64 {
                        stack.push(p);
                    }
                } else if relevant(home, &p) {
                    add(p);
                }
            }
        }
    }
    out
}

/// Record what the config was just loaded from (call after every reload).
pub fn note_loaded(home: &Path) {
    let s = stamp(home);
    if let Ok(mut g) = LAST.lock() {
        *g = Some((home.to_path_buf(), s));
    }
}

/// Has anything changed since the last [`note_loaded`]? Updates the record when it has.
fn changed_since_loaded(home: &Path) -> bool {
    let now = stamp(home);
    let Ok(mut g) = LAST.lock() else {
        return true;
    };
    let same = matches!(&*g, Some((h, s)) if h == home && *s == now);
    if !same {
        *g = Some((home.to_path_buf(), now));
    }
    !same
}

/// Reload the config (blocking Lua work off the runtime), store it, emit `config.changed`.
/// Returns the load error, if any. Shared by `config.reload`, `config.set` and the watcher.
pub async fn reload(srv: &Arc<Server>) -> Result<Option<String>, String> {
    let Some(l) = srv.lua.get() else {
        return Err("config host not running".into());
    };
    let l = l.clone();
    let home = srv.home.clone();
    let cfg = tokio::task::spawn_blocking(move || l.reload(&home))
        .await
        .map_err(|e| e.to_string())?;
    let err = cfg.error.clone();
    // Image memory across panes (graphics2; docs/graphics.md).
    lb_term::graphics::Budget::global().set_cap_setting(cfg.result.settings.get("graphics_max_mb"));
    srv.attn.reload(&cfg.result.settings);
    *srv.config.write() = cfg;
    // `scrollback_compress`: looked at by the scrollback flusher.
    srv.scroll_dirty.notify_one();
    note_loaded(&srv.home);
    match &err {
        Some(e) => srv.emit("config.changed", json!({ "ok": false, "error": e })),
        None => srv.emit("config.changed", json!({ "ok": true })),
    }
    Ok(err)
}

/// Start watching. Failure to watch (e.g. no inotify slots) is logged and ignored: manual
/// `config.reload` keeps working.
pub fn spawn(srv: &Arc<Server>) {
    if std::env::var_os("LADYBIRD_NO_CONFIG_WATCH").is_some() {
        return;
    }
    let home = srv.home.clone();
    note_loaded(&home);
    let weak = Arc::downgrade(srv);
    let rt = srv.rt.clone();
    let r = std::thread::Builder::new()
        .name("lb-config-watch".into())
        .spawn(move || {
            if let Err(e) = run(&home, &weak, &rt) {
                crate::log(&format!("config watch: {e}"));
            }
        });
    if let Err(e) = r {
        crate::log(&format!("config watch: {e}"));
    }
}

fn run(home: &Path, srv: &Weak<Server>, rt: &tokio::runtime::Handle) -> notify::Result<()> {
    let (tx, rx) = mpsc::channel::<PathBuf>();
    let h = home.to_path_buf();
    // FSEvents reports canonical paths (/private/var/... for /var/...): match both spellings.
    let canon = home.canonicalize().unwrap_or_else(|_| h.clone());
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            for p in ev.paths {
                if relevant(&h, &p) || relevant(&canon, &p) {
                    let _ = tx.send(p);
                }
            }
        }
    })?;
    w.watch(home, RecursiveMode::NonRecursive)?;
    for sub in ["themes", "lua"] {
        let d = home.join(sub);
        if d.is_dir() {
            let mode = if sub == "lua" {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            let _ = w.watch(&d, mode);
        }
    }
    // Blocks with no timeout while nothing happens: zero wakeups when idle.
    while rx.recv().is_ok() {
        // Debounce: wait for a quiet period.
        while rx.recv_timeout(DEBOUNCE).is_ok() {}
        let Some(s) = srv.upgrade() else {
            break;
        };
        if !changed_since_loaded(home) {
            continue;
        }
        let s2 = s.clone();
        rt.spawn(async move {
            match reload(&s2).await {
                Ok(Some(e)) => crate::log(&format!("config: {e}")),
                Ok(None) => {}
                Err(e) => crate::log(&format!("config reload: {e}")),
            }
        });
    }
    drop(w);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relevant_files() {
        let h = Path::new("/h");
        assert!(relevant(h, Path::new("/h/init.lua")));
        assert!(relevant(h, Path::new("/h/settings.lua")));
        assert!(relevant(h, Path::new("/h/themes/x.json")));
        assert!(relevant(h, Path::new("/h/lua/a/b.lua")));
        assert!(!relevant(h, Path::new("/h/settings.lua.tmp")));
        assert!(!relevant(h, Path::new("/h/state.json")));
        assert!(!relevant(h, Path::new("/h/scrollback/p1.bin")));
        assert!(!relevant(h, Path::new("/h/themes/x.lua")));
        assert!(!relevant(h, Path::new("/h/themes/a/x.json")));
        assert!(!relevant(h, Path::new("/elsewhere/init.lua")));
    }

    #[test]
    fn stamp_sees_changes() {
        let d = std::env::temp_dir().join(format!("lb-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("lua/sub")).unwrap();
        std::fs::write(d.join("init.lua"), "-- a").unwrap();
        std::fs::write(d.join("lua/sub/m.lua"), "return 1").unwrap();
        std::fs::write(d.join("state.json"), "{}").unwrap();
        let a = stamp(&d);
        assert_eq!(a.len(), 2);
        note_loaded(&d);
        assert!(!changed_since_loaded(&d));
        std::fs::write(d.join("init.lua"), "-- ab").unwrap();
        assert!(changed_since_loaded(&d));
        assert!(!changed_since_loaded(&d));
        std::fs::write(d.join("state.json"), "{\"x\":1}").unwrap();
        assert!(!changed_since_loaded(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}
