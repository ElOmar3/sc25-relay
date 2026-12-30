//! Native Survivalcraft 2.5 UDP discovery protocol (`SCDQ`/`SCSI`).
//!
//! Interoperability wire layout:
//! - `SCDQ` request (16 bytes): `[0x01][0x06]"SCDQ"[0x01][flag][EchoTime f64 LE]`
//! - `SCSI` response: `[0x01][0x07]"SCSI"[0x01][EchoTime f64 LE][protocol varint7]`
//!   `[game_version str][instance_name str][server_guid 16B][motd str][host_name str]`
//!   `[game_mode u8][current_players u8][max_players u8][flags u8][connect_nonce 16B]`

use core::fmt::Write as _;

use crate::error::Sc25Error;

/// Default UDP port used by Survivalcraft 2.5 hosts.
pub const DEFAULT_PORT: u16 = 40200;
/// First UDP port in the automatic host bind / discovery scan range.
pub const PORT_SCAN_START: u16 = 40200;
/// Last UDP port (inclusive) in the automatic host bind / discovery scan range.
pub const PORT_SCAN_END: u16 = 40209;
/// Expected Survivalcraft 2.5 multiplayer protocol version.
pub const PROTOCOL_VERSION: u32 = 6;

/// Maximum `Comms` UDP datagram payload size.
pub const COMMS_MAX_PACKET_SIZE: usize = 1024;
/// Recommended UDP socket receive buffer size.
pub const COMMS_RECV_BUFFER_SIZE: usize = 65_536;

/// Comms packet type 1 = `Raw` (unconnected discovery datagram).
pub const COMMS_PACKET_TYPE_RAW: u8 = 0x01;
/// Comms message ID 6 = `DiscoveryRequestMessage`.
pub const COMMS_MSG_DISCOVERY_REQUEST: u8 = 0x06;
/// Comms message ID 7 = `DiscoveryResponseMessage`.
pub const COMMS_MSG_DISCOVERY_RESPONSE: u8 = 0x07;

/// 4-byte ASCII magic for Survivalcraft discovery queries (`SCDQ`).
pub const SCDQ_MAGIC: [u8; 4] = *b"SCDQ";
/// 4-byte ASCII magic for Survivalcraft server info responses (`SCSI`).
pub const SCSI_MAGIC: [u8; 4] = *b"SCSI";

/// Current `SCDQ` query version byte.
pub const SCDQ_QUERY_VERSION: u8 = 0x01;
/// Current `SCSI` `InfoVersion` byte.
pub const SCSI_INFO_VERSION: u8 = 0x01;
/// Exact wire length in bytes of a complete `SCDQ` UDP datagram (including 2-byte Comms prefix).
pub const SCDQ_PACKET_LEN: usize = 16;
/// Maximum size of the inner `SCSI` block in bytes.
pub const SCSI_MAX_BLOCK_LEN: usize = 512;
/// Maximum Unicode character count for sanitized public directory text fields.
pub const MAX_PUBLIC_TEXT_CHARS: usize = 48;

/// Defensive maximum UTF-8 byte length for any single `SCSI` string field.
///
/// The longest documented string is 32 UTF-8 characters (up to 128 bytes); 256 bytes gives generous
/// headroom for future patches while preventing oversized allocations from hostile datagrams.
pub const MAX_SCSI_STRING_BYTES: usize = 256;

/// `ServerInfo::flags` bit 0: server requires a password.
pub const FLAG_PASSWORD_REQUIRED: u8 = 1 << 0;
/// `ServerInfo::flags` bit 2: server is at capacity (`current_players >= max_players`).
pub const FLAG_IS_FULL: u8 = 1 << 2;
/// `ServerInfo::flags` bit 3: reserved status flag bit.
pub const FLAG_BIT3_RESERVED: u8 = 1 << 3;

/// Normalizes an optional local Survivalcraft 2.5 UDP port.
///
/// Treats `None` and `Some(0)` as automatic discovery (`None`), while preserving explicit
/// ports in `1..=65535`.
#[inline]
pub const fn normalize_local_port(port: Option<u16>) -> Option<u16> {
    match port {
        Some(0) | None => None,
        Some(port) => Some(port),
    }
}

/// Returns the local UDP ports to probe on `127.0.0.1`.
///
/// When `local_port` is `Some(port)` (`1..=65535`), probes only that single custom port
/// (matching Survivalcraft `2.5.62.0+` manual host port configuration). When `None` or
/// `Some(0)`, returns the automatic Survivalcraft 2.5 discovery range `40200..=40209`.
pub fn local_discovery_ports(local_port: Option<u16>) -> Vec<u16> {
    match normalize_local_port(local_port) {
        Some(port) => vec![port],
        None => (PORT_SCAN_START..=PORT_SCAN_END).collect(),
    }
}

/// Parses and validates a required local UDP port string in `1..=65535`.
pub fn parse_local_port(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid port '{trimmed}': expected integer 1..=65535"
        ));
    }
    let port = trimmed
        .parse::<u16>()
        .map_err(|_| format!("invalid port '{trimmed}': expected integer 1..=65535"))?;
    if port == 0 {
        return Err(String::from("port must be between 1 and 65535"));
    }
    Ok(port)
}

/// Parses an optional local UDP port string: empty/whitespace yields `Ok(None)` (automatic
/// `40200..=40209`), while non-empty strings must be valid integers in `1..=65535`.
pub fn parse_optional_local_port(raw: &str) -> Result<Option<u16>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_local_port(trimmed).map(Some)
}

/// Discovery query mode byte in `SCDQ` (offset 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DiscoveryFlag {
    /// Directed probe (`flag = 0`). Host responds even if `IsLanVisible = false`.
    Directed = 0,
    /// LAN broadcast probe (`flag = 1`). Host responds only if `IsLanVisible = true`.
    Lan = 1,
}

impl TryFrom<u8> for DiscoveryFlag {
    type Error = Sc25Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Directed),
            1 => Ok(Self::Lan),
            other => Err(Sc25Error::InvalidDiscoveryFlag(other)),
        }
    }
}

/// Decoded Survivalcraft 2.5 `SCDQ` discovery request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScdqRequest {
    pub flag: DiscoveryFlag,
    pub echo_time: f64,
}

impl ScdqRequest {
    /// Creates a new `SCDQ` request, validating that `echo_time` is finite.
    pub fn new(flag: DiscoveryFlag, echo_time: f64) -> Result<Self, Sc25Error> {
        if !echo_time.is_finite() {
            return Err(Sc25Error::NonFiniteEchoTime);
        }
        Ok(Self { flag, echo_time })
    }

    /// Encodes this `SCDQ` request into its exact 16-byte UDP wire representation.
    pub fn encode(&self) -> Result<[u8; SCDQ_PACKET_LEN], Sc25Error> {
        build_scdq(self.flag, self.echo_time)
    }
}

/// Builds a 16-byte `SCDQ` UDP datagram:
/// `[0x01][0x06]"SCDQ"[0x01][flag][EchoTime f64 LE]`.
pub fn build_scdq(flag: DiscoveryFlag, echo_time: f64) -> Result<[u8; SCDQ_PACKET_LEN], Sc25Error> {
    if !echo_time.is_finite() {
        return Err(Sc25Error::NonFiniteEchoTime);
    }
    let mut pkt = [0u8; SCDQ_PACKET_LEN];
    pkt[0] = COMMS_PACKET_TYPE_RAW;
    pkt[1] = COMMS_MSG_DISCOVERY_REQUEST;
    pkt[2..6].copy_from_slice(&SCDQ_MAGIC);
    pkt[6] = SCDQ_QUERY_VERSION;
    pkt[7] = flag as u8;
    pkt[8..16].copy_from_slice(&echo_time.to_le_bytes());
    Ok(pkt)
}

/// Parses a 16-byte `SCDQ` UDP datagram.
pub fn parse_scdq(buf: &[u8]) -> Result<ScdqRequest, Sc25Error> {
    if buf.len() < SCDQ_PACKET_LEN {
        return Err(Sc25Error::Truncated {
            field: "SCDQ packet",
            expected: SCDQ_PACKET_LEN,
            available: buf.len(),
        });
    }
    if buf.len() > SCDQ_PACKET_LEN {
        return Err(Sc25Error::TrailingBytes {
            count: buf.len() - SCDQ_PACKET_LEN,
        });
    }

    if buf[0] != COMMS_PACKET_TYPE_RAW {
        return Err(Sc25Error::InvalidCommsPacketType {
            actual: buf[0],
            expected: COMMS_PACKET_TYPE_RAW,
        });
    }
    if buf[1] != COMMS_MSG_DISCOVERY_REQUEST {
        return Err(Sc25Error::InvalidCommsMessageId {
            actual: buf[1],
            expected: COMMS_MSG_DISCOVERY_REQUEST,
        });
    }

    let magic: [u8; 4] = [buf[2], buf[3], buf[4], buf[5]];
    if magic != SCDQ_MAGIC {
        return Err(Sc25Error::InvalidMagic {
            actual: magic,
            expected: SCDQ_MAGIC,
        });
    }

    if buf[6] != SCDQ_QUERY_VERSION {
        return Err(Sc25Error::UnsupportedQueryVersion(buf[6]));
    }

    let flag = DiscoveryFlag::try_from(buf[7])?;
    let echo_bytes: [u8; 8] = [
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ];
    let echo_time = f64::from_le_bytes(echo_bytes);
    if !echo_time.is_finite() {
        return Err(Sc25Error::NonFiniteEchoTime);
    }

    Ok(ScdqRequest { flag, echo_time })
}

/// Decoded Survivalcraft 2.5 `SCSI` discovery response (`ServerInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerInfo {
    /// Echoed timestamp from the `SCDQ` query (`f64` LE).
    pub echo_time: f64,
    /// Server protocol version (expected `6` in Survivalcraft 2.5).
    pub protocol: u32,
    /// Game version string (e.g. `"2.5.42.0"`).
    pub game_version: String,
    /// World / server instance name.
    pub instance_name: String,
    /// Raw 16-byte .NET `Guid.ToByteArray()` server identifier.
    pub server_guid: [u8; 16],
    /// Server MOTD / description string.
    pub motd: String,
    /// Host player display name.
    pub host_name: String,
    /// Raw `GameMode` enum discriminant byte.
    pub game_mode: u8,
    /// Current connected player count (`0..=255`).
    pub current_players: u8,
    /// Maximum configured player count (`0..=255`).
    pub max_players: u8,
    /// Raw status bitflags (`bit0 = password`, `bit2 = full`, `bit3 = reserved`).
    pub flags: u8,
    /// 16-byte truncated HMAC-SHA256 `ConnectNonce` bound to client IP + time bucket.
    pub connect_nonce: [u8; 16],
}

impl ServerInfo {
    /// Returns `true` if `flags` bit 0 (`password required`) is set.
    #[inline]
    pub const fn password_required(&self) -> bool {
        (self.flags & FLAG_PASSWORD_REQUIRED) != 0
    }

    /// Returns `true` if `flags` bit 2 (`server full`) is set.
    #[inline]
    pub const fn is_full(&self) -> bool {
        (self.flags & FLAG_IS_FULL) != 0
    }

    /// Formats `server_guid` using .NET's mixed-endian `Guid.ToString("D")` layout
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
    pub fn server_guid_string(&self) -> String {
        format_dotnet_guid(&self.server_guid)
    }

    /// Formats `connect_nonce` as a 32-character lowercase hexadecimal string.
    pub fn connect_nonce_hex(&self) -> String {
        format_hex_lower(&self.connect_nonce)
    }

    /// Converts this parsed `SCSI` payload into a sanitized summary safe for public directory APIs.
    pub fn to_public_summary(&self) -> PublicRoomSummary {
        PublicRoomSummary::from_server_info(self)
    }
}

/// Sanitized room metadata extracted from a valid Survivalcraft 2.5 `SCSI` packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicRoomSummary {
    pub world_name: String,
    pub host_name: String,
    pub players: u8,
    pub max_players: u8,
    pub password_required: bool,
    pub game_version: String,
    pub game_mode: u8,
}

impl PublicRoomSummary {
    /// Builds a sanitized [`PublicRoomSummary`] from a parsed [`ServerInfo`].
    pub fn from_server_info(info: &ServerInfo) -> Self {
        Self {
            world_name: sanitize_public_text(&info.instance_name, MAX_PUBLIC_TEXT_CHARS),
            host_name: sanitize_public_text(&info.host_name, MAX_PUBLIC_TEXT_CHARS),
            players: info.current_players,
            max_players: info.max_players,
            password_required: info.password_required(),
            game_version: sanitize_public_text(&info.game_version, MAX_PUBLIC_TEXT_CHARS),
            game_mode: info.game_mode,
        }
    }
}

/// Removes control characters (`< 0x20`, `0x7F`, and Unicode control characters), trims outer
/// whitespace, and truncates to at most `max_chars` Unicode scalar values.
pub fn sanitize_public_text(input: &str, max_chars: usize) -> String {
    let cleaned: String = input.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    let truncated: String = trimmed.chars().take(max_chars).collect();
    truncated.trim_end().to_owned()
}

/// Validates and parses a raw `SCSI` datagram (`<= 512` bytes) into a sanitized
/// [`PublicRoomSummary`] suitable for publishing in `/api/rooms`.
pub fn parse_public_room_summary(raw_scsi: &[u8]) -> Result<PublicRoomSummary, Sc25Error> {
    if raw_scsi.len() > SCSI_MAX_BLOCK_LEN {
        return Err(Sc25Error::PacketTooLarge {
            actual: raw_scsi.len(),
            max: SCSI_MAX_BLOCK_LEN,
        });
    }
    let info = parse_scsi(raw_scsi)?;
    Ok(PublicRoomSummary::from_server_info(&info))
}

/// Strictly and defensively parses a Survivalcraft 2.5 `SCSI` UDP datagram.
///
/// Validates Comms prefix `[0x01][0x07]`, ASCII magic `"SCSI"`, `InfoVersion == 1`, finite
/// `EchoTime`, 7-bit varint bounds, UTF-8 string validity, exact field bounds, and absence of
/// trailing bytes. Never panics on truncated or malicious input.
pub fn parse_scsi(buf: &[u8]) -> Result<ServerInfo, Sc25Error> {
    if buf.len() > COMMS_MAX_PACKET_SIZE {
        return Err(Sc25Error::PacketTooLarge {
            actual: buf.len(),
            max: COMMS_MAX_PACKET_SIZE,
        });
    }

    let (info, rest) = parse_scsi_with_rest(buf)?;
    if !rest.is_empty() {
        return Err(Sc25Error::TrailingBytes { count: rest.len() });
    }
    Ok(info)
}

/// Parses a valid leading Survivalcraft 2.5 `SCSI` packet from `buf` and returns its exact wire
/// byte length, allowing optional trailing tunnel metadata fields to follow immediately after it.
pub fn scsi_prefix_len(buf: &[u8]) -> Result<usize, Sc25Error> {
    let (_, rest) = parse_scsi_with_rest(buf)?;
    let consumed = buf.len().saturating_sub(rest.len());
    if consumed > COMMS_MAX_PACKET_SIZE {
        return Err(Sc25Error::PacketTooLarge {
            actual: consumed,
            max: COMMS_MAX_PACKET_SIZE,
        });
    }
    Ok(consumed)
}

fn parse_scsi_with_rest(buf: &[u8]) -> Result<(ServerInfo, &[u8]), Sc25Error> {
    let mut cursor = buf;

    let packet_type = read_u8(&mut cursor, "Comms packet type")?;
    if packet_type != COMMS_PACKET_TYPE_RAW {
        return Err(Sc25Error::InvalidCommsPacketType {
            actual: packet_type,
            expected: COMMS_PACKET_TYPE_RAW,
        });
    }

    let msg_id = read_u8(&mut cursor, "Comms message ID")?;
    if msg_id != COMMS_MSG_DISCOVERY_RESPONSE {
        return Err(Sc25Error::InvalidCommsMessageId {
            actual: msg_id,
            expected: COMMS_MSG_DISCOVERY_RESPONSE,
        });
    }

    let magic = read_array::<4>(&mut cursor, "SCSI magic")?;
    if magic != SCSI_MAGIC {
        return Err(Sc25Error::InvalidMagic {
            actual: magic,
            expected: SCSI_MAGIC,
        });
    }

    let info_version = read_u8(&mut cursor, "InfoVersion")?;
    if info_version != SCSI_INFO_VERSION {
        return Err(Sc25Error::UnsupportedInfoVersion(info_version));
    }

    let echo_time = f64::from_le_bytes(read_array::<8>(&mut cursor, "EchoTime")?);
    if !echo_time.is_finite() {
        return Err(Sc25Error::NonFiniteEchoTime);
    }

    let protocol = read_varint7(&mut cursor)?;
    let game_version = read_varint_string(&mut cursor, "game_version", MAX_SCSI_STRING_BYTES)?;
    let instance_name = read_varint_string(&mut cursor, "instance_name", MAX_SCSI_STRING_BYTES)?;
    let server_guid = read_array::<16>(&mut cursor, "server_guid")?;
    let motd = read_varint_string(&mut cursor, "motd", MAX_SCSI_STRING_BYTES)?;
    let host_name = read_varint_string(&mut cursor, "host_name", MAX_SCSI_STRING_BYTES)?;
    let game_mode = read_u8(&mut cursor, "game_mode")?;
    let current_players = read_u8(&mut cursor, "current_players")?;
    let max_players = read_u8(&mut cursor, "max_players")?;
    let flags = read_u8(&mut cursor, "flags")?;
    let connect_nonce = read_array::<16>(&mut cursor, "connect_nonce")?;

    Ok((
        ServerInfo {
            echo_time,
            protocol,
            game_version,
            instance_name,
            server_guid,
            motd,
            host_name,
            game_mode,
            current_players,
            max_players,
            flags,
            connect_nonce,
        },
        cursor,
    ))
}

/// Encodes a [`ServerInfo`] into a complete `SCSI` UDP datagram (reusing `out`).
///
/// Clears `out` before writing. Useful for testing, mock responders, and future relay diagnostics.
pub fn encode_scsi(info: &ServerInfo, out: &mut Vec<u8>) -> Result<(), Sc25Error> {
    if !info.echo_time.is_finite() {
        return Err(Sc25Error::NonFiniteEchoTime);
    }
    validate_string_len("game_version", &info.game_version, MAX_SCSI_STRING_BYTES)?;
    validate_string_len("instance_name", &info.instance_name, MAX_SCSI_STRING_BYTES)?;
    validate_string_len("motd", &info.motd, MAX_SCSI_STRING_BYTES)?;
    validate_string_len("host_name", &info.host_name, MAX_SCSI_STRING_BYTES)?;

    out.clear();
    out.push(COMMS_PACKET_TYPE_RAW);
    out.push(COMMS_MSG_DISCOVERY_RESPONSE);
    out.extend_from_slice(&SCSI_MAGIC);
    out.push(SCSI_INFO_VERSION);
    out.extend_from_slice(&info.echo_time.to_le_bytes());
    write_varint7(info.protocol, out);
    write_varint_string(&info.game_version, out);
    write_varint_string(&info.instance_name, out);
    out.extend_from_slice(&info.server_guid);
    write_varint_string(&info.motd, out);
    write_varint_string(&info.host_name, out);
    out.push(info.game_mode);
    out.push(info.current_players);
    out.push(info.max_players);
    out.push(info.flags);
    out.extend_from_slice(&info.connect_nonce);

    if out.len() > COMMS_MAX_PACKET_SIZE {
        let actual = out.len();
        out.clear();
        return Err(Sc25Error::PacketTooLarge {
            actual,
            max: COMMS_MAX_PACKET_SIZE,
        });
    }

    Ok(())
}

/// Formats a raw 16-byte .NET `Guid.ToByteArray()` in standard `D` format
/// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`), respecting .NET's mixed-endian layout.
pub fn format_dotnet_guid(b: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Encodes a byte slice as lowercase hexadecimal.
pub fn format_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Produces a canonical 16-byte-per-row hex + ASCII dump for live wire debugging.
pub fn format_hex_dump(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::from("(empty, 0 bytes)");
    }
    let mut out = String::new();
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        let offset = row_idx * 16;
        let _ = write!(&mut out, "{offset:04x}  ");
        for i in 0..16 {
            if i == 8 {
                out.push(' ');
            }
            if let Some(&b) = chunk.get(i) {
                let _ = write!(&mut out, "{b:02x} ");
            } else {
                out.push_str("   ");
            }
        }
        out.push_str(" |");
        for &b in chunk {
            let ch = if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push('|');
        if (row_idx + 1) * 16 < bytes.len() {
            out.push('\n');
        }
    }
    out
}

fn read_u8(cursor: &mut &[u8], field: &'static str) -> Result<u8, Sc25Error> {
    let (&first, rest) = cursor.split_first().ok_or(Sc25Error::Truncated {
        field,
        expected: 1,
        available: 0,
    })?;
    *cursor = rest;
    Ok(first)
}

fn read_slice<'a>(
    cursor: &mut &'a [u8],
    len: usize,
    field: &'static str,
) -> Result<&'a [u8], Sc25Error> {
    if cursor.len() < len {
        return Err(Sc25Error::Truncated {
            field,
            expected: len,
            available: cursor.len(),
        });
    }
    let (head, tail) = cursor.split_at(len);
    *cursor = tail;
    Ok(head)
}

fn read_array<const N: usize>(
    cursor: &mut &[u8],
    field: &'static str,
) -> Result<[u8; N], Sc25Error> {
    let slice = read_slice(cursor, N, field)?;
    let mut arr = [0u8; N];
    arr.copy_from_slice(slice);
    Ok(arr)
}

/// Decodes a .NET `BinaryReader.Read7BitEncodedInt` (unsigned 32-bit LEB128, max 5 bytes).
fn read_varint7(cursor: &mut &[u8]) -> Result<u32, Sc25Error> {
    let mut result: u32 = 0;
    for shift in (0..35).step_by(7) {
        let byte = read_u8(cursor, "varint7")?;
        if shift == 28 && (byte & 0xF0) != 0 {
            return Err(Sc25Error::InvalidVarint);
        }
        result |= u32::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
    }
    Err(Sc25Error::InvalidVarint)
}

fn write_varint7(mut value: u32, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(((value as u8) & 0x7F) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varint_string(
    cursor: &mut &[u8],
    field: &'static str,
    max_bytes: usize,
) -> Result<String, Sc25Error> {
    let raw_len = read_varint7(cursor)?;
    let len = usize::try_from(raw_len).map_err(|_| Sc25Error::StringTooLong {
        field,
        len: usize::MAX,
        max: max_bytes,
    })?;
    if len > max_bytes {
        return Err(Sc25Error::StringTooLong {
            field,
            len,
            max: max_bytes,
        });
    }
    let bytes = read_slice(cursor, len, field)?;
    let s = core::str::from_utf8(bytes).map_err(|_| Sc25Error::InvalidUtf8 { field })?;
    Ok(s.to_owned())
}

fn validate_string_len(field: &'static str, s: &str, max_bytes: usize) -> Result<(), Sc25Error> {
    if s.len() > max_bytes {
        return Err(Sc25Error::StringTooLong {
            field,
            len: s.len(),
            max: max_bytes,
        });
    }
    Ok(())
}

fn write_varint_string(s: &str, out: &mut Vec<u8>) {
    // Caller validated s.len() <= MAX_SCSI_STRING_BYTES (<= 256), so cast to u32 is lossless.
    write_varint7(s.len() as u32, out);
    out.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sample_server_info() -> ServerInfo {
        ServerInfo {
            echo_time: 1_765_928_708.25,
            protocol: PROTOCOL_VERSION,
            game_version: "2.5.42.0".to_owned(),
            instance_name: "MiMundo".to_owned(),
            server_guid: [
                0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
                0x0f, 0x10,
            ],
            motd: "¡Bienvenidos! 🎮 日本語".to_owned(),
            host_name: "Jugador_Host".to_owned(),
            game_mode: 2,
            current_players: 3,
            max_players: 8,
            flags: FLAG_PASSWORD_REQUIRED,
            connect_nonce: [
                0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
                0x88, 0x99,
            ],
        }
    }

    #[test]
    fn scdq_directed_and_lan_exact_bytes() {
        let echo = 1234.5_f64;
        let directed = build_scdq(DiscoveryFlag::Directed, echo).unwrap();
        assert_eq!(directed.len(), 16);
        assert_eq!(directed[0], 0x01);
        assert_eq!(directed[1], 0x06);
        assert_eq!(&directed[2..6], b"SCDQ");
        assert_eq!(directed[6], 0x01);
        assert_eq!(directed[7], 0x00);
        assert_eq!(&directed[8..16], &echo.to_le_bytes());

        let parsed = parse_scdq(&directed).unwrap();
        assert_eq!(parsed.flag, DiscoveryFlag::Directed);
        assert_eq!(parsed.echo_time.to_bits(), echo.to_bits());

        let lan = build_scdq(DiscoveryFlag::Lan, echo).unwrap();
        assert_eq!(lan[7], 0x01);
        let parsed_lan = parse_scdq(&lan).unwrap();
        assert_eq!(parsed_lan.flag, DiscoveryFlag::Lan);
    }

    #[test]
    fn scdq_rejects_non_finite_and_invalid_inputs() {
        assert_eq!(
            build_scdq(DiscoveryFlag::Directed, f64::NAN),
            Err(Sc25Error::NonFiniteEchoTime)
        );
        assert_eq!(
            build_scdq(DiscoveryFlag::Lan, f64::INFINITY),
            Err(Sc25Error::NonFiniteEchoTime)
        );

        let valid = build_scdq(DiscoveryFlag::Directed, 42.0).unwrap();

        // Truncated
        assert!(matches!(
            parse_scdq(&valid[..15]),
            Err(Sc25Error::Truncated { .. })
        ));
        // Trailing bytes
        let mut with_extra = valid.to_vec();
        with_extra.push(0x99);
        assert_eq!(
            parse_scdq(&with_extra),
            Err(Sc25Error::TrailingBytes { count: 1 })
        );
        // Invalid magic
        let mut bad_magic = valid;
        bad_magic[2..6].copy_from_slice(b"XXXX");
        assert!(matches!(
            parse_scdq(&bad_magic),
            Err(Sc25Error::InvalidMagic { .. })
        ));
        // Invalid flag
        let mut bad_flag = valid;
        bad_flag[7] = 0x02;
        assert_eq!(
            parse_scdq(&bad_flag),
            Err(Sc25Error::InvalidDiscoveryFlag(2))
        );
    }

    #[test]
    fn scsi_round_trip_with_multibyte_utf8_and_helpers() {
        let info = sample_server_info();
        let mut wire = Vec::new();
        encode_scsi(&info, &mut wire).unwrap();

        // Verify exact prefix & InfoVersion
        assert_eq!(wire[0], 0x01);
        assert_eq!(wire[1], 0x07);
        assert_eq!(&wire[2..6], b"SCSI");
        assert_eq!(wire[6], 0x01);

        let decoded = parse_scsi(&wire).unwrap();
        assert_eq!(decoded, info);
        assert!(decoded.password_required());
        assert!(!decoded.is_full());
        assert_eq!(
            decoded.server_guid_string(),
            "04030201-0605-0807-090a-0b0c0d0e0f10"
        );
        assert_eq!(
            decoded.connect_nonce_hex(),
            "aabbccddeeff00112233445566778899"
        );

        // Verify full flag helper
        let mut full_info = info;
        full_info.current_players = 8;
        full_info.flags = FLAG_IS_FULL;
        encode_scsi(&full_info, &mut wire).unwrap();
        let decoded_full = parse_scsi(&wire).unwrap();
        assert!(!decoded_full.password_required());
        assert!(decoded_full.is_full());
    }

    #[test]
    fn scsi_exact_field_order_server_guid_before_motd() {
        // Hand-constructed raw wire packet verifying ServerGuid precedes motd
        let mut raw = Vec::new();
        raw.extend_from_slice(&[0x01, 0x07]); // Comms Raw + DiscoveryResponse
        raw.extend_from_slice(b"SCSI"); // Magic
        raw.push(0x01); // InfoVersion = 1
        raw.extend_from_slice(&99.5_f64.to_le_bytes()); // EchoTime
        raw.push(0x06); // protocol = 6 (varint7)
        raw.push(3);
        raw.extend_from_slice(b"2.5"); // game_version
        raw.push(2);
        raw.extend_from_slice(b"W1"); // instance_name
        raw.extend_from_slice(&[0x11; 16]); // ServerGuid (BEFORE motd!)
        raw.push(4);
        raw.extend_from_slice(b"Hola"); // motd
        raw.push(4);
        raw.extend_from_slice(b"Host"); // host_name
        raw.push(1); // game_mode
        raw.push(2); // current_players
        raw.push(8); // max_players
        raw.push(FLAG_PASSWORD_REQUIRED | FLAG_IS_FULL); // flags
        raw.extend_from_slice(&[0x22; 16]); // ConnectNonce

        let parsed = parse_scsi(&raw).unwrap();
        assert_eq!(parsed.echo_time, 99.5);
        assert_eq!(parsed.protocol, 6);
        assert_eq!(parsed.game_version, "2.5");
        assert_eq!(parsed.instance_name, "W1");
        assert_eq!(parsed.server_guid, [0x11; 16]);
        assert_eq!(parsed.motd, "Hola");
        assert_eq!(parsed.host_name, "Host");
        assert_eq!(parsed.game_mode, 1);
        assert_eq!(parsed.current_players, 2);
        assert_eq!(parsed.max_players, 8);
        assert!(parsed.password_required());
        assert!(parsed.is_full());
        assert_eq!(parsed.connect_nonce, [0x22; 16]);
    }

    #[test]
    fn scsi_truncation_at_every_byte_offset_never_panics() {
        let info = sample_server_info();
        let mut wire = Vec::new();
        encode_scsi(&info, &mut wire).unwrap();

        for cut in 0..wire.len() {
            let err = parse_scsi(&wire[..cut]).unwrap_err();
            assert!(
                matches!(err, Sc25Error::Truncated { .. }),
                "expected Truncated at len {cut}, got {err:?}"
            );
        }
    }

    #[test]
    fn scsi_rejects_corrupt_prefixes_versions_varints_and_utf8() {
        let info = sample_server_info();
        let mut wire = Vec::new();
        encode_scsi(&info, &mut wire).unwrap();

        // Wrong Comms packet type
        let mut bad = wire.clone();
        bad[0] = 0x02;
        assert!(matches!(
            parse_scsi(&bad),
            Err(Sc25Error::InvalidCommsPacketType { .. })
        ));

        // Wrong Comms message ID
        let mut bad = wire.clone();
        bad[1] = 0x06;
        assert!(matches!(
            parse_scsi(&bad),
            Err(Sc25Error::InvalidCommsMessageId { .. })
        ));

        // Wrong magic
        let mut bad = wire.clone();
        bad[2..6].copy_from_slice(b"NOPE");
        assert!(matches!(
            parse_scsi(&bad),
            Err(Sc25Error::InvalidMagic { .. })
        ));

        // Wrong InfoVersion
        let mut bad = wire.clone();
        bad[6] = 0x02;
        assert_eq!(parse_scsi(&bad), Err(Sc25Error::UnsupportedInfoVersion(2)));

        // Non-finite EchoTime
        let mut bad = wire.clone();
        bad[7..15].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(parse_scsi(&bad), Err(Sc25Error::NonFiniteEchoTime));

        // Overflowing 5-byte varint for protocol
        let mut bad = wire[..15].to_vec();
        bad.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x10]);
        assert_eq!(parse_scsi(&bad), Err(Sc25Error::InvalidVarint));

        // Hostile huge string length (e.g. 0x7FFF_FFFF) must reject before allocating
        let mut hostile = wire[..15].to_vec();
        hostile.push(6); // protocol
        hostile.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x07]); // 2 GiB string length!
        assert!(matches!(
            parse_scsi(&hostile),
            Err(Sc25Error::StringTooLong {
                field: "game_version",
                ..
            })
        ));

        // Invalid UTF-8 in game_version
        let mut bad_utf8 = wire[..15].to_vec();
        bad_utf8.push(6); // protocol
        bad_utf8.push(2); // game_version len
        bad_utf8.extend_from_slice(&[0xFF, 0xFE]); // invalid UTF-8
        assert_eq!(
            parse_scsi(&bad_utf8),
            Err(Sc25Error::InvalidUtf8 {
                field: "game_version"
            })
        );

        // Trailing garbage byte
        let mut trailing = wire.clone();
        trailing.push(0x00);
        assert_eq!(
            parse_scsi(&trailing),
            Err(Sc25Error::TrailingBytes { count: 1 })
        );

        // Oversized datagram
        let giant = vec![0u8; COMMS_MAX_PACKET_SIZE + 1];
        assert!(matches!(
            parse_scsi(&giant),
            Err(Sc25Error::PacketTooLarge { .. })
        ));
    }

    #[test]
    fn varint7_boundary_values_round_trip() {
        for value in [0_u32, 1, 6, 127, 128, 16_383, 16_384, 2_097_151, u32::MAX] {
            let mut buf = Vec::new();
            write_varint7(value, &mut buf);
            let mut slice = buf.as_slice();
            let decoded = read_varint7(&mut slice).unwrap();
            assert_eq!(decoded, value);
            assert!(slice.is_empty());
        }
    }

    #[test]
    fn hex_dump_formats_cleanly() {
        let dump = format_hex_dump(b"\x01\x06SCDQ\x01\x00");
        assert!(dump.contains("0000  01 06 53 43 44 51 01 00"));
        assert!(dump.contains("|..SCDQ..|"));
    }

    #[test]
    fn sanitize_public_text_strips_controls_and_truncates_utf8_safely() {
        assert_eq!(
            sanitize_public_text("  \x00\x07Hola\n\r\tMundo\x1B\x7F!  ", 48),
            "HolaMundo!"
        );

        let long_ascii = "A".repeat(80);
        let sanitized_ascii = sanitize_public_text(&long_ascii, MAX_PUBLIC_TEXT_CHARS);
        assert_eq!(sanitized_ascii.chars().count(), MAX_PUBLIC_TEXT_CHARS);

        let long_utf8 = "🎮".repeat(60);
        let sanitized_utf8 = sanitize_public_text(&long_utf8, MAX_PUBLIC_TEXT_CHARS);
        assert_eq!(sanitized_utf8.chars().count(), MAX_PUBLIC_TEXT_CHARS);

        assert_eq!(sanitize_public_text("\x00\x1F\x7F   ", 48), "");
    }

    #[test]
    fn parse_public_room_summary_validates_and_sanitizes_scsi() {
        let mut info = sample_server_info();
        info.instance_name = format!("\x01  {}\x7F", "MundoSuperLargo".repeat(6));
        info.host_name = "Anfitrion\r\n\t\x1B[31mEvil".to_owned();
        info.game_version = " 2.5.42.0\x00 ".to_owned();
        let mut wire = Vec::new();
        encode_scsi(&info, &mut wire).unwrap();

        let summary = parse_public_room_summary(&wire).unwrap();
        assert_eq!(summary.world_name.chars().count(), MAX_PUBLIC_TEXT_CHARS);
        assert!(!summary.world_name.chars().any(char::is_control));
        assert_eq!(summary.host_name, "Anfitrion[31mEvil");
        assert_eq!(summary.players, 3);
        assert_eq!(summary.max_players, 8);
        assert!(summary.password_required);
        assert_eq!(summary.game_version, "2.5.42.0");
        assert_eq!(summary.game_mode, 2);

        // Corrupt SCSI rejected
        let mut corrupt = wire.clone();
        corrupt[2..6].copy_from_slice(b"XXXX");
        assert!(matches!(
            parse_public_room_summary(&corrupt),
            Err(Sc25Error::InvalidMagic { .. })
        ));

        // Empty rejected
        assert!(matches!(
            parse_public_room_summary(&[]),
            Err(Sc25Error::Truncated { .. })
        ));

        // Oversized (> 512 bytes) rejected even if <= COMMS_MAX_PACKET_SIZE (1024)
        let oversized = vec![0x01_u8; SCSI_MAX_BLOCK_LEN + 1];
        assert_eq!(
            parse_public_room_summary(&oversized),
            Err(Sc25Error::PacketTooLarge {
                actual: SCSI_MAX_BLOCK_LEN + 1,
                max: SCSI_MAX_BLOCK_LEN,
            })
        );
    }

    #[test]
    fn local_discovery_ports_handles_automatic_and_custom_ports() {
        let auto_none = local_discovery_ports(None);
        assert_eq!(
            auto_none,
            (PORT_SCAN_START..=PORT_SCAN_END).collect::<Vec<_>>()
        );
        assert_eq!(auto_none.len(), 10);

        let auto_zero = local_discovery_ports(Some(0));
        assert_eq!(auto_zero, auto_none);

        assert_eq!(local_discovery_ports(Some(1)), vec![1]);
        assert_eq!(local_discovery_ports(Some(45123)), vec![45123]);
        assert_eq!(local_discovery_ports(Some(65535)), vec![65535]);

        assert_eq!(normalize_local_port(None), None);
        assert_eq!(normalize_local_port(Some(0)), None);
        assert_eq!(normalize_local_port(Some(45123)), Some(45123));
    }

    #[test]
    fn parse_local_port_and_optional_validate_range_strictly() {
        assert_eq!(parse_local_port("1"), Ok(1));
        assert_eq!(parse_local_port(" 40200 "), Ok(40200));
        assert_eq!(parse_local_port("65535"), Ok(65535));

        for invalid in [
            "", "   ", "0", "65536", "99999", "-1", "abc", "40200a", "+40200",
        ] {
            assert!(
                parse_local_port(invalid).is_err(),
                "expected error for invalid port '{invalid}'"
            );
        }

        assert_eq!(parse_optional_local_port(""), Ok(None));
        assert_eq!(parse_optional_local_port("   "), Ok(None));
        assert_eq!(parse_optional_local_port("45123"), Ok(Some(45123)));
        assert!(parse_optional_local_port("0").is_err());
        assert!(parse_optional_local_port("65536").is_err());
        assert!(parse_optional_local_port("not-a-port").is_err());
    }
}
