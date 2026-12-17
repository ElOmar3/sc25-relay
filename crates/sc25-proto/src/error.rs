use core::fmt;

/// Errors produced when encoding or decoding native Survivalcraft 2.5 UDP packets (`SCDQ`/`SCSI`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sc25Error {
    /// `EchoTime` must be a finite IEEE-754 `f64` (neither NaN nor +/-Infinity).
    NonFiniteEchoTime,
    /// Incoming datagram exceeds the maximum supported Survivalcraft `Comms` packet size.
    PacketTooLarge { actual: usize, max: usize },
    /// Datagram ended before a required field could be read.
    Truncated {
        field: &'static str,
        expected: usize,
        available: usize,
    },
    /// First byte did not match expected Comms packet type (e.g. `0x01` Raw).
    InvalidCommsPacketType { actual: u8, expected: u8 },
    /// Second byte did not match expected Comms message ID (`0x06` SCDQ / `0x07` SCSI).
    InvalidCommsMessageId { actual: u8, expected: u8 },
    /// 4-byte ASCII magic did not match (`"SCDQ"` or `"SCSI"`).
    InvalidMagic { actual: [u8; 4], expected: [u8; 4] },
    /// Unsupported `SCDQ` query version (expected `1`).
    UnsupportedQueryVersion(u8),
    /// Invalid `SCDQ` discovery flag (expected `0` directed or `1` LAN).
    InvalidDiscoveryFlag(u8),
    /// Unsupported `SCSI` `InfoVersion` (expected `1`).
    UnsupportedInfoVersion(u8),
    /// Malformed or overflowing 7-bit encoded integer (.NET `Read7BitEncodedInt`).
    InvalidVarint,
    /// A length-prefixed string exceeded its defensive byte limit.
    StringTooLong {
        field: &'static str,
        len: usize,
        max: usize,
    },
    /// A string field did not contain valid UTF-8.
    InvalidUtf8 { field: &'static str },
    /// Unexpected trailing bytes remained after the end of a complete packet.
    TrailingBytes { count: usize },
}

impl fmt::Display for Sc25Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteEchoTime => write!(f, "echo_time must be a finite f64"),
            Self::PacketTooLarge { actual, max } => {
                write!(f, "packet too large: {actual} bytes (max {max})")
            }
            Self::Truncated {
                field,
                expected,
                available,
            } => write!(
                f,
                "truncated packet while reading {field}: need {expected} bytes, only {available} available"
            ),
            Self::InvalidCommsPacketType { actual, expected } => write!(
                f,
                "invalid Comms packet type: got 0x{actual:02X}, expected 0x{expected:02X}"
            ),
            Self::InvalidCommsMessageId { actual, expected } => write!(
                f,
                "invalid Comms message ID: got 0x{actual:02X}, expected 0x{expected:02X}"
            ),
            Self::InvalidMagic { actual, expected } => write!(
                f,
                "invalid magic bytes: got {:02X?}, expected {:02X?}",
                actual, expected
            ),
            Self::UnsupportedQueryVersion(v) => {
                write!(f, "unsupported SCDQ query version: {v} (expected 1)")
            }
            Self::InvalidDiscoveryFlag(flag) => {
                write!(f, "invalid SCDQ discovery flag: {flag} (expected 0 or 1)")
            }
            Self::UnsupportedInfoVersion(v) => {
                write!(f, "unsupported SCSI InfoVersion: {v} (expected 1)")
            }
            Self::InvalidVarint => write!(f, "malformed or overflowing 7-bit varint"),
            Self::StringTooLong { field, len, max } => {
                write!(f, "string field '{field}' too long: {len} bytes (max {max})")
            }
            Self::InvalidUtf8 { field } => write!(f, "string field '{field}' is not valid UTF-8"),
            Self::TrailingBytes { count } => {
                write!(f, "unexpected {count} trailing byte(s) after packet end")
            }
        }
    }
}

impl std::error::Error for Sc25Error {}

/// Errors produced when encoding or decoding UDP-over-UDP tunnel packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelError {
    /// Datagram is shorter than required for the header or message body.
    Truncated { expected: usize, available: usize },
    /// Magic prefix did not match `b"S2"`.
    InvalidMagic([u8; 2]),
    /// Protocol version byte is not supported.
    UnsupportedVersion(u8),
    /// Message type discriminator is unknown.
    UnknownMessageType(u8),
    /// Fixed-length control message had unexpected trailing bytes.
    TrailingBytes { expected: usize, actual: usize },
    /// `Data` or `RoomMeta` payload exceeded the maximum allowed payload size.
    PayloadTooLarge { actual: usize, max: usize },
    /// Control message boolean/flag byte had an invalid value.
    InvalidFlag(u8),
    /// A UTF-8 string field inside a tunnel control message was not valid UTF-8.
    InvalidUtf8,
    /// Caller-supplied output buffer is too small to encode the message.
    BufferTooSmall { required: usize, available: usize },
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated {
                expected,
                available,
            } => write!(
                f,
                "truncated tunnel packet: need at least {expected} bytes, got {available}"
            ),
            Self::InvalidMagic(magic) => {
                write!(f, "invalid tunnel magic: got {:02X?}, expected [53, 32] (\"S2\")", magic)
            }
            Self::UnsupportedVersion(v) => {
                write!(f, "unsupported tunnel protocol version: {v} (expected 1)")
            }
            Self::UnknownMessageType(t) => write!(f, "unknown tunnel message type: 0x{t:02X}"),
            Self::TrailingBytes { expected, actual } => write!(
                f,
                "unexpected trailing bytes in tunnel control packet: expected {expected} bytes, got {actual}"
            ),
            Self::PayloadTooLarge { actual, max } => {
                write!(f, "tunnel payload too large: {actual} bytes (max {max})")
            }
            Self::InvalidFlag(flag) => {
                write!(f, "invalid tunnel control flag byte: 0x{flag:02X} (expected 0 or 1)")
            }
            Self::InvalidUtf8 => {
                write!(f, "invalid UTF-8 sequence in tunnel control message")
            }
            Self::BufferTooSmall {
                required,
                available,
            } => write!(
                f,
                "output buffer too small: need {required} bytes, only {available} available"
            ),
        }
    }
}

impl std::error::Error for TunnelError {}
