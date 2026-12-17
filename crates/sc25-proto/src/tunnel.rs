//! Compact binary wire protocol for the Survivalcraft 2.5 UDP-over-UDP tunnel.
//!
//! # Wire Layout (Big-Endian / Network Byte Order)
//!
//! All tunnel packets share a fixed **16-byte common header**:
//!
//! ```text
//! Offset  Size  Field
//! ------  ----  -------------------------------------------------------
//! 0..2     2 B  magic      = "S2" (0x53, 0x32)
//! 2        1 B  version    = 0x01
//! 3        1 B  msg_type   = 1..=9
//! 4..8     4 B  tunnel_id  = u32 BE (0 for Register / RegisterReject)
//! 8..16    8 B  token      = u64 BE (0 for Register / RegisterReject; session auth token)
//! ```
//!
//! Message bodies immediately follow byte 16:
//! - `Register (1)`       : `[requested_port: u16 BE]` (total 18 B; `0` = relay chooses port)
//! - `RegisterAck (2)`    : `[public_port: u16 BE]` (total 18 B; `tunnel_id` & `token` in header)
//! - `KeepAlive (3)`      : `[timestamp_ms: u64 BE]` (total 24 B)
//! - `Data (4)`           : `[peer_id: u16 BE][raw UDP payload...]` (18 B framing + payload)
//! - `PeerExpired (5)`    : `[peer_id: u16 BE]` (total 18 B)
//! - `RegisterReject (6)` : `[reason: u8]` (total 17 B)
//! - `KeepAliveAck (7)`   : `[timestamp_ms: u64 BE]` (total 24 B)
//! - `Unregister (8)`     : empty body (total 16 B)
//! - `RoomMeta (9)`       : `[is_public: u8 (0|1)][raw SCSI payload (<= 512 B)...][[pw_len: u8][pw utf8 (<= 48 B)]]` (optional trailing password)
//!
//! # MTU Budget
//!
//! Survivalcraft 2.5 `Comms` caps gameplay packets at 1024 B (`COMMS_MAX_PACKET_SIZE`).
//! Encapsulated inside `Data`, total UDP payload is `18 + 1024 = 1042 B`, which leaves
//! **190 bytes of headroom** under the IPv6 minimum path MTU UDP payload ceiling (`1232 B`)
//! and avoids IP fragmentation on both IPv4 and IPv6 links.

use crate::error::TunnelError;
use crate::sc25::{COMMS_MAX_PACKET_SIZE, SCSI_MAX_BLOCK_LEN};

/// 2-byte ASCII magic identifying SC25 tunnel datagrams (`"S2"`).
pub const MAGIC: [u8; 2] = *b"S2";
/// Current tunnel binary protocol version.
pub const PROTOCOL_VERSION: u8 = 1;

/// Fixed common header size in bytes (`<= 16 B`).
pub const HEADER_LEN: usize = 16;
/// Framing size in bytes for `Data` packets (`16 B` header + `2 B` `peer_id`).
pub const DATA_HEADER_LEN: usize = HEADER_LEN + 2;
/// Exact wire length of `Register`.
pub const REGISTER_LEN: usize = HEADER_LEN + 2;
/// Exact wire length of `RegisterAck`.
pub const REGISTER_ACK_LEN: usize = HEADER_LEN + 2;
/// Exact wire length of `RegisterReject`.
pub const REGISTER_REJECT_LEN: usize = HEADER_LEN + 1;
/// Exact wire length of `KeepAlive`.
pub const KEEP_ALIVE_LEN: usize = HEADER_LEN + 8;
/// Exact wire length of `KeepAliveAck`.
pub const KEEP_ALIVE_ACK_LEN: usize = HEADER_LEN + 8;
/// Exact wire length of `Unregister`.
pub const UNREGISTER_LEN: usize = HEADER_LEN;
/// Exact wire length of `PeerExpired`.
pub const PEER_EXPIRED_LEN: usize = HEADER_LEN + 2;
/// Framing size in bytes for `RoomMeta` packets (`16 B` header + `1 B` `is_public` flag).
pub const ROOM_META_HEADER_LEN: usize = HEADER_LEN + 1;
/// Hard upper bound on `raw_scsi` bytes inside `RoomMeta` (`<= 512 B`).
pub const MAX_ROOM_META_SCSI_LEN: usize = SCSI_MAX_BLOCK_LEN;
/// Hard upper bound on UTF-8 bytes for an optional shared public room password in `RoomMeta`.
pub const MAX_PUBLIC_PASSWORD_BYTES: usize = 48;

/// Maximum encapsulated payload size that stays within IPv6 minimum MTU (1280 B) without fragmentation:
/// `1280 - 40 (IPv6) - 8 (UDP) - 18 (Data header) = 1214 B`.
pub const MTU_SAFE_PAYLOAD_LEN: usize = 1280 - 40 - 8 - DATA_HEADER_LEN;

/// Maximum raw Survivalcraft UDP datagram size accepted and forwarded by the tunnel.
///
/// Survivalcraft 2.5 `Comms` packets are `<= 1024 B`; `1400 B` provides safe headroom while
/// blocking oversized/amplified datagrams and staying within standard 1500 B Ethernet MTU.
pub const MAX_GAME_DATAGRAM_LEN: usize = 1400;

/// Hard upper bound on `Data` payload bytes accepted by the codec (alias of [`MAX_GAME_DATAGRAM_LEN`]).
pub const MAX_DATA_PAYLOAD_LEN: usize = MAX_GAME_DATAGRAM_LEN;

/// Maximum encoded wire length of any valid tunnel UDP datagram (`18 + 1400 = 1418 B`).
pub const MAX_TUNNEL_DATAGRAM_LEN: usize = DATA_HEADER_LEN + MAX_GAME_DATAGRAM_LEN;

/// `RegisterReject` reason: no free public UDP ports are available in the configured range.
pub const REJECT_REASON_POOL_EXHAUSTED: u8 = 1;
/// `RegisterReject` reason: source IP has reached its active room limit.
pub const REJECT_REASON_IP_LIMIT_REACHED: u8 = 2;
/// `RegisterReject` reason: registration request was invalid or rejected by policy.
pub const REJECT_REASON_INVALID_REQUEST: u8 = 3;
/// `RegisterReject` reason: internal server error while allocating the room.
pub const REJECT_REASON_INTERNAL_ERROR: u8 = 4;

/// Returns a short human-readable description for a [`TunnelMessage::RegisterReject`] reason code.
#[inline]
pub const fn reject_reason_str(reason: u8) -> &'static str {
    match reason {
        REJECT_REASON_POOL_EXHAUSTED => "no free public ports available",
        REJECT_REASON_IP_LIMIT_REACHED => "maximum active rooms per IP reached",
        REJECT_REASON_INVALID_REQUEST => "invalid registration request",
        REJECT_REASON_INTERNAL_ERROR => "internal relay error",
        _ => "unknown rejection reason",
    }
}

// Compile-time guarantee that a full 1024 B Survivalcraft Comms packet fits cleanly under the
// IPv6 minimum MTU ceiling with zero fragmentation, and that game datagram bounds are consistent.
const _: () = {
    assert!(HEADER_LEN <= 16);
    assert!(COMMS_MAX_PACKET_SIZE <= MTU_SAFE_PAYLOAD_LEN);
    assert!(MTU_SAFE_PAYLOAD_LEN <= MAX_GAME_DATAGRAM_LEN);
    assert!(MAX_GAME_DATAGRAM_LEN <= MAX_DATA_PAYLOAD_LEN);
    assert!(MAX_ROOM_META_SCSI_LEN == 512);
    assert!(MAX_PUBLIC_PASSWORD_BYTES <= u8::MAX as usize);
    assert!(
        ROOM_META_HEADER_LEN + MAX_ROOM_META_SCSI_LEN + 1 + MAX_PUBLIC_PASSWORD_BYTES
            <= MAX_TUNNEL_DATAGRAM_LEN
    );
};

/// Sanitizes an optional public room password: strips control characters (`< 0x20`, `0x7F`, and
/// Unicode control characters), trims outer whitespace, and limits the result to at most
/// [`MAX_PUBLIC_PASSWORD_BYTES`] UTF-8 bytes without splitting multi-byte characters.
///
/// Returns `None` if nothing remains after sanitization.
pub fn sanitize_public_password(input: &str) -> Option<String> {
    let cleaned: String = input.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(trimmed.len().min(MAX_PUBLIC_PASSWORD_BYTES));
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > MAX_PUBLIC_PASSWORD_BYTES {
            break;
        }
        out.push(ch);
    }

    let final_trimmed = out.trim_end();
    if final_trimmed.is_empty() {
        None
    } else {
        Some(final_trimmed.to_owned())
    }
}

/// Tunnel message type discriminator byte (header offset 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MsgType {
    Register = 1,
    RegisterAck = 2,
    KeepAlive = 3,
    Data = 4,
    PeerExpired = 5,
    RegisterReject = 6,
    KeepAliveAck = 7,
    Unregister = 8,
    RoomMeta = 9,
}

impl TryFrom<u8> for MsgType {
    type Error = TunnelError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Register),
            2 => Ok(Self::RegisterAck),
            3 => Ok(Self::KeepAlive),
            4 => Ok(Self::Data),
            5 => Ok(Self::PeerExpired),
            6 => Ok(Self::RegisterReject),
            7 => Ok(Self::KeepAliveAck),
            8 => Ok(Self::Unregister),
            9 => Ok(Self::RoomMeta),
            other => Err(TunnelError::UnknownMessageType(other)),
        }
    }
}

/// Representation of a UDP-over-UDP tunnel packet.
///
/// `Data` and `RoomMeta::raw_scsi` borrow their payload slices directly from the receive buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelMessage<'a> {
    /// Sent by the host agent to open a new public UDP relay endpoint.
    Register {
        /// Optional preferred public UDP port (`0` lets the relay assign any free port).
        requested_port: u16,
    },
    /// Sent by the relay to confirm tunnel creation and assign credentials + public port.
    RegisterAck {
        tunnel_id: u32,
        token: u64,
        public_port: u16,
    },
    /// Sent by the relay when a `Register` request cannot be satisfied (e.g. pool full or IP limit).
    RegisterReject { reason: u8 },
    /// Heartbeat sent by the host agent to preserve NAT bindings and keep the room alive.
    KeepAlive {
        tunnel_id: u32,
        token: u64,
        timestamp_ms: u64,
    },
    /// Heartbeat acknowledgement sent by the relay so the host can detect restarts and measure RTT.
    KeepAliveAck {
        tunnel_id: u32,
        token: u64,
        timestamp_ms: u64,
    },
    /// Sent by the host agent on clean shutdown to release its public port immediately.
    Unregister { tunnel_id: u32, token: u64 },
    /// Encapsulated raw Survivalcraft UDP datagram tagged with a relay-assigned `peer_id`.
    Data {
        tunnel_id: u32,
        token: u64,
        peer_id: u16,
        payload: &'a [u8],
    },
    /// Notifies the host agent that a remote peer timed out so its local UDP socket can be closed.
    PeerExpired {
        tunnel_id: u32,
        token: u64,
        peer_id: u16,
    },
    /// Optional opt-in room directory metadata update sent by the host agent to the relay.
    RoomMeta {
        tunnel_id: u32,
        token: u64,
        is_public: bool,
        raw_scsi: &'a [u8],
        /// Optional shared password for public listings (`None` when private or omitted).
        public_password: Option<String>,
    },
}

impl<'a> TunnelMessage<'a> {
    /// Returns the exact wire size in bytes required to encode this message.
    #[inline]
    pub fn encoded_len(&self) -> usize {
        match self {
            Self::Register { .. } => REGISTER_LEN,
            Self::RegisterAck { .. } => REGISTER_ACK_LEN,
            Self::RegisterReject { .. } => REGISTER_REJECT_LEN,
            Self::KeepAlive { .. } => KEEP_ALIVE_LEN,
            Self::KeepAliveAck { .. } => KEEP_ALIVE_ACK_LEN,
            Self::Unregister { .. } => UNREGISTER_LEN,
            Self::Data { payload, .. } => DATA_HEADER_LEN + payload.len(),
            Self::PeerExpired { .. } => PEER_EXPIRED_LEN,
            Self::RoomMeta {
                is_public,
                raw_scsi,
                public_password,
                ..
            } => {
                let pw_extra =
                    effective_public_password(*is_public, raw_scsi, public_password.as_deref())
                        .map_or(0, |pw| 1 + pw.len());
                ROOM_META_HEADER_LEN + raw_scsi.len() + pw_extra
            }
        }
    }

    /// Returns the message type discriminator.
    #[inline]
    pub const fn msg_type(&self) -> MsgType {
        match self {
            Self::Register { .. } => MsgType::Register,
            Self::RegisterAck { .. } => MsgType::RegisterAck,
            Self::RegisterReject { .. } => MsgType::RegisterReject,
            Self::KeepAlive { .. } => MsgType::KeepAlive,
            Self::KeepAliveAck { .. } => MsgType::KeepAliveAck,
            Self::Unregister { .. } => MsgType::Unregister,
            Self::Data { .. } => MsgType::Data,
            Self::PeerExpired { .. } => MsgType::PeerExpired,
            Self::RoomMeta { .. } => MsgType::RoomMeta,
        }
    }

    /// Encodes the message into a caller-provided slice without heap allocation.
    ///
    /// Returns the number of bytes written (`<= buf.len()`).
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, TunnelError> {
        encode(self, buf)
    }

    /// Encodes the message into a reusable `Vec<u8>`, clearing previous contents without
    /// reallocating when capacity is already sufficient.
    pub fn encode_to_vec(&self, out: &mut Vec<u8>) -> Result<usize, TunnelError> {
        validate_payload_bounds(self)?;
        let len = self.encoded_len();
        out.clear();
        out.resize(len, 0);
        encode(self, out.as_mut_slice())
    }

    /// Decodes a tunnel message by borrowing from `buf` with zero heap allocations.
    pub fn decode(buf: &'a [u8]) -> Result<Self, TunnelError> {
        decode(buf)
    }
}

fn effective_public_password(
    is_public: bool,
    raw_scsi: &[u8],
    public_password: Option<&str>,
) -> Option<String> {
    if !is_public || raw_scsi.is_empty() {
        return None;
    }
    public_password.and_then(sanitize_public_password)
}

fn validate_payload_bounds(msg: &TunnelMessage<'_>) -> Result<(), TunnelError> {
    match msg {
        TunnelMessage::Data { payload, .. } if payload.len() > MAX_DATA_PAYLOAD_LEN => {
            Err(TunnelError::PayloadTooLarge {
                actual: payload.len(),
                max: MAX_DATA_PAYLOAD_LEN,
            })
        }
        TunnelMessage::RoomMeta { raw_scsi, .. } if raw_scsi.len() > MAX_ROOM_META_SCSI_LEN => {
            Err(TunnelError::PayloadTooLarge {
                actual: raw_scsi.len(),
                max: MAX_ROOM_META_SCSI_LEN,
            })
        }
        _ => Ok(()),
    }
}

/// Encodes a [`TunnelMessage`] directly into `buf` without heap allocation.
pub fn encode(msg: &TunnelMessage<'_>, buf: &mut [u8]) -> Result<usize, TunnelError> {
    validate_payload_bounds(msg)?;

    let required = msg.encoded_len();
    if buf.len() < required {
        return Err(TunnelError::BufferTooSmall {
            required,
            available: buf.len(),
        });
    }

    let (tunnel_id, token) = match msg {
        TunnelMessage::Register { .. } | TunnelMessage::RegisterReject { .. } => (0, 0),
        TunnelMessage::RegisterAck {
            tunnel_id, token, ..
        }
        | TunnelMessage::KeepAlive {
            tunnel_id, token, ..
        }
        | TunnelMessage::KeepAliveAck {
            tunnel_id, token, ..
        }
        | TunnelMessage::Unregister { tunnel_id, token }
        | TunnelMessage::Data {
            tunnel_id, token, ..
        }
        | TunnelMessage::PeerExpired {
            tunnel_id, token, ..
        }
        | TunnelMessage::RoomMeta {
            tunnel_id, token, ..
        } => (*tunnel_id, *token),
    };

    buf[0..2].copy_from_slice(&MAGIC);
    buf[2] = PROTOCOL_VERSION;
    buf[3] = msg.msg_type() as u8;
    buf[4..8].copy_from_slice(&tunnel_id.to_be_bytes());
    buf[8..16].copy_from_slice(&token.to_be_bytes());

    match msg {
        TunnelMessage::Register { requested_port } => {
            buf[16..18].copy_from_slice(&requested_port.to_be_bytes());
        }
        TunnelMessage::RegisterAck { public_port, .. } => {
            buf[16..18].copy_from_slice(&public_port.to_be_bytes());
        }
        TunnelMessage::RegisterReject { reason } => {
            buf[16] = *reason;
        }
        TunnelMessage::KeepAlive { timestamp_ms, .. }
        | TunnelMessage::KeepAliveAck { timestamp_ms, .. } => {
            buf[16..24].copy_from_slice(&timestamp_ms.to_be_bytes());
        }
        TunnelMessage::Unregister { .. } => {}
        TunnelMessage::Data {
            peer_id, payload, ..
        } => {
            buf[16..18].copy_from_slice(&peer_id.to_be_bytes());
            buf[18..18 + payload.len()].copy_from_slice(payload);
        }
        TunnelMessage::PeerExpired { peer_id, .. } => {
            buf[16..18].copy_from_slice(&peer_id.to_be_bytes());
        }
        TunnelMessage::RoomMeta {
            is_public,
            raw_scsi,
            public_password,
            ..
        } => {
            buf[16] = u8::from(*is_public);
            let scsi_end = ROOM_META_HEADER_LEN + raw_scsi.len();
            buf[ROOM_META_HEADER_LEN..scsi_end].copy_from_slice(raw_scsi);
            if let Some(pw) =
                effective_public_password(*is_public, raw_scsi, public_password.as_deref())
            {
                let pw_bytes = pw.as_bytes();
                buf[scsi_end] = pw_bytes.len() as u8;
                buf[scsi_end + 1..scsi_end + 1 + pw_bytes.len()].copy_from_slice(pw_bytes);
            }
        }
    }

    Ok(required)
}

/// Decodes a [`TunnelMessage`] from `buf` without heap allocation.
pub fn decode(buf: &[u8]) -> Result<TunnelMessage<'_>, TunnelError> {
    if buf.len() < HEADER_LEN {
        return Err(TunnelError::Truncated {
            expected: HEADER_LEN,
            available: buf.len(),
        });
    }

    let magic = [buf[0], buf[1]];
    if magic != MAGIC {
        return Err(TunnelError::InvalidMagic(magic));
    }

    let version = buf[2];
    if version != PROTOCOL_VERSION {
        return Err(TunnelError::UnsupportedVersion(version));
    }

    let msg_type = MsgType::try_from(buf[3])?;
    let tunnel_id = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let token = u64::from_be_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);

    match msg_type {
        MsgType::Register => {
            check_exact_len(buf.len(), REGISTER_LEN)?;
            let requested_port = u16::from_be_bytes([buf[16], buf[17]]);
            Ok(TunnelMessage::Register { requested_port })
        }
        MsgType::RegisterAck => {
            check_exact_len(buf.len(), REGISTER_ACK_LEN)?;
            let public_port = u16::from_be_bytes([buf[16], buf[17]]);
            Ok(TunnelMessage::RegisterAck {
                tunnel_id,
                token,
                public_port,
            })
        }
        MsgType::RegisterReject => {
            check_exact_len(buf.len(), REGISTER_REJECT_LEN)?;
            Ok(TunnelMessage::RegisterReject { reason: buf[16] })
        }
        MsgType::KeepAlive => {
            check_exact_len(buf.len(), KEEP_ALIVE_LEN)?;
            let timestamp_ms = u64::from_be_bytes([
                buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
            ]);
            Ok(TunnelMessage::KeepAlive {
                tunnel_id,
                token,
                timestamp_ms,
            })
        }
        MsgType::KeepAliveAck => {
            check_exact_len(buf.len(), KEEP_ALIVE_ACK_LEN)?;
            let timestamp_ms = u64::from_be_bytes([
                buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
            ]);
            Ok(TunnelMessage::KeepAliveAck {
                tunnel_id,
                token,
                timestamp_ms,
            })
        }
        MsgType::Unregister => {
            check_exact_len(buf.len(), UNREGISTER_LEN)?;
            Ok(TunnelMessage::Unregister { tunnel_id, token })
        }
        MsgType::Data => {
            if buf.len() < DATA_HEADER_LEN {
                return Err(TunnelError::Truncated {
                    expected: DATA_HEADER_LEN,
                    available: buf.len(),
                });
            }
            let payload = &buf[DATA_HEADER_LEN..];
            if payload.len() > MAX_DATA_PAYLOAD_LEN {
                return Err(TunnelError::PayloadTooLarge {
                    actual: payload.len(),
                    max: MAX_DATA_PAYLOAD_LEN,
                });
            }
            let peer_id = u16::from_be_bytes([buf[16], buf[17]]);
            Ok(TunnelMessage::Data {
                tunnel_id,
                token,
                peer_id,
                payload,
            })
        }
        MsgType::PeerExpired => {
            check_exact_len(buf.len(), PEER_EXPIRED_LEN)?;
            let peer_id = u16::from_be_bytes([buf[16], buf[17]]);
            Ok(TunnelMessage::PeerExpired {
                tunnel_id,
                token,
                peer_id,
            })
        }
        MsgType::RoomMeta => {
            if buf.len() < ROOM_META_HEADER_LEN {
                return Err(TunnelError::Truncated {
                    expected: ROOM_META_HEADER_LEN,
                    available: buf.len(),
                });
            }
            let is_public = match buf[16] {
                0 => false,
                1 => true,
                other => return Err(TunnelError::InvalidFlag(other)),
            };
            let body = &buf[ROOM_META_HEADER_LEN..];
            if body.is_empty() {
                return Ok(TunnelMessage::RoomMeta {
                    tunnel_id,
                    token,
                    is_public,
                    raw_scsi: body,
                    public_password: None,
                });
            }

            match crate::sc25::scsi_prefix_len(body) {
                Ok(scsi_len) => {
                    if scsi_len > MAX_ROOM_META_SCSI_LEN {
                        return Err(TunnelError::PayloadTooLarge {
                            actual: scsi_len,
                            max: MAX_ROOM_META_SCSI_LEN,
                        });
                    }
                    let raw_scsi = &body[..scsi_len];
                    let tail = &body[scsi_len..];
                    let public_password = decode_optional_public_password(
                        tail,
                        ROOM_META_HEADER_LEN + scsi_len,
                        buf.len(),
                    )?;
                    Ok(TunnelMessage::RoomMeta {
                        tunnel_id,
                        token,
                        is_public,
                        raw_scsi,
                        public_password: if is_public { public_password } else { None },
                    })
                }
                Err(_) => {
                    if body.len() > MAX_ROOM_META_SCSI_LEN {
                        return Err(TunnelError::PayloadTooLarge {
                            actual: body.len(),
                            max: MAX_ROOM_META_SCSI_LEN,
                        });
                    }
                    Ok(TunnelMessage::RoomMeta {
                        tunnel_id,
                        token,
                        is_public,
                        raw_scsi: body,
                        public_password: None,
                    })
                }
            }
        }
    }
}

fn decode_optional_public_password(
    tail: &[u8],
    prefix_len: usize,
    total_len: usize,
) -> Result<Option<String>, TunnelError> {
    if tail.is_empty() {
        return Ok(None);
    }
    let pw_len = usize::from(tail[0]);
    if pw_len > MAX_PUBLIC_PASSWORD_BYTES {
        return Err(TunnelError::PayloadTooLarge {
            actual: pw_len,
            max: MAX_PUBLIC_PASSWORD_BYTES,
        });
    }
    let expected_tail = 1 + pw_len;
    if tail.len() < expected_tail {
        return Err(TunnelError::Truncated {
            expected: prefix_len + expected_tail,
            available: total_len,
        });
    }
    if tail.len() > expected_tail {
        return Err(TunnelError::TrailingBytes {
            expected: prefix_len + expected_tail,
            actual: total_len,
        });
    }
    if pw_len == 0 {
        return Ok(None);
    }
    let raw_pw =
        core::str::from_utf8(&tail[1..1 + pw_len]).map_err(|_| TunnelError::InvalidUtf8)?;
    Ok(sanitize_public_password(raw_pw))
}

fn check_exact_len(actual: usize, expected: usize) -> Result<(), TunnelError> {
    if actual < expected {
        return Err(TunnelError::Truncated {
            expected,
            available: actual,
        });
    }
    if actual > expected {
        return Err(TunnelError::TrailingBytes { expected, actual });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::sc25::{build_scdq, DiscoveryFlag};

    #[test]
    fn round_trip_all_message_variants_zero_alloc() {
        let scdq = build_scdq(DiscoveryFlag::Directed, 123.456).unwrap();
        let messages = [
            TunnelMessage::Register {
                requested_port: 40200,
            },
            TunnelMessage::RegisterAck {
                tunnel_id: 0x0102_0304,
                token: 0xCAFE_BABE_DEAD_BEEF,
                public_port: 45123,
            },
            TunnelMessage::RegisterReject {
                reason: REJECT_REASON_POOL_EXHAUSTED,
            },
            TunnelMessage::RegisterReject {
                reason: REJECT_REASON_IP_LIMIT_REACHED,
            },
            TunnelMessage::KeepAlive {
                tunnel_id: 42,
                token: 9_999_999_999,
                timestamp_ms: 1_765_928_708_123,
            },
            TunnelMessage::KeepAliveAck {
                tunnel_id: 42,
                token: 9_999_999_999,
                timestamp_ms: 1_765_928_708_123,
            },
            TunnelMessage::Unregister {
                tunnel_id: 0xABCD_1234,
                token: 0x0123_4567_89AB_CDEF,
            },
            TunnelMessage::Data {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                peer_id: 513,
                payload: &scdq,
            },
            TunnelMessage::Data {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                peer_id: 0,
                payload: &[],
            },
            TunnelMessage::PeerExpired {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                peer_id: 513,
            },
            TunnelMessage::RoomMeta {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                is_public: true,
                raw_scsi: &scdq,
                public_password: None,
            },
            TunnelMessage::RoomMeta {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                is_public: false,
                raw_scsi: &[],
                public_password: None,
            },
        ];

        let mut stack_buf = [0u8; 2048];
        for msg in messages {
            let written = encode(&msg, &mut stack_buf).unwrap();
            assert_eq!(written, msg.encoded_len());
            let decoded = decode(&stack_buf[..written]).unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn max_game_datagram_boundary_accepted_and_over_limit_rejected() {
        let exact_max = vec![0x5A_u8; MAX_GAME_DATAGRAM_LEN];
        let mut wire = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
        let msg = TunnelMessage::Data {
            tunnel_id: 11,
            token: 22,
            peer_id: 33,
            payload: &exact_max,
        };
        let written = encode(&msg, &mut wire).unwrap();
        assert_eq!(written, MAX_TUNNEL_DATAGRAM_LEN);
        assert_eq!(decode(&wire[..written]).unwrap(), msg);

        let too_large = vec![0x5A_u8; MAX_GAME_DATAGRAM_LEN + 1];
        let mut big_buf = vec![0u8; DATA_HEADER_LEN + too_large.len()];
        assert_eq!(
            encode(
                &TunnelMessage::Data {
                    tunnel_id: 11,
                    token: 22,
                    peer_id: 33,
                    payload: &too_large,
                },
                &mut big_buf
            ),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_GAME_DATAGRAM_LEN + 1,
                max: MAX_GAME_DATAGRAM_LEN,
            })
        );
    }

    #[test]
    fn control_messages_reject_truncation_and_trailing_bytes() {
        let control_msgs = [
            TunnelMessage::RegisterReject {
                reason: REJECT_REASON_POOL_EXHAUSTED,
            },
            TunnelMessage::KeepAliveAck {
                tunnel_id: 1,
                token: 2,
                timestamp_ms: 999,
            },
            TunnelMessage::Unregister {
                tunnel_id: 1,
                token: 2,
            },
        ];

        let mut buf = [0u8; 64];
        for msg in control_msgs {
            let len = encode(&msg, &mut buf).unwrap();
            for cut in 0..len {
                assert!(matches!(
                    decode(&buf[..cut]),
                    Err(TunnelError::Truncated { .. })
                ));
            }
            buf[len] = 0xAA;
            assert_eq!(
                decode(&buf[..=len]),
                Err(TunnelError::TrailingBytes {
                    expected: len,
                    actual: len + 1,
                })
            );
        }
    }

    #[test]
    fn reject_reason_descriptions_cover_known_and_unknown() {
        assert!(!reject_reason_str(REJECT_REASON_POOL_EXHAUSTED).is_empty());
        assert!(!reject_reason_str(REJECT_REASON_IP_LIMIT_REACHED).is_empty());
        assert!(!reject_reason_str(REJECT_REASON_INVALID_REQUEST).is_empty());
        assert!(!reject_reason_str(REJECT_REASON_INTERNAL_ERROR).is_empty());
        assert_eq!(reject_reason_str(255), "unknown rejection reason");
    }

    #[test]
    fn max_comms_packet_fits_well_below_ipv6_mtu() {
        let raw_comms = [0xAB_u8; COMMS_MAX_PACKET_SIZE];
        let msg = TunnelMessage::Data {
            tunnel_id: 1,
            token: 2,
            peer_id: 3,
            payload: &raw_comms,
        };
        let mut buf = [0u8; 1500];
        let written = msg.encode(&mut buf).unwrap();
        assert_eq!(written, DATA_HEADER_LEN + COMMS_MAX_PACKET_SIZE);
        // IPv6 header (40) + UDP header (8) + tunnel datagram < 1280
        assert!(40 + 8 + written < 1280);

        let decoded = TunnelMessage::decode(&buf[..written]).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn reusable_vec_encoding_does_not_reallocate_when_sized() {
        let mut reusable = Vec::with_capacity(128);
        let initial_cap = reusable.capacity();

        let msg1 = TunnelMessage::KeepAlive {
            tunnel_id: 1,
            token: 2,
            timestamp_ms: 3,
        };
        let n1 = msg1.encode_to_vec(&mut reusable).unwrap();
        assert_eq!(n1, KEEP_ALIVE_LEN);
        assert_eq!(reusable.capacity(), initial_cap);
        assert_eq!(decode(&reusable).unwrap(), msg1);

        let msg2 = TunnelMessage::PeerExpired {
            tunnel_id: 1,
            token: 2,
            peer_id: 99,
        };
        let n2 = msg2.encode_to_vec(&mut reusable).unwrap();
        assert_eq!(n2, PEER_EXPIRED_LEN);
        assert_eq!(reusable.capacity(), initial_cap);
        assert_eq!(decode(&reusable).unwrap(), msg2);

        let msg3 = TunnelMessage::Unregister {
            tunnel_id: 1,
            token: 2,
        };
        let n3 = msg3.encode_to_vec(&mut reusable).unwrap();
        assert_eq!(n3, UNREGISTER_LEN);
        assert_eq!(reusable.capacity(), initial_cap);
        assert_eq!(decode(&reusable).unwrap(), msg3);
    }

    #[test]
    fn rejects_invalid_magic_version_type_truncation_and_overflow() {
        let mut buf = [0u8; 64];
        let len = encode(
            &TunnelMessage::RegisterAck {
                tunnel_id: 1,
                token: 2,
                public_port: 40200,
            },
            &mut buf,
        )
        .unwrap();

        // Every truncation fails cleanly
        for cut in 0..len {
            assert!(matches!(
                decode(&buf[..cut]),
                Err(TunnelError::Truncated { .. })
            ));
        }

        // Trailing bytes on fixed control packet
        buf[len] = 0xFF;
        assert_eq!(
            decode(&buf[..=len]),
            Err(TunnelError::TrailingBytes {
                expected: REGISTER_ACK_LEN,
                actual: REGISTER_ACK_LEN + 1,
            })
        );

        // Invalid magic
        let mut bad = buf[..len].to_vec();
        bad[0..2].copy_from_slice(b"NO");
        assert_eq!(decode(&bad), Err(TunnelError::InvalidMagic(*b"NO")));

        // Unsupported version
        let mut bad = buf[..len].to_vec();
        bad[2] = 99;
        assert_eq!(decode(&bad), Err(TunnelError::UnsupportedVersion(99)));

        // Unknown message type
        let mut bad = buf[..len].to_vec();
        bad[3] = 0xFE;
        assert_eq!(decode(&bad), Err(TunnelError::UnknownMessageType(0xFE)));

        // Buffer too small on encode
        let mut tiny = [0u8; 8];
        assert_eq!(
            encode(&TunnelMessage::Register { requested_port: 0 }, &mut tiny),
            Err(TunnelError::BufferTooSmall {
                required: REGISTER_LEN,
                available: 8,
            })
        );

        // Oversized Data payload on encode and decode
        let huge = vec![0u8; MAX_DATA_PAYLOAD_LEN + 1];
        let mut out = vec![0u8; DATA_HEADER_LEN + huge.len()];
        assert_eq!(
            encode(
                &TunnelMessage::Data {
                    tunnel_id: 1,
                    token: 2,
                    peer_id: 3,
                    payload: &huge,
                },
                &mut out
            ),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_DATA_PAYLOAD_LEN + 1,
                max: MAX_DATA_PAYLOAD_LEN,
            })
        );

        // Craft oversized Data packet directly for decode
        out[0..2].copy_from_slice(&MAGIC);
        out[2] = PROTOCOL_VERSION;
        out[3] = MsgType::Data as u8;
        assert_eq!(
            decode(&out),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_DATA_PAYLOAD_LEN + 1,
                max: MAX_DATA_PAYLOAD_LEN,
            })
        );
    }

    #[test]
    fn room_meta_bounds_invalid_flag_and_truncation() {
        let exact_max = [0x42_u8; MAX_ROOM_META_SCSI_LEN];
        let mut wire = [0u8; ROOM_META_HEADER_LEN + MAX_ROOM_META_SCSI_LEN + 4];
        let msg = TunnelMessage::RoomMeta {
            tunnel_id: 0x1234_5678,
            token: 0xDEAD_BEEF_CAFE_BABE,
            is_public: true,
            raw_scsi: &exact_max,
            public_password: None,
        };
        let written = encode(&msg, &mut wire).unwrap();
        assert_eq!(written, ROOM_META_HEADER_LEN + MAX_ROOM_META_SCSI_LEN);
        assert_eq!(decode(&wire[..written]).unwrap(), msg);

        // Truncated right before is_public flag byte
        assert_eq!(
            decode(&wire[..HEADER_LEN]),
            Err(TunnelError::Truncated {
                expected: ROOM_META_HEADER_LEN,
                available: HEADER_LEN,
            })
        );

        // Invalid boolean flag byte (> 1)
        let mut bad_flag = wire[..ROOM_META_HEADER_LEN].to_vec();
        bad_flag[16] = 2;
        assert_eq!(decode(&bad_flag), Err(TunnelError::InvalidFlag(2)));

        // Oversized raw_scsi on encode and decode
        let oversized = vec![0x99_u8; MAX_ROOM_META_SCSI_LEN + 1];
        let mut big_buf = vec![0u8; ROOM_META_HEADER_LEN + oversized.len()];
        assert_eq!(
            encode(
                &TunnelMessage::RoomMeta {
                    tunnel_id: 1,
                    token: 2,
                    is_public: true,
                    raw_scsi: &oversized,
                    public_password: None,
                },
                &mut big_buf
            ),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_ROOM_META_SCSI_LEN + 1,
                max: MAX_ROOM_META_SCSI_LEN,
            })
        );

        big_buf[0..2].copy_from_slice(&MAGIC);
        big_buf[2] = PROTOCOL_VERSION;
        big_buf[3] = MsgType::RoomMeta as u8;
        big_buf[16] = 1;
        assert_eq!(
            decode(&big_buf),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_ROOM_META_SCSI_LEN + 1,
                max: MAX_ROOM_META_SCSI_LEN,
            })
        );
    }

    #[test]
    fn room_meta_public_password_roundtrip_legacy_compat_and_sanitization() {
        use crate::sc25::{
            encode_scsi, ServerInfo, FLAG_PASSWORD_REQUIRED, PROTOCOL_VERSION as SC25_PROTO,
        };

        let sample_info = ServerInfo {
            echo_time: 123.5,
            protocol: SC25_PROTO,
            game_version: "2.5.42.0".to_owned(),
            instance_name: "MundoPublico".to_owned(),
            server_guid: [0x11; 16],
            motd: "Hola".to_owned(),
            host_name: "Anfitrion".to_owned(),
            game_mode: 2,
            current_players: 1,
            max_players: 8,
            flags: FLAG_PASSWORD_REQUIRED,
            connect_nonce: [0x22; 16],
        };
        let mut scsi = Vec::new();
        encode_scsi(&sample_info, &mut scsi).unwrap();

        let mut wire = [0u8; 1024];

        // 1. Roundtrip with Some("1234")
        let with_pw = TunnelMessage::RoomMeta {
            tunnel_id: 0xAA00_BB11,
            token: 0x0102_0304_0506_0708,
            is_public: true,
            raw_scsi: &scsi,
            public_password: Some("1234".to_owned()),
        };
        let n_pw = encode(&with_pw, &mut wire).unwrap();
        assert_eq!(n_pw, ROOM_META_HEADER_LEN + scsi.len() + 1 + 4);
        assert_eq!(decode(&wire[..n_pw]).unwrap(), with_pw);

        // 2. Roundtrip with None -> identical to v0.2.0 wire layout (no trailing byte)
        let without_pw = TunnelMessage::RoomMeta {
            tunnel_id: 0xAA00_BB11,
            token: 0x0102_0304_0506_0708,
            is_public: true,
            raw_scsi: &scsi,
            public_password: None,
        };
        let n_legacy = encode(&without_pw, &mut wire).unwrap();
        assert_eq!(n_legacy, ROOM_META_HEADER_LEN + scsi.len());
        let legacy_wire = wire[..n_legacy].to_vec();
        assert_eq!(decode(&legacy_wire).unwrap(), without_pw);

        // 3. Explicit v0.2.0 payload with trailing length 0 also decodes as None
        let mut with_zero_len = legacy_wire.clone();
        with_zero_len.push(0);
        assert_eq!(decode(&with_zero_len).unwrap(), without_pw);

        // 4. Control characters, outer whitespace, and oversized passwords are sanitized on encode
        let dirty_pw = format!("  \x00ab\x1F\x7F{}  ", "x".repeat(60));
        let dirty_msg = TunnelMessage::RoomMeta {
            tunnel_id: 7,
            token: 9,
            is_public: true,
            raw_scsi: &scsi,
            public_password: Some(dirty_pw),
        };
        let n_dirty = encode(&dirty_msg, &mut wire).unwrap();
        let decoded_dirty = decode(&wire[..n_dirty]).unwrap();
        let expected_clean = format!("ab{}", "x".repeat(MAX_PUBLIC_PASSWORD_BYTES - 2));
        assert_eq!(
            decoded_dirty,
            TunnelMessage::RoomMeta {
                tunnel_id: 7,
                token: 9,
                is_public: true,
                raw_scsi: &scsi,
                public_password: Some(expected_clean),
            }
        );

        // 5. Only control chars/whitespace encodes as None (no password written)
        let empty_after_clean = TunnelMessage::RoomMeta {
            tunnel_id: 7,
            token: 9,
            is_public: true,
            raw_scsi: &scsi,
            public_password: Some("  \r\n\t\x00\x7F  ".to_owned()),
        };
        let n_empty = encode(&empty_after_clean, &mut wire).unwrap();
        assert_eq!(n_empty, ROOM_META_HEADER_LEN + scsi.len());
        assert_eq!(
            decode(&wire[..n_empty]).unwrap(),
            TunnelMessage::RoomMeta {
                tunnel_id: 7,
                token: 9,
                is_public: true,
                raw_scsi: &scsi,
                public_password: None,
            }
        );

        // 6. Wire password length > MAX_PUBLIC_PASSWORD_BYTES is rejected on decode
        let mut wire_oversized_pw = legacy_wire.clone();
        wire_oversized_pw.push((MAX_PUBLIC_PASSWORD_BYTES + 1) as u8);
        wire_oversized_pw.extend(std::iter::repeat_n(b'a', MAX_PUBLIC_PASSWORD_BYTES + 1));
        assert_eq!(
            decode(&wire_oversized_pw),
            Err(TunnelError::PayloadTooLarge {
                actual: MAX_PUBLIC_PASSWORD_BYTES + 1,
                max: MAX_PUBLIC_PASSWORD_BYTES,
            })
        );

        // 7. Truncated password field on wire is rejected
        let mut wire_trunc_pw = legacy_wire.clone();
        wire_trunc_pw.push(4);
        wire_trunc_pw.extend_from_slice(b"12");
        assert!(matches!(
            decode(&wire_trunc_pw),
            Err(TunnelError::Truncated { .. })
        ));

        // 8. Trailing bytes after password field are rejected
        let mut wire_trailing_pw = legacy_wire.clone();
        wire_trailing_pw.push(2);
        wire_trailing_pw.extend_from_slice(b"12EXTRA");
        assert!(matches!(
            decode(&wire_trailing_pw),
            Err(TunnelError::TrailingBytes { .. })
        ));

        // 9. Invalid UTF-8 in password field is rejected
        let mut wire_bad_utf8 = legacy_wire.clone();
        wire_bad_utf8.push(2);
        wire_bad_utf8.extend_from_slice(&[0xFF, 0xFE]);
        assert_eq!(decode(&wire_bad_utf8), Err(TunnelError::InvalidUtf8));

        // 10. Raw wire control characters in password are sanitized on decode
        let mut wire_ctrl_pw = legacy_wire;
        wire_ctrl_pw.push(6);
        wire_ctrl_pw.extend_from_slice(b" 1\x002\x7F ");
        assert_eq!(
            decode(&wire_ctrl_pw).unwrap(),
            TunnelMessage::RoomMeta {
                tunnel_id: 0xAA00_BB11,
                token: 0x0102_0304_0506_0708,
                is_public: true,
                raw_scsi: &scsi,
                public_password: Some("12".to_owned()),
            }
        );

        // 11. Multi-byte UTF-8 truncation respects character boundaries
        let utf8_pw = "á".repeat(30); // 60 bytes (2 bytes per char)
        let sanitized_utf8 = sanitize_public_password(&utf8_pw).unwrap();
        assert_eq!(sanitized_utf8.len(), 48);
        assert_eq!(sanitized_utf8.chars().count(), 24);
    }
}
