//! Vergil Desktop Tauri 2 + Rust core library (pure `iroh` P2P architecture).

pub mod autostart;
pub mod collectors;
pub mod command_approvals;
pub mod config;
pub mod ipc;
pub mod logging;
pub mod p2p;
pub mod service;
pub mod tray;

use std::sync::Arc;

use tauri::Manager;

use crate::p2p::store::P2pStore;
use crate::p2p::P2pManager;
use crate::service::AppState;

/// Launch the Vergil Tauri 2 desktop shell, single-instance lock, system tray,
/// local IPC commands, and managed background `iroh` P2P server.
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            logging::info("Second Vergil instance detected; focusing existing instance");
            tray::show_main_window(app);
        }))
        .invoke_handler(tauri::generate_handler![
            ipc::get_app_state,
            ipc::save_settings,
            ipc::get_stats,
            ipc::pick_watch_folder,
            ipc::open_log_file,
            ipc::get_p2p_status,
            ipc::issue_p2p_pairing_qr,
            ipc::revoke_p2p_peer,
            ipc::list_watch_root_summaries,
            ipc::list_project_command_approvals,
            ipc::approve_project_command,
            ipc::revoke_project_command,
            ipc::get_projects_overview,
            ipc::get_project_detail_local,
            ipc::start_project_local,
            ipc::stop_project_local,
        ])
        .setup(|app| {
            let (initial_cfg, config_path_opt, open_setup_window) =
                match config::load_config(None) {
                    Ok(cfg) => {
                        let path = cfg.config_path.clone();
                        (cfg, path, false)
                    }
                    Err(err) => {
                        logging::warn(format!(
                            "Vergil configuration not loaded; starting P2P with defaults: {err}"
                        ));
                        (config::VergilConfig::default(), None, true)
                    }
                };

            let store_res = P2pStore::state_path_for_config(config_path_opt.as_deref())
                .and_then(P2pStore::load_or_create);

            match store_res {
                Ok(store) => {
                    let store = Arc::new(store);
                    let p2p_manager = Arc::new(P2pManager::with_store(Arc::clone(&store)));
                    app.manage(Arc::clone(&p2p_manager));

                    let status = tauri::async_runtime::block_on(
                        p2p_manager.start_with_state(AppState::from_config(initial_cfg), store),
                    );
                    tray::setup_tray_with_error(
                        app,
                        status.running,
                        status.server_error.as_deref(),
                    )?;
                }
                Err(err) => {
                    let err_msg = format!("P2P kimlik deposu başlatılamadı: {err}");
                    logging::error(&err_msg);
                    let p2p_manager = Arc::new(P2pManager::new());
                    tauri::async_runtime::block_on(async {
                        p2p_manager
                            .set_app_state(AppState::from_config(initial_cfg))
                            .await;
                        p2p_manager.set_error(err_msg.clone()).await;
                    });
                    app.manage(Arc::clone(&p2p_manager));
                    tray::setup_tray_with_error(app, false, Some(&err_msg))?;
                }
            }

            if open_setup_window {
                tray::show_main_window(app.handle());
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                    logging::info("Main window hidden to system tray");
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Vergil desktop application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            logging::info("Vergil desktop application shutting down");
            if let Some(manager) = app_handle.try_state::<Arc<P2pManager>>() {
                tauri::async_runtime::block_on(manager.shutdown());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    use crate::p2p::store::P2P_STATE_FILENAME;

    #[tokio::test]
    async fn p2p_manager_starts_reloads_config_preserving_identity_and_shuts_down() {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(
            P2pStore::load_or_create(tmp.path().join(P2P_STATE_FILENAME))
                .expect("create p2p store"),
        );

        let token = store.issue_pair_token(120).expect("issue pair token");
        let peer = store
            .consume_pair_token(&token, "peer-preserved-1", "Test Phone")
            .expect("consume token")
            .expect("peer paired");
        assert_eq!(peer.peer_id, "peer-preserved-1");

        let manager = Arc::new(P2pManager::with_store(Arc::clone(&store)));

        let mut cfg1 = config::VergilConfig::default();
        cfg1.security.allow_remote_stop = true;
        cfg1.security.allow_remote_start = false;

        let snap1 = manager
            .start_local_with_state(AppState::from_config(cfg1), Arc::clone(&store))
            .await;
        assert!(snap1.running);
        let original_node_id = snap1.node_id.clone().expect("node_id");
        assert_eq!(snap1.authorized_peers.len(), 1);
        assert!(snap1.server_error.is_none());

        // Reload config: NodeId and authorized_peers must remain identical while AppState refreshes.
        let mut cfg2 = config::VergilConfig::default();
        cfg2.security.allow_remote_stop = false;
        cfg2.security.allow_remote_start = true;
        cfg2.watch_roots = vec![tmp.path().join("projects")];

        let snap2 = manager.reload_config(cfg2, None).await;
        assert!(snap2.running);
        assert_eq!(snap2.node_id.as_deref(), Some(original_node_id.as_str()));
        assert_eq!(snap2.authorized_peers.len(), 1);
        assert_eq!(snap2.authorized_peers[0].peer_id, "peer-preserved-1");
        assert!(snap2.server_error.is_none());

        let active_cfg = manager.current_config().await.expect("active config");
        assert!(!active_cfg.security.allow_remote_stop);
        assert!(active_cfg.security.allow_remote_start);
        assert_eq!(active_cfg.watch_roots, vec![tmp.path().join("projects")]);

        manager.shutdown().await;
        let final_snap = manager.status().await;
        assert!(!final_snap.running);
        assert!(final_snap.node_id.is_none());
    }
}
