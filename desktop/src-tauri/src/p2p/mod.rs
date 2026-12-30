//! Mutually authenticated `iroh` QUIC P2P server for Vergil Desktop (RPC v3).
//!
//! Security model:
//! - Persistent Ed25519 node identity loaded from `p2p_state.json`.
//! - Every incoming QUIC connection is authenticated by its cryptographic `conn.remote_id()`.
//! - Unauthorized peers are dropped immediately with `UNAUTHORIZED` before reading a single
//!   RPC byte, unless a short-lived single-use `pair_token` is actively open — in which case
//!   only one `RpcRequest::Pair` frame is permitted.
//! - Authorized peers can invoke all Vergil RPC v3 endpoints backed by the shared [`AppState`].

pub mod store;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use thiserror::Error;
use tokio::sync::{oneshot, Mutex, Semaphore};
use tokio::task::JoinHandle;
use vergil_protocol::{
    read_frame_with_limit_async, write_frame_with_limit_async, ProtocolError, RpcRequest,
    RpcResponse, MAX_REQUEST_FRAME_BYTES, MAX_RESPONSE_FRAME_BYTES, PROTOCOL_VERSION, VERGIL_ALPN,
};

use crate::collectors::stats::StatsError;
use crate::config::VergilConfig;
use crate::logging;
use crate::p2p::store::{AuthorizedPeer, P2pStore, P2pStoreError};
use crate::service::{self, AppState};
use crate::tray;

/// Application-level QUIC close code for unauthorized peers.
pub const UNAUTHORIZED_CLOSE_CODE: u32 = 401;

/// Application-level QUIC close reason for unauthorized peers.
pub const UNAUTHORIZED_CLOSE_REASON: &[u8] = b"UNAUTHORIZED";

/// Pairing QR payload schema version for Vergil v3 P2P mode.
pub const PAIRING_QR_VERSION: u32 = 2;

const MAX_CONCURRENT_P2P_REQUESTS: usize = 64;
const PAIRING_STREAM_TIMEOUT: Duration = Duration::from_secs(10);
const PAIRING_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const ERROR_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
const ENDPOINT_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Errors returned while starting or managing the Vergil P2P server.
#[derive(Debug, Error)]
pub enum P2pError {
    #[error("P2P store error: {0}")]
    Store(#[from] P2pStoreError),
    #[error("failed to bind iroh endpoint: {0}")]
    Bind(String),
    #[error("P2P server is not running")]
    NotRunning,
    #[error("JSON serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Pairing QR payload exported by Vergil Desktop for mobile P2P onboarding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingQrPayload {
    pub v: u32,
    pub app: String,
    pub mode: String,
    pub node_id: String,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
    pub pair_token: String,
}

impl PairingQrPayload {
    /// Serialize the pairing QR payload to a compact JSON string.
    pub fn to_json(&self) -> Result<String, P2pError> {
        Ok(serde_json::to_string(self)?)
    }
}

/// Snapshot of the embedded P2P server's runtime status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct P2pStatusSnapshot {
    pub running: bool,
    pub node_id: Option<String>,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
    pub authorized_peer_count: usize,
    pub authorized_peers: Vec<AuthorizedPeer>,
    pub server_error: Option<String>,
}

/// Active `iroh` P2P server instance serving Vergil RPC v3 over QUIC.
pub struct P2pServer {
    endpoint: Endpoint,
    store: Arc<P2pStore>,
    app_state: Arc<RwLock<AppState>>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
}

impl P2pServer {
    /// Start the P2P server using `iroh`'s standard `N0` preset (default relay + discovery).
    pub async fn start(app_state: AppState, store: Arc<P2pStore>) -> Result<Self, P2pError> {
        Self::start_with_mode(app_state, store, None).await
    }

    /// Start a local-only P2P server (`presets::Minimal` + `RelayMode::Disabled`).
    ///
    /// Useful for offline LAN testing and deterministic integration tests.
    pub async fn start_local(app_state: AppState, store: Arc<P2pStore>) -> Result<Self, P2pError> {
        Self::start_with_mode(app_state, store, Some(RelayMode::Disabled)).await
    }

    /// Start the P2P server with an optional custom [`RelayMode`].
    pub async fn start_with_mode(
        app_state: AppState,
        store: Arc<P2pStore>,
        relay_mode_override: Option<RelayMode>,
    ) -> Result<Self, P2pError> {
        let secret_key = store.secret_key();
        let alpns = vec![VERGIL_ALPN.to_vec()];

        let endpoint = match relay_mode_override {
            Some(mode) => Endpoint::builder(presets::Minimal)
                .secret_key(secret_key)
                .alpns(alpns)
                .relay_mode(mode)
                .bind()
                .await
                .map_err(|err| P2pError::Bind(err.to_string()))?,
            None => Endpoint::builder(presets::N0)
                .secret_key(secret_key)
                .alpns(alpns)
                .bind()
                .await
                .map_err(|err| P2pError::Bind(err.to_string()))?,
        };

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let accept_endpoint = endpoint.clone();
        let accept_store = Arc::clone(&store);
        let shared_state = Arc::new(RwLock::new(app_state));
        let accept_state = Arc::clone(&shared_state);
        let concurrency = Arc::new(Semaphore::new(MAX_CONCURRENT_P2P_REQUESTS));

        logging::info(format!(
            "Vergil P2P server started with node_id={}",
            endpoint.id()
        ));

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        break;
                    }
                    incoming_opt = accept_endpoint.accept() => {
                        let Some(incoming) = incoming_opt else {
                            break;
                        };
                        let conn_store = Arc::clone(&accept_store);
                        let conn_state = Arc::clone(&accept_state);
                        let conn_sem = Arc::clone(&concurrency);
                        tokio::spawn(async move {
                            let Ok(conn) = incoming.await else {
                                return;
                            };
                            handle_connection(conn, conn_state, conn_store, conn_sem).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            endpoint,
            store,
            app_state: shared_state,
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
            accept_task: Mutex::new(Some(accept_task)),
        })
    }

    /// Replace the active [`AppState`] live without restarting the QUIC endpoint
    /// or changing the node's Ed25519 identity.
    pub fn update_app_state(&self, new_state: AppState) {
        let mut guard = self.app_state.write().expect("app state lock poisoned");
        *guard = new_state;
    }

    /// Return a clone of the currently active [`AppState`].
    pub fn current_app_state(&self) -> AppState {
        let guard = self.app_state.read().expect("app state lock poisoned");
        guard.clone()
    }

    /// Return a clone of the currently active [`VergilConfig`].
    pub fn current_config(&self) -> Arc<VergilConfig> {
        let guard = self.app_state.read().expect("app state lock poisoned");
        Arc::clone(&guard.config)
    }

    /// Return this server's public Ed25519 [`EndpointId`].
    pub fn node_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Return the server's current [`EndpointAddr`] (node ID, relay URLs, and direct socket addrs).
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Access the backing [`P2pStore`].
    pub fn store(&self) -> &Arc<P2pStore> {
        &self.store
    }

    /// Issue a fresh single-use pairing token (`ttl_secs`) and construct the v2 P2P QR payload.
    pub fn pairing_qr_payload(&self, ttl_secs: u64) -> Result<PairingQrPayload, P2pError> {
        let pair_token = self.store.issue_pair_token(ttl_secs)?;
        Ok(build_pairing_qr_payload(&self.endpoint.addr(), pair_token))
    }

    /// Issue a fresh single-use pairing token (`ttl_secs`) and serialize the v2 P2P QR payload to JSON.
    pub fn pairing_qr_payload_json(&self, ttl_secs: u64) -> Result<String, P2pError> {
        self.pairing_qr_payload(ttl_secs)?.to_json()
    }

    /// Gracefully stop the accept loop and close the underlying `iroh` endpoint.
    pub async fn shutdown(&self) {
        if let Some(tx) = self.shutdown_tx.lock().await.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(ENDPOINT_CLOSE_GRACE, self.endpoint.close()).await;
        if let Some(mut handle) = self.accept_task.lock().await.take() {
            if tokio::time::timeout(ENDPOINT_CLOSE_GRACE, &mut handle)
                .await
                .is_err()
            {
                handle.abort();
            }
        }
    }
}

/// Build a [`PairingQrPayload`] from an [`EndpointAddr`] and issued `pair_token`.
pub fn build_pairing_qr_payload(addr: &EndpointAddr, pair_token: String) -> PairingQrPayload {
    let relay_url = addr.relay_urls().next().map(|url| url.to_string());
    let mut direct_addrs: Vec<String> = addr.ip_addrs().map(|sa| sa.to_string()).collect();
    direct_addrs.sort();
    direct_addrs.dedup();

    PairingQrPayload {
        v: PAIRING_QR_VERSION,
        app: "vergil".to_string(),
        mode: "p2p".to_string(),
        node_id: addr.id.to_string(),
        relay_url,
        direct_addrs,
        pair_token,
    }
}

#[derive(Default)]
struct P2pManagerInner {
    active: Option<P2pServer>,
    app_state: Option<AppState>,
    store: Option<Arc<P2pStore>>,
    relay_mode: Option<RelayMode>,
    server_error: Option<String>,
}

/// Thread-safe lifecycle manager for the embedded [`P2pServer`] and [`P2pStore`].
#[derive(Default)]
pub struct P2pManager {
    inner: Mutex<P2pManagerInner>,
}

impl P2pManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a manager pre-bound to a persistent [`P2pStore`].
    pub fn with_store(store: Arc<P2pStore>) -> Self {
        Self {
            inner: Mutex::new(P2pManagerInner {
                active: None,
                app_state: None,
                store: Some(store),
                relay_mode: None,
                server_error: None,
            }),
        }
    }

    /// Store or replace the manager's live [`AppState`] even if the P2P server is offline.
    pub async fn set_app_state(&self, app_state: AppState) {
        let mut guard = self.inner.lock().await;
        if let Some(server) = guard.active.as_ref() {
            server.update_app_state(app_state.clone());
        }
        guard.app_state = Some(app_state);
    }

    /// Record a startup/runtime error when no P2P server is running.
    pub async fn set_error(&self, message: String) {
        let mut guard = self.inner.lock().await;
        guard.server_error = Some(message);
    }

    /// Stop any running P2P server and start a fresh instance using `presets::N0`.
    pub async fn start_with_state(
        &self,
        app_state: AppState,
        store: Arc<P2pStore>,
    ) -> P2pStatusSnapshot {
        self.restart_with_mode(app_state, store, None).await
    }

    /// Stop any running P2P server and start a fresh local-only instance (`RelayMode::Disabled`).
    pub async fn start_local_with_state(
        &self,
        app_state: AppState,
        store: Arc<P2pStore>,
    ) -> P2pStatusSnapshot {
        self.restart_with_mode(app_state, store, Some(RelayMode::Disabled))
            .await
    }

    async fn restart_with_mode(
        &self,
        app_state: AppState,
        store: Arc<P2pStore>,
        relay_mode: Option<RelayMode>,
    ) -> P2pStatusSnapshot {
        let mut guard = self.inner.lock().await;
        if let Some(old) = guard.active.take() {
            old.shutdown().await;
        }
        guard.app_state = Some(app_state.clone());
        guard.store = Some(Arc::clone(&store));
        guard.relay_mode = relay_mode.clone();
        guard.server_error = None;

        match P2pServer::start_with_mode(app_state, store, relay_mode).await {
            Ok(server) => {
                guard.active = Some(server);
            }
            Err(err) => {
                logging::error(format!("Failed to start Vergil P2P server: {err}"));
                guard.server_error = Some(err.to_string());
            }
        }

        snapshot_locked(&guard)
    }

    /// Refresh the live [`AppState`] with a newly saved [`VergilConfig`] while preserving
    /// the persistent Ed25519 `NodeId`, active QUIC endpoint, and `authorized_peers`.
    ///
    /// If the server is not yet running and a backing [`P2pStore`] is configured, starts it.
    pub async fn reload_config(
        &self,
        cfg: VergilConfig,
        app_handle: Option<AppHandle>,
    ) -> P2pStatusSnapshot {
        let new_state = AppState::from_config(cfg);
        let snapshot = {
            let mut guard = self.inner.lock().await;
            guard.app_state = Some(new_state.clone());
            if let Some(server) = guard.active.as_ref() {
                server.update_app_state(new_state);
                guard.server_error = None;
            } else if let Some(store) = guard.store.clone() {
                let relay_mode = guard.relay_mode.clone();
                guard.server_error = None;
                match P2pServer::start_with_mode(new_state, store, relay_mode).await {
                    Ok(server) => {
                        guard.active = Some(server);
                    }
                    Err(err) => {
                        logging::error(format!("Failed to start Vergil P2P server: {err}"));
                        guard.server_error = Some(err.to_string());
                    }
                }
            } else if guard.server_error.is_none() {
                guard.server_error = Some("P2P kimlik deposu başlatılmadı.".to_string());
            }
            snapshot_locked(&guard)
        };

        if let Some(handle) = app_handle {
            tray::update_tray_p2p_status(
                &handle,
                snapshot.running,
                snapshot.server_error.as_deref(),
            );
        }

        snapshot
    }

    /// Return the current P2P server lifecycle snapshot.
    pub async fn status(&self) -> P2pStatusSnapshot {
        let guard = self.inner.lock().await;
        snapshot_locked(&guard)
    }

    /// Return a snapshot of all currently authorized peers.
    pub async fn authorized_peers(&self) -> Vec<AuthorizedPeer> {
        let guard = self.inner.lock().await;
        if let Some(server) = guard.active.as_ref() {
            server.store().authorized_peers()
        } else if let Some(store) = guard.store.as_ref() {
            store.authorized_peers()
        } else {
            Vec::new()
        }
    }

    /// Revoke an authorized peer by `peer_id` and return the updated peer list.
    pub async fn revoke_peer(&self, peer_id: &str) -> Result<Vec<AuthorizedPeer>, P2pError> {
        let store = {
            let guard = self.inner.lock().await;
            guard
                .active
                .as_ref()
                .map(|s| Arc::clone(s.store()))
                .or_else(|| guard.store.clone())
                .ok_or(P2pError::NotRunning)?
        };
        let _ = store.revoke_peer(peer_id)?;
        Ok(store.authorized_peers())
    }

    /// Return the live shared [`AppState`] even if the P2P endpoint is offline.
    pub async fn current_app_state(&self) -> Option<AppState> {
        let guard = self.inner.lock().await;
        guard
            .active
            .as_ref()
            .map(P2pServer::current_app_state)
            .or_else(|| guard.app_state.clone())
    }

    /// Return the active [`VergilConfig`] held by the running P2P server, if any.
    pub async fn current_config(&self) -> Option<Arc<VergilConfig>> {
        let guard = self.inner.lock().await;
        guard.active.as_ref().map(P2pServer::current_config)
    }

    /// Return the current [`EndpointAddr`] of the running P2P server, if any.
    pub async fn endpoint_addr(&self) -> Option<EndpointAddr> {
        let guard = self.inner.lock().await;
        guard.active.as_ref().map(P2pServer::endpoint_addr)
    }

    /// Issue a fresh pairing token and return the structured QR payload.
    pub async fn pairing_qr_payload(&self, ttl_secs: u64) -> Result<PairingQrPayload, P2pError> {
        let guard = self.inner.lock().await;
        let server = guard.active.as_ref().ok_or(P2pError::NotRunning)?;
        server.pairing_qr_payload(ttl_secs)
    }

    /// Issue a fresh pairing token and return the serialized QR payload JSON.
    pub async fn pairing_qr_payload_json(&self, ttl_secs: u64) -> Result<String, P2pError> {
        self.pairing_qr_payload(ttl_secs).await?.to_json()
    }

    /// Gracefully stop the active P2P server, if any.
    pub async fn shutdown(&self) {
        let mut guard = self.inner.lock().await;
        if let Some(old) = guard.active.take() {
            old.shutdown().await;
        }
    }
}

fn snapshot_locked(guard: &P2pManagerInner) -> P2pStatusSnapshot {
    if let Some(server) = guard.active.as_ref() {
        let addr = server.endpoint_addr();
        let relay_url = addr.relay_urls().next().map(|u| u.to_string());
        let mut direct_addrs: Vec<String> = addr.ip_addrs().map(|sa| sa.to_string()).collect();
        direct_addrs.sort();
        direct_addrs.dedup();
        let authorized_peers = server.store().authorized_peers();

        P2pStatusSnapshot {
            running: true,
            node_id: Some(addr.id.to_string()),
            relay_url,
            direct_addrs,
            authorized_peer_count: authorized_peers.len(),
            authorized_peers,
            server_error: None,
        }
    } else {
        let authorized_peers = guard
            .store
            .as_ref()
            .map(|s| s.authorized_peers())
            .unwrap_or_default();

        P2pStatusSnapshot {
            running: false,
            node_id: None,
            relay_url: None,
            direct_addrs: Vec::new(),
            authorized_peer_count: authorized_peers.len(),
            authorized_peers,
            server_error: guard.server_error.clone(),
        }
    }
}

async fn handle_connection(
    conn: Connection,
    app_state: Arc<RwLock<AppState>>,
    store: Arc<P2pStore>,
    concurrency: Arc<Semaphore>,
) {
    let remote_id = conn.remote_id();
    let peer_id = remote_id.to_string();

    if store.is_authorized(&peer_id) {
        let _ = store.touch_peer(&peer_id);
        handle_authorized_connection(conn, peer_id, app_state, store, concurrency).await;
        return;
    }

    handle_unauthorized_connection(conn, peer_id, store).await;
}

async fn handle_unauthorized_connection(
    conn: Connection,
    peer_id: String,
    store: Arc<P2pStore>,
) {
    // Fail-closed: if no active pairing window exists, drop immediately without reading a single byte.
    if !store.has_active_pair_token() {
        conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
        return;
    }

    let Ok(Ok((mut send, mut recv))) =
        tokio::time::timeout(PAIRING_STREAM_TIMEOUT, conn.accept_bi()).await
    else {
        conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
        return;
    };

    let req_res = tokio::time::timeout(
        PAIRING_STREAM_TIMEOUT,
        read_frame_with_limit_async::<_, RpcRequest>(&mut recv, MAX_REQUEST_FRAME_BYTES),
    )
    .await;

    let Ok(Ok(RpcRequest::Pair {
        pair_token,
        device_name,
    })) = req_res
    else {
        conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
        return;
    };

    match store.consume_pair_token(&pair_token, &peer_id, &device_name) {
        Ok(Some(paired_peer)) => {
            let response = RpcResponse::Paired {
                node_id: store.node_id_string(),
                peer_id: paired_peer.peer_id,
                device_name: paired_peer.device_name,
            };
            if write_frame_with_limit_async(&mut send, &response, MAX_RESPONSE_FRAME_BYTES)
                .await
                .is_ok()
            {
                let _ = send.finish();
                let _ = tokio::time::timeout(PAIRING_DRAIN_TIMEOUT, conn.closed()).await;
            }
            conn.close(0u32.into(), b"paired");
        }
        Ok(None) => {
            let response = RpcResponse::Error {
                code: "UNAUTHORIZED".to_string(),
                message: "invalid or expired pair token".to_string(),
            };
            if write_frame_with_limit_async(&mut send, &response, MAX_RESPONSE_FRAME_BYTES)
                .await
                .is_ok()
            {
                let _ = send.finish();
                let _ = tokio::time::timeout(ERROR_DRAIN_TIMEOUT, conn.closed()).await;
            }
            conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
        }
        Err(err) => {
            let response = RpcResponse::Error {
                code: "INTERNAL_ERROR".to_string(),
                message: format!("failed to persist pairing state: {err}"),
            };
            if write_frame_with_limit_async(&mut send, &response, MAX_RESPONSE_FRAME_BYTES)
                .await
                .is_ok()
            {
                let _ = send.finish();
                let _ = tokio::time::timeout(ERROR_DRAIN_TIMEOUT, conn.closed()).await;
            }
            conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
        }
    }
}

async fn handle_authorized_connection(
    conn: Connection,
    peer_id: String,
    app_state: Arc<RwLock<AppState>>,
    store: Arc<P2pStore>,
    concurrency: Arc<Semaphore>,
) {
    loop {
        let Ok((mut send, mut recv)) = conn.accept_bi().await else {
            break;
        };

        // Re-verify authorization on every stream so revocation takes effect immediately.
        if !store.is_authorized(&peer_id) {
            conn.close(UNAUTHORIZED_CLOSE_CODE.into(), UNAUTHORIZED_CLOSE_REASON);
            break;
        }
        let _ = store.touch_peer(&peer_id);

        let Ok(permit) = Arc::clone(&concurrency).try_acquire_owned() else {
            let busy = RpcResponse::Error {
                code: "SERVICE_UNAVAILABLE".to_string(),
                message: "too many concurrent P2P requests".to_string(),
            };
            let _ = write_frame_with_limit_async(&mut send, &busy, MAX_RESPONSE_FRAME_BYTES).await;
            let _ = send.finish();
            continue;
        };

        let task_state = {
            let guard = app_state.read().expect("app state lock poisoned");
            guard.clone()
        };
        let task_store = Arc::clone(&store);
        let task_peer_id = peer_id.clone();

        tokio::spawn(async move {
            let _permit = permit;
            let response =
                match read_frame_with_limit_async::<_, RpcRequest>(&mut recv, MAX_REQUEST_FRAME_BYTES)
                    .await
                {
                    Ok(request) => {
                        dispatch_authorized_request(request, &task_peer_id, &task_state, &task_store)
                            .await
                    }
                    Err(ProtocolError::FrameTooLarge { size, max }) => RpcResponse::Error {
                        code: "PAYLOAD_TOO_LARGE".to_string(),
                        message: format!("request frame size {size} exceeds limit {max}"),
                    },
                    Err(err) => RpcResponse::Error {
                        code: "INVALID_REQUEST".to_string(),
                        message: err.to_string(),
                    },
                };

            let _ =
                write_frame_with_limit_async(&mut send, &response, MAX_RESPONSE_FRAME_BYTES).await;
            let _ = send.finish();
        });
    }
}

async fn dispatch_authorized_request(
    request: RpcRequest,
    peer_id: &str,
    state: &AppState,
    store: &P2pStore,
) -> RpcResponse {
    match request {
        RpcRequest::Ping { .. } => {
            let server_time_ms = u64::try_from((state.now_fn)().timestamp_millis()).unwrap_or(0);
            RpcResponse::Pong {
                protocol_version: PROTOCOL_VERSION.to_string(),
                server_time_ms,
            }
        }
        RpcRequest::Pair {
            pair_token,
            device_name,
        } => match store.consume_pair_token(&pair_token, peer_id, &device_name) {
            Ok(Some(peer)) => RpcResponse::Paired {
                node_id: store.node_id_string(),
                peer_id: peer.peer_id,
                device_name: peer.device_name,
            },
            Ok(None) => RpcResponse::Error {
                code: "UNAUTHORIZED".to_string(),
                message: "invalid or expired pair token".to_string(),
            },
            Err(err) => RpcResponse::Error {
                code: "INTERNAL_ERROR".to_string(),
                message: format!("failed to persist pairing state: {err}"),
            },
        },
        RpcRequest::Health => {
            let payload = service::build_health_response(state);
            serialize_json_response(&payload)
        }
        RpcRequest::Overview => match service::collect_overview_response(state).await {
            Ok(payload) => serialize_json_response(&payload),
            Err(detail) => RpcResponse::Error {
                code: "internal_error".to_string(),
                message: detail,
            },
        },
        RpcRequest::ProjectDetail { slug } => {
            let projects = Arc::clone(&state.projects);
            match tokio::task::spawn_blocking(move || projects.get_detail(&slug)).await {
                Ok(Ok(detail)) => serialize_json_response(&detail),
                Ok(Err(err)) => RpcResponse::Error {
                    code: err.error_code().to_string(),
                    message: err.detail().to_string(),
                },
                Err(join_err) => RpcResponse::Error {
                    code: "internal_error".to_string(),
                    message: format!("Collector task failed: {join_err}"),
                },
            }
        }
        RpcRequest::Stats { range } => {
            let range_str = range.unwrap_or_else(|| "all".to_string());
            let stats = Arc::clone(&state.stats);
            match tokio::task::spawn_blocking(move || stats.collect_stats(&range_str)).await {
                Ok(Ok(resp)) => serialize_json_response(&resp),
                Ok(Err(StatsError::InvalidRange)) => RpcResponse::Error {
                    code: "invalid_range".to_string(),
                    message: StatsError::InvalidRange.to_string(),
                },
                Err(join_err) => RpcResponse::Error {
                    code: "internal_error".to_string(),
                    message: format!("Stats collector task failed: {join_err}"),
                },
            }
        }
        RpcRequest::StartProject { slug } => {
            let projects = Arc::clone(&state.projects);
            match tokio::task::spawn_blocking(move || projects.execute_start(&slug)).await {
                Ok(Ok(resp)) => {
                    state.invalidate_overview_cache();
                    serialize_json_response(&resp)
                }
                Ok(Err(err)) => RpcResponse::Error {
                    code: err.error_code().to_string(),
                    message: err.detail().to_string(),
                },
                Err(join_err) => RpcResponse::Error {
                    code: "internal_error".to_string(),
                    message: format!("Start action task failed: {join_err}"),
                },
            }
        }
        RpcRequest::StopProject {
            slug,
            mode,
            confirm_slug,
        } => {
            let projects = Arc::clone(&state.projects);
            match tokio::task::spawn_blocking(move || {
                projects.execute_stop(&slug, &mode, confirm_slug.as_deref())
            })
            .await
            {
                Ok(Ok(resp)) => {
                    state.invalidate_overview_cache();
                    serialize_json_response(&resp)
                }
                Ok(Err(err)) => RpcResponse::Error {
                    code: err.error_code().to_string(),
                    message: err.detail().to_string(),
                },
                Err(join_err) => RpcResponse::Error {
                    code: "internal_error".to_string(),
                    message: format!("Stop action task failed: {join_err}"),
                },
            }
        }
    }
}

fn serialize_json_response<T: Serialize>(value: &T) -> RpcResponse {
    match serde_json::to_string(value) {
        Ok(body) => RpcResponse::Json { body },
        Err(err) => RpcResponse::Error {
            code: "internal_error".to_string(),
            message: format!("failed to serialize response JSON: {err}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use serde_json::Value as JsonValue;
    use tempfile::TempDir;
    use vergil_protocol::write_frame_async;

    use crate::config::VergilConfig;
    use crate::p2p::store::{DEFAULT_PAIR_TOKEN_TTL_SECS, P2P_STATE_FILENAME};

    fn test_app_state() -> (TempDir, AppState, Arc<P2pStore>) {
        let tmp = TempDir::new().expect("tempdir");
        let mut cfg = VergilConfig {
            watch_roots: vec![tmp.path().join("projects")],
            config_path: Some(tmp.path().join("config.yaml")),
            ..VergilConfig::default()
        };
        cfg.modules.agy_usage = false;
        cfg.modules.deepseek_balance = false;
        cfg.modules.antigravity_stats = false;
        cfg.security.allow_remote_stop = true;

        let state = AppState::from_config(cfg);
        let store = Arc::new(
            P2pStore::load_or_create(tmp.path().join(P2P_STATE_FILENAME))
                .expect("create p2p store"),
        );
        (tmp, state, store)
    }

    async fn bind_client_endpoint(secret_key: SecretKey) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .expect("bind client endpoint")
    }

    fn random_secret_key() -> SecretKey {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).expect("random secret key");
        SecretKey::from_bytes(&bytes)
    }

    async fn rpc_call_once(
        client_endpoint: &Endpoint,
        server_addr: EndpointAddr,
        request: &RpcRequest,
    ) -> Result<RpcResponse, String> {
        let conn = client_endpoint
            .connect(server_addr, VERGIL_ALPN)
            .await
            .map_err(|e| format!("connect failed: {e}"))?;

        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("open_bi failed: {e}"))?;

        write_frame_async(&mut send, request)
            .await
            .map_err(|e| format!("write failed: {e}"))?;
        send.finish().map_err(|e| format!("finish failed: {e}"))?;

        let response = read_frame_with_limit_async::<_, RpcResponse>(
            &mut recv,
            MAX_RESPONSE_FRAME_BYTES,
        )
        .await
        .map_err(|e| format!("read failed: {e}"))?;

        conn.close(0u32.into(), b"done");
        Ok(response)
    }

    #[tokio::test]
    async fn unauthorized_client_is_rejected_immediately_for_health_and_overview() {
        let (_tmp, state, store) = test_app_state();
        let server = P2pServer::start_local(state, store)
            .await
            .expect("start local P2P server");
        let server_addr = server.endpoint_addr();

        let rogue_client = bind_client_endpoint(random_secret_key()).await;

        for req in [RpcRequest::Health, RpcRequest::Overview] {
            let conn = rogue_client
                .connect(server_addr.clone(), VERGIL_ALPN)
                .await
                .expect("QUIC handshake completes before app auth check");

            // Server must immediately close with UNAUTHORIZED before accepting any stream.
            let close_err = tokio::time::timeout(Duration::from_secs(3), conn.closed())
                .await
                .expect("connection must close quickly");
            let err_text = close_err.to_string();
            assert!(
                err_text.contains("UNAUTHORIZED") || err_text.contains("401"),
                "expected UNAUTHORIZED close error for {req:?}, got: {err_text}"
            );
        }

        // Even while a pairing token IS active, an unauthorized client sending Overview/Health
        // (non-Pair) must be rejected immediately.
        let _token = server
            .store()
            .issue_pair_token(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .expect("issue token");
        let res = rpc_call_once(&rogue_client, server_addr.clone(), &RpcRequest::Overview).await;
        assert!(
            res.is_err(),
            "unauthorized Overview during active pairing window must fail, got {res:?}"
        );

        rogue_client.close().await;
        server.shutdown().await;
    }

    #[tokio::test]
    async fn full_pairing_single_use_rpc_and_revocation_flow() {
        let (_tmp, state, store) = test_app_state();
        let server = P2pServer::start_local(state, Arc::clone(&store))
            .await
            .expect("start local P2P server");
        let server_addr = server.endpoint_addr();

        // 1. Generate pairing QR payload and verify its JSON contract.
        let qr_json = server
            .pairing_qr_payload_json(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .expect("generate pairing qr json");
        let qr_val: JsonValue = serde_json::from_str(&qr_json).expect("valid qr json");
        assert_eq!(qr_val["v"], 2);
        assert_eq!(qr_val["app"], "vergil");
        assert_eq!(qr_val["mode"], "p2p");
        assert_eq!(qr_val["node_id"], server.node_id().to_string());
        assert!(qr_val["direct_addrs"].is_array());
        let pair_token = qr_val["pair_token"]
            .as_str()
            .expect("pair_token string")
            .to_string();
        assert_eq!(pair_token.len(), 64);

        // 2. Pair a persistent client identity using the valid single-use token.
        let client_secret = random_secret_key();
        let client_peer_id = client_secret.public().to_string();
        let client_endpoint = bind_client_endpoint(client_secret.clone()).await;

        let pair_resp = rpc_call_once(
            &client_endpoint,
            server_addr.clone(),
            &RpcRequest::Pair {
                pair_token: pair_token.clone(),
                device_name: "Pixel Test Device".to_string(),
            },
        )
        .await
        .expect("pair RPC should succeed");

        assert_eq!(
            pair_resp,
            RpcResponse::Paired {
                node_id: server.node_id().to_string(),
                peer_id: client_peer_id.clone(),
                device_name: "Pixel Test Device".to_string(),
            }
        );
        assert!(store.is_authorized(&client_peer_id));

        // 3. Reusing the exact same token from a second unauthorized client must fail (single-use).
        let second_client = bind_client_endpoint(random_secret_key()).await;
        let replay_res = rpc_call_once(
            &second_client,
            server_addr.clone(),
            &RpcRequest::Pair {
                pair_token: pair_token.clone(),
                device_name: "Second Device".to_string(),
            },
        )
        .await;
        assert!(
            replay_res.is_err(),
            "replayed pair token from unauthorized client must be rejected: {replay_res:?}"
        );
        second_client.close().await;

        // 4. Reconnect with the paired SecretKey and call Ping, Health, Overview, Stats.
        let authed_client = bind_client_endpoint(client_secret.clone()).await;

        let ping_resp = rpc_call_once(
            &authed_client,
            server_addr.clone(),
            &RpcRequest::Ping {
                client_time_ms: 1_700_000_000_000,
            },
        )
        .await
        .expect("ping must succeed");
        assert!(matches!(
            ping_resp,
            RpcResponse::Pong {
                ref protocol_version,
                ..
            } if protocol_version == PROTOCOL_VERSION
        ));

        let health_resp =
            rpc_call_once(&authed_client, server_addr.clone(), &RpcRequest::Health)
                .await
                .expect("health must succeed");
        let RpcResponse::Json { body: health_body } = health_resp else {
            panic!("expected RpcResponse::Json for Health, got {health_resp:?}");
        };
        let health_json: JsonValue =
            serde_json::from_str(&health_body).expect("valid health JSON");
        assert_eq!(health_json["ok"], JsonValue::Bool(true));
        assert_eq!(
            health_json["version"],
            JsonValue::String(env!("CARGO_PKG_VERSION").to_string())
        );
        assert_eq!(health_json["allow_remote_stop"], JsonValue::Bool(true));

        let overview_resp =
            rpc_call_once(&authed_client, server_addr.clone(), &RpcRequest::Overview)
                .await
                .expect("overview must succeed");
        let RpcResponse::Json {
            body: overview_body,
        } = overview_resp
        else {
            panic!("expected RpcResponse::Json for Overview, got {overview_resp:?}");
        };
        let overview_json: JsonValue =
            serde_json::from_str(&overview_body).expect("valid overview JSON");
        assert!(overview_json["generated_at"].is_string());
        assert!(overview_json["quotas"].is_array());
        assert!(overview_json["projects"].is_array());

        let stats_resp = rpc_call_once(
            &authed_client,
            server_addr.clone(),
            &RpcRequest::Stats {
                range: Some("7d".to_string()),
            },
        )
        .await
        .expect("stats must succeed");
        assert!(matches!(stats_resp, RpcResponse::Json { .. }));

        // 5. Revoke peer -> immediate rejection on next connection.
        assert!(store.revoke_peer(&client_peer_id).expect("revoke peer"));
        assert!(!store.is_authorized(&client_peer_id));

        let post_revoke_conn = authed_client
            .connect(server_addr.clone(), VERGIL_ALPN)
            .await
            .expect("connect post-revoke");
        let close_err = tokio::time::timeout(Duration::from_secs(3), post_revoke_conn.closed())
            .await
            .expect("revoked peer connection must close immediately");
        let err_text = close_err.to_string();
        assert!(
            err_text.contains("UNAUTHORIZED") || err_text.contains("401"),
            "expected UNAUTHORIZED after revocation, got: {err_text}"
        );

        client_endpoint.close().await;
        authed_client.close().await;
        server.shutdown().await;
    }

    #[tokio::test]
    async fn p2p_manager_lifecycle_starts_exports_qr_and_stops_cleanly() {
        let (_tmp, state, store) = test_app_state();
        let manager = P2pManager::new();

        let initial = manager.status().await;
        assert!(!initial.running);
        assert!(manager
            .pairing_qr_payload_json(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .await
            .is_err());

        let snap = manager.start_local_with_state(state, store).await;
        assert!(snap.running);
        assert!(snap.node_id.is_some());
        assert!(snap.server_error.is_none());

        let qr = manager
            .pairing_qr_payload(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .await
            .expect("qr payload while running");
        assert_eq!(qr.v, 2);
        assert_eq!(qr.app, "vergil");
        assert_eq!(qr.mode, "p2p");
        assert_eq!(Some(qr.node_id), snap.node_id);

        manager.shutdown().await;
        let stopped = manager.status().await;
        assert!(!stopped.running);
        assert!(stopped.node_id.is_none());
    }

    #[tokio::test]
    async fn wrong_pair_token_is_rejected_and_does_not_authorize() {
        let (_tmp, state, store) = test_app_state();
        let server = P2pServer::start_local(state, Arc::clone(&store))
            .await
            .expect("start local P2P server");
        let server_addr = server.endpoint_addr();

        let real_token = store
            .issue_pair_token(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .expect("issue real token");

        let attacker_secret = random_secret_key();
        let attacker_id = attacker_secret.public().to_string();
        let attacker = bind_client_endpoint(attacker_secret).await;

        let wrong_resp = rpc_call_once(
            &attacker,
            server_addr.clone(),
            &RpcRequest::Pair {
                pair_token: "0".repeat(64),
                device_name: "Untrusted Device".to_string(),
            },
        )
        .await;
        match wrong_resp {
            Ok(RpcResponse::Error { code, .. }) => assert_eq!(code, "UNAUTHORIZED"),
            Err(_) => {} // Connection closed as UNAUTHORIZED before read completed
            other => panic!("expected UNAUTHORIZED error or close, got {other:?}"),
        }
        assert!(!store.is_authorized(&attacker_id));

        // Legitimate client can still pair with the real token.
        let legit_secret = random_secret_key();
        let legit_id = legit_secret.public().to_string();
        let legit = bind_client_endpoint(legit_secret).await;
        let ok_resp = rpc_call_once(
            &legit,
            server_addr,
            &RpcRequest::Pair {
                pair_token: real_token,
                device_name: "Trusted Device".to_string(),
            },
        )
        .await
        .expect("legitimate pair must succeed");
        assert!(matches!(
            ok_resp,
            RpcResponse::Paired { ref peer_id, .. } if peer_id == &legit_id
        ));
        assert!(store.is_authorized(&legit_id));

        attacker.close().await;
        legit.close().await;
        server.shutdown().await;
    }

    #[tokio::test]
    async fn authorized_endpoint_errors_and_live_connection_revocation() {
        let (_tmp, state, store) = test_app_state();
        let server = P2pServer::start_local(state, Arc::clone(&store))
            .await
            .expect("start local P2P server");
        let server_addr = server.endpoint_addr();

        let token = store
            .issue_pair_token(DEFAULT_PAIR_TOKEN_TTL_SECS)
            .expect("issue token");
        let client_secret = random_secret_key();
        let client_id = client_secret.public().to_string();
        let client = bind_client_endpoint(client_secret).await;

        let paired = rpc_call_once(
            &client,
            server_addr.clone(),
            &RpcRequest::Pair {
                pair_token: token,
                device_name: "Persistent Client".to_string(),
            },
        )
        .await
        .expect("pair");
        assert!(matches!(paired, RpcResponse::Paired { .. }));

        // Open a single persistent QUIC connection and run multiple RPC endpoints on it.
        let conn = client
            .connect(server_addr, VERGIL_ALPN)
            .await
            .expect("connect persistent");

        async fn call_on_conn(conn: &Connection, req: &RpcRequest) -> Result<RpcResponse, String> {
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|e| format!("open_bi failed: {e}"))?;
            write_frame_async(&mut send, req)
                .await
                .map_err(|e| format!("write failed: {e}"))?;
            send.finish().map_err(|e| format!("finish failed: {e}"))?;
            read_frame_with_limit_async::<_, RpcResponse>(&mut recv, MAX_RESPONSE_FRAME_BYTES)
                .await
                .map_err(|e| format!("read failed: {e}"))
        }

        let detail_err = call_on_conn(
            &conn,
            &RpcRequest::ProjectDetail {
                slug: "nonexistent-project".to_string(),
            },
        )
        .await
        .expect("project detail response");
        assert!(matches!(detail_err, RpcResponse::Error { .. }));

        let start_err = call_on_conn(
            &conn,
            &RpcRequest::StartProject {
                slug: "nonexistent-project".to_string(),
            },
        )
        .await
        .expect("start project response");
        assert!(matches!(start_err, RpcResponse::Error { .. }));

        let stop_err = call_on_conn(
            &conn,
            &RpcRequest::StopProject {
                slug: "nonexistent-project".to_string(),
                mode: "graceful".to_string(),
                confirm_slug: None,
            },
        )
        .await
        .expect("stop project response");
        assert!(matches!(stop_err, RpcResponse::Error { .. }));

        let stats_err = call_on_conn(
            &conn,
            &RpcRequest::Stats {
                range: Some("bogus-range".to_string()),
            },
        )
        .await
        .expect("stats invalid range response");
        assert!(matches!(
            stats_err,
            RpcResponse::Error { ref code, .. } if code == "invalid_range"
        ));

        // Revoke peer while connection is still open -> next stream must be rejected immediately.
        assert!(store.revoke_peer(&client_id).expect("revoke"));
        let after_revoke = call_on_conn(&conn, &RpcRequest::Health).await;
        assert!(
            after_revoke.is_err(),
            "revoked peer must fail on existing connection, got {after_revoke:?}"
        );

        client.close().await;
        server.shutdown().await;
    }
}
