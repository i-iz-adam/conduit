//! Read-only projections sent to the WebView. Never contains a secret, only `has_key`.

use super::select::{Needs, Selection};
use super::Router;
use crate::db::{AuditEntry, DbError, RouterPill};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub tier: String,
    pub base_url: Option<String>,
    pub is_custom: bool,
    pub seeded: bool,
    pub enabled: bool,
    pub needs_key: bool,
    pub has_key: bool,
    pub notes: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelView {
    pub id: String,
    pub model_id: String,
    pub display_name: String,
    pub enabled: bool,
    pub roles: Vec<String>,
    pub priority: i64,
    pub quality: i64,
    pub verified: bool,
    pub source_note: String,
    pub window_type: String,
    pub used: i64,
    pub limit: i64,
    pub used_pct: i64,
    pub reset_in: Option<i64>,
    pub cooldown_in: Option<i64>,
    pub rpm_limit: i64,
    pub minute_requests: i64,
    pub tpm_limit: i64,
    pub minute_tokens: i64,
    /// active | ready | cooldown | capped | nokey | disabled
    pub status: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub account: AccountView,
    pub models: Vec<ModelView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterState {
    pub strategy: String,
    pub allow_paid: bool,
    pub providers: Vec<ProviderView>,
    pub pill: Option<RouterPill>,
    pub audit: Vec<AuditEntry>,
    pub now: i64,
}

impl Router {
    pub fn state(&self) -> Result<RouterState, DbError> {
        let now = self.now();
        let sel = Selection { mode: None, strategy: self.strategy(), allow_paid: true, needs: Needs::default() };
        let active = self.pill()?.map(|p| (p.account, p.model_id));
        let cands = self.all_candidates()?;
        let mut providers = Vec::new();
        for a in self.db().list_accounts()? {
            let mut models = Vec::new();
            for c in cands.iter().filter(|c| c.account_id == a.id) {
                let q = c.quota.rolled(now);
                let status = match c.exclusion(&sel, now) {
                    Some(super::select::Excluded::Disabled) => "disabled",
                    Some(super::select::Excluded::NoKey) => "nokey",
                    Some(super::select::Excluded::Cooldown) => "cooldown",
                    Some(super::select::Excluded::Capped) => "capped",
                    _ if active.as_ref().is_some_and(|(acct, m)| *acct == c.account_label && *m == c.model_id) => "active",
                    _ => "ready",
                };
                let m = self.db().get_model(&c.model_row_id)?;
                models.push(ModelView {
                    id: c.model_row_id.clone(),
                    model_id: c.model_id.clone(),
                    display_name: c.display_name.clone(),
                    enabled: c.model_enabled,
                    roles: c.roles.clone(),
                    priority: c.priority,
                    quality: c.quality,
                    verified: m.verified,
                    source_note: m.source_note,
                    window_type: q.window_type.as_str().into(),
                    used: q.used,
                    limit: q.limit,
                    used_pct: (q.used_fraction(now) * 100.0).round().min(100.0) as i64,
                    reset_in: q.reset_in(now),
                    cooldown_in: q.cooldown_until.filter(|c| *c > now).map(|c| c - now),
                    rpm_limit: q.rpm_limit,
                    minute_requests: q.minute_requests,
                    tpm_limit: q.tpm_limit,
                    minute_tokens: q.minute_tokens,
                    status: status.into(),
                });
            }
            let has_key = a.keyring_key.as_deref().is_some_and(|k| self.vault().exists(k));
            providers.push(ProviderView {
                account: AccountView {
                    id: a.id,
                    kind: a.kind,
                    label: a.label,
                    tier: a.tier,
                    base_url: a.base_url,
                    is_custom: a.is_custom,
                    seeded: a.seed_id.is_some(),
                    enabled: a.enabled,
                    needs_key: a.keyring_key.is_some(),
                    has_key,
                    notes: a.notes,
                },
                models,
            });
        }
        Ok(RouterState { strategy: self.strategy().as_str().into(), allow_paid: self.allow_paid(), providers, pill: self.pill()?, audit: self.db().list_audit(8)?, now })
    }
}
