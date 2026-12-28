use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use vergil_protocol::{
    read_frame_with_limit_async, write_frame_async, RpcRequest, RpcResponse,
    MAX_RESPONSE_FRAME_BYTES, VERGIL_ALPN,
};

uniffi::setup_scaffolding!();

/// Maximum grace window given to `iroh::Endpoint::close()` so shutdown stays bounded.
const ENDPOINT_CLOSE_GRACE: Duration = Duration::from_millis(250);

/// Maximum grace window given to Tokio runtime teardown after an operation completes or times out.
const RUNTIME_SHUTDOWN_GRACE: Duration = Duration::from_millis(100);

/// Fallback device name used if a caller passes a blank value during pairing.
const DEFAULT_DEVICE_NAME: &str = "Android";

/// Response payload returned to mobile callers after a successful P2P Ping/Pong exchange.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PongInfo {
    pub protocol_version: String,
    pub server_time_ms: u64,
    pub rtt_ms: u64,
}

/// Response payload returned to mobile callers after a successful P2P pairing handshake.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairedNodeInfo {
    pub node_id: String,
    pub peer_id: String,
    pub device_name: String,
}

/// Errors surfaced across the UniFFI boundary to Kotlin/Android callers.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum VergilFfiError {
    #[error("invalid endpoint: {0}")]
    InvalidEndpoint(String),
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    #[error("protocol error: {0}")]
    ProtocolError(String),
    #[error("operation timed out")]
    Timeout,
}

struct ParsedTarget {
    addr: EndpointAddr,
    relay_url: Option<RelayUrl>,
}

fn parse_target(
    endpoint_id: &str,
    direct_addrs: &[String],
    relay_url: Option<&str>,
) -> Result<ParsedTarget, VergilFfiError> {
    let parsed_id: EndpointId = endpoint_id.trim().parse().map_err(|err| {
        VergilFfiError::InvalidEndpoint(format!("invalid endpoint_id: {err}"))
    })?;

    let mut parsed_addrs = Vec::with_capacity(direct_addrs.len());
    for raw_addr in direct_addrs {
        let socket_addr: SocketAddr = raw_addr.trim().parse().map_err(|err| {
            VergilFfiError::InvalidEndpoint(format!("invalid direct_addr '{raw_addr}': {err}"))
        })?;
        parsed_addrs.push(socket_addr);
    }

    let parsed_relay = match relay_url {
        Some(raw_relay) => {
            let trimmed = raw_relay.trim();
            if trimmed.is_empty() {
                None
            } else {
                let url: RelayUrl = trimmed.parse().map_err(|err| {
                    VergilFfiError::InvalidEndpoint(format!(
                        "invalid relay_url '{raw_relay}': {err}"
                    ))
                })?;
                Some(url)
            }
        }
        None => None,
    };

    if parsed_addrs.is_empty() && parsed_relay.is_none() {
        return Err(VergilFfiError::InvalidEndpoint(
            "at least one direct_addr or relay_url must be provided".to_string(),
        ));
    }

    let mut addr = EndpointAddr::new(parsed_id);
    for socket_addr in parsed_addrs {
        addr = addr.with_ip_addr(socket_addr);
    }
    if let Some(ref url) = parsed_relay {
        addr = addr.with_relay_url(url.clone());
    }

    Ok(ParsedTarget {
        addr,
        relay_url: parsed_relay,
    })
}

fn parse_secret_key(secret_key_hex: &str) -> Result<SecretKey, VergilFfiError> {
    let trimmed = secret_key_hex.trim();
    let decoded = hex::decode(trimmed).map_err(|err| {
        VergilFfiError::InvalidEndpoint(format!("invalid secret_key_hex: {err}"))
    })?;
    let key_bytes: [u8; 32] = decoded.try_into().map_err(|bytes: Vec<u8>| {
        VergilFfiError::InvalidEndpoint(format!(
            "invalid secret_key_hex length: expected 32 bytes (64 hex chars), got {} bytes",
            bytes.len()
        ))
    })?;
    Ok(SecretKey::from_bytes(&key_bytes))
}

fn now_unix_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

async fn execute_rpc_async(
    secret_key: Option<SecretKey>,
    target: ParsedTarget,
    request: RpcRequest,
    timeout: Duration,
) -> Result<(RpcResponse, u64), VergilFfiError> {
    let relay_mode = match target.relay_url {
        Some(url) => RelayMode::Custom(RelayMap::from(url)),
        None => RelayMode::Disabled,
    };

    let deadline = tokio::time::Instant::now() + timeout;

    let mut builder = Endpoint::builder(presets::Minimal).relay_mode(relay_mode);
    if let Some(key) = secret_key {
        builder = builder.secret_key(key);
    }

    let endpoint = tokio::time::timeout_at(deadline, builder.bind())
        .await
        .map_err(|_| VergilFfiError::Timeout)?
        .map_err(|err| {
            VergilFfiError::ConnectionFailed(format!("failed to bind endpoint: {err}"))
        })?;

    let result = tokio::time::timeout_at(deadline, async {
        let conn = endpoint
            .connect(target.addr, VERGIL_ALPN)
            .await
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        let req_start = Instant::now();
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        write_frame_async(&mut send, &request)
            .await
            .map_err(|err| VergilFfiError::ProtocolError(err.to_string()))?;

        send.finish()
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        let response: RpcResponse =
            read_frame_with_limit_async(&mut recv, MAX_RESPONSE_FRAME_BYTES)
                .await
                .map_err(|err| VergilFfiError::ProtocolError(err.to_string()))?;

        let rtt_ms = u64::try_from(req_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        conn.close(0u32.into(), b"done");

        Ok((response, rtt_ms))
    })
    .await;

    let _ = tokio::time::timeout(ENDPOINT_CLOSE_GRACE, endpoint.close()).await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err(VergilFfiError::Timeout),
    }
}

fn execute_rpc_blocking(
    secret_key: Option<SecretKey>,
    target: ParsedTarget,
    request: RpcRequest,
    timeout_ms: u64,
) -> Result<(RpcResponse, u64), VergilFfiError> {
    if timeout_ms == 0 {
        return Err(VergilFfiError::Timeout);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            VergilFfiError::ConnectionFailed(format!("failed to initialize async runtime: {err}"))
        })?;

    let result = runtime.block_on(execute_rpc_async(
        secret_key,
        target,
        request,
        Duration::from_millis(timeout_ms),
    ));
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_GRACE);
    result
}

fn execute_json_rpc(
    secret_key_hex: &str,
    endpoint_id: &str,
    direct_addrs: &[String],
    relay_url: Option<&str>,
    request: RpcRequest,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    let secret_key = parse_secret_key(secret_key_hex)?;
    let target = parse_target(endpoint_id, direct_addrs, relay_url)?;

    let (response, _) = execute_rpc_blocking(Some(secret_key), target, request, timeout_ms)?;
    match response {
        RpcResponse::Json { body } => Ok(body),
        RpcResponse::Error { code, message } => {
            Err(VergilFfiError::ProtocolError(format!("{code}: {message}")))
        }
        other => Err(VergilFfiError::ProtocolError(format!(
            "unexpected response for rpc: {other:?}"
        ))),
    }
}

/// Generates a new 32-byte random Ed25519 client secret key encoded as a 64-character lowercase hex string.
#[uniffi::export]
pub fn generate_secret_key_hex() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS CSPRNG unavailable for Ed25519 key generation");
    let key = SecretKey::from_bytes(&bytes);
    hex::encode(key.to_bytes())
}

/// Performs a short-lived P2P `Ping` / `Pong` check against a Vergil node over `iroh` QUIC.
///
/// Opens an ephemeral client endpoint on an internal Tokio runtime, dials the target using
/// [`VERGIL_ALPN`], exchanges a single framed `Ping`/`Pong`, closes the endpoint cleanly,
/// and enforces `timeout_ms`.
#[uniffi::export]
pub fn ping_node(
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    timeout_ms: u64,
) -> Result<PongInfo, VergilFfiError> {
    let target = parse_target(&endpoint_id, &direct_addrs, relay_url.as_deref())?;
    let request = RpcRequest::Ping {
        client_time_ms: now_unix_ms(),
    };

    let (response, rtt_ms) = execute_rpc_blocking(None, target, request, timeout_ms)?;
    match response {
        RpcResponse::Pong {
            protocol_version,
            server_time_ms,
        } => Ok(PongInfo {
            protocol_version,
            server_time_ms,
            rtt_ms,
        }),
        RpcResponse::Error { code, message } => {
            Err(VergilFfiError::ProtocolError(format!("{code}: {message}")))
        }
        other => Err(VergilFfiError::ProtocolError(format!(
            "unexpected response for ping: {other:?}"
        ))),
    }
}

/// Executes a one-time pairing handshake (`RpcRequest::Pair`) using the caller's persistent Ed25519 key.
#[uniffi::export]
pub fn pair_node(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    pair_token: String,
    device_name: String,
    timeout_ms: u64,
) -> Result<PairedNodeInfo, VergilFfiError> {
    let secret_key = parse_secret_key(&secret_key_hex)?;
    let target = parse_target(&endpoint_id, &direct_addrs, relay_url.as_deref())?;

    let clean_token = pair_token.trim().to_string();
    if clean_token.is_empty() {
        return Err(VergilFfiError::InvalidEndpoint(
            "pair_token must not be empty".to_string(),
        ));
    }

    let clean_device_name = {
        let trimmed = device_name.trim();
        if trimmed.is_empty() {
            DEFAULT_DEVICE_NAME.to_string()
        } else {
            trimmed.to_string()
        }
    };

    let request = RpcRequest::Pair {
        pair_token: clean_token,
        device_name: clean_device_name,
    };

    let (response, _) = execute_rpc_blocking(Some(secret_key), target, request, timeout_ms)?;
    match response {
        RpcResponse::Paired {
            node_id,
            peer_id,
            device_name,
        } => Ok(PairedNodeInfo {
            node_id,
            peer_id,
            device_name,
        }),
        RpcResponse::Error { code, message } => {
            Err(VergilFfiError::ProtocolError(format!("{code}: {message}")))
        }
        other => Err(VergilFfiError::ProtocolError(format!(
            "unexpected response for pair: {other:?}"
        ))),
    }
}

/// Calls `RpcRequest::Health` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
pub fn rpc_health(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::Health,
        timeout_ms,
    )
}

/// Calls `RpcRequest::Overview` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
pub fn rpc_overview(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::Overview,
        timeout_ms,
    )
}

/// Calls `RpcRequest::ProjectDetail` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
pub fn rpc_project_detail(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    slug: String,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    let clean_slug = slug.trim().to_string();
    if clean_slug.is_empty() {
        return Err(VergilFfiError::InvalidEndpoint(
            "slug must not be empty".to_string(),
        ));
    }

    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::ProjectDetail { slug: clean_slug },
        timeout_ms,
    )
}

/// Calls `RpcRequest::Stats` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
pub fn rpc_stats(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    range: Option<String>,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    let clean_range = range
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::Stats { range: clean_range },
        timeout_ms,
    )
}

/// Calls `RpcRequest::StartProject` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
pub fn rpc_start_project(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    slug: String,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    let clean_slug = slug.trim().to_string();
    if clean_slug.is_empty() {
        return Err(VergilFfiError::InvalidEndpoint(
            "slug must not be empty".to_string(),
        ));
    }

    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::StartProject { slug: clean_slug },
        timeout_ms,
    )
}

/// Calls `RpcRequest::StopProject` over `iroh` QUIC and returns the raw JSON body.
#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn rpc_stop_project(
    secret_key_hex: String,
    endpoint_id: String,
    direct_addrs: Vec<String>,
    relay_url: Option<String>,
    slug: String,
    mode: String,
    confirm_slug: Option<String>,
    timeout_ms: u64,
) -> Result<String, VergilFfiError> {
    let clean_slug = slug.trim().to_string();
    if clean_slug.is_empty() {
        return Err(VergilFfiError::InvalidEndpoint(
            "slug must not be empty".to_string(),
        ));
    }

    let clean_mode = mode.trim().to_string();
    if clean_mode.is_empty() {
        return Err(VergilFfiError::InvalidEndpoint(
            "mode must not be empty".to_string(),
        ));
    }

    let clean_confirm = confirm_slug
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    execute_json_rpc(
        &secret_key_hex,
        &endpoint_id,
        &direct_addrs,
        relay_url.as_deref(),
        RpcRequest::StopProject {
            slug: clean_slug,
            mode: clean_mode,
            confirm_slug: clean_confirm,
        },
        timeout_ms,
    )
}
