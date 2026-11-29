//! Provider clients. Each one translates `ChatRequest` to its wire format, streams the response,
//! and reports rate-limit headers; the router decides what to do with a 429.

pub mod anthropic;
pub mod gemini;
pub mod http;
pub mod listing;
pub mod mock;
pub mod ollama;
pub mod openai_compat;

use super::types::{ChatRequest, Completion, RateInfo};
use async_trait::async_trait;
use std::sync::Arc;

#[derive(Debug, Clone, thiserror::Error)]
pub enum ProviderError {
    /// 429 (also 503/529 "overloaded"): cool this model down and try the next candidate.
    #[error("rate limited: {message}")]
    RateLimited { retry_after_secs: Option<f64>, rate: RateInfo, message: String },
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("http {status}: {body}")]
    Http { status: u16, body: String },
    #[error("transport: {0}")]
    Transport(String),
    #[error("could not parse provider response: {0}")]
    Parse(String),
    #[error("{0}")]
    Config(String),
}

impl ProviderError {
    /// Safe to try the next candidate (no model output has been shown yet).
    pub fn is_failover(&self) -> bool {
        !matches!(self, ProviderError::Config(_))
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    pub ok: bool,
    pub message: String,
    /// Model ids the provider reports (Ollama: installed models).
    pub models: Vec<String>,
}

/// One model as a provider's own listing endpoint reported it. `None` means "the provider does not say".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiscoveredModel {
    pub id: String,
    pub name: String,
    pub context: Option<i64>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    /// Some(true) only when the provider publishes prices and both are zero.
    pub free: Option<bool>,
    /// Some(false) when the provider says it is not a text-chat model (embedding, speech, image).
    pub chat: Option<bool>,
}

impl DiscoveredModel {
    pub fn bare(id: impl Into<String>) -> Self {
        let id = id.into();
        Self { name: id.clone(), id, ..Default::default() }
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// Streams the reply; `on_delta` gets text as it arrives. Tool calls are returned whole in the `Completion`.
    async fn stream_chat(
        &self,
        req: &ChatRequest,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<Completion, ProviderError>;

    /// Cheap authenticated call that does not consume generation quota.
    async fn test(&self) -> Result<TestReport, ProviderError>;

    /// The provider's live model list. The default falls back to the ids `test()` reports.
    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        Ok(self.test().await?.models.into_iter().map(DiscoveredModel::bare).collect())
    }
}

/// What the factory needs to build a client. The secret is passed in memory only.
pub struct ProviderSpec {
    pub kind: String,
    pub base_url: Option<String>,
    pub secret: Option<String>,
}

pub trait ProviderFactory: Send + Sync {
    fn build(&self, spec: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError>;
}

pub struct DefaultFactory;

impl ProviderFactory for DefaultFactory {
    fn build(&self, spec: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError> {
        let need_key = |s: &ProviderSpec| {
            s.secret.clone().ok_or_else(|| ProviderError::Auth(format!("no API key stored for {}", s.kind)))
        };
        Ok(match spec.kind.as_str() {
            "gemini" => Arc::new(gemini::GeminiClient::new(spec.base_url.clone(), need_key(&spec)?)),
            "anthropic" => Arc::new(anthropic::AnthropicClient::new(spec.base_url.clone(), need_key(&spec)?)),
            "openai" => Arc::new(openai_compat::OpenAiCompatClient::new(
                spec.base_url.clone().unwrap_or_else(|| "https://api.openai.com/v1".into()),
                Some(need_key(&spec)?),
            )),
            "openai_compat" => Arc::new(openai_compat::OpenAiCompatClient::new(
                spec.base_url.clone().ok_or_else(|| ProviderError::Config("openai_compat needs a base URL".into()))?,
                spec.secret.clone(), // keyless local servers (vLLM, LM Studio) are allowed
            )),
            "ollama" => Arc::new(ollama::OllamaClient::new(
                spec.base_url.clone().unwrap_or_else(|| "http://localhost:11434".into()),
            )),
            "mock" => Arc::new(mock::MockProvider::demo()),
            other => return Err(ProviderError::Config(format!("unknown provider kind: {other}"))),
        })
    }
}
