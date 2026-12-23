//! Chrome localization: a compile-time string table per language, no framework.
//!
//! - Every user-visible chrome string has a key in [`K`]. `en.rs` and `ko.rs` map keys to text.
//! - The tables are folded into arrays by a `const fn` at compile time, and a missing or
//!   duplicated key is a compile error (see `build`), so a lookup is one array index.
//! - Placeholders are positional, `{0}` `{1}`, so a translation can reorder them.
//! - The current locale is per thread (the GUI draws on one thread), which also keeps parallel
//!   tests independent: a test that switches to Korean does not change any other test.
//!
//! Locale choice: setting `locale = "auto" | "en" | "ko"`. "auto" follows the macOS preferred
//! languages (AppleLanguages), then `LC_ALL` / `LC_MESSAGES` / `LANG`.

mod en;
mod ko;
#[cfg(any(target_os = "macos", test))]
mod menu;

#[cfg(target_os = "macos")]
pub use menu::menu;

use std::cell::Cell;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    En,
    Ko,
}

impl Locale {
    #[cfg(test)]
    pub const ALL: [Locale; 2] = [Locale::En, Locale::Ko];

    /// The language's own name, shown untranslated in the language switch.
    pub fn endonym(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::Ko => "한국어",
        }
    }

    /// Parses a language tag ("ko", "ko-KR", "ko_KR.UTF-8", "en-US"); None if unsupported.
    pub fn from_tag(tag: &str) -> Option<Locale> {
        let lang = tag
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match lang.as_str() {
            "ko" | "kor" => Some(Locale::Ko),
            "en" | "eng" => Some(Locale::En),
            // POSIX locales: plain English.
            "c" | "posix" => Some(Locale::En),
            _ => None,
        }
    }
}

macro_rules! keys {
    ($($k:ident),* $(,)?) => {
        /// A chrome string key.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum K { $($k),* }
        impl K {
            pub const ALL: &'static [K] = &[$(K::$k),*];
            pub const COUNT: usize = Self::ALL.len();
            #[cfg(test)] // diagnostics
            pub fn name(self) -> &'static str {
                match self { $(K::$k => stringify!($k)),* }
            }
        }
    };
}

keys! {
    // Palette: built-in actions.
    ActSplitRight, ActSplitDown, ActSplitLeft, ActSplitUp, ActClosePane, ActZoomPane,
    ActFocusLeft, ActFocusRight, ActFocusUp, ActFocusDown,
    ActResizeLeft, ActResizeRight, ActResizeUp, ActResizeDown,
    ActForkPane, ActRestartPane, ActNewTab, ActCloseTab, ActNextTab, ActPrevTab,
    ActNewSession, ActGoToSession, ActFind, ActPrevCommand, ActNextCommand, ActCopyOutput,
    ActOpenLink, ActCopyContext, ActSendContext, ActCopy, ActPaste, ActClear, ActActivity,
    ActToggleSidebar, ActSettings, ActFontBigger, ActFontSmaller, ActFontReset, ActExitMode,
    ActReloadConfig,
    // Finder (palette, picker, prompts, context).
    EnterMode, ThemeItem, TabsOne, TabsMany, CtxLastOutput, CtxCwd, CtxSelection,
    PalettePlaceholder, PickerPlaceholder, Filter, SendToPane, SendContext, PaneField,
    NoMatches, Recent,
    // Activity.
    Activity, MarkAllRead, NoActivity, AgoNow, AgoMinutes, AgoHours, AgoDays,
    NeedsYouSuffix, FailedSuffix, Disconnected, RequestFailed, UploadFailed,
    // Paste dialog.
    PasteTitle, PasteBody, Bytes, Cancel, Paste,
    // Search field.
    Find, InvalidRegex, NoResults, MatchCase,
    // Settings.
    Settings, Theme, Dark, Light, ThemeClickHint, FontSize, TerminalFont, Options,
    OptFollowSystem, OptLigatures, OptStatusBar, Language, LanguageAuto, Servers, Remove, Add,
    ServerName, ServerToken, ErrRequired, ErrScheme, ErrFingerprint, FingerprintPlaceholder,
    PinMismatch, PinForgetHint,
    // Sidebar.
    NeedsYou, Working, Done, Sessions, Connecting, Offline,
    // Tab bar.
    TabName, NewTab, CloseTab,
    // Toast.
    ConfigError, ConfigReloaded,
    // Status words (accessibility descriptions).
    StIdle, StWorking, StWaiting, StDone, StFailed,
    // Accessibility.
    AxTabs, AxPanes, AxTerminal, AxPaneLabel, AxCommandPalette, AxSessionPicker, AxPrompt,
    AxResults, AxStatus, AxAnnWaiting, AxAnnFailed, AxAnnDone, AxAnnMany, AxSearch,
    AxOn, AxOff, AxSidebar,
    // Agent overview and command history (sidebar, palette).
    Agents, ActHistory, AxHistory, HistoryLoading, HistoryEmpty, HistoryPlaceholder, HistoryOldServer,
    // Copy mode and quick select (term/copymode.rs, term/hints.rs).
    ActCopyMode, ActQuickSelect, CmCopy, CmVisual, CmVisualLine, CmVisualBlock, CmNotFound,
    CmNoPrompts, HintsCopy, HintsOpen, AxAnnCopyMode, AxAnnCopyModeEmacs, AxAnnCopyModeOff,
    AxAnnCopied, AxAnnHints, AxAnnHintsNone, AxAnnHintsOff, LocalMac, LocalComputer,
    // Command blocks (term/blocks_ui.rs, app/blocks.rs).
    ActBlockMenu, ActSelectBlock, ActCopyCommand, ActCopyBlock, ActCopyLastOutput, ActRerun,
    ActPager, ActSearchBlock, ActFoldBlock, ActUnfoldAll, ActSendBlock, BlockUntitled, BlockFold,
    BlockUnfold, SendToAgent, NoAgents, SendConfirm, Send, BlockNone, BlockCantFold, BlockExit,
    BlockRunning, BlockDone, DurS, DurMinS, DurHMin, BlockHidden, BlockHiddenOne, AxBlocks,
    FindInBlock,
    // Agent worktree review (review/).
    ActReview, RvTitle, RvLoading, RvNone, RvNoChanges, RvFiles, RvHunks, RvApprove, RvRequest,
    RvDiscard, RvUnified, RvSplit, RvConfirm, RvConfirmMerge, RvConfirmMergeBody, RvConfirmCommit,
    RvConfirmDiscard, RvConfirmDiscardBody, RvConfirmSend, RvComposeTitle, RvComposePlaceholder,
    RvComposeHint, RvNoPane, RvBinary, RvNoText, RvMoreLines, RvCutLines, RvTruncated, RvMerged,
    RvDiscarded, RvSent, RvFailed, RvKeys, RvUnsafePath, RvStats, RvAhead, RvDirty, RvWorking,
    RvAdded, RvDeleted, RvModified, RvRenamed, RvCopied, RvAxTitle, RvAxFile, RvAxHunk,
    // Runbooks (chrome/runbook.rs, app/runbook.rs).
    ActRunbook, RbPick, RbNone, RbRemote, RbPending, RbOk, RbFailed, RbSkipped, RbHint,
    RbFinished, AxRunbook,
    // Local model help (chrome/ai.rs, `ai.explain`).
    ActAiExplain, AiThinking, AiCopyCommand, AiClose, AiPasteHint, AiNoPane, AiPrivatePane,
    AiNoFailure, AiNoAnswer,
    // SSH domains (app/domains.rs).
    ActDomainTab, DmPick, DmNewHost, DmPlain, DmOther, DmOtherHint, DmBadHost, DmTrust, DmTrusted,
    DmMissing, DmInstall, DmInstalling,
    // SSH prompt overlay (chrome/ssh_prompt.rs, app/domains.rs).
    SshPassTitle, SshPassBody, SshPassHint, SshUnlock, SshSkipKey, SshUnknownTitle,
    SshChangedTitle, SshChangedBody, SshRecorded, SshOffered, SshRefuse, SshReplace,
    SshReplaceHint, SshReplaceGo, SshReplaced, SshRefused, SshNote,
    // Agent awareness (chrome/agents.rs, v0.6).
    ActAgents, AgNone, AgAsking, AtApproval, AtInput, AtBell, AtStalled, AtFailed, AtFinished,
    AtUnread, AgOverview, AxAgents,
}

/// Folds a `(key, text)` table into an array indexed by key. Runs at compile time: a key that
/// is missing, empty or listed twice stops the build.
const fn build(table: &[(K, &'static str)]) -> [&'static str; K::COUNT] {
    let mut out = [""; K::COUNT];
    let mut i = 0;
    while i < table.len() {
        let (k, s) = table[i];
        let idx = k as usize;
        assert!(out[idx].is_empty(), "i18n: key listed twice");
        assert!(!s.is_empty(), "i18n: empty string");
        out[idx] = s;
        i += 1;
    }
    let mut j = 0;
    while j < K::COUNT {
        assert!(!out[j].is_empty(), "i18n: key missing from a table");
        j += 1;
    }
    out
}

static EN: [&str; K::COUNT] = build(en::TABLE);
static KO: [&str; K::COUNT] = build(ko::TABLE);

thread_local! {
    static CURRENT: Cell<Locale> = const { Cell::new(Locale::En) };
}

/// The locale used by [`t`] on this thread.
pub fn current() -> Locale {
    CURRENT.with(Cell::get)
}

/// Switches this thread's locale. Returns true when it changed.
pub fn set(l: Locale) -> bool {
    CURRENT.with(|c| c.replace(l) != l)
}

/// Text for `k` in `l`.
pub fn text(l: Locale, k: K) -> &'static str {
    match l {
        Locale::En => EN[k as usize],
        Locale::Ko => KO[k as usize],
    }
}

/// Text for `k` in the current locale.
pub fn t(k: K) -> &'static str {
    text(current(), k)
}

/// `k` with `{0}`, `{1}`... replaced by `args`, appended to `out`.
pub fn fmt_into(out: &mut String, k: K, args: &[&str]) {
    let s = t(k);
    let b = s.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] == b'{' && i + 2 < b.len() && b[i + 1].is_ascii_digit() && b[i + 2] == b'}' {
            out.push_str(&s[start..i]);
            if let Some(a) = args.get(usize::from(b[i + 1] - b'0')) {
                out.push_str(a);
            }
            i += 3;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[start..]);
}

/// `k` with placeholders filled (allocates; for strings built once, not per frame).
pub fn f(k: K, args: &[&str]) -> String {
    let mut s = String::with_capacity(t(k).len() + 16);
    fmt_into(&mut s, k, args);
    s
}

/// The palette title for a built-in action, by action name.
pub fn action(name: &str) -> Option<&'static str> {
    use K::*;
    let k = match name {
        "split.right" => ActSplitRight,
        "split.below" => ActSplitDown,
        "split.left" => ActSplitLeft,
        "split.above" => ActSplitUp,
        "pane.close" => ActClosePane,
        "pane.zoom" => ActZoomPane,
        "pane.focus.left" => ActFocusLeft,
        "pane.focus.right" => ActFocusRight,
        "pane.focus.up" => ActFocusUp,
        "pane.focus.down" => ActFocusDown,
        "pane.resize.left" => ActResizeLeft,
        "pane.resize.right" => ActResizeRight,
        "pane.resize.up" => ActResizeUp,
        "pane.resize.down" => ActResizeDown,
        "pane.fork" => ActForkPane,
        "pane.restart" => ActRestartPane,
        "tab.new" => ActNewTab,
        "tab.close" => ActCloseTab,
        "tab.next" => ActNextTab,
        "tab.prev" => ActPrevTab,
        "session.new" => ActNewSession,
        "session.picker" => ActGoToSession,
        "search.open" => ActFind,
        "block.prev" => ActPrevCommand,
        "block.next" => ActNextCommand,
        "block.copy_output" => ActCopyOutput,
        "hints.open" => ActOpenLink,
        "context.copy" => ActCopyContext,
        "context.send" => ActSendContext,
        "copy" => ActCopy,
        "paste" => ActPaste,
        "clear" => ActClear,
        "activity.toggle" => ActActivity,
        "agents.overview" => ActAgents,
        "sidebar.toggle" => ActToggleSidebar,
        "settings.open" => ActSettings,
        "font.bigger" => ActFontBigger,
        "font.smaller" => ActFontSmaller,
        "font.reset" => ActFontReset,
        "mode.exit" => ActExitMode,
        "config.reload" => ActReloadConfig,
        "history.open" => ActHistory,
        "review.open" => ActReview,
        "copy_mode.open" => ActCopyMode,
        "hints.select" => ActQuickSelect,
        "block.menu" => ActBlockMenu,
        "block.select" => ActSelectBlock,
        "block.copy_command" => ActCopyCommand,
        "block.copy_block" => ActCopyBlock,
        "block.copy_last_output" => ActCopyLastOutput,
        "block.rerun" => ActRerun,
        "block.pager" => ActPager,
        "block.search" => ActSearchBlock,
        "block.fold" => ActFoldBlock,
        "block.unfold_all" => ActUnfoldAll,
        "block.send" => ActSendBlock,
        "runbook.open" => ActRunbook,
        "domain.pick" => ActDomainTab,
        "ai.explain" => ActAiExplain,
        _ => return None,
    };
    Some(t(k))
}

/// Status word ("waiting", "대기 중") for a pane status.
pub fn status(s: lb_proto::model::StatusState) -> &'static str {
    use lb_proto::model::StatusState::*;
    t(match s {
        Idle => K::StIdle,
        Working => K::StWorking,
        Waiting => K::StWaiting,
        Done => K::StDone,
        Failed => K::StFailed,
    })
}

/// Resolves the `locale` setting. "auto", a missing value or anything unknown follows the
/// system; an explicit "en" / "ko" (or any tag of those languages) wins.
pub fn resolve(setting: Option<&str>) -> Locale {
    match setting.map(str::trim) {
        Some(s) if !s.is_empty() && !s.eq_ignore_ascii_case("auto") => {
            Locale::from_tag(s).unwrap_or_else(system)
        }
        _ => system(),
    }
}

/// The system locale (computed once per process).
pub fn system() -> Locale {
    static SYS: OnceLock<Locale> = OnceLock::new();
    *SYS.get_or_init(|| {
        let preferred = preferred_languages();
        let env: Vec<String> = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .collect();
        pick_system(&preferred, &env)
    })
}

/// First supported language among the OS preferred languages, then the POSIX locale
/// variables (in priority order, empty ones skipped). English if none match.
pub fn pick_system(preferred: &[String], env: &[String]) -> Locale {
    preferred
        .iter()
        .find_map(|t| Locale::from_tag(t))
        .or_else(|| {
            env.iter()
                .filter(|v| !v.is_empty())
                .find_map(|v| Locale::from_tag(v))
        })
        .unwrap_or(Locale::En)
}

#[cfg(target_os = "macos")]
fn preferred_languages() -> Vec<String> {
    // NSLocale.preferredLanguages lives in Foundation; reading the user default directly
    // keeps the dependency surface to what objc2-foundation already enables.
    use objc2_foundation::{NSString, NSUserDefaults};
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleLanguages");
    let Some(arr) = defaults.stringArrayForKey(&key) else {
        return Vec::new();
    };
    arr.iter().map(|s| s.to_string()).collect()
}

#[cfg(not(target_os = "macos"))]
fn preferred_languages() -> Vec<String> {
    // GNU gettext's LANGUAGE is a colon-separated priority list.
    std::env::var("LANGUAGE")
        .map(|v| v.split(':').map(str::to_owned).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod fit_tests;
#[cfg(test)]
mod tests;
