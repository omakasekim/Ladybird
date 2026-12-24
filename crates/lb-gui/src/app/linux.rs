//! Linux and BSD desktop integration (Wayland and X11): freedesktop notifications over D-Bus,
//! and the app id that matches
//! `packaging/linux/dev.ladybird.Ladybird.desktop` (the `xdg-open` URL opener lives in
//! `lb_common::open::url_opener_argv`).
//!
//! No dock badge: freedesktop has no portable badge API. Waiting panes raise the window's
//! urgency hint instead (X11 `_NET_WM_STATE_DEMANDS_ATTENTION`, Wayland xdg-activation).

use std::os::unix::process::CommandExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use winit::error::EventLoopError;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::platform::wayland::ActiveEventLoopExtWayland;
use winit::platform::x11::EventLoopBuilderExtX11;

/// `LADYBIRD_X11=1`: X11, also where Wayland runs.
const X11_VAR: &str = "LADYBIRD_X11";
static X11: AtomicBool = AtomicBool::new(false);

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
                lb_common::errln!("ladybird: notification failed: {e}");
            }
        })
        .ok();
}

/// Reads [`X11_VAR`] and takes it out of the environment: the server that the window starts, and with
/// it the programs in the panes, must not inherit it. Called first in `main`.
pub fn read_x11_wish() {
    if let Some(v) = std::env::var_os(X11_VAR) {
        X11.store(!v.is_empty() && v != "0", Ordering::Relaxed);
        // SAFETY: `main` has started no other thread: nothing reads the environment now.
        unsafe { std::env::remove_var(X11_VAR) };
    }
}

pub fn event_loop<T: 'static>() -> Result<EventLoop<T>, EventLoopError> {
    let mut b = EventLoop::with_user_event();
    if X11.load(Ordering::Relaxed) {
        b.with_x11();
    }
    b.build()
}

/// The window found nothing to draw with. Under Wayland that is so without a Vulkan driver, because
/// wgpu 31 takes none of the OpenGL configurations there (its issue 11459); under X11, which nearly
/// every Wayland desktop has too, it does. So the program starts again there. Comes back when that
/// is no way out.
pub fn again_under_x11(el: &ActiveEventLoop) {
    if !el.is_wayland() || std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return;
    }
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    lb_common::errln!("ladybird: OpenGL needs X11 here; starting again under X11");
    let e = std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .env(X11_VAR, "1")
        .exec();
    lb_common::errln!("ladybird: could not start again: {e}");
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
    fn disabled_under_test() {
        assert!(notifications_disabled());
        notify("t", "b"); // must be a no-op, not a D-Bus call
    }
}
