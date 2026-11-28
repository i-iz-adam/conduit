use super::github::*;
use super::*;
use crate::events::CollectSink;
use crate::vault::MemoryVault;
use async_trait::async_trait;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Accepts only tokens in `valid`; counts how many clients were built.
struct MockFactory {
    valid: Vec<&'static str>,
    built: AtomicUsize,
}

struct MockApi {
    ok: bool,
}

#[async_trait]
impl GithubApi for MockApi {
    async fn whoami(&self) -> GhResult<Whoami> {
        if self.ok {
            Ok(Whoami { login: "octo".into(), scopes: vec!["repo".into()], ..Default::default() })
        } else {
            Err(GhError::Auth("Bad credentials".into()))
        }
    }
    async fn list_issues(&self, _: &RepoRef, _: &IssueQuery) -> GhResult<Vec<IssueSummary>> { Ok(vec![]) }
    async fn get_issue(&self, _: &RepoRef, _: u64) -> GhResult<IssueDetail> { Err(GhError::Invalid("unused".into())) }
    async fn get_pull(&self, _: &RepoRef, _: u64) -> GhResult<PullDetail> { Err(GhError::Invalid("unused".into())) }
    async fn create_pull(&self, _: &RepoRef, _: &NewPull) -> GhResult<PullCreated> { Err(GhError::Invalid("unused".into())) }
    async fn comment(&self, _: &RepoRef, _: u64, _: &str) -> GhResult<CommentCreated> { Err(GhError::Invalid("unused".into())) }
    async fn submit_review(&self, _: &RepoRef, _: u64, _: &NewReview) -> GhResult<()> { Ok(()) }
    async fn merge_pull(&self, _: &RepoRef, _: u64, _: &MergeRequest) -> GhResult<MergeOutcome> { Err(GhError::Invalid("unused".into())) }
}

impl GithubFactory for MockFactory {
    fn build(&self, _base: &str, token: &str) -> GhResult<Arc<dyn GithubApi>> {
        self.built.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(MockApi { ok: self.valid.contains(&token) }))
    }
}

struct Rig {
    reg: ConnectorRegistry,
    db: Arc<Database>,
    vault: Arc<MemoryVault>,
    sink: Arc<CollectSink>,
    factory: Arc<MockFactory>,
    ws: String,
}

fn rig() -> Rig {
    let db = Arc::new(Database::open_in_memory().unwrap());
    let vault = Arc::new(MemoryVault::default());
    let sink = Arc::new(CollectSink::default());
    let factory = Arc::new(MockFactory { valid: vec!["ghp_good", "ghp_good2", "ghp_other"], built: AtomicUsize::new(0) });
    let dir = std::env::temp_dir().join(format!("conduit-conn-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let ws = db.add_workspace(dir.to_str().unwrap()).unwrap().id;
    let reg = ConnectorRegistry::new(db.clone(), vault.clone(), factory.clone(), sink.clone());
    Rig { reg, db, vault, sink, factory, ws }
}

fn add(alias: &str, token: &str, ws: Option<&str>, default: bool) -> AddGithub {
    AddGithub { alias: alias.into(), label: String::new(), color_tag: "cyan".into(), token: token.into(), api_base: None, bind_workspace: ws.map(str::to_string), make_default: default }
}

// ------------------------------------------------------------------ pure validation

#[test]
fn aliases_normalize_and_reject_unsafe_input() {
    assert_eq!(normalize_alias("@Self-Dev", "github").unwrap(), "self-dev");
    assert_eq!(normalize_alias("github:work", "github").unwrap(), "work");
    assert_eq!(normalize_alias(" work ", "github").unwrap(), "work");
    for bad in ["", "-x", "a b", "a_b", "a/b", "a:b", "ünï", &"x".repeat(33), "@"] {
        assert!(normalize_alias(bad, "github").is_err(), "{bad}");
    }
}

#[test]
fn tokens_with_whitespace_or_control_characters_are_refused_before_any_header_is_built() {
    assert_eq!(validate_token("  ghp_abc  ").unwrap(), "ghp_abc");
    for bad in ["", "   ", "ghp abc", "ghp_abc\nX-Evil: 1", "ghp_\u{7f}x", "tökén", &"a".repeat(256)] {
        assert!(validate_token(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn api_base_must_be_https_unless_loopback_and_carry_no_credentials() {
    assert_eq!(normalize_api_base(None).unwrap(), "https://api.github.com");
    assert_eq!(normalize_api_base(Some("  ")).unwrap(), "https://api.github.com");
    assert_eq!(normalize_api_base(Some("https://ghe.corp.example/api/v3/")).unwrap(), "https://ghe.corp.example/api/v3");
    assert_eq!(normalize_api_base(Some("http://127.0.0.1:8080")).unwrap(), "http://127.0.0.1:8080");
    assert_eq!(normalize_api_base(Some("http://localhost:3000")).unwrap(), "http://localhost:3000");
    for bad in ["http://github.example.com", "ftp://x", "https://user:pw@ghe.example.com", "https://ghe.example.com/?x=1", "not a url", "https://ghe.example.com/#f"] {
        assert!(normalize_api_base(Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn colours_are_the_six_from_the_spec() {
    for c in COLORS {
        assert!(validate_color(c).is_ok());
    }
    assert!(validate_color("Indigo").is_ok());
    assert!(validate_color("pink").is_err());
}

// ------------------------------------------------------------------ instance selection

fn cand(alias: &str, enabled: Option<bool>, default: bool) -> Candidate {
    let instance = InstanceRow {
        id: format!("id-{alias}"), connector_type: "github".into(), alias: alias.into(), label: alias.into(), color_tag: "indigo".into(), auth_method: "pat".into(),
        keyring_key: String::new(), config: json!({}), status: "connected".into(), identity: String::new(), health: json!({}), last_checked_at: None, last_error: String::new(), created_at: 0,
    };
    let binding = enabled.map(|e| BindingRow { workspace_id: "w".into(), instance_id: instance.id.clone(), is_default: default, enabled: e });
    Candidate { instance, binding }
}

fn alias_of(r: ConnResult<InstanceRow>) -> String {
    r.map(|i| i.alias).unwrap_or_else(|e| format!("ERR:{e}"))
}

#[test]
fn selection_follows_alias_then_default_then_the_only_enabled_one() {
    let all = vec![cand("self-dev", Some(true), true), cand("personal", Some(true), false), cand("work", None, false), cand("old", Some(false), false)];
    assert_eq!(alias_of(pick_instance("github", &all, None)), "self-dev", "the default wins");
    assert_eq!(alias_of(pick_instance("github", &all, Some("@personal"))), "personal");
    assert_eq!(alias_of(pick_instance("github", &all, Some("github:personal"))), "personal");
    assert!(alias_of(pick_instance("github", &all, Some("work"))).contains("not turned on"), "an unbound instance must never be used");
    assert!(alias_of(pick_instance("github", &all, Some("old"))).contains("turned off"));
    let unknown = alias_of(pick_instance("github", &all, Some("nope")));
    assert!(unknown.contains("no github connection") && unknown.contains("self-dev, personal"), "{unknown}");
}

#[test]
fn without_a_default_several_enabled_instances_are_ambiguous_and_one_is_not() {
    let two = vec![cand("a", Some(true), false), cand("b", Some(true), false)];
    let e = alias_of(pick_instance("github", &two, None));
    assert!(e.contains("Pass `instance`") && e.contains("a, b"), "{e}");
    assert_eq!(alias_of(pick_instance("github", &[cand("a", Some(true), false), cand("b", Some(false), false)], None)), "a");
    assert!(alias_of(pick_instance("github", &[], None)).contains("no github connection is enabled"));
    assert!(alias_of(pick_instance("github", &[cand("a", None, false)], None)).contains("no github connection is enabled"), "unbound is the same as absent");
}

// ------------------------------------------------------------------ registry

#[tokio::test]
async fn adding_verifies_first_then_seals_the_token_in_the_vault_and_binds() {
    let r = rig();
    let v = r.reg.add_github(add("@Self-Dev", "ghp_good", Some(&r.ws), true)).await.unwrap();
    assert_eq!((v.row.alias.as_str(), v.row.identity.as_str(), v.row.status.as_str(), v.row.label.as_str()), ("self-dev", "octo", "connected", "self-dev"));
    assert!(v.has_key);
    assert_eq!(r.vault.get(&v.row.keyring_key).unwrap().as_deref(), Some("ghp_good"));
    assert!(v.row.keyring_key.starts_with("connector:github:"));
    assert_eq!(v.bindings.len(), 1);
    assert!(v.bindings[0].enabled && v.bindings[0].is_default);
    assert!(!serde_json::to_string(&v).unwrap().contains("ghp_good"), "the view sent to the WebView holds no secret");
    assert!(!serde_json::to_string(&v).unwrap().contains("keyringKey"));
    assert_eq!(r.sink.named("connectors:changed").len(), 1);
}

#[tokio::test]
async fn a_bad_token_stores_nothing_anywhere() {
    let r = rig();
    let e = r.reg.add_github(add("x", "ghp_bad", Some(&r.ws), true)).await.unwrap_err();
    assert!(matches!(e, ConnectorError::Github(GhError::Auth(_))), "{e}");
    assert!(r.db.list_instances().unwrap().is_empty());
    assert!(r.db.list_bindings().unwrap().is_empty());
    assert!(r.vault.get("connector:github:x").unwrap().is_none());
    assert!(r.sink.named("connectors:changed").is_empty());
}

#[tokio::test]
async fn invalid_input_and_duplicate_aliases_are_rejected_before_any_network_call() {
    let r = rig();
    for a in [add("bad alias", "ghp_good", None, false), add("x", "ghp_good\nevil", None, false), AddGithub { color_tag: "pink".into(), ..add("x", "ghp_good", None, false) }, AddGithub { api_base: Some("http://example.com".into()), ..add("x", "ghp_good", None, false) }] {
        assert!(matches!(r.reg.add_github(a).await, Err(ConnectorError::Invalid(_))));
    }
    assert_eq!(r.factory.built.load(Ordering::SeqCst), 0);
    r.reg.add_github(add("dup", "ghp_good", None, false)).await.unwrap();
    let built = r.factory.built.load(Ordering::SeqCst);
    let e = r.reg.add_github(add("dup", "ghp_good2", None, false)).await.unwrap_err();
    assert!(e.to_string().contains("already exists"), "{e}");
    assert_eq!(r.factory.built.load(Ordering::SeqCst), built, "duplicate detected without contacting GitHub");
    assert_eq!(r.db.list_instances().unwrap().len(), 1);
}

#[tokio::test]
async fn rotating_to_a_bad_token_keeps_the_old_one_and_a_good_one_replaces_it() {
    let r = rig();
    let v = r.reg.add_github(add("a", "ghp_good", None, false)).await.unwrap();
    assert!(r.reg.set_token(&v.row.id, "ghp_bad").await.is_err());
    assert_eq!(r.vault.get(&v.row.keyring_key).unwrap().as_deref(), Some("ghp_good"));
    r.reg.set_token(&v.row.id, "ghp_good2").await.unwrap();
    assert_eq!(r.vault.get(&v.row.keyring_key).unwrap().as_deref(), Some("ghp_good2"));
}

#[tokio::test]
async fn removing_deletes_the_secret_the_row_and_the_bindings() {
    let r = rig();
    let v = r.reg.add_github(add("a", "ghp_good", Some(&r.ws), true)).await.unwrap();
    r.reg.remove(&v.row.id).unwrap();
    assert!(r.vault.get(&v.row.keyring_key).unwrap().is_none());
    assert!(r.db.list_instances().unwrap().is_empty() && r.db.list_bindings().unwrap().is_empty());
    assert!(r.reg.remove(&v.row.id).is_err());
}

#[tokio::test]
async fn test_records_failures_as_status_and_recovers() {
    let r = rig();
    let v = r.reg.add_github(add("a", "ghp_good", None, false)).await.unwrap();
    // The secret disappears from the keyring (user cleared it, new machine...).
    r.vault.delete(&v.row.keyring_key).unwrap();
    r.reg.clients.lock().unwrap().clear();
    let t = r.reg.test(&v.row.id).await.unwrap();
    assert_eq!(t.row.status, "disconnected");
    assert!(t.row.last_error.contains("missing from the OS keyring"), "{}", t.row.last_error);
    assert_eq!(t.row.identity, "octo", "a failed check keeps the last known identity");
    assert!(!t.has_key);
    r.reg.set_token(&v.row.id, "ghp_good").await.unwrap();
    assert_eq!(r.reg.test(&v.row.id).await.unwrap().row.status, "connected");
}

#[tokio::test]
async fn a_rejected_token_during_a_test_shows_as_error_on_the_instance() {
    let r = rig();
    let v = r.reg.add_github(add("a", "ghp_good", None, false)).await.unwrap();
    r.vault.set(&v.row.keyring_key, "ghp_revoked").unwrap();
    r.reg.clients.lock().unwrap().clear();
    let t = r.reg.test(&v.row.id).await.unwrap();
    assert_eq!(t.row.status, "error");
    assert!(t.row.last_error.contains("rejected the token"), "{}", t.row.last_error);
}

#[tokio::test]
async fn github_for_enforces_bindings_repo_and_token() {
    let r = rig();
    let a = r.reg.add_github(add("self-dev", "ghp_good", Some(&r.ws), true)).await.unwrap();
    let b = r.reg.add_github(add("personal", "ghp_other", None, false)).await.unwrap(); // not bound to the workspace

    // No repo yet and the temp folder is not a git repo.
    assert!(matches!(r.reg.github_for(&r.ws, None).await, Err(ConnectorError::NoRepo)));
    assert_eq!(r.reg.set_repo(&r.ws, Some("acme/conduit")).unwrap().unwrap().slug, "acme/conduit");
    assert!(r.reg.repo_view(&r.ws).unwrap().unwrap().manual);

    let ok = r.reg.github_for(&r.ws, None).await.unwrap();
    assert_eq!((ok.instance.id.as_str(), ok.repo.slug().as_str()), (a.row.id.as_str(), "acme/conduit"));
    // The leak guard: an explicit alias of an instance that is not enabled here is refused.
    assert!(matches!(r.reg.github_for(&r.ws, Some("personal")).await, Err(ConnectorError::NotBound { .. })));
    r.reg.bind(&r.ws, &b.row.id, true, false).unwrap();
    assert_eq!(r.reg.github_for(&r.ws, Some("@personal")).await.unwrap().instance.alias, "personal");
    // Two enabled, one default: still resolves without an alias.
    assert_eq!(r.reg.github_for(&r.ws, None).await.unwrap().instance.alias, "self-dev");
    // Switching the default changes who answers.
    r.reg.bind(&r.ws, &b.row.id, true, true).unwrap();
    assert_eq!(r.reg.github_for(&r.ws, None).await.unwrap().instance.alias, "personal");
    // Turning it off removes it from consideration again.
    r.reg.bind(&r.ws, &b.row.id, false, false).unwrap();
    assert_eq!(r.reg.github_for(&r.ws, None).await.unwrap().instance.alias, "self-dev");

    r.vault.delete(&a.row.keyring_key).unwrap();
    r.reg.clients.lock().unwrap().clear();
    assert!(matches!(r.reg.github_for(&r.ws, None).await, Err(ConnectorError::NoToken(_))));
}

#[tokio::test]
async fn a_typed_repo_survives_and_clearing_it_goes_back_to_detection() {
    let r = rig();
    r.reg.set_repo(&r.ws, Some("acme/conduit")).unwrap();
    assert!(r.reg.set_repo(&r.ws, Some("not a repo")).is_err());
    assert_eq!(r.db.workspace_github_repo(&r.ws).unwrap(), ("acme/conduit".to_string(), true));
    assert!(r.reg.set_repo(&r.ws, None).unwrap().is_none(), "temp folder has no remote");
    assert_eq!(r.db.workspace_github_repo(&r.ws).unwrap(), (String::new(), false));
}

#[test]
fn note_failure_marks_auth_and_rate_limit_problems_only() {
    let r = rig();
    let id = {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(r.reg.add_github(add("a", "ghp_good", None, false))).unwrap().row.id
    };
    r.reg.note_failure(&id, &GhError::NotFound("x".into()));
    assert_eq!(r.db.get_instance(&id).unwrap().unwrap().status, "connected");
    r.reg.note_failure(&id, &GhError::RateLimited { retry_after_secs: Some(30), message: String::new() });
    assert_eq!(r.db.get_instance(&id).unwrap().unwrap().status, "rate_limited");
    r.reg.note_failure(&id, &GhError::Auth("Bad credentials".into()));
    let row = r.db.get_instance(&id).unwrap().unwrap();
    assert_eq!(row.status, "error");
    assert!(row.last_error.contains("rejected the token"));
}

#[test]
fn a_real_git_remote_is_detected_and_remembered() {
    let dir = std::env::temp_dir().join(format!("conduit-git-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| crate::git::cli::git(&dir, args);
    if run(&["init", "-q"]).is_err() {
        eprintln!("git not available; skipping");
        return;
    }
    run(&["remote", "add", "origin", "git@github.com:acme/conduit.git"]).unwrap();
    assert_eq!(detect_remote_repo(&dir).map(|r| r.slug()), Some("acme/conduit".to_string()));
    let db = Arc::new(Database::open_in_memory().unwrap());
    let ws = db.add_workspace(dir.to_str().unwrap()).unwrap().id;
    let reg = ConnectorRegistry::new(db.clone(), Arc::new(MemoryVault::default()), Arc::new(MockFactory { valid: vec![], built: AtomicUsize::new(0) }), Arc::new(CollectSink::default()));
    assert_eq!(reg.repo_for(&ws).unwrap().slug(), "acme/conduit");
    assert_eq!(db.workspace_github_repo(&ws).unwrap(), ("acme/conduit".to_string(), false), "remembered, but not marked as typed");
}
