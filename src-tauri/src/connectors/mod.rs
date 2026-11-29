//! Multi-instance connector registry. A connector TYPE (GitHub today; Gmail, Discord, Calendar, MCP later) can have
//! N INSTANCES (`github:self-dev`, `github:personal`), each with its own alias, colour, secret and per-workspace
//! binding. This module owns every rule about them:
//!
//! * secrets live only in the OS keyring (`Vault`); rows hold a key NAME, and nothing here is ever sent to the WebView;
//! * an instance is usable in a workspace only through an explicit, enabled binding (a personal account can never leak
//!   into a work workspace by default);
//! * which instance a tool call uses: an explicit `@alias`, else the workspace default, else the only enabled one,
//!   else an "ambiguous, name one of ..." error the model can act on.

pub mod github;

use crate::db::{BindingRow, Database, DbError, InstancePatch, InstanceRow, NewInstance};
use crate::events::EventSink;
use crate::vault::{Vault, VaultError};
use github::client::OctocrabClient;
use github::{GhError, GhResult, GithubApi, RepoRef, Whoami};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const GITHUB: &str = "github";
pub const DEFAULT_GITHUB_API: &str = "https://api.github.com";
pub const COLORS: [&str; 6] = ["indigo", "emerald", "amber", "rose", "cyan", "violet"];

#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    #[error("no {0} connection is enabled for this workspace. Add one in Connections and turn it on for this workspace.")]
    NoInstance(String),
    #[error("several {ty} connections are enabled here and none is the default. Pass `instance` with one of: {}.", .aliases.join(", "))]
    Ambiguous { ty: String, aliases: Vec<String> },
    #[error("there is no {ty} connection with the alias `{alias}`. Available: {}.", if .available.is_empty() { "none".to_string() } else { .available.join(", ") })]
    UnknownAlias { ty: String, alias: String, available: Vec<String> },
    #[error("the {ty} connection `{alias}` is not turned on for this workspace. Enable it in Connections first.")]
    NotBound { ty: String, alias: String },
    #[error("the {ty} connection `{alias}` is turned off for this workspace.")]
    Disabled { ty: String, alias: String },
    #[error("the token for `{0}` is missing from the OS keyring. Re-enter it in Connections.")]
    NoToken(String),
    #[error("no GitHub repository is linked to this workspace. Set it in Connections > GitHub (owner/name).")]
    NoRepo,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Db(#[from] DbError),
    #[error("{0}")]
    Vault(#[from] VaultError),
    #[error("{0}")]
    Github(#[from] GhError),
}

pub type ConnResult<T> = Result<T, ConnectorError>;

// ------------------------------------------------------------------ validation (pure)

/// `@Work`, `github:work` and `work` all mean the alias `work`. Aliases are `[a-z0-9-]{1,32}`, starting with a letter
/// or digit, so they are safe in prompts, file names and URLs.
pub fn normalize_alias(raw: &str, connector_type: &str) -> Result<String, String> {
    let mut s = raw.trim().trim_start_matches('@').to_lowercase();
    if let Some(rest) = s.strip_prefix(&format!("{connector_type}:")) {
        s = rest.to_string();
    }
    let ok = !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !s.starts_with('-');
    if ok {
        Ok(s)
    } else {
        Err(format!("`{raw}` is not a valid alias: use 1 to 32 letters, digits or dashes (for example `self-dev`)"))
    }
}

pub fn validate_color(c: &str) -> Result<String, String> {
    let c = c.trim().to_lowercase();
    if COLORS.contains(&c.as_str()) {
        Ok(c)
    } else {
        Err(format!("colour must be one of {}", COLORS.join(", ")))
    }
}

/// A token travels in an HTTP header. Visible ASCII only: anything else (a pasted newline, a space) is rejected here
/// because it would either be sent wrongly or crash the HTTP layer.
pub fn validate_token(t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.is_empty() {
        return Err("paste a token first".into());
    }
    if t.len() > 255 || !t.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("that does not look like a token (it contains spaces, line breaks or other invalid characters)".into());
    }
    Ok(t.to_string())
}

/// `None` means github.com. Otherwise an https URL (GitHub Enterprise: `https://host/api/v3`); plain http is only
/// accepted for loopback addresses (local testing), so a token is never sent in clear text over a network.
pub fn normalize_api_base(raw: Option<&str>) -> Result<String, String> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(DEFAULT_GITHUB_API.to_string()) };
    let u = url::Url::parse(raw).map_err(|e| format!("bad API base URL: {e}"))?;
    let host = u.host_str().unwrap_or_default().to_string();
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1");
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err("the API base URL must use https (http is only allowed for localhost)".into()),
    }
    if host.is_empty() || !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err("the API base URL must be a plain address like https://github.example.com/api/v3, without credentials or query".into());
    }
    Ok(raw.trim_end_matches('/').to_string())
}

// ------------------------------------------------------------------ instance selection (pure)

#[derive(Debug, Clone)]
pub struct Candidate {
    pub instance: InstanceRow,
    pub binding: Option<BindingRow>,
}

/// Which instance does a call use? See the module docs. `all` is every instance of the type (bound or not), so the
/// error for an explicit alias can say precisely what is wrong.
pub fn pick_instance(ty: &str, all: &[Candidate], alias: Option<&str>) -> ConnResult<InstanceRow> {
    let enabled: Vec<&Candidate> = all.iter().filter(|c| c.binding.as_ref().map(|b| b.enabled).unwrap_or(false)).collect();
    if let Some(raw) = alias.map(str::trim).filter(|a| !a.is_empty()) {
        let a = normalize_alias(raw, ty).map_err(ConnectorError::Invalid)?;
        let Some(c) = all.iter().find(|c| c.instance.alias == a) else {
            return Err(ConnectorError::UnknownAlias { ty: ty.into(), alias: a, available: enabled.iter().map(|c| c.instance.alias.clone()).collect() });
        };
        return match &c.binding {
            None => Err(ConnectorError::NotBound { ty: ty.into(), alias: a }),
            Some(b) if !b.enabled => Err(ConnectorError::Disabled { ty: ty.into(), alias: a }),
            Some(_) => Ok(c.instance.clone()),
        };
    }
    match enabled.len() {
        0 => Err(ConnectorError::NoInstance(ty.into())),
        1 => Ok(enabled[0].instance.clone()),
        _ => {
            let defaults: Vec<&&Candidate> = enabled.iter().filter(|c| c.binding.as_ref().map(|b| b.is_default).unwrap_or(false)).collect();
            if defaults.len() == 1 {
                Ok(defaults[0].instance.clone())
            } else {
                Err(ConnectorError::Ambiguous { ty: ty.into(), aliases: enabled.iter().map(|c| c.instance.alias.clone()).collect() })
            }
        }
    }
}

// ------------------------------------------------------------------ building clients

/// Seam for tests: production builds an octocrab client, tests can hand back a fake.
pub trait GithubFactory: Send + Sync {
    fn build(&self, api_base: &str, token: &str) -> GhResult<Arc<dyn GithubApi>>;
}

pub struct OctocrabFactory;

impl GithubFactory for OctocrabFactory {
    fn build(&self, api_base: &str, token: &str) -> GhResult<Arc<dyn GithubApi>> {
        Ok(Arc::new(OctocrabClient::new(api_base, token)?))
    }
}

// ------------------------------------------------------------------ views for the UI

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceView {
    #[serde(flatten)]
    pub row: InstanceRow,
    /// A secret exists in the keyring (the secret itself never leaves Rust).
    pub has_key: bool,
    pub api_base: String,
    pub bindings: Vec<BindingRow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoView {
    pub slug: String,
    /// Typed by the person (as opposed to detected from the git remote).
    pub manual: bool,
}

/// A GitHub instance ready to use for one workspace.
pub struct ResolvedGithub {
    pub instance: InstanceRow,
    pub api: Arc<dyn GithubApi>,
    pub repo: RepoRef,
}

/// What `git push` needs. Holds the token, so it is deliberately not `Debug`/`Serialize` and never leaves Rust.
pub struct PushAuth {
    pub instance: InstanceRow,
    pub repo: RepoRef,
    pub token: String,
    /// `https://<host>/<owner>/<repo>.git`, without credentials.
    pub remote_url: String,
}

pub struct AddGithub {
    pub alias: String,
    pub label: String,
    pub color_tag: String,
    pub token: String,
    pub api_base: Option<String>,
    /// Bind the new instance to this workspace (enabled; default when `make_default`).
    pub bind_workspace: Option<String>,
    pub make_default: bool,
}

pub struct ConnectorRegistry {
    db: Arc<Database>,
    vault: Arc<dyn Vault>,
    factory: Arc<dyn GithubFactory>,
    events: Arc<dyn EventSink>,
    /// Built clients by instance id (building one loads the system certificate store). Dropped when the token,
    /// base URL or instance changes.
    clients: Mutex<HashMap<String, Arc<dyn GithubApi>>>,
}

fn keyring_key(ty: &str, id: &str) -> String {
    format!("connector:{ty}:{id}")
}

fn api_base_of(row: &InstanceRow) -> String {
    row.config.get("apiBase").and_then(|v| v.as_str()).unwrap_or(DEFAULT_GITHUB_API).to_string()
}

fn health_json(w: &Whoami) -> Value {
    json!({ "scopes": w.scopes, "tokenExpiresAt": w.token_expires_at, "rate": w.rate, "latencyMs": w.latency_ms })
}

impl ConnectorRegistry {
    pub fn new(db: Arc<Database>, vault: Arc<dyn Vault>, factory: Arc<dyn GithubFactory>, events: Arc<dyn EventSink>) -> Self {
        Self { db, vault, factory, events, clients: Mutex::new(HashMap::new()) }
    }

    fn changed(&self) {
        self.events.emit("connectors:changed", json!({}));
    }

    fn drop_client(&self, id: &str) {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    // -------------------------------------------------------------- reading

    pub fn views(&self) -> ConnResult<Vec<InstanceView>> {
        let bindings = self.db.list_bindings()?;
        let cache = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self
            .db
            .list_instances()?
            .into_iter()
            .map(|mut row| {
                // A cached client has seen more recent rate-limit headers than the last explicit check.
                if let Some(rate) = cache.get(&row.id).and_then(|c| c.rate()) {
                    row.health["rate"] = serde_json::to_value(rate).unwrap_or(Value::Null);
                }
                let has_key = self.vault.exists(&row.keyring_key);
                let api_base = api_base_of(&row);
                let b = bindings.iter().filter(|b| b.instance_id == row.id).cloned().collect();
                InstanceView { row, has_key, api_base, bindings: b }
            })
            .collect())
    }

    pub fn view(&self, id: &str) -> ConnResult<InstanceView> {
        self.views()?.into_iter().find(|v| v.row.id == id).ok_or_else(|| ConnectorError::Invalid("unknown connection".into()))
    }

    // -------------------------------------------------------------- adding and changing

    /// Verifies the token against GitHub FIRST; only a token that works is stored. Nothing is written on failure.
    pub async fn add_github(&self, a: AddGithub) -> ConnResult<InstanceView> {
        let alias = normalize_alias(&a.alias, GITHUB).map_err(ConnectorError::Invalid)?;
        let color = validate_color(&a.color_tag).map_err(ConnectorError::Invalid)?;
        let token = validate_token(&a.token).map_err(ConnectorError::Invalid)?;
        let api_base = normalize_api_base(a.api_base.as_deref()).map_err(ConnectorError::Invalid)?;
        let label = if a.label.trim().is_empty() { alias.clone() } else { a.label.trim().chars().take(60).collect() };
        if self.db.find_instance(GITHUB, &alias)?.is_some() {
            return Err(ConnectorError::Invalid(format!("a GitHub connection with the alias `{alias}` already exists")));
        }

        let api = self.factory.build(&api_base, &token)?;
        let who = api.whoami().await?;

        let id = uuid::Uuid::new_v4().to_string();
        let key = keyring_key(GITHUB, &id);
        self.vault.set(&key, &token)?;
        let config = json!({ "apiBase": api_base });
        let inserted = self.db.insert_instance(&NewInstance {
            id: &id,
            connector_type: GITHUB,
            alias: &alias,
            label: &label,
            color_tag: &color,
            auth_method: "pat",
            keyring_key: &key,
            config: &config,
            status: "connected",
            identity: &who.login,
            health: &health_json(&who),
        });
        if let Err(e) = inserted {
            let _ = self.vault.delete(&key); // never leave an orphan secret behind
            return Err(e.into());
        }
        if let Some(ws) = &a.bind_workspace {
            if let Err(e) = self.db.set_binding(ws, &id, true, a.make_default) {
                // The connection exists and works; only the binding failed. Keep it and say so.
                self.clients.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), api);
                self.changed();
                return Err(ConnectorError::Invalid(format!("the connection was saved but could not be enabled for this workspace: {e}")));
            }
        }
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), api);
        self.changed();
        self.view(&id)
    }

    /// Rotates the token. The new one is verified (and must belong to a working account) before it replaces the old.
    pub async fn set_token(&self, id: &str, token: &str) -> ConnResult<InstanceView> {
        let row = self.db.get_instance(id)?.ok_or_else(|| ConnectorError::Invalid("unknown connection".into()))?;
        let token = validate_token(token).map_err(ConnectorError::Invalid)?;
        let api = self.factory.build(&api_base_of(&row), &token)?;
        let who = api.whoami().await?;
        self.vault.set(&row.keyring_key, &token)?;
        self.db.set_instance_health(id, "connected", Some(&who.login), &health_json(&who), "")?;
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string(), api);
        self.changed();
        self.view(id)
    }

    pub fn update(&self, id: &str, alias: Option<&str>, label: Option<&str>, color: Option<&str>) -> ConnResult<InstanceView> {
        let row = self.db.get_instance(id)?.ok_or_else(|| ConnectorError::Invalid("unknown connection".into()))?;
        let patch = InstancePatch {
            alias: match alias {
                Some(a) => Some(normalize_alias(a, &row.connector_type).map_err(ConnectorError::Invalid)?),
                None => None,
            },
            label: label.map(|l| l.trim().chars().take(60).collect::<String>()).filter(|l| !l.is_empty()),
            color_tag: match color {
                Some(c) => Some(validate_color(c).map_err(ConnectorError::Invalid)?),
                None => None,
            },
            config: None,
        };
        self.db.update_instance(id, &patch)?;
        self.changed();
        self.view(id)
    }

    /// Re-checks the token and records status, identity, scopes and rate limit. Network and auth problems are RESULTS
    /// here (status `error`), not failures of the call, so the UI can show them on the instance.
    pub async fn test(&self, id: &str) -> ConnResult<InstanceView> {
        let row = self.db.get_instance(id)?.ok_or_else(|| ConnectorError::Invalid("unknown connection".into()))?;
        let outcome = match self.client_for_instance(&row).await {
            Ok(api) => api.whoami().await.map_err(ConnectorError::from),
            Err(e) => Err(e),
        };
        match outcome {
            Ok(who) => self.db.set_instance_health(id, "connected", Some(&who.login), &health_json(&who), "")?,
            Err(e) => {
                let status = match &e {
                    ConnectorError::Github(GhError::RateLimited { .. }) => "rate_limited",
                    ConnectorError::NoToken(_) => "disconnected",
                    _ => "error",
                };
                self.db.set_instance_health(id, status, None, &row.health, &e.to_string())?;
            }
        }
        self.changed();
        self.view(id)
    }

    pub fn remove(&self, id: &str) -> ConnResult<()> {
        let row = self.db.get_instance(id)?.ok_or_else(|| ConnectorError::Invalid("unknown connection".into()))?;
        self.vault.delete(&row.keyring_key)?;
        self.db.delete_instance(id)?;
        self.drop_client(id);
        self.changed();
        Ok(())
    }

    pub fn bind(&self, workspace_id: &str, instance_id: &str, enabled: bool, is_default: bool) -> ConnResult<()> {
        self.db.set_binding(workspace_id, instance_id, enabled, is_default)?;
        self.changed();
        Ok(())
    }

    pub fn unbind(&self, workspace_id: &str, instance_id: &str) -> ConnResult<()> {
        self.db.remove_binding(workspace_id, instance_id)?;
        self.changed();
        Ok(())
    }

    /// A tool call hit a 401 or a rate limit: show it on the instance instead of leaving a stale green dot.
    pub fn note_failure(&self, instance_id: &str, err: &GhError) {
        let (status, msg) = match err {
            GhError::Auth(_) => ("error", err.to_string()),
            GhError::RateLimited { .. } => ("rate_limited", err.to_string()),
            _ => return,
        };
        if let Ok(Some(row)) = self.db.get_instance(instance_id) {
            let _ = self.db.set_instance_health(instance_id, status, None, &row.health, &msg);
            self.changed();
        }
    }

    // -------------------------------------------------------------- resolving for a workspace

    fn candidates(&self, ty: &str, workspace_id: &str) -> ConnResult<Vec<Candidate>> {
        let bindings = self.db.list_workspace_bindings(workspace_id)?;
        Ok(self
            .db
            .list_instances()?
            .into_iter()
            .filter(|i| i.connector_type == ty)
            .map(|instance| {
                let binding = bindings.iter().find(|b| b.instance_id == instance.id).cloned();
                Candidate { instance, binding }
            })
            .collect())
    }

    /// Sync (database only): which instance would a call use? Used by `prepare` so an approval card can name the
    /// account before anything runs.
    pub fn resolve_instance(&self, workspace_id: &str, ty: &str, alias: Option<&str>) -> ConnResult<InstanceRow> {
        pick_instance(ty, &self.candidates(ty, workspace_id)?, alias)
    }

    /// The workspace's repo: the typed one, else the one in `git remote`, remembered after the first detection.
    pub fn repo_for(&self, workspace_id: &str) -> ConnResult<RepoRef> {
        let (slug, _) = self.db.workspace_github_repo(workspace_id)?;
        if !slug.is_empty() {
            return RepoRef::parse(&slug).map_err(ConnectorError::Invalid);
        }
        match self.detect_repo(workspace_id)? {
            Some(r) => {
                self.db.set_workspace_github_repo(workspace_id, &r.slug(), false)?;
                self.changed();
                Ok(r)
            }
            None => Err(ConnectorError::NoRepo),
        }
    }

    pub fn repo_view(&self, workspace_id: &str) -> ConnResult<Option<RepoView>> {
        match self.repo_for(workspace_id) {
            Ok(r) => Ok(Some(RepoView { slug: r.slug(), manual: self.db.workspace_github_repo(workspace_id)?.1 })),
            Err(ConnectorError::NoRepo) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `Some(slug)` types the repo by hand; `None` forgets it and detects again from the git remote.
    pub fn set_repo(&self, workspace_id: &str, slug: Option<&str>) -> ConnResult<Option<RepoView>> {
        match slug.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => {
                let r = RepoRef::parse(s).map_err(ConnectorError::Invalid)?;
                self.db.set_workspace_github_repo(workspace_id, &r.slug(), true)?;
            }
            None => self.db.set_workspace_github_repo(workspace_id, "", false)?,
        }
        self.changed();
        self.repo_view(workspace_id)
    }

    fn detect_repo(&self, workspace_id: &str) -> ConnResult<Option<RepoRef>> {
        let ws = self.db.list_workspaces()?.into_iter().find(|w| w.id == workspace_id).ok_or_else(|| ConnectorError::Invalid("unknown workspace".into()))?;
        Ok(detect_remote_repo(Path::new(&ws.root_path)))
    }

    async fn client_for_instance(&self, row: &InstanceRow) -> ConnResult<Arc<dyn GithubApi>> {
        if let Some(c) = self.clients.lock().unwrap_or_else(|e| e.into_inner()).get(&row.id) {
            return Ok(c.clone());
        }
        let token = self.vault.get(&row.keyring_key)?.ok_or_else(|| ConnectorError::NoToken(row.alias.clone()))?;
        let api = self.factory.build(&api_base_of(row), &token)?;
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).insert(row.id.clone(), api.clone());
        Ok(api)
    }

    /// Alias of an instance by id (a run remembers which connection it started with).
    pub fn alias_of(&self, instance_id: &str) -> Option<String> {
        self.db.get_instance(instance_id).ok().flatten().map(|i| i.alias)
    }

    /// Credentials for pushing this workspace's repo. Sync (database + keyring): call from a blocking context.
    pub fn push_auth(&self, workspace_id: &str, alias: Option<&str>) -> ConnResult<PushAuth> {
        let instance = self.resolve_instance(workspace_id, GITHUB, alias)?;
        let repo = self.repo_for(workspace_id)?;
        let token = self.vault.get(&instance.keyring_key)?.ok_or_else(|| ConnectorError::NoToken(instance.alias.clone()))?;
        let remote_url = crate::git::push::remote_url(&api_base_of(&instance), &repo.owner, &repo.name).map_err(ConnectorError::Invalid)?;
        Ok(PushAuth { instance, repo, token, remote_url })
    }

    /// Everything a GitHub call needs for this workspace: the chosen instance, its client and the repo.
    pub async fn github_for(&self, workspace_id: &str, alias: Option<&str>) -> ConnResult<ResolvedGithub> {
        let instance = self.resolve_instance(workspace_id, GITHUB, alias)?;
        let repo = self.repo_for(workspace_id)?;
        let api = self.client_for_instance(&instance).await?;
        Ok(ResolvedGithub { instance, api, repo })
    }
}

/// `git remote get-url origin` (else the first remote) parsed into `owner/name`. Blocking (runs git).
pub fn detect_remote_repo(root: &Path) -> Option<RepoRef> {
    use crate::git::cli::git;
    let url = git(root, &["remote", "get-url", "origin"]).ok().filter(|u| !u.is_empty()).or_else(|| {
        let first = git(root, &["remote"]).ok()?.lines().next()?.trim().to_string();
        if first.is_empty() {
            return None;
        }
        git(root, &["remote", "get-url", &first]).ok()
    })?;
    github::parse_remote_url(&url).map(|(_, r)| r)
}

#[cfg(test)]
mod tests;
