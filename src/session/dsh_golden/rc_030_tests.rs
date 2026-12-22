//! DSHU-1: DSH 0.3.0-rc.2(钉靶 `3c8592f541`)V4 头部 origin 值域扩展的
//! 读者侧行为。金样由钉靶真实 header 构造器 + released 物理编码器铸造
//! (gen-dshu1-rc2-origins.mts,重生两次字节一致):side(/side 分叉)与
//! rewind(撤回子代,客户端半件已下架、持久层事实保留)都是**普通会话**
//! (上游 "remain readable and listed as ordinary Sessions";
//! `hasApiSessionSubagentOwner` 只对 `origin === 'subagent'` 特判)。
//! 裁定(2026-12-16 任务书 W1):读侧收编 + header 往返逐字保真,
//! resume 照普通会话放行;写侧不新增任何生产路径(INV-5)。
//! pre-fix 红:两金样在打开处即被旧值域整档拒载(header.rs 单变体时期
//! `unknown origin \`side\`` / `\`rewind\`` 的 Malformed 拒绝,
//! 证据已落巡查档案 §1)。
//! DSHU-2(2026-12-22):钉靶推进 `dsh-v0.3.0-rc.4`(`22a53e17f6`)。
//! rc.2→rc.4 四契约面(session-format src / known-event-types /
//! gateway wire / lease.ts)零源码差异,金样文件名保留 rc.2 铸造标记,
//! 字节继续有效。
use super::tests::{key_for, load_golden, mount_fixture_generation};
use crate::session::persistence::JsonlCompression;

const SIDE: (&str, &str) = (
    "v4-side-origin-0.3.0-rc2.jsonl.zstd",
    "018f2a64-9d3f-7cde-8123-9a4f2b6c2a01",
);
const REWIND: (&str, &str) = (
    "v4-rewind-origin-0.3.0-rc2.jsonl.zstd",
    "018f2a64-9d3f-7cde-8123-9a4f2b6c2b01",
);
const SIDE_SOURCE: &str = "018f2a64-9d3f-7cde-8123-9a4f2b6c0901";
const REWIND_SOURCE: &str = "018f2a64-9d3f-7cde-8123-9a4f2b6c0902";

fn mounted(
    fixture: (&str, &str),
) -> (
    std::path::PathBuf,
    crate::session::persistence::JsonlBackend,
) {
    let (root, backend) = mount_fixture_generation(fixture.0, fixture.1, 4);
    (root, backend)
}

/// 判别腿 1(side):金样装载成功、事件全量可读、header 携带 side +
/// parentSession 指名源会话。删掉 `SessionOrigin::Side` 变体或 admission
/// 的普通会话放行,此测试红。
#[test]
fn dsh_030_side_origin_session_loads_as_an_ordinary_session() {
    let (root, backend) = mounted(SIDE);
    let events = load_golden(&backend, SIDE.1);
    let header = backend
        .header_snapshot(&key_for(SIDE.1))
        .expect("side header readable");
    crate::test_support::cleanup_tree(&root);
    assert_eq!(events.len(), 6, "one complete ordinary turn");
    assert_eq!(
        header.origin,
        Some(crate::session::header::SessionOrigin::Side)
    );
    assert_eq!(
        header.parent_session.as_ref().map(|id| id.as_str()),
        Some(SIDE_SOURCE)
    );
    assert_eq!(
        header.delegation_depth, 0,
        "a side child is not a delegation"
    );
}

/// 判别腿 2(rewind):同款装载 + 头字段保真;客户端半件已下架但持久
/// 层事实必须保留(任务书钉靶引用原文)。
#[test]
fn dsh_030_rewind_origin_session_loads_with_lineage_verbatim() {
    let (root, backend) = mounted(REWIND);
    let events = load_golden(&backend, REWIND.1);
    let header = backend
        .header_snapshot(&key_for(REWIND.1))
        .expect("rewind header readable");
    crate::test_support::cleanup_tree(&root);
    assert_eq!(events.len(), 6);
    assert_eq!(
        header.origin,
        Some(crate::session::header::SessionOrigin::Rewind)
    );
    assert_eq!(
        header.parent_session.as_ref().map(|id| id.as_str()),
        Some(REWIND_SOURCE)
    );
}

/// INV-4(round-trip 保真):读入的 header(含 origin/parentSession)经
/// `to_line` 写出逐字一致——写侧不生产新 origin(INV-5),只是读入
/// 值的原样回写。
#[test]
fn dsh_030_new_origin_headers_round_trip_byte_exactly() {
    for fixture in [SIDE, REWIND] {
        let (root, backend) = mounted(fixture);
        let key = key_for(fixture.1);
        let log = crate::session::path_layout::log_path(
            &root,
            Some("/Users/deng/Documents/GitHub/clat"),
            &key.id,
            JsonlCompression::Zstd,
        );
        let raw = std::fs::read(&log).expect("fixture bytes");
        let raw_header_line = {
            let mut decoder = zstd::stream::read::Decoder::new(&raw[..]).expect("zstd");
            let mut text = String::new();
            std::io::Read::read_to_string(&mut decoder, &mut text).expect("utf8");
            text.split('\n').next().expect("header row").to_owned()
        };
        let header = backend.header_snapshot(&key).expect("header");
        crate::test_support::cleanup_tree(&root);
        let line = header.to_line();
        assert_eq!(
            line, raw_header_line,
            "CLAT V4 header serialization matches DSH rc.2 byte-for-byte (splitV4Origin key order)"
        );
        assert!(
            line.contains(match header.origin {
                Some(crate::session::header::SessionOrigin::Side) => "\"origin\":\"side\"",
                Some(crate::session::header::SessionOrigin::Rewind) => "\"origin\":\"rewind\"",
                _ => "\"origin\":\"subagent\"",
            }),
            "origin survives the round trip: {line}"
        );
        assert!(
            line.contains("parentSession"),
            "lineage field preserved: {line}"
        );
        let back = crate::session::header::SessionHeader::from_line(&line)
            .expect("parse")
            .expect("header");
        assert_eq!(back.origin, header.origin);
        assert_eq!(back.parent_session, header.parent_session);
        assert_eq!(back.to_line(), line, "byte-exact round trip");
    }
}

/// `/update` 幂等 no-op:两金样已是 V4,ensure-current 不动源字节、
/// 目录零残留。
#[test]
fn dsh_030_update_is_idempotent_noop_on_current_generation() {
    for fixture in [SIDE, REWIND] {
        let (root, backend) = mounted(fixture);
        let key = key_for(fixture.1);
        let log = crate::session::path_layout::log_path(
            &root,
            Some("/Users/deng/Documents/GitHub/clat"),
            &key.id,
            JsonlCompression::Zstd,
        );
        let before = std::fs::read(&log).expect("source bytes");
        backend
            .upgrade_legacy(&key)
            .expect("already current: no-op");
        assert_eq!(
            std::fs::read(&log).expect("bytes after"),
            before,
            "current-generation /update leaves the source untouched"
        );
        crate::test_support::cleanup_tree(&root);
    }
}

/// INV-1(fail-closed 不放松):未知 origin 仍整档拒绝——上游后续再扩
/// 值域,CLAT 按损坏拒载而不是误读。手工把金样头改成 `bogus` 再装载。
#[test]
fn dsh_030_unknown_origin_still_refuses_the_whole_log() {
    let (root, backend) = mounted(SIDE);
    let key = key_for(SIDE.1);
    let log = crate::session::path_layout::log_path(
        &root,
        Some("/Users/deng/Documents/GitHub/clat"),
        &key.id,
        JsonlCompression::Zstd,
    );
    // 重写一份 None 压缩、origin:bogus 的日志(直接构造,不走 DSH 编码)。
    let source = backend
        .header_snapshot(&key)
        .expect("header snapshot before rewrite");
    let bogus = source.to_line().replace(
        match source.origin {
            Some(crate::session::header::SessionOrigin::Side) => "\"origin\":\"side\"",
            _ => "\"origin\":\"rewind\"",
        },
        "\"origin\":\"bogus\"",
    );
    std::fs::remove_file(&log).expect("remove zstd log");
    let plain = log.with_extension("jsonl");
    std::fs::write(&plain, format!("{bogus}\n")).expect("plain log");
    // 重新挂载:None 压缩后端按明文装载,header 解析在 list/load 两处
    // 都必须把 bogus 当损坏拒绝。
    let plain_backend =
        crate::session::persistence::JsonlBackend::new(root.clone(), JsonlCompression::None, false);
    assert!(
        plain_backend.header_snapshot(&key).is_err(),
        "unknown origin must refuse the log"
    );
    let listed: Vec<_> = plain_backend
        .list_headers()
        .expect("list")
        .into_iter()
        .filter(|header| header.id.as_str() == SIDE.1)
        .collect();
    assert!(listed.is_empty(), "list skips the unknown-origin log");
    crate::test_support::cleanup_tree(&root);
}

/// INV-3(普通会话语义):side/rewind 不命中任何 subagent 特判——
/// 三处下游逐一钉住(archives 归档列举 / portable 入口)。
#[test]
fn dsh_030_side_and_rewind_never_match_subagent_branches() {
    let (root, backend) = mounted(SIDE);
    let header = backend
        .header_snapshot(&key_for(SIDE.1))
        .expect("side header");
    crate::test_support::cleanup_tree(&root);
    // session_query/archives.rs 的 children 收集:只收 Subagent。
    assert_ne!(
        header.origin,
        Some(crate::session::header::SessionOrigin::Subagent),
        "side is not classified as a subagent child"
    );
    // admission:side/rewind 放行(普通会话),subagent 仍拒。
    let mut side = crate::session::header::SessionHeader::new(
        crate::session::id::SessionId::new("side-resume"),
        None,
        1,
    );
    side.origin = Some(crate::session::header::SessionOrigin::Side);
    side.parent_session = Some(crate::session::id::SessionId::new("source"));
    assert_eq!(
        crate::session::admission::admit_header(&side),
        Ok(()),
        "side resumes as an ordinary session"
    );
    let mut rewind = side.clone();
    rewind.origin = Some(crate::session::header::SessionOrigin::Rewind);
    assert_eq!(
        crate::session::admission::admit_header(&rewind),
        Ok(()),
        "rewind resumes as an ordinary session"
    );
    let mut subagent = side;
    subagent.origin = Some(crate::session::header::SessionOrigin::Subagent);
    assert!(
        crate::session::admission::admit_header(&subagent).is_err(),
        "subagent origin still refuses resume"
    );
    // subagent 的 delegation 兜底独立成立:无 origin 但深度 > 0 也拒。
    let mut delegated = crate::session::header::SessionHeader::new(
        crate::session::id::SessionId::new("delegated"),
        None,
        1,
    );
    delegated.delegation_depth = 1;
    assert!(crate::session::admission::admit_header(&delegated).is_err());
}
