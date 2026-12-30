//! Transparent UDP traffic recorder and passive `.knoxcap` analyzer for Project Zomboid 42.23.

pub mod capture;
pub mod inspect;
pub mod relay;

pub use capture::{
    CaptureHeader, CaptureReader, CaptureRecord, CaptureWriter, KNOXCAP_HEADER_BYTES,
    KNOXCAP_MAGIC, KNOXCAP_RECORD_HEADER_BYTES, KNOXCAP_VERSION, MAX_CAPTURE_DATAGRAM_BYTES,
    PortTag, ProxyError,
};
pub use inspect::{
    DirectionFilter, InspectOptions, InspectionReport, MilestoneStat, PzPacketStats, RawUdpEntry,
    TimelineEntry, TimelineKind, extract_pz_packet_id, format_report, inspect_capture,
    parse_packet_id,
};
pub use relay::{RelayConfig, RelayShutdown, RelaySummary, RunningRelay, start_relay};
