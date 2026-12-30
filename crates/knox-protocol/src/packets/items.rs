use bytes::Bytes;
use knox_core::SquareCoord;

use super::{ItemWireSpec, encode_inventory_item, frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_ADD_BYTES: usize = 65536;
const MAX_REMOVE_BYTES: usize = 4096;
const MAX_ITEMS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerId {
    Ground(SquareCoord),
    Floor {
        square: SquareCoord,
        object_index: i16,
    },
    ObjectContainer {
        square: SquareCoord,
        object_index: i16,
        container_index: i16,
    },
    PlayerInventory(i16),
}

impl ContainerId {
    fn validate(self) -> Result<(), ProtocolError> {
        let valid = match self {
            Self::PlayerInventory(id) => id >= 0,
            Self::Ground(square) => SquareCoord::is_valid_z(square.z),
            Self::Floor {
                square,
                object_index,
            } => SquareCoord::is_valid_z(square.z) && object_index >= 0,
            Self::ObjectContainer {
                square,
                object_index,
                container_index,
            } => SquareCoord::is_valid_z(square.z) && object_index >= 0 && container_index >= 0,
        };
        require(valid, "container reference")
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        Self::read_kind(r.read_u8()?, r)
    }

    fn read_kind(kind: u8, r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let container = match kind {
            1 | 4 | 9 => {
                let square = SquareCoord {
                    x: r.read_i32_be()?,
                    y: r.read_i32_be()?,
                    z: r.read_i8()?,
                };
                if kind == 9 {
                    require(r.read_u8()? == 0, "ground flags")?;
                    Self::Ground(square)
                } else if kind == 1 {
                    Self::Floor {
                        square,
                        object_index: r.read_i16_be()?,
                    }
                } else {
                    Self::ObjectContainer {
                        square,
                        object_index: r.read_i16_be()?,
                        container_index: r.read_i16_be()?,
                    }
                }
            }
            7 => Self::PlayerInventory(r.read_i16_be()?),
            _ => return Err(ProtocolError::InvalidField("container type")),
        };
        container.validate()?;
        Ok(container)
    }

    fn write(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        self.validate()?;
        match self {
            Self::PlayerInventory(id) => {
                w.write_u8(7);
                w.write_i16_be(id);
            }
            Self::Ground(square)
            | Self::Floor { square, .. }
            | Self::ObjectContainer { square, .. } => {
                let (kind, object) = match self {
                    Self::Floor { object_index, .. } => (1, Some(object_index)),
                    Self::ObjectContainer { object_index, .. } => (4, Some(object_index)),
                    _ => (9, None),
                };
                w.write_u8(kind);
                w.write_i32_be(square.x);
                w.write_i32_be(square.y);
                w.write_i8(square.z);
                if let Some(index) = object {
                    w.write_i16_be(index);
                } else {
                    w.write_u8(0);
                }
                if let Self::ObjectContainer {
                    container_index, ..
                } = self
                {
                    w.write_i16_be(container_index);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestItemsForContainerPacket {
    pub player_id: i16,
    pub container: ContainerId,
}

impl RequestItemsForContainerPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.player_id >= 0 && !matches!(self.container, ContainerId::PlayerInventory(_)),
            "container request",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let request = Self {
            player_id: r.read_i16_be()?,
            container: ContainerId::read(&mut r)?,
        };
        r.ensure_eof()?;
        request.validate()?;
        Ok(request)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        self.container.write(&mut w)?;
        Ok(frame(packet_id::REQUEST_ITEMS_FOR_CONTAINER, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemTransfer {
    pub transaction_id: u8,
    pub player_id: i16,
    pub item_id: i32,
    pub source: ContainerId,
    pub destination: ContainerId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemTransactionPacket {
    Request(ItemTransfer),
    Accept {
        transfer: ItemTransfer,
        duration_ms: i64,
    },
    Done {
        transfer: ItemTransfer,
        duration_ms: i64,
    },
    /// Two-byte cancellation in the server contract; no Reject in the M1 capture.
    Reject {
        transaction_id: u8,
    },
}

impl ItemTransfer {
    fn validate(self, request: bool) -> Result<(), ProtocolError> {
        require(self.player_id >= 0 && self.item_id > 0, "transaction IDs")?;
        require(!request || self.player_id < 4, "transaction slot")
    }
}

impl ItemTransactionPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let transaction_id = r.read_u8()?;
        let tag = r.read_u8()?;
        if tag == 0 {
            r.ensure_eof()?;
            return Ok(Self::Reject { transaction_id });
        }
        let player_id = r.read_i16_be()?;
        require(r.read_u32_be()? == 1, "transaction flags or missing item")?;
        let transfer = ItemTransfer {
            transaction_id,
            player_id,
            item_id: r.read_i32_be()?,
            source: ContainerId::read(&mut r)?,
            destination: ContainerId::read(&mut r)?,
        };
        transfer.validate(tag == 1)?;
        let packet = match (tag, r.read_u8()?) {
            (1, 0) => Self::Request(transfer),
            (2 | 3, 4) => {
                let duration_ms = r.read_i64_be()?;
                require(duration_ms >= 0, "transaction duration")?;
                if tag == 2 {
                    Self::Accept {
                        transfer,
                        duration_ms,
                    }
                } else {
                    Self::Done {
                        transfer,
                        duration_ms,
                    }
                }
            }
            _ => return Err(ProtocolError::InvalidField("transaction state or result")),
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        let (tag, transfer, duration) = match *self {
            Self::Request(transfer) => (1, transfer, None),
            Self::Accept {
                transfer,
                duration_ms,
            } => (2, transfer, Some(duration_ms)),
            Self::Done {
                transfer,
                duration_ms,
            } => (3, transfer, Some(duration_ms)),
            Self::Reject { transaction_id } => {
                w.write_bytes(&[transaction_id, 0]);
                return Ok(frame(packet_id::ITEM_TRANSACTION, w));
            }
        };
        transfer.validate(tag == 1)?;
        w.write_u8(transfer.transaction_id);
        w.write_u8(tag);
        w.write_i16_be(transfer.player_id);
        w.write_u32_be(1);
        w.write_i32_be(transfer.item_id);
        transfer.source.write(&mut w)?;
        transfer.destination.write(&mut w)?;
        if let Some(duration) = duration {
            require(duration >= 0, "transaction duration")?;
            w.write_u8(4);
            w.write_i64_be(duration);
        } else {
            w.write_u8(0);
        }
        Ok(frame(packet_id::ITEM_TRANSACTION, w))
    }
}

fn read_ids(r: &mut PacketReader<'_>, count: usize) -> Result<Vec<i32>, ProtocolError> {
    check_limit("item IDs", count, MAX_ITEMS)?;
    require(count <= r.remaining() / 4, "item ID count")?;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.read_i32_be()?;
        require(id > 0, "item ID")?;
        ids.push(id);
    }
    Ok(ids)
}

fn write_ids(w: &mut PacketWriter, ids: &[i32]) -> Result<(), ProtocolError> {
    for &id in ids {
        require(id > 0, "item ID")?;
        w.write_i32_be(id);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveInventoryItemFromContainerPacket {
    pub container: ContainerId,
    pub item_ids: Vec<i32>,
}

impl RemoveInventoryItemFromContainerPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("remove inventory", payload.len(), MAX_REMOVE_BYTES)?;
        let mut r = PacketReader::new(payload);
        let container = ContainerId::read(&mut r)?;
        let count = usize::from(r.read_u16_be()?);
        require(
            count > 0 && count * 4 == r.remaining(),
            "removed item count",
        )?;
        let item_ids = read_ids(&mut r, count)?;
        Ok(Self {
            container,
            item_ids,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        self.container.write(&mut w)?;
        require(!self.item_ids.is_empty(), "removed item count")?;
        check_limit(
            "removed item count",
            self.item_ids.len(),
            (MAX_REMOVE_BYTES - w.len() - 2) / 4,
        )?;
        w.write_u16_be(self.item_ids.len() as u16);
        write_ids(&mut w, &self.item_ids)?;
        Ok(frame(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER, w))
    }
}

/// One serialized item and IDs of identical items in its stack. The server
/// maps full_type to the connection's registry ID before constructing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryItem {
    pub item_id: i32,
    pub registry_id: i16,
    /// None leaves the default condition from the dictionary item definition.
    pub condition: Option<u8>,
    pub stack_ids: Vec<i32>,
    flags: u8,
    uses: Option<i32>,
    // Length-delimited class data is preserved only on this server-to-client path.
    fields: Bytes,
}

impl InventoryItem {
    /// HandWeapon.load reads its own 32-bit property mask after InventoryItem.
    pub fn hand_weapon(item_id: i32, registry_id: i16, condition: Option<u8>) -> Self {
        Self::minimal(item_id, registry_id, condition, true)
    }

    pub fn new(item_id: i32, registry_id: i16, condition: Option<u8>) -> Self {
        Self::minimal(item_id, registry_id, condition, false)
    }

    /// Builds a wire `InventoryItem` for any Build `42.23.0` item class via [`encode_inventory_item`].
    pub fn from_wire_spec(spec: &ItemWireSpec) -> Result<Self, ProtocolError> {
        let blob = encode_inventory_item(spec)?;
        let mut r = PacketReader::new(&blob);
        let registry_id = r.read_i16_be()?;
        require(
            registry_id >= 0 && r.read_u8()? == 0xff,
            "item registry header",
        )?;
        let item_id = r.read_i32_be()?;
        require(item_id > 0, "item ID")?;
        let flags = r.read_u8()?;
        let uses = (flags & 1 != 0).then(|| r.read_i32_be()).transpose()?;
        let condition = (flags & 4 != 0).then(|| r.read_u8()).transpose()?;
        Ok(Self {
            item_id,
            registry_id,
            condition,
            stack_ids: Vec::new(),
            flags: flags & !4,
            uses,
            fields: Bytes::copy_from_slice(r.read_remaining()),
        })
    }

    fn minimal(item_id: i32, registry_id: i16, condition: Option<u8>, weapon: bool) -> Self {
        let mut fields = PacketWriter::with_capacity(12);
        fields.write_u32_be(0x0200_2000); // minimal secondary flags, world version 253
        fields.write_u32_be(0);
        if weapon {
            fields.write_u32_be(0);
        }
        Self {
            item_id,
            registry_id,
            condition,
            stack_ids: Vec::new(),
            flags: 0x40,
            uses: None,
            fields: fields.finish(),
        }
    }

    fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let stack_count = r.read_u32_be()? as usize;
        require((1..=MAX_ITEMS).contains(&stack_count), "item stack count")?;
        let mut item = PacketReader::new(r.read_bytes_u32_be()?);
        let registry_id = item.read_i16_be()?;
        require(
            registry_id >= 0 && item.read_u8()? == 0xff,
            "item registry header",
        )?;
        let item_id = item.read_i32_be()?;
        require(item_id > 0, "item ID")?;
        let flags = item.read_u8()?;
        require(flags & 0x80 == 0, "item flags")?;
        // Minimum bytes before extended flags: ItemVisual has a mask, three
        // StringUTF lengths and six overlay counts. 0x52/53 carry four bytes.
        let prefix = match flags & !4 {
            0x00 | 0x01 | 0x40 | 0x41 => 0,
            0x08 | 0x09 | 0x48 | 0x49 => 13,
            0x52 | 0x53 => 4,
            _ => return Err(ProtocolError::InvalidField("item flags")),
        };
        let uses = (flags & 1 != 0).then(|| item.read_i32_be()).transpose()?;
        let condition = (flags & 4 != 0).then(|| item.read_u8()).transpose()?;
        let rest = item.read_remaining();
        let has_ext = (flags & 0x40) != 0;
        require(
            rest.len() >= prefix + 4 * usize::from(has_ext),
            "item fields",
        )?;
        if has_ext && matches!(flags & !4, 0x40 | 0x41 | 0x52 | 0x53) {
            let ext_mask = u32::from_be_bytes([
                rest[prefix],
                rest[prefix + 1],
                rest[prefix + 2],
                rest[prefix + 3],
            ]);
            require(ext_mask != 0, "item extended mask")?;
            let mut min_ext = 4usize;
            if ext_mask & 0x0000_2000 != 0 {
                min_ext += 4; // wetCooldown: f32
            }
            if ext_mask & 0x0002_0000 != 0 {
                min_ext += 4; // currentAmmoCount: i32
            }
            if ext_mask & 0x0020_0000 != 0 {
                min_ext += 4; // maxCapacity: i32
            }
            require(rest.len() >= prefix + min_ext, "item fields")?;
        }
        let stack_ids = read_ids(r, stack_count - 1)?;
        Ok(Self {
            item_id,
            registry_id,
            condition,
            stack_ids,
            flags: flags & !4,
            uses,
            fields: Bytes::copy_from_slice(rest),
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.item_id > 0 && self.registry_id >= 0, "item IDs")?;
        check_limit("stack IDs", self.stack_ids.len(), MAX_ITEMS - 1)?;
        let size = 8
            + 4 * usize::from(self.uses.is_some())
            + usize::from(self.condition.is_some())
            + self.fields.len();
        check_limit(
            "add inventory",
            w.len() + 8 + size + self.stack_ids.len() * 4,
            MAX_ADD_BYTES,
        )?;
        w.write_u32_be(1 + self.stack_ids.len() as u32);
        w.write_u32_be(size as u32);
        w.write_i16_be(self.registry_id);
        w.write_u8(0xff);
        w.write_i32_be(self.item_id);
        w.write_u8(self.flags | (u8::from(self.condition.is_some()) << 2));
        if let Some(uses) = self.uses {
            w.write_i32_be(uses);
        }
        if let Some(condition) = self.condition {
            w.write_u8(condition);
        }
        w.write_bytes(&self.fields);
        write_ids(w, &self.stack_ids)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddInventoryItemToContainerPacket {
    /// Only world sync can use the special 0x00 container.
    pub container: Option<ContainerId>,
    pub items: Vec<InventoryItem>,
}

impl AddInventoryItemToContainerPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("add inventory", payload.len(), MAX_ADD_BYTES)?;
        let mut r = PacketReader::new(payload);
        let container = match r.read_u8()? {
            0 => None,
            kind => Some(ContainerId::read_kind(kind, &mut r)?),
        };
        let count = usize::from(r.read_u16_be()?);
        check_limit("item entries", count, MAX_ITEMS)?;
        require(count > 0 && count <= r.remaining() / 16, "item entry count")?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(InventoryItem::read(&mut r)?);
        }
        r.ensure_eof()?;
        Ok(Self { container, items })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(!self.items.is_empty(), "item entry count")?;
        check_limit("item entries", self.items.len(), MAX_ITEMS)?;
        let mut w = PacketWriter::new();
        match self.container {
            Some(container) => container.write(&mut w)?,
            None => w.write_u8(0),
        }
        w.write_u16_be(self.items.len() as u16);
        for item in &self.items {
            item.write(&mut w)?;
        }
        Ok(frame(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJECT: [u8; 14] = [4, 0, 0, 0, 42, 0, 0, 0, 9, 255, 0, 3, 0, 1];
    const FLOOR: [u8; 12] = [1, 0, 0, 0, 42, 0, 0, 0, 9, 0, 0, 0];
    const PLAYER: [u8; 3] = [7, 0, 5];

    fn check<T>(body: &[u8], decode: fn(&[u8]) -> Result<T, ProtocolError>) -> T {
        for n in 0..body.len() {
            assert!(decode(&body[..n]).is_err(), "prefix {n}");
        }
        assert!(decode(&[body, &[0]].concat()).is_err());
        decode(body).unwrap()
    }

    #[test]
    fn fetch_only_addresses_floor_and_object_containers() {
        for target in [&FLOOR[..], &OBJECT] {
            let body = [&[0, 7][..], target].concat();
            let fetch = check(&body, RequestItemsForContainerPacket::decode);
            let frame = fetch.encode().unwrap();
            assert_eq!(frame.id.0, 134);
            assert_eq!(frame.payload.as_ref(), body);
        }
        for target in [&PLAYER[..], &[0], &[2], &[255]] {
            assert!(RequestItemsForContainerPacket::decode(&[&[0, 0], target].concat()).is_err());
        }
        for (i, bad) in [(0, 255), (11, 32), (12, 255), (14, 255)] {
            let mut body = [&[0, 0][..], &OBJECT].concat();
            body[i] = bad;
            assert!(RequestItemsForContainerPacket::decode(&body).is_err());
        }
    }

    #[test]
    fn stock_ground_drop_and_pickup_use_tag_09_without_an_object_index() {
        let body = [
            1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 7, 0, 0, 9, 0, 0, 0, 42, 0, 0, 0, 9, 0, 0, 0,
        ];
        let packet = check(&body, ItemTransactionPacket::decode);
        assert_eq!(packet.encode().unwrap().payload.as_ref(), body);
        let inventory = ContainerId::PlayerInventory(0);
        let ground = ContainerId::Ground(SquareCoord { x: 42, y: 9, z: 0 });
        let pickup = [&body[..12], &body[15..26], &body[12..15], &[0]].concat();
        for (request, source, destination) in [
            (packet, inventory, ground),
            (
                check(&pickup, ItemTransactionPacket::decode),
                ground,
                inventory,
            ),
        ] {
            assert_eq!(
                request,
                ItemTransactionPacket::Request(ItemTransfer {
                    transaction_id: 1,
                    player_id: 0,
                    item_id: 2,
                    source,
                    destination
                })
            );
        }
        assert_eq!(
            ItemTransactionPacket::decode(&pickup)
                .unwrap()
                .encode()
                .unwrap()
                .payload
                .as_ref(),
            pickup
        );
        for i in [24, 25] {
            let mut bad = body;
            bad[i] = 32;
            assert!(ItemTransactionPacket::decode(&bad).is_err());
        }
    }

    #[test]
    fn rejection_only_carries_the_transaction_id() {
        let packet = check(&[9, 0], ItemTransactionPacket::decode);
        assert_eq!(packet.encode().unwrap().payload.as_ref(), &[9, 0]);
    }

    #[test]
    fn transactions_keep_both_containers_and_server_duration() {
        let transfer = ItemTransfer {
            transaction_id: 3,
            player_id: 1,
            item_id: 258,
            source: ContainerId::ObjectContainer {
                square: SquareCoord { x: 42, y: 9, z: -1 },
                object_index: 3,
                container_index: 1,
            },
            destination: ContainerId::PlayerInventory(5),
        };
        for (tag, expected) in [
            (1, ItemTransactionPacket::Request(transfer)),
            (
                2,
                ItemTransactionPacket::Accept {
                    transfer,
                    duration_ms: 300,
                },
            ),
            (
                3,
                ItemTransactionPacket::Done {
                    transfer,
                    duration_ms: 300,
                },
            ),
        ] {
            let mut body = vec![3, tag, 0, 1, 0, 0, 0, 1, 0, 0, 1, 2];
            body.extend(OBJECT);
            body.extend(PLAYER);
            if tag == 1 {
                body.push(0);
            } else {
                body.push(4);
                body.extend(300i64.to_be_bytes());
            }
            let packet = check(&body, ItemTransactionPacket::decode);
            assert_eq!(packet, expected);
            let frame = packet.encode().unwrap();
            assert_eq!(frame.id.0, 120);
            assert_eq!(frame.payload.as_ref(), body);
            for i in [1, 4, 7, 12, 26, 27, 29] {
                let mut bad = body.clone();
                bad[i] = 255;
                assert!(ItemTransactionPacket::decode(&bad).is_err(), "byte {i}");
            }
        }
    }

    #[test]
    fn removal_validates_count_before_allocating() {
        let body = [7, 0, 1, 0, 2, 0, 0, 0, 9, 0, 0, 0, 20];
        let packet = check(&body, RemoveInventoryItemFromContainerPacket::decode);
        assert_eq!(packet.item_ids, [9, 20]);
        let frame = packet.encode().unwrap();
        assert_eq!(frame.id.0, 126);
        assert_eq!(frame.payload.as_ref(), body);
        for count in [[0, 0], [255, 255]] {
            assert!(
                RemoveInventoryItemFromContainerPacket::decode(&[&PLAYER[..], &count].concat())
                    .is_err()
            );
        }
    }

    #[test]
    fn minimal_items_use_the_dictionary_and_optional_condition() {
        for condition in [None, Some(0), Some(80)] {
            let packet = AddInventoryItemToContainerPacket {
                container: Some(ContainerId::PlayerInventory(5)),
                items: vec![InventoryItem::new(25, 300, condition)],
            };
            let mut body = vec![
                7, 0, 5, 0, 1, 0, 0, 0, 1, 0, 0, 0, 16, 1, 44, 255, 0, 0, 0, 25,
            ];
            if let Some(value) = condition {
                body[12] = 17;
                body.extend([0x44, value]);
            } else {
                body.push(0x40);
            }
            body.extend(0x0200_2000u32.to_be_bytes());
            body.extend(0u32.to_be_bytes());
            let frame = packet.encode().unwrap();
            assert_eq!(frame.id.0, 125);
            assert_eq!(frame.payload.as_ref(), body);
            assert_eq!(
                check(&body, AddInventoryItemToContainerPacket::decode),
                packet
            );
            for (i, bad) in [
                (3, 255),
                (5, 255),
                (8, 0),
                (9, 128),
                (12, 7),
                (13, 255),
                (15, 0),
                (20, 0x80),
            ] {
                let mut invalid = body.clone();
                invalid[i] = bad;
                assert!(
                    AddInventoryItemToContainerPacket::decode(&invalid).is_err(),
                    "byte {i}"
                );
            }
        }
    }

    #[test]
    fn minimal_items_cannot_claim_extra_variable_length_fields() {
        let frame = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(1)),
            items: vec![InventoryItem::new(1, 0, None)],
        }
        .encode()
        .unwrap();
        for flags in [0x41, 0x42, 0x44, 0x48, 0x52, 0xff] {
            let mut body = frame.payload.to_vec();
            body[20] = flags;
            assert!(
                AddInventoryItemToContainerPacket::decode(&body).is_err(),
                "flags {flags:#x}"
            );
        }
    }

    #[test]
    fn stack_ids_follow_the_length_delimited_item() {
        let mut item = InventoryItem::new(25, 1, None);
        item.stack_ids = vec![26, 27];
        let packet = AddInventoryItemToContainerPacket {
            container: None,
            items: vec![item, InventoryItem::new(30, 2, Some(10))],
        };
        let frame = packet.encode().unwrap();
        assert_eq!(&frame.payload[..7], &[0, 0, 2, 0, 0, 0, 3]);
        assert_eq!(&frame.payload[27..35], &[0, 0, 0, 26, 0, 0, 0, 27]);
        assert_eq!(
            check(&frame.payload, AddInventoryItemToContainerPacket::decode),
            packet
        );
        let mut invalid = packet;
        invalid.items[0].registry_id = -1;
        assert!(invalid.encode().is_err());
    }
}
