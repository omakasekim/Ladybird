//! The settings catalogue: which section every option sits in, its label and its one line of
//! explanation. The options themselves (keys, kinds, ranges) come from
//! `lb_common::settings::OPTIONS`; a test keeps the two lists equal.

use crate::i18n::{self, K, Locale};
use lb_common::settings::{Kind, Opt};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Section {
    #[default]
    Appearance,
    Text,
    Terminal,
    Clipboard,
    Agents,
    History,
    Ai,
    Servers,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::Appearance,
        Section::Text,
        Section::Terminal,
        Section::Clipboard,
        Section::Agents,
        Section::History,
        Section::Ai,
        Section::Servers,
    ];

    pub fn title(self) -> K {
        match self {
            Section::Appearance => K::SecAppearance,
            Section::Text => K::SecText,
            Section::Terminal => K::SecTerminal,
            Section::Clipboard => K::SecCopy,
            Section::Agents => K::SecAgents,
            Section::History => K::SecHistory,
            Section::Ai => K::SecAi,
            Section::Servers => K::Servers,
        }
    }
}

/// One option as the panel shows it.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub key: &'static str,
    pub section: Section,
    pub label: K,
    pub hint: K,
}

const fn row(key: &'static str, section: Section, label: K, hint: K) -> Row {
    Row {
        key,
        section,
        label,
        hint,
    }
}

use Section::{Agents, Ai, Appearance, Clipboard, History, Terminal, Text};

/// Every option, in display order.
#[rustfmt::skip]
pub static ROWS: &[Row] = &[
    row("theme", Appearance, K::Theme, K::HintTheme),
    row("follow_system_appearance", Appearance, K::OptFollowSystem, K::HintFollowSystem),
    row("theme_light", Appearance, K::SetThemeLight, K::HintThemeLight),
    row("theme_dark", Appearance, K::SetThemeDark, K::HintThemeDark),
    row("locale", Appearance, K::Language, K::HintLocale),
    row("status_bar", Appearance, K::OptStatusBar, K::HintStatusBar),
    row("reduce_motion", Appearance, K::SetReduceMotion, K::HintReduceMotion),
    row("increase_contrast", Appearance, K::SetContrast, K::HintContrast),
    row("font.family", Text, K::SetFont, K::HintFont),
    row("font.size", Text, K::FontSize, K::HintFontSize),
    row("font.fallback", Text, K::SetFallback, K::HintFallback),
    row("font.ligatures", Text, K::OptLigatures, K::HintLigatures),
    row("font.features", Text, K::SetFeatures, K::HintFeatures),
    row("font.weight", Text, K::SetWeight, K::HintWeight),
    row("line_height", Text, K::SetLineHeight, K::HintLineHeight),
    row("padding", Text, K::SetPadding, K::HintPadding),
    row("bold_is_bright", Text, K::SetBoldBright, K::HintBoldBright),
    row("text.bidi", Text, K::SetBidi, K::HintBidi),
    row("shell", Terminal, K::SetShell, K::HintShell),
    row("shell_integration", Terminal, K::SetShellInt, K::HintShellInt),
    row("scrollback_lines", Terminal, K::SetScrollback, K::HintScrollback),
    row("cursor_blink", Terminal, K::SetBlink, K::HintBlink),
    row("cursor_smooth", Terminal, K::SetSmooth, K::HintSmooth),
    row(
        "smooth_scroll",
        Terminal,
        K::SetSmoothScroll,
        K::HintSmoothScroll,
    ),
    row("option_as_alt", Terminal, K::SetOptionAlt, K::HintOptionAlt),
    row("confirm_close_running", Terminal, K::SetConfirmClose, K::HintConfirmClose),
    row("undo_close_s", Terminal, K::SetUndoClose, K::HintUndoClose),
    row("block_marks", Terminal, K::SetMarks, K::HintMarks),
    row("block_header", Terminal, K::SetHeader, K::HintHeader),
    row("predictive_echo", Terminal, K::SetPredict, K::HintPredict),
    row("graphics.max_mb", Terminal, K::SetImgMem, K::HintImgMem),
    row("graphics.animation", Terminal, K::SetImgAnim, K::HintImgAnim),
    row("scrollback_compress", Terminal, K::SetCompress, K::HintCompress),
    row("copy_on_select", Clipboard, K::SetCopySelect, K::HintCopySelect),
    row("copy_mode_keys", Clipboard, K::SetCopyKeys, K::HintCopyKeys),
    row("paste_confirm_bytes", Clipboard, K::SetPasteLimit, K::HintPasteLimit),
    row("open_handler", Clipboard, K::SetOpenWith, K::HintOpenWith),
    row("hint_kinds", Clipboard, K::SetHintKinds, K::HintHintKinds),
    row("hint_patterns", Clipboard, K::SetHintPatterns, K::HintHintPatterns),
    row("notifications", Agents, K::SetNotify, K::HintNotify),
    row("attention.input_after", Agents, K::SetInputAfter, K::HintInputAfter),
    row("attention.stall_after", Agents, K::SetStallAfter, K::HintStallAfter),
    row("attention.patterns", Agents, K::SetAttnPatterns, K::HintAttnPatterns),
    row("history.enabled", History, K::SetHistOn, K::HintHistOn),
    row("history.private", History, K::SetHistPrivate, K::HintHistPrivate),
    row("history.output_lines", History, K::SetHistOutput, K::HintHistOutput),
    row("history.default_excludes", History, K::SetHistSecrets, K::HintHistSecrets),
    row("history.exclude", History, K::SetHistExclude, K::HintHistExclude),
    row("history.retention_days", History, K::SetHistDays, K::HintHistDays),
    row("history.max_mb", History, K::SetHistMax, K::HintHistMax),
    row("ai.enabled", Ai, K::SetAiOn, K::HintAiOn),
    row("ai.endpoint", Ai, K::SetAiEndpoint, K::HintAiEndpoint),
    row("ai.model", Ai, K::SetAiModel, K::HintAiModel),
    row("ai.api", Ai, K::SetAiApi, K::HintAiApi),
    row("ai.max_context_lines", Ai, K::SetAiContext, K::HintAiContext),
    row("ai.timeout_s", Ai, K::SetAiTimeout, K::HintAiTimeout),
    row("ai.allow_remote", Ai, K::SetAiRemote, K::HintAiRemote),
];

pub fn find(key: &str) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.key == key)
}

/// What a choice or flag value is called ("auto" is "Automatic", "vi" stays "vi").
pub fn choice(key: &str, v: &'static str) -> &'static str {
    i18n::t(match (key, v) {
        ("locale", "en") => return Locale::En.endonym(),
        ("locale", "ko") => return Locale::Ko.endonym(),
        (_, "auto") => K::LanguageAuto,
        (_, "on" | "implicit") => K::ValOn,
        (_, "off") => K::ValOff,
        ("block_marks", "failed") => K::ValFailed,
        (_, "all") => K::ValAll,
        (_, "always") => K::ValAlways,
        (_, "never") => K::ValNever,
        (_, "focused") => K::ValFocused,
        ("hint_kinds", "path") => K::HkPath,
        ("hint_kinds", "hash") => K::HkHash,
        ("hint_kinds", "number") => K::HkNumber,
        // Names, the same in every language.
        ("hint_kinds", "url") => return "URL",
        ("hint_kinds", "uuid") => return "UUID",
        ("hint_kinds", "ip") => return "IP",
        ("copy_mode_keys", "emacs") => return "Emacs",
        ("ai.api", "ollama") => return "Ollama",
        ("ai.api", "openai") => return "OpenAI",
        _ => return v,
    })
}

/// Shown in an empty text field.
pub fn placeholder(o: &Opt, part: u8) -> &'static str {
    i18n::t(match (o.key, part) {
        ("shell", _) => K::PhShell,
        ("open_handler", _) => K::PhOpenWith,
        ("font.weight", _) => K::PhWeight,
        ("font.fallback", _) => K::PhAddFont,
        ("font.features", _) => K::PhAddFeature,
        ("attention.patterns", _) => K::PhAddText,
        ("history.exclude", _) => K::PhAddRegex,
        ("hint_patterns", 0) => K::PhPatName,
        ("hint_patterns", 1) => K::PhPatRegex,
        ("hint_patterns", _) => K::PhPatOpen,
        _ => return "",
    })
}

/// How many of the stored unit one displayed unit is (a paste limit is stored in bytes and
/// shown in MB).
pub fn unit(key: &str) -> f64 {
    if key == "paste_confirm_bytes" {
        1024.0 * 1024.0
    } else {
        1.0
    }
}

/// Whether the option belongs in its section right now. Options that do nothing in the current
/// state stay out of the way (they are still found by the search).
pub fn relevant(key: &str, get: &dyn Fn(&str) -> bool) -> bool {
    match key {
        "theme" => !get("follow_system_appearance"),
        "theme_light" | "theme_dark" => get("follow_system_appearance"),
        "history.enabled" | "ai.enabled" => true,
        k if k.starts_with("history.") => get("history.enabled"),
        k if k.starts_with("ai.") => get("ai.enabled"),
        _ => true,
    }
}

/// Options that exist on this system at all.
pub fn supported(key: &str) -> bool {
    key != "option_as_alt" || cfg!(target_os = "macos")
}

/// Does the row match a typed search? Every word must appear in the label, the explanation, the
/// section or the key, in the current language or in English.
pub fn matches(r: &Row, query: &str) -> bool {
    let mut hay = String::new();
    for l in [Locale::En, i18n::current()] {
        for k in [r.label, r.hint, r.section.title()] {
            hay.push_str(&i18n::text(l, k).to_lowercase());
            hay.push(' ');
        }
    }
    hay.push_str(r.key);
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// A number as the panel shows it: at most two decimals, none when whole.
pub fn fmt_num(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Why `v` cannot be the value of `o`, in the chrome's language.
pub fn problem(o: &Opt, v: &Value) -> Option<String> {
    let bad_regex = std::cell::RefCell::new(None);
    let regex = |re: &str| {
        lb_term::search::Search::new(re, Some(true))
            .map(|_| ())
            .inspect_err(|e| *bad_regex.borrow_mut() = Some(e.clone()))
    };
    let e = o.check(v, &regex).err()?;
    if let Some(re) = bad_regex.into_inner() {
        let first = re.lines().last().unwrap_or_default().trim();
        let first = first.strip_prefix("error: ").unwrap_or(first).to_owned();
        return Some(i18n::f(K::ErrRegex, &[&first]));
    }
    Some(match o.kind {
        Kind::Num { min, max, int, .. } => {
            let u = unit(o.key);
            if int && v.as_f64().is_some_and(|n| n.fract() != 0.0) {
                i18n::t(K::ErrWhole).to_owned()
            } else {
                i18n::f(K::ErrRange, &[&fmt_num(min / u), &fmt_num(max / u)])
            }
        }
        Kind::Text { .. } | Kind::Theme | Kind::Font | Kind::Argv => {
            i18n::t(K::ErrEmpty).to_owned()
        }
        Kind::Patterns if e.contains("URL") => i18n::t(K::ErrOpenUrl).to_owned(),
        Kind::Patterns => i18n::t(K::ErrPatFields).to_owned(),
        _ => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_common::settings::OPTIONS;
    use serde_json::json;

    #[test]
    fn every_option_has_a_row_in_the_same_order() {
        let rows: Vec<&str> = ROWS.iter().map(|r| r.key).collect();
        let opts: Vec<&str> = OPTIONS.iter().map(|o| o.key).collect();
        assert_eq!(rows, opts, "lb_common::settings::OPTIONS and ROWS differ");
        // Sections are contiguous and in rail order.
        let mut seen: Vec<Section> = ROWS.iter().map(|r| r.section).collect();
        seen.dedup();
        assert_eq!(seen, Section::ALL[..seen.len()]);
    }

    #[test]
    fn every_choice_is_named_in_both_languages() {
        for o in OPTIONS {
            if let Kind::Choice(all) | Kind::Flags(all) = o.kind {
                for v in all {
                    let prev = i18n::current();
                    i18n::set(Locale::En);
                    let en = choice(o.key, v);
                    i18n::set(Locale::Ko);
                    let ko = choice(o.key, v);
                    i18n::set(prev);
                    let name = [
                        "en", "ko", "vi", "emacs", "ollama", "openai", "url", "uuid", "ip",
                    ]
                    .contains(v);
                    assert!(name || en != *v, "{} {v} has no English label", o.key);
                    assert!(name || en != ko, "{} {v} has no Korean label", o.key);
                }
            }
        }
    }

    #[test]
    fn search_finds_by_label_explanation_and_key() {
        let hits = |q: &str| -> Vec<&str> {
            ROWS.iter()
                .filter(|r| matches(r, q))
                .map(|r| r.key)
                .collect()
        };
        let scrollback = ["scrollback_lines", "scrollback_compress"];
        assert_eq!(hits("scrollback"), scrollback);
        assert_eq!(hits("undo close"), ["undo_close_s"]);
        assert_eq!(hits("font.weight"), ["font.weight"]);
        assert!(hits("cursor").contains(&"cursor_blink"));
        assert!(hits("zzz").is_empty());
        i18n::set(Locale::Ko);
        assert_eq!(hits("스크롤백"), scrollback);
        assert_eq!(hits("scrollback"), scrollback, "English still works");
        i18n::set(Locale::En);
    }

    #[test]
    fn problems_read_well() {
        let p = |key: &str, v: Value| problem(lb_common::settings::find(key).unwrap(), &v);
        assert_eq!(p("font.size", json!(13)), None);
        assert_eq!(
            p("font.size", json!(400)).as_deref(),
            Some("Use a number from 4 to 96")
        );
        assert_eq!(
            p("scrollback_lines", json!(1.5)).as_deref(),
            Some("Use a whole number")
        );
        assert_eq!(
            p("ai.model", json!(" ")).as_deref(),
            Some("This cannot be empty")
        );
        let e = p("history.exclude", json!(["("])).unwrap();
        assert!(e.starts_with("Not a valid regular expression: "), "{e}");
        assert!(!e.contains('\n'), "{e}");
        assert_eq!(
            p(
                "hint_patterns",
                json!([{ "name": "a", "regex": "b", "open": "file:///etc" }])
            )
            .as_deref(),
            Some("The address must start with https://, http:// or mailto:")
        );
        assert_eq!(
            p("hint_patterns", json!([{ "name": "", "regex": "b" }])).as_deref(),
            Some("Enter a name and a regular expression")
        );
        assert_eq!(p("font.weight", Value::Null), None);
        assert_eq!(fmt_num(1.0), "1");
        assert_eq!(fmt_num(1.05), "1.05");
        assert_eq!(fmt_num(10_000.0), "10000");
    }
}
