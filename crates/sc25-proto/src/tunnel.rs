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
//! 3        1 B  msg_type   = 1..=5
//! 4..8     4 B  tunnel_id  = u32 BE (0 for initial Register)
//! 8..16    8 B  token      = u64 BE (0 for initial Register; session auth token)
//! ```
//!
//! Message bodies immediately follow byte 16:
//! - `Register (1)`    : `[requested_port: u16 BE]` (total 18 B; `0` = relay chooses port)
//! - `RegisterAck (2)` : `[public_port: u16 BE]` (total 18 B; `tunnel_id` & `token` in header)
//! - `KeepAlive (3)`   : `[timestamp_ms: u64 BE]` (total 24 B)
//! - `Data (4)`        : `[peer_id: u16 BE][raw UDP payload...]` (18 B framing + payload)
//! - `PeerExpired (5)` : `[peer_id: u16 BE]` (total 18 B)
//!
//! # MTU Budget
//!
//! Survivalcraft 2.5 `Comms` caps gameplay packets at 1024 B (`COMMS_MAX_PACKET_SIZE`).
//! Encapsulated inside `Data`, total UDP payload is `18 + 1024 = 1042 B`, which leaves
//! **190 bytes of headroom** under the IPv6 minimum path MTU UDP payload ceiling (`1232 B`)
//! and avoids IP fragmentation on both IPv4 and IPv6 links.

use crate::error::TunnelError;
use crate::sc25::COMMS_MAX_PACKET_SIZE;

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
/// Exact wire length of `KeepAlive`.
pub const KEEP_ALIVE_LEN: usize = HEADER_LEN + 8;
/// Exact wire length of `PeerExpired`.
pub const PEER_EXPIRED_LEN: usize = HEADER_LEN + 2;

/// Maximum encapsulated payload size that stays within IPv6 minimum MTU (1280 B) without fragmentation:
/// `1280 - 40 (IPv6) - 8 (UDP) - 18 (Data header) = 1214 B`.
pub const MTU_SAFE_PAYLOAD_LEN: usize = 1280 - 40 - 8 - DATA_HEADER_LEN;

/// Hard upper bound on `Data` payload bytes accepted by the codec.
pub const MAX_DATA_PAYLOAD_LEN: usize = 4096;

// Compile-time guarantee that a full 1024 B Survivalcraft Comms packet fits cleanly under the
// IPv6 minimum MTU ceiling with zero fragmentation.
const _: () = {
    assert!(HEADER_LEN <= 16);
    assert!(COMMS_MAX_PACKET_SIZE <= MTU_SAFE_PAYLOAD_LEN);
    assert!(MTU_SAFE_PAYLOAD_LEN <= MAX_DATA_PAYLOAD_LEN);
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
    /// Bidirectional heartbeat preserving NAT bindings and measuring tunnel RTT.
    KeepAlive {
        tunnel_id: u32,
        token: u64,
        timestamp_ms: u64,
    },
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
}

impl<'a> TunnelMessage<'a> {
    /// Returns the exact wire size in bytes required to encode this message.
    #[inline]
    pub const fn encoded_len(&self) -> usize {
        match self {
            Self::Register { .. } => REGISTER_LEN,
            Self::RegisterAck { .. } => REGISTER_ACK_LEN,
            Self::KeepAlive { .. } => KEEP_ALIVE_LEN,
            Self::Data { payload, .. } => DATA_HEADER_LEN + payload.len(),
            Self::PeerExpired { .. } => PEER_EXPIRED_LEN,
        }
    }

    /// Returns the message type discriminator.
    #[inline]
    pub const fn msg_type(&self) -> MsgType {
        match self {
            Self::Register { .. } => MsgType::Register,
            Self::RegisterAck { .. } => MsgType::RegisterAck,
            Self::KeepAlive { .. } => MsgType::KeepAlive,
            Self::Data { .. } => MsgType::Data,
            Self::PeerExpired { .. } => MsgType::PeerExpired,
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
        let len = self.encoded_len();
        if let Self::Data { payload, .. } = self {
            if payload.len() > MAX_DATA_PAYLOAD_LEN {
                return Err(TunnelError::PayloadTooLarge {
                    actual: payload.len(),
                    max: MAX_DATA_PAYLOAD_LEN,
                });
            }
        }
        out.clear();
        out.resize(len, 0);
        encode(self, out.as_mut_slice())
    }

    /// Decodes a tunnel message by borrowing from `buf` with zero heap allocations.
    pub fn decode(buf: &'a [u8]) -> Result<Self, TunnelError> {
        decode(buf)
    }
}

/// Encodes a [`TunnelMessage`] directly into `buf` without heap allocation.
pub fn encode(msg: &TunnelMessage<'_>, buf: &mut [u8]) -> Result<usize, TunnelError> {
    if let TunnelMessage::Data { payload, .. } = msg {
        if payload.len() > MAX_DATA_PAYLOAD_LEN {
            return Err(TunnelError::PayloadTooLarge {
                actual: payload.len(),
                max: MAX_DATA_PAYLOAD_LEN,
            });
        }
    }

    let required = msg.encoded_len();
    if buf.len() < required {
        return Err(TunnelError::BufferTooSmall {
            required,
            available: buf.len(),
        });
    }

    let (tunnel_id, token) = match *msg {
        TunnelMessage::Register { .. } => (0, 0),
        TunnelMessage::RegisterAck {
            tunnel_id, token, ..
        }
        | TunnelMessage::KeepAlive {
            tunnel_id, token, ..
        }
        | TunnelMessage::Data {
            tunnel_id, token, ..
        }
        | TunnelMessage::PeerExpired {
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
        TunnelMessage::KeepAlive { timestamp_ms, .. } => {
            buf[16..24].copy_from_slice(&timestamp_ms.to_be_bytes());
        }
        TunnelMessage::Data {
            peer_id, payload, ..
        } => {
            buf[16..18].copy_from_slice(&peer_id.to_be_bytes());
            buf[18..18 + payload.len()].copy_from_slice(payload);
        }
        TunnelMessage::PeerExpired { peer_id, .. } => {
            buf[16..18].copy_from_slice(&peer_id.to_be_bytes());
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
            TunnelMessage::KeepAlive {
                tunnel_id: 42,
                token: 9_999_999_999,
                timestamp_ms: 1_765_928_708_123,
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
}
