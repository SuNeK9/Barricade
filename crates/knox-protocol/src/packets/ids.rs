// RakVoice uses a separate one-byte namespace outside ID_USER_PACKET_ENUM.
pub const ZNET_CLIENT_HELLO: u8 = 0x2c;
pub const ZNET_SERVER_CONFIG: u8 = 0x2d;

pub mod packet_id {
    use crate::PacketId;

    pub const LOGIN: PacketId = PacketId(1);
    pub const LOGIN_QUEUE_REQUEST: PacketId = PacketId(2);
    pub const LOGIN_QUEUE_DONE: PacketId = PacketId(3);
    pub const LOAD_PLAYER_PROFILE: PacketId = PacketId(4);
    pub const CREATE_PLAYER: PacketId = PacketId(5);
    pub const PLAYER_CONNECT: PacketId = PacketId(6);
    pub const CONNECTED_PLAYER: PacketId = PacketId(7);
    pub const PLAYER_UPDATE_RELIABLE: PacketId = PacketId(13);
    pub const PLAYER_DATA_REQUEST: PacketId = PacketId(15);
    pub const SYNC_CLOTHING: PacketId = PacketId(17);
    pub const SYNC_VISUALS: PacketId = PacketId(18);
    pub const EQUIP: PacketId = PacketId(19);
    pub const SERVER_MAP: PacketId = PacketId(39);
    pub const SENT_CHUNK: PacketId = PacketId(40);
    pub const REQUEST_ZIP_LIST: PacketId = PacketId(41);
    pub const CANCEL_ZIP_LIST: PacketId = PacketId(42);
    pub const REQUEST_DATA: PacketId = PacketId(43);
    pub const ZOMBIE_REQUEST: PacketId = PacketId(51);
    pub const STATE: PacketId = PacketId(87);
    pub const TIME_SYNC: PacketId = PacketId(100);
    pub const SYNC_CLOCK: PacketId = PacketId(106);
    pub const META_DATA: PacketId = PacketId(110);
    pub const SPAWN_REGION: PacketId = PacketId(117);
    pub const ITEM_TRANSACTION: PacketId = PacketId(120);
    pub const GENERAL_ACTION: PacketId = PacketId(121);
    pub const NET_TIMED_ACTION: PacketId = PacketId(122);
    pub const ADD_INVENTORY_ITEM_TO_CONTAINER: PacketId = PacketId(125);
    pub const REMOVE_INVENTORY_ITEM_FROM_CONTAINER: PacketId = PacketId(126);
    pub const REQUEST_ITEMS_FOR_CONTAINER: PacketId = PacketId(134);
    pub const GLOBAL_OBJECTS: PacketId = PacketId(144);
    pub const PLAY_SOUND: PacketId = PacketId(177);
    pub const STOP_SOUND: PacketId = PacketId(184);
    pub const SCOREBOARD_UPDATE: PacketId = PacketId(187);
    pub const CLIMATE_MANAGER: PacketId = PacketId(191);
    pub const ISO_REGION_SERVER: PacketId = PacketId(193);
    pub const ISO_REGION_CLIENT_REQUEST_FULL_UPDATE: PacketId = PacketId(194);
    pub const SYNC_ISO_OBJECT: PacketId = PacketId(197);
    pub const CLIENT_COMMAND: PacketId = PacketId(198);
    pub const GET_MOD_DATA: PacketId = PacketId(208);
    pub const SYNC_PERKS: PacketId = PacketId(209);
    pub const SYNC_EQUIPPED_RADIO_FREQ: PacketId = PacketId(210);
    pub const CHUNK_OBJECT_STATE_REQUEST: PacketId = PacketId(216);
    pub const FISHING_DATA: PacketId = PacketId(218);
    pub const INIT_PLAYER_CHAT: PacketId = PacketId(269);
    pub const PLAYER_JOIN_CHAT: PacketId = PacketId(270);
    pub const ADD_CHAT_TAB: PacketId = PacketId(275);
    pub const PLAYER_CONNECTED_TO_CHAT: PacketId = PacketId(277);
    pub const RADIO_SERVER_DATA: PacketId = PacketId(294);
    pub const SYNC_RADIO_DATA: PacketId = PacketId(297);
    pub const PLAYER_ROLE: PacketId = PacketId(304);
}
