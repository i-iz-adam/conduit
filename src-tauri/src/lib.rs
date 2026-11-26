pub mod agent;
pub mod db;
pub mod events;
pub mod ipc;
pub mod router;
pub mod vault;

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
            let router = Arc::new(router::Router::new(
                database.clone(),
                vault.clone(),
                Arc::new(router::providers::DefaultFactory),
                events,
            ));
            app.manage(ipc::AppState {
                db: database,
                profile: profile(),
                data_dir: dir,
                vault,
                router,
                tools: agent::tools::default_registry(),
                chat: ipc::chat::ChatState::default(),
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Conduit");
}
