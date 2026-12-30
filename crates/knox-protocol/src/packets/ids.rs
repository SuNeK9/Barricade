// RakVoice uses a separate one-byte namespace outside ID_USER_PACKET_ENUM.
pub const ZNET_CLIENT_HELLO: u8 = 0x2c;
pub const ZNET_SERVER_CONFIG: u8 = 0x2d;

pub mod packet_id {
    use crate::PacketId;

    pub const LOGIN: PacketId = PacketId(1);
    pub const LOGIN_QUEUE_REQUEST: PacketId = PacketId(2);
    pub const LOGIN_QUEUE_DONE: PacketId = PacketId(3);
    pub const LOAD_PLAYER_PROFILE: PacketId = PacketId(4);
    pub const REQUEST_DATA: PacketId = PacketId(43);
    pub const TIME_SYNC: PacketId = PacketId(100);
    pub const SYNC_CLOCK: PacketId = PacketId(106);
    pub const SPAWN_REGION: PacketId = PacketId(117);
    pub const ISO_REGION_CLIENT_REQUEST_FULL_UPDATE: PacketId = PacketId(194);
    pub const FISHING_DATA: PacketId = PacketId(218);
    pub const RADIO_SERVER_DATA: PacketId = PacketId(294);
}
