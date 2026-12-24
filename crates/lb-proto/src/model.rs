//! The server's model as clients see it.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub tabs: Vec<Tab>,
    pub active_tab: Option<String>,
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tab {
    pub id: String,
    pub title: String,
    pub layout: Node,
    pub active_pane: Option<String>,
    pub zoomed: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    /// Children side by side, left to right.
    Row,
    /// Children stacked, top to bottom.
    Column,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Node {
    Pane {
        pane: String,
    },
    Split {
        split: SplitDir,
        ratios: Vec<f32>,
        children: Vec<Node>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Right,
    Left,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum StatusState {
    Idle,
    Working,
    Waiting,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StatusSource {
    Protocol,
    Heuristic,
    Exit,
}

/// Reason of a `done` that only means that an agent resumed after a server restart has drawn its
/// screen. Nobody told it to go on yet.
pub const RESTORED: &str = "resumed after a restart";

/// Reason of a `waiting`: the agent was started again and shows its conversations, because which one
/// belongs in this pane is not known (docs/sessions.md, "Agents and their conversations").
pub const WHICH: &str = "which conversation?";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Status {
    pub state: StatusState,
    pub reason: Option<String>,
    pub since: u64,
    pub source: StatusSource,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    Gemini,
    Aider,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Pane {
    pub id: String,
    pub label: Option<String>,
    pub title: String,
    pub cwd: String,
    pub command: Vec<String>,
    pub pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    pub status: Status,
    pub agent: Option<Agent>,
    pub exit_code: Option<i32>,
    pub resume: Option<Vec<String>>,
    pub created_at: u64,
    /// Read-only git metadata of the pane's cwd (Addendum 1). Absent when not in a repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitInfo>,
    /// Where this pane was forked from (session tree, v0.2). Absent for panes that were not forked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage: Option<Lineage>,
    /// What the pane wants from the user (v0.6, docs/attention.md). Absent when nothing.
    #[serde(default, skip_serializing_if = "Attention::is_empty")]
    pub attention: Attention,
}

/// Why a pane is waiting on the user (v0.6, docs/attention.md).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    /// An agent CLI asks for approval or an answer (screen patterns, OSC 7711 `waiting`,
    /// OSC 9/777 notifications).
    Approval,
    /// A running command shows an input prompt (`Password:`, `Continue? [y/N]`) and is quiet.
    Input,
    /// A running command (OSC 133 C without D) has printed nothing for `attention.stall_after`.
    Stalled,
    /// The program rang the bell.
    Bell,
    /// A shell sits idle at its prompt (OSC 133). Lowest priority: no badge on its own.
    Prompt,
}

impl Need {
    /// The user is asked something (everything but a quiet stall or an idle prompt).
    ///
    /// ```
    /// use lb_proto::model::Need;
    /// assert!(Need::Approval.asks() && Need::Input.asks() && Need::Bell.asks());
    /// assert!(!Need::Prompt.asks() && !Need::Stalled.asks());
    /// ```
    pub fn asks(self) -> bool {
        matches!(self, Need::Approval | Need::Input | Need::Bell)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Need::Approval => "approval",
            Need::Input => "input",
            Need::Stalled => "stalled",
            Need::Bell => "bell",
            Need::Prompt => "prompt",
        }
    }
}

/// Attention state of one pane (v0.6). Changes only on transitions (never per output chunk),
/// so it rides on `state.changed` and the `pane.attention` event without extra traffic.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attention {
    /// Why the pane waits on the user, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<Need>,
    /// Unix seconds when `need` was set (0 when none).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub since: u64,
    /// Output finished (the pane went quiet, a command ended) that nobody has looked at:
    /// cleared by `attention.ack` or input to the pane.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unread: bool,
    /// A bell rang since the last ack or input.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bell: bool,
    /// The last command (OSC 133 D) or the process finished with this exit code, not acked
    /// yet. Cleared by `attention.ack` and when the next command starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<i32>,
}

impl Attention {
    /// ```
    /// assert!(lb_proto::model::Attention::default().is_empty());
    /// ```
    pub fn is_empty(&self) -> bool {
        *self == Attention::default()
    }
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// A pane's place in the session tree: the pane it was forked from and the fork point.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Lineage {
    /// Parent pane id (`p3`). It may be closed by now; on another server when `origin` is set.
    pub parent: String,
    /// The parent's last finished command block at the fork (OSC 133), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<u64>,
    /// Branch name given at the fork (not necessarily unique, unlike pane labels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Hostname of the parent's server when the parent lives on another server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub forked_at: u64,
    /// Git worktree the pane was started in (`lb agent spawn --worktree`, plan tasks). A pane
    /// with a worktree may have an empty `parent` (spawned from outside any pane).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
}

/// A git worktree created for one pane (v0.3, orchestrate).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct WorktreeRef {
    /// Worktree name (directory name under the worktrees root).
    pub name: String,
    /// Absolute worktree directory.
    pub path: String,
    /// Branch created for it.
    pub branch: String,
    /// Main repository (top level of the checkout it was created from).
    pub repo: String,
    /// Commit (or ref) the branch started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct GitInfo {
    /// Repository directory name.
    pub repo: String,
    /// None when HEAD is detached.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
}

/// One OSC 133 command block. Line numbers are absolute in scrollback space.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Block {
    pub id: u64,
    pub prompt_line: i64,
    pub cmd_line: i64,
    pub output_start: i64,
    #[serde(default)]
    pub output_end: Option<i64>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub command: Option<String>,
    /// Wall clock (Unix ms) when the command started / finished, as the server saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

/// "p17" -> 17
///
/// ```
/// assert_eq!(lb_proto::model::pane_number("p17"), Some(17));
/// assert_eq!(lb_proto::model::pane_number("17"), None);
/// assert_eq!(lb_proto::model::pane_number("t1"), None);
/// ```
pub fn pane_number(id: &str) -> Option<u32> {
    id.strip_prefix('p')?.parse().ok()
}
