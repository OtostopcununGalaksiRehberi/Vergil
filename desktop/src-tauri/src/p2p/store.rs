//! Persistent Ed25519 identity, authorized peer registry, and single-use pairing token store.
//!
//! Stores the node's long-lived 32-byte Ed25519 secret key and `authorized_peers` in
//! `p2p_state.json` inside the Vergil configuration directory using atomic sibling-file writes.
//! Single-use pairing tokens live exclusively in memory and are never written to disk.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::config;

/// File name of the persistent P2P identity and peer authorization store.
pub const P2P_STATE_FILENAME: &str = "p2p_state.json";

/// Default lifetime of a single-use pairing token (2 minutes).
pub const DEFAULT_PAIR_TOKEN_TTL_SECS: u64 = 120;

const STATE_SCHEMA_VERSION: u32 = 1;
const SECRET_KEY_BYTES: usize = 32;
const PAIR_TOKEN_BYTES: usize = 32;
const MAX_DEVICE_NAME_CHARS: usize = 128;
const LAST_SEEN_PERSIST_INTERVAL_MS: u64 = 60_000;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Clock provider returning current Unix epoch milliseconds.
pub type NowMsFn = Arc<dyn Fn() -> u64 + Send + Sync>;

/// An authorized remote peer persisted in `p2p_state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizedPeer {
    pub peer_id: String,
    pub device_name: String,
    pub paired_at_unix_ms: u64,
    pub last_seen_unix_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedP2pState {
    version: u32,
    secret_key_hex: String,
    #[serde(default)]
    authorized_peers: Vec<AuthorizedPeer>,
}

#[derive(Debug, Clone)]
struct ActivePairToken {
    token: String,
    expires_at_unix_ms: u64,
}

struct P2pStoreInner {
    secret_key_bytes: [u8; SECRET_KEY_BYTES],
    authorized_peers: Vec<AuthorizedPeer>,
    active_pair_token: Option<ActivePairToken>,
    last_persisted_seen: std::collections::HashMap<String, u64>,
}

/// Errors returned by [`P2pStore`] persistence and cryptographic operations.
#[derive(Debug, Error)]
pub enum P2pStoreError {
    #[error("I/O error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON error for {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid P2P state: {0}")]
    InvalidState(String),
    #[error("failed to generate cryptographic random bytes: {0}")]
    Random(String),
}

/// Thread-safe persistent store for Vergil Desktop's Ed25519 identity, authorized peer list,
/// and ephemeral single-use pairing tokens.
pub struct P2pStore {
    path: PathBuf,
    now_ms_fn: NowMsFn,
    inner: Mutex<P2pStoreInner>,
}

impl P2pStore {
    /// Resolve `p2p_state.json` inside the directory containing `config_path`
    /// (or `~/.vergil/p2p_state.json` when no config path is provided).
    pub fn state_path_for_config(config_path: Option<&Path>) -> Result<PathBuf, P2pStoreError> {
        if let Some(cfg_path) = config_path {
            let expanded = config::expand_path(cfg_path.to_string_lossy());
            if let Some(parent) = expanded.parent() {
                if !parent.as_os_str().is_empty() {
                    return Ok(parent.join(P2P_STATE_FILENAME));
                }
            }
        }

        let default_cfg = config::default_user_config_path(true)
            .map_err(|err| P2pStoreError::InvalidState(err.to_string()))?;
        let dir = default_cfg
            .parent()
            .ok_or_else(|| P2pStoreError::InvalidState("missing config parent dir".to_string()))?;
        Ok(dir.join(P2P_STATE_FILENAME))
    }

    /// Load an existing `p2p_state.json` or initialize a new persistent Ed25519 identity on disk.
    pub fn load_or_create(path: impl Into<PathBuf>) -> Result<Self, P2pStoreError> {
        Self::load_or_create_with_clock(path, Arc::new(system_now_unix_ms))
    }

    /// Load or create a store with an injectable clock (for deterministic TTL testing).
    pub fn load_or_create_with_clock(
        path: impl Into<PathBuf>,
        now_ms_fn: NowMsFn,
    ) -> Result<Self, P2pStoreError> {
        let path = path.into();
        if path.is_file() {
            let raw = fs::read_to_string(&path).map_err(|source| P2pStoreError::Io {
                path: path.clone(),
                source,
            })?;
            let persisted: PersistedP2pState =
                serde_json::from_str(&raw).map_err(|source| P2pStoreError::Json {
                    path: path.clone(),
                    source,
                })?;

            let secret_key_bytes = decode_hex_32(&persisted.secret_key_hex)?;
            let last_persisted_seen = persisted
                .authorized_peers
                .iter()
                .map(|p| (p.peer_id.clone(), p.last_seen_unix_ms))
                .collect();

            return Ok(Self {
                path,
                now_ms_fn,
                inner: Mutex::new(P2pStoreInner {
                    secret_key_bytes,
                    authorized_peers: persisted.authorized_peers,
                    active_pair_token: None,
                    last_persisted_seen,
                }),
            });
        }

        let secret_key_bytes = random_bytes_32()?;
        let persisted = PersistedP2pState {
            version: STATE_SCHEMA_VERSION,
            secret_key_hex: encode_hex(&secret_key_bytes),
            authorized_peers: Vec::new(),
        };
        atomic_write_json(&path, &persisted)?;

        Ok(Self {
            path,
            now_ms_fn,
            inner: Mutex::new(P2pStoreInner {
                secret_key_bytes,
                authorized_peers: Vec::new(),
                active_pair_token: None,
                last_persisted_seen: std::collections::HashMap::new(),
            }),
        })
    }

    /// Path to the backing `p2p_state.json` file.
    pub fn state_path(&self) -> &Path {
        &self.path
    }

    /// Return this node's persistent Ed25519 [`SecretKey`].
    pub fn secret_key(&self) -> SecretKey {
        let guard = self.inner.lock().expect("p2p store mutex poisoned");
        SecretKey::from_bytes(&guard.secret_key_bytes)
    }

    /// Return this node's public [`EndpointId`].
    pub fn node_id(&self) -> EndpointId {
        self.secret_key().public()
    }

    /// Return this node's public [`EndpointId`] as a canonical string.
    pub fn node_id_string(&self) -> String {
        self.node_id().to_string()
    }

    /// Issue a fresh single-use 32-byte random hex pairing token valid for `ttl_secs` seconds.
    ///
    /// Replaces any previously active pairing token in memory.
    pub fn issue_pair_token(&self, ttl_secs: u64) -> Result<String, P2pStoreError> {
        let raw_bytes = random_bytes_32()?;
        let token = encode_hex(&raw_bytes);
        let now_ms = (self.now_ms_fn)();
        let expires_at_unix_ms = now_ms.saturating_add(ttl_secs.saturating_mul(1_000));

        let mut guard = self.inner.lock().expect("p2p store mutex poisoned");
        guard.active_pair_token = Some(ActivePairToken {
            token: token.clone(),
            expires_at_unix_ms,
        });
        Ok(token)
    }

    /// Issue a single-use pairing token using [`DEFAULT_PAIR_TOKEN_TTL_SECS`] (120 seconds).
    pub fn issue_default_pair_token(&self) -> Result<String, P2pStoreError> {
        self.issue_pair_token(DEFAULT_PAIR_TOKEN_TTL_SECS)
    }

    /// Return `true` if there is currently an active, non-expired pairing token.
    pub fn has_active_pair_token(&self) -> bool {
        let now_ms = (self.now_ms_fn)();
        let mut guard = self.inner.lock().expect("p2p store mutex poisoned");
        match guard.active_pair_token.as_ref() {
            Some(active) if now_ms < active.expires_at_unix_ms => true,
            Some(_) => {
                guard.active_pair_token = None;
                false
            }
            None => false,
        }
    }

    /// Constant-time validate and consume the active pairing token.
    ///
    /// If the token matches and has not expired:
    /// - The token is destroyed immediately (strictly single-use).
    /// - `peer_id` is added to (or updated in) `authorized_peers` and persisted atomically.
    /// - Returns `Ok(Some(AuthorizedPeer))`.
    ///
    /// Otherwise returns `Ok(None)` without authorizing the peer.
    pub fn consume_pair_token(
        &self,
        candidate_token: &str,
        peer_id: &str,
        device_name: &str,
    ) -> Result<Option<AuthorizedPeer>, P2pStoreError> {
        let trimmed_peer = peer_id.trim();
        if trimmed_peer.is_empty() {
            return Ok(None);
        }

        let now_ms = (self.now_ms_fn)();
        let mut guard = self.inner.lock().expect("p2p store mutex poisoned");

        let matches = match guard.active_pair_token.as_ref() {
            Some(active) => {
                if now_ms >= active.expires_at_unix_ms {
                    guard.active_pair_token = None;
                    return Ok(None);
                }
                constant_time_token_eq(&active.token, candidate_token)
            }
            None => return Ok(None),
        };

        if !matches {
            return Ok(None);
        }

        let clean_name = sanitize_device_name(device_name);
        let mut next_peers = guard.authorized_peers.clone();
        let peer_record = if let Some(existing) =
            next_peers.iter_mut().find(|p| p.peer_id == trimmed_peer)
        {
            existing.device_name = clean_name;
            existing.last_seen_unix_ms = now_ms;
            existing.clone()
        } else {
            let record = AuthorizedPeer {
                peer_id: trimmed_peer.to_string(),
                device_name: clean_name,
                paired_at_unix_ms: now_ms,
                last_seen_unix_ms: now_ms,
            };
            next_peers.push(record.clone());
            record
        };

        let persisted = PersistedP2pState {
            version: STATE_SCHEMA_VERSION,
            secret_key_hex: encode_hex(&guard.secret_key_bytes),
            authorized_peers: next_peers.clone(),
        };
        atomic_write_json(&self.path, &persisted)?;

        // Destroy the single-use token only after durable persistence succeeds.
        guard.active_pair_token = None;
        guard.authorized_peers = next_peers;
        guard
            .last_persisted_seen
            .insert(trimmed_peer.to_string(), now_ms);

        Ok(Some(peer_record))
    }

    /// Return `true` if `peer_id` is in the `authorized_peers` registry.
    pub fn is_authorized(&self, peer_id: &str) -> bool {
        let guard = self.inner.lock().expect("p2p store mutex poisoned");
        guard
            .authorized_peers
            .iter()
            .any(|peer| peer.peer_id == peer_id)
    }

    /// Record recent activity for an authorized peer, updating `last_seen_unix_ms`.
    pub fn touch_peer(&self, peer_id: &str) -> Result<bool, P2pStoreError> {
        let now_ms = (self.now_ms_fn)();
        let mut guard = self.inner.lock().expect("p2p store mutex poisoned");
        let Some(peer) = guard
            .authorized_peers
            .iter_mut()
            .find(|p| p.peer_id == peer_id)
        else {
            return Ok(false);
        };
        peer.last_seen_unix_ms = now_ms;

        let last_persisted = guard.last_persisted_seen.get(peer_id).copied().unwrap_or(0);
        if now_ms.saturating_sub(last_persisted) >= LAST_SEEN_PERSIST_INTERVAL_MS {
            let persisted = PersistedP2pState {
                version: STATE_SCHEMA_VERSION,
                secret_key_hex: encode_hex(&guard.secret_key_bytes),
                authorized_peers: guard.authorized_peers.clone(),
            };
            atomic_write_json(&self.path, &persisted)?;
            guard.last_persisted_seen.insert(peer_id.to_string(), now_ms);
        }

        Ok(true)
    }

    /// Return a snapshot of all authorized peers.
    pub fn authorized_peers(&self) -> Vec<AuthorizedPeer> {
        let guard = self.inner.lock().expect("p2p store mutex poisoned");
        guard.authorized_peers.clone()
    }

    /// Revoke an authorized peer by `peer_id` and persist the change atomically.
    ///
    /// Returns `Ok(true)` if the peer was present and removed, or `Ok(false)` if not found.
    pub fn revoke_peer(&self, peer_id: &str) -> Result<bool, P2pStoreError> {
        let mut guard = self.inner.lock().expect("p2p store mutex poisoned");
        let original_len = guard.authorized_peers.len();
        let next_peers: Vec<AuthorizedPeer> = guard
            .authorized_peers
            .iter()
            .filter(|p| p.peer_id != peer_id)
            .cloned()
            .collect();

        if next_peers.len() == original_len {
            return Ok(false);
        }

        let persisted = PersistedP2pState {
            version: STATE_SCHEMA_VERSION,
            secret_key_hex: encode_hex(&guard.secret_key_bytes),
            authorized_peers: next_peers.clone(),
        };
        atomic_write_json(&self.path, &persisted)?;

        guard.authorized_peers = next_peers;
        guard.last_persisted_seen.remove(peer_id);
        Ok(true)
    }
}

fn system_now_unix_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

fn constant_time_token_eq(expected: &str, candidate: &str) -> bool {
    let expected_bytes = expected.as_bytes();
    let candidate_bytes = candidate.as_bytes();
    if expected_bytes.len() != candidate_bytes.len() {
        // Still run a fixed-length comparison against expected to keep timing uniform.
        let _ = expected_bytes.ct_eq(expected_bytes);
        return false;
    }
    bool::from(expected_bytes.ct_eq(candidate_bytes))
}

fn sanitize_device_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_DEVICE_NAME_CHARS)
        .collect();
    if cleaned.is_empty() {
        "Unnamed Device".to_string()
    } else {
        cleaned
    }
}

fn random_bytes_32() -> Result<[u8; PAIR_TOKEN_BYTES], P2pStoreError> {
    let mut buf = [0u8; PAIR_TOKEN_BYTES];
    getrandom::getrandom(&mut buf).map_err(|err| P2pStoreError::Random(err.to_string()))?;
    Ok(buf)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_32(hex: &str) -> Result<[u8; SECRET_KEY_BYTES], P2pStoreError> {
    let trimmed = hex.trim();
    if trimmed.len() != SECRET_KEY_BYTES * 2 {
        return Err(P2pStoreError::InvalidState(format!(
            "secret_key_hex must be {} hex characters, got {}",
            SECRET_KEY_BYTES * 2,
            trimmed.len()
        )));
    }
    let bytes = trimmed.as_bytes();
    let mut out = [0u8; SECRET_KEY_BYTES];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (idx, chunk) in pairs.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[idx] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, P2pStoreError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(P2pStoreError::InvalidState(
            "secret_key_hex contains non-hex characters".to_string(),
        )),
    }
}

fn atomic_write_json<T: Serialize>(target: &Path, value: &T) -> Result<(), P2pStoreError> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| P2pStoreError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
    }

    let payload = serde_json::to_vec_pretty(value).map_err(|source| P2pStoreError::Json {
        path: target.to_path_buf(),
        source,
    })?;

    let file_name = target
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| P2P_STATE_FILENAME.to_string());
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!("{file_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(P2pStoreError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(P2pStoreError::Io {
            path: target.to_path_buf(),
            source,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn identity_persists_across_reloads() {
        let tmp = TempDir::new().expect("tempdir");
        let state_path = tmp.path().join(P2P_STATE_FILENAME);

        let store1 = P2pStore::load_or_create(&state_path).expect("create store");
        let node_id_1 = store1.node_id_string();
        assert!(state_path.is_file());

        let store2 = P2pStore::load_or_create(&state_path).expect("reload store");
        assert_eq!(store2.node_id_string(), node_id_1);
    }

    #[test]
    fn pair_token_is_single_use_and_respects_ttl() {
        let tmp = TempDir::new().expect("tempdir");
        let state_path = tmp.path().join(P2P_STATE_FILENAME);
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let clock_ref = Arc::clone(&clock);
        let store = P2pStore::load_or_create_with_clock(
            &state_path,
            Arc::new(move || clock_ref.load(Ordering::Relaxed)),
        )
        .expect("create store");

        assert!(!store.has_active_pair_token());
        let token = store.issue_pair_token(120).expect("issue token");
        assert_eq!(token.len(), 64);
        assert!(store.has_active_pair_token());

        // Wrong token must not authorize or consume the active token.
        let wrong = store
            .consume_pair_token(&"0".repeat(64), "peer-a", "Test Phone")
            .expect("consume wrong");
        assert!(wrong.is_none());
        assert!(!store.is_authorized("peer-a"));
        assert!(store.has_active_pair_token());

        // Correct token authorizes and immediately destroys itself.
        let paired = store
            .consume_pair_token(&token, "peer-a", "Test Phone")
            .expect("consume right")
            .expect("peer should be paired");
        assert_eq!(paired.peer_id, "peer-a");
        assert_eq!(paired.device_name, "Test Phone");
        assert_eq!(paired.paired_at_unix_ms, 1_000_000);
        assert!(store.is_authorized("peer-a"));
        assert!(!store.has_active_pair_token());

        // Replay of the exact same token must fail.
        let replay = store
            .consume_pair_token(&token, "peer-b", "Replay Device")
            .expect("replay consume");
        assert!(replay.is_none());
        assert!(!store.is_authorized("peer-b"));

        // Expiration check: issue token with 120s TTL, advance 120s -> rejected.
        let expiring = store.issue_pair_token(120).expect("issue expiring");
        clock.store(1_000_000 + 120_000, Ordering::Relaxed);
        assert!(!store.has_active_pair_token());
        let expired = store
            .consume_pair_token(&expiring, "peer-c", "Late Device")
            .expect("consume expired");
        assert!(expired.is_none());
        assert!(!store.is_authorized("peer-c"));

        // Verify persistence and revocation across reload.
        let reloaded = P2pStore::load_or_create(&state_path).expect("reload");
        assert!(reloaded.is_authorized("peer-a"));
        assert!(reloaded.revoke_peer("peer-a").expect("revoke"));
        assert!(!reloaded.is_authorized("peer-a"));

        let reloaded_after_revoke = P2pStore::load_or_create(&state_path).expect("reload 2");
        assert!(!reloaded_after_revoke.is_authorized("peer-a"));
    }
}
