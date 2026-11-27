pub mod agent;
pub mod db;
pub mod events;
pub mod exec;
pub mod git;
pub mod ipc;
pub mod router;
pub mod scope;
pub mod textdiff;
pub mod vault;
pub mod verify;

use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;

/// `CONDUIT_PROFILE=dev` gives a fully separate data dir (and keyring namespace), so a preview build
/// launched from a worktree can never touch the real database or keys (the self-dev safety requirement).
pub fn profile() -> String {
    std::env::var("CONDUIT_PROFILE").unwrap_or_else(|_| "default".into())
}

fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let base = app.path().app_data_dir()?;
    Ok(match profile().as_str() {
        "default" => base,
        other => base.join(format!("profile-{other}")),
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = data_dir(app.handle())?;
            let database = Arc::new(db::Database::open(&dir.join("conduit.db"))?);
            router::seed::seed_defaults(&database)?;
            let vault: Arc<dyn vault::Vault> = Arc::new(vault::KeyringVault::new(&profile()));
            let events: Arc<dyn events::EventSink> = Arc::new(ipc::TauriSink(app.handle().clone()));
            // One cargo target dir per workspace, shared by all its worktrees, so dependencies compile once.
            let exec = Arc::new(exec::ExecService::new(events.clone(), Some(dir.join("cargo-target"))));
            let approvals = Arc::new(agent::approval::ApprovalHub::new(events.clone()));
            let gate = Arc::new(verify::VerifyGate::new());
            let tools = agent::tools::registry_with(agent::tools::ToolDeps { db: database.clone(), exec: exec.clone(), gate: gate.clone(), sink: events.clone() });
            let router = Arc::new(router::Router::new(
                database.clone(),
                vault.clone(),
                Arc::new(router::providers::DefaultFactory),
                events.clone(),
            ));
            app.manage(ipc::AppState {
                db: database,
                profile: profile(),
                data_dir: dir,
                vault,
                router,
                tools,
                chat: ipc::chat::ChatState::default(),
                events,
                exec,
                approvals,
                gate,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc::bootstrap,
            ipc::add_workspace,
            ipc::set_active_workspace,
            ipc::providers::router_state,
            ipc::providers::provider_add,
            ipc::providers::provider_set_key,
            ipc::providers::provider_clear_key,
            ipc::providers::provider_test,
            ipc::providers::provider_set_enabled,
            ipc::providers::provider_delete,
            ipc::providers::model_set_enabled,
            ipc::providers::model_set_limits,
            ipc::providers::model_delete,
            ipc::providers::router_set_strategy,
            ipc::providers::router_set_allow_paid,
            ipc::providers::router_simulate_429,
            ipc::providers::router_clear_cooldowns,
            ipc::providers::vault_status,
            ipc::chat::chat_send,
            ipc::chat::chat_cancel,
            ipc::chat::chat_reset,
            ipc::worktree::worktree_list,
            ipc::worktree::worktree_create,
            ipc::worktree::worktree_remove,
            ipc::worktree::worktree_use,
            ipc::worktree::worktree_diff,
            ipc::worktree::worktree_commit,
            ipc::worktree::verify_get_config,
            ipc::worktree::verify_set_config,
            ipc::worktree::verify_reset_config,
            ipc::worktree::verify_run,
            ipc::worktree::exec_install_deps,
            ipc::worktree::exec_cancel,
            ipc::worktree::approval_respond,
            ipc::worktree::approval_list,
            ipc::worktree::policy_get,
            ipc::worktree::policy_set,
            ipc::worktree::audit_recent,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Conduit");
}
