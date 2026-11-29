//! Google Gemini (generativelanguage.googleapis.com) streaming client with function calling.
//! The key goes in the `x-goog-api-key` header, never the URL, so it cannot leak into logs.

use super::http::{client, error_from_response, join_url, rate_info, transport, IDLE_TIMEOUT};
use super::{listing, DiscoveredModel, Provider, ProviderError, TestReport};
use crate::router::sse::SseDecoder;
use crate::router::types::*;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};

pub struct GeminiClient {
    base_url: String,
    key: String,
    http: reqwest::Client,
}

impl GeminiClient {
    pub fn new(base_url: Option<String>, key: String) -> Self {
        Self { base_url: base_url.unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".into()), key, http: client() }
    }
}

/// Gemini accepts an OpenAPI subset of JSON Schema; strip keys it rejects.
fn sanitize_schema(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter().filter(|(k, _)| !matches!(k.as_str(), "additionalProperties" | "$schema")).map(|(k, v)| (k.clone(), sanitize_schema(v))).collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(sanitize_schema).collect()),
        other => other.clone(),
    }
}

pub fn build_body(req: &ChatRequest) -> Value {
    let system: Vec<&str> = req.messages.iter().filter(|m| m.role == Role::System).map(|m| m.content.as_str()).collect();
    let mut contents: Vec<Value> = Vec::new();
    for m in req.messages.iter().filter(|m| m.role != Role::System) {
        match m.role {
            Role::User => contents.push(json!({"role": "user", "parts": [{"text": m.content}]})),
            Role::Assistant => {
                let mut parts = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                for c in &m.tool_calls {
                    let mut p = json!({"functionCall": {"name": c.name, "args": c.arguments}});
                    // Gemini 3 requires the thought signature to be echoed back with its function call.
                    if let Some(sig) = c.meta.as_ref().and_then(|m| m.get("thoughtSignature")) {
                        p["thoughtSignature"] = sig.clone();
                    }
                    parts.push(p);
                }
                contents.push(json!({"role": "model", "parts": parts}));
            }
            Role::Tool => {
                let part = json!({"functionResponse": {"name": m.name.clone().unwrap_or_default(), "response": {"result": m.content}}});
                match contents.last_mut() {
                    Some(last) if last["role"] == "user" && last["parts"][0].get("functionResponse").is_some() => last["parts"].as_array_mut().unwrap().push(part),
                    _ => contents.push(json!({"role": "user", "parts": [part]})),
                }
            }
            Role::System => {}
        }
    }
    let mut body = json!({"contents": contents});
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system.join("\n\n")}]});
    }
    if !req.tools.is_empty() {
        body["tools"] = json!([{"functionDeclarations": req.tools.iter().map(|t| json!({"name": t.name, "description": t.description, "parameters": sanitize_schema(&t.parameters)})).collect::<Vec<_>>()}]);
    }
    let mut gen = json!({});
    if let Some(m) = req.max_tokens {
        gen["maxOutputTokens"] = json!(m);
    }
    if let Some(t) = req.temperature {
        gen["temperature"] = json!(t);
    }
    if gen.as_object().is_some_and(|o| !o.is_empty()) {
        body["generationConfig"] = gen;
    }
    body
}

#[derive(Default)]
pub struct Accumulator {
    pub text: String,
    calls: Vec<ToolCall>,
    usage: Option<Usage>,
    finish: Option<String>,
}

impl Accumulator {
    pub fn feed(&mut self, data: &str, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<(), ProviderError> {
        let v: Value = serde_json::from_str(data).map_err(|e| ProviderError::Parse(e.to_string()))?;
        if let Some(err) = v.get("error") {
            let code = err["code"].as_u64().unwrap_or(500) as u16;
            let body = err.to_string();
            return Err(super::http::map_status(code, RateInfo::default(), format!("{{\"error\":{body}}}")));
        }
        if let Some(parts) = v["candidates"][0]["content"]["parts"].as_array() {
            for p in parts {
                if let Some(fc) = p.get("functionCall") {
                    let meta = p.get("thoughtSignature").map(|s| json!({"thoughtSignature": s}));
                    self.calls.push(ToolCall {
                        id: format!("call_{}", self.calls.len()),
                        name: fc["name"].as_str().unwrap_or("").to_string(),
                        arguments: fc.get("args").cloned().unwrap_or_else(|| json!({})),
                        meta,
                    });
                } else if let Some(t) = p["text"].as_str().filter(|t| !t.is_empty()) {
                    if p["thought"] != true {
                        self.text.push_str(t);
                        on_delta(t);
                    }
                }
            }
        }
        if let Some(f) = v["candidates"][0]["finishReason"].as_str() {
            self.finish = Some(f.to_string());
        }
        if let Some(u) = v.get("usageMetadata") {
            self.usage = Some(Usage {
                input_tokens: u["promptTokenCount"].as_u64().unwrap_or(0),
                output_tokens: u["candidatesTokenCount"].as_u64().unwrap_or(0) + u["thoughtsTokenCount"].as_u64().unwrap_or(0),
            });
        }
        Ok(())
    }

    pub fn finish(self, rate: RateInfo) -> Completion {
        Completion { text: self.text, tool_calls: self.calls, usage: self.usage, finish_reason: self.finish, rate }
    }
}

#[async_trait]
impl Provider for GeminiClient {
    async fn stream_chat(&self, req: &ChatRequest, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
        let url = format!("{}?alt=sse", join_url(&self.base_url, &format!("models/{}:streamGenerateContent", req.model)));
        let resp = self.http.post(url).header("x-goog-api-key", &self.key).json(&build_body(req)).send().await.map_err(transport)?;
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
        Ok(acc.finish(rate))
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        let resp = self.http.get(format!("{}?pageSize=50", join_url(&self.base_url, "models"))).header("x-goog-api-key", &self.key).send().await.map_err(transport)?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let v: Value = resp.json().await.map_err(transport)?;
        let models: Vec<String> = v["models"].as_array().map(|a| a.iter().filter_map(|m| m["name"].as_str().map(|n| n.trim_start_matches("models/").to_string())).collect()).unwrap_or_default();
        Ok(TestReport { ok: true, message: format!("Connected ({} models listed)", models.len()), models })
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..8 {
            let mut rb = self.http.get(join_url(&self.base_url, "models")).query(&[("pageSize", "1000")]).header("x-goog-api-key", &self.key);
            if let Some(t) = &token {
                rb = rb.query(&[("pageToken", t.as_str())]);
            }
            let resp = rb.send().await.map_err(transport)?;
            if !resp.status().is_success() {
                return Err(error_from_response(resp).await);
            }
            let v: Value = resp.json().await.map_err(transport)?;
            let (page, next) = listing::parse_gemini_page(&v);
            out.extend(page);
            match next {
                Some(t) => token = Some(t),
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
    fn body_maps_roles_tools_and_strips_unsupported_schema_keys() {
        let call = ToolCall { id: "call_0".into(), name: "get_time".into(), arguments: json!({}), meta: Some(json!({"thoughtSignature": "sig123"})) };
        let req = ChatRequest {
            model: "gemini-x".into(),
            messages: vec![
                ChatMessage::system("sys"),
                ChatMessage::user("time?"),
                ChatMessage::assistant_with_calls("", vec![call.clone()]),
                ChatMessage::tool_result(&call, "noon"),
            ],
            tools: vec![ToolSpec { name: "get_time".into(), description: "d".into(), parameters: json!({"type":"object","additionalProperties":false,"properties":{"tz":{"type":"string","additionalProperties":false}}}) }],
            max_tokens: Some(256),
            ..Default::default()
        };
        let b = build_body(&req);
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(b["contents"][1]["parts"][0]["thoughtSignature"], "sig123");
        assert_eq!(b["contents"][2]["parts"][0]["functionResponse"]["name"], "get_time");
        let schema = &b["tools"][0]["functionDeclarations"][0]["parameters"];
        assert!(schema.get("additionalProperties").is_none() && schema["properties"]["tz"].get("additionalProperties").is_none());
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 256);
    }

    #[test]
    fn accumulates_text_calls_signature_and_usage_and_skips_thoughts() {
        let mut a = Accumulator::default();
        let mut seen = String::new();
        let mut on = |s: &str| seen.push_str(s);
        a.feed(r#"{"candidates":[{"content":{"parts":[{"text":"hmm","thought":true},{"text":"Hi "}]}}]}"#, &mut on).unwrap();
        a.feed(r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"get_time","args":{"tz":"UTC"}},"thoughtSignature":"abc"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":3,"thoughtsTokenCount":2}}"#, &mut on).unwrap();
        let c = a.finish(RateInfo::default());
        assert_eq!(seen, "Hi ");
        assert_eq!(c.tool_calls[0].arguments, json!({"tz":"UTC"}));
        assert_eq!(c.tool_calls[0].meta, Some(json!({"thoughtSignature":"abc"})));
        assert_eq!(c.usage, Some(Usage { input_tokens: 9, output_tokens: 5 }));
    }

    #[test]
    fn in_body_429_error_is_rate_limited() {
        let mut a = Accumulator::default();
        let e = a.feed(r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[{"retryDelay":"12s"}]}}"#, &mut |_| {}).unwrap_err();
        match e {
            ProviderError::RateLimited { retry_after_secs, .. } => assert_eq!(retry_after_secs, Some(12.0)),
            e => panic!("{e:?}"),
        }
    }
}
