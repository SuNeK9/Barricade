use bytes::Bytes;
use knox_core::SquareCoord;

use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const DOOR_ACTION: &str = "ISOpenCloseDoor";
const MAX_ACTION_BYTES: usize = 4096;
const MAX_NAME: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetTimedActionPacket {
    pub transaction_id: u8,
    pub player_ref: i16,
    pub action: TimedAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimedAction {
    OpenCloseDoor {
        character_id: i16,
        square: SquareCoord,
        object_index: i16,
    },
    /// Validated but unsupported requests are only eligible for Reject.
    Other {
        name: String,
        arguments: Bytes,
    },
    Accept {
        duration_ms: i64,
    },
    Done,
    Reject,
}

fn validate_target(square: SquareCoord, index: i16) -> Result<(), ProtocolError> {
    require(
        SquareCoord::is_valid_z(square.z) && (0..=127).contains(&index),
        "door target",
    )
}

// Only a matching name, constructor and exact typed argument table identify a door.
fn read_arguments(
    args: &[u8],
    player_ref: i16,
    door: bool,
) -> Result<Option<TimedAction>, ProtocolError> {
    let mut r = PacketReader::new(args);
    let constructor = r.read_string_limited(MAX_NAME)?;
    let count = r.read_u32_be()? as usize;
    check_limit("action arguments", count, 32)?;
    if door {
        require(constructor.is_empty() && count == 2, "door arguments")?;
    }
    let mut target = None;
    let mut character_id = None;
    for i in 0..count {
        require(r.read_u8()? == 1, "action key tag")?;
        let key = r.read_string_limited(MAX_NAME)?;
        let tag = r.read_u8()?;
        if door {
            require(
                matches!((i, key.as_str(), tag), (0, "character", 8) | (1, "item", 7)),
                "door argument",
            )?;
        }
        match tag {
            2 => require(r.read_f64_be()?.is_finite(), "action number")?,
            5 => {
                r.read_bool()?;
            }
            6 => require(
                r.read_u8()? == 7 && r.read_i16_be()? >= 0 && r.read_i32_be()? > 0,
                "action inventory item",
            )?,
            7 => {
                require(r.read_bool()?, "missing action object")?;
                let object_index = r.read_i16_be()?;
                let square = SquareCoord {
                    x: r.read_i32_be()?,
                    y: r.read_i32_be()?,
                    z: r.read_i8()?,
                };
                validate_target(square, object_index)?;
                if door {
                    target = Some(TimedAction::OpenCloseDoor {
                        character_id: character_id
                            .ok_or(ProtocolError::InvalidField("door character"))?,
                        square,
                        object_index,
                    });
                }
            }
            8 => {
                let id = r.read_i16_be()?;
                let slot = r.read_u8()?;
                require(
                    id >= 0 && (!door || i16::from(slot) == player_ref),
                    "action character",
                )?;
                character_id = Some(id);
            }
            0x1b => (),
            _ => return Err(ProtocolError::InvalidField("action value tag")),
        }
    }
    r.ensure_eof()?;
    Ok(target)
}

impl NetTimedActionPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(self.player_ref >= 0, "action player")?;
        match self.action {
            TimedAction::OpenCloseDoor { .. } | TimedAction::Other { .. } => {
                require(self.player_ref < 4, "action slot")
            }
            TimedAction::Accept { duration_ms } => require(duration_ms >= -1, "action duration"),
            TimedAction::Done | TimedAction::Reject => Ok(()),
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("NetTimedAction", payload.len(), MAX_ACTION_BYTES)?;
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let state = r.read_u8()?;
        let player_ref = r.read_i16_be()?;
        let action = match state {
            0 => TimedAction::Reject,
            1 => {
                let name = r.read_string_limited(MAX_NAME)?;
                require(!name.is_empty(), "action name")?;
                let args = r.read_remaining();
                match read_arguments(args, player_ref, name == DOOR_ACTION)? {
                    Some(door) => door,
                    None => TimedAction::Other {
                        name,
                        arguments: Bytes::copy_from_slice(args),
                    },
                }
            }
            2 => TimedAction::Accept {
                duration_ms: r.read_i64_be()?,
            },
            3 => TimedAction::Done,
            _ => return Err(ProtocolError::InvalidField("action state")),
        };
        r.ensure_eof()?;
        let packet = Self {
            transaction_id,
            player_ref,
            action,
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_u8(self.transaction_id);
        w.write_u8(match self.action {
            TimedAction::Reject => 0,
            TimedAction::OpenCloseDoor { .. } | TimedAction::Other { .. } => 1,
            TimedAction::Accept { .. } => 2,
            TimedAction::Done => 3,
        });
        w.write_i16_be(self.player_ref);
        match &self.action {
            TimedAction::OpenCloseDoor {
                character_id,
                square,
                object_index,
            } => {
                require(*character_id >= 0, "action character")?;
                validate_target(*square, *object_index)?;
                w.write_pz_string_i16(DOOR_ACTION)?;
                w.write_pz_string_i16("")?;
                w.write_i32_be(2);
                w.write_u8(1);
                w.write_pz_string_i16("character")?;
                w.write_u8(8);
                w.write_i16_be(*character_id);
                w.write_u8(self.player_ref as u8);
                w.write_u8(1);
                w.write_pz_string_i16("item")?;
                w.write_u8(7);
                w.write_bool(true);
                w.write_i16_be(*object_index);
                w.write_i32_be(square.x);
                w.write_i32_be(square.y);
                w.write_i8(square.z);
            }
            TimedAction::Other { name, arguments } => {
                require(!name.is_empty() && name != DOOR_ACTION, "other action name")?;
                check_limit("action name", name.len(), MAX_NAME)?;
                w.write_pz_string_i16(name)?;
                check_limit(
                    "action arguments",
                    arguments.len(),
                    MAX_ACTION_BYTES - w.len(),
                )?;
                read_arguments(arguments, self.player_ref, false)?;
                w.write_bytes(arguments);
            }
            TimedAction::Accept { duration_ms } => w.write_i64_be(*duration_ms),
            TimedAction::Done | TimedAction::Reject => (),
        }
        Ok(frame(packet_id::NET_TIMED_ACTION, w))
    }
}

/// Single IsoDoor (0x0011). Garage groups have a different trailing structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncIsoObjectPacket {
    pub square: SquareCoord,
    pub object_index: i16,
    pub is_open: bool,
    pub locked: bool,
    pub locked_by_key: bool,
    pub locked_by_padlock: bool,
    pub is_destroyed: bool,
    pub health: i32,
    pub curtain_flags: u16,
}

impl SyncIsoObjectPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let square = SquareCoord {
            x: r.read_i32_be()?,
            y: r.read_i32_be()?,
            z: i8::try_from(r.read_i32_be()?).map_err(|_| ProtocolError::InvalidField("door z"))?,
        };
        let object_index = i16::from(r.read_i8()?);
        validate_target(square, object_index)?;
        require(r.read_bool()? && r.read_u16_be()? == 0x11, "door sync type")?;
        let door = Self {
            square,
            object_index,
            is_open: r.read_bool()?,
            locked: r.read_bool()?,
            locked_by_key: r.read_bool()?,
            locked_by_padlock: r.read_bool()?,
            is_destroyed: r.read_bool()?,
            health: r.read_i32_be()?,
            curtain_flags: r.read_u16_be()?,
        };
        require(!r.read_bool()?, "garage group")?;
        r.ensure_eof()?;
        Ok(door)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        validate_target(self.square, self.object_index)?;
        let mut w = PacketWriter::with_capacity(28);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i32_be(i32::from(self.square.z));
        w.write_i8(self.object_index as i8);
        w.write_bool(true);
        w.write_u16_be(0x11);
        w.write_bool(self.is_open);
        w.write_bool(self.locked);
        w.write_bool(self.locked_by_key);
        w.write_bool(self.locked_by_padlock);
        w.write_bool(self.is_destroyed);
        w.write_i32_be(self.health);
        w.write_u16_be(self.curtain_flags);
        w.write_bool(false);
        Ok(frame(packet_id::SYNC_ISO_OBJECT, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOOR: &[u8] = b"\x05\x01\0\x02\0\x0fISOpenCloseDoor\0\0\0\0\0\x02\
        \x01\0\x09character\x08\0\x02\x02\x01\0\x04item\x07\x01\0\x06\0\0\0\x23\0\0\0\x40\xff";

    #[test]
    fn nested_player_id_is_independent_of_the_local_slot() {
        let mut second = DOOR.to_vec();
        second[3] = 0;
        second[41] = 7;
        second[42] = 0;
        let packet = NetTimedActionPacket::decode(&second).unwrap();
        assert_eq!(packet.encode().unwrap().payload.as_ref(), second);
    }

    #[test]
    fn door_request_checks_character_and_target() {
        let packet = NetTimedActionPacket::decode(DOOR).unwrap();
        assert_eq!(packet.transaction_id, 5);
        assert_eq!(packet.player_ref, 2);
        assert_eq!(
            packet.action,
            TimedAction::OpenCloseDoor {
                character_id: 2,
                square: SquareCoord {
                    x: 35,
                    y: 64,
                    z: -1
                },
                object_index: 6,
            }
        );
        let wire = packet.encode().unwrap().encode();
        assert_eq!(&wire[..3], &[0x86, 0, 122]);
        assert_eq!(&wire[3..], DOOR);
        for n in 0..DOOR.len() {
            assert!(NetTimedActionPacket::decode(&DOOR[..n]).is_err());
        }
        for (i, bad) in [
            (1, 4),
            (3, 4),
            (4, 255),
            (6, 255),
            (22, 1),
            (23, 255),
            (26, 3),
            (27, 0),
            (30, 0),
            (39, 7),
            (40, 255),
            (42, 1),
            (46, 0),
            (50, 8),
            (51, 0),
            (52, 255),
            (62, 32),
        ] {
            let mut body = DOOR.to_vec();
            body[i] = bad;
            assert!(NetTimedActionPacket::decode(&body).is_err(), "byte {i}");
        }
        assert!(NetTimedActionPacket::decode(&[DOOR, &[0]].concat()).is_err());
    }

    #[test]
    fn other_actions_cannot_become_door_requests() {
        let other = b"\x03\x01\0\0\0\x07ISOther\0\0\0\0\0\x02\
            \x01\0\x09character\x08\0\0\0\x01\0\x04item\x07\x01\0\x01\0\0\0\x01\0\0\0\x02\0";
        let packet = NetTimedActionPacket::decode(other).unwrap();
        assert!(matches!(packet.action, TimedAction::Other { .. }));
        assert_eq!(packet.encode().unwrap().payload.as_ref(), other);
        for n in 0..other.len() {
            assert!(NetTimedActionPacket::decode(&other[..n]).is_err());
        }
        let mut bad = *other;
        bad[15..19].fill(255);
        assert!(NetTimedActionPacket::decode(&bad).is_err());
        assert!(NetTimedActionPacket::decode(&[0; 4097]).is_err());
    }

    #[test]
    fn only_accept_has_a_duration() {
        for (tag, action) in [
            (0, TimedAction::Reject),
            (2, TimedAction::Accept { duration_ms: -1 }),
            (3, TimedAction::Done),
        ] {
            let mut body = vec![33, tag, 0, 17];
            if tag == 2 {
                body.extend_from_slice(&(-1i64).to_be_bytes());
            }
            let packet = NetTimedActionPacket::decode(&body).unwrap();
            assert_eq!(packet.action, action);
            assert_eq!(packet.encode().unwrap().payload.as_ref(), body);
            for n in 0..body.len() {
                assert!(NetTimedActionPacket::decode(&body[..n]).is_err());
            }
            body.push(0);
            assert!(NetTimedActionPacket::decode(&body).is_err());
        }
    }

    #[test]
    fn sync_accepts_only_single_doors_and_preserves_flags() {
        let body = [
            0, 0, 0, 20, 0, 0, 0, 30, 255, 255, 255, 255, 5, 1, 0, 17, 1, 0, 1, 0, 0, 0, 0, 1, 23,
            255, 255, 0,
        ];
        let door = SyncIsoObjectPacket::decode(&body).unwrap();
        assert!(door.is_open && !door.locked && door.locked_by_key);
        assert_eq!(door.square.z, -1);
        assert_eq!(door.health, 279);
        let frame = door.encode().unwrap();
        assert_eq!(frame.id.0, 197);
        assert_eq!(frame.payload.as_ref(), body);
        for n in 0..body.len() {
            assert!(SyncIsoObjectPacket::decode(&body[..n]).is_err());
        }
        for (i, bad) in [(8, 0), (12, 255), (13, 0), (15, 26), (16, 2), (27, 1)] {
            let mut invalid = body;
            invalid[i] = bad;
            assert!(SyncIsoObjectPacket::decode(&invalid).is_err());
        }
        assert!(SyncIsoObjectPacket::decode(&[&body[..], &[0]].concat()).is_err());
    }
}
