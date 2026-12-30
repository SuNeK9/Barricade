#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use knox_core::ChannelId;
use knox_protocol::{GamePacketFrame, PacketId};
use knox_raknet::ack::{AckRange, encode_ack};
use knox_raknet::datagram::{
    DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame, SplitHeader, U24, WireReliability,
};
use knox_raknet::wire::{
    ConnectedControlPacket as Control, DEFAULT_PROTOCOL_VERSION, OfflinePacket,
    OpenConnectionRequest1, OpenConnectionRequest2, default_internal_addresses,
};
use knox_raknet::{DecodedDatagram, DecodedMessage, PassiveRakNetDecoder};
use knox_server::config::ServerConfig;
use knox_server::engine::EngineSummary;
use knox_server::transport::build_raknet_config;
use knox_server::{BoundServer, ServerError};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const LOCAL: &str = "127.0.0.1:0";
const DEADLINE: Duration = Duration::from_secs(3);
const MTU: u16 = 1200;
const SMALL: PacketId = PacketId(0xfe01);
const LARGE: PacketId = PacketId(0xfe02);

struct TestServer {
    _dir: common::TestDir,
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<EngineSummary>,
}

impl TestServer {
    async fn start(mut config: ServerConfig) -> Self {
        let dir = common::TestDir::new();
        config.save_dir = dir.0.clone();
        config.bind_addr = LOCAL.parse().unwrap();
        let server = BoundServer::bind(config).await.unwrap();
        let addr = server.local_addr();
        assert_ne!(addr.port(), 0);
        let (shutdown, rx) = watch::channel(false);
        let task = tokio::spawn(server.run(rx));
        Self {
            _dir: dir,
            addr,
            shutdown,
            task,
        }
    }

    async fn connect(&self) -> Client {
        let socket = UdpSocket::bind(LOCAL).await.unwrap();
        socket.connect(self.addr).await.unwrap();
        Client::handshake(socket).await
    }

    async fn stop(self) -> EngineSummary {
        self.shutdown.send(true).unwrap();
        let summary = timeout(DEADLINE, self.task).await.unwrap().unwrap();
        assert_eq!(summary.unsent_commands, 0);
        assert!(summary.save_error.is_none());
        assert_eq!(summary.stats.malformed_packets, 0);
        summary
    }
}

struct Client {
    socket: UdpSocket,
    decoder: PassiveRakNetDecoder,
    sequence: U24,
    order: U24,
}

impl Client {
    async fn handshake(socket: UdpSocket) -> Self {
        let server_address = socket.peer_addr().unwrap();
        let client_address = socket.local_addr().unwrap();
        let client_guid = u64::from(client_address.port());
        let mut client = Self {
            socket,
            decoder: PassiveRakNetDecoder::default(),
            sequence: U24::ZERO,
            order: U24::ZERO,
        };
        let request = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            mtu_size: MTU,
        });
        let DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(first)) =
            client.offline(request).await
        else {
            panic!("expected OpenConnectionReply1");
        };
        assert_ne!(first.server_guid, 0);
        assert_eq!(first.mtu_size, MTU);

        let request = OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
            server_address,
            mtu_size: first.mtu_size,
            client_guid,
        });
        let DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(second)) =
            client.offline(request).await
        else {
            panic!("expected OpenConnectionReply2");
        };
        assert_eq!(second.server_guid, first.server_guid);
        assert_eq!(second.client_address, client_address);
        assert_eq!(second.mtu_size, MTU);

        client
            .send_control(Control::ConnectionRequest {
                client_guid,
                request_time: 123,
                use_security: false,
            })
            .await;
        let Control::ConnectionRequestAccepted {
            request_time: 123,
            reply_time,
            ..
        } = client.recv_control().await
        else {
            panic!("expected ConnectionRequestAccepted");
        };
        client
            .send_control(Control::NewIncomingConnection {
                server_address,
                internal_addresses: default_internal_addresses(),
                request_time: 123,
                reply_time,
            })
            .await;
        client.wait_ack().await;
        client
    }

    async fn offline(&mut self, packet: OfflinePacket) -> DecodedDatagram {
        self.socket.send(&packet.encode().unwrap()).await.unwrap();
        self.recv().await
    }

    async fn recv(&mut self) -> DecodedDatagram {
        let mut buf = [0; 1500];
        let n = timeout(DEADLINE, self.socket.recv(&mut buf))
            .await
            .unwrap()
            .unwrap();
        self.decoder.decode(&buf[..n]).unwrap()
    }

    async fn wait_ack(&mut self) {
        let last = self.sequence.wrapping_sub(1);
        loop {
            let DecodedDatagram::Ack { ranges, .. } = self.recv().await else {
                panic!("expected ACK for datagram {last}");
            };
            if ranges.iter().any(|r| r.contains(last)) {
                return;
            }
        }
    }

    async fn recv_control(&mut self) -> Control {
        loop {
            match self.recv().await {
                DecodedDatagram::Ack { .. } => continue,
                DecodedDatagram::Data {
                    sequence, frames, ..
                } => {
                    let ack = encode_ack(&[AckRange::single(sequence)]).unwrap();
                    self.socket.send(&ack).await.unwrap();
                    let DecodedMessage::Control(packet) =
                        frames.into_iter().next().unwrap().message
                    else {
                        panic!("expected control packet");
                    };
                    return packet;
                }
                other => panic!("unexpected datagram: {other:?}"),
            }
        }
    }

    async fn datagram(&mut self, frames: Vec<EncapsulatedFrame>) {
        let data = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.sequence,
            frames,
        }
        .encode()
        .unwrap();
        assert!(data.len() <= usize::from(MTU));
        self.socket.send(&data).await.unwrap();
        self.sequence = self.sequence.next();
    }

    async fn send(&mut self, payload: &[u8]) {
        let chunks = payload.chunks(1000);
        let count = chunks.len() as u32;
        for (index, chunk) in chunks.enumerate() {
            self.datagram(vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(self.sequence),
                sequencing_index: None,
                ordering_index: Some(self.order),
                ordering_channel: Some(ChannelId(0)),
                split: (count > 1).then_some(SplitHeader {
                    count,
                    id: self.order.value() as u16,
                    index: index as u32,
                }),
                payload: chunk.to_vec().into(),
            }])
            .await;
        }
        self.order = self.order.next();
    }

    async fn send_control(&mut self, packet: Control) {
        self.send(&packet.encode().unwrap()).await;
    }

    async fn ping(&mut self) {
        self.send_control(Control::ConnectedPing { ping_time: 456 })
            .await;
        assert!(matches!(
            self.recv_control().await,
            Control::ConnectedPong { ping_time: 456, .. }
        ));
    }

    async fn expect_disconnect(&mut self) {
        assert_eq!(
            self.recv_control().await,
            Control::DisconnectionNotification
        );
    }
}

fn game(id: PacketId, len: usize) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: vec![0x42; len].into(),
    }
}

#[test]
fn transport_limits_leave_headroom_and_saturate() {
    let mut config = ServerConfig {
        max_players: 2,
        max_packets_per_sec: 5,
        ..ServerConfig::default()
    };
    let transport = build_raknet_config(&config);
    assert_eq!(transport.max_connections, 6);
    assert_eq!(transport.max_packets_per_sec_per_peer, 10);
    config.max_packets_per_sec = u32::MAX;
    assert_eq!(
        build_raknet_config(&config).max_packets_per_sec_per_peer,
        u32::MAX
    );
}

#[tokio::test]
async fn bind_reports_invalid_config_and_occupied_socket() {
    let dir = common::TestDir::new();
    let socket = UdpSocket::bind(LOCAL).await.unwrap();
    let bind_addr = socket.local_addr().unwrap();
    let invalid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        max_players: 0,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(invalid).await,
        Err(ServerError::Config(_))
    ));
    let valid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(valid).await,
        Err(ServerError::Transport(_))
    ));
}

#[tokio::test]
async fn two_udp_clients_handshake_exchange_and_reconnect() {
    let server = TestServer::start(ServerConfig {
        max_players: 4,
        tick_rate_hz: 100,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    for client in [&mut a, &mut b] {
        client.send(&game(SMALL, 8).encode()).await;
        client.send(&game(LARGE, 3000).encode()).await;
        client.wait_ack().await;
    }
    for client in [&mut a, &mut b] {
        client
            .send_control(Control::DisconnectionNotification)
            .await;
        client.wait_ack().await;
    }
    let mut reconnected = Client::handshake(a.socket).await;
    reconnected.ping().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let summary = server.stop().await;
    reconnected.expect_disconnect().await;
    assert_eq!(summary.stats.admitted_peers, 3);
    assert_eq!(summary.stats.rejected_peers, 0);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    assert_eq!(
        summary.stats.unknown_packet_ids,
        [(SMALL, 2), (LARGE, 2)].into()
    );
    assert!(summary.stats.ticks_executed > 0);
    assert_eq!(summary.final_tick.0, summary.stats.ticks_executed);
}

#[tokio::test]
async fn udp_max_players_rejects_third_client() {
    let server = TestServer::start(ServerConfig {
        max_players: 2,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    let mut excess = server.connect().await;
    excess.expect_disconnect().await;
    a.ping().await;
    b.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 2);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    a.expect_disconnect().await;
    b.expect_disconnect().await;
}

#[tokio::test]
async fn udp_rate_limited_flooder_disconnected_healthy_peer_survives() {
    let server = TestServer::start(ServerConfig {
        max_packets_per_sec: 5,
        rate_limit_burst: 3,
        rate_limit_disconnect_strikes: 3,
        ..ServerConfig::default()
    })
    .await;
    let mut healthy = server.connect().await;
    let mut flooder = server.connect().await;
    // Batch frames so the engine hits its strike limit below the UDP datagram cap.
    let flood_id = PacketId(0xfe03);
    let frame = EncapsulatedFrame {
        reliability: WireReliability::Unreliable,
        reliable_index: None,
        sequencing_index: None,
        ordering_index: None,
        ordering_channel: None,
        split: None,
        payload: game(flood_id, 8).encode(),
    };
    flooder.datagram(vec![frame; 12]).await;
    flooder.expect_disconnect().await;
    healthy.send(&game(SMALL, 8).encode()).await;
    healthy.wait_ack().await;
    healthy.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 3);
    assert_eq!(summary.stats.unknown_packet_ids[&flood_id], 3);
    assert_eq!(summary.stats.unknown_packet_ids[&SMALL], 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    healthy.expect_disconnect().await;
}

#[tokio::test]
async fn udp_graceful_shutdown_disconnects_active_clients() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    client.expect_disconnect().await;
}
