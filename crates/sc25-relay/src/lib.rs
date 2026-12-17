//! Asynchronous UDP-over-UDP relay server for Survivalcraft 2.5 multiplayer.
//!
//! Each registered host receives a dedicated public UDP port from `[port_start..=port_end]`,
//! random session credentials (`tunnel_id`, `token`), and an isolated peer table that maps
//! remote player `SocketAddr`s to stable `peer_id`s without ever forwarding to unsolicited
//! destinations.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sc25_proto::sc25::parse_public_room_summary;
use sc25_proto::tunnel::{
    reject_reason_str, sanitize_public_password, TunnelMessage, MAX_GAME_DATAGRAM_LEN,
    MAX_TUNNEL_DATAGRAM_LEN, REJECT_REASON_INTERNAL_ERROR, REJECT_REASON_IP_LIMIT_REACHED,
    REJECT_REASON_POOL_EXHAUSTED,
};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, watch, RwLock};
use tokio::task::JoinHandle;

mod http;

use http::{
    current_unix_secs, run_http_server, HttpServerConfig, PublicRoomDirectory, PublicRoomEntry,
};

/// Default control bind address (`0.0.0.0:40199`).
pub const DEFAULT_CONTROL_BIND: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 40199);
/// Default public bind IP for allocated room ports (`0.0.0.0`).
pub const DEFAULT_PUBLIC_BIND_IP: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
/// Default start of public UDP port pool (inclusive).
pub const DEFAULT_PORT_START: u16 = 41000;
/// Default end of public UDP port pool (inclusive).
pub const DEFAULT_PORT_END: u16 = 45000;
/// Default maximum concurrent rooms allowed per host IP address.
pub const DEFAULT_MAX_ROOMS_PER_IP: usize = 3;
/// Default maximum concurrent remote peers allowed per room.
pub const DEFAULT_MAX_PEERS_PER_ROOM: usize = 64;
/// Default room inactivity timeout in seconds.
pub const DEFAULT_ROOM_TIMEOUT_SECS: u64 = 45;
/// Default peer inactivity timeout in seconds.
pub const DEFAULT_PEER_TIMEOUT_SECS: u64 = 90;
/// Default public directory metadata expiration timeout in seconds (without refresh).
pub const DEFAULT_META_TIMEOUT_SECS: u64 = 35;
/// Default maximum new peers created per source IP within [`DEFAULT_PEER_RATE_WINDOW`].
pub const DEFAULT_PEER_RATE_LIMIT: usize = 12;
/// Default sliding window for per-IP new-peer creation rate limiting.
pub const DEFAULT_PEER_RATE_WINDOW: Duration = Duration::from_secs(10);

/// Environment variable name for optional HTTP directory bind address (`--http-bind`).
pub const ENV_HTTP_BIND: &str = "SC25_HTTP_BIND";
/// Environment variable name for optional public advertised IPv4 (`--public-advertised-ip`).
pub const ENV_PUBLIC_ADVERTISED_IP: &str = "SC25_PUBLIC_ADVERTISED_IP";
/// Environment variable name for optional HTTP API bearer/header token (`--http-token`).
pub const ENV_HTTP_TOKEN: &str = "SC25_HTTP_TOKEN";

const ROOM_CHANNEL_CAPACITY: usize = 512;
const UDP_RECV_BUF_LEN: usize = 2048;
/// Windows `WSAEMSGSIZE` (10040): received datagram exceeded buffer size.
const WSAEMSGSIZE: i32 = 10040;

/// Runtime configuration for [`run_relay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub control_bind: SocketAddr,
    pub public_bind_ip: IpAddr,
    pub port_start: u16,
    pub port_end: u16,
    pub max_rooms_per_ip: usize,
    pub max_peers_per_room: usize,
    pub room_timeout: Duration,
    pub peer_timeout: Duration,
    pub meta_timeout: Duration,
    pub peer_creation_rate_limit: usize,
    pub peer_creation_rate_window: Duration,
    /// Optional HTTP/1.1 read-only bind address (`GET /health`, `GET /api/rooms`). `None` disables HTTP.
    pub http_bind: Option<SocketAddr>,
    /// Optional public IPv4 used to construct `address: "<ip>:<port>"` in `/api/rooms`.
    pub public_advertised_ip: Option<Ipv4Addr>,
    /// Optional shared secret required by `GET /api/rooms` (`Authorization: Bearer` or `X-Relay-Token`).
    pub http_token: Option<String>,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            control_bind: DEFAULT_CONTROL_BIND,
            public_bind_ip: DEFAULT_PUBLIC_BIND_IP,
            port_start: DEFAULT_PORT_START,
            port_end: DEFAULT_PORT_END,
            max_rooms_per_ip: DEFAULT_MAX_ROOMS_PER_IP,
            max_peers_per_room: DEFAULT_MAX_PEERS_PER_ROOM,
            room_timeout: Duration::from_secs(DEFAULT_ROOM_TIMEOUT_SECS),
            peer_timeout: Duration::from_secs(DEFAULT_PEER_TIMEOUT_SECS),
            meta_timeout: Duration::from_secs(DEFAULT_META_TIMEOUT_SECS),
            peer_creation_rate_limit: DEFAULT_PEER_RATE_LIMIT,
            peer_creation_rate_window: DEFAULT_PEER_RATE_WINDOW,
            http_bind: None,
            public_advertised_ip: None,
            http_token: None,
        }
    }
}

impl RelayConfig {
    /// Validates configuration invariants before binding sockets.
    pub fn validate(&self) -> Result<(), String> {
        if self.port_start == 0 {
            return Err(String::from("--port-start must be at least 1"));
        }
        if self.port_start > self.port_end {
            return Err(format!(
                "--port-start ({}) must be <= --port-end ({})",
                self.port_start, self.port_end
            ));
        }
        if self.max_rooms_per_ip == 0 {
            return Err(String::from("--max-rooms-per-ip must be greater than 0"));
        }
        if self.max_peers_per_room == 0 || self.max_peers_per_room > usize::from(u16::MAX) {
            return Err(format!(
                "--max-peers-per-room must be between 1 and {}",
                u16::MAX
            ));
        }
        if self.room_timeout.is_zero() {
            return Err(String::from("--room-timeout-secs must be greater than 0"));
        }
        if self.peer_timeout.is_zero() {
            return Err(String::from("--peer-timeout-secs must be greater than 0"));
        }
        if self.meta_timeout.is_zero() {
            return Err(String::from("meta_timeout must be greater than 0"));
        }
        if self.peer_creation_rate_limit == 0 {
            return Err(String::from("peer creation rate limit must be > 0"));
        }
        if let Some(ref token) = self.http_token {
            if token.trim().is_empty() {
                return Err(String::from("--http-token cannot be empty"));
            }
        }
        Ok(())
    }

    fn cleanup_interval(&self) -> Duration {
        let min_timeout = self
            .room_timeout
            .min(self.peer_timeout)
            .min(self.meta_timeout);
        let third = min_timeout / 3;
        third.clamp(Duration::from_millis(50), Duration::from_secs(5))
    }
}

/// Parsed CLI options for `sc25-relay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub config: RelayConfig,
    pub show_help: bool,
}

/// Prints CLI usage instructions to stdout.
pub fn print_usage() {
    println!("sc25-relay — Public UDP-over-UDP relay server for Survivalcraft 2.5");
    println!();
    println!("USAGE:");
    println!("    sc25-relay [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!("    --control-bind <IP:PORT>       Control UDP bind address (default: {DEFAULT_CONTROL_BIND})");
    println!("    --public-bind-ip <IP>          IP used for public room UDP sockets (default: {DEFAULT_PUBLIC_BIND_IP})");
    println!("    --port-start <U16>             First port in public pool (default: {DEFAULT_PORT_START})");
    println!("    --port-end <U16>               Last port in public pool, inclusive (default: {DEFAULT_PORT_END})");
    println!("    --max-rooms-per-ip <USIZE>     Max active rooms per host IP (default: {DEFAULT_MAX_ROOMS_PER_IP})");
    println!("    --max-peers-per-room <USIZE>   Max active peers per room (default: {DEFAULT_MAX_PEERS_PER_ROOM})");
    println!("    --room-timeout-secs <U64>      Room inactivity timeout in seconds (default: {DEFAULT_ROOM_TIMEOUT_SECS})");
    println!("    --peer-timeout-secs <U64>      Peer inactivity timeout in seconds (default: {DEFAULT_PEER_TIMEOUT_SECS})");
    println!("    --http-bind <IP:PORT>          Enable read-only HTTP directory API (/health, /api/rooms) (env: {ENV_HTTP_BIND})");
    println!("    --public-advertised-ip <IPV4>  Public IPv4 advertised in /api/rooms addresses (env: {ENV_PUBLIC_ADVERTISED_IP})");
    println!("    --http-token <SECRET>          Require Bearer/X-Relay-Token auth on /api/rooms (env: {ENV_HTTP_TOKEN})");
    println!("    -h, --help                     Show this help message");
}

/// Parses command-line arguments (without argv[0]) into [`CliOptions`], also reading
/// `SC25_HTTP_BIND`, `SC25_PUBLIC_ADVERTISED_IP`, and `SC25_HTTP_TOKEN` from the environment.
pub fn parse_args(args: &[String]) -> Result<CliOptions, String> {
    let env_http_bind = std::env::var(ENV_HTTP_BIND).ok();
    let env_advertised_ip = std::env::var(ENV_PUBLIC_ADVERTISED_IP).ok();
    let env_http_token = std::env::var(ENV_HTTP_TOKEN).ok();
    parse_args_with_env(
        args,
        env_http_bind.as_deref(),
        env_advertised_ip.as_deref(),
        env_http_token.as_deref(),
    )
}

/// Parses command-line arguments with explicit optional HTTP environment variable values.
pub fn parse_args_with_env(
    args: &[String],
    env_http_bind: Option<&str>,
    env_public_advertised_ip: Option<&str>,
    env_http_token: Option<&str>,
) -> Result<CliOptions, String> {
    let mut cfg = RelayConfig::default();
    let mut show_help = false;

    if let Some(raw) = env_http_bind.map(str::trim).filter(|s| !s.is_empty()) {
        cfg.http_bind = Some(
            raw.parse::<SocketAddr>()
                .map_err(|_| format!("invalid {ENV_HTTP_BIND} '{raw}': expected IP:PORT"))?,
        );
    }
    if let Some(raw) = env_public_advertised_ip
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.public_advertised_ip =
            Some(raw.parse::<Ipv4Addr>().map_err(|_| {
                format!("invalid {ENV_PUBLIC_ADVERTISED_IP} '{raw}': expected IPv4")
            })?);
    }
    if let Some(raw) = env_http_token.map(str::trim).filter(|s| !s.is_empty()) {
        cfg.http_token = Some(raw.to_owned());
    }

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-h" || arg == "--help" {
            show_help = true;
            i += 1;
            continue;
        }

        let (flag, value) = if let Some((k, v)) = arg.split_once('=') {
            (k, v)
        } else {
            i += 1;
            let Some(v) = args.get(i) else {
                return Err(format!("missing value for {arg}"));
            };
            (arg, v.as_str())
        };

        match flag {
            "--control-bind" => {
                cfg.control_bind = value
                    .parse::<SocketAddr>()
                    .map_err(|_| format!("invalid --control-bind '{value}': expected IP:PORT"))?;
            }
            "--public-bind-ip" => {
                cfg.public_bind_ip = value
                    .parse::<IpAddr>()
                    .map_err(|_| format!("invalid --public-bind-ip '{value}': expected IP"))?;
            }
            "--port-start" => {
                cfg.port_start = value
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port-start '{value}': expected u16"))?;
            }
            "--port-end" => {
                cfg.port_end = value
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port-end '{value}': expected u16"))?;
            }
            "--max-rooms-per-ip" => {
                cfg.max_rooms_per_ip = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-rooms-per-ip '{value}': expected usize"))?;
            }
            "--max-peers-per-room" => {
                cfg.max_peers_per_room = value.parse::<usize>().map_err(|_| {
                    format!("invalid --max-peers-per-room '{value}': expected usize")
                })?;
            }
            "--room-timeout-secs" => {
                let secs = value.parse::<u64>().map_err(|_| {
                    format!("invalid --room-timeout-secs '{value}': expected integer seconds")
                })?;
                cfg.room_timeout = Duration::from_secs(secs);
            }
            "--peer-timeout-secs" => {
                let secs = value.parse::<u64>().map_err(|_| {
                    format!("invalid --peer-timeout-secs '{value}': expected integer seconds")
                })?;
                cfg.peer_timeout = Duration::from_secs(secs);
            }
            "--http-bind" => {
                cfg.http_bind = Some(
                    value
                        .parse::<SocketAddr>()
                        .map_err(|_| format!("invalid --http-bind '{value}': expected IP:PORT"))?,
                );
            }
            "--public-advertised-ip" => {
                cfg.public_advertised_ip = Some(value.parse::<Ipv4Addr>().map_err(|_| {
                    format!("invalid --public-advertised-ip '{value}': expected IPv4")
                })?);
            }
            "--http-token" => {
                cfg.http_token = Some(value.to_owned());
            }
            other => {
                return Err(format!("unknown argument: '{other}'"));
            }
        }
        i += 1;
    }

    if !show_help {
        cfg.validate()?;
    }

    Ok(CliOptions {
        config: cfg,
        show_help,
    })
}

/// Bound listener addresses reported after [`run_relay_with_bound_addrs`] binds its sockets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayBoundAddrs {
    pub control_addr: SocketAddr,
    pub http_addr: Option<SocketAddr>,
}

/// Runs the relay server until `shutdown_rx` becomes `true`.
///
/// If `bound_addr_tx` is provided, sends the actual bound control `SocketAddr` right after binding
/// (useful when binding `:0` in automated tests).
pub async fn run_relay(
    config: RelayConfig,
    shutdown_rx: watch::Receiver<bool>,
    bound_addr_tx: Option<tokio::sync::oneshot::Sender<SocketAddr>>,
) -> io::Result<()> {
    if let Some(outer_tx) = bound_addr_tx {
        let (tx, rx) = tokio::sync::oneshot::channel::<RelayBoundAddrs>();
        tokio::spawn(async move {
            if let Ok(addrs) = rx.await {
                let _ = outer_tx.send(addrs.control_addr);
            }
        });
        run_relay_with_bound_addrs(config, shutdown_rx, Some(tx)).await
    } else {
        run_relay_with_bound_addrs(config, shutdown_rx, None).await
    }
}

/// Runs the relay server until `shutdown_rx` becomes `true`, reporting both the bound UDP control
/// socket address and (if enabled) the bound HTTP directory listener address.
pub async fn run_relay_with_bound_addrs(
    config: RelayConfig,
    mut shutdown_rx: watch::Receiver<bool>,
    bound_addrs_tx: Option<tokio::sync::oneshot::Sender<RelayBoundAddrs>>,
) -> io::Result<()> {
    config
        .validate()
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

    let control_sock = Arc::new(UdpSocket::bind(config.control_bind).await?);
    let actual_control_addr = control_sock.local_addr()?;

    let public_rooms: PublicRoomDirectory = Arc::new(RwLock::new(HashMap::new()));

    let (actual_http_addr, http_handle) = if let Some(http_bind) = config.http_bind {
        let listener = TcpListener::bind(http_bind).await?;
        let bound_http = listener.local_addr()?;
        let advertised_ip = config
            .public_advertised_ip
            .map(IpAddr::V4)
            .unwrap_or(config.public_bind_ip);
        if config.public_advertised_ip.is_none() && config.public_bind_ip.is_unspecified() {
            println!(
                "[relay] WARNING: --http-bind is active without --public-advertised-ip while --public-bind-ip is {advertised_ip}; /api/rooms addresses will use {advertised_ip}."
            );
        }
        let http_cfg = Arc::new(HttpServerConfig {
            advertised_ip,
            token: config.http_token.clone(),
            meta_timeout: config.meta_timeout,
        });
        println!(
            "[relay] HTTP directory enabled on http={bound_http} advertised_ip={advertised_ip} auth={}",
            if config.http_token.is_some() {
                "token"
            } else {
                "none"
            }
        );
        let handle = tokio::spawn(run_http_server(
            listener,
            Arc::clone(&public_rooms),
            http_cfg,
            shutdown_rx.clone(),
        ));
        (Some(bound_http), Some(handle))
    } else {
        (None, None)
    };

    if let Some(tx) = bound_addrs_tx {
        let _ = tx.send(RelayBoundAddrs {
            control_addr: actual_control_addr,
            http_addr: actual_http_addr,
        });
    }

    println!(
        "[relay] listening on control={} public_ip={} ports={}..={} max_rooms_per_ip={} max_peers_per_room={} room_timeout={}s peer_timeout={}s",
        actual_control_addr,
        config.public_bind_ip,
        config.port_start,
        config.port_end,
        config.max_rooms_per_ip,
        config.max_peers_per_room,
        config.room_timeout.as_secs(),
        config.peer_timeout.as_secs(),
    );

    let mut state = RelayState::new(config.clone(), public_rooms);
    let mut cleanup_tick = tokio::time::interval(config.cleanup_interval());
    cleanup_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume immediate first tick.
    cleanup_tick.tick().await;

    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];
    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];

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
            _ = cleanup_tick.tick() => {
                state.expire_inactive_rooms().await;
            }
            recv = control_sock.recv_from(&mut recv_buf) => {
                match recv {
                    Ok((len, src)) => {
                        if len == 0 || len > MAX_TUNNEL_DATAGRAM_LEN {
                            continue;
                        }
                        handle_control_packet(
                            &mut state,
                            &control_sock,
                            &recv_buf[..len],
                            src,
                            &mut send_buf,
                        )
                        .await;
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => {
                        eprintln!("[relay] fatal control socket error: {err}");
                        state.close_all_rooms().await;
                        if let Some(handle) = http_handle {
                            handle.abort();
                        }
                        return Err(err);
                    }
                }
            }
        }
    }

    println!("[relay] shutting down, closing active rooms...");
    state.close_all_rooms().await;
    if let Some(handle) = http_handle {
        let _ = handle.await;
    }
    println!("[relay] stopped cleanly.");
    Ok(())
}

struct RelayState {
    config: RelayConfig,
    port_pool: PortPool,
    rooms: HashMap<u32, RoomHandle>,
    rooms_per_ip: HashMap<IpAddr, usize>,
    public_rooms: PublicRoomDirectory,
}

impl RelayState {
    fn new(config: RelayConfig, public_rooms: PublicRoomDirectory) -> Self {
        let port_pool = PortPool::new(config.port_start, config.port_end);
        Self {
            config,
            port_pool,
            rooms: HashMap::new(),
            rooms_per_ip: HashMap::new(),
            public_rooms,
        }
    }

    fn decrement_ip_count(&mut self, ip: IpAddr) {
        if let Some(count) = self.rooms_per_ip.get_mut(&ip) {
            if *count <= 1 {
                self.rooms_per_ip.remove(&ip);
            } else {
                *count -= 1;
            }
        }
    }

    fn increment_ip_count(&mut self, ip: IpAddr) {
        *self.rooms_per_ip.entry(ip).or_insert(0) += 1;
    }

    async fn close_room(&mut self, tunnel_id: u32, reason: &str) {
        let Some(room) = self.rooms.remove(&tunnel_id) else {
            return;
        };
        {
            let mut dir = self.public_rooms.write().await;
            dir.remove(&tunnel_id);
        }
        let _ = room.shutdown_tx.send(true);
        // Drop command channel so the room task exits immediately even if select checks cmd first.
        drop(room.cmd_tx);
        let _ = room.join_handle.await;

        self.decrement_ip_count(room.host_addr.ip());
        self.port_pool.release(room.public_port);

        println!(
            "[relay] room closed: tunnel_id=0x{tunnel_id:08x} public_port={} host={} reason={reason}",
            room.public_port, room.host_addr
        );
    }

    async fn expire_inactive_rooms(&mut self) {
        let now = Instant::now();
        let timeout = self.config.room_timeout;
        let expired: Vec<u32> = self
            .rooms
            .iter()
            .filter_map(|(&id, room)| {
                if now.duration_since(room.last_host_activity) >= timeout {
                    Some(id)
                } else {
                    None
                }
            })
            .collect();

        for tunnel_id in expired {
            self.close_room(tunnel_id, "timeout").await;
        }

        let meta_timeout = self.config.meta_timeout;
        let mut dir = self.public_rooms.write().await;
        dir.retain(|&id, entry| {
            let fresh = now.duration_since(entry.meta_updated_at) < meta_timeout;
            if !fresh {
                println!(
                    "[relay] room metadata expired: tunnel_id=0x{id:08x} public_port={}",
                    entry.public_port
                );
            }
            fresh
        });
    }

    async fn close_all_rooms(&mut self) {
        let ids: Vec<u32> = self.rooms.keys().copied().collect();
        for tunnel_id in ids {
            self.close_room(tunnel_id, "shutdown").await;
        }
    }

    fn update_room_host_addr(&mut self, tunnel_id: u32, new_src: SocketAddr) {
        let Some(room) = self.rooms.get_mut(&tunnel_id) else {
            return;
        };
        if room.host_addr == new_src {
            return;
        }
        let old_addr = room.host_addr;
        room.host_addr = new_src;
        let _ = room.host_addr_tx.send_replace(new_src);

        if old_addr.ip() != new_src.ip() {
            self.decrement_ip_count(old_addr.ip());
            self.increment_ip_count(new_src.ip());
        }

        println!("[relay] host NAT rebind: tunnel_id=0x{tunnel_id:08x} {old_addr} -> {new_src}");
    }
}

struct RoomHandle {
    token: u64,
    host_addr: SocketAddr,
    public_port: u16,
    created_at: Instant,
    last_host_activity: Instant,
    cmd_tx: mpsc::Sender<HostToPeerPacket>,
    host_addr_tx: watch::Sender<SocketAddr>,
    shutdown_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}

struct HostToPeerPacket {
    peer_id: u16,
    payload: Vec<u8>,
}

async fn handle_control_packet(
    state: &mut RelayState,
    control_sock: &Arc<UdpSocket>,
    raw: &[u8],
    src: SocketAddr,
    send_buf: &mut [u8; MAX_TUNNEL_DATAGRAM_LEN],
) {
    let Ok(msg) = TunnelMessage::decode(raw) else {
        return;
    };

    match msg {
        TunnelMessage::Register { requested_port } => {
            handle_register(state, control_sock, src, requested_port, send_buf).await;
        }
        TunnelMessage::KeepAlive {
            tunnel_id,
            token,
            timestamp_ms,
        } => {
            let valid = state.rooms.get_mut(&tunnel_id).is_some_and(|room| {
                if ct_eq_u64(room.token, token) {
                    room.last_host_activity = Instant::now();
                    true
                } else {
                    false
                }
            });
            if !valid {
                return;
            }
            state.update_room_host_addr(tunnel_id, src);

            let ack = TunnelMessage::KeepAliveAck {
                tunnel_id,
                token,
                timestamp_ms,
            };
            if let Ok(n) = ack.encode(send_buf) {
                let _ = control_sock.send_to(&send_buf[..n], src).await;
            }
        }
        TunnelMessage::Data {
            tunnel_id,
            token,
            peer_id,
            payload,
        } => {
            if payload.is_empty() || payload.len() > MAX_GAME_DATAGRAM_LEN {
                return;
            }
            let valid = state.rooms.get_mut(&tunnel_id).is_some_and(|room| {
                if ct_eq_u64(room.token, token) {
                    room.last_host_activity = Instant::now();
                    true
                } else {
                    false
                }
            });
            if !valid {
                return;
            }
            state.update_room_host_addr(tunnel_id, src);

            if let Some(room) = state.rooms.get(&tunnel_id) {
                // Non-blocking send: a stalled room cannot block other rooms on the control loop.
                let _ = room.cmd_tx.try_send(HostToPeerPacket {
                    peer_id,
                    payload: payload.to_vec(),
                });
            }
        }
        TunnelMessage::Unregister { tunnel_id, token } => {
            let valid = state
                .rooms
                .get(&tunnel_id)
                .is_some_and(|room| ct_eq_u64(room.token, token));
            if !valid {
                return;
            }
            state.close_room(tunnel_id, "unregistered").await;
        }
        TunnelMessage::RoomMeta {
            tunnel_id,
            token,
            is_public,
            raw_scsi,
            public_password,
        } => {
            let room_info = state.rooms.get_mut(&tunnel_id).and_then(|room| {
                if ct_eq_u64(room.token, token) {
                    room.last_host_activity = Instant::now();
                    Some((room.public_port, room.created_at))
                } else {
                    None
                }
            });
            let Some((public_port, room_created_at)) = room_info else {
                return;
            };
            state.update_room_host_addr(tunnel_id, src);

            if !is_public {
                let removed = state
                    .public_rooms
                    .write()
                    .await
                    .remove(&tunnel_id)
                    .is_some();
                if removed {
                    println!(
                        "[relay] room unpublished: tunnel_id=0x{tunnel_id:08x} public_port={public_port}"
                    );
                }
                return;
            }

            let Ok(summary) = parse_public_room_summary(raw_scsi) else {
                return;
            };

            let sanitized_public_password = if summary.password_required {
                public_password
                    .as_deref()
                    .and_then(sanitize_public_password)
            } else {
                None
            };

            let now = Instant::now();
            let entry = PublicRoomEntry {
                tunnel_id,
                public_port,
                summary,
                public_password: sanitized_public_password,
                room_created_at,
                meta_updated_at: now,
                meta_updated_unix_secs: current_unix_secs(),
            };

            let mut dir = state.public_rooms.write().await;
            let newly_published = !dir.contains_key(&tunnel_id);
            if newly_published {
                println!(
                    "[relay] room published: tunnel_id=0x{tunnel_id:08x} public_port={public_port} world='{}' players={}/{}",
                    entry.summary.world_name, entry.summary.players, entry.summary.max_players
                );
            }
            dir.insert(tunnel_id, entry);
        }
        // Relay-originated message types are ignored if received on the control port.
        TunnelMessage::RegisterAck { .. }
        | TunnelMessage::RegisterReject { .. }
        | TunnelMessage::KeepAliveAck { .. }
        | TunnelMessage::PeerExpired { .. } => {}
    }
}

async fn handle_register(
    state: &mut RelayState,
    control_sock: &Arc<UdpSocket>,
    src: SocketAddr,
    requested_port: u16,
    send_buf: &mut [u8; MAX_TUNNEL_DATAGRAM_LEN],
) {
    let active_for_ip = state.rooms_per_ip.get(&src.ip()).copied().unwrap_or(0);
    if active_for_ip >= state.config.max_rooms_per_ip {
        println!(
            "[relay] register rejected: host={src} reason={} (active={active_for_ip}/{})",
            reject_reason_str(REJECT_REASON_IP_LIMIT_REACHED),
            state.config.max_rooms_per_ip
        );
        send_reject(control_sock, src, REJECT_REASON_IP_LIMIT_REACHED, send_buf).await;
        return;
    }

    let Some((public_port, public_sock)) = state
        .port_pool
        .allocate_and_bind(state.config.public_bind_ip, requested_port)
        .await
    else {
        println!(
            "[relay] register rejected: host={src} reason={}",
            reject_reason_str(REJECT_REASON_POOL_EXHAUSTED)
        );
        send_reject(control_sock, src, REJECT_REASON_POOL_EXHAUSTED, send_buf).await;
        return;
    };

    let Ok((tunnel_id, token)) = generate_credentials(&state.rooms) else {
        drop(public_sock);
        state.port_pool.release(public_port);
        println!(
            "[relay] register rejected: host={src} reason={}",
            reject_reason_str(REJECT_REASON_INTERNAL_ERROR)
        );
        send_reject(control_sock, src, REJECT_REASON_INTERNAL_ERROR, send_buf).await;
        return;
    };

    let (cmd_tx, cmd_rx) = mpsc::channel(ROOM_CHANNEL_CAPACITY);
    let (host_addr_tx, host_addr_rx) = watch::channel(src);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let room_params = RoomTaskParams {
        tunnel_id,
        token,
        public_port,
        public_sock,
        control_sock: Arc::clone(control_sock),
        host_addr_rx,
        cmd_rx,
        shutdown_rx,
        max_peers: state.config.max_peers_per_room,
        peer_timeout: state.config.peer_timeout,
        cleanup_interval: state.config.cleanup_interval(),
        peer_rate_limit: state.config.peer_creation_rate_limit,
        peer_rate_window: state.config.peer_creation_rate_window,
    };

    let join_handle = tokio::spawn(run_room_task(room_params));

    let now = Instant::now();
    state.rooms.insert(
        tunnel_id,
        RoomHandle {
            token,
            host_addr: src,
            public_port,
            created_at: now,
            last_host_activity: now,
            cmd_tx,
            host_addr_tx,
            shutdown_tx,
            join_handle,
        },
    );
    state.increment_ip_count(src.ip());

    let ack = TunnelMessage::RegisterAck {
        tunnel_id,
        token,
        public_port,
    };
    if let Ok(n) = ack.encode(send_buf) {
        let _ = control_sock.send_to(&send_buf[..n], src).await;
    }

    println!(
        "[relay] room opened: tunnel_id=0x{tunnel_id:08x} public_port={public_port} host={src}"
    );
}

async fn send_reject(
    control_sock: &UdpSocket,
    dst: SocketAddr,
    reason: u8,
    send_buf: &mut [u8; MAX_TUNNEL_DATAGRAM_LEN],
) {
    let msg = TunnelMessage::RegisterReject { reason };
    if let Ok(n) = msg.encode(send_buf) {
        let _ = control_sock.send_to(&send_buf[..n], dst).await;
    }
}

struct RoomTaskParams {
    tunnel_id: u32,
    token: u64,
    public_port: u16,
    public_sock: UdpSocket,
    control_sock: Arc<UdpSocket>,
    host_addr_rx: watch::Receiver<SocketAddr>,
    cmd_rx: mpsc::Receiver<HostToPeerPacket>,
    shutdown_rx: watch::Receiver<bool>,
    max_peers: usize,
    peer_timeout: Duration,
    cleanup_interval: Duration,
    peer_rate_limit: usize,
    peer_rate_window: Duration,
}

struct PeerEntry {
    addr: SocketAddr,
    last_seen: Instant,
}

struct IpRateState {
    window_start: Instant,
    count: usize,
}

async fn run_room_task(mut params: RoomTaskParams) {
    let mut addr_to_peer: HashMap<SocketAddr, u16> = HashMap::new();
    let mut peers: HashMap<u16, PeerEntry> = HashMap::new();
    let mut ip_rates: HashMap<IpAddr, IpRateState> = HashMap::new();
    let mut next_peer_id: u16 = 1;

    let mut cleanup_tick = tokio::time::interval(params.cleanup_interval);
    cleanup_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    cleanup_tick.tick().await;

    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];
    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];

    loop {
        if *params.shutdown_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;
            changed = params.shutdown_rx.changed() => {
                if changed.is_err() || *params.shutdown_rx.borrow() {
                    break;
                }
            }
            maybe_pkt = params.cmd_rx.recv() => {
                let Some(pkt) = maybe_pkt else {
                    break;
                };
                // Security invariant: only ever forward to peers already registered in this room.
                if let Some(peer) = peers.get(&pkt.peer_id) {
                    if let Err(err) = params.public_sock.send_to(&pkt.payload, peer.addr).await {
                        if !is_ignorable_udp_error(&err) {
                            eprintln!(
                                "[relay] room 0x{:08x} send error to peer {}: {err}",
                                params.tunnel_id, pkt.peer_id
                            );
                        }
                    }
                }
            }
            _ = cleanup_tick.tick() => {
                let now = Instant::now();
                let expired: Vec<(u16, SocketAddr)> = peers
                    .iter()
                    .filter_map(|(&peer_id, entry)| {
                        if now.duration_since(entry.last_seen) >= params.peer_timeout {
                            Some((peer_id, entry.addr))
                        } else {
                            None
                        }
                    })
                    .collect();

                if !expired.is_empty() {
                    let host_addr = *params.host_addr_rx.borrow();
                    for (peer_id, addr) in expired {
                        peers.remove(&peer_id);
                        addr_to_peer.remove(&addr);
                        println!(
                            "[relay] peer expired: tunnel_id=0x{:08x} peer_id={peer_id} addr={addr}",
                            params.tunnel_id
                        );
                        let msg = TunnelMessage::PeerExpired {
                            tunnel_id: params.tunnel_id,
                            token: params.token,
                            peer_id,
                        };
                        if let Ok(n) = msg.encode(&mut send_buf) {
                            let _ = params.control_sock.send_to(&send_buf[..n], host_addr).await;
                        }
                    }
                }

                // Prune stale per-IP rate-limit windows to keep memory bounded.
                ip_rates.retain(|_, st| now.duration_since(st.window_start) < params.peer_rate_window);
            }
            recv = params.public_sock.recv_from(&mut recv_buf) => {
                match recv {
                    Ok((len, peer_addr)) => {
                        if len == 0 || len > MAX_GAME_DATAGRAM_LEN {
                            continue;
                        }

                        let now = Instant::now();
                        let peer_id = if let Some(&existing_id) = addr_to_peer.get(&peer_addr) {
                            if let Some(entry) = peers.get_mut(&existing_id) {
                                entry.last_seen = now;
                            }
                            existing_id
                        } else {
                            if peers.len() >= params.max_peers {
                                continue;
                            }
                            if !allow_new_peer_from_ip(
                                &mut ip_rates,
                                peer_addr.ip(),
                                now,
                                params.peer_rate_limit,
                                params.peer_rate_window,
                            ) {
                                continue;
                            }
                            let Some(new_id) = allocate_peer_id(&peers, &mut next_peer_id) else {
                                continue;
                            };
                            addr_to_peer.insert(peer_addr, new_id);
                            peers.insert(
                                new_id,
                                PeerEntry {
                                    addr: peer_addr,
                                    last_seen: now,
                                },
                            );
                            println!(
                                "[relay] peer connected: tunnel_id=0x{:08x} port={} peer_id={new_id} addr={peer_addr}",
                                params.tunnel_id, params.public_port
                            );
                            new_id
                        };

                        let host_addr = *params.host_addr_rx.borrow();
                        let msg = TunnelMessage::Data {
                            tunnel_id: params.tunnel_id,
                            token: params.token,
                            peer_id,
                            payload: &recv_buf[..len],
                        };
                        if let Ok(n) = msg.encode(&mut send_buf) {
                            if let Err(err) = params.control_sock.send_to(&send_buf[..n], host_addr).await {
                                if !is_ignorable_udp_error(&err) {
                                    eprintln!(
                                        "[relay] room 0x{:08x} forward error to host {host_addr}: {err}",
                                        params.tunnel_id
                                    );
                                }
                            }
                        }
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => {
                        eprintln!(
                            "[relay] room 0x{:08x} public socket error on port {}: {err}",
                            params.tunnel_id, params.public_port
                        );
                        break;
                    }
                }
            }
        }
    }
}

fn allow_new_peer_from_ip(
    ip_rates: &mut HashMap<IpAddr, IpRateState>,
    ip: IpAddr,
    now: Instant,
    limit: usize,
    window: Duration,
) -> bool {
    let entry = ip_rates.entry(ip).or_insert(IpRateState {
        window_start: now,
        count: 0,
    });
    if now.duration_since(entry.window_start) >= window {
        entry.window_start = now;
        entry.count = 0;
    }
    if entry.count >= limit {
        return false;
    }
    entry.count += 1;
    true
}

fn allocate_peer_id(peers: &HashMap<u16, PeerEntry>, next_peer_id: &mut u16) -> Option<u16> {
    for _ in 0..u16::MAX {
        let candidate = *next_peer_id;
        *next_peer_id = if candidate == u16::MAX {
            1
        } else {
            candidate + 1
        };
        if candidate != 0 && !peers.contains_key(&candidate) {
            return Some(candidate);
        }
    }
    None
}

struct PortPool {
    port_start: u16,
    port_end: u16,
    free: VecDeque<u16>,
    in_use: HashSet<u16>,
}

impl PortPool {
    fn new(port_start: u16, port_end: u16) -> Self {
        let count = usize::from(port_end.saturating_sub(port_start)) + 1;
        let mut free = VecDeque::with_capacity(count);
        for port in port_start..=port_end {
            free.push_back(port);
        }
        Self {
            port_start,
            port_end,
            free,
            in_use: HashSet::with_capacity(count),
        }
    }

    async fn allocate_and_bind(
        &mut self,
        bind_ip: IpAddr,
        requested_port: u16,
    ) -> Option<(u16, UdpSocket)> {
        if requested_port >= self.port_start
            && requested_port <= self.port_end
            && !self.in_use.contains(&requested_port)
        {
            if let Ok(sock) = UdpSocket::bind(SocketAddr::new(bind_ip, requested_port)).await {
                if let Some(pos) = self.free.iter().position(|&p| p == requested_port) {
                    self.free.remove(pos);
                }
                self.in_use.insert(requested_port);
                return Some((requested_port, sock));
            }
        }

        let attempts = self.free.len();
        for _ in 0..attempts {
            let Some(port) = self.free.pop_front() else {
                break;
            };
            match UdpSocket::bind(SocketAddr::new(bind_ip, port)).await {
                Ok(sock) => {
                    self.in_use.insert(port);
                    return Some((port, sock));
                }
                Err(_) => {
                    // Port is currently occupied externally; put it at the back of the queue.
                    self.free.push_back(port);
                }
            }
        }
        None
    }

    fn release(&mut self, port: u16) {
        if self.in_use.remove(&port) {
            self.free.push_back(port);
        }
    }
}

fn generate_credentials(
    existing: &HashMap<u32, RoomHandle>,
) -> Result<(u32, u64), getrandom::Error> {
    let mut raw = [0u8; 12];
    for _ in 0..16 {
        getrandom::fill(&mut raw)?;
        let tunnel_id = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let token = u64::from_be_bytes([
            raw[4], raw[5], raw[6], raw[7], raw[8], raw[9], raw[10], raw[11],
        ]);
        if tunnel_id != 0 && token != 0 && !existing.contains_key(&tunnel_id) {
            return Ok((tunnel_id, token));
        }
    }
    Err(getrandom::Error::UNSUPPORTED)
}

#[inline]
fn ct_eq_u64(a: u64, b: u64) -> bool {
    (a ^ b) == 0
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
    fn cli_arg_parsing_defaults_and_overrides() {
        let def = parse_args_with_env(&[], None, None, None).unwrap();
        assert!(!def.show_help);
        assert_eq!(def.config.control_bind, DEFAULT_CONTROL_BIND);
        assert_eq!(def.config.public_bind_ip, DEFAULT_PUBLIC_BIND_IP);
        assert_eq!(def.config.port_start, DEFAULT_PORT_START);
        assert_eq!(def.config.port_end, DEFAULT_PORT_END);
        assert_eq!(def.config.max_rooms_per_ip, DEFAULT_MAX_ROOMS_PER_IP);
        assert_eq!(def.config.max_peers_per_room, DEFAULT_MAX_PEERS_PER_ROOM);
        assert_eq!(
            def.config.room_timeout,
            Duration::from_secs(DEFAULT_ROOM_TIMEOUT_SECS)
        );
        assert_eq!(
            def.config.peer_timeout,
            Duration::from_secs(DEFAULT_PEER_TIMEOUT_SECS)
        );
        assert_eq!(def.config.http_bind, None);
        assert_eq!(def.config.public_advertised_ip, None);
        assert_eq!(def.config.http_token, None);

        // Environment variable defaults for HTTP directory options
        let env_only = parse_args_with_env(
            &[],
            Some("127.0.0.1:40299"),
            Some("160.34.220.57"),
            Some("env-secret"),
        )
        .unwrap();
        assert_eq!(
            env_only.config.http_bind,
            Some("127.0.0.1:40299".parse().unwrap())
        );
        assert_eq!(
            env_only.config.public_advertised_ip,
            Some(Ipv4Addr::new(160, 34, 220, 57))
        );
        assert_eq!(env_only.config.http_token.as_deref(), Some("env-secret"));

        let args: Vec<String> = [
            "--control-bind",
            "127.0.0.1:40199",
            "--public-bind-ip=127.0.0.1",
            "--port-start",
            "42000",
            "--port-end=42010",
            "--max-rooms-per-ip",
            "5",
            "--max-peers-per-room",
            "32",
            "--room-timeout-secs",
            "30",
            "--peer-timeout-secs=60",
            "--http-bind=127.0.0.1:40300",
            "--public-advertised-ip",
            "203.0.113.10",
            "--http-token=cli-secret",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let parsed = parse_args_with_env(
            &args,
            Some("127.0.0.1:40299"),
            Some("160.34.220.57"),
            Some("env-secret"),
        )
        .unwrap();
        assert_eq!(
            parsed.config.control_bind,
            "127.0.0.1:40199".parse().unwrap()
        );
        assert_eq!(
            parsed.config.public_bind_ip,
            "127.0.0.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(parsed.config.port_start, 42000);
        assert_eq!(parsed.config.port_end, 42010);
        assert_eq!(parsed.config.max_rooms_per_ip, 5);
        assert_eq!(parsed.config.max_peers_per_room, 32);
        assert_eq!(parsed.config.room_timeout, Duration::from_secs(30));
        assert_eq!(parsed.config.peer_timeout, Duration::from_secs(60));
        assert_eq!(
            parsed.config.http_bind,
            Some("127.0.0.1:40300".parse().unwrap())
        );
        assert_eq!(
            parsed.config.public_advertised_ip,
            Some(Ipv4Addr::new(203, 0, 113, 10))
        );
        assert_eq!(parsed.config.http_token.as_deref(), Some("cli-secret"));
    }

    #[test]
    fn cli_rejects_invalid_ranges_and_zero_limits() {
        let bad_range: Vec<String> = ["--port-start", "45000", "--port-end", "41000"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&bad_range).is_err());

        let zero_rooms: Vec<String> = ["--max-rooms-per-ip", "0"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&zero_rooms).is_err());

        let zero_timeout: Vec<String> = ["--room-timeout-secs", "0"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args(&zero_timeout).is_err());
    }

    #[test]
    fn per_ip_peer_creation_rate_limiter_enforces_window() {
        let mut rates = HashMap::new();
        let ip: IpAddr = "198.51.100.10".parse().unwrap();
        let t0 = Instant::now();
        let window = Duration::from_secs(10);

        assert!(allow_new_peer_from_ip(&mut rates, ip, t0, 2, window));
        assert!(allow_new_peer_from_ip(&mut rates, ip, t0, 2, window));
        assert!(!allow_new_peer_from_ip(&mut rates, ip, t0, 2, window));

        // After window elapses, allowance resets
        let t1 = t0 + Duration::from_secs(11);
        assert!(allow_new_peer_from_ip(&mut rates, ip, t1, 2, window));
    }
}
