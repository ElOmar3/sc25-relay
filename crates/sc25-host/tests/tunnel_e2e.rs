#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sc25_host::{
    run_host, run_host_with_control, HostCommand, HostConfig, HostSessionInfo, HostStatus,
    ScanReason,
};
use sc25_proto::sc25::{
    build_scdq, encode_scsi, parse_scdq, parse_scsi, DiscoveryFlag, ServerInfo,
    FLAG_PASSWORD_REQUIRED, PROTOCOL_VERSION,
};
use sc25_proto::tunnel::{
    TunnelMessage, MAX_GAME_DATAGRAM_LEN, MAX_TUNNEL_DATAGRAM_LEN, REJECT_REASON_IP_LIMIT_REACHED,
    REJECT_REASON_POOL_EXHAUSTED,
};
use sc25_relay::{run_relay, run_relay_with_bound_addrs, RelayBoundAddrs, RelayConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{oneshot, watch, Mutex};
use tokio::time::timeout;

static NEXT_PORT_BLOCK: AtomicU16 = AtomicU16::new(52_100);

/// Allocates a small contiguous range of loopback UDP ports that are currently free.
async fn pick_free_port_range(count: u16) -> (u16, u16) {
    for _ in 0..200 {
        let start = NEXT_PORT_BLOCK.fetch_add(count + 2, Ordering::SeqCst);
        let end = start + count - 1;
        let mut sockets = Vec::with_capacity(usize::from(count));
        let mut all_ok = true;
        for port in start..=end {
            match UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).await {
                Ok(s) => sockets.push(s),
                Err(_) => {
                    all_ok = false;
                    break;
                }
            }
        }
        drop(sockets);
        if all_ok {
            return (start, end);
        }
    }
    panic!("could not find {count} contiguous free UDP ports on 127.0.0.1");
}

struct MockSc25Server {
    addr: SocketAddr,
    /// Records every non-SCDQ payload received keyed by client local `SocketAddr`.
    received_game_packets: Arc<Mutex<HashMap<SocketAddr, Vec<Vec<u8>>>>>,
    /// Records every sender `SocketAddr` that sent an `SCDQ` query.
    scdq_senders: Arc<Mutex<Vec<SocketAddr>>>,
    /// Controls whether the mock replies to incoming datagrams (simulates world open/closed).
    responding: Arc<AtomicBool>,
    shutdown_tx: watch::Sender<bool>,
    join_handle: tokio::task::JoinHandle<()>,
}

impl MockSc25Server {
    async fn start() -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = sock.local_addr().unwrap();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let received_game_packets: Arc<Mutex<HashMap<SocketAddr, Vec<Vec<u8>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let scdq_senders: Arc<Mutex<Vec<SocketAddr>>> = Arc::new(Mutex::new(Vec::new()));
        let responding = Arc::new(AtomicBool::new(true));

        let packets_clone = Arc::clone(&received_game_packets);
        let scdq_clone = Arc::clone(&scdq_senders);
        let responding_clone = Arc::clone(&responding);

        let join_handle = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let mut wire = Vec::with_capacity(256);

            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else {
                            continue;
                        };
                        if !responding_clone.load(Ordering::SeqCst) {
                            continue;
                        }
                        let data = &buf[..len];
                        if let Ok(req) = parse_scdq(data) {
                            scdq_clone.lock().await.push(peer);
                            let info = ServerInfo {
                                echo_time: req.echo_time,
                                protocol: PROTOCOL_VERSION,
                                game_version: "2.5.42.0".to_owned(),
                                instance_name: "TestWorld".to_owned(),
                                server_guid: [0x42; 16],
                                motd: "Mock SC2.5 Relay E2E".to_owned(),
                                host_name: "MockHost".to_owned(),
                                game_mode: 2,
                                current_players: 1,
                                max_players: 8,
                                flags: FLAG_PASSWORD_REQUIRED,
                                connect_nonce: [0xAB; 16],
                            };
                            encode_scsi(&info, &mut wire).unwrap();
                            let _ = sock.send_to(&wire, peer).await;
                        } else {
                            packets_clone
                                .lock()
                                .await
                                .entry(peer)
                                .or_default()
                                .push(data.to_vec());
                            // Echo back prefixed with the local source port seen by the server so
                            // clients can verify both exact payload integrity and stickiness.
                            let mut reply = Vec::with_capacity(2 + data.len());
                            reply.extend_from_slice(&peer.port().to_be_bytes());
                            reply.extend_from_slice(data);
                            let _ = sock.send_to(&reply, peer).await;
                        }
                    }
                }
            }
        });

        Self {
            addr,
            received_game_packets,
            scdq_senders,
            responding,
            shutdown_tx,
            join_handle,
        }
    }

    fn set_responding(&self, enabled: bool) {
        self.responding.store(enabled, Ordering::SeqCst);
    }

    async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.join_handle.await;
    }
}

async fn start_relay(
    mut cfg: RelayConfig,
) -> (SocketAddr, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    cfg.control_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    cfg.public_bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (addr_tx, addr_rx) = oneshot::channel();
    let handle = tokio::spawn(async move {
        let _ = run_relay(cfg, shutdown_rx, Some(addr_tx)).await;
    });
    let control_addr = timeout(Duration::from_secs(3), addr_rx)
        .await
        .unwrap()
        .unwrap();
    (control_addr, shutdown_tx, handle)
}

async fn wait_for_session(rx: &mut watch::Receiver<Option<HostSessionInfo>>) -> HostSessionInfo {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(info) = rx.borrow().clone() {
                return info;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn full_scdq_scsi_and_two_parallel_clients_use_distinct_local_ports() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(4).await;

    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_secs(10),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop, relay_handle) = start_relay(relay_cfg).await;

    let mut host_cfg = HostConfig::new(control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.copy_to_clipboard = false;
    host_cfg.detect_interval = Duration::from_millis(100);
    host_cfg.detect_probe_window = Duration::from_millis(250);
    host_cfg.keepalive_interval = Duration::from_secs(5);

    let (host_stop, host_stop_rx) = watch::channel(false);
    let (session_tx, mut session_rx) = watch::channel(None);
    let host_handle = tokio::spawn(async move {
        run_host(host_cfg, host_stop_rx, Some(session_tx))
            .await
            .unwrap();
    });

    let session = wait_for_session(&mut session_rx).await;
    assert_eq!(session.local_port, mock.addr.port());
    assert!(session.public_port >= port_start && session.public_port <= port_end);
    let detected = session.server_info.expect("host should detect mock SCSI");
    assert_eq!(detected.instance_name, "TestWorld");
    assert!(detected.password_required());

    // Two distinct remote clients connect concurrently to the same public relay port.
    let client_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let public_addr = session.public_addr;

    let scdq_a = build_scdq(DiscoveryFlag::Directed, 100.25).unwrap();
    let scdq_b = build_scdq(DiscoveryFlag::Directed, 200.75).unwrap();

    // Send SCDQ concurrently from both clients.
    let (res_a, res_b) = tokio::join!(
        async {
            client_a.send_to(&scdq_a, public_addr).await.unwrap();
            let mut buf = [0u8; 1024];
            let (n, src) = timeout(Duration::from_secs(3), client_a.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(src, public_addr);
            parse_scsi(&buf[..n]).unwrap()
        },
        async {
            client_b.send_to(&scdq_b, public_addr).await.unwrap();
            let mut buf = [0u8; 1024];
            let (n, src) = timeout(Duration::from_secs(3), client_b.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(src, public_addr);
            parse_scsi(&buf[..n]).unwrap()
        }
    );

    assert_eq!(res_a.instance_name, "TestWorld");
    assert_eq!(res_a.echo_time, 100.25);
    assert_eq!(res_b.instance_name, "TestWorld");
    assert_eq!(res_b.echo_time, 200.75);

    // Now send multiple gameplay-style datagrams from both clients and verify:
    // 1. Exact payload preservation
    // 2. Client A and Client B arrive at mock SC2.5 from TWO DIFFERENT local source ports
    // 3. Repeated datagrams from the same client stick to the EXACT SAME local source port
    let payload_a1 = b"SCCR_client_A_packet_1";
    let payload_a2 = b"GAME_client_A_packet_2_exact_bytes\x00\xFF\x7F";
    let payload_b1 = b"SCCR_client_B_packet_1";
    let payload_b2 = b"GAME_client_B_packet_2_exact_bytes\xDE\xAD\xBE\xEF";

    let (ports_a, ports_b) = tokio::join!(
        async {
            let mut buf = [0u8; 1024];
            client_a.send_to(payload_a1, public_addr).await.unwrap();
            let (n1, _) = timeout(Duration::from_secs(3), client_a.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let p1 = u16::from_be_bytes([buf[0], buf[1]]);
            assert_eq!(&buf[2..n1], payload_a1);

            client_a.send_to(payload_a2, public_addr).await.unwrap();
            let (n2, _) = timeout(Duration::from_secs(3), client_a.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let p2 = u16::from_be_bytes([buf[0], buf[1]]);
            assert_eq!(&buf[2..n2], payload_a2);
            (p1, p2)
        },
        async {
            let mut buf = [0u8; 1024];
            client_b.send_to(payload_b1, public_addr).await.unwrap();
            let (n1, _) = timeout(Duration::from_secs(3), client_b.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let p1 = u16::from_be_bytes([buf[0], buf[1]]);
            assert_eq!(&buf[2..n1], payload_b1);

            client_b.send_to(payload_b2, public_addr).await.unwrap();
            let (n2, _) = timeout(Duration::from_secs(3), client_b.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let p2 = u16::from_be_bytes([buf[0], buf[1]]);
            assert_eq!(&buf[2..n2], payload_b2);
            (p1, p2)
        }
    );

    // Stickiness within each peer:
    assert_eq!(
        ports_a.0, ports_a.1,
        "Client A local port must remain sticky"
    );
    assert_eq!(
        ports_b.0, ports_b.1,
        "Client B local port must remain sticky"
    );
    // Isolation between distinct peers (no PeersByAddress collision):
    assert_ne!(
        ports_a.0, ports_b.0,
        "Client A and Client B must arrive at Survivalcraft 2.5 from distinct local ports"
    );

    // Also verify from the mock server's perspective that exactly 2 distinct local endpoints sent gameplay packets.
    let recorded = mock.received_game_packets.lock().await;
    assert_eq!(recorded.len(), 2);
    let distinct_ports: HashSet<u16> = recorded.keys().map(SocketAddr::port).collect();
    assert!(distinct_ports.contains(&ports_a.0));
    assert!(distinct_ports.contains(&ports_b.0));
    // Every endpoint must be on loopback (either isolated 127.0.1.x or fallback 127.0.0.1).
    for addr in recorded.keys() {
        assert!(addr.ip().is_loopback(), "expected loopback IP, got {addr}");
    }
    drop(recorded);

    // The mock also received SCDQ probes from host autodetection plus both clients' local sockets.
    let scdq_ports: HashSet<u16> = mock
        .scdq_senders
        .lock()
        .await
        .iter()
        .map(SocketAddr::port)
        .collect();
    assert!(scdq_ports.contains(&ports_a.0));
    assert!(scdq_ports.contains(&ports_b.0));
    assert!(scdq_ports.len() >= 3);

    // Verify oversized datagram (> MAX_GAME_DATAGRAM_LEN) is silently dropped without breaking the tunnel.
    let giant = vec![0xEE_u8; MAX_GAME_DATAGRAM_LEN + 20];
    let _ = client_a.send_to(&giant, public_addr).await;
    let follow_up = b"still_alive_after_giant";
    client_a.send_to(follow_up, public_addr).await.unwrap();
    let mut buf = [0u8; 1024];
    let (n, _) = timeout(Duration::from_secs(3), client_a.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[2..n], follow_up);

    // Clean shutdown
    let _ = host_stop.send(true);
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock.stop().await;
}

#[tokio::test]
async fn unregister_releases_port_immediately_and_timeouts_expire_room_and_peer() {
    let (single_port, _) = pick_free_port_range(1).await;

    let relay_cfg = RelayConfig {
        port_start: single_port,
        port_end: single_port,
        max_rooms_per_ip: 2,
        room_timeout: Duration::from_millis(350),
        peer_timeout: Duration::from_millis(200),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop, relay_handle) = start_relay(relay_cfg).await;

    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
    let mut recv_buf = [0u8; 2048];

    // 1. Register host #1 -> acquires the single port in the pool.
    let host1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let n = TunnelMessage::Register { requested_port: 0 }
        .encode(&mut send_buf)
        .unwrap();
    host1.send_to(&send_buf[..n], control_addr).await.unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host1.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let (tid1, tok1, pub_port1) = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::RegisterAck {
            tunnel_id,
            token,
            public_port,
        } => (tunnel_id, token, public_port),
        other => panic!("expected RegisterAck, got {other:?}"),
    };
    assert_eq!(pub_port1, single_port);

    // 2. Host #2 attempts to register while pool is exhausted -> RegisterReject(POOL_EXHAUSTED).
    let host2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    host2.send_to(&send_buf[..n], control_addr).await.unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host2.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        TunnelMessage::decode(&recv_buf[..len]).unwrap(),
        TunnelMessage::RegisterReject {
            reason: REJECT_REASON_POOL_EXHAUSTED
        }
    );

    // 3. Peer connects to public port -> host1 receives Data, then stops sending -> PeerExpired arrives.
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let public_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), pub_port1);
    peer.send_to(b"hello_peer", public_addr).await.unwrap();

    let (len, _) = timeout(Duration::from_secs(2), host1.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let peer_id = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::Data {
            tunnel_id,
            token,
            peer_id,
            payload,
        } => {
            assert_eq!(tunnel_id, tid1);
            assert_eq!(token, tok1);
            assert_eq!(payload, b"hello_peer");
            peer_id
        }
        other => panic!("expected Data, got {other:?}"),
    };

    // Keep room alive once while waiting for peer_timeout (200 ms) so room stays open and PeerExpired fires.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let ka_len = TunnelMessage::KeepAlive {
        tunnel_id: tid1,
        token: tok1,
        timestamp_ms: 1,
    }
    .encode(&mut send_buf)
    .unwrap();
    host1
        .send_to(&send_buf[..ka_len], control_addr)
        .await
        .unwrap();

    let expired_peer_id = timeout(Duration::from_secs(2), async {
        loop {
            let (len, _) = host1.recv_from(&mut recv_buf).await.unwrap();
            match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
                TunnelMessage::KeepAliveAck { .. } => continue,
                TunnelMessage::PeerExpired {
                    tunnel_id,
                    token,
                    peer_id: pid,
                } => {
                    assert_eq!(tunnel_id, tid1);
                    assert_eq!(token, tok1);
                    return pid;
                }
                other => panic!("unexpected msg while waiting for PeerExpired: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(expired_peer_id, peer_id);

    // 4. Send Unregister from host1 -> port must be released IMMEDIATELY (well before room_timeout).
    let unreg_len = TunnelMessage::Unregister {
        tunnel_id: tid1,
        token: tok1,
    }
    .encode(&mut send_buf)
    .unwrap();
    host1
        .send_to(&send_buf[..unreg_len], control_addr)
        .await
        .unwrap();

    // Small yield so relay processes Unregister on loopback, then host2 registers immediately.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let reg_len = TunnelMessage::Register { requested_port: 0 }
        .encode(&mut send_buf)
        .unwrap();
    host2
        .send_to(&send_buf[..reg_len], control_addr)
        .await
        .unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host2.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let pub_port2 = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::RegisterAck { public_port, .. } => public_port,
        other => panic!("expected immediate RegisterAck after Unregister, got {other:?}"),
    };
    assert_eq!(pub_port2, single_port);

    // 5. Let host2 go silent -> room expires after room_timeout (350 ms) and returns port to pool.
    tokio::time::sleep(Duration::from_millis(550)).await;
    host1
        .send_to(&send_buf[..reg_len], control_addr)
        .await
        .unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host1.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let pub_port3 = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::RegisterAck { public_port, .. } => public_port,
        other => panic!("expected RegisterAck after room timeout, got {other:?}"),
    };
    assert_eq!(pub_port3, single_port);

    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
}

#[tokio::test]
async fn rejects_invalid_token_and_updates_host_addr_on_valid_nat_rebind() {
    let (port_start, port_end) = pick_free_port_range(2).await;
    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        max_rooms_per_ip: 1,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_secs(10),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop, relay_handle) = start_relay(relay_cfg).await;

    let mut send_buf = [0u8; MAX_TUNNEL_DATAGRAM_LEN];
    let mut recv_buf = [0u8; 2048];

    // Register legitimate host on socket A.
    let host_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let reg_len = TunnelMessage::Register { requested_port: 0 }
        .encode(&mut send_buf)
        .unwrap();
    host_a
        .send_to(&send_buf[..reg_len], control_addr)
        .await
        .unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host_a.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let (tid, tok, public_port) = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::RegisterAck {
            tunnel_id,
            token,
            public_port,
        } => (tunnel_id, token, public_port),
        other => panic!("expected RegisterAck, got {other:?}"),
    };

    // Verify max_rooms_per_ip=1 blocks a second room from the same IP.
    let extra_host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    extra_host
        .send_to(&send_buf[..reg_len], control_addr)
        .await
        .unwrap();
    let (len, _) = timeout(Duration::from_secs(2), extra_host.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        TunnelMessage::decode(&recv_buf[..len]).unwrap(),
        TunnelMessage::RegisterReject {
            reason: REJECT_REASON_IP_LIMIT_REACHED
        }
    );

    // Remote peer connects to public port -> arrives at host_a.
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let public_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), public_port);
    peer.send_to(b"peer_msg_1", public_addr).await.unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host_a.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    let peer_id = match TunnelMessage::decode(&recv_buf[..len]).unwrap() {
        TunnelMessage::Data {
            peer_id, payload, ..
        } => {
            assert_eq!(payload, b"peer_msg_1");
            peer_id
        }
        other => panic!("expected Data, got {other:?}"),
    };

    // Attacker uses correct tunnel_id but WRONG token for KeepAlive, Data, and Unregister.
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let bad_tok = tok ^ 1;

    let bad_ka = TunnelMessage::KeepAlive {
        tunnel_id: tid,
        token: bad_tok,
        timestamp_ms: 999,
    }
    .encode(&mut send_buf)
    .unwrap();
    attacker
        .send_to(&send_buf[..bad_ka], control_addr)
        .await
        .unwrap();

    let bad_data = TunnelMessage::Data {
        tunnel_id: tid,
        token: bad_tok,
        peer_id,
        payload: b"spoofed_packet",
    }
    .encode(&mut send_buf)
    .unwrap();
    attacker
        .send_to(&send_buf[..bad_data], control_addr)
        .await
        .unwrap();

    let bad_unreg = TunnelMessage::Unregister {
        tunnel_id: tid,
        token: bad_tok,
    }
    .encode(&mut send_buf)
    .unwrap();
    attacker
        .send_to(&send_buf[..bad_unreg], control_addr)
        .await
        .unwrap();

    // Attacker must NOT receive KeepAliveAck, and peer must NOT receive spoofed Data.
    assert!(
        timeout(
            Duration::from_millis(150),
            attacker.recv_from(&mut recv_buf)
        )
        .await
        .is_err(),
        "attacker with wrong token must not receive KeepAliveAck"
    );
    assert!(
        timeout(Duration::from_millis(150), peer.recv_from(&mut recv_buf))
            .await
            .is_err(),
        "peer must not receive spoofed Data from invalid token"
    );

    // Room must still be alive and still bound to host_a.
    peer.send_to(b"peer_msg_2", public_addr).await.unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host_a.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        TunnelMessage::decode(&recv_buf[..len]).unwrap(),
        TunnelMessage::Data {
            tunnel_id: tid,
            token: tok,
            peer_id,
            payload: b"peer_msg_2",
        }
    );

    // Legitimate host undergoes NAT rebinding to a new local SocketAddr (host_b) with valid token.
    let host_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let valid_ka = TunnelMessage::KeepAlive {
        tunnel_id: tid,
        token: tok,
        timestamp_ms: 12345,
    }
    .encode(&mut send_buf)
    .unwrap();
    host_b
        .send_to(&send_buf[..valid_ka], control_addr)
        .await
        .unwrap();

    let (len, _) = timeout(Duration::from_secs(2), host_b.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        TunnelMessage::decode(&recv_buf[..len]).unwrap(),
        TunnelMessage::KeepAliveAck {
            tunnel_id: tid,
            token: tok,
            timestamp_ms: 12345,
        }
    );

    // Now peer traffic MUST route to host_b (new host_addr), and host_b can reply to peer.
    peer.send_to(b"peer_after_rebind", public_addr)
        .await
        .unwrap();
    let (len, _) = timeout(Duration::from_secs(2), host_b.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        TunnelMessage::decode(&recv_buf[..len]).unwrap(),
        TunnelMessage::Data {
            tunnel_id: tid,
            token: tok,
            peer_id,
            payload: b"peer_after_rebind",
        }
    );

    let reply_len = TunnelMessage::Data {
        tunnel_id: tid,
        token: tok,
        peer_id,
        payload: b"host_reply_from_new_addr",
    }
    .encode(&mut send_buf)
    .unwrap();
    host_b
        .send_to(&send_buf[..reply_len], control_addr)
        .await
        .unwrap();
    let (len, src) = timeout(Duration::from_secs(2), peer.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src, public_addr);
    assert_eq!(&recv_buf[..len], b"host_reply_from_new_addr");

    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
}

#[tokio::test]
async fn host_auto_reregisters_after_relay_restart_and_missed_keepalive_acks() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let relay_cfg1 = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_secs(10),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop1, relay_handle1) = start_relay(relay_cfg1).await;

    let mut host_cfg = HostConfig::new(control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.no_wait = true;
    host_cfg.copy_to_clipboard = false;
    host_cfg.keepalive_interval = Duration::from_millis(80);
    host_cfg.keepalive_miss_threshold = 3;
    host_cfg.register_retry_initial = Duration::from_millis(80);
    host_cfg.register_retry_max = Duration::from_millis(200);

    let (host_stop, host_stop_rx) = watch::channel(false);
    let (session_tx, mut session_rx) = watch::channel(None);
    let host_handle = tokio::spawn(async move {
        run_host(host_cfg, host_stop_rx, Some(session_tx))
            .await
            .unwrap();
    });

    let first_session = wait_for_session(&mut session_rx).await;

    // Simulate VPS relay restart on the exact same control_addr: all in-memory rooms are wiped.
    let _ = relay_stop1.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle1)
        .await
        .unwrap();

    let relay_cfg2 = RelayConfig {
        control_bind: control_addr,
        public_bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port_start,
        port_end,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_secs(10),
        ..RelayConfig::default()
    };
    let (relay_stop2, relay_stop2_rx) = watch::channel(false);
    let (bound_tx, bound_rx) = oneshot::channel();
    let relay_handle2 = tokio::spawn(async move {
        let _ = run_relay(relay_cfg2, relay_stop2_rx, Some(bound_tx)).await;
    });
    let _ = timeout(Duration::from_secs(3), bound_rx)
        .await
        .unwrap()
        .unwrap();

    // Host should miss 3 KeepAliveAcks from the restarted relay and automatically re-register.
    let second_session = timeout(Duration::from_secs(5), async {
        loop {
            session_rx.changed().await.unwrap();
            if let Some(info) = session_rx.borrow().clone() {
                if info.tunnel_id != first_session.tunnel_id {
                    return info;
                }
            }
        }
    })
    .await
    .unwrap();

    // Verify traffic flows cleanly over the newly re-registered tunnel!
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let scdq = build_scdq(DiscoveryFlag::Directed, 77.5).unwrap();
    client
        .send_to(&scdq, second_session.public_addr)
        .await
        .unwrap();
    let mut buf = [0u8; 1024];
    let (n, src) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src, second_session.public_addr);
    let parsed = parse_scsi(&buf[..n]).unwrap();
    assert_eq!(parsed.instance_name, "TestWorld");
    assert_eq!(parsed.echo_time, 77.5);

    let _ = host_stop.send(true);
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    let _ = relay_stop2.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle2)
        .await
        .unwrap();
    mock.stop().await;
}

#[tokio::test]
async fn host_closes_local_peer_socket_when_relay_sends_peer_expired() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_millis(200),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop, relay_handle) = start_relay(relay_cfg).await;

    let mut host_cfg = HostConfig::new(control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.no_wait = true;
    host_cfg.copy_to_clipboard = false;
    host_cfg.keepalive_interval = Duration::from_secs(5);
    host_cfg.local_peer_timeout = Duration::from_secs(30);

    let (host_stop, host_stop_rx) = watch::channel(false);
    let (session_tx, mut session_rx) = watch::channel(None);
    let host_handle = tokio::spawn(async move {
        run_host(host_cfg, host_stop_rx, Some(session_tx))
            .await
            .unwrap();
    });

    let session = wait_for_session(&mut session_rx).await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buf = [0u8; 1024];

    // First packet -> allocates a local socket with ephemeral port p1.
    client
        .send_to(b"before_expire", session.public_addr)
        .await
        .unwrap();
    let (n1, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_before = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n1], b"before_expire");

    // Wait past relay peer_timeout (200 ms) so relay emits PeerExpired and host closes socket p1.
    tokio::time::sleep(Duration::from_millis(380)).await;

    // Second packet from the same client -> relay assigns new peer_id and host binds a fresh local socket.
    client
        .send_to(b"after_expire", session.public_addr)
        .await
        .unwrap();
    let (n2, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_after = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n2], b"after_expire");
    assert_ne!(
        port_before, port_after,
        "host should allocate a new local UDP socket after PeerExpired"
    );

    let _ = host_stop.send(true);
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock.stop().await;
}

async fn start_relay_with_http(
    mut cfg: RelayConfig,
) -> (
    RelayBoundAddrs,
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    cfg.control_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    cfg.public_bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    cfg.http_bind = Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (addr_tx, addr_rx) = oneshot::channel();
    let handle = tokio::spawn(async move {
        let _ = run_relay_with_bound_addrs(cfg, shutdown_rx, Some(addr_tx)).await;
    });
    let addrs = timeout(Duration::from_secs(3), addr_rx)
        .await
        .unwrap()
        .unwrap();
    (addrs, shutdown_tx, handle)
}

async fn http_request(addr: SocketAddr, raw_req: &str) -> (u16, String, String) {
    let mut stream = timeout(Duration::from_secs(2), TcpStream::connect(addr))
        .await
        .unwrap()
        .unwrap();
    timeout(Duration::from_secs(2), stream.write_all(raw_req.as_bytes()))
        .await
        .unwrap()
        .unwrap();

    let mut raw_resp = Vec::new();
    timeout(Duration::from_secs(2), stream.read_to_end(&mut raw_resp))
        .await
        .unwrap()
        .unwrap();

    let resp = String::from_utf8(raw_resp).unwrap();
    let (headers, body) = resp.split_once("\r\n\r\n").unwrap();
    let status_line = headers.lines().next().unwrap();
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status_code, headers.to_owned(), body.to_owned())
}

#[tokio::test]
async fn http_directory_privacy_opt_in_token_auth_and_immediate_cleanup() {
    let mock_private = MockSc25Server::start().await;
    let mock_public = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(4).await;

    let secret_token = "test-phase4-relay-secret";
    let advertised_ip = Ipv4Addr::new(203, 0, 113, 42);

    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        max_rooms_per_ip: 4,
        room_timeout: Duration::from_secs(15),
        peer_timeout: Duration::from_secs(15),
        public_advertised_ip: Some(advertised_ip),
        http_token: Some(secret_token.to_owned()),
        ..RelayConfig::default()
    };
    let (addrs, relay_stop, relay_handle) = start_relay_with_http(relay_cfg).await;
    let http_addr = addrs.http_addr.expect("HTTP listener must be bound");

    // 1. /health works without token; /api/rooms rejects missing/invalid token; bad methods/paths rejected.
    let (status, _, body) = http_request(
        http_addr,
        "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, r#"{"status":"ok"}"#);

    let (status, _, _) = http_request(
        http_addr,
        "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);

    let (status, _, _) = http_request(
        http_addr,
        "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);

    let (status, _, _) = http_request(
        http_addr,
        "POST /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 405);

    let (status, _, _) = http_request(
        http_addr,
        "GET /unknown HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 404);

    // 2. Start PRIVATE host (default: public_listing = false) -> must NEVER appear in /api/rooms.
    let mut priv_cfg = HostConfig::new(addrs.control_addr.to_string());
    priv_cfg.local_port = Some(mock_private.addr.port());
    priv_cfg.copy_to_clipboard = false;
    priv_cfg.detect_interval = Duration::from_millis(80);
    priv_cfg.detect_probe_window = Duration::from_millis(200);
    let (priv_stop, priv_stop_rx) = watch::channel(false);
    let (priv_sess_tx, mut priv_sess_rx) = watch::channel(None);
    let priv_handle = tokio::spawn(async move {
        run_host(priv_cfg, priv_stop_rx, Some(priv_sess_tx))
            .await
            .unwrap();
    });
    let priv_session = wait_for_session(&mut priv_sess_rx).await;
    assert!(!priv_session.public_listing);

    tokio::time::sleep(Duration::from_millis(120)).await;
    let bearer_req = format!(
        "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {secret_token}\r\n\r\n"
    );
    let (status, headers, body) = http_request(http_addr, &bearer_req).await;
    assert_eq!(status, 200);
    assert!(headers.contains("Content-Type: application/json; charset=utf-8"));
    assert!(headers.contains("Cache-Control: no-store"));
    assert!(body.contains(r#""mode":"live""#));
    assert!(
        body.contains(r#""rooms":[]"#),
        "private room must never appear in /api/rooms, got: {body}"
    );

    // 3. Start PUBLIC host (--public) -> MUST appear in /api/rooms with accurate fields & advertised IP.
    let mut pub_cfg = HostConfig::new(addrs.control_addr.to_string());
    pub_cfg.local_port = Some(mock_public.addr.port());
    pub_cfg.public_listing = true;
    pub_cfg.copy_to_clipboard = false;
    pub_cfg.detect_interval = Duration::from_millis(80);
    pub_cfg.detect_probe_window = Duration::from_millis(200);
    pub_cfg.meta_refresh_interval = Duration::from_secs(5);
    let (pub_stop, pub_stop_rx) = watch::channel(false);
    let (pub_sess_tx, mut pub_sess_rx) = watch::channel(None);
    let pub_handle = tokio::spawn(async move {
        run_host(pub_cfg, pub_stop_rx, Some(pub_sess_tx))
            .await
            .unwrap();
    });
    let pub_session = wait_for_session(&mut pub_sess_rx).await;
    assert!(pub_session.public_listing);

    // Poll briefly until RoomMeta UDP packet is processed by the relay.
    let expected_id = format!(r#""id":"0x{:08x}""#, pub_session.tunnel_id);
    let expected_addr = format!(r#""address":"{advertised_ip}:{}""#, pub_session.public_port);
    let body_with_public = timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, &bearer_req).await;
            assert_eq!(st, 200);
            if body.contains(&expected_id) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    assert!(body_with_public.contains(&expected_addr));
    assert!(body_with_public.contains(r#""worldName":"TestWorld""#));
    assert!(body_with_public.contains(r#""hostName":"MockHost""#));
    assert!(body_with_public.contains(r#""players":1"#));
    assert!(body_with_public.contains(r#""maxPlayers":8"#));
    assert!(body_with_public.contains(r#""passwordRequired":true"#));
    assert!(body_with_public.contains(r#""gameVersion":"2.5.42.0""#));
    assert!(body_with_public.contains(r#""gameMode":2"#));
    assert!(body_with_public.contains(r#""uptimeSeconds":"#));
    assert!(body_with_public.contains(r#""updatedAt":""#));
    // Private room must still be absent.
    let private_id = format!(r#""id":"0x{:08x}""#, priv_session.tunnel_id);
    assert!(!body_with_public.contains(&private_id));

    // X-Relay-Token header must also be accepted.
    let x_token_req = format!(
        "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nX-Relay-Token: {secret_token}\r\n\r\n"
    );
    let (status, _, x_body) = http_request(http_addr, &x_token_req).await;
    assert_eq!(status, 200);
    assert!(x_body.contains(&expected_id));

    // 4. Stop PUBLIC host -> Unregister immediately removes room from /api/rooms.
    let _ = pub_stop.send(true);
    let _ = timeout(Duration::from_secs(3), pub_handle).await.unwrap();

    let body_after_close = timeout(Duration::from_secs(2), async {
        loop {
            let (st, _, body) = http_request(http_addr, &bearer_req).await;
            assert_eq!(st, 200);
            if body.contains(r#""rooms":[]"#) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(!body_after_close.contains(&expected_id));

    let _ = priv_stop.send(true);
    let _ = timeout(Duration::from_secs(3), priv_handle).await.unwrap();
    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock_private.stop().await;
    mock_public.stop().await;
}

#[tokio::test]
async fn public_room_unpublishes_after_three_failed_local_probes_without_dropping_tunnel() {
    let mock = MockSc25Server::start().await;
    let mock_port = mock.addr.port();
    let (port_start, port_end) = pick_free_port_range(2).await;

    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(15),
        peer_timeout: Duration::from_secs(15),
        meta_timeout: Duration::from_secs(15),
        public_advertised_ip: Some(Ipv4Addr::LOCALHOST),
        ..RelayConfig::default()
    };
    let (addrs, relay_stop, relay_handle) = start_relay_with_http(relay_cfg).await;
    let http_addr = addrs.http_addr.unwrap();

    let mut host_cfg = HostConfig::new(addrs.control_addr.to_string());
    host_cfg.local_port = Some(mock_port);
    host_cfg.no_wait = true;
    host_cfg.public_listing = true;
    host_cfg.copy_to_clipboard = false;
    host_cfg.detect_interval = Duration::from_millis(50);
    host_cfg.detect_probe_window = Duration::from_millis(150);
    host_cfg.meta_refresh_interval = Duration::from_millis(80);
    host_cfg.meta_probe_timeout = Duration::from_millis(60);
    host_cfg.meta_fail_threshold = 3;

    let (host_stop, host_stop_rx) = watch::channel(false);
    let (sess_tx, mut sess_rx) = watch::channel(None);
    let host_handle = tokio::spawn(async move {
        run_host(host_cfg, host_stop_rx, Some(sess_tx))
            .await
            .unwrap();
    });
    let session = wait_for_session(&mut sess_rx).await;

    let req = "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let expected_id = format!(r#""id":"0x{:08x}""#, session.tunnel_id);

    // Wait until published
    timeout(Duration::from_secs(2), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(&expected_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // Stop the local mock world -> after 3 failed local probes, host sends RoomMeta(is_public=false)
    // and room disappears from /api/rooms while host session remains open.
    mock.stop().await;

    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""rooms":[]"#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    // Tunnel session itself must still be alive (not dropped).
    assert!(sess_rx.borrow().is_some());

    let _ = host_stop.send(true);
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
}

#[tokio::test]
async fn live_set_public_toggles_private_public_private_without_restarting_tunnel() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let advertised_ip = Ipv4Addr::new(198, 51, 100, 77);
    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(15),
        peer_timeout: Duration::from_secs(15),
        meta_timeout: Duration::from_secs(15),
        public_advertised_ip: Some(advertised_ip),
        ..RelayConfig::default()
    };
    let (addrs, relay_stop, relay_handle) = start_relay_with_http(relay_cfg).await;
    let http_addr = addrs.http_addr.unwrap();

    let mut host_cfg = HostConfig::new(addrs.control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.public_listing = false;
    host_cfg.copy_to_clipboard = false;
    host_cfg.emit_console_logs = false;
    host_cfg.detect_interval = Duration::from_millis(50);
    host_cfg.detect_probe_window = Duration::from_millis(150);
    host_cfg.meta_refresh_interval = Duration::from_secs(10);
    host_cfg.meta_probe_timeout = Duration::from_millis(250);

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (status_tx, mut status_rx) = watch::channel(HostStatus::Scanning {
        reason: ScanReason::Initial,
    });
    let (sess_tx, mut sess_rx) = watch::channel(None);

    let host_handle = tokio::spawn(async move {
        run_host_with_control(host_cfg, cmd_rx, status_tx, Some(sess_tx))
            .await
            .unwrap();
    });

    // Wait for Active status (private by default)
    let active_initial = timeout(Duration::from_secs(5), async {
        loop {
            if let HostStatus::Active(info) = status_rx.borrow().clone() {
                return info;
            }
            status_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let initial_session = wait_for_session(&mut sess_rx).await;

    assert!(!active_initial.is_public);
    assert_eq!(active_initial.world_name, "TestWorld");
    assert_eq!(active_initial.host_name, "MockHost");
    assert_eq!(active_initial.players, 1);
    assert_eq!(active_initial.max_players, 8);
    assert!(active_initial.password_required);
    assert_eq!(active_initial.game_version, "2.5.42.0");

    let req = "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let expected_id = format!(r#""id":"0x{:08x}""#, initial_session.tunnel_id);
    let expected_addr = format!(
        r#""address":"{advertised_ip}:{}""#,
        initial_session.public_port
    );

    // 1. Initially private -> absent from /api/rooms
    tokio::time::sleep(Duration::from_millis(80)).await;
    let (st, _, body) = http_request(http_addr, req).await;
    assert_eq!(st, 200);
    assert!(body.contains(r#""rooms":[]"#));

    // Connect a client BEFORE toggling visibility to verify session & peer stickiness survive toggles
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buf = [0u8; 1024];
    client
        .send_to(b"before_toggle", initial_session.public_addr)
        .await
        .unwrap();
    let (n1, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_before = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n1], b"before_toggle");

    // 2. Toggle live: private -> public
    cmd_tx.send(HostCommand::SetPublic(true)).unwrap();

    let active_public = timeout(Duration::from_secs(3), async {
        loop {
            if let HostStatus::Active(info) = status_rx.borrow().clone() {
                if info.is_public && info.active_peers == 1 {
                    return info;
                }
            }
            status_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(active_public.public_address, active_initial.public_address);

    // Must appear immediately in /api/rooms with exact same tunnel_id
    let public_body = timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(&expected_id) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(public_body.contains(&expected_addr));
    assert!(public_body.contains(r#""worldName":"TestWorld""#));

    // Verify client traffic still uses exact same sticky local socket (no tunnel restart)
    client
        .send_to(b"while_public", initial_session.public_addr)
        .await
        .unwrap();
    let (n2, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_public = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n2], b"while_public");
    assert_eq!(port_before, port_public);

    // 3. Toggle live: public -> private
    cmd_tx.send(HostCommand::SetPublic(false)).unwrap();

    timeout(Duration::from_secs(3), async {
        loop {
            if let HostStatus::Active(info) = status_rx.borrow().clone() {
                if !info.is_public {
                    break;
                }
            }
            status_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    // Must vanish immediately from /api/rooms
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""rooms":[]"#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // Verify client STILL flows on exact same tunnel & sticky local socket
    client
        .send_to(b"after_private", initial_session.public_addr)
        .await
        .unwrap();
    let (n3, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_after = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n3], b"after_private");
    assert_eq!(port_before, port_after);

    let current_session = sess_rx.borrow().clone().unwrap();
    assert_eq!(current_session.tunnel_id, initial_session.tunnel_id);
    assert!(!current_session.public_listing);

    // 4. Clean Shutdown via HostCommand::Shutdown -> transitions to HostStatus::Stopped
    cmd_tx.send(HostCommand::Shutdown).unwrap();
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    assert_eq!(*status_rx.borrow(), HostStatus::Stopped);

    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock.stop().await;
}

#[tokio::test]
async fn live_set_public_password_syncs_updates_and_clears_in_api_rooms() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let advertised_ip = Ipv4Addr::new(198, 51, 100, 88);
    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(15),
        peer_timeout: Duration::from_secs(15),
        meta_timeout: Duration::from_secs(15),
        public_advertised_ip: Some(advertised_ip),
        ..RelayConfig::default()
    };
    let (addrs, relay_stop, relay_handle) = start_relay_with_http(relay_cfg).await;
    let http_addr = addrs.http_addr.unwrap();

    let mut host_cfg = HostConfig::new(addrs.control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.public_listing = true;
    host_cfg.copy_to_clipboard = false;
    host_cfg.emit_console_logs = false;
    host_cfg.detect_interval = Duration::from_millis(40);
    host_cfg.detect_probe_window = Duration::from_millis(120);
    host_cfg.world_probe_interval = Duration::from_secs(10);
    host_cfg.meta_refresh_interval = Duration::from_secs(10);
    host_cfg.meta_probe_timeout = Duration::from_millis(200);

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(HostStatus::Scanning {
        reason: ScanReason::Initial,
    });
    let (sess_tx, mut sess_rx) = watch::channel(None);

    let host_handle = tokio::spawn(async move {
        run_host_with_control(host_cfg, cmd_rx, status_tx, Some(sess_tx))
            .await
            .unwrap();
    });

    let initial_session = wait_for_session(&mut sess_rx).await;
    let req = "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

    // 1. Initially public with password_required=true and publicPassword=null
    let initial_body = timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""worldName":"TestWorld""#) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(initial_body.contains(r#""passwordRequired":true"#));
    assert!(initial_body.contains(r#""publicPassword":null"#));

    // Establish a client socket before password mutations to verify zero tunnel restarts
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buf = [0u8; 1024];
    client
        .send_to(b"pw_test_1", initial_session.public_addr)
        .await
        .unwrap();
    let (n1, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_before = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n1], b"pw_test_1");

    // 2. Set public password to "1234" -> reflected immediately in /api/rooms
    cmd_tx
        .send(HostCommand::SetPublicPassword(Some("1234".to_owned())))
        .unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""publicPassword":"1234""#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // 3. Update live to another password with quotes -> JSON escaped properly, same sticky socket
    cmd_tx
        .send(HostCommand::SetPublicPassword(Some(
            "clave\"2026".to_owned(),
        )))
        .unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""publicPassword":"clave\"2026""#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    client
        .send_to(b"pw_test_2", initial_session.public_addr)
        .await
        .unwrap();
    let (n2, _) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let port_after = u16::from_be_bytes([buf[0], buf[1]]);
    assert_eq!(&buf[2..n2], b"pw_test_2");
    assert_eq!(port_before, port_after);

    // 4. Clear password via SetPublicPassword(None) -> becomes null in /api/rooms
    cmd_tx.send(HostCommand::SetPublicPassword(None)).unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""publicPassword":null"#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // 5. Re-set password, then turn SetPublic(false) -> room vanishes and password is cleared
    cmd_tx
        .send(HostCommand::SetPublicPassword(Some("temp99".to_owned())))
        .unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""publicPassword":"temp99""#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    cmd_tx.send(HostCommand::SetPublic(false)).unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""rooms":[]"#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // Turning public back on must NOT re-expose the old password
    cmd_tx.send(HostCommand::SetPublic(true)).unwrap();
    let rep_body = timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""worldName":"TestWorld""#) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(rep_body.contains(r#""publicPassword":null"#));

    cmd_tx.send(HostCommand::Shutdown).unwrap();
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    assert_eq!(*status_rx.borrow(), HostStatus::Stopped);

    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock.stop().await;
}

#[tokio::test]
async fn world_close_unregisters_room_and_reconnects_automatically() {
    let mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let advertised_ip = Ipv4Addr::new(198, 51, 100, 99);
    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(15),
        peer_timeout: Duration::from_secs(15),
        meta_timeout: Duration::from_secs(15),
        public_advertised_ip: Some(advertised_ip),
        ..RelayConfig::default()
    };
    let (addrs, relay_stop, relay_handle) = start_relay_with_http(relay_cfg).await;
    let http_addr = addrs.http_addr.unwrap();

    let mut host_cfg = HostConfig::new(addrs.control_addr.to_string());
    host_cfg.local_port = Some(mock.addr.port());
    host_cfg.no_wait = false;
    host_cfg.public_listing = true;
    host_cfg.public_password = Some("7777".to_owned());
    host_cfg.copy_to_clipboard = false;
    host_cfg.emit_console_logs = false;
    host_cfg.detect_interval = Duration::from_millis(40);
    host_cfg.detect_probe_window = Duration::from_millis(120);
    host_cfg.world_probe_interval = Duration::from_millis(60);
    host_cfg.world_close_fail_threshold = 3;
    host_cfg.meta_refresh_interval = Duration::from_secs(5);
    host_cfg.meta_probe_timeout = Duration::from_millis(50);

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (status_tx, mut status_rx) = watch::channel(HostStatus::Scanning {
        reason: ScanReason::Initial,
    });
    let (sess_tx, mut sess_rx) = watch::channel(None);

    let host_handle = tokio::spawn(async move {
        run_host_with_control(host_cfg, cmd_rx, status_tx, Some(sess_tx))
            .await
            .unwrap();
    });

    let first_session = wait_for_session(&mut sess_rx).await;
    let req = "GET /api/rooms HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

    // 1. Confirm room is initially live in /api/rooms with shared password "7777"
    timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""publicPassword":"7777""#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // 2. Simulate player closing their world in Survivalcraft 2.5
    mock.set_responding(false);

    // After 3 failed local probes, host must Unregister (clearing /api/rooms) and enter Scanning(WorldClosed)
    timeout(Duration::from_secs(4), async {
        loop {
            if *status_rx.borrow()
                == (HostStatus::Scanning {
                    reason: ScanReason::WorldClosed,
                })
            {
                break;
            }
            status_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    assert!(sess_rx.borrow().is_none());

    timeout(Duration::from_secs(2), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""rooms":[]"#) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    // 3. Player opens a new world -> host reconnects automatically without restarting engine!
    mock.set_responding(true);

    let reconnected_info = timeout(Duration::from_secs(4), async {
        loop {
            if let HostStatus::Active(info) = status_rx.borrow().clone() {
                return info;
            }
            status_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    let second_session = wait_for_session(&mut sess_rx).await;
    assert_ne!(second_session.tunnel_id, first_session.tunnel_id);
    assert!(reconnected_info.is_public);
    // Security safeguard: old public password must have been cleared on world close
    assert_eq!(reconnected_info.public_password, None);

    let reconnected_body = timeout(Duration::from_secs(3), async {
        loop {
            let (st, _, body) = http_request(http_addr, req).await;
            assert_eq!(st, 200);
            if body.contains(r#""worldName":"TestWorld""#) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(reconnected_body.contains(r#""publicPassword":null"#));

    // Verify end-to-end SCDQ -> SCSI works over the automatically reconnected tunnel
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let scdq = build_scdq(DiscoveryFlag::Directed, 55.25).unwrap();
    client
        .send_to(&scdq, second_session.public_addr)
        .await
        .unwrap();
    let mut buf = [0u8; 1024];
    let (n, src) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src, second_session.public_addr);
    let parsed = parse_scsi(&buf[..n]).unwrap();
    assert_eq!(parsed.instance_name, "TestWorld");
    assert_eq!(parsed.echo_time, 55.25);

    cmd_tx.send(HostCommand::Shutdown).unwrap();
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    assert_eq!(*status_rx.borrow(), HostStatus::Stopped);

    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    mock.stop().await;
}

#[tokio::test]
async fn custom_local_port_probes_only_configured_port_and_forwards_directly() {
    let unrelated_mock = MockSc25Server::start().await;
    let target_mock = MockSc25Server::start().await;
    let (port_start, port_end) = pick_free_port_range(2).await;

    let relay_cfg = RelayConfig {
        port_start,
        port_end,
        room_timeout: Duration::from_secs(10),
        peer_timeout: Duration::from_secs(10),
        ..RelayConfig::default()
    };
    let (control_addr, relay_stop, relay_handle) = start_relay(relay_cfg).await;

    let mut host_cfg = HostConfig::new(control_addr.to_string());
    host_cfg.local_port = Some(target_mock.addr.port());
    host_cfg.copy_to_clipboard = false;
    host_cfg.detect_interval = Duration::from_millis(80);
    host_cfg.detect_probe_window = Duration::from_millis(200);
    host_cfg.keepalive_interval = Duration::from_secs(5);

    let (host_stop, host_stop_rx) = watch::channel(false);
    let (session_tx, mut session_rx) = watch::channel(None);
    let host_handle = tokio::spawn(async move {
        run_host(host_cfg, host_stop_rx, Some(session_tx))
            .await
            .unwrap();
    });

    let session = wait_for_session(&mut session_rx).await;
    assert_eq!(session.local_port, target_mock.addr.port());
    assert!(
        unrelated_mock.scdq_senders.lock().await.is_empty(),
        "unrelated port must not be probed when local_port is explicitly configured"
    );
    assert!(
        !target_mock.scdq_senders.lock().await.is_empty(),
        "configured custom local_port must be probed directly"
    );

    // Verify end-to-end SCDQ -> SCSI reaches target_mock over the custom local_port
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let scdq = build_scdq(DiscoveryFlag::Directed, 77.5).unwrap();
    client.send_to(&scdq, session.public_addr).await.unwrap();
    let mut buf = [0u8; 1024];
    let (n, src) = timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src, session.public_addr);
    let parsed = parse_scsi(&buf[..n]).unwrap();
    assert_eq!(parsed.instance_name, "TestWorld");
    assert_eq!(parsed.echo_time, 77.5);

    let _ = host_stop.send(true);
    let _ = timeout(Duration::from_secs(3), host_handle).await.unwrap();
    let _ = relay_stop.send(true);
    let _ = timeout(Duration::from_secs(3), relay_handle).await.unwrap();
    target_mock.stop().await;
    unrelated_mock.stop().await;
}
