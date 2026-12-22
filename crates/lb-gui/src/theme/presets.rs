//! The two built-in themes. The server (lb-config) ships the same values; these are the GUI's
//! fallback before `themes.list` arrives, and the source for docs/DESIGN.md.

use lb_proto::{Appearance, Theme, ThemeUi};

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| (*x).to_string()).collect()
}

pub fn night() -> Theme {
    Theme {
        name: "Ladybird Night".into(),
        appearance: Appearance::Dark,
        background: "#141518".into(),
        foreground: "#d8dade".into(),
        cursor: "#e5484d".into(),
        selection: "#2c3039".into(),
        ansi: s(&[
            "#1c1d21", "#e5484d", "#5fb36f", "#e0a43a", "#5b8def", "#b07cd8", "#4fb3b8", "#c9ccd2",
            "#5c616b", "#f2686c", "#7ccb8a", "#f0bd5e", "#7fa6f5", "#c79ae4", "#6fcbd0", "#f1f2f4",
        ]),
        ui: ThemeUi {
            accent: "#e5484d".into(),
            sidebar: "#111215".into(),
            border: "#26282d".into(),
            muted: "#8b9099".into(),
            working: "#9aa1ad".into(),
            waiting: "#e0a43a".into(),
            done: "#4fa864".into(),
            failed: "#e5484d".into(),
        },
    }
}

pub fn day() -> Theme {
    Theme {
        name: "Ladybird Day".into(),
        appearance: Appearance::Light,
        background: "#fbfbfa".into(),
        foreground: "#1f2227".into(),
        cursor: "#d6343a".into(),
        selection: "#dde2ea".into(),
        ansi: s(&[
            "#1f2227", "#c9302f", "#2f8a45", "#a86b08", "#2f63c9", "#8a4fb8", "#1f8a90", "#e4e5e7",
            "#6b7079", "#e0484b", "#3fa258", "#c4840e", "#4a7de0", "#a167cc", "#2aa1a8", "#f6f6f5",
        ]),
        ui: ThemeUi {
            accent: "#d6343a".into(),
            sidebar: "#f3f3f1".into(),
            border: "#e2e2df".into(),
            muted: "#6b7079".into(),
            working: "#7b828c".into(),
            waiting: "#b87809".into(),
            done: "#2f8a45".into(),
            failed: "#d6343a".into(),
        },
    }
}

/// Fallback list, used until the server sends `themes.list`.
pub fn all() -> Vec<Theme> {
    vec![night(), day()]
}
