//! JSONL log encoding and scanning: `event_lines`, the whole-buffer
//! `SessionLogScanner` port (committed-prefix semantics identical to
//! format.ts), and the zstd/raw container assembly.

use crate::session::chunk_packing::{
    StorageRecord, decode_storage_record, pack_chunk_runs, storage_record_value,
};
use crate::session::event::SessionEvent;
use crate::session::header::{HeaderError, SessionHeader};
use crate::session::persistence::JsonlCompression;

/// Decode one complete newline-stripped storage record. Packed chunk rows may
/// expand to several logical events; callers remain responsible for global
/// seq continuity across records. Released generations 2 and 3 share the
/// physical framing; v3 renames replacement envelope endpoints
/// (`startSeq`/`endSeq`) which decode back into the logical shape.
pub(crate) fn decode_record_line(line: &[u8], version: u32) -> Result<Vec<SessionEvent>, String> {
    let value: serde_json::Value = serde_json::from_slice(line)
        .map_err(|_| "corrupt session log: unparsable committed event".to_string())?;
    decode_record_value(value, version)
}

/// Format generations the reader accepts. v1 is a retired released
/// generation CLAT never wrote and never decodes.
pub(crate) const DECODABLE_GENERATIONS: [u32; 3] = [2, 3, 4];

fn decode_record_value(
    mut value: serde_json::Value,
    version: u32,
) -> Result<Vec<SessionEvent>, String> {
    if version == 0 {
        let mut events = decode_storage_record(value)?;
        for event in &mut events {
            // Pre-MM legacy images stored an absolute path, before durable
            // attachment IDs existed. Derive the same opaque ID as replay;
            // retain the original fenced path, never invent a blob location.
            let pointer = match event.event_type.as_str() {
                "user/message" => "/content",
                "assistant/message" => "/message/content",
                _ => continue,
            };
            if let Some(blocks) = event
                .data
                .pointer_mut(pointer)
                .and_then(|v| v.as_array_mut())
            {
                for block in blocks {
                    if block["type"] == "image"
                        && block.get("attachmentId").is_none()
                        && let Some(path) = block
                            .get("path")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    {
                        block["attachmentId"] =
                            serde_json::json!(crate::message::legacy_attachment_id(path));
                    }
                }
            }
        }
        return Ok(events);
    }
    if !DECODABLE_GENERATIONS.contains(&version) {
        return Err(format!("format-unsupported: v{version}"));
    }
    let subject = format!("malformed v{version} session event");
    let seq = value
        .get("seq")
        .and_then(serde_json::Value::as_u64)
        .filter(|seq| *seq <= 9_007_199_254_740_991)
        .ok_or_else(|| format!("{subject}: seq must be a count"))?;
    value
        .get("time")
        .and_then(serde_json::Value::as_i64)
        .filter(|time| (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(time))
        .ok_or_else(|| format!("{subject}: time must be a safe integer"))?;
    if version >= 3 {
        canonicalize_replacement_keys(&mut value, seq, &subject)?;
    }
    if let Some(encoded) = value.get("sourceEventSeqs").cloned() {
        let decoded = crate::session::event::decode_source_event_seqs(&encoded, seq)?;
        value["sourceEventSeqs"] = serde_json::json!(decoded);
    }
    let event: SessionEvent =
        serde_json::from_value(value).map_err(|error| format!("{subject}: {error}"))?;
    Ok(vec![event])
}

/// The logical `SurfaceOp` keeps the released v2 member names, so the v3
/// canonical wire names decode into it before serde parsing. `append` and
/// envelope keys stay untouched; the exact three-member replace shape is
/// enforced by the logical deserializer after the rename.
fn canonicalize_replacement_keys(
    value: &mut serde_json::Value,
    seq: u64,
    subject: &str,
) -> Result<(), String> {
    let Some(op) = value.get_mut("surfaceOp") else {
        return Ok(());
    };
    let Some(map) = op.as_object_mut() else {
        return Ok(());
    };
    for (wire, logical) in [("startSeq", "start"), ("endSeq", "end")] {
        if let Some(endpoint) = map.remove(wire) {
            if map.contains_key(logical) {
                return Err(format!(
                    "{subject} at seq {seq}: duplicate replacement endpoint"
                ));
            }
            map.insert(logical.into(), endpoint);
        }
    }
    Ok(())
}

/// Serialize an event batch as JSONL lines (no trailing newline). The
/// caller (backend) appends the final newline. Released generations 2 and
/// 3 share the provenance range compaction; v3 additionally renames
/// replacement envelope endpoints to the canonical `startSeq`/`endSeq`.
pub(crate) fn event_lines(events: &[SessionEvent], pack_chunks: bool, version: u32) -> String {
    let records: Vec<StorageRecord> = if version == 0 && pack_chunks {
        pack_chunk_runs(events)
    } else {
        events
            .iter()
            .map(|event| StorageRecord::Event(event.clone()))
            .collect()
    };
    records
        .iter()
        .map(|record| {
            let mut value = storage_record_value(record);
            if version >= 2
                && let StorageRecord::Event(event) = record
                && let Some(sources) = &event.source_event_seqs
            {
                value["sourceEventSeqs"] = crate::session::event::encode_source_event_seqs(sources);
            }
            if version >= 3
                && let Some(map) = value
                    .get_mut("surfaceOp")
                    .and_then(serde_json::Value::as_object_mut)
                && let Some(endpoint) = map.remove("start")
            {
                map.insert("startSeq".into(), endpoint);
            }
            if version >= 3
                && let Some(map) = value
                    .get_mut("surfaceOp")
                    .and_then(serde_json::Value::as_object_mut)
                && let Some(endpoint) = map.remove("end")
            {
                map.insert("endSeq".into(), endpoint);
            }
            serde_json::to_string(&value).expect("plain JSON")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whole-file scan outcome: header, contiguous logical-event prefix, and
/// the byte offset safe to truncate a torn tail back to.
#[derive(Debug)]
pub(crate) struct LogScan {
    pub(crate) header: SessionHeader,
    pub(crate) events: Vec<SessionEvent>,
    /// Byte length of the committed prefix (header + all complete records),
    /// in *plaintext* coordinates for zstd bodies (frame-relative).
    pub(crate) committed_plain_bytes: usize,
}

/// Scan raw (uncompressed) log bytes: first line is the header, every
/// newline-terminated record afterwards decodes (packed rows expand). A
/// final record without a newline is a torn tail and is dropped. Mid-log
/// corruption keeps the prefix before it; the issue propagates as soon as
/// a later `turn/end` proves the damage sits in the committed region —
/// `scan_raw` returns the kept prefix and the error together.
pub(crate) fn scan_raw(buffer: &[u8]) -> Result<LogScan, String> {
    let header_end = buffer
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| "empty or header-less session log".to_string())?;
    let header_line = std::str::from_utf8(&buffer[..header_end])
        .map_err(|_| "header line is not valid UTF-8".to_string())?;
    let header = match SessionHeader::from_line(header_line) {
        Err(HeaderError::UnsupportedVersion(version)) => {
            return Err(format!("format-unsupported: v{version}"));
        }
        Err(HeaderError::RetiredField(field)) => {
            return Err(format!("corrupt: retired header field {field}"));
        }
        Err(HeaderError::Malformed(message)) => return Err(format!("corrupt: {message}")),
        Ok(None) => return Err("corrupt: first line is not a session header".into()),
        Ok(Some(header)) => header,
    };

    let mut events: Vec<SessionEvent> = Vec::new();
    let mut committed = header_end + 1;
    let mut issue: Option<String> = None;
    let mut body = &buffer[header_end + 1..];
    let mut line_number = 0usize;
    while let Some(newline) = body.iter().position(|byte| *byte == b'\n') {
        line_number += 1;
        let line = &body[..newline];
        let record: serde_json::Value = match serde_json::from_slice(line) {
            Ok(value) => value,
            Err(_) => {
                issue = Some(format!(
                    "corrupt session log: unparsable committed event at line {line_number}"
                ));
                body = &body[newline + 1..];
                continue;
            }
        };
        match decode_record_value(record, header.version) {
            Ok(decoded) => {
                let reaches_committed_turn_end =
                    decoded.iter().any(|event| event.event_type == "turn/end");
                if let Some(message) = &issue {
                    if reaches_committed_turn_end {
                        return Err(message.clone());
                    }
                } else {
                    let row_start = events.len();
                    let mut gap: Option<String> = None;
                    for event in decoded {
                        if gap.is_none() && event.seq != events.len() as u64 {
                            gap = Some(format!(
                                "corrupt session log: seq gap in committed region at line {} (expected {}, got {})",
                                line_number,
                                events.len(),
                                event.seq
                            ));
                            continue;
                        }
                        if gap.is_none() {
                            events.push(event);
                        }
                    }
                    if let Some(message) = gap {
                        events.truncate(row_start);
                        issue = Some(message);
                    }
                    committed += newline + 1;
                }
            }
            Err(message) => {
                issue = Some(message);
            }
        }
        body = &body[newline + 1..];
    }
    // A trailing fragment without a newline is a torn tail: dropped.
    Ok(LogScan {
        header,
        events,
        committed_plain_bytes: committed,
    })
}

/// Decode a zstd log into plaintext: all complete frames concatenated, the
/// torn final frame's salvageable prefix appended, and the torn-frame byte
/// offset reported for truncation repair.
pub(crate) const MAX_DECODED_FRAME_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn decode_zstd_log(file: &[u8]) -> Result<(Vec<u8>, Option<usize>), String> {
    // FP-08：与 persistence read_events 同款的解压层预算。
    const FRAME_DECODED_CAP: usize = MAX_DECODED_FRAME_BYTES;
    let scan = crate::session::zstd_frames::scan_frames(file, usize::MAX)
        .map_err(|error| format!("corrupt Zstandard session log: {error}"))?;
    let mut plaintext = Vec::new();
    for (index, range) in scan.frames.iter().enumerate() {
        let frame = &file[range.start..range.end];
        let frame_plain =
            crate::session::zstd_frames::decompress_frame_capped(frame, FRAME_DECODED_CAP)
                .map_err(|error| {
                    if error.to_string().contains("budget") {
                        return error.to_string();
                    }
                    if index + 1 == scan.frames.len() {
                        // A complete-looking final frame that fails checksum is
                        // corruption unless the structural scan can split it; the
                        // salvage path below never runs for structurally complete
                        // frames, matching DSH's stance (compat doc §10).
                        "corrupt Zstandard session log: final frame failed to decode".to_owned()
                    } else {
                        "corrupt Zstandard session log: non-final frame failed to decode".to_owned()
                    }
                })?;
        if index == 0 {
            assert_exactly_one_header_line(&frame_plain)?;
        }
        plaintext.extend_from_slice(&frame_plain);
    }
    let torn_start = scan.torn_start;
    if let Some(start) = torn_start {
        plaintext.extend_from_slice(&crate::session::zstd_frames::decompress_prefix(
            &file[start..],
            FRAME_DECODED_CAP,
        ));
    }
    Ok((plaintext, torn_start))
}

/// The first frame must hold exactly one header line (non-empty, the only
/// newline is the final byte).
pub(crate) fn assert_exactly_one_header_line(plain: &[u8]) -> Result<(), String> {
    if plain.is_empty()
        || plain[plain.len() - 1] != b'\n'
        || plain.iter().filter(|b| **b == b'\n').count() != 1
    {
        return Err(
            "corrupt Zstandard session log: first frame is not exactly one header line".into(),
        );
    }
    Ok(())
}

/// Encode the initial file content for materialization: header line as one
/// frame, first batch as another frame.
pub(crate) fn materialized_bytes(
    header: &SessionHeader,
    events: &[SessionEvent],
    compression: JsonlCompression,
    pack_chunks: bool,
) -> Result<Vec<u8>, std::io::Error> {
    let header_line = format!("{}\n", header.to_line());
    let body = format!("{}\n", event_lines(events, pack_chunks, header.version));
    validate_encoded_body(&body, compression, MAX_DECODED_FRAME_BYTES)?;
    match compression {
        JsonlCompression::None => Ok([header_line.into_bytes(), body.into_bytes()].concat()),
        JsonlCompression::Zstd => {
            let mut file = crate::session::zstd_frames::compress_frame(header_line.as_bytes())?;
            file.extend_from_slice(&crate::session::zstd_frames::compress_frame(
                body.as_bytes(),
            )?);
            Ok(file)
        }
    }
}

/// Encode one append batch as file bytes (one independent zstd frame, or a
/// plaintext block ending in a newline).
pub(crate) fn append_batch_bytes(
    events: &[SessionEvent],
    compression: JsonlCompression,
    pack_chunks: bool,
) -> Result<Vec<u8>, std::io::Error> {
    let body = format!(
        "{}\n",
        event_lines(
            events,
            pack_chunks,
            crate::session::compat::SESSION_FORMAT_VERSION
        )
    );
    validate_encoded_body(&body, compression, MAX_DECODED_FRAME_BYTES)?;
    match compression {
        JsonlCompression::None => Ok(body.into_bytes()),
        JsonlCompression::Zstd => crate::session::zstd_frames::compress_frame(body.as_bytes()),
    }
}

fn validate_encoded_body(
    body: &str,
    compression: JsonlCompression,
    limit: usize,
) -> std::io::Result<()> {
    let oversized = match compression {
        JsonlCompression::Zstd => body.len() > limit,
        JsonlCompression::None => body.split_inclusive('\n').any(|line| line.len() > limit),
    };
    if oversized {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("session record or frame exceeds the {limit}-byte decoded limit"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::{SessionEvent, payloads};
    use crate::session::id::SessionId;
    use serde_json::json;

    #[test]
    fn append_respects_decoder_limits_before_writing() {
        assert!(validate_encoded_body("1234567\n", JsonlCompression::Zstd, 8).is_ok());
        assert!(validate_encoded_body("12345678\n", JsonlCompression::Zstd, 8).is_err());
        assert!(validate_encoded_body("123\n456\n", JsonlCompression::None, 4).is_ok());
        assert!(validate_encoded_body("1234\n", JsonlCompression::None, 4).is_err());
    }

    #[test]
    fn oversized_user_record_is_rejected_by_both_writer_paths() {
        let text = "x".repeat(MAX_DECODED_FRAME_BYTES);
        let event = SessionEvent::new("user/message", 0, 1, payloads::user_message(&text))
            .append(Vec::new());
        for compression in [JsonlCompression::None, JsonlCompression::Zstd] {
            assert!(append_batch_bytes(std::slice::from_ref(&event), compression, true).is_err());
            assert!(
                materialized_bytes(&header(), std::slice::from_ref(&event), compression, true)
                    .is_err()
            );
        }
    }

    fn header() -> SessionHeader {
        SessionHeader::new(SessionId::new("test-session"), Some("/tmp/p".into()), 1000)
    }

    #[test]
    fn v2_writer_compacts_and_reader_expands_source_ranges() {
        let mut event =
            SessionEvent::new("user/message", 4, 1004, payloads::user_message("summary"))
                .append(vec![0, 1, 2, 3]);
        event.surface_op = Some(crate::session::event::SurfaceOp::Replace { start: 0, end: 3 });
        let line = event_lines(&[event], true, 2);
        let physical: serde_json::Value = serde_json::from_str(&line).expect("physical row");
        assert_eq!(physical["sourceEventSeqs"], json!([[0, 3]]));
        let decoded = decode_record_line(line.as_bytes(), 2).expect("logical row");
        assert_eq!(decoded[0].source_event_seqs, Some(vec![0, 1, 2, 3]));
    }

    /// SV 批次 2 判别腿：v3 信封线形。pre-fix 红——replace 仍写
    /// start/end 且 v3 记录被 format-unsupported 拒载。canonical v3：
    /// replace 端点改名 startSeq/endSeq；append 字符串原样；
    /// sourceEventSeqs 区间压缩（released physical framing）不变；
    /// v1 保持 format-unsupported。
    #[test]
    fn v3_envelope_wire_renames_replacement_endpoints() {
        let mut replace = SessionEvent::new(
            "user/message",
            5,
            1005,
            payloads::compaction_user_message("[summary]"),
        );
        replace.surface_op = Some(crate::session::event::SurfaceOp::Replace { start: 0, end: 3 });
        replace.source_event_seqs = Some(vec![0, 1, 2, 3]);
        let append = SessionEvent::new("user/message", 6, 1006, payloads::user_message("next"))
            .append(Vec::new());
        let line = event_lines(&[replace, append.clone()], true, 3);
        let rows: Vec<serde_json::Value> = line
            .lines()
            .map(|row| serde_json::from_str(row).expect("physical v3 row"))
            .collect();
        assert_eq!(
            rows[0]["surfaceOp"],
            json!({"op": "replace", "startSeq": 0, "endSeq": 3}),
            "replacement endpoints use the canonical v3 names"
        );
        assert_eq!(rows[0]["sourceEventSeqs"], json!([[0, 3]]));
        assert_eq!(rows[1]["surfaceOp"], json!("append"));

        let decoded: Vec<SessionEvent> = line
            .lines()
            .flat_map(|row| decode_record_line(row.as_bytes(), 3).expect("logical v3 row"))
            .collect();
        assert_eq!(
            decoded[0].surface_op,
            Some(crate::session::event::SurfaceOp::Replace { start: 0, end: 3 })
        );
        assert_eq!(
            decoded[1].surface_op,
            Some(crate::session::event::SurfaceOp::Append)
        );

        // 非规范拼写拒绝：混入旧名/重复端点都不是 exact replace 形状。
        let mut row: serde_json::Value =
            serde_json::from_str(line.lines().next().unwrap()).unwrap();
        row["surfaceOp"]["start"] = json!(1);
        assert!(decode_record_line(serde_json::to_string(&row).unwrap().as_bytes(), 3).is_err());

        // v1 退役代保持拒载。
        let v2_row = event_lines(&[append], true, 2);
        assert!(
            decode_record_line(v2_row.as_bytes(), 1)
                .unwrap_err()
                .contains("format-unsupported: v1")
        );
    }

    #[test]
    fn matches_frozen_legacy_dsh_v0_oracle_for_packing_and_repair() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/dsh-oracle/session-jsonl-v0.json"
        ))
        .expect("oracle fixture");
        assert_eq!(fixture["pinnedRevision"], "b150a551b8");
        let sections = &fixture["sections"];
        let chunks = ["a", "b", "c"]
            .into_iter()
            .enumerate()
            .map(|(seq, text)| {
                SessionEvent::new(
                    "assistant/chunk",
                    seq as u64,
                    1000 + seq as i64 * 10,
                    payloads::assistant_chunk(
                        1,
                        1,
                        json!({"type": "text-delta", "index": 0, "text": text}),
                    ),
                )
            })
            .collect::<Vec<_>>();
        let packed_two = pack_chunk_runs(&chunks[..2])
            .iter()
            .map(storage_record_value)
            .collect::<Vec<_>>();
        let packed_three = pack_chunk_runs(&chunks)
            .iter()
            .map(storage_record_value)
            .collect::<Vec<_>>();
        assert_eq!(json!(packed_two), sections["packing"]["two"]);
        assert_eq!(json!(packed_three), sections["packing"]["three"]);
        let decoded = packed_three
            .into_iter()
            .flat_map(|record| decode_storage_record(record).expect("decode packed oracle row"))
            .map(|event| serde_json::to_value(event).expect("serialize decoded event"))
            .collect::<Vec<_>>();
        assert_eq!(json!(decoded), sections["packing"]["decodedThree"]);

        // JavaScript strings can retain a lone UTF-16 surrogate; Rust strings
        // cannot represent one. The oracle pins DSH's `\\ud800` bytes and the
        // compatibility matrix records CLAT's intentional U+FFFD boundary.
        assert!(
            sections["loneSurrogate"]["jsonLine"]
                .as_str()
                .expect("lone JSON line")
                .contains("\\ud800")
        );
        let lone = SessionEvent::new(
            "assistant/chunk",
            0,
            1000,
            payloads::assistant_chunk(
                1,
                1,
                json!({"type": "text-delta", "index": 0, "text": "\u{fffd}"}),
            ),
        );
        assert!(event_lines(&[lone], true, 0).contains('�'));

        let safe = sections["tornTail"]["safePrefix"]
            .as_str()
            .expect("safe prefix");
        let input = format!("{safe}{{\"type\":\"assistant/chunk\",\"seq\":1");
        let scan = scan_raw(input.as_bytes()).expect("torn final record is recoverable");
        assert_eq!(
            scan.events
                .iter()
                .map(|event| event.event_type.as_str())
                .collect::<Vec<_>>(),
            vec!["turn/start"]
        );
        assert_eq!(scan.committed_plain_bytes, safe.len());

        let open = vec![
            SessionEvent::new("turn/start", 0, 0, payloads::turn_start(1)),
            SessionEvent::new("step/start", 1, 1, payloads::step_start(1, 1)),
        ];
        let closers = crate::session::recovery::interrupted_turn_closers(&open)
            .into_iter()
            .map(|event| serde_json::to_value(event).expect("serialize recovery closer"))
            .collect::<Vec<_>>();
        assert_eq!(json!(closers), sections["repair"]["closers"]);
    }

    /// DV-3 current-contract oracle: generated only through DSH 0.1.3's v2
    /// codecs and AssistantStreamAccumulator. This independently pins the
    /// exact header generation, all four embedded stream record variants,
    /// retry attempts, provenance range expansion, and `series` reason.
    /// DSHU-1: session-jsonl oracle re-pinned to `dsh-v0.3.0-rc.2`
    /// (`3c8592f541`). Live sections pin the current V4 writer
    /// (`toHeaderLine` + `eventLines` + `scanLog`); `v4Origins` pins the new
    /// origin value domain (`side`/`rewind`); `legacyV2` preserves the
    /// rc.1-minted V2 bytes verbatim because rc.2 no longer writes V2.
    /// DSHU-2: re-pinned to `dsh-v0.3.0-rc.4` (`22a53e17f6`); all four
    /// contract faces are zero-diff rc.2→rc.4 and the regenerated payload
    /// stayed byte-identical (only pin fields moved).
    #[test]
    fn matches_current_dsh_v4_session_oracle_and_legacy_v2() {
        use sha2::{Digest as _, Sha256};

        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/dsh-oracle/session-jsonl.json"
        ))
        .expect("session oracle fixture");
        assert_eq!(fixture["pinnedRevision"], "22a53e17f6");
        assert!(
            fixture["pinnedCommit"]
                .as_str()
                .unwrap()
                .starts_with("22a53e17f6b4c38096bfa655da76c46f2f9887b3")
        );
        let sections = &fixture["sections"];
        assert_eq!(sections["header"]["stored"]["version"], 4);
        assert_eq!(sections["header"]["stored"]["isSeeded"], false);
        assert_eq!(sections["header"]["requiredIsSeeded"], true);
        assert_eq!(sections["header"]["filename"], "session.v4.jsonl.zstd");

        let artifact = sections["artifact"]["jsonl"]
            .as_str()
            .expect("DSH v4 artifact");
        assert_eq!(
            format!("{:x}", Sha256::digest(artifact.as_bytes())),
            sections["artifact"]["sha256"].as_str().unwrap()
        );
        let scan = scan_raw(artifact.as_bytes()).expect("CLAT reads DSH v4 artifact");
        assert_eq!(scan.header.version, 4);
        assert!(!scan.header.is_seeded);
        assert_eq!(scan.committed_plain_bytes, artifact.len());
        assert_eq!(
            json!(
                scan.events
                    .iter()
                    .map(|event| event.event_type.as_str())
                    .collect::<Vec<_>>()
            ),
            sections["artifact"]["eventTypes"]
        );

        let attempt = scan
            .events
            .iter()
            .find(|event| event.event_type == "assistant/attempt")
            .expect("attempt decoded");
        let message = scan
            .events
            .iter()
            .find(|event| event.event_type == "assistant/message")
            .expect("message decoded");
        let record_types = attempt.data["stream"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            json!(record_types),
            sections["assistantStreams"]["recordTypes"]
        );
        assert_eq!(
            attempt.data["stream"],
            sections["assistantStreams"]["attempt"]["data"]["stream"]
        );
        assert_eq!(
            message.data["stream"],
            sections["assistantStreams"]["message"]["data"]["stream"]
        );
        assert_eq!(message.source_event_seqs, Some(vec![0, 1, 2, 3]));
        assert_eq!(sections["provenance"]["stored"], json!([[0, 3]]));
        assert_eq!(sections["provenance"]["decoded"], json!([0, 1, 2, 3]));
        let physical_message = event_lines(std::slice::from_ref(message), true, 4);
        let physical_message: serde_json::Value = serde_json::from_str(&physical_message).unwrap();
        assert_eq!(physical_message["sourceEventSeqs"], json!([[0, 3]]));

        let request = scan
            .events
            .iter()
            .find(|event| event.event_type == "request/header")
            .expect("request header decoded");
        assert_eq!(request.data["reason"], "series");
        assert_eq!(request.data, sections["requestHeader"]["data"]);

        // V4 origin value domain: side/rewind header lines round-trip
        // byte-exactly through CLAT's released header codec.
        for (key, expected_origin, expected_parent) in [
            (
                "sideLine",
                crate::session::header::SessionOrigin::Side,
                "018f2a64-9d3f-7cde-8123-9a4f2b6c0901",
            ),
            (
                "rewindLine",
                crate::session::header::SessionOrigin::Rewind,
                "018f2a64-9d3f-7cde-8123-9a4f2b6c0902",
            ),
        ] {
            let line = sections["v4Origins"][key].as_str().unwrap();
            let parsed = crate::session::header::SessionHeader::from_line(line)
                .expect("v4 origin header parses")
                .expect("header shape");
            assert_eq!(parsed.origin, Some(expected_origin));
            assert_eq!(
                parsed.parent_session.as_ref().map(|id| id.as_str()),
                Some(expected_parent)
            );
            assert_eq!(parsed.to_line(), line, "{key}: byte-exact round trip");
        }
        assert!(
            !sections["v4Origins"]["frozenV2Refusal"]
                .as_str()
                .unwrap()
                .is_empty(),
            "upstream frozen V2 codec refuses side origins"
        );

        // Legacy V2 read leg: bytes minted at rc.1 (`d347e70390`) are kept
        // verbatim under `legacyV2` and must still scan identically.
        let legacy = &sections["legacyV2"];
        assert_eq!(legacy["header"]["stored"]["version"], 2);
        let legacy_artifact = legacy["artifact"]["jsonl"].as_str().unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(legacy_artifact.as_bytes())),
            legacy["artifact"]["sha256"].as_str().unwrap()
        );
        let legacy_scan =
            scan_raw(legacy_artifact.as_bytes()).expect("CLAT reads legacy V2 artifact");
        assert_eq!(legacy_scan.header.version, 2);
        assert!(!legacy_scan.header.is_seeded);
        assert_eq!(legacy_scan.committed_plain_bytes, legacy_artifact.len());

        // Rust cannot retain a lone UTF-16 surrogate; the intentional U+FFFD
        // ingress boundary remains explicit under the current embedded stream.
        assert!(
            sections["loneSurrogate"]["jsonLine"]
                .as_str()
                .unwrap()
                .contains("\\ud800")
        );
        let safe = sections["tornTail"]["safePrefix"].as_str().unwrap();
        let torn = format!("{safe}{{\"type\":\"assistant/attempt\",\"seq\":1");
        let torn_scan = scan_raw(torn.as_bytes()).expect("v4 torn tail");
        assert_eq!(torn_scan.committed_plain_bytes, safe.len());
        assert_eq!(torn_scan.events[0].event_type, "turn/start");
    }

    fn sample_events() -> Vec<SessionEvent> {
        vec![
            SessionEvent::new("turn/start", 0, 1001, payloads::turn_start(1)),
            SessionEvent::new("user/message", 1, 1002, payloads::user_message("hello"))
                .append(Vec::new()),
            SessionEvent::new(
                "turn/end",
                2,
                1003,
                payloads::turn_end(1, &crate::session::event::TurnEndReason::Completed),
            ),
        ]
    }

    #[test]
    fn raw_round_trip_preserves_events_and_header() {
        let events = sample_events();
        let file =
            materialized_bytes(&header(), &events, JsonlCompression::None, true).expect("encode");
        let scan = scan_raw(&file).expect("scan");
        assert_eq!(scan.header, header());
        assert_eq!(scan.events, events);
        assert_eq!(scan.committed_plain_bytes, file.len());
    }

    #[test]
    fn torn_final_line_is_dropped_not_error() {
        let file = materialized_bytes(&header(), &sample_events(), JsonlCompression::None, true)
            .expect("encode");
        let torn = &file[..file.len() - 10];
        let scan = scan_raw(torn).expect("scan");
        // The torn turn/end line is incomplete: prefix kept without it.
        assert_eq!(scan.events.len(), 2);
        assert!(scan.committed_plain_bytes < torn.len());
    }

    #[test]
    fn mid_log_corruption_kept_prefix_and_surfaces_on_turn_end() {
        let mut file =
            materialized_bytes(&header(), &sample_events(), JsonlCompression::None, true)
                .expect("encode");
        // Corrupt the second event line (user/message) in place.
        let second_line_start = file[file.iter().position(|b| *b == b'\n').unwrap() + 1..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|end| end + file.iter().position(|b| *b == b'\n').unwrap() + 2)
            .unwrap();
        file[second_line_start] = b'{';
        file[second_line_start + 1] = b'x';
        // turn/end later in the committed region makes the damage fatal.
        assert!(scan_raw(&file).is_err());
    }

    #[test]
    fn zstd_round_trip_two_frames_and_recovery_of_torn_tail() {
        let events = sample_events();
        let file =
            materialized_bytes(&header(), &events, JsonlCompression::Zstd, true).expect("encode");
        let (plain, torn) = decode_zstd_log(&file).expect("decode");
        assert_eq!(torn, None);
        let scan = scan_raw(&plain).expect("scan");
        assert_eq!(scan.events, events);

        // Append one more batch, then tear it mid-frame: salvage keeps the
        // complete records of the torn frame.
        let extra = vec![SessionEvent::new(
            "todo/write",
            3,
            1100,
            payloads::todo_write(&[("t".into(), "pending")]),
        )];
        let mut torn_file = file.clone();
        torn_file.extend_from_slice(
            &append_batch_bytes(&extra, JsonlCompression::Zstd, true).expect("encode"),
        );
        let torn_file = &torn_file[..torn_file.len() - 4];
        let (plain, torn_at) = decode_zstd_log(torn_file).expect("decode");
        assert!(torn_at.is_some(), "the structural tear is still reported");
        let scan = scan_raw(&plain).expect("scan");
        // The torn frame was small: its single record survived whole in the
        // salvaged plaintext, exactly what recovery must preserve.
        assert_eq!(scan.events.len(), 4);
        assert_eq!(scan.events[3].event_type, "todo/write");
    }

    #[test]
    fn first_frame_with_more_than_a_header_line_is_rejected() {
        let bad = b"{\"type\":\"session\"}\n{\"type\":\"turn/start\"}\n";
        let frame = crate::session::zstd_frames::compress_frame(bad).expect("compress");
        assert!(assert_exactly_one_header_line(bad).is_err());
        let _ = frame;
    }

    #[test]
    fn event_lines_packing_matches_expected_layout() {
        let events = sample_events();
        let lines = event_lines(&events, false, 2);
        assert_eq!(lines.lines().count(), 3);
        let packed = event_lines(&events, true, 2);
        assert_eq!(packed.lines().count(), 3, "no chunk runs to pack here");
        assert_eq!(lines, packed);
        let _ = json!({});
    }
}
