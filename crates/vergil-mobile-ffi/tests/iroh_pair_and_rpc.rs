use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointId, RelayMode, SecretKey};
use vergil_mobile_ffi::{
    generate_secret_key_hex, pair_node, rpc_health, rpc_overview, rpc_project_detail,
    rpc_start_project, rpc_stats, rpc_stop_project, VergilFfiError,
};
use vergil_protocol::{
    read_frame_async, write_frame_with_limit_async, RpcRequest, RpcResponse,
    MAX_RESPONSE_FRAME_BYTES, VERGIL_ALPN,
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

fn peer_id_from_secret_hex(secret_hex: &str) -> EndpointId {
    let bytes: [u8; 32] = hex::decode(secret_hex)
        .expect("valid hex")
        .try_into()
        .expect("32 bytes");
    SecretKey::from_bytes(&bytes).public()
}

#[test]
fn generate_secret_key_hex_returns_unique_64_char_hex_keys() {
    let first = generate_secret_key_hex();
    let second = generate_secret_key_hex();

    assert_eq!(first.len(), 64);
    assert_eq!(second.len(), 64);
    assert!(first
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert!(second
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert_ne!(first, second);

    let first_bytes = hex::decode(&first).expect("decode first secret key");
    assert_eq!(first_bytes.len(), 32);
}

#[tokio::test]
async fn pair_node_and_rpc_v3_flow_over_real_iroh_quic() {
    let server = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![VERGIL_ALPN.to_vec()])
        .bind()
        .await
        .expect("bind local iroh server");

    let server_id = server.id().to_string();
    let direct_addrs = loopback_addrs_for(&server);
    assert!(!direct_addrs.is_empty());

    let client_secret_hex = generate_secret_key_hex();
    let expected_peer_id = peer_id_from_secret_hex(&client_secret_hex);
    let expected_pair_token = "pair-token-v3-integration-test".to_string();
    let large_overview_padding = "x".repeat(40 * 1024);
    let large_overview_json = format!(
        r#"{{"generated_at":"2026-01-01T00:00:00Z","quotas":[],"projects":[],"pad":"{large_overview_padding}"}}"#
    );

    // Expect 8 sequential short-lived requests:
    // 1. rpc_health (before pairing -> UNAUTHORIZED)
    // 2. pair_node (wrong token -> INVALID_PAIR_TOKEN)
    // 3. pair_node (valid token -> Paired)
    // 4. rpc_health (authorized -> Json)
    // 5. rpc_overview (authorized -> >16 KiB Json)
    // 6. rpc_project_detail (authorized -> Json)
    // 7. rpc_stats (authorized -> Json)
    // 8. rpc_start_project (authorized -> Json)
    // 9. rpc_stop_project (authorized -> Json)
    let server_handle = tokio::spawn({
        let server = server.clone();
        let server_node_id = server_id.clone();
        let expected_pair_token = expected_pair_token.clone();
        let large_overview_json = large_overview_json.clone();
        async move {
            let mut paired_peers: HashSet<EndpointId> = HashSet::new();

            for _ in 0..9 {
                let incoming = server.accept().await.expect("accept incoming connection");
                let conn = incoming.await.expect("complete incoming handshake");
                let remote_peer = conn.remote_id();
                let (mut send, mut recv) = conn.accept_bi().await.expect("accept bi stream");

                let req: RpcRequest = read_frame_async(&mut recv)
                    .await
                    .expect("read RpcRequest from client");

                let resp = match req {
                    RpcRequest::Pair {
                        pair_token,
                        device_name,
                    } => {
                        if pair_token == expected_pair_token {
                            paired_peers.insert(remote_peer);
                            RpcResponse::Paired {
                                node_id: server_node_id.clone(),
                                peer_id: remote_peer.to_string(),
                                device_name,
                            }
                        } else {
                            RpcResponse::Error {
                                code: "INVALID_PAIR_TOKEN".to_string(),
                                message: "pair token rejected".to_string(),
                            }
                        }
                    }
                    other if !paired_peers.contains(&remote_peer) => RpcResponse::Error {
                        code: "UNAUTHORIZED".to_string(),
                        message: format!("unpaired peer attempted {other:?}"),
                    },
                    RpcRequest::Health => RpcResponse::Json {
                        body: r#"{"ok":true,"version":"3.0.0","server_time":"2026-01-01T00:00:00Z","allow_remote_stop":true}"#.to_string(),
                    },
                    RpcRequest::Overview => RpcResponse::Json {
                        body: large_overview_json.clone(),
                    },
                    RpcRequest::ProjectDetail { slug } => RpcResponse::Json {
                        body: format!(
                            r#"{{"slug":"{slug}","name":"Demo","tier":"ralph","state":"IDLE"}}"#
                        ),
                    },
                    RpcRequest::Stats { range } => RpcResponse::Json {
                        body: format!(
                            r#"{{"generated_at":"2026-01-01T00:00:00Z","range":"{}","cards":[]}}"#,
                            range.unwrap_or_else(|| "all".to_string())
                        ),
                    },
                    RpcRequest::StartProject { slug } => RpcResponse::Json {
                        body: format!(r#"{{"ok":true,"slug":"{slug}","pid":4242}}"#),
                    },
                    RpcRequest::StopProject {
                        slug,
                        mode,
                        confirm_slug,
                    } => RpcResponse::Json {
                        body: format!(
                            r#"{{"ok":true,"mode":"{mode}","new_state":"STOPPING","detail":"{}:{}"}}"#,
                            slug,
                            confirm_slug.unwrap_or_default()
                        ),
                    },
                    RpcRequest::Ping { .. } => RpcResponse::Error {
                        code: "UNEXPECTED".to_string(),
                        message: "ping not expected in this test".to_string(),
                    },
                };

                write_frame_with_limit_async(&mut send, &resp, MAX_RESPONSE_FRAME_BYTES)
                    .await
                    .expect("write RpcResponse frame");
                send.finish().expect("finish server send stream");
                let _ = conn.closed().await;
            }
        }
    });

    // 1. Unpaired rpc_health fails with UNAUTHORIZED
    let err = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_health(secret, id, addrs, None, 5_000)
    })
    .await
    .expect("join rpc_health")
    .expect_err("unpaired peer must be rejected");
    assert!(matches!(err, VergilFfiError::ProtocolError(msg) if msg.contains("UNAUTHORIZED")));

    // 2. Pair with wrong token fails with INVALID_PAIR_TOKEN
    let err = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || {
            pair_node(
                secret,
                id,
                addrs,
                None,
                "wrong-token".to_string(),
                "Test Phone".to_string(),
                5_000,
            )
        }
    })
    .await
    .expect("join pair_node")
    .expect_err("wrong pair token must fail");
    assert!(
        matches!(err, VergilFfiError::ProtocolError(msg) if msg.contains("INVALID_PAIR_TOKEN"))
    );

    // 3. Pair with valid token succeeds and echoes persistent client peer_id
    let paired = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        let token = expected_pair_token.clone();
        move || pair_node(secret, id, addrs, None, token, "Test Phone".to_string(), 5_000)
    })
    .await
    .expect("join pair_node")
    .expect("valid pairing must succeed");
    assert_eq!(paired.node_id, server_id);
    assert_eq!(paired.peer_id, expected_peer_id.to_string());
    assert_eq!(paired.device_name, "Test Phone");

    // 4. rpc_health succeeds after pairing
    let health_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_health(secret, id, addrs, None, 5_000)
    })
    .await
    .expect("join rpc_health")
    .expect("paired rpc_health must succeed");
    assert!(health_json.contains(r#""ok":true"#));
    assert!(health_json.contains(r#""allow_remote_stop":true"#));

    // 5. rpc_overview handles >16 KiB response frame (up to 2 MiB ceiling)
    let overview_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_overview(secret, id, addrs, None, 5_000)
    })
    .await
    .expect("join rpc_overview")
    .expect("paired rpc_overview must succeed");
    assert_eq!(overview_json, large_overview_json);
    assert!(overview_json.len() > 32 * 1024);

    // 6. rpc_project_detail
    let detail_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_project_detail(secret, id, addrs, None, "demo-slug".to_string(), 5_000)
    })
    .await
    .expect("join rpc_project_detail")
    .expect("rpc_project_detail must succeed");
    assert!(detail_json.contains(r#""slug":"demo-slug""#));

    // 7. rpc_stats
    let stats_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_stats(secret, id, addrs, None, Some("7d".to_string()), 5_000)
    })
    .await
    .expect("join rpc_stats")
    .expect("rpc_stats must succeed");
    assert!(stats_json.contains(r#""range":"7d""#));

    // 8. rpc_start_project
    let start_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || rpc_start_project(secret, id, addrs, None, "demo-slug".to_string(), 5_000)
    })
    .await
    .expect("join rpc_start_project")
    .expect("rpc_start_project must succeed");
    assert!(start_json.contains(r#""pid":4242"#));

    // 9. rpc_stop_project
    let stop_json = tokio::task::spawn_blocking({
        let secret = client_secret_hex.clone();
        let id = server_id.clone();
        let addrs = direct_addrs.clone();
        move || {
            rpc_stop_project(
                secret,
                id,
                addrs,
                None,
                "demo-slug".to_string(),
                "force".to_string(),
                Some("demo-slug".to_string()),
                5_000,
            )
        }
    })
    .await
    .expect("join rpc_stop_project")
    .expect("rpc_stop_project must succeed");
    assert!(stop_json.contains(r#""mode":"force""#));
    assert!(stop_json.contains(r#""detail":"demo-slug:demo-slug""#));

    server_handle.await.expect("server task completed cleanly");
    server.close().await;
}

#[test]
fn pair_and_rpc_reject_invalid_inputs() {
    let valid_id = SecretKey::from_bytes(&[9u8; 32]).public().to_string();
    let valid_secret = generate_secret_key_hex();
    let valid_addrs = vec!["127.0.0.1:4433".to_string()];

    // Invalid secret key hex
    assert!(matches!(
        rpc_health(
            "not-hex".to_string(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));
    assert!(matches!(
        rpc_health(
            "abcd".to_string(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));

    // Empty pair token
    assert!(matches!(
        pair_node(
            valid_secret.clone(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            "   ".to_string(),
            "Phone".to_string(),
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));

    // Empty slug / mode
    assert!(matches!(
        rpc_project_detail(
            valid_secret.clone(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            "  ".to_string(),
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));
    assert!(matches!(
        rpc_start_project(
            valid_secret.clone(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            "".to_string(),
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));
    assert!(matches!(
        rpc_stop_project(
            valid_secret.clone(),
            valid_id.clone(),
            valid_addrs.clone(),
            None,
            "demo".to_string(),
            " ".to_string(),
            None,
            1_000
        ),
        Err(VergilFfiError::InvalidEndpoint(_))
    ));

    // Zero timeout
    assert!(matches!(
        rpc_overview(valid_secret, valid_id, valid_addrs, None, 0),
        Err(VergilFfiError::Timeout)
    ));
}
