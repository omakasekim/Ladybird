//! Escape-sequence builders. Coordinates are 1-based, as on the wire.

pub const ESC: &str = "\x1b";
pub const ST: &str = "\x1b\\";
pub const BEL: &str = "\x07";

/// `CSI <params> <final>`.
pub fn csi(params: &str, fin: &str) -> String {
    format!("\x1b[{params}{fin}")
}

pub fn cup(x: u32, y: u32) -> String {
    format!("\x1b[{y};{x}H")
}
pub fn hvp(x: u32, y: u32) -> String {
    format!("\x1b[{y};{x}f")
}
pub fn cuu(n: u32) -> String {
    format!("\x1b[{n}A")
}
pub fn cud(n: u32) -> String {
    format!("\x1b[{n}B")
}
pub fn cuf(n: u32) -> String {
    format!("\x1b[{n}C")
}
pub fn cub(n: u32) -> String {
    format!("\x1b[{n}D")
}
pub fn cnl(n: u32) -> String {
    format!("\x1b[{n}E")
}
pub fn cpl(n: u32) -> String {
    format!("\x1b[{n}F")
}
pub fn cha(x: u32) -> String {
    format!("\x1b[{x}G")
}
pub fn hpa(x: u32) -> String {
    format!("\x1b[{x}`")
}
pub fn hpr(n: u32) -> String {
    format!("\x1b[{n}a")
}
pub fn vpa(y: u32) -> String {
    format!("\x1b[{y}d")
}
pub fn vpr(n: u32) -> String {
    format!("\x1b[{n}e")
}
pub fn cht(n: u32) -> String {
    format!("\x1b[{n}I")
}
pub fn cbt(n: u32) -> String {
    format!("\x1b[{n}Z")
}
pub fn ich(n: u32) -> String {
    format!("\x1b[{n}@")
}
pub fn dch(n: u32) -> String {
    format!("\x1b[{n}P")
}
pub fn ech(n: u32) -> String {
    format!("\x1b[{n}X")
}
pub fn il(n: u32) -> String {
    format!("\x1b[{n}L")
}
pub fn dl(n: u32) -> String {
    format!("\x1b[{n}M")
}
pub fn su(n: u32) -> String {
    format!("\x1b[{n}S")
}
pub fn sd(n: u32) -> String {
    format!("\x1b[{n}T")
}
pub fn rep(n: u32) -> String {
    format!("\x1b[{n}b")
}
pub fn ed(n: u32) -> String {
    format!("\x1b[{n}J")
}
pub fn el(n: u32) -> String {
    format!("\x1b[{n}K")
}
pub fn tbc(n: u32) -> String {
    format!("\x1b[{n}g")
}
/// DECSTBM.
pub fn stbm(top: u32, bottom: u32) -> String {
    format!("\x1b[{top};{bottom}r")
}
/// DECSTBM with no parameters (full screen).
pub const STBM_RESET: &str = "\x1b[r";
pub fn decset(m: u32) -> String {
    format!("\x1b[?{m}h")
}
pub fn decreset(m: u32) -> String {
    format!("\x1b[?{m}l")
}
pub fn sm(m: u32) -> String {
    format!("\x1b[{m}h")
}
pub fn rm(m: u32) -> String {
    format!("\x1b[{m}l")
}
pub fn sgr(p: &str) -> String {
    format!("\x1b[{p}m")
}
pub fn osc(body: &str) -> String {
    format!("\x1b]{body}\x1b\\")
}
pub fn osc_bel(body: &str) -> String {
    format!("\x1b]{body}\x07")
}

pub const DECSC: &str = "\x1b7";
pub const DECRC: &str = "\x1b8";
pub const IND: &str = "\x1bD";
pub const NEL: &str = "\x1bE";
pub const RI: &str = "\x1bM";
pub const HTS: &str = "\x1bH";
pub const RIS: &str = "\x1bc";
pub const DECALN: &str = "\x1b#8";
pub const DECSTR: &str = "\x1b[!p";
pub const SCOSC: &str = "\x1b[s";
pub const SCORC: &str = "\x1b[u";
pub const DECKPAM: &str = "\x1b=";
pub const DECKPNM: &str = "\x1b>";
pub const BS: &str = "\x08";
pub const HT: &str = "\t";
pub const LF: &str = "\n";
pub const VT: &str = "\x0b";
pub const FF: &str = "\x0c";
pub const CR: &str = "\r";
pub const SO: &str = "\x0e";
pub const SI: &str = "\x0f";

// Modes.
pub const DECCKM: u32 = 1;
pub const DECCOLM: u32 = 3;
pub const DECSCNM: u32 = 5;
pub const DECOM: u32 = 6;
pub const DECAWM: u32 = 7;
pub const DECTCEM: u32 = 25;
pub const REVERSE_WRAP: u32 = 45;
pub const DECLRMM: u32 = 69;
pub const IRM: u32 = 4;
pub const LNM: u32 = 20;
