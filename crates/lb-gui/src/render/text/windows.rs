//! Windows font files for the fast startup path (type-checked only).

pub(super) const FALLBACK_FILES: &[&str] = &[
    r"C:\Windows\Fonts\consola.ttf",
    r"C:\Windows\Fonts\seguiemj.ttf",
    r"C:\Windows\Fonts\malgun.ttf",
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\YuGothR.ttc",
    r"C:\Windows\Fonts\seguisym.ttf",
];

pub(super) const UI_FONT: &[&str] = &[r"C:\Windows\Fonts\segoeui.ttf"];

pub(super) const UI_WIDE: &[[(&str, u32); 3]] = &[[
    (r"C:\Windows\Fonts\malgun.ttf", 0),
    (r"C:\Windows\Fonts\malgun.ttf", 0),
    (r"C:\Windows\Fonts\malgunbd.ttf", 0),
]];

pub(super) const MONO_SETS: &[(&str, [&str; 4])] = &[(
    "Consolas",
    [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\consolab.ttf",
        r"C:\Windows\Fonts\consolai.ttf",
        r"C:\Windows\Fonts\consolaz.ttf",
    ],
)];
