//! Editable seed data: provider ACCOUNTS only. Models are never hard-coded here: they are fetched live from each
//! provider once its key is saved (see `catalog.rs`) and cached, because model ids and free-tier lineups change faster
//! than releases. What a seed does carry is the free-tier LIMITS that new models of that account start with, since no
//! provider publishes those through its models endpoint.
//!
//! IMPORTANT: free-tier numbers change without notice. Every figure below is `verified = false` (not confirmed against
//! an official per-model table) and states its scope (per-model vs. per-key) in `note`. The UI shows an "unverified"
//! badge until the user edits the limits (which marks them confirmed). Rate-limit response headers also correct the
//! counters at runtime. Idempotent per `seed_id`; rows the user has edited are never touched.

use super::quota::WindowType;
use crate::db::{Database, DbResult, NewAccount, NewModel};

/// Limits a newly adopted model of a seeded account starts with.
#[derive(Debug, Clone, Copy)]
pub struct SeedLimits {
    pub window: WindowType,
    pub limit: i64,
    pub rpm: i64,
    pub tpm: i64,
    pub note: &'static str,
}

/// A model that ships with the app. Only the offline mock has one: it needs no network, so there is nothing to fetch.
struct SeedModel {
    model_id: &'static str,
    display: &'static str,
    context: i64,
    priority: i64,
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
    /// Router priority of models discovered for this account (lower runs first inside a tier).
    priority: i64,
    limits: SeedLimits,
    models: &'static [SeedModel],
}

const UNLIMITED: SeedLimits = SeedLimits { window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, note: "No limit configured." };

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
        priority: 10,
        limits: SeedLimits { window: WindowType::Rpd, limit: 250, rpm: 10, tpm: 0, note: "UNVERIFIED. Per model, per project (resets midnight PT). Check aistudio.google.com/rate-limit." },
        models: &[],
    },
    SeedAccount {
        seed_id: "groq-free",
        kind: "openai_compat",
        label: "Groq Free",
        tier: "free",
        keyring_key: Some("provider:groq-free"),
        base_url: Some("https://api.groq.com/openai/v1"),
        enabled: true,
        notes: "Key from console.groq.com (no card). Limits are per model, per org.",
        priority: 20,
        limits: SeedLimits { window: WindowType::Rpd, limit: 1_000, rpm: 30, tpm: 0, note: "UNVERIFIED. Per model, per org (RPM/RPD/TPM/TPD). Headers update live counters." },
        models: &[],
    },
    SeedAccount {
        seed_id: "openrouter-free",
        kind: "openai_compat",
        label: "OpenRouter Free",
        tier: "free",
        keyring_key: Some("provider:openrouter-free"),
        base_url: Some("https://openrouter.ai/api/v1"),
        enabled: true,
        notes: "Key from openrouter.ai. Only zero-cost models are used automatically; pick any other model by hand from the model picker.",
        priority: 30,
        limits: SeedLimits { window: WindowType::Rpd, limit: 50, rpm: 20, tpm: 0, note: "UNVERIFIED. Per key, shared across all free routes: 20 RPM, 50 RPD (1,000 RPD after a $10 lifetime top-up)." },
        models: &[],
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
        priority: 40,
        limits: SeedLimits { window: WindowType::Rpm, limit: 60, rpm: 60, tpm: 500_000, note: "UNVERIFIED. Per key (Experiment plan): ~1 req/s, 500K TPM, 1B tokens/month." },
        models: &[],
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
        priority: 45,
        limits: SeedLimits { window: WindowType::Rpm, limit: 40, rpm: 40, tpm: 0, note: "UNVERIFIED. Per key: ~40 RPM (varies by model and traffic). No fixed daily cap published." },
        models: &[],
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
        priority: 48,
        limits: SeedLimits { window: WindowType::Rpd, limit: 50, rpm: 10, tpm: 0, note: "UNVERIFIED. Per key (GitHub PAT), per model tier: ~10-15 RPM, ~50-150 RPD depending on model." },
        models: &[],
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
        priority: 55,
        limits: SeedLimits { window: WindowType::Rpm, limit: 20, rpm: 20, tpm: 0, note: "UNVERIFIED. Per key (trial): 20 RPM, 1,000 requests/month shared across models." },
        models: &[],
    },
    SeedAccount {
        seed_id: "cerebras-trial",
        kind: "openai_compat",
        label: "Cerebras (trial credits)",
        tier: "free",
        keyring_key: Some("provider:cerebras-trial"),
        base_url: Some("https://api.cerebras.ai/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. No renewing free tier: only free-trial credits. Enable if you have active credits.",
        priority: 60,
        limits: SeedLimits { window: WindowType::Rpm, limit: 30, rpm: 30, tpm: 60_000, note: "UNVERIFIED. Per model, per key (trial credits): ~30 RPM, 60K TPM." },
        models: &[],
    },
    SeedAccount {
        seed_id: "sambanova-trial",
        kind: "openai_compat",
        label: "SambaNova (trial credits)",
        tier: "free",
        keyring_key: Some("provider:sambanova-trial"),
        base_url: Some("https://api.sambanova.ai/v1"),
        enabled: false,
        notes: "DISABLED BY DEFAULT. Trial credits valid for a limited time from cloud.sambanova.ai.",
        priority: 61,
        limits: SeedLimits { window: WindowType::Rpm, limit: 20, rpm: 20, tpm: 0, note: "UNVERIFIED. Per key (trial credits): ~20 RPM." },
        models: &[],
    },
    SeedAccount {
        seed_id: "ollama-local",
        kind: "ollama",
        label: "Local Ollama",
        tier: "local",
        keyring_key: None,
        base_url: Some("http://localhost:11434"),
        enabled: true,
        notes: "Every model you have installed is discovered automatically. Click Refresh models after `ollama pull`.",
        priority: 80,
        limits: UNLIMITED,
        models: &[],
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
        priority: 1000,
        limits: UNLIMITED,
        models: &[SeedModel { model_id: "mock-1", display: "Offline Mock", context: 32_000, priority: 1000, note: "Built in." }],
    },
];

pub fn seed_limits(seed_id: &str) -> Option<SeedLimits> {
    SEEDS.iter().find(|s| s.seed_id == seed_id).map(|s| s.limits)
}

pub fn seed_priority(seed_id: &str) -> Option<i64> {
    SEEDS.iter().find(|s| s.seed_id == seed_id).map(|s| s.priority)
}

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
                window_type: WindowType::Unlimited,
                limit: 0,
                rpm_limit: 0,
                tpm_limit: 0,
                tools: true,
                vision: false,
                context: m.context,
                roles: &["fast", "coding", "reasoning"],
                priority: m.priority,
                quality: 1,
                verified: true,
                source_note: m.note,
            })?;
        }
    }
    Ok(())
}
