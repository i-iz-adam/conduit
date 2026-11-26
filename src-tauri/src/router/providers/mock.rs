//! Offline provider. Scripted mode drives unit tests (agent loop, failover); demo mode backs the
//! built-in "Offline Mock" account so the chat panel can be exercised with no network or keys.

use super::{Provider, ProviderError, TestReport};
use crate::router::types::*;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum MockStep {
    Text(String),
    /// Optional text, then tool calls `(name, args)`.
    Calls(String, Vec<(String, Value)>),
    RateLimit(Option<f64>),
    Fail(ProviderError),
}

pub struct MockProvider {
    script: Mutex<VecDeque<MockStep>>,
    demo: bool,
    delay: Duration,
    pub requests: Mutex<Vec<ChatRequest>>,
}

impl MockProvider {
    pub fn scripted(steps: Vec<MockStep>) -> Self {
        Self { script: Mutex::new(steps.into()), demo: false, delay: Duration::ZERO, requests: Mutex::new(vec![]) }
    }

    /// Always-available behaviour: calls `current_time` when asked about the time, otherwise echoes.
    pub fn demo() -> Self {
        Self { script: Mutex::new(VecDeque::new()), demo: true, delay: Duration::from_millis(25), requests: Mutex::new(vec![]) }
    }

    fn demo_step(req: &ChatRequest) -> MockStep {
        let last = req.messages.last();
        if let Some(m) = last.filter(|m| m.role == Role::Tool) {
            return MockStep::Text(format!("The tool returned: {}", m.content));
        }
        let q = last.map(|m| m.content.to_lowercase()).unwrap_or_default();
        let has_time_tool = req.tools.iter().any(|t| t.name == "current_time");
        if q.contains("time") && has_time_tool {
            return MockStep::Calls("Let me check the clock.".into(), vec![("current_time".into(), json!({}))]);
        }
        let said = last.map(|m| m.content.as_str()).unwrap_or("");
        MockStep::Text(format!("Offline mock reply. You said: \"{said}\". Streaming works end to end."))
    }
}

#[async_trait]
impl Provider for MockProvider {
    async fn stream_chat(&self, req: &ChatRequest, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
        self.requests.lock().unwrap().push(req.clone());
        let step = self.script.lock().unwrap().pop_front();
        let step = match step {
            Some(s) => s,
            None if self.demo => Self::demo_step(req),
            None => MockStep::Text("(mock script exhausted)".into()),
        };
        let (text, calls) = match step {
            MockStep::Text(t) => (t, vec![]),
            MockStep::Calls(t, c) => (t, c),
            MockStep::RateLimit(secs) => {
                return Err(ProviderError::RateLimited { retry_after_secs: secs, rate: RateInfo { retry_after_secs: secs, ..Default::default() }, message: "mock 429".into() })
            }
            MockStep::Fail(e) => return Err(e),
        };
        let chars: Vec<char> = text.chars().collect();
        for piece in chars.chunks(4) {
            let piece: String = piece.iter().collect();
            on_delta(&piece);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
        }
        let tool_calls: Vec<ToolCall> = calls
            .into_iter()
            .enumerate()
            .map(|(i, (name, arguments))| ToolCall { id: format!("mock_{i}"), name, arguments, meta: None })
            .collect();
        let usage = Usage { input_tokens: estimate_request_tokens(req), output_tokens: estimate_tokens(&text) };
        Ok(Completion { text, finish_reason: Some(if tool_calls.is_empty() { "stop" } else { "tool_calls" }.into()), tool_calls, usage: Some(usage), rate: RateInfo::default() })
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        Ok(TestReport { ok: true, message: "Offline mock is always available".into(), models: vec!["mock-1".into()] })
    }
}
