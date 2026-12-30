//! Java-vs-Rust `.barricadecap` wire traffic comparator (`barricade-proxy diff`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use barricade_core::PacketDirection;

use crate::capture::ProxyError;
use crate::inspect::{
    DirectionFilter, InspectOptions, PzPacketStats, REPORT_PREVIEW_BYTES, TimelineEntry,
    TimelineKind, compute_preview_redact_mask, dir_label, format_control, format_hex_preview,
    format_offline, inspect_capture,
};

/// Default maximum number of chronological events walked when locating the first sequence divergence.
pub const DEFAULT_DIFF_LIMIT: usize = 50;

const ZNET_CLIENT_HELLO: u8 = 0x2C;
const ZNET_SERVER_CONFIG: u8 = 0x2D;

/// Options controlling `diff_captures` and `format_diff_report`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    pub direction: DirectionFilter,
    pub limit: usize,
    pub redact: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            direction: DirectionFilter::Both,
            limit: DEFAULT_DIFF_LIMIT,
            redact: false,
        }
    }
}

/// Side-by-side RakNet handshake and ZNet control parity summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeParity {
    pub ref_protocol_versions: Vec<u8>,
    pub cand_protocol_versions: Vec<u8>,
    pub ref_reply1_mtus: Vec<u16>,
    pub cand_reply1_mtus: Vec<u16>,
    pub ref_reply2_mtus: Vec<u16>,
    pub cand_reply2_mtus: Vec<u16>,
    pub ref_znet_2c_count: u64,
    pub cand_znet_2c_count: u64,
    pub ref_znet_2d_count: u64,
    pub cand_znet_2d_count: u64,
    pub ref_decode_errors: u64,
    pub cand_decode_errors: u64,
    pub ref_unknown_datagrams: u64,
    pub cand_unknown_datagrams: u64,
}

/// A PZ `0x86` packet ID present in only one of the two captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingOrExtraPacket {
    pub direction: PacketDirection,
    pub packet_id: u16,
    pub stats: PzPacketStats,
}

/// Side-by-side statistics for a PZ `0x86` packet ID present in both captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedPacketDiff {
    pub direction: PacketDirection,
    pub packet_id: u16,
    pub ref_stats: PzPacketStats,
    pub cand_stats: PzPacketStats,
}

/// Exact point where the candidate chronological event stream first diverged from the reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceDivergence {
    /// 1-based step index within the direction-filtered event streams.
    pub step_index: usize,
    pub reference: Option<TimelineEntry>,
    pub candidate: Option<TimelineEntry>,
    pub reason: String,
}

/// Complete structured comparison between a reference `.barricadecap` and a candidate `.barricadecap`.
#[derive(Debug, Clone)]
pub struct DiffReport {
    pub reference_path: PathBuf,
    pub candidate_path: PathBuf,
    pub reference_events: usize,
    pub candidate_events: usize,
    pub compared_steps: usize,
    pub handshake: HandshakeParity,
    pub missing_in_candidate: Vec<MissingOrExtraPacket>,
    pub extra_in_candidate: Vec<MissingOrExtraPacket>,
    pub shared_packets: Vec<SharedPacketDiff>,
    pub first_divergence: Option<SequenceDivergence>,
}

/// Decodes both `.barricadecap` files through `PassiveRakNetDecoder` and computes a structured diff.
pub fn diff_captures(
    reference_path: &Path,
    candidate_path: &Path,
    options: &DiffOptions,
) -> Result<DiffReport, ProxyError> {
    let inspect_opts = InspectOptions {
        summary: true,
        timeline: true,
        raw_udp: false,
        report: false,
        check_m1: false,
        limit: None,
        offset: 0,
        event: None,
        redact: options.redact,
        packet_id: None,
        direction: DirectionFilter::Both,
        hex: false,
        full_hex: false,
        max_hex_bytes: REPORT_PREVIEW_BYTES,
    };

    let ref_report = inspect_capture(reference_path, &inspect_opts)?;
    let cand_report = inspect_capture(candidate_path, &inspect_opts)?;

    let (ref_2c, ref_2d) = count_znet_frames(&ref_report.timeline);
    let (cand_2c, cand_2d) = count_znet_frames(&cand_report.timeline);

    let handshake = HandshakeParity {
        ref_protocol_versions: ref_report.handshake.protocol_versions.clone(),
        cand_protocol_versions: cand_report.handshake.protocol_versions.clone(),
        ref_reply1_mtus: ref_report
            .handshake
            .reply1
            .iter()
            .map(|r| r.mtu_size)
            .collect(),
        cand_reply1_mtus: cand_report
            .handshake
            .reply1
            .iter()
            .map(|r| r.mtu_size)
            .collect(),
        ref_reply2_mtus: ref_report
            .handshake
            .reply2
            .iter()
            .map(|r| r.mtu_size)
            .collect(),
        cand_reply2_mtus: cand_report
            .handshake
            .reply2
            .iter()
            .map(|r| r.mtu_size)
            .collect(),
        ref_znet_2c_count: ref_2c,
        cand_znet_2c_count: cand_2c,
        ref_znet_2d_count: ref_2d,
        cand_znet_2d_count: cand_2d,
        ref_decode_errors: ref_report.decode_errors,
        cand_decode_errors: cand_report.decode_errors,
        ref_unknown_datagrams: ref_report.unknown_datagrams,
        cand_unknown_datagrams: cand_report.unknown_datagrams,
    };

    let mut missing_in_candidate = Vec::new();
    let mut extra_in_candidate = Vec::new();
    let mut shared_packets = Vec::new();

    if options.direction.matches(PacketDirection::ClientToServer) {
        compare_packet_tables(
            PacketDirection::ClientToServer,
            &ref_report.c2s_pz_packets,
            &cand_report.c2s_pz_packets,
            &mut missing_in_candidate,
            &mut extra_in_candidate,
            &mut shared_packets,
        );
    }
    if options.direction.matches(PacketDirection::ServerToClient) {
        compare_packet_tables(
            PacketDirection::ServerToClient,
            &ref_report.s2c_pz_packets,
            &cand_report.s2c_pz_packets,
            &mut missing_in_candidate,
            &mut extra_in_candidate,
            &mut shared_packets,
        );
    }

    let ref_filtered: Vec<&TimelineEntry> = ref_report
        .timeline
        .iter()
        .filter(|e| options.direction.matches(e.direction))
        .collect();
    let cand_filtered: Vec<&TimelineEntry> = cand_report
        .timeline
        .iter()
        .filter(|e| options.direction.matches(e.direction))
        .collect();

    let max_steps = ref_filtered
        .len()
        .max(cand_filtered.len())
        .min(options.limit);
    let mut compared_steps = 0usize;
    let mut first_divergence = None;

    for idx in 0..max_steps {
        compared_steps = idx + 1;
        match (
            ref_filtered.get(idx).copied(),
            cand_filtered.get(idx).copied(),
        ) {
            (Some(r), Some(c)) => {
                if r.direction != c.direction {
                    first_divergence = Some(SequenceDivergence {
                        step_index: idx + 1,
                        reference: Some(r.clone()),
                        candidate: Some(c.clone()),
                        reason: format!(
                            "direction mismatch: reference {} vs candidate {}",
                            dir_label(r.direction),
                            dir_label(c.direction)
                        ),
                    });
                    break;
                }
                let r_sig = EventSignature::from_kind(&r.kind);
                let c_sig = EventSignature::from_kind(&c.kind);
                if r_sig != c_sig {
                    first_divergence = Some(SequenceDivergence {
                        step_index: idx + 1,
                        reference: Some(r.clone()),
                        candidate: Some(c.clone()),
                        reason: format!(
                            "event mismatch: reference {} vs candidate {}",
                            r_sig.label(),
                            c_sig.label()
                        ),
                    });
                    break;
                }
            }
            (Some(r), None) => {
                first_divergence = Some(SequenceDivergence {
                    step_index: idx + 1,
                    reference: Some(r.clone()),
                    candidate: None,
                    reason: "candidate stream ended before reference".to_owned(),
                });
                break;
            }
            (None, Some(c)) => {
                first_divergence = Some(SequenceDivergence {
                    step_index: idx + 1,
                    reference: None,
                    candidate: Some(c.clone()),
                    reason: "reference stream ended before candidate".to_owned(),
                });
                break;
            }
            (None, None) => break,
        }
    }

    Ok(DiffReport {
        reference_path: reference_path.to_path_buf(),
        candidate_path: candidate_path.to_path_buf(),
        reference_events: ref_filtered.len(),
        candidate_events: cand_filtered.len(),
        compared_steps,
        handshake,
        missing_in_candidate,
        extra_in_candidate,
        shared_packets,
        first_divergence,
    })
}

/// Formats a `DiffReport` as a clean Markdown Java-vs-Rust wire diff report.
#[must_use]
pub fn format_diff_report(report: &DiffReport, options: &DiffOptions) -> String {
    let mut out = String::new();
    let hs = &report.handshake;

    let _ = writeln!(out, "# Barricade Capture Diff Report\n");
    let _ = writeln!(
        out,
        "- **Reference:** `{}`",
        report.reference_path.display()
    );
    let _ = writeln!(
        out,
        "- **Candidate:** `{}`",
        report.candidate_path.display()
    );
    let _ = writeln!(
        out,
        "- **Filter:** `direction={:?}`, `limit={}`, `redact={}`",
        options.direction, options.limit, options.redact
    );
    let _ = writeln!(
        out,
        "- **Decoded Events (filtered):** `reference={}`, `candidate={}`",
        report.reference_events, report.candidate_events
    );

    let _ = writeln!(out, "\n## 1. Handshake Parity\n");
    let _ = writeln!(out, "| Check | Reference | Candidate | Parity |");
    let _ = writeln!(out, "| --- | --- | --- | --- |");

    let proto_ok = hs.ref_protocol_versions == hs.cand_protocol_versions;
    let _ = writeln!(
        out,
        "| RakNet `protocol_version` | {} | {} | {} |",
        format_u8_list(&hs.ref_protocol_versions),
        format_u8_list(&hs.cand_protocol_versions),
        parity_badge(proto_ok)
    );

    let r1_ok = hs.ref_reply1_mtus == hs.cand_reply1_mtus;
    let _ = writeln!(
        out,
        "| `OpenConnectionReply1` MTU | {} | {} | {} |",
        format_u16_list(&hs.ref_reply1_mtus),
        format_u16_list(&hs.cand_reply1_mtus),
        parity_badge(r1_ok)
    );

    let r2_ok = hs.ref_reply2_mtus == hs.cand_reply2_mtus;
    let _ = writeln!(
        out,
        "| `OpenConnectionReply2` MTU | {} | {} | {} |",
        format_u16_list(&hs.ref_reply2_mtus),
        format_u16_list(&hs.cand_reply2_mtus),
        parity_badge(r2_ok)
    );

    let z2c_ok = (hs.ref_znet_2c_count > 0) == (hs.cand_znet_2c_count > 0);
    let _ = writeln!(
        out,
        "| ZNet `0x2c` (C->S) | {} (`{}`) | {} (`{}`) | {} |",
        presence_label(hs.ref_znet_2c_count),
        hs.ref_znet_2c_count,
        presence_label(hs.cand_znet_2c_count),
        hs.cand_znet_2c_count,
        parity_badge(z2c_ok)
    );

    let z2d_ok = (hs.ref_znet_2d_count > 0) == (hs.cand_znet_2d_count > 0);
    let _ = writeln!(
        out,
        "| ZNet `0x2d` (S->C) | {} (`{}`) | {} (`{}`) | {} |",
        presence_label(hs.ref_znet_2d_count),
        hs.ref_znet_2d_count,
        presence_label(hs.cand_znet_2d_count),
        hs.cand_znet_2d_count,
        parity_badge(z2d_ok)
    );

    let err_ok = hs.ref_decode_errors == 0 && hs.cand_decode_errors == 0;
    let _ = writeln!(
        out,
        "| Decode errors | `{}` | `{}` | {} |",
        hs.ref_decode_errors,
        hs.cand_decode_errors,
        parity_badge(err_ok)
    );

    let unk_ok = hs.ref_unknown_datagrams == hs.cand_unknown_datagrams;
    let _ = writeln!(
        out,
        "| Unknown UDP datagrams | `{}` | `{}` | {} |",
        hs.ref_unknown_datagrams,
        hs.cand_unknown_datagrams,
        parity_badge(unk_ok)
    );

    let _ = writeln!(out, "\n## 2. Packet ID Set Comparison (`0x86`)\n");

    let _ = writeln!(
        out,
        "### Missing in Candidate ({})\n",
        report.missing_in_candidate.len()
    );
    if report.missing_in_candidate.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        let _ = writeln!(out, "| Dir | Packet ID | Ref Count | Ref Min..Max Len |");
        let _ = writeln!(out, "| --- | --- | ---: | --- |");
        for item in &report.missing_in_candidate {
            let _ = writeln!(
                out,
                "| `{}` | `0x{:04x}` ({}) | {} | {}..{} |",
                dir_label(item.direction),
                item.packet_id,
                item.packet_id,
                item.stats.count,
                item.stats.min_len,
                item.stats.max_len
            );
        }
    }

    let _ = writeln!(
        out,
        "\n### Extra in Candidate ({})\n",
        report.extra_in_candidate.len()
    );
    if report.extra_in_candidate.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        let _ = writeln!(out, "| Dir | Packet ID | Cand Count | Cand Min..Max Len |");
        let _ = writeln!(out, "| --- | --- | ---: | --- |");
        for item in &report.extra_in_candidate {
            let _ = writeln!(
                out,
                "| `{}` | `0x{:04x}` ({}) | {} | {}..{} |",
                dir_label(item.direction),
                item.packet_id,
                item.packet_id,
                item.stats.count,
                item.stats.min_len,
                item.stats.max_len
            );
        }
    }

    let _ = writeln!(
        out,
        "\n### Shared Packet IDs ({})\n",
        report.shared_packets.len()
    );
    if report.shared_packets.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        let _ = writeln!(
            out,
            "| Dir | Packet ID | Ref Count | Cand Count | Ref Min..Max Len | Cand Min..Max Len | Status |"
        );
        let _ = writeln!(out, "| --- | --- | ---: | ---: | --- | --- | --- |");
        for item in &report.shared_packets {
            let count_eq = item.ref_stats.count == item.cand_stats.count;
            let len_eq = item.ref_stats.min_len == item.cand_stats.min_len
                && item.ref_stats.max_len == item.cand_stats.max_len;
            let status = match (count_eq, len_eq) {
                (true, true) => "match",
                (false, true) => "count delta",
                (true, false) => "len delta",
                (false, false) => "count+len delta",
            };
            let _ = writeln!(
                out,
                "| `{}` | `0x{:04x}` ({}) | {} | {} | {}..{} | {}..{} | `{status}` |",
                dir_label(item.direction),
                item.packet_id,
                item.packet_id,
                item.ref_stats.count,
                item.cand_stats.count,
                item.ref_stats.min_len,
                item.ref_stats.max_len,
                item.cand_stats.min_len,
                item.cand_stats.max_len
            );
        }
    }

    let _ = writeln!(out, "\n## 3. First Sequence Divergence\n");
    match &report.first_divergence {
        None => {
            let _ = writeln!(
                out,
                "**No divergence** across the first `{}` compared event(s) (limit `{}`).",
                report.compared_steps, options.limit
            );
        }
        Some(div) => {
            let _ = writeln!(
                out,
                "**Diverged at step #{}** (limit `{}`): {}",
                div.step_index, options.limit, div.reason
            );
            let _ = writeln!(
                out,
                "- **Reference:** {}",
                format_optional_entry(div.reference.as_ref(), options.redact)
            );
            let _ = writeln!(
                out,
                "- **Candidate:** {}",
                format_optional_entry(div.candidate.as_ref(), options.redact)
            );
        }
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventSignature {
    Offline(&'static str),
    Control(&'static str),
    PzPacket(u16),
    AppOther(u8),
    Unknown(u8),
    DecodeError,
}

impl EventSignature {
    fn from_kind(kind: &TimelineKind) -> Self {
        match kind {
            TimelineKind::Offline(pkt) => Self::Offline(pkt.name()),
            TimelineKind::Control(ctrl) => Self::Control(ctrl.name()),
            TimelineKind::PzPacket { packet_id, .. } => Self::PzPacket(*packet_id),
            TimelineKind::ApplicationOther { payload, .. } => {
                Self::AppOther(payload.first().copied().unwrap_or(0))
            }
            TimelineKind::Unknown { header, .. } => Self::Unknown(*header),
            TimelineKind::DecodeError { .. } => Self::DecodeError,
        }
    }

    fn label(self) -> String {
        match self {
            Self::Offline(name) => format!("Offline({name})"),
            Self::Control(name) => format!("Control({name})"),
            Self::PzPacket(id) => format!("PZ(0x{id:04x}/{id})"),
            Self::AppOther(first) => format!("App(0x{first:02x})"),
            Self::Unknown(hdr) => format!("Unknown(0x{hdr:02x})"),
            Self::DecodeError => "DecodeError".to_owned(),
        }
    }
}

fn count_znet_frames(timeline: &[TimelineEntry]) -> (u64, u64) {
    let mut c2s_2c = 0u64;
    let mut s2c_2d = 0u64;
    for entry in timeline {
        if let TimelineKind::ApplicationOther { payload, .. } = &entry.kind {
            match (entry.direction, payload.first().copied()) {
                (PacketDirection::ClientToServer, Some(ZNET_CLIENT_HELLO)) => {
                    c2s_2c = c2s_2c.saturating_add(1);
                }
                (PacketDirection::ServerToClient, Some(ZNET_SERVER_CONFIG)) => {
                    s2c_2d = s2c_2d.saturating_add(1);
                }
                _ => {}
            }
        }
    }
    (c2s_2c, s2c_2d)
}

fn compare_packet_tables(
    direction: PacketDirection,
    reference: &BTreeMap<u16, PzPacketStats>,
    candidate: &BTreeMap<u16, PzPacketStats>,
    missing: &mut Vec<MissingOrExtraPacket>,
    extra: &mut Vec<MissingOrExtraPacket>,
    shared: &mut Vec<SharedPacketDiff>,
) {
    for (&id, &ref_stats) in reference {
        match candidate.get(&id) {
            Some(&cand_stats) => shared.push(SharedPacketDiff {
                direction,
                packet_id: id,
                ref_stats,
                cand_stats,
            }),
            None => missing.push(MissingOrExtraPacket {
                direction,
                packet_id: id,
                stats: ref_stats,
            }),
        }
    }
    for (&id, &cand_stats) in candidate {
        if !reference.contains_key(&id) {
            extra.push(MissingOrExtraPacket {
                direction,
                packet_id: id,
                stats: cand_stats,
            });
        }
    }
}

fn format_optional_entry(entry: Option<&TimelineEntry>, redact: bool) -> String {
    let Some(e) = entry else {
        return "_(end of stream)_".to_owned();
    };
    let ms = e.delta_us as f64 / 1_000.0;
    let dir = dir_label(e.direction);
    let port = e.port_tag.label();
    match &e.kind {
        TimelineKind::Offline(pkt) => {
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` Offline `{}`",
                e.event_index,
                format_offline(pkt)
            )
        }
        TimelineKind::Control(ctrl) => {
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` Control `{}`",
                e.event_index,
                format_control(ctrl)
            )
        }
        TimelineKind::PzPacket {
            packet_id, payload, ..
        } => {
            let preview_len = payload.len().min(REPORT_PREVIEW_BYTES);
            let mask = compute_preview_redact_mask(payload, 3);
            let preview = format_hex_preview(
                payload.get(..preview_len).unwrap_or(&[]),
                payload.len(),
                redact,
                mask,
            );
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` PZ `0x{packet_id:04x}` ({packet_id}) `len={}` preview=`{preview}`",
                e.event_index,
                payload.len()
            )
        }
        TimelineKind::ApplicationOther { payload, .. } => {
            let first = payload.first().copied().unwrap_or(0);
            let preview_len = payload.len().min(REPORT_PREVIEW_BYTES);
            let mask = compute_preview_redact_mask(payload, 0);
            let preview = format_hex_preview(
                payload.get(..preview_len).unwrap_or(&[]),
                payload.len(),
                redact,
                mask,
            );
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` App `0x{first:02x}` `len={}` preview=`{preview}`",
                e.event_index,
                payload.len()
            )
        }
        TimelineKind::Unknown { header, raw_len } => {
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` Unknown `0x{header:02x}` `len={raw_len}`",
                e.event_index
            )
        }
        TimelineKind::DecodeError { message, raw_len } => {
            format!(
                "#{} `+{ms:.3}ms` `{dir}` `[{port}]` DecodeError `len={raw_len}` `{message}`",
                e.event_index
            )
        }
    }
}

fn format_u8_list(values: &[u8]) -> String {
    if values.is_empty() {
        return "_none_".to_owned();
    }
    values
        .iter()
        .map(|v| format!("`{v}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_u16_list(values: &[u16]) -> String {
    if values.is_empty() {
        return "_none_".to_owned();
    }
    values
        .iter()
        .map(|v| format!("`{v}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

const fn presence_label(count: u64) -> &'static str {
    if count > 0 { "present" } else { "missing" }
}

const fn parity_badge(ok: bool) -> &'static str {
    if ok { "OK" } else { "DIFF" }
}
