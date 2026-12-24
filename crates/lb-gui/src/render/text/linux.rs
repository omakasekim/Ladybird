//! Linux/BSD font files for the fast startup path (no system scan): common locations on
//! Debian/Ubuntu, Fedora, Arch and FreeBSD. Missing files cost one failed `open`. The full
//! fontdb scan (directories from fontconfig's fonts.conf) still runs in the background.

/// Fallback faces tried in order before the full system database (CJK, emoji, symbols).
pub(super) const FALLBACK_FILES: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
    // Complex scripts with their shaping tables (docs/bidi.md).
    "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
    "/usr/share/fonts/google-noto-vf/NotoSansArabic[wght].ttf",
    "/usr/share/fonts/google-noto-vf/NotoSansHebrew[wght].ttf",
    "/usr/share/fonts/google-noto-vf/NotoSansDevanagari[wght].ttf",
    "/usr/share/fonts/google-noto-vf/NotoSansThai[wght].ttf",
    "/usr/local/share/fonts/dejavu/DejaVuSansMono.ttf",
];

/// UI (chrome) font candidates.
pub(super) const UI_FONT: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/cantarell/Cantarell-VF.otf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/local/share/fonts/dejavu/DejaVuSans.ttf",
];

/// Wide letters in UI text, with their face for Korean: regular, medium, bold.
pub(super) const UI_WIDE: &[[(&str, u32); 3]] = &[
    [
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 1),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc", 1),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 1),
    ],
    [
        (
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            1,
        ),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Medium.ttc", 1),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc", 1),
    ],
    [
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 1),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc", 1),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc", 1),
    ],
];

/// Monospace families by path: (family, [regular, bold, italic, bold italic]).
pub(super) const MONO_SETS: &[(&str, [&str; 4])] = &[
    (
        "DejaVu Sans Mono",
        [
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Oblique.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-BoldOblique.ttf",
        ],
    ),
    (
        "DejaVu Sans Mono",
        [
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono-Oblique.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono-BoldOblique.ttf",
        ],
    ),
    (
        "DejaVu Sans Mono",
        [
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Oblique.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-BoldOblique.ttf",
        ],
    ),
    (
        "Liberation Mono",
        [
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Italic.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-BoldItalic.ttf",
        ],
    ),
    (
        "DejaVu Sans Mono",
        [
            "/usr/local/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/local/share/fonts/dejavu/DejaVuSansMono-Bold.ttf",
            "/usr/local/share/fonts/dejavu/DejaVuSansMono-Oblique.ttf",
            "/usr/local/share/fonts/dejavu/DejaVuSansMono-BoldOblique.ttf",
        ],
    ),
];
