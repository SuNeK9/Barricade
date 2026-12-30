#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use barricade_core::{BuildVersion, ChannelId, PacketDirection};
use barricade_proxy::{
    BARRICADECAP_VERSION, CaptureHeader, CaptureRecord, CaptureWriter, DiffOptions,
    DirectionFilter, PortTag, diff_captures, format_diff_report,
};
use barricade_raknet::{
    DATAGRAM_FLAG_DATA_DEFAULT, DEFAULT_PROTOCOL_VERSION, DataDatagram, EncapsulatedFrame,
    ID_USER_PACKET_ENUM, OfflinePacket, OpenConnectionReply1, OpenConnectionReply2,
    OpenConnectionRequest1, U24, WireReliability,
};
use bytes::Bytes;

fn make_data_dg(seq: u32, payload: Vec<u8>) -> Vec<u8> {
    let dg = DataDatagram {
        flags: DATAGRAM_FLAG_DATA_DEFAULT,
        sequence: U24::new(seq),
        frames: vec![EncapsulatedFrame {
            reliability: WireReliability::ReliableOrdered,
            reliable_index: Some(U24::new(seq)),
            sequencing_index: None,
            ordering_index: Some(U24::new(seq)),
            ordering_channel: Some(ChannelId(0)),
            split: None,
            payload: Bytes::from(payload),
        }],
    };
    dg.encode().unwrap().to_vec()
}

fn pz_payload(packet_id: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + body.len());
    out.push(ID_USER_PACKET_ENUM);
    out.extend_from_slice(&packet_id.to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn write_synthetic_capture(path: &Path, include_2d: bool, s2c_packets: &[(u16, Vec<u8>)]) {
    let header = CaptureHeader {
        format_version: BARRICADECAP_VERSION,
        target_build: BuildVersion::PZ_42_23,
        start_unix_us: 1_798_593_222_000_000,
        primary_listen_port: 16265,
        primary_upstream_port: 16261,
        aux_listen_port: 0,
        aux_upstream_port: 0,
    };
    let mut writer = CaptureWriter::create(path, &header).unwrap();

    let mut ts = 1_000u64;
    let req1 = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
        protocol_version: DEFAULT_PROTOCOL_VERSION,
        mtu_size: 1464,
    })
    .encode()
    .unwrap()
    .to_vec();
    writer
        .write_record(&CaptureRecord {
            delta_us: ts,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: req1,
        })
        .unwrap();
    ts += 1_000;

    let rep1 = OfflinePacket::OpenConnectionReply1(OpenConnectionReply1 {
        server_guid: 0x1111_2222,
        use_security: false,
        mtu_size: 1400,
    })
    .encode()
    .unwrap()
    .to_vec();
    writer
        .write_record(&CaptureRecord {
            delta_us: ts,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ServerToClient,
            payload: rep1,
        })
        .unwrap();
    ts += 1_000;

    let rep2 = OfflinePacket::OpenConnectionReply2(OpenConnectionReply2 {
        server_guid: 0x1111_2222,
        client_address: "127.0.0.1:50000".parse().unwrap(),
        mtu_size: 1400,
        use_encryption: false,
    })
    .encode()
    .unwrap()
    .to_vec();
    writer
        .write_record(&CaptureRecord {
            delta_us: ts,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ServerToClient,
            payload: rep2,
        })
        .unwrap();
    ts += 1_000;

    // C->S ZNet 0x2c
    writer
        .write_record(&CaptureRecord {
            delta_us: ts,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: make_data_dg(0, vec![0x2C, 0, 0, 0, 0]),
        })
        .unwrap();
    ts += 1_000;

    // C->S PZ Login (0x0001)
    writer
        .write_record(&CaptureRecord {
            delta_us: ts,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: make_data_dg(1, pz_payload(0x0001, b"SecretName")),
        })
        .unwrap();
    ts += 1_000;

    let mut s2c_seq = 0u32;
    if include_2d {
        let mut z2d = vec![0x2D, 0, 0, 0, 1];
        z2d.resize(33, 0);
        writer
            .write_record(&CaptureRecord {
                delta_us: ts,
                port_tag: PortTag::Primary,
                direction: PacketDirection::ServerToClient,
                payload: make_data_dg(s2c_seq, z2d),
            })
            .unwrap();
        s2c_seq += 1;
        ts += 1_000;
    }

    for (pid, body) in s2c_packets {
        writer
            .write_record(&CaptureRecord {
                delta_us: ts,
                port_tag: PortTag::Primary,
                direction: PacketDirection::ServerToClient,
                payload: make_data_dg(s2c_seq, pz_payload(*pid, body)),
            })
            .unwrap();
        s2c_seq += 1;
        ts += 1_000;
    }

    writer.finish().unwrap();
}

#[test]
fn diff_identical_and_diverged_captures_and_cli() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "barricade_proxy_diff_test_{}_{}",
        std::process::id(),
        unique
    ));
    fs::create_dir_all(&dir).unwrap();

    let ref_path = dir.join("ref.barricadecap");
    let same_path = dir.join("same.barricadecap");
    let div_path = dir.join("diverged.barricadecap");

    let ref_s2c = vec![
        (0x0075, vec![0, 0, 0, 1]),
        (0x002B, vec![3, 0, 1, 2, 3]),
        (0x006A, vec![0, 0, 0, 0, 0, 0, 0, 0, 0]),
    ];
    write_synthetic_capture(&ref_path, true, &ref_s2c);
    write_synthetic_capture(&same_path, true, &ref_s2c);

    // Candidate drops 0x002B (missing!) and sends 0x0007 instead at that step (extra!).
    let div_s2c = vec![
        (0x0075, vec![0, 0, 0, 1]),
        (0x0007, b"SecretPlayer".to_vec()),
        (0x006A, vec![0, 0, 0, 0, 0, 0, 0, 0, 0]),
    ];
    write_synthetic_capture(&div_path, true, &div_s2c);

    // 1. Identical captures => zero divergence, zero missing/extra IDs
    let opts = DiffOptions::default();
    let same_diff = diff_captures(&ref_path, &same_path, &opts).unwrap();
    assert!(same_diff.first_divergence.is_none());
    assert!(same_diff.missing_in_candidate.is_empty());
    assert!(same_diff.extra_in_candidate.is_empty());
    assert_eq!(same_diff.shared_packets.len(), 4);
    assert_eq!(same_diff.handshake.ref_znet_2c_count, 1);
    assert_eq!(same_diff.handshake.cand_znet_2d_count, 1);
    let same_md = format_diff_report(&same_diff, &opts);
    assert!(same_md.contains("**No divergence**"));

    // 2. Diverged captures => exact step #8 (1:Req1, 2:Rep1, 3:Rep2, 4:0x2c, 5:0x0001, 6:0x2d, 7:0x0075, 8:0x002B vs 0x0007)
    let div_diff = diff_captures(&ref_path, &div_path, &opts).unwrap();
    let div = div_diff
        .first_divergence
        .as_ref()
        .expect("expected sequence divergence");
    assert_eq!(div.step_index, 8);
    assert!(div.reason.contains("0x002b"));
    assert!(div.reason.contains("0x0007"));
    assert_eq!(div_diff.missing_in_candidate.len(), 1);
    assert_eq!(div_diff.missing_in_candidate[0].packet_id, 0x002B);
    assert_eq!(div_diff.extra_in_candidate.len(), 1);
    assert_eq!(div_diff.extra_in_candidate[0].packet_id, 0x0007);

    // 3. S2C-only direction filter shifts divergence step to #5 (1:Rep1, 2:Rep2, 3:0x2d, 4:0x0075, 5:0x002B vs 0x0007)
    let s2c_opts = DiffOptions {
        direction: DirectionFilter::S2c,
        limit: 50,
        redact: true,
    };
    let s2c_diff = diff_captures(&ref_path, &div_path, &s2c_opts).unwrap();
    assert_eq!(s2c_diff.first_divergence.as_ref().unwrap().step_index, 5);
    let s2c_md = format_diff_report(&s2c_diff, &s2c_opts);
    assert!(s2c_md.contains("Diverged at step #5"));
    assert!(s2c_md.contains("`0x002b` (43)"));
    assert!(s2c_md.contains("`0x0007` (7)"));
    // "SecretPlayer" hex (53 65 63 72) must be redacted under --redact
    assert!(s2c_md.contains("XX XX XX XX"));
    assert!(!s2c_md.contains("53 65 63 72"));

    // 4. Exercise CLI `barricade-proxy diff` subcommand end-to-end
    let bin = env!("CARGO_BIN_EXE_barricade-proxy");
    let out = std::process::Command::new(bin)
        .args([
            "diff",
            ref_path.to_str().unwrap(),
            div_path.to_str().unwrap(),
            "--direction",
            "both",
            "--limit",
            "20",
            "--redact",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("# Barricade Capture Diff Report"));
    assert!(stdout.contains("## 1. Handshake Parity"));
    assert!(stdout.contains("## 2. Packet ID Set Comparison"));
    assert!(stdout.contains("## 3. First Sequence Divergence"));
    assert!(stdout.contains("Diverged at step #8"));

    let _ = fs::remove_dir_all(&dir);
}
