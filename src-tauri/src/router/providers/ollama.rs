//! Ollama native `/api/chat` client (NDJSON streaming). No key; `test` lists installed models.

use super::http::{client, error_from_response, join_url, transport, IDLE_TIMEOUT};
use super::{Provider, ProviderError, TestReport};
use crate::router::types::*;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};

pub struct OllamaClient {
    base_url: String,
    http: reqwest::Client,
}

impl OllamaClient {
    pub fn new(base_url: String) -> Self {
        Self { base_url, http: client() }
    }
}

pub fn build_body(req: &ChatRequest) -> Value {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| match m.role {
            Role::Assistant if !m.tool_calls.is_empty() => json!({
                "role": "assistant", "content": m.content,
                "tool_calls": m.tool_calls.iter().map(|c| json!({"function": {"name": c.name, "arguments": c.arguments}})).collect::<Vec<_>>()
            }),
            Role::Tool => json!({"role": "tool", "content": m.content, "tool_name": m.name}),
            Role::System => json!({"role": "system", "content": m.content}),
            Role::User => json!({"role": "user", "content": m.content}),
            Role::Assistant => json!({"role": "assistant", "content": m.content}),
        })
        .collect();
    let mut body = json!({"model": req.model, "messages": messages, "stream": true});
    if !req.tools.is_empty() {
        body["tools"] = req.tools.iter().map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.parameters}})).collect();
    }
    let mut opts = json!({});
    if let Some(m) = req.max_tokens {
        opts["num_predict"] = json!(m);
    }
    if let Some(t) = req.temperature {
        opts["temperature"] = json!(t);
    }
    if opts.as_object().is_some_and(|o| !o.is_empty()) {
        body["options"] = opts;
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
    pub fn feed_line(&mut self, line: &str, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<(), ProviderError> {
        if line.trim().is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_str(line).map_err(|e| ProviderError::Parse(e.to_string()))?;
        if let Some(e) = v["error"].as_str() {
            return Err(ProviderError::Http { status: 500, body: e.to_string() });
        }
        if let Some(t) = v["message"]["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            on_delta(t);
        }
        if let Some(calls) = v["message"]["tool_calls"].as_array() {
            for c in calls {
                self.calls.push(ToolCall {
                    id: format!("call_{}", self.calls.len()),
                    name: c["function"]["name"].as_str().unwrap_or("").to_string(),
                    arguments: c["function"].get("arguments").cloned().unwrap_or_else(|| json!({})),
                    meta: None,
                });
            }
        }
        if v["done"] == true {
            self.finish = v["done_reason"].as_str().map(String::from).or(Some("stop".into()));
            self.usage = Some(Usage { input_tokens: v["prompt_eval_count"].as_u64().unwrap_or(0), output_tokens: v["eval_count"].as_u64().unwrap_or(0) });
        }
        Ok(())
    }

    pub fn finish(self) -> Completion {
        Completion { text: self.text, tool_calls: self.calls, usage: self.usage, finish_reason: self.finish, rate: RateInfo::default() }
    }
}

#[async_trait]
impl Provider for OllamaClient {
    async fn stream_chat(&self, req: &ChatRequest, on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
        let resp = self
            .http
            .post(join_url(&self.base_url, "api/chat"))
            .json(&build_body(req))
            .send()
            .await
            .map_err(|e| ProviderError::Transport(format!("Ollama not reachable at {} ({})", self.base_url, e.without_url())))?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let mut stream = resp.bytes_stream();
        let (mut buf, mut acc) = (Vec::<u8>::new(), Accumulator::default());
        loop {
            let next = tokio::time::timeout(IDLE_TIMEOUT, stream.next()).await.map_err(|_| ProviderError::Transport("stream stalled".into()))?;
            let Some(chunk) = next else { break };
            buf.extend_from_slice(&chunk.map_err(transport)?);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                acc.feed_line(&String::from_utf8_lossy(&line), &mut *on_delta)?;
            }
        }
        if !buf.is_empty() {
            acc.feed_line(&String::from_utf8_lossy(&buf), &mut *on_delta)?;
        }
        Ok(acc.finish())
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        let resp = self
            .http
            .get(join_url(&self.base_url, "api/tags"))
            .send()
            .await
            .map_err(|e| ProviderError::Transport(format!("Ollama not reachable at {} ({})", self.base_url, e.without_url())))?;
        if !resp.status().is_success() {
            return Err(error_from_response(resp).await);
        }
        let v: Value = resp.json().await.map_err(transport)?;
        let models: Vec<String> = v["models"].as_array().map(|a| a.iter().filter_map(|m| m["name"].as_str().map(String::from)).collect()).unwrap_or_default();
        Ok(TestReport { ok: true, message: format!("Ollama is up ({} models installed)", models.len()), models })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::testserver::*;

    #[test]
    fn accumulates_ndjson_with_tool_call_and_usage() {
        let mut a = Accumulator::default();
        let mut seen = String::new();
        let mut on = |s: &str| seen.push_str(s);
        a.feed_line(r#"{"message":{"role":"assistant","content":"Hel"},"done":false}"#, &mut on).unwrap();
        a.feed_line(r#"{"message":{"content":"lo","tool_calls":[{"function":{"name":"get_time","arguments":{"tz":"UTC"}}}]},"done":false}"#, &mut on).unwrap();
        a.feed_line(r#"{"message":{"content":""},"done":true,"done_reason":"stop","prompt_eval_count":4,"eval_count":6}"#, &mut on).unwrap();
        let c = a.finish();
        assert_eq!(seen, "Hello");
        assert_eq!(c.tool_calls[0].arguments, json!({"tz":"UTC"}));
        assert_eq!(c.usage, Some(Usage { input_tokens: 4, output_tokens: 6 }));
    }

    #[tokio::test]
    async fn streams_and_lists_models_over_http() {
        let nd = "{\"message\":{\"content\":\"a\"},\"done\":false}\n{\"message\":{\"content\":\"b\"},\"done\":true,\"eval_count\":2}\n";
        let srv = serve(vec![http_response("200 OK", &[("content-type", "application/x-ndjson")], nd)]).await;
        let c = OllamaClient::new(srv.base_url.clone());
        let mut out = String::new();
        let comp = c.stream_chat(&ChatRequest { model: "m".into(), messages: vec![ChatMessage::user("x")], ..Default::default() }, &mut |d| out.push_str(d)).await.unwrap();
        assert_eq!((out.as_str(), comp.usage.unwrap().output_tokens), ("ab", 2));

        let tags = serve(vec![http_response("200 OK", &[], r#"{"models":[{"name":"qwen2.5-coder:14b"},{"name":"llama3.2:3b"}]}"#)]).await;
        let rep = OllamaClient::new(tags.base_url.clone()).test().await.unwrap();
        assert_eq!(rep.models, ["qwen2.5-coder:14b", "llama3.2:3b"]);
    }

    #[tokio::test]
    async fn unreachable_ollama_has_a_helpful_error() {
        let c = OllamaClient::new("http://127.0.0.1:1".into());
        let e = c.test().await.unwrap_err();
        assert!(e.to_string().contains("not reachable"), "{e}");
    }
}
