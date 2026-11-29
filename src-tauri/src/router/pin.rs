//! "Use this exact model": a persisted choice that overrides Auto selection for chat (and optionally issue runs).
//! Stored in the kv table so it survives the restarts that happen whenever Conduit rebuilds itself.

use crate::db::Database;
use serde::{Deserialize, Serialize};

pub const KV_PIN: &str = "router.pin";
/// Fall back to Auto when the pinned model cannot answer (429, auth, outage). On by default: a 429 should never strand a run.
pub const KV_PIN_FALLBACK: &str = "router.pin_fallback";
/// Also use the pinned model for autonomous issue-to-PR runs (off by default: those are long and tool-heavy).
pub const KV_PIN_PIPELINE: &str = "router.pin_pipeline";
/// Safety net for Auto: when every free/auto candidate is exhausted or failing, use this model instead (typically a
/// cheap paid one). Auto tries it only after everything else, and every new request tries Auto first again, so the
/// free tiers take over again by themselves as soon as they recover.
pub const KV_FALLBACK_MODEL: &str = "router.fallback_model";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub account_id: String,
    pub model_id: String,
}

impl Pin {
    pub fn load(db: &Database) -> Option<Pin> {
        Self::load_key(db, KV_PIN)
    }

    pub fn load_key(db: &Database, key: &str) -> Option<Pin> {
        let raw = db.kv_get(key).ok().flatten()?;
        serde_json::from_str(&raw).ok().filter(|p: &Pin| !p.account_id.is_empty() && !p.model_id.is_empty())
    }

    /// The pin an issue run should use, if the person opted in.
    pub fn for_pipeline(db: &Database) -> Option<Pin> {
        if db.kv_get(KV_PIN_PIPELINE).ok().flatten().as_deref() == Some("1") {
            Self::load(db)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_round_trips_and_garbage_is_ignored() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(Pin::load(&db), None);
        db.kv_set(KV_PIN, r#"{"accountId":"a1","modelId":"org/m:1"}"#).unwrap();
        assert_eq!(Pin::load(&db), Some(Pin { account_id: "a1".into(), model_id: "org/m:1".into() }));
        db.kv_set(KV_PIN, "{not json").unwrap();
        assert_eq!(Pin::load(&db), None);
        db.kv_set(KV_PIN, r#"{"accountId":"","modelId":"x"}"#).unwrap();
        assert_eq!(Pin::load(&db), None);
    }

    #[test]
    fn pipeline_only_follows_the_pin_when_opted_in() {
        let db = Database::open_in_memory().unwrap();
        db.kv_set(KV_PIN, r#"{"accountId":"a","modelId":"m"}"#).unwrap();
        assert_eq!(Pin::for_pipeline(&db), None);
        db.kv_set(KV_PIN_PIPELINE, "1").unwrap();
        assert!(Pin::for_pipeline(&db).is_some());
    }
}
