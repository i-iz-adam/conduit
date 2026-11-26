//! Provider-neutral chat types shared by every client, the router and the agent loop.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Provider-specific data that must round-trip (e.g. Gemini `thoughtSignature`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Set on `Role::Tool` messages: which call this answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Set on `Role::Tool` messages: the tool's name (Gemini and Ollama need it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(t: impl Into<String>) -> Self { Self::text(Role::System, t) }
    pub fn user(t: impl Into<String>) -> Self { Self::text(Role::User, t) }
    pub fn assistant(t: impl Into<String>) -> Self { Self::text(Role::Assistant, t) }
    fn text(role: Role, t: impl Into<String>) -> Self {
        Self { role, content: t.into(), tool_calls: vec![], tool_call_id: None, name: None }
    }
    pub fn assistant_with_calls(t: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        Self { tool_calls: calls, ..Self::text(Role::Assistant, t) }
    }
    pub fn tool_result(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(call.id.clone()),
            name: Some(call.name.clone()),
            ..Self::text(Role::Tool, content)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    pub fn total(&self) -> u64 { self.input_tokens + self.output_tokens }
}

/// Rate-limit data parsed from response headers (see `headers.rs`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RateInfo {
    pub limit_requests: Option<i64>,
    pub remaining_requests: Option<i64>,
    pub reset_requests_secs: Option<f64>,
    pub limit_tokens: Option<i64>,
    pub remaining_tokens: Option<i64>,
    pub reset_tokens_secs: Option<f64>,
    pub retry_after_secs: Option<f64>,
}

impl RateInfo {
    pub fn is_empty(&self) -> bool { *self == RateInfo::default() }
}

#[derive(Debug, Clone, Default)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    pub finish_reason: Option<String>,
    pub rate: RateInfo,
}

/// Rough token estimate for providers that report no usage (about 4 chars per token).
pub fn estimate_tokens(s: &str) -> u64 { (s.chars().count() as u64).div_ceil(4) }

pub fn estimate_request_tokens(req: &ChatRequest) -> u64 {
    req.messages.iter().map(|m| estimate_tokens(&m.content) + 4).sum()
}
