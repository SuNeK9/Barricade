#![cfg(test)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use knox_core::{ChannelId, ChunkCoord, OnlineId, SquareCoord};
use knox_formats::{
    ExtractedContainer, ExtractedDoor, ExtractedRoom, ItemCatalog, LootEntry, LootTables,
    ProceduralTable, RoomContainerLoot,
};
use knox_protocol::packets::*;
use knox_protocol::{
    GamePacketFrame, PacketId, PacketReader, PacketWriter, WireEnvelope, packet_id,
};
use knox_raknet::ack::{AckRange, encode_ack};
use knox_raknet::datagram::{
    DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame, SplitHeader, U24, WireReliability,
};
use knox_raknet::wire::{
    ConnectedControlPacket as Control, DEFAULT_PROTOCOL_VERSION, OfflinePacket,
    OpenConnectionRequest1, OpenConnectionRequest2, default_internal_addresses,
};
use knox_raknet::{DecodedDatagram, DecodedMessage, PassiveRakNetDecoder};
use knox_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use knox_server::config::ServerConfig;
use knox_server::engine::EngineSummary;
use knox_server::item_factory::ItemFactory;
use knox_server::storage::WorldStore;
use knox_server::transport::build_raknet_config;
use knox_server::world::{
    ContainerKey, DoorKey, ItemId, WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA, WorldState,
};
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
const SPAWN: SquareCoord = SquareCoord {
    x: 10695,
    y: 9383,
    z: 0,
};

struct TestServer {
    dir: common::TestDir,
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<EngineSummary>,
}

impl TestServer {
    async fn start(config: ServerConfig) -> Self {
        Self::start_in(config, common::TestDir::new()).await
    }

    async fn start_in(mut config: ServerConfig, dir: common::TestDir) -> Self {
        config.save_dir = dir.0.clone();
        config.bind_addr = LOCAL.parse().unwrap();
        let server = BoundServer::bind(config).await.unwrap();
        Self::launch(server, dir)
    }

    fn launch(server: BoundServer, dir: common::TestDir) -> Self {
        let addr = server.local_addr();
        assert_ne!(addr.port(), 0);
        let (shutdown, rx) = watch::channel(false);
        let task = tokio::spawn(server.run(rx));
        Self {
            dir,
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
        self.shutdown_and_save().await.0
    }

    async fn shutdown_and_save(self) -> (EngineSummary, common::TestDir) {
        self.shutdown.send(true).unwrap();
        let summary = timeout(DEADLINE, self.task).await.unwrap().unwrap();
        assert_eq!(summary.unsent_commands, 0);
        assert!(summary.save_error.is_none());
        assert_eq!(summary.stats.malformed_packets, 0);
        (summary, self.dir)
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

    async fn receive_app(&mut self) -> WireEnvelope {
        loop {
            match self.recv().await {
                DecodedDatagram::Ack { .. } => continue,
                DecodedDatagram::Data {
                    sequence, frames, ..
                } => {
                    self.socket
                        .send(&encode_ack(&[AckRange::single(sequence)]).unwrap())
                        .await
                        .unwrap();
                    let Some(frame) = frames.first() else {
                        continue;
                    };
                    assert_eq!(frames.len(), 1);
                    let DecodedMessage::Application(bytes) = &frame.message else {
                        panic!("expected app frame")
                    };
                    let envelope = WireEnvelope::decode(bytes.clone()).unwrap();
                    match &envelope {
                        WireEnvelope::Game(GamePacketFrame {
                            id: PacketId(40 | 43 | 100 | 105 | 106 | 108 | 117 | 218 | 271 | 294),
                            ..
                        }) => assert_eq!(frame.reliability, WireReliability::Reliable),
                        _ => {
                            assert_eq!(frame.reliability, WireReliability::ReliableOrdered);
                            assert_eq!(frame.ordering_channel, Some(ChannelId(0)));
                        }
                    }
                    return envelope;
                }
                other => panic!("unexpected datagram: {other:?}"),
            }
        }
    }

    async fn game_reply(&mut self, id: PacketId) -> GamePacketFrame {
        let WireEnvelope::Game(frame) = self.receive_app().await else {
            panic!("expected game packet")
        };
        assert_eq!(frame.id, id);
        frame
    }

    async fn begin_login(&mut self, username: &str, pipelined: bool) {
        self.send(&[44, 0, 0, 0, 0]).await;
        let login = LoginRequest {
            username: username.into(),
            password: "x".repeat(60),
            client_version: "42.23.0".into(),
            auth_type: 1,
        }
        .encode()
        .unwrap()
        .encode();
        if pipelined {
            self.send(&login).await;
        }
        assert_eq!(
            self.receive_app().await,
            ZNetServerConfig::default().encode().unwrap()
        );
        if !pipelined {
            self.send(&login).await;
        }
    }

    async fn receive_resource(&mut self, section: DataSection) -> Vec<u8> {
        let mut parts = Vec::new();
        let mut received = 0;
        loop {
            let frame = self.game_reply(packet_id::REQUEST_DATA).await;
            let part = WorldDataChunk::decode(&frame.payload).unwrap();
            assert_eq!(part.section, section);
            received += part.data.len();
            let total = part.total_size;
            parts.push(part);
            if received >= total {
                break;
            }
        }
        WorldDataChunk::reassemble(&parts).unwrap().to_vec()
    }

    async fn phase_one(&mut self, username: &str, pipelined: bool) {
        self.begin_login(username, pipelined).await;
        for expected in ServerBootstrapChunk::vanilla() {
            let reply = self.game_reply(packet_id::SPAWN_REGION).await;
            assert_eq!(
                ServerBootstrapChunk::decode(&reply.payload).unwrap(),
                expected
            );
        }
        let details = self.receive_resource(DataSection::ConnectionDetails).await;
        assert!(details.len() > 1024 && details.ends_with(b"DICTIONARY_PACKET_END"));
        self.send(&[134, 0, 43, 3, 0]).await;
        let clock = self.game_reply(packet_id::SYNC_CLOCK).await;
        assert_eq!(
            GameTimePacket::decode(&clock.payload).unwrap().time_of_day,
            9.0
        );
        self.send(&[134, 0, 4, 0]).await;
        assert_eq!(
            &self
                .game_reply(packet_id::LOAD_PLAYER_PROFILE)
                .await
                .payload[..],
            &[0, 0]
        );
        self.send(&[134, 0, 2]).await;
        assert_eq!(
            &self
                .game_reply(packet_id::LOGIN_QUEUE_REQUEST)
                .await
                .payload[..],
            &[1]
        );
        for id in 1..=5 {
            if id == 5 {
                self.send(&[134, 0, 194]).await;
                self.game_reply(PacketId(193)).await;
                self.game_reply(PacketId(144)).await;
                self.send(&[134, 1, 38]).await;
                let radio = self.game_reply(packet_id::RADIO_SERVER_DATA).await;
                assert_eq!(
                    RadioServerData::decode(&radio.payload).unwrap(),
                    RadioServerData::Reply(vec![])
                );
                self.send(&[134, 0, 218]).await;
                let fishing = self.game_reply(packet_id::FISHING_DATA).await;
                assert!(matches!(
                    FishingData::decode(&fishing.payload),
                    Ok(FishingData::Reply(_))
                ));
            }
            self.send(&[134, 0, 43, 1, id]).await;
            let data = self.receive_resource(id.try_into().unwrap()).await;
            match id {
                1 => {
                    assert_eq!(data.len(), 4010);
                    assert_eq!(&data[..4], b"PSTZ");
                }
                2 => assert_eq!(data, [0; 2]),
                3 => assert_eq!(data, [0; 4]),
                4 => assert_eq!(data, [0; 5]),
                5 => {
                    assert_eq!(data.len(), 3921);
                    assert_eq!(&data[..4], &4016016i32.to_be_bytes());
                    assert_eq!(&data[4..8], &3913i32.to_be_bytes());
                }
                _ => unreachable!(),
            }
        }
    }

    async fn finish_loading(&mut self) {
        self.send(&[134, 0, 3, 0, 0, 0, 0, 0, 0, 39, 94]).await;
        assert_eq!(
            &self.game_reply(packet_id::LOGIN_QUEUE_DONE).await.payload[..],
            &[0; 8]
        );
        let request = SyncClockPacket {
            client_ns: 12345,
            server_ns: 0,
        };
        self.send(&request.encode().unwrap().encode()).await;
        let clock = self.game_reply(packet_id::TIME_SYNC).await;
        let reply = SyncClockPacket::decode(&clock.payload).unwrap();
        assert_eq!(reply.client_ns, request.client_ns);
        assert!(reply.server_ns > 0);
    }

    async fn stream_chunks(&mut self, count: i32) {
        self.request_chunks(0, count).await;
        self.receive_chunks(count).await;
    }

    async fn request_chunks(&mut self, start: i32, count: i32) {
        let center = SPAWN.chunk_coord();
        let radius = if count == 1 { 0 } else { 6 };
        let mut batch = PacketWriter::new();
        batch.write_bytes(&[134, 0, 41]);
        batch.write_i32_be(count);
        for i in 0..count {
            batch.write_i32_be(start + i);
            batch.write_i32_be(center.x - radius + i % 13);
            batch.write_i32_be(center.y - radius + i / 13);
            batch.write_i64_be(0);
        }
        self.send(batch.as_slice()).await;
    }

    async fn receive_chunks(&mut self, count: i32) {
        let mut parts = std::collections::BTreeSet::new();
        let mut complete = 0;
        while complete < count {
            let frame = self.game_reply(packet_id::SENT_CHUNK).await;
            let mut r = frame.reader();
            let serial = r.read_i32_be().unwrap();
            let total = r.read_i32_be().unwrap();
            let part = r.read_i32_be().unwrap();
            let size = r.read_i32_be().unwrap();
            let offset = r.read_i32_be().unwrap();
            let len = r.read_i32_be().unwrap();
            assert!((0..count).contains(&serial) && (0..total).contains(&part));
            assert_eq!(offset, part * 1000);
            assert_eq!(len, (size - offset).min(1000));
            assert_eq!(r.remaining(), len as usize);
            if part == 0 {
                assert_eq!(r.read_u8().unwrap(), 0x78);
            }
            if parts.insert((serial, part))
                && parts.range((serial, 0)..=(serial, total)).count() == total as usize
            {
                complete += 1;
            }
        }
    }

    async fn enter_world(&mut self, name: &str, x: f32, chunks: i32) -> i16 {
        self.phase_one(name, true).await;
        self.stream_chunks(chunks).await;
        let mut create = PacketWriter::new();
        create.write_bytes(&[134, 0, 5, 0]);
        create.write_pz_string_i16("Muldraugh, KY").unwrap();
        create.write_i32_be(1);
        for field in [name, "Test", "Kate"] {
            create.write_pz_string_i16(field).unwrap();
        }
        create.write_i32_be(1);
        create.write_pz_string_i16("base:unemployed").unwrap();
        create.write_i32_be(0);
        create.write_i32_be(0);
        create.write_pz_string_i16("VoiceFemale").unwrap();
        create.write_f32_be(0.0);
        create.write_i32_be(0);
        create.write_i16_be(2);
        for (slot, item, texture) in [
            ("base:belt", "Belt2", "Item_Belt"),
            ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
        ] {
            for field in [slot, item, texture] {
                create.write_pz_string_i16(field).unwrap();
            }
            for _ in 0..4 {
                create.write_f32_be(1.0);
            }
            create.write_i32_be(0);
            create.write_i32_be(-1);
            for _ in 0..4 {
                create.write_f32_be(1.0);
            }
        }
        create.write_bytes(&[0; 11]); // Minimal HumanVisual
        create.write_i16_be(0);
        self.send(create.as_slice()).await;
        let spawn = self.game_reply(packet_id::CREATE_PLAYER).await;
        assert_eq!(&spawn.payload[11..15], &x.to_be_bytes());
        assert_eq!(&spawn.payload[15..19], &9383.5f32.to_be_bytes());
        for (slot, index) in [("base:belt", 0i16), ("base:pants", 1)] {
            let reference = [slot.as_bytes(), &index.to_be_bytes()].concat();
            assert!(
                spawn
                    .payload
                    .windows(reference.len())
                    .any(|w| w == reference)
            );
        }
        for (id, len) in [
            (packet_id::SERVER_MAP, 26),
            (packet_id::META_DATA, 19),
            (packet_id::CLIMATE_MANAGER, 152),
        ] {
            assert_eq!(self.game_reply(id).await.payload.len() + 3, len);
        }
        self.finish_loading().await;
        // Reliable bootstrap requests can overtake ReliableOrdered PlayerConnect.
        self.request_items(ContainerId::ObjectContainer {
            square: SPAWN,
            object_index: 3,
            container_index: 1,
        })
        .await;
        self.send(&[134, 0, 187]).await;
        self.send(&[134, 0, 209, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .await;
        self.game_reply(packet_id::SCOREBOARD_UPDATE).await;
        self.send(&[134, 0, 6, 0, 13]).await;
        self.game_reply(PacketId(269)).await;
        for kind in [0i32, 2, 6, 3, 8] {
            let join = self.game_reply(PacketId(270)).await;
            assert_eq!(&join.payload[..4], &kind.to_be_bytes());
            assert_eq!(&self.game_reply(PacketId(275)).await.payload[..], &[0, 0]);
        }
        assert!(self.game_reply(PacketId(277)).await.payload.is_empty());
        let local = self.game_reply(packet_id::CONNECTED_PLAYER).await;
        assert_eq!(&local.payload[..3], &[255, 255, 0]);
        let id = i16::from_be_bytes(local.payload[3..5].try_into().unwrap());
        let role = self.game_reply(packet_id::PLAYER_ROLE).await;
        assert_eq!(role.payload.len(), 54);
        assert_eq!(&role.payload[..2], &id.to_be_bytes());
        self.game_reply(packet_id::CLIMATE_MANAGER).await;
        id
    }

    async fn expect_remote(&mut self, name: &str, id: i16) {
        let other = self.game_reply(packet_id::CONNECTED_PLAYER).await;
        let presence = ConnectedPlayerPacket::decode(&other.payload).unwrap();
        assert_eq!(presence.online_id.0, id);
        assert_eq!(presence.username, name);
        let ConnectedPlayerKind::Remote(appearance) = presence.kind else {
            panic!("expected remote")
        };
        assert_eq!(appearance.items.len(), 2);
        assert_eq!(appearance.items[0].clothing_item, "Belt");
    }

    async fn items(&mut self, container: ContainerId) -> Vec<InventoryItem> {
        let frame = self
            .game_reply(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
        let add = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(add.container, Some(container));
        add.items
    }

    async fn request_items(&mut self, container: ContainerId) {
        let request = RequestItemsForContainerPacket {
            player_id: 0,
            container,
        };
        self.send(&request.encode().unwrap().encode()).await;
    }

    async fn expect_open_door(&mut self, square: SquareCoord, index: i16) {
        let frame = self.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        let door = SyncIsoObjectPacket::decode(&frame.payload).unwrap();
        assert_eq!((door.square, door.object_index), (square, index));
        assert!(door.is_open && !door.locked);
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

    async fn expect_server_quit_and_disconnect(&mut self) {
        let quit = self.game_reply(packet_id::SERVER_QUIT).await;
        assert_eq!(quit.encode().as_ref(), &[0x86, 0x00, 0x6c]);
        assert_eq!(
            ServerQuitPacket::decode(&quit.payload).unwrap(),
            ServerQuitPacket
        );
        self.expect_disconnect().await;
    }
}

fn game(id: PacketId, len: usize) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: vec![0x42; len].into(),
    }
}

#[tokio::test]
async fn late_chunk_acks_do_not_lose_frames_when_raknet_window_fills() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.phase_one("stream", true).await;
    client.request_chunks(0, 169).await;
    client.request_chunks(169, 169).await;
    // Two batches require 676 reliable frames; the RakNet TX window holds 512.
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.receive_chunks(338).await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
}

#[tokio::test]
async fn stock_phase_one_over_udp_initializes_regions() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.phase_one("dev1", false).await;
    let summary = server.stop().await;
    assert!(summary.stats.unknown_packet_ids.is_empty());
    assert_eq!(summary.stats.accepted_packets, 13);
    client.expect_disconnect().await;
}

#[tokio::test]
async fn concurrent_logins_reject_only_the_duplicate_username() {
    let server = TestServer::start(ServerConfig::default()).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    tokio::join!(alice.phase_one("alice", true), bob.phase_one("bob", true));
    let mut duplicate = server.connect().await;
    duplicate.begin_login("alice", true).await;
    duplicate.expect_disconnect().await;
    alice.ping().await;
    bob.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    assert_eq!(summary.stats.rejected_peers, 1);
}

const DOOR: DoorKey = DoorKey {
    square: SquareCoord {
        x: 10696,
        y: 9383,
        z: 0,
    },
    north: true,
};

fn door_request(y: i32, character: i16) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 122, 7, 1, 0, 0]);
    w.write_pz_string_i16("ISOpenCloseDoor").unwrap();
    w.write_pz_string_i16("").unwrap();
    w.write_i32_be(2);
    w.write_u8(1);
    w.write_pz_string_i16("character").unwrap();
    w.write_u8(8);
    w.write_i16_be(character);
    w.write_bytes(&[0, 1]);
    w.write_pz_string_i16("item").unwrap();
    w.write_bytes(&[7, 1, 0, 1]);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(y);
    w.write_i8(0);
    w.finish().to_vec()
}

fn pickup(id: i16, item: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 120, 9, 1, 0, 0, 0, 0, 0, 1]);
    w.write_i32_be(item);
    w.write_u8(4);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(DOOR.square.y);
    w.write_bytes(&[0, 0, 1, 0, 0, 7]);
    w.write_i16_be(id);
    w.write_u8(0);
    w.finish().to_vec()
}

async fn pickup_result(client: &mut Client, own: i16, item: i32) -> i16 {
    let WireEnvelope::Game(mut first) = client.receive_app().await else {
        panic!()
    };
    let accepted = first.id == packet_id::ITEM_TRANSACTION;
    if accepted {
        assert_eq!(&first.payload[..2], &[9, 2]);
        first = client
            .game_reply(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
    }
    assert_eq!(first.id, packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER);
    assert_eq!(&first.payload[14..16], &[0, 1]);
    assert_eq!(&first.payload[16..], &item.to_be_bytes());
    let add = client
        .game_reply(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(add.payload[0], 7);
    let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
    assert_eq!(&add.payload[16..20], &item.to_be_bytes());
    assert_eq!(accepted, owner == own);
    let terminal = client.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&terminal.payload[..2], &[9, if accepted { 3 } else { 0 }]);
    if accepted {
        assert_eq!(&terminal.payload[2..4], &own.to_be_bytes());
    } else {
        assert_eq!(terminal.payload.len(), 2);
    }
    owner
}

#[tokio::test]
async fn milestone_shared_world_race_and_restart_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    seed.register_door(DOOR, false, false);
    let locked = DoorKey {
        square: SquareCoord {
            y: 9384,
            ..DOOR.square
        },
        ..DOOR
    };
    seed.register_door(locked, false, true);
    let chest = ContainerKey::WorldContainer {
        square: DOOR.square,
        index: 1,
    };
    let item = seed.mint_item("Base.Axe", 87, chest).unwrap();
    let wire_item = i32::try_from(item.0).unwrap();
    store.save(&seed, "knoxframe").unwrap();
    let config = || ServerConfig {
        strict_unknown_packets: true,
        ..ServerConfig::default()
    };
    let server = TestServer::start_in(config(), dir).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 169),
        bob.enter_world("bob", 10695.5, 39)
    );
    assert_ne!(a, b);
    let chest_id = ContainerId::ObjectContainer {
        square: DOOR.square,
        object_index: 1,
        container_index: 0,
    };
    for client in [&mut alice, &mut bob] {
        let items = client.items(chest_id).await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, wire_item);
        assert_eq!(items[0].condition, Some(87));
    }
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let mut update = PacketWriter::new();
    update.write_bytes(&[134, 0, 13, 0, 99, 0]); // Untrusted player reference
    for v in [10696.5, 9383.5, 0.0, 0.5, 0.0, 0.0] {
        update.write_f32_be(v);
    }
    update.write_bytes(&[0, 64, 0, 1, 0]);
    update.write_f32_be(0.01);
    update.write_bytes(&[0, 255, 255]);
    alice.send(update.as_slice()).await;
    let moved = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&moved.payload[..2], &a.to_be_bytes());
    assert_eq!(&moved.payload[2..], &update.as_slice()[5..]);
    let mut resync = vec![134, 0, 15];
    resync.extend_from_slice(&a.to_be_bytes());
    bob.send(&resync).await;
    bob.expect_remote("alice", a).await;
    bob.send(&[134, 0, 187]).await;
    let scores = bob.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    let ScoreboardUpdate::Reply(mut names) = ScoreboardUpdate::decode(&scores.payload).unwrap()
    else {
        panic!()
    };
    names.sort();
    assert_eq!(
        names,
        [
            ("alice".into(), "alice".into(), 0),
            ("bob".into(), "bob".into(), 0)
        ]
    );

    for (y, character) in [(9384, a), (9385, a), (9383, b)] {
        alice.send(&door_request(y, character)).await;
        let reject = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
        assert_eq!(&reject.payload[..2], &[7, 0]);
    }
    let mut invalid_floor = door_request(9383, b);
    *invalid_floor.last_mut().unwrap() = 32;
    bob.send(&invalid_floor).await;
    let reject = bob.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&reject.payload[..], &[7, 0, 0, b as u8]);
    alice.send(&door_request(9383, a)).await;
    let accept = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    assert_eq!(&accept.payload[4..], &[0; 8]);
    for client in [&mut alice, &mut bob] {
        let door = client.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        assert_eq!(door.payload.len(), 28);
        assert_eq!(&door.payload[12..17], &[1, 1, 0, 17, 1]);
    }
    let done = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);

    let mut fetch = vec![134, 0, 134, 0, 0];
    fetch.extend_from_slice(&pickup(0, wire_item)[15..29]);
    bob.send(&fetch).await;
    let fill = bob.items(chest_id).await;
    assert_eq!(fill.len(), 1);
    assert_eq!(fill[0].item_id, wire_item);
    assert_eq!(fill[0].condition, Some(87));

    // A client cannot address a second player's local slot to steal an item.
    alice.send(&pickup(2, wire_item)).await;
    assert_eq!(
        &alice.game_reply(packet_id::ITEM_TRANSACTION).await.payload[..],
        &[9, 0]
    );

    // Both clients use local slot zero, even when their online IDs differ.
    let take_a = pickup(0, wire_item);
    let take_b = pickup(0, wire_item);
    tokio::join!(alice.send(&take_a), bob.send(&take_b));
    let (owner_a, owner_b) = tokio::join!(
        pickup_result(&mut alice, a, wire_item),
        pickup_result(&mut bob, b, wire_item)
    );
    assert_eq!(owner_a, owner_b);
    assert!(owner_a == a || owner_a == b);
    alice.send(&pickup(0, wire_item + 1)).await;
    assert_eq!(
        &alice.game_reply(packet_id::ITEM_TRANSACTION).await.payload[..],
        &[9, 0]
    );
    let (summary, dir) = server.shutdown_and_save().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
    assert!(summary.stats.unknown_packet_ids.is_empty());
    let assert_saved = || {
        let saved = store.load().unwrap().unwrap().world;
        assert!(saved.door_state(DOOR).unwrap().is_open);
        assert_eq!(saved.door_state(DOOR).unwrap().revision, 1);
        assert_eq!(saved.door_state(locked).unwrap().revision, 0);
        assert!(saved.items_in_container(chest).is_empty());
        for (name, id) in [("alice", a), ("bob", b)] {
            let profile = saved.profile(name).unwrap();
            assert_eq!(profile.inventory_items.contains(&item), owner_a == id);
            assert_eq!(profile.inventory_items.len(), usize::from(owner_a == id));
        }
    };
    assert_saved();
    let server = TestServer::start_in(config(), dir).await;
    let mut bob = server.connect().await;
    let mut alice = server.connect().await;
    let b2 = bob.enter_world("bob", 10695.5, 1).await;
    let a2 = alice.enter_world("alice", 10696.5, 1).await;
    let (winner, new_id) = if owner_a == a {
        (&mut alice, a2)
    } else {
        (&mut bob, b2)
    };
    let inventory = winner.items(ContainerId::PlayerInventory(new_id)).await;
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].item_id, wire_item);
    for client in [&mut alice, &mut bob] {
        client.expect_open_door(DOOR.square, 1).await;
    }
    tokio::join!(
        alice.expect_remote("bob", b2),
        bob.expect_remote("alice", a2)
    );
    let query = ChunkObjectStateRequest {
        chunks: vec![DOOR.square.chunk_coord(), locked.square.chunk_coord()],
    };
    alice.send(&query.encode().unwrap().encode()).await;
    let door = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&door.payload).unwrap().is_open);
    let lock = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&lock.payload).unwrap().locked);
    // Drop the recovered item, then pick it up as the other player.
    let (winner, other, other_id) = if owner_a == a {
        (&mut alice, &mut bob, b2)
    } else {
        (&mut bob, &mut alice, a2)
    };
    let floor = ContainerId::Ground(DOOR.square);
    let inventory = ContainerId::PlayerInventory(0);
    transfer_success(winner, Some(other), inventory, floor, wire_item).await;
    other.request_items(floor).await;
    let dropped = other.items(floor).await;
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].item_id, wire_item);
    let pickup = transfer_success(other, Some(winner), floor, inventory, wire_item).await;
    winner.send(&pickup.encode().unwrap().encode()).await;
    let reject = winner.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&reject.payload[..], &[10, 0]);
    let (summary, _dir) = server.shutdown_and_save().await;
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.door_state(DOOR).unwrap().is_open);
    assert!(
        saved
            .items_in_container(ContainerKey::GroundSquare(DOOR.square))
            .is_empty()
    );
    for (name, id) in [("alice", a2), ("bob", b2)] {
        assert_eq!(
            saved.profile(name).unwrap().inventory_items.contains(&item),
            other_id == id
        );
    }
}

async fn transfer_success(
    actor: &mut Client,
    mut observer: Option<&mut Client>,
    source: ContainerId,
    destination: ContainerId,
    item_id: i32,
) -> ItemTransactionPacket {
    let request = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 10,
        player_id: 0,
        item_id,
        source,
        destination,
    });
    actor.send(&request.encode().unwrap().encode()).await;
    let accept = actor.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&accept.payload[..2], &[10, 2]);
    for id in [
        packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER,
        packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER,
    ] {
        let reply = actor.game_reply(id).await;
        if (id == packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER
            && matches!(source, ContainerId::Ground(_)))
            || (id == packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER
                && matches!(destination, ContainerId::Ground(_)))
        {
            assert_eq!(reply.payload[0], 0x09);
        }
        if let Some(other) = &mut observer {
            assert_eq!(reply, other.game_reply(id).await);
        }
    }
    let done = actor.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&done.payload[..2], &[10, 3]);
    request
}

struct SpawnChunk;

impl ChunkProvider for SpawnChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        if coord != SPAWN.chunk_coord() {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let door = |north, obj_index| ExtractedDoor {
            square: SPAWN,
            obj_index,
            north,
            sprite_name: "test_door".into(),
        };
        let chest = |square| ExtractedContainer {
            square,
            obj_index: 3,
            index: 1,
            container_type: "crate".into(),
            sprite_name: "test_crate".into(),
        };
        Some(LoadedChunk {
            wire_bytes: self.get_chunk_wire_bytes(coord)?,
            doors: vec![door(false, 128), door(true, 6)],
            containers: vec![
                chest(SquareCoord { x: 10694, ..SPAWN }),
                chest(SquareCoord { z: 1, ..SPAWN }),
                chest(SPAWN),
            ],
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }
}

async fn enter_spawn_world(
    dir: common::TestDir,
    bind_addr: SocketAddr,
) -> (TestServer, Client, i16) {
    let mut server = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    server.set_chunk_provider(SpawnChunk);
    let server = TestServer::launch(server, dir);
    let mut client = server.connect().await;
    let player = client.enter_world("alice", 10695.5, 1).await;
    (server, client, player)
}

#[tokio::test]
async fn spawn_chunk_loot_and_world_state_survive_udp_restarts() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let (server, mut client, player) = enter_spawn_world(dir, LOCAL.parse().unwrap()).await;
    let addr = server.addr;
    let chest = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 1,
    };
    let floor = ContainerId::Ground(SPAWN);
    let starter = client.items(chest).await;
    assert_eq!(starter.len(), 2);
    assert_eq!((starter[0].item_id, starter[1].item_id), (1, 2));
    assert!(starter.iter().all(|item| item.stack_ids.is_empty()));
    let (axe, bandage) = starter.split_at(1);
    // Stock sends the complete grid immediately after PlayerConnect. A second
    // additive inventory update here triggers "Dupe item ID" for both items.
    let center = SPAWN.chunk_coord();
    let full = ChunkObjectStateRequest {
        chunks: (-6..=6)
            .flat_map(|x| {
                (-6..=6).map(move |y| ChunkCoord {
                    x: center.x + x,
                    y: center.y + y,
                })
            })
            .collect(),
    };
    client.send(&full.encode().unwrap().encode()).await;
    // Cancel a batch that was already sent, while moving across a chunk edge.
    client.send(&[134, 0, 42, 0, 0, 0, 1, 0, 0, 0, 0]).await;
    client.send(&[134, 0, 187]).await;
    client.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    client.request_items(chest).await;
    assert_eq!(client.items(chest).await, starter);

    let wait = b"\x86\0\x7a\x06\x01\0\0\0\x14ISWaitWhileGettingUp\0\0\0\0\0\x01\x01\0\x09character\x08\0\0\0";
    client.send(wait).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[6, 2]);
    assert_eq!(&accept.payload[4..], &(-1i64).to_be_bytes());
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[6, 3]);

    let open = NetTimedActionPacket {
        transaction_id: 7,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: player,
            square: SPAWN,
            object_index: 6,
        },
    };
    client.send(&open.encode().unwrap().encode()).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    client.expect_open_door(SPAWN, 6).await;
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);
    transfer_success(&mut client, None, chest, floor, 2).await;

    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    let key = |north| DoorKey {
        square: SPAWN,
        north,
    };
    let door = saved.door_state(key(true)).unwrap();
    assert!(door.is_open);
    assert_eq!((door.object_index, door.revision), (6, 1));
    assert!(saved.door_state(key(false)).is_none());
    assert_eq!(saved.get_item(ItemId(2)).unwrap().full_type, "Base.Bandage");
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 1]),
    };
    let remaining = saved.items_in_container(chest_key);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, ItemId(1));
    assert_eq!(remaining[0].full_type, "Base.Axe");

    let (server, mut client, _) = enter_spawn_world(dir, addr).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest).await, axe);
    assert_eq!(client.items(floor).await, bandage);
    let query = ChunkObjectStateRequest {
        chunks: vec![SPAWN.chunk_coord()],
    };
    client.send(&query.encode().unwrap().encode()).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest).await, axe);
    assert_eq!(client.items(floor).await, bandage);
    client.request_items(chest).await;
    assert_eq!(client.items(chest).await, axe);
    let take = transfer_success(&mut client, None, chest, ContainerId::PlayerInventory(0), 1).await;
    client.send(&take.encode().unwrap().encode()).await;
    let rejected = client.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&rejected.payload[..], &[10, 0]);
    // Stock echoes a two-byte cancellation after Reject.
    client.send(&rejected.encode()).await;

    // Reloading an occupied chunk must not refill its emptied container.
    client.stream_chunks(1).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(floor).await, bandage);
    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;

    let (server, mut client, player) = enter_spawn_world(dir, addr).await;
    assert_eq!(
        client.items(ContainerId::PlayerInventory(player)).await,
        axe
    );
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(floor).await, bandage);
    client.request_items(chest).await;
    client.request_items(floor).await;
    assert_eq!(client.items(floor).await, bandage);
    let (_, _dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.items_in_container(chest_key).is_empty());
    assert_eq!(
        saved.profile("alice").unwrap().inventory_items,
        [ItemId(1)].into()
    );
    assert_eq!(
        saved.get_item(ItemId(2)).unwrap().location,
        ContainerKey::GroundSquare(SPAWN)
    );
    assert!(saved.get_item(ItemId(3)).is_none());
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

struct MultiClassLootChunk {
    fridge_square: SquareCoord,
}

impl ChunkProvider for MultiClassLootChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        let center = SPAWN.chunk_coord();
        let neighbor = ChunkCoord {
            x: center.x + 1,
            y: center.y,
        };
        if coord != center && coord != neighbor {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let wire_bytes = self.get_chunk_wire_bytes(coord)?;
        let center = SPAWN.chunk_coord();
        if coord == center {
            return Some(LoadedChunk {
                wire_bytes,
                doors: Vec::new(),
                containers: vec![ExtractedContainer {
                    square: SPAWN,
                    obj_index: 3,
                    index: 0,
                    container_type: "counter".into(),
                    sprite_name: "test_counter".into(),
                }],
                rooms: vec![ExtractedRoom {
                    room_id: 1,
                    name: "kitchen".into(),
                    z: 0,
                    square_count: 16,
                }],
                square_rooms: HashMap::new(),
            });
        }
        Some(LoadedChunk {
            wire_bytes,
            doors: Vec::new(),
            containers: vec![ExtractedContainer {
                square: self.fridge_square,
                obj_index: 2,
                index: 0,
                container_type: "fridge".into(),
                sprite_name: "test_fridge".into(),
            }],
            rooms: vec![ExtractedRoom {
                room_id: 2,
                name: "kitchen".into(),
                z: 0,
                square_count: 20,
            }],
            square_rooms: HashMap::new(),
        })
    }
}

fn synthetic_kitchen_loot_tables() -> LootTables {
    let mut tables = LootTables::default();
    tables.procedural.insert(
        "KitchenFridge".into(),
        ProceduralTable {
            name: "KitchenFridge".into(),
            rolls: 2,
            items: vec![LootEntry {
                item_type: "Base.Apple".into(),
                weight: 100.0,
            }],
        },
    );
    tables.rooms.insert(
        ("kitchen".into(), "fridge".into()),
        RoomContainerLoot {
            room: "kitchen".into(),
            container: "fridge".into(),
            procedural_lists: vec![("KitchenFridge".into(), 100.0)],
            direct_rolls: 0,
            direct_items: Vec::new(),
        },
    );
    tables
}

async fn request_two_chunks(client: &mut Client, first: ChunkCoord, second: ChunkCoord) {
    let mut batch = PacketWriter::new();
    batch.write_bytes(&[134, 0, 41]);
    batch.write_i32_be(2);
    for (req_id, coord) in [(0, first), (1, second)] {
        batch.write_i32_be(req_id);
        batch.write_i32_be(coord.x);
        batch.write_i32_be(coord.y);
        batch.write_i64_be(0);
    }
    client.send(batch.as_slice()).await;
    client.receive_chunks(2).await;
}

async fn race_ground_pickup(client: &mut Client, own: i16, item: i32) -> i16 {
    let WireEnvelope::Game(mut first) = client.receive_app().await else {
        panic!("expected game packet");
    };
    let accepted = first.id == packet_id::ITEM_TRANSACTION;
    if accepted {
        assert_eq!(&first.payload[..2], &[11, 2]);
        first = client
            .game_reply(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
    }
    assert_eq!(first.id, packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER);
    assert_eq!(first.payload[0], 0x09);
    let add = client
        .game_reply(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(add.payload[0], 7);
    let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
    assert_eq!(&add.payload[16..20], &item.to_be_bytes());
    assert_eq!(accepted, owner == own);
    let terminal = client.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&terminal.payload[..2], &[11, if accepted { 3 } else { 0 }]);
    owner
}

#[tokio::test]
async fn multi_class_loot_transfer_race_and_restart_no_reseed_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let center = SPAWN.chunk_coord();
    let neighbor = ChunkCoord {
        x: center.x + 1,
        y: center.y,
    };
    let fridge_square = SquareCoord {
        x: neighbor.x * 8 + 2,
        y: neighbor.y * 8 + 2,
        z: 0,
    };
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 0]),
    };
    let fridge_key = ContainerKey::WorldContainer {
        square: fridge_square,
        index: u16::from_le_bytes([2, 0]),
    };

    // Pre-seed the spawn counter with 6 distinct item classes and mark only the spawn chunk seeded.
    // The neighbor chunk remains unseeded so BoundServer rolls real LootTables into its fridge live!
    let mut initial = WorldState::default();
    let food_id = initial.mint_item("Base.Apple", 100, chest_key).unwrap();
    let weapon_id = initial.mint_item("Base.Axe", 100, chest_key).unwrap();
    let lit_id = initial.mint_item("Base.Book", 100, chest_key).unwrap();
    let cloth_id = initial
        .mint_item("Base.Trousers_Denim", 100, chest_key)
        .unwrap();
    let drain_id = initial
        .mint_item("Base.WaterBottle", 100, chest_key)
        .unwrap();
    let bag_id = initial
        .mint_item("Base.Bag_DuffelBag", 100, chest_key)
        .unwrap();
    initial.mark_loot_chunk_seeded(center);
    store.save(&initial, "knoxframe").unwrap();

    let spawn_bound = |save_dir: std::path::PathBuf| async move {
        let mut server = BoundServer::bind(ServerConfig {
            save_dir,
            bind_addr: LOCAL.parse().unwrap(),
            strict_unknown_packets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        server.set_chunk_provider(MultiClassLootChunk { fridge_square });
        server.set_loot_tables(Some(synthetic_kitchen_loot_tables()));
        server
    };

    let bound = spawn_bound(dir.0.clone()).await;
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    // Enter world while streaming both `center` (6 multi-class items) and `neighbor` (live fridge loot).
    alice.phase_one("alice", true).await;
    request_two_chunks(&mut alice, center, neighbor).await;
    // Finish alice's spawn & connect.
    let mut create_alice = PacketWriter::new();
    create_alice.write_bytes(&[134, 0, 5, 0]);
    create_alice.write_pz_string_i16("Muldraugh, KY").unwrap();
    create_alice.write_i32_be(1);
    for field in ["alice", "Test", "Kate"] {
        create_alice.write_pz_string_i16(field).unwrap();
    }
    create_alice.write_i32_be(1);
    create_alice.write_pz_string_i16("base:unemployed").unwrap();
    create_alice.write_i32_be(0);
    create_alice.write_i32_be(0);
    create_alice.write_pz_string_i16("VoiceFemale").unwrap();
    create_alice.write_f32_be(0.0);
    create_alice.write_i32_be(0);
    create_alice.write_i16_be(2);
    for (slot, item, texture) in [
        ("base:belt", "Belt2", "Item_Belt"),
        ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
    ] {
        for field in [slot, item, texture] {
            create_alice.write_pz_string_i16(field).unwrap();
        }
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
        create_alice.write_i32_be(0);
        create_alice.write_i32_be(-1);
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
    }
    create_alice.write_bytes(&[0; 11]);
    create_alice.write_i16_be(0);
    alice.send(create_alice.as_slice()).await;
    alice.game_reply(packet_id::CREATE_PLAYER).await;
    alice.game_reply(packet_id::SERVER_MAP).await;
    alice.game_reply(packet_id::META_DATA).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice.finish_loading().await;
    alice.send(&[134, 0, 6, 0, 13]).await;
    alice.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice.game_reply(PacketId(270)).await;
        alice.game_reply(PacketId(275)).await;
    }
    alice.game_reply(PacketId(277)).await;
    let local_a = alice.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a = i16::from_be_bytes(local_a.payload[3..5].try_into().unwrap());
    alice.game_reply(packet_id::PLAYER_ROLE).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;

    let chest_cid = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 0,
    };
    let fridge_cid = ContainerId::ObjectContainer {
        square: fridge_square,
        object_index: 2,
        container_index: 0,
    };

    // Initial sync delivers chest (6 items) and neighbor fridge (2 rolled apples) in sorted ContainerKey order.
    let initial_chest = alice.items(chest_cid).await;
    assert_eq!(initial_chest.len(), 6);
    let initial_fridge = alice.items(fridge_cid).await;
    assert_eq!(initial_fridge.len(), 2);
    let fridge_item_ids: Vec<i32> = initial_fridge.iter().map(|i| i.item_id).collect();

    // Connect bob so both players observe transfers and race for dropped Food.
    let b = bob.enter_world("bob", 10695.5, 1).await;
    assert_eq!(bob.items(chest_cid).await.len(), 6);
    assert_eq!(bob.items(fridge_cid).await.len(), 2);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Verify explicit 0x0086 RequestItemsForContainer returns all 6 multi-class items cleanly.
    alice.request_items(chest_cid).await;
    let fetched = alice.items(chest_cid).await;
    assert_eq!(fetched.len(), 6);
    let fetched_ids: Vec<i32> = fetched.iter().map(|i| i.item_id).collect();
    assert_eq!(
        fetched_ids,
        vec![
            food_id.0 as i32,
            weapon_id.0 as i32,
            lit_id.0 as i32,
            cloth_id.0 as i32,
            drain_id.0 as i32,
            bag_id.0 as i32,
        ]
    );

    // Alice takes Food (Apple) and Literature (Book) into inventory, and empties the neighbor fridge.
    let inv = ContainerId::PlayerInventory(0);
    transfer_success(&mut alice, Some(&mut bob), chest_cid, inv, food_id.0 as i32).await;
    transfer_success(&mut alice, Some(&mut bob), chest_cid, inv, lit_id.0 as i32).await;
    for &fid in &fridge_item_ids {
        transfer_success(&mut alice, Some(&mut bob), fridge_cid, inv, fid).await;
    }

    // Alice drops Food on ground (0x09), then Alice and Bob race to pick it up!
    let ground = ContainerId::Ground(SPAWN);
    transfer_success(&mut alice, Some(&mut bob), inv, ground, food_id.0 as i32).await;

    let grab = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 11,
        player_id: 0,
        item_id: food_id.0 as i32,
        source: ground,
        destination: inv,
    })
    .encode()
    .unwrap()
    .encode();
    tokio::join!(alice.send(&grab), bob.send(&grab));
    let (owner_a, owner_b) = tokio::join!(
        race_ground_pickup(&mut alice, a, food_id.0 as i32),
        race_ground_pickup(&mut bob, b, food_id.0 as i32)
    );
    assert_eq!(owner_a, owner_b);
    assert!(owner_a == a || owner_a == b);

    // Shutdown cleanly and verify world.knoxdb v3 persisted both seeded chunks and exact ownership.
    let (_, dir) = server.shutdown_and_save().await;
    let saved_before_restart = store.load().unwrap().unwrap().world;
    assert!(saved_before_restart.is_loot_chunk_seeded(center));
    assert!(saved_before_restart.is_loot_chunk_seeded(neighbor));
    assert!(
        saved_before_restart
            .items_in_container(fridge_key)
            .is_empty()
    );
    assert_eq!(saved_before_restart.items_in_container(chest_key).len(), 4);

    // Restart BoundServer against the SAME save_dir and SAME LootTables -> ZERO re-seeding!
    let bound2 = spawn_bound(dir.0.clone()).await;
    let server2 = TestServer::launch(bound2, dir);
    let mut alice2 = server2.connect().await;
    alice2.phase_one("alice", true).await;
    request_two_chunks(&mut alice2, center, neighbor).await;
    alice2.send(create_alice.as_slice()).await;
    alice2.game_reply(packet_id::CREATE_PLAYER).await;
    alice2.game_reply(packet_id::SERVER_MAP).await;
    alice2.game_reply(packet_id::META_DATA).await;
    alice2.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice2.finish_loading().await;
    alice2.send(&[134, 0, 6, 0, 13]).await;
    alice2.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice2.game_reply(PacketId(270)).await;
        alice2.game_reply(PacketId(275)).await;
    }
    alice2.game_reply(PacketId(277)).await;
    let local_a2 = alice2.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a2 = i16::from_be_bytes(local_a2.payload[3..5].try_into().unwrap());
    alice2.game_reply(packet_id::PLAYER_ROLE).await;
    alice2.game_reply(packet_id::CLIMATE_MANAGER).await;

    // Restored inventory arrives first, then the remaining 4 items in chest (fridge is NOT sent because empty!).
    let restored_inv = alice2.items(ContainerId::PlayerInventory(a2)).await;
    let expected_alice_items = if owner_a == a { 4 } else { 3 }; // Book + 2 fridge apples (+ Apple if alice won)
    assert_eq!(restored_inv.len(), expected_alice_items);
    let restored_chest = alice2.items(chest_cid).await;
    assert_eq!(restored_chest.len(), 4);

    // Explicit 0x0086 on emptied fridge must NOT produce any items, and 0x0086 on chest returns the 4 remaining items.
    alice2.request_items(fridge_cid).await;
    alice2.request_items(chest_cid).await;
    assert_eq!(alice2.items(chest_cid).await.len(), 4);

    let (_, _dir) = server2.shutdown_and_save().await;
    let final_world = store.load().unwrap().unwrap().world;
    assert!(final_world.is_loot_chunk_seeded(center));
    assert!(final_world.is_loot_chunk_seeded(neighbor));
    assert!(final_world.items_in_container(fridge_key).is_empty());
    assert_eq!(final_world.items_in_container(chest_key).len(), 4);

    // Verify every single item ID (1..=8) exists exactly once across chest + alice + bob.
    let mut seen = std::collections::BTreeSet::new();
    for item in final_world.items_in_container(chest_key) {
        assert!(seen.insert(item.id));
    }
    for name in ["alice", "bob"] {
        for &id in &final_world.profile(name).unwrap().inventory_items {
            assert!(seen.insert(id), "duplicate item {id:?}");
        }
    }
    assert_eq!(seen.len(), 8);
    assert!(final_world.get_item(ItemId(9)).is_none());
}

#[tokio::test]
async fn player_timeout_0069_fifo_online_id_and_server_quit_006c_over_udp() {
    let server = TestServer::start(ServerConfig {
        max_players: 8,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await;

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_ne!(a, b);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // A peer that disconnects pre-spawn MUST NOT broadcast 0x0069 PlayerTimeout.
    let mut pre_spawn = server.connect().await;
    pre_spawn.phase_one("prespawn", true).await;
    pre_spawn
        .send_control(Control::DisconnectionNotification)
        .await;
    pre_spawn.wait_ack().await;

    // Alice disconnects while InWorld -> Bob receives exact 5-byte 0x0069 stamped with Alice's OnlineId.
    alice.send_control(Control::DisconnectionNotification).await;
    alice.wait_ack().await;
    let timeout_pkt = bob.game_reply(packet_id::PLAYER_TIMEOUT).await;
    let framed = timeout_pkt.encode();
    assert_eq!(
        framed.len(),
        5,
        "0x0069 PlayerTimeout must be exact 5 bytes"
    );
    assert_eq!(&framed[..3], &[0x86, 0x00, 0x69]);
    assert_eq!(
        PlayerTimeoutPacket::decode(&timeout_pkt.payload).unwrap(),
        PlayerTimeoutPacket {
            online_id: OnlineId(a),
        }
    );

    // Alice reconnects -> FIFO queue allocates the next fresh OnlineId instead of immediately reusing `a`.
    let mut alice2 = server.connect().await;
    let a2 = alice2.enter_world("alice", 10695.5, 1).await;
    assert_ne!(
        a2, a,
        "FIFO recycling must not immediately collide with departing OnlineId"
    );
    assert_ne!(a2, b);
    tokio::join!(
        alice2.expect_remote("bob", b),
        bob.expect_remote("alice", a2)
    );

    // Graceful server shutdown sends exact 3-byte 0x006C ServerQuit to remaining InWorld peers.
    let (_summary, _dir) = server.shutdown_and_save().await;
    tokio::join!(
        bob.expect_server_quit_and_disconnect(),
        alice2.expect_server_quit_and_disconnect()
    );
}

#[tokio::test]
async fn stationary_player_2s_heartbeat_rebroadcasts_000d_over_udp() {
    let server = TestServer::start(ServerConfig {
        max_players: 4,
        tick_rate_hz: 20,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await;

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Alice sends one movement update, then remains completely silent.
    let mut update = PacketWriter::new();
    update.write_bytes(&[134, 0, 13, 0, 0, 0]);
    for v in [10696.5, 9383.5, 0.0, 0.5, 0.0, 0.0] {
        update.write_f32_be(v);
    }
    update.write_bytes(&[0, 64, 0, 1, 0]);
    update.write_f32_be(0.01);
    update.write_bytes(&[0, 255, 255]);
    alice.send(update.as_slice()).await;

    let first = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&first.payload[..2], &a.to_be_bytes());
    let quiet_since = Instant::now();

    // Wait up to 4.5s (well inside stock client's 5s timeoutRemotePlayers cutoff) for keepalive 0x000D.
    let heartbeat = timeout(
        Duration::from_millis(4_500),
        bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE),
    )
    .await
    .expect("observer must receive silent-player 0x000D heartbeat before 5s cutoff");
    let elapsed = quiet_since.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1_800),
        "heartbeat fired too early: {elapsed:?}"
    );
    let decoded = PlayerUpdateReliable::decode(&heartbeat.payload).unwrap();
    assert_eq!(decoded.player_slot, a);
    assert_eq!(decoded.pos.x, 10696.5);
    assert_eq!(decoded.pos.y, 9383.5);
    assert_eq!(decoded.pos.z, 0);

    // Bob never sent movement after PlayerConnect, so Alice also receives Bob's stationary keepalive!
    let bob_heartbeat = timeout(
        Duration::from_millis(4_500),
        alice.game_reply(packet_id::PLAYER_UPDATE_RELIABLE),
    )
    .await
    .expect("alice must receive bob's stationary 0x000D heartbeat");
    assert_eq!(
        PlayerUpdateReliable::decode(&bob_heartbeat.payload)
            .unwrap()
            .player_slot,
        b
    );

    let (_summary, _dir) = server.shutdown_and_save().await;
    tokio::join!(
        alice.expect_server_quit_and_disconnect(),
        bob.expect_server_quit_and_disconnect()
    );
}

fn parse_wire_world_dict(details: &[u8]) -> (i16, BTreeMap<String, (i16, u8)>) {
    let wd_start = details
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut r = PacketReader::new(&details[wd_start..]);
    let dict_len = r.read_u32_be().unwrap() as usize;
    assert_eq!(dict_len, r.remaining());
    assert_eq!(r.read_i32_be().unwrap(), 1);
    let next_info_id = r.read_i16_be().unwrap();
    assert_eq!(r.read_u8().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
    let count = r.read_i32_be().unwrap() as usize;
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let id = r.read_i16_be().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0);
        let short = r.read_pz_string_i16().unwrap();
        let flags = r.read_u8().unwrap();
        out.insert(format!("Base.{short}"), (id, flags));
    }
    (next_info_id, out)
}

#[tokio::test]
async fn world_dictionary_v4_persists_ids_across_mod_changes_and_legacy_v3_upgrade() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);

    // 1. Seed a v4 world with initial catalog (Base.Axe, Base.Bandage, Base.LegacyWidget).
    let mut cat1 = ItemCatalog::new();
    cat1.ingest_script_str(
        r#"
module Base {
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
    item LegacyWidget { ItemType = base:normal, Weight = 0.5, }
}
"#,
    )
    .unwrap();
    let mut world = WorldState::default();
    world
        .reconcile_world_dictionary(cat1.stock_42_23_order())
        .unwrap();
    let axe_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap()
        .id;
    let legacy_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.LegacyWidget")
        .unwrap()
        .id;
    store.save(&world, "knoxframe").unwrap();

    // 2. Simulate restart after mod update: add alphabetically-earlier "Base.AAA_ModItem",
    // remove "Base.LegacyWidget" -> Base.Axe ID must NOT shift, LegacyWidget stays tombstoned (0x08).
    let mut cat2 = ItemCatalog::new();
    cat2.ingest_script_str(
        r#"
module Base {
    item AAA_ModItem { ItemType = base:normal, Weight = 0.2, }
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
}
"#,
    )
    .unwrap();
    let mut reloaded = store.load().unwrap().unwrap().world;
    assert!(
        reloaded
            .reconcile_world_dictionary(cat2.stock_42_23_order())
            .unwrap()
    );
    store.save(&reloaded, "knoxframe").unwrap();

    let persisted = store.load().unwrap().unwrap().world;
    let factory = ItemFactory::from_catalog_and_world_dict(
        cat2,
        persisted.world_dict(),
        persisted.next_dict_info_id(),
    )
    .unwrap();
    assert_eq!(factory.registry_id("Base.Axe"), Some(axe_id));
    assert_eq!(factory.registry_id("Base.AAA_ModItem"), Some(3));
    assert_eq!(
        factory.registry_id("Base.LegacyWidget"),
        None,
        "tombstoned removed item must not resolve as active"
    );

    // Confirm wire 0x002B/0 preserves exact IDs + tombstone flag 0x08!
    let wire_details = connection_details_with_dictionary(
        8,
        factory.next_dict_info_id(),
        factory.wire_dict_entries().unwrap(),
    )
    .unwrap();
    let (wire_next, wire_map) = parse_wire_world_dict(&wire_details);
    assert_eq!(wire_next, 4);
    assert_eq!(wire_map["Base.Axe"], (axe_id, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(wire_map["Base.AAA_ModItem"], (3, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(
        wire_map["Base.LegacyWidget"],
        (legacy_id, WORLD_DICT_FLAG_VANILLA | WORLD_DICT_FLAG_REMOVED)
    );

    // 3. Verify live BoundServer persists v4 WorldDictionary on shutdown and serves identical IDs on restart.
    let dir2 = common::TestDir::new();
    let store2 = WorldStore::new(&dir2.0);
    let server1 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c1 = server1.connect().await;
    c1.begin_login("alice", true).await;
    for _ in 0..4 {
        c1.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details1 = c1.receive_resource(DataSection::ConnectionDetails).await;
    let (next1, map1) = parse_wire_world_dict(&details1);
    assert!(map1.contains_key("Base.Axe"));
    let (_summary, dir2) = server1.shutdown_and_save().await;

    let saved_v4 = store2.load().unwrap().unwrap().world;
    assert_eq!(saved_v4.next_dict_info_id(), next1);
    assert_eq!(saved_v4.world_dict().len(), map1.len());

    let server2 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c2 = server2.connect().await;
    c2.begin_login("alice", true).await;
    for _ in 0..4 {
        c2.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details2 = c2.receive_resource(DataSection::ConnectionDetails).await;
    let (next2, map2) = parse_wire_world_dict(&details2);
    assert_eq!(next2, next1);
    assert_eq!(map2, map1);
    let (_summary, _dir2) = server2.shutdown_and_save().await;
}
