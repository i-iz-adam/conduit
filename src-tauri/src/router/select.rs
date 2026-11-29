//! Auto-model selection: filter candidates by capability, role, key and quota state, then rank by strategy.
//! Pure functions over `Candidate`, so failover and ranking are testable without a database or network.

use super::quota::QuotaRow;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoMode {
    Fast,
    Coding,
    Reasoning,
}

impl AutoMode {
    pub fn role(&self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Coding => "coding",
            Self::Reasoning => "reasoning",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Fast => "Auto: Fast",
            Self::Coding => "Auto: Coding",
            Self::Reasoning => "Auto: Reasoning",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "fast" => Self::Fast,
            "coding" => Self::Coding,
            "reasoning" => Self::Reasoning,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    FreeFirst,
    QualityFirst,
}

impl Strategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FreeFirst => "free_first",
            Self::QualityFirst => "quality_first",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "free_first" => Some(Self::FreeFirst),
            "quality_first" => Some(Self::QualityFirst),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Free,
    Local,
    Subscription,
    Paid,
}

impl Tier {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "free" => Self::Free,
            "local" => Self::Local,
            "subscription" => Self::Subscription,
            "paid" => Self::Paid,
            _ => return None,
        })
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Local => "local",
            Self::Subscription => "subscription",
            Self::Paid => "paid",
        }
    }
    /// Free-First order: Free Tier -> Local Hardware -> Subscription -> Paid.
    fn rank(&self) -> u8 {
        match self {
            Self::Free => 0,
            Self::Local => 1,
            Self::Subscription => 2,
            Self::Paid => 3,
        }
    }
}

/// What the request itself requires of the model.
#[derive(Debug, Clone, Copy, Default)]
pub struct Needs {
    pub tools: bool,
    pub vision: bool,
    pub min_context: i64,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub account_id: String,
    pub account_label: String,
    pub kind: String,
    pub tier: Tier,
    pub base_url: Option<String>,
    pub keyring_key: Option<String>,
    pub has_secret: bool,
    pub account_enabled: bool,
    pub model_row_id: String,
    pub model_id: String,
    pub display_name: String,
    pub model_enabled: bool,
    /// False once a live fetch stopped listing this model.
    pub available: bool,
    pub tools: bool,
    pub vision: bool,
    pub context: i64,
    pub roles: Vec<String>,
    pub priority: i64,
    pub quality: i64,
    pub quota: QuotaRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Excluded {
    Disabled,
    Unavailable,
    NoKey,
    PaidNotAllowed,
    MissingCapability,
    WrongRole,
    Cooldown,
    Capped,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    /// `None` = ignore role (used for status badges).
    pub mode: Option<AutoMode>,
    pub strategy: Strategy,
    pub allow_paid: bool,
    pub needs: Needs,
}

impl Candidate {
    pub fn exclusion(&self, sel: &Selection, now: i64) -> Option<Excluded> {
        if !self.account_enabled || !self.model_enabled {
            return Some(Excluded::Disabled);
        }
        if !self.available {
            return Some(Excluded::Unavailable);
        }
        if self.keyring_key.is_some() && !self.has_secret {
            return Some(Excluded::NoKey);
        }
        if self.tier == Tier::Paid && !sel.allow_paid {
            return Some(Excluded::PaidNotAllowed);
        }
        if (sel.needs.tools && !self.tools)
            || (sel.needs.vision && !self.vision)
            || (sel.needs.min_context > 0 && self.context < sel.needs.min_context)
        {
            return Some(Excluded::MissingCapability);
        }
        if let Some(m) = sel.mode {
            if !self.roles.iter().any(|r| r == m.role()) {
                return Some(Excluded::WrongRole);
            }
        }
        if self.quota.in_cooldown(now) {
            return Some(Excluded::Cooldown);
        }
        if self.quota.is_capped(now) {
            return Some(Excluded::Capped);
        }
        None
    }

    /// Eligibility of a model the person chose by hand (pinned, or the configured fallback). Role, the Auto on/off
    /// switch, the 90% safety cap and the paid gate are for Auto only: naming a model is the permission. It still has
    /// to be reachable (account on, key stored, still listed, supports what the request needs, not cooling down).
    pub fn exclusion_explicit(&self, needs: &Needs, now: i64) -> Option<Excluded> {
        if !self.account_enabled {
            return Some(Excluded::Disabled);
        }
        if !self.available {
            return Some(Excluded::Unavailable);
        }
        if self.keyring_key.is_some() && !self.has_secret {
            return Some(Excluded::NoKey);
        }
        if (needs.tools && !self.tools) || (needs.vision && !self.vision) || (needs.min_context > 0 && self.context < needs.min_context) {
            return Some(Excluded::MissingCapability);
        }
        if self.quota.in_cooldown(now) {
            return Some(Excluded::Cooldown);
        }
        None
    }

    fn headroom(&self, now: i64) -> f64 {
        1.0 - self.quota.used_fraction(now)
    }
}

/// Usable candidates, best first.
pub fn rank(cands: Vec<Candidate>, sel: &Selection, now: i64) -> Vec<Candidate> {
    let mut usable: Vec<Candidate> = cands.into_iter().filter(|c| c.exclusion(sel, now).is_none()).collect();
    let fcmp = |a: f64, b: f64| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    usable.sort_by(|a, b| {
        let (ha, hb) = (a.headroom(now), b.headroom(now));
        let tier = a.tier.rank().cmp(&b.tier.rank());
        let by_priority = a.priority.cmp(&b.priority).then(fcmp(hb, ha));
        match sel.strategy {
            Strategy::FreeFirst => tier.then_with(|| {
                if a.tier == Tier::Subscription {
                    // A subscription pool is shared across many models: prefer the one with most headroom.
                    fcmp(hb, ha).then(a.priority.cmp(&b.priority))
                } else {
                    by_priority
                }
            }),
            Strategy::QualityFirst => b.quality.cmp(&a.quality).then(tier).then(by_priority),
        }
    });
    usable
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::router::quota::WindowType;

    pub fn cand(id: &str, tier: Tier, priority: i64, quality: i64, roles: &[&str]) -> Candidate {
        Candidate {
            account_id: format!("acct-{id}"),
            account_label: id.to_string(),
            kind: "openai_compat".into(),
            tier,
            base_url: None,
            keyring_key: None,
            has_secret: false,
            account_enabled: true,
            model_row_id: format!("row-{id}"),
            model_id: format!("model-{id}"),
            display_name: id.to_string(),
            model_enabled: true,
            available: true,
            tools: true,
            vision: false,
            context: 128_000,
            roles: roles.iter().map(|s| s.to_string()).collect(),
            priority,
            quality,
            quota: QuotaRow::new(WindowType::Rpd, 100),
        }
    }

    fn sel(mode: AutoMode, strategy: Strategy) -> Selection {
        Selection { mode: Some(mode), strategy, allow_paid: false, needs: Needs::default() }
    }

    fn ids(v: &[Candidate]) -> Vec<&str> { v.iter().map(|c| c.account_label.as_str()).collect() }

    const NOW: i64 = 1_000_000;

    #[test]
    fn free_first_orders_free_local_subscription_and_hides_paid_unless_allowed() {
        let c = vec![
            cand("paid", Tier::Paid, 1, 99, &["fast"]),
            cand("sub", Tier::Subscription, 1, 90, &["fast"]),
            cand("local", Tier::Local, 1, 40, &["fast"]),
            cand("free", Tier::Free, 5, 60, &["fast"]),
        ];
        let s = sel(AutoMode::Fast, Strategy::FreeFirst);
        assert_eq!(ids(&rank(c.clone(), &s, NOW)), ["free", "local", "sub"]);
        let allow = Selection { allow_paid: true, ..s };
        assert_eq!(ids(&rank(c, &allow, NOW)), ["free", "local", "sub", "paid"]);
    }

    #[test]
    fn free_first_uses_priority_then_headroom_inside_a_tier() {
        let mut a = cand("a", Tier::Free, 10, 50, &["fast"]);
        let b = cand("b", Tier::Free, 10, 50, &["fast"]);
        a.quota.used = 50; // same priority, but `a` has less headroom
        let c = cand("c", Tier::Free, 1, 50, &["fast"]);
        let r = rank(vec![a, b, c], &sel(AutoMode::Fast, Strategy::FreeFirst), NOW);
        assert_eq!(ids(&r), ["c", "b", "a"]);
    }

    #[test]
    fn subscription_pool_prefers_most_headroom_over_priority() {
        let mut a = cand("a", Tier::Subscription, 1, 50, &["fast"]);
        a.quota.used = 80;
        let b = cand("b", Tier::Subscription, 9, 50, &["fast"]);
        let r = rank(vec![a, b], &sel(AutoMode::Fast, Strategy::FreeFirst), NOW);
        assert_eq!(ids(&r), ["b", "a"]);
    }

    #[test]
    fn quality_first_orders_by_quality_before_tier() {
        let c = vec![
            cand("free-weak", Tier::Free, 1, 40, &["coding"]),
            cand("sub-strong", Tier::Subscription, 1, 90, &["coding"]),
            cand("free-mid", Tier::Free, 2, 70, &["coding"]),
        ];
        let r = rank(c, &sel(AutoMode::Coding, Strategy::QualityFirst), NOW);
        assert_eq!(ids(&r), ["sub-strong", "free-mid", "free-weak"]);
    }

    #[test]
    fn filters_by_role_and_capability() {
        let mut no_tools = cand("no-tools", Tier::Free, 1, 50, &["coding"]);
        no_tools.tools = false;
        let mut small = cand("small", Tier::Free, 2, 50, &["coding"]);
        small.context = 8_000;
        let ok = cand("ok", Tier::Free, 3, 50, &["coding", "reasoning"]);
        let fast_only = cand("fast-only", Tier::Free, 0, 50, &["fast"]);
        let needs = Needs { tools: true, vision: false, min_context: 32_000 };
        let s = Selection { needs, ..sel(AutoMode::Coding, Strategy::FreeFirst) };
        assert_eq!(ids(&rank(vec![no_tools, small, ok.clone(), fast_only], &s, NOW)), ["ok"]);
        assert_eq!(ok.exclusion(&sel(AutoMode::Fast, Strategy::FreeFirst), NOW), Some(Excluded::WrongRole));
    }

    #[test]
    fn explicit_choice_ignores_role_enabled_cap_and_paid_gate_but_not_reachability() {
        let needs = Needs { tools: true, ..Default::default() };
        let mut c = cand("c", Tier::Paid, 1, 50, &["fast"]);
        c.model_enabled = false;
        c.quota.used = 99;
        assert_eq!(c.exclusion_explicit(&needs, NOW), None, "paid, disabled for Auto, over the cap: still usable when chosen");
        c.tools = false;
        assert_eq!(c.exclusion_explicit(&needs, NOW), Some(Excluded::MissingCapability));
        c.tools = true;
        c.quota.cooldown_until = Some(NOW + 5);
        assert_eq!(c.exclusion_explicit(&needs, NOW), Some(Excluded::Cooldown));
        c.quota.cooldown_until = None;
        c.available = false;
        assert_eq!(c.exclusion_explicit(&needs, NOW), Some(Excluded::Unavailable));
        c.available = true;
        c.account_enabled = false;
        assert_eq!(c.exclusion_explicit(&needs, NOW), Some(Excluded::Disabled));
    }

    #[test]
    fn excludes_cooldown_capped_disabled_and_missing_key() {
        let mut cooling = cand("cooling", Tier::Free, 1, 50, &["fast"]);
        cooling.quota.cooldown_until = Some(NOW + 30);
        let mut capped = cand("capped", Tier::Free, 1, 50, &["fast"]);
        capped.quota.used = 95;
        capped.quota.reset_at = Some(NOW + 100);
        let mut off = cand("off", Tier::Free, 1, 50, &["fast"]);
        off.account_enabled = false;
        let mut nokey = cand("nokey", Tier::Free, 1, 50, &["fast"]);
        nokey.keyring_key = Some("provider:x".into());
        let good = cand("good", Tier::Free, 9, 50, &["fast"]);
        let s = sel(AutoMode::Fast, Strategy::FreeFirst);
        assert_eq!(cooling.exclusion(&s, NOW), Some(Excluded::Cooldown));
        assert_eq!(capped.exclusion(&s, NOW), Some(Excluded::Capped));
        assert_eq!(off.exclusion(&s, NOW), Some(Excluded::Disabled));
        assert_eq!(nokey.exclusion(&s, NOW), Some(Excluded::NoKey));
        assert_eq!(ids(&rank(vec![cooling.clone(), capped, off, nokey, good], &s, NOW)), ["good"]);
        // Cooldown expiry makes it eligible again.
        assert!(cooling.exclusion(&s, NOW + 31).is_none());
    }
}
