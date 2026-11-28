//! Editable seed data for free-tier providers. Idempotent per `seed_id`; rows the user has edited are never touched.
//!
//! IMPORTANT: free-tier numbers change without notice. Every figure below is `verified = false` (not confirmed
//! against an official per-model table) and states its scope (per-model vs. per-key) in `source_note`. The UI shows an
//! "unverified" badge until the user edits the limits (which marks them confirmed). Rate-limit response
//! headers also correct the counters at runtime.
//! Research date: 2026-11-27.

use super::quota::WindowType;
use crate::db::{Database, DbResult, NewAccount, NewModel};

struct SeedModel {
    model_id: &'static str,
    display: &'static str,
    window: WindowType,
    limit: i64,
    rpm: i64,
    tpm: i64,
    context: i64,
    roles: &'static [&'static str],
    priority: i64,
    quality: i64,
    note: &'static str,
}

struct SeedAccount {
    seed_id: &'static str,
    kind: &'static str,
    label: &'static str,
    tier: &'static str,
    keyring_key: Option<&'static str>,
    base_url: Option<&'static str>,
    enabled: bool,
    notes: &'static str,
    models: &'static [SeedModel],
}

const GEMINI_NOTE: &str = "UNVERIFIED. Per model, per project (resets midnight PT). Check aistudio.google.com/rate-limit.";
const GROQ_NOTE: &str = "UNVERIFIED. Per model, per org (RPM/RPD/TPM/TPD). Headers update live counters.";
const OR_NOTE: &str = "UNVERIFIED. Per key, shared across all free routes: 20 RPM, 50 RPD (1,000 RPD after $10 lifetime top-up).";
const MISTRAL_NOTE: &str = "UNVERIFIED. Per key (Experiment plan): ~1 req/s, 500K TPM, 1B tokens/month.";
const NVIDIA_NOTE: &str = "UNVERIFIED. Per key: ~40 RPM (varies by model and traffic). No fixed daily cap published.";
const GITHUB_NOTE: &str = "UNVERIFIED. Per key (GitHub PAT), per model tier: ~10-15 RPM, ~50-150 RPD depending on model.";
const COHERE_NOTE: &str = "UNVERIFIED. Per key (trial): 20 RPM, 1,000 requests/month shared across models.";
const CEREBRAS_NOTE: &str = "UNVERIFIED. Per model, per key (trial credits): ~30 RPM, 60K TPM.";
const SAMBANOVA_NOTE: &str = "UNVERIFIED. Per key ($5 / 3-month trial credits): ~20 RPM.";

static SEEDS: &[SeedAccount] = &[
    SeedAccount {
        seed_id: "gemini-free",
        kind: "gemini",
        label: "Gemini Free",
        tier: "free",
        keyring_key: Some("provider:gemini-free"),
        base_url: None,
        enabled: true,
        notes: "Key from aistudio.google.com (no card). Limits are per model, per project. Free-tier prompts may be used for training outside UK/EU/EEA.",
        models: &[
            SeedModel { model_id: "gemini-3.8-flash", display: "Gemini 3.8 Flash", window: WindowType::Rpd, limit: 1_500, rpm: 10, tpm: 0, context: 1_000_000, roles: &["coding", "reasoning"], priority: 10, quality: 80, note: GEMINI_NOTE },
            SeedModel { model_id: "gemini-3.6-flash", display: "Gemini 3.6 Flash", window: WindowType::Rpd, limit: 1_500, rpm: 10, tpm: 0, context: 1_000_000, roles: &["fast", "coding"], priority: 11, quality: 72, note: GEMINI_NOTE },
            SeedModel { model_id: "gemini-3.5-flash-lite", display: "Gemini 3.5 Flash-Lite", window: WindowType::Rpd, limit: 1_500, rpm: 15, tpm: 0, context: 1_000_000, roles: &["fast"], priority: 12, quality: 55, note: GEMINI_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "groq-free",
        kind: "openai_compat",
        label: "Groq Free",
        tier: "free",
        keyring_key: Some("provider:groq-free"),
        base_url: Some("https://api.groq.com/openai/v1"),
        enabled: true,
        notes: "Key from console.groq.com (no card). Limits are per model, per org. Legacy Llama 3.1/3.3 free-tier models were retired in Aug 2026.",
        models: &[
            SeedModel { model_id: "openai/gpt-oss-120b", display: "GPT-OSS 120B (Groq)", window: WindowType::Rpd, limit: 1_000, rpm: 30, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 20, quality: 75, note: GROQ_NOTE },
            SeedModel { model_id: "qwen/qwen3.8-27b", display: "Qwen 3.8 27B (Groq)", window: WindowType::Rpd, limit: 1_000, rpm: 30, tpm: 0, context: 131_072, roles: &["fast", "coding"], priority: 21, quality: 68, note: GROQ_NOTE },
            SeedModel { model_id: "openai/gpt-oss-20b", display: "GPT-OSS 20B (Groq)", window: WindowType::Rpd, limit: 1_000, rpm: 30, tpm: 0, context: 131_072, roles: &["fast"], priority: 22, quality: 52, note: GROQ_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "openrouter-free",
        kind: "openai_compat",
        label: "OpenRouter Free",
        tier: "free",
        keyring_key: Some("provider:openrouter-free"),
        base_url: Some("https://openrouter.ai/api/v1"),
        enabled: true,
        notes: "Key from openrouter.ai. Uses the `openrouter/free` auto-router to pick an available zero-cost model supporting your request features (tools, vision, etc.).",
        models: &[
            SeedModel { model_id: "openrouter/free", display: "OpenRouter Free Router (Auto)", window: WindowType::Rpd, limit: 50, rpm: 20, tpm: 0, context: 200_000, roles: &["fast", "coding", "reasoning"], priority: 30, quality: 65, note: OR_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "mistral-free",
        kind: "openai_compat",
        label: "Mistral Free",
        tier: "free",
        keyring_key: Some("provider:mistral-free"),
        base_url: Some("https://api.mistral.ai/v1"),
        enabled: true,
        notes: "Free 'Experiment' plan (phone verification required; prompts may be used for training). `-latest` aliases auto-resolve to current releases.",
        models: &[
            SeedModel { model_id: "mistral-small-latest", display: "Mistral Small (Latest)", window: WindowType::Rpm, limit: 60, rpm: 60, tpm: 500_000, context: 128_000, roles: &["fast", "coding"], priority: 40, quality: 58, note: MISTRAL_NOTE },
            SeedModel { model_id: "codestral-latest", display: "Codestral (Latest)", window: WindowType::Rpd, limit: 2_000, rpm: 30, tpm: 0, context: 256_000, roles: &["coding"], priority: 41, quality: 65, note: "UNVERIFIED. Per key (Codestral free tier): 30 RPM, 2,000 RPD." },
        ],
    },
    SeedAccount {
        seed_id: "nvidia-nim-free",
        kind: "openai_compat",
        label: "NVIDIA NIM Free",
        tier: "free",
        keyring_key: Some("provider:nvidia-nim-free"),
        base_url: Some("https://integrate.api.nvidia.com/v1"),
        enabled: true,
        notes: "Key from build.nvidia.com. Free developer tier with ~40 RPM per key across hosted open-weight models.",
        models: &[
            SeedModel { model_id: "nvidia/nemotron-3-ultra", display: "Nemotron 3 Ultra (NIM)", window: WindowType::Rpm, limit: 40, rpm: 40, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 45, quality: 72, note: NVIDIA_NOTE },
            SeedModel { model_id: "openai/gpt-oss-120b", display: "GPT-OSS 120B (NIM)", window: WindowType::Rpm, limit: 40, rpm: 40, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 46, quality: 74, note: NVIDIA_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "github-models",
        kind: "openai_compat",
        label: "GitHub Models",
        tier: "free",
        keyring_key: Some("provider:github-models"),
        base_url: Some("https://models.github.ai/inference"),
        enabled: true,
        notes: "Use a GitHub Personal Access Token (PAT) with `models:read` scope. Limits are per key, per model tier.",
        models: &[
            SeedModel { model_id: "openai/gpt-4.1-mini", display: "GPT-4.1 Mini (GitHub)", window: WindowType::Rpd, limit: 150, rpm: 15, tpm: 0, context: 128_000, roles: &["fast", "coding"], priority: 48, quality: 66, note: GITHUB_NOTE },
            SeedModel { model_id: "openai/gpt-4.1", display: "GPT-4.1 (GitHub)", window: WindowType::Rpd, limit: 50, rpm: 10, tpm: 0, context: 128_000, roles: &["coding", "reasoning"], priority: 49, quality: 78, note: GITHUB_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "cohere-trial",
        kind: "openai_compat",
        label: "Cohere Free Trial",
        tier: "free",
        keyring_key: Some("provider:cohere-trial"),
        base_url: Some("https://api.cohere.ai/compatibility/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. Trial key from dashboard.cohere.com: 20 RPM, 1,000 requests/month shared across all models.",
        models: &[
            SeedModel { model_id: "command-a-03-2025", display: "Command A (Cohere)", window: WindowType::Rpm, limit: 20, rpm: 20, tpm: 0, context: 256_000, roles: &["fast", "coding"], priority: 55, quality: 65, note: COHERE_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "cerebras-trial",
        kind: "openai_compat",
        label: "Cerebras (trial credits)",
        tier: "free",
        keyring_key: Some("provider:cerebras-trial"),
        base_url: Some("https://api.cerebras.ai/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. No renewing free tier—only $5 free-trial credits. Enable if you have active credits.",
        models: &[
            SeedModel { model_id: "gpt-oss-120b", display: "GPT-OSS 120B (Cerebras)", window: WindowType::Rpm, limit: 30, rpm: 30, tpm: 60_000, context: 131_072, roles: &["coding", "reasoning"], priority: 60, quality: 74, note: CEREBRAS_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "sambanova-trial",
        kind: "openai_compat",
        label: "SambaNova (trial credits)",
        tier: "free",
        keyring_key: Some("provider:sambanova-trial"),
        base_url: Some("https://api.sambanova.ai/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. $5 trial credits valid for 3 months from cloud.sambanova.ai.",
        models: &[
            SeedModel { model_id: "gpt-oss-120b", display: "GPT-OSS 120B (SambaNova)", window: WindowType::Rpm, limit: 20, rpm: 20, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 61, quality: 74, note: SAMBANOVA_NOTE },
            SeedModel { model_id: "deepseek-v3.2", display: "DeepSeek V3.2 (SambaNova)", window: WindowType::Rpm, limit: 20, rpm: 20, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 62, quality: 76, note: SAMBANOVA_NOTE },
        ],
    },
    SeedAccount {
        seed_id: "ollama-local",
        kind: "ollama",
        label: "Local Ollama",
        tier: "local",
        keyring_key: None,
        base_url: Some("http://localhost:11434"),
        enabled: true,
        notes: "Click Test to list the models you have installed and add them here.",
        models: &[
            SeedModel { model_id: "qwen2.5-coder:14b", display: "Qwen 2.5 Coder 14B", window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, context: 32_768, roles: &["fast", "coding"], priority: 80, quality: 45, note: "Placeholder local model. Click Test to sync installed Ollama models." },
        ],
    },
    SeedAccount {
        seed_id: "mock-offline",
        kind: "mock",
        label: "Offline Mock",
        tier: "local",
        keyring_key: None,
        base_url: None,
        enabled: false,
        notes: "Built-in fake model for trying the chat panel with no network or keys. Enable it, then ask 'what time is it?' to see a tool call.",
        models: &[
            SeedModel { model_id: "mock-1", display: "Offline Mock", window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, context: 32_000, roles: &["fast", "coding", "reasoning"], priority: 1000, quality: 1, note: "Built in." },
        ],
    },
];

pub fn seed_defaults(db: &Database) -> DbResult<()> {
    for s in SEEDS {
        if db.kv_get(&format!("seed.deleted.{}", s.seed_id))?.is_some() {
            continue;
        }
        let acct = match db.account_by_seed(s.seed_id)? {
            Some(a) => a,
            None => db.insert_account(&NewAccount {
                kind: s.kind,
                label: s.label,
                tier: s.tier,
                keyring_key: s.keyring_key,
                base_url: s.base_url,
                is_custom: false,
                enabled: s.enabled,
                seed_id: Some(s.seed_id),
                notes: s.notes,
            })?,
        };
        for m in s.models {
            if db.find_model(&acct.id, m.model_id)?.is_some() {
                continue;
            }
            db.insert_model(&NewModel {
                account_id: &acct.id,
                model_id: m.model_id,
                display_name: m.display,
                window_type: m.window,
                limit: m.limit,
                rpm_limit: m.rpm,
                tpm_limit: m.tpm,
                tools: true,
                vision: false,
                context: m.context,
                roles: m.roles,
                priority: m.priority,
                quality: m.quality,
                verified: m.window == WindowType::Unlimited, // nothing to verify when there is no limit
                source_note: m.note,
            })?;
        }
    }
    Ok(())
}