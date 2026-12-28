use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMode, SecretKey};
use vergil_mobile_ffi::{ping_node, VergilFfiError};
use vergil_protocol::{
    read_frame_async, write_frame_async, RpcRequest, RpcResponse, PROTOCOL_VERSION, VERGIL_ALPN,
};

fn loopback_addrs_for(endpoint: &Endpoint) -> Vec<String> {
    endpoint
        .bound_sockets()
        .into_iter()
        .map(|addr| match addr {
            SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port()).to_string()
            }
            SocketAddr::V6(v6) if v6.ip().is_unspecified() => {
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), v6.port()).to_string()
            }
            other => other.to_string(),
        })
        .collect()
}

fn now_unix_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[tokio::test]
async fn ping_node_roundtrip_over_real_iroh_quic() {
    let server = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![VERGIL_ALPN.to_vec()])
        .bind()
        .await
        .expect("bind local iroh server");

    let server_id = server.id().to_string();
    let direct_addrs = loopback_addrs_for(&server);
    assert!(
        !direct_addrs.is_empty(),
        "local server must expose at least one bound socket"
    );

    let server_handle = tokio::spawn({
        let server = server.clone();
        async move {
            let incoming = server.accept().await.expect("accept incoming connection");
            let conn = incoming.await.expect("complete incoming handshake");
            let (mut send, mut recv) = conn.accept_bi().await.expect("accept bi stream");

            let req: RpcRequest = read_frame_async(&mut recv)
                .await
                .expect("read RpcRequest from client");
            let RpcRequest::Ping { client_time_ms } = req else {
                panic!("expected Ping request, got {req:?}");
            };
            assert!(client_time_ms > 0);

            let resp = RpcResponse::Pong {
                protocol_version: PROTOCOL_VERSION.to_string(),
                server_time_ms: now_unix_ms(),
            };
            write_frame_async(&mut send, &resp)
                .await
                .expect("write Pong frame");
            send.finish().expect("finish server send stream");
            let _ = conn.closed().await;
        }
    });

    let pong = tokio::task::spawn_blocking(move || ping_node(server_id, direct_addrs, None, 5_000))
        .await
        .expect("join blocking ping_node")
        .expect("ping_node should succeed against local iroh server");

    assert_eq!(pong.protocol_version, PROTOCOL_VERSION);
    assert!(pong.server_time_ms > 0);
    assert!(pong.rtt_ms < 5_000);

    server_handle.await.expect("server task completed cleanly");
    server.close().await;
}

#[tokio::test]
async fn ping_node_surfaces_protocol_error_response() {
    let server = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![VERGIL_ALPN.to_vec()])
        .bind()
        .await
        .expect("bind local iroh server");

    let server_id = server.id().to_string();
    let direct_addrs = loopback_addrs_for(&server);

    let server_handle = tokio::spawn({
        let server = server.clone();
        async move {
            let incoming = server.accept().await.expect("accept incoming connection");
            let conn = incoming.await.expect("complete incoming handshake");
            let (mut send, mut recv) = conn.accept_bi().await.expect("accept bi stream");

            let _req: RpcRequest = read_frame_async(&mut recv)
                .await
                .expect("read RpcRequest from client");

            let resp = RpcResponse::Error {
                code: "TEST_REJECTED".to_string(),
                message: "simulated server error".to_string(),
            };
            write_frame_async(&mut send, &resp)
                .await
                .expect("write Error frame");
            send.finish().expect("finish server send stream");
            let _ = conn.closed().await;
        }
    });

    let err = tokio::task::spawn_blocking(move || ping_node(server_id, direct_addrs, None, 5_000))
        .await
        .expect("join blocking ping_node")
        .expect_err("ping_node should return ProtocolError");

    match err {
        VergilFfiError::ProtocolError(msg) => {
            assert!(msg.contains("TEST_REJECTED"), "unexpected message: {msg}");
        }
        other => panic!("expected ProtocolError, got {other:?}"),
    }

    server_handle.await.expect("server task completed cleanly");
    server.close().await;
}

#[test]
fn ping_node_rejects_invalid_inputs() {
    let err = ping_node(
        "not-a-valid-endpoint-id".to_string(),
        vec!["127.0.0.1:4433".to_string()],
        None,
        1_000,
    )
    .expect_err("invalid endpoint_id must fail");
    assert!(matches!(err, VergilFfiError::InvalidEndpoint(_)));

    let valid_id = SecretKey::from_bytes(&[7u8; 32]).public().to_string();

    let err = ping_node(
        valid_id.clone(),
        vec!["not-a-socket-addr".to_string()],
        None,
        1_000,
    )
    .expect_err("invalid direct_addr must fail");
    assert!(matches!(err, VergilFfiError::InvalidEndpoint(_)));

    let err = ping_node(
        valid_id.clone(),
        vec!["127.0.0.1:4433".to_string()],
        Some("not a url".to_string()),
        1_000,
    )
    .expect_err("invalid relay_url must fail");
    assert!(matches!(err, VergilFfiError::InvalidEndpoint(_)));

    let err = ping_node(valid_id, vec![], None, 1_000)
        .expect_err("missing direct_addrs and relay_url must fail");
    assert!(matches!(err, VergilFfiError::InvalidEndpoint(_)));
}

#[test]
fn ping_node_unreachable_target_respects_timeout() {
    // Bind a UDP socket on loopback that never reads or responds so QUIC handshake stalls.
    let blackhole = UdpSocket::bind("127.0.0.1:0").expect("bind blackhole udp socket");
    let blackhole_addr = blackhole.local_addr().expect("blackhole addr").to_string();
    let unreachable_id = SecretKey::from_bytes(&[42u8; 32]).public().to_string();

    let timeout_ms = 400;
    let started = Instant::now();
    let err = ping_node(unreachable_id, vec![blackhole_addr], None, timeout_ms)
        .expect_err("unreachable target must fail");
    let elapsed = started.elapsed();

    assert!(
        matches!(
            err,
            VergilFfiError::Timeout | VergilFfiError::ConnectionFailed(_)
        ),
        "expected Timeout or ConnectionFailed, got {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "ping_node exceeded timeout budget too far: {elapsed:?}"
    );
}
