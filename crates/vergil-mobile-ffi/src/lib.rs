use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl};
use vergil_protocol::{
    read_frame_async, write_frame_async, RpcRequest, RpcResponse, VERGIL_ALPN,
};

uniffi::setup_scaffolding!();

/// Maximum grace window given to `iroh::Endpoint::close()` so shutdown stays bounded.
const ENDPOINT_CLOSE_GRACE: Duration = Duration::from_millis(250);

/// Maximum grace window given to Tokio runtime teardown after an operation completes or times out.
const RUNTIME_SHUTDOWN_GRACE: Duration = Duration::from_millis(100);

/// Response payload returned to mobile callers after a successful P2P Ping/Pong exchange.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PongInfo {
    pub protocol_version: String,
    pub server_time_ms: u64,
    pub rtt_ms: u64,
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
            let url: RelayUrl = raw_relay.trim().parse().map_err(|err| {
                VergilFfiError::InvalidEndpoint(format!("invalid relay_url '{raw_relay}': {err}"))
            })?;
            Some(url)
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

fn now_unix_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

async fn ping_node_async(
    target: ParsedTarget,
    timeout: Duration,
) -> Result<PongInfo, VergilFfiError> {
    let relay_mode = match target.relay_url {
        Some(url) => RelayMode::Custom(RelayMap::from(url)),
        None => RelayMode::Disabled,
    };

    let deadline = tokio::time::Instant::now() + timeout;

    let endpoint = tokio::time::timeout_at(
        deadline,
        Endpoint::builder(presets::Minimal)
            .relay_mode(relay_mode)
            .bind(),
    )
    .await
    .map_err(|_| VergilFfiError::Timeout)?
    .map_err(|err| VergilFfiError::ConnectionFailed(format!("failed to bind endpoint: {err}")))?;

    let result = tokio::time::timeout_at(deadline, async {
        let conn = endpoint
            .connect(target.addr, VERGIL_ALPN)
            .await
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        let ping_start = Instant::now();
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        let request = RpcRequest::Ping {
            client_time_ms: now_unix_ms(),
        };
        write_frame_async(&mut send, &request)
            .await
            .map_err(|err| VergilFfiError::ProtocolError(err.to_string()))?;

        send.finish()
            .map_err(|err| VergilFfiError::ConnectionFailed(err.to_string()))?;

        let response: RpcResponse = read_frame_async(&mut recv)
            .await
            .map_err(|err| VergilFfiError::ProtocolError(err.to_string()))?;

        let rtt_ms = u64::try_from(ping_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        conn.close(0u32.into(), b"done");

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
    })
    .await;

    let _ = tokio::time::timeout(ENDPOINT_CLOSE_GRACE, endpoint.close()).await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err(VergilFfiError::Timeout),
    }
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

    if timeout_ms == 0 {
        return Err(VergilFfiError::Timeout);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            VergilFfiError::ConnectionFailed(format!("failed to initialize async runtime: {err}"))
        })?;

    let result = runtime.block_on(ping_node_async(target, Duration::from_millis(timeout_ms)));
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_GRACE);
    result
}
