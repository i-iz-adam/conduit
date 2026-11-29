//! Quota-aware multi-provider router: picks the best usable model for an Auto mode, streams through it,
//! and on 429 (or another failover-worthy error) cools it down and hot-swaps to the next candidate.

pub mod catalog;
pub mod headers;
pub mod pin;
pub mod presets;
pub mod profile;
pub mod providers;
pub mod quota;
pub mod seed;
pub mod select;
pub mod sse;
pub mod types;
pub mod view;

#[cfg(test)]
pub mod testserver;

use crate::agent::{AgentError, BackendReply, LlmBackend};
use crate::db::{now_secs, AccountRow, Database, DbError, ModelRow, RouterPill};
pub use pin::Pin;
use crate::events::EventSink;
use crate::vault::{Vault, VaultError};
use async_trait::async_trait;
use providers::{ProviderError, ProviderFactory, ProviderSpec, TestReport};
use select::{rank, AutoMode, Candidate, Needs, Selection, Strategy, Tier};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use types::{estimate_request_tokens, estimate_tokens, ChatRequest, Completion};

pub const KV_STRATEGY: &str = "router.strategy";
pub const KV_ALLOW_PAID: &str = "router.allow_paid";

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("no usable model for {mode}: {why}")]
    NoCandidates { mode: String, why: String },
    #[error("{0}")]
    Provider(#[from] ProviderError),
    #[error("{0}")]
    Db(#[from] DbError),
    #[error("{0}")]
    Vault(#[from] VaultError),
}

pub struct RoutedCompletion {
    pub completion: Completion,
    pub account_label: String,
    pub model_id: String,
    pub display_name: String,
    pub tier: Tier,
    pub failovers: u32,
}

pub struct Router {
    db: Arc<Database>,
    vault: Arc<dyn Vault>,
    factory: Arc<dyn ProviderFactory>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// model_row_id of the model most recently used; drives the top-bar pill.
    active: Mutex<Option<String>>,
}

impl Router {
    pub fn new(db: Arc<Database>, vault: Arc<dyn Vault>, factory: Arc<dyn ProviderFactory>, events: Arc<dyn EventSink>) -> Self {
        Self { db, vault, factory, events, clock: Arc::new(now_secs), active: Mutex::new(None) }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    pub fn db(&self) -> &Arc<Database> { &self.db }
    pub fn vault(&self) -> &Arc<dyn Vault> { &self.vault }
    pub fn events(&self) -> &Arc<dyn EventSink> { &self.events }
    fn now(&self) -> i64 { (self.clock)() }

    // ------------------------------------------------------------ settings
    pub fn strategy(&self) -> Strategy {
        self.db.kv_get(KV_STRATEGY).ok().flatten().and_then(|s| Strategy::parse(&s)).unwrap_or(Strategy::FreeFirst)
    }
    pub fn set_strategy(&self, s: Strategy) -> Result<(), DbError> {
        self.db.kv_set(KV_STRATEGY, s.as_str())?;
        self.emit_pill();
        Ok(())
    }
    pub fn allow_paid(&self) -> bool {
        self.db.kv_get(KV_ALLOW_PAID).ok().flatten().as_deref() == Some("1")
    }
    pub fn set_allow_paid(&self, v: bool) -> Result<(), DbError> {
        self.db.kv_set(KV_ALLOW_PAID, if v { "1" } else { "0" })?;
        self.emit_pill();
        Ok(())
    }

    fn selection(&self, mode: Option<AutoMode>, needs: Needs) -> Selection {
        Selection { mode, strategy: self.strategy(), allow_paid: self.allow_paid(), needs }
    }

    // ------------------------------------------------------------ candidates
    fn candidate_of(a: &AccountRow, m: ModelRow, has_secret: bool) -> Candidate {
        Candidate {
            account_id: a.id.clone(),
            account_label: a.label.clone(),
            kind: a.kind.clone(),
            tier: Tier::parse(&a.tier).unwrap_or(Tier::Paid),
            base_url: a.base_url.clone(),
            keyring_key: a.keyring_key.clone(),
            has_secret,
            account_enabled: a.enabled,
            model_row_id: m.id,
            model_id: m.model_id,
            display_name: m.display_name,
            model_enabled: m.enabled,
            available: m.available,
            tools: m.tools,
            vision: m.vision,
            context: m.context,
            roles: m.roles,
            priority: m.priority,
            quality: m.quality,
            quota: m.quota,
        }
    }

    fn has_secret(&self, a: &AccountRow) -> bool {
        a.keyring_key.as_deref().is_some_and(|k| self.vault.exists(k))
    }

    /// Every model joined with its account and key state (not yet filtered).
    pub fn all_candidates(&self) -> Result<Vec<Candidate>, DbError> {
        let accounts: HashMap<String, _> = self.db.list_accounts()?.into_iter().map(|a| (a.id.clone(), a)).collect();
        // Keyring lookups happen outside the DB lock, once per account.
        let has_secret: HashMap<&str, bool> = accounts.iter().map(|(id, a)| (id.as_str(), self.has_secret(a))).collect();
        let mut out = Vec::new();
        for m in self.db.list_models()? {
            let Some(a) = accounts.get(&m.account_id) else { continue };
            let hs = has_secret[a.id.as_str()];
            out.push(Self::candidate_of(a, m, hs));
        }
        Ok(out)
    }

    /// The candidate for a model the person named (pin or fallback), or why it cannot be used right now.
    fn explicit_candidate(&self, p: &Pin, needs: Needs) -> Result<Result<Candidate, String>, DbError> {
        let Ok(a) = self.db.get_account(&p.account_id) else { return Ok(Err("its provider account was removed".into())) };
        let m = self.ensure_row(&a.id, &p.model_id, false)?;
        let c = Self::candidate_of(&a, m, self.has_secret(&a));
        Ok(match c.exclusion_explicit(&needs, self.now()) {
            None => Ok(c),
            Some(e) => Err(format!("{} / {} is {}", c.account_label, c.display_name, excluded_reason(e))),
        })
    }

    pub fn ranked(&self, mode: Option<AutoMode>, needs: Needs) -> Result<Vec<Candidate>, DbError> {
        Ok(rank(self.all_candidates()?, &self.selection(mode, needs), self.now()))
    }

    // ------------------------------------------------------------ pill
    pub fn pill(&self) -> Result<Option<RouterPill>, DbError> {
        let now = self.now();
        let all = self.all_candidates()?;
        let sel = self.selection(None, Needs::default());
        let cooling = all.iter().filter(|c| c.account_enabled && c.model_enabled && c.available && c.quota.in_cooldown(now)).count() as i64;
        let active_id = self.active.lock().unwrap().clone();
        // A model the person chose by hand (pin or fallback) stays shown while it is reachable, even though Auto
        // rules (role, Auto switch, safety cap) would not pick it.
        let chosen: Vec<Pin> = [self.pin(), self.fallback_model()].into_iter().flatten().collect();
        let is_chosen = |c: &Candidate| chosen.iter().any(|p| p.account_id == c.account_id && p.model_id == c.model_id);
        let needs = Needs::default();
        let active = active_id.and_then(|id| all.iter().find(|c| c.model_row_id == id && (c.exclusion(&sel, now).is_none() || (is_chosen(c) && c.exclusion_explicit(&needs, now).is_none()))).cloned());
        let pinned = self.pin().and_then(|p| all.iter().find(|c| c.account_id == p.account_id && c.model_id == p.model_id && c.exclusion_explicit(&needs, now).is_none()).cloned());
        let Some(c) = active.or(pinned).or_else(|| rank(all, &sel, now).into_iter().next()) else { return Ok(None) };
        let q = c.quota.rolled(now);
        Ok(Some(RouterPill {
            label: c.display_name,
            tier: c.tier.as_str().into(),
            window_type: q.window_type.as_str().into(),
            used: q.used,
            limit: q.limit,
            account: c.account_label,
            model_id: c.model_id,
            cooling,
        }))
    }

    pub fn active_model_row(&self) -> Option<String> {
        self.active.lock().unwrap().clone()
    }

    pub fn emit_pill(&self) {
        self.events.emit("router:pill", serde_json::to_value(self.pill().ok().flatten()).unwrap_or(json!(null)));
    }

    // ------------------------------------------------------------ chat with failover
    pub async fn chat(
        &self,
        mode: AutoMode,
        req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<RoutedCompletion, RouterError> {
        self.chat_with(mode, None, req, needs, on_delta).await
    }

    /// Chat with failover. `pin` = a model the person chose: it is tried first and alone, then (if "fall back to Auto"
    /// is on) Auto takes over. Whenever Auto itself runs out of usable models, the configured fallback model (usually a
    /// cheap paid one) is tried last. The next request starts from the top again, so free tiers resume by themselves.
    pub async fn chat_with(
        &self,
        mode: AutoMode,
        pin: Option<&Pin>,
        mut req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<RoutedCompletion, RouterError> {
        let mut tried: HashSet<String> = HashSet::new();
        let mut failovers = 0u32;
        let mut last_err: Option<ProviderError> = None;
        let back_to_auto = self.pin_fallback();
        let mut pin_pending = pin;
        let mut fallback_pending = pin.is_none() || back_to_auto;

        loop {
            // (candidate, was it named by hand, is it the configured fallback)
            let mut next: Option<(Candidate, bool, bool)> = None;
            if let Some(p) = pin_pending.take() {
                match self.explicit_candidate(p, needs)? {
                    Ok(c) => next = Some((c, true, false)),
                    Err(why) if !back_to_auto => return Err(RouterError::NoCandidates { mode: "your chosen model".into(), why }),
                    Err(why) => self.db.audit(None, "router", &format!("chosen model unusable ({why}); using {}", mode.label()), "FAILOVER")?,
                }
            }
            if next.is_none() {
                next = self.ranked(Some(mode), needs)?.into_iter().find(|c| !tried.contains(&c.model_row_id)).map(|c| (c, false, false));
            }
            if next.is_none() && fallback_pending {
                fallback_pending = false;
                if let Some(f) = self.fallback_model() {
                    match self.explicit_candidate(&f, needs)? {
                        Ok(c) if !tried.contains(&c.model_row_id) => {
                            let msg = format!("every Auto option failed or is exhausted; using fallback {} / {}", c.account_label, c.display_name);
                            self.db.audit(None, "router", &msg, "FAILOVER")?;
                            self.events.emit("router:fallback", json!({"account": c.account_label, "model": c.display_name, "modelRowId": c.model_row_id}));
                            next = Some((c, false, true));
                        }
                        Ok(_) => {}
                        Err(why) => self.db.audit(None, "router", &format!("fallback model unusable ({why})"), "FAILOVER")?,
                    }
                }
            }
            let Some((cand, by_hand, is_fallback)) = next else {
                return Err(match last_err {
                    Some(e) => RouterError::Provider(e),
                    None => RouterError::NoCandidates { mode: mode.label().into(), why: self.explain_empty(mode, needs)? },
                });
            };
            tried.insert(cand.model_row_id.clone());
            // A hand-picked model with fallback off is the only one allowed to answer.
            let sole = by_hand && !back_to_auto;

            let secret = match cand.keyring_key.as_deref() {
                Some(k) => self.vault.get(k)?,
                None => None,
            };
            let provider = match self.factory.build(ProviderSpec { kind: cand.kind.clone(), base_url: cand.base_url.clone(), secret }) {
                Ok(p) => p,
                Err(e) => {
                    self.penalize_and_announce(&cand, &e, mode, &tried, false)?;
                    if sole {
                        return Err(e.into());
                    }
                    failovers += 1;
                    last_err = Some(e);
                    continue;
                }
            };

            req.model = cand.model_id.clone();
            let started = self.now();
            self.db.update_quota(&cand.model_row_id, |q| q.record_request(started))?;
            *self.active.lock().unwrap() = Some(cand.model_row_id.clone());
            self.emit_pill();

            let mut emitted = false;
            let result = provider
                .stream_chat(&req, &mut |d| {
                    emitted = true;
                    on_delta(d)
                })
                .await;

            match result {
                Ok(completion) => {
                    let now = self.now();
                    let tokens = completion.usage.map(|u| u.total()).unwrap_or_else(|| estimate_request_tokens(&req) + estimate_tokens(&completion.text));
                    let rate = completion.rate.clone();
                    // Local counters first, then provider headers, which are authoritative.
                    self.db.update_quota(&cand.model_row_id, |q| {
                        q.record_tokens(now, tokens);
                        q.apply_rate_info(now, &rate);
                    })?;
                    self.emit_pill();
                    self.events.emit("router:quota", json!({"modelRowId": cand.model_row_id}));
                    return Ok(RoutedCompletion {
                        completion,
                        account_label: cand.account_label,
                        model_id: cand.model_id,
                        display_name: if is_fallback { format!("{} (fallback)", cand.display_name) } else { cand.display_name },
                        tier: cand.tier,
                        failovers,
                    });
                }
                Err(e) if e.is_failover() && !emitted && !sole => {
                    self.penalize_and_announce(&cand, &e, mode, &tried, false)?;
                    failovers += 1;
                    last_err = Some(e);
                }
                Err(e) => {
                    // Text already reached the UI (or the error is a config problem, or the person wants only this
                    // model): swapping silently would duplicate output or override their choice.
                    if e.is_failover() {
                        self.penalize(&cand, &e)?;
                        self.emit_pill();
                    }
                    return Err(e.into());
                }
            }
        }
    }

    fn explain_empty(&self, mode: AutoMode, needs: Needs) -> Result<String, DbError> {
        let sel = self.selection(Some(mode), needs);
        let now = self.now();
        let mut counts: HashMap<&'static str, usize> = HashMap::new();
        for c in self.all_candidates()? {
            let k = match c.exclusion(&sel, now) {
                None => "usable",
                Some(select::Excluded::Disabled) => "disabled",
                Some(select::Excluded::Unavailable) => "no longer listed by the provider",
                Some(select::Excluded::NoKey) => "no API key",
                Some(select::Excluded::PaidNotAllowed) => "paid (not allowed)",
                Some(select::Excluded::MissingCapability) => "missing capability",
                Some(select::Excluded::WrongRole) => "wrong role",
                Some(select::Excluded::Cooldown) => "in 429 cooldown",
                Some(select::Excluded::Capped) => "at safety cap",
            };
            *counts.entry(k).or_default() += 1;
        }
        let mut parts: Vec<String> = counts.into_iter().map(|(k, n)| format!("{n} {k}")).collect();
        parts.sort();
        Ok(if parts.is_empty() { "no models are configured".into() } else { format!("{} (add a key in Settings, or enable Offline Mock)", parts.join(", ")) })
    }

    // ------------------------------------------------------------ failover bookkeeping
    /// Starts a cooldown for `cand` according to `err`. Returns the cooldown length in seconds.
    fn penalize(&self, cand: &Candidate, err: &ProviderError) -> Result<i64, DbError> {
        let now = self.now();
        let mut secs = 0;
        self.db.update_quota(&cand.model_row_id, |q| {
            secs = match err {
                ProviderError::RateLimited { retry_after_secs, rate, .. } => {
                    q.apply_rate_info(now, rate);
                    q.cooldown_secs_for_429(now, rate, *retry_after_secs)
                }
                ProviderError::Auth(_) => 600,
                _ => 120,
            };
            q.start_cooldown(now, secs);
        })?;
        Ok(secs)
    }

    fn penalize_and_announce(&self, cand: &Candidate, err: &ProviderError, mode: AutoMode, tried: &HashSet<String>, simulated: bool) -> Result<(), DbError> {
        let secs = self.penalize(cand, err)?;
        let next = self.ranked(Some(mode), Needs::default())?.into_iter().find(|c| !tried.contains(&c.model_row_id) && c.model_row_id != cand.model_row_id);
        self.announce_failover(cand, next.as_ref(), err, secs, simulated)
    }

    fn announce_failover(&self, from: &Candidate, to: Option<&Candidate>, err: &ProviderError, secs: i64, simulated: bool) -> Result<(), DbError> {
        let reason = match err {
            ProviderError::RateLimited { .. } => "rate_limited",
            ProviderError::Auth(_) => "auth",
            _ => "error",
        };
        let until = self.now() + secs;
        let to_label = to.map(|t| format!("{} / {}", t.account_label, t.display_name)).unwrap_or_else(|| "no fallback available".into());
        let action = format!(
            "{} {} / {} -> {} ({}, cooldown {}s)",
            if simulated { "simulated failover:" } else { "failover:" },
            from.account_label,
            from.display_name,
            to_label,
            err.to_string().chars().take(160).collect::<String>(),
            secs,
        );
        self.db.audit(None, "router", &action, "FAILOVER")?;
        if let Some(t) = to {
            *self.active.lock().unwrap() = Some(t.model_row_id.clone());
        }
        self.events.emit(
            "router:failover",
            json!({
                "reason": reason,
                "message": err.to_string(),
                "simulated": simulated,
                "cooldownSecs": secs,
                "cooldownUntil": until,
                "from": {"account": from.account_label, "model": from.display_name, "modelRowId": from.model_row_id},
                "to": to.map(|t| json!({"account": t.account_label, "model": t.display_name, "modelRowId": t.model_row_id})),
            }),
        );
        self.emit_pill();
        Ok(())
    }

    /// Settings "Simulate 429": cools the currently best model down exactly as a real 429 would.
    pub fn simulate_429(&self, mode: AutoMode, cooldown_secs: i64) -> Result<bool, DbError> {
        let ranked = self.ranked(Some(mode), Needs::default())?;
        let target = self
            .active_model_row()
            .and_then(|id| ranked.iter().find(|c| c.model_row_id == id).cloned())
            .or_else(|| ranked.first().cloned());
        let Some(cand) = target else { return Ok(false) };
        let now = self.now();
        self.db.update_quota(&cand.model_row_id, |q| q.start_cooldown(now, cooldown_secs))?;
        let next = self.ranked(Some(mode), Needs::default())?.into_iter().find(|c| c.model_row_id != cand.model_row_id);
        let err = ProviderError::RateLimited { retry_after_secs: Some(cooldown_secs as f64), rate: Default::default(), message: "429 (simulated)".into() };
        self.announce_failover(&cand, next.as_ref(), &err, cooldown_secs, true)?;
        Ok(true)
    }

    pub fn clear_cooldowns(&self) -> Result<usize, DbError> {
        let n = self.db.clear_all_cooldowns()?;
        self.emit_pill();
        self.events.emit("router:quota", json!({}));
        Ok(n)
    }

    // ------------------------------------------------------------ account testing
    pub async fn test_account(&self, account_id: &str) -> Result<TestReport, RouterError> {
        let a = self.db.get_account(account_id)?;
        let secret = match a.keyring_key.as_deref() {
            Some(k) => self.vault.get(k)?,
            None => None,
        };
        let provider = self.factory.build(ProviderSpec { kind: a.kind.clone(), base_url: a.base_url.clone(), secret })?;
        let started = std::time::Instant::now();
        let mut report = provider.test().await?;
        report.message = format!("{} in {} ms", report.message, started.elapsed().as_millis());
        // A working key also refreshes the live model list (what is installed for Ollama, what is offered elsewhere).
        let refreshed = self.refresh_catalog(account_id, true).await?;
        if refreshed.ok {
            report.models = self.db.list_catalog(account_id)?.into_iter().map(|c| c.model_id).collect();
            report.message = format!("{} · {} models cached", report.message, refreshed.count);
        } else if let Some(e) = refreshed.error {
            report.message = format!("{} · model list failed: {e}", report.message);
        }
        self.events.emit("router:quota", json!({}));
        Ok(report)
    }
}

#[async_trait]
impl LlmBackend for Router {
    async fn complete(
        &self,
        mode: AutoMode,
        req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<BackendReply, AgentError> {
        let r = self.chat(mode, req, needs, &mut *on_delta).await.map_err(|e| AgentError::Llm(e.to_string()))?;
        Ok(BackendReply { completion: r.completion, model: format!("{} / {}", r.account_label, r.display_name), failovers: r.failovers })
    }

    async fn complete_pinned(
        &self,
        pin: Option<&Pin>,
        mode: AutoMode,
        req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<BackendReply, AgentError> {
        let r = self.chat_with(mode, pin, req, needs, &mut *on_delta).await.map_err(|e| AgentError::Llm(e.to_string()))?;
        Ok(BackendReply { completion: r.completion, model: format!("{} / {}", r.account_label, r.display_name), failovers: r.failovers })
    }
}

fn excluded_reason(e: select::Excluded) -> &'static str {
    use select::Excluded::*;
    match e {
        Disabled => "switched off",
        Unavailable => "no longer listed by its provider",
        NoKey => "missing its API key",
        PaidNotAllowed => "paid and not allowed",
        MissingCapability => "missing a capability this request needs (tool calls?)",
        WrongRole => "not suited to this mode",
        Cooldown => "cooling down after an error",
        Capped => "at its safety cap",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{NewAccount, NewModel};
    use crate::events::CollectSink;
    use crate::router::providers::mock::{MockProvider, MockStep};
    use crate::router::providers::Provider;
    use crate::router::quota::WindowType;
    use crate::router::types::{ChatMessage, RateInfo};
    use crate::vault::MemoryVault;
    use std::sync::atomic::{AtomicI64, Ordering};

    /// Hands out one scripted mock per base_url, so each account gets its own behaviour.
    struct MapFactory(HashMap<String, Arc<MockProvider>>);
    impl ProviderFactory for MapFactory {
        fn build(&self, spec: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError> {
            let p = self.0.get(spec.base_url.as_deref().unwrap_or("")).ok_or_else(|| ProviderError::Config("no mock".into()))?;
            Ok(p.clone())
        }
    }

    struct Rig {
        router: Router,
        events: Arc<CollectSink>,
        clock: Arc<AtomicI64>,
        db: Arc<Database>,
        mocks: HashMap<String, Arc<MockProvider>>,
    }

    /// accounts: (name, tier, priority, script). All models allow every role.
    fn rig(accounts: Vec<(&str, &str, i64, Vec<MockStep>)>) -> Rig {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let mut mocks = HashMap::new();
        for (name, tier, prio, script) in accounts {
            let a = db
                .insert_account(&NewAccount { kind: "mock", label: name, tier, keyring_key: None, base_url: Some(name), is_custom: true, enabled: true, seed_id: None, notes: "" })
                .unwrap();
            db.insert_model(&NewModel {
                account_id: &a.id,
                model_id: &format!("{name}-model"),
                display_name: name,
                window_type: WindowType::Rpd,
                limit: 100,
                rpm_limit: 0,
                tpm_limit: 0,
                tools: true,
                vision: false,
                context: 128_000,
                roles: &["fast", "coding", "reasoning"],
                priority: prio,
                quality: 50,
                verified: true,
                source_note: "",
            })
            .unwrap();
            mocks.insert(name.to_string(), Arc::new(MockProvider::scripted(script)));
        }
        let events = Arc::new(CollectSink::default());
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let c2 = clock.clone();
        let router = Router::new(db.clone(), Arc::new(MemoryVault::default()), Arc::new(MapFactory(mocks.clone())), events.clone())
            .with_clock(Arc::new(move || c2.load(Ordering::SeqCst)));
        Rig { router, events, clock, db, mocks }
    }

    fn req() -> ChatRequest {
        ChatRequest { messages: vec![ChatMessage::user("hi")], ..Default::default() }
    }

    async fn chat(r: &Rig) -> Result<(RoutedCompletion, String), RouterError> {
        let mut out = String::new();
        let c = r.router.chat(AutoMode::Fast, req(), Needs::default(), &mut |d| out.push_str(d)).await?;
        Ok((c, out))
    }

    #[tokio::test]
    async fn a_429_cools_the_model_down_and_hot_swaps_to_the_next_candidate() {
        let r = rig(vec![
            ("alpha", "free", 1, vec![MockStep::RateLimit(Some(30.0))]),
            ("beta", "free", 2, vec![MockStep::Text("from beta".into()), MockStep::Text("beta again".into())]),
        ]);
        let (c, text) = chat(&r).await.unwrap();
        assert_eq!((c.account_label.as_str(), text.as_str(), c.failovers), ("beta", "from beta", 1));

        // Cooldown recorded with the provider's retry-after.
        let alpha = r.db.list_models().unwrap().into_iter().find(|m| m.display_name == "alpha").unwrap();
        assert_eq!(alpha.quota.cooldown_until, Some(1_000_030));

        // router:failover event and FAILOVER audit row.
        let ev = r.events.named("router:failover");
        assert_eq!(ev.len(), 1);
        assert_eq!((ev[0]["from"]["account"].as_str(), ev[0]["to"]["account"].as_str(), ev[0]["reason"].as_str()), (Some("alpha"), Some("beta"), Some("rate_limited")));
        assert_eq!(ev[0]["cooldownSecs"], 30);
        let audit = r.db.list_audit(10).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].status, "FAILOVER");
        assert!(audit[0].action.contains("alpha") && audit[0].action.contains("beta"));

        // While cooling, the next request goes straight to beta without touching alpha.
        let (c, _) = chat(&r).await.unwrap();
        assert_eq!((c.account_label.as_str(), c.failovers), ("beta", 0));
        assert_eq!(r.mocks["alpha"].requests.lock().unwrap().len(), 1);

        // After the cooldown expires, alpha (higher priority) is chosen again.
        r.clock.store(1_000_031, Ordering::SeqCst);
        let (c, _) = chat(&r).await.unwrap();
        assert_eq!(c.account_label, "alpha"); // script exhausted -> "(mock script exhausted)" text, but it was selected
        assert_eq!(r.mocks["alpha"].requests.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn failover_walks_the_whole_list_and_reports_the_last_error_when_all_fail() {
        let r = rig(vec![
            ("a", "free", 1, vec![MockStep::RateLimit(None)]),
            ("b", "free", 2, vec![MockStep::RateLimit(Some(5.0))]),
        ]);
        let err = chat(&r).await.err().unwrap();
        assert!(matches!(err, RouterError::Provider(ProviderError::RateLimited { .. })), "{err}");
        assert_eq!(r.events.named("router:failover").len(), 2);
        // Default 429 cooldown for an rpd row with no reset info is 1 hour.
        let a = r.db.list_models().unwrap().into_iter().find(|m| m.display_name == "a").unwrap();
        assert_eq!(a.quota.cooldown_until, Some(1_000_000 + 3600));
        // Nothing left: a clear explanation instead of a hang.
        let err = chat(&r).await.err().unwrap();
        assert!(matches!(err, RouterError::NoCandidates { .. }));
        assert!(err.to_string().contains("cooldown"), "{err}");
    }

    #[tokio::test]
    async fn auth_failures_fail_over_but_get_a_longer_cooldown_than_a_blip() {
        let r = rig(vec![
            ("badkey", "free", 1, vec![MockStep::Fail(ProviderError::Auth("401".into()))]),
            ("flaky", "free", 2, vec![MockStep::Fail(ProviderError::Http { status: 500, body: "boom".into() })]),
            ("good", "free", 3, vec![MockStep::Text("ok".into())]),
        ]);
        let (c, _) = chat(&r).await.unwrap();
        assert_eq!((c.account_label.as_str(), c.failovers), ("good", 2));
        let m = |n: &str| r.db.list_models().unwrap().into_iter().find(|m| m.display_name == n).unwrap().quota.cooldown_until;
        assert_eq!((m("badkey"), m("flaky")), (Some(1_000_600), Some(1_000_120)));
        let reasons: Vec<_> = r.events.named("router:failover").iter().map(|e| e["reason"].as_str().unwrap().to_string()).collect();
        assert_eq!(reasons, ["auth", "error"]);
    }

    #[tokio::test]
    async fn config_errors_do_not_fail_over() {
        let r = rig(vec![("a", "free", 1, vec![MockStep::Fail(ProviderError::Config("bad".into()))]), ("b", "free", 2, vec![MockStep::Text("x".into())])]);
        let err = chat(&r).await.err().unwrap();
        assert!(err.to_string().contains("bad"));
        assert!(r.events.named("router:failover").is_empty());
    }

    #[tokio::test]
    async fn usage_updates_the_quota_row_and_provider_headers_correct_it() {
        // A provider that reports headers saying the daily budget is nearly gone.
        struct Hdr;
        #[async_trait]
        impl Provider for Hdr {
            async fn stream_chat(&self, _r: &ChatRequest, on: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
                on("hi");
                Ok(Completion {
                    text: "hi".into(),
                    rate: RateInfo { limit_requests: Some(100), remaining_requests: Some(5), reset_requests_secs: Some(80_000.0), ..Default::default() },
                    ..Default::default()
                })
            }
            async fn test(&self) -> Result<TestReport, ProviderError> { unreachable!() }
        }
        struct F;
        impl ProviderFactory for F {
            fn build(&self, _s: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError> { Ok(Arc::new(Hdr)) }
        }
        let r = rig(vec![("only", "free", 1, vec![])]);
        let router = Router::new(r.db.clone(), Arc::new(MemoryVault::default()), Arc::new(F), r.events.clone()).with_clock({
            let c = r.clock.clone();
            Arc::new(move || c.load(Ordering::SeqCst))
        });
        router.chat(AutoMode::Fast, req(), Needs::default(), &mut |_| {}).await.unwrap();
        let q = r.db.list_models().unwrap().remove(0).quota;
        assert_eq!((q.limit, q.used, q.reset_at), (100, 95, Some(1_080_000)));
        // 95/100 is over the 90% safety cap, so the model drops out of Auto selection.
        assert!(router.ranked(Some(AutoMode::Fast), Needs::default()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn safety_cap_excludes_models_before_they_ever_429() {
        let r = rig(vec![("a", "free", 1, vec![MockStep::Text("A".into())]), ("b", "free", 2, vec![MockStep::Text("B".into())])]);
        let a_id = r.db.list_models().unwrap().into_iter().find(|m| m.display_name == "a").unwrap().id;
        r.db.update_quota(&a_id, |q| {
            q.used = 90;
            q.reset_at = Some(2_000_000);
        })
        .unwrap();
        let (c, _) = chat(&r).await.unwrap();
        assert_eq!((c.account_label.as_str(), c.failovers), ("b", 0));
        assert!(r.mocks["a"].requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn text_already_streamed_is_never_replayed_on_another_model() {
        struct Half;
        #[async_trait]
        impl Provider for Half {
            async fn stream_chat(&self, _r: &ChatRequest, on: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
                on("partial ");
                Err(ProviderError::Transport("connection reset".into()))
            }
            async fn test(&self) -> Result<TestReport, ProviderError> { unreachable!() }
        }
        struct F(Arc<MockProvider>);
        impl ProviderFactory for F {
            fn build(&self, s: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError> {
                Ok(if s.base_url.as_deref() == Some("a") { Arc::new(Half) } else { self.0.clone() })
            }
        }
        let r = rig(vec![("a", "free", 1, vec![]), ("b", "free", 2, vec![])]);
        let spare = Arc::new(MockProvider::scripted(vec![MockStep::Text("B".into())]));
        let router = Router::new(r.db.clone(), Arc::new(MemoryVault::default()), Arc::new(F(spare.clone())), r.events.clone());
        let mut out = String::new();
        let err = router.chat(AutoMode::Fast, req(), Needs::default(), &mut |d| out.push_str(d)).await.err().unwrap();
        assert_eq!(out, "partial ");
        assert!(err.to_string().contains("connection reset"));
        assert!(spare.requests.lock().unwrap().is_empty(), "must not silently continue on b");
    }

    #[tokio::test]
    async fn strategy_and_paid_gate_change_the_pick() {
        let r = rig(vec![
            ("pricey", "paid", 1, vec![MockStep::Text("P".into()), MockStep::Text("P".into())]),
            ("freebie", "free", 9, vec![MockStep::Text("F".into()), MockStep::Text("F".into())]),
        ]);
        assert_eq!(r.router.strategy(), Strategy::FreeFirst);
        let (c, _) = chat(&r).await.unwrap();
        assert_eq!(c.account_label, "freebie");
        r.router.set_allow_paid(true).unwrap();
        // Free-First still prefers the free model even when paid is allowed.
        assert_eq!(chat(&r).await.unwrap().0.account_label, "freebie");
        assert_eq!(r.router.ranked(Some(AutoMode::Fast), Needs::default()).unwrap().len(), 2);
        // Persisted across a fresh Router on the same DB.
        r.router.set_strategy(Strategy::QualityFirst).unwrap();
        let again = Router::new(r.db.clone(), Arc::new(MemoryVault::default()), Arc::new(MapFactory(HashMap::new())), r.events.clone());
        assert_eq!(again.strategy(), Strategy::QualityFirst);
        assert!(again.allow_paid());
    }

    #[tokio::test]
    async fn simulate_429_cools_the_active_model_and_reports_the_fallback() {
        let r = rig(vec![("a", "free", 1, vec![MockStep::Text("A".into())]), ("b", "free", 2, vec![])]);
        chat(&r).await.unwrap(); // a becomes the active model
        assert_eq!(r.router.pill().unwrap().unwrap().account, "a");
        assert!(r.router.simulate_429(AutoMode::Fast, 90).unwrap());
        let ev = r.events.named("router:failover");
        assert_eq!((ev[0]["simulated"].as_bool(), ev[0]["to"]["account"].as_str()), (Some(true), Some("b")));
        let pill = r.router.pill().unwrap().unwrap();
        assert_eq!((pill.account.as_str(), pill.cooling), ("b", 1));
        assert!(r.db.list_audit(5).unwrap()[0].action.starts_with("simulated failover"));
        assert_eq!(r.router.clear_cooldowns().unwrap(), 1);
        assert_eq!(r.router.pill().unwrap().unwrap().cooling, 0);
    }

    #[test]
    fn seeding_is_idempotent_ships_no_model_ids_and_respects_deletions() {
        let db = Database::open_in_memory().unwrap();
        seed::seed_defaults(&db).unwrap();
        let n_accounts = db.list_accounts().unwrap().len();
        assert!(n_accounts >= 6);
        // Only the offline mock ships a model; everything else is discovered live.
        let models = db.list_models().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model_id, "mock-1");
        seed::seed_defaults(&db).unwrap();
        assert_eq!((db.list_accounts().unwrap().len(), db.list_models().unwrap().len()), (n_accounts, 1));
        // Cerebras is seeded disabled (no renewing free tier), the mock too.
        let accts = db.list_accounts().unwrap();
        assert!(!accts.iter().find(|a| a.seed_id.as_deref() == Some("cerebras-trial")).unwrap().enabled);
        // A deleted seed account stays deleted.
        let g = accts.iter().find(|a| a.seed_id.as_deref() == Some("groq-free")).unwrap();
        db.delete_account(&g.id).unwrap();
        seed::seed_defaults(&db).unwrap();
        assert!(db.account_by_seed("groq-free").unwrap().is_none());
        // Free-tier limits for new models come from the seed, flagged unverified.
        assert!(seed::seed_limits("gemini-free").is_some() && seed::seed_priority("gemini-free").is_some());
    }

    #[test]
    fn views_never_contain_secrets_and_report_key_state() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        seed::seed_defaults(&db).unwrap();
        let vault = Arc::new(MemoryVault::default());
        vault.set("provider:groq-free", "gsk_SUPERSECRET").unwrap();
        let router = Router::new(db.clone(), vault, Arc::new(MapFactory(HashMap::new())), Arc::new(CollectSink::default()));
        for label in ["Groq Free", "Gemini Free"] {
            let a = db.list_accounts().unwrap().into_iter().find(|a| a.label == label).unwrap();
            router.ensure_row(&a.id, "some-model", true).unwrap();
        }
        let state = router.state().unwrap();
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("SUPERSECRET") && !json.contains("provider:groq-free"));
        let groq = state.providers.iter().find(|p| p.account.label == "Groq Free").unwrap();
        assert!(groq.account.has_key && groq.models.iter().all(|m| m.status == "ready" || m.status == "active"));
        let gem = state.providers.iter().find(|p| p.account.label == "Gemini Free").unwrap();
        assert!(!gem.account.has_key && gem.models.iter().all(|m| m.status == "nokey"));
    }

    // ---------------------------------------------------------------- live catalog, pin, fallback model

    /// A provider whose model list and chat behaviour are scripted; the answer text names the model that served it.
    struct Live {
        list: Mutex<Result<Vec<providers::DiscoveredModel>, ProviderError>>,
        fail_chat: bool,
        lists: Mutex<u32>,
    }
    impl Live {
        fn ok(ids: &[&str]) -> Arc<Live> {
            Arc::new(Live { list: Mutex::new(Ok(ids.iter().map(|i| providers::DiscoveredModel::bare(*i)).collect())), fail_chat: false, lists: Mutex::new(0) })
        }
    }
    #[async_trait]
    impl Provider for Live {
        async fn stream_chat(&self, r: &ChatRequest, on: &mut (dyn for<'s> FnMut(&'s str) + Send)) -> Result<Completion, ProviderError> {
            if self.fail_chat {
                return Err(ProviderError::RateLimited { retry_after_secs: Some(60.0), rate: Default::default(), message: "429".into() });
            }
            let t = format!("served by {}", r.model);
            on(&t);
            Ok(Completion { text: t, ..Default::default() })
        }
        async fn test(&self) -> Result<TestReport, ProviderError> { Ok(TestReport { ok: true, message: "ok".into(), models: vec![] }) }
        async fn list_models(&self) -> Result<Vec<providers::DiscoveredModel>, ProviderError> {
            *self.lists.lock().unwrap() += 1;
            self.list.lock().unwrap().clone()
        }
    }
    /// One `Live` per base_url.
    struct LiveFactory(HashMap<String, Arc<Live>>);
    impl ProviderFactory for LiveFactory {
        fn build(&self, s: ProviderSpec) -> Result<Arc<dyn Provider>, ProviderError> {
            Ok(self.0.get(s.base_url.as_deref().unwrap_or("")).cloned().ok_or_else(|| ProviderError::Config("no provider".into()))? as Arc<dyn Provider>)
        }
    }
    fn live_rig(accounts: Vec<(&str, &str, Arc<Live>)>) -> (Router, Arc<Database>, Arc<AtomicI64>, HashMap<String, String>) {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let mut map = HashMap::new();
        let mut ids = HashMap::new();
        for (name, tier, live) in accounts {
            let a = db.insert_account(&NewAccount { kind: "openai_compat", label: name, tier, keyring_key: None, base_url: Some(name), is_custom: true, enabled: true, seed_id: None, notes: "" }).unwrap();
            ids.insert(name.to_string(), a.id);
            map.insert(name.to_string(), live);
        }
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let c2 = clock.clone();
        let router = Router::new(db.clone(), Arc::new(MemoryVault::default()), Arc::new(LiveFactory(map)), Arc::new(CollectSink::default())).with_clock(Arc::new(move || c2.load(Ordering::SeqCst)));
        (router, db, clock, ids)
    }
    async fn ask(r: &Router, mode: AutoMode, pin: Option<&Pin>) -> Result<RoutedCompletion, RouterError> {
        r.chat_with(mode, pin, req(), Needs::default(), &mut |_| {}).await
    }

    #[tokio::test]
    async fn first_refresh_caches_the_live_list_and_adopts_a_few_models_into_auto() {
        let live = Live::ok(&["acme-pro-reasoner-405b", "acme-coder-32b", "acme-flash", "acme-nano", "acme-embed-v2", "acme-extra-9b"]);
        let (r, db, clock, ids) = live_rig(vec![("acme", "paid", live.clone())]);
        let id = &ids["acme"];
        let rep = r.refresh_catalog(id, false).await.unwrap();
        assert!(rep.ok && !rep.cached && rep.count == 6 && rep.adopted == 4, "{rep:?}");
        // Everything listed is cached (including the embedding model, flagged non-chat) but only a few joined Auto.
        let view = r.catalog_view(id).unwrap();
        assert_eq!(view.total, 6);
        assert!(!view.models.iter().find(|m| m.model_id == "acme-embed-v2").unwrap().chat);
        assert_eq!(view.models.iter().filter(|m| m.in_auto).count(), 4);
        assert!(!view.models.iter().find(|m| m.model_id == "acme-embed-v2").unwrap().in_auto);
        // A second call inside the TTL is served from cache without hitting the provider.
        let again = r.refresh_catalog(id, false).await.unwrap();
        assert!(again.cached);
        assert_eq!(*live.lists.lock().unwrap(), 1);
        // Past the TTL it is stale again; a forced refresh always fetches.
        clock.store(1_000_000 + catalog::CATALOG_TTL_SECS + 1, Ordering::SeqCst);
        assert!(r.catalog_is_stale(id));
        r.refresh_catalog(id, true).await.unwrap();
        assert_eq!(*live.lists.lock().unwrap(), 2);
        assert_eq!(db.list_models().unwrap().len(), 4, "a re-fetch never duplicates rows");
    }

    #[tokio::test]
    async fn retired_models_leave_auto_returned_ones_come_back_and_typed_ids_are_never_retired() {
        let live = Live::ok(&["m-a-70b", "m-b-70b", "m-c-70b"]);
        let (r, db, _c, ids) = live_rig(vec![("p", "paid", live.clone())]);
        let id = &ids["p"];
        r.refresh_catalog(id, true).await.unwrap();
        r.ensure_row(id, "typed-by-hand", true).unwrap();
        *live.list.lock().unwrap() = Ok(vec![providers::DiscoveredModel::bare("m-a-70b")]);
        let rep = r.refresh_catalog(id, true).await.unwrap();
        assert_eq!(rep.retired, 2);
        let rows = db.list_models().unwrap();
        let avail = |n: &str| rows.iter().find(|m| m.model_id == n).unwrap().available;
        assert_eq!((avail("m-a-70b"), avail("m-b-70b"), avail("typed-by-hand")), (true, false, true));
        // Auto no longer routes to the retired one.
        assert!(r.ranked(Some(AutoMode::Fast), Needs::default()).unwrap().iter().all(|c| c.model_id != "m-b-70b"));
        // An empty answer is treated as a flaky endpoint, not as "everything was retired".
        *live.list.lock().unwrap() = Ok(vec![]);
        assert_eq!(r.refresh_catalog(id, true).await.unwrap().retired, 0);
        // The model returns: it is available again.
        *live.list.lock().unwrap() = Ok(vec![providers::DiscoveredModel::bare("m-b-70b")]);
        r.refresh_catalog(id, true).await.unwrap();
        assert!(db.list_models().unwrap().iter().find(|m| m.model_id == "m-b-70b").unwrap().available);
    }

    #[tokio::test]
    async fn a_failed_refresh_is_recorded_and_keeps_the_old_cache() {
        let live = Live::ok(&["only-model-70b"]);
        let (r, db, _c, ids) = live_rig(vec![("p", "paid", live.clone())]);
        let id = &ids["p"];
        r.refresh_catalog(id, true).await.unwrap();
        *live.list.lock().unwrap() = Err(ProviderError::Auth("401: bad key".into()));
        let rep = r.refresh_catalog(id, true).await.unwrap();
        assert!(!rep.ok && rep.error.as_deref().unwrap().contains("401"));
        let v = r.catalog_view(id).unwrap();
        assert_eq!(v.total, 1, "stale cache beats an empty picker");
        assert!(v.error.contains("401"));
        assert_eq!(db.list_models().unwrap().len(), 1, "rows are not retired by a failed fetch");
    }

    #[tokio::test]
    async fn a_pinned_model_is_used_even_if_not_in_auto_and_fails_over_to_auto_or_not_by_setting() {
        let good = Live::ok(&["auto-model-70b"]);
        let picky = Live::ok(&["chosen-model-8b"]);
        let (r, _db, _c, ids) = live_rig(vec![("good", "free", good), ("picky", "paid", picky)]);
        r.refresh_catalog(&ids["good"], true).await.unwrap();
        r.refresh_catalog(&ids["picky"], true).await.unwrap();
        // Auto uses the free account; the paid one is not allowed.
        assert_eq!(ask(&r, AutoMode::Fast, None).await.unwrap().completion.text, "served by auto-model-70b");
        // Pinning a paid model that Auto would never touch works: naming it is the permission.
        let pin = Pin { account_id: ids["picky"].clone(), model_id: "chosen-model-8b".into() };
        r.set_pin(Some(pin.clone())).unwrap();
        let out = ask(&r, AutoMode::Fast, Some(&pin)).await.unwrap();
        assert_eq!((out.completion.text.as_str(), out.failovers), ("served by chosen-model-8b", 0));
        assert_eq!(r.pill().unwrap().unwrap().model_id, "chosen-model-8b");
        assert_eq!(r.state().unwrap().pin.unwrap().status, "ready");
        // The pinned model is cooling down: with fall-back on, Auto answers; with it off, the person gets the error.
        let row = r.ensure_row(&ids["picky"], "chosen-model-8b", false).unwrap();
        r.db.update_quota(&row.id, |q| q.start_cooldown(1_000_000, 300)).unwrap();
        assert_eq!(ask(&r, AutoMode::Fast, Some(&pin)).await.unwrap().completion.text, "served by auto-model-70b");
        r.set_pin_fallback(false).unwrap();
        let err = ask(&r, AutoMode::Fast, Some(&pin)).await.err().unwrap();
        assert!(matches!(err, RouterError::NoCandidates { .. }) && err.to_string().contains("cooling"), "{err}");
        // Clearing the pin returns to Auto.
        r.set_pin(None).unwrap();
        assert!(r.pin().is_none());
    }

    #[tokio::test]
    async fn a_chosen_model_that_429s_is_not_silently_replaced_when_fallback_is_off() {
        let limited = Arc::new(Live { list: Mutex::new(Ok(vec![providers::DiscoveredModel::bare("lim-70b")])), fail_chat: true, lists: Mutex::new(0) });
        let good = Live::ok(&["auto-70b"]);
        let (r, _db, _c, ids) = live_rig(vec![("lim", "free", limited), ("good", "free", good)]);
        r.refresh_catalog(&ids["lim"], true).await.unwrap();
        r.refresh_catalog(&ids["good"], true).await.unwrap();
        let pin = Pin { account_id: ids["lim"].clone(), model_id: "lim-70b".into() };
        r.set_pin_fallback(false).unwrap();
        let err = ask(&r, AutoMode::Fast, Some(&pin)).await.err().unwrap();
        assert!(matches!(err, RouterError::Provider(ProviderError::RateLimited { .. })), "{err}");
        // It still went into cooldown so the next Auto request skips it.
        let row = r.ensure_row(&ids["lim"], "lim-70b", false).unwrap();
        assert!(r.db.get_model(&row.id).unwrap().quota.cooldown_until.is_some());
        r.set_pin_fallback(true).unwrap();
        r.clear_cooldowns().unwrap();
        let out = ask(&r, AutoMode::Fast, Some(&pin)).await.unwrap();
        assert_eq!((out.completion.text.as_str(), out.failovers), ("served by auto-70b", 1));
    }

    #[tokio::test]
    async fn the_fallback_model_answers_only_when_every_auto_option_is_gone_and_free_resumes_afterwards() {
        let free = Arc::new(Live { list: Mutex::new(Ok(vec![providers::DiscoveredModel::bare("free-70b")])), fail_chat: true, lists: Mutex::new(0) });
        let cheap = Live::ok(&["cheap-paid-8b"]);
        let (r, db, _c, ids) = live_rig(vec![("free", "free", free), ("cheap", "paid", cheap)]);
        r.refresh_catalog(&ids["free"], true).await.unwrap();
        r.refresh_catalog(&ids["cheap"], true).await.unwrap();
        let fb = Pin { account_id: ids["cheap"].clone(), model_id: "cheap-paid-8b".into() };
        // Without a fallback the free failure surfaces.
        assert!(ask(&r, AutoMode::Fast, None).await.is_err());
        r.clear_cooldowns().unwrap();
        r.set_fallback_model(Some(fb)).unwrap();
        let out = ask(&r, AutoMode::Fast, None).await.unwrap();
        assert_eq!(out.completion.text, "served by cheap-paid-8b");
        assert!(out.display_name.ends_with("(fallback)"), "{}", out.display_name);
        assert!(db.list_audit(10).unwrap().iter().any(|a| a.action.contains("using fallback")));
        // The paid model is still not part of Auto itself (allow_paid stays off).
        assert!(r.ranked(Some(AutoMode::Fast), Needs::default()).unwrap().iter().all(|c| c.account_label != "cheap"));
        // Once free recovers (cooldown cleared) the very next request goes back to it: no sticky fallback.
        r.clear_cooldowns().unwrap();
        let ranked: Vec<String> = r.ranked(Some(AutoMode::Fast), Needs::default()).unwrap().into_iter().map(|c| c.account_label).collect();
        assert_eq!(ranked, ["free"]);
    }

    /// End to end over real HTTP: server A answers 429 with headers, server B streams SSE.
    /// Exercises DefaultFactory -> OpenAI-compatible client -> header parsing -> cooldown -> hot swap -> agent loop.
    #[tokio::test]
    async fn real_http_429_fails_over_and_the_agent_loop_completes_a_tool_turn() {
        use crate::agent::{run_agent, tools::default_registry, AgentConfig, AgentEvent, StopReason, ToolContext};
        use crate::router::testserver::{http_response, serve, sse_response};

        let limited = serve(vec![http_response("429 Too Many Requests", &[("retry-after", "17"), ("x-ratelimit-limit-requests", "100"), ("x-ratelimit-remaining-requests", "0"), ("x-ratelimit-reset-requests", "17s")], "{}")]).await;
        let turn1 = sse_response(&["data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"current_time\",\"arguments\":\"{}\"}}]}}]}\n\ndata: [DONE]\n\n"]);
        let turn2 = sse_response(&["data: {\"choices\":[{\"delta\":{\"content\":\"It is \"}}]}\n\n", "data: {\"choices\":[{\"delta\":{\"content\":\"time.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"]);
        let good = serve(vec![turn1, turn2]).await;

        let db = Arc::new(Database::open_in_memory().unwrap());
        for (name, prio, url) in [("limited", 1, &limited.base_url), ("good", 2, &good.base_url)] {
            let a = db.insert_account(&NewAccount { kind: "openai_compat", label: name, tier: "free", keyring_key: None, base_url: Some(&format!("{url}/v1")), is_custom: true, enabled: true, seed_id: None, notes: "" }).unwrap();
            db.insert_model(&NewModel { account_id: &a.id, model_id: "m", display_name: name, window_type: WindowType::Rpd, limit: 100, rpm_limit: 0, tpm_limit: 0, tools: true, vision: false, context: 128_000, roles: &["fast"], priority: prio, quality: 50, verified: true, source_note: "" }).unwrap();
        }
        let events = Arc::new(CollectSink::default());
        let router = Router::new(db.clone(), Arc::new(MemoryVault::default()), Arc::new(providers::DefaultFactory), events.clone());

        let log = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
        let l2 = log.clone();
        let emit = move |e: AgentEvent| l2.lock().unwrap().push(e);
        let out = run_agent(&router, &default_registry(), &AgentConfig::default(), vec![ChatMessage::user("what time is it?")], &ToolContext::default(), &emit).await.unwrap();

        assert_eq!((out.stop, out.turns, out.final_text.as_str()), (StopReason::Finished, 2, "It is time."));
        // The first turn failed over from the rate-limited server, the second went straight to the good one.
        let ev = events.named("router:failover");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["cooldownSecs"], 17);
        let limited_row = db.list_models().unwrap().into_iter().find(|m| m.display_name == "limited").unwrap();
        assert!(limited_row.quota.cooldown_until.is_some());
        assert_eq!(limited.requests.lock().unwrap().len(), 1, "the cooling model is not retried");
        assert_eq!(good.requests.lock().unwrap().len(), 2);
        // The tool result went back to the model in the second request.
        assert!(good.requests.lock().unwrap()[1].contains("\"role\":\"tool\""));
        assert!(log.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::ToolResult { ok: true, name, .. } if name == "current_time")));
    }
}
