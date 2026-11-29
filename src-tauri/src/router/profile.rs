//! Turns a freshly listed model into what the router needs: is it a chat model, what can it do, how good is it, and
//! which Auto modes should consider it. Providers publish ids and (sometimes) a few capability flags but never a
//! quality score, so the score is a transparent name-based heuristic, not a benchmark. It only orders models inside the
//! router; an explicit pick in the model picker always wins over it.

use super::providers::DiscoveredModel;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub chat: bool,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub context: i64,
    pub roles: Vec<String>,
    pub quality: i64,
}

/// Substrings that mark models that are not text-chat models (embeddings, speech, image and video generation...).
const NON_CHAT: &[&str] = &[
    "embed", "speech", "transcri", "moderation", "guard", "dall-e", "dalle", "imagen", "diffusion", "sdxl", "midjourney", "-image", "image-", "realtime", "audio", "babbage", "davinci", "curie",
    "computer-use", "robotics", "lyria", "musicgen",
];
/// Short names that would false-positive as substrings ("ocr" inside "democratic"), so they must be whole tokens.
const NON_CHAT_TOKENS: &[&str] = &["tts", "ocr", "veo", "sora", "clip", "siglip", "flux", "whisper", "rerank", "bge", "e5"];

const UP: &[(&str, i64)] = &[
    ("opus", 22), ("ultra", 20), ("pro", 14), ("max", 14), ("sonnet", 12), ("large", 8), ("plus", 6), ("reasoner", 10), ("reasoning", 10), ("thinking", 10), ("think", 8), ("r1", 10), ("o1", 12), ("o3", 12), ("o4", 12),
];
const DOWN: &[(&str, i64)] = &[("nano", -20), ("tiny", -25), ("lite", -14), ("mini", -12), ("haiku", -10), ("instant", -10), ("small", -8), ("flash", -4), ("distill", -6)];
const CODING: &[&str] = &["code", "coder", "codestral", "devstral", "codex", "coding"];
const REASONING: &[&str] = &["reason", "reasoner", "reasoning", "think", "thinking", "r1", "o1", "o3", "o4"];

fn size_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // "70b", "3.8b", "120b" standing alone: "a35b" (active params) and "8x7b" (experts) are deliberately not matched.
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[^a-z0-9.])(\d+(?:\.\d+)?)b(?:[^a-z]|$)").unwrap())
}

fn tokens(id: &str) -> HashSet<String> {
    id.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(String::from).collect()
}

/// Largest standalone parameter count in the id, in billions.
fn params_b(id: &str) -> Option<f64> {
    size_re().captures_iter(id).filter_map(|c| c[1].parse::<f64>().ok()).fold(None, |m, v| Some(m.map_or(v, |x: f64| x.max(v))))
}

pub fn classify(d: &DiscoveredModel) -> Profile {
    let id = d.id.to_lowercase();
    let tok = tokens(&id);
    let chat = d.chat.unwrap_or_else(|| !NON_CHAT.iter().any(|n| id.contains(n)) && !NON_CHAT_TOKENS.iter().any(|t| tok.contains(*t)));

    let mut q: i64 = 50;
    q += UP.iter().filter(|(t, _)| tok.contains(*t)).map(|(_, v)| v).max().copied().unwrap_or(0);
    q += DOWN.iter().filter(|(t, _)| tok.contains(*t)).map(|(_, v)| v).min().copied().unwrap_or(0);
    if let Some(b) = params_b(&id) {
        q += match b {
            b if b <= 3.0 => -22,
            b if b <= 9.0 => -14,
            b if b <= 20.0 => -6,
            b if b <= 40.0 => 0,
            b if b <= 90.0 => 8,
            b if b <= 250.0 => 14,
            _ => 18,
        };
    }
    let quality = q.clamp(5, 95);

    let code = CODING.iter().any(|t| tok.contains(*t));
    let think = REASONING.iter().any(|t| tok.contains(*t));
    let mut roles = Vec::new();
    if quality <= 72 {
        roles.push("fast".to_string());
    }
    if quality >= 40 || code {
        roles.push("coding".to_string());
    }
    if quality >= 62 || think {
        roles.push("reasoning".to_string());
    }
    if roles.is_empty() {
        roles.push("fast".into());
    }
    Profile { chat, tools: d.tools, vision: d.vision, context: d.context.unwrap_or(0), roles, quality }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str) -> Profile {
        classify(&DiscoveredModel::bare(id))
    }

    #[test]
    fn non_chat_models_are_recognised_by_name_unless_the_provider_says_otherwise() {
        for id in ["text-embedding-3-large", "whisper-large-v3", "gpt-4o-mini-tts", "dall-e-3", "llama-guard-4-12b", "bge-m3", "gemini-2.5-flash-image"] {
            assert!(!p(id).chat, "{id}");
        }
        for id in ["gpt-4.1", "claude-sonnet-4-5", "llama-3.3-70b-versatile", "qwen2.5-coder:14b", "gemini-2.5-flash"] {
            assert!(p(id).chat, "{id}");
        }
        let mut d = DiscoveredModel::bare("weird-embed-name");
        d.chat = Some(true);
        assert!(classify(&d).chat, "an explicit provider flag beats the name");
        d.chat = Some(false);
        d.id = "plain-name".into();
        assert!(!classify(&d).chat);
    }

    #[test]
    fn quality_orders_big_above_mid_above_small() {
        let (big, mid, small) = (p("some-vendor-opus-9").quality, p("some-vendor-flash").quality, p("some-vendor-nano").quality);
        assert!(big > mid && mid > small, "{big} {mid} {small}");
        assert!(p("llama-3.3-70b").quality > p("llama-3.2-3b").quality);
        assert!(p("gpt-oss-120b").quality > p("gpt-oss-20b").quality);
        // Mixture-of-experts "active parameter" and "8x7b" fragments are not mistaken for the model size.
        assert_eq!(params_b("qwen3-coder-480b-a35b"), Some(480.0));
        assert_eq!(params_b("mixtral-8x7b"), None);
        assert_eq!(params_b("gemma-3-27b-it"), Some(27.0));
        assert_eq!(params_b("qwen2.5-coder:14b"), Some(14.0));
        assert_eq!(params_b("gpt-4.1"), None);
    }

    #[test]
    fn roles_cover_every_auto_mode_sensibly() {
        let small = p("tiny-3b");
        assert_eq!(small.roles, ["fast"]);
        let coder = p("acme-coder-14b");
        assert!(coder.roles.contains(&"coding".to_string()));
        let top = p("acme-pro-reasoner-405b");
        assert!(top.roles.contains(&"reasoning".to_string()) && top.roles.contains(&"coding".to_string()) && !top.roles.contains(&"fast".to_string()));
        // Every classified model gets at least one role, so nothing is invisible to Auto.
        for id in ["x", "nano", "o3", "a-b-c-1b"] {
            assert!(!p(id).roles.is_empty(), "{id}");
        }
    }

    #[test]
    fn quality_is_clamped() {
        assert!((5..=95).contains(&p("tiny-nano-lite-mini-1b").quality));
        assert!((5..=95).contains(&p("ultra-opus-max-pro-900b").quality));
    }

    #[test]
    fn provider_capabilities_pass_through_untouched() {
        let d = DiscoveredModel { id: "m".into(), name: "m".into(), context: Some(200_000), tools: Some(false), vision: Some(true), free: None, chat: None };
        let pr = classify(&d);
        assert_eq!((pr.context, pr.tools, pr.vision), (200_000, Some(false), Some(true)));
    }
}
