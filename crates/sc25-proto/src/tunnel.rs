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
//! - `RoomMeta (9)`       : `[is_public: u8 (0|1)][raw SCSI payload (<= 512 B)...]` (17 B framing + payload)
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
    assert!(ROOM_META_HEADER_LEN + MAX_ROOM_META_SCSI_LEN <= MAX_TUNNEL_DATAGRAM_LEN);
};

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

/// Zero-allocation representation of a UDP-over-UDP tunnel packet.
///
/// `Data` borrows its raw UDP payload slice directly from the receive buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    },
}

impl<'a> TunnelMessage<'a> {
    /// Returns the exact wire size in bytes required to encode this message.
    #[inline]
    pub const fn encoded_len(&self) -> usize {
        match self {
            Self::Register { .. } => REGISTER_LEN,
            Self::RegisterAck { .. } => REGISTER_ACK_LEN,
            Self::RegisterReject { .. } => REGISTER_REJECT_LEN,
            Self::KeepAlive { .. } => KEEP_ALIVE_LEN,
            Self::KeepAliveAck { .. } => KEEP_ALIVE_ACK_LEN,
            Self::Unregister { .. } => UNREGISTER_LEN,
            Self::Data { payload, .. } => DATA_HEADER_LEN + payload.len(),
            Self::PeerExpired { .. } => PEER_EXPIRED_LEN,
            Self::RoomMeta { raw_scsi, .. } => ROOM_META_HEADER_LEN + raw_scsi.len(),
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

    let (tunnel_id, token) = match *msg {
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
        } => (tunnel_id, token),
    };

    buf[0..2].copy_from_slice(&MAGIC);
    buf[2] = PROTOCOL_VERSION;
    buf[3] = msg.msg_type() as u8;
    buf[4..8].copy_from_slice(&tunnel_id.to_be_bytes());
    buf[8..16].copy_from_slice(&token.to_be_bytes());

    match *msg {
        TunnelMessage::Register { requested_port } => {
            buf[16..18].copy_from_slice(&requested_port.to_be_bytes());
        }
        TunnelMessage::RegisterAck { public_port, .. } => {
            buf[16..18].copy_from_slice(&public_port.to_be_bytes());
        }
        TunnelMessage::RegisterReject { reason } => {
            buf[16] = reason;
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
            ..
        } => {
            buf[16] = u8::from(is_public);
            buf[ROOM_META_HEADER_LEN..ROOM_META_HEADER_LEN + raw_scsi.len()]
                .copy_from_slice(raw_scsi);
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
            let raw_scsi = &buf[ROOM_META_HEADER_LEN..];
            if raw_scsi.len() > MAX_ROOM_META_SCSI_LEN {
                return Err(TunnelError::PayloadTooLarge {
                    actual: raw_scsi.len(),
                    max: MAX_ROOM_META_SCSI_LEN,
                });
            }
            Ok(TunnelMessage::RoomMeta {
                tunnel_id,
                token,
                is_public,
                raw_scsi,
            })
        }
    }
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
            },
            TunnelMessage::RoomMeta {
                tunnel_id: 7,
                token: 0x1122_3344_5566_7788,
                is_public: false,
                raw_scsi: &[],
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
}
