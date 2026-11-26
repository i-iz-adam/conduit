//! Editable seed data for free-tier providers. Idempotent per `seed_id`; rows the user has edited are never touched.
//!
//! IMPORTANT: free-tier numbers change without notice. Every figure below is `verified = false` (not confirmed
//! against an official per-model table) and says where it came from in `source_note`. The UI shows an
//! "unverified" badge until the user edits the limits (which marks them confirmed). Rate-limit response
//! headers also correct the counters at runtime.
//! Research date: 2026-11-25.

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

const GEMINI_NOTE: &str = "UNVERIFIED. Google no longer publishes a fixed free-tier table (limits are per project, shown only in AI Studio). Model ids and any per-minute figure come from a third-party measurement dated 2026-10-25; the daily figure is a placeholder. Check aistudio.google.com/rate-limit and edit.";
const GROQ_NOTE: &str = "UNVERIFIED against the live console. Per-model limits as quoted from console.groq.com/docs/rate-limits by a secondary source on 2026-07-25 (limits are per model, per organization).";
const OR_NOTE: &str = "UNVERIFIED. Secondary sources (2026-06/07): any :free model is 20 requests/min; 50 requests/day until you have bought credits, 1000/day after. The daily cap may be shared across all :free models while this app tracks each row separately; the real 429 will correct it. The list of :free models churns, so edit or add models.";

static SEEDS: &[SeedAccount] = &[
    SeedAccount {
        seed_id: "gemini-free",
        kind: "gemini",
        label: "Gemini Free",
        tier: "free",
        keyring_key: Some("provider:gemini-free"),
        base_url: None,
        enabled: true,
        notes: "Get a key at aistudio.google.com. Free-tier prompts may be used by Google to improve products. Older gemini-2.5 model ids were replaced because Google reported retiring them in October 2026.",
        models: &[
            SeedModel { model_id: "gemini-3.5-flash", display: "Gemini 3.5 Flash", window: WindowType::Rpd, limit: 250, rpm: 5, tpm: 0, context: 1_000_000, roles: &["fast", "coding"], priority: 10, quality: 65, note: GEMINI_NOTE },
            SeedModel { model_id: "gemini-3.5-flash-lite", display: "Gemini 3.5 Flash-Lite", window: WindowType::Rpd, limit: 1000, rpm: 15, tpm: 0, context: 1_000_000, roles: &["fast"], priority: 12, quality: 45, note: GEMINI_NOTE },
            SeedModel { model_id: "gemini-3.6-flash", display: "Gemini 3.6 Flash", window: WindowType::Rpd, limit: 20, rpm: 0, tpm: 0, context: 1_000_000, roles: &["coding", "reasoning"], priority: 11, quality: 75, note: GEMINI_NOTE },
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
        notes: "Key from console.groq.com, no card needed. Groq's headers report the DAILY request budget in x-ratelimit-*-requests and the per-minute token budget in x-ratelimit-*-tokens.",
        models: &[
            SeedModel { model_id: "llama-3.3-70b-versatile", display: "Llama 3.3 70B (Groq)", window: WindowType::Rpd, limit: 1000, rpm: 30, tpm: 12_000, context: 131_072, roles: &["fast", "coding"], priority: 20, quality: 60, note: GROQ_NOTE },
            SeedModel { model_id: "openai/gpt-oss-120b", display: "GPT-OSS 120B (Groq)", window: WindowType::Rpd, limit: 1000, rpm: 30, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 21, quality: 70, note: GROQ_NOTE },
            SeedModel { model_id: "llama-3.1-8b-instant", display: "Llama 3.1 8B (Groq)", window: WindowType::Rpd, limit: 14_400, rpm: 30, tpm: 0, context: 131_072, roles: &["fast"], priority: 22, quality: 35, note: GROQ_NOTE },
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
        notes: "Key from openrouter.ai. Only model ids ending in :free cost nothing.",
        models: &[
            SeedModel { model_id: "openai/gpt-oss-120b:free", display: "GPT-OSS 120B (OpenRouter free)", window: WindowType::Rpd, limit: 50, rpm: 20, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 30, quality: 68, note: OR_NOTE },
            SeedModel { model_id: "meta-llama/llama-3.3-70b-instruct:free", display: "Llama 3.3 70B (OpenRouter free)", window: WindowType::Rpd, limit: 50, rpm: 20, tpm: 0, context: 131_072, roles: &["fast", "coding"], priority: 31, quality: 58, note: OR_NOTE },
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
        notes: "Free 'Experiment' plan; prompts may be used to improve models.",
        models: &[SeedModel { model_id: "mistral-small-latest", display: "Mistral Small (free)", window: WindowType::Rpm, limit: 2, rpm: 0, tpm: 500_000, context: 128_000, roles: &["fast"], priority: 40, quality: 50, note: "UNVERIFIED. Secondary source (a free-LLM gateway README, checked 2026-06): 2 requests/min, 500K tokens/min, 1B tokens/month. Not checked against Mistral's docs." }],
    },
    SeedAccount {
        seed_id: "cerebras-trial",
        kind: "openai_compat",
        label: "Cerebras (trial credits)",
        tier: "free",
        keyring_key: Some("provider:cerebras-trial"),
        base_url: Some("https://api.cerebras.ai/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. Cerebras's own rate-limit page (inference-docs.cerebras.ai) says there is no renewing free tier, only $5 of free-trial credits. Third-party lists that advertise 1M tokens/day look outdated. Enable it only if you have trial credits.",
        models: &[SeedModel { model_id: "gpt-oss-120b", display: "GPT-OSS 120B (Cerebras)", window: WindowType::Rpm, limit: 30, rpm: 0, tpm: 0, context: 131_072, roles: &["coding", "reasoning"], priority: 35, quality: 70, note: "UNVERIFIED. Per-model trial limits are on Cerebras's rate-limit page; the numbers here are placeholders. Model id is from memory and unconfirmed." }],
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
        models: &[SeedModel { model_id: "qwen2.5-coder:14b", display: "Qwen 2.5 Coder 14B", window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, context: 32_768, roles: &["fast", "coding"], priority: 50, quality: 45, note: "Placeholder model id from the prototype. If you have not run `ollama pull qwen2.5-coder:14b`, click Test to sync what is installed." }],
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
        models: &[SeedModel { model_id: "mock-1", display: "Offline Mock", window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, context: 32_000, roles: &["fast", "coding", "reasoning"], priority: 1000, quality: 1, note: "Built in." }],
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
