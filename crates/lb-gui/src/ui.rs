//! Drawing + input primitives for the chrome. The core implements `Painter` on the wgpu
//! renderer; the chrome builds only on this file and `model.rs`.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
}

/// Linear-space-agnostic RGBA, 0..1 (sRGB values as written in themes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub [f32; 4]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Bold,
    /// The terminal's own font on a fixed grid, for code, paths, hashes, commands and keys:
    /// every character takes one cell (wide ones two), the same fallback fonts and the same
    /// atlas as the panes. It sits on the UI font's baseline and line height, so it mixes with
    /// `Regular` on one line. One cell is `measure("0", size, Mono).0`.
    Mono,
    MonoBold,
}

impl Weight {
    pub fn is_mono(self) -> bool {
        matches!(self, Weight::Mono | Weight::MonoBold)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // the full icon set the painter supports; the chrome uses a subset
pub enum Icon {
    Plus,
    Close,
    Split,
    Search,
    Bell,
    Gear,
    Dot,
    Chevron,
    Server,
    Terminal,
    Agent,
    Check,
    Warn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Cmd on macOS, Super elsewhere.
    pub cmd: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// A printable key with modifiers held (e.g. cmd+a); plain typing arrives in `Input::text`.
    Char(char),
}

#[derive(Clone, Debug, Default)]
pub struct Input {
    pub mouse: (f32, f32),
    pub clicked: bool,
    pub double: bool,
    pub scroll: f32,
    /// Sideways wheel or swipe, logical px, positive = content moves right (show the left).
    pub scroll_x: f32,
    pub keys: Vec<Key>,
    pub text: String,
    pub mods: Mods,
    /// Seconds since start (caret blink, transitions).
    pub time: f64,
    /// Left button is held (drags).
    pub down: bool,
    /// Left button was released this frame.
    pub released: bool,
    pub right_clicked: bool,
    /// IME composition text (not yet committed).
    pub preedit: String,
}

impl Input {
    /// Something was clicked, pressed or typed in this frame.
    pub fn acted(&self) -> bool {
        self.clicked || self.right_clicked || !self.keys.is_empty() || !self.text.is_empty()
    }
}

pub trait Painter {
    fn rect(&mut self, r: Rect, radius: f32, fill: Rgba);
    fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba);
    fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba);
    /// Draws a single line of text with its top-left at (x, y). Returns the advance width.
    fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32;
    fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32);
    fn icon(&mut self, r: Rect, icon: Icon, color: Rgba);
    fn push_clip(&mut self, r: Rect);
    fn pop_clip(&mut self);
}
