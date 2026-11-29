//! Provider account, key and router-setting commands. API keys are accepted once, written straight to
//! the OS keyring, and never returned: the UI only ever learns `hasKey`.

use super::{AppState, CmdResult};
use crate::db::{NewAccount, NewModel};
use crate::router::catalog::{CatalogView, RefreshReport};
use crate::router::pin::Pin;
use crate::router::presets::{Preset, PRESETS};
use crate::router::providers::TestReport;
use crate::router::quota::WindowType;
use crate::router::select::{AutoMode, Strategy};
use crate::router::view::RouterState;
use serde::Deserialize;
use tauri::State;

const KINDS: [&str; 5] = ["gemini", "anthropic", "openai", "openai_compat", "ollama"];
const TIERS: [&str; 4] = ["free", "subscription", "local", "paid"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewModelInput {
    pub model_id: String,
    pub display_name: Option<String>,
    pub window_type: String,
    pub limit: i64,
    #[serde(default)]
    pub rpm_limit: i64,
    #[serde(default)]
    pub tpm_limit: i64,
    #[serde(default)]
    pub roles: Vec<String>,
    pub quality: Option<i64>,
    pub context: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProviderInput {
    pub kind: String,
    pub label: String,
    pub tier: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    /// Optional: models normally come from the provider's live list. Ids given here are added by hand.
    #[serde(default)]
    pub models: Vec<NewModelInput>,
}

fn clean_secret(s: &str) -> CmdResult<String> {
    let t = s.trim();
    if t.is_empty() {
        return Err("the API key is empty".into());
    }
    if t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("the API key contains whitespace; paste only the key".into());
    }
    Ok(t.to_string())
}

#[tauri::command]
pub fn router_state(state: State<'_, AppState>) -> CmdResult<RouterState> {
    Ok(state.router.state()?)
}

#[tauri::command]
pub fn provider_add(state: State<'_, AppState>, input: NewProviderInput) -> CmdResult<String> {
    if !KINDS.contains(&input.kind.as_str()) {
        return Err(format!("unknown provider kind `{}`", input.kind).into());
    }
    if !TIERS.contains(&input.tier.as_str()) {
        return Err(format!("unknown tier `{}`", input.tier).into());
    }
    let label = input.label.trim();
    if label.is_empty() {
        return Err("give the provider a name".into());
    }
    let base_url = input.base_url.as_deref().map(str::trim).filter(|u| !u.is_empty());
    if matches!(input.kind.as_str(), "openai_compat" | "ollama") {
        let u = base_url.ok_or("a base URL is required")?;
        if !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err("the base URL must start with http:// or https://".into());
        }
    }
    let secret = input.api_key.as_deref().filter(|k| !k.trim().is_empty()).map(clean_secret).transpose()?;
    // Ollama never needs a key; a custom OpenAI-compatible server may be keyless.
    let wants_key = input.kind != "ollama" && (secret.is_some() || input.kind != "openai_compat");
    let mut windows = Vec::new();
    for m in &input.models {
        if m.model_id.trim().is_empty() {
            return Err("model id cannot be empty".into());
        }
        windows.push(WindowType::parse(&m.window_type).ok_or_else(|| format!("unknown window type `{}`", m.window_type))?);
    }

    let new_id = uuid::Uuid::new_v4().to_string();
    let keyring_key = wants_key.then(|| format!("provider:{new_id}"));
    // Store the secret first: if the keyring refuses, no half-configured account is left behind.
    if let (Some(k), Some(s)) = (&keyring_key, &secret) {
        state.vault.set(k, s)?;
    }
    let acct = match state.db.insert_account(&NewAccount {
        kind: &input.kind,
        label,
        tier: &input.tier,
        keyring_key: keyring_key.as_deref(),
        base_url,
        is_custom: true,
        enabled: true,
        seed_id: None,
        notes: "",
    }) {
        Ok(a) => a,
        Err(e) => {
            if let Some(k) = &keyring_key {
                let _ = state.vault.delete(k);
            }
            return Err(e.into());
        }
    };
    for (m, w) in input.models.iter().zip(windows) {
        let roles: Vec<&str> = if m.roles.is_empty() { vec!["fast", "coding"] } else { m.roles.iter().map(String::as_str).collect() };
        state.db.insert_model(&NewModel {
            account_id: &acct.id,
            model_id: m.model_id.trim(),
            display_name: m.display_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(m.model_id.trim()),
            window_type: w,
            limit: m.limit.max(0),
            rpm_limit: m.rpm_limit.max(0),
            tpm_limit: m.tpm_limit.max(0),
            tools: true,
            vision: false,
            context: m.context.unwrap_or(128_000),
            roles: &roles,
            priority: 100,
            quality: m.quality.unwrap_or(50).clamp(0, 100),
            verified: true, // the user typed these limits themselves
            source_note: "Entered by you.",
        })?;
    }
    state.router.emit_pill();
    // Fetch the provider's live model list in the background; the UI refreshes when `router:models` arrives.
    spawn_refresh(&state, acct.id.clone());
    Ok(acct.id)
}

/// Fire-and-forget live model fetch. Failures are recorded on the account and shown in the UI, not thrown.
fn spawn_refresh(state: &AppState, account_id: String) {
    let router = state.router.clone();
    tauri::async_runtime::spawn(async move {
        let _ = router.refresh_catalog(&account_id, true).await;
    });
}

#[tauri::command]
pub fn provider_presets() -> Vec<Preset> {
    PRESETS.to_vec()
}

#[tauri::command]
pub async fn provider_refresh_models(state: State<'_, AppState>, account_id: String, force: Option<bool>) -> CmdResult<RefreshReport> {
    Ok(state.router.refresh_catalog(&account_id, force.unwrap_or(true)).await?)
}

#[tauri::command]
pub async fn provider_refresh_all(state: State<'_, AppState>) -> CmdResult<Vec<RefreshReport>> {
    let router = state.router.clone();
    let mut out = Vec::new();
    for a in router.db().list_accounts()?.into_iter().filter(|a| a.enabled && a.kind != "mock") {
        out.push(router.refresh_catalog(&a.id, true).await?);
    }
    Ok(out)
}

#[tauri::command]
pub fn router_catalog(state: State<'_, AppState>, account_id: String) -> CmdResult<CatalogView> {
    Ok(state.router.catalog_view(&account_id)?)
}

/// Adds a model to (or removes it from) Auto rotation. Works for any model in the live list, or one typed by id.
#[tauri::command]
pub fn model_set_in_auto(state: State<'_, AppState>, account_id: String, model_id: String, on: bool) -> CmdResult<()> {
    Ok(state.router.set_in_auto(&account_id, model_id.trim(), on)?)
}

fn pin_from(account_id: Option<String>, model_id: Option<String>) -> CmdResult<Option<Pin>> {
    match (account_id, model_id.map(|m| m.trim().to_string())) {
        (Some(a), Some(m)) if !a.is_empty() && !m.is_empty() => Ok(Some(Pin { account_id: a, model_id: m })),
        (None, None) => Ok(None),
        _ => Err("choose both a provider and a model, or neither to clear".into()),
    }
}

/// Chat uses exactly this model instead of Auto. Pass nothing to go back to Auto.
#[tauri::command]
pub fn router_set_pin(state: State<'_, AppState>, account_id: Option<String>, model_id: Option<String>) -> CmdResult<()> {
    Ok(state.router.set_pin(pin_from(account_id, model_id)?)?)
}

/// The model Auto uses when every free/auto option has failed (for example a cheap paid one). Nothing = no fallback.
#[tauri::command]
pub fn router_set_fallback_model(state: State<'_, AppState>, account_id: Option<String>, model_id: Option<String>) -> CmdResult<()> {
    Ok(state.router.set_fallback_model(pin_from(account_id, model_id)?)?)
}

#[tauri::command]
pub fn router_set_pin_fallback(state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    Ok(state.router.set_pin_fallback(on)?)
}

#[tauri::command]
pub fn router_set_pin_pipeline(state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    Ok(state.router.set_pin_pipeline(on)?)
}

#[tauri::command]
pub fn provider_set_key(state: State<'_, AppState>, account_id: String, api_key: String) -> CmdResult<()> {
    let secret = clean_secret(&api_key)?;
    let a = state.db.get_account(&account_id)?;
    let key = a.keyring_key.ok_or("this provider does not use an API key")?;
    state.vault.set(&key, &secret)?;
    state.router.emit_pill();
    // A new key usually means a new model list (a different plan, or the first fetch).
    spawn_refresh(&state, account_id);
    Ok(())
}

#[tauri::command]
pub fn provider_clear_key(state: State<'_, AppState>, account_id: String) -> CmdResult<()> {
    let a = state.db.get_account(&account_id)?;
    if let Some(k) = a.keyring_key {
        state.vault.delete(&k)?;
    }
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub async fn provider_test(state: State<'_, AppState>, account_id: String) -> CmdResult<TestReport> {
    let router = state.router.clone();
    // Failures are a normal outcome of "Test", so they come back as data, not as a command error.
    Ok(match router.test_account(&account_id).await {
        Ok(r) => r,
        Err(e) => TestReport { ok: false, message: e.to_string(), models: vec![] },
    })
}

#[tauri::command]
pub fn provider_set_enabled(state: State<'_, AppState>, account_id: String, enabled: bool) -> CmdResult<()> {
    state.db.set_account_enabled(&account_id, enabled)?;
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub fn provider_delete(state: State<'_, AppState>, account_id: String) -> CmdResult<()> {
    if let Some(k) = state.db.delete_account(&account_id)? {
        state.vault.delete(&k)?;
    }
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub fn model_set_enabled(state: State<'_, AppState>, model_id: String, enabled: bool) -> CmdResult<()> {
    state.db.set_model_enabled(&model_id, enabled)?;
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub fn model_set_limits(state: State<'_, AppState>, model_id: String, window_type: String, limit: i64, rpm_limit: i64, tpm_limit: i64) -> CmdResult<()> {
    let w = WindowType::parse(&window_type).ok_or_else(|| format!("unknown window type `{window_type}`"))?;
    state.db.set_model_limits(&model_id, w, limit, rpm_limit, tpm_limit)?;
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub fn model_delete(state: State<'_, AppState>, model_id: String) -> CmdResult<()> {
    state.db.delete_model(&model_id)?;
    state.router.emit_pill();
    Ok(())
}

#[tauri::command]
pub fn router_set_strategy(state: State<'_, AppState>, strategy: String) -> CmdResult<()> {
    let s = Strategy::parse(&strategy).ok_or_else(|| format!("unknown strategy `{strategy}`"))?;
    Ok(state.router.set_strategy(s)?)
}

#[tauri::command]
pub fn router_set_allow_paid(state: State<'_, AppState>, allow: bool) -> CmdResult<()> {
    Ok(state.router.set_allow_paid(allow)?)
}

/// Cools the active model down exactly like a real 429 so you can watch failover without burning quota.
#[tauri::command]
pub fn router_simulate_429(state: State<'_, AppState>, mode: Option<String>, cooldown_secs: Option<i64>) -> CmdResult<bool> {
    let m = mode.as_deref().and_then(AutoMode::parse).unwrap_or(AutoMode::Fast);
    Ok(state.router.simulate_429(m, cooldown_secs.unwrap_or(120).clamp(5, 3600))?)
}

#[tauri::command]
pub fn router_clear_cooldowns(state: State<'_, AppState>) -> CmdResult<usize> {
    Ok(state.router.clear_cooldowns()?)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub backend: String,
    pub ok: bool,
    pub message: String,
}

/// Round-trips a throwaway value through the OS keyring to prove it works on this machine.
#[tauri::command]
pub fn vault_status(state: State<'_, AppState>) -> VaultStatus {
    let backend = if cfg!(windows) { "Windows Credential Manager" } else if cfg!(target_os = "macos") { "macOS Keychain" } else { "Secret Service (libsecret)" };
    let key = "selftest";
    let probe = state.vault.set(key, "ok").and_then(|_| state.vault.get(key)).and_then(|v| {
        state.vault.delete(key)?;
        Ok(v)
    });
    match probe {
        Ok(Some(v)) if v == "ok" => VaultStatus { backend: backend.into(), ok: true, message: "Sealed: secrets never reach the WebView".into() },
        Ok(_) => VaultStatus { backend: backend.into(), ok: false, message: "Keyring write did not read back".into() },
        Err(e) => VaultStatus { backend: backend.into(), ok: false, message: e.to_string() },
    }
}
