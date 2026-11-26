//! The agent loop: LLM -> tool calls -> execute -> feed results back -> repeat, capped at 25 turns.
//! `Tool` is the extension point Slice 3 plugs file/git/PTY tools into.

pub mod tools;

use crate::router::select::{AutoMode, Needs};
use crate::router::types::*;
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
    /// Needs an approval card (Slice 3+: writes, shell, git push).
    Write,
}

#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    pub workspace_id: Option<String>,
    /// Workspace (or worktree) root a tool must stay inside.
    pub root: Option<PathBuf>,
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn risk(&self) -> ToolRisk {
        ToolRisk::Read
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError>;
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
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStart { turn: usize, model: Option<String> },
    Delta { text: String },
    Model { model: String, failovers: u32 },
    ToolCall { id: String, name: String, arguments: Value },
    ToolResult { id: String, name: String, ok: bool, output: String },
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
    pub max_turns: usize,
    pub max_tokens: Option<u32>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self { mode: AutoMode::Fast, max_turns: MAX_TURNS, max_tokens: None }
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

    for turn in 1..=cfg.max_turns {
        emit(AgentEvent::TurnStart { turn, model: None });
        let req = ChatRequest { model: String::new(), messages: messages.clone(), tools: specs.clone(), max_tokens: cfg.max_tokens, temperature: None };
        let reply = backend
            .complete(cfg.mode, req, needs, &mut |d| emit(AgentEvent::Delta { text: d.to_string() }))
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
            let (ok, output) = match tools.get(&call.name) {
                None => (false, format!("unknown tool `{}`; available: {}", call.name, specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "))),
                // Slice 3 will route ToolRisk::Write through an approval card here; Slice 2 has only read tools.
                Some(t) if t.risk() == ToolRisk::Write => (false, "this tool needs approval, which is not wired up yet".to_string()),
                Some(t) => match t.execute(call.arguments.clone(), ctx).await {
                    Ok(o) => (true, o),
                    Err(e) => (false, format!("error: {e}")),
                },
            };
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
}
