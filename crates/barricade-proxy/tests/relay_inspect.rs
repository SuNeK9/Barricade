#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use barricade_core::{ChannelId, Reliability};
use barricade_proxy::{
    DirectionFilter, InspectOptions, RelayConfig, TimelineKind, format_report, inspect_capture,
    start_relay,
};
use barricade_raknet::{
    AckRange, ConnectedControlPacket, DATAGRAM_FLAG_DATA_DEFAULT, DEFAULT_PROTOCOL_VERSION,
    DataDatagram, DecodedDatagram, DecodedFrame, DecodedMessage, DisconnectReason,
    EncapsulatedFrame, ID_USER_PACKET_ENUM, OfflinePacket, OpenConnectionRequest1,
    OpenConnectionRequest2, OutboundPacket, PassiveRakNetDecoder, PeerEvent, RakNetConfig,
    RakNetServer, SplitHeader, U24, UnconnectedPing, WireReliability, default_internal_addresses,
    encode_ack,
};
use bytes::Bytes;
use tokio::net::UdpSocket;
use tokio::time::timeout;

struct SimClient {
    socket: UdpSocket,
    client_guid: u64,
    mtu: u16,
    next_dg_seq: U24,
    next_reliable: U24,
    next_order: [U24; 32],
    next_split_id: u16,
    decoder: PassiveRakNetDecoder,
}

impl SimClient {
    async fn new(target: SocketAddr, client_guid: u64) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(target).await.unwrap();
        Self {
            socket,
            client_guid,
            mtu: 1200,
            next_dg_seq: U24::ZERO,
            next_reliable: U24::ZERO,
            next_order: [U24::ZERO; 32],
            next_split_id: 0,
            decoder: PassiveRakNetDecoder::new(1024 * 1024),
        }
    }

    async fn send_offline(&self, pkt: OfflinePacket) {
        let wire = pkt.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn recv_decoded(&mut self) -> DecodedDatagram {
        let mut buf = vec![0u8; 65_535];
        let len = timeout(Duration::from_secs(3), self.socket.recv(&mut buf))
            .await
            .expect("timed out waiting for datagram through relay")
            .unwrap();
        let decoded = self.decoder.decode_at(&buf[..len], Instant::now()).unwrap();
        if let DecodedDatagram::Data { sequence, .. } = &decoded {
            let ack = encode_ack(&[AckRange::single(*sequence)]).unwrap();
            let _ = self.socket.send(&ack).await;
        }
        decoded
    }

    async fn recv_next_frame(&mut self) -> DecodedFrame {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < deadline, "timed out waiting for frame");
            if let DecodedDatagram::Data { mut frames, .. } = self.recv_decoded().await
                && !frames.is_empty()
            {
                return frames.remove(0);
            }
        }
    }

    async fn send_reliable_ordered(&mut self, channel: ChannelId, payload: Bytes) {
        let max_chunk = usize::from(self.mtu).saturating_sub(75);
        let ch = usize::from(channel.0);
        let order_idx = self.next_order[ch];
        self.next_order[ch] = order_idx.next();

        if payload.len() <= max_chunk {
            let dg = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: self.next_dg_seq,
                frames: vec![EncapsulatedFrame {
                    reliability: WireReliability::ReliableOrdered,
                    reliable_index: Some(self.next_reliable),
                    sequencing_index: None,
                    ordering_index: Some(order_idx),
                    ordering_channel: Some(channel),
                    split: None,
                    payload,
                }],
            };
            self.next_dg_seq = self.next_dg_seq.next();
            self.next_reliable = self.next_reliable.next();
            let wire = dg.encode().unwrap();
            self.socket.send(&wire).await.unwrap();
            return;
        }

        let parts: Vec<Bytes> = payload
            .chunks(max_chunk)
            .map(Bytes::copy_from_slice)
            .collect();
        let count = parts.len() as u32;
        let split_id = self.next_split_id;
        self.next_split_id = self.next_split_id.wrapping_add(1);

        for (index, part) in parts.into_iter().enumerate() {
            let dg = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: self.next_dg_seq,
                frames: vec![EncapsulatedFrame {
                    reliability: WireReliability::ReliableOrdered,
                    reliable_index: Some(self.next_reliable),
                    sequencing_index: None,
                    ordering_index: Some(order_idx),
                    ordering_channel: Some(channel),
                    split: Some(SplitHeader {
                        count,
                        id: split_id,
                        index: index as u32,
                    }),
                    payload: part,
                }],
            };
            self.next_dg_seq = self.next_dg_seq.next();
            self.next_reliable = self.next_reliable.next();
            let wire = dg.encode().unwrap();
            self.socket.send(&wire).await.unwrap();
        }
    }

    async fn send_unreliable(&mut self, payload: Bytes) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::Unreliable,
                reliable_index: None,
                sequencing_index: None,
                ordering_index: None,
                ordering_channel: None,
                split: None,
                payload,
            }],
        };
        self.next_dg_seq = self.next_dg_seq.next();
        let wire = dg.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }
}

fn pz_packet(id: u16, len: usize) -> Bytes {
    let mut out = Vec::with_capacity(len);
    out.push(ID_USER_PACKET_ENUM);
    out.extend_from_slice(&id.to_be_bytes());
    for i in 0..(len - 3) {
        out.push(((i + usize::from(id)) & 0xFF) as u8);
    }
    Bytes::from(out)
}

#[tokio::test]
async fn relay_captures_full_handshake_and_fragmented_pz_exchange_for_inspection() {
    let server = RakNetServer::bind(RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x1122_3344_5566_7788,
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 1024 * 1024,
        idle_timeout: Duration::from_secs(5),
    })
    .await
    .unwrap();
    let server_addr = server.local_addr();
    let (server_handle, mut server_events) = server.spawn();

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let capture_dir = std::env::temp_dir().join(format!(
        "barricade_proxy_test_{}_{}",
        std::process::id(),
        unique
    ));

    let (relay, relay_shutdown) = start_relay(RelayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        upstream: server_addr,
        aux_listen: None,
        aux_upstream: None,
        capture_dir: capture_dir.clone(),
        name: "loopback_42_23".to_owned(),
        live: true,
    })
    .await
    .unwrap();

    let relay_addr = relay.primary_listen_addr();
    let mut client = SimClient::new(relay_addr, 0xCAFE_BABE_0000_0001).await;

    // UnconnectedPing -> UnconnectedPong
    client
        .send_offline(OfflinePacket::UnconnectedPing(UnconnectedPing {
            time_ms: 1234,
            client_guid: client.client_guid,
            open_connections_only: false,
        }))
        .await;
    assert!(matches!(
        client.recv_decoded().await,
        DecodedDatagram::Offline(OfflinePacket::UnconnectedPong(_))
    ));

    // OpenConnectionRequest1 -> OpenConnectionReply1
    client
        .send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1200,
            },
        ))
        .await;
    assert!(matches!(
        client.recv_decoded().await,
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(_))
    ));

    // OpenConnectionRequest2 -> OpenConnectionReply2
    client
        .send_offline(OfflinePacket::OpenConnectionRequest2(
            OpenConnectionRequest2 {
                server_address: relay_addr,
                mtu_size: 1200,
                client_guid: client.client_guid,
            },
        ))
        .await;
    assert!(matches!(
        client.recv_decoded().await,
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(_))
    ));

    // ConnectionRequest -> ConnectionRequestAccepted
    client
        .send_reliable_ordered(
            ChannelId(0),
            ConnectedControlPacket::ConnectionRequest {
                client_guid: client.client_guid,
                request_time: 5000,
                use_security: false,
            }
            .encode()
            .unwrap(),
        )
        .await;
    let reply_time = match client.recv_next_frame().await.message {
        DecodedMessage::Control(ConnectedControlPacket::ConnectionRequestAccepted {
            reply_time,
            ..
        }) => reply_time,
        other => panic!("expected ConnectionRequestAccepted, got {other:?}"),
    };

    // NewIncomingConnection
    client
        .send_reliable_ordered(
            ChannelId(0),
            ConnectedControlPacket::NewIncomingConnection {
                server_address: relay_addr,
                internal_addresses: default_internal_addresses(),
                request_time: 5000,
                reply_time,
            }
            .encode()
            .unwrap(),
        )
        .await;

    let peer_id = match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected, got {other:?}"),
    };

    // Small C->S PZ packet (id=0x0001, len=32)
    let small_c2s = pz_packet(0x0001, 32);
    client
        .send_reliable_ordered(ChannelId(0), small_c2s.clone())
        .await;
    match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Payload { payload, .. } => assert_eq!(payload, small_c2s),
        other => panic!("expected small C->S payload, got {other:?}"),
    }

    // Small S->C PZ packet (id=0x0007, len=48)
    let small_s2c = pz_packet(0x0007, 48);
    server_handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(0),
            payload: small_s2c.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        client.recv_next_frame().await.message,
        DecodedMessage::Application(small_s2c)
    );

    // Fragmented C->S PZ packet (id=0x002B, len=4096)
    let big_c2s = pz_packet(0x002B, 4096);
    client
        .send_reliable_ordered(ChannelId(1), big_c2s.clone())
        .await;
    match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Payload { payload, .. } => assert_eq!(payload, big_c2s),
        other => panic!("expected fragmented C->S payload, got {other:?}"),
    }

    // Fragmented S->C PZ packet (id=0x0028, len=4096)
    let big_s2c = pz_packet(0x0028, 4096);
    server_handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(1),
            payload: big_s2c.clone(),
        })
        .await
        .unwrap();
    let recv_big = client.recv_next_frame().await;
    assert!(recv_big.was_split);
    assert_eq!(recv_big.message, DecodedMessage::Application(big_s2c));

    // ConnectedPing -> ConnectedPong
    client
        .send_unreliable(
            ConnectedControlPacket::ConnectedPing { ping_time: 88_888 }
                .encode()
                .unwrap(),
        )
        .await;
    assert!(matches!(
        client.recv_next_frame().await.message,
        DecodedMessage::Control(ConnectedControlPacket::ConnectedPong {
            ping_time: 88_888,
            ..
        })
    ));

    // Clean disconnect
    client
        .send_reliable_ordered(
            ChannelId(0),
            ConnectedControlPacket::DisconnectionNotification
                .encode()
                .unwrap(),
        )
        .await;
    match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Disconnected { peer, reason } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reason, DisconnectReason::ClientRequested);
        }
        other => panic!("expected ClientRequested disconnect, got {other:?}"),
    }

    // Give final ACK/record propagation a brief moment before stopping relay
    tokio::time::sleep(Duration::from_millis(50)).await;
    relay_shutdown.shutdown();
    let summary = relay.finish().await.unwrap();
    server_handle.shutdown();

    assert!(summary.c2s_datagrams > 0);
    assert!(summary.s2c_datagrams > 0);
    assert_eq!(summary.dropped_records, 0);

    // Inspect capture with full modes enabled
    let opts = InspectOptions {
        summary: true,
        timeline: true,
        raw_udp: true,
        report: false,
        check_m1: false,
        limit: Some(40),
        offset: 0,
        event: None,
        redact: false,
        packet_id: None,
        direction: DirectionFilter::Both,
        hex: true,
        full_hex: false,
        max_hex_bytes: 32,
    };
    let report = inspect_capture(&summary.capture_path, &opts).unwrap();

    assert_eq!(report.decode_errors, 0);
    assert_eq!(report.unknown_datagrams, 0);
    assert_eq!(report.split_packets_reassembled, 2);
    assert_eq!(report.split_in_flight, 0);

    for milestone in [
        "UnconnectedPing",
        "UnconnectedPong",
        "OpenConnectionRequest1",
        "OpenConnectionReply1",
        "OpenConnectionRequest2",
        "OpenConnectionReply2",
        "ConnectionRequest",
        "ConnectionRequestAccepted",
        "NewIncomingConnection",
        "ConnectedPing",
        "ConnectedPong",
        "DisconnectionNotification",
    ] {
        assert!(
            report.milestones.contains_key(milestone),
            "missing handshake/control milestone: {milestone}"
        );
    }

    assert_eq!(report.c2s_pz_packets.len(), 2);
    assert_eq!(report.c2s_pz_packets[&0x0001].count, 1);
    assert_eq!(report.c2s_pz_packets[&0x0001].min_len, 32);
    assert_eq!(report.c2s_pz_packets[&0x002B].count, 1);
    assert_eq!(report.c2s_pz_packets[&0x002B].max_len, 4096);

    assert_eq!(report.s2c_pz_packets.len(), 2);
    assert_eq!(report.s2c_pz_packets[&0x0007].count, 1);
    assert_eq!(report.s2c_pz_packets[&0x0007].min_len, 48);
    assert_eq!(report.s2c_pz_packets[&0x0028].count, 1);
    assert_eq!(report.s2c_pz_packets[&0x0028].max_len, 4096);

    let rendered = format_report(&report, &opts);
    assert!(rendered.contains("PZ id=0x0001 (1) len=32"));
    assert!(rendered.contains("hdr=[86 00 01]"));
    assert!(rendered.contains("PZ id=0x0028 (40) len=4096 split="));

    // Verify --packet-id filter narrows timeline strictly to matching PZ packet
    let filtered_opts = InspectOptions {
        summary: false,
        timeline: true,
        raw_udp: false,
        report: false,
        check_m1: false,
        limit: Some(40),
        offset: 0,
        event: None,
        redact: false,
        packet_id: Some(0x0028),
        direction: DirectionFilter::S2c,
        hex: false,
        full_hex: false,
        max_hex_bytes: 64,
    };
    let filtered = inspect_capture(&summary.capture_path, &filtered_opts).unwrap();
    assert_eq!(filtered.timeline.len(), 1);
    let target_event_index = filtered.timeline[0].event_index;
    assert!(target_event_index >= 1);
    assert!(matches!(
        filtered.timeline[0].kind,
        TimelineKind::PzPacket {
            packet_id: 0x0028,
            was_split: true,
            ..
        }
    ));

    // Verify --event <INDEX> + --full-hex dumps the entire 4096-byte reassembled packet
    let single_opts = InspectOptions {
        summary: false,
        timeline: false,
        raw_udp: false,
        report: false,
        check_m1: false,
        limit: None,
        offset: 0,
        event: Some(target_event_index),
        redact: false,
        packet_id: None,
        direction: DirectionFilter::Both,
        hex: false,
        full_hex: true,
        max_hex_bytes: 64,
    };
    let single = inspect_capture(&summary.capture_path, &single_opts).unwrap();
    assert_eq!(single.timeline.len(), 1);
    assert_eq!(single.timeline[0].event_index, target_event_index);
    let single_rendered = format_report(&single, &single_opts);
    assert!(single_rendered.contains(&format!("#{target_event_index} ")));
    assert!(single_rendered.contains("PZ id=0x0028 (40) len=4096 split="));
    assert!(single_rendered.contains("0ff0: "));
    assert!(!single_rendered.contains("more bytes omitted"));

    // Verify --offset + --limit paginates timeline deterministically
    let paged_opts = InspectOptions {
        summary: false,
        timeline: true,
        raw_udp: false,
        report: false,
        check_m1: false,
        limit: Some(2),
        offset: 1,
        event: None,
        redact: false,
        packet_id: None,
        direction: DirectionFilter::Both,
        hex: false,
        full_hex: false,
        max_hex_bytes: 64,
    };
    let paged = inspect_capture(&summary.capture_path, &paged_opts).unwrap();
    assert_eq!(paged.timeline.len(), 2);
    assert_eq!(paged.timeline[0].event_index, 2);
    assert_eq!(paged.timeline[1].event_index, 3);

    let _ = fs::remove_dir_all(&capture_dir);
}

#[tokio::test]
async fn relay_inspect_markdown_report_and_redaction_via_cli() {
    let server = RakNetServer::bind(RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x2233_4455_6677_8899,
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 1024 * 1024,
        idle_timeout: Duration::from_secs(5),
    })
    .await
    .unwrap();
    let server_addr = server.local_addr();
    let (server_handle, mut server_events) = server.spawn();

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let capture_dir = std::env::temp_dir().join(format!(
        "barricade_proxy_report_test_{}_{}",
        std::process::id(),
        unique
    ));

    let (relay, relay_shutdown) = start_relay(RelayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        upstream: server_addr,
        aux_listen: None,
        aux_upstream: None,
        capture_dir: capture_dir.clone(),
        name: "report_42_23".to_owned(),
        live: false,
    })
    .await
    .unwrap();

    let relay_addr = relay.primary_listen_addr();
    let mut client = SimClient::new(relay_addr, 0xDEAD_BEEF_0000_0042).await;

    // Send one unknown non-RakNet UDP datagram containing printable ASCII before handshake
    client.socket.send(b"\x5A\x01TestHost").await.unwrap();

    // Handshake: OpenConnectionRequest1/2 -> Reply1/2 -> ConnectionRequest -> Accepted -> NewIncoming
    client
        .send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1200,
            },
        ))
        .await;
    assert!(matches!(
        client.recv_decoded().await,
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(_))
    ));

    client
        .send_offline(OfflinePacket::OpenConnectionRequest2(
            OpenConnectionRequest2 {
                server_address: relay_addr,
                mtu_size: 1200,
                client_guid: client.client_guid,
            },
        ))
        .await;
    assert!(matches!(
        client.recv_decoded().await,
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(_))
    ));

    client
        .send_reliable_ordered(
            ChannelId(0),
            ConnectedControlPacket::ConnectionRequest {
                client_guid: client.client_guid,
                request_time: 1000,
                use_security: false,
            }
            .encode()
            .unwrap(),
        )
        .await;
    let reply_time = match client.recv_next_frame().await.message {
        DecodedMessage::Control(ConnectedControlPacket::ConnectionRequestAccepted {
            reply_time,
            ..
        }) => reply_time,
        other => panic!("expected ConnectionRequestAccepted, got {other:?}"),
    };

    client
        .send_reliable_ordered(
            ChannelId(0),
            ConnectedControlPacket::NewIncomingConnection {
                server_address: relay_addr,
                internal_addresses: default_internal_addresses(),
                request_time: 1000,
                reply_time,
            }
            .encode()
            .unwrap(),
        )
        .await;

    let peer_id = match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected, got {other:?}"),
    };

    // C->S PZ packet 0x0001 containing a sensitive ASCII username (>=4 chars) and short "OK" (<4)
    let mut login_payload = vec![ID_USER_PACKET_ENUM, 0x00, 0x01, 0x00, 0x0A];
    login_payload.extend_from_slice(b"SecretUser");
    login_payload.extend_from_slice(&[0x00, b'O', b'K', 0x00]);
    let login_bytes = Bytes::from(login_payload);
    client
        .send_reliable_ordered(ChannelId(0), login_bytes.clone())
        .await;
    match timeout(Duration::from_secs(3), server_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Payload { payload, .. } => assert_eq!(payload, login_bytes),
        other => panic!("expected C->S login payload, got {other:?}"),
    }

    // S->C PZ packet 0x002B
    let s2c_bytes = pz_packet(0x002B, 20);
    server_handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(0),
            payload: s2c_bytes.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        client.recv_next_frame().await.message,
        DecodedMessage::Application(s2c_bytes)
    );

    tokio::time::sleep(Duration::from_millis(50)).await;
    relay_shutdown.shutdown();
    let summary = relay.finish().await.unwrap();
    server_handle.shutdown();

    let bin = env!("CARGO_BIN_EXE_barricade-proxy");

    // 1) Invoke `barricade-proxy inspect <file> --report --limit 6`
    let raw_out = std::process::Command::new(bin)
        .args([
            "inspect",
            summary.capture_path.to_str().unwrap(),
            "--report",
            "--limit",
            "6",
        ])
        .output()
        .unwrap();
    assert!(
        raw_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&raw_out.stderr)
    );
    let md = String::from_utf8(raw_out.stdout).unwrap();
    assert!(md.contains("## 1. Capture Overview"));
    assert!(md.contains("42.23.0"));
    assert!(md.contains("## 2. RakNet Handshake Findings"));
    assert!(md.contains(&format!("`{DEFAULT_PROTOCOL_VERSION}`")));
    assert!(md.contains("`mtu=1200, use_security=false`"));
    assert!(md.contains("`mtu=1200, use_encryption=false`"));
    assert!(md.contains("address count:** `10`"));
    assert!(md.contains("Unknown / Non-RakNet UDP Packets:** `1`"));
    assert!(md.contains("## 3. Observed `0x86` Packet Table"));
    assert!(md.contains("| `C->S` | `0x0001` (1) |"));
    assert!(md.contains("| `S->C` | `0x002b` (43) |"));
    // Unredacted preview contains ASCII hex for "SecretUser" ("53 65 63 72")
    assert!(md.contains("86 00 01 00 0a 53 65 63 72"));
    assert!(md.contains("## 4. Initial Handshake & Login Sequence"));
    assert!(md.contains("Showing first 6 of "));
    assert!(!md.contains("\n7. "));

    // First-seen order: 0x0001 (C->S) appears before 0x002b (S->C) in the table
    let idx_login = md.find("| `C->S` | `0x0001` (1) |").unwrap();
    let idx_s2c = md.find("| `S->C` | `0x002b` (43) |").unwrap();
    assert!(idx_login < idx_s2c);

    // 2) Invoke `barricade-proxy inspect <file> --report --redact --limit 40`
    let red_out = std::process::Command::new(bin)
        .args([
            "inspect",
            summary.capture_path.to_str().unwrap(),
            "--report",
            "--redact",
            "--limit",
            "40",
        ])
        .output()
        .unwrap();
    assert!(
        red_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&red_out.stderr)
    );
    let md_redacted = String::from_utf8(red_out.stdout).unwrap();
    assert!(md_redacted.contains("Redaction:** enabled"));
    // "SecretUser" (10 chars) is masked as XX while 0x86 header and short "OK" (4f 4b) stay intact
    assert!(md_redacted.contains("86 00 01 00 0a XX XX XX XX XX XX XX XX XX XX 00 4f 4b 00"));
    assert!(!md_redacted.contains("53 65 63 72"));
    // Unknown UDP "TestHost" (8 chars) is also masked
    assert!(md_redacted.contains("5a 01 XX XX XX XX XX XX XX XX"));
    assert!(!md_redacted.contains("54 65 73 74"));

    // 3) Invoke CLI with --event and --full-hex on the login packet
    let login_line = md_redacted
        .lines()
        .find(|line| line.contains("0x0001") && line.contains("**PZ `0x86`**"))
        .expect("missing 0x0001 sequence entry in report");
    let login_event = login_line
        .split('.')
        .next()
        .expect("event number prefix")
        .trim();
    let event_out = std::process::Command::new(bin)
        .args([
            "inspect",
            summary.capture_path.to_str().unwrap(),
            "--event",
            login_event,
            "--full-hex",
        ])
        .output()
        .unwrap();
    assert!(
        event_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&event_out.stderr)
    );
    let event_text = String::from_utf8(event_out.stdout).unwrap();
    assert!(event_text.contains(&format!("#{login_event} ")));
    assert!(event_text.contains("PZ id=0x0001 (1) len=19"));
    assert!(event_text.contains("53 65 63 72 65 74 55 73 65 72"));
    assert!(!event_text.contains("more bytes omitted"));

    // 4) Invoke CLI with --check-m1 on this partial capture (has unknown UDP + partial login)
    let m1_out = std::process::Command::new(bin)
        .args([
            "inspect",
            summary.capture_path.to_str().unwrap(),
            "--check-m1",
        ])
        .output()
        .unwrap();
    assert!(
        m1_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&m1_out.stderr)
    );
    let m1_md = String::from_utf8(m1_out.stdout).unwrap();
    assert!(m1_md.contains("# Barricade Milestone 1 Capture Audit"));
    assert!(m1_md.contains("| `WARN` | Zero RakNet decode errors |"));
    assert!(m1_md.contains("| `WARN` | Handshake & 0x2c/0x2d RakVoice parity |"));
    assert!(m1_md.contains("| `MISSING` | Movement (0x000D) observed |"));
    assert!(!m1_md.contains("=== Capture Summary ==="));

    let _ = fs::remove_dir_all(&capture_dir);
}
