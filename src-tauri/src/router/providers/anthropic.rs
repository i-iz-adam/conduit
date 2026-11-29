//! Anthropic Messages API client (streaming + tool use).

use super::http::{client, error_from_response, join_url, rate_info, transport, IDLE_TIMEOUT};
use super::{listing, DiscoveredModel, Provider, ProviderError, TestReport};
use crate::router::sse::SseDecoder;
use crate::router::types::*;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const VERSION: &str = "2023-06-01";

pub struct AnthropicClient {
    base_url: String,
    key: String,
    http: reqwest::Client,
}

impl AnthropicClient {
    pub fn new(base_url: Option<String>, key: String) -> Self {
        Self { base_url: base_url.unwrap_or_else(|| "https://api.anthropic.com".into()), key, http: client() }
    }
}

pub fn build_body(req: &ChatRequest) -> Value {
    let system: Vec<&str> = req.messages.iter().filter(|m| m.role == Role::System).map(|m| m.content.as_str()).collect();
    let mut messages: Vec<Value> = Vec::new();
    for m in req.messages.iter().filter(|m| m.role != Role::System) {
        match m.role {
            Role::User => messages.push(json!({"role": "user", "content": m.content})),
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for c in &m.tool_calls {
                    blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments}));
                }
                messages.push(json!({"role": "assistant", "content": blocks}));
            }
            Role::Tool => {
                let block = json!({"type": "tool_result", "tool_use_id": m.tool_call_id, "content": m.content});
                // Consecutive tool results must share one user message.
                match messages.last_mut() {
                    Some(last) if last["role"] == "user" && last["content"].is_array() => last["content"].as_array_mut().unwrap().push(block),
                    _ => messages.push(json!({"role": "user", "content": [block]})),
                }
            }
            Role::System => {}
        }
    }
    let mut body = json!({"model": req.model, "max_tokens": req.max_tokens.unwrap_or(4096), "messages": messages, "stream": true});
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if !req.tools.is_empty() {
        body["tools"] = req.tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters})).collect();
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    body
}

#[derive(Default)]
pub struct Accumulator {
    pub text: String,
    blocks: BTreeMap<usize, (String, String, String)>, // index -> (id, name, partial json)
    input_tokens: u64,
    output_tokens: u64,
    finish: Option<String>,
}

impl Accumulator {
    pub fn feed(&mut self, data: &str, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<(), ProviderError> {
        let v: Value = serde_json::from_str(data).map_err(|e| ProviderError::Parse(e.to_string()))?;
        match v["type"].as_str().unwrap_or("") {
            "message_start" => self.input_tokens = v["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0),
            "content_block_start" => {
                let i = v["index"].as_u64().unwrap_or(0) as usize;
                if v["content_block"]["type"] == "tool_use" {
                    self.blocks.insert(
                        i,
                        (
                            v["content_block"]["id"].as_str().unwrap_or("").into(),
                            v["content_block"]["name"].as_str().unwrap_or("").into(),
                            String::new(),
                        ),
                    );
                }
            }
            "content_block_delta" => {
                let i = v["index"].as_u64().unwrap_or(0) as usize;
                match v["delta"]["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(t) = v["delta"]["text"].as_str() {
                            self.text.push_str(t);
                            on_delta(t);
                        }
                    }
                    Some("input_json_delta") => {
                        if let (Some(b), Some(p)) = (self.blocks.get_mut(&i), v["delta"]["partial_json"].as_str()) {
                            b.2.push_str(p);
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.finish = Some(r.into());
                }
                if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                    self.output_tokens = o;
                }
            }
            "error" => {
                let kind = v["error"]["type"].as_str().unwrap_or("");
                let msg = v["error"]["message"].as_str().unwrap_or("stream error").to_string();
                return Err(if matches!(kind, "overloaded_error" | "rate_limit_error") {
                    ProviderError::RateLimited { retry_after_secs: None, rate: RateInfo::default(), message: msg }
                } else {
                    ProviderError::Http { status: 502, body: msg }
                });
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self, rate: RateInfo) -> Result<Completion, ProviderError> {
        let mut tool_calls = Vec::new();
        for (_, (id, name, args)) in self.blocks {
            let arguments = if args.trim().is_empty() { json!({}) } else { serde_json::from_str(&args).map_err(|e| ProviderError::Parse(format!("tool input: {e}")))? };
            tool_calls.push(ToolCall { id, name, arguments, meta: None });
        }
        Ok(Completion {
            text: self.text,
            tool_calls,
            usage: Some(Usage { input_tokens: self.input_tokens, output_tokens: self.output_tokens }),
            finish_reason: self.finish,
            rate,
        })
    }
}

#[async_trait]
impl Provider for AnthropicClient {
    async fn stream_chat(&self, req: &ChatRequest, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
        let resp = self
            .http
            .post(join_url(&self.base_url, "v1/messages"))
            .header("x-api-key", &self.key)
            .header("anthropic-version", VERSION)
            .json(&build_body(req))
            .send()
            .await
            .map_err(transport)?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let rate = rate_info(&resp);
        let mut stream = resp.bytes_stream();
        let (mut dec, mut acc) = (SseDecoder::new(), Accumulator::default());
        loop {
            let next = tokio::time::timeout(IDLE_TIMEOUT, stream.next()).await.map_err(|_| ProviderError::Transport("stream stalled".into()))?;
            let Some(chunk) = next else { break };
            for ev in dec.push(&chunk.map_err(transport)?) {
                acc.feed(&ev.data, &mut *on_delta)?;
            }
        }
        if let Some(ev) = dec.finish() {
            acc.feed(&ev.data, &mut *on_delta)?;
        }
        acc.finish(rate)
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        let resp = self.http.get(join_url(&self.base_url, "v1/models")).header("x-api-key", &self.key).header("anthropic-version", VERSION).send().await.map_err(transport)?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let v: Value = resp.json().await.map_err(transport)?;
        let models: Vec<String> = v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect()).unwrap_or_default();
        Ok(TestReport { ok: true, message: format!("Connected ({} models listed)", models.len()), models })
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..8 {
            let mut rb = self.http.get(join_url(&self.base_url, "v1/models")).query(&[("limit", "1000")]).header("x-api-key", &self.key).header("anthropic-version", VERSION);
            if let Some(a) = &after {
                rb = rb.query(&[("after_id", a.as_str())]);
            }
            let resp = rb.send().await.map_err(transport)?;
            if !resp.status().is_success() {
                return Err(error_from_response(resp).await);
            }
            let v: Value = resp.json().await.map_err(transport)?;
            let (page, next) = listing::parse_anthropic_page(&v);
            out.extend(page);
            match next {
                Some(a) => after = Some(a),
                None => break,
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_hoists_system_and_merges_tool_results() {
        let a = ToolCall { id: "t1".into(), name: "a".into(), arguments: json!({"x":1}), meta: None };
        let b = ToolCall { id: "t2".into(), name: "b".into(), arguments: json!({}), meta: None };
        let req = ChatRequest {
            model: "claude".into(),
            messages: vec![
                ChatMessage::system("be brief"),
                ChatMessage::user("go"),
                ChatMessage::assistant_with_calls("ok", vec![a.clone(), b.clone()]),
                ChatMessage::tool_result(&a, "ra"),
                ChatMessage::tool_result(&b, "rb"),
            ],
            ..Default::default()
        };
        let body = build_body(&req);
        assert_eq!(body["system"], "be brief");
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(body["messages"][2]["content"][1]["tool_use_id"], "t2");
    }

    #[test]
    fn accumulates_stream() {
        let mut a = Accumulator::default();
        let mut seen = String::new();
        let mut on = |s: &str| seen.push_str(s);
        for d in [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":12}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi"}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu1","name":"get_time"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"tz\":"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"UTC\"}"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}"#,
            r#"{"type":"ping"}"#,
        ] {
            a.feed(d, &mut on).unwrap();
        }
        let c = a.finish(RateInfo::default()).unwrap();
        assert_eq!((seen.as_str(), c.tool_calls[0].name.as_str()), ("Hi", "get_time"));
        assert_eq!(c.tool_calls[0].arguments, json!({"tz":"UTC"}));
        assert_eq!(c.usage, Some(Usage { input_tokens: 12, output_tokens: 7 }));
    }

    #[test]
    fn overloaded_error_event_is_rate_limit_like() {
        let mut a = Accumulator::default();
        let e = a.feed(r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#, &mut |_| {}).unwrap_err();
        assert!(matches!(e, ProviderError::RateLimited { .. }));
    }
}
