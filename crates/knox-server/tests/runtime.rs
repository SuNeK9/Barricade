#![cfg(test)]

use std::net::SocketAddr;
use std::time::Duration;

use knox_core::{ChannelId, OnlineId, PeerId, Reliability};
use knox_protocol::{AuthPolicy, DirectionPolicy, PacketDescriptor, PacketId};
use knox_raknet::{DisconnectReason, PeerEvent};
use knox_server::config::ServerConfig;
use knox_server::engine::{EngineSummary, ServerCommand, ServerEngine};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

const FRAME: &[u8] = &[0x86, 0xfe, 0xdc, 42];
const TEST_ID: PacketId = PacketId(0xfedc);
const DEADLINE: Duration = Duration::from_secs(3);

fn connect(peer: u64) -> PeerEvent {
    PeerEvent::Connected {
        peer: PeerId(peer),
        addr: SocketAddr::from(([127, 0, 0, 1], 1234)),
        client_guid: peer,
        mtu: 1400,
    }
}

fn payload(peer: u64, bytes: &'static [u8]) -> PeerEvent {
    PeerEvent::Payload {
        peer: PeerId(peer),
        reliability: Reliability::ReliableOrdered,
        channel: ChannelId(0),
        payload: bytes.into(),
    }
}

fn disconnect(peer: u64) -> PeerEvent {
    PeerEvent::Disconnected {
        peer: PeerId(peer),
        reason: DisconnectReason::ClientRequested,
    }
}

fn engine_with_packet(config: ServerConfig, cost: u32) -> ServerEngine {
    let mut engine = ServerEngine::new(config).unwrap();
    let mut desc = PacketDescriptor::new(
        TEST_ID,
        "synthetic",
        DirectionPolicy::ClientToServerOnly,
        AuthPolicy::PreAuthAllowed,
        1,
    );
    desc.rate_cost = cost;
    engine.registry_mut().register(desc).unwrap();
    engine
}

async fn replay(
    engine: ServerEngine,
    events: Vec<PeerEvent>,
) -> (EngineSummary, mpsc::Receiver<ServerCommand>) {
    let (tx_events, rx_events) = mpsc::channel(events.len());
    let (tx_commands, rx_commands) = mpsc::channel(events.len());
    let (_shutdown, shutdown) = watch::channel(false);
    for event in events {
        tx_events.send(event).await.unwrap();
    }
    drop(tx_events);
    let summary = timeout(DEADLINE, engine.run(rx_events, tx_commands, shutdown))
        .await
        .unwrap();
    assert_eq!(summary.unsent_commands, 0);
    (summary, rx_commands)
}

async fn assert_disconnect(
    rx: &mut mpsc::Receiver<ServerCommand>,
    id: u64,
    expected: DisconnectReason,
) {
    let command = timeout(DEADLINE, rx.recv()).await.unwrap();
    assert!(
        matches!(command, Some(ServerCommand::Disconnect { peer, reason }) if peer == PeerId(id) && reason == expected),
        "{command:?}"
    );
}

#[tokio::test]
async fn two_peers_exchange_frames_and_reuse_both_ids() {
    let config = ServerConfig {
        max_players: 2,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    };
    let (summary, _) = replay(
        engine_with_packet(config, 1),
        vec![
            connect(1),
            connect(2),
            payload(1, FRAME),
            payload(2, FRAME),
            disconnect(1),
            disconnect(2),
            payload(1, FRAME),
            connect(1),
            connect(2),
        ],
    )
    .await;
    assert_eq!(summary.stats.admitted_peers, 4);
    assert_eq!(summary.stats.rejected_peers, 0);
    assert_eq!(summary.stats.accepted_packets, 2);
    assert_eq!(summary.stats.malformed_packets, 0);
    assert_eq!(summary.peers_at_shutdown[&PeerId(1)], OnlineId(1));
    assert_eq!(summary.peers_at_shutdown[&PeerId(2)], OnlineId(0));
}

#[tokio::test]
async fn third_peer_is_kicked_and_never_owns_a_slot() {
    let config = ServerConfig {
        max_players: 2,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        ServerEngine::new(config).unwrap(),
        vec![
            connect(1),
            connect(2),
            connect(3),
            payload(3, FRAME),
            disconnect(1),
            disconnect(2),
        ],
    )
    .await;
    assert_disconnect(&mut commands, 3, DisconnectReason::Kicked).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.admitted_peers, 2);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert!(summary.stats.unknown_packet_ids.is_empty());
    assert!(summary.peers_at_shutdown.is_empty());
}

#[tokio::test]
async fn rate_limited_peer_cannot_starve_a_healthy_peer() {
    let config = ServerConfig {
        max_packets_per_sec: 1,
        rate_limit_burst: 1,
        rate_limit_disconnect_strikes: 2,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        engine_with_packet(config, 1),
        vec![
            connect(1),
            connect(2),
            payload(2, &[]),
            payload(2, &[0]),
            payload(2, &[0]),
            payload(2, FRAME),
            payload(1, FRAME),
            disconnect(2),
        ],
    )
    .await;
    assert_disconnect(&mut commands, 2, DisconnectReason::RateLimited).await;
    assert_eq!(summary.stats.rate_limited_drops, 2);
    assert_eq!(summary.stats.malformed_packets, 1);
    assert_eq!(summary.stats.accepted_packets, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    assert_eq!(summary.peers_at_shutdown[&PeerId(1)], OnlineId(0));
    assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
    assert!(commands.recv().await.is_none());
}

#[tokio::test]
async fn packet_cost_is_charged_before_acceptance() {
    let config = ServerConfig {
        rate_limit_burst: 2,
        rate_limit_disconnect_strikes: 1,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        engine_with_packet(config, 3),
        vec![connect(1), payload(1, FRAME)],
    )
    .await;
    assert_disconnect(&mut commands, 1, DisconnectReason::RateLimited).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.accepted_packets, 0);
    assert_eq!(summary.stats.rate_limited_drops, 1);
}

#[tokio::test]
async fn unknown_packets_are_counted_in_both_modes_and_never_dispatched() {
    for strict_unknown_packets in [false, true] {
        let config = ServerConfig {
            strict_unknown_packets,
            ..ServerConfig::default()
        };
        let (summary, mut commands) = replay(
            ServerEngine::new(config).unwrap(),
            vec![
                connect(1),
                payload(1, FRAME),
                payload(1, FRAME),
                payload(1, FRAME),
                disconnect(1),
            ],
        )
        .await;
        assert_eq!(summary.stats.unknown_packet_ids[&TEST_ID], 3);
        assert_eq!(summary.stats.accepted_packets, 0);
        assert_eq!(
            summary.stats.malformed_packets,
            if strict_unknown_packets { 3 } else { 0 }
        );
        if strict_unknown_packets {
            assert_disconnect(&mut commands, 1, DisconnectReason::ProtocolViolation).await;
        }
        assert!(commands.recv().await.is_none());
    }
}

#[tokio::test]
async fn invalid_channel_bad_frame_and_oversize_payload_trigger_one_disconnect() {
    let mut bad_channel = payload(1, FRAME);
    if let PeerEvent::Payload { channel, .. } = &mut bad_channel {
        *channel = ChannelId(32);
    }
    let (summary, mut commands) = replay(
        engine_with_packet(ServerConfig::default(), 1),
        vec![
            connect(1),
            bad_channel,
            payload(1, &[0x86]),
            payload(1, &[0x86, 0xfe, 0xdc, 1, 2]),
            payload(1, FRAME),
        ],
    )
    .await;
    assert_disconnect(&mut commands, 1, DisconnectReason::ProtocolViolation).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.malformed_packets, 3);
    assert_eq!(summary.stats.accepted_packets, 0);
}

#[tokio::test]
async fn watch_shutdown_drains_sessions_and_reports_ticks() {
    let config = ServerConfig {
        max_players: 1,
        tick_rate_hz: 120,
        ..ServerConfig::default()
    };
    let engine = ServerEngine::new(config).unwrap();
    let (events, rx) = mpsc::channel(4);
    let (tx, mut commands) = mpsc::channel(1);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    events.send(connect(1)).await.unwrap();
    events.send(payload(1, FRAME)).await.unwrap();
    events.send(connect(2)).await.unwrap();
    assert_disconnect(&mut commands, 2, DisconnectReason::Kicked).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    shutdown.send(true).unwrap();
    assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert!(summary.stats.ticks_executed > 0);
    assert_eq!(summary.stats.ticks_executed, summary.final_tick.0);
    assert_eq!(summary.stats.admitted_peers, 1);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert_eq!(summary.stats.unknown_packet_ids[&TEST_ID], 1);
    assert_eq!(summary.unsent_commands, 0);
    assert!(events.is_closed());
}

#[tokio::test]
async fn full_command_queue_does_not_block_shutdown() {
    let config = ServerConfig {
        max_players: 1,
        ..ServerConfig::default()
    };
    let engine = ServerEngine::new(config).unwrap();
    let (events, rx) = mpsc::channel(1);
    let (tx, mut commands) = mpsc::channel(1);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    for peer in 1..=4 {
        timeout(DEADLINE, events.send(connect(peer)))
            .await
            .unwrap()
            .unwrap();
    }
    shutdown.send(true).unwrap();
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert_disconnect(&mut commands, 2, DisconnectReason::Kicked).await;
    assert_eq!(summary.stats.rejected_peers, 2);
    assert_eq!(summary.unsent_commands, 2);
}
