//! Built-in themes (embedded JSON) and user themes from `$LADYBIRD_HOME/themes/*.json`.

use std::path::Path;

use lb_proto::Theme;

/// Built-in theme JSON, in display order (defaults first).
pub const BUILTIN_JSON: &[&str] = &[
    include_str!("../themes/ladybird-night.json"),
    include_str!("../themes/ladybird-day.json"),
    include_str!("../themes/tokyo-night.json"),
    include_str!("../themes/catppuccin-mocha.json"),
    include_str!("../themes/catppuccin-latte.json"),
    include_str!("../themes/gruvbox-dark.json"),
    include_str!("../themes/nord.json"),
    include_str!("../themes/dracula.json"),
    include_str!("../themes/solarized-dark.json"),
    include_str!("../themes/solarized-light.json"),
    include_str!("../themes/one-dark.json"),
    include_str!("../themes/rose-pine.json"),
];

pub const DEFAULT_DARK: &str = "Ladybird Night";
pub const DEFAULT_LIGHT: &str = "Ladybird Day";

/// The built-in themes. Tests check every entry parses, so nothing is skipped in practice.
pub fn builtin() -> Vec<Theme> {
    BUILTIN_JSON
        .iter()
        .filter_map(|j| serde_json::from_str(j).ok())
        .collect()
}

fn valid_hex(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Check a theme's shape (16 ANSI colours, all `#rrggbb`).
pub fn validate(t: &Theme) -> Result<(), String> {
    if t.name.trim().is_empty() {
        return Err("theme has no name".into());
    }
    if t.ansi.len() != 16 {
        return Err(format!(
            "theme \"{}\": ansi must have 16 colours, has {}",
            t.name,
            t.ansi.len()
        ));
    }
    let u = &t.ui;
    let all = [
        &t.background,
        &t.foreground,
        &t.cursor,
        &t.selection,
        &u.accent,
        &u.sidebar,
        &u.border,
        &u.muted,
        &u.working,
        &u.waiting,
        &u.done,
        &u.failed,
    ];
    for c in all.into_iter().chain(t.ansi.iter()) {
        if !valid_hex(c) {
            return Err(format!(
                "theme \"{}\": bad colour \"{c}\" (want #rrggbb)",
                t.name
            ));
        }
    }
    Ok(())
}

/// User themes in `home/themes/*.json`, plus one error string per file that failed.
pub fn user_themes(home: &Path) -> (Vec<Theme>, Vec<String>) {
    let mut themes = Vec::new();
    let mut errors = Vec::new();
    let Ok(rd) = std::fs::read_dir(home.join("themes")) else {
        return (themes, errors);
    };
    let mut paths: Vec<_> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    for p in paths {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parsed = std::fs::read_to_string(&p)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Theme>(&s).map_err(|e| e.to_string()))
            .and_then(|t| validate(&t).map(|()| t));
        match parsed {
            Ok(t) => themes.push(t),
            Err(e) => errors.push(format!("themes/{name}: {e}")),
        }
    }
    (themes, errors)
}

/// Built-ins followed by user themes. A user theme with a built-in's name replaces it.
pub fn themes(home: &Path) -> Vec<Theme> {
    let mut all = builtin();
    for t in user_themes(home).0 {
        if let Some(slot) = all.iter_mut().find(|b| b.name == t.name) {
            *slot = t;
        } else {
            all.push(t);
        }
    }
    all
}

/// Find a theme by name (case-insensitive).
pub fn find(list: &[Theme], name: &str) -> Option<Theme> {
    list.iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_parse_and_validate() {
        assert_eq!(builtin().len(), BUILTIN_JSON.len());
        for j in BUILTIN_JSON {
            let t: Theme = serde_json::from_str(j).unwrap_or_else(|e| panic!("{e}: {j}"));
            validate(&t).unwrap_or_else(|e| panic!("{e}"));
        }
        let names: Vec<String> = builtin().into_iter().map(|t| t.name).collect();
        assert_eq!(names[0], DEFAULT_DARK);
        assert_eq!(names[1], DEFAULT_LIGHT);
        assert!(names.iter().any(|n| n == "Rosé Pine"));
    }

    #[test]
    fn user_theme_overrides_and_errors() {
        let dir = std::env::temp_dir().join(format!("lb-config-themes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap_or_else(|e| panic!("{e}"));
        let mut t: Theme = serde_json::from_str(BUILTIN_JSON[0]).unwrap_or_else(|e| panic!("{e}"));
        t.background = "#000000".into();
        let json = serde_json::to_string(&t).unwrap_or_default();
        std::fs::write(dir.join("themes/mine.json"), json).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(dir.join("themes/bad.json"), "{ nope").unwrap_or_else(|e| panic!("{e}"));
        let (_, errs) = user_themes(&dir);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].starts_with("themes/bad.json"));
        let all = themes(&dir);
        assert_eq!(all.len(), BUILTIN_JSON.len());
        assert_eq!(
            find(&all, "ladybird night").map(|t| t.background),
            Some("#000000".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
