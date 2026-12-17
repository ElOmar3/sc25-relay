//! Lightweight host agent (`sc25-host`) for Survivalcraft 2.5 UDP-over-UDP tunnels.
//!
//! Responsibilities:
//! - Autodetect a running local Survivalcraft 2.5 world on `127.0.0.1:40200..=40209` via
//!   directed `SCDQ` probes (unless `--local-port` + `--no-wait` is specified).
//! - Register a public UDP tunnel endpoint with `sc25-relay` and display the exact numeric
//!   `IPv4:PORT` address ready to paste into Survivalcraft 2.5's *Server Address* field.
//! - Maintain a dedicated local ephemeral UDP socket (`127.0.0.1:0`) per remote `peer_id`
//!   so Survivalcraft 2.5's `PeersByAddress` tracks every player independently with full
//!   endpoint stickiness (`SCDQ -> SCSI -> SCCR/SCCA -> gameplay`).
//! - Keep the tunnel alive with periodic `KeepAlive` / `KeepAliveAck` probes, automatically
//!   re-registering if 3 consecutive ACKs are missed, and sending `Unregister` on Ctrl+C.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sc25_proto::sc25::{
    build_scdq, parse_scsi, DiscoveryFlag, ServerInfo, PORT_SCAN_END, PORT_SCAN_START,
};
use sc25_proto::tunnel::{
    reject_reason_str, TunnelMessage, MAX_GAME_DATAGRAM_LEN, MAX_TUNNEL_DATAGRAM_LEN,
};
use tokio::net::{lookup_host, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Interval between local Survivalcraft 2.5 discovery scans during autodetection.
pub const DEFAULT_DETECT_INTERVAL: Duration = Duration::from_secs(2);
/// Probe listen window per discovery scan iteration.
pub const DEFAULT_DETECT_PROBE_WINDOW: Duration = Duration::from_millis(500);
/// Default interval between tunnel `KeepAlive` heartbeats.
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Number of consecutive missed `KeepAliveAck`s before automatically re-registering.
pub const DEFAULT_KEEPALIVE_MISS_THRESHOLD: u32 = 3;
/// Default local peer socket inactivity timeout (slightly longer than relay's 90 s default).
pub const DEFAULT_LOCAL_PEER_TIMEOUT: Duration = Duration::from_secs(105);
/// Initial retry backoff while awaiting `RegisterAck`.
pub const DEFAULT_REGISTER_RETRY_INITIAL: Duration = Duration::from_millis(500);
/// Maximum retry backoff while awaiting `RegisterAck`.
pub const DEFAULT_REGISTER_RETRY_MAX: Duration = Duration::from_secs(5);

const UDP_RECV_BUF_LEN: usize = 2048;
/// Windows `WSAEMSGSIZE` (10040): received datagram exceeded buffer size.
const WSAEMSGSIZE: i32 = 10040;

/// Runtime configuration for [`run_host`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// Relay address as `host:port` or `ip:port` (e.g. `127.0.0.1:40199`).
    pub relay: String,
    /// Optional fixed local Survivalcraft 2.5 UDP port. When `None`, scans `40200..=40209`.
    pub local_port: Option<u16>,
    /// Skip waiting for a local `SCSI` response (requires `local_port` to be `Some`).
    pub no_wait: bool,
    /// Interval between autodetection scans.
    pub detect_interval: Duration,
    /// Timeout per single discovery probe window.
    pub detect_probe_window: Duration,
    /// Interval between `KeepAlive` heartbeats.
    pub keepalive_interval: Duration,
    /// Consecutive missed `KeepAliveAck`s before re-registering.
    pub keepalive_miss_threshold: u32,
    /// Local inactivity timeout after which a peer's local UDP socket is closed.
    pub local_peer_timeout: Duration,
    /// Initial backoff while registering with the relay.
    pub register_retry_initial: Duration,
    /// Maximum backoff while registering with the relay.
    pub register_retry_max: Duration,
}

impl HostConfig {
    /// Creates a new configuration with defaults for the given relay address.
    pub fn new(relay: impl Into<String>) -> Self {
        Self {
            relay: relay.into(),
            local_port: None,
            no_wait: false,
            detect_interval: DEFAULT_DETECT_INTERVAL,
            detect_probe_window: DEFAULT_DETECT_PROBE_WINDOW,
            keepalive_interval: DEFAULT_KEEPALIVE_INTERVAL,
            keepalive_miss_threshold: DEFAULT_KEEPALIVE_MISS_THRESHOLD,
            local_peer_timeout: DEFAULT_LOCAL_PEER_TIMEOUT,
            register_retry_initial: DEFAULT_REGISTER_RETRY_INITIAL,
            register_retry_max: DEFAULT_REGISTER_RETRY_MAX,
        }
    }

    /// Validates configuration invariants.
    pub fn validate(&self) -> Result<(), String> {
        if self.relay.trim().is_empty() {
            return Err(String::from("--relay is required (e.g. 127.0.0.1:40199)"));
        }
        if let Some(port) = self.local_port {
            if port == 0 {
                return Err(String::from("--local-port must be between 1 and 65535"));
            }
        }
        if self.no_wait && self.local_port.is_none() {
            return Err(String::from("--no-wait requires --local-port <PORT>"));
        }
        if self.keepalive_interval.is_zero() {
            return Err(String::from("keepalive_interval must be > 0"));
        }
        if self.keepalive_miss_threshold == 0 {
            return Err(String::from("keepalive_miss_threshold must be > 0"));
        }
        if self.local_peer_timeout.is_zero() {
            return Err(String::from("local_peer_timeout must be > 0"));
        }
        Ok(())
    }

    fn local_cleanup_interval(&self) -> Duration {
        (self.local_peer_timeout / 3).clamp(Duration::from_millis(50), Duration::from_secs(5))
    }
}

/// Parsed CLI options for `sc25-host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub config: HostConfig,
    pub show_help: bool,
}

/// Active tunnel session metadata published when the host finishes registering.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSessionInfo {
    pub tunnel_id: u32,
    pub token: u64,
    pub relay_addr: SocketAddr,
    pub public_addr: SocketAddr,
    pub public_port: u16,
    pub local_port: u16,
    pub server_info: Option<ServerInfo>,
}

/// Prints CLI usage instructions to stdout.
pub fn print_usage() {
    println!("sc25-host — Host agent for Survivalcraft 2.5 UDP-over-UDP tunnels");
    println!();
    println!("USAGE:");
    println!("    sc25-host --relay <HOST_OR_IP:PORT> [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!("    --relay <HOST_OR_IP:PORT>   Relay control endpoint (required; e.g. 127.0.0.1:40199)");
    println!("    --local-port <U16>          Local Survivalcraft 2.5 UDP port (default: auto-scan 40200..=40209)");
    println!("    --no-wait                   Open tunnel immediately without waiting for local SCSI (requires --local-port)");
    println!("    -h, --help                  Show this help message");
}

/// Parses command-line arguments (without argv[0]) into [`CliOptions`].
pub fn parse_args(args: &[String]) -> Result<CliOptions, String> {
    let mut relay: Option<String> = None;
    let mut local_port: Option<u16> = None;
    let mut no_wait = false;
    let mut show_help = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                show_help = true;
            }
            "--no-wait" => {
                no_wait = true;
            }
            "--relay" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| String::from("missing value for --relay"))?;
                relay = Some(value.clone());
            }
            "--local-port" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| String::from("missing value for --local-port"))?;
                local_port = Some(parse_port_arg(value)?);
            }
            other => {
                if let Some(val) = other.strip_prefix("--relay=") {
                    relay = Some(val.to_owned());
                } else if let Some(val) = other.strip_prefix("--local-port=") {
                    local_port = Some(parse_port_arg(val)?);
                } else {
                    return Err(format!("unknown argument: '{other}'"));
                }
            }
        }
        i += 1;
    }

    if show_help {
        return Ok(CliOptions {
            config: HostConfig::new(""),
            show_help: true,
        });
    }

    let relay_str = relay.ok_or_else(|| {
        String::from("missing required argument --relay <HOST_OR_IP:PORT>")
    })?;

    let mut config = HostConfig::new(relay_str);
    config.local_port = local_port;
    config.no_wait = no_wait;
    config.validate()?;

    Ok(CliOptions {
        config,
        show_help: false,
    })
}

fn parse_port_arg(raw: &str) -> Result<u16, String> {
    let port = raw
        .parse::<u16>()
        .map_err(|_| format!("invalid --local-port '{raw}': expected integer 1..=65535"))?;
    if port == 0 {
        return Err(String::from("--local-port must be between 1 and 65535"));
    }
    Ok(port)
}

/// Resolves the relay address string, preferring IPv4 for Survivalcraft 2.5 compatibility.
pub async fn resolve_relay_addr(relay: &str) -> io::Result<SocketAddr> {
    let resolved: Vec<SocketAddr> = lookup_host(relay).await?.collect();
    if resolved.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("could not resolve relay address '{relay}'"),
        ));
    }

    if let Some(&v4) = resolved.iter().find(|addr| addr.is_ipv4()) {
        return Ok(v4);
    }

    let first = resolved[0];
    println!(
        "[host] WARNING: relay '{relay}' resolved only to IPv6 ({first}). Survivalcraft 2.5 requires numeric addresses and players on IPv4-only networks will not be able to connect."
    );
    Ok(first)
}

/// Formats a numeric `SocketAddr` in the exact format accepted by Survivalcraft 2.5 *Server Address*.
pub fn format_sc25_address(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
    }
}

/// Runs the host agent until `shutdown_rx` becomes `true`.
///
/// If `session_tx` is provided, updates it whenever a tunnel session is established (or cleared on
/// re-registration/shutdown).
pub async fn run_host(
    config: HostConfig,
    mut shutdown_rx: watch::Receiver<bool>,
    session_tx: Option<watch::Sender<Option<HostSessionInfo>>>,
) -> io::Result<()> {
    config
        .validate()
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

    let relay_addr = resolve_relay_addr(&config.relay).await?;
    println!("[host] relay resolved: {} -> {relay_addr}", config.relay);

    let (local_port, server_info) = match detect_or_wait_local_world(&config, &mut shutdown_rx).await? {
        Some(found) => found,
        None => {
            println!("[host] cancelled before detecting a local world.");
            return Ok(());
        }
    };

    let local_target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_port);
    let relay_bind = if relay_addr.is_ipv6() {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };
    let relay_sock = Arc::new(UdpSocket::bind(relay_bind).await?);

    // Outer loop handles initial registration and automatic re-registration after relay restarts.
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let Some((tunnel_id, token, public_port)) =
            register_with_backoff(&relay_sock, relay_addr, &config, &mut shutdown_rx).await?
        else {
            break;
        };

        let public_addr = SocketAddr::new(relay_addr.ip(), public_port);
        let info = HostSessionInfo {
            tunnel_id,
            token,
            relay_addr,
            public_addr,
            public_port,
            local_port,
            server_info: server_info.clone(),
        };

        print_tunnel_banner(&info);

        if let Some(ref tx) = session_tx {
            let _ = tx.send(Some(info));
        }

        let outcome = run_active_session(
            &relay_sock,
            relay_addr,
            local_target,
            tunnel_id,
            token,
            &config,
            &mut shutdown_rx,
        )
        .await?;

        if let Some(ref tx) = session_tx {
            let _ = tx.send(None);
        }

        match outcome {
            SessionOutcome::Shutdown => {
                send_unregister(&relay_sock, relay_addr, tunnel_id, token).await;
                println!("[host] unregistered tunnel 0x{tunnel_id:08x}; exiting cleanly.");
                break;
            }
            SessionOutcome::Reconnect => {
                println!(
                    "[host] re-registering tunnel with relay {relay_addr}..."
                );
            }
        }
    }

    Ok(())
}

enum SessionOutcome {
    Shutdown,
    Reconnect,
}

async fn detect_or_wait_local_world(
    config: &HostConfig,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> io::Result<Option<(u16, Option<ServerInfo>)>> {
    if config.no_wait {
        if let Some(port) = config.local_port {
            println!(
                "[host] --no-wait enabled; forwarding directly to 127.0.0.1:{port} without prior SCSI check."
            );
            return Ok(Some((port, None)));
        }
    }

    let ports: Vec<u16> = match config.local_port {
        Some(port) => {
            println!(
                "[host] waiting for Survivalcraft 2.5 world on 127.0.0.1:{port} (SCDQ flag=0 every {}s)...",
                config.detect_interval.as_secs()
            );
            vec![port]
        }
        None => {
            println!(
                "[host] scanning 127.0.0.1:{PORT_SCAN_START}..={PORT_SCAN_END} for an active Survivalcraft 2.5 world (every {}s)...",
                config.detect_interval.as_secs()
            );
            (PORT_SCAN_START..=PORT_SCAN_END).collect()
        }
    };

    loop {
        if *shutdown_rx.borrow() {
            return Ok(None);
        }

        if let Some((port, info)) =
            probe_local_ports(&ports, config.detect_probe_window, shutdown_rx).await?
        {
            println!(
                "[host] detected Survivalcraft 2.5 world '{}' on 127.0.0.1:{port} (v{}, players {}/{}, password={})",
                info.instance_name,
                info.game_version,
                info.current_players,
                info.max_players,
                if info.password_required() { "yes" } else { "no" }
            );
            return Ok(Some((port, Some(info))));
        }

        if *shutdown_rx.borrow() {
            return Ok(None);
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return Ok(None);
                }
            }
            _ = tokio::time::sleep(config.detect_interval) => {}
        }
    }
}

async fn probe_local_ports(
    ports: &[u16],
    window: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> io::Result<Option<(u16, ServerInfo)>> {
    let sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
    let echo_time = current_unix_secs_f64();
    let scdq = build_scdq(DiscoveryFlag::Directed, echo_time)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;

    for &port in ports {
        let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let _ = sock.send_to(&scdq, target).await;
    }

    let deadline = tokio::time::Instant::now() + window;
    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];

    loop {
        if *shutdown_rx.borrow() {
            return Ok(None);
        }

        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return Ok(None);
                }
            }
            _ = &mut sleep => {
                return Ok(None);
            }
            recv = sock.recv_from(&mut recv_buf) => {
                match recv {
                    Ok((len, src)) => {
                        if src.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) || !ports.contains(&src.port()) {
                            continue;
                        }
                        if let Ok(info) = parse_scsi(&recv_buf[..len]) {
                            return Ok(Some((src.port(), info)));
                        }
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => return Err(err),
                }
            }
        }
    }
}

async fn register_with_backoff(
    relay_sock: &UdpSocket,
    relay_addr: SocketAddr,
    config: &HostConfig,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> io::Result<Option<(u32, u64, u16)>> {
    let mut backoff = config.register_retry_initial;
    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];

    let register_len = TunnelMessage::Register { requested_port: 0 }
        .encode(&mut send_buf)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;

    let mut attempt: u32 = 0;

    loop {
        if *shutdown_rx.borrow() {
            return Ok(None);
        }

        attempt = attempt.saturating_add(1);
        if attempt > 1 {
            println!("[host] retrying tunnel registration (attempt #{attempt})...");
        }

        if let Err(err) = relay_sock.send_to(&send_buf[..register_len], relay_addr).await {
            if !is_ignorable_udp_error(&err) {
                eprintln!("[host] warning: failed sending Register to {relay_addr}: {err}");
            }
        }

        let deadline = tokio::time::Instant::now() + backoff;

        loop {
            let sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(sleep);

            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        return Ok(None);
                    }
                }
                _ = &mut sleep => {
                    break;
                }
                recv = relay_sock.recv_from(&mut recv_buf) => {
                    match recv {
                        Ok((len, src)) => {
                            if src != relay_addr || len == 0 || len > MAX_TUNNEL_DATAGRAM_LEN {
                                continue;
                            }
                            match TunnelMessage::decode(&recv_buf[..len]) {
                                Ok(TunnelMessage::RegisterAck {
                                    tunnel_id,
                                    token,
                                    public_port,
                                }) if tunnel_id != 0 && public_port != 0 => {
                                    return Ok(Some((tunnel_id, token, public_port)));
                                }
                                Ok(TunnelMessage::RegisterReject { reason }) => {
                                    eprintln!(
                                        "[host] relay rejected registration: {} (code={reason}); retrying in {} ms",
                                        reject_reason_str(reason),
                                        backoff.as_millis()
                                    );
                                    // Wait remaining backoff before trying again.
                                    tokio::select! {
                                        biased;
                                        changed = shutdown_rx.changed() => {
                                            if changed.is_err() || *shutdown_rx.borrow() {
                                                return Ok(None);
                                            }
                                        }
                                        _ = tokio::time::sleep_until(deadline) => {}
                                    }
                                    break;
                                }
                                _ => continue,
                            }
                        }
                        Err(err) if is_ignorable_udp_error(&err) => continue,
                        Err(err) => return Err(err),
                    }
                }
            }
        }

        backoff = (backoff.saturating_mul(2)).min(config.register_retry_max);
    }
}

struct PeerSocketHandle {
    sock: Arc<UdpSocket>,
    local_port: u16,
    last_activity_ms: Arc<AtomicU64>,
    stop_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}

async fn run_active_session(
    relay_sock: &Arc<UdpSocket>,
    relay_addr: SocketAddr,
    local_target: SocketAddr,
    tunnel_id: u32,
    token: u64,
    config: &HostConfig,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> io::Result<SessionOutcome> {
    let session_start = Instant::now();
    let mut peers: HashMap<u16, PeerSocketHandle> = HashMap::new();

    let mut keepalive_tick = tokio::time::interval(config.keepalive_interval);
    keepalive_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive_tick.tick().await;

    let mut cleanup_tick = tokio::time::interval(config.local_cleanup_interval());
    cleanup_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    cleanup_tick.tick().await;

    let local_peer_timeout_ms =
        u64::try_from(config.local_peer_timeout.as_millis()).unwrap_or(u64::MAX);

    let mut pending_ack = false;
    let mut missed_acks: u32 = 0;

    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];
    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];

    let outcome = loop {
        if *shutdown_rx.borrow() {
            break SessionOutcome::Shutdown;
        }

        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break SessionOutcome::Shutdown;
                }
            }
            _ = keepalive_tick.tick() => {
                if pending_ack {
                    missed_acks = missed_acks.saturating_add(1);
                    if missed_acks >= config.keepalive_miss_threshold {
                        eprintln!(
                            "[host] WARNING: missed {missed_acks} consecutive KeepAliveAck(s) from {relay_addr}; tunnel lost or relay restarted."
                        );
                        break SessionOutcome::Reconnect;
                    }
                    eprintln!(
                        "[host] warning: missed KeepAliveAck ({missed_acks}/{})",
                        config.keepalive_miss_threshold
                    );
                }

                let ka = TunnelMessage::KeepAlive {
                    tunnel_id,
                    token,
                    timestamp_ms: current_unix_ms(),
                };
                if let Ok(n) = ka.encode(&mut send_buf) {
                    if let Err(err) = relay_sock.send_to(&send_buf[..n], relay_addr).await {
                        if !is_ignorable_udp_error(&err) {
                            eprintln!("[host] warning: KeepAlive send failed: {err}");
                        }
                    }
                }
                pending_ack = true;
            }
            _ = cleanup_tick.tick() => {
                let now_ms = elapsed_ms(session_start);
                let expired: Vec<u16> = peers
                    .iter()
                    .filter_map(|(&peer_id, handle)| {
                        let last = handle.last_activity_ms.load(Ordering::Relaxed);
                        if now_ms.saturating_sub(last) >= local_peer_timeout_ms {
                            Some(peer_id)
                        } else {
                            None
                        }
                    })
                    .collect();

                for peer_id in expired {
                    if let Some(handle) = peers.remove(&peer_id) {
                        println!(
                            "[host] peer {peer_id} local socket (127.0.0.1:{}) expired by local inactivity",
                            handle.local_port
                        );
                        stop_peer_handle(handle).await;
                    }
                }
            }
            recv = relay_sock.recv_from(&mut recv_buf) => {
                match recv {
                    Ok((len, src)) => {
                        if src != relay_addr || len == 0 || len > MAX_TUNNEL_DATAGRAM_LEN {
                            continue;
                        }
                        let Ok(msg) = TunnelMessage::decode(&recv_buf[..len]) else {
                            continue;
                        };
                        match msg {
                            TunnelMessage::Data {
                                tunnel_id: msg_tid,
                                token: msg_tok,
                                peer_id,
                                payload,
                            } => {
                                if msg_tid != tunnel_id
                                    || msg_tok != token
                                    || payload.is_empty()
                                    || payload.len() > MAX_GAME_DATAGRAM_LEN
                                {
                                    continue;
                                }

                                let now_ms = elapsed_ms(session_start);
                                if let Some(peer) = peers.get(&peer_id) {
                                    peer.last_activity_ms.store(now_ms, Ordering::Relaxed);
                                    if let Err(err) = peer.sock.send_to(payload, local_target).await {
                                        if !is_ignorable_udp_error(&err) {
                                            eprintln!(
                                                "[host] warning: local forward error for peer {peer_id}: {err}"
                                            );
                                        }
                                    }
                                } else {
                                    match spawn_peer_socket(
                                        peer_id,
                                        tunnel_id,
                                        token,
                                        local_target,
                                        Arc::clone(relay_sock),
                                        relay_addr,
                                        session_start,
                                        now_ms,
                                    )
                                    .await
                                    {
                                        Ok(peer) => {
                                            println!(
                                                "[host] mapped peer_id={peer_id} -> local socket 127.0.0.1:{} -> {local_target}",
                                                peer.local_port
                                            );
                                            if let Err(err) =
                                                peer.sock.send_to(payload, local_target).await
                                            {
                                                if !is_ignorable_udp_error(&err) {
                                                    eprintln!(
                                                        "[host] warning: initial local forward error for peer {peer_id}: {err}"
                                                    );
                                                }
                                            }
                                            peers.insert(peer_id, peer);
                                        }
                                        Err(err) => {
                                            eprintln!(
                                                "[host] error: failed to bind local socket for peer {peer_id}: {err}"
                                            );
                                        }
                                    }
                                }
                            }
                            TunnelMessage::KeepAliveAck {
                                tunnel_id: msg_tid,
                                token: msg_tok,
                                ..
                            } if msg_tid == tunnel_id && msg_tok == token => {
                                pending_ack = false;
                                missed_acks = 0;
                            }
                            TunnelMessage::PeerExpired {
                                tunnel_id: msg_tid,
                                token: msg_tok,
                                peer_id,
                            } if msg_tid == tunnel_id && msg_tok == token => {
                                if let Some(handle) = peers.remove(&peer_id) {
                                    println!(
                                        "[host] peer {peer_id} expired by relay; closed local socket 127.0.0.1:{}",
                                        handle.local_port
                                    );
                                    stop_peer_handle(handle).await;
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => {
                        eprintln!("[host] fatal relay socket error: {err}");
                        close_all_peers(&mut peers).await;
                        return Err(err);
                    }
                }
            }
        }
    };

    close_all_peers(&mut peers).await;
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
async fn spawn_peer_socket(
    peer_id: u16,
    tunnel_id: u32,
    token: u64,
    local_target: SocketAddr,
    relay_sock: Arc<UdpSocket>,
    relay_addr: SocketAddr,
    session_start: Instant,
    initial_ms: u64,
) -> io::Result<PeerSocketHandle> {
    // Bind a distinct local ephemeral port per peer_id so Survivalcraft 2.5's PeersByAddress
    // tracks every remote player independently without address collisions.
    let sock = Arc::new(UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?);
    let local_port = sock.local_addr()?.port();
    let last_activity_ms = Arc::new(AtomicU64::new(initial_ms));
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let reader_sock = Arc::clone(&sock);
    let reader_activity = Arc::clone(&last_activity_ms);

    let join_handle = tokio::spawn(async move {
        let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];
        let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];

        loop {
            if *stop_rx.borrow() {
                break;
            }

            tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                recv = reader_sock.recv_from(&mut recv_buf) => {
                    match recv {
                        Ok((len, src)) => {
                            if src != local_target || len == 0 || len > MAX_GAME_DATAGRAM_LEN {
                                continue;
                            }
                            reader_activity.store(elapsed_ms(session_start), Ordering::Relaxed);
                            let msg = TunnelMessage::Data {
                                tunnel_id,
                                token,
                                peer_id,
                                payload: &recv_buf[..len],
                            };
                            if let Ok(n) = msg.encode(&mut send_buf) {
                                if let Err(err) = relay_sock.send_to(&send_buf[..n], relay_addr).await {
                                    if !is_ignorable_udp_error(&err) {
                                        eprintln!(
                                            "[host] warning: failed forwarding peer {peer_id} reply to relay: {err}"
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) if is_ignorable_udp_error(&err) => continue,
                        Err(err) => {
                            eprintln!(
                                "[host] warning: local socket error for peer {peer_id} (127.0.0.1:{local_port}): {err}"
                            );
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(PeerSocketHandle {
        sock,
        local_port,
        last_activity_ms,
        stop_tx,
        join_handle,
    })
}

async fn stop_peer_handle(handle: PeerSocketHandle) {
    let _ = handle.stop_tx.send(true);
    let _ = handle.join_handle.await;
}

async fn close_all_peers(peers: &mut HashMap<u16, PeerSocketHandle>) {
    for (_, handle) in peers.drain() {
        stop_peer_handle(handle).await;
    }
}

async fn send_unregister(
    relay_sock: &UdpSocket,
    relay_addr: SocketAddr,
    tunnel_id: u32,
    token: u64,
) {
    let mut buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
    let msg = TunnelMessage::Unregister { tunnel_id, token };
    if let Ok(n) = msg.encode(&mut buf) {
        let _ = relay_sock.send_to(&buf[..n], relay_addr).await;
    }
}

fn print_tunnel_banner(info: &HostSessionInfo) {
    let sc25_addr = format_sc25_address(info.public_addr);
    println!();
    println!("================================================================");
    println!("  TUNEL SURVIVALCRAFT 2.5 ACTIVO");
    println!("----------------------------------------------------------------");
    println!("  Server Address (pegar en Join Game):  {sc25_addr}");
    println!("----------------------------------------------------------------");
    println!("  Mundo local  : 127.0.0.1:{}", info.local_port);
    println!("  Relay        : {}", info.relay_addr);
    println!("  Tunnel ID    : 0x{:08x}", info.tunnel_id);
    if let Some(ref world) = info.server_info {
        println!("  Mundo        : {}", world.instance_name);
        println!("  Anfitrion    : {}", world.host_name);
        println!(
            "  Jugadores    : {}/{}",
            world.current_players, world.max_players
        );
        println!(
            "  Contrasena   : {}",
            if world.password_required() {
                "Si"
            } else {
                "No"
            }
        );
        println!("  Version      : {}", world.game_version);
        if !world.motd.is_empty() {
            println!("  MOTD         : {}", world.motd);
        }
    }
    println!("================================================================");
    println!("  Pulsa Ctrl+C para cerrar el tunel y liberar el puerto.");
    println!();
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn current_unix_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[inline]
fn is_ignorable_udp_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
    ) || err.raw_os_error() == Some(WSAEMSGSIZE)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn cli_arg_parsing_valid_and_invalid_combinations() {
        let args: Vec<String> = ["--relay", "127.0.0.1:40199"]
            .into_iter()
            .map(String::from)
            .collect();
        let opts = parse_args(&args).unwrap();
        assert!(!opts.show_help);
        assert_eq!(opts.config.relay, "127.0.0.1:40199");
        assert_eq!(opts.config.local_port, None);
        assert!(!opts.config.no_wait);

        let args2: Vec<String> = [
            "--relay=relay.laniatek.online:40199",
            "--local-port=40201",
            "--no-wait",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let opts2 = parse_args(&args2).unwrap();
        assert_eq!(opts2.config.relay, "relay.laniatek.online:40199");
        assert_eq!(opts2.config.local_port, Some(40201));
        assert!(opts2.config.no_wait);

        // Missing --relay must fail
        assert!(parse_args(&[]).is_err());

        // --no-wait without --local-port must fail
        let bad_nowait: Vec<String> = ["--relay", "127.0.0.1:40199", "--no-wait"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&bad_nowait).is_err());

        // --local-port 0 must fail
        let bad_port: Vec<String> = ["--relay", "127.0.0.1:40199", "--local-port", "0"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&bad_port).is_err());
    }

    #[test]
    fn formats_ipv4_and_ipv6_for_sc25_server_address() {
        let v4: SocketAddr = "203.0.113.10:41000".parse().unwrap();
        assert_eq!(format_sc25_address(v4), "203.0.113.10:41000");

        let v6: SocketAddr = "[2001:db8::1]:41000".parse().unwrap();
        assert_eq!(format_sc25_address(v6), "[2001:db8::1]:41000");
    }
}
