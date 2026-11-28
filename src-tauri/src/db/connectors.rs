//! Connector instances (N per service), their per-workspace bindings, and the workspace -> GitHub repo link.
//! Rows never hold a secret: `keyring_key` is only a name inside the OS keyring.

use super::{now_secs, Database, DbError, DbResult};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRow {
    pub id: String,
    pub connector_type: String,
    pub alias: String,
    pub label: String,
    pub color_tag: String,
    pub auth_method: String,
    #[serde(skip)]
    pub keyring_key: String,
    pub config: Value,
    /// `connected` | `error` | `rate_limited` | `disconnected`
    pub status: String,
    pub identity: String,
    pub health: Value,
    pub last_checked_at: Option<i64>,
    pub last_error: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BindingRow {
    pub workspace_id: String,
    pub instance_id: String,
    pub is_default: bool,
    pub enabled: bool,
}

pub struct NewInstance<'a> {
    pub id: &'a str,
    pub connector_type: &'a str,
    pub alias: &'a str,
    pub label: &'a str,
    pub color_tag: &'a str,
    pub auth_method: &'a str,
    pub keyring_key: &'a str,
    pub config: &'a Value,
    pub status: &'a str,
    pub identity: &'a str,
    pub health: &'a Value,
}

#[derive(Debug, Default, Clone)]
pub struct InstancePatch {
    pub alias: Option<String>,
    pub label: Option<String>,
    pub color_tag: Option<String>,
    pub config: Option<Value>,
}

const COLS: &str = "id, connector_type, alias, label, color_tag, auth_method, keyring_key, config_json, status, identity, health_json, last_checked_at, last_error, created_at";

fn json_or_empty(s: String) -> Value {
    serde_json::from_str(&s).unwrap_or_else(|_| Value::Object(Default::default()))
}

fn row(r: &Row<'_>) -> rusqlite::Result<InstanceRow> {
    Ok(InstanceRow {
        id: r.get(0)?,
        connector_type: r.get(1)?,
        alias: r.get(2)?,
        label: r.get(3)?,
        color_tag: r.get(4)?,
        auth_method: r.get(5)?,
        keyring_key: r.get(6)?,
        config: json_or_empty(r.get(7)?),
        status: r.get(8)?,
        identity: r.get(9)?,
        health: json_or_empty(r.get(10)?),
        last_checked_at: r.get(11)?,
        last_error: r.get(12)?,
        created_at: r.get(13)?,
    })
}

fn binding(r: &Row<'_>) -> rusqlite::Result<BindingRow> {
    Ok(BindingRow { workspace_id: r.get(0)?, instance_id: r.get(1)?, is_default: r.get::<_, i64>(2)? != 0, enabled: r.get::<_, i64>(3)? != 0 })
}

impl Database {
    pub fn insert_instance(&self, n: &NewInstance<'_>) -> DbResult<InstanceRow> {
        let c = self.lock();
        let res = c.execute(
            "INSERT INTO connector_instances (id, connector_type, alias, label, color_tag, auth_method, keyring_key, config_json, status, identity, health_json, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![n.id, n.connector_type, n.alias, n.label, n.color_tag, n.auth_method, n.keyring_key, n.config.to_string(), n.status, n.identity, n.health.to_string(), now_secs()],
        );
        match res {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                return Err(DbError::Invalid(format!("an {} instance with the alias `{}` already exists", n.connector_type, n.alias)));
            }
            Err(e) => return Err(e.into()),
        }
        Ok(c.query_row(&format!("SELECT {COLS} FROM connector_instances WHERE id=?1"), [n.id], row)?)
    }

    pub fn list_instances(&self) -> DbResult<Vec<InstanceRow>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {COLS} FROM connector_instances ORDER BY connector_type, created_at, alias"))?;
        let rows = stmt.query_map([], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_instance(&self, id: &str) -> DbResult<Option<InstanceRow>> {
        Ok(self.lock().query_row(&format!("SELECT {COLS} FROM connector_instances WHERE id=?1"), [id], row).optional()?)
    }

    pub fn find_instance(&self, connector_type: &str, alias: &str) -> DbResult<Option<InstanceRow>> {
        Ok(self
            .lock()
            .query_row(&format!("SELECT {COLS} FROM connector_instances WHERE connector_type=?1 AND alias=?2"), params![connector_type, alias], row)
            .optional()?)
    }

    pub fn update_instance(&self, id: &str, p: &InstancePatch) -> DbResult<InstanceRow> {
        let c = self.lock();
        let cur = c.query_row(&format!("SELECT {COLS} FROM connector_instances WHERE id=?1"), [id], row).optional()?.ok_or_else(|| DbError::Invalid("unknown connector instance".into()))?;
        let alias = p.alias.clone().unwrap_or(cur.alias.clone());
        let label = p.label.clone().unwrap_or(cur.label.clone());
        let color = p.color_tag.clone().unwrap_or(cur.color_tag.clone());
        let config = p.config.clone().unwrap_or(cur.config.clone());
        let res = c.execute("UPDATE connector_instances SET alias=?2, label=?3, color_tag=?4, config_json=?5 WHERE id=?1", params![id, alias, label, color, config.to_string()]);
        match res {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                return Err(DbError::Invalid(format!("an {} instance with the alias `{alias}` already exists", cur.connector_type)));
            }
            Err(e) => return Err(e.into()),
        }
        Ok(c.query_row(&format!("SELECT {COLS} FROM connector_instances WHERE id=?1"), [id], row)?)
    }

    /// Records the outcome of a health check. `identity` is only overwritten when the check produced one.
    pub fn set_instance_health(&self, id: &str, status: &str, identity: Option<&str>, health: &Value, error: &str) -> DbResult<()> {
        self.lock().execute(
            "UPDATE connector_instances SET status=?2, identity=COALESCE(?3, identity), health_json=?4, last_error=?5, last_checked_at=?6 WHERE id=?1",
            params![id, status, identity, health.to_string(), error, now_secs()],
        )?;
        Ok(())
    }

    pub fn delete_instance(&self, id: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM connector_instances WHERE id=?1", [id])?;
        Ok(())
    }

    // ------------------------------------------------------------ bindings
    pub fn list_bindings(&self) -> DbResult<Vec<BindingRow>> {
        let c = self.lock();
        let mut stmt = c.prepare("SELECT workspace_id, instance_id, is_default, enabled FROM workspace_connector_bindings ORDER BY workspace_id, instance_id")?;
        let rows = stmt.query_map([], binding)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_workspace_bindings(&self, workspace_id: &str) -> DbResult<Vec<BindingRow>> {
        let c = self.lock();
        let mut stmt = c.prepare("SELECT workspace_id, instance_id, is_default, enabled FROM workspace_connector_bindings WHERE workspace_id=?1 ORDER BY instance_id")?;
        let rows = stmt.query_map([workspace_id], binding)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Creates or updates the binding. `is_default` makes this instance the one used when no `@alias` is given;
    /// it clears the flag on every other instance of the same connector type in that workspace (one default per type).
    pub fn set_binding(&self, workspace_id: &str, instance_id: &str, enabled: bool, is_default: bool) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let ty: String = tx
            .query_row("SELECT connector_type FROM connector_instances WHERE id=?1", [instance_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| DbError::Invalid("unknown connector instance".into()))?;
        let known: i64 = tx.query_row("SELECT count(*) FROM workspaces WHERE id=?1", [workspace_id], |r| r.get(0))?;
        if known == 0 {
            return Err(DbError::Invalid("unknown workspace".into()));
        }
        // A disabled instance cannot be the default.
        let default = is_default && enabled;
        if default {
            tx.execute(
                "UPDATE workspace_connector_bindings SET is_default=0 WHERE workspace_id=?1 AND instance_id IN (SELECT id FROM connector_instances WHERE connector_type=?2)",
                params![workspace_id, ty],
            )?;
        }
        tx.execute(
            "INSERT INTO workspace_connector_bindings (workspace_id, instance_id, is_default, enabled) VALUES (?1,?2,?3,?4)
             ON CONFLICT(workspace_id, instance_id) DO UPDATE SET enabled=excluded.enabled,
                 is_default=CASE WHEN excluded.enabled=0 THEN 0 WHEN ?3=1 THEN 1 ELSE is_default END",
            params![workspace_id, instance_id, default as i64, enabled as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_binding(&self, workspace_id: &str, instance_id: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM workspace_connector_bindings WHERE workspace_id=?1 AND instance_id=?2", params![workspace_id, instance_id])?;
        Ok(())
    }

    // ------------------------------------------------------------ workspace -> repo
    /// `(owner/name, typed_by_hand)`; empty string when nothing is known yet.
    pub fn workspace_github_repo(&self, workspace_id: &str) -> DbResult<(String, bool)> {
        self.lock()
            .query_row("SELECT github_repo, github_repo_manual FROM workspaces WHERE id=?1", [workspace_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0)))
            .optional()?
            .ok_or_else(|| DbError::Invalid(format!("unknown workspace: {workspace_id}")))
    }

    pub fn set_workspace_github_repo(&self, workspace_id: &str, repo: &str, manual: bool) -> DbResult<()> {
        let n = self.lock().execute("UPDATE workspaces SET github_repo=?2, github_repo_manual=?3 WHERE id=?1", params![workspace_id, repo, manual as i64])?;
        if n == 0 {
            return Err(DbError::Invalid(format!("unknown workspace: {workspace_id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn db_with_workspace() -> (Database, String) {
        let d = Database::open_in_memory().unwrap();
        let dir = std::env::temp_dir();
        let ws = d.add_workspace(dir.to_str().unwrap()).unwrap();
        (d, ws.id)
    }

    fn add(d: &Database, id: &str, ty: &str, alias: &str) -> InstanceRow {
        d.insert_instance(&NewInstance { id, connector_type: ty, alias, label: alias, color_tag: "indigo", auth_method: "pat", keyring_key: &format!("connector:{ty}:{id}"), config: &json!({}), status: "connected", identity: "octo", health: &json!({}) }).unwrap()
    }

    #[test]
    fn aliases_are_unique_per_type_but_may_repeat_across_types() {
        let (d, _) = db_with_workspace();
        add(&d, "a", "github", "work");
        add(&d, "b", "gmail", "work");
        let err = d.insert_instance(&NewInstance { id: "c", connector_type: "github", alias: "work", label: "x", color_tag: "rose", auth_method: "pat", keyring_key: "k", config: &json!({}), status: "connected", identity: "", health: &json!({}) }).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert_eq!(d.list_instances().unwrap().len(), 2);
    }

    #[test]
    fn one_default_per_type_per_workspace_and_disabling_clears_it() {
        let (d, ws) = db_with_workspace();
        add(&d, "a", "github", "self-dev");
        add(&d, "b", "github", "personal");
        add(&d, "m", "gmail", "work");
        d.set_binding(&ws, "a", true, true).unwrap();
        d.set_binding(&ws, "m", true, true).unwrap();
        d.set_binding(&ws, "b", true, true).unwrap(); // takes the default from `a`, but not from the gmail instance
        let defaults: Vec<String> = d.list_workspace_bindings(&ws).unwrap().into_iter().filter(|b| b.is_default).map(|b| b.instance_id).collect();
        assert_eq!(defaults, vec!["b".to_string(), "m".to_string()]);
        d.set_binding(&ws, "b", false, true).unwrap(); // disabled instances cannot be the default
        assert!(d.list_workspace_bindings(&ws).unwrap().iter().all(|b| b.instance_id != "b" || (!b.is_default && !b.enabled)));
        // Re-enabling without asking for default must not silently make it default again.
        d.set_binding(&ws, "b", true, false).unwrap();
        assert!(!d.list_workspace_bindings(&ws).unwrap().iter().find(|b| b.instance_id == "b").unwrap().is_default);
    }

    #[test]
    fn bindings_cascade_with_the_instance_and_unknown_ids_are_rejected() {
        let (d, ws) = db_with_workspace();
        add(&d, "a", "github", "x");
        d.set_binding(&ws, "a", true, false).unwrap();
        assert!(d.set_binding(&ws, "nope", true, false).is_err());
        assert!(d.set_binding("nope", "a", true, false).is_err());
        d.delete_instance("a").unwrap();
        assert!(d.list_bindings().unwrap().is_empty());
    }

    #[test]
    fn health_keeps_identity_when_a_check_fails_and_repo_roundtrips() {
        let (d, ws) = db_with_workspace();
        add(&d, "a", "github", "x");
        d.set_instance_health("a", "error", None, &json!({}), "401: Bad credentials").unwrap();
        let r = d.get_instance("a").unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.identity.as_str(), r.last_error.as_str()), ("error", "octo", "401: Bad credentials"));
        assert!(r.last_checked_at.is_some());
        assert_eq!(d.workspace_github_repo(&ws).unwrap(), (String::new(), false));
        d.set_workspace_github_repo(&ws, "acme/conduit", true).unwrap();
        assert_eq!(d.workspace_github_repo(&ws).unwrap(), ("acme/conduit".to_string(), true));
        assert!(d.set_workspace_github_repo("nope", "a/b", true).is_err());
    }

    #[test]
    fn update_changes_alias_and_rejects_duplicates() {
        let (d, _) = db_with_workspace();
        add(&d, "a", "github", "one");
        add(&d, "b", "github", "two");
        let r = d.update_instance("a", &InstancePatch { alias: Some("uno".into()), color_tag: Some("amber".into()), ..Default::default() }).unwrap();
        assert_eq!((r.alias.as_str(), r.color_tag.as_str(), r.label.as_str()), ("uno", "amber", "one"));
        assert!(d.update_instance("b", &InstancePatch { alias: Some("uno".into()), ..Default::default() }).is_err());
    }
}
