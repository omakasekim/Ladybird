//! What the window's display can show (macOS): used to pick a Display P3 surface.

/// Whether the screen showing `window` covers the Display P3 gamut
/// (`NSScreen.canRepresentDisplayGamut(.P3)`). `None` when unknown (no AppKit handle or no
/// screen yet). wgpu reports no gamut on macOS, so this asks AppKit directly.
#[cfg(target_os = "macos")]
pub fn screen_covers_p3(window: &winit::window::Window) -> Option<bool> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let h = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = h.as_raw() else {
        return None;
    };
    // SAFETY: `ns_view` is the live NSView winit created for this window; the borrow does not
    // outlive this call, which runs on the main thread (winit only hands out AppKit handles
    // there).
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    let ns_window = view.window()?;
    // SAFETY: `-[NSWindow screen]` returns a retained-or-nil NSScreen; `-[NSScreen
    // canRepresentDisplayGamut:]` (macOS 10.12+) takes an NSDisplayGamut (NSInteger; P3 = 2)
    // and returns BOOL. Both are plain getters with no side effects, called on the main thread.
    let screen: Option<Retained<AnyObject>> = unsafe { msg_send![&*ns_window, screen] };
    let screen = screen?;
    const NS_DISPLAY_GAMUT_P3: isize = 2;
    let ok: Bool = unsafe { msg_send![&*screen, canRepresentDisplayGamut: NS_DISPLAY_GAMUT_P3] };
    Some(ok.as_bool())
}

#[cfg(not(target_os = "macos"))]
pub fn screen_covers_p3(_window: &winit::window::Window) -> Option<bool> {
    None
}
