//! Quota-aware multi-provider router: picks the best usable model for an Auto mode, streams through it,
//! and on 429 (or another failover-worthy error) cools it down and hot-swaps to the next candidate.

pub mod headers;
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
use crate::db::{now_secs, Database, DbError, RouterPill};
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
    /// Every model joined with its account and key state (not yet filtered).
    pub fn all_candidates(&self) -> Result<Vec<Candidate>, DbError> {
        let accounts: HashMap<String, _> = self.db.list_accounts()?.into_iter().map(|a| (a.id.clone(), a)).collect();
        // Keyring lookups happen outside the DB lock, once per account.
        let has_secret: HashMap<&str, bool> = accounts.iter().map(|(id, a)| (id.as_str(), a.keyring_key.as_deref().is_some_and(|k| self.vault.exists(k)))).collect();
        let mut out = Vec::new();
        for m in self.db.list_models()? {
            let Some(a) = accounts.get(&m.account_id) else { continue };
            out.push(Candidate {
                account_id: a.id.clone(),
                account_label: a.label.clone(),
                kind: a.kind.clone(),
                tier: Tier::parse(&a.tier).unwrap_or(Tier::Paid),
                base_url: a.base_url.clone(),
                keyring_key: a.keyring_key.clone(),
                has_secret: has_secret[a.id.as_str()],
                account_enabled: a.enabled,
                model_row_id: m.id,
                model_id: m.model_id,
                display_name: m.display_name,
                model_enabled: m.enabled,
                tools: m.tools,
                vision: m.vision,
                context: m.context,
                roles: m.roles,
                priority: m.priority,
                quality: m.quality,
                quota: m.quota,
            });
        }
        Ok(out)
    }

    pub fn ranked(&self, mode: Option<AutoMode>, needs: Needs) -> Result<Vec<Candidate>, DbError> {
        Ok(rank(self.all_candidates()?, &self.selection(mode, needs), self.now()))
    }

    // ------------------------------------------------------------ pill
    pub fn pill(&self) -> Result<Option<RouterPill>, DbError> {
        let now = self.now();
        let all = self.all_candidates()?;
        let sel = self.selection(None, Needs::default());
        let cooling = all.iter().filter(|c| c.account_enabled && c.model_enabled && c.quota.in_cooldown(now)).count() as i64;
        let active_id = self.active.lock().unwrap().clone();
        let active = active_id.and_then(|id| all.iter().find(|c| c.model_row_id == id && c.exclusion(&sel, now).is_none()).cloned());
        let Some(c) = active.or_else(|| rank(all, &sel, now).into_iter().next()) else { return Ok(None) };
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
        mut req: ChatRequest,
        needs: Needs,
        on_delta: &mut (dyn for<'s> FnMut(&'s str) + Send),
    ) -> Result<RoutedCompletion, RouterError> {
        let mut tried: HashSet<String> = HashSet::new();
        let mut failovers = 0u32;
        let mut last_err: Option<ProviderError> = None;

        loop {
            let next = self.ranked(Some(mode), needs)?.into_iter().find(|c| !tried.contains(&c.model_row_id));
            let Some(cand) = next else {
                return Err(match last_err {
                    Some(e) => RouterError::Provider(e),
                    None => RouterError::NoCandidates { mode: mode.label().into(), why: self.explain_empty(mode, needs)? },
                });
            };
            tried.insert(cand.model_row_id.clone());

            let secret = match cand.keyring_key.as_deref() {
                Some(k) => self.vault.get(k)?,
                None => None,
            };
            let provider = match self.factory.build(ProviderSpec { kind: cand.kind.clone(), base_url: cand.base_url.clone(), secret }) {
                Ok(p) => p,
                Err(e) => {
                    self.penalize_and_announce(&cand, &e, mode, &tried, false)?;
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
                        display_name: cand.display_name,
                        tier: cand.tier,
                        failovers,
                    });
                }
                Err(e) if e.is_failover() && !emitted => {
                    self.penalize_and_announce(&cand, &e, mode, &tried, false)?;
                    failovers += 1;
                    last_err = Some(e);
                }
                Err(e) => {
                    // Text already reached the UI (or the error is a config problem): swapping silently would duplicate output.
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
        // Ollama: whatever is installed becomes a selectable (unlimited) model.
        if a.kind == "ollama" {
            for name in &report.models {
                if self.db.find_model(&a.id, name)?.is_none() {
                    self.db.insert_model(&crate::db::NewModel {
                        account_id: &a.id,
                        model_id: name,
                        display_name: name,
                        window_type: quota::WindowType::Unlimited,
                        limit: 0,
                        rpm_limit: 0,
                        tpm_limit: 0,
                        tools: true,
                        vision: false,
                        context: 32_768,
                        roles: &["fast", "coding"],
                        priority: 50,
                        quality: 45,
                        verified: true,
                        source_note: "Discovered from the local Ollama install.",
                    })?;
                }
            }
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
    fn seeding_is_idempotent_preserves_edits_and_respects_deletions() {
        let db = Database::open_in_memory().unwrap();
        seed::seed_defaults(&db).unwrap();
        let n_accounts = db.list_accounts().unwrap().len();
        let n_models = db.list_models().unwrap().len();
        assert!(n_accounts >= 6 && n_models >= 10);
        // Every seeded limit is flagged unverified until the user edits it (unlimited rows have nothing to verify).
        assert!(db.list_models().unwrap().iter().all(|m| m.verified == (m.quota.window_type == WindowType::Unlimited)));
        let m = db.list_models().unwrap().into_iter().find(|m| m.model_id == "llama-3.3-70b-versatile").unwrap();
        db.set_model_limits(&m.id, WindowType::Rpd, 500, 20, 0).unwrap();
        seed::seed_defaults(&db).unwrap();
        assert_eq!((db.list_accounts().unwrap().len(), db.list_models().unwrap().len()), (n_accounts, n_models));
        let m = db.get_model(&m.id).unwrap();
        assert_eq!((m.quota.limit, m.quota.rpm_limit, m.verified), (500, 20, true));
        // Cerebras is seeded disabled (no renewing free tier), the mock too; nothing needing a key is usable yet.
        let accts = db.list_accounts().unwrap();
        assert!(!accts.iter().find(|a| a.seed_id.as_deref() == Some("cerebras-trial")).unwrap().enabled);
        // A deleted seed account stays deleted.
        let g = accts.iter().find(|a| a.seed_id.as_deref() == Some("groq-free")).unwrap();
        db.delete_account(&g.id).unwrap();
        seed::seed_defaults(&db).unwrap();
        assert!(db.account_by_seed("groq-free").unwrap().is_none());
    }

    #[test]
    fn views_never_contain_secrets_and_report_key_state() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        seed::seed_defaults(&db).unwrap();
        let vault = Arc::new(MemoryVault::default());
        vault.set("provider:groq-free", "gsk_SUPERSECRET").unwrap();
        let router = Router::new(db, vault, Arc::new(MapFactory(HashMap::new())), Arc::new(CollectSink::default()));
        let state = router.state().unwrap();
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("SUPERSECRET") && !json.contains("provider:groq-free"));
        let groq = state.providers.iter().find(|p| p.account.label == "Groq Free").unwrap();
        assert!(groq.account.has_key && groq.models.iter().all(|m| m.status == "ready" || m.status == "active"));
        let gem = state.providers.iter().find(|p| p.account.label == "Gemini Free").unwrap();
        assert!(!gem.account.has_key && gem.models.iter().all(|m| m.status == "nokey"));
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
