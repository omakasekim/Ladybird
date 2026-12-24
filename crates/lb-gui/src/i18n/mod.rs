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
    ActMoveLeft, ActMoveRight, ActMoveUp, ActMoveDown, ActNextAgent, NoAgentWaits,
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
    NeedsYouSuffix, FailedSuffix, Disconnected, RequestFailed, ServerOlder, ServerOlderBody, ServerNewer, ServerNewerBody, UploadFailed,
    // Paste dialog.
    PasteTitle, PasteBody, Bytes, Cancel, Paste,
    // Search field.
    Find, InvalidRegex, NoResults,
    // Find in all panes.
    ActFindAll, FindAllShort, FindAllHint, FindAllCount, FindAllOne, FindAllNewest, FindAllOld, FindAllFailed,
    // Settings.
    Settings, Theme, FontSize,
    OptFollowSystem, OptLigatures, OptStatusBar, Language, LanguageAuto, Servers, Remove, Add,
    ServerName, ServerToken, ErrRequired, ErrScheme, ErrFingerprint, FingerprintPlaceholder,
    PinMismatch, PinForgetHint,
    // Sidebar.
    NeedsYou, Working, Done, Sessions, Connecting, Offline, Reconnecting, NotAnswering,
    // Tab bar.
    TabName,
    // Toast.
    ConfigError, ConfigReloaded,
    // Status words (accessibility descriptions).
    StIdle, StWorking, StWaiting, StDone, StFailed,
    // Accessibility.
    AxTabs, AxPanes, AxPaneLabel, AxCommandPalette, AxSessionPicker, AxPrompt,
    AxResults, AxAnnWaiting, AxAnnFailed, AxAnnDone, AxAnnMany,
    AxSidebar,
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
    RvDiscarded, RvSent, RvFailed, RvKeys, RvUnsafePath, RvOn, RvThere, RvTooOld, RvStats, RvAhead, RvDirty, RvWorking,
    RvAdded, RvDeleted, RvModified, RvRenamed, RvCopied, RvAxTitle, RvAxFile, RvAxHunk,
    RvHidden, RvContext, RvContextBig, RvContextGone, RvExpand, RvAxLines, RvAxAdd, RvAxDel, RvAxCtx,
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
    // Settings panel (chrome/settings.rs): sections, controls, messages.
    SecAppearance, SecText, SecTerminal, SecCopy, SecAgents, SecHistory, SecAi, SetSearch,
    SetNoMatch, SetReset, SetEditFile, SetOpenFile, SetBroken, SetWarnings, SetOffline,
    SetNotSaved, SetRemoveServer, SetAddServer, ValOn, ValOff, ValFailed, ValAll, ValAlways,
    ValFocused, HkPath, HkHash, HkNumber, PhShell, PhOpenWith, PhWeight, PhAddFont, PhAddFeature,
    PhAddText, PhAddRegex, PhPatName, PhPatRegex, PhPatOpen, ErrRange, ErrWhole, ErrEmpty,
    ErrRegex, ErrQuote, ErrFont, ErrOpenUrl, ErrPatFields,
    // One label and one line of explanation per option (chrome/settings/rows.rs).
    HintTheme, HintFollowSystem, SetThemeLight, HintThemeLight, SetThemeDark, HintThemeDark,
    HintLocale, HintStatusBar, SetReduceMotion, HintReduceMotion, SetContrast, HintContrast,
    SetFont, HintFont, HintFontSize, SetFallback, HintFallback, HintLigatures, SetFeatures,
    HintFeatures, SetWeight, HintWeight, SetLineHeight, HintLineHeight, SetPadding, HintPadding,
    SetBoldBright, HintBoldBright, SetBidi, HintBidi, SetShell, HintShell, SetShellInt,
    HintShellInt, SetScrollback, HintScrollback, SetBlink, HintBlink, SetSmooth, HintSmooth,
    SetSmoothScroll, HintSmoothScroll,
    SetOptionAlt, HintOptionAlt, SetConfirmClose, HintConfirmClose, SetUndoClose, HintUndoClose,
    SetMarks, HintMarks, SetHeader, HintHeader, SetPredict, HintPredict, ValNever, SetImgMem, HintImgMem, SetImgAnim, HintImgAnim,
    SetCompress, HintCompress,
    SetCopySelect, HintCopySelect, SetCopyKeys, HintCopyKeys, SetPasteLimit, HintPasteLimit,
    SetOpenWith, HintOpenWith, SetHintKinds, HintHintKinds, SetHintPatterns, HintHintPatterns,
    SetNotify, HintNotify, SetInputAfter, HintInputAfter, SetStallAfter, HintStallAfter,
    SetAttnPatterns, HintAttnPatterns, SetHistOn, HintHistOn, SetHistPrivate, HintHistPrivate,
    SetHistOutput, HintHistOutput, SetHistSecrets, HintHistSecrets, SetHistExclude,
    HintHistExclude, SetHistDays, HintHistDays, SetHistMax, HintHistMax, SetAiOn, HintAiOn,
    SetAiEndpoint, HintAiEndpoint, SetAiModel, HintAiModel, SetAiApi, HintAiApi, SetAiContext,
    HintAiContext, SetAiTimeout, HintAiTimeout, SetAiRemote, HintAiRemote,
    // Undo, confirmations, notices (chrome/toast.rs, chrome/dialogs.rs).
    ActUndoClose, Undo, Closed, UndoGone, CloseAsk, CloseAskBody, Close, QuitAsk, QuitAskBody,
    Quit, PasteRefused, PasteRefusedBody,
    // Empty window and connection state (chrome/empty.rs, chrome/toast.rs).
    EmNoSessions, EmStarting, EmNoServer, EmRetrying, EmOpenLog, EmWelcome, EmTipPalette,
    EmTipSplit, EmTipSessions, EmTipKeep, Dismiss, ConnLost, ConnLostLocal, ConnLostLocalDo, ConnLostDo, ConnLostCert, RetryIn,
    UpTitle, UpProgress, UpDone, UpFailed, ServerOffline, HistoryUnavailable, AgoSuffix,
    ExitCode,
    // Palette: more actions and where a row comes from.
    ActQuit, ActEditConfig, ActCloseSession, ActRenameTab, ActRenameSession,
    PalSession, PalTab, PalPane, PalLayout, PalSetting, PalHost, PalHostOpen, PalLayoutOpen,
    // Layout picker (chrome/layouts.rs).
    ActLayouts, ActSaveLayout, LyPlaceholder, LyLoading, LyEmpty, LyOldServer, LyOldRename,
    PanesOne, PanesMany, LySaved, LyRunsOne, LyRuns, LyQuiet, LyPlain, LyThere, LyOpen, LyGo,
    LyOpenRun, LyNoRun, LyRename, LyDelete, LyDeleteAsk, LySave, LyReplace, LySaveTitle,
    LySaveHint, LyRenameTitle, LyName, LyBadName, LyTaken, LyTakenRename, LyInConfig,
    LySavedNote, LySavedRedacted, LyFailedPanes, LyMoreTabs, LyNoSession, LyShell,
    // First-run card, one more tip.
    EmTipSettings,
    // server.log action.
    EmNoLog,
    // Palette: a remote server row.
    PalServer,
    // Palette: the row that lists the keys.
    PalKeys,
    // Fleets (chrome/fleet.rs).
    ActFleet, FlTitle, FlNone, FlAttempts, FlDone, FlInto, FlQueued, FlStarting, FlChecking, FlTimedOut, FlStopped, FlInterrupted, FlRemoved, FlCheckPassed, FlCheckFailed, FlCheckTimedOut, FlCheckStopped, FlCommitsOne, FlCommits, FlFilesOne, FlFiles, FlUncommitted, FlNoChanges, FlMerged, FlTaken, FlShared, FlMore, FlGo, FlMerge, FlMergeYes, FlStop, FlClean, FlPrev, FlNext, FlStopAsk, FlStopBody, FlCleanAsk, FlCleanBody, FlCleanYes, FlForceAsk, FlForceBody, FlForceYes, FlLost, FlRecover, FlMergedNote, FlNothing, FlConflict, FlCleaned, FlPick, FlPickTitle, FlPickHint, FlPicked, FlUnlisted, FlPickAll, FlPickNone, FlBack, FlTake, FlAlso, FlAlsoMany, FlHas, FlTakeAskOne, FlTakeAsk, FlTookOne, FlTook, FlLeaveAsk, FlLeaveBody, FlLeaveYes, FlLeft, FlLeftTitle, FlOnMachine,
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

/// A Korean particle written as a pair after a placeholder ("{0}을(를)") depends on how the
/// word before it ends. Returns the length of the pair and the form to use; a word in another
/// script keeps the pair, as Korean interfaces do.
fn particle(word: &str, rest: &str) -> Option<(usize, &'static str)> {
    /// (as written, after a final consonant, after a vowel)
    const PAIRS: [(&str, &str, &str); 5] = [
        ("을(를)", "을", "를"),
        ("이(가)", "이", "가"),
        ("은(는)", "은", "는"),
        ("과(와)", "과", "와"),
        ("(으)로", "으로", "로"),
    ];
    const RIEUL: u32 = 8;
    let (pair, closed, open) = PAIRS.into_iter().find(|(p, ..)| rest.starts_with(p))?;
    let c = word.chars().next_back()?;
    // The final consonant of the last syllable (0: none), digits as they are read.
    let last = match c {
        '\u{AC00}'..='\u{D7A3}' => (c as u32 - 0xAC00) % 28,
        '1' | '7' | '8' => RIEUL,
        '0' | '3' | '6' => 1,
        '2' | '4' | '5' | '9' => 0,
        _ => return None,
    };
    let to = pair == "(으)로";
    let form = if last == 0 || (to && last == RIEUL) {
        open
    } else {
        closed
    };
    Some((pair.len(), form))
}

/// `k` with `{0}`, `{1}`... replaced by `args`, appended to `out`. "[one|many]" after a placeholder
/// says which words go with its count.
pub fn fmt_into(out: &mut String, k: K, args: &[&str]) {
    let s = t(k);
    let b = s.as_bytes();
    let mut i = 0;
    let mut start = 0;
    let mut one = false;
    while i < b.len() {
        if b[i] == b'['
            && let Some((a, rest)) = s[i + 1..].split_once('|')
            && let Some((z, _)) = rest.split_once(']')
        {
            // "[file is|files are]" after a count.
            out.push_str(&s[start..i]);
            out.push_str(if one { a } else { z });
            i += a.len() + z.len() + 3;
            start = i;
        } else if b[i] == b'{' && i + 2 < b.len() && b[i + 1].is_ascii_digit() && b[i + 2] == b'}' {
            out.push_str(&s[start..i]);
            i += 3;
            if let Some(a) = args.get(usize::from(b[i - 2] - b'0')) {
                out.push_str(a);
                one = *a == "1";
                if let Some((pair, p)) = particle(a, &s[i..]) {
                    out.push_str(p);
                    i += pair;
                }
            }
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
        "tab.rename" => ActRenameTab,
        "session.rename" => ActRenameSession,
        "session.close" => ActCloseSession,
        "close.undo" => ActUndoClose,
        "layouts.open" => ActLayouts,
        "layouts.save" => ActSaveLayout,
        "config.edit" => ActEditConfig,
        "server.log" => EmOpenLog,
        "app.quit" => ActQuit,
        "session.new" => ActNewSession,
        "session.picker" => ActGoToSession,
        "search.open" => ActFind,
        "search.all" => ActFindAll,
        "pane.move.left" => ActMoveLeft,
        "pane.move.right" => ActMoveRight,
        "pane.move.up" => ActMoveUp,
        "pane.move.down" => ActMoveDown,
        "agents.next" => ActNextAgent,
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
        "fleet.open" => ActFleet,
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
