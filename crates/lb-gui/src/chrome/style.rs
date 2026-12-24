//! Design tokens (see docs/DESIGN.md). Everything is in logical pixels on a 4 px grid.

use crate::ui::Rect;

pub const GRID: f32 = 4.0;

pub const TABBAR_H: f32 = 36.0;
/// Room for the macOS traffic lights when the title bar is transparent.
pub const TRAFFIC_LIGHTS_W: f32 = 78.0;
pub const TAB_H: f32 = 28.0;
pub const TAB_MAX_W: f32 = 220.0;
pub const SIDEBAR_W: f32 = 248.0;
pub const STATUSBAR_H: f32 = 24.0;

pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS: f32 = 8.0;
pub const RADIUS_LG: f32 = 12.0;
pub const HAIRLINE: f32 = 1.0;
/// Width of the keyboard focus ring.
pub const FOCUS_W: f32 = 2.0;
pub const SHADOW_BLUR: f32 = 24.0;

pub const FONT_XS: f32 = 11.0;
pub const FONT_SM: f32 = 12.0;
pub const FONT: f32 = 13.0;
pub const FONT_LG: f32 = 15.0;

pub const DOT: f32 = 6.0;
pub const ICON: f32 = 14.0;

/// Buttons at the foot of a panel or a question, and those in a header.
pub const BTN_H: f32 = 32.0;
pub const HEADER_BTN_H: f32 = 28.0;

/// Panels with a list of rows, and those with more to show beside the rows or in them.
pub const PALETTE_W: f32 = 600.0;
pub const WIDE_W: f32 = 720.0;
pub const PALETTE_MAX_ROWS: usize = 9;
/// Instead of the rows, when there are none: the room for one sentence.
pub const EMPTY_H: f32 = 48.0;
pub const ACTIVITY_W: f32 = 380.0;
pub const SETTINGS_W: f32 = 560.0;

/// The room of a panel with a list: `w` wide if the window is, below one line for all of them, so
/// that nothing jumps when one gives way to another. Its height is the most there is.
pub fn list_place(win: Rect, w: f32) -> Rect {
    let w = w.min(win.w - 48.0).max(200.0).round();
    let top = (win.y + (win.h * 0.12).clamp(44.0, 100.0)).round();
    let x = (win.x + (win.w - w) * 0.5).round();
    Rect::new(x, top, w, (win.y + win.h - top - 12.0).max(0.0))
}

/// Wheel convention: `Input::scroll` is logical px, positive = wheel up / two-finger swipe
/// down (content moves toward the top). Returns how far to move a scroll offset, in px,
/// where positive means "show later content".
pub fn wheel_px(scroll: f32) -> f32 {
    -scroll
}

/// Small geometry helpers on `ui::Rect`.
pub trait RectExt {
    fn inset(self, dx: f32, dy: f32) -> Rect;
    fn right(self) -> f32;
    fn bottom(self) -> f32;
    fn take_left(self, w: f32) -> (Rect, Rect);
    fn take_right(self, w: f32) -> (Rect, Rect);
    fn take_top(self, h: f32) -> (Rect, Rect);
    fn take_bottom(self, h: f32) -> (Rect, Rect);
    fn center_v(self, h: f32) -> f32;
    fn overlaps(self, o: Rect) -> bool;
    fn snap(self) -> Rect;
}

impl RectExt for Rect {
    fn inset(self, dx: f32, dy: f32) -> Rect {
        Rect::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }
    fn right(self) -> f32 {
        self.x + self.w
    }
    fn bottom(self) -> f32 {
        self.y + self.h
    }
    /// Splits off `w` from the left: (left, rest).
    fn take_left(self, w: f32) -> (Rect, Rect) {
        let w = w.clamp(0.0, self.w);
        (
            Rect::new(self.x, self.y, w, self.h),
            Rect::new(self.x + w, self.y, self.w - w, self.h),
        )
    }
    /// (right, rest)
    fn take_right(self, w: f32) -> (Rect, Rect) {
        let w = w.clamp(0.0, self.w);
        (
            Rect::new(self.right() - w, self.y, w, self.h),
            Rect::new(self.x, self.y, self.w - w, self.h),
        )
    }
    /// (top, rest)
    fn take_top(self, h: f32) -> (Rect, Rect) {
        let h = h.clamp(0.0, self.h);
        (
            Rect::new(self.x, self.y, self.w, h),
            Rect::new(self.x, self.y + h, self.w, self.h - h),
        )
    }
    /// (bottom, rest)
    fn take_bottom(self, h: f32) -> (Rect, Rect) {
        let h = h.clamp(0.0, self.h);
        (
            Rect::new(self.x, self.bottom() - h, self.w, h),
            Rect::new(self.x, self.y, self.w, self.h - h),
        )
    }
    /// y that vertically centres something of height `h`.
    fn center_v(self, h: f32) -> f32 {
        (self.y + (self.h - h) * 0.5).round()
    }
    fn overlaps(self, o: Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    fn snap(self) -> Rect {
        Rect::new(
            self.x.round(),
            self.y.round(),
            self.w.round(),
            self.h.round(),
        )
    }
}
