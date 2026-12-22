use std::cell::RefCell;
use std::ffi::{c_int, c_ulong, c_void};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSRequestUserAttentionType,
};
use objc2_foundation::{NSBundle, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNUserNotificationCenter,
};

const MAX_NOTIFICATION_CHARS: usize = 200;
const NOTIFY_MIN_GAP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub title: String,
    pub action: String,
    pub key: Option<KeyEquiv>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEquiv {
    /// Key equivalent string, e.g. `"t"`, `"="`, `"\r"` for Enter, or NSF-key unicode for arrows.
    pub key: String,
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuSection {
    pub title: String,
    /// `None` inserts a separator item.
    pub items: Vec<Option<MenuItem>>,
}

struct MenuState {
    target: Retained<MenuTarget>,
    callback: Rc<dyn Fn(&str)>,
    actions: Vec<String>,
}

thread_local! {
    static MENU_STATE: RefCell<Option<MenuState>> = const { RefCell::new(None) };
}

static NOTIFY_RATE_LIMIT: Mutex<Option<RateLimit>> = Mutex::new(None);
static AUTH_REQUESTED: AtomicBool = AtomicBool::new(false);
static NEXT_NOTIF_ID: AtomicU64 = AtomicU64::new(1);

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `MenuTarget` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(menuAction:))]
        fn menu_action(&self, sender: Option<&NSMenuItem>) {
            dispatch_menu_action(sender);
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `NSObject::init` is the designated initializer for `NSObject` and is safe to
        // call on a freshly allocated `MenuTarget` with initialized `()` ivars.
        unsafe { msg_send![super(this), init] }
    }
}

fn dispatch_menu_action(sender: Option<&NSMenuItem>) {
    let Some(sender) = sender else {
        return;
    };
    let Ok(idx) = usize::try_from(sender.tag()) else {
        return;
    };
    let pending = MENU_STATE.with(|cell| {
        let Ok(borrow) = cell.try_borrow() else {
            return None;
        };
        let state = borrow.as_ref()?;
        let action = state.actions.get(idx)?.clone();
        let cb = Rc::clone(&state.callback);
        Some((cb, action))
    });
    if let Some((cb, action)) = pending {
        // Borrow is released before invoking the callback, allowing `install_menu` re-entrancy.
        cb(&action);
    }
}

fn modifier_flags(key: &KeyEquiv) -> NSEventModifierFlags {
    let mut flags = NSEventModifierFlags::empty();
    if key.cmd {
        flags |= NSEventModifierFlags::Command;
    }
    if key.shift {
        flags |= NSEventModifierFlags::Shift;
    }
    if key.alt {
        flags |= NSEventModifierFlags::Option;
    }
    if key.ctrl {
        flags |= NSEventModifierFlags::Control;
    }
    flags
}

fn make_standard_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: &str,
    mods: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    let ns_title = NSString::from_str(title);
    let ns_key = NSString::from_str(key);
    // SAFETY: `initWithTitle:action:keyEquivalent:` is called on a freshly allocated `NSMenuItem`
    // on the main thread with valid `NSString` references; target remains `nil` so standard
    // AppKit actions route through the responder chain.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &ns_title, action, &ns_key)
    };
    if !key.is_empty() {
        item.setKeyEquivalentModifierMask(mods);
    }
    item
}

fn add_action_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    target: &MenuTarget,
    actions: &mut Vec<String>,
    title: &str,
    action: &str,
    key: Option<&KeyEquiv>,
) {
    let ns_title = NSString::from_str(title);
    let key_str = key.map_or("", |k| k.key.as_str());
    let ns_key = NSString::from_str(key_str);
    // SAFETY: `initWithTitle:action:keyEquivalent:` is called on a freshly allocated `NSMenuItem`
    // on the main thread with valid `NSString` references and `menuAction:`, which matches
    // `MenuTarget`'s `menu_action` signature.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &ns_title,
            Some(sel!(menuAction:)),
            &ns_key,
        )
    };
    if let Some(k) = key
        && !k.key.is_empty()
    {
        item.setKeyEquivalentModifierMask(modifier_flags(k));
    }
    if let Ok(tag) = isize::try_from(actions.len()) {
        actions.push(action.to_owned());
        item.setTag(tag);
        let target_obj: &AnyObject = target.as_ref();
        // SAFETY: `target` is stored in thread-local `MENU_STATE` (and reused across rebuilds),
        // keeping it alive while this menu bar is installed, and it implements `menuAction:`.
        unsafe { item.setTarget(Some(target_obj)) };
    }
    menu.addItem(&item);
}

fn add_submenu(mtm: MainThreadMarker, main_menu: &NSMenu, title: &str, submenu: &NSMenu) {
    let ns_title = NSString::from_str(title);
    // SAFETY: `initWithTitle:action:keyEquivalent:` is called on a freshly allocated `NSMenuItem`
    // on the main thread with valid `NSString` references and no action selector.
    let container = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &ns_title,
            None,
            &NSString::from_str(""),
        )
    };
    container.setSubmenu(Some(submenu));
    main_menu.addItem(&container);
}

/// Replace the menu bar. App menu first: "About Ladybird" (standard `orderFrontStandardAboutPanel:`),
/// separator, "Settings…" (action `"settings.open"`, ⌘,), separator, Hide Ladybird (⌘H, `hide:`),
/// Hide Others (⌥⌘H), Show All, separator, "Quit Ladybird" (⌘Q, action `"app.quit"` via `on_action`
/// — NOT `terminate:`, so the app can close cleanly).
/// Then one top-level menu per section. Also a standard "Window" menu (Minimize ⌘M, Zoom,
/// Bring All to Front) registered via `setWindowsMenu`.
/// Clicking any custom item calls `on_action(&item.action)` on the main thread.
/// Can be called again to rebuild (e.g. after keybindings change).
pub fn install_menu(mtm: MainThreadMarker, sections: &[MenuSection], on_action: Box<dyn Fn(&str)>) {
    let existing_target = MENU_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|s| s.target.clone()))
    });
    let target = existing_target.unwrap_or_else(|| MenuTarget::new(mtm));
    let mut actions = Vec::new();

    let main_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("MainMenu"));

    // App menu
    let app_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Ladybird"));
    let cmd = NSEventModifierFlags::Command;
    let cmd_opt = NSEventModifierFlags::Command | NSEventModifierFlags::Option;

    app_menu.addItem(&make_standard_item(
        mtm,
        "About Ladybird",
        Some(sel!(orderFrontStandardAboutPanel:)),
        "",
        NSEventModifierFlags::empty(),
    ));
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    let settings_key = KeyEquiv {
        key: ",".to_owned(),
        cmd: true,
        shift: false,
        alt: false,
        ctrl: false,
    };
    add_action_item(
        mtm,
        &app_menu,
        &target,
        &mut actions,
        "Settings\u{2026}",
        "settings.open",
        Some(&settings_key),
    );
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    app_menu.addItem(&make_standard_item(
        mtm,
        "Hide Ladybird",
        Some(sel!(hide:)),
        "h",
        cmd,
    ));
    app_menu.addItem(&make_standard_item(
        mtm,
        "Hide Others",
        Some(sel!(hideOtherApplications:)),
        "h",
        cmd_opt,
    ));
    app_menu.addItem(&make_standard_item(
        mtm,
        "Show All",
        Some(sel!(unhideAllApplications:)),
        "",
        NSEventModifierFlags::empty(),
    ));
    app_menu.addItem(&NSMenuItem::separatorItem(mtm));
    let quit_key = KeyEquiv {
        key: "q".to_owned(),
        cmd: true,
        shift: false,
        alt: false,
        ctrl: false,
    };
    add_action_item(
        mtm,
        &app_menu,
        &target,
        &mut actions,
        "Quit Ladybird",
        "app.quit",
        Some(&quit_key),
    );
    add_submenu(mtm, &main_menu, "Ladybird", &app_menu);

    // Custom sections
    for section in sections {
        let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(&section.title));
        for entry in &section.items {
            match entry {
                None => menu.addItem(&NSMenuItem::separatorItem(mtm)),
                Some(item) => add_action_item(
                    mtm,
                    &menu,
                    &target,
                    &mut actions,
                    &item.title,
                    &item.action,
                    item.key.as_ref(),
                ),
            }
        }
        add_submenu(mtm, &main_menu, &section.title, &menu);
    }

    // Window menu
    let window_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Window"));
    window_menu.addItem(&make_standard_item(
        mtm,
        "Minimize",
        Some(sel!(performMiniaturize:)),
        "m",
        cmd,
    ));
    window_menu.addItem(&make_standard_item(
        mtm,
        "Zoom",
        Some(sel!(performZoom:)),
        "",
        NSEventModifierFlags::empty(),
    ));
    window_menu.addItem(&NSMenuItem::separatorItem(mtm));
    window_menu.addItem(&make_standard_item(
        mtm,
        "Bring All to Front",
        Some(sel!(arrangeInFront:)),
        "",
        NSEventModifierFlags::empty(),
    ));
    add_submenu(mtm, &main_menu, "Window", &window_menu);

    let callback: Rc<dyn Fn(&str)> = Rc::from(on_action);
    MENU_STATE.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = Some(MenuState {
                target,
                callback,
                actions,
            });
        }
    });

    let app = NSApplication::sharedApplication(mtm);
    app.setMainMenu(Some(&main_menu));
    app.setWindowsMenu(Some(&window_menu));
}

/// Dock badge: `count > 0` shows the number, `0` clears.
pub fn set_badge(mtm: MainThreadMarker, count: usize) {
    let app = NSApplication::sharedApplication(mtm);
    let tile = app.dockTile();
    if count > 0 {
        let label = NSString::from_str(&count.to_string());
        tile.setBadgeLabel(Some(&label));
    } else {
        tile.setBadgeLabel(None);
    }
}

/// Bounce the dock icon once (informational request).
pub fn request_attention(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let _ = app.requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
}

/// Is the app frontmost/active?
pub fn app_active(mtm: MainThreadMarker) -> bool {
    NSApplication::sharedApplication(mtm).isActive()
}

unsafe extern "C" {
    static _NSConcreteGlobalBlock: c_void;
}

const BLOCK_IS_GLOBAL: c_int = 1 << 28;

#[repr(C)]
struct BlockDescriptor {
    reserved: c_ulong,
    size: c_ulong,
}

#[repr(C)]
struct GlobalAuthBlock {
    isa: *const c_void,
    flags: c_int,
    reserved: c_int,
    invoke: unsafe extern "C" fn(*const c_void, Bool, *mut AnyObject),
    descriptor: *const BlockDescriptor,
}

// SAFETY: `GlobalAuthBlock` holds only immutable pointers to static data (`_NSConcreteGlobalBlock`,
// `AUTH_BLOCK_DESCRIPTOR`) and a stateless C function pointer.
unsafe impl Sync for GlobalAuthBlock {}

static AUTH_BLOCK_DESCRIPTOR: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<GlobalAuthBlock>() as c_ulong,
};

static NOOP_AUTH_BLOCK: GlobalAuthBlock = GlobalAuthBlock {
    isa: std::ptr::addr_of!(_NSConcreteGlobalBlock),
    flags: BLOCK_IS_GLOBAL,
    reserved: 0,
    invoke: noop_auth_completion,
    descriptor: std::ptr::addr_of!(AUTH_BLOCK_DESCRIPTOR),
};

unsafe extern "C" fn noop_auth_completion(
    _block: *const c_void,
    _granted: Bool,
    _error: *mut AnyObject,
) {
}

fn has_app_bundle_id() -> bool {
    let bundle = NSBundle::mainBundle();
    let has_id = bundle
        .bundleIdentifier()
        .is_some_and(|id| !id.to_string().is_empty());
    let path_str = bundle.bundlePath().to_string();
    let is_app_bundle = Path::new(&path_str)
        .extension()
        .is_some_and(|ext| ext == "app");
    has_id && is_app_bundle
}

fn send_user_notification(title: &str, body: &str) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    if !AUTH_REQUESTED.swap(true, Ordering::Relaxed) {
        let block_ptr: *const c_void = std::ptr::addr_of!(NOOP_AUTH_BLOCK).cast();
        let options: usize = UNAuthorizationOptions::Alert.0;
        // SAFETY:
        // - `requestAuthorizationWithOptions:completionHandler:` expects `NSUInteger` options
        //   and a non-null Objective-C block with signature `void (^)(BOOL, NSError * _Nullable)`.
        // - `NOOP_AUTH_BLOCK` is a `'static` global block following the Clang Block ABI with
        //   `isa = &_NSConcreteGlobalBlock`, `BLOCK_IS_GLOBAL`, and a no-op invoke function.
        // - Only `Alert` is requested (no sound, no badge).
        let _: () = unsafe {
            msg_send![
                &center,
                requestAuthorizationWithOptions: options,
                completionHandler: block_ptr,
            ]
        };
    }

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    // Sound intentionally omitted (nil) so notifications are silent.

    let id = NEXT_NOTIF_ID.fetch_add(1, Ordering::Relaxed);
    let identifier = NSString::from_str(&format!("ladybird-{id}"));
    let request =
        UNNotificationRequest::requestWithIdentifier_content_trigger(&identifier, &content, None);

    let null_handler: *const c_void = std::ptr::null();
    // SAFETY: `addNotificationRequest:withCompletionHandler:` accepts a valid
    // `UNNotificationRequest` and a nullable completion handler block. Passing null omits it.
    let _: () = unsafe {
        msg_send![
            &center,
            addNotificationRequest: &*request,
            withCompletionHandler: null_handler,
        ]
    };
}

fn send_osascript_notification(title: &str, body: &str) {
    let escaped_title = applescript_escape(title);
    let escaped_body = applescript_escape(body);
    let _ = std::thread::Builder::new()
        .name("lb-notify".to_owned())
        .spawn(move || {
            let script =
                format!("display notification \"{escaped_body}\" with title \"{escaped_title}\"");
            let _ = Command::new("osascript")
                .args(["-e", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}

/// Native notification without sound. If the process runs inside an `.app` bundle that has a
/// bundle identifier, uses `UNUserNotificationCenter` (requesting alert-only authorization once,
/// lazily). Otherwise spawns `osascript` on a background thread.
/// Rate-limited to at most one notification per 2 s; extras are dropped. Never blocks the caller.
pub fn notify(title: &str, body: &str) {
    let allowed = {
        let mut guard = match NOTIFY_RATE_LIMIT.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let limiter = guard.get_or_insert_with(|| RateLimit::new(NOTIFY_MIN_GAP));
        limiter.allow(Instant::now())
    };
    if !allowed {
        return;
    }

    if has_app_bundle_id() {
        send_user_notification(title, body);
    } else {
        send_osascript_notification(title, body);
    }
}

/// Escape backslashes and double quotes, strip control chars, and cap at 200 characters.
pub fn applescript_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_NOTIFICATION_CHARS));
    for c in s
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NOTIFICATION_CHARS)
    {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out
}

/// Simple token/gap rate limiter allowing at most one event per `min_gap`.
pub struct RateLimit {
    min_gap: Duration,
    last: Option<Instant>,
}

impl RateLimit {
    pub fn new(min_gap: Duration) -> Self {
        Self {
            min_gap,
            last: None,
        }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        match self.last {
            None => {
                self.last = Some(now);
                true
            }
            Some(prev) => {
                if now.saturating_duration_since(prev) >= self.min_gap {
                    self.last = Some(now);
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// Centre the traffic lights vertically on a custom title bar of `bar_h` logical points and
/// inset them `x` points from the left. AppKit re-lays them out on resize and full screen, so
/// call this after every resize.
pub fn place_traffic_lights(window: &winit::window::Window, bar_h: f64, x: f64) {
    use objc2_foundation::{NSPoint, NSRect};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(h) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(h) = h.as_raw() else {
        return;
    };
    let view = h.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: `ns_view` is the live NSView winit created for this window; we are on the main
    // thread (winit only hands out handles there on macOS). Every message below is a standard
    // AppKit getter/setter on objects owned by that window, and nil results are checked.
    unsafe {
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return;
        }
        let mut buttons: [*mut AnyObject; 3] = [std::ptr::null_mut(); 3];
        for (i, b) in buttons.iter_mut().enumerate() {
            *b = msg_send![ns_window, standardWindowButton: i as c_ulong];
        }
        if buttons.iter().any(|b| b.is_null()) {
            return;
        }
        let sup: *mut AnyObject = msg_send![buttons[0], superview];
        if sup.is_null() {
            return;
        }
        let container: *mut AnyObject = msg_send![sup, superview];
        if container.is_null() {
            return;
        }
        let win_frame: NSRect = msg_send![ns_window, frame];
        let mut cf: NSRect = msg_send![container, frame];
        cf.size.height = bar_h;
        cf.origin.y = win_frame.size.height - bar_h;
        let _: () = msg_send![container, setFrame: cf];
        let first: NSRect = msg_send![buttons[0], frame];
        let second: NSRect = msg_send![buttons[1], frame];
        let gap = (second.origin.x - first.origin.x).max(first.size.width + 4.0);
        for (i, b) in buttons.iter().enumerate() {
            let f: NSRect = msg_send![*b, frame];
            let origin = NSPoint::new(x + i as f64 * gap, ((bar_h - f.size.height) / 2.0).round());
            let _: () = msg_send![*b, setFrameOrigin: origin];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applescript_escape_basic() {
        assert_eq!(applescript_escape("hello world"), "hello world");
        assert_eq!(applescript_escape(""), "");
    }

    #[test]
    fn applescript_escape_quotes_and_backslashes() {
        assert_eq!(applescript_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(applescript_escape(r#"\""#), r#"\\\""#);
    }

    #[test]
    fn applescript_escape_strips_control_chars() {
        assert_eq!(applescript_escape("hi\n\r\t\0\x07\x1bthere"), "hithere");
    }

    #[test]
    fn applescript_escape_caps_at_200_chars() {
        let long = "x".repeat(350);
        assert_eq!(applescript_escape(&long).chars().count(), 200);

        let with_ctrl = format!("{}{}", "\n".repeat(50), "a".repeat(250));
        assert_eq!(applescript_escape(&with_ctrl), "a".repeat(200));

        let backslashes = "\\".repeat(250);
        let escaped = applescript_escape(&backslashes);
        assert_eq!(escaped.len(), 400);
        assert!(escaped.chars().all(|c| c == '\\'));
    }

    #[test]
    fn applescript_escape_unicode_safe() {
        let s = "한글".repeat(150);
        let escaped = applescript_escape(&s);
        assert_eq!(escaped.chars().count(), 200);
    }

    #[test]
    fn rate_limit_allows_first_then_enforces_gap() {
        let mut rl = RateLimit::new(Duration::from_secs(2));
        let t0 = Instant::now();
        assert!(rl.allow(t0));
        assert!(!rl.allow(t0));
        assert!(!rl.allow(t0 + Duration::from_millis(1999)));
        assert!(rl.allow(t0 + Duration::from_secs(2)));
        assert!(!rl.allow(t0 + Duration::from_secs(3)));
        assert!(rl.allow(t0 + Duration::from_secs(4)));
    }

    #[test]
    fn rate_limit_handles_non_monotonic_instant() {
        let mut rl = RateLimit::new(Duration::from_secs(2));
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(5);
        assert!(rl.allow(t1));
        assert!(!rl.allow(t0));
    }

    #[test]
    fn rate_limit_zero_gap_always_allows() {
        let mut rl = RateLimit::new(Duration::ZERO);
        let t0 = Instant::now();
        assert!(rl.allow(t0));
        assert!(rl.allow(t0));
    }

    #[test]
    fn global_auth_block_abi_layout() {
        assert_eq!(std::mem::size_of::<BlockDescriptor>(), 16);
        assert_eq!(std::mem::size_of::<GlobalAuthBlock>(), 32);
    }
}
