//! `.knoxcap` v1 passive RakNet analyzer and report formatter.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;
use clap::ValueEnum;
use knox_core::PacketDirection;
use knox_raknet::{
    ConnectedControlPacket, DecodedDatagram, DecodedMessage, ID_USER_PACKET_ENUM, OfflinePacket,
    PassiveDecoderStats, PassiveRakNetDecoder, RakNetConfig,
};

use crate::capture::{CaptureHeader, CaptureReader, PortTag, ProxyError};

/// Direction filter for `knox-proxy inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum DirectionFilter {
    #[default]
    Both,
    C2s,
    S2c,
}

impl DirectionFilter {
    #[must_use]
    pub const fn matches(self, dir: PacketDirection) -> bool {
        match self {
            Self::Both => true,
            Self::C2s => matches!(dir, PacketDirection::ClientToServer),
            Self::S2c => matches!(dir, PacketDirection::ServerToClient),
        }
    }
}

/// CLI / API options controlling capture inspection output.
#[derive(Debug, Clone)]
pub struct InspectOptions {
    pub summary: bool,
    pub timeline: bool,
    pub raw_udp: bool,
    pub packet_id: Option<u16>,
    pub direction: DirectionFilter,
    pub hex: bool,
    pub max_hex_bytes: usize,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            summary: true,
            timeline: false,
            raw_udp: false,
            packet_id: None,
            direction: DirectionFilter::Both,
            hex: false,
            max_hex_bytes: 64,
        }
    }
}

impl InspectOptions {
    /// Summary is shown if explicitly requested or when neither `--timeline` nor `--raw-udp` is set.
    #[must_use]
    pub const fn show_summary(&self) -> bool {
        self.summary || (!self.timeline && !self.raw_udp)
    }
}

/// Per-ID frequency and payload size statistics for Project Zomboid `0x86` user packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PzPacketStats {
    pub count: u64,
    pub min_len: usize,
    pub max_len: usize,
    pub total_len: u64,
}

impl PzPacketStats {
    fn record(&mut self, len: usize) {
        self.count = self.count.saturating_add(1);
        self.min_len = self.min_len.min(len);
        self.max_len = self.max_len.max(len);
        self.total_len = self.total_len.saturating_add(len as u64);
    }

    fn first(len: usize) -> Self {
        Self {
            count: 1,
            min_len: len,
            max_len: len,
            total_len: len as u64,
        }
    }

    #[must_use]
    pub fn avg_len(self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.total_len as f64 / self.count as f64
        }
    }
}

/// Occurrence summary for one RakNet handshake or control milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MilestoneStat {
    pub count: u64,
    pub first_delta_us: u64,
    pub last_delta_us: u64,
}

/// Structured decoded event emitted for `--timeline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineKind {
    Offline(OfflinePacket),
    Control(ConnectedControlPacket),
    PzPacket {
        packet_id: u16,
        was_split: bool,
        split_parts: Option<u32>,
        payload: Bytes,
    },
    ApplicationOther {
        was_split: bool,
        split_parts: Option<u32>,
        payload: Bytes,
    },
    Unknown {
        header: u8,
        raw_len: usize,
    },
    DecodeError {
        message: String,
        raw_len: usize,
    },
}

/// One chronological entry collected for `--timeline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub kind: TimelineKind,
}

/// One raw UDP datagram entry collected for `--raw-udp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawUdpEntry {
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub payload: Vec<u8>,
}

/// Full inspection report produced from a `.knoxcap` file.
#[derive(Debug, Clone)]
pub struct InspectionReport {
    pub capture_path: PathBuf,
    pub header: CaptureHeader,
    pub duration_us: u64,
    pub total_datagrams: u64,
    pub c2s_datagrams: u64,
    pub s2c_datagrams: u64,
    pub primary_datagrams: u64,
    pub aux_datagrams: u64,
    pub total_bytes: u64,
    pub ack_datagrams: u64,
    pub nack_datagrams: u64,
    pub unknown_datagrams: u64,
    pub decode_errors: u64,
    pub split_fragments_received: u64,
    pub split_packets_reassembled: u64,
    pub split_duplicates_ignored: u64,
    pub split_expired: u64,
    pub split_evicted: u64,
    pub split_in_flight: usize,
    pub milestones: BTreeMap<&'static str, MilestoneStat>,
    pub c2s_pz_packets: BTreeMap<u16, PzPacketStats>,
    pub s2c_pz_packets: BTreeMap<u16, PzPacketStats>,
    pub timeline: Vec<TimelineEntry>,
    pub raw_udp: Vec<RawUdpEntry>,
}

/// Reads a `.knoxcap` capture and passively decodes every datagram through `knox-raknet`.
pub fn inspect_capture(
    path: &Path,
    options: &InspectOptions,
) -> Result<InspectionReport, ProxyError> {
    let mut reader = CaptureReader::open(path)?;
    let header = *reader.header();

    let max_split = RakNetConfig::default().max_split_packet_bytes;
    let mut decoders = DirectionDecoders::new(max_split);
    let base_instant = Instant::now();

    let mut report = InspectionReport {
        capture_path: path.to_path_buf(),
        header,
        duration_us: 0,
        total_datagrams: 0,
        c2s_datagrams: 0,
        s2c_datagrams: 0,
        primary_datagrams: 0,
        aux_datagrams: 0,
        total_bytes: 0,
        ack_datagrams: 0,
        nack_datagrams: 0,
        unknown_datagrams: 0,
        decode_errors: 0,
        split_fragments_received: 0,
        split_packets_reassembled: 0,
        split_duplicates_ignored: 0,
        split_expired: 0,
        split_evicted: 0,
        split_in_flight: 0,
        milestones: BTreeMap::new(),
        c2s_pz_packets: BTreeMap::new(),
        s2c_pz_packets: BTreeMap::new(),
        timeline: Vec::new(),
        raw_udp: Vec::new(),
    };

    while let Some(record) = reader.next_record()? {
        report.duration_us = report.duration_us.max(record.delta_us);
        report.total_datagrams = report.total_datagrams.saturating_add(1);
        report.total_bytes = report
            .total_bytes
            .saturating_add(record.payload.len() as u64);

        match record.direction {
            PacketDirection::ClientToServer => {
                report.c2s_datagrams = report.c2s_datagrams.saturating_add(1);
            }
            PacketDirection::ServerToClient => {
                report.s2c_datagrams = report.s2c_datagrams.saturating_add(1);
            }
        }
        match record.port_tag {
            PortTag::Primary => {
                report.primary_datagrams = report.primary_datagrams.saturating_add(1);
            }
            PortTag::Aux => {
                report.aux_datagrams = report.aux_datagrams.saturating_add(1);
            }
        }

        if options.raw_udp && options.direction.matches(record.direction) {
            report.raw_udp.push(RawUdpEntry {
                delta_us: record.delta_us,
                port_tag: record.port_tag,
                direction: record.direction,
                payload: record.payload.clone(),
            });
        }

        let logical_now = base_instant + Duration::from_micros(record.delta_us);
        let decoder = decoders.get_mut(record.port_tag, record.direction);

        match decoder.decode_at(&record.payload, logical_now) {
            Ok(DecodedDatagram::Offline(offline)) => {
                record_milestone(&mut report.milestones, offline.name(), record.delta_us);
                if options.timeline
                    && options.packet_id.is_none()
                    && options.direction.matches(record.direction)
                {
                    report.timeline.push(TimelineEntry {
                        delta_us: record.delta_us,
                        port_tag: record.port_tag,
                        direction: record.direction,
                        kind: TimelineKind::Offline(offline),
                    });
                }
            }
            Ok(DecodedDatagram::Ack { .. } | DecodedDatagram::Nack { .. }) => {}
            Ok(DecodedDatagram::Unknown { header, raw_len }) => {
                if options.timeline
                    && options.packet_id.is_none()
                    && options.direction.matches(record.direction)
                {
                    report.timeline.push(TimelineEntry {
                        delta_us: record.delta_us,
                        port_tag: record.port_tag,
                        direction: record.direction,
                        kind: TimelineKind::Unknown { header, raw_len },
                    });
                }
            }
            Ok(DecodedDatagram::Data { frames, .. }) => {
                for frame in frames {
                    match frame.message {
                        DecodedMessage::Control(ctrl) => {
                            record_milestone(&mut report.milestones, ctrl.name(), record.delta_us);
                            if options.timeline
                                && options.packet_id.is_none()
                                && options.direction.matches(record.direction)
                            {
                                report.timeline.push(TimelineEntry {
                                    delta_us: record.delta_us,
                                    port_tag: record.port_tag,
                                    direction: record.direction,
                                    kind: TimelineKind::Control(ctrl),
                                });
                            }
                        }
                        DecodedMessage::Application(payload) => {
                            if let Some(pz_id) = extract_pz_packet_id(&payload) {
                                let table = match record.direction {
                                    PacketDirection::ClientToServer => &mut report.c2s_pz_packets,
                                    PacketDirection::ServerToClient => &mut report.s2c_pz_packets,
                                };
                                table
                                    .entry(pz_id)
                                    .and_modify(|s| s.record(payload.len()))
                                    .or_insert_with(|| PzPacketStats::first(payload.len()));

                                let id_matches = options.packet_id.is_none_or(|want| want == pz_id);
                                if options.timeline
                                    && id_matches
                                    && options.direction.matches(record.direction)
                                {
                                    report.timeline.push(TimelineEntry {
                                        delta_us: record.delta_us,
                                        port_tag: record.port_tag,
                                        direction: record.direction,
                                        kind: TimelineKind::PzPacket {
                                            packet_id: pz_id,
                                            was_split: frame.was_split,
                                            split_parts: frame.split_parts,
                                            payload,
                                        },
                                    });
                                }
                            } else if options.timeline
                                && options.packet_id.is_none()
                                && options.direction.matches(record.direction)
                            {
                                report.timeline.push(TimelineEntry {
                                    delta_us: record.delta_us,
                                    port_tag: record.port_tag,
                                    direction: record.direction,
                                    kind: TimelineKind::ApplicationOther {
                                        was_split: frame.was_split,
                                        split_parts: frame.split_parts,
                                        payload,
                                    },
                                });
                            }
                        }
                    }
                }
            }
            Err(err) => {
                if options.timeline
                    && options.packet_id.is_none()
                    && options.direction.matches(record.direction)
                {
                    report.timeline.push(TimelineEntry {
                        delta_us: record.delta_us,
                        port_tag: record.port_tag,
                        direction: record.direction,
                        kind: TimelineKind::DecodeError {
                            message: err.to_string(),
                            raw_len: record.payload.len(),
                        },
                    });
                }
            }
        }
    }

    let agg = decoders.aggregate_stats();
    report.ack_datagrams = agg.ack_datagrams;
    report.nack_datagrams = agg.nack_datagrams;
    report.unknown_datagrams = agg.unknown_datagrams;
    report.decode_errors = agg.decode_errors;
    report.split_fragments_received = agg.split.fragments_received;
    report.split_packets_reassembled = agg.split.packets_reassembled;
    report.split_duplicates_ignored = agg.split.duplicates_ignored;
    report.split_expired = agg.split.expired;
    report.split_evicted = agg.split.evicted;
    report.split_in_flight = agg.split.in_flight;

    Ok(report)
}

/// Extracts the Big-Endian `u16` Project Zomboid packet ID following marker `0x86`.
#[must_use]
pub fn extract_pz_packet_id(payload: &[u8]) -> Option<u16> {
    if payload.len() < 3 || payload.first().copied() != Some(ID_USER_PACKET_ENUM) {
        return None;
    }
    let hi = *payload.get(1)?;
    let lo = *payload.get(2)?;
    Some(u16::from_be_bytes([hi, lo]))
}

/// Formats an `InspectionReport` into human-readable CLI output according to `options`.
#[must_use]
pub fn format_report(report: &InspectionReport, options: &InspectOptions) -> String {
    let mut out = String::new();

    if options.show_summary() {
        format_summary(&mut out, report, options);
    }

    if options.timeline {
        if !out.is_empty() {
            out.push('\n');
        }
        format_timeline(&mut out, report, options);
    }

    if options.raw_udp {
        if !out.is_empty() {
            out.push('\n');
        }
        format_raw_udp(&mut out, report, options);
    }

    out
}

fn format_summary(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let h = &report.header;
    let _ = writeln!(out, "=== Capture Summary ===");
    let _ = writeln!(out, "File:           {}", report.capture_path.display());
    let _ = writeln!(
        out,
        "Format / Build: .knoxcap v{} / PZ {}",
        h.format_version, h.target_build
    );
    let _ = writeln!(out, "Start Unix us:  {}", h.start_unix_us);
    let _ = writeln!(
        out,
        "Duration:       {:.6}s",
        report.duration_us as f64 / 1_000_000.0
    );
    let _ = writeln!(
        out,
        "Primary ports:  listen={} -> upstream={}",
        h.primary_listen_port, h.primary_upstream_port
    );
    if h.aux_listen_port != 0 || h.aux_upstream_port != 0 {
        let _ = writeln!(
            out,
            "Aux ports:      listen={} -> upstream={}",
            h.aux_listen_port, h.aux_upstream_port
        );
    }
    let _ = writeln!(
        out,
        "Datagrams:      total={} (C->S={}, S->C={}, pri={}, aux={}) bytes={}",
        report.total_datagrams,
        report.c2s_datagrams,
        report.s2c_datagrams,
        report.primary_datagrams,
        report.aux_datagrams,
        report.total_bytes
    );
    let _ = writeln!(
        out,
        "Reliability:    ACK={} NACK={} unknown={} decode_errors={}",
        report.ack_datagrams, report.nack_datagrams, report.unknown_datagrams, report.decode_errors
    );
    let _ = writeln!(
        out,
        "Split reasm:    fragments={} reassembled={} duplicates={} expired={} evicted={} in_flight={}",
        report.split_fragments_received,
        report.split_packets_reassembled,
        report.split_duplicates_ignored,
        report.split_expired,
        report.split_evicted,
        report.split_in_flight
    );

    let _ = writeln!(out, "\n--- Handshake & Control Milestones ---");
    if report.milestones.is_empty() {
        let _ = writeln!(out, "  (none)");
    } else {
        let mut ordered: Vec<(&&'static str, &MilestoneStat)> = report.milestones.iter().collect();
        ordered.sort_by_key(|(name, stat)| (stat.first_delta_us, **name));
        for (name, stat) in ordered {
            let _ = writeln!(
                out,
                "  {:<28} count={:<6} first={}",
                name,
                stat.count,
                format_delta(stat.first_delta_us)
            );
        }
    }

    if options.direction.matches(PacketDirection::ClientToServer) {
        format_pz_table(
            out,
            "PZ 0x86 Packets (C->S)",
            &report.c2s_pz_packets,
            options.packet_id,
        );
    }
    if options.direction.matches(PacketDirection::ServerToClient) {
        format_pz_table(
            out,
            "PZ 0x86 Packets (S->C)",
            &report.s2c_pz_packets,
            options.packet_id,
        );
    }
}

fn format_pz_table(
    out: &mut String,
    title: &str,
    table: &BTreeMap<u16, PzPacketStats>,
    packet_id_filter: Option<u16>,
) {
    let _ = writeln!(out, "\n--- {title} ---");
    let mut rows: Vec<(u16, PzPacketStats)> = table
        .iter()
        .filter(|&(&id, _)| packet_id_filter.is_none_or(|want| want == id))
        .map(|(&id, &stats)| (id, stats))
        .collect();
    if rows.is_empty() {
        let _ = writeln!(out, "  (none)");
        return;
    }
    rows.sort_by(|(id_a, a), (id_b, b)| b.count.cmp(&a.count).then_with(|| id_a.cmp(id_b)));
    let _ = writeln!(
        out,
        "  {:<14} {:>8} {:>8} {:>8} {:>9}",
        "Packet ID", "Count", "Min", "Max", "Avg"
    );
    for (id, stat) in rows {
        let label = format!("0x{id:04x} ({id})");
        let _ = writeln!(
            out,
            "  {:<14} {:>8} {:>8} {:>8} {:>9.1}",
            label,
            stat.count,
            stat.min_len,
            stat.max_len,
            stat.avg_len()
        );
    }
}

fn format_timeline(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let _ = writeln!(out, "=== Decoded Timeline ===");
    for entry in &report.timeline {
        let ts = format_delta(entry.delta_us);
        let dir = dir_label(entry.direction);
        let port = entry.port_tag.label();
        match &entry.kind {
            TimelineKind::Offline(pkt) => {
                let _ = writeln!(out, "{ts} {dir} [{port}] Offline {}", format_offline(pkt));
            }
            TimelineKind::Control(ctrl) => {
                let _ = writeln!(out, "{ts} {dir} [{port}] Control {}", format_control(ctrl));
            }
            TimelineKind::PzPacket {
                packet_id,
                was_split,
                split_parts,
                payload,
            } => {
                let split_note = if *was_split {
                    format!(" split={}", split_parts.unwrap_or(0))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "{ts} {dir} [{port}] PZ id=0x{packet_id:04x} ({packet_id}) len={}{split_note}",
                    payload.len()
                );
                if options.hex {
                    if let (Some(&b0), Some(&b1), Some(&b2)) =
                        (payload.first(), payload.get(1), payload.get(2))
                    {
                        let _ = writeln!(out, "    hdr=[{b0:02x} {b1:02x} {b2:02x}]");
                    }
                    format_hex_dump(out, payload, options.max_hex_bytes);
                }
            }
            TimelineKind::ApplicationOther {
                was_split,
                split_parts,
                payload,
            } => {
                let first = payload.first().copied().unwrap_or(0);
                let split_note = if *was_split {
                    format!(" split={}", split_parts.unwrap_or(0))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "{ts} {dir} [{port}] App first=0x{first:02x} len={}{split_note}",
                    payload.len()
                );
                if options.hex {
                    format_hex_dump(out, payload, options.max_hex_bytes);
                }
            }
            TimelineKind::Unknown { header, raw_len } => {
                let _ = writeln!(
                    out,
                    "{ts} {dir} [{port}] Unknown header=0x{header:02x} len={raw_len}"
                );
            }
            TimelineKind::DecodeError { message, raw_len } => {
                let _ = writeln!(
                    out,
                    "{ts} {dir} [{port}] DecodeError len={raw_len} err={message}"
                );
            }
        }
    }
}

fn format_raw_udp(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let _ = writeln!(out, "=== Raw UDP Datagrams ===");
    for entry in &report.raw_udp {
        let ts = format_delta(entry.delta_us);
        let dir = dir_label(entry.direction);
        let port = entry.port_tag.label();
        let first = entry.payload.first().copied().unwrap_or(0);
        let _ = writeln!(
            out,
            "{ts} {dir} [{port}] RAW len={} first=0x{first:02x}",
            entry.payload.len()
        );
        if options.hex {
            format_hex_dump(out, &entry.payload, options.max_hex_bytes);
        }
    }
}

fn format_offline(pkt: &OfflinePacket) -> String {
    match pkt {
        OfflinePacket::UnconnectedPing(p) => {
            format!(
                "UnconnectedPing time={} guid=0x{:016x}",
                p.time_ms, p.client_guid
            )
        }
        OfflinePacket::UnconnectedPong(p) => {
            format!(
                "UnconnectedPong time={} guid=0x{:016x} motd_len={}",
                p.time_ms,
                p.server_guid,
                p.motd.len()
            )
        }
        OfflinePacket::OpenConnectionRequest1(p) => {
            format!(
                "OpenConnectionRequest1 proto={} mtu={}",
                p.protocol_version, p.mtu_size
            )
        }
        OfflinePacket::OpenConnectionReply1(p) => {
            format!(
                "OpenConnectionReply1 guid=0x{:016x} security={} mtu={}",
                p.server_guid, p.use_security, p.mtu_size
            )
        }
        OfflinePacket::OpenConnectionRequest2(p) => {
            format!(
                "OpenConnectionRequest2 server={} mtu={} guid=0x{:016x}",
                p.server_address, p.mtu_size, p.client_guid
            )
        }
        OfflinePacket::OpenConnectionReply2(p) => {
            format!(
                "OpenConnectionReply2 guid=0x{:016x} client={} mtu={} enc={}",
                p.server_guid, p.client_address, p.mtu_size, p.use_encryption
            )
        }
        OfflinePacket::IncompatibleProtocolVersion(p) => {
            format!(
                "IncompatibleProtocolVersion proto={} guid=0x{:016x}",
                p.protocol_version, p.server_guid
            )
        }
    }
}

fn format_control(ctrl: &ConnectedControlPacket) -> String {
    match ctrl {
        ConnectedControlPacket::ConnectedPing { ping_time } => {
            format!("ConnectedPing time={ping_time}")
        }
        ConnectedControlPacket::ConnectedPong {
            ping_time,
            pong_time,
        } => format!("ConnectedPong ping={ping_time} pong={pong_time}"),
        ConnectedControlPacket::DetectLostConnections => "DetectLostConnections".to_owned(),
        ConnectedControlPacket::ConnectionRequest {
            client_guid,
            request_time,
            use_security,
        } => format!(
            "ConnectionRequest guid=0x{client_guid:016x} time={request_time} security={use_security}"
        ),
        ConnectedControlPacket::ConnectionRequestAccepted {
            client_address,
            system_index,
            internal_addresses,
            ..
        } => format!(
            "ConnectionRequestAccepted client={client_address} idx={system_index} internals={}",
            internal_addresses.len()
        ),
        ConnectedControlPacket::NewIncomingConnection {
            server_address,
            internal_addresses,
            ..
        } => format!(
            "NewIncomingConnection server={server_address} internals={}",
            internal_addresses.len()
        ),
        ConnectedControlPacket::DisconnectionNotification => "DisconnectionNotification".to_owned(),
    }
}

fn format_hex_dump(out: &mut String, payload: &[u8], max_bytes: usize) {
    let shown_len = payload.len().min(max_bytes);
    let slice = payload.get(..shown_len).unwrap_or(&[]);
    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        let offset = row_idx * 16;
        let _ = write!(out, "    {offset:04x}: ");
        for i in 0..16 {
            if let Some(&b) = chunk.get(i) {
                let _ = write!(out, "{b:02x} ");
            } else {
                out.push_str("   ");
            }
        }
        out.push('|');
        for &b in chunk {
            if b.is_ascii_graphic() || b == b' ' {
                out.push(char::from(b));
            } else {
                out.push('.');
            }
        }
        out.push_str("|\n");
    }
    if payload.len() > shown_len {
        let _ = writeln!(
            out,
            "    ... ({} more bytes omitted)",
            payload.len() - shown_len
        );
    }
}

fn format_delta(delta_us: u64) -> String {
    let secs = delta_us / 1_000_000;
    let rem_us = delta_us % 1_000_000;
    format!("[+{secs:02}.{rem_us:06}s]")
}

const fn dir_label(dir: PacketDirection) -> &'static str {
    match dir {
        PacketDirection::ClientToServer => "C->S",
        PacketDirection::ServerToClient => "S->C",
    }
}

fn record_milestone(
    milestones: &mut BTreeMap<&'static str, MilestoneStat>,
    name: &'static str,
    delta_us: u64,
) {
    milestones
        .entry(name)
        .and_modify(|m| {
            m.count = m.count.saturating_add(1);
            m.last_delta_us = delta_us;
        })
        .or_insert(MilestoneStat {
            count: 1,
            first_delta_us: delta_us,
            last_delta_us: delta_us,
        });
}

struct DirectionDecoders {
    pri_c2s: PassiveRakNetDecoder,
    pri_s2c: PassiveRakNetDecoder,
    aux_c2s: PassiveRakNetDecoder,
    aux_s2c: PassiveRakNetDecoder,
}

impl DirectionDecoders {
    fn new(max_split_packet_bytes: usize) -> Self {
        Self {
            pri_c2s: PassiveRakNetDecoder::new(max_split_packet_bytes),
            pri_s2c: PassiveRakNetDecoder::new(max_split_packet_bytes),
            aux_c2s: PassiveRakNetDecoder::new(max_split_packet_bytes),
            aux_s2c: PassiveRakNetDecoder::new(max_split_packet_bytes),
        }
    }

    fn get_mut(&mut self, port: PortTag, dir: PacketDirection) -> &mut PassiveRakNetDecoder {
        match (port, dir) {
            (PortTag::Primary, PacketDirection::ClientToServer) => &mut self.pri_c2s,
            (PortTag::Primary, PacketDirection::ServerToClient) => &mut self.pri_s2c,
            (PortTag::Aux, PacketDirection::ClientToServer) => &mut self.aux_c2s,
            (PortTag::Aux, PacketDirection::ServerToClient) => &mut self.aux_s2c,
        }
    }

    fn aggregate_stats(&self) -> PassiveDecoderStats {
        let mut total = PassiveDecoderStats::default();
        for s in [
            self.pri_c2s.stats(),
            self.pri_s2c.stats(),
            self.aux_c2s.stats(),
            self.aux_s2c.stats(),
        ] {
            total.datagrams_decoded = total.datagrams_decoded.saturating_add(s.datagrams_decoded);
            total.decode_errors = total.decode_errors.saturating_add(s.decode_errors);
            total.ack_datagrams = total.ack_datagrams.saturating_add(s.ack_datagrams);
            total.nack_datagrams = total.nack_datagrams.saturating_add(s.nack_datagrams);
            total.unknown_datagrams = total.unknown_datagrams.saturating_add(s.unknown_datagrams);
            total.split.fragments_received = total
                .split
                .fragments_received
                .saturating_add(s.split.fragments_received);
            total.split.packets_reassembled = total
                .split
                .packets_reassembled
                .saturating_add(s.split.packets_reassembled);
            total.split.duplicates_ignored = total
                .split
                .duplicates_ignored
                .saturating_add(s.split.duplicates_ignored);
            total.split.expired = total.split.expired.saturating_add(s.split.expired);
            total.split.evicted = total.split.evicted.saturating_add(s.split.evicted);
            total.split.in_flight = total.split.in_flight.saturating_add(s.split.in_flight);
        }
        total
    }
}

/// Parses a `u16` packet ID from decimal (`1`) or hexadecimal (`0x0001`).
pub fn parse_packet_id(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).map_err(|err| format!("invalid hex packet id '{raw}': {err}"))
    } else {
        trimmed
            .parse::<u16>()
            .map_err(|err| format!("invalid decimal packet id '{raw}': {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_big_endian_pz_packet_id_after_0x86_marker() {
        assert_eq!(extract_pz_packet_id(&[0x86, 0x00, 0x01]), Some(1));
        assert_eq!(
            extract_pz_packet_id(&[0x86, 0x01, 0x02, 0xFF]),
            Some(0x0102)
        );
        assert_eq!(extract_pz_packet_id(&[0x86, 0x00]), None);
        assert_eq!(extract_pz_packet_id(&[0x85, 0x00, 0x01]), None);
    }

    #[test]
    fn parses_decimal_and_hex_packet_id_cli_values() {
        assert_eq!(parse_packet_id("1").unwrap(), 1);
        assert_eq!(parse_packet_id("0x002B").unwrap(), 43);
        assert_eq!(parse_packet_id("0X0007").unwrap(), 7);
        assert!(parse_packet_id("0x10000").is_err());
        assert!(parse_packet_id("abc").is_err());
    }
}
