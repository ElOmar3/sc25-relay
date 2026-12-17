//! Minimal, hardened read-only HTTP/1.1 server for the `sc25-relay` public room directory.
//!
//! Built directly on [`tokio::net::TcpListener`] with zero external HTTP/JSON framework bloat.
//! Exposes only:
//! - `GET /health` -> `200 OK` (`{"status":"ok"}`), never requires auth.
//! - `GET /api/rooms` -> `200 OK` JSON directory of opt-in public rooms, optionally protected by
//!   constant-time token verification (`Authorization: Bearer <token>` or `X-Relay-Token: <token>`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sc25_proto::sc25::PublicRoomSummary;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, RwLock, Semaphore};
use tokio::time::timeout;

/// Hard upper bound on incoming HTTP request header bytes.
pub const MAX_HTTP_HEADER_BYTES: usize = 4096;
/// Strict timeout for reading request headers or writing the response on a single connection.
pub const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum concurrent HTTP connections served simultaneously.
pub const MAX_HTTP_CONCURRENT_CONNS: usize = 32;

/// In-memory snapshot of an opt-in public room currently published by an authenticated host.
#[derive(Debug, Clone)]
pub struct PublicRoomEntry {
    pub tunnel_id: u32,
    pub public_port: u16,
    pub summary: PublicRoomSummary,
    pub public_password: Option<String>,
    pub room_created_at: Instant,
    pub meta_updated_at: Instant,
    pub meta_updated_unix_secs: u64,
}

/// Shared concurrent map of active public rooms keyed by `tunnel_id`.
pub type PublicRoomDirectory = Arc<RwLock<HashMap<u32, PublicRoomEntry>>>;

/// Runtime configuration for the read-only HTTP server.
#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    pub advertised_ip: IpAddr,
    pub token: Option<String>,
    pub meta_timeout: Duration,
}

/// Runs the minimal HTTP/1.1 server until `shutdown_rx` becomes `true`.
pub async fn run_http_server(
    listener: TcpListener,
    rooms: PublicRoomDirectory,
    config: Arc<HttpServerConfig>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let semaphore = Arc::new(Semaphore::new(MAX_HTTP_CONCURRENT_CONNS));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                            // Drop immediately when at connection cap to avoid queueing abuse.
                            drop(stream);
                            continue;
                        };
                        let rooms_ref = Arc::clone(&rooms);
                        let cfg_ref = Arc::clone(&config);
                        tokio::spawn(async move {
                            handle_connection(stream, rooms_ref, cfg_ref).await;
                            drop(permit);
                        });
                    }
                    Err(err) => {
                        if !is_transient_accept_error(&err) {
                            eprintln!("[relay-http] accept error: {err}");
                        }
                    }
                }
            }
        }
    }
}

enum HeaderReadError {
    ClosedOrIo,
    TooLarge,
    Timeout,
}

async fn read_http_headers(
    stream: &mut TcpStream,
    buf: &mut [u8; MAX_HTTP_HEADER_BYTES],
) -> Result<usize, HeaderReadError> {
    let mut filled = 0usize;
    loop {
        if filled >= buf.len() {
            return Err(HeaderReadError::TooLarge);
        }
        let read_res = timeout(HTTP_IO_TIMEOUT, stream.read(&mut buf[filled..])).await;
        match read_res {
            Ok(Ok(0)) => {
                if filled == 0 {
                    return Err(HeaderReadError::ClosedOrIo);
                }
                return Ok(filled);
            }
            Ok(Ok(n)) => {
                filled += n;
                if let Some(end) = find_header_end(&buf[..filled]) {
                    return Ok(end);
                }
            }
            Ok(Err(_)) => return Err(HeaderReadError::ClosedOrIo),
            Err(_) => return Err(HeaderReadError::Timeout),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

struct ParsedRequest<'a> {
    method: &'a str,
    path: &'a str,
    authorization: Option<&'a str>,
    x_relay_token: Option<&'a str>,
}

fn parse_request(raw: &[u8]) -> Result<ParsedRequest<'_>, ()> {
    let text = core::str::from_utf8(raw).map_err(|_| ())?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or(())?;
    let mut parts = request_line.split(' ');
    let method = parts.next().filter(|s| !s.is_empty()).ok_or(())?;
    let target = parts.next().filter(|s| !s.is_empty()).ok_or(())?;
    let version = parts
        .next()
        .filter(|s| s.starts_with("HTTP/1."))
        .ok_or(())?;
    if parts.next().is_some() || version.is_empty() {
        return Err(());
    }

    let path = target.split_once('?').map_or(target, |(p, _)| p);

    let mut authorization = None;
    let mut x_relay_token = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(());
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value);
        } else if name.eq_ignore_ascii_case("x-relay-token") {
            x_relay_token = Some(value);
        }
    }

    Ok(ParsedRequest {
        method,
        path,
        authorization,
        x_relay_token,
    })
}

async fn handle_connection(
    mut stream: TcpStream,
    rooms: PublicRoomDirectory,
    config: Arc<HttpServerConfig>,
) {
    let mut buf = [0u8; MAX_HTTP_HEADER_BYTES];
    let header_len = match read_http_headers(&mut stream, &mut buf).await {
        Ok(len) => len,
        Err(HeaderReadError::TooLarge) => {
            let _ = write_json_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                None,
                r#"{"error":"headers_too_large"}"#,
            )
            .await;
            return;
        }
        Err(HeaderReadError::ClosedOrIo | HeaderReadError::Timeout) => return,
    };

    let Ok(req) = parse_request(&buf[..header_len]) else {
        let _ = write_json_response(
            &mut stream,
            "400 Bad Request",
            None,
            r#"{"error":"bad_request"}"#,
        )
        .await;
        return;
    };

    if req.method != "GET" {
        let _ = write_json_response(
            &mut stream,
            "405 Method Not Allowed",
            Some("Allow: GET\r\n"),
            r#"{"error":"method_not_allowed"}"#,
        )
        .await;
        return;
    }

    match req.path {
        "/health" => {
            let _ = write_json_response(&mut stream, "200 OK", None, r#"{"status":"ok"}"#).await;
        }
        "/api/rooms" => {
            if let Some(expected_token) = config.token.as_deref() {
                if !is_authorized(req.authorization, req.x_relay_token, expected_token) {
                    let _ = write_json_response(
                        &mut stream,
                        "401 Unauthorized",
                        Some("WWW-Authenticate: Bearer\r\n"),
                        r#"{"error":"unauthorized"}"#,
                    )
                    .await;
                    return;
                }
            }

            let now = Instant::now();
            let now_unix = current_unix_secs();
            let mut active: Vec<PublicRoomEntry> = {
                let guard = rooms.read().await;
                guard
                    .values()
                    .filter(|entry| now.duration_since(entry.meta_updated_at) < config.meta_timeout)
                    .cloned()
                    .collect()
            };
            active.sort_by_key(|entry| entry.public_port);

            let body = render_rooms_json(&active, config.advertised_ip, now, now_unix);
            let _ = write_json_response(&mut stream, "200 OK", None, &body).await;
        }
        _ => {
            let _ = write_json_response(
                &mut stream,
                "404 Not Found",
                None,
                r#"{"error":"not_found"}"#,
            )
            .await;
        }
    }
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: &str,
    extra_headers: Option<&str>,
    body: &str,
) -> std::io::Result<()> {
    let extra = extra_headers.unwrap_or("");
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         {extra}\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    );

    if let Ok(res) = timeout(HTTP_IO_TIMEOUT, stream.write_all(response.as_bytes())).await {
        res?;
    }
    let _ = timeout(HTTP_IO_TIMEOUT, stream.shutdown()).await;
    Ok(())
}

/// Checks `Authorization: Bearer <token>` or `X-Relay-Token: <token>` against `expected`
/// using constant-time byte comparison.
pub(crate) fn is_authorized(
    authorization: Option<&str>,
    x_relay_token: Option<&str>,
    expected: &str,
) -> bool {
    let expected_bytes = expected.as_bytes();

    let bearer_ok = authorization
        .and_then(|header| {
            let trimmed = header.trim();
            if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                Some(trimmed[7..].trim())
            } else {
                None
            }
        })
        .is_some_and(|candidate| ct_eq_bytes(candidate.as_bytes(), expected_bytes));

    let x_header_ok = x_relay_token
        .map(str::trim)
        .is_some_and(|candidate| ct_eq_bytes(candidate.as_bytes(), expected_bytes));

    bearer_ok || x_header_ok
}

/// Constant-time byte-slice equality check to avoid timing side channels on HTTP API tokens.
pub(crate) fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = u8::from(a.len() != b.len());
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= ba ^ bb;
    }
    diff == 0
}

/// Renders the exact JSON contract for `GET /api/rooms`.
pub(crate) fn render_rooms_json(
    rooms: &[PublicRoomEntry],
    advertised_ip: IpAddr,
    now: Instant,
    now_unix_secs: u64,
) -> String {
    let mut out = String::with_capacity(96 + rooms.len() * 220);
    out.push_str(r#"{"mode":"live","rooms":["#);

    for (idx, entry) in rooms.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let address = match advertised_ip {
            IpAddr::V4(v4) => format!("{v4}:{}", entry.public_port),
            IpAddr::V6(v6) => format!("[{v6}]:{}", entry.public_port),
        };
        let uptime_secs = now.duration_since(entry.room_created_at).as_secs();
        let entry_updated = format_iso8601_utc(entry.meta_updated_unix_secs);

        let _ = write!(&mut out, r#"{{"id":"0x{:08x}","address":"#, entry.tunnel_id);
        push_json_string(&mut out, &address);
        out.push_str(r#","worldName":"#);
        push_json_string(&mut out, &entry.summary.world_name);
        out.push_str(r#","hostName":"#);
        push_json_string(&mut out, &entry.summary.host_name);
        let _ = write!(
            &mut out,
            r#","players":{},"maxPlayers":{},"passwordRequired":{},"publicPassword":"#,
            entry.summary.players, entry.summary.max_players, entry.summary.password_required
        );
        match entry.public_password.as_deref() {
            Some(pw) if entry.summary.password_required && !pw.is_empty() => {
                push_json_string(&mut out, pw);
            }
            _ => out.push_str("null"),
        }
        out.push_str(r#","gameVersion":"#);
        push_json_string(&mut out, &entry.summary.game_version);
        let _ = write!(
            &mut out,
            r#","gameMode":{},"uptimeSeconds":{uptime_secs},"updatedAt":"#,
            entry.summary.game_mode
        );
        push_json_string(&mut out, &entry_updated);
        out.push('}');
    }

    out.push_str(r#"],"updatedAt":"#);
    push_json_string(&mut out, &format_iso8601_utc(now_unix_secs));
    out.push('}');
    out
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\u{0008}' => out.push_str(r#"\b"#),
            '\u{000C}' => out.push_str(r#"\f"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Formats a Unix timestamp in seconds as RFC 3339 / ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub(crate) fn format_iso8601_utc(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (exact proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_transient_accept_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn iso8601_utc_formats_epoch_leap_year_and_2026_dates() {
        assert_eq!(format_iso8601_utc(0), "1970-01-01T00:00:00Z");
        // 2024-02-29T12:34:56Z (leap year)
        assert_eq!(format_iso8601_utc(1_709_210_096), "2024-02-29T12:34:56Z");
        // 2026-12-17T02:00:00Z
        assert_eq!(format_iso8601_utc(1_797_472_800), "2026-12-17T02:00:00Z");
    }

    #[test]
    fn constant_time_auth_checks_bearer_and_x_relay_token() {
        assert!(ct_eq_bytes(b"secret123", b"secret123"));
        assert!(!ct_eq_bytes(b"secret123", b"secret124"));
        assert!(!ct_eq_bytes(b"secret", b"secret123"));

        assert!(is_authorized(Some("Bearer my-secret"), None, "my-secret"));
        assert!(is_authorized(Some("bearer my-secret"), None, "my-secret"));
        assert!(is_authorized(None, Some("my-secret"), "my-secret"));
        assert!(!is_authorized(Some("Bearer wrong"), None, "my-secret"));
        assert!(!is_authorized(Some("Basic my-secret"), None, "my-secret"));
        assert!(!is_authorized(None, None, "my-secret"));
    }

    #[test]
    fn json_rendering_escapes_special_chars_and_matches_contract() {
        let now = Instant::now();
        let entry_with_pw = PublicRoomEntry {
            tunnel_id: 0x00ab_cdef,
            public_port: 41000,
            summary: PublicRoomSummary {
                world_name: "Mundo \"Alpha\" \\ 1".to_owned(),
                host_name: "Omar\nHost".to_owned(),
                players: 2,
                max_players: 8,
                password_required: true,
                game_version: "2.5.42.0".to_owned(),
                game_mode: 0,
            },
            public_password: Some("12\"34\\".to_owned()),
            room_created_at: now,
            meta_updated_at: now,
            meta_updated_unix_secs: 1_797_472_800,
        };
        let entry_without_pw = PublicRoomEntry {
            tunnel_id: 0x0000_0002,
            public_port: 41001,
            summary: PublicRoomSummary {
                world_name: "Abierto".to_owned(),
                host_name: "Libre".to_owned(),
                players: 1,
                max_players: 8,
                password_required: false,
                game_version: "2.5.42.0".to_owned(),
                game_mode: 2,
            },
            // Even if accidentally populated when password_required == false, renderer must emit null.
            public_password: Some("should-never-appear".to_owned()),
            room_created_at: now,
            meta_updated_at: now,
            meta_updated_unix_secs: 1_797_472_800,
        };

        let json = render_rooms_json(
            &[entry_with_pw, entry_without_pw],
            IpAddr::V4(Ipv4Addr::new(160, 34, 220, 57)),
            now,
            1_797_472_800,
        );
        assert_eq!(
            json,
            r#"{"mode":"live","rooms":[{"id":"0x00abcdef","address":"160.34.220.57:41000","worldName":"Mundo \"Alpha\" \\ 1","hostName":"Omar\nHost","players":2,"maxPlayers":8,"passwordRequired":true,"publicPassword":"12\"34\\","gameVersion":"2.5.42.0","gameMode":0,"uptimeSeconds":0,"updatedAt":"2026-12-17T02:00:00Z"},{"id":"0x00000002","address":"160.34.220.57:41001","worldName":"Abierto","hostName":"Libre","players":1,"maxPlayers":8,"passwordRequired":false,"publicPassword":null,"gameVersion":"2.5.42.0","gameMode":2,"uptimeSeconds":0,"updatedAt":"2026-12-17T02:00:00Z"}],"updatedAt":"2026-12-17T02:00:00Z"}"#
        );
    }
}
