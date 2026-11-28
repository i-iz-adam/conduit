use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Hard cap for the JSON stored per card; anything bigger is a bug in a `card()` implementation.
pub const MAX_CARD_DATA_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    Running,
    Ready,
    Error,
}

impl CardStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CardStatus::Running => "running",
            CardStatus::Ready => "ready",
            CardStatus::Error => "error",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "running" => CardStatus::Running,
            "error" => CardStatus::Error,
            _ => CardStatus::Ready,
        }
    }
}

/// Who created the card: a tool call, or the person (a card they added or linked by hand).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardOrigin {
    Tool,
    User,
}

impl CardOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            CardOrigin::Tool => "tool",
            CardOrigin::User => "user",
        }
    }
    pub fn parse(s: &str) -> Self {
        if s == "user" { CardOrigin::User } else { CardOrigin::Tool }
    }
}

/// A value a card makes available to later tool calls. If a later call passes the same string as an argument,
/// the engine draws an edge from this card to the new one. `pointer` is a JSON pointer into `Card::data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Export {
    pub pointer: String,
    pub value: String,
}

/// Copies `from` (JSON pointer into the upstream card's data) into `to` (JSON pointer into the downstream
/// card's data) whenever the upstream value changes. Edges without bindings only flag the downstream card stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: String,
    pub session_id: String,
    pub workspace_id: Option<String>,
    /// Registry key on both sides, e.g. `calendar.event`, `code.diff`, `file.read`, `tool.generic`.
    pub kind: String,
    pub title: String,
    pub status: CardStatus,
    /// An upstream card changed and this one has not been refreshed or reviewed.
    pub stale: bool,
    /// Bumped on every change to `data`; the UI uses it to flash fields that were synced.
    pub rev: i64,
    /// A small linked source node (a read-only utility call that only exists because another tool consumed it).
    pub compact: bool,
    pub origin: CardOrigin,
    pub call_id: Option<String>,
    pub run_id: Option<String>,
    /// Connector instance that produced the card (Slice 5+); the UI renders the coloured instance pill from it.
    pub instance_id: Option<String>,
    /// Convention: `data.args` holds the editable inputs of the tool call; every other key is output.
    pub data: Value,
    #[serde(skip)]
    pub exports: Vec<Export>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEdge {
    /// Always `"{from}>{to}"`, so UI keys are stable and duplicates are impossible.
    pub id: String,
    pub session_id: String,
    pub from: String,
    pub to: String,
    pub relation: String,
    pub bindings: Vec<Binding>,
    pub created_at: i64,
}

pub fn edge_id(from: &str, to: &str) -> String {
    format!("{from}>{to}")
}

/// When the card for a tool call is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMode {
    /// No card (default; existing tools are unchanged).
    Never,
    /// Read-only utility: stays a compact line in the Conductor, and becomes a small linked source node on the
    /// Workbench only if a later tool call consumes its output.
    OnConsume,
    /// Stateful tool: always gets a Workbench card (diff, draft, PR, ...).
    Always,
}

/// What a tool returns from `Tool::card`. The engine adds ids, edges, persistence and events.
#[derive(Debug, Clone, Default)]
pub struct CardDraft {
    pub kind: String,
    pub title: String,
    pub data: Value,
    /// Values later calls may consume (see `Export`).
    pub exports: Vec<Export>,
    /// JSON pointers *inside the tool arguments* (for example `/start`) that stay live-bound to the upstream card
    /// that supplied the value: editing the upstream field rewrites `data.args<pointer>` here.
    pub live_args: Vec<String>,
    /// Extra upstream card ids declared explicitly (for example a PR card depends on its issue card).
    pub depends_on: Vec<String>,
    pub instance_id: Option<String>,
}

/// Everything `Tool::card` may look at.
pub struct CardInput<'a> {
    pub name: &'a str,
    pub args: &'a Value,
    pub summary: &'a str,
    pub detail: &'a Value,
    pub output: &'a str,
    pub ok: bool,
}

fn cap(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}\n[truncated]")
}

/// Tool arguments for display and live binding: long strings (file contents, diffs) are replaced by a marker so a
/// card never stores a second copy of a file.
pub fn trim_args(v: &Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > 400 => Value::String(format!("[{} characters]", s.chars().count())),
        Value::Array(a) => Value::Array(a.iter().map(trim_args).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), trim_args(v))).collect()),
        other => other.clone(),
    }
}

/// The card every tool gets for free when it only sets `card_mode`.
pub fn generic_draft(i: &CardInput<'_>) -> CardDraft {
    let mut data = json!({ "tool": i.name, "args": trim_args(i.args), "output": cap(i.output, 4000) });
    if !i.summary.is_empty() {
        data["summary"] = json!(i.summary);
    }
    if !i.detail.is_null() {
        data["preview"] = i.detail.clone();
    }
    let out = i.output.trim();
    let exports = if !out.is_empty() && out.chars().count() <= 200 { vec![Export { pointer: "/output".into(), value: out.to_string() }] } else { vec![] };
    let title = if i.summary.is_empty() { i.name.to_string() } else { format!("{} · {}", i.name, cap(i.summary, 60)) };
    CardDraft { kind: "tool.generic".into(), title, data, exports, ..Default::default() }
}
