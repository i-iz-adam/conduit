pub mod db;
pub mod ipc;

use std::path::PathBuf;
use tauri::Manager;

/// `CONDUIT_PROFILE=dev` gives a fully separate data dir, so a preview build launched from a
/// worktree can never touch the real database (the self-dev safety requirement).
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
            let database = db::Database::open(&dir.join("conduit.db"))?;
            database.seed_default_providers()?;
            app.manage(ipc::AppState { db: database, profile: profile(), data_dir: dir });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc::bootstrap,
            ipc::add_workspace,
            ipc::set_active_workspace,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Conduit");
}
