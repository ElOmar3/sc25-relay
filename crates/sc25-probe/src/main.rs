use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sc25_proto::sc25::{
    build_scdq, format_hex_dump, format_hex_lower, local_discovery_ports, parse_local_port,
    parse_scsi, DiscoveryFlag, ServerInfo, COMMS_RECV_BUFFER_SIZE, DEFAULT_PORT, PORT_SCAN_END,
    PORT_SCAN_START, PROTOCOL_VERSION,
};

const DEFAULT_TIMEOUT_MS: u64 = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliConfig {
    target: Option<SocketAddr>,
    local_port: Option<u16>,
    timeout: Duration,
    flag: DiscoveryFlag,
    show_hex: bool,
    show_help: bool,
}

#[derive(Debug)]
struct ProbeResponse {
    source: SocketAddr,
    rtt: Duration,
    raw: Vec<u8>,
    parsed: Result<ServerInfo, sc25_proto::Sc25Error>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match parse_args(&args) {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            print_usage();
            return ExitCode::from(2);
        }
    };

    if cfg.show_help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let targets = build_targets(cfg.target, cfg.local_port);
    let echo_time = current_echo_time();

    match (cfg.target, cfg.local_port) {
        (Some(addr), _) => println!(
            "Probing Survivalcraft 2.5 target {addr} (flag={}, timeout={} ms)...",
            cfg.flag as u8,
            cfg.timeout.as_millis()
        ),
        (None, Some(port)) => println!(
            "Probing Survivalcraft 2.5 on 127.0.0.1:{port} (flag={}, timeout={} ms)...",
            cfg.flag as u8,
            cfg.timeout.as_millis()
        ),
        (None, None) => println!(
            "Scanning Survivalcraft 2.5 on 127.0.0.1:{PORT_SCAN_START}..={PORT_SCAN_END} (flag={}, timeout={} ms)...",
            cfg.flag as u8,
            cfg.timeout.as_millis()
        ),
    }

    let responses = match run_probe(&targets, cfg.flag, echo_time, cfg.timeout) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("error: probe failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    if responses.is_empty() {
        println!("\nNo Survivalcraft 2.5 responses received.");
        println!(
            "Make sure a Survivalcraft 2.5 world is currently open/hosting on the target address."
        );
        return ExitCode::SUCCESS;
    }

    for resp in &responses {
        print_response(resp, echo_time, cfg.show_hex);
    }

    println!("\nDone: received {} response(s).", responses.len());
    ExitCode::SUCCESS
}

fn print_usage() {
    println!("sc25-probe — Live UDP discovery probe (SCDQ/SCSI) for Survivalcraft 2.5");
    println!();
    println!("USAGE:");
    println!("    sc25-probe [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!("    -t, --target <IP[:PORT]>   Probe a specific IPv4/IPv6 endpoint (default port: {DEFAULT_PORT})");
    println!("                               Without --target or --local-port, scans 127.0.0.1:{PORT_SCAN_START}..={PORT_SCAN_END}");
    println!("        --local-port <PORT>    Probe a specific local Survivalcraft 2.5 UDP port on 127.0.0.1 (1..=65535)");
    println!(
        "        --hex                  Always print full hex + ASCII dump of received datagrams"
    );
    println!("        --timeout-ms <MS>      Receive timeout in milliseconds (default: {DEFAULT_TIMEOUT_MS})");
    println!(
        "        --lan                  Send SCDQ with flag=1 (LAN) instead of flag=0 (directed)"
    );
    println!("    -h, --help                 Show this help message");
}

fn parse_args(args: &[String]) -> Result<CliConfig, String> {
    let mut target: Option<SocketAddr> = None;
    let mut local_port: Option<u16> = None;
    let mut timeout_ms: u64 = DEFAULT_TIMEOUT_MS;
    let mut flag = DiscoveryFlag::Directed;
    let mut show_hex = false;
    let mut show_help = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                show_help = true;
            }
            "--hex" => {
                show_hex = true;
            }
            "--lan" => {
                flag = DiscoveryFlag::Lan;
            }
            "-t" | "--target" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| format!("missing value for {arg}"))?;
                target = Some(parse_target_addr(value)?);
            }
            "--local-port" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| String::from("missing value for --local-port"))?;
                local_port = Some(parse_local_port_arg(value)?);
            }
            "--timeout-ms" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| String::from("missing value for --timeout-ms"))?;
                timeout_ms = parse_timeout_ms(value)?;
            }
            other => {
                if let Some(val) = other.strip_prefix("--target=") {
                    target = Some(parse_target_addr(val)?);
                } else if let Some(val) = other.strip_prefix("--local-port=") {
                    local_port = Some(parse_local_port_arg(val)?);
                } else if let Some(val) = other.strip_prefix("--timeout-ms=") {
                    timeout_ms = parse_timeout_ms(val)?;
                } else {
                    return Err(format!("unknown argument: '{other}'"));
                }
            }
        }
        i += 1;
    }

    if !show_help && target.is_some() && local_port.is_some() {
        return Err(String::from(
            "--local-port cannot be combined with --target (specify the port in --target <IP:PORT> instead)",
        ));
    }

    Ok(CliConfig {
        target,
        local_port,
        timeout: Duration::from_millis(timeout_ms),
        flag,
        show_hex,
        show_help,
    })
}

fn parse_local_port_arg(raw: &str) -> Result<u16, String> {
    parse_local_port(raw).map_err(|_| {
        format!(
            "invalid --local-port '{}': expected integer 1..=65535",
            raw.trim()
        )
    })
}

fn parse_target_addr(raw: &str) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from("target address cannot be empty"));
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return Ok(sock);
    }
    // Also accept bare IPv4/IPv6 addresses without port (defaulting to 40200, like SC2.5).
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    Err(format!(
        "invalid target '{trimmed}': expected IPv4:PORT, [IPv6]:PORT, or numeric IP (Survivalcraft 2.5 does not use DNS)"
    ))
}

fn parse_timeout_ms(raw: &str) -> Result<u64, String> {
    let ms = raw
        .parse::<u64>()
        .map_err(|_| format!("invalid --timeout-ms value '{raw}': expected positive integer"))?;
    if ms == 0 {
        return Err(String::from("--timeout-ms must be greater than 0"));
    }
    Ok(ms)
}

fn build_targets(target: Option<SocketAddr>, local_port: Option<u16>) -> Vec<SocketAddr> {
    match target {
        Some(addr) => vec![addr],
        None => local_discovery_ports(local_port)
            .into_iter()
            .map(|port| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
            .collect(),
    }
}

fn current_echo_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn run_probe(
    targets: &[SocketAddr],
    flag: DiscoveryFlag,
    echo_time: f64,
    timeout: Duration,
) -> io::Result<Vec<ProbeResponse>> {
    let is_ipv6 = targets.first().is_some_and(SocketAddr::is_ipv6);
    let bind_addr = if is_ipv6 {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };

    let socket = UdpSocket::bind(bind_addr)?;
    let packet = build_scdq(flag, echo_time)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;

    let probe_start = Instant::now();
    let mut sent_at: HashMap<SocketAddr, Instant> = HashMap::with_capacity(targets.len());

    for &target in targets {
        sent_at.insert(target, Instant::now());
        socket.send_to(&packet, target)?;
    }

    let deadline = probe_start + timeout;
    let mut recv_buf = vec![0u8; COMMS_RECV_BUFFER_SIZE];
    let mut responses = Vec::new();
    let mut seen_sources: HashSet<SocketAddr> = HashSet::new();

    loop {
        let now = Instant::now();
        let Some(remaining) = deadline.checked_duration_since(now) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }

        socket.set_read_timeout(Some(remaining))?;

        match socket.recv_from(&mut recv_buf) {
            Ok((len, src)) => {
                let recv_time = Instant::now();
                let start = sent_at.get(&src).copied().unwrap_or(probe_start);
                let rtt = recv_time.saturating_duration_since(start);
                let raw = recv_buf[..len].to_vec();
                let parsed = parse_scsi(&raw);

                seen_sources.insert(src);
                responses.push(ProbeResponse {
                    source: src,
                    rtt,
                    raw,
                    parsed,
                });

                // Stop immediately once every targeted endpoint has replied.
                if targets.len() == 1 && targets[0] == src {
                    break;
                }
                if seen_sources.len() >= targets.len() {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            // On Windows, probing closed localhost UDP ports triggers ICMP Port Unreachable
            // which surfaces as WSAECONNRESET (ConnectionReset). Ignore and keep listening for
            // active ports until the deadline.
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused
                ) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        }
    }

    Ok(responses)
}

fn print_response(resp: &ProbeResponse, sent_echo_time: f64, force_hex: bool) {
    let rtt_ms = resp.rtt.as_secs_f64() * 1000.0;
    println!();
    println!(
        "[+] Response from {} ({} bytes, RTT {:.2} ms)",
        resp.source,
        resp.raw.len(),
        rtt_ms
    );

    match &resp.parsed {
        Ok(info) => {
            let proto_note = if info.protocol == PROTOCOL_VERSION {
                ""
            } else {
                " (unexpected; expected 6)"
            };
            let echo_matches = (info.echo_time - sent_echo_time).abs() < 1e-6;
            println!("    protocol       : {}{proto_note}", info.protocol);
            println!("    game_version   : {}", info.game_version);
            println!("    instance_name  : {}", info.instance_name);
            println!("    motd           : {}", info.motd);
            println!("    host_name      : {}", info.host_name);
            println!("    game_mode      : {}", info.game_mode);
            println!(
                "    players        : {}/{}",
                info.current_players, info.max_players
            );
            println!(
                "    flags          : 0x{:02X} (password_required={}, is_full={})",
                info.flags,
                info.password_required(),
                info.is_full()
            );
            println!(
                "    echo_time      : {:.6} (matches_query={echo_matches})",
                info.echo_time
            );
            println!(
                "    server_guid    : {} (raw: {})",
                info.server_guid_string(),
                format_hex_lower(&info.server_guid)
            );
            println!("    connect_nonce  : {}", info.connect_nonce_hex());

            if force_hex {
                println!("    raw_hex_dump   :");
                for line in format_hex_dump(&resp.raw).lines() {
                    println!("      {line}");
                }
            }
        }
        Err(err) => {
            println!("    [!] Failed to parse SCSI: {err}");
            println!("    raw_hex_dump   :");
            for line in format_hex_dump(&resp.raw).lines() {
                println!("      {line}");
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sc25_proto::sc25::{encode_scsi, parse_scdq, FLAG_PASSWORD_REQUIRED};
    use std::thread;

    #[test]
    fn cli_arg_parsing_defaults_and_options() {
        let default_cfg = parse_args(&[]).unwrap();
        assert_eq!(default_cfg.target, None);
        assert_eq!(default_cfg.local_port, None);
        assert_eq!(
            default_cfg.timeout,
            Duration::from_millis(DEFAULT_TIMEOUT_MS)
        );
        assert_eq!(default_cfg.flag, DiscoveryFlag::Directed);
        assert!(!default_cfg.show_hex);
        assert!(!default_cfg.show_help);
        assert_eq!(build_targets(None, None).len(), 10);

        let args: Vec<String> = [
            "--target",
            "127.0.0.1:40205",
            "--hex",
            "--timeout-ms",
            "800",
            "--lan",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let cfg = parse_args(&args).unwrap();
        assert_eq!(cfg.target, Some("127.0.0.1:40205".parse().unwrap()));
        assert_eq!(cfg.local_port, None);
        assert_eq!(cfg.timeout, Duration::from_millis(800));
        assert_eq!(cfg.flag, DiscoveryFlag::Lan);
        assert!(cfg.show_hex);

        // --local-port targets only 127.0.0.1:<port>
        let custom_args: Vec<String> = ["--local-port", "45123"]
            .into_iter()
            .map(String::from)
            .collect();
        let custom_cfg = parse_args(&custom_args).unwrap();
        assert_eq!(custom_cfg.target, None);
        assert_eq!(custom_cfg.local_port, Some(45123));
        assert_eq!(
            build_targets(custom_cfg.target, custom_cfg.local_port),
            vec!["127.0.0.1:45123".parse().unwrap()]
        );

        let custom_eq: Vec<String> = ["--local-port=65535"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(parse_args(&custom_eq).unwrap().local_port, Some(65535));

        // Invalid --local-port values rejected
        for invalid in ["0", "65536", "-1", "abc", ""] {
            let bad_port: Vec<String> = ["--local-port", invalid]
                .into_iter()
                .map(String::from)
                .collect();
            assert!(
                parse_args(&bad_port).is_err(),
                "expected error for --local-port '{invalid}'"
            );
        }

        // Missing value for --local-port rejected
        let missing: Vec<String> = ["--local-port"].into_iter().map(String::from).collect();
        assert!(parse_args(&missing).is_err());

        // Combining --target and --local-port rejected
        let conflict: Vec<String> = ["--target", "127.0.0.1:40200", "--local-port", "45123"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&conflict).is_err());

        // Bare IP defaults to 40200
        let bare: Vec<String> = ["--target=192.168.1.10"]
            .into_iter()
            .map(String::from)
            .collect();
        let bare_cfg = parse_args(&bare).unwrap();
        assert_eq!(bare_cfg.target, Some("192.168.1.10:40200".parse().unwrap()));

        // DNS hostname rejected
        let bad: Vec<String> = ["--target", "localhost:40200"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&bad).is_err());
    }

    #[test]
    fn live_loopback_probe_parses_mock_scsi_response() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        server_sock
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let expected_guid = [
            0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0,
            0xf0, 0x01,
        ];
        let expected_nonce = [0x5A; 16];

        let handle = thread::spawn(move || {
            let mut buf = [0u8; 256];
            let (len, peer) = server_sock.recv_from(&mut buf).unwrap();
            let req = parse_scdq(&buf[..len]).unwrap();
            assert_eq!(req.flag, DiscoveryFlag::Directed);

            let info = ServerInfo {
                echo_time: req.echo_time,
                protocol: PROTOCOL_VERSION,
                game_version: "2.5.42.0".to_owned(),
                instance_name: "TestBox".to_owned(),
                server_guid: expected_guid,
                motd: "Prueba local 2.5".to_owned(),
                host_name: "HostPC".to_owned(),
                game_mode: 2,
                current_players: 1,
                max_players: 8,
                flags: FLAG_PASSWORD_REQUIRED,
                connect_nonce: expected_nonce,
            };
            let mut wire = Vec::new();
            encode_scsi(&info, &mut wire).unwrap();
            server_sock.send_to(&wire, peer).unwrap();
        });

        let responses = run_probe(
            &[server_addr],
            DiscoveryFlag::Directed,
            42.125,
            Duration::from_secs(2),
        )
        .unwrap();
        handle.join().unwrap();

        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].source, server_addr);
        let info = responses[0].parsed.as_ref().unwrap();
        assert_eq!(info.protocol, 6);
        assert_eq!(info.game_version, "2.5.42.0");
        assert_eq!(info.instance_name, "TestBox");
        assert_eq!(info.motd, "Prueba local 2.5");
        assert_eq!(info.host_name, "HostPC");
        assert_eq!(info.server_guid, expected_guid);
        assert_eq!(info.connect_nonce, expected_nonce);
        assert!(info.password_required());
        assert!(!info.is_full());
    }
}
