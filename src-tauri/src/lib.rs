pub mod agent;
pub mod cards;
pub mod connectors;
pub mod db;
pub mod events;
pub mod exec;
pub mod git;
pub mod index;
pub mod pipeline;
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
            let index = Arc::new(index::IndexService::new(database.clone(), events.clone()));
            let connectors = Arc::new(connectors::ConnectorRegistry::new(database.clone(), vault.clone(), Arc::new(connectors::OctocrabFactory), events.clone()));
            let tools = agent::tools::registry_with(agent::tools::ToolDeps { db: database.clone(), exec: exec.clone(), gate: gate.clone(), sink: events.clone(), index: index.clone(), connectors: connectors.clone() });
            let cards = Arc::new(cards::CardBus::new(database.clone(), events.clone()));
            let router = Arc::new(router::Router::new(
                database.clone(),
                vault.clone(),
                Arc::new(router::providers::DefaultFactory),
                events.clone(),
            ));
            let pipeline = pipeline::PipelineService::new(pipeline::PipelineDeps {
                db: database.clone(),
                connectors: connectors.clone(),
                backend: router.clone(),
                tools: tools.clone(),
                exec: exec.clone(),
                gate: gate.clone(),
                index: index.clone(),
                events: events.clone(),
                approver: approvals.clone(),
                policy: database.clone(),
                audit: database.clone(),
                pusher: Arc::new(agent::push_tools::RealPusher { conn: connectors.clone() }),
                cards: Some(cards.clone()),
            });
            // Runs that were active when the app closed are marked `interrupted`; nothing restarts on its own.
            // Refresh stale provider model lists in the background (cached for hours, so restarts do not refetch).
            {
                let router = router.clone();
                tauri::async_runtime::spawn(async move { router.refresh_stale().await });
            }
            pipeline.recover();
            let poll = Arc::new(pipeline::poller::PollState::default());
            pipeline::poller::spawn_loop(pipeline.clone(), poll.clone());
            let preview = pipeline::preview::PreviewService::new(exec.clone(), events.clone(), dir.join("cargo-target-preview"));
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
                index: index.clone(),
                cards,
                connectors,
                pipeline,
                poll,
                preview,
            });
            // Resume indexing and watching for the workspace that was open last time.
            ipc::index::activate_stored(index, app.state::<ipc::AppState>().db.clone());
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
            ipc::providers::provider_presets,
            ipc::providers::provider_refresh_models,
            ipc::providers::provider_refresh_all,
            ipc::providers::router_catalog,
            ipc::providers::model_set_in_auto,
            ipc::providers::router_set_pin,
            ipc::providers::router_set_fallback_model,
            ipc::providers::router_set_pin_fallback,
            ipc::providers::router_set_pin_pipeline,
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
            ipc::index::index_status,
            ipc::index::index_rebuild,
            ipc::index::index_cancel,
            ipc::index::index_search,
            ipc::index::index_pin,
            ipc::index::index_unpin,
            ipc::index::index_set_ignores,
            ipc::cards::card_list,
            ipc::cards::card_edit,
            ipc::cards::card_link,
            ipc::cards::card_unlink,
            ipc::cards::card_clear_stale,
            ipc::cards::card_dismiss,
            ipc::cards::card_clear,
            ipc::connectors::connectors_list,
            ipc::connectors::connector_github_add,
            ipc::connectors::connector_update,
            ipc::connectors::connector_set_token,
            ipc::connectors::connector_test,
            ipc::connectors::connector_remove,
            ipc::connectors::connector_bind,
            ipc::connectors::connector_unbind,
            ipc::connectors::workspace_repo_set,
            ipc::connectors::github_list_issues,
            ipc::connectors::github_pin,
            ipc::pipeline::pipeline_start,
            ipc::pipeline::pipeline_list,
            ipc::pipeline::pipeline_resume,
            ipc::pipeline::pipeline_cancel,
            ipc::pipeline::pipeline_address_review,
            ipc::pipeline::pipeline_forget,
            ipc::pipeline::autopilot_get,
            ipc::pipeline::autopilot_set,
            ipc::pipeline::autopilot_poll_now,
            ipc::pipeline::issues_sync,
            ipc::pipeline::issues_indexed,
            ipc::pipeline::issues_search,
            ipc::pipeline::issue_pin,
            ipc::pipeline::preview_start,
            ipc::pipeline::preview_stop,
            ipc::pipeline::preview_status,
            ipc::pipeline::github_pr_get,
            ipc::pipeline::github_pr_review,
            ipc::pipeline::github_pr_ready,
            ipc::pipeline::github_pr_merge,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Conduit")
        .run(|app, event| {
            // A preview build must not outlive the app (it would keep the worktree folder locked on Windows).
            if let tauri::RunEvent::Exit = event {
                app.state::<ipc::AppState>().preview.stop();
            }
        });
}
