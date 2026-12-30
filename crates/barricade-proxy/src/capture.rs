//! Compact binary `.barricadecap` v1 capture format reader and writer.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use barricade_core::{BuildVersion, PacketDirection};
use thiserror::Error;

/// File magic for `.barricadecap` v1 captures (8 bytes).
pub const BARRICADECAP_MAGIC: [u8; 8] = *b"BARRCAP1";

/// Format version encoded in `.barricadecap` headers.
pub const BARRICADECAP_VERSION: u16 = 1;

/// Fixed size of the `.barricadecap` v1 file header in bytes.
pub const BARRICADECAP_HEADER_BYTES: usize = 32;

/// Fixed size of each per-datagram record header in bytes.
pub const BARRICADECAP_RECORD_HEADER_BYTES: usize = 14;

/// Maximum single UDP datagram payload accepted when reading or writing `.barricadecap`.
pub const MAX_CAPTURE_DATAGRAM_BYTES: usize = 65_536;

/// Errors returned by `.barricadecap` reading/writing, relay setup, and inspection.
#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid CLI arguments: {0}")]
    InvalidArgs(String),
    #[error("invalid .barricadecap file magic")]
    InvalidMagic,
    #[error("unsupported .barricadecap format version: {0}")]
    UnsupportedVersion(u16),
    #[error("corrupt .barricadecap capture: {0}")]
    CorruptCapture(&'static str),
    #[error("truncated record at end of .barricadecap capture")]
    TruncatedCapture,
    #[error("capture datagram payload exceeds maximum limit ({0} > {MAX_CAPTURE_DATAGRAM_BYTES})")]
    DatagramTooLarge(usize),
}

/// Identifies whether a captured datagram traversed the primary or auxiliary UDP port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum PortTag {
    Primary = 0,
    Aux = 1,
}

impl PortTag {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Primary => "pri",
            Self::Aux => "aux",
        }
    }

    pub fn from_u8(raw: u8) -> Result<Self, ProxyError> {
        match raw {
            0 => Ok(Self::Primary),
            1 => Ok(Self::Aux),
            _ => Err(ProxyError::CorruptCapture("invalid port_tag byte")),
        }
    }
}

/// File header written once at the start of every `.barricadecap` v1 file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureHeader {
    pub format_version: u16,
    pub target_build: BuildVersion,
    pub start_unix_us: u64,
    pub primary_listen_port: u16,
    pub primary_upstream_port: u16,
    pub aux_listen_port: u16,
    pub aux_upstream_port: u16,
}

impl CaptureHeader {
    #[must_use]
    pub fn encode(&self) -> [u8; BARRICADECAP_HEADER_BYTES] {
        let mut buf = [0u8; BARRICADECAP_HEADER_BYTES];
        buf[0..8].copy_from_slice(&BARRICADECAP_MAGIC);
        buf[8..10].copy_from_slice(&self.format_version.to_le_bytes());
        buf[10..12].copy_from_slice(&self.target_build.major.to_le_bytes());
        buf[12..14].copy_from_slice(&self.target_build.minor.to_le_bytes());
        buf[14..16].copy_from_slice(&self.target_build.patch.to_le_bytes());
        buf[16..24].copy_from_slice(&self.start_unix_us.to_le_bytes());
        buf[24..26].copy_from_slice(&self.primary_listen_port.to_le_bytes());
        buf[26..28].copy_from_slice(&self.primary_upstream_port.to_le_bytes());
        buf[28..30].copy_from_slice(&self.aux_listen_port.to_le_bytes());
        buf[30..32].copy_from_slice(&self.aux_upstream_port.to_le_bytes());
        buf
    }

    pub fn decode(bytes: &[u8; BARRICADECAP_HEADER_BYTES]) -> Result<Self, ProxyError> {
        if bytes[0..8] != BARRICADECAP_MAGIC {
            return Err(ProxyError::InvalidMagic);
        }
        let format_version = read_u16_le(bytes, 8)?;
        if format_version != BARRICADECAP_VERSION {
            return Err(ProxyError::UnsupportedVersion(format_version));
        }
        let major = read_u16_le(bytes, 10)?;
        let minor = read_u16_le(bytes, 12)?;
        let patch = read_u16_le(bytes, 14)?;
        let start_unix_us = read_u64_le(bytes, 16)?;
        let primary_listen_port = read_u16_le(bytes, 24)?;
        let primary_upstream_port = read_u16_le(bytes, 26)?;
        let aux_listen_port = read_u16_le(bytes, 28)?;
        let aux_upstream_port = read_u16_le(bytes, 30)?;

        Ok(Self {
            format_version,
            target_build: BuildVersion::new(major, minor, patch),
            start_unix_us,
            primary_listen_port,
            primary_upstream_port,
            aux_listen_port,
            aux_upstream_port,
        })
    }
}

/// One raw UDP datagram stored in a `.barricadecap` v1 file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub payload: Vec<u8>,
}

/// Buffered streaming writer for `.barricadecap` v1 files.
pub struct CaptureWriter {
    writer: BufWriter<File>,
}

impl CaptureWriter {
    /// Creates parent directories if needed, creates the capture file, and writes its header.
    pub fn create(path: &Path, header: &CaptureHeader) -> Result<Self, ProxyError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        writer.write_all(&header.encode())?;
        writer.flush()?;
        Ok(Self { writer })
    }

    /// Appends one raw datagram record to the buffered writer.
    pub fn write_record(&mut self, record: &CaptureRecord) -> Result<(), ProxyError> {
        if record.payload.len() > MAX_CAPTURE_DATAGRAM_BYTES {
            return Err(ProxyError::DatagramTooLarge(record.payload.len()));
        }
        let payload_len = u32::try_from(record.payload.len())
            .map_err(|_| ProxyError::DatagramTooLarge(record.payload.len()))?;
        let dir_byte = match record.direction {
            PacketDirection::ClientToServer => 0u8,
            PacketDirection::ServerToClient => 1u8,
        };

        let mut meta = [0u8; BARRICADECAP_RECORD_HEADER_BYTES];
        meta[0..8].copy_from_slice(&record.delta_us.to_le_bytes());
        meta[8] = record.port_tag as u8;
        meta[9] = dir_byte;
        meta[10..14].copy_from_slice(&payload_len.to_le_bytes());

        self.writer.write_all(&meta)?;
        self.writer.write_all(&record.payload)?;
        Ok(())
    }

    /// Flushes buffered writes to the operating system.
    pub fn flush(&mut self) -> Result<(), ProxyError> {
        self.writer.flush()?;
        Ok(())
    }

    /// Flushes buffered writes and fsyncs the underlying capture file.
    pub fn finish(mut self) -> Result<(), ProxyError> {
        self.writer.flush()?;
        self.writer.get_ref().sync_all()?;
        Ok(())
    }
}

/// Streaming reader for `.barricadecap` v1 files with strict payload bounds.
pub struct CaptureReader {
    header: CaptureHeader,
    reader: BufReader<File>,
}

impl CaptureReader {
    /// Opens an existing `.barricadecap` file and validates its 32-byte header.
    pub fn open(path: &Path) -> Result<Self, ProxyError> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut raw_header = [0u8; BARRICADECAP_HEADER_BYTES];
        reader.read_exact(&mut raw_header).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                ProxyError::TruncatedCapture
            } else {
                ProxyError::Io(err)
            }
        })?;
        let header = CaptureHeader::decode(&raw_header)?;
        Ok(Self { header, reader })
    }

    #[must_use]
    pub const fn header(&self) -> &CaptureHeader {
        &self.header
    }

    /// Reads the next datagram record or returns `Ok(None)` at clean EOF.
    pub fn next_record(&mut self) -> Result<Option<CaptureRecord>, ProxyError> {
        let mut meta = [0u8; BARRICADECAP_RECORD_HEADER_BYTES];
        let mut read_so_far = 0usize;
        while read_so_far < BARRICADECAP_RECORD_HEADER_BYTES {
            let Some(dst) = meta.get_mut(read_so_far..) else {
                return Err(ProxyError::CorruptCapture("record header bounds"));
            };
            let n = self.reader.read(dst)?;
            if n == 0 {
                if read_so_far == 0 {
                    return Ok(None);
                }
                return Err(ProxyError::TruncatedCapture);
            }
            read_so_far += n;
        }

        let delta_us = read_u64_le(&meta, 0)?;
        let port_tag = PortTag::from_u8(meta[8])?;
        let direction = match meta[9] {
            0 => PacketDirection::ClientToServer,
            1 => PacketDirection::ServerToClient,
            _ => return Err(ProxyError::CorruptCapture("invalid direction byte")),
        };
        let payload_len = usize::try_from(read_u32_le(&meta, 10)?)
            .map_err(|_| ProxyError::CorruptCapture("payload_len overflow"))?;
        if payload_len > MAX_CAPTURE_DATAGRAM_BYTES {
            return Err(ProxyError::DatagramTooLarge(payload_len));
        }

        let mut payload = vec![0u8; payload_len];
        self.reader.read_exact(&mut payload).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                ProxyError::TruncatedCapture
            } else {
                ProxyError::Io(err)
            }
        })?;

        Ok(Some(CaptureRecord {
            delta_us,
            port_tag,
            direction,
            payload,
        }))
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, ProxyError> {
    let end = offset
        .checked_add(2)
        .ok_or(ProxyError::CorruptCapture("offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or(ProxyError::CorruptCapture("unexpected EOF"))?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| ProxyError::CorruptCapture("u16 conversion"))?;
    Ok(u16::from_le_bytes(arr))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, ProxyError> {
    let end = offset
        .checked_add(4)
        .ok_or(ProxyError::CorruptCapture("offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or(ProxyError::CorruptCapture("unexpected EOF"))?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| ProxyError::CorruptCapture("u32 conversion"))?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, ProxyError> {
    let end = offset
        .checked_add(8)
        .ok_or(ProxyError::CorruptCapture("offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or(ProxyError::CorruptCapture("unexpected EOF"))?;
    let arr: [u8; 8] = slice
        .try_into()
        .map_err(|_| ProxyError::CorruptCapture("u64 conversion"))?;
    Ok(u64::from_le_bytes(arr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barricadecap_header_and_records_roundtrip() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "barricadecap_roundtrip_{}_{}.barricadecap",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let header = CaptureHeader {
            format_version: BARRICADECAP_VERSION,
            target_build: BuildVersion::PZ_42_23,
            start_unix_us: 1_700_000_000_123_456,
            primary_listen_port: 16265,
            primary_upstream_port: 16261,
            aux_listen_port: 16266,
            aux_upstream_port: 16262,
        };
        let records = vec![
            CaptureRecord {
                delta_us: 100,
                port_tag: PortTag::Primary,
                direction: PacketDirection::ClientToServer,
                payload: vec![0x01, 0x02, 0x03],
            },
            CaptureRecord {
                delta_us: 250_000,
                port_tag: PortTag::Aux,
                direction: PacketDirection::ServerToClient,
                payload: vec![0x86, 0x00, 0x01, 0xFF],
            },
        ];

        {
            let mut writer = CaptureWriter::create(&path, &header).unwrap();
            for rec in &records {
                writer.write_record(rec).unwrap();
            }
            writer.finish().unwrap();
        }

        let mut reader = CaptureReader::open(&path).unwrap();
        assert_eq!(*reader.header(), header);
        let mut read_back = Vec::new();
        while let Some(rec) = reader.next_record().unwrap() {
            read_back.push(rec);
        }
        assert_eq!(read_back, records);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn barricadecap_rejects_oversized_payload_on_read() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "barricadecap_oversized_{}_{}.barricadecap",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let header = CaptureHeader {
            format_version: BARRICADECAP_VERSION,
            target_build: BuildVersion::PZ_42_23,
            start_unix_us: 1,
            primary_listen_port: 16265,
            primary_upstream_port: 16261,
            aux_listen_port: 0,
            aux_upstream_port: 0,
        };
        let mut raw = Vec::new();
        raw.extend_from_slice(&header.encode());
        raw.extend_from_slice(&0u64.to_le_bytes()); // delta_us
        raw.push(0); // primary
        raw.push(0); // c2s
        raw.extend_from_slice(&((MAX_CAPTURE_DATAGRAM_BYTES as u32) + 1).to_le_bytes());
        fs::write(&path, &raw).unwrap();

        let mut reader = CaptureReader::open(&path).unwrap();
        assert!(matches!(
            reader.next_record(),
            Err(ProxyError::DatagramTooLarge(_))
        ));

        let _ = fs::remove_file(&path);
    }
}
