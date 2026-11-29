//! The agent loop: LLM -> tool calls -> execute -> feed results back -> repeat, capped at 25 turns.
//! `Tool` is the extension point; Slice 3 plugs the scoped file / git / process tools into it and routes
//! every `ToolRisk::Write` call through validation, the policy tier, an approval card and the audit log.

pub mod approval;
pub mod card_tools;
pub mod exec_tools;
pub mod fs_tools;
pub mod git_tools;
pub mod github_tools;
pub mod index_tools;
pub mod issue_tools;
pub mod push_tools;
pub mod review_tools;
pub mod tools;

use crate::cards::{generic_draft, CardDraft, CardInput, CardMode, CardRun, CardScope};
use crate::router::select::{AutoMode, Needs};
use crate::router::types::*;
use approval::{ApprovalRequest, Approver, AuditSink, Decision, PolicySource, Tier, ToolCategory};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub const MAX_TURNS: usize = 25;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("{0}")]
    Llm(String),
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    /// Runs without asking (read-only).
    Read,
    /// Goes through the approval flow (writes, processes, git commits).
    Write,
}

/// The worktree an agent run is confined to. Present only for runs allowed to change things.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeCtx {
    pub id: String,
    pub branch: String,
    pub base_sha: String,
}

#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    pub workspace_id: Option<String>,
    /// Workspace root (read-only runs) or worktree root (runs that may write). Tools stay inside it.
    pub root: Option<PathBuf>,
    /// `Some` only when `root` is a Conduit worktree. Write, process and commit tools refuse without it,
    /// so nothing can ever modify the user's main working tree.
    pub worktree: Option<WorktreeCtx>,
    pub run_id: Option<String>,
}

/// What a Write tool tells the loop before it runs: a one-line summary for the audit log and the card,
/// plus structured detail (diff, argv, ...) for the card to render.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    pub summary: String,
    pub detail: Value,
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn risk(&self) -> ToolRisk {
        ToolRisk::Read
    }
    fn category(&self) -> ToolCategory {
        match self.risk() {
            ToolRisk::Read => ToolCategory::Read,
            ToolRisk::Write => ToolCategory::FileWrite,
        }
    }
    /// Validates the arguments and describes the action WITHOUT performing it. An error here is returned
    /// to the model directly; the person is never asked to approve something that cannot work.
    fn prepare(&self, _args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview::default())
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError>;

    /// Reactive Card Engine hook: when does a call of this tool become a Workbench card?
    /// `Never` (default) keeps the tool Conductor-only; `OnConsume` is for read-only utilities (they appear as a
    /// small source node only when a later call consumes their output); `Always` is for stateful tools.
    fn card_mode(&self) -> CardMode {
        CardMode::Never
    }
    /// Describes the card for one executed call. Only called when `card_mode()` is not `Never`. The default is a
    /// generic card (arguments + output); override it to pick a registry `kind`, `exports` and `live_args`.
    fn card(&self, input: &CardInput<'_>) -> CardDraft {
        generic_draft(input)
    }
}

#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self { Self::default() }
    pub fn register(&mut self, t: Arc<dyn Tool>) {
        self.tools.insert(t.spec().name, t);
    }
    pub fn specs(&self) -> Vec<ToolSpec> {
        let mut v: Vec<ToolSpec> = self.tools.values().map(|t| t.spec()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> { self.tools.get(name) }
    /// A copy without the named tools (a pipeline run must not be able to push or open pull requests on its own).
    pub fn without(&self, names: &[&str]) -> ToolRegistry {
        ToolRegistry { tools: self.tools.iter().filter(|(k, _)| !names.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect() }
    }
    pub fn is_empty(&self) -> bool { self.tools.is_empty() }
}

pub struct BackendReply {
    pub completion: Completion,
    /// "Account / Model" label for the UI.
    pub model: String,
    pub failovers: u32,
}

#[async_trait]
pub trait LlmBackend: Send + Sync {
    async fn complete(
        &self,
        mode: AutoMode,
        req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<BackendReply, AgentError>;

    /// Like `complete`, but honours a model the person chose by hand. Backends with only one model ignore the pin.
    async fn complete_pinned(
        &self,
        _pin: Option<&crate::router::Pin>,
        mode: AutoMode,
        req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<BackendReply, AgentError> {
        self.complete(mode, req, needs, on_delta).await
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStart { turn: usize, model: Option<String> },
    Delta { text: String },
    Model { model: String, failovers: u32 },
    ToolCall { id: String, name: String, arguments: Value },
    ToolResult { id: String, name: String, ok: bool, output: String },
    /// Approval state of a tool call: waiting | approved | denied | blocked.
    Approval { call_id: String, state: String },
    Done { turns: usize, stop: StopReason },
    Error { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Finished,
    TurnCap,
}

pub struct AgentConfig {
    pub mode: AutoMode,
    /// A model the person chose by hand; `None` = Auto.
    pub pin: Option<crate::router::Pin>,
    pub max_turns: usize,
    pub max_tokens: Option<u32>,
    /// Who answers approval cards. `None` means every Write tool call is refused (safe default).
    pub approver: Option<Arc<dyn Approver>>,
    /// Tier per tool category. `None` means Card for everything that is not a read.
    pub policy: Option<Arc<dyn PolicySource>>,
    pub audit: Option<Arc<dyn AuditSink>>,
    /// Where tool results become Workbench cards. `None` (tests, headless runs) means no cards.
    pub cards: Option<CardScope>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self { mode: AutoMode::Fast, pin: None, max_turns: MAX_TURNS, max_tokens: None, approver: None, policy: None, audit: None, cards: None }
    }
}

pub struct AgentOutcome {
    pub stop: StopReason,
    pub turns: usize,
    pub final_text: String,
    /// The full transcript including tool calls and results, for the next user turn.
    pub messages: Vec<ChatMessage>,
}

const TOOL_OUTPUT_CAP: usize = 20_000;

fn cap_output(s: String) -> String {
    if s.chars().count() <= TOOL_OUTPUT_CAP {
        return s;
    }
    let head: String = s.chars().take(TOOL_OUTPUT_CAP).collect();
    format!("{head}\n[output truncated at {TOOL_OUTPUT_CAP} characters]")
}


fn short_args(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 120 { format!("{}…", s.chars().take(120).collect::<String>()) } else { s }
}

/// One tool call: validate -> policy tier -> (approval card) -> execute, auditing every decision.
/// `(ok, output, preview)`; the preview is `Some` only when the tool really executed (not when it was denied,
/// blocked or rejected its arguments), because only executed calls can become cards.
pub(crate) type Executed = (bool, String, Option<Preview>);

pub(crate) async fn execute_call(t: &Arc<dyn Tool>, call: &ToolCall, cfg: &AgentConfig, ctx: &ToolContext, emit: &(dyn Fn(AgentEvent) + Send + Sync)) -> Executed {
    let name = call.name.as_str();
    let audit = |action: &str, status: &str| {
        if let Some(a) = &cfg.audit {
            a.record(ctx.workspace_id.as_deref(), &format!("agent:{name}"), action, status);
        }
    };
    let state = |s: &str| emit(AgentEvent::Approval { call_id: call.id.clone(), state: s.to_string() });

    let prep = match t.prepare(&call.arguments, ctx) {
        Ok(p) => p,
        Err(e) => {
            audit(&format!("{name}: {e}"), "DENIED");
            return (false, format!("error: {e}"), None);
        }
    };
    let action = if prep.summary.is_empty() { format!("{name} {}", short_args(&call.arguments)) } else { format!("{name}: {}", prep.summary) };
    let category = t.category();
    let tier = if t.risk() == ToolRisk::Read { Tier::Auto } else { cfg.policy.as_ref().map(|p| p.tier(category)).unwrap_or(Tier::Card) };

    match tier {
        Tier::Auto => audit(&action, "ALLOWED"),
        Tier::Deny => {
            audit(&action, "DENIED");
            state("blocked");
            return (false, "denied: this kind of action is set to Hard Deny in Settings > Security & Sandbox. Do not retry; tell the user what you wanted to do and why.".into(), None);
        }
        Tier::Card => {
            let Some(approver) = &cfg.approver else {
                audit(&action, "DENIED");
                state("blocked");
                return (false, "denied: approval is not available in this context, so write actions cannot run.".into(), None);
            };
            state("waiting");
            let req = ApprovalRequest {
                id: uuid::Uuid::new_v4().to_string(),
                run_id: ctx.run_id.clone(),
                tool: name.to_string(),
                category,
                summary: prep.summary.clone(),
                detail: prep.detail.clone(),
                workspace_id: ctx.workspace_id.clone(),
                root: ctx.root.as_ref().map(|r| crate::scope::display_path(r)),
                created_at: crate::db::now_secs(),
            };
            match approver.request(req).await {
                Decision::Approved => {
                    audit(&action, "APPROVED");
                    state("approved");
                }
                Decision::Denied(reason) => {
                    audit(&action, "DENIED");
                    state("denied");
                    let why = reason.map(|r| format!(" ({r})")).unwrap_or_default();
                    return (false, format!("denied by the user{why}. Do not retry the same action; ask what they would like instead."), None);
                }
            }
        }
    }
    match t.execute(call.arguments.clone(), ctx).await {
        Ok(o) => (true, o, Some(prep)),
        Err(e) => (false, format!("error: {e}"), Some(prep)),
    }
}

pub async fn run_agent(
    backend: &dyn LlmBackend,
    tools: &ToolRegistry,
    cfg: &AgentConfig,
    mut messages: Vec<ChatMessage>,
    ctx: &ToolContext,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
) -> Result<AgentOutcome, AgentError> {
    let specs = tools.specs();
    let needs = Needs { tools: !specs.is_empty(), ..Default::default() };
    let mut final_text = String::new();
    let mut card_run = cfg.cards.clone().map(|scope| CardRun::new(scope, ctx.workspace_id.clone(), ctx.run_id.clone()));

    for turn in 1..=cfg.max_turns {
        emit(AgentEvent::TurnStart { turn, model: None });
        let req = ChatRequest { model: String::new(), messages: messages.clone(), tools: specs.clone(), max_tokens: cfg.max_tokens, temperature: None };
        let reply = backend
            .complete_pinned(cfg.pin.as_ref(), cfg.mode, req, needs, &mut |d| emit(AgentEvent::Delta { text: d.to_string() }))
            .await
            .map_err(|e| {
                emit(AgentEvent::Error { message: e.to_string() });
                e
            })?;
        emit(AgentEvent::Model { model: reply.model.clone(), failovers: reply.failovers });
        let c = reply.completion;
        final_text = c.text.clone();

        if c.tool_calls.is_empty() {
            messages.push(ChatMessage::assistant(c.text));
            emit(AgentEvent::Done { turns: turn, stop: StopReason::Finished });
            return Ok(AgentOutcome { stop: StopReason::Finished, turns: turn, final_text, messages });
        }

        messages.push(ChatMessage::assistant_with_calls(c.text, c.tool_calls.clone()));
        for call in &c.tool_calls {
            emit(AgentEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), arguments: call.arguments.clone() });
            // `depends_on: [card ids]` is reserved for the card engine and never reaches the tool.
            let (clean_args, explicit_deps) = crate::cards::flow::split_depends_on(&call.arguments);
            let exec_call = ToolCall { arguments: clean_args.clone(), ..call.clone() };
            let (ok, output, executed) = match tools.get(&call.name) {
                None => (false, format!("unknown tool `{}`; available: {}", call.name, specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")), None),
                Some(t) => execute_call(t, &exec_call, cfg, ctx, emit).await,
            };
            if let (Some(run), Some(t), Some(prev)) = (card_run.as_mut(), tools.get(&call.name), executed.as_ref()) {
                let mode = t.card_mode();
                if mode != CardMode::Never {
                    let input = CardInput { name: &call.name, args: &clean_args, summary: &prev.summary, detail: &prev.detail, output: &output, ok };
                    run.on_tool_result(&call.id, mode, t.card(&input), ok, &clean_args, &explicit_deps);
                }
            }
            let output = cap_output(output);
            emit(AgentEvent::ToolResult { id: call.id.clone(), name: call.name.clone(), ok, output: output.clone() });
            messages.push(ChatMessage::tool_result(call, output));
        }
    }

    let message = format!("stopped after {} turns without a final answer", cfg.max_turns);
    emit(AgentEvent::Error { message: message.clone() });
    emit(AgentEvent::Done { turns: cfg.max_turns, stop: StopReason::TurnCap });
    Ok(AgentOutcome { stop: StopReason::TurnCap, turns: cfg.max_turns, final_text, messages })
}

/// Adapter so the loop can run against one provider directly (unit tests, no router/DB).
pub struct SingleProviderBackend(pub Arc<dyn crate::router::providers::Provider>);

#[async_trait]
impl LlmBackend for SingleProviderBackend {
    async fn complete(&self, _mode: AutoMode, mut req: ChatRequest, _needs: Needs, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<BackendReply, AgentError> {
        req.model = "mock".into();
        let completion = self.0.stream_chat(&req, on_delta).await.map_err(|e| AgentError::Llm(e.to_string()))?;
        Ok(BackendReply { completion, model: "single-provider".into(), failovers: 0 })
    }
}

#[allow(dead_code)]
fn _schema_example() -> Value {
    json!({"type": "object", "properties": {}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::providers::mock::{MockProvider, MockStep};
    use std::sync::Mutex;

    struct Echo;
    #[async_trait]
    impl Tool for Echo {
        fn spec(&self) -> ToolSpec {
            ToolSpec { name: "echo".into(), description: "echo".into(), parameters: json!({"type":"object","properties":{"text":{"type":"string"}}}) }
        }
        async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<String, ToolError> {
            match args["text"].as_str() {
                Some(t) => Ok(t.to_string()),
                None => Err(ToolError("missing `text`".into())),
            }
        }
    }

    fn registry() -> ToolRegistry {
        let mut r = ToolRegistry::new();
        r.register(Arc::new(Echo));
        r
    }

    fn collect() -> (Arc<Mutex<Vec<AgentEvent>>>, impl Fn(AgentEvent) + Send + Sync) {
        let log = Arc::new(Mutex::new(vec![]));
        let l = log.clone();
        (log, move |e| l.lock().unwrap().push(e))
    }

    #[tokio::test]
    async fn runs_tool_then_answers() {
        let mock = Arc::new(MockProvider::scripted(vec![
            MockStep::Calls("checking".into(), vec![("echo".into(), json!({"text": "pong"}))]),
            MockStep::Text("done: pong".into()),
        ]));
        let (log, emit) = collect();
        let out = run_agent(&SingleProviderBackend(mock.clone()), &registry(), &AgentConfig::default(), vec![ChatMessage::user("go")], &ToolContext::default(), &emit).await.unwrap();
        assert_eq!((out.stop, out.turns, out.final_text.as_str()), (StopReason::Finished, 2, "done: pong"));
        // The second request carried the tool result back to the model.
        let second = &mock.requests.lock().unwrap()[1];
        let last = second.messages.last().unwrap();
        assert_eq!((last.role, last.content.as_str(), last.tool_call_id.as_deref()), (Role::Tool, "pong", Some("mock_0")));
        let events = log.lock().unwrap();
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { ok: true, output, .. } if output == "pong")));
        assert!(matches!(events.last(), Some(AgentEvent::Done { turns: 2, stop: StopReason::Finished })));
    }

    #[tokio::test]
    async fn unknown_tool_and_tool_errors_are_fed_back_not_fatal() {
        let mock = Arc::new(MockProvider::scripted(vec![
            MockStep::Calls("".into(), vec![("nope".into(), json!({})), ("echo".into(), json!({}))]),
            MockStep::Text("recovered".into()),
        ]));
        let (log, emit) = collect();
        let out = run_agent(&SingleProviderBackend(mock), &registry(), &AgentConfig::default(), vec![ChatMessage::user("go")], &ToolContext::default(), &emit).await.unwrap();
        assert_eq!(out.final_text, "recovered");
        let events = log.lock().unwrap();
        let results: Vec<_> = events.iter().filter_map(|e| if let AgentEvent::ToolResult { ok, output, .. } = e { Some((*ok, output.clone())) } else { None }).collect();
        assert_eq!(results.len(), 2);
        assert!(!results[0].0 && results[0].1.contains("unknown tool `nope`") && results[0].1.contains("echo"));
        assert!(!results[1].0 && results[1].1.contains("missing `text`"));
    }

    #[tokio::test]
    async fn stops_at_the_turn_cap_when_the_model_never_finishes() {
        let steps: Vec<MockStep> = (0..40).map(|_| MockStep::Calls("again".into(), vec![("echo".into(), json!({"text": "x"}))])).collect();
        let mock = Arc::new(MockProvider::scripted(steps));
        let (log, emit) = collect();
        let out = run_agent(&SingleProviderBackend(mock.clone()), &registry(), &AgentConfig::default(), vec![ChatMessage::user("loop")], &ToolContext::default(), &emit).await.unwrap();
        assert_eq!((out.stop, out.turns), (StopReason::TurnCap, 25));
        assert_eq!(mock.requests.lock().unwrap().len(), 25, "exactly 25 LLM calls, never 26");
        let events = log.lock().unwrap();
        assert!(matches!(events.last(), Some(AgentEvent::Done { turns: 25, stop: StopReason::TurnCap })));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Error { message } if message.contains("25 turns"))));
    }

    #[tokio::test]
    async fn custom_turn_cap_and_llm_error_surface() {
        let mock = Arc::new(MockProvider::scripted(vec![
            MockStep::Calls("".into(), vec![("echo".into(), json!({"text": "x"}))]),
            MockStep::Calls("".into(), vec![("echo".into(), json!({"text": "x"}))]),
        ]));
        let (_log, emit) = collect();
        let cfg = AgentConfig { max_turns: 2, ..Default::default() };
        let out = run_agent(&SingleProviderBackend(mock), &registry(), &cfg, vec![ChatMessage::user("x")], &ToolContext::default(), &emit).await.unwrap();
        assert_eq!((out.stop, out.turns), (StopReason::TurnCap, 2));

        let bad = Arc::new(MockProvider::scripted(vec![MockStep::RateLimit(None)]));
        let (log, emit) = collect();
        let err = run_agent(&SingleProviderBackend(bad), &registry(), &AgentConfig::default(), vec![ChatMessage::user("x")], &ToolContext::default(), &emit).await;
        assert!(err.is_err());
        assert!(matches!(log.lock().unwrap().last(), Some(AgentEvent::Error { .. })));
    }

    #[tokio::test]
    async fn streams_deltas_as_events() {
        let mock = Arc::new(MockProvider::scripted(vec![MockStep::Text("hello world".into())]));
        let (log, emit) = collect();
        run_agent(&SingleProviderBackend(mock), &ToolRegistry::new(), &AgentConfig::default(), vec![ChatMessage::user("x")], &ToolContext::default(), &emit).await.unwrap();
        let text: String = log.lock().unwrap().iter().filter_map(|e| if let AgentEvent::Delta { text } = e { Some(text.as_str()) } else { None }).collect();
        assert_eq!(text, "hello world");
    }

    // ---- approval-gated execution ------------------------------------------------------------

    use approval::{FixedApprover, MemoryAudit, StaticPolicy};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A write tool that counts how often it really ran and can reject arguments in `prepare`.
    struct Writer {
        runs: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl Tool for Writer {
        fn spec(&self) -> ToolSpec {
            ToolSpec { name: "write_thing".into(), description: "w".into(), parameters: json!({"type":"object","properties":{"path":{"type":"string"}}}) }
        }
        fn risk(&self) -> ToolRisk {
            ToolRisk::Write
        }
        fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
            match args["path"].as_str() {
                Some(p) if p.contains("..") => Err(ToolError("path escapes the worktree".into())),
                Some(p) => Ok(Preview { summary: format!("write {p}"), detail: json!({"kind": "file", "path": p}) }),
                None => Err(ToolError("missing `path`".into())),
            }
        }
        async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<String, ToolError> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            Ok("written".into())
        }
    }

    struct Rig {
        runs: Arc<AtomicUsize>,
        audit: Arc<MemoryAudit>,
        events: Arc<Mutex<Vec<AgentEvent>>>,
        results: Vec<(bool, String)>,
    }

    async fn drive(path: &str, policy: Option<approval::Tier>, approver: Option<Decision>) -> Rig {
        let runs = Arc::new(AtomicUsize::new(0));
        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(Writer { runs: runs.clone() }));
        reg.register(Arc::new(Echo));
        let mock = Arc::new(MockProvider::scripted(vec![
            MockStep::Calls("".into(), vec![("write_thing".into(), json!({"path": path})), ("echo".into(), json!({"text": "hi"}))]),
            MockStep::Text("done".into()),
        ]));
        let audit = Arc::new(MemoryAudit::default());
        let cfg = AgentConfig {
            approver: approver.map(|d| Arc::new(FixedApprover(d)) as Arc<dyn Approver>),
            policy: policy.map(|t| Arc::new(StaticPolicy(t)) as Arc<dyn PolicySource>),
            audit: Some(audit.clone()),
            ..Default::default()
        };
        let (events, emit) = collect();
        run_agent(&SingleProviderBackend(mock), &reg, &cfg, vec![ChatMessage::user("go")], &ToolContext::default(), &emit).await.unwrap();
        let results = events.lock().unwrap().iter().filter_map(|e| if let AgentEvent::ToolResult { ok, output, .. } = e { Some((*ok, output.clone())) } else { None }).collect();
        Rig { runs, audit, events, results }
    }

    fn approval_states(r: &Rig) -> Vec<String> {
        r.events.lock().unwrap().iter().filter_map(|e| if let AgentEvent::Approval { state, .. } = e { Some(state.clone()) } else { None }).collect()
    }

    #[tokio::test]
    async fn approved_write_runs_and_is_audited() {
        let r = drive("a.txt", Some(Tier::Card), Some(Decision::Approved)).await;
        assert_eq!(r.runs.load(Ordering::SeqCst), 1);
        assert_eq!(r.results[0], (true, "written".into()));
        assert_eq!(r.audit.statuses(), ["APPROVED", "ALLOWED"], "the write was approved, the read auto-allowed, both logged");
        assert_eq!(approval_states(&r), ["waiting", "approved"]);
    }

    #[tokio::test]
    async fn denied_write_never_executes_and_tells_the_model_not_to_retry() {
        let r = drive("a.txt", Some(Tier::Card), Some(Decision::Denied(Some("not now".into())))).await;
        assert_eq!(r.runs.load(Ordering::SeqCst), 0, "a denied tool must not run");
        assert!(!r.results[0].0 && r.results[0].1.contains("denied by the user") && r.results[0].1.contains("not now") && r.results[0].1.contains("Do not retry"));
        assert!(r.results[1].0, "the read in the same turn still ran");
        assert_eq!(r.audit.statuses(), ["DENIED", "ALLOWED"]);
        assert_eq!(approval_states(&r), ["waiting", "denied"]);
    }

    #[tokio::test]
    async fn no_approver_means_no_writes() {
        let r = drive("a.txt", None, None).await; // default policy = Card, nobody to ask
        assert_eq!(r.runs.load(Ordering::SeqCst), 0);
        assert!(r.results[0].1.contains("approval is not available"));
        assert_eq!(r.audit.statuses()[0], "DENIED");
    }

    #[tokio::test]
    async fn auto_tier_runs_without_asking_and_deny_tier_blocks_even_with_an_approver() {
        let auto = drive("a.txt", Some(Tier::Auto), None).await;
        assert_eq!(auto.runs.load(Ordering::SeqCst), 1);
        assert_eq!(auto.audit.statuses(), ["ALLOWED", "ALLOWED"]);
        assert!(approval_states(&auto).is_empty(), "no card for auto-allowed actions");

        let deny = drive("a.txt", Some(Tier::Deny), Some(Decision::Approved)).await;
        assert_eq!(deny.runs.load(Ordering::SeqCst), 0, "Hard Deny wins over an approver that would say yes");
        assert!(deny.results[0].1.contains("Hard Deny"));
        assert_eq!(approval_states(&deny), ["blocked"]);
    }

    #[tokio::test]
    async fn invalid_arguments_are_rejected_before_any_card_is_shown() {
        let r = drive("../../etc/passwd", Some(Tier::Card), Some(Decision::Approved)).await;
        assert_eq!(r.runs.load(Ordering::SeqCst), 0);
        assert!(r.results[0].1.contains("path escapes the worktree"));
        assert!(approval_states(&r).is_empty(), "the person is never asked about an action that cannot work");
        assert_eq!(r.audit.statuses()[0], "DENIED");
    }
}
