#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sc25_host::{run_host, HostConfig, HostSessionInfo};
use sc25_proto::sc25::{
    build_scdq, encode_scsi, parse_scdq, parse_scsi, DiscoveryFlag, ServerInfo,
    FLAG_PASSWORD_REQUIRED, PROTOCOL_VERSION,
};
use sc25_proto::tunnel::{
    TunnelMessage, MAX_GAME_DATAGRAM_LEN, MAX_TUNNEL_DATAGRAM_LEN, REJECT_REASON_IP_LIMIT_REACHED,
    REJECT_REASON_POOL_EXHAUSTED,
};
use sc25_relay::{run_relay, RelayConfig};
use tokio::net::UdpSocket;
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

        let packets_clone = Arc::clone(&received_game_packets);
        let scdq_clone = Arc::clone(&scdq_senders);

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
            shutdown_tx,
            join_handle,
        }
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
