//! Live model catalog: fetch each provider's model list, cache it, keep the router's rows in step with it, and let the
//! person pick any listed model by hand. Nothing in here names a model: what exists comes from the provider.

use super::pin::{Pin, KV_FALLBACK_MODEL, KV_PIN, KV_PIN_FALLBACK, KV_PIN_PIPELINE};
use super::profile::classify;
use super::providers::{DiscoveredModel, ProviderSpec};
use super::quota::WindowType;
use super::{seed, Router, RouterError};
use crate::db::{AccountRow, CatalogRow, DbError, DbResult, ModelRow, NewModel};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// A cached list younger than this is used as is; older lists refresh in the background.
pub const CATALOG_TTL_SECS: i64 = 6 * 3600;
/// How many models a brand-new account puts into Auto on its own (more can be added from the picker).
const AUTO_ADOPT_MAX: usize = 4;
const LOCAL_ADOPT_MAX: usize = 12;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshReport {
    pub account_id: String,
    pub ok: bool,
    /// Served from a fresh cache without calling the provider.
    pub cached: bool,
    pub count: usize,
    /// Models newly added to Auto by this refresh.
    pub adopted: usize,
    /// Models the provider no longer lists.
    pub retired: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntryView {
    pub model_id: String,
    pub display_name: String,
    pub context: i64,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub free: Option<bool>,
    pub chat: bool,
    pub quality: i64,
    pub roles: Vec<String>,
    /// Auto may use it (it has a router row and that row is enabled).
    pub in_auto: bool,
    pub row_id: Option<String>,
    pub pinned: bool,
    pub fallback: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    pub account_id: String,
    pub fetched_at: i64,
    pub attempted_at: i64,
    pub error: String,
    pub stale: bool,
    pub total: usize,
    pub models: Vec<CatalogEntryView>,
}

/// What a newly created router row for an account starts with.
struct RowDefaults {
    window: WindowType,
    limit: i64,
    rpm: i64,
    tpm: i64,
    verified: bool,
    note: String,
    priority: i64,
    context: i64,
}

fn defaults_for(a: &AccountRow) -> RowDefaults {
    let priority = a.seed_id.as_deref().and_then(seed::seed_priority).unwrap_or(100);
    let context = if a.tier == "local" { 32_768 } else { 128_000 };
    if a.tier == "local" {
        return RowDefaults { window: WindowType::Unlimited, limit: 0, rpm: 0, tpm: 0, verified: true, note: "Local model: no limit.".into(), priority, context };
    }
    if let Some(l) = a.seed_id.as_deref().and_then(seed::seed_limits) {
        return RowDefaults { window: l.window, limit: l.limit, rpm: l.rpm, tpm: l.tpm, verified: l.window == WindowType::Unlimited, note: l.note.into(), priority, context };
    }
    let free = a.tier == "free";
    RowDefaults {
        window: WindowType::Unlimited,
        limit: 0,
        rpm: 0,
        tpm: 0,
        verified: !free,
        note: if free { "Discovered live. No limit is known for this free account: edit the limits, or rely on 429 failover.".into() } else { "Discovered live.".into() },
        priority,
        context,
    }
}

/// Which listed models a brand-new account puts into Auto: the best few chat models that can call tools, plus one
/// cheaper "fast" option. Free accounts that publish prices only use their zero-cost models. Pure, so it is tested.
pub fn pick_for_auto<'a>(rows: &'a [CatalogRow], tier: &str) -> Vec<&'a CatalogRow> {
    let mut usable: Vec<&CatalogRow> = rows.iter().filter(|r| r.chat && r.tools != Some(false)).collect();
    if tier == "free" && usable.iter().any(|r| r.free == Some(true)) {
        usable.retain(|r| r.free == Some(true));
    }
    usable.sort_by(|a, b| b.quality.cmp(&a.quality).then(a.model_id.cmp(&b.model_id)));
    if tier == "local" {
        usable.truncate(LOCAL_ADOPT_MAX);
        return usable;
    }
    let mut picked: Vec<&CatalogRow> = usable.iter().copied().take(AUTO_ADOPT_MAX - 1).collect();
    if let Some(fast) = usable.iter().copied().filter(|r| !picked.iter().any(|p| p.model_id == r.model_id) && r.roles.iter().any(|x| x == "fast")).max_by_key(|r| r.quality) {
        picked.push(fast);
    } else if let Some(next) = usable.iter().copied().find(|r| !picked.iter().any(|p| p.model_id == r.model_id)) {
        picked.push(next);
    }
    picked
}

fn catalog_row(account_id: &str, d: &DiscoveredModel, now: i64) -> CatalogRow {
    let p = classify(d);
    CatalogRow {
        account_id: account_id.to_string(),
        model_id: d.id.clone(),
        display_name: if d.name.trim().is_empty() { d.id.clone() } else { d.name.clone() },
        context: p.context,
        tools: p.tools,
        vision: p.vision,
        free: d.free,
        chat: p.chat,
        quality: p.quality,
        roles: p.roles,
        fetched_at: now,
    }
}

impl Router {
    // ------------------------------------------------------------ settings
    pub fn pin(&self) -> Option<Pin> { Pin::load(&self.db) }
    pub fn fallback_model(&self) -> Option<Pin> { Pin::load_key(&self.db, KV_FALLBACK_MODEL) }
    pub fn pin_fallback(&self) -> bool { self.db.kv_get(KV_PIN_FALLBACK).ok().flatten().as_deref() != Some("0") }
    pub fn pin_pipeline(&self) -> bool { self.db.kv_get(KV_PIN_PIPELINE).ok().flatten().as_deref() == Some("1") }

    fn save_ref(&self, key: &str, p: Option<&Pin>) -> DbResult<()> {
        match p {
            Some(p) => self.db.kv_set(key, &serde_json::to_string(p).unwrap_or_default()),
            None => self.db.kv_set(key, ""),
        }
    }

    /// Selects (or with `None` clears) the model chat must use. A model typed by id that the provider does not list
    /// is accepted: listings can be incomplete and the person may know better.
    pub fn set_pin(&self, p: Option<Pin>) -> DbResult<()> {
        if let Some(p) = &p {
            self.ensure_row(&p.account_id, &p.model_id, false)?;
        }
        self.save_ref(KV_PIN, p.as_ref())?;
        self.emit_pill();
        Ok(())
    }

    pub fn set_fallback_model(&self, p: Option<Pin>) -> DbResult<()> {
        if let Some(p) = &p {
            self.ensure_row(&p.account_id, &p.model_id, false)?;
        }
        self.save_ref(KV_FALLBACK_MODEL, p.as_ref())?;
        self.emit_pill();
        Ok(())
    }

    pub fn set_pin_fallback(&self, v: bool) -> DbResult<()> {
        self.db.kv_set(KV_PIN_FALLBACK, if v { "1" } else { "0" })?;
        self.emit_pill();
        Ok(())
    }

    pub fn set_pin_pipeline(&self, v: bool) -> DbResult<()> {
        self.db.kv_set(KV_PIN_PIPELINE, if v { "1" } else { "0" })?;
        Ok(())
    }

    // ------------------------------------------------------------ rows
    fn insert_row(&self, a: &AccountRow, model_id: &str, cat: Option<&CatalogRow>, enabled: bool, manual: bool) -> DbResult<ModelRow> {
        let d = defaults_for(a);
        let prof = cat.map(|c| (c.display_name.clone(), c.quality, c.roles.clone(), c.tools, c.vision, c.context)).unwrap_or_else(|| {
            let p = classify(&DiscoveredModel::bare(model_id));
            (model_id.to_string(), p.quality, p.roles, None, None, 0)
        });
        let roles: Vec<&str> = prof.2.iter().map(String::as_str).collect();
        // Rows of one account sort by quality inside the account's priority band (better models run first).
        let priority = d.priority + (100 - prof.1) / 10;
        let id = self.db.insert_model(&NewModel {
            account_id: &a.id,
            model_id,
            display_name: &prof.0,
            window_type: d.window,
            limit: d.limit,
            rpm_limit: d.rpm,
            tpm_limit: d.tpm,
            tools: prof.3.unwrap_or(true),
            vision: prof.4.unwrap_or(false),
            context: if prof.5 > 0 { prof.5 } else { d.context },
            roles: &roles,
            priority,
            quality: prof.1,
            verified: d.verified,
            source_note: if manual { "Added by id." } else { &d.note },
        })?;
        if !enabled {
            self.db.set_model_enabled(&id, false)?;
        }
        if manual {
            self.db.set_model_manual(&id, true)?;
        }
        self.db.get_model(&id)
    }

    /// The router row for (account, model), created from the cached listing (or heuristics for an id the provider
    /// does not list) when it does not exist yet. New rows are NOT added to Auto unless `enabled_if_new`.
    pub fn ensure_row(&self, account_id: &str, model_id: &str, enabled_if_new: bool) -> DbResult<ModelRow> {
        if let Some(m) = self.db.find_model(account_id, model_id)? {
            return Ok(m);
        }
        let a = self.db.get_account(account_id)?;
        let cat = self.db.find_catalog(account_id, model_id)?;
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err(DbError::Invalid("model id cannot be empty".into()));
        }
        self.insert_row(&a, model_id, cat.as_ref(), enabled_if_new, cat.is_none())
    }

    /// "Use in Auto" switch in the picker.
    pub fn set_in_auto(&self, account_id: &str, model_id: &str, on: bool) -> DbResult<()> {
        let m = self.ensure_row(account_id, model_id, on)?;
        self.db.set_model_enabled(&m.id, on)?;
        self.emit_pill();
        self.events.emit("router:quota", json!({}));
        Ok(())
    }

    // ------------------------------------------------------------ refresh
    pub fn catalog_is_stale(&self, account_id: &str) -> bool {
        let st = self.db.catalog_state(account_id).unwrap_or_default();
        st.fetched_at == 0 || self.now() - st.fetched_at >= CATALOG_TTL_SECS
    }

    /// Fetches the provider's live model list (unless a fresh cache exists and `force` is false), stores it, and
    /// reconciles the router rows. A failure is reported in the result and remembered, never thrown: the old cached
    /// list stays usable.
    pub async fn refresh_catalog(&self, account_id: &str, force: bool) -> Result<RefreshReport, RouterError> {
        let a = self.db.get_account(account_id)?;
        let now = self.now();
        let report = |ok: bool, cached: bool, count: usize, adopted: usize, retired: usize, error: Option<String>| RefreshReport { account_id: a.id.clone(), ok, cached, count, adopted, retired, error };
        if a.kind == "mock" {
            return Ok(report(true, true, 0, 0, 0, None));
        }
        let st = self.db.catalog_state(&a.id)?;
        if !force && st.fetched_at > 0 && now - st.fetched_at < CATALOG_TTL_SECS {
            return Ok(report(true, true, st.model_count as usize, 0, 0, None));
        }
        let fail = |msg: String| -> Result<RefreshReport, RouterError> {
            self.db.record_catalog_failure(&a.id, &msg, now)?;
            self.events.emit("router:models", json!({"accountId": a.id, "ok": false, "error": msg}));
            Ok(report(false, false, 0, 0, 0, Some(msg)))
        };
        let secret = match a.keyring_key.as_deref() {
            Some(k) => self.vault.get(k)?,
            None => None,
        };
        if a.keyring_key.is_some() && secret.is_none() && a.kind != "openai_compat" {
            return fail("no API key saved for this provider yet".into());
        }
        let provider = match self.factory.build(ProviderSpec { kind: a.kind.clone(), base_url: a.base_url.clone(), secret }) {
            Ok(p) => p,
            Err(e) => return fail(e.to_string()),
        };
        let listed = match provider.list_models().await {
            Ok(l) => l,
            Err(e) => return fail(e.to_string()),
        };
        let mut seen = HashSet::new();
        let rows: Vec<CatalogRow> = listed.iter().filter(|d| !d.id.trim().is_empty() && seen.insert(d.id.clone())).map(|d| catalog_row(&a.id, d, now)).collect();
        self.db.replace_catalog(&a.id, &rows, now)?;
        let (adopted, retired) = self.sync_rows(&a, &rows)?;
        self.emit_pill();
        self.events.emit("router:models", json!({"accountId": a.id, "ok": true, "count": rows.len()}));
        self.events.emit("router:quota", json!({}));
        Ok(report(true, false, rows.len(), adopted, retired, None))
    }

    /// Refreshes every enabled, reachable account whose cache is older than the TTL, one after another.
    pub async fn refresh_stale(&self) {
        let Ok(accounts) = self.db.list_accounts() else { return };
        for a in accounts.into_iter().filter(|a| a.enabled && a.kind != "mock") {
            if a.keyring_key.as_deref().is_some_and(|k| !self.vault.exists(k)) || !self.catalog_is_stale(&a.id) {
                continue;
            }
            let _ = self.refresh_catalog(&a.id, true).await;
        }
    }

    /// Reconciles router rows with a fresh listing: rows the provider dropped leave Auto, rows that came back return,
    /// capabilities follow the provider, and an account with no live rows at all adopts a few good ones.
    fn sync_rows(&self, a: &AccountRow, rows: &[CatalogRow]) -> DbResult<(usize, usize)> {
        let listed: HashMap<&str, &CatalogRow> = rows.iter().map(|r| (r.model_id.as_str(), r)).collect();
        let mut retired = 0;
        for m in self.db.list_models()?.into_iter().filter(|m| m.account_id == a.id) {
            match listed.get(m.model_id.as_str()) {
                Some(c) => {
                    if !m.available {
                        self.db.set_model_available(&m.id, true)?;
                    }
                    self.db.set_model_capabilities(&m.id, c.tools.unwrap_or(m.tools), c.vision.unwrap_or(m.vision), if c.context > 0 { c.context } else { m.context })?;
                }
                // An empty listing is far more likely a flaky endpoint than "every model was retired".
                None if !rows.is_empty() && !m.manual && m.available => {
                    self.db.set_model_available(&m.id, false)?;
                    retired += 1;
                }
                None => {}
            }
        }
        let mut adopted = 0;
        let has_live = self.db.list_models()?.into_iter().any(|m| m.account_id == a.id && m.available);
        if !has_live {
            for c in pick_for_auto(rows, &a.tier) {
                match self.db.find_model(&a.id, &c.model_id)? {
                    Some(m) => {
                        self.db.set_model_available(&m.id, true)?;
                        self.db.set_model_enabled(&m.id, true)?;
                    }
                    None => {
                        self.insert_row(a, &c.model_id, Some(c), true, false)?;
                    }
                }
                adopted += 1;
            }
        }
        Ok((adopted, retired))
    }

    // ------------------------------------------------------------ views
    pub fn catalog_view(&self, account_id: &str) -> DbResult<CatalogView> {
        let st = self.db.catalog_state(account_id)?;
        let rows = self.db.list_catalog(account_id)?;
        let by_model: HashMap<String, ModelRow> = self.db.list_models()?.into_iter().filter(|m| m.account_id == account_id).map(|m| (m.model_id.clone(), m)).collect();
        let (pin, fb) = (self.pin(), self.fallback_model());
        let is = |p: &Option<Pin>, id: &str| p.as_ref().is_some_and(|p| p.account_id == account_id && p.model_id == id);
        let models = rows
            .into_iter()
            .map(|r| {
                let row = by_model.get(&r.model_id);
                CatalogEntryView {
                    in_auto: row.is_some_and(|m| m.enabled && m.available),
                    row_id: row.map(|m| m.id.clone()),
                    pinned: is(&pin, &r.model_id),
                    fallback: is(&fb, &r.model_id),
                    model_id: r.model_id,
                    display_name: r.display_name,
                    context: r.context,
                    tools: r.tools,
                    vision: r.vision,
                    free: r.free,
                    chat: r.chat,
                    quality: r.quality,
                    roles: r.roles,
                }
            })
            .collect::<Vec<_>>();
        Ok(CatalogView { account_id: account_id.to_string(), fetched_at: st.fetched_at, attempted_at: st.attempted_at, error: st.error, stale: self.catalog_is_stale(account_id), total: models.len(), models })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(id: &str, quality: i64, roles: &[&str]) -> CatalogRow {
        CatalogRow { account_id: "a".into(), model_id: id.into(), display_name: id.into(), context: 0, tools: None, vision: None, free: None, chat: true, quality, roles: roles.iter().map(|s| s.to_string()).collect(), fetched_at: 0 }
    }

    fn ids(v: &[&CatalogRow]) -> Vec<String> {
        v.iter().map(|r| r.model_id.clone()).collect()
    }

    #[test]
    fn auto_adoption_takes_the_best_few_plus_one_fast_and_skips_non_chat_and_toolless() {
        let mut rows = vec![r("best", 90, &["coding", "reasoning"]), r("good", 80, &["coding"]), r("ok", 70, &["fast", "coding"]), r("meh", 60, &["fast"]), r("cheap", 45, &["fast"]), r("tiny", 10, &["fast"])];
        let mut embed = r("embed", 99, &["fast"]);
        embed.chat = false;
        let mut notools = r("notools", 95, &["coding"]);
        notools.tools = Some(false);
        rows.push(embed);
        rows.push(notools);
        let picked = pick_for_auto(&rows, "paid");
        assert_eq!(ids(&picked), ["best", "good", "ok", "meh"], "top three, then the best remaining fast model");
        assert!(pick_for_auto(&[], "paid").is_empty());
    }

    #[test]
    fn free_accounts_that_publish_prices_only_adopt_zero_cost_models() {
        let mut a = r("pricey", 95, &["coding"]);
        a.free = Some(false);
        let mut b = r("gratis", 50, &["fast", "coding"]);
        b.free = Some(true);
        let mut c = r("gratis2", 40, &["fast"]);
        c.free = Some(true);
        let rows = [a.clone(), b, c];
        assert_eq!(ids(&pick_for_auto(&rows, "free")), ["gratis", "gratis2"]);
        // The same list on a paid account keeps the expensive model.
        assert!(ids(&pick_for_auto(&rows, "paid")).contains(&"pricey".to_string()));
        // A free account whose provider publishes no prices is not filtered.
        a.free = None;
        assert_eq!(pick_for_auto(&[a], "free").len(), 1);
    }

    #[test]
    fn local_accounts_adopt_everything_installed() {
        let rows: Vec<CatalogRow> = (0..5).map(|i| r(&format!("m{i}"), 40 + i, &["fast"])).collect();
        assert_eq!(pick_for_auto(&rows, "local").len(), 5);
    }
}
