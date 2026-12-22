//! Linux and BSD desktop integration (Wayland and X11): freedesktop notifications over D-Bus,
//! the `xdg-open` opener, and the app id that matches `packaging/linux/dev.ladybird.Ladybird.desktop`.
//!
//! No dock badge: freedesktop has no portable badge API. Waiting panes raise the window's
//! urgency hint instead (X11 `_NET_WM_STATE_DEMANDS_ATTENTION`, Wayland xdg-activation).

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Wayland app id / X11 `WM_CLASS`; must equal the .desktop file's basename.
pub const APP_ID: &str = "dev.ladybird.Ladybird";
/// X11 `WM_CLASS` instance name.
pub const APP_INSTANCE: &str = "ladybird";

/// Minimum gap between two desktop notifications (agents can finish in bursts).
const NOTIFY_MIN_GAP: Duration = Duration::from_millis(750);

static LAST_NOTIFY: Mutex<Option<Instant>> = Mutex::new(None);

/// Tests, CI and headless runs set one of these: never talk to the session bus then.
fn notifications_disabled() -> bool {
    std::env::var_os("LADYBIRD_NO_OSASCRIPT").is_some()
        || std::env::var_os("LADYBIRD_NO_NOTIFY").is_some()
        || cfg!(test)
}

fn rate_ok(last: &mut Option<Instant>, now: Instant) -> bool {
    match *last {
        Some(t) if now.saturating_duration_since(t) < NOTIFY_MIN_GAP => false,
        _ => {
            *last = Some(now);
            true
        }
    }
}

/// Post a desktop notification (org.freedesktop.Notifications). Off the UI thread: the D-Bus
/// round trip can block when no notification daemon is running.
pub fn notify(title: &str, body: &str) {
    if notifications_disabled() {
        return;
    }
    let allowed = {
        let mut g = match LAST_NOTIFY.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        rate_ok(&mut g, Instant::now())
    };
    if !allowed {
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::Builder::new()
        .name("lb-notify".into())
        .spawn(move || {
            let r = notify_rust::Notification::new()
                .appname("Ladybird")
                .summary(&title)
                .body(&body)
                .icon(APP_ID)
                .show();
            if let Err(e) = r {
                eprintln!("ladybird: notification failed: {e}");
            }
        })
        .ok();
}

/// argv that opens a URL with the desktop's default handler.
pub fn open_url_argv(url: &str) -> Vec<String> {
    vec!["xdg-open".to_string(), url.to_string()]
}

/// Set the Wayland app id and X11 class so compositors match the .desktop file (icon, pinning).
pub fn window_attributes(
    attrs: winit::window::WindowAttributes,
) -> winit::window::WindowAttributes {
    use winit::platform::wayland::WindowAttributesExtWayland;
    use winit::platform::x11::WindowAttributesExtX11;
    let attrs = WindowAttributesExtWayland::with_name(attrs, APP_ID, APP_INSTANCE);
    WindowAttributesExtX11::with_name(attrs, APP_ID, APP_INSTANCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit() {
        let t0 = Instant::now();
        let mut last = None;
        assert!(rate_ok(&mut last, t0));
        assert!(!rate_ok(&mut last, t0 + Duration::from_millis(100)));
        assert!(rate_ok(&mut last, t0 + NOTIFY_MIN_GAP));
    }

    #[test]
    fn opener() {
        assert_eq!(
            open_url_argv("https://example.com"),
            ["xdg-open", "https://example.com"]
        );
    }

    #[test]
    fn disabled_under_test() {
        assert!(notifications_disabled());
        notify("t", "b"); // must be a no-op, not a D-Bus call
    }
}
