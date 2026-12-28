//! macOS integration: the menu bar, dock badge, notifications, traffic-light placement and
//! the keyboard input source. Everything goes through the typed `objc2` / `objc2-app-kit`
//! bindings; completion handlers are real `block2` blocks. The few `unsafe` calls left are
//! AppKit methods that the bindings mark unsafe, each with a `SAFETY:` note.
//!
//! The menu itself is described by plain data ([`menu_spec`]), so the action mapping and the
//! key equivalents are unit-tested without AppKit.

use std::cell::RefCell;
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSMenu, NSMenuItem,
    NSRequestUserAttentionType, NSTextInputContext, NSView, NSWindowButton,
};
use objc2_foundation::{NSBundle, NSError, NSNotFound, NSPoint, NSRange, NSRect, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNUserNotificationCenter,
};

use winit::keyboard::PhysicalKey;
use winit::platform::scancode::PhysicalKeyExtScancode;

use super::ime::{self, MacKey};

const MAX_NOTIFICATION_CHARS: usize = 200;
const NOTIFY_MIN_GAP: Duration = Duration::from_secs(2);

// ----- menu description (pure data, tested) -----

/// What a menu item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuCmd {
    /// A Ladybird action, delivered to the app's `on_action` callback.
    Action(String),
    /// A standard AppKit selector sent down the responder chain (hide:, performZoom:, ...).
    Native(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub title: String,
    pub cmd: MenuCmd,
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

/// The AppKit key-equivalent string for a key name from the binding grammar
/// (`crates/lb-config/src/keys.rs`). `None` for keys a menu cannot show.
pub fn key_equivalent(key: &str) -> Option<String> {
    let named = match key {
        "enter" => "\r",
        "tab" => "\t",
        "space" => " ",
        "backspace" => "\u{8}",
        "escape" => "\u{1b}",
        "up" => "\u{f700}",
        "down" => "\u{f701}",
        "left" => "\u{f702}",
        "right" => "\u{f703}",
        "insert" => "\u{f727}",
        "delete" => "\u{f728}",
        "home" => "\u{f729}",
        "end" => "\u{f72b}",
        "pageup" => "\u{f72c}",
        "pagedown" => "\u{f72d}",
        "plus" => "+",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_owned());
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return char::from_u32(0xf704 + n - 1).map(String::from);
        }
        return None;
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() => Some(c.to_string()),
        _ => None,
    }
}

/// A key equivalent for one chord, or `None` when the key cannot be shown in a menu.
pub fn chord_equiv(key: &str, cmd: bool, ctrl: bool, alt: bool, shift: bool) -> Option<KeyEquiv> {
    Some(KeyEquiv {
        key: key_equivalent(key)?,
        cmd,
        shift,
        alt,
        ctrl,
    })
}

fn fixed(key: &str, cmd: bool, ctrl: bool, alt: bool) -> Option<KeyEquiv> {
    chord_equiv(key, cmd, ctrl, alt, false)
}

/// The complete menu bar: Ladybird, Shell, Edit, View, Agents, Window, Help.
/// `keys(action)` returns the key equivalent of an action's single-chord binding, if any
/// (sequences like `ctrl+a d` cannot be menu equivalents and come back `None`).
pub fn menu_spec(keys: &dyn Fn(&str) -> Option<KeyEquiv>) -> Vec<MenuSection> {
    let act = |title: &str, action: &str| {
        Some(MenuItem {
            title: title.into(),
            cmd: MenuCmd::Action(action.into()),
            key: keys(action),
        })
    };
    // App-level items whose keys are fixed by macOS convention, whatever the keymap says.
    let fixed_act = |title: &str, action: &str, key: Option<KeyEquiv>| {
        Some(MenuItem {
            title: title.into(),
            cmd: MenuCmd::Action(action.into()),
            key,
        })
    };
    let native = |title: &str, sel: &'static str, key: Option<KeyEquiv>| {
        Some(MenuItem {
            title: title.into(),
            cmd: MenuCmd::Native(sel),
            key,
        })
    };
    let settings_key = keys("settings.open").or_else(|| fixed(",", true, false, false));
    vec![
        MenuSection {
            title: "Ladybird".into(),
            items: vec![
                native("About Ladybird", "orderFrontStandardAboutPanel:", None),
                None,
                fixed_act("Settings\u{2026}", "settings.open", settings_key),
                act("Reload Config", "config.reload"),
                act("Edit init.lua", "config.edit"),
                None,
                native("Hide Ladybird", "hide:", fixed("h", true, false, false)),
                native(
                    "Hide Others",
                    "hideOtherApplications:",
                    fixed("h", true, false, true),
                ),
                native("Show All", "unhideAllApplications:", None),
                None,
                fixed_act("Quit Ladybird", "app.quit", fixed("q", true, false, false)),
            ],
        },
        MenuSection {
            title: "Shell".into(),
            items: vec![
                act("New Tab", "tab.new"),
                act("New Tab on Host\u{2026}", "domain.pick"),
                act("New Session", "session.new"),
                None,
                act("Split Right", "split.right"),
                act("Split Down", "split.below"),
                act("Split Left", "split.left"),
                act("Split Up", "split.above"),
                None,
                act("Fork Pane", "pane.fork"),
                act("Restart Pane", "pane.restart"),
                None,
                act("Layouts\u{2026}", "layouts.open"),
                act("Save Session as Layout\u{2026}", "layouts.save"),
                None,
                act("Close Pane", "pane.close"),
                act("Close Tab", "tab.close"),
                act("Undo Close", "close.undo"),
            ],
        },
        MenuSection {
            title: "Edit".into(),
            items: vec![
                act("Copy", "copy"),
                act("Paste", "paste"),
                None,
                act("Copy Command Output", "block.copy_output"),
                act("Copy Context\u{2026}", "context.copy"),
                act("Send Context\u{2026}", "context.send"),
                None,
                act("Find\u{2026}", "search.open"),
                act("Find in All Panes\u{2026}", "search.all"),
                act("Command History\u{2026}", "history.open"),
                act("Open Link or File\u{2026}", "hints.open"),
                None,
                act("Clear", "clear"),
            ],
        },
        MenuSection {
            title: "View".into(),
            items: vec![
                act("Command Palette", "palette.open"),
                act("Sessions", "session.picker"),
                act("Sidebar", "sidebar.toggle"),
                None,
                act("Zoom Pane", "pane.zoom"),
                act("Resize Panes", "mode.enter"),
                None,
                act("Bigger", "font.bigger"),
                act("Smaller", "font.smaller"),
                act("Actual Size", "font.reset"),
                None,
                act("Previous Command", "block.prev"),
                act("Next Command", "block.next"),
            ],
        },
        MenuSection {
            title: "Agents".into(),
            items: vec![
                act("Go to Waiting Agent", "agents.next"),
                act("Overview", "agents.overview"),
                act("Activity", "activity.toggle"),
                None,
                act("Review Worktrees\u{2026}", "review.open"),
                act("Fleets", "fleet.open"),
            ],
        },
        MenuSection {
            title: "Window".into(),
            items: vec![
                native(
                    "Minimize",
                    "performMiniaturize:",
                    fixed("m", true, false, false),
                ),
                native("Zoom", "performZoom:", None),
                native(
                    "Enter Full Screen",
                    "toggleFullScreen:",
                    fixed("f", true, true, false),
                ),
                None,
                act("Next Tab", "tab.next"),
                act("Previous Tab", "tab.prev"),
                act("Focus Left", "pane.focus.left"),
                act("Focus Right", "pane.focus.right"),
                act("Focus Up", "pane.focus.up"),
                act("Focus Down", "pane.focus.down"),
                None,
                native("Bring All to Front", "arrangeInFront:", None),
            ],
        },
        MenuSection {
            title: "Help".into(),
            items: vec![
                act("Search Actions\u{2026}", "palette.open"),
                act("Keyboard Shortcuts", "palette.keys"),
                act("Getting Started", "welcome.open"),
            ],
        },
    ]
}

/// Arguments that go with a menu action (the menu cannot carry JSON itself).
pub fn menu_args(action: &str) -> serde_json::Value {
    match action {
        "mode.enter" => serde_json::json!({ "name": "resize" }),
        _ => serde_json::Value::Null,
    }
}

/// The AppKit selector for a [`MenuCmd::Native`] name. Only names in this table are used.
fn native_sel(name: &str) -> Option<Sel> {
    Some(match name {
        "orderFrontStandardAboutPanel:" => sel!(orderFrontStandardAboutPanel:),
        "hide:" => sel!(hide:),
        "hideOtherApplications:" => sel!(hideOtherApplications:),
        "unhideAllApplications:" => sel!(unhideAllApplications:),
        "performMiniaturize:" => sel!(performMiniaturize:),
        "performZoom:" => sel!(performZoom:),
        "toggleFullScreen:" => sel!(toggleFullScreen:),
        "arrangeInFront:" => sel!(arrangeInFront:),
        _ => return None,
    })
}

/// Tag → action table for the installed menu (the item's tag is the index).
#[derive(Default)]
struct ActionTable(Vec<String>);

impl ActionTable {
    fn push(&mut self, action: &str) -> Option<isize> {
        let tag = isize::try_from(self.0.len()).ok()?;
        self.0.push(action.to_owned());
        Some(tag)
    }
    fn get(&self, tag: isize) -> Option<&str> {
        let i = usize::try_from(tag).ok()?;
        self.0.get(i).map(String::as_str)
    }
}

// ----- menu installation (AppKit) -----

struct MenuState {
    target: Retained<MenuTarget>,
    callback: Rc<dyn Fn(&str)>,
    actions: ActionTable,
}

thread_local! {
    static MENU_STATE: RefCell<Option<MenuState>> = const { RefCell::new(None) };
}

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
    let tag = sender.tag();
    let pending = MENU_STATE.with(|cell| {
        let borrow = cell.try_borrow().ok()?;
        let state = borrow.as_ref()?;
        let action = state.actions.get(tag)?.to_owned();
        Some((Rc::clone(&state.callback), action))
    });
    if let Some((cb, action)) = pending {
        // The borrow is released before the callback runs, so it may rebuild the menu.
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

fn new_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: Option<&KeyEquiv>,
) -> Retained<NSMenuItem> {
    let ns_key = NSString::from_str(key.map_or("", |k| k.key.as_str()));
    // SAFETY: called on the main thread on a freshly allocated item with valid strings. The
    // selector is either one of `native_sel`'s standard AppKit actions (target nil, so it
    // travels the responder chain) or `menuAction:`, which `MenuTarget` implements with the
    // matching `(id sender)` signature; the caller sets that target.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(crate::i18n::menu(title)),
            action,
            &ns_key,
        )
    };
    if let Some(k) = key
        && !k.key.is_empty()
    {
        item.setKeyEquivalentModifierMask(modifier_flags(k));
    }
    item
}

fn build_menu(
    mtm: MainThreadMarker,
    section: &MenuSection,
    target: &MenuTarget,
    actions: &mut ActionTable,
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(&section.title));
    for entry in &section.items {
        let Some(item) = entry else {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            continue;
        };
        match &item.cmd {
            MenuCmd::Native(name) => {
                let Some(sel) = native_sel(name) else {
                    continue;
                };
                menu.addItem(&new_item(mtm, &item.title, Some(sel), item.key.as_ref()));
            }
            MenuCmd::Action(action) => {
                let Some(tag) = actions.push(action) else {
                    continue;
                };
                let ns_item =
                    new_item(mtm, &item.title, Some(sel!(menuAction:)), item.key.as_ref());
                ns_item.setTag(tag);
                let target_obj: &AnyObject = target.as_ref();
                // SAFETY: `target` lives in the thread-local `MENU_STATE` (reused across
                // rebuilds) for as long as this menu bar is installed, and it implements
                // `menuAction:`. NSMenuItem holds its target weakly, so that is what keeps it.
                unsafe { ns_item.setTarget(Some(target_obj)) };
                menu.addItem(&ns_item);
            }
        }
    }
    menu
}

/// Replace the menu bar with `sections` (normally [`menu_spec`]). Choosing an action item calls
/// `on_action(action)` on the main thread; native items go down the responder chain. The
/// section titled "Window" becomes the app's Windows menu. Call again to rebuild after the
/// keymap changes.
pub fn install_menu(mtm: MainThreadMarker, sections: &[MenuSection], on_action: Box<dyn Fn(&str)>) {
    let existing = MENU_STATE.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|s| s.target.clone()))
    });
    let target = existing.unwrap_or_else(|| MenuTarget::new(mtm));
    let mut actions = ActionTable::default();
    let main_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("MainMenu"));
    let mut window_menu = None;
    for section in sections {
        let menu = build_menu(mtm, section, &target, &mut actions);
        let container = new_item(mtm, &section.title, None, None);
        container.setSubmenu(Some(&menu));
        main_menu.addItem(&container);
        if section.title == "Window" {
            window_menu = Some(menu);
        }
    }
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
    if let Some(w) = &window_menu {
        app.setWindowsMenu(Some(w));
    }
}

// ----- dock -----

/// Dock badge: `count > 0` shows the number, `0` clears.
pub fn set_badge(mtm: MainThreadMarker, count: usize) {
    let tile = NSApplication::sharedApplication(mtm).dockTile();
    if count > 0 {
        tile.setBadgeLabel(Some(&NSString::from_str(&count.to_string())));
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

// ----- keyboard input source -----

/// The selected keyboard input source, as `com.apple.keylayout.ABC`.
fn input_source(mtm: MainThreadMarker) -> Option<String> {
    let id = NSTextInputContext::currentInputContext(mtm)?.selectedKeyboardInputSource()?;
    Some(id.to_string())
}

/// Is the selected keyboard input source a Korean (Hangul) input method? Used by the IME
/// router to recover the commit key (space, enter) that winit drops after a Hangul commit.
pub fn korean_input_source(mtm: MainThreadMarker) -> bool {
    input_source(mtm).is_some_and(|id| is_korean_source_id(&id))
}

/// `com.apple.inputmethod.Korean.2SetKorean`, third-party Hangul engines (Gureum etc.).
pub fn is_korean_source_id(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    l.contains("korean") || l.contains("hangul") || l.contains("gureum")
}

// ----- the key that ends a Hangul syllable (app/ime.rs) -----

/// Looks at every key before the window gets it. One that ends the Hangul syllable being composed ends it
/// here, and then arrives like any other key.
pub fn watch_keys(window: &winit::window::Window) {
    let Some(view) = ns_view(window).map(Message::retain) else {
        return;
    };
    let watch = RcBlock::new(move |ev: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit lends the handler a live event for the time of the call.
        key_down(&view, unsafe { ev.as_ref() });
        ev.as_ptr()
    });
    // SAFETY: the block returns the event it was called with, which is a valid pointer.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &watch)
    };
    // It stays for as long as the app runs.
    std::mem::forget(monitor);
}

fn key_down(view: &NSView, ev: &NSEvent) {
    let key = PhysicalKey::from_scancode(u32::from(ev.keyCode()));
    ime::watch(|w| w.went_down(key, ev.timestamp()));
    if ime::watch(|w| w.idle()) {
        return;
    }
    let Some(source) = input_source(view.mtm()).filter(|id| is_korean_source_id(id)) else {
        return;
    };
    let held = ev.modifierFlags();
    let chars = ev.characters().map(|s| s.to_string());
    let key = MacKey {
        code: ev.keyCode(),
        chars: chars.as_deref().unwrap_or_default(),
        ctrl: held.contains(NSEventModifierFlags::Control),
        alt: held.contains(NSEventModifierFlags::Option),
        cmd: held.contains(NSEventModifierFlags::Command),
    };
    if let Some(syllable) = ime::watch(|w| w.key_down(&source, &key)) {
        finish_syllable(view, &syllable);
    }
}

/// Types the syllable as the input method would, and has the input method forget it.
fn finish_syllable(view: &NSView, text: &str) {
    let at = NSRange::new(NSNotFound as usize, 0);
    ime::watch(|w| w.ending = true);
    // SAFETY: winit's view is an NSTextInputClient, and an NSString is one of the two types that
    // `insertText:replacementRange:` takes.
    let _: () =
        unsafe { msg_send![view, insertText: &*NSString::from_str(text), replacementRange: at] };
    ime::watch(|w| w.ending = false);
    unmark(view);
}

/// The input method forgets what it is composing.
pub fn unmark_text(window: &winit::window::Window) {
    if let Some(view) = ns_view(window) {
        unmark(view);
    }
}

fn unmark(view: &NSView) {
    // SAFETY: winit's view is an NSTextInputClient; the method takes and returns nothing.
    let _: () = unsafe { msg_send![view, unmarkText] };
}

// ----- notifications -----

static NOTIFY_RATE_LIMIT: Mutex<Option<RateLimit>> = Mutex::new(None);
static AUTH_REQUESTED: AtomicBool = AtomicBool::new(false);
static NEXT_NOTIF_ID: AtomicU64 = AtomicU64::new(1);

fn has_app_bundle_id() -> bool {
    let bundle = NSBundle::mainBundle();
    let has_id = bundle
        .bundleIdentifier()
        .is_some_and(|id| !id.to_string().is_empty());
    let path = bundle.bundlePath().to_string();
    let is_app = Path::new(&path).extension().is_some_and(|ext| ext == "app");
    has_id && is_app
}

fn send_user_notification(title: &str, body: &str) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    if !AUTH_REQUESTED.swap(true, Ordering::Relaxed) {
        // Alert only: no sound, no badge. The answer needs no handling; a denied request
        // just means later notifications are not shown.
        let done = RcBlock::new(|_granted: Bool, _error: *mut NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert,
            &done,
        );
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    // Sound intentionally left nil so notifications are silent.
    let id = NEXT_NOTIF_ID.fetch_add(1, Ordering::Relaxed);
    let identifier = NSString::from_str(&format!("ladybird-{id}"));
    let request =
        UNNotificationRequest::requestWithIdentifier_content_trigger(&identifier, &content, None);
    center.addNotificationRequest_withCompletionHandler(&request, None);
}

fn send_osascript_notification(title: &str, body: &str) {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        applescript_escape(body),
        applescript_escape(title)
    );
    let _ = std::thread::Builder::new()
        .name("lb-notify".to_owned())
        .spawn(move || {
            let _ = Command::new("/usr/bin/osascript")
                .args(["-e", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}

/// Native notification without sound. Inside an `.app` bundle with a bundle identifier this
/// uses `UNUserNotificationCenter` (alert-only authorization, requested once); otherwise it
/// runs `osascript` on a background thread, unless `LADYBIRD_NO_OSASCRIPT` is set.
/// Rate-limited to one notification per 2 s; extras are dropped. Never blocks the caller.
pub fn notify(title: &str, body: &str) {
    let allowed = {
        let mut guard = match NOTIFY_RATE_LIMIT.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .get_or_insert_with(|| RateLimit::new(NOTIFY_MIN_GAP))
            .allow(Instant::now())
    };
    if !allowed {
        return;
    }
    if has_app_bundle_id() {
        send_user_notification(title, body);
    } else if std::env::var_os("LADYBIRD_NO_OSASCRIPT").is_none() {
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

/// Simple gap rate limiter allowing at most one event per `min_gap`.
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
        let ok = self
            .last
            .is_none_or(|prev| now.saturating_duration_since(prev) >= self.min_gap);
        if ok {
            self.last = Some(now);
        }
        ok
    }
}

/// The view winit draws into and gets its keys from.
fn ns_view(window: &winit::window::Window) -> Option<&NSView> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(h) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: `ns_view` is the live NSView winit created for this window and owns for the window's
    // lifetime, which the borrow does not outlive. winit only hands out AppKit handles on the main thread.
    Some(unsafe { h.ns_view.cast::<NSView>().as_ref() })
}

// ----- traffic lights -----

/// Centre the traffic lights vertically on a custom title bar of `bar_h` logical points and
/// inset them `x` points from the left. AppKit re-lays them out on resize and full screen, so
/// call this after every resize.
pub fn place_traffic_lights(window: &winit::window::Window, bar_h: f64, x: f64) {
    let Some(ns_window) = ns_view(window).and_then(|v| v.window()) else {
        return;
    };
    let kinds = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ];
    let mut buttons = Vec::with_capacity(3);
    for k in kinds {
        let Some(b) = ns_window.standardWindowButton(k) else {
            return;
        };
        buttons.push(b);
    }
    // SAFETY: `superview` is unretained internally; the returned `Retained` keeps each view
    // alive while we use it, and the hierarchy is only changed by AppKit on this thread.
    let Some(container) =
        (unsafe { buttons[0].superview() }).and_then(|s| unsafe { s.superview() })
    else {
        return;
    };
    let win_frame = ns_window.frame();
    let mut cf: NSRect = container.frame();
    cf.size.height = bar_h;
    cf.origin.y = win_frame.size.height - bar_h;
    container.setFrame(cf);
    let first = buttons[0].frame();
    let second = buttons[1].frame();
    let gap = (second.origin.x - first.origin.x).max(first.size.width + 4.0);
    for (i, b) in buttons.iter().enumerate() {
        let f = b.frame();
        let origin = NSPoint::new(x + i as f64 * gap, ((bar_h - f.size.height) / 2.0).round());
        b.setFrameOrigin(origin);
    }
}

/// System Settings > Accessibility > Display: (reduce motion, increase contrast).
pub fn accessibility_display() -> (bool, bool) {
    let w = objc2_app_kit::NSWorkspace::sharedWorkspace();
    (
        w.accessibilityDisplayShouldReduceMotion(),
        w.accessibilityDisplayShouldIncreaseContrast(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Actions the GUI handles itself (`App::run_action`) plus the menu-only ones.
    const HANDLED: &[&str] = &[
        "split.right",
        "split.below",
        "split.left",
        "split.above",
        "pane.close",
        "pane.zoom",
        "pane.fork",
        "pane.restart",
        "pane.focus.left",
        "pane.focus.right",
        "pane.focus.up",
        "pane.focus.down",
        "tab.new",
        "tab.close",
        "tab.next",
        "tab.prev",
        "session.new",
        "session.picker",
        "palette.open",
        "activity.toggle",
        "settings.open",
        "sidebar.toggle",
        "mode.enter",
        "copy",
        "paste",
        "font.bigger",
        "font.smaller",
        "font.reset",
        "clear",
        "search.open",
        "search.all",
        "hints.open",
        "block.prev",
        "block.next",
        "block.copy_output",
        "context.copy",
        "context.send",
        "config.reload",
        "config.edit",
        "app.quit",
        "layouts.open",
        "layouts.save",
        "close.undo",
        "domain.pick",
        "history.open",
        "agents.next",
        "agents.overview",
        "review.open",
        "fleet.open",
        "palette.keys",
        "welcome.open",
    ];

    fn mac_keys(action: &str) -> Option<KeyEquiv> {
        // A slice of the default macOS keymap, as the app's key engine reports it.
        match action {
            "tab.new" => chord_equiv("t", true, false, false, false),
            "split.right" => chord_equiv("d", true, false, false, false),
            "split.below" => chord_equiv("d", true, false, false, true),
            "copy" => chord_equiv("c", true, false, false, false),
            "paste" => chord_equiv("v", true, false, false, false),
            "block.prev" => chord_equiv("up", true, false, false, false),
            "pane.focus.left" => chord_equiv("left", true, false, true, false),
            "settings.open" => chord_equiv(",", true, false, false, false),
            _ => None,
        }
    }

    #[test]
    fn standard_menus_in_order() {
        let spec = menu_spec(&mac_keys);
        let titles: Vec<_> = spec.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Ladybird", "Shell", "Edit", "View", "Agents", "Window", "Help"
            ]
        );
        for s in &spec {
            assert!(s.items.iter().flatten().count() > 0, "{} is empty", s.title);
            assert!(
                s.items.first().is_some_and(Option::is_some),
                "{} starts with a separator",
                s.title
            );
            assert!(
                s.items.last().is_some_and(Option::is_some),
                "{} ends with a separator",
                s.title
            );
        }
    }

    #[test]
    fn every_action_is_handled_and_every_selector_known() {
        for s in menu_spec(&mac_keys) {
            for item in s.items.iter().flatten() {
                match &item.cmd {
                    MenuCmd::Action(a) => {
                        assert!(
                            HANDLED.contains(&a.as_str()),
                            "{a} ({}) is not handled",
                            item.title
                        )
                    }
                    MenuCmd::Native(n) => {
                        assert!(native_sel(n).is_some(), "unknown selector {n}")
                    }
                }
            }
        }
    }

    #[test]
    fn key_equivalents_follow_the_keymap() {
        let spec = menu_spec(&mac_keys);
        let find = |title: &str| {
            spec.iter()
                .flat_map(|s| s.items.iter().flatten())
                .find(|i| i.title == title)
                .cloned()
                .unwrap()
        };
        let t = find("New Tab").key.unwrap();
        assert_eq!((t.key.as_str(), t.cmd, t.shift), ("t", true, false));
        let d = find("Split Down").key.unwrap();
        assert_eq!((d.key.as_str(), d.cmd, d.shift), ("d", true, true));
        assert_eq!(find("Previous Command").key.unwrap().key, "\u{f700}");
        let fl = find("Focus Left").key.unwrap();
        assert_eq!((fl.key.as_str(), fl.alt), ("\u{f702}", true));
        // No binding: no key equivalent.
        assert_eq!(find("Fork Pane").key, None);
        // Fixed macOS conventions.
        assert_eq!(find("Quit Ladybird").key.unwrap().key, "q");
        assert!(find("Hide Others").key.unwrap().alt);
        assert_eq!(find("Settings\u{2026}").key.unwrap().key, ",");
    }

    #[test]
    fn no_duplicate_key_equivalents() {
        let spec = menu_spec(&mac_keys);
        let mut seen = std::collections::HashMap::new();
        for s in &spec {
            for item in s.items.iter().flatten() {
                let Some(k) = &item.key else { continue };
                let id = (k.key.clone(), k.cmd, k.shift, k.alt, k.ctrl);
                let action = match &item.cmd {
                    MenuCmd::Action(a) => a.clone(),
                    MenuCmd::Native(n) => (*n).to_owned(),
                };
                if let Some(prev) = seen.insert(id.clone(), action.clone()) {
                    // The same action may appear twice (e.g. in Help and Ladybird).
                    assert_eq!(prev, action, "{id:?} bound twice");
                }
            }
        }
    }

    #[test]
    fn key_name_mapping() {
        assert_eq!(key_equivalent("a").as_deref(), Some("a"));
        assert_eq!(key_equivalent("=").as_deref(), Some("="));
        assert_eq!(key_equivalent("plus").as_deref(), Some("+"));
        assert_eq!(key_equivalent("enter").as_deref(), Some("\r"));
        assert_eq!(key_equivalent("tab").as_deref(), Some("\t"));
        assert_eq!(key_equivalent("right").as_deref(), Some("\u{f703}"));
        assert_eq!(key_equivalent("pagedown").as_deref(), Some("\u{f72d}"));
        assert_eq!(key_equivalent("f1").as_deref(), Some("\u{f704}"));
        assert_eq!(key_equivalent("f12").as_deref(), Some("\u{f70f}"));
        assert_eq!(key_equivalent("f24").as_deref(), Some("\u{f71b}"));
        assert_eq!(key_equivalent("f25"), None);
        assert_eq!(key_equivalent("bogus"), None);
        assert_eq!(key_equivalent(""), None);
        assert_eq!(chord_equiv("bogus", true, false, false, false), None);
    }

    #[test]
    fn menu_args_for_resize_mode() {
        assert_eq!(menu_args("mode.enter")["name"], "resize");
        assert!(menu_args("tab.new").is_null());
    }

    #[test]
    fn action_table_tags_round_trip() {
        let mut t = ActionTable::default();
        assert_eq!(t.push("tab.new"), Some(0));
        assert_eq!(t.push("copy"), Some(1));
        assert_eq!(t.get(1), Some("copy"));
        assert_eq!(t.get(2), None);
        assert_eq!(t.get(-1), None);
    }

    #[test]
    fn korean_sources() {
        assert!(is_korean_source_id(
            "com.apple.inputmethod.Korean.2SetKorean"
        ));
        assert!(is_korean_source_id(
            "org.youknowone.inputmethod.Gureum.han2"
        ));
        assert!(!is_korean_source_id("com.apple.keylayout.ABC"));
        assert!(!is_korean_source_id(
            "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"
        ));
    }

    #[test]
    fn applescript_escape_basic() {
        assert_eq!(applescript_escape("hello world"), "hello world");
        assert_eq!(applescript_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(applescript_escape("hi\n\r\t\0\x07\x1bthere"), "hithere");
        assert_eq!(applescript_escape(&"x".repeat(350)).chars().count(), 200);
        assert_eq!(applescript_escape(&"한글".repeat(150)).chars().count(), 200);
        assert_eq!(applescript_escape(&"\\".repeat(250)).len(), 400);
    }

    #[test]
    fn rate_limit_gap() {
        let mut rl = RateLimit::new(Duration::from_secs(2));
        let t0 = Instant::now();
        assert!(rl.allow(t0));
        assert!(!rl.allow(t0 + Duration::from_millis(1999)));
        assert!(rl.allow(t0 + Duration::from_secs(2)));
        let mut rl = RateLimit::new(Duration::from_secs(2));
        assert!(rl.allow(t0 + Duration::from_secs(5)));
        assert!(!rl.allow(t0));
        let mut rl = RateLimit::new(Duration::ZERO);
        assert!(rl.allow(t0) && rl.allow(t0));
    }
}
