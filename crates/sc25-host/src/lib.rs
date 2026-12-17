//! Lightweight host agent (`sc25-host`) for Survivalcraft 2.5 UDP-over-UDP tunnels.
//!
//! Responsibilities:
//! - Autodetect a running local Survivalcraft 2.5 world on `127.0.0.1:40200..=40209` via
//!   directed `SCDQ` probes (unless `--local-port` + `--no-wait` is specified).
//! - Register a public UDP tunnel endpoint with `sc25-relay` (defaulting to
//!   `relay.laniatek.online:40199`), expose live status snapshots (`HostStatus`), accept live
//!   control commands (`HostCommand::SetPublic`, `HostCommand::Shutdown`), and optionally copy
//!   the assigned `IPv4:PORT` address to the Windows clipboard.
//! - Maintain a dedicated local ephemeral UDP socket per remote `peer_id` (preferring an isolated
//!   loopback IP in `127.0.1.X`/`127.0.2.X` with automatic fallback to `127.0.0.1:0`) so
//!   Survivalcraft 2.5 tracks every player independently with full endpoint stickiness.
//! - Keep the tunnel alive with periodic `KeepAlive` / `KeepAliveAck` probes, automatically
//!   re-registering if 3 consecutive ACKs are missed, and sending `Unregister` on clean shutdown.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sc25_proto::sc25::{
    build_scdq, parse_scsi, DiscoveryFlag, ServerInfo, PORT_SCAN_END, PORT_SCAN_START,
};
use sc25_proto::tunnel::{
    reject_reason_str, TunnelMessage, MAX_GAME_DATAGRAM_LEN, MAX_ROOM_META_SCSI_LEN,
    MAX_TUNNEL_DATAGRAM_LEN,
};
use tokio::net::{lookup_host, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

/// Default public relay control endpoint used when `--relay` and `SC25_RELAY` are omitted.
pub const DEFAULT_RELAY_ADDR: &str = "relay.laniatek.online:40199";
/// Environment variable name to override the default relay control endpoint.
pub const RELAY_ENV_VAR: &str = "SC25_RELAY";
/// Environment variable name to opt into publishing the room in the public directory (`SC25_PUBLIC=1`).
pub const PUBLIC_ENV_VAR: &str = "SC25_PUBLIC";
/// Interval between local Survivalcraft 2.5 discovery scans during autodetection.
pub const DEFAULT_DETECT_INTERVAL: Duration = Duration::from_secs(2);
/// Probe listen window per discovery scan iteration.
pub const DEFAULT_DETECT_PROBE_WINDOW: Duration = Duration::from_millis(500);
/// Default interval between tunnel `KeepAlive` heartbeats.
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Number of consecutive missed `KeepAliveAck`s before automatically re-registering.
pub const DEFAULT_KEEPALIVE_MISS_THRESHOLD: u32 = 3;
/// Default interval between periodic local `SCSI` refreshes while a session is active.
pub const DEFAULT_META_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// Timeout for each periodic local `SCSI` metadata probe.
pub const DEFAULT_META_PROBE_TIMEOUT: Duration = Duration::from_millis(800);
/// Consecutive failed local `SCSI` probes before temporarily unpublishing a public room.
pub const DEFAULT_META_FAIL_THRESHOLD: u32 = 3;
/// Default local peer socket inactivity timeout (slightly longer than relay's 90 s default).
pub const DEFAULT_LOCAL_PEER_TIMEOUT: Duration = Duration::from_secs(105);
/// Initial retry backoff while awaiting `RegisterAck`.
pub const DEFAULT_REGISTER_RETRY_INITIAL: Duration = Duration::from_millis(500);
/// Maximum retry backoff while awaiting `RegisterAck`.
pub const DEFAULT_REGISTER_RETRY_MAX: Duration = Duration::from_secs(5);

const UDP_RECV_BUF_LEN: usize = 2048;
/// Windows `WSAEMSGSIZE` (10040): received datagram exceeded buffer size.
const WSAEMSGSIZE: i32 = 10040;

/// Live control commands accepted by the decoupled host engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCommand {
    /// Dynamically shows (`true`) or hides (`false`) the room in the public directory
    /// without restarting the tunnel or disconnecting active players.
    SetPublic(bool),
    /// Gracefully closes the active session, sends `Unregister`, and stops the engine.
    Shutdown,
}

/// High-level, user-friendly error categories emitted by the host engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FriendlyError {
    /// Could not resolve or reach the network (likely offline / DNS unavailable).
    NoInternet,
    /// The remote service did not respond or is temporarily unavailable.
    ServiceUnavailable,
    /// The local game world closed or could not be reached locally.
    WorldClosed,
    /// Host configuration validation failed.
    InvalidConfig,
}

impl fmt::Display for FriendlyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoInternet => write!(f, "no internet connection"),
            Self::ServiceUnavailable => write!(f, "service temporarily unavailable"),
            Self::WorldClosed => write!(f, "local world closed"),
            Self::InvalidConfig => write!(f, "invalid configuration"),
        }
    }
}

/// Snapshot of an active, shareable host session intended for UIs and FFI consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSessionInfo {
    /// Exact numeric `IPv4:PORT` address ready to paste into Survivalcraft 2.5 *Server Address*.
    pub public_address: String,
    /// Detected world name (empty if started with `--no-wait` before first local probe).
    pub world_name: String,
    /// Detected host player name.
    pub host_name: String,
    /// Current player count reported by the local game.
    pub players: u8,
    /// Maximum player slots reported by the local game.
    pub max_players: u8,
    /// Whether the world requires a password to join.
    pub password_required: bool,
    /// Game version string reported by the local game (e.g. `"2.5.42.0"`).
    pub game_version: String,
    /// Whether this room is currently opted into the public directory.
    pub is_public: bool,
    /// Number of currently active tunneled peer connections.
    pub active_peers: usize,
}

impl ActiveSessionInfo {
    fn from_session(
        public_addr: SocketAddr,
        server_info: Option<&ServerInfo>,
        is_public: bool,
        active_peers: usize,
    ) -> Self {
        let mut info = Self {
            public_address: format_sc25_address(public_addr),
            world_name: String::new(),
            host_name: String::new(),
            players: 0,
            max_players: 0,
            password_required: false,
            game_version: String::new(),
            is_public,
            active_peers,
        };
        if let Some(world) = server_info {
            info.apply_server_info(world);
        }
        info
    }

    fn apply_server_info(&mut self, world: &ServerInfo) {
        self.world_name.clone_from(&world.instance_name);
        self.host_name.clone_from(&world.host_name);
        self.players = world.current_players;
        self.max_players = world.max_players;
        self.password_required = world.password_required();
        self.game_version.clone_from(&world.game_version);
    }
}

/// Lifecycle state published by the host engine over a `tokio::sync::watch` channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostStatus {
    /// Waiting for the user to open a multiplayer world in Survivalcraft 2.5.
    Scanning,
    /// Local world detected; connecting and registering the tunnel.
    Connecting,
    /// Tunnel is live and ready for friends to join.
    Active(ActiveSessionInfo),
    /// A recoverable error occurred; callers may display a friendly message and retry.
    Error(FriendlyError),
    /// The host engine shut down cleanly.
    Stopped,
}

/// Handle to control a running host engine and observe its live [`HostStatus`].
#[derive(Debug, Clone)]
pub struct HostHandle {
    cmd_tx: mpsc::UnboundedSender<HostCommand>,
    status_rx: watch::Receiver<HostStatus>,
}

impl HostHandle {
    /// Sends a live visibility change (`true` = public directory, `false` = private).
    pub fn set_public(&self, public: bool) -> bool {
        self.cmd_tx.send(HostCommand::SetPublic(public)).is_ok()
    }

    /// Requests a graceful shutdown (unregisters the room immediately).
    pub fn shutdown(&self) -> bool {
        self.cmd_tx.send(HostCommand::Shutdown).is_ok()
    }

    /// Returns a cloned snapshot of the current [`HostStatus`].
    pub fn status(&self) -> HostStatus {
        self.status_rx.borrow().clone()
    }

    /// Returns a watch receiver for subscribing to live [`HostStatus`] updates.
    pub fn subscribe(&self) -> watch::Receiver<HostStatus> {
        self.status_rx.clone()
    }
}

/// Spawns the host engine onto the current Tokio runtime and returns a [`HostHandle`]
/// alongside its background task [`JoinHandle`].
pub fn spawn_host_engine(config: HostConfig) -> (HostHandle, JoinHandle<io::Result<()>>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(HostStatus::Scanning);
    let join_handle =
        tokio::spawn(async move { run_host_with_control(config, cmd_rx, status_tx, None).await });
    (HostHandle { cmd_tx, status_rx }, join_handle)
}

/// Runtime configuration for [`run_host`] and [`run_host_with_control`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// Relay address as `host:port` or `ip:port` (e.g. `127.0.0.1:40199`).
    pub relay: String,
    /// Optional fixed local Survivalcraft 2.5 UDP port. When `None`, scans `40200..=40209`.
    pub local_port: Option<u16>,
    /// Skip waiting for a local `SCSI` response (requires `local_port` to be `Some`).
    pub no_wait: bool,
    /// Copy the assigned `IPv4:PORT` address to the Windows clipboard upon registration.
    pub copy_to_clipboard: bool,
    /// Opt-in flag to publish this room's sanitized `SCSI` metadata to the relay's public directory.
    pub public_listing: bool,
    /// Whether to print human-readable status banners and logs to stdout/stderr.
    /// Defaults to `true` for CLI compatibility; GUI/FFI callers should set this to `false`.
    pub emit_console_logs: bool,
    /// Optional cap on consecutive registration attempts before emitting
    /// `HostStatus::Error(FriendlyError::ServiceUnavailable)`. `None` retries indefinitely.
    pub max_register_attempts: Option<u32>,
    /// Interval between autodetection scans.
    pub detect_interval: Duration,
    /// Timeout per single discovery probe window.
    pub detect_probe_window: Duration,
    /// Interval between `KeepAlive` heartbeats.
    pub keepalive_interval: Duration,
    /// Consecutive missed `KeepAliveAck`s before re-registering.
    pub keepalive_miss_threshold: u32,
    /// Interval between periodic local `SCSI` refreshes while active.
    pub meta_refresh_interval: Duration,
    /// Timeout per local `SCSI` metadata probe.
    pub meta_probe_timeout: Duration,
    /// Consecutive failed local `SCSI` probes before temporarily hiding a public room.
    pub meta_fail_threshold: u32,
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
            copy_to_clipboard: true,
            public_listing: false,
            emit_console_logs: true,
            max_register_attempts: None,
            detect_interval: DEFAULT_DETECT_INTERVAL,
            detect_probe_window: DEFAULT_DETECT_PROBE_WINDOW,
            keepalive_interval: DEFAULT_KEEPALIVE_INTERVAL,
            keepalive_miss_threshold: DEFAULT_KEEPALIVE_MISS_THRESHOLD,
            meta_refresh_interval: DEFAULT_META_REFRESH_INTERVAL,
            meta_probe_timeout: DEFAULT_META_PROBE_TIMEOUT,
            meta_fail_threshold: DEFAULT_META_FAIL_THRESHOLD,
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
        if let Some(attempts) = self.max_register_attempts {
            if attempts == 0 {
                return Err(String::from("max_register_attempts must be > 0"));
            }
        }
        if self.keepalive_interval.is_zero() {
            return Err(String::from("keepalive_interval must be > 0"));
        }
        if self.keepalive_miss_threshold == 0 {
            return Err(String::from("keepalive_miss_threshold must be > 0"));
        }
        if self.meta_refresh_interval.is_zero() {
            return Err(String::from("meta_refresh_interval must be > 0"));
        }
        if self.meta_probe_timeout.is_zero() {
            return Err(String::from("meta_probe_timeout must be > 0"));
        }
        if self.meta_fail_threshold == 0 {
            return Err(String::from("meta_fail_threshold must be > 0"));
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
    pub pause_on_exit: bool,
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
    pub public_listing: bool,
    pub server_info: Option<ServerInfo>,
}

/// Prints CLI usage instructions to stdout.
pub fn print_usage() {
    println!("sc25-host — Host agent for Survivalcraft 2.5 UDP-over-UDP tunnels");
    println!();
    println!("USAGE:");
    println!("    sc25-host [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!(
        "    --relay <HOST_OR_IP:PORT>   Relay control endpoint (default: ${RELAY_ENV_VAR} or {DEFAULT_RELAY_ADDR})"
    );
    println!("    --local-port <U16>          Local Survivalcraft 2.5 UDP port (default: auto-scan 40200..=40209)");
    println!("    --no-wait                   Open tunnel immediately without waiting for local SCSI (requires --local-port)");
    println!(
        "    --public                    Publish this room in the public directory (or set {PUBLIC_ENV_VAR}=1; private by default)"
    );
    println!("    --no-clipboard              Disable automatic clipboard copy of Server Address on Windows");
    println!("    --pause-on-exit             Wait for Enter before closing the console window");
    println!("    -h, --help                  Show this help message");
}

/// Parses command-line arguments (without argv[0]) into [`CliOptions`], reading `SC25_RELAY`
/// and `SC25_PUBLIC` from the process environment when CLI flags are omitted.
pub fn parse_args(args: &[String]) -> Result<CliOptions, String> {
    let env_relay = std::env::var(RELAY_ENV_VAR).ok();
    let env_public = std::env::var(PUBLIC_ENV_VAR).ok();
    parse_args_with_envs(args, env_relay.as_deref(), env_public.as_deref())
}

/// Parses command-line arguments with an explicit optional `SC25_RELAY` environment value.
pub fn parse_args_with_env(args: &[String], env_relay: Option<&str>) -> Result<CliOptions, String> {
    parse_args_with_envs(args, env_relay, None)
}

/// Parses command-line arguments with explicit optional `SC25_RELAY` and `SC25_PUBLIC` values.
pub fn parse_args_with_envs(
    args: &[String],
    env_relay: Option<&str>,
    env_public: Option<&str>,
) -> Result<CliOptions, String> {
    let mut relay: Option<String> = None;
    let mut local_port: Option<u16> = None;
    let mut no_wait = false;
    let mut public_flag = false;
    let mut no_clipboard = false;
    let mut pause_on_exit = false;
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
            "--public" => {
                public_flag = true;
            }
            "--no-clipboard" => {
                no_clipboard = true;
            }
            "--pause-on-exit" => {
                pause_on_exit = true;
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
            config: HostConfig::new(DEFAULT_RELAY_ADDR),
            show_help: true,
            pause_on_exit,
        });
    }

    let relay_str = match relay {
        Some(cli_val) => cli_val,
        None => match env_relay.map(str::trim).filter(|s| !s.is_empty()) {
            Some(env_val) => env_val.to_owned(),
            None => DEFAULT_RELAY_ADDR.to_owned(),
        },
    };

    let public_listing = public_flag || parse_env_bool(env_public);

    let mut config = HostConfig::new(relay_str);
    config.local_port = local_port;
    config.no_wait = no_wait;
    config.public_listing = public_listing;
    config.copy_to_clipboard = !no_clipboard;
    config.validate()?;

    Ok(CliOptions {
        config,
        show_help: false,
        pause_on_exit,
    })
}

fn parse_env_bool(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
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
    resolve_relay_addr_inner(relay, true).await
}

async fn resolve_relay_addr_inner(relay: &str, emit_logs: bool) -> io::Result<SocketAddr> {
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
    if emit_logs {
        println!(
            "[host] WARNING: relay '{relay}' resolved only to IPv6 ({first}). Survivalcraft 2.5 requires numeric addresses and players on IPv4-only networks will not be able to connect."
        );
    }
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
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (status_tx, _status_rx) = watch::channel(HostStatus::Scanning);

    let forwarder = tokio::spawn(async move {
        if *shutdown_rx.borrow() {
            let _ = cmd_tx.send(HostCommand::Shutdown);
            return;
        }
        loop {
            if shutdown_rx.changed().await.is_err() || *shutdown_rx.borrow() {
                let _ = cmd_tx.send(HostCommand::Shutdown);
                break;
            }
        }
    });

    let result = run_host_with_control(config, cmd_rx, status_tx, session_tx).await;
    forwarder.abort();
    result
}

/// Runs the decoupled host engine controlled via `cmd_rx` and reporting live state on `status_tx`.
pub async fn run_host_with_control(
    config: HostConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<HostCommand>,
    status_tx: watch::Sender<HostStatus>,
    session_tx: Option<watch::Sender<Option<HostSessionInfo>>>,
) -> io::Result<()> {
    if let Err(msg) = config.validate() {
        publish_status(&status_tx, HostStatus::Error(FriendlyError::InvalidConfig));
        return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
    }

    let emit_logs = config.emit_console_logs;
    let mut is_public = config.public_listing;

    publish_status(&status_tx, HostStatus::Scanning);

    let (local_port, mut server_info, mut initial_raw_scsi) =
        match detect_or_wait_local_world(&config, &mut cmd_rx, &mut is_public).await {
            Ok(Some(found)) => found,
            Ok(None) => {
                if emit_logs {
                    println!("[host] cancelled before detecting a local world.");
                }
                publish_status(&status_tx, HostStatus::Stopped);
                return Ok(());
            }
            Err(err) => {
                publish_status(&status_tx, HostStatus::Error(FriendlyError::WorldClosed));
                return Err(err);
            }
        };

    publish_status(&status_tx, HostStatus::Connecting);

    let relay_addr = match resolve_relay_addr_inner(&config.relay, emit_logs).await {
        Ok(addr) => addr,
        Err(err) => {
            publish_status(&status_tx, HostStatus::Error(FriendlyError::NoInternet));
            return Err(err);
        }
    };
    if emit_logs {
        println!("[host] relay resolved: {} -> {relay_addr}", config.relay);
    }

    let local_target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), local_port);
    let relay_bind = if relay_addr.is_ipv6() {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };
    let relay_sock = match UdpSocket::bind(relay_bind).await {
        Ok(sock) => Arc::new(sock),
        Err(err) => {
            publish_status(
                &status_tx,
                HostStatus::Error(FriendlyError::ServiceUnavailable),
            );
            return Err(err);
        }
    };

    // Outer loop handles initial registration and automatic re-registration after relay restarts.
    loop {
        if drain_pending_commands(&mut cmd_rx, &mut is_public) {
            publish_status(&status_tx, HostStatus::Stopped);
            break;
        }

        publish_status(&status_tx, HostStatus::Connecting);

        let (tunnel_id, token, public_port) = match register_with_backoff(
            &relay_sock,
            relay_addr,
            &config,
            &mut cmd_rx,
            &mut is_public,
        )
        .await
        {
            Ok(RegisterOutcome::Registered {
                tunnel_id,
                token,
                public_port,
            }) => (tunnel_id, token, public_port),
            Ok(RegisterOutcome::Shutdown) => {
                publish_status(&status_tx, HostStatus::Stopped);
                break;
            }
            Ok(RegisterOutcome::AttemptsExhausted) => {
                publish_status(
                    &status_tx,
                    HostStatus::Error(FriendlyError::ServiceUnavailable),
                );
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for tunnel registration",
                ));
            }
            Err(err) => {
                publish_status(
                    &status_tx,
                    HostStatus::Error(FriendlyError::ServiceUnavailable),
                );
                return Err(err);
            }
        };

        let public_addr = SocketAddr::new(relay_addr.ip(), public_port);
        let mut session_info = HostSessionInfo {
            tunnel_id,
            token,
            relay_addr,
            public_addr,
            public_port,
            local_port,
            public_listing: is_public,
            server_info: server_info.clone(),
        };

        let copied_to_clipboard = if config.copy_to_clipboard {
            let addr_text = format_sc25_address(session_info.public_addr);
            copy_text_to_clipboard_async(addr_text).await
        } else {
            false
        };

        if emit_logs {
            print_tunnel_banner(&session_info, copied_to_clipboard);
        }

        if let Some(ref tx) = session_tx {
            let _ = tx.send(Some(session_info.clone()));
        }

        let active_info =
            ActiveSessionInfo::from_session(public_addr, server_info.as_ref(), is_public, 0);
        publish_status(&status_tx, HostStatus::Active(active_info.clone()));

        let session_initial_scsi = initial_raw_scsi.take();
        let outcome = match run_active_session(
            &relay_sock,
            relay_addr,
            local_target,
            tunnel_id,
            token,
            session_initial_scsi,
            &config,
            &mut cmd_rx,
            &mut is_public,
            &mut server_info,
            &mut session_info,
            active_info,
            &status_tx,
            session_tx.as_ref(),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                if let Some(ref tx) = session_tx {
                    let _ = tx.send(None);
                }
                publish_status(
                    &status_tx,
                    HostStatus::Error(FriendlyError::ServiceUnavailable),
                );
                return Err(err);
            }
        };

        if let Some(ref tx) = session_tx {
            let _ = tx.send(None);
        }

        match outcome {
            SessionOutcome::Shutdown => {
                send_unregister(&relay_sock, relay_addr, tunnel_id, token).await;
                if emit_logs {
                    println!("[host] unregistered tunnel 0x{tunnel_id:08x}; exiting cleanly.");
                }
                publish_status(&status_tx, HostStatus::Stopped);
                break;
            }
            SessionOutcome::Reconnect => {
                if emit_logs {
                    println!("[host] re-registering tunnel with relay {relay_addr}...");
                }
            }
        }
    }

    Ok(())
}

fn publish_status(status_tx: &watch::Sender<HostStatus>, next: HostStatus) {
    status_tx.send_if_modified(|current| {
        if *current == next {
            false
        } else {
            *current = next;
            true
        }
    });
}

/// Drains any already-queued commands. Returns `true` if shutdown was requested or the channel closed.
fn drain_pending_commands(
    cmd_rx: &mut mpsc::UnboundedReceiver<HostCommand>,
    is_public: &mut bool,
) -> bool {
    loop {
        match cmd_rx.try_recv() {
            Ok(HostCommand::SetPublic(val)) => *is_public = val,
            Ok(HostCommand::Shutdown) | Err(mpsc::error::TryRecvError::Disconnected) => {
                return true;
            }
            Err(mpsc::error::TryRecvError::Empty) => return false,
        }
    }
}

enum RegisterOutcome {
    Registered {
        tunnel_id: u32,
        token: u64,
        public_port: u16,
    },
    Shutdown,
    AttemptsExhausted,
}

enum SessionOutcome {
    Shutdown,
    Reconnect,
}

async fn detect_or_wait_local_world(
    config: &HostConfig,
    cmd_rx: &mut mpsc::UnboundedReceiver<HostCommand>,
    is_public: &mut bool,
) -> io::Result<Option<(u16, Option<ServerInfo>, Option<Vec<u8>>)>> {
    if drain_pending_commands(cmd_rx, is_public) {
        return Ok(None);
    }

    if config.no_wait {
        if let Some(port) = config.local_port {
            if config.emit_console_logs {
                println!(
                    "[host] --no-wait enabled; forwarding directly to 127.0.0.1:{port} without prior SCSI check."
                );
            }
            return Ok(Some((port, None, None)));
        }
    }

    let ports: Vec<u16> = match config.local_port {
        Some(port) => {
            if config.emit_console_logs {
                println!(
                    "[host] waiting for Survivalcraft 2.5 world on 127.0.0.1:{port} (SCDQ flag=0 every {}s)...",
                    config.detect_interval.as_secs()
                );
            }
            vec![port]
        }
        None => {
            if config.emit_console_logs {
                println!(
                    "[host] scanning 127.0.0.1:{PORT_SCAN_START}..={PORT_SCAN_END} for an active Survivalcraft 2.5 world (every {}s)...",
                    config.detect_interval.as_secs()
                );
            }
            (PORT_SCAN_START..=PORT_SCAN_END).collect()
        }
    };

    loop {
        if drain_pending_commands(cmd_rx, is_public) {
            return Ok(None);
        }

        if let Some((port, info, raw_scsi)) =
            probe_local_ports_with_cmd(&ports, config.detect_probe_window, cmd_rx, is_public)
                .await?
        {
            if config.emit_console_logs {
                println!(
                    "[host] detected Survivalcraft 2.5 world '{}' on 127.0.0.1:{port} (v{}, players {}/{}, password={})",
                    info.instance_name,
                    info.game_version,
                    info.current_players,
                    info.max_players,
                    if info.password_required() { "yes" } else { "no" }
                );
            }
            return Ok(Some((port, Some(info), Some(raw_scsi))));
        }

        if drain_pending_commands(cmd_rx, is_public) {
            return Ok(None);
        }

        let sleep = tokio::time::sleep(config.detect_interval);
        tokio::pin!(sleep);

        loop {
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(HostCommand::SetPublic(val)) => *is_public = val,
                        Some(HostCommand::Shutdown) | None => return Ok(None),
                    }
                }
                _ = &mut sleep => break,
            }
        }
    }
}

async fn probe_local_ports_with_cmd(
    ports: &[u16],
    window: Duration,
    cmd_rx: &mut mpsc::UnboundedReceiver<HostCommand>,
    is_public: &mut bool,
) -> io::Result<Option<(u16, ServerInfo, Vec<u8>)>> {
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
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);

        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(HostCommand::SetPublic(val)) => *is_public = val,
                    Some(HostCommand::Shutdown) | None => return Ok(None),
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
                            return Ok(Some((src.port(), info, recv_buf[..len].to_vec())));
                        }
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => return Err(err),
                }
            }
        }
    }
}

async fn probe_local_ports_with_stop(
    ports: &[u16],
    window: Duration,
    stop_rx: &mut watch::Receiver<bool>,
) -> io::Result<Option<(u16, ServerInfo, Vec<u8>)>> {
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
        if *stop_rx.borrow() {
            return Ok(None);
        }

        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);

        tokio::select! {
            biased;
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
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
                            return Ok(Some((src.port(), info, recv_buf[..len].to_vec())));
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
    cmd_rx: &mut mpsc::UnboundedReceiver<HostCommand>,
    is_public: &mut bool,
) -> io::Result<RegisterOutcome> {
    let mut backoff = config.register_retry_initial;
    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
    let mut recv_buf = [0u8; UDP_RECV_BUF_LEN];

    let register_len = TunnelMessage::Register { requested_port: 0 }
        .encode(&mut send_buf)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;

    let mut attempt: u32 = 0;

    loop {
        if drain_pending_commands(cmd_rx, is_public) {
            return Ok(RegisterOutcome::Shutdown);
        }

        attempt = attempt.saturating_add(1);
        if attempt > 1 && config.emit_console_logs {
            println!("[host] retrying tunnel registration (attempt #{attempt})...");
        }

        if let Err(err) = relay_sock
            .send_to(&send_buf[..register_len], relay_addr)
            .await
        {
            if !is_ignorable_udp_error(&err) && config.emit_console_logs {
                eprintln!("[host] warning: failed sending Register to {relay_addr}: {err}");
            }
        }

        let deadline = tokio::time::Instant::now() + backoff;

        loop {
            let sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(sleep);

            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(HostCommand::SetPublic(val)) => *is_public = val,
                        Some(HostCommand::Shutdown) | None => return Ok(RegisterOutcome::Shutdown),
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
                                    return Ok(RegisterOutcome::Registered {
                                        tunnel_id,
                                        token,
                                        public_port,
                                    });
                                }
                                Ok(TunnelMessage::RegisterReject { reason }) => {
                                    if config.emit_console_logs {
                                        eprintln!(
                                            "[host] relay rejected registration: {} (code={reason}); retrying in {} ms",
                                            reject_reason_str(reason),
                                            backoff.as_millis()
                                        );
                                    }
                                    // Wait remaining backoff before trying again.
                                    let wait_sleep = tokio::time::sleep_until(deadline);
                                    tokio::pin!(wait_sleep);
                                    loop {
                                        tokio::select! {
                                            biased;
                                            cmd = cmd_rx.recv() => {
                                                match cmd {
                                                    Some(HostCommand::SetPublic(val)) => *is_public = val,
                                                    Some(HostCommand::Shutdown) | None => {
                                                        return Ok(RegisterOutcome::Shutdown);
                                                    }
                                                }
                                            }
                                            _ = &mut wait_sleep => break,
                                        }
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

        if let Some(max_attempts) = config.max_register_attempts {
            if attempt >= max_attempts {
                return Ok(RegisterOutcome::AttemptsExhausted);
            }
        }

        backoff = (backoff.saturating_mul(2)).min(config.register_retry_max);
    }
}

struct PeerSocketHandle {
    sock: Arc<UdpSocket>,
    local_addr: SocketAddr,
    last_activity_ms: Arc<AtomicU64>,
    stop_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}

#[allow(clippy::too_many_arguments)]
async fn run_active_session(
    relay_sock: &Arc<UdpSocket>,
    relay_addr: SocketAddr,
    local_target: SocketAddr,
    tunnel_id: u32,
    token: u64,
    initial_raw_scsi: Option<Vec<u8>>,
    config: &HostConfig,
    cmd_rx: &mut mpsc::UnboundedReceiver<HostCommand>,
    is_public: &mut bool,
    server_info: &mut Option<ServerInfo>,
    session_info: &mut HostSessionInfo,
    mut active_info: ActiveSessionInfo,
    status_tx: &watch::Sender<HostStatus>,
    session_tx: Option<&watch::Sender<Option<HostSessionInfo>>>,
) -> io::Result<SessionOutcome> {
    let session_start = Instant::now();
    let emit_logs = config.emit_console_logs;
    let mut peers: HashMap<u16, PeerSocketHandle> = HashMap::new();

    let (public_tx, public_rx) = watch::channel(*is_public);
    let (world_update_tx, mut world_update_rx) = mpsc::unbounded_channel();
    let (meta_stop_tx, meta_handle) = spawn_world_meta_task(
        Arc::clone(relay_sock),
        relay_addr,
        local_target,
        tunnel_id,
        token,
        initial_raw_scsi,
        public_rx,
        world_update_tx,
        config.meta_refresh_interval,
        config.meta_probe_timeout,
        config.meta_fail_threshold,
        emit_logs,
    );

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
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(HostCommand::Shutdown) | None => {
                        break SessionOutcome::Shutdown;
                    }
                    Some(HostCommand::SetPublic(new_public)) => {
                        if *is_public != new_public {
                            *is_public = new_public;
                            let _ = public_tx.send(new_public);
                            active_info.is_public = new_public;
                            session_info.public_listing = new_public;
                            publish_status(status_tx, HostStatus::Active(active_info.clone()));
                            if let Some(tx) = session_tx {
                                let _ = tx.send(Some(session_info.clone()));
                            }
                        }
                    }
                }
            }
            maybe_world = world_update_rx.recv() => {
                if let Some(updated_world) = maybe_world {
                    active_info.apply_server_info(&updated_world);
                    *server_info = Some(updated_world.clone());
                    session_info.server_info = Some(updated_world);
                    publish_status(status_tx, HostStatus::Active(active_info.clone()));
                }
            }
            _ = keepalive_tick.tick() => {
                if pending_ack {
                    missed_acks = missed_acks.saturating_add(1);
                    if missed_acks >= config.keepalive_miss_threshold {
                        if emit_logs {
                            eprintln!(
                                "[host] WARNING: missed {missed_acks} consecutive KeepAliveAck(s) from {relay_addr}; tunnel lost or relay restarted."
                            );
                        }
                        break SessionOutcome::Reconnect;
                    }
                    if emit_logs {
                        eprintln!(
                            "[host] warning: missed KeepAliveAck ({missed_acks}/{})",
                            config.keepalive_miss_threshold
                        );
                    }
                }

                let ka = TunnelMessage::KeepAlive {
                    tunnel_id,
                    token,
                    timestamp_ms: current_unix_ms(),
                };
                if let Ok(n) = ka.encode(&mut send_buf) {
                    if let Err(err) = relay_sock.send_to(&send_buf[..n], relay_addr).await {
                        if !is_ignorable_udp_error(&err) && emit_logs {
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

                let mut peers_changed = false;
                for peer_id in expired {
                    if let Some(handle) = peers.remove(&peer_id) {
                        peers_changed = true;
                        let active = peers.len();
                        if emit_logs {
                            println!(
                                "[host] jugador desconectado (peer #{peer_id}, activos: {active})"
                            );
                        }
                        stop_peer_handle(handle).await;
                    }
                }
                if peers_changed {
                    active_info.active_peers = peers.len();
                    publish_status(status_tx, HostStatus::Active(active_info.clone()));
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
                                        if !is_ignorable_udp_error(&err) && emit_logs {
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
                                        emit_logs,
                                    )
                                    .await
                                    {
                                        Ok(peer) => {
                                            if let Err(err) =
                                                peer.sock.send_to(payload, local_target).await
                                            {
                                                if !is_ignorable_udp_error(&err) && emit_logs {
                                                    eprintln!(
                                                        "[host] warning: initial local forward error for peer {peer_id}: {err}"
                                                    );
                                                }
                                            }
                                            let local_addr = peer.local_addr;
                                            peers.insert(peer_id, peer);
                                            let active = peers.len();
                                            if emit_logs {
                                                println!(
                                                    "[host] jugador conectado (peer #{peer_id}, activos: {active}) [local {local_addr}]"
                                                );
                                            }
                                            active_info.active_peers = active;
                                            publish_status(
                                                status_tx,
                                                HostStatus::Active(active_info.clone()),
                                            );
                                        }
                                        Err(err) => {
                                            if emit_logs {
                                                eprintln!(
                                                    "[host] error: failed to bind local socket for peer {peer_id}: {err}"
                                                );
                                            }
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
                                    let active = peers.len();
                                    if emit_logs {
                                        println!(
                                            "[host] jugador desconectado (peer #{peer_id}, activos: {active})"
                                        );
                                    }
                                    stop_peer_handle(handle).await;
                                    active_info.active_peers = active;
                                    publish_status(
                                        status_tx,
                                        HostStatus::Active(active_info.clone()),
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(err) if is_ignorable_udp_error(&err) => continue,
                    Err(err) => {
                        if emit_logs {
                            eprintln!("[host] fatal relay socket error: {err}");
                        }
                        let _ = meta_stop_tx.send(true);
                        let _ = meta_handle.await;
                        close_all_peers(&mut peers).await;
                        return Err(err);
                    }
                }
            }
        }
    };

    let _ = meta_stop_tx.send(true);
    let _ = meta_handle.await;
    close_all_peers(&mut peers).await;
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn spawn_world_meta_task(
    relay_sock: Arc<UdpSocket>,
    relay_addr: SocketAddr,
    local_target: SocketAddr,
    tunnel_id: u32,
    token: u64,
    initial_raw_scsi: Option<Vec<u8>>,
    mut public_rx: watch::Receiver<bool>,
    world_update_tx: mpsc::UnboundedSender<ServerInfo>,
    refresh_interval: Duration,
    probe_timeout: Duration,
    fail_threshold: u32,
    emit_logs: bool,
) -> (watch::Sender<bool>, JoinHandle<()>) {
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let handle = tokio::spawn(async move {
        let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
        let mut desired_public = *public_rx.borrow();
        let mut is_published = false;
        let mut consecutive_failures: u32 = 0;

        // If started in public mode, publish immediately using initial SCSI or a fresh probe.
        if desired_public {
            let first_scsi = match initial_raw_scsi {
                Some(raw) if raw.len() <= MAX_ROOM_META_SCSI_LEN && parse_scsi(&raw).is_ok() => {
                    Some(raw)
                }
                _ => match probe_single_local_scsi(local_target, probe_timeout, &mut stop_rx).await
                {
                    Some((info, raw)) => {
                        let _ = world_update_tx.send(info);
                        Some(raw)
                    }
                    None => None,
                },
            };

            if let Some(raw_scsi) = first_scsi {
                send_room_meta(
                    &relay_sock,
                    relay_addr,
                    tunnel_id,
                    token,
                    true,
                    &raw_scsi,
                    &mut send_buf,
                    emit_logs,
                )
                .await;
                is_published = true;
            }
        }

        let mut tick = tokio::time::interval(refresh_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;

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
                pub_changed = public_rx.changed() => {
                    if pub_changed.is_err() {
                        break;
                    }
                    let next_public = *public_rx.borrow();
                    if next_public == desired_public {
                        continue;
                    }
                    desired_public = next_public;
                    if desired_public {
                        if let Some((info, raw_scsi)) =
                            probe_single_local_scsi(local_target, probe_timeout, &mut stop_rx).await
                        {
                            consecutive_failures = 0;
                            let _ = world_update_tx.send(info);
                            send_room_meta(
                                &relay_sock,
                                relay_addr,
                                tunnel_id,
                                token,
                                true,
                                &raw_scsi,
                                &mut send_buf,
                                emit_logs,
                            )
                            .await;
                            is_published = true;
                            if emit_logs {
                                println!("[host] sala publicada en el directorio publico.");
                            }
                        }
                    } else {
                        consecutive_failures = 0;
                        send_room_meta(
                            &relay_sock,
                            relay_addr,
                            tunnel_id,
                            token,
                            false,
                            &[],
                            &mut send_buf,
                            emit_logs,
                        )
                        .await;
                        is_published = false;
                        if emit_logs {
                            println!("[host] sala retirada del directorio publico.");
                        }
                    }
                }
                _ = tick.tick() => {
                    if *stop_rx.borrow() {
                        break;
                    }

                    if let Some((info, raw_scsi)) =
                        probe_single_local_scsi(local_target, probe_timeout, &mut stop_rx).await
                    {
                        consecutive_failures = 0;
                        let _ = world_update_tx.send(info);

                        if desired_public {
                            send_room_meta(
                                &relay_sock,
                                relay_addr,
                                tunnel_id,
                                token,
                                true,
                                &raw_scsi,
                                &mut send_buf,
                                emit_logs,
                            )
                            .await;
                            if !is_published {
                                is_published = true;
                                if emit_logs {
                                    println!(
                                        "[host] sala publicada nuevamente en el directorio publico."
                                    );
                                }
                            }
                        }
                    } else if !*stop_rx.borrow() {
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        if desired_public && consecutive_failures >= fail_threshold && is_published
                        {
                            send_room_meta(
                                &relay_sock,
                                relay_addr,
                                tunnel_id,
                                token,
                                false,
                                &[],
                                &mut send_buf,
                                emit_logs,
                            )
                            .await;
                            is_published = false;
                            if emit_logs {
                                println!(
                                    "[host] aviso: mundo local sin respuesta tras {consecutive_failures} sondeos; sala retirada temporalmente del directorio publico."
                                );
                            }
                        }
                    }
                }
            }
        }
    });

    (stop_tx, handle)
}

async fn probe_single_local_scsi(
    local_target: SocketAddr,
    timeout_window: Duration,
    stop_rx: &mut watch::Receiver<bool>,
) -> Option<(ServerInfo, Vec<u8>)> {
    let ports = [local_target.port()];
    match probe_local_ports_with_stop(&ports, timeout_window, stop_rx).await {
        Ok(Some((_, info, raw_scsi))) if raw_scsi.len() <= MAX_ROOM_META_SCSI_LEN => {
            Some((info, raw_scsi))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_room_meta(
    relay_sock: &UdpSocket,
    relay_addr: SocketAddr,
    tunnel_id: u32,
    token: u64,
    is_public: bool,
    raw_scsi: &[u8],
    send_buf: &mut [u8; MAX_TUNNEL_DATAGRAM_LEN],
    emit_logs: bool,
) {
    let msg = TunnelMessage::RoomMeta {
        tunnel_id,
        token,
        is_public,
        raw_scsi,
    };
    if let Ok(n) = msg.encode(send_buf) {
        if let Err(err) = relay_sock.send_to(&send_buf[..n], relay_addr).await {
            if !is_ignorable_udp_error(&err) && emit_logs {
                eprintln!("[host] warning: RoomMeta send failed: {err}");
            }
        }
    }
}

/// Derives a dedicated IPv4 loopback address inside `127.0.1.1..=127.0.254.254` for a `peer_id`,
/// avoiding `.0` and `.255` octets so Survivalcraft 2.5 sees distinct client IPs per remote peer.
pub fn loopback_ip_for_peer(peer_id: u16) -> Ipv4Addr {
    let idx = u32::from(peer_id.saturating_sub(1));
    let octet3 = 1 + ((idx / 254) % 254);
    let octet4 = 1 + (idx % 254);
    Ipv4Addr::new(127, 0, octet3 as u8, octet4 as u8)
}

/// Binds a local ephemeral UDP socket on a dedicated loopback IP for `peer_id`, falling back
/// silently to `127.0.0.1:0` if the OS rejects binding on the derived loopback IP.
pub async fn bind_peer_loopback_socket(peer_id: u16) -> io::Result<UdpSocket> {
    let preferred = SocketAddr::new(IpAddr::V4(loopback_ip_for_peer(peer_id)), 0);
    let fallback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    bind_udp_with_fallback(preferred, fallback).await
}

async fn bind_udp_with_fallback(
    preferred: SocketAddr,
    fallback: SocketAddr,
) -> io::Result<UdpSocket> {
    match UdpSocket::bind(preferred).await {
        Ok(sock) => Ok(sock),
        Err(_) => UdpSocket::bind(fallback).await,
    }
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
    emit_logs: bool,
) -> io::Result<PeerSocketHandle> {
    // Bind a distinct local loopback IP + ephemeral port per peer_id so Survivalcraft 2.5's
    // PeersByAddress and per-IP rate limits treat every remote player independently.
    let sock = Arc::new(bind_peer_loopback_socket(peer_id).await?);
    let local_addr = sock.local_addr()?;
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
                                    if !is_ignorable_udp_error(&err) && emit_logs {
                                        eprintln!(
                                            "[host] warning: failed forwarding peer {peer_id} reply to relay: {err}"
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) if is_ignorable_udp_error(&err) => continue,
                        Err(err) => {
                            if emit_logs {
                                eprintln!(
                                    "[host] warning: local socket error for peer {peer_id} ({local_addr}): {err}"
                                );
                            }
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(PeerSocketHandle {
        sock,
        local_addr,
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

/// Copies `text` to the system clipboard on Windows using `clip.exe` without opening a window.
/// Returns `true` if copied successfully, or `false` on non-Windows platforms / if unavailable.
pub fn copy_text_to_clipboard(text: &str) -> bool {
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let Ok(mut child) = Command::new("clip")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };

        let write_ok = if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).is_ok()
        } else {
            false
        };

        if !write_ok {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }

        child.wait().map(|status| status.success()).unwrap_or(false)
    }

    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

async fn copy_text_to_clipboard_async(text: String) -> bool {
    let handle = tokio::task::spawn_blocking(move || copy_text_to_clipboard(&text));
    matches!(
        tokio::time::timeout(Duration::from_secs(2), handle).await,
        Ok(Ok(true))
    )
}

fn print_tunnel_banner(info: &HostSessionInfo, copied_to_clipboard: bool) {
    let sc25_addr = format_sc25_address(info.public_addr);
    println!();
    println!("================================================================");
    println!("  TUNEL SURVIVALCRAFT 2.5 ACTIVO");
    println!("----------------------------------------------------------------");
    println!("  Server Address (pegar en Join Game):  {sc25_addr}");
    if copied_to_clipboard {
        println!("                                        (copiado al portapapeles)");
    }
    println!("----------------------------------------------------------------");
    println!("  Mundo local  : 127.0.0.1:{}", info.local_port);
    println!("  Relay        : {}", info.relay_addr);
    println!("  Tunnel ID    : 0x{:08x}", info.tunnel_id);
    if info.public_listing {
        println!("  Visibilidad  : Publica (visible en sc25-web.pages.dev)");
    } else {
        println!("  Visibilidad  : Privada (solo quienes tengan la direccion)");
    }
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
    fn cli_arg_parsing_defaults_env_and_invalid_combinations() {
        // No args and no env var -> uses DEFAULT_RELAY_ADDR
        let opts_default = parse_args_with_env(&[], None).unwrap();
        assert!(!opts_default.show_help);
        assert!(!opts_default.pause_on_exit);
        assert_eq!(opts_default.config.relay, DEFAULT_RELAY_ADDR);
        assert_eq!(opts_default.config.local_port, None);
        assert!(!opts_default.config.no_wait);
        assert!(!opts_default.config.public_listing);
        assert!(opts_default.config.copy_to_clipboard);
        assert!(opts_default.config.emit_console_logs);
        assert_eq!(opts_default.config.max_register_attempts, None);

        // SC25_RELAY and SC25_PUBLIC env vars override defaults
        let opts_env = parse_args_with_envs(&[], Some("198.51.100.5:40199"), Some("1")).unwrap();
        assert_eq!(opts_env.config.relay, "198.51.100.5:40199");
        assert!(opts_env.config.public_listing);

        let opts_env_off = parse_args_with_envs(&[], None, Some("0")).unwrap();
        assert!(!opts_env_off.config.public_listing);

        // Explicit --relay and --public override env vars
        let args: Vec<String> = [
            "--relay",
            "127.0.0.1:40199",
            "--public",
            "--no-clipboard",
            "--pause-on-exit",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let opts = parse_args_with_envs(&args, Some("198.51.100.5:40199"), Some("0")).unwrap();
        assert!(!opts.show_help);
        assert!(opts.pause_on_exit);
        assert_eq!(opts.config.relay, "127.0.0.1:40199");
        assert!(opts.config.public_listing);
        assert!(!opts.config.copy_to_clipboard);

        let args2: Vec<String> = [
            "--relay=relay.laniatek.online:40199",
            "--local-port=40201",
            "--no-wait",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let opts2 = parse_args_with_env(&args2, None).unwrap();
        assert_eq!(opts2.config.relay, "relay.laniatek.online:40199");
        assert_eq!(opts2.config.local_port, Some(40201));
        assert!(opts2.config.no_wait);

        // Empty --relay must fail
        let bad_relay: Vec<String> = ["--relay="].into_iter().map(String::from).collect();
        assert!(parse_args_with_env(&bad_relay, None).is_err());

        // --no-wait without --local-port must fail
        let bad_nowait: Vec<String> = ["--relay", "127.0.0.1:40199", "--no-wait"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args_with_env(&bad_nowait, None).is_err());

        // --local-port 0 must fail
        let bad_port: Vec<String> = ["--relay", "127.0.0.1:40199", "--local-port", "0"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_args_with_env(&bad_port, None).is_err());
    }

    #[test]
    fn loopback_ip_derivation_avoids_zero_and_255_and_spans_subnets() {
        assert_eq!(loopback_ip_for_peer(1), Ipv4Addr::new(127, 0, 1, 1));
        assert_eq!(loopback_ip_for_peer(2), Ipv4Addr::new(127, 0, 1, 2));
        assert_eq!(loopback_ip_for_peer(254), Ipv4Addr::new(127, 0, 1, 254));
        assert_eq!(loopback_ip_for_peer(255), Ipv4Addr::new(127, 0, 2, 1));
        assert_eq!(loopback_ip_for_peer(508), Ipv4Addr::new(127, 0, 2, 254));
        assert_eq!(loopback_ip_for_peer(509), Ipv4Addr::new(127, 0, 3, 1));

        for peer_id in 0..=1024u16 {
            let ip = loopback_ip_for_peer(peer_id);
            let octets = ip.octets();
            assert_eq!(octets[0], 127);
            assert_eq!(octets[1], 0);
            assert!((1..=254).contains(&octets[2]));
            assert!((1..=254).contains(&octets[3]));
        }
    }

    #[tokio::test]
    async fn peer_loopback_bind_and_silent_fallback_work() {
        // Dedicated peer loopback bind (or automatic fallback on OSes that disallow 127.0.1.x)
        let s1 = bind_peer_loopback_socket(1).await.unwrap();
        let addr1 = s1.local_addr().unwrap();
        assert!(addr1.ip().is_loopback());
        assert_ne!(addr1.port(), 0);

        // Explicit unbindable preferred IP (TEST-NET-1 192.0.2.1) must fall back silently to 127.0.0.1:0
        let unbindable = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 0);
        let fallback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let s_fallback = bind_udp_with_fallback(unbindable, fallback).await.unwrap();
        let fb_addr = s_fallback.local_addr().unwrap();
        assert_eq!(fb_addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(fb_addr.port(), 0);
    }

    #[test]
    fn formats_ipv4_and_ipv6_for_sc25_server_address() {
        let v4: SocketAddr = "203.0.113.10:41000".parse().unwrap();
        assert_eq!(format_sc25_address(v4), "203.0.113.10:41000");

        let v6: SocketAddr = "[2001:db8::1]:41000".parse().unwrap();
        assert_eq!(format_sc25_address(v6), "[2001:db8::1]:41000");
    }
}
