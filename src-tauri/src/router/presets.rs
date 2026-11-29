//! Provider presets for the "Add provider" picker: a name, wire protocol, base URL and where to get a key. Nothing
//! here lists models: those always come live from the provider once a key is saved. Every preset speaks one of the
//! protocols Conduit already has a client for, so adding a provider never needs new code, only a base URL.

use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// gemini | anthropic | openai | openai_compat | ollama
    pub kind: &'static str,
    pub base_url: Option<&'static str>,
    /// Suggested tier; the person can change it.
    pub tier: &'static str,
    pub needs_key: bool,
    pub key_hint: &'static str,
    pub signup: &'static str,
    pub note: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset { id: "openai", label: "OpenAI", kind: "openai", base_url: None, tier: "paid", needs_key: true, key_hint: "sk-...", signup: "platform.openai.com/api-keys", note: "" },
    Preset { id: "anthropic", label: "Anthropic", kind: "anthropic", base_url: None, tier: "paid", needs_key: true, key_hint: "sk-ant-...", signup: "console.anthropic.com/settings/keys", note: "API key billing, not a Claude.ai subscription." },
    Preset { id: "gemini", label: "Google Gemini", kind: "gemini", base_url: None, tier: "free", needs_key: true, key_hint: "AIza...", signup: "aistudio.google.com/apikey", note: "A key without billing is the free tier." },
    Preset { id: "xai", label: "xAI (Grok)", kind: "openai_compat", base_url: Some("https://api.x.ai/v1"), tier: "paid", needs_key: true, key_hint: "xai-...", signup: "console.x.ai", note: "" },
    Preset { id: "deepseek", label: "DeepSeek", kind: "openai_compat", base_url: Some("https://api.deepseek.com/v1"), tier: "paid", needs_key: true, key_hint: "sk-...", signup: "platform.deepseek.com", note: "" },
    Preset { id: "openrouter", label: "OpenRouter (all models)", kind: "openai_compat", base_url: Some("https://openrouter.ai/api/v1"), tier: "paid", needs_key: true, key_hint: "sk-or-...", signup: "openrouter.ai/keys", note: "One key for hundreds of models. Set the tier to Free to route only zero-cost models." },
    Preset { id: "together", label: "Together AI", kind: "openai_compat", base_url: Some("https://api.together.xyz/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "api.together.ai/settings/api-keys", note: "" },
    Preset { id: "fireworks", label: "Fireworks AI", kind: "openai_compat", base_url: Some("https://api.fireworks.ai/inference/v1"), tier: "paid", needs_key: true, key_hint: "fw_...", signup: "fireworks.ai/account/api-keys", note: "" },
    Preset { id: "deepinfra", label: "DeepInfra", kind: "openai_compat", base_url: Some("https://api.deepinfra.com/v1/openai"), tier: "paid", needs_key: true, key_hint: "", signup: "deepinfra.com/dash/api_keys", note: "" },
    Preset { id: "hyperbolic", label: "Hyperbolic", kind: "openai_compat", base_url: Some("https://api.hyperbolic.xyz/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "app.hyperbolic.xyz/settings", note: "" },
    Preset { id: "huggingface", label: "Hugging Face Inference Providers", kind: "openai_compat", base_url: Some("https://router.huggingface.co/v1"), tier: "free", needs_key: true, key_hint: "hf_...", signup: "huggingface.co/settings/tokens", note: "Token needs the Inference Providers permission. Monthly free credits." },
    Preset { id: "moonshot", label: "Moonshot (Kimi)", kind: "openai_compat", base_url: Some("https://api.moonshot.ai/v1"), tier: "paid", needs_key: true, key_hint: "sk-...", signup: "platform.moonshot.ai", note: "" },
    Preset { id: "zai", label: "Z.ai (GLM)", kind: "openai_compat", base_url: Some("https://api.z.ai/api/paas/v4"), tier: "paid", needs_key: true, key_hint: "", signup: "z.ai/manage-apikey/apikey-list", note: "" },
    Preset { id: "siliconflow", label: "SiliconFlow", kind: "openai_compat", base_url: Some("https://api.siliconflow.com/v1"), tier: "paid", needs_key: true, key_hint: "sk-...", signup: "cloud.siliconflow.com", note: "" },
    Preset { id: "dashscope", label: "Alibaba Model Studio (Qwen)", kind: "openai_compat", base_url: Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"), tier: "paid", needs_key: true, key_hint: "sk-...", signup: "modelstudio.console.alibabacloud.com", note: "International endpoint." },
    Preset { id: "novita", label: "Novita AI", kind: "openai_compat", base_url: Some("https://api.novita.ai/v3/openai"), tier: "paid", needs_key: true, key_hint: "", signup: "novita.ai/settings/key-management", note: "" },
    Preset { id: "nous", label: "Nous Portal (Hermes)", kind: "openai_compat", base_url: Some("https://inference-api.nousresearch.com/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "portal.nousresearch.com", note: "Hermes and other Nous models." },
    Preset { id: "opencode-zen", label: "OpenCode Zen", kind: "openai_compat", base_url: Some("https://opencode.ai/zen/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "opencode.ai/zen", note: "Curated coding models." },
    Preset { id: "vercel", label: "Vercel AI Gateway", kind: "openai_compat", base_url: Some("https://ai-gateway.vercel.sh/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "vercel.com/ai-gateway", note: "" },
    Preset { id: "chutes", label: "Chutes", kind: "openai_compat", base_url: Some("https://llm.chutes.ai/v1"), tier: "paid", needs_key: true, key_hint: "cpk_...", signup: "chutes.ai", note: "" },
    Preset { id: "venice", label: "Venice", kind: "openai_compat", base_url: Some("https://api.venice.ai/api/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "venice.ai/settings/api", note: "" },
    Preset { id: "parasail", label: "Parasail", kind: "openai_compat", base_url: Some("https://api.parasail.io/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "saas.parasail.io", note: "" },
    Preset { id: "featherless", label: "Featherless", kind: "openai_compat", base_url: Some("https://api.featherless.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "featherless.ai", note: "" },
    Preset { id: "lambda", label: "Lambda Inference", kind: "openai_compat", base_url: Some("https://api.lambda.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "cloud.lambda.ai/api-keys", note: "" },
    Preset { id: "scaleway", label: "Scaleway Generative APIs", kind: "openai_compat", base_url: Some("https://api.scaleway.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "console.scaleway.com/iam/api-keys", note: "EU-hosted." },
    Preset { id: "inception", label: "Inception (Mercury)", kind: "openai_compat", base_url: Some("https://api.inceptionlabs.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "platform.inceptionlabs.ai", note: "" },
    Preset { id: "groq", label: "Groq (second account / paid)", kind: "openai_compat", base_url: Some("https://api.groq.com/openai/v1"), tier: "free", needs_key: true, key_hint: "gsk_...", signup: "console.groq.com/keys", note: "" },
    Preset { id: "mistral", label: "Mistral (second account / paid)", kind: "openai_compat", base_url: Some("https://api.mistral.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "console.mistral.ai/api-keys", note: "" },
    Preset { id: "cerebras", label: "Cerebras", kind: "openai_compat", base_url: Some("https://api.cerebras.ai/v1"), tier: "paid", needs_key: true, key_hint: "csk-...", signup: "cloud.cerebras.ai", note: "" },
    Preset { id: "sambanova", label: "SambaNova", kind: "openai_compat", base_url: Some("https://api.sambanova.ai/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "cloud.sambanova.ai/apis", note: "" },
    Preset { id: "nvidia", label: "NVIDIA NIM (second account)", kind: "openai_compat", base_url: Some("https://integrate.api.nvidia.com/v1"), tier: "free", needs_key: true, key_hint: "nvapi-...", signup: "build.nvidia.com", note: "" },
    Preset { id: "cohere", label: "Cohere", kind: "openai_compat", base_url: Some("https://api.cohere.ai/compatibility/v1"), tier: "paid", needs_key: true, key_hint: "", signup: "dashboard.cohere.com/api-keys", note: "Compatibility API; if the model list is empty, add a model id by hand." },
    Preset { id: "lmstudio", label: "LM Studio (local server)", kind: "openai_compat", base_url: Some("http://localhost:1234/v1"), tier: "local", needs_key: false, key_hint: "", signup: "lmstudio.ai", note: "Start the local server in LM Studio first." },
    Preset { id: "llamacpp", label: "llama.cpp server (local)", kind: "openai_compat", base_url: Some("http://localhost:8080/v1"), tier: "local", needs_key: false, key_hint: "", signup: "github.com/ggml-org/llama.cpp", note: "llama-server serves one loaded model." },
    Preset { id: "vllm", label: "vLLM (local or remote)", kind: "openai_compat", base_url: Some("http://localhost:8000/v1"), tier: "local", needs_key: false, key_hint: "", signup: "docs.vllm.ai", note: "" },
    Preset { id: "ollama", label: "Ollama (local)", kind: "ollama", base_url: Some("http://localhost:11434"), tier: "local", needs_key: false, key_hint: "", signup: "ollama.com", note: "Installed models are discovered automatically." },
    Preset { id: "custom", label: "Other OpenAI-compatible endpoint", kind: "openai_compat", base_url: None, tier: "paid", needs_key: false, key_hint: "", signup: "", note: "Any server that serves /chat/completions and /models." },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn presets_are_unique_valid_and_only_use_kinds_the_router_can_build() {
        let mut ids = HashSet::new();
        for p in PRESETS {
            assert!(ids.insert(p.id), "duplicate preset {}", p.id);
            assert!(["gemini", "anthropic", "openai", "openai_compat", "ollama"].contains(&p.kind), "{}", p.id);
            assert!(["free", "subscription", "local", "paid"].contains(&p.tier), "{}", p.id);
            if let Some(u) = p.base_url {
                assert!(u.starts_with("http://") || u.starts_with("https://"), "{}", p.id);
                assert!(!u.ends_with('/'), "{} base URLs must not end with a slash", p.id);
            }
            // A custom OpenAI-compatible server and Ollama need a URL; presets that omit it must be the built-in kinds.
            if p.base_url.is_none() {
                assert!(p.id == "custom" || ["openai", "anthropic", "gemini"].contains(&p.kind), "{}", p.id);
            }
            if p.tier == "local" {
                assert!(!p.needs_key, "{}", p.id);
            }
        }
        assert!(PRESETS.len() >= 30);
    }
}
