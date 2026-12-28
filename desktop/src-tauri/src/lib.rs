//! Vergil Desktop Tauri 2 + Rust core library.

pub mod auth;
pub mod autostart;
pub mod collectors;
pub mod config;
pub mod http;
pub mod ipc;
pub mod logging;
pub mod p2p;
pub mod tailscale;
pub mod tray;

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;

const SERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Snapshot of the embedded Axum HTTP server's live lifecycle state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerStatusSnapshot {
    pub running: bool,
    pub bind_addr: Option<String>,
    pub bound_port: Option<u16>,
    pub server_error: Option<String>,
}

struct ActiveServer {
    shutdown_tx: Option<oneshot::Sender<()>>,
    join_handle: JoinHandle<()>,
    bind_addr: String,
}

#[derive(Default)]
struct ServerManagerInner {
    active: Option<ActiveServer>,
    bind_addr: Option<String>,
    bound_port: Option<u16>,
    server_error: Option<String>,
    generation: u64,
}

/// Thread-safe runtime manager controlling the embedded HTTP API server lifecycle.
///
/// Supports clean graceful shutdown and live reload whenever settings or the bearer
/// token change via local Tauri IPC.
#[derive(Default)]
pub struct ServerManager {
    inner: Mutex<ServerManagerInner>,
}

impl ServerManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the current running status, bound address, bound port, and last error if any.
    pub async fn status(&self) -> ServerStatusSnapshot {
        let guard = self.inner.lock().await;
        ServerStatusSnapshot {
            running: guard.active.is_some(),
            bind_addr: guard.bind_addr.clone(),
            bound_port: guard.bound_port,
            server_error: guard.server_error.clone(),
        }
    }

    /// Record a non-running error message (for example, a malformed `config.yaml` on startup).
    pub async fn set_error(&self, message: String) {
        let mut guard = self.inner.lock().await;
        guard.server_error = Some(message);
    }

    /// Gracefully stop any running HTTP server instance.
    pub async fn shutdown(&self) {
        let mut guard = self.inner.lock().await;
        Self::stop_active_locked(&mut guard).await;
    }

    async fn stop_active_locked(guard: &mut ServerManagerInner) {
        if let Some(mut old) = guard.active.take() {
            if let Some(tx) = old.shutdown_tx.take() {
                let _ = tx.send(());
            }
            if tokio::time::timeout(SERVER_SHUTDOWN_TIMEOUT, &mut old.join_handle)
                .await
                .is_err()
            {
                old.join_handle.abort();
                logging::warn(format!(
                    "Previous Vergil HTTP server on {} did not exit within timeout; aborted",
                    old.bind_addr
                ));
            } else {
                logging::info(format!(
                    "Previous Vergil HTTP server on {} stopped cleanly",
                    old.bind_addr
                ));
            }
        }
        guard.bind_addr = None;
        guard.bound_port = None;
    }

    /// Stop the currently running HTTP server (if any), bind and start a fresh instance
    /// with `cfg`, refresh the tray indicator if `app_handle` is supplied, and return the
    /// resulting [`ServerStatusSnapshot`].
    pub async fn restart_with_config(
        self: &Arc<Self>,
        cfg: config::VergilConfig,
        app_handle: Option<AppHandle>,
    ) -> ServerStatusSnapshot {
        let mut guard = self.inner.lock().await;
        Self::stop_active_locked(&mut guard).await;

        guard.generation = guard.generation.wrapping_add(1);
        let generation = guard.generation;
        guard.server_error = None;

        let requested_addr = format!("{}:{}", cfg.server.host, cfg.server.port);
        match TcpListener::bind(&requested_addr).await {
            Ok(listener) => {
                let local_addr = listener.local_addr().ok();
                let bound_port = local_addr.map(|addr| addr.port());
                let actual_addr = local_addr
                    .map(|addr| addr.to_string())
                    .unwrap_or(requested_addr);
                let state = http::AppState::from_config(cfg);
                let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

                logging::info(format!("Vergil HTTP server starting on {actual_addr}"));

                let manager_weak = Arc::downgrade(self);
                let task_addr = actual_addr.clone();
                let task_app_handle = app_handle.clone();

                let join_handle = tokio::spawn(async move {
                    let result = http::serve_with_shutdown(listener, state, async move {
                        let _ = shutdown_rx.await;
                    })
                    .await;

                    if let Err(err) = result {
                        let err_msg = format!(
                            "Vergil HTTP sunucusu ({task_addr}) hata ile sonlandı: {err}"
                        );
                        logging::error(&err_msg);
                        if let Some(manager) = manager_weak.upgrade() {
                            let mut inner = manager.inner.lock().await;
                            if inner.generation == generation {
                                inner.active = None;
                                inner.bind_addr = None;
                                inner.bound_port = None;
                                inner.server_error = Some(err_msg.clone());
                            }
                        }
                        if let Some(handle) = task_app_handle {
                            tray::update_tray_server_status_with_error(
                                &handle,
                                None,
                                Some(&err_msg),
                            );
                        }
                    }
                });

                guard.active = Some(ActiveServer {
                    shutdown_tx: Some(shutdown_tx),
                    join_handle,
                    bind_addr: actual_addr.clone(),
                });
                guard.bind_addr = Some(actual_addr);
                guard.bound_port = bound_port;
            }
            Err(err) => {
                let err_msg = format!(
                    "HTTP sunucusu {requested_addr} adresinde başlatılamadı: {err}"
                );
                logging::error(&err_msg);
                guard.active = None;
                guard.bind_addr = None;
                guard.bound_port = None;
                guard.server_error = Some(err_msg);
            }
        }

        let snapshot = ServerStatusSnapshot {
            running: guard.active.is_some(),
            bind_addr: guard.bind_addr.clone(),
            bound_port: guard.bound_port,
            server_error: guard.server_error.clone(),
        };
        drop(guard);

        if let Some(handle) = app_handle {
            tray::update_tray_server_status_with_error(
                &handle,
                snapshot.bind_addr.as_deref(),
                snapshot.server_error.as_deref(),
            );
        }

        snapshot
    }
}

/// Launch the Vergil Tauri 2 desktop shell, single-instance lock, system tray,
/// local IPC commands, and managed background Axum HTTP API server.
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            logging::info("Second Vergil instance detected; focusing existing instance");
            tray::show_main_window(app);
        }))
        .invoke_handler(tauri::generate_handler![
            ipc::get_app_state,
            ipc::save_settings,
            ipc::regenerate_token,
            ipc::get_pairing_qr,
            ipc::reveal_auth_token,
            ipc::check_tailscale,
            ipc::enable_tailscale_serve,
            ipc::enable_tailscale_funnel,
            ipc::disable_tailscale_exposure,
            ipc::get_stats,
            ipc::open_external_url,
            ipc::open_log_file,
        ])
        .setup(|app| {
            let server_manager = Arc::new(ServerManager::new());
            app.manage(Arc::clone(&server_manager));

            let mut open_setup_window = false;
            match config::load_config(None) {
                Ok(cfg) => {
                    let status = tauri::async_runtime::block_on(
                        server_manager.restart_with_config(cfg, None),
                    );
                    tray::setup_tray_with_error(
                        app,
                        status.bind_addr.as_deref(),
                        status.server_error.as_deref(),
                    )?;
                }
                Err(err) => {
                    logging::warn(format!(
                        "Vergil configuration not loaded; opening setup window: {err}"
                    ));
                    if !matches!(err, config::ConfigError::NotFound(_)) {
                        tauri::async_runtime::block_on(server_manager.set_error(err.to_string()));
                    }
                    open_setup_window = true;
                    tray::setup_tray(app, None)?;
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
            if let Some(manager) = app_handle.try_state::<Arc<ServerManager>>() {
                tauri::async_runtime::block_on(manager.shutdown());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn serve_state_with_shutdown_starts_and_stops_cleanly() {
        let mut cfg = config::VergilConfig::default();
        cfg.server.host = "127.0.0.1".to_string();
        cfg.server.port = 0;
        cfg.server.auth_token = "test-shutdown-token".to_string();

        let state = http::AppState::from_config(cfg);
        let (tx, rx) = oneshot::channel::<()>();

        let task = tokio::spawn(async move {
            http::serve_state_with_shutdown(state, async move {
                let _ = rx.await;
            })
            .await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        tx.send(()).expect("send shutdown signal");

        let res = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("server exits before timeout")
            .expect("join handle ok");
        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn server_manager_live_restart_applies_new_token_on_same_port() {
        let probe = TcpListener::bind("127.0.0.1:0").await.expect("probe port");
        let port = probe.local_addr().expect("local addr").port();
        drop(probe);

        let manager = Arc::new(ServerManager::new());

        let mut cfg1 = config::VergilConfig::default();
        cfg1.server.host = "127.0.0.1".to_string();
        cfg1.server.port = port;
        cfg1.server.auth_token =
            "1111111111111111111111111111111111111111111111111111111111111111".to_string();

        let snap1 = manager.restart_with_config(cfg1.clone(), None).await;
        assert!(snap1.running);
        assert_eq!(snap1.bind_addr.as_deref(), Some(format!("127.0.0.1:{port}").as_str()));
        assert_eq!(snap1.bound_port, Some(port));
        assert!(snap1.server_error.is_none());

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/api/v1/health");
        let resp1 = client
            .get(&url)
            .bearer_auth(&cfg1.server.auth_token)
            .send()
            .await
            .expect("health request 1");
        assert_eq!(resp1.status(), reqwest::StatusCode::OK);

        // Restart on the exact same port with a rotated token.
        let mut cfg2 = cfg1;
        cfg2.server.auth_token =
            "2222222222222222222222222222222222222222222222222222222222222222".to_string();
        let snap2 = manager.restart_with_config(cfg2.clone(), None).await;
        assert!(snap2.running);
        assert_eq!(snap2.bound_port, Some(port));
        assert!(snap2.server_error.is_none());

        // Old token must now be rejected (stealth 404 by default), new token must succeed immediately.
        let resp_old = client
            .get(&url)
            .bearer_auth("1111111111111111111111111111111111111111111111111111111111111111")
            .send()
            .await
            .expect("health request old token");
        assert_eq!(resp_old.status(), reqwest::StatusCode::NOT_FOUND);

        let resp_new = client
            .get(&url)
            .bearer_auth(&cfg2.server.auth_token)
            .send()
            .await
            .expect("health request new token");
        assert_eq!(resp_new.status(), reqwest::StatusCode::OK);

        manager.shutdown().await;
        let final_snap = manager.status().await;
        assert!(!final_snap.running);
        assert_eq!(final_snap.bound_port, None);
    }
}
