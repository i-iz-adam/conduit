//! OpenAI-compatible Chat Completions client. Covers OpenAI itself plus Groq, OpenRouter, Cerebras,
//! Mistral, vLLM, LM Studio and anything else that speaks `/chat/completions` with SSE.

use super::http::{client, error_from_response, join_url, rate_info, transport, IDLE_TIMEOUT};
use super::listing::parse_openai_list;
use super::{DiscoveredModel, Provider, ProviderError, TestReport};
use crate::router::sse::SseDecoder;
use crate::router::types::*;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct OpenAiCompatClient {
    base_url: String,
    key: Option<String>,
    http: reqwest::Client,
}

impl OpenAiCompatClient {
    pub fn new(base_url: String, key: Option<String>) -> Self {
        Self { base_url, key, http: client() }
    }

    fn authed(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.key {
            Some(k) => rb.bearer_auth(k),
            None => rb,
        }
    }
}

pub fn build_body(req: &ChatRequest, include_usage: bool) -> Value {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| match m.role {
            Role::System => json!({"role": "system", "content": m.content}),
            Role::User => json!({"role": "user", "content": m.content}),
            Role::Assistant => {
                let mut v = json!({"role": "assistant", "content": if m.content.is_empty() && !m.tool_calls.is_empty() { Value::Null } else { json!(m.content) }});
                if !m.tool_calls.is_empty() {
                    v["tool_calls"] = m
                        .tool_calls
                        .iter()
                        .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.arguments.to_string()}}))
                        .collect();
                }
                v
            }
            Role::Tool => json!({"role": "tool", "tool_call_id": m.tool_call_id, "content": m.content}),
        })
        .collect();
    let mut body = json!({"model": req.model, "messages": messages, "stream": true});
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.parameters}}))
            .collect();
    }
    if let Some(m) = req.max_tokens {
        body["max_tokens"] = json!(m);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    body
}

#[derive(Default)]
pub struct Accumulator {
    pub text: String,
    calls: BTreeMap<usize, (String, String, String)>, // index -> (id, name, args)
    pub usage: Option<Usage>,
    pub finish: Option<String>,
}

impl Accumulator {
    /// Feeds one SSE `data:` payload. Returns true on `[DONE]`.
    pub fn feed(&mut self, data: &str, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<bool, ProviderError> {
        if data.trim() == "[DONE]" {
            return Ok(true);
        }
        let v: Value = serde_json::from_str(data).map_err(|e| ProviderError::Parse(format!("{e}: {}", data.chars().take(120).collect::<String>())))?;
        if let Some(err) = v.get("error") {
            // Some gateways (OpenRouter) report mid-stream errors in-band.
            return Err(ProviderError::Http { status: 502, body: err.to_string() });
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(Usage {
                input_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
                output_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
            });
        }
        let Some(choice) = v["choices"].get(0) else { return Ok(false) };
        if let Some(t) = choice["delta"]["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            on_delta(t);
        }
        if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
            for c in calls {
                let idx = c["index"].as_u64().unwrap_or(0) as usize;
                let e = self.calls.entry(idx).or_default();
                if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                    e.0 = id.to_string();
                }
                if let Some(n) = c["function"]["name"].as_str() {
                    e.1.push_str(n);
                }
                if let Some(a) = c["function"]["arguments"].as_str() {
                    e.2.push_str(a);
                }
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            self.finish = Some(f.to_string());
        }
        Ok(false)
    }

    pub fn finish(self, rate: RateInfo) -> Result<Completion, ProviderError> {
        let mut tool_calls = Vec::new();
        for (idx, (id, name, args)) in self.calls {
            let arguments = if args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&args).map_err(|e| ProviderError::Parse(format!("tool call `{name}` arguments: {e}")))?
            };
            tool_calls.push(ToolCall { id: if id.is_empty() { format!("call_{idx}") } else { id }, name, arguments, meta: None });
        }
        Ok(Completion { text: self.text, tool_calls, usage: self.usage, finish_reason: self.finish, rate })
    }
}

#[async_trait]
impl Provider for OpenAiCompatClient {
    async fn stream_chat(&self, req: &ChatRequest, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
        let url = join_url(&self.base_url, "chat/completions");
        let mut include_usage = true;
        let resp = loop {
            let resp = self.authed(self.http.post(&url)).json(&build_body(req, include_usage)).send().await.map_err(transport)?;
            if resp.status().is_success() {
                break resp;
            }
            let status = resp.status().as_u16();
            let rate = rate_info(&resp);
            let body = resp.text().await.unwrap_or_default();
            // Some compatible servers reject stream_options; retry once without it.
            if status == 400 && include_usage && body.contains("stream_options") {
                include_usage = false;
                continue;
            }
            return Err(super::http::map_status(status, rate, body));
        };
        let rate = rate_info(&resp);
        let mut stream = resp.bytes_stream();
        let (mut dec, mut acc) = (SseDecoder::new(), Accumulator::default());
        'outer: loop {
            let next = tokio::time::timeout(IDLE_TIMEOUT, stream.next()).await.map_err(|_| ProviderError::Transport("stream stalled".into()))?;
            let Some(chunk) = next else { break };
            for ev in dec.push(&chunk.map_err(transport)?) {
                if acc.feed(&ev.data, &mut *on_delta)? {
                    break 'outer;
                }
            }
        }
        if let Some(ev) = dec.finish() {
            acc.feed(&ev.data, &mut *on_delta)?;
        }
        acc.finish(rate)
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        let resp = self.authed(self.http.get(join_url(&self.base_url, "models"))).send().await.map_err(transport)?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let v: Value = resp.json().await.map_err(transport)?;
        let models: Vec<String> = v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect()).unwrap_or_default();
        Ok(TestReport { ok: true, message: format!("Connected ({} models listed)", models.len()), models })
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        let resp = self.authed(self.http.get(models_url(&self.base_url))).send().await.map_err(transport)?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let v: Value = resp.json().await.map_err(transport)?;
        Ok(parse_openai_list(&v))
    }
}

/// Where the model list lives. Almost everyone serves `<base>/models`; the GitHub Models inference endpoint does not
/// list models at all, its catalog is a separate path on the same host.
pub fn models_url(base_url: &str) -> String {
    match url::Url::parse(base_url) {
        Ok(u) if u.host_str() == Some("models.github.ai") => "https://models.github.ai/catalog/models".into(),
        _ => join_url(base_url, "models"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::testserver::*;

    #[test]
    fn github_models_lists_from_its_catalog_everyone_else_from_slash_models() {
        assert_eq!(models_url("https://models.github.ai/inference"), "https://models.github.ai/catalog/models");
        assert_eq!(models_url("https://api.groq.com/openai/v1/"), "https://api.groq.com/openai/v1/models");
    }

    #[tokio::test]
    async fn lists_models_over_http_with_bearer() {
        let body = r#"{"data":[{"id":"m1","context_length":4096},{"id":"m2"}]}"#;
        let srv = serve(vec![http_response("200 OK", &[("content-type", "application/json")], body)]).await;
        let c = OpenAiCompatClient::new(format!("{}/v1", srv.base_url), Some("sk-list".into()));
        let m = c.list_models().await.unwrap();
        assert_eq!((m.len(), m[0].id.as_str(), m[0].context), (2, "m1", Some(4096)));
        let raw = srv.requests.lock().unwrap()[0].clone();
        assert!(raw.starts_with("GET /v1/models") && raw.to_lowercase().contains("authorization: bearer sk-list"));
    }

    fn req() -> ChatRequest {
        ChatRequest { model: "m".into(), messages: vec![ChatMessage::user("hi")], ..Default::default() }
    }

    #[test]
    fn body_maps_tool_history() {
        let call = ToolCall { id: "c1".into(), name: "get_time".into(), arguments: json!({"tz": "UTC"}), meta: None };
        let mut r = req();
        r.messages.push(ChatMessage::assistant_with_calls("", vec![call.clone()]));
        r.messages.push(ChatMessage::tool_result(&call, "12:00"));
        r.tools = vec![ToolSpec { name: "get_time".into(), description: "d".into(), parameters: json!({"type":"object"}) }];
        let b = build_body(&r, true);
        assert_eq!(b["messages"][1]["content"], Value::Null);
        assert_eq!(b["messages"][1]["tool_calls"][0]["function"]["arguments"], "{\"tz\":\"UTC\"}");
        assert_eq!(b["messages"][2]["tool_call_id"], "c1");
        assert_eq!(b["tools"][0]["function"]["name"], "get_time");
        assert_eq!(b["stream_options"]["include_usage"], true);
        assert!(build_body(&r, false).get("stream_options").is_none());
    }

    #[test]
    fn accumulates_text_and_fragmented_tool_calls() {
        let mut a = Accumulator::default();
        let mut seen = String::new();
        let mut on = |s: &str| seen.push_str(s);
        for d in [
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_9","function":{"name":"get_time","arguments":"{\"tz\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"UTC\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        ] {
            assert!(!a.feed(d, &mut on).unwrap());
        }
        assert!(a.feed("[DONE]", &mut on).unwrap());
        let c = a.finish(RateInfo::default()).unwrap();
        assert_eq!((seen.as_str(), c.text.as_str()), ("Hello", "Hello"));
        assert_eq!(c.tool_calls[0].id, "call_9");
        assert_eq!(c.tool_calls[0].arguments, json!({"tz": "UTC"}));
        assert_eq!(c.usage, Some(Usage { input_tokens: 10, output_tokens: 5 }));
        assert_eq!(c.finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn in_band_error_and_bad_json_are_errors() {
        let mut a = Accumulator::default();
        let mut on = |_: &str| {};
        assert!(a.feed(r#"{"error":{"message":"boom"}}"#, &mut on).is_err());
        assert!(a.feed("{nope", &mut on).is_err());
    }

    #[tokio::test]
    async fn streams_over_http_with_bearer_and_headers() {
        let sse = sse_response(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"po\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ng\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ]);
        let with_hdr = {
            let s = String::from_utf8(sse).unwrap().replacen("content-type", "x-ratelimit-remaining-requests: 7\r\nx-ratelimit-limit-requests: 10\r\nx-ratelimit-reset-requests: 30s\r\ncontent-type", 1);
            s.into_bytes()
        };
        let srv = serve(vec![with_hdr]).await;
        let c = OpenAiCompatClient::new(format!("{}/v1", srv.base_url), Some("sk-test".into()));
        let mut out = String::new();
        let comp = c.stream_chat(&req(), &mut |d| out.push_str(d)).await.unwrap();
        assert_eq!((out.as_str(), comp.text.as_str()), ("pong", "pong"));
        assert_eq!((comp.rate.remaining_requests, comp.rate.limit_requests), (Some(7), Some(10)));
        assert_eq!(comp.rate.reset_requests_secs, Some(30.0));
        let raw = srv.requests.lock().unwrap()[0].clone();
        assert!(raw.starts_with("POST /v1/chat/completions"));
        assert!(raw.to_lowercase().contains("authorization: bearer sk-test"));
    }

    #[tokio::test]
    async fn http_429_maps_to_rate_limited_with_retry_after() {
        let srv = serve(vec![http_response("429 Too Many Requests", &[("retry-after", "42")], "{\"error\":\"slow down\"}")]).await;
        let c = OpenAiCompatClient::new(format!("{}/v1", srv.base_url), None);
        let err = c.stream_chat(&req(), &mut |_| {}).await.unwrap_err();
        match err {
            ProviderError::RateLimited { retry_after_secs, .. } => assert_eq!(retry_after_secs, Some(42.0)),
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn retries_without_stream_options_when_rejected() {
        let ok = sse_response(&["data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n"]);
        let bad = http_response("400 Bad Request", &[], "{\"error\":\"unknown field stream_options\"}");
        let srv = serve(vec![bad, ok]).await;
        let c = OpenAiCompatClient::new(format!("{}/v1", srv.base_url), None);
        let comp = c.stream_chat(&req(), &mut |_| {}).await.unwrap();
        assert_eq!(comp.text, "ok");
        let reqs = srv.requests.lock().unwrap();
        assert!(reqs[0].contains("stream_options") && !reqs[1].contains("stream_options"));
    }
}
