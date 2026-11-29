//! Provider accounts, model quota rows and the audit log (Slice 2). Quota arithmetic itself lives in
//! `router::quota`; this layer only loads a row, lets a closure mutate it under the lock, and saves it.

use super::{now_secs, Database, DbError, DbResult};
use crate::router::quota::{QuotaRow, WindowType};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRow {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub tier: String,
    pub keyring_key: Option<String>,
    pub base_url: Option<String>,
    pub is_custom: bool,
    pub enabled: bool,
    pub seed_id: Option<String>,
    pub notes: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct ModelRow {
    pub id: String,
    pub account_id: String,
    pub model_id: String,
    pub display_name: String,
    pub enabled: bool,
    pub tools: bool,
    pub vision: bool,
    pub context: i64,
    pub roles: Vec<String>,
    pub priority: i64,
    pub quality: i64,
    pub verified: bool,
    pub source_note: String,
    /// False once a live fetch stopped listing the model (retired upstream).
    pub available: bool,
    /// Typed in or pinned by id: a provider's listing never marks it unavailable.
    pub manual: bool,
    pub quota: QuotaRow,
}

pub struct NewAccount<'a> {
    pub kind: &'a str,
    pub label: &'a str,
    pub tier: &'a str,
    pub keyring_key: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub is_custom: bool,
    pub enabled: bool,
    pub seed_id: Option<&'a str>,
    pub notes: &'a str,
}

pub struct NewModel<'a> {
    pub account_id: &'a str,
    pub model_id: &'a str,
    pub display_name: &'a str,
    pub window_type: WindowType,
    pub limit: i64,
    pub rpm_limit: i64,
    pub tpm_limit: i64,
    pub tools: bool,
    pub vision: bool,
    pub context: i64,
    pub roles: &'a [&'a str],
    pub priority: i64,
    pub quality: i64,
    pub verified: bool,
    pub source_note: &'a str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub id: i64,
    pub ts: i64,
    pub actor: String,
    pub action: String,
    pub status: String,
}

const ACCOUNT_COLS: &str = "id, kind, label, tier, keyring_key, base_url, is_custom, enabled, seed_id, notes, created_at";
const MODEL_COLS: &str = "id, account_id, model_id, display_name, enabled, capabilities_json, roles_json, priority, quality, verified, source_note, \
     window_type, used_count, limit_count, reset_at, window_start, cooldown_until, safety_cap_pct, rpm_limit, tpm_limit, minute_start, minute_requests, minute_tokens, available, manual";

fn row_to_account(r: &Row<'_>) -> rusqlite::Result<AccountRow> {
    Ok(AccountRow {
        id: r.get(0)?,
        kind: r.get(1)?,
        label: r.get(2)?,
        tier: r.get(3)?,
        keyring_key: r.get(4)?,
        base_url: r.get(5)?,
        is_custom: r.get::<_, i64>(6)? != 0,
        enabled: r.get::<_, i64>(7)? != 0,
        seed_id: r.get(8)?,
        notes: r.get(9)?,
        created_at: r.get(10)?,
    })
}

fn row_to_model(r: &Row<'_>) -> rusqlite::Result<ModelRow> {
    let caps: serde_json::Value = serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default();
    let roles: Vec<String> = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default();
    let wt: String = r.get(11)?;
    let quota = QuotaRow {
        window_type: WindowType::parse(&wt).unwrap_or(WindowType::Unlimited),
        used: r.get(12)?,
        limit: r.get(13)?,
        reset_at: r.get(14)?,
        window_start: r.get(15)?,
        cooldown_until: r.get(16)?,
        safety_cap_pct: r.get(17)?,
        rpm_limit: r.get(18)?,
        tpm_limit: r.get(19)?,
        minute_start: r.get(20)?,
        minute_requests: r.get(21)?,
        minute_tokens: r.get(22)?,
    };
    Ok(ModelRow {
        id: r.get(0)?,
        account_id: r.get(1)?,
        model_id: r.get(2)?,
        display_name: r.get(3)?,
        enabled: r.get::<_, i64>(4)? != 0,
        tools: caps["tools"].as_bool().unwrap_or(true),
        vision: caps["vision"].as_bool().unwrap_or(false),
        context: caps["context"].as_i64().unwrap_or(128_000),
        roles,
        priority: r.get(7)?,
        quality: r.get(8)?,
        verified: r.get::<_, i64>(9)? != 0,
        source_note: r.get(10)?,
        available: r.get::<_, i64>(23)? != 0,
        manual: r.get::<_, i64>(24)? != 0,
        quota,
    })
}

fn write_quota(c: &rusqlite::Connection, id: &str, q: &QuotaRow) -> rusqlite::Result<usize> {
    c.execute(
        "UPDATE model_quotas SET window_type=?2, used_count=?3, limit_count=?4, reset_at=?5, window_start=?6,
                cooldown_until=?7, safety_cap_pct=?8, rpm_limit=?9, tpm_limit=?10, minute_start=?11,
                minute_requests=?12, minute_tokens=?13 WHERE id=?1",
        params![id, q.window_type.as_str(), q.used, q.limit, q.reset_at, q.window_start, q.cooldown_until, q.safety_cap_pct, q.rpm_limit, q.tpm_limit, q.minute_start, q.minute_requests, q.minute_tokens],
    )
}

impl Database {
    // ------------------------------------------------------------ accounts
    pub fn list_accounts(&self) -> DbResult<Vec<AccountRow>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {ACCOUNT_COLS} FROM provider_accounts ORDER BY created_at, rowid"))?;
        let rows = stmt.query_map([], row_to_account)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_account(&self, id: &str) -> DbResult<AccountRow> {
        self.lock()
            .query_row(&format!("SELECT {ACCOUNT_COLS} FROM provider_accounts WHERE id=?1"), [id], row_to_account)
            .optional()?
            .ok_or_else(|| DbError::Invalid(format!("unknown provider account: {id}")))
    }

    pub fn account_by_seed(&self, seed_id: &str) -> DbResult<Option<AccountRow>> {
        Ok(self.lock().query_row(&format!("SELECT {ACCOUNT_COLS} FROM provider_accounts WHERE seed_id=?1"), [seed_id], row_to_account).optional()?)
    }

    pub fn insert_account(&self, a: &NewAccount<'_>) -> DbResult<AccountRow> {
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.lock();
        c.execute(
            "INSERT INTO provider_accounts (id, kind, label, tier, keyring_key, base_url, is_custom, enabled, seed_id, notes, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![id, a.kind, a.label, a.tier, a.keyring_key, a.base_url, a.is_custom as i64, a.enabled as i64, a.seed_id, a.notes, now_secs()],
        )?;
        Ok(c.query_row(&format!("SELECT {ACCOUNT_COLS} FROM provider_accounts WHERE id=?1"), [&id], row_to_account)?)
    }

    pub fn set_account_enabled(&self, id: &str, enabled: bool) -> DbResult<()> {
        if self.lock().execute("UPDATE provider_accounts SET enabled=?2 WHERE id=?1", params![id, enabled as i64])? == 0 {
            return Err(DbError::Invalid(format!("unknown provider account: {id}")));
        }
        Ok(())
    }

    /// Returns the keyring key the caller must also delete from the vault. Models cascade.
    pub fn delete_account(&self, id: &str) -> DbResult<Option<String>> {
        let acct = self.get_account(id)?;
        self.lock().execute("DELETE FROM provider_accounts WHERE id=?1", [id])?;
        // A deleted seed account must not come back on the next launch.
        if let Some(seed) = &acct.seed_id {
            self.kv_set(&format!("seed.deleted.{seed}"), "1")?;
        }
        Ok(acct.keyring_key)
    }

    // ------------------------------------------------------------ models
    pub fn list_models(&self) -> DbResult<Vec<ModelRow>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {MODEL_COLS} FROM model_quotas ORDER BY priority, rowid"))?;
        let rows = stmt.query_map([], row_to_model)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_model(&self, id: &str) -> DbResult<ModelRow> {
        self.lock()
            .query_row(&format!("SELECT {MODEL_COLS} FROM model_quotas WHERE id=?1"), [id], row_to_model)
            .optional()?
            .ok_or_else(|| DbError::Invalid(format!("unknown model: {id}")))
    }

    pub fn find_model(&self, account_id: &str, model_id: &str) -> DbResult<Option<ModelRow>> {
        Ok(self.lock().query_row(&format!("SELECT {MODEL_COLS} FROM model_quotas WHERE account_id=?1 AND model_id=?2"), params![account_id, model_id], row_to_model).optional()?)
    }

    pub fn insert_model(&self, m: &NewModel<'_>) -> DbResult<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let caps = serde_json::json!({"tools": m.tools, "vision": m.vision, "context": m.context}).to_string();
        let roles = serde_json::to_string(m.roles).unwrap_or_else(|_| "[]".into());
        self.lock().execute(
            "INSERT INTO model_quotas (id, account_id, model_id, display_name, window_type, limit_count, rpm_limit, tpm_limit,
                                       capabilities_json, roles_json, priority, quality, verified, source_note)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![id, m.account_id, m.model_id, m.display_name, m.window_type.as_str(), m.limit, m.rpm_limit, m.tpm_limit, caps, roles, m.priority, m.quality, m.verified as i64, m.source_note],
        )?;
        Ok(id)
    }

    pub fn set_model_enabled(&self, id: &str, enabled: bool) -> DbResult<()> {
        if self.lock().execute("UPDATE model_quotas SET enabled=?2 WHERE id=?1", params![id, enabled as i64])? == 0 {
            return Err(DbError::Invalid(format!("unknown model: {id}")));
        }
        Ok(())
    }

    /// Edits the limits of a model row (seed data is editable). Setting limits marks them user-confirmed.
    pub fn set_model_limits(&self, id: &str, window: WindowType, limit: i64, rpm_limit: i64, tpm_limit: i64) -> DbResult<()> {
        if limit < 0 || rpm_limit < 0 || tpm_limit < 0 {
            return Err(DbError::Invalid("limits cannot be negative".into()));
        }
        let n = self.lock().execute(
            "UPDATE model_quotas SET window_type=?2, limit_count=?3, rpm_limit=?4, tpm_limit=?5, verified=1,
                    used_count=0, reset_at=NULL, window_start=NULL WHERE id=?1",
            params![id, window.as_str(), limit, rpm_limit, tpm_limit],
        )?;
        if n == 0 {
            return Err(DbError::Invalid(format!("unknown model: {id}")));
        }
        Ok(())
    }

    pub fn set_model_available(&self, id: &str, available: bool) -> DbResult<()> {
        self.lock().execute("UPDATE model_quotas SET available=?2 WHERE id=?1", params![id, available as i64])?;
        Ok(())
    }

    pub fn set_model_manual(&self, id: &str, manual: bool) -> DbResult<()> {
        self.lock().execute("UPDATE model_quotas SET manual=?2 WHERE id=?1", params![id, manual as i64])?;
        Ok(())
    }

    /// Refreshes what a live fetch learned about a row without touching limits, priority or the enabled flag.
    pub fn set_model_capabilities(&self, id: &str, tools: bool, vision: bool, context: i64) -> DbResult<()> {
        let caps = serde_json::json!({"tools": tools, "vision": vision, "context": context}).to_string();
        self.lock().execute("UPDATE model_quotas SET capabilities_json=?2 WHERE id=?1", params![id, caps])?;
        Ok(())
    }

    pub fn delete_model(&self, id: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM model_quotas WHERE id=?1", [id])?;
        Ok(())
    }

    /// Atomically loads a quota row, applies `f`, and saves it. Returns the updated row.
    pub fn update_quota<F: FnOnce(&mut QuotaRow)>(&self, model_row_id: &str, f: F) -> DbResult<QuotaRow> {
        let c = self.lock();
        let mut m = c
            .query_row(&format!("SELECT {MODEL_COLS} FROM model_quotas WHERE id=?1"), [model_row_id], row_to_model)
            .optional()?
            .ok_or_else(|| DbError::Invalid(format!("unknown model: {model_row_id}")))?;
        f(&mut m.quota);
        write_quota(&c, model_row_id, &m.quota)?;
        Ok(m.quota)
    }

    pub fn clear_all_cooldowns(&self) -> DbResult<usize> {
        Ok(self.lock().execute("UPDATE model_quotas SET cooldown_until = NULL WHERE cooldown_until IS NOT NULL", [])?)
    }

    // ------------------------------------------------------------ audit
    pub fn audit(&self, workspace_id: Option<&str>, actor: &str, action: &str, status: &str) -> DbResult<()> {
        self.lock().execute(
            "INSERT INTO audit_log (ts, workspace_id, actor, action, status) VALUES (?1,?2,?3,?4,?5)",
            params![now_secs(), workspace_id, actor, action, status],
        )?;
        Ok(())
    }

    pub fn list_audit(&self, limit: usize) -> DbResult<Vec<AuditEntry>> {
        let c = self.lock();
        let mut stmt = c.prepare("SELECT id, ts, actor, action, status FROM audit_log ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt
            .query_map([limit as i64], |r| Ok(AuditEntry { id: r.get(0)?, ts: r.get(1)?, actor: r.get(2)?, action: r.get(3)?, status: r.get(4)? }))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
