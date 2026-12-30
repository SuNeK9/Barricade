use bytes::{Bytes, BytesMut};

use crate::{PacketLimits, ProtocolError};

#[derive(Debug)]
pub struct PacketReader<'a> {
    buf: &'a [u8],
    cursor: usize,
    limits: PacketLimits,
}

impl<'a> PacketReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self::with_limits(buf, PacketLimits::default())
    }

    pub fn with_limits(buf: &'a [u8], limits: PacketLimits) -> Self {
        Self {
            buf,
            cursor: 0,
            limits,
        }
    }

    pub fn position(&self) -> usize {
        self.cursor
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub fn ensure_eof(&self) -> Result<(), ProtocolError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(ProtocolError::TrailingBytes {
                count: self.remaining(),
            })
        }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], ProtocolError> {
        let bytes = self.buf[self.cursor..]
            .first_chunk()
            .ok_or(ProtocolError::UnexpectedEof {
                needed: N,
                remaining: self.remaining(),
            })?;
        self.cursor += N;
        Ok(*bytes)
    }

    pub fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            n => Err(ProtocolError::InvalidBool(n)),
        }
    }

    pub fn check_collection_len(&self, len: usize) -> Result<(), ProtocolError> {
        check_limit("collection", len, self.limits.max_collection_len)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ProtocolError> {
        let bytes = self.buf[self.cursor..]
            .get(..len)
            .ok_or(ProtocolError::UnexpectedEof {
                needed: len,
                remaining: self.remaining(),
            })?;
        self.cursor += len;
        Ok(bytes)
    }

    pub fn read_bytes_exact(&mut self, len: usize) -> Result<&'a [u8], ProtocolError> {
        check_limit("bytes", len, self.limits.max_bytes_len)?;
        self.take(len)
    }

    pub fn read_bytes_u16_be(&mut self) -> Result<&'a [u8], ProtocolError> {
        let len = self.read_u16_be()?;
        self.read_bytes_exact(usize::from(len))
    }

    pub fn read_bytes_u32_be(&mut self) -> Result<&'a [u8], ProtocolError> {
        let len = self.read_u32_be()?;
        self.read_bytes_exact(len as usize)
    }

    pub fn read_pz_string(&mut self) -> Result<String, ProtocolError> {
        self.read_string_limited(self.limits.max_string_bytes)
    }

    /// StringUTF: 42.23.0 Login, SpawnRegion, RequestData, RadioServerData and
    /// CreatePlayer use BE byte lengths. No negative sentinel was observed.
    /// Use the nonnegative subset of the archived Java short format.
    pub fn read_pz_string_i16(&mut self) -> Result<String, ProtocolError> {
        self.read_string_limited(i16::MAX as usize)
    }

    pub(crate) fn read_string_limited(&mut self, max: usize) -> Result<String, ProtocolError> {
        let len = usize::from(self.read_u16_be()?);
        check_limit("string", len, max.min(self.limits.max_string_bytes))?;
        let text = str::from_utf8(self.take(len)?).map_err(|_| ProtocolError::InvalidUtf8)?;
        Ok(text.to_owned())
    }

    pub fn read_remaining(&mut self) -> &'a [u8] {
        let rest = &self.buf[self.cursor..];
        self.cursor = self.buf.len();
        rest
    }
}

pub(crate) fn check_limit(kind: &'static str, len: usize, max: usize) -> Result<(), ProtocolError> {
    if len > max {
        return Err(ProtocolError::LimitExceeded { kind, len, max });
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct PacketWriter(BytesMut);

impl PacketWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self(BytesMut::with_capacity(cap))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn finish(self) -> Bytes {
        self.0.freeze()
    }

    pub fn write_bool(&mut self, value: bool) {
        self.write_u8(u8::from(value));
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn write_prefixed(&mut self, bytes: &[u8], kind: &'static str) -> Result<(), ProtocolError> {
        let len = u16::try_from(bytes.len()).map_err(|_| ProtocolError::LimitExceeded {
            kind,
            len: bytes.len(),
            max: usize::from(u16::MAX),
        })?;
        self.write_u16_be(len);
        self.write_bytes(bytes);
        Ok(())
    }

    pub fn write_bytes_u16_be(&mut self, bytes: &[u8]) -> Result<(), ProtocolError> {
        self.write_prefixed(bytes, "bytes")
    }

    pub fn write_pz_string(&mut self, text: &str) -> Result<(), ProtocolError> {
        self.write_prefixed(text.as_bytes(), "string")
    }

    pub fn write_pz_string_i16(&mut self, text: &str) -> Result<(), ProtocolError> {
        check_limit("StringUTF", text.len(), i16::MAX as usize)?;
        self.write_pz_string(text)
    }
}

macro_rules! primitives {
    ($($read:ident, $write:ident, $ty:ty, $from:ident, $to:ident;)+) => {
        impl PacketReader<'_> {
            $(pub fn $read(&mut self) -> Result<$ty, ProtocolError> {
                Ok(<$ty>::$from(self.array()?))
            })+
        }
        impl PacketWriter {
            $(pub fn $write(&mut self, value: $ty) {
                self.write_bytes(&value.$to());
            })+
        }
    };
}

primitives! {
    read_u8, write_u8, u8, from_be_bytes, to_be_bytes;
    read_i8, write_i8, i8, from_be_bytes, to_be_bytes;
    read_u16_be, write_u16_be, u16, from_be_bytes, to_be_bytes;
    read_i16_be, write_i16_be, i16, from_be_bytes, to_be_bytes;
    read_u32_be, write_u32_be, u32, from_be_bytes, to_be_bytes;
    read_i32_be, write_i32_be, i32, from_be_bytes, to_be_bytes;
    read_u64_be, write_u64_be, u64, from_be_bytes, to_be_bytes;
    read_i64_be, write_i64_be, i64, from_be_bytes, to_be_bytes;
    read_f32_be, write_f32_be, f32, from_be_bytes, to_be_bytes;
    read_f64_be, write_f64_be, f64, from_be_bytes, to_be_bytes;
    read_u16_le, write_u16_le, u16, from_le_bytes, to_le_bytes;
    read_i16_le, write_i16_le, i16, from_le_bytes, to_le_bytes;
    read_u32_le, write_u32_le, u32, from_le_bytes, to_le_bytes;
    read_i32_le, write_i32_le, i32, from_le_bytes, to_le_bytes;
    read_u64_le, write_u64_le, u64, from_le_bytes, to_le_bytes;
    read_f32_le, write_f32_le, f32, from_le_bytes, to_le_bytes;
}
