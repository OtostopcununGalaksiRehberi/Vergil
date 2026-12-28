use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Application-Layer Protocol Negotiation identifier for Vergil v3 RPC over QUIC.
pub const VERGIL_ALPN: &[u8] = b"vergil/rpc/3";

/// Maximum allowed serialized JSON payload size (in bytes) for an incoming RPC request frame.
pub const MAX_REQUEST_FRAME_BYTES: usize = 16 * 1024;

/// Maximum allowed serialized JSON payload size (in bytes) for an outgoing RPC response frame
/// (e.g., Overview or Stats JSON payloads).
pub const MAX_RESPONSE_FRAME_BYTES: usize = 2 * 1024 * 1024;

/// Backward-compatible alias for [`MAX_REQUEST_FRAME_BYTES`].
pub const MAX_FRAME_BYTES: usize = MAX_REQUEST_FRAME_BYTES;

/// Protocol version advertised in `Pong` responses.
pub const PROTOCOL_VERSION: &str = "3.0";

/// Length of the big-endian `u32` frame length prefix in bytes.
const FRAME_HEADER_BYTES: usize = 4;

/// RPC request messages sent by a client to a Vergil node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping {
        client_time_ms: u64,
    },
    Pair {
        pair_token: String,
        device_name: String,
    },
    Health,
    Overview,
    ProjectDetail {
        slug: String,
    },
    Stats {
        #[serde(default)]
        range: Option<String>,
    },
    StartProject {
        slug: String,
    },
    StopProject {
        slug: String,
        mode: String,
        #[serde(default)]
        confirm_slug: Option<String>,
    },
}

/// RPC response messages returned by a Vergil node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RpcResponse {
    Pong {
        protocol_version: String,
        server_time_ms: u64,
    },
    Paired {
        node_id: String,
        peer_id: String,
        device_name: String,
    },
    Json {
        body: String,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Errors produced while encoding, decoding, reading, or writing framed RPC messages.
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("frame size {size} exceeds maximum allowed {max} bytes")]
    FrameTooLarge { size: usize, max: usize },
    #[error("frame payload is empty")]
    EmptyFrame,
    #[error("unexpected end of stream while reading frame")]
    UnexpectedEof,
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

fn validate_frame_len_with_limit(len: usize, max_bytes: usize) -> Result<(), ProtocolError> {
    if len == 0 {
        return Err(ProtocolError::EmptyFrame);
    }
    if len > max_bytes {
        return Err(ProtocolError::FrameTooLarge {
            size: len,
            max: max_bytes,
        });
    }
    Ok(())
}

/// Encodes a serializable message into a length-prefixed frame (`u32` big-endian + JSON bytes),
/// enforcing `max_bytes` as the maximum serialized payload size.
pub fn encode_frame_with_limit<T: Serialize>(
    value: &T,
    max_bytes: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let payload = serde_json::to_vec(value)?;
    validate_frame_len_with_limit(payload.len(), max_bytes)?;

    let len_u32 = u32::try_from(payload.len()).map_err(|_| ProtocolError::FrameTooLarge {
        size: payload.len(),
        max: max_bytes,
    })?;

    let mut frame = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    frame.extend_from_slice(&len_u32.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Encodes a serializable message into a length-prefixed frame (`u32` big-endian + JSON bytes).
///
/// Rejects payloads larger than [`MAX_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    encode_frame_with_limit(value, MAX_FRAME_BYTES)
}

/// Synchronously writes a length-prefixed JSON frame to `writer`, enforcing `max_bytes`.
pub fn write_frame_with_limit<W: Write, T: Serialize>(
    writer: &mut W,
    value: &T,
    max_bytes: usize,
) -> Result<(), ProtocolError> {
    let frame = encode_frame_with_limit(value, max_bytes)?;
    writer.write_all(&frame)?;
    Ok(())
}

/// Synchronously writes a length-prefixed JSON frame to `writer` using [`MAX_FRAME_BYTES`].
pub fn write_frame<W: Write, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<(), ProtocolError> {
    write_frame_with_limit(writer, value, MAX_FRAME_BYTES)
}

/// Synchronously reads a length-prefixed JSON frame from `reader`, enforcing `max_bytes`.
///
/// Validates the declared frame length against `max_bytes` before allocating any
/// payload buffer.
pub fn read_frame_with_limit<R: Read, T: DeserializeOwned>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<T, ProtocolError> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    reader.read_exact(&mut header).map_err(map_read_error)?;

    let payload_len = u32::from_be_bytes(header) as usize;
    validate_frame_len_with_limit(payload_len, max_bytes)?;

    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload).map_err(map_read_error)?;

    let message = serde_json::from_slice(&payload)?;
    Ok(message)
}

/// Synchronously reads a length-prefixed JSON frame from `reader`.
///
/// Validates the declared frame length against [`MAX_FRAME_BYTES`] before allocating any
/// payload buffer.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, ProtocolError> {
    read_frame_with_limit(reader, MAX_FRAME_BYTES)
}

/// Asynchronously writes a length-prefixed JSON frame to `writer`, enforcing `max_bytes`.
pub async fn write_frame_with_limit_async<W, T>(
    writer: &mut W,
    value: &T,
    max_bytes: usize,
) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let frame = encode_frame_with_limit(value, max_bytes)?;
    writer.write_all(&frame).await?;
    Ok(())
}

/// Asynchronously writes a length-prefixed JSON frame to `writer` using [`MAX_FRAME_BYTES`].
pub async fn write_frame_async<W, T>(writer: &mut W, value: &T) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    write_frame_with_limit_async(writer, value, MAX_FRAME_BYTES).await
}

/// Asynchronously reads a length-prefixed JSON frame from `reader`, enforcing `max_bytes`.
///
/// Validates the declared frame length against `max_bytes` before allocating any
/// payload buffer.
pub async fn read_frame_with_limit_async<R, T>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<T, ProtocolError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut header = [0u8; FRAME_HEADER_BYTES];
    reader
        .read_exact(&mut header)
        .await
        .map_err(map_read_error)?;

    let payload_len = u32::from_be_bytes(header) as usize;
    validate_frame_len_with_limit(payload_len, max_bytes)?;

    let mut payload = vec![0u8; payload_len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(map_read_error)?;

    let message = serde_json::from_slice(&payload)?;
    Ok(message)
}

/// Asynchronously reads a length-prefixed JSON frame from `reader`.
///
/// Validates the declared frame length against [`MAX_FRAME_BYTES`] before allocating any
/// payload buffer.
pub async fn read_frame_async<R, T>(reader: &mut R) -> Result<T, ProtocolError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_frame_with_limit_async(reader, MAX_FRAME_BYTES).await
}

fn map_read_error(err: io::Error) -> ProtocolError {
    if err.kind() == io::ErrorKind::UnexpectedEof {
        ProtocolError::UnexpectedEof
    } else {
        ProtocolError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn constants_match_specification() {
        assert_eq!(VERGIL_ALPN, b"vergil/rpc/3");
        assert_eq!(MAX_REQUEST_FRAME_BYTES, 16 * 1024);
        assert_eq!(MAX_RESPONSE_FRAME_BYTES, 2 * 1024 * 1024);
        assert_eq!(MAX_FRAME_BYTES, MAX_REQUEST_FRAME_BYTES);
    }

    #[test]
    fn roundtrip_ping_pong_and_error_sync() {
        let ping = RpcRequest::Ping {
            client_time_ms: 1_700_000_000_123,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &ping).expect("write ping");
        let decoded_ping: RpcRequest = read_frame(&mut Cursor::new(&buf)).expect("read ping");
        assert_eq!(decoded_ping, ping);

        let pong = RpcResponse::Pong {
            protocol_version: PROTOCOL_VERSION.to_string(),
            server_time_ms: 1_700_000_000_456,
        };
        buf.clear();
        write_frame(&mut buf, &pong).expect("write pong");
        let decoded_pong: RpcResponse = read_frame(&mut Cursor::new(&buf)).expect("read pong");
        assert_eq!(decoded_pong, pong);

        let err_resp = RpcResponse::Error {
            code: "INVALID_REQUEST".to_string(),
            message: "unsupported action".to_string(),
        };
        buf.clear();
        write_frame(&mut buf, &err_resp).expect("write error");
        let decoded_err: RpcResponse = read_frame(&mut Cursor::new(&buf)).expect("read error");
        assert_eq!(decoded_err, err_resp);
    }

    #[test]
    fn roundtrip_all_v3_request_and_response_variants() {
        let requests = vec![
            RpcRequest::Ping {
                client_time_ms: 123_456,
            },
            RpcRequest::Pair {
                pair_token: "a".repeat(64),
                device_name: "Pixel Test".to_string(),
            },
            RpcRequest::Health,
            RpcRequest::Overview,
            RpcRequest::ProjectDetail {
                slug: "demo-project".to_string(),
            },
            RpcRequest::Stats { range: None },
            RpcRequest::Stats {
                range: Some("7d".to_string()),
            },
            RpcRequest::StartProject {
                slug: "demo-project".to_string(),
            },
            RpcRequest::StopProject {
                slug: "demo-project".to_string(),
                mode: "graceful".to_string(),
                confirm_slug: None,
            },
            RpcRequest::StopProject {
                slug: "demo-project".to_string(),
                mode: "force".to_string(),
                confirm_slug: Some("demo-project".to_string()),
            },
        ];

        for req in requests {
            let frame =
                encode_frame_with_limit(&req, MAX_REQUEST_FRAME_BYTES).expect("encode request");
            let decoded: RpcRequest =
                read_frame_with_limit(&mut Cursor::new(&frame), MAX_REQUEST_FRAME_BYTES)
                    .expect("decode request");
            assert_eq!(decoded, req);
        }

        // Verify optional fields deserialize when omitted from JSON wire payload.
        let stats_minimal: RpcRequest =
            serde_json::from_str(r#"{"type":"stats"}"#).expect("stats without range");
        assert_eq!(stats_minimal, RpcRequest::Stats { range: None });

        let stop_minimal: RpcRequest =
            serde_json::from_str(r#"{"type":"stop_project","slug":"alpha","mode":"graceful"}"#)
                .expect("stop without confirm_slug");
        assert_eq!(
            stop_minimal,
            RpcRequest::StopProject {
                slug: "alpha".to_string(),
                mode: "graceful".to_string(),
                confirm_slug: None,
            }
        );

        let responses = vec![
            RpcResponse::Pong {
                protocol_version: PROTOCOL_VERSION.to_string(),
                server_time_ms: 999_000,
            },
            RpcResponse::Paired {
                node_id: "node-abc".to_string(),
                peer_id: "peer-xyz".to_string(),
                device_name: "Phone 1".to_string(),
            },
            RpcResponse::Json {
                body: r#"{"ok":true,"projects":[]}"#.to_string(),
            },
            RpcResponse::Error {
                code: "UNAUTHORIZED".to_string(),
                message: "peer is not authorized".to_string(),
            },
        ];

        for resp in responses {
            let frame =
                encode_frame_with_limit(&resp, MAX_RESPONSE_FRAME_BYTES).expect("encode response");
            let decoded: RpcResponse =
                read_frame_with_limit(&mut Cursor::new(&frame), MAX_RESPONSE_FRAME_BYTES)
                    .expect("decode response");
            assert_eq!(decoded, resp);
        }
    }

    #[tokio::test]
    async fn roundtrip_async() {
        let request = RpcRequest::Ping {
            client_time_ms: 42_000,
        };
        let mut wire = Vec::new();
        write_frame_async(&mut wire, &request)
            .await
            .expect("async write");

        let mut cursor = Cursor::new(wire);
        let decoded: RpcRequest = read_frame_async(&mut cursor).await.expect("async read");
        assert_eq!(decoded, request);
    }

    #[test]
    fn exact_max_frame_size_is_accepted() {
        let probe = RpcResponse::Error {
            code: "E".to_string(),
            message: String::new(),
        };
        let overhead = serde_json::to_vec(&probe).expect("serialize probe").len();
        let exact = RpcResponse::Error {
            code: "E".to_string(),
            message: "a".repeat(MAX_FRAME_BYTES - overhead),
        };
        assert_eq!(
            serde_json::to_vec(&exact).expect("serialize exact").len(),
            MAX_FRAME_BYTES
        );

        let frame = encode_frame(&exact).expect("exact max frame must succeed");
        assert_eq!(frame.len(), FRAME_HEADER_BYTES + MAX_FRAME_BYTES);
        let decoded: RpcResponse = read_frame(&mut Cursor::new(&frame)).expect("decode exact max");
        assert_eq!(decoded, exact);
    }

    #[test]
    fn response_limit_allows_large_json_up_to_2_mib_and_rejects_request_limit() {
        let probe = RpcResponse::Json {
            body: String::new(),
        };
        let overhead = serde_json::to_vec(&probe).expect("serialize probe").len();

        // 64 KiB payload exceeds 16 KiB request limit, fits well inside 2 MiB response limit.
        let medium = RpcResponse::Json {
            body: "m".repeat(64 * 1024),
        };
        assert!(matches!(
            encode_frame(&medium),
            Err(ProtocolError::FrameTooLarge {
                max: MAX_REQUEST_FRAME_BYTES,
                ..
            })
        ));
        let medium_frame = encode_frame_with_limit(&medium, MAX_RESPONSE_FRAME_BYTES)
            .expect("medium response within 2 MiB must encode");
        assert!(matches!(
            read_frame::<_, RpcResponse>(&mut Cursor::new(&medium_frame)),
            Err(ProtocolError::FrameTooLarge {
                max: MAX_REQUEST_FRAME_BYTES,
                ..
            })
        ));
        let decoded_medium: RpcResponse =
            read_frame_with_limit(&mut Cursor::new(&medium_frame), MAX_RESPONSE_FRAME_BYTES)
                .expect("medium response must decode with 2 MiB limit");
        assert_eq!(decoded_medium, medium);

        // Exact 2 MiB payload succeeds.
        let exact_2mib = RpcResponse::Json {
            body: "z".repeat(MAX_RESPONSE_FRAME_BYTES - overhead),
        };
        assert_eq!(
            serde_json::to_vec(&exact_2mib)
                .expect("serialize exact 2mib")
                .len(),
            MAX_RESPONSE_FRAME_BYTES
        );
        let exact_frame = encode_frame_with_limit(&exact_2mib, MAX_RESPONSE_FRAME_BYTES)
            .expect("exact 2 MiB response must encode");
        let decoded_2mib: RpcResponse =
            read_frame_with_limit(&mut Cursor::new(&exact_frame), MAX_RESPONSE_FRAME_BYTES)
                .expect("exact 2 MiB response must decode");
        assert_eq!(decoded_2mib, exact_2mib);

        // 2 MiB + 1 byte is rejected on write.
        let over_2mib = RpcResponse::Json {
            body: "z".repeat(MAX_RESPONSE_FRAME_BYTES - overhead + 1),
        };
        assert!(matches!(
            encode_frame_with_limit(&over_2mib, MAX_RESPONSE_FRAME_BYTES),
            Err(ProtocolError::FrameTooLarge {
                max: MAX_RESPONSE_FRAME_BYTES,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn response_limit_async_accepts_large_payload_and_rejects_over_2_mib_without_allocating() {
        let large = RpcResponse::Json {
            body: "b".repeat(128 * 1024),
        };
        let mut wire = Vec::new();
        write_frame_with_limit_async(&mut wire, &large, MAX_RESPONSE_FRAME_BYTES)
            .await
            .expect("write 128 KiB response async");
        let mut cursor = Cursor::new(wire);
        let decoded: RpcResponse =
            read_frame_with_limit_async(&mut cursor, MAX_RESPONSE_FRAME_BYTES)
                .await
                .expect("read 128 KiB response async");
        assert_eq!(decoded, large);

        // Declared size = MAX_RESPONSE_FRAME_BYTES + 1 with zero payload bytes supplied.
        let over_header = ((MAX_RESPONSE_FRAME_BYTES + 1) as u32).to_be_bytes();
        let mut over_cursor = Cursor::new(over_header);
        let err = read_frame_with_limit_async::<_, RpcResponse>(
            &mut over_cursor,
            MAX_RESPONSE_FRAME_BYTES,
        )
        .await
        .expect_err("must reject MAX_RESPONSE_FRAME_BYTES + 1 without allocating");
        assert!(matches!(
            err,
            ProtocolError::FrameTooLarge {
                size,
                max: MAX_RESPONSE_FRAME_BYTES
            } if size == MAX_RESPONSE_FRAME_BYTES + 1
        ));
    }

    #[test]
    fn rejects_oversized_frame_on_write() {
        let oversized = RpcResponse::Error {
            code: "TOO_BIG".to_string(),
            message: "x".repeat(MAX_FRAME_BYTES + 1),
        };
        let err = encode_frame(&oversized).expect_err("must reject oversized payload");
        assert!(matches!(
            err,
            ProtocolError::FrameTooLarge {
                max: MAX_FRAME_BYTES,
                ..
            }
        ));
    }

    #[test]
    fn rejects_oversized_frame_on_read_without_allocating() {
        // Declared size = MAX_FRAME_BYTES + 1, with zero payload bytes supplied.
        let over_one = ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes();
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(over_one))
            .expect_err("must reject MAX_FRAME_BYTES + 1");
        assert!(matches!(
            err,
            ProtocolError::FrameTooLarge {
                size,
                max: MAX_FRAME_BYTES
            } if size == MAX_FRAME_BYTES + 1
        ));

        // Declared size = u32::MAX (4 GiB) must fail immediately without allocating.
        let huge = u32::MAX.to_be_bytes();
        let err_huge = read_frame::<_, RpcRequest>(&mut Cursor::new(huge))
            .expect_err("must reject u32::MAX frame");
        assert!(matches!(
            err_huge,
            ProtocolError::FrameTooLarge {
                size,
                max: MAX_FRAME_BYTES
            } if size == u32::MAX as usize
        ));
    }

    #[tokio::test]
    async fn rejects_oversized_frame_async_without_allocating() {
        let huge = u32::MAX.to_be_bytes();
        let mut cursor = Cursor::new(huge);
        let err = read_frame_async::<_, RpcResponse>(&mut cursor)
            .await
            .expect_err("must reject u32::MAX frame async");
        assert!(matches!(
            err,
            ProtocolError::FrameTooLarge {
                size,
                max: MAX_FRAME_BYTES
            } if size == u32::MAX as usize
        ));
    }

    #[test]
    fn rejects_empty_truncated_and_corrupt_inputs() {
        // Empty stream
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(&[][..]))
            .expect_err("empty stream must fail");
        assert!(matches!(err, ProtocolError::UnexpectedEof));

        // Truncated header (only 2 bytes)
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(&[0u8, 1][..]))
            .expect_err("truncated header must fail");
        assert!(matches!(err, ProtocolError::UnexpectedEof));

        // Zero-length frame
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(0u32.to_be_bytes()))
            .expect_err("zero-length frame must fail");
        assert!(matches!(err, ProtocolError::EmptyFrame));

        // Truncated payload (declares 20 bytes, supplies 3)
        let mut truncated = Vec::new();
        truncated.extend_from_slice(&20u32.to_be_bytes());
        truncated.extend_from_slice(b"{}!");
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(&truncated))
            .expect_err("truncated payload must fail");
        assert!(matches!(err, ProtocolError::UnexpectedEof));

        // Corrupt JSON payload
        let corrupt_payload = b"{not-valid-json";
        let mut corrupt = Vec::new();
        corrupt.extend_from_slice(&(corrupt_payload.len() as u32).to_be_bytes());
        corrupt.extend_from_slice(corrupt_payload);
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(&corrupt))
            .expect_err("corrupt json must fail");
        assert!(matches!(err, ProtocolError::Serialization(_)));

        // Wrong schema / unknown variant
        let wrong_schema = br#"{"type":"unknown","foo":1}"#;
        let mut bad_variant = Vec::new();
        bad_variant.extend_from_slice(&(wrong_schema.len() as u32).to_be_bytes());
        bad_variant.extend_from_slice(wrong_schema);
        let err = read_frame::<_, RpcRequest>(&mut Cursor::new(&bad_variant))
            .expect_err("unknown variant must fail");
        assert!(matches!(err, ProtocolError::Serialization(_)));
    }
}
