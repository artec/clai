//! 语义终端快照测试（phase-1 P0-1）。
//!
//! 快照对象是语义投影——每行 `(文本, 非默认样式区间)` 加光标/滚动状态
//! 头注记，不是像素也不是事件序列（G1）。动画确定性由 App 上的测试钩
//! （`test_freeze_tick` / `test_thinking_elapsed`）保证；同一输入序列连
//! 绘两次必须产生同一投影。期望文件在 `tests/fixtures/tui-snapshots/`，
//! 场景与文件一一对应（无孤儿文件）；刷新用
//! `CLAT_REFRESH_SNAPSHOTS=1 cargo test`，每次刷新必须逐一说明原因。

use super::App;
mod visual_upgrade;
use super::status::Phase;
use super::theme;

/// FL 族病历（2026-09-08，--test-threads 96 放大复现）：后台准入/回执
/// 的进度等待用 2s 硬期限，CPU 饥饿下墙钟到点即假红。进度等待（事件
/// 必然到达，期限只防挂）统一 60s；**缺席断言**（Timeout => {} 语义）
/// 不在此列，保持紧期限。
const ADMISSION_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

use super::{conversation_wrap_width, slice_by_columns};
use crate::dsh::backend::{DshEvent, DshTask, TaskReply};
use crate::test_support::{LiveGlmProviderPlugin, TestBehavior, TestProviderPlugin, roots};
use crate::tui::conversation::{CardState, ConversationModel, ToolCardVisibility};
use crate::tui::dialogs::RenameDialog;
use crate::tui::dsh_events::DshState;
use crate::tui::permission_picker::PermissionPicker;
use crate::tui::session_picker::SessionPicker;
use crate::tui::worker::{SteeringAdmissionFinished, UiEvent, WorkerMessage};
use crate::{BootstrapApplication, ModelEvent, PermissionRequest, Project, RunEvent, ToolEffect};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use ratatui::backend::{Backend, TestBackend};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

/// 场景注册表：`snapshot_files_form_a_closed_set` 据此校验目录无孤儿文件。
///
/// 2026-08-19 批量刷新（24 个既有场景）：输入框 block 右上角新增权限
/// 档位名（默认档 `Project Write`，与左上角 Message 对称）——本批引入
/// 权限三档后的全局可见变化；help-dialog 额外因 /permission、/rename
/// 两行命令条目而变化。新增场景：permission-picker /
/// permission-confirm-full / permission-dialog-read-only-reviewed / session-title /
/// rename-dialog / rename-not-named。
/// 2026-08-19 同日二次刷新：权限命令更名 `/permission` → `/perm`
///（长名保留为别名）——permission-picker / permission-confirm-full 的
/// 弹框标题与 help-dialog 的命令行随之变化。
/// 2026-08-23 批量刷新（34 个既有场景，D-2 闪光点吸收 · 设计档案 §4
/// 负责人拍板的三项风格改进）：① 标题栏标识加 ◆ 前缀且模型名段改
/// 主题蓝 `Role::ModelAccent`；② 全部边框 title 前后空一格
/// （popup_block 构造器内聚，含 Conversation/Message/权限档位角标）；
/// ③ 其余零变化（INV-U8 例外清单只此三项）。同日二次刷新：◆ 菱形
/// 前缀按负责人 dogfood 反馈撤下（"好丑"），local 标识回到裸 `CLAT`。
/// 同日三次刷新（1 个场景）：dsh-model-picker——标题栏模型标签从裸
/// id（`deepseek · deepseek-chat`）升级为展示名（`DeepSeek ·
/// DeepSeek Chat`，名字目录 prime 解析，负责人 dogfood 第三轮反馈）。
/// 同日四次刷新与新增（档位接入）：dsh-model-picker 再刷——fixture 补
/// reasoning.efforts + current.reasoningEffort，标题栏出现
/// `· Thinking · High` 档位段、当前模型行常显档位、footer 提示
/// ⇧Tab；新场景 dsh-model-effort——二级高亮行 Shift+Tab 后行内呈现
/// pending 档位（`fast general model · max ●`）。
/// 2026-09-02 批量刷新与新增（SC 组技能与命令面，A1/A2/A3 裁定）：
/// help-dialog 重钉——命令节按权威顺序表十五行重排（会话→上下文→
/// 模型→安全→扩展→实验→元；/local-memory /sub 成为主名，/skill 落扩展组），
/// 并新增前端本地 Composer 节（/attach /paste-image /attachments clear，
/// INV-SC-3）；context-dialog 重钉——新增 "Invoked skill" 估算行（SC-2，
/// 未武装时为 0）；新场景 skills-dialog——/skill 列表弹窗（bundled 五条
/// 含 grill-me，来源层与 requires-execution 呈现）。
/// 2026-09-02 三次刷新（TC 组 Tencent Hy 接入）：model-picker 与
/// model-editor-escape 两场景重钉——一级列表新增 Tencent 厂商行
/// （五厂商 + Custom = 6 行，Hy4/Hy3 条目）。
/// 同日四次刷新（TC-2 口径修正）：model-picker 再钉——Tencent 一级
/// 行更名 "Hy Token Plan"（归队计划名命名模式，负责人二次裁定）。
/// 2026-09-02 五次刷新与新增（CP-2 帮助归位与命令短名，A4/A5/A6）：
/// 新场景 help-dialog-end——首页快照只锁命令节，尾页（滚动钳制位）
/// 补锁 Composer/Keys 节；help-dialog 本身零变化（命令节未动）。
/// Composer 节改三行短主名（/pi, /paste-image；/ac, /attach-clear,
/// /attachments clear），Ctrl+V 归位 Keys 节（A4 四组 12 行：输入与
/// 提交 / 运行控制 / 浏览与显示 / 选择与复制）。
/// 2026-09-02 六次刷新（CP-3 弹窗守卫收窄为仅横向）：21 个含弹窗
/// 场景重钉——clear_popup_with_guards 不再上下各扩一行，弹框上/下
/// 紧邻行恢复显示压暗底层 UI（此前被守卫清成空白；每场景恰两行、
/// 框内零变化）。CP-4 同批：help-dialog-end 尾页 Composer 行三名改
/// 两名（/ac, /attach-clear——退役全拼不再宣传）。
/// 2026-09-03 刷新（VP-2 内置矩阵终态）：model-picker 与
/// model-picker-vendor 两场景重钉——Qwen Token Plan 一级行 "1 models"
/// → "2 models"（增量预设 qwen3.8-flash），二级列表新增 flash 行
/// （Qwen3.8 Max + Qwen3.8 Flash 两模型）。
/// 2026-09-03 刷新（VP-3）：model-picker / model-picker-vendor 增加本地
/// `⧉` 图片能力标识与图例；model-picker、permission-picker、dsh-resume-
/// picker、dsh-model-picker、dsh-permission-picker 的导航行改为全内宽
/// REVERSED，当前项 `✓` 固定最右列。能力未知的 dsh 模型行不显示 `⧉`。
/// dsh-model-effort 同步当前项新几何；attachment-failure-restore 的本地
/// 已验证测试模型标题同步显示 `⧉`。
/// 2026-09-03 二次刷新（VP-3 返工二轮→四轮定稿，负责人三条）：①`✓`
/// **永远紧贴名称之前的固定列**——锚定名称、不绑定行首：有数字列
/// （model/session picker）为 `1 ✓ 名称`（数字列之后、名称列之前），
/// 无数字列（permission 等）为 `✓ 名称`；未选中该列留空；字形
/// U+2713 纯文本形。②名称列放宽为舒适定宽 40 列（名称+⧉ 单元整体
/// 省略号截断，内置名永不截断），hint 从固定列起排；③图例撤独立行
/// 并入说明行行尾（`· ⧉ images`），/help 不加图例。受影响快照：
/// model-picker、model-picker-vendor、dsh-resume-picker、
/// dsh-model-picker、dsh-model-effort（permission-picker 无数字列、
/// 几何不变未动）。
/// 2026-09-04 三次刷新（审计 F-1 修复 + 负责人五轮微调，审计
/// `docs/audit/2026-09-04-vp3-rework2-vp4-review.md`）：①local /model
/// 弹框高度回 rows+4——`chrome_height` 遗留返工一轮的 5 造成内容与
/// 说明行之间**双空行**（model-picker、model-picker-vendor 重钉为
/// 单空行）；②无数字列行改 ` ✓ 名称`——✓ 前一个空格不顶左缘、✓
/// 与名称之间恰一个空格（permission-picker、dsh-permission-picker
/// 重钉；名称仍恒定第 3 列）。
/// 2026-09-10 刷新（SF-1 DeepSeek V4.1 Flash 预设更新）：model-picker
/// 重钉——DeepSeek 一级行 "3 models" → "2 models"（V4.0 Flash 与
/// Vision Exp 官方下架，目录剩 V4.1 Flash + Pro 两模型）。
const SCENARIOS: &[&str] = &[
    "plugin-installed-short",
    "plugin-market-short",
    "plugin-review",
    "plugin-config",
    "plugin-remove",
    // 2026-09-05 PU-2/3: core-driven Plan/Goal title markers and scrollable
    // read-only command dialogs; existing idle/permission styling is unchanged.
    "plan-marker",
    "goal-marker",
    "memory-dialog",
    "memory-dialog-end",
    "goal-dialog",
    "subagent-dialog",
    "idle-transcript-80",
    "idle-transcript-40",
    "startup-loading",
    "conversation-with-messages",
    "conversation-history-window",
    "selection-highlight",
    "trust-dialog",
    "permission-dialog",
    "permission-dialog-reviewed",
    "phase-waiting",
    "phase-thinking",
    "phase-responding",
    "phase-executing",
    "model-picker",
    "model-picker-vendor",
    "tool-card-collapsed",
    "tool-card-expanded",
    "tool-card-hidden",
    "tool-card-denied",
    "turn-end-notice",
    "markdown-table",
    "markdown-cjk-wrap",
    "steer-badge",
    "steer-pending-recall",
    "steered-transcript",
    "ask-dialog-options",
    "ask-dialog-custom",
    "help-dialog",
    "help-dialog-end",
    "skills-dialog",
    "mcp-dialog",
    "permission-picker",
    "permission-confirm-full",
    "permission-dialog-read-only-reviewed",
    "session-title",
    // 2026-10-18 新增（AG-DOGFOOD-9 / TITLE-CUT-1）：56 列窄终端下 CJK
    // 会话右标题按显示宽度省略（19 汉字+…）且不覆盖左侧 Conversation
    // 标签的排版锁；旧码 chars 计数会放行 48 列宽标题。
    "session-title-narrow",
    "rename-dialog",
    "rename-not-named",
    "attachment-chip",
    "attachment-multi",
    "attachment-steering",
    "attachment-failure-restore",
    // MF-DEV-1：native 宿主壳复用 dsh 的连接状态视觉语法。
    "native-host-online",
    "native-host-offline",
    // D-2 §7.2：dsh 快照族（App 单壳——同一 draw 管线，事件/状态注入）。
    "dsh-connecting",
    "dsh-idle",
    "dsh-running-phase",
    "dsh-approval-dialog",
    "dsh-ask-dialog",
    "dsh-resume-picker",
    "dsh-model-picker",
    "dsh-model-effort",
    "dsh-permission-picker",
    "dsh-rename-dialog",
    "dsh-disconnected",
    "dsh-unknown-events",
    "dsh-steer-badge",
    // 2026-10-17 新增（AG-DOGFOOD-6 / CMDPOP-1）：`/` 命令补全浮层的
    // 排版回归锁——正文逻辑行折行（含 CJK 与内部 \n）、正文/footer 分隔
    // 空行、footer Dim 弱化、紧贴输入框等宽几何。窄屏 48×16 覆盖 footer
    // 自身折行与安全退化。
    "command-picker",
    "command-picker-narrow",
];

fn snapshot_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tui-snapshots")
}

/// 真实 App + TestBackend 的驱动装置。生产事件循环之外逐条注入
/// UiEvent、以 TestBackend 绘制、投影为可 review 文本。
pub(crate) struct Harness {
    pub(crate) app: App,
    pub(crate) terminal: Terminal<TestBackend>,
    pub(crate) project_root: PathBuf,
    pub(crate) storage_root: PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(application) = self.app.application.take() {
            let _ = application.close();
        }
    }
}

// FIX-5/CA-08：测试记录 sink——单元/快照测试不写真实终端或系统
// 剪贴板；R5-2 以此断言「编码正确 + 调用时机」。
thread_local! {
    static CLIPBOARD_BYTES: std::cell::RefCell<Vec<u8>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static COPIED_TEXT: std::cell::RefCell<String> =
        const { std::cell::RefCell::new(String::new()) };
}

fn reject_osc_clipboard(_: &[u8]) -> bool {
    false
}

fn record_plain_clipboard(text: &str) -> bool {
    COPIED_TEXT.with(|cell| *cell.borrow_mut() = text.to_owned());
    true
}

fn recording_clipboard_sink(bytes: &[u8]) -> bool {
    CLIPBOARD_BYTES.with(|cell| cell.borrow_mut().extend_from_slice(bytes));
    true
}

fn test_png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([4, 8, 15, 255]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("encode test png");
    bytes
}

#[test]
fn core_staged_clipboard_drafts_release_on_remove_clear_and_durable_claim_only() {
    let mut harness = Harness::trusted("clipboard-draft-lifecycle", 80, 24);
    let store = harness
        .app
        .application
        .as_ref()
        .expect("trusted application")
        .draft_image_store()
        .unwrap();
    let bytes = test_png(8, 6);

    let removed = store
        .stage_png(&bytes)
        .expect("stage removable clipboard image");
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [removed.clone()])
        .unwrap();
    assert!(harness.app.handle_attachment_command("/image remove 1"));
    assert!(!removed.exists(), "remove reclaims a core-staged raw image");

    let cleared = store
        .stage_png(&bytes)
        .expect("stage clearable clipboard image");
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [cleared.clone()])
        .unwrap();
    assert!(harness.app.handle_attachment_command("/ac"));
    assert!(!cleared.exists(), "clear reclaims a core-staged raw image");

    // CP-4：退役全拼在 App 面同样被拦截（返回 true = 消费掉输入、
    // 不落普通消息），草稿保持原样——迁移提示不是清空。
    let hinted = store
        .stage_png(&bytes)
        .expect("stage image for the retired-spelling hint leg");
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [hinted.clone()])
        .unwrap();
    assert!(
        harness.app.handle_attachment_command("/attachments clear"),
        "the retired spelling must be intercepted, never sent as a message"
    );
    assert_eq!(harness.app.attachments.len(), 1, "the hint does not clear");
    assert!(harness.app.handle_attachment_command("/ac"));
    assert!(!hinted.exists(), "/ac still clears after the hint");

    let user_source = harness.project_root.join("user-owned.png");
    std::fs::write(&user_source, &bytes).unwrap();
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [user_source.clone()])
        .unwrap();
    harness.app.clear_attachment_draft();
    assert!(
        user_source.exists(),
        "composer cleanup must never delete a user-selected /attach source"
    );

    let unclaimed = store
        .stage_png(&bytes)
        .expect("stage queued clipboard image");
    harness
        .app
        .remember_native_steering("not claimed".into(), vec![unclaimed.clone()]);
    assert!(
        unclaimed.exists(),
        "queue acknowledgement is not the durable claim point"
    );

    let claimed = store
        .stage_png(&bytes)
        .expect("stage claimed clipboard image");
    harness
        .app
        .remember_native_steering("claimed".into(), vec![claimed.clone()]);
    harness.run_event(RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("claimed"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    assert!(
        !claimed.exists(),
        "durable SteeringApplied releases its raw clipboard source"
    );
    assert!(
        unclaimed.exists(),
        "a different unclaimed draft remains retryable"
    );

    // A claim can arrive while the admission worker temporarily owns the
    // Application facade. Presentation authority is removed immediately, but
    // physical cleanup waits for that exact owner to return.
    let deferred = store
        .stage_png(&bytes)
        .expect("stage deferred clipboard image");
    harness
        .app
        .remember_native_steering("deferred".into(), vec![deferred.clone()]);
    let application = harness.app.application.take().expect("move application");
    harness.run_event(RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("deferred"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    assert!(deferred.exists());
    assert_eq!(
        harness.app.deferred_core_staged_releases.as_slice(),
        std::slice::from_ref(&deferred)
    );
    harness.app.application = Some(application);
    harness
        .app
        .release_core_staged_attachment_paths(std::iter::empty());
    assert!(!deferred.exists());
    assert!(harness.app.deferred_core_staged_releases.is_empty());
}

/// CP four-leg discriminator, image leg: Ctrl+V invokes the shared explicit
/// reader once, and the returned PNG is owned by the existing stage_png/H-17
/// registry rather than by a frontend-only path or cleanup lifecycle.
#[test]
fn ctrl_v_image_uses_existing_clipboard_staging_and_attachment_rail() {
    use crate::tui::attachments::{ClipboardPasteMode, PreparedClipboardPaste};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut harness = Harness::trusted("ctrl-v-image", 80, 24);
    let probes = Arc::new(AtomicUsize::new(0));
    let staged = Arc::new(std::sync::Mutex::new(None));
    let probe_count = Arc::clone(&probes);
    let staged_path = Arc::clone(&staged);
    harness.app.clipboard_paste_reader = Arc::new(move |stager, mode| {
        probe_count.fetch_add(1, Ordering::SeqCst);
        assert_eq!(mode, ClipboardPasteMode::ImageOrText);
        let path = stager
            .expect("local Ctrl+V image uses the application draft store")
            .stage_png(&test_png(9, 7))?;
        *staged_path.lock().unwrap() = Some(path.clone());
        Ok(PreparedClipboardPaste::Image(path))
    });
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL);
    let prepared = events
        .recv_timeout(Duration::from_secs(2))
        .expect("Ctrl+V clipboard worker result");
    harness.event(prepared);

    assert_eq!(probes.load(Ordering::SeqCst), 1, "one explicit probe");
    assert_eq!(harness.app.attachments.len(), 1);
    assert_eq!(
        harness.app.attachments.rows().next().as_deref(),
        Some("[Image #1]"),
        "the composer shows the image without its staged file name"
    );
    let path = staged.lock().unwrap().clone().expect("staged path");
    assert_eq!(
        harness.app.attachments.paths(),
        vec![path.clone()],
        "the draft is the core-staged clipboard file"
    );
    assert!(path.exists(), "the draft stays retryable before claim");
    assert!(harness.app.handle_attachment_command("/ac"));
    assert!(
        !path.exists(),
        "the existing clipboard registry reclaims Ctrl+V drafts"
    );
}

/// CP four-leg discriminator, text leg: the same explicit key probe falls
/// back to ordinary composer insertion without creating an attachment.
#[test]
fn ctrl_v_text_falls_back_to_ordinary_composer_insertion() {
    use crate::tui::attachments::{ClipboardPasteMode, PreparedClipboardPaste};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut harness = Harness::trusted("ctrl-v-text", 80, 24);
    let probes = Arc::new(AtomicUsize::new(0));
    let probe_count = Arc::clone(&probes);
    harness.app.clipboard_paste_reader = Arc::new(move |_stager, mode| {
        probe_count.fetch_add(1, Ordering::SeqCst);
        assert_eq!(mode, ClipboardPasteMode::ImageOrText);
        Ok(PreparedClipboardPaste::Text("hello\nclipboard".into()))
    });
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL);
    harness.event(
        events
            .recv_timeout(ADMISSION_WAIT)
            .expect("Ctrl+V text result"),
    );

    assert_eq!(probes.load(Ordering::SeqCst), 1);
    assert_eq!(harness.app.input.text(), "hello\nclipboard");
    assert!(harness.app.attachments.is_empty());
}

/// CP four-leg discriminator, empty leg: no modal is opened and the
/// unavailable content is explained on the transient status line.
#[test]
fn ctrl_v_empty_clipboard_flashes_status_without_mutating_composer() {
    use crate::tui::attachments::PreparedClipboardPaste;

    let mut harness = Harness::trusted("ctrl-v-empty", 80, 24);
    harness.app.clipboard_paste_reader =
        Arc::new(|_stager, _mode| Ok(PreparedClipboardPaste::Empty));
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL);
    harness.event(
        events
            .recv_timeout(ADMISSION_WAIT)
            .expect("Ctrl+V empty result"),
    );

    assert_eq!(harness.app.status, "clipboard is empty or unreadable");
    assert!(harness.app.input.text().is_empty());
    assert!(harness.app.attachments.is_empty());
    assert!(harness.app.info_dialog.is_none());
}

/// CP-I1 discriminator: terminal bracketed paste is a separate event path
/// and must never invoke the system clipboard reader. Removing that routing
/// boundary makes this assertion red even when the pasted payload is text.
#[test]
fn bracketed_paste_remains_zero_clipboard_probe() {
    use crate::tui::attachments::PreparedClipboardPaste;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut harness = Harness::trusted("bracketed-paste-zero-probe", 80, 24);
    let probes = Arc::new(AtomicUsize::new(0));
    let probe_count = Arc::clone(&probes);
    harness.app.clipboard_paste_reader = Arc::new(move |_stager, _mode| {
        probe_count.fetch_add(1, Ordering::SeqCst);
        Ok(PreparedClipboardPaste::Text("wrong source".into()))
    });

    harness.event(UiEvent::Terminal(Event::Paste("terminal payload".into())));

    assert_eq!(probes.load(Ordering::SeqCst), 0);
    assert_eq!(harness.app.input.text(), "terminal payload");
}

/// CP-I3: modal owners see Ctrl+V before the composer shortcut, matching the
/// existing `/paste-image` command's inability to bypass a dialog.
#[test]
fn ctrl_v_respects_modal_key_ownership() {
    use crate::tui::attachments::PreparedClipboardPaste;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut harness = Harness::trusted("ctrl-v-modal-gate", 80, 24);
    let probes = Arc::new(AtomicUsize::new(0));
    let probe_count = Arc::clone(&probes);
    harness.app.clipboard_paste_reader = Arc::new(move |_stager, _mode| {
        probe_count.fetch_add(1, Ordering::SeqCst);
        Ok(PreparedClipboardPaste::Text("must not paste".into()))
    });
    harness.type_text("/help ");
    harness.key(KeyCode::Enter);
    assert!(harness.app.info_dialog.is_some());

    harness.key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL);

    assert_eq!(probes.load(Ordering::SeqCst), 0);
    assert!(harness.app.info_dialog.is_some());
    assert!(harness.app.input.text().is_empty());
}

/// CP-I3 run-state leg: an active run keeps the composer available for
/// steering, so Ctrl+V has the same reachability as `/paste-image` there.
#[test]
fn ctrl_v_remains_available_for_the_running_steering_composer() {
    use crate::tui::attachments::PreparedClipboardPaste;

    let mut harness = Harness::trusted("ctrl-v-running", 80, 24);
    harness.app.running = true;
    harness.app.clipboard_paste_reader =
        Arc::new(|_stager, _mode| Ok(PreparedClipboardPaste::Text("steering paste".into())));
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.key_with_modifiers(KeyCode::Char('v'), KeyModifiers::CONTROL);
    harness.event(
        events
            .recv_timeout(ADMISSION_WAIT)
            .expect("running Ctrl+V result"),
    );

    assert_eq!(harness.app.input.text(), "steering paste");
    assert!(harness.app.attachments.is_empty());
}

#[test]
fn trusted_harness_never_closes_an_authorizer_and_reacquires_its_lease() {
    // Structural fixture invariant, not a probabilistic kernel timing test:
    // setup must never release one writer just to construct a second writer.
    let source = include_str!("snapshot_tests.rs").replace("\r\n", "\n");
    let setup = source
        .split_once("\npub(crate) fn harness(tag:")
        .expect("harness setup")
        .1
        .split_once("\nimpl Harness {")
        .expect("harness methods")
        .0;
    assert!(
        !setup.contains(".close()"),
        "fixture setup must authorize and retain one writer, never close then reacquire its lease"
    );
    let harness = Harness::trusted("single-authorizer", 80, 24);
    assert!(!harness.app.trust_prompt);
    assert!(harness.app.application.is_some());
    let project = Project::new(&harness.project_root);
    let storage = harness.storage_root.clone();
    let error = std::thread::spawn(move || {
        BootstrapApplication::open(project, storage)
            .and_then(|bootstrap| bootstrap.into_trusted())
            .err()
            .map(|error| error.to_string())
    })
    .join()
    .expect("competing opener")
    .expect("the fixture must retain exclusive ownership");
    assert!(error.contains("another CLAT process holds this storage root"));
}

pub(crate) fn harness(tag: &str, width: u16, height: u16, trusted: bool) -> Harness {
    let (storage_root, project_root) = roots(tag);
    std::fs::create_dir_all(&project_root).expect("project dir");
    // 确权对话框逐行换行显示 project root：临时前缀长度随平台不同
    //（macOS $TMPDIR ~48 字符 vs Linux /tmp 4 字符），换行/裁剪发生在
    // 渲染期、先于任何投影归一化——跨平台行数都会不同。未确权路径不
    // 触碰任何文件系统（只显示），用固定虚拟路径钉住形状。
    let project_for_app = if trusted {
        project_root.clone()
    } else {
        std::path::PathBuf::from("/home/dev/example-project")
    };
    let mut app =
        App::open(Project::new(&project_for_app), Some(storage_root.clone())).expect("app opens");
    if trusted {
        // FL-W2: confirm through the real TUI trust gate and keep that writer.
        // No pre-authorizer close/reopen interval, sleeps or lease retries.
        // The production plugin catalog is mounted once; this root has no MCP
        // configuration, so setup cannot launch actual external servers.
        app.handle_ui_event(UiEvent::Terminal(Event::Key(KeyEvent::from(
            KeyCode::Char('y'),
        ))));
        assert!(!app.trust_prompt, "fixture authorizes: {}", app.status);
        assert!(
            app.application.is_some(),
            "fixture owns the mounted application"
        );
    }
    app.test_freeze_tick = true;
    // FIX-5/CA-08：记录 sink——快照/单元测试不写真实终端或系统剪贴板
    //（鼠标释放自动复制路径因此零副作用）。
    app.clipboard_writer = recording_clipboard_sink;
    // 底部状态栏默认值是 storage root 绝对路径：同样的渲染期裁剪问题
    //（macOS 下 79 列处截断、Linux 下整条放得下）。以固定占位符替换
    // 显示值——"这一行渲染什么"的覆盖保留，环境依赖清零。
    app.default_status = "<STORAGE-ROOT>".into();
    app.status = "<STORAGE-ROOT>".into();
    Harness {
        app,
        terminal: Terminal::new(TestBackend::new(width, height)).expect("test terminal"),
        project_root,
        storage_root,
    }
}

impl Harness {
    pub(crate) fn trusted(tag: &str, width: u16, height: u16) -> Self {
        harness(tag, width, height, true)
    }

    fn untrusted(tag: &str) -> Self {
        harness(tag, 80, 24, false)
    }

    pub(crate) fn event(&mut self, event: UiEvent) {
        self.app.handle_ui_event(event);
    }

    pub(crate) fn key(&mut self, code: KeyCode) {
        self.key_with_modifiers(code, KeyModifiers::NONE);
    }

    pub(crate) fn key_with_modifiers(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
            code, modifiers,
        ))));
    }

    fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            self.key(KeyCode::Char(character));
        }
    }

    fn run_event(&mut self, event: RunEvent) {
        self.event(UiEvent::Worker(WorkerMessage::Event(event)));
    }

    fn drag_select(&mut self, x0: u16, y0: u16, x1: u16, y1: u16) {
        let mouse = |kind: MouseEventKind, column: u16, row: u16| {
            UiEvent::Terminal(Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }))
        };
        self.event(mouse(MouseEventKind::Down(MouseButton::Left), x0, y0));
        self.event(mouse(MouseEventKind::Drag(MouseButton::Left), x1, y1));
        self.event(mouse(MouseEventKind::Up(MouseButton::Left), x1, y1));
    }

    /// 绘制并投影。连绘两次并断言一致（G1），返回投影文本。
    pub(crate) fn draw_projection(&mut self) -> String {
        let first = self.project();
        let second = self.project();
        assert_eq!(first, second, "G1: 同一输入序列必须产生同一投影");
        second
    }

    // Layout updates interaction state such as modal scroll bounds. Business
    // scenarios need this even when visual projection/golden checks are disabled.
    fn draw(&mut self) {
        self.app.expire_status();
        self.terminal
            .draw(|frame| self.app.draw(frame))
            .expect("draw");
    }

    fn project(&mut self) -> String {
        self.draw();
        let cursor = self
            .terminal
            .backend_mut()
            .get_cursor_position()
            .map(|position| (position.x, position.y))
            .unwrap_or((0, 0));
        let projection = render_projection(
            self.terminal.backend().buffer(),
            cursor,
            self.app.conversation_scroll_from_bottom,
        );
        normalize_paths(&projection, &self.project_root)
    }

    fn snapshot(&mut self, name: &str) {
        if !visual_snapshots_enabled() {
            self.draw();
            return;
        }
        let projection = self.draw_projection();
        check_or_refresh(name, &projection);
    }
}

pub(crate) fn harness_native(tag: &str, online: bool) -> Harness {
    let (storage_root, project_root) = roots(tag);
    std::fs::create_dir_all(&storage_root).expect("storage dir");
    std::fs::create_dir_all(&project_root).expect("project dir");
    let client = crate::host::HostClient::fixture_for_frontend_tests(&storage_root);
    let mut app = App::open_native(Project::new(&project_root), client).expect("native shell");
    app.set_native_online_for_snapshot(online);
    app.test_freeze_tick = true;
    app.clipboard_writer = recording_clipboard_sink;
    app.default_status = "<HOST-ROOT>".into();
    app.status = "<HOST-ROOT>".into();
    Harness {
        app,
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root,
        storage_root,
    }
}

/// 宽度可调的 native harness（CF-R3-1 类反例：长前缀把凭据推到 80 列
/// 渲染区之外，需宽投影才能观察真实泄露面）。
#[cfg(all(test, feature = "runtime-tests"))]
pub(crate) fn harness_native_wide(tag: &str, online: bool, width: u16) -> Harness {
    let mut harness = harness_native(tag, online);
    harness.terminal = Terminal::new(TestBackend::new(width, 24)).expect("test terminal");
    harness
}

#[test]
fn ux_discovery_uses_real_keys_without_dispatching_selection() {
    let mut harness = Harness::trusted("ux-discovery-keys", 100, 30);
    harness.type_text("/ne");
    assert!(harness.app.discovery.picker.is_some());
    let selection = harness
        .app
        .application
        .as_ref()
        .unwrap()
        .current_session_id();
    harness.key(KeyCode::Enter);
    assert_eq!(harness.app.input.text(), "/new ");
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .unwrap()
            .current_session_id(),
        selection
    );
    harness.app.input.clear();
    harness.type_text("/model");
    harness.key(KeyCode::Esc);
    assert!(harness.app.discovery.picker.is_none());
    assert_eq!(harness.app.input.text(), "/model");
    harness.event(UiEvent::Terminal(Event::Paste("/tmp/ordinary-path".into())));
    assert!(harness.app.discovery.picker.is_none());
}

#[test]
fn tui2_complete_command_and_alias_enter_submit_without_escaping_picker() {
    for command in ["/quit", "/exit"] {
        let mut harness = Harness::trusted("tui2-complete-command", 100, 30);
        harness.type_text(command);
        assert!(harness.app.discovery.picker.is_some());
        assert!(!harness.app.should_quit);
        harness.key(KeyCode::Enter);
        assert!(
            harness.app.should_quit,
            "{command} must submit on first Enter"
        );
        assert!(harness.app.discovery.picker.is_none());
    }
}

#[test]
fn tui2_tab_and_incomplete_enter_only_fill_without_dispatch() {
    for (text, key) in [("/qui", KeyCode::Enter), ("/quit", KeyCode::Tab)] {
        let mut harness = Harness::trusted("tui2-fill-only", 100, 30);
        harness.type_text(text);
        harness.key(key);
        assert_eq!(harness.app.input.text(), "/quit ");
        assert!(!harness.app.should_quit);
        assert!(harness.app.discovery.picker.is_none());
        harness.key(KeyCode::Enter);
        assert!(harness.app.should_quit);
    }
}

#[test]
fn tui2_dsh_command_picker_waits_for_the_host_catalog() {
    let mut harness = harness_dsh("tui2-dsh-discovery", 100, 30);
    harness.type_text("/");
    assert!(harness.app.discovery.picker.is_some());
    assert_eq!(harness.app.input.text(), "/");
    harness.key(KeyCode::Esc);
    harness.key(KeyCode::Backspace);
    harness.type_text("/help");
    harness.key(KeyCode::Enter);
    harness.event(UiEvent::Dsh(DshEvent::Reply(TaskReply::Command {
        session: DSH_SNAP_SESSION.into(),
        generation: harness.app.dsh.as_ref().unwrap().generation,
        line: "/help".into(),
        draft: Some(harness.app.input.generation()),
        result: Ok(crate::dsh::commands::Submission::Unknown),
    })));
    assert!(harness.app.info_dialog.is_some());
    assert!(!harness.app.discovery.help_commands.is_empty());
    harness.key(KeyCode::Esc);
    harness.app.input.clear();
    harness.app.input.insert_str("/exit");
    harness.app.submit_input();
    assert!(harness.app.should_quit);
}

/// 行级读取辅助：指定行 [x0, x1) 列区间的文本（去行尾空白）。
fn picker_row_text(buffer: &ratatui::buffer::Buffer, y: u16, x0: u16, x1: u16) -> String {
    let mut text = String::new();
    for x in x0..x1 {
        text.push_str(buffer[(x, y)].symbol());
    }
    text.trim_end().to_owned()
}

/// 行级样式辅助：指定行 [x0, x1) 列区间是否有非空白格带 DIM 修饰。
fn picker_row_has_dim(buffer: &ratatui::buffer::Buffer, y: u16, x0: u16, x1: u16) -> bool {
    (x0..x1).any(|x| {
        let cell = &buffer[(x, y)];
        let dim = theme::style(theme::Role::Dim);
        (dim.fg == Some(cell.fg) && cell.modifier.contains(dim.add_modifier))
            && cell.symbol() != " "
    })
}

/// 宽字符在 TestBackend 中占两格（第二格是 continuation 空格）——
/// 文本断言统一去空白，避免把投影空格当成内容。
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect()
}

/// 定位命令补全浮层：以输入框为锚——底边必须是紧贴输入框上沿的一行
///（几何契约），顶边为同一左右边框列上最近的 ┌。
fn picker_frame_rows(
    buffer: &ratatui::buffer::Buffer,
    input: ratatui::layout::Rect,
) -> Option<(u16, u16)> {
    let bottom = input.y.checked_sub(1)?;
    if buffer[(input.x, bottom)].symbol() != crate::tui::glyphs::choose("╰", "└") {
        return None;
    }
    for y in (0..bottom).rev() {
        if buffer[(input.x, y)].symbol() == crate::tui::glyphs::choose("╭", "┌") {
            return Some((y, bottom));
        }
    }
    None
}

/// CMDPOP-1（AG-DOGFOOD-6，前置红）：`/` 命令补全浮层的**内部排版**对齐
/// 现有弹窗规范——
/// - 正文（命令名/说明/hint）按逻辑行安全折行：内部 `\n` 是逻辑行边界、
///   超宽折到续行、CJK 按显示宽度计，绝不把 `\n` 当零宽拼在一行、也不
///   靠水平截断藏 hint；
/// - 正文与底部键位提示之间至少一个分隔空行；
/// - footer `↑↓ browse · … · Esc close` 用现有 `theme::Role::Dim` 弱化；
/// - 几何契约不回归：紧贴输入框正上方、与输入框等宽、不越界不压输入框。
#[test]
fn command_picker_keeps_arguments_and_description_on_the_selected_row() {
    let mut harness = Harness::trusted("cmdpop-wrap", 80, 24);
    let mut picker = super::command_picker::CommandPicker::new(1);
    picker.load(&json!({
        "commands": [
            {"name": "longcmd",
             "description": "This description is deliberately long enough to overflow the popup body width and must wrap onto a continuation line instead of truncating the hint away",
             "usage": "/longcmd <a-very-long-argument-name>"},
            {"name": "中文命令",
             "description": "说明第一行\n第二行说明",
             "usage": "/中文命令 参数"}
        ],
        "skills": {"entries": []}
    }));
    harness.app.discovery.picker = Some(picker);
    harness.project();
    let input = harness.app.input_area;
    let projection = harness.draw_projection();
    let buffer = harness.terminal.backend().buffer();
    let (top, bottom) = picker_frame_rows(buffer, input)
        .unwrap_or_else(|| panic!("picker frame not found:\n{projection}"));
    assert!(
        picker_row_text(buffer, top, input.x, input.x + input.width).contains("Commands / Skills"),
        "picker title row:\n{projection}"
    );

    // 几何契约：底边紧贴输入框上沿；左右边框列与输入框对齐等宽。
    assert_eq!(
        bottom,
        input.y - 1,
        "popup bottom must hug the input top edge"
    );
    assert_eq!(
        buffer[(input.x, bottom)].symbol(),
        crate::tui::glyphs::choose("╰", "└"),
        "left border must align with the input box"
    );
    assert_eq!(
        buffer[(input.x + input.width - 1, bottom)].symbol(),
        crate::tui::glyphs::choose("╯", "┘"),
        "popup must share the input box width"
    );

    // footer：Dim 弱化 + 与正文之间至少一个分隔空行。
    let mut footer_row = None;
    for y in top..=bottom {
        if picker_row_text(buffer, y, input.x, input.x + input.width).contains("Esc close") {
            footer_row = Some(y);
            break;
        }
    }
    let footer_row = footer_row.unwrap_or_else(|| panic!("footer row missing:\n{projection}"));
    assert!(
        picker_row_has_dim(buffer, footer_row, input.x + 1, input.x + input.width - 1),
        "the footer hint must use the existing Dim role, projection:\n{projection}"
    );
    let separator = picker_row_text(
        buffer,
        footer_row - 1,
        input.x + 1,
        input.x + input.width - 1,
    );
    assert!(
        separator.is_empty(),
        "a clear blank line must separate body from footer, got {separator:?}"
    );

    let rows: Vec<_> = (top + 1..footer_row)
        .map(|y| picker_row_text(buffer, y, input.x + 1, input.right() - 1))
        .collect();
    let command = rows.iter().find(|row| row.contains("/longcmd")).unwrap();
    let (usage, description) = command.split_once("This description").unwrap();
    assert!(usage.contains("<a-") && usage.contains('…'), "{command}");
    assert!(description.ends_with('…'), "{command}");
    assert!(
        rows.iter()
            .all(|row| !row.contains("a-very-long-argument-name")),
        "complete usage must not spill into a subsequent row"
    );
    assert!(
        rows.iter()
            .any(|row| squeezed(row).contains("说明第一行第二行说明")),
        "internal newlines must be folded into the same candidate row"
    );

    // 边框完整：正文行不占用边框列（边框列只允许框线字符）。
    for y in top..=bottom {
        for x in [input.x, input.x + input.width - 1] {
            let symbol = buffer[(x, y)].symbol();
            assert!(
                symbol == "│"
                    || symbol == crate::tui::glyphs::choose("╭", "┌")
                    || symbol == crate::tui::glyphs::choose("╮", "┐")
                    || symbol == crate::tui::glyphs::choose("╰", "└")
                    || symbol == crate::tui::glyphs::choose("╯", "┘")
                    || symbol == "─"
                    || symbol == " ",
                "border column must stay intact at ({x},{y}), got {symbol:?}"
            );
        }
    }
}

/// 窄屏时浮层仍紧贴输入框并保持等宽，键位提示和边框仍可见。
#[test]
fn command_picker_narrow_stays_glued_and_keeps_dim_footer() {
    let mut harness = Harness::trusted("cmdpop-narrow", 48, 16);
    let mut picker = super::command_picker::CommandPicker::new(1);
    picker.load(&json!({
        "commands": [
            {"name": "longcmd",
             "description": "一段特别长的中文说明文字用于验证窄屏下的按显示宽度省略行为必须继续工作而不越过右边框",
             "usage": "/longcmd 参数"},
            {"name": "quit", "description": "退出当前会话", "usage": "/quit"}
        ],
        "skills": {"entries": []}
    }));
    harness.app.discovery.picker = Some(picker);
    harness.project();
    let input = harness.app.input_area;
    let projection = harness.draw_projection();
    let buffer = harness.terminal.backend().buffer();
    let (top, bottom) = picker_frame_rows(buffer, input)
        .unwrap_or_else(|| panic!("picker frame not found:\n{projection}"));
    assert!(
        picker_row_text(buffer, top, input.x, input.x + input.width).contains("Commands / Skills"),
        "narrow picker title row:\n{projection}"
    );

    assert_eq!(bottom, input.y - 1, "narrow popup still hugs the input box");
    assert_eq!(
        buffer[(input.x, bottom)].symbol(),
        crate::tui::glyphs::choose("╰", "└")
    );
    assert_eq!(
        buffer[(input.x + input.width - 1, bottom)].symbol(),
        crate::tui::glyphs::choose("╯", "┘")
    );

    // CJK 宽字符省略：每个正文行都在边框内（列 x 与 x+width-1 之间）。
    for y in top..=bottom {
        for x in [input.x, input.x + input.width - 1] {
            let symbol = buffer[(x, y)].symbol();
            assert!(
                symbol == "│"
                    || symbol == crate::tui::glyphs::choose("╭", "┌")
                    || symbol == crate::tui::glyphs::choose("╮", "┐")
                    || symbol == crate::tui::glyphs::choose("╰", "└")
                    || symbol == crate::tui::glyphs::choose("╯", "┘")
                    || symbol == "─"
                    || symbol == " ",
                "narrow border intact at ({x},{y}), got {symbol:?}"
            );
        }
    }
    // footer 仍 Dim、仍在浮层内。
    let footer_row = (top..=bottom)
        .find(|y| picker_row_text(buffer, *y, input.x, input.x + input.width).contains("Esc close"))
        .unwrap_or_else(|| panic!("footer missing in narrow popup:\n{projection}"));
    assert!(
        picker_row_has_dim(buffer, footer_row, input.x + 1, input.x + input.width - 1),
        "narrow footer keeps the Dim role:\n{projection}"
    );
}

/// CMDPOP-1 快照锁（真实 `/` 路径 + 真实 core 命令目录）：80×24 常规
/// 宽度下单行候选、分隔空行与 Dim footer 的完整排版。
#[test]
fn command_picker_snapshot() {
    let mut harness = Harness::trusted("snap-command-picker", 80, 24);
    harness.type_text("/");
    assert!(harness.app.discovery.picker.is_some());
    harness.snapshot("command-picker");
    // 键位语义不随排版改变：Esc 关闭、输入完好（J 链的 TUI 腿）。
    harness.key(KeyCode::Esc);
    assert!(harness.app.discovery.picker.is_none());
    assert_eq!(harness.app.input.text(), "/");
}

/// CMDPOP-1 窄屏快照锁（48×16）：footer 自身折行 + 安全退化。
#[test]
fn command_picker_narrow_snapshot() {
    let mut harness = Harness::trusted("snap-command-picker-narrow", 48, 16);
    harness.type_text("/");
    assert!(harness.app.discovery.picker.is_some());
    harness.snapshot("command-picker-narrow");
    // 导航后关闭，输入不被损坏。
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Esc);
    assert_eq!(harness.app.input.text(), "/");
}

/// CMDPOP-1 宽度矩阵补全（合同 120×30 与“更窄/更矮”）：120 列宽屏与
/// 40×10 极矮屏下几何契约与安全退化不变（矮屏保 footer，正文截尾）。
#[test]
fn command_picker_geometry_holds_wide_and_very_short() {
    for (width, height) in [(120u16, 30u16), (40, 10)] {
        let mut harness = Harness::trusted("cmdpop-matrix", width, height);
        let mut picker = super::command_picker::CommandPicker::new(1);
        picker.load(&json!({
            "commands": [
                {"name": "quit", "description": "Exit the session", "usage": "/quit"}
            ],
            "skills": {"entries": []}
        }));
        harness.app.discovery.picker = Some(picker);
        harness.project();
        let input = harness.app.input_area;
        let projection = harness.draw_projection();
        let buffer = harness.terminal.backend().buffer();
        let (top, bottom) = picker_frame_rows(buffer, input)
            .unwrap_or_else(|| panic!("{width}x{height}: picker frame not found:\n{projection}"));
        assert_eq!(
            bottom,
            input.y - 1,
            "{width}x{height}: popup bottom hugs the input top edge"
        );
        assert_eq!(
            buffer[(input.x + input.width - 1, bottom)].symbol(),
            crate::tui::glyphs::choose("╯", "┘"),
            "{width}x{height}: popup shares the input width"
        );
        // footer（或退化后的 footer 尾行）保持 Dim 且在浮层内。
        let footer_row = (top..=bottom)
            .filter(|y| picker_row_has_dim(buffer, *y, input.x + 1, input.x + input.width - 1))
            .max()
            .unwrap_or_else(|| panic!("{width}x{height}: no Dim footer row:\n{projection}"));
        assert!(footer_row < bottom);
        for y in top..=bottom {
            for x in [input.x, input.x + input.width - 1] {
                let symbol = buffer[(x, y)].symbol();
                assert!(
                    symbol == "│"
                        || symbol == crate::tui::glyphs::choose("╭", "┌")
                        || symbol == crate::tui::glyphs::choose("╮", "┐")
                        || symbol == crate::tui::glyphs::choose("╰", "└")
                        || symbol == crate::tui::glyphs::choose("╯", "┘")
                        || symbol == "─"
                        || symbol == " ",
                    "{width}x{height}: border intact at ({x},{y}), got {symbol:?}"
                );
            }
        }
    }
}

/// 矮屏下用 Down 导航至第五项，仍能看到并填入该项。
#[test]
fn command_picker_keeps_selection_visible_after_navigation() {
    let mut harness = Harness::trusted("cmdpop-r1f2", 80, 10);
    let mut picker = super::command_picker::CommandPicker::new(1);
    let commands: Vec<serde_json::Value> = (0..5)
        .map(|index| {
            json!({
                "name": format!("cmd{index}"),
                "description": format!(
                    "command {index} has a deliberately long description that \
                     wraps across roughly five physical rows in the eighty \
                     column popup so the wrapped viewport has to follow the \
                     selection instead of clipping the tail entries away and \
                     hiding the highlighted row from the person navigating \
                     with the down arrow key through all five commands here {index}"
                ),
                "usage": format!("/cmd{index} arg{index}")
            })
        })
        .collect();
    picker.load(&json!({"commands": commands, "skills": {"entries": []}}));
    harness.app.discovery.picker = Some(picker);
    harness.project();
    for _ in 0..4 {
        harness.key(KeyCode::Down);
    }
    let input = harness.app.input_area;
    let projection = harness.draw_projection();
    let buffer = harness.terminal.backend().buffer();
    let (top, bottom) = picker_frame_rows(buffer, input)
        .unwrap_or_else(|| panic!("picker frame not found:\n{projection}"));
    // cmd4 的正文行与选中高亮（REVERSED）都必须可见。
    let mut saw_cmd4 = false;
    let mut saw_highlight = false;
    for y in top..=bottom {
        let text = picker_row_text(buffer, y, input.x + 1, input.x + input.width - 1);
        if squeezed(&text).contains("cmd4") {
            saw_cmd4 = true;
        }
        if squeezed(&text).contains("cmd4")
            && (0..input.width).any(|x| {
                buffer[(x, y)].bg == theme::current().bg_visual
                    || buffer[(x, y)]
                        .modifier
                        .contains(ratatui::style::Modifier::REVERSED)
            })
        {
            saw_highlight = true;
        }
    }
    assert!(
        saw_cmd4,
        "the selected entry must stay visible:\n{projection}"
    );
    assert!(
        saw_highlight,
        "the selection highlight must stay visible:\n{projection}"
    );
    // 高亮行的填充目标仍是 cmd4（导航与可见内容一致）。
    assert!(harness.app.discovery.picker.is_some());
    harness.key(KeyCode::Tab);
    assert!(harness.app.input.text().starts_with("/cmd4"));
}

/// 长说明占一行，水平截断必须有可见的省略号。
#[test]
fn command_picker_highlights_the_full_selected_row_and_aligns_descriptions() {
    let mut harness = Harness::trusted("cmdpop-columns", 90, 24);
    let mut picker = super::command_picker::CommandPicker::new(1);
    picker.load(&json!({"commands": [
        {"name": "new", "description": "First hint", "usage": "/new"},
        {"name": "中文命令", "description": "Second hint", "usage": "/中文命令 参数"},
    ]}));
    harness.app.discovery.picker = Some(picker);
    harness.key(KeyCode::Down);
    harness.draw();
    let input = harness.app.input_area;
    let buffer = harness.terminal.backend().buffer();
    let (top, bottom) = picker_frame_rows(buffer, input).unwrap();
    let x0 = input.x + 1;
    let x1 = input.right() - 1;
    let find = |hint: &str| {
        (top..bottom)
            .find_map(|y| {
                let row = picker_row_text(buffer, y, x0, x1);
                if !row.contains(hint) {
                    return None;
                }
                let column = (x0..x1).find(|x| hint.starts_with(buffer[(*x, y)].symbol()))?;
                Some((y, column, row))
            })
            .unwrap()
    };
    let (first_y, first_column, first) = find("First hint");
    let (selected_y, selected_column, selected) = find("Second hint");
    assert_eq!(first_column, selected_column);
    let marker = crate::tui::glyphs::prompt_arrow();
    assert!(!first.starts_with(marker));
    assert!(selected.starts_with(marker));
    assert_eq!(
        selected.matches('/').count(),
        1,
        "usage must not repeat the command"
    );
    let is_highlighted = |x, y| {
        let cell = &buffer[(x, y)];
        if theme::current().is_bandless() {
            cell.modifier.contains(ratatui::style::Modifier::REVERSED)
        } else {
            cell.bg == theme::current().bg_visual
        }
    };
    for x in [x0, x1 - 1] {
        assert!(is_highlighted(x, selected_y));
        assert!(!is_highlighted(x, first_y));
    }
    harness.key(KeyCode::Tab);
    assert_eq!(harness.app.input.text(), "/中文命令 ");
}

#[test]
fn command_picker_truncates_long_descriptions_to_one_row() {
    let mut harness = Harness::trusted("cmdpop-r1f3", 80, 30);
    let mut picker = super::command_picker::CommandPicker::new(1);
    picker.load(&json!({
        "commands": [
            {"name": "zline", "description": "Z".repeat(76), "usage": "/zline"}
        ],
        "skills": {"entries": []}
    }));
    harness.app.discovery.picker = Some(picker);
    harness.project();
    let input = harness.app.input_area;
    let projection = harness.draw_projection();
    let buffer = harness.terminal.backend().buffer();
    let (top, bottom) = picker_frame_rows(buffer, input)
        .unwrap_or_else(|| panic!("picker frame not found:\n{projection}"));
    let rows: Vec<_> = (top..=bottom)
        .map(|y| picker_row_text(buffer, y, input.x + 1, input.right() - 1))
        .filter(|row| row.contains("ZZZZ"))
        .collect();
    assert_eq!(rows.len(), 1, "{projection}");
    assert!(
        rows[0].contains("/zline") && rows[0].ends_with('…'),
        "{projection}"
    );
}

#[test]
fn ux_find_keys_and_paste_preserve_composer_and_navigate_loaded_message_data() {
    let mut harness = Harness::trusted("ux-find-keys", 100, 30);
    harness.app.conversation.push_user("first needle".into());
    harness.app.conversation.push_user("second needle".into());
    harness.app.input.insert_str("未发送草稿");
    harness.draw_projection();
    harness.key_with_modifiers(KeyCode::Char('f'), KeyModifiers::CONTROL);
    harness.event(UiEvent::Terminal(Event::Paste("needle".into())));
    assert_eq!(harness.app.input.text(), "未发送草稿");
    assert!(harness.draw_projection().contains("1/2"));
    harness.key(KeyCode::Enter);
    assert!(harness.draw_projection().contains("2/2"));
    harness.key_with_modifiers(KeyCode::Enter, KeyModifiers::SHIFT);
    assert!(harness.draw_projection().contains("1/2"));
    harness.app.conversation_has_more = true;
    let projection = harness.draw_projection();
    assert!(projection.contains("loaded window only"), "{projection}");
    harness.key(KeyCode::Esc);
    assert!(harness.app.discovery.find.is_none());
    assert_eq!(harness.app.input.text(), "未发送草稿");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_native_host_online_snapshot() {
    harness_native("snap-native-host-online", true).snapshot("native-host-online");
}

/// CF7（复审 r3 2026-10-14）判别面 C1：attached 取消请求幂等。真实
/// HostClient（握手 + Bearer + POST /api/run.cancel）打到本地计数
/// fixture 宿主；宿主将取消响应延迟 250ms，隔离"取消尚未结算"窗
/// 口。运行中连按两次 ESC（真实键盘事件入口）必须只发出**一次**
/// run.cancel（pre-fix：每个 ESC 独立 spawn RPC → 2 次 → 红）。单次
/// ESC 阳性对照排除计数器自翻倍。
#[test]
fn repeated_esc_while_cancel_inflight_issues_one_cancel_request() {
    let (fixture, root, project_root) = CountingHostFixture::spawn_cancel_mode(false);
    let client =
        crate::host::HostClient::connect(fixture.port, "cf7token".into(), &root).expect("connect");
    let mut harness = Harness {
        app: App::open_native(crate::Project::new(&project_root), client).expect("native shell"),
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root: project_root.clone(),
        storage_root: root.clone(),
    };
    harness.app.set_native_online_for_snapshot(true);
    harness.app.running = true;
    // CF7：cancel_native 的 RPC 回执经 event_sender 送回——主循环未运
    // 行的测试壳必须安装真实通道并手动泵回执（ui_event_channel 与
    // run() 同源；CancelReply 在此解除在途门）。
    let (cf7_sender, cf7_events) = super::ui_event_channel();
    harness.app.event_sender = Some(cf7_sender);
    let pump = |app: &mut super::App| {
        while let Ok(event) = cf7_events.recv_timeout(std::time::Duration::from_millis(50)) {
            app.handle_ui_event(event);
        }
    };
    harness.key(KeyCode::Esc);
    // 在途窗口内（fixture 延迟 250ms）立即连按——两次按键间隔远小于
    // 结算时间，与真实"双击 ESC"同一形态。
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(
        fixture.cancel_requests(),
        1usize,
        "a double ESC while the first cancel is unsettled must not issue a second run.cancel; seen: {:?}",
        fixture.seen.lock().unwrap()
    );
}

/// CF7-B（r4 2026-10-14）判别面 C1：成功回执不是 Run 终态。宿主
/// run.cancel 立即返回 `{}` 不等终态——RPC 成功回执被处理后（真实
/// HTTP 往返 + UI 通道泵），run 仍在运行（无终态事件）期间再次 ESC
/// 必须仍幂等（pre-fix：回执清掉在途门 → 第二请求 → 红）。
#[test]
fn success_reply_before_terminal_does_not_reissue_cancel() {
    let (fixture, root, project_root) = CountingHostFixture::spawn_cancel_mode(false);
    let client =
        crate::host::HostClient::connect(fixture.port, "cf7token".into(), &root).expect("connect");
    let mut harness = Harness {
        app: App::open_native(crate::Project::new(&project_root), client).expect("native shell"),
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root: project_root.clone(),
        storage_root: root.clone(),
    };
    harness.app.set_native_online_for_snapshot(true);
    harness.app.running = true;
    let (cf7_sender, cf7_events) = super::ui_event_channel();
    harness.app.event_sender = Some(cf7_sender);
    let pump = |app: &mut super::App| {
        while let Ok(event) = cf7_events.recv_timeout(std::time::Duration::from_millis(50)) {
            app.handle_ui_event(event);
        }
    };
    harness.key(KeyCode::Esc);
    // 成功回执真实回流并经 UI 通道处理；不发任何终态事件。
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert!(
        harness.app.running,
        "no terminal event: the run is still live"
    );
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(
        fixture.cancel_requests(),
        1usize,
        "an accepted cancel RPC is not the terminal state; ESC before the real terminal must stay idempotent; seen: {:?}",
        fixture.seen.lock().unwrap()
    );
}

/// CF8（r4 2026-10-14）判别面 C4/S6：旧轮回执不得解除新 Run 的在途
/// 去重。真实序列：轮1 取消（请求1 在途）→ 真实终态/第二轮 RunStarted
/// → 轮2 ESC（请求2 在途）→ **迟到的轮1 回执**被 UI 处理 → 轮2 再
/// ESC。两轮各 1 次、总 2（pre-fix：旧回执无条件清门 → 第 3 个请求
/// → 红）。全程真实帧入口与真实 HTTP 回执，不手改被测状态。
#[test]
fn stale_reply_cannot_unlock_new_run_pending_cancel() {
    use crate::Usage;
    use crate::event::RunEvent;
    use crate::host::HostEvent;
    use crate::message::MessageContent;
    use crate::tui::native::NativeEvent;
    use crate::tui::worker::UiEvent;

    let (fixture, root, project_root) = CountingHostFixture::spawn_cancel_mode(false);
    let client =
        crate::host::HostClient::connect(fixture.port, "cf7token".into(), &root).expect("connect");
    let mut harness = Harness {
        app: App::open_native(crate::Project::new(&project_root), client).expect("native shell"),
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root: project_root.clone(),
        storage_root: root.clone(),
    };
    harness.app.set_native_online_for_snapshot(true);
    harness.app.running = true;
    let (cf7_sender, cf7_events) = super::ui_event_channel();
    harness.app.event_sender = Some(cf7_sender);
    let epoch = harness.app.native.as_ref().expect("native state").epoch;
    let pump = |app: &mut super::App| {
        while let Ok(event) = cf7_events.recv_timeout(std::time::Duration::from_millis(50)) {
            app.handle_ui_event(event);
        }
    };
    let frame = |app: &mut super::App, event: RunEvent| {
        app.handle_ui_event(UiEvent::Native(NativeEvent::Frame(
            epoch,
            HostEvent::Run(event),
        )));
    };

    // 轮 1：RunStarted → ESC（请求 1 在途，宿主 250ms 延迟）。
    frame(
        &mut harness.app,
        RunEvent::RunStarted {
            project: project_root.clone(),
            message: MessageContent::text("round one"),
            client_message_id: None,
        },
    );
    harness.key(KeyCode::Esc);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fixture.cancel_requests() < 1 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fixture.cancel_requests(), 1usize, "round 1 request issued");
    // 回执尚未泵入 UI（保留为"迟到回执"）。

    // 真实终态 + 第二轮启动（终态清轮 1 在途；run 序号推进）。
    frame(
        &mut harness.app,
        RunEvent::RunCompleted {
            output: "done".into(),
            turns: 1,
            usage: Usage::default(),
        },
    );
    harness
        .app
        .handle_ui_event(UiEvent::Native(NativeEvent::Frame(
            epoch,
            HostEvent::Control {
                kind: "prompt.settled".into(),
                payload: serde_json::json!({}),
            },
        )));
    frame(
        &mut harness.app,
        RunEvent::RunStarted {
            project: project_root.clone(),
            message: MessageContent::text("round two"),
            client_message_id: None,
        },
    );
    // 轮 2：ESC（请求 2 在途）。
    harness.key(KeyCode::Esc);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fixture.cancel_requests() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fixture.cancel_requests(), 2usize, "round 2 request issued");

    // 现在泵入迟到的轮 1 回执（真实 HTTP 应答），随后轮 2 再 ESC。
    pump(&mut harness.app);
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(
        fixture.cancel_requests(),
        2usize,
        "a stale round-1 reply must not unlock round 2's in-flight cancel gate; seen: {:?}",
        fixture.seen.lock().unwrap()
    );
}

/// CF7 阳性对照：单次 ESC 恰好一次请求（排除 fixture 计数自翻倍）。
#[test]
fn single_esc_issues_exactly_one_cancel_request() {
    let (fixture, root, project_root) = CountingHostFixture::spawn_cancel_mode(false);
    let client =
        crate::host::HostClient::connect(fixture.port, "cf7token".into(), &root).expect("connect");
    let mut harness = Harness {
        app: App::open_native(crate::Project::new(&project_root), client).expect("native shell"),
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root: project_root.clone(),
        storage_root: root.clone(),
    };
    harness.app.set_native_online_for_snapshot(true);
    harness.app.running = true;
    // CF7：cancel_native 的 RPC 回执经 event_sender 送回——主循环未运
    // 行的测试壳必须安装真实通道并手动泵回执（ui_event_channel 与
    // run() 同源；CancelReply 在此解除在途门）。
    let (cf7_sender, cf7_events) = super::ui_event_channel();
    harness.app.event_sender = Some(cf7_sender);
    let pump = |app: &mut super::App| {
        while let Ok(event) = cf7_events.recv_timeout(std::time::Duration::from_millis(50)) {
            app.handle_ui_event(event);
        }
    };
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(
        fixture.cancel_requests(),
        1usize,
        "single ESC = one request"
    );
}

/// CF7 补充：宿主拒绝（HTTP 500）后，回执到达即解除在途去重——下一
/// 次 ESC 是可解释的人工重试，而非被幂等门挡死。
#[test]
fn failed_cancel_reply_allows_an_explained_retry() {
    let (fixture, root, project_root) = CountingHostFixture::spawn_cancel_mode(true);
    let client =
        crate::host::HostClient::connect(fixture.port, "cf7token".into(), &root).expect("connect");
    let mut harness = Harness {
        app: App::open_native(crate::Project::new(&project_root), client).expect("native shell"),
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root: project_root.clone(),
        storage_root: root.clone(),
    };
    harness.app.set_native_online_for_snapshot(true);
    harness.app.running = true;
    // CF7：cancel_native 的 RPC 回执经 event_sender 送回——主循环未运
    // 行的测试壳必须安装真实通道并手动泵回执（ui_event_channel 与
    // run() 同源；CancelReply 在此解除在途门）。
    let (cf7_sender, cf7_events) = super::ui_event_channel();
    harness.app.event_sender = Some(cf7_sender);
    let pump = |app: &mut super::App| {
        while let Ok(event) = cf7_events.recv_timeout(std::time::Duration::from_millis(50)) {
            app.handle_ui_event(event);
        }
    };
    harness.key(KeyCode::Esc);
    // 在途窗口内的双击仍只算一次。
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(fixture.cancel_requests(), 1usize);
    // 500 回执已回流（失败提示可见），人工重试应被允许。
    assert!(
        harness.app.status.contains("host refused")
            || harness.app.status.contains("offline")
            || harness.app.status.contains("failed")
            || harness.app.status.contains("cancelling"),
        "the failure must surface an explainable status: {}",
        harness.app.status
    );
    harness.key(KeyCode::Esc);
    std::thread::sleep(std::time::Duration::from_millis(700));
    pump(&mut harness.app);
    assert_eq!(
        fixture.cancel_requests(),
        2usize,
        "after a failed reply, a deliberate ESC retries once"
    );
}

/// CF7 计数 fixture 宿主：真实握手（host.describe 校验协议/根身份），
/// run.cancel 计数并延迟 250ms 后应答（`refuse` 为 true 时回 HTTP 500，
/// 隔离"取消失败/未结算"路径）。仅绑定 127.0.0.1 临时端口。
struct CountingHostFixture {
    port: u16,
    cancels: std::sync::Arc<std::sync::Mutex<usize>>,
    seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CountingHostFixture {
    fn spawn_cancel_mode(refuse: bool) -> (Self, std::path::PathBuf, std::path::PathBuf) {
        use std::io::{Read as _, Write};
        use std::net::TcpListener;
        let seen_lines: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let base = std::env::temp_dir().join(format!(
            "clat-cf7-fixture-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("home");
        let project_root = base.join("proj");
        std::fs::create_dir_all(&root).expect("fixture root");
        std::fs::create_dir_all(&project_root).expect("fixture project");
        let root = root.canonicalize().expect("canonical root");
        let listener = TcpListener::bind("127.0.0.1:0").expect("fixture bind");
        let port = listener.local_addr().unwrap().port();
        let cancels = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fixture = Self {
            port,
            cancels: std::sync::Arc::clone(&cancels),
            seen: std::sync::Arc::clone(&seen_lines),
            stop: std::sync::Arc::clone(&stop),
        };
        let description_root = root.to_string_lossy().into_owned();
        let server_stop = std::sync::Arc::clone(&stop);
        let server_cancels = std::sync::Arc::clone(&cancels);
        let server_seen = std::sync::Arc::clone(&seen_lines);
        let _ = &server_seen;
        std::thread::Builder::new()
            .name("clat-cf7-fixture".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    if server_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .ok();
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    // 请求头 + Content-Length 正文（逐字节读，量小）
                    while !head.ends_with(b"\r\n\r\n") && head.len() < 64 * 1024 {
                        match stream.read(&mut byte) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => head.push(byte[0]),
                        }
                    }
                    let head_text = String::from_utf8_lossy(&head).into_owned();
                    let content_length: usize = head_text
                        .lines()
                        .find_map(|line| {
                            let value = line.strip_prefix("Content-Length:")?;
                            value.trim().parse().ok()
                        })
                        .unwrap_or(0);
                    let mut body = vec![0u8; content_length];
                    if content_length > 0 {
                        let _ = stream.read_exact(&mut body);
                    }
                    let request_line = head_text.lines().next().unwrap_or_default().to_owned();
                    seen_lines.lock().unwrap().push(request_line.clone());
                    let reply = if request_line.contains("/api/host.describe") {
                        let value = serde_json::json!({
                            "instance_id": uuid::Uuid::new_v4().to_string(),
                            "storage_root": description_root,
                            "protocol_version": crate::host::HOST_PROTOCOL_VERSION,
                            "wire_version": crate::client_ports::host::wire_version(),
                            "journal_version": crate::client_ports::host::journal_format_version(),
                        });
                        (
                            "HTTP/1.1 200 OK",
                            serde_json::json!({"ok": true, "value": value}).to_string(),
                        )
                    } else if request_line.contains("/api/run.cancel") {
                        *server_cancels.lock().unwrap() += 1;
                        // 在途窗口：延迟 250ms 再应答（复审复现参数）。
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        if refuse {
                            ("HTTP/1.1 500", String::from("boom"))
                        } else {
                            (
                                "HTTP/1.1 200 OK",
                                serde_json::json!({"ok": true, "value": {}}).to_string(),
                            )
                        }
                    } else {
                        (
                            "HTTP/1.1 200 OK",
                            serde_json::json!({"ok": false, "error": {"message": "unexpected"}})
                                .to_string(),
                        )
                    };
                    let response = format!(
                        "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.0,
                        reply.1.len(),
                        reply.1
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
            })
            .expect("fixture thread");
        (fixture, root, project_root)
    }

    fn cancel_requests(&self) -> usize {
        *self.cancels.lock().unwrap()
    }
}

impl Drop for CountingHostFixture {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        // 唤醒 accept 循环（连接自身）。
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// CANCEL-1（AG-DOGFOOD-2）判别面 C1：attached TUI 在 run 进行中按一
/// 次 ESC，UI 必须立即出现可辨识的"取消中"反馈，而不是等 host 的
/// run.cancel 往返与事件回流后才第一次响应。pre-fix：ESC 只异步发
/// `run.cancel` RPC，状态栏维持默认路径 → 红。运行期 phase 行优先于
/// flash 渲染（draw_status_bar），所以判别面必须是**投影出的画面**
/// 含 Cancelling…——仅断言 `self.status` 会在 run 未结束的整个窗口
/// 里给出"假绿"（CANCEL-1 实测教训）。附带钉住幂等（连按 ESC 不启
/// 动新 run、不崩溃）与终态复位。
#[test]
fn attached_esc_shows_immediate_cancel_feedback() {
    let mut harness = harness_native("snap-attached-esc-cancel", true);
    harness.app.running = true;
    harness.app.phases.phase = Some(Phase::Responding);
    harness.key(KeyCode::Esc);
    assert!(
        harness.app.status.contains("cancelling"),
        "ESC while running must flash an immediate cancelling hint, got: {}",
        harness.app.status
    );
    // 判别面：运行中（phase 活跃）画面必须已显示 Cancelling…。
    let projection = harness.draw_projection();
    assert!(
        projection.contains("Cancelling"),
        "the live phase line must acknowledge the cancel request: {projection}"
    );
    // 幂等：连按 ESC 仍是取消反馈，不触发新 run 或崩溃。
    harness.key(KeyCode::Esc);
    assert!(
        harness.draw_projection().contains("Cancelling"),
        "repeated ESC keeps the cancel acknowledgment"
    );
    assert!(
        harness.app.running,
        "ESC never fabricates run state changes"
    );
    assert!(
        harness.app.run_handle.is_none(),
        "attached mode must not fabricate a local run handle"
    );
}

/// CF1（返工单 2026-10-13）：attached 真实生命周期里取消标志必须由事
/// 件复位。判别面全程走真实路径——SSE 帧（`NativeEvent::Frame`，与
/// 在线泵线程同一入口）驱动 RunStarted/流事件/终态/prompt.settled，
/// 用户按键驱动 ESC——**不手动改写被测标志**。pre-fix：第一轮取消后
/// `cancel_requested` 无人复位（attached 无本地 Done/settle 路径），
/// 第二轮运行一打开 phase 行就是 Cancelling…（乙方
/// attached-next-run-probe 复现）→ 红。
#[test]
fn attached_cancel_state_resets_across_real_run_lifecycle_events() {
    use crate::ModelEvent;
    use crate::Usage;
    use crate::event::RunEvent;
    use crate::host::HostEvent;
    use crate::message::MessageContent;
    use crate::tui::native::NativeEvent;
    use crate::tui::worker::UiEvent;

    let mut harness = harness_native("snap-attached-cancel-lifecycle", true);
    let epoch = harness.app.native.as_ref().expect("native state").epoch;
    let frame = |app: &mut super::App, event: RunEvent| {
        app.handle_ui_event(UiEvent::Native(NativeEvent::Frame(
            epoch,
            HostEvent::Run(event),
        )));
    };
    let started = |round: &str| RunEvent::RunStarted {
        project: std::path::PathBuf::from("/tmp/probe"),
        message: MessageContent::text(round),
        client_message_id: None,
    };
    let streaming = || {
        (
            RunEvent::ModelRequested {
                turn: 1,
                provider: "probe".into(),
                model: "probe-model".into(),
            },
            RunEvent::ModelStream {
                turn: 1,
                event: ModelEvent::TextDelta {
                    delta: "tok ".into(),
                },
            },
        )
    };

    // 第一轮：真实 RunStarted → 模型步 → 流式文本。
    frame(&mut harness.app, started("first round"));
    assert!(harness.app.running, "RunStarted drives running=true");
    let (requested, delta) = streaming();
    frame(&mut harness.app, requested);
    frame(&mut harness.app, delta);
    assert!(
        !harness.draw_projection().contains("Cancelling"),
        "a fresh run must not show a cancel label"
    );

    // 用户按 ESC：立即反馈（C1）。
    harness.key(KeyCode::Esc);
    assert!(
        harness.draw_projection().contains("Cancelling"),
        "ESC during the first run shows the cancel acknowledgment"
    );

    // 真实终态：RunCancelled 事件 + prompt.settled 控制（宿主侧结算）。
    frame(
        &mut harness.app,
        RunEvent::RunCancelled {
            turns: 1,
            usage: Usage::default(),
        },
    );
    harness
        .app
        .handle_ui_event(UiEvent::Native(NativeEvent::Frame(
            epoch,
            HostEvent::Control {
                kind: "prompt.settled".into(),
                payload: serde_json::json!({}),
            },
        )));
    assert!(!harness.app.running, "prompt.settled ends the run");

    // 第二轮：再次以真实事件启动并流式输出。
    frame(&mut harness.app, started("second round"));
    let (requested, delta) = streaming();
    frame(&mut harness.app, requested);
    frame(&mut harness.app, delta);
    assert!(harness.app.running, "the second run must be running again");
    // CF1 判别面：下一轮不得继承上一轮的取消请求。
    let projection = harness.draw_projection();
    assert!(
        !projection.contains("Cancelling"),
        "the second run must show its real phase, not a stale cancel request: {projection}"
    );

    // 标志仍可用：第二轮再 ESC 再次得到反馈（复位没有把功能焊死）。
    harness.key(KeyCode::Esc);
    assert!(
        harness.draw_projection().contains("Cancelling"),
        "ESC still works on the second run after a reset"
    );

    // ── 臂B：事件流单独复位（无 prompt.settled——终态仅由 run 事件
    // 表达的路径，例如 settled 帧丢失/乱序时的纵深）──────────────
    frame(
        &mut harness.app,
        RunEvent::RunCancelled {
            turns: 2,
            usage: Usage::default(),
        },
    );
    frame(&mut harness.app, started("third round"));
    let (requested, delta) = streaming();
    frame(&mut harness.app, requested);
    frame(&mut harness.app, delta);
    let projection = harness.draw_projection();
    assert!(
        !projection.contains("Cancelling"),
        "run events alone must clear the stale cancel request (no settled frame): {projection}"
    );

    // ── 臂C：会话装载/切换（replay.end）复位 ─────────────────────
    harness.key(KeyCode::Esc);
    assert!(
        harness.draw_projection().contains("Cancelling"),
        "arm C precondition: cancel acknowledged before switching sessions"
    );
    harness
        .app
        .handle_ui_event(UiEvent::Native(NativeEvent::Frame(
            epoch,
            HostEvent::Control {
                kind: "replay.end".into(),
                payload: serde_json::json!({"has_more": false}),
            },
        )));
    assert!(!harness.app.running, "replay.end leaves the idle state");
    frame(&mut harness.app, started("fourth round"));
    let (requested, delta) = streaming();
    frame(&mut harness.app, requested);
    frame(&mut harness.app, delta);
    let projection = harness.draw_projection();
    assert!(
        !projection.contains("Cancelling"),
        "a session switch must not carry the old cancel request: {projection}"
    );
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_native_host_offline_snapshot() {
    harness_native("snap-native-host-offline", false).snapshot("native-host-offline");
}

/// 归一化 fixture 的环境依赖：
/// 1. project root 整段替换；
/// 2. 临时目录前缀替换（macOS `$TMPDIR` vs Linux `/tmp`）——必须在
///    project root 之后做（project root 是临时目录的子串）；
///
/// 最后叠加裸纳秒数字串归一——路径在窄对话框里换行时会把纳秒串从
/// 中间拆开（位数恒定 → 换行位置恒定，但裸数字串本身必须归一）。
pub(in crate::tui) fn normalize_paths(projection: &str, project_root: &Path) -> String {
    let normalized = projection.replace(project_root.to_string_lossy().as_ref(), "<ROOT>");
    let tmp = std::env::temp_dir();
    let normalized = normalized.replace(tmp.to_string_lossy().trim_end_matches('/'), "<TMP>");
    // 纳秒之后的进程内序号每次并行跑都不同，位数却通常不变。
    // 先归一纳秒，再去掉紧跟的 -N，避免临时根把画面对比带偏。
    mask_temp_sequence(&mask_long_digit_runs(&normalized))
}

#[test]
fn temp_directory_sequence_does_not_change_the_snapshot_text() {
    assert_eq!(
        mask_temp_sequence("clat-application-snap-<NANOS>-0/project"),
        "clat-application-snap-<NANOS>/project"
    );
    assert_eq!(
        mask_temp_sequence("clat-application-snap-<NANOS>-12/project"),
        mask_temp_sequence("clat-application-snap-<NANOS>-0/project")
    );
}

fn mask_temp_sequence(text: &str) -> String {
    let mut rest = text;
    let mut out = String::with_capacity(text.len());
    while let Some(index) = rest.find("<NANOS>-") {
        out.push_str(&rest[..index + "<NANOS>".len()]);
        rest = &rest[index + "<NANOS>-".len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        rest = &rest[digits..];
    }
    out.push_str(rest);
    out
}

/// 投影中任何 ≥12 位的连续数字串（临时目录纳秒后缀）归一为固定占位
/// 符；版本号等短数字不受影响。
fn mask_long_digit_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for character in text.chars().chain(['\0']) {
        if character.is_ascii_digit() {
            run.push(character);
        } else {
            if run.len() >= 12 {
                out.push_str("<NANOS>");
            } else {
                out.push_str(&run);
            }
            run.clear();
            if character != '\0' {
                out.push(character);
            }
        }
    }
    out
}

/// 语义投影：`size`/`cursor`/`scroll` 头注记 + 每行文本与非默认样式
/// 区间。行尾默认样式的空白裁剪；**带样式的行尾空白**（用户块的满宽
/// 背景填充——2026-08-19 恢复的设计内视觉）以显式 `PAD:n` 段保留，
/// 使横贯效果在快照中可见可审。
pub(in crate::tui) fn render_projection(
    buffer: &ratatui::buffer::Buffer,
    cursor: (u16, u16),
    scroll_from_bottom: usize,
) -> String {
    let area = buffer.area;
    let mut out = format!(
        "size {}x{}\ncursor {},{}\nscroll {}\n",
        area.width, area.height, cursor.0, cursor.1, scroll_from_bottom
    );
    for y in 0..area.height {
        out.push_str(&row_projection(buffer, area.width, y));
        out.push('\n');
    }
    out
}

fn row_projection(buffer: &ratatui::buffer::Buffer, width: u16, y: u16) -> String {
    // 逐列收集 (符号, 样式描述)，样式描述为空串表示完全默认。
    let mut symbols: Vec<&str> = Vec::with_capacity(width as usize);
    let mut descs: Vec<String> = Vec::with_capacity(width as usize);
    for x in 0..width {
        let cell = &buffer[(x, y)];
        symbols.push(cell.symbol());
        descs.push(style_desc(cell));
    }
    // 行尾空白：先确定可见列数，再决定裁剪或 PAD 标记。
    let mut visible = width as usize;
    while visible > 0 && symbols[visible - 1] == " " {
        visible -= 1;
    }
    let trailing = width as usize - visible;
    let pad_styled = trailing > 0 && descs[visible..].iter().any(|desc| !desc.is_empty());
    let mut text = String::new();
    for symbol in &symbols[..visible] {
        text.push_str(symbol);
    }
    // 非默认样式段合并（列区间 [start, end] 闭区间，仅限可见列）。
    let mut segments: Vec<(usize, usize, String)> = Vec::new();
    let mut start = 0;
    for x in 1..=visible {
        if x == visible || descs[x] != descs[start] {
            if !descs[start].is_empty() {
                segments.push((start, x - 1, descs[start].clone()));
            }
            start = x;
        }
    }
    if pad_styled {
        let pad_desc = descs[visible..]
            .iter()
            .find(|desc| !desc.is_empty())
            .cloned()
            .unwrap_or_default();
        segments.push((
            visible,
            width as usize - 1,
            format!("PAD:{trailing} {pad_desc}"),
        ));
    }
    if text.is_empty() && segments.is_empty() {
        return format!("{y:03}| <blank>");
    }
    if segments.is_empty() {
        return format!("{y:03}| {text}");
    }
    let joined = segments
        .iter()
        .map(|(start, end, description)| format!("{start}..{end} {description}"))
        .collect::<Vec<_>>()
        .join(" · ");
    format!("{y:03}| {text}  ⟦{joined}⟧")
}

fn style_desc(cell: &ratatui::buffer::Cell) -> String {
    let mut parts = Vec::new();
    if cell.fg != ratatui::prelude::Color::Reset {
        parts.push(format!("fg={:?}", cell.fg));
    }
    if cell.bg != ratatui::prelude::Color::Reset {
        parts.push(format!("bg={:?}", cell.bg));
    }
    let modifier = cell.modifier;
    if !modifier.is_empty() {
        let names = [
            (ratatui::style::Modifier::BOLD, "BOLD"),
            (ratatui::style::Modifier::DIM, "DIM"),
            (ratatui::style::Modifier::ITALIC, "ITALIC"),
            (ratatui::style::Modifier::UNDERLINED, "UNDERLINED"),
            (ratatui::style::Modifier::REVERSED, "REVERSED"),
        ];
        for (flag, name) in names {
            if modifier.contains(flag) {
                parts.push(name.to_string());
            }
        }
    }
    parts.join("+")
}

pub(in crate::tui) fn check_or_refresh(name: &str, projection: &str) {
    if !visual_snapshots_enabled() {
        return;
    }
    let path = snapshot_dir().join(format!("{name}.txt"));
    if std::env::var("CLAT_REFRESH_SNAPSHOTS").as_deref() == Ok("1") {
        std::fs::create_dir_all(snapshot_dir()).expect("snapshot dir");
        std::fs::write(&path, projection).expect("write snapshot");
        return;
    }
    match std::fs::read_to_string(&path) {
        Ok(expected) => assert_eq!(
            expected, projection,
            "snapshot `{name}` changed; if intentional: CLAT_REFRESH_SNAPSHOTS=1 cargo test tui::snapshot_tests (and justify)"
        ),
        Err(_) => panic!(
            "snapshot `{name}` missing; generate with CLAT_REFRESH_SNAPSHOTS=1 cargo test tui::snapshot_tests"
        ),
    }
}

/// G1 封闭集：目录里的期望文件必须全部对应注册场景。
#[test]
fn snapshot_files_form_a_closed_set() {
    let dir = snapshot_dir();
    if !dir.is_dir() {
        return; // 尚未生成任何快照
    }
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .expect("read snapshot dir")
        .filter_map(|entry| {
            let path = entry.expect("dir entry").path();
            path.extension()
                .is_some_and(|extension| extension == "txt")
                .then(|| {
                    path.file_stem()
                        .expect("stem")
                        .to_string_lossy()
                        .into_owned()
                })
        })
        .collect();
    files.sort();
    let mut expected: Vec<&str> = SCENARIOS.to_vec();
    expected.sort();
    assert_eq!(
        files, expected,
        "孤儿快照文件或缺失场景注册（SCENARIOS 与目录必须一一对应）"
    );
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_idle_transcript_wide() {
    // 刷新 2026-08-19：空会话占位 "No messages yet." 升级为 LOGO 欢迎页
    //（tui_logo + Role::Logo 品牌蓝）。
    let mut harness = Harness::trusted("snap-idle-80", 80, 24);
    harness.snapshot("idle-transcript-80");
}

#[test]
fn pu_workflow_markers_follow_core_and_preserve_permission_color() {
    let mut harness = Harness::trusted("pu-workflow-markers", 80, 24);
    harness
        .app
        .application
        .as_mut()
        .unwrap()
        .set_plan_mode(true)
        .unwrap();
    harness.snapshot("plan-marker");
    let text = harness.project();
    // 行为：权限档位标签正确呈现并随模式切换更新（期望走 catalog；
    // 措辞/配色不入 CI 契约——2026-10-26，配色断言随文案清扫移除）。
    let locale = clat_core::client_ports::presentation::LocaleContext::default();
    assert!(text.contains(locale.text("web.project_write")), "{text}");
    harness
        .app
        .application
        .as_ref()
        .unwrap()
        .set_permission_mode(crate::PermissionMode::FullAccess)
        .unwrap();
    let text = harness.project();
    assert!(text.contains(locale.text("web.full_access")));
    harness
        .app
        .application
        .as_mut()
        .unwrap()
        .set_plan_mode(false)
        .unwrap();
    let app = harness.app.application.as_mut().unwrap();
    app.set_permission_mode(crate::PermissionMode::ProjectWrite)
        .unwrap();
    app.dispatch_command("/goal inspect work").unwrap();
    let revision = app.goal().unwrap().unwrap().state.revision;
    app.goal_arm(revision).unwrap();
    harness.snapshot("goal-marker");
    let text = harness.project();
    // 期望走 catalog；配色/构图不入 CI 契约（2026-10-26 + 文案清扫）。
    assert!(text.contains(
        clat_core::client_ports::presentation::LocaleContext::default().text("web.project_write")
    ));
    assert!(!text.contains("Plan ·"));
    harness
        .app
        .application
        .as_mut()
        .unwrap()
        .dispatch_command("/goal pause")
        .unwrap();
    assert!(!harness.project().contains("Goal ·"));

    // Even with local state attached, a DSH frontend must not display it.
    let mut dsh = harness_dsh("pu-workflow-dsh", 80, 24);
    dsh.app.application = harness.app.application.take();
    dsh.app
        .application
        .as_mut()
        .unwrap()
        .dispatch_command("/goal resume")
        .unwrap();
    assert!(!dsh.project().contains("Goal ·"));
    dsh.app
        .application
        .as_mut()
        .unwrap()
        .dispatch_command("/goal pause")
        .unwrap();
    dsh.app
        .application
        .as_mut()
        .unwrap()
        .set_plan_mode(true)
        .unwrap();
    assert!(!dsh.project().contains("Plan ·"));
}

#[test]
fn pu_content_dialogs_use_real_dispatch_and_scroll_without_editing() {
    let mut harness = Harness::trusted("pu-content-dialogs", 80, 24);
    let content = (0..32)
        .map(|i| format!("memory line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let record = harness
        .app
        .application
        .as_ref()
        .unwrap()
        .memory_add(crate::memory::MemoryScope::Project, &content, None)
        .unwrap();
    harness.type_text(&format!("/local-memory show {}", record.id));
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::Memory)
    );
    let Some(super::ContentView::Memory(view)) = harness.app.content_view.as_mut() else {
        panic!("memory DTO")
    };
    assert_eq!(view.entries[0].content, content);
    view.entries[0].id = "memory-example".into();
    view.entries[0].digest = "example-digest".into();
    harness.snapshot("memory-dialog");
    for _ in 0..4 {
        harness.key(KeyCode::PageDown);
    }
    harness.snapshot("memory-dialog-end");
    assert!(harness.project().contains("memory line 31"));
    harness.type_text("must not edit");
    assert!(harness.app.input.text().is_empty());
    harness.key(KeyCode::Esc);
    assert!(harness.app.info_dialog.is_none());
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .unwrap()
            .memory_get(&record.id)
            .unwrap()
            .unwrap()
            .record,
        record
    );

    harness
        .app
        .application
        .as_mut()
        .unwrap()
        .dispatch_command("/goal inspect the current changes")
        .unwrap();
    harness.type_text("/goal ");
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::Goal)
    );
    let Some(super::ContentView::Goal(view)) = harness.app.content_view.as_mut() else {
        panic!("goal DTO")
    };
    view.goal.as_mut().unwrap().id = "goal-example".into();
    harness.snapshot("goal-dialog");
    harness.key(KeyCode::Esc);
    harness.type_text("/sub ");
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::SubagentStatus)
    );
    harness.snapshot("subagent-dialog");
    assert!(matches!(
        harness.app.content_view.as_ref(),
        Some(super::ContentView::SubagentStatus(view)) if view.enabled
    ));
    harness.key(KeyCode::Esc);
    harness.type_text("/sub on");
    harness.key(KeyCode::Enter);
    assert!(harness.app.info_dialog.is_none());
    assert!(harness.app.status.contains("enabled"));
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_idle_transcript_narrow() {
    // 刷新 2026-08-19：40 列放不下 LOGO（34 列），退化为单行提示。
    let mut harness = Harness::trusted("snap-idle-40", 40, 24);
    harness.snapshot("idle-transcript-40");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_conversation_with_messages_snapshot() {
    let mut harness = Harness::trusted("snap-conversation", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("please fix the login crash on Safari".into());
    conversation.push_assistant_for_test(
        "I'll inspect the relevant files first.\n\n- `src/login.rs` holds the bug\n- patched in **two** places",
    );
    conversation.push_user("thanks".into());
    harness.app.conversation = conversation;
    harness.app.conversation_scroll_from_bottom = 0;
    // 刷新 2026-08-19：会话折行宽度 -1（滚动条列专属，宽字符不再铺
    // 进滚动条列）——长行换行点前移一列。
    harness.snapshot("conversation-with-messages");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_conversation_history_window_snapshot() {
    let mut harness = Harness::trusted("snap-conversation-window", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("the newest loaded question".into());
    conversation.push_assistant_for_test("the newest loaded answer");
    harness.app.conversation = conversation;
    harness.app.conversation_has_more = true;
    harness.app.conversation_history_windowed = true;
    harness.snapshot("conversation-history-window");
}

/// 回归（真实事故，用户实测确认规律）：行尾为宽字符（CJK/emoji，占
/// 2 列）的行会遮挡滚动条，纯 ASCII 行不受影响。机制：文本按完整
/// inner 宽度折行时，行尾宽字符的字形铺进滚动条列；ratatui 的 diff
/// 会跳过宽字符右侧单元格的更新（to_skip），滚动条符号被字形覆盖且
/// 不再补发。不变量：会话文本换行宽度必须比 inner 少一列（滚动条
/// 专属列），任何宽字符字形都不得延伸进滚动条列——等价于"滚动条列
/// 左侧一格不得起始双宽字形"。修复前本测试失败。
#[test]
fn wide_glyphs_never_bleed_into_the_scrollbar_column() {
    let mut harness = Harness::trusted("snap-cjk-scrollbar", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("cjk wrap probe".into());
    // 助手文本按完整 inner 宽度折行（用户块因 `width - 4` 折行 + 尾部
    // 填充天然碰不到边缘列）。200 个全角字符必然产生恰好铺满 78 列
    // 的行——行尾宽字符起始于第 77 列，字形铺进第 78 列（滚动条列）。
    conversation.push_assistant_for_test(&"试".repeat(200));
    harness.app.conversation = conversation;
    harness.app.conversation_scroll_from_bottom = 0;
    harness.project();
    let area = harness.app.conversation_area;
    let buffer = harness.terminal.backend().buffer();
    // block.inner 的最右列是滚动条（VerticalRight）；其左一格若起始
    // 双宽字形，字形必然占据滚动条列。
    let scrollbar_column = area.x + area.width - 2;
    for y in area.y..area.y + area.height {
        let cell = &buffer[(scrollbar_column - 1, y)];
        let symbol = cell.symbol();
        assert!(
            UnicodeWidthStr::width(symbol) < 2,
            "wide glyph {symbol:?} at column {} row {y} bleeds into scrollbar column {scrollbar_column}",
            scrollbar_column - 1,
        );
    }
}

/// 回归（用户实测：非英文字符只破坏弹窗最左边的边线，内部不受影
/// 响）：跨在弹窗左边框起点上的宽字符（其起点格在 Clear 范围之外）
/// 会让 ratatui diff 的 to_skip 吞掉边框列的更新——上一帧字形铺进
/// 边框列，本帧 │ 不再补发。右边框因起点格在 Clear 范围内天然安全，
/// 故以右边框为基准推导弹窗行跨度，在跨度内断言左边框完好。修复前
/// 本测试失败。
#[test]
fn popup_left_border_survives_wide_glyphs_from_the_layer_below() {
    use super::DialogSize;
    use ratatui::layout::Rect;
    let terminal_area = Rect::new(0, 0, 132, 24);
    let mut harness = Harness::trusted("snap-cjk-popup", terminal_area.width, terminal_area.height);
    let dialog = DialogSize::Review.rect(terminal_area, terminal_area.height);
    let (left, right) = (dialog.x, dialog.right() - 1);
    let mut conversation = ConversationModel::new();
    // 前导短消息把宽字符行推进弹窗跨度中央（弹窗高度随参数变化，
    // 固定几何会随内容漂移；跨中放置对任意高度稳定）。
    for seed in ["one", "two", "three"] {
        conversation.push_user(seed.into());
        conversation.push_assistant_for_test("ok");
    }
    // "❯ " 标记 2 列 + 全角字符连排：起点必然覆盖第 5 列（弹窗左边框
    // 6 的左邻），字形铺进边框列。20 个全角共 40 列，不触发换行。
    conversation.push_user("测".repeat(20));
    harness.app.conversation = conversation;
    harness.app.conversation_scroll_from_bottom = 0;
    harness.project(); // 第 1 帧：无弹窗，底层宽字符已上屏
    let (decision_tx, _decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({"path": "src/lib.rs", "content": "fn main() {}\n"}),
            call_id: "call-cjk-1".into(),
        },
        decision_tx,
    }));
    // Switch to the expanded review dialog over the already painted CJK text.
    harness.key_with_modifiers(KeyCode::Char('f'), KeyModifiers::CONTROL);
    harness.project(); // 第 2 帧：弹窗出现，边框更新必须穿透 diff
    let buffer = harness.terminal.backend().buffer();
    // 从右边框（本 bug 不影响的一侧）推导弹窗行跨度。
    let span: Vec<u16> = (0..24u16)
        .filter(|&y| matches!(buffer[(right, y)].symbol(), "│" | "┐" | "╮" | "┘" | "╯"))
        .collect();
    assert!(!span.is_empty(), "dialog right border not found");
    for y in span {
        let guard = buffer[(left - 1, y)].symbol();
        assert!(
            UnicodeWidthStr::width(guard) < 2,
            "wide glyph {guard:?} at column {} row {y} straddles the popup border column",
            left - 1,
        );
        let left_border = buffer[(left, y)].symbol();
        assert!(
            matches!(left_border, "│" | "┌" | "╭" | "└" | "╰"),
            "left border at row {y} was eaten by a wide glyph: {left_border:?}"
        );
    }
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_selection_highlight_snapshot() {
    let mut harness = Harness::trusted("snap-selection", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("select me: the quick brown fox jumps over".into());
    conversation.push_assistant_for_test("ok");
    harness.app.conversation = conversation;
    // 先绘一帧让 App 记录会话区矩形（选区鼠标坐标映射依赖它）。
    harness.project();
    let area = harness.app.conversation_area;
    harness.drag_select(area.x + 2, area.y + 1, area.x + 14, area.y + 1);
    // 刷新 2026-08-19：会话折行宽度 -1（同 conversation-with-messages）。
    harness.snapshot("selection-highlight");
}

/// 运行中实时累计（2026-08-19 用户反馈）：首跑中途 Cache 段即有值，
/// 不必等 run 结束才三段齐全。不变量：流式 Usage 事件在 run 起点基线
/// 上累加出实时会话用量（多请求累计、水位取最近一次）；run 结束以
/// RunOutput 的全量结果权威覆盖——流式值只是近似，不得重复相加。
#[test]
fn session_usage_accumulates_live_during_a_run() {
    let mut harness = Harness::trusted("snap-live-usage", 80, 24);
    let usage = |input: u64, cached: Option<u64>| crate::model::Usage {
        input_tokens: input,
        output_tokens: input / 10,
        cached_input_tokens: cached,
        reasoning_tokens: None,
    };
    harness.app.running = true;
    harness.app.run_usage_base = Some(harness.app.session_usage.clone());
    harness.run_event(RunEvent::ModelStream {
        turn: 1,
        event: ModelEvent::Usage(usage(100, Some(90))),
    });
    assert_eq!(harness.app.session_usage.input_tokens, 100);
    assert_eq!(harness.app.session_usage.cached_input_tokens, Some(90));
    assert_eq!(
        harness.app.last_turn_usage.as_ref().map(|u| u.input_tokens),
        Some(100),
        "the context watermark is the most recent request"
    );
    // 第二个请求累计入会话用量，水位换新。
    harness.run_event(RunEvent::ModelStream {
        turn: 2,
        event: ModelEvent::Usage(usage(50, Some(40))),
    });
    assert_eq!(harness.app.session_usage.input_tokens, 150);
    assert_eq!(
        harness.app.last_turn_usage.as_ref().map(|u| u.input_tokens),
        Some(50)
    );
    // 结束权威覆盖：基线 + RunOutput 全量（流式近似被替换，不重复计）。
    harness.event(UiEvent::Worker(WorkerMessage::Done {
        epoch: harness.app.run_epoch,
        result: Ok(crate::ApplicationRunDone {
            receipt: None,
            output: "done".into(),
            turns: 2,
            usage: usage(200, Some(170)),
            cancelled: false,
        }),
    }));
    assert_eq!(harness.app.session_usage.input_tokens, 200);
    assert_eq!(harness.app.session_usage.cached_input_tokens, Some(170));
    assert!(!harness.app.running, "the run finished");
    // A duplicate terminal event cannot account the same run twice or
    // launch another round of automatic suggestions.
    harness.event(UiEvent::Worker(WorkerMessage::Done {
        epoch: harness.app.run_epoch,
        result: Ok(crate::ApplicationRunDone {
            receipt: None,
            output: "done".into(),
            turns: 2,
            usage: usage(200, Some(170)),
            cancelled: false,
        }),
    }));
    assert_eq!(harness.app.session_usage.input_tokens, 200);
}

/// W1-13：收尾窗口竞态——run1 封口（busy=false、completion 在途）时用户
/// 走 W1-04 回退路径启动 run2，run1 的完成消息随后送达。不变量：陈旧
/// 完成（纪元失配）不得触碰**新** run 的任何收尾状态——不 take/join 新
/// 句柄、不置 running=false、不做用量对账。若删除纪元守卫回到无身份
/// Done，本测试在新句柄为 None 的构造下即以 `running` 误置 false 而红
/// （真实场景则表现为 join 新 run 冻结 UI + 产出按新 run 记账）。
#[test]
fn stale_run_completion_does_not_finalize_the_newer_run() {
    let mut harness = Harness::trusted("snap-stale-done", 80, 24);
    // 构造：run2 已启动（纪元 2、running），其句柄此处以 None 代位——
    // 判别只依赖收尾对 self 状态的触碰，不依赖句柄本身。
    harness.app.run_epoch = 2;
    harness.app.running = true;
    harness.app.run_usage_base = Some(harness.app.session_usage.clone());
    harness.event(UiEvent::Worker(WorkerMessage::Done {
        epoch: 1,
        result: Ok(crate::ApplicationRunDone {
            receipt: None,
            output: "run-1 output".into(),
            turns: 1,
            usage: crate::model::Usage {
                input_tokens: 999,
                output_tokens: 1,
                cached_input_tokens: None,
                reasoning_tokens: None,
            },
            cancelled: false,
        }),
    }));
    assert!(harness.app.running, "the newer run stays active");
    assert!(
        harness.app.run_usage_base.is_some(),
        "the newer run's accounting baseline is untouched"
    );
    assert_eq!(
        harness.app.run_epoch, 2,
        "no state transition happens for the stale completion"
    );
}

/// 回归（2026-08-19 审计）：滚动条列预留把渲染折行宽度改为
/// inner-1（conversation_wrap_width），但选区复制仍按 inner 取行——
/// 复制跨行长文本时，各行来自错误的折行点，拷出内容与显示错位。
/// 不变量：选区拷贝的每一行必须等于同一宽度（渲染的唯一来源）下的
/// row_plain_text。预修复代码上本测试失败（折行点差一列）。
#[test]
fn copying_a_selection_uses_the_rendered_wrap_width() {
    let mut harness = Harness::trusted("snap-copy-wrap", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("copy probe".into());
    // 循环字母表的长文本：任何折行宽度下都必然跨多行，且各行内容
    // 各不相同（同质文本会掩盖错位）。
    let text: String = (0..200)
        .map(|index| char::from(b'a' + (index % 26) as u8))
        .collect();
    conversation.push_assistant_for_test(&text);
    harness.app.conversation = conversation;
    harness.app.conversation_scroll_from_bottom = 0;
    harness.project();
    let area = harness.app.conversation_area;
    let width = conversation_wrap_width(area);
    let assistant_rows = 200usize.div_ceil(width);
    // 内容行 0 是用户块、1 是分隔空行，助手行从 2 起；拖满列宽选中
    // 全部助手行（指针落在最后一列 = 行尾）。
    let first_row = (0..harness.app.conversation_rows)
        .find(|row| {
            harness
                .app
                .conversation
                .row_plain_text(*row, width, harness.app.card_visibility)
                .contains("abcdefg")
        })
        .unwrap();
    let last_row = first_row + assistant_rows - 1;
    harness.drag_select(
        area.x,
        area.y + first_row as u16,
        area.x + width as u16,
        area.y + last_row as u16,
    );
    let copied = harness.app.selection_text().expect("selection text");
    let expected: Vec<String> = (first_row..=last_row)
        .map(|row| {
            let plain =
                harness
                    .app
                    .conversation
                    .row_plain_text(row, width, ToolCardVisibility::Collapsed);
            slice_by_columns(&plain, 0, width)
        })
        .collect();
    assert_eq!(
        copied,
        expected.join("\n"),
        "copied rows must match the rendered wrap width"
    );
    // FIX-5/CA-08 / R5-2 判别：鼠标释放的自动复制经注入 sink——字节
    // 形如 `\x1b]52;c;<base64>\x1b\\` 且载荷 == 选区文本（编码正确 +
    // 调用时机一并钉住；真实 stdout 零控制序列）。判别（删修复即红）：
    // 调用点还原直写 stdout → sink 恒空 → 红。
    let recorded = CLIPBOARD_BYTES.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    assert!(
        !recorded.is_empty(),
        "mouse-up must route the copy through the injected sink"
    );
    assert!(
        recorded.starts_with(b"\x1b]52;c;") && recorded.ends_with(b"\x1b\\"),
        "OSC 52 frame shape: {recorded:?}"
    );
    assert_eq!(
        recorded,
        crate::tui::selection::osc52_copy_bytes(&copied).expect("non-empty selection encodes"),
        "the sink must receive exactly one OSC 52 frame carrying the selection text"
    );
}

/// 启动加载画面（2026-08-19 用户反馈：大会话启动不该等在黑窗口）：
/// TUI 先行上屏——LOGO 欢迎页 + loading 状态 + 输入禁用。不 poll
/// 接收端，状态确定性停在加载态（交接只发生在 poll 时）。
/// 刷新 2026-08-19（同日第四轮反馈）：输入框标题不再报 loading——
/// 头部状态与底部状态栏两处已足够，第三处画蛇添足；标题保持
/// `Message`（loading 期间输入禁用由 loading 门保证，不靠标题）。
#[test]
fn welcome_exposes_model_setup_in_a_narrow_terminal() {
    let mut tui = Harness::trusted("welcome-narrow-model-setup", 38, 20);
    assert!(!tui.app.model_ready());
    assert!(tui.draw_projection().contains("/model"));
    tui.type_text("/model");
    tui.key(KeyCode::Enter);
    assert!(tui.app.picker.is_some());

    tui.key(KeyCode::Esc);
    let application = tui.app.application.as_ref().unwrap();
    crate::test_support::configure_test_model(application);
    (tui.app.config, tui.app.credentials) = application.model_state().unwrap();
    let configured = tui.draw_projection();
    assert!(configured.contains("/resume"));
    assert!(!configured.contains(tui.app.locale.text("tui.welcome_configure_model")));
}

#[test]
fn welcome_keeps_model_setup_available_when_the_logo_frame_cannot_fit() {
    let mut tui = Harness::trusted("welcome-short-model-setup", 48, 9);
    assert!(tui.draw_projection().contains("/model"));
    tui.type_text("/model");
    tui.key(KeyCode::Enter);
    assert!(tui.app.picker.is_some());
}

#[test]
fn welcome_uses_host_model_state_after_connecting() {
    let mut tui = harness_native("welcome-host-model", false);
    let offline = tui.draw_projection();
    assert!(offline.contains("/reconnect"));
    assert!(!offline.contains("/model"));

    tui.app.set_native_online_for_snapshot(true);
    assert!(tui.draw_projection().contains("/model"));
    tui.app.config.model = "fixture-host-model".to_owned();
    assert!(tui.app.config.endpoint.is_empty());
    assert!(tui.draw_projection().contains("/resume"));
}

#[test]
fn startup_loading_snapshot_and_handover() {
    let (storage_root, project_root) = roots("snap-loading");
    std::fs::create_dir_all(&project_root).unwrap();
    // 预信任（同 harness() 受信分支：写入信任行后立即关闭）。
    let bootstrap =
        BootstrapApplication::open(Project::new(&project_root), storage_root.clone()).unwrap();
    let application = bootstrap
        .authorize_and_mount_with_provider(std::sync::Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    application.close().unwrap();

    let mut app =
        App::open_deferred(Project::new(&project_root), Some(storage_root.clone())).unwrap();
    assert!(
        app.loading.is_some(),
        "the session mounts in the background"
    );
    app.test_freeze_tick = true;
    let mut harness = Harness {
        app,
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root,
        storage_root,
    };
    harness.snapshot("startup-loading");

    // 加载门：普通按键被吞，唯一出口是 Ctrl+C。
    harness.key(KeyCode::Char('h'));
    assert!(
        !harness.app.input.visual_rows(60).join("").contains('h'),
        "typing is blocked while the session loads"
    );
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    ))));
    assert!(harness.app.should_quit, "Ctrl+C remains the exit");
    harness.app.should_quit = false;

    // 后台挂载完成：轮询交接后 loading 解除、状态栏复位、输入解锁。
    for _ in 0..500 {
        harness.app.poll_loading();
        if harness.app.loading.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        harness.app.loading.is_none(),
        "the background mount hands over"
    );
    assert_eq!(
        harness.app.status, harness.app.default_status,
        "the status line returns to the resident directory"
    );
    harness.key(KeyCode::Char('h'));
    assert!(
        harness.app.input.visual_rows(60).join("").contains('h'),
        "input unlocks after the handover"
    );
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_trust_dialog_snapshot() {
    // 刷新 2026-08-19：弹窗规范统一——黄边框/标题 + 上下垂直边距
    //（确权对话框是安全决策，与权限弹窗同款警示样式）。
    let mut harness = Harness::untrusted("snap-trust");
    harness.snapshot("trust-dialog");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_permission_dialog_snapshot() {
    // 刷新 2026-08-19：底层空会话改画欢迎页，弹窗左缘露出的
    // "No me…" 前缀随之消失。
    // 刷新 2026-08-19：权限弹窗加 Warning 黄边框/标题 + 全屏 DIM
    // 压暗层——异步弹窗此前与背景同亮度，被用户当成背景忽略。
    // 刷新 2026-08-19：弹窗 Clear 左右各扩一列垫边（宽字符不再跨在
    // 边框起点上吃掉左边线）。
    // 刷新 2026-08-19：弹窗规范统一——黄框下沉到通用 popup_block，
    // 垫边扩展到上下（四边间距，垂直边距 POPUP_V_MARGIN）。
    let mut harness = Harness::trusted("snap-permission", 80, 24);
    let (decision_tx, _decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({
                "path": "src/lib.rs",
                "content": "fn main() {\n    println!(\"hello\");\n}\n"
            }),
            call_id: "call-snap-1".into(),
        },
        decision_tx,
    }));
    harness.snapshot("permission-dialog");
}

#[test]
fn parity_review_permission_preempts_block_viewer() {
    let mut harness = Harness::trusted("viewer-permission", 80, 24);
    harness.app.layout.viewer = Some(super::block_viewer::Viewer::open("viewer-sentinel", 0));
    assert!(harness.project().contains("viewer-sentinel"));
    let (decision_tx, _decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "review this write".into(),
            arguments: json!({"path": "review.txt"}),
            call_id: "viewer-permission".into(),
        },
        decision_tx,
    }));
    assert!(!harness.project().contains("viewer-sentinel"));
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_permission_dialog_reviewed_snapshot() {
    // 刷新 2026-08-19：同 permission-dialog——空会话底层换欢迎页。
    // 刷新 2026-08-19：同 permission-dialog——Warning 边框 + 全屏
    // DIM 压暗层。
    // 刷新 2026-08-19：同 permission-dialog——Clear 垫边。
    // 刷新 2026-08-19：弹窗规范统一（黄框下沉 + 四边垫边）。
    let mut harness = Harness::trusted("snap-permission-reviewed", 80, 24);
    let (decision_tx, _decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "edit_file".into(),
            effect: ToolEffect::Write,
            reason: "edits a file".into(),
            arguments: json!({
                "path": "src/lib.rs",
                "old_str": "fn main() {\n    println!(\"old\");\n}",
                "new_str": "fn main() {\n    println!(\"new\");\n}"
            }),
            call_id: "call-snap-2".into(),
        },
        decision_tx,
    }));
    // 连续下翻审阅参数区（只累计从头连续进入视口的行）。
    for _ in 0..6 {
        harness.key(KeyCode::Down);
    }
    harness.snapshot("permission-dialog-reviewed");
}

/// 回归（垂直边距引入后的分页错位）：分页预算按 `area.height - 2`
/// 计算，而 centered_rect 的垂直边距钳制实际只给 `area.height - 4`
/// ——弹窗比预算矮 2 行，页底两行渲染在框外，End 也翻不到底（用户
/// 实测：加上下边距前分页正确，加了就翻不到底）。不变量：分页预算
/// 必须与弹窗实际可用高度一致——End 跳到底后，最后一条参数行必须
/// 出现在屏幕上。预修复代码上本测试失败（末行被裁出框外）。
#[test]
fn permission_dialog_scrolling_reaches_the_last_argument_line() {
    let mut harness = Harness::trusted("snap-perm-scroll", 80, 24);
    let (decision_tx, _decision_rx) = mpsc::channel();
    // 27 行参数（write 预览头 1 行 + 内容 26 行）撑爆 24 行终端的
    // 弹窗预算，触发分页与钳制的交界。
    let mut content = String::new();
    for i in 0..25 {
        content.push_str(&format!("filler-{i:02}\n"));
    }
    content.push_str("LAST-LINE-XYZ\n");
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({"path": "src/lib.rs", "content": content}),
            call_id: "call-scroll-1".into(),
        },
        decision_tx,
    }));
    // 先绘一帧让分页预算落地（argument_page_size/line_count 在绘制期
    // 计算），再连续下翻——审阅解锁按"逐帧连续进入视口"累计（真实
    // TUI 每个按键后必绘一帧），因此每个 Down 之间插入绘制。
    harness.project();
    for _ in 0..40 {
        harness.key(KeyCode::Down);
        harness.project();
    }
    let buffer = harness.terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..24u16 {
        for x in 0..80u16 {
            screen.push_str(buffer[(x, y)].symbol());
        }
    }
    assert!(
        screen.contains("LAST-LINE-XYZ"),
        "paging to the bottom must bring the final argument line into view"
    );
    // 操作行（Enter/Esc）在段尾：预算错位时被裁出框外——翻到底也
    // 看不到批准键，即用户报告的"翻不到底"。
    assert!(
        screen.contains("Enter / y — allow"),
        "paging to the bottom must expose the actions footer inside the dialog"
    );
}

#[test]
fn permission_dialog_revokes_review_when_resize_hides_arguments() {
    use super::PermissionDecision;

    let mut harness = Harness::trusted("perm-reviewed-then-shrunk", 80, 40);
    let (decision_tx, decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({"path": "review.txt", "content": "review me\n"}),
            call_id: "call-reviewed-then-shrunk".into(),
        },
        decision_tx,
    }));
    harness.draw();
    let pending = harness.app.pending_permission.as_mut().expect("approval");
    assert!(
        pending.reviewed_to_end,
        "wide viewport must unlock approval"
    );

    harness.terminal = Terminal::new(TestBackend::new(10, 8)).expect("small terminal");
    harness.draw();
    let pending = harness.app.pending_permission.as_ref().expect("approval");
    assert_eq!(pending.argument_page_size, 0);
    assert_eq!(pending.reviewed_through, 0);
    assert!(!pending.reviewed_to_end);
    for key in [KeyCode::Enter, KeyCode::Char('w'), KeyCode::Char('f')] {
        harness.key(key);
        assert!(matches!(
            decision_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    harness.terminal = Terminal::new(TestBackend::new(80, 40)).expect("wide terminal");
    harness.draw();
    harness.key(KeyCode::Enter);
    assert!(matches!(
        decision_rx.try_recv(),
        Ok(PermissionDecision::Allow)
    ));
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_waiting_first_token_snapshot() {
    // 刷新 2026-08-19：阶段标签改整词呼吸（单一 span，无逐字光带）。

    let mut harness = Harness::trusted("snap-waiting", 80, 24);
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.app.fixture.run_elapsed = Some(Duration::from_secs(3));
    harness.snapshot("phase-waiting");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_thinking_phase_snapshot() {
    // Thinking 不只在状态栏活动：对话区同时给出最新推理行，太阳帧
    // 表示仍在流式生成；正文默认折叠，Ctrl+R 可展开。

    let mut harness = Harness::trusted("snap-thinking", 80, 24);
    harness.app.running = true;
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ModelStream {
        turn: 1,
        event: crate::model::ModelEvent::ReasoningDelta {
            delta: "hmm".into(),
        },
    });
    harness.app.fixture.phase_elapsed = Some(Duration::from_secs(5));
    harness.app.fixture.run_elapsed = Some(Duration::from_secs(8));
    harness.snapshot("phase-thinking");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_responding_phase_snapshot() {
    // 刷新 2026-08-19：同 waiting——整词呼吸。

    let mut harness = Harness::trusted("snap-responding", 80, 24);
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ModelStream {
        turn: 1,
        event: crate::model::ModelEvent::TextDelta {
            delta: "answer".into(),
        },
    });
    harness.app.fixture.phase_elapsed = Some(Duration::from_secs(42));
    harness.app.fixture.run_elapsed = Some(Duration::from_secs(61));
    harness.snapshot("phase-responding");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_executing_tools_phase_snapshot() {
    // 刷新 2026-08-19：同 waiting——整词呼吸。

    let mut harness = Harness::trusted("snap-executing", 80, 24);
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ToolRequested {
        call: crate::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "src/lib.rs"}),
        },
    });
    harness.app.fixture.phase_elapsed = Some(Duration::from_secs(2));
    harness.app.fixture.run_elapsed = Some(Duration::from_secs(65));
    harness.snapshot("phase-executing");
}

#[test]
fn model_picker_snapshot() {
    // 刷新 2026-08-19：空会话底层改画 LOGO 欢迎页（选择器后方）。
    // 刷新 2026-08-19：弹窗规范统一——黄边框 + 全屏 DIM 压暗（选择器
    // 此前无压暗，与背景同亮度）+ Clear 垫边。
    // 刷新 2026-08-19：宽度 94% → 84%，与其余弹窗统一（94% 在宽终端
    // 上每边仅 3% 边距，用户观感为贴墙）。
    // 刷新 2026-08-19：新增 Qwen Token Plan / Kimi Coding Plan 两个
    // 厂商（一级 4 厂商 + Custom）。
    // 刷新 2026-08-21：DeepSeek 二级新增第三款 deepseek-v4-flash-vision-exp
    //（官方 2026-08 上架的实验性多模态模型，参数见 presets.rs）。
    // 刷新 2026-08-22：键位说明行统一弹窗规范——Faint 灰（fg=DarkGray）
    // + 钉在弹框内底行（此前 DIM 修饰符与其余弹窗不一致）。
    let mut harness = Harness::trusted("snap-model-picker", 80, 24);
    harness.type_text("/model ");
    harness.key(KeyCode::Enter);
    let projection = harness.draw_projection();
    check_or_refresh("model-picker", &projection);
    // VP-3 图例/图标摆位属呈现细节（2026-10-26 不入 CI 契约），
    // 图例文案与图标位置断言已随文案清扫移除，人工验收覆盖。
}

/// 弹窗规范不变量：/model 选择器在任何终端宽度下都不得贴屏幕左右
/// 墙（每边至少 2 列）。起因：选择器/编辑器是仅有的 94% 宽弹窗，
/// 宽终端上每边仅留 3%，视觉上与贴墙无异（用户实测报告"撞墙"），
/// 与其余 84% 弹窗的观感不一致。弹窗角标按"Yellow 色 ┌/┐"识别
/// （底层会话面板边框无前景色，不会误判）。
#[test]
fn model_picker_never_touches_screen_edges() {
    for width in [80u16, 120, 200] {
        let mut harness = Harness::trusted("snap-picker-edges", width, 24);
        harness.type_text("/model ");
        harness.key(KeyCode::Enter);
        harness.project();
        let buffer = harness.terminal.backend().buffer();
        let mut left = None;
        let mut right = None;
        for y in 0..24u16 {
            for x in 0..width {
                let cell = &buffer[(x, y)];
                let is_corner = matches!(cell.symbol(), "┌" | "╭" | "┐" | "╮")
                    && cell.style().fg == Some(theme::current().modal_border);
                if is_corner {
                    left = Some(left.map_or(x, |l: u16| l.min(x)));
                    right = Some(right.map_or(x, |r: u16| r.max(x)));
                }
            }
        }
        let (left, right) = (
            left.expect("picker top-left corner"),
            right.expect("picker top-right corner"),
        );
        assert!(
            left >= 2 && width - right >= 3,
            "picker touches the screen edges at width {width}: left={left}, right={right}"
        );
    }
}

/// U1（INV-U1 原位返回，用户反馈 2026-08-22）：Custom 入口进入编辑器
///（零档案直进新建页）后 Esc 取消，picker 必须以进入前的层级与光标
/// 原位重建（Custom 行）——而不是整个选择链路消失。恢复逻辑删除
///（Cancel 不重建 picker）→ 本测试红。
#[test]
fn model_editor_escape_returns_to_the_picker_in_place() {
    let mut harness = Harness::trusted("snap-model-editor-back", 80, 24);
    harness.type_text("/model ");
    harness.key(KeyCode::Enter);
    // 2026-12-03：VA Coding Plan + MiniMax M Plan 接入后一级为八厂商
    // + Custom——Custom 行在索引 8。
    for _ in 0..8 {
        harness.key(KeyCode::Down);
    }
    harness.key(KeyCode::Enter); // Custom（零档案）→ 新建页
    assert!(
        harness.app.editor.is_some(),
        "editor opens from the Custom entry"
    );
    assert!(harness.app.picker.is_none(), "picker yields to the editor");

    harness.key(KeyCode::Esc); // 取消编辑 → 原位回到 picker 的 Custom 行
    assert!(harness.app.editor.is_none());
    let picker = harness
        .app
        .picker
        .as_ref()
        .expect("picker restored in place after editor cancel");
    assert_eq!(
        picker.selected_index(),
        8,
        "cursor returns to the Custom row we entered from"
    );
}

/// U1（弹窗规范统一，用户反馈 2026-08-22）：二级厂商列表（单模型）
/// 的键位说明行必须贴弹框底、Faint 灰（fg=DarkGray）、与内容恰好隔
/// 一空行——此前高度公式 `.max(8)` 兜底把小列表撑高，说明行悬空、
/// 各级弹框观感不一。快照钉住紧凑高度（1 行内容 + 空行 + 说明行 +
/// 双边框 = 5 行）。
#[test]
fn model_picker_vendor_level_snapshot() {
    let mut harness = Harness::trusted("snap-model-picker-vendor", 80, 24);
    harness.type_text("/model ");
    harness.key(KeyCode::Enter);
    for _ in 0..2 {
        harness.key(KeyCode::Down);
    }
    harness.key(KeyCode::Enter); // 第 3 行 Qwen（单模型二级）
    let projection = harness.draw_projection();
    check_or_refresh("model-picker-vendor", &projection);
    // 供应商行的 ⧉ 徽标属呈现细节（人工验收）；图例文案断言已随文案
    // 清扫移除（2026-10-26 不入 CI 契约）。
}

/// 工具卡三态（B5）：同一张已落定的 write_file 卡，内容行数超过折叠
/// 预算（6）以触发计数标记；被拒卡单独一景。
fn card_harness(tag: &str, visibility: ToolCardVisibility) -> Harness {
    let mut harness = Harness::trusted(tag, 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("please write the file".into());
    conversation.open_tool_card(
        "call-1".into(),
        "write_file".into(),
        serde_json::json!({
            "path": "src/lib.rs",
            "content": "fn main() {\n    println!(\"a\");\n    println!(\"b\");\n    println!(\"c\");\n    println!(\"d\");\n    println!(\"e\");\n    println!(\"f\");\n    println!(\"g\");\n}\n"
        }),
    );
    conversation.settle_tool_card(
        "call-1",
        CardState::Settled {
            output: serde_json::json!("written 1 file"),
            is_error: false,
        },
    );
    conversation.push_assistant_for_test("write attempted");
    harness.app.conversation = conversation;
    harness.app.card_visibility = visibility;
    harness
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_tool_card_collapsed_snapshot() {
    card_harness("snap-card-collapsed", ToolCardVisibility::Collapsed)
        // 刷新 2026-08-19：会话折行宽度 -1（滚动条列专属）。
        .snapshot("tool-card-collapsed");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_tool_card_expanded_snapshot() {
    card_harness("snap-card-expanded", ToolCardVisibility::Expanded).snapshot("tool-card-expanded");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_tool_card_hidden_snapshot() {
    // 刷新 2026-08-19：会话折行宽度 -1（同 tool-card-collapsed）。
    card_harness("snap-card-hidden", ToolCardVisibility::Hidden).snapshot("tool-card-hidden");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_tool_card_denied_snapshot() {
    let mut harness = Harness::trusted("snap-card-denied", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("please write the file".into());
    conversation.open_tool_card(
        "call-2".into(),
        "write_file".into(),
        serde_json::json!({"path": "src/lib.rs", "content": "fn main() {}"}),
    );
    conversation.settle_tool_card(
        "call-2",
        CardState::Denied {
            reason: "not allowed".into(),
        },
    );
    conversation.push_assistant_for_test("I could not write the file.");
    harness.app.conversation = conversation;
    // 刷新 2026-08-19：会话折行宽度 -1（同 tool-card-collapsed）。
    harness.snapshot("tool-card-denied");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_turn_end_notice_snapshot() {
    let mut harness = Harness::trusted("snap-turn-end", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("please write the file".into());
    conversation.push_assistant_for_test("write attempted");
    conversation.push_turn_end("completed".into());
    harness.app.conversation = conversation;
    // 刷新 2026-08-19：会话折行宽度 -1（同 tool-card-collapsed）。
    harness.snapshot("turn-end-notice");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_markdown_table_snapshot() {
    let mut harness = Harness::trusted("snap-table", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("summarize the files as a table".into());
    conversation.push_assistant_for_test(
        "Here is the breakdown:\n\n| file | lines | state |\n| --- | :---: | ---: |\n| a.rs | 12 | ok |\n| b.rs | 345 | **failing** |\n| c.md | 7 | ok |",
    );
    harness.app.conversation = conversation;
    // 刷新 2026-08-19：会话折行宽度 -1（同 tool-card-collapsed）。
    harness.snapshot("markdown-table");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_markdown_cjk_wrap_snapshot() {
    // 用户 2026-08-19 实测反馈的原文：无空格中文段在旧按空格分词的
    // wrap_styled 下被整段甩行，第一行提前断在 ~/.clat/sessions/ 后。
    // 钉住 CJK 断行 + 禁则的视觉基线。
    let mut harness = Harness::trusted("snap-cjk", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("介绍一下会话与持久化".into());
    conversation.push_assistant_for_test(
        "### 会话与持久化（挺有特色的部分）\n\n- 会话是 DSH 兼容的 append-only 日志：每段对话一个 zstd 分帧 JSONL 文件，在 ~/.clat/sessions/ 下；先写后做（第一条用户消息在调模型之前已落盘），中途崩溃恢复到上一个完整批次\n- 投影 checkpoint 放在日志旁边，重开很快；SQLite 只存控制面状态（模型、profile、信任、当前会话指针）\n- CLAT 日志和 DSH 工具互相可读——docs/research/ 里一堆 dsh-* 映射文档表明这个项目是从 DSH 迁移/对标演化来的",
    );
    harness.app.conversation = conversation;
    // 刷新 2026-08-19：会话折行宽度 -1（CJK 换行点整体前移一列，
    // 滚动条列自此不受宽字符字形铺入）。
    harness.snapshot("markdown-cjk-wrap");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_steering_badge_snapshot() {
    // 刷新 2026-08-19：流式前缀改太阳帧（◐ 灰色圆形，不再与状态栏
    // 盲文 spinner 重复）+ 标签整词呼吸。

    // 运行中排队插话：状态行 phase 之后挂 `steering·N` 徽标，输入框
    // 标题提示 Enter 插话 / Esc 取消；插话即刻以 dim pending 块出现在
    // 转录尾部（2026-08-21 可视化）。
    let mut harness = Harness::trusted("snap-steer-badge", 80, 24);
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ModelStream {
        turn: 1,
        event: crate::model::ModelEvent::TextDelta {
            delta: "working".into(),
        },
    });
    harness.app.running = true;
    harness
        .app
        .conversation
        .push_pending_steering("等一下，先别跑测试".into());
    harness
        .app
        .conversation
        .push_pending_steering("改跑 clippy".into());
    harness.app.fixture.phase_elapsed = Some(Duration::from_secs(3));
    harness.app.fixture.run_elapsed = Some(Duration::from_secs(5));
    harness.snapshot("steer-badge");
}

/// pending 插话可见 + ESC 栈式召回（2026-08-21）：插话以 dim 块 +
/// `· queued` 标记出现在转录尾部（流式 assistant 之后）；连按两次 ESC
/// 逐条召回（LIFO），回填按**发送顺序**换行排列（先发的想法靠前，
/// 见 `prepend_recalled_line`）——快照里输入框带回两行文本、徽标归零。
#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_steer_pending_and_recall_snapshot() {
    let mut harness = Harness::trusted("snap-steer-pending", 80, 24);
    harness.run_event(RunEvent::ModelRequested {
        turn: 1,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ModelStream {
        turn: 1,
        event: crate::model::ModelEvent::TextDelta {
            delta: "working".into(),
        },
    });
    harness.app.running = true;
    harness
        .app
        .conversation
        .push_pending_steering("等一下，先别跑测试".into());
    harness
        .app
        .conversation
        .push_pending_steering("改跑 clippy 再跑测试".into());
    // 两次 ESC 栈式召回（core 侧召回语义由 application 测试钉住；快照
    // 钉呈现——区侧弹出 + prepend 回填与生产 ESC 分支同一段代码）。
    if let Some(text) = harness.app.conversation.recall_pending_steering() {
        harness.app.input.prepend_recalled_line(&text);
    }
    if let Some(text) = harness.app.conversation.recall_pending_steering() {
        harness.app.input.prepend_recalled_line(&text);
    }
    harness.snapshot("steer-pending-recall");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_steered_transcript_snapshot() {
    // 刷新 2026-08-19：标签整词呼吸。

    // 插话被 claim 后进转录（SteeringApplied → 用户块，与回放 UserMessage
    // 同一位点），模型继续回应。
    let mut harness = Harness::trusted("snap-steered", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("介绍一下会话设计".into());
    conversation
        .push_assistant_for_test("会话是 append-only 日志：先写后做，崩溃恢复到上一个完整批次。");
    harness.app.conversation = conversation;
    harness.run_event(RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("也讲讲投影 checkpoint"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    harness.run_event(RunEvent::ModelRequested {
        turn: 2,
        provider: "application-test".into(),
        model: "deterministic".into(),
    });
    harness.run_event(RunEvent::ModelStream {
        turn: 2,
        event: crate::model::ModelEvent::TextDelta {
            delta: "checkpoint 放在日志旁边，重开很快。".into(),
        },
    });
    // 刷新 2026-08-19：会话折行宽度 -1（同 tool-card-collapsed）。
    harness.snapshot("steered-transcript");
}

fn ask_question_fixture() -> crate::AskQuestion {
    crate::AskQuestion {
        presentation: None,
        question: "Which release channel should we ship?".into(),
        options: vec![
            crate::AskOption {
                label: "stable".into(),
                description: Some("recommended for production".into()),
            },
            crate::AskOption {
                label: "beta".into(),
                description: None,
            },
        ],
        allow_custom: true,
    }
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_ask_dialog_options_snapshot() {
    // 选项模式：游标落在 beta（按过一次 ↓），选中行高亮、描述 dim、
    // 末尾自定义入口、脚注键位。刷新 2026-08-19：底层空会话改画
    // LOGO 欢迎页（弹窗覆盖其上）。
    // 刷新 2026-08-19：ask 弹窗与权限弹窗同享全屏 DIM 压暗层（同为
    // 异步模态，同因可被忽略）。
    // 刷新 2026-08-19：弹窗 Clear 垫边（同 permission-dialog）。
    // 刷新 2026-08-19：弹窗规范统一——黄边框 + 四边垫边（同
    // permission-dialog）。
    let mut harness = Harness::trusted("snap-ask-options", 80, 24);
    let (answer_tx, _answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::NONE,
    ))));
    harness.snapshot("ask-dialog-options");
}

/// /help 帮助弹窗（2026-08-19：原先是状态栏一行长文本，已长到与
/// 右侧 Token/Cache/Context 遥测重叠）。弹窗规范同其余弹窗：黄框 +
/// 背景压暗 + 四边边距；内容超可视高度时滚动，脚注提示还有下文。
/// 本场景同时验证模态门控（按键被吞）与翻页（Down 推进滚动位）。
#[test]
fn help_dialog_snapshot_and_paging() {
    let mut harness = Harness::trusted("snap-help", 80, 24);
    harness.type_text("/help ");
    harness.key(KeyCode::Enter);
    assert!(harness.app.info_dialog.is_some(), "the help dialog opens");
    harness.project();
    assert!(
        harness.app.info_scroll_max > 0,
        "the help content overflows one page at 80x24 (paging is real)"
    );

    // 模态门控：弹窗期间普通按键进不了输入框。
    harness.type_text("abc");
    assert!(!harness.app.input.visual_rows(60).join("").contains('a'));

    // 翻页：Down 推进滚动位并钳制在最大值；Esc 关闭并交还输入。
    // CP-2：尾页（钳制位）补钉 help-dialog-end——首页快照只见命令节，
    // Composer/Keys 节（A4 四组 + Alt+S 建议入口 + 短主名）由尾页锁定。
    harness.key(KeyCode::Down);
    harness.snapshot("help-dialog");
    let max = harness.app.info_scroll_max;
    for _ in 0..max + 5 {
        harness.key(KeyCode::Down);
    }
    assert_eq!(
        harness.app.info_dialog.as_ref().map(|dialog| dialog.offset),
        Some(max),
        "scroll clamps at the end"
    );
    harness.snapshot("help-dialog-end");
    harness.key(KeyCode::Esc);
    assert!(harness.app.info_dialog.is_none(), "Esc closes the dialog");
    harness.type_text("hi");
    assert!(
        harness.app.input.visual_rows(60).join("").contains("hi"),
        "input unlocks after the dialog closes"
    );
}

/// `/context` 走真实 core command → 前端中立 DTO → TUI modal；
/// 使用实时 DTO 核对工具/skills 数据，并验证模态输入门控；不固定布局或 token 数值。
#[test]
fn context_dialog_estimates_and_modal_gate() {
    let mut harness = Harness::trusted("snap-context", 80, 24);
    harness.type_text("/context ");
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::Context),
        "the /context command opens the Context dialog"
    );
    let view = harness.app.context_view.as_ref().expect("context view");
    assert_eq!(
        view.input_estimate + view.output_reserve_estimate,
        view.total_estimate
    );
    let lines = super::dialogs::context_dialog_lines(view, 76, harness.app.locale);
    for estimate in [view.tool_schemas_estimate, view.skill_catalog_estimate] {
        assert!(
            estimate > 0,
            "trusted fixture includes tools and bundled skills"
        );
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.content == estimate.to_string()),
            "context rows retain the current core estimate"
        );
    }
    harness.project();
    harness.type_text("x");
    assert!(!harness.app.input.visual_rows(60).join("").contains('x'));
    harness.key(KeyCode::Esc);
    assert!(harness.app.info_dialog.is_none(), "Esc closes the dialog");
}

/// SC-3/CP 判别：帮助弹窗在前端本地呈现 Composer 节，命令与别名来自
/// TUI 自有交互面；附件命令与 attachments.rs 的本地拦截一一对应
///（不可列出死条目——W1-07 同精神）；删 Composer 节此测试红。CP-2
///（A5/A6）后主名是 `/pi`、`/ac`，别名 `/paste-image`、`/attach-clear`
/// 全部可达；CP-4 退役 `/attachments` 全拼（迁移提示，不再宣传）；
/// Ctrl+V 归位 Keys 节（A4），不再列在 Composer。帮助快照停在第一页，
/// Composer/Keys 在滚动区后方，由尾页快照（help-dialog-end）与本测试
/// 补齐可见性判别。
#[test]
fn help_dialog_lines_carry_the_frontend_local_composer_section() {
    let harness = Harness::trusted("snap-help-composer", 80, 24);
    let commands = harness.app.application.as_ref().unwrap().command_catalog();
    let mut text = String::new();
    for line in super::dialogs::help_dialog_lines(
        76,
        &commands,
        clat_core::client_ports::presentation::LocaleContext::default(),
        false,
        &harness.app.bindings,
    ) {
        for span in line.spans {
            text.push_str(&span.content);
        }
        text.push('\n');
    }
    assert!(text.contains("Composer"), "the Composer section exists");
    for entry in ["/attach PATH", "/pi, /paste-image", "/ac, /attach-clear"] {
        assert!(text.contains(entry), "Composer lists {entry}");
    }
    // CP-4：退役全拼不再出现在帮助表。
    assert!(
        !text.contains("/attachments clear"),
        "the retired spelling must not be advertised"
    );
    // A4：Ctrl+V 归位 Keys 节——Composer 节不再出现按键条目。
    assert!(
        text.contains("Keys"),
        "the Keys section exists for the Ctrl+V entry"
    );
    assert!(
        text.contains("Ctrl+V — paste clipboard image or text"),
        "Ctrl+V is listed in the Keys section"
    );
    assert!(
        text.contains("Ctrl+G — request a prompt suggestion while idle"),
        "the manual suggestion shortcut is discoverable"
    );
    // 三条命令真实存在于 TUI 本地拦截（attachments.rs），不是死条目；
    // 短主名与旧名（A5 旧名纪律）全部可达。
    for dispatchable in ["/pi", "/paste-image", "/ac", "/attach-clear"] {
        assert!(
            crate::tui::attachments::parse_attachment_command(dispatchable).is_some(),
            "{dispatchable} must be intercepted by the real TUI composer path"
        );
    }
    // `/attach` 的解析器吃前缀（带参形态），同样真实可达。
    assert!(crate::tui::attachments::parse_attachment_command("/attach a.png").is_some());
}

/// `/skill`（SC-2）：真实 core command → `ShowSkills` DTO → TUI modal；
/// snapshot 锁定五条 bundled 技能（含 grill-me）的名称/来源层呈现与模
/// 态输入门控。
#[test]
fn skills_dialog_snapshot_and_modal_gate() {
    let mut harness = Harness::trusted("snap-skills", 80, 24);
    harness.type_text("/skill ");
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::Skills),
        "the /skill command opens the Skills dialog"
    );
    let view = harness.app.skills_view.as_ref().expect("skills view");
    let names: Vec<&str> = view
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "bug-diagnosis",
            "change-verification",
            "code-review",
            "docs-sync",
            "grill-me",
        ]
    );
    harness.project();
    harness.snapshot("skills-dialog");
    harness.type_text("x");
    assert!(!harness.app.input.visual_rows(60).join("").contains('x'));
    harness.key(KeyCode::Esc);
    assert!(harness.app.info_dialog.is_none(), "Esc closes the dialog");
}

/// /mcp 状态弹窗（2026-08-19）：命令打开 → 弹窗渲染挂载期的
/// `McpStatusDto`。场景先走真实命令路径（空 MCP 配置 → 0/0 概览），
/// 再注入富 DTO（两台服务器 + 一条失败含 stderr 尾部）锁定排版：
/// 快照不拉真实子进程，注入的是 Application 层同型的纯数据。同时
/// 验证 `r` 刷新复位滚动与模态门控。
#[test]
fn mcp_dialog_snapshot_and_refresh() {
    let mut harness = Harness::trusted("snap-mcp", 80, 24);
    harness.type_text("/mcp ");
    harness.key(KeyCode::Enter);
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == super::InfoDialogKind::Mcp),
        "the /mcp command opens the MCP dialog"
    );
    // 未配置任何服务器：概览行 0/0，无服务器/失败节，高度内容驱动。
    assert_eq!(
        harness.app.mcp_view.as_ref().map(|view| view.configured),
        Some(0)
    );

    // 注入富视图锁定排版（服务器行 + 折行的失败条目）。
    harness.app.mcp_view = Some(fake_mcp_view());
    harness.project();
    harness.snapshot("mcp-dialog");

    // 模态门控：字母进不了输入框（r 例外——它刷新而不是输入）。
    harness.type_text("x");
    assert!(!harness.app.input.visual_rows(60).join("").contains('x'));

    // 翻页后 `r` 刷新：滚动复位、视图被重取（回到真实的空状态）。
    for _ in 0..5 {
        harness.key(KeyCode::Down);
    }
    harness.key(KeyCode::Char('r'));
    assert!(
        harness
            .app
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.offset == 0),
        "refresh resets the scroll offset"
    );
    assert_eq!(
        harness.app.mcp_view.as_ref().map(|view| view.servers.len()),
        Some(0),
        "refresh pulls the live (empty) status back over the injected view"
    );
    harness.key(KeyCode::Esc);
    assert!(harness.app.info_dialog.is_none(), "Esc closes the dialog");
}

/// 快照专用富 MCP 视图：与 Application DTO 同型的纯数据（不拉子进程）。
fn fake_mcp_view() -> crate::McpStatusDto {
    crate::McpStatusDto {
        configured: 3,
        connected: 2,
        connecting: 0,
        failures: vec![
            "mcp `broken-server`: MCP negotiation failed: modern discover: timed out; legacy initialize: timed out | npx ERR! code E404 | last lines of stderr kept here".to_owned(),
        ],
        servers: vec![
            crate::McpServerInfoDto {
                name: "glm-web-search".to_owned(),
                server_version: "1.9.0".to_owned(),
                protocol_version: "2025-06-18".to_owned(),
                tools: 1,
                transport: "http".to_owned(),
            },
            crate::McpServerInfoDto {
                name: "glm-vision".to_owned(),
                server_version: "0.4.2".to_owned(),
                protocol_version: "2024-11-05".to_owned(),
                tools: 3,
                transport: "stdio".to_owned(),
            },
        ],
    }
}

/// `/perm` 选择器：三档列表 + 当前档标记 + 输入框右标题的模式名。
/// `/permission` 长名是同义别名（同臂断言）。确认子态见
/// `permission_confirm_full_snapshot`。
#[test]
fn permission_picker_snapshot() {
    let mut harness = Harness::trusted("snap-perm-picker", 80, 24);
    harness.type_text("/perm ");
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.permission_picker.is_some(),
        "the /perm command opens the picker"
    );
    // 模态门控：字母进不了输入框。
    harness.type_text("x");
    assert!(!harness.app.input.visual_rows(60).join("").contains('x'));
    harness.snapshot("permission-picker");
    harness.key(KeyCode::Esc);
    assert!(harness.app.permission_picker.is_none(), "Esc closes it");
    // 长名别名同样打开。
    harness.type_text("/permission ");
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.permission_picker.is_some(),
        "the long alias /permission opens the same picker"
    );
}

/// 选 Full Access 的确认子态（P4）：风险文案 + 二次 Enter。
#[test]
fn permission_confirm_full_snapshot() {
    let mut harness = Harness::trusted("snap-perm-full", 80, 24);
    harness.type_text("/perm ");
    harness.key(KeyCode::Enter);
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.permission_picker.is_some(),
        "the first Enter only arms the confirmation, not an apply"
    );
    harness.snapshot("permission-confirm-full");
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.permission_picker.is_none(),
        "the second Enter applies Full Access"
    );
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .map(|application| application.permission_mode()),
        Some(crate::PermissionMode::FullAccess)
    );
}

/// Read Only 下的工具审批已审阅完成，允许仅作用于这次工具调用。
#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_permission_dialog_read_only_reviewed() {
    let mut harness = Harness::trusted("snap-perm-read-only-reviewed", 80, 24);
    harness
        .app
        .application
        .as_ref()
        .expect("application")
        .set_permission_mode(crate::PermissionMode::ReadOnly)
        .expect("persist mode");
    let (decision_tx, _decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({
                "path": "src/lib.rs",
                "content": "fn main() {}\n"
            }),
            call_id: "call-snap-esc".into(),
        },
        decision_tx,
    }));
    // 审阅到最后一行解锁动作行（Write 预览很短，几次 Down 即到底）。
    for _ in 0..6 {
        harness.key(KeyCode::Down);
    }
    harness.snapshot("permission-dialog-read-only-reviewed");
}

#[test]
fn permission_dialog_can_only_allow_once_without_changing_the_preset() {
    let mut harness = Harness::trusted("perm-allow-once-key", 80, 24);
    harness
        .app
        .application
        .as_ref()
        .expect("application")
        .set_permission_mode(crate::PermissionMode::ReadOnly)
        .expect("persist mode");
    let (decision_tx, decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({"path": "src/lib.rs", "content": "fn main() {}\n"}),
            call_id: "call-esc-key".into(),
        },
        decision_tx,
    }));
    // 审阅到尾（reviewed_to_end 在绘制期计算，先画一帧）再验证审批按键。
    for _ in 0..6 {
        harness.key(KeyCode::Down);
    }
    harness.project();
    assert!(
        harness
            .app
            .pending_permission
            .as_ref()
            .is_some_and(|pending| pending.reviewed_to_end),
        "the review gate is open after scrolling through"
    );
    for key in [KeyCode::Char('w'), KeyCode::Char('f')] {
        harness.key(key);
        assert!(harness.app.pending_permission.is_some());
        assert!(matches!(
            decision_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }
    harness.key(KeyCode::Enter);
    assert!(harness.app.pending_permission.is_none());
    assert_eq!(
        decision_rx.try_recv().unwrap(),
        crate::PermissionDecision::Allow
    );
    assert_eq!(
        harness.app.current_permission_mode(),
        crate::PermissionMode::ReadOnly
    );
}

/// 对抗审计（2026-08-19）：权限弹框的决策键必须是裸键。raw 模式下
/// Ctrl+W / Ctrl+Y / Alt+N 以 `Char(..)` + 修饰位到达——不挡住它们，
/// Ctrl+W 就成了"切档并放行"。pre-fix（无修饰守卫）上本测试必红：
/// 对话框被 Ctrl+W 解决且档位被切换。
#[test]
fn permission_dialog_decision_keys_require_plain_modifiers() {
    let mut harness = Harness::trusted("perm-plain-keys", 80, 24);
    harness
        .app
        .application
        .as_ref()
        .expect("application")
        .set_permission_mode(crate::PermissionMode::ReadOnly)
        .expect("persist mode");
    let (decision_tx, decision_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "writes a file".into(),
            arguments: json!({"path": "src/lib.rs", "content": "fn main() {}\n"}),
            call_id: "call-plain-keys".into(),
        },
        decision_tx,
    }));
    // 审阅到尾解锁动作行。
    for _ in 0..6 {
        harness.key(KeyCode::Down);
    }
    harness.project();
    // Ctrl+W：不切档、不解决对话框、无决策。
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('w'),
        KeyModifiers::CONTROL,
    ))));
    assert!(
        harness.app.pending_permission.is_some(),
        "Ctrl+W must not escalate"
    );
    assert!(decision_rx.try_recv().is_err(), "Ctrl+W sends no decision");
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .expect("application")
            .permission_mode(),
        crate::PermissionMode::ReadOnly,
        "Ctrl+W must not switch the mode"
    );
    // Ctrl+Y（修饰版 allow）与 Alt+N（修饰版 deny）同样无效。
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
    ))));
    assert!(
        harness.app.pending_permission.is_some(),
        "Ctrl+Y must not allow"
    );
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('n'),
        KeyModifiers::ALT,
    ))));
    assert!(
        harness.app.pending_permission.is_some(),
        "Alt+N must not deny"
    );
    // 对照组：裸 'y' 确认本次调用。
    harness.key(KeyCode::Char('y'));
    assert!(
        harness.app.pending_permission.is_none(),
        "the plain key still works"
    );
    assert_eq!(
        decision_rx.recv().expect("decision"),
        crate::PermissionDecision::Allow
    );
}

/// 对抗审计（2026-08-19）：选择器的 Enter/Esc 只认裸键。CLAT 开着
/// keyboard-enhancement，Shift+Enter 独立到达——主输入里它是换行肌肉
/// 记忆，在选择器里不得套用选择（更不得进入 FA 确认）。判定探针：
/// 若 Shift+Enter 错误地进入了确认子态，随后的裸 Esc 只会退出确认、
/// 选择器仍开着；正确行为下 Esc 直接关掉选择器。
#[test]
fn permission_picker_enter_requires_a_plain_key() {
    let mut harness = Harness::trusted("perm-picker-plain", 80, 24);
    harness.type_text("/perm ");
    harness.key(KeyCode::Enter);
    assert!(harness.app.permission_picker.is_some());
    // 选中 Full Access 行（第三行）。
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Down);
    // Shift+Enter：不进确认子态、不套用。
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::SHIFT,
    ))));
    assert!(
        harness.app.permission_picker.is_some(),
        "Shift+Enter does not apply the selection"
    );
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .expect("application")
            .permission_mode(),
        crate::PermissionMode::ProjectWrite,
        "Shift+Enter changed nothing"
    );
    // 探针：若 Shift+Enter 已错误进入确认子态，Esc 只退确认、选择器
    // 仍开；正确行为下 Esc 关掉整个选择器。
    harness.key(KeyCode::Esc);
    assert!(
        harness.app.permission_picker.is_none(),
        "Shift+Enter must not have armed the Full Access confirm state"
    );
    // 重开：裸 Enter 才进入 FA 确认子态，再按一次生效（P4）。
    harness.type_text("/perm ");
    harness.key(KeyCode::Enter);
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Enter);
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.permission_picker.is_none(),
        "plain Enter twice confirms Full Access"
    );
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .expect("application")
            .permission_mode(),
        crate::PermissionMode::FullAccess
    );
}

/// 会话右标题（N1/N2）：TitleUpdated 事件到达 → 对话框 block 右上角
/// 显示标题，左上角 Conversation 保持。
#[test]
fn session_title_snapshot() {
    let mut harness = Harness::trusted("snap-session-title", 80, 24);
    harness.event(UiEvent::Application(
        crate::ApplicationEvent::TitleUpdated {
            title: "Fix the Safari login crash".to_owned(),
        },
    ));
    harness.snapshot("session-title");
    assert_eq!(
        harness.app.session_title.as_deref(),
        Some("Fix the Safari login crash"),
        "the title event updates the display state without a snapshot pull"
    );
}

/// TITLE-CUT-1（2026-10-18）：窄终端（56 列）下会话右标题按**显示宽度**
/// 省略——24 个汉字（48 列）超出 41 列标题预算时截断加省略号。旧码按
/// chars 计数（24 ≤ 41）不截断，48 列宽标题直接溢出右边框；本断言在旧码
/// 上红。纯视觉省略，标题存储值不回写。
#[test]
fn session_title_narrow_cjk_snapshot() {
    let mut harness = Harness::trusted("snap-session-title-narrow", 56, 24);
    let title = "中".repeat(24);
    harness.event(UiEvent::Application(
        crate::ApplicationEvent::TitleUpdated { title },
    ));
    harness.snapshot("session-title-narrow");
    // 判别断言（TITLE-CUT-1）：标题预算 56−14−2=40 列 → 保留 19 个汉字
    // （38 列）+ 省略号；左上角 "Conversation" 标签必须完好。旧码按 chars
    // 计数（24 ≤ 40）不截断，48 列宽标题直接把左标签整个覆盖（投影中找
    // 不到该行）；省略号也从不出现。投影文本对宽字形带标记空格，不做等
    // 宽断言。
    let projection = harness.draw_projection();
    let border = projection
        .lines()
        .find(|line| line.contains('中') && line.contains('…'))
        .unwrap_or_else(|| {
            panic!(
                "the CJK title overflowed the composer border without an ellipsis; \
             truncation must be display-width aware\n{projection}"
            )
        });
    assert!(
        border.contains('…'),
        "a 48-column CJK title in a 56-column terminal must be visually ellipsized"
    );
    assert!((1..24).contains(&border.matches('中').count()));
    assert_eq!(
        harness.app.session_title.as_deref(),
        Some("中".repeat(24).as_str()),
        "visual ellipsis must not rewrite the stored title"
    );
    harness.snapshot("session-title-narrow");
}

/// /rename 弹框（渲染快照）：预填当前标题 + 真实光标 + 页脚键位。
/// 门槛与提交行为在 tui.rs 内联测试覆盖；这里直接置入弹框状态锁定
/// 排版（与 fake_mcp_view 同款手法）。
#[test]
fn rename_dialog_snapshot() {
    let mut harness = Harness::trusted("snap-rename", 80, 24);
    harness.app.session_title = Some("Fix the Safari login crash".to_owned());
    harness.app.rename_dialog = Some(super::RenameDialog::new("Fix the Safari login crash"));
    harness.project();
    // 模态门控：字母进不了主输入框（进了弹框的编辑器）。
    harness.type_text("X");
    assert!(!harness.app.input.visual_rows(60).join("").contains('X'));
    assert!(
        harness
            .app
            .rename_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.buffer.text().ends_with('X')),
        "typing edits the rename buffer"
    );
    harness.snapshot("rename-dialog");
}

/// /rename 门槛拒绝（N4）：模型尚未命名（无显式标题事件）时 flash 提示，
/// 不开弹框。
#[test]
fn rename_not_named_snapshot() {
    let mut harness = Harness::trusted("snap-rename-gate", 80, 24);
    harness.type_text("/rename ");
    harness.key(KeyCode::Enter);
    assert!(
        harness.app.rename_dialog.is_none(),
        "the gate refuses to open the dialog before the model names the session"
    );
    harness.snapshot("rename-not-named");
}

#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_ask_dialog_custom_snapshot() {
    // 自定义输入模式：`c` 进入、键入 canary、下划线标示输入位。
    // 刷新 2026-08-19：底层空会话改画 LOGO 欢迎页。
    // 刷新 2026-08-19：全屏 DIM 压暗层（同 ask-dialog-options）。
    // 刷新 2026-08-19：弹窗 Clear 垫边（同 permission-dialog）。
    // 刷新 2026-08-19：弹窗规范统一（黄边框 + 四边垫边）。
    let mut harness = Harness::trusted("snap-ask-custom", 80, 24);
    let (answer_tx, _answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::NONE,
    ))));
    for ch in "canary".chars() {
        harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
        ))));
    }
    harness.snapshot("ask-dialog-custom");
}

#[test]
fn ask_dialog_answers_selection_custom_and_decline() {
    // S9 端到端：Enter 回传所选标签；c+输入+Enter 回传自定义；Esc 回传
    // 拒绝；对话框独占期间按键不落进主输入框。
    let mut harness = Harness::trusted("ask-dialog-flow", 80, 24);

    let (answer_tx, answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    // 对话框打开时输入的字符不得进入主输入框。
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
    ))));
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    ))));
    assert!(matches!(answer_rx.recv(), Ok(crate::AskAnswer::Selected(label)) if label == "stable"));
    assert!(harness.app.pending_ask_user.is_none());
    assert_eq!(harness.app.input.take(), "");

    let (answer_tx, answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::NONE,
    ))));
    for ch in "ship friday".chars() {
        harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::NONE,
        ))));
    }
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    ))));
    assert!(
        matches!(answer_rx.recv(), Ok(crate::AskAnswer::Custom(text)) if text == "ship friday")
    );

    let (answer_tx, answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Esc,
        KeyModifiers::NONE,
    ))));
    assert!(matches!(answer_rx.recv(), Ok(crate::AskAnswer::Declined)));
    assert!(harness.app.pending_ask_user.is_none());
}

#[test]
fn ctrl_c_copies_a_selection_instead_of_quitting() {
    let mut harness = Harness::trusted("ctrl-c-copy", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("select me: the quick brown fox".into());
    harness.app.conversation = conversation;
    // 先绘一帧记录会话区矩形，再拖选。
    harness.project();
    let area = harness.app.conversation_area;
    harness.drag_select(area.x + 2, area.y + 1, area.x + 14, area.y + 1);
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    ))));
    assert!(
        !harness.app.should_quit,
        "Ctrl+C with a live selection must copy, not quit"
    );
    assert!(
        harness.app.status.contains("copied"),
        "status should confirm the copy: {}",
        harness.app.status
    );
    // 无选区时 Ctrl+C 仍是退出。
    harness.app.selection = None;
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    ))));
    assert!(harness.app.should_quit, "Ctrl+C without a selection quits");
}

#[test]
fn finishing_a_drag_copies_the_selection_immediately() {
    // 选中即复制（2026-08-19 按用户决策恢复）：拖选松开即写剪贴板并
    // 闪现 copied 提示；高亮保留，Ctrl+C 仍是显式重试路径。
    let mut harness = Harness::trusted("drag-copy", 80, 24);
    let mut conversation = ConversationModel::new();
    conversation.push_user("select me: the quick brown fox".into());
    harness.app.conversation = conversation;
    harness.project();
    let area = harness.app.conversation_area;
    harness.drag_select(area.x + 2, area.y + 1, area.x + 14, area.y + 1);
    assert!(
        harness.app.status.contains("copied"),
        "drag completion must copy immediately: {}",
        harness.app.status
    );
    assert!(
        harness.app.selection.is_some(),
        "the highlight stays for the Ctrl+C retry path"
    );
}

/// MM-3 结构化附件 rail：绝对路径粘贴生成稳定 Image #N，标记不含
/// 文件名和尺寸，路径本身不进文本；Esc 连同输入一起清空。
#[test]
fn attachment_chip_snapshot() {
    let mut harness = Harness::trusted("snap-attach", 80, 24);
    let image = harness.project_root.join("probe-shot.png");
    std::fs::write(&image, test_png(32, 24)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));
    assert_eq!(
        harness.app.attachments.len(),
        1,
        "the pasted path became an attachment"
    );
    assert!(
        harness.app.input.visual_rows(60).join("").is_empty(),
        "the path itself never lands in the text buffer"
    );
    harness.type_text("what is in this picture");
    harness.snapshot("attachment-chip");
    // Esc 清空输入连同附件。
    harness.key(KeyCode::Esc);
    assert!(
        harness.app.attachments.is_empty(),
        "Esc drops the attachment"
    );
}

/// MM-3 keyboard-only multi-select/reorder/remove path. Quoted project-relative
/// paths are parsed literally; stable ids survive reordering.
#[test]
fn attachment_multi_reorder_remove_snapshot_and_behavior() {
    let mut harness = Harness::trusted("snap-attach-multi", 100, 28);
    std::fs::write(
        harness.project_root.join("first shot.png"),
        test_png(64, 32),
    )
    .unwrap();
    std::fs::write(harness.project_root.join("second.png"), test_png(16, 48)).unwrap();

    harness.type_text("/attach \"first shot.png\" second.png");
    harness.key(KeyCode::Enter);
    assert_eq!(harness.app.attachments.len(), 2);
    harness.type_text("/image move 2 1");
    harness.key(KeyCode::Enter);
    let rows = harness.app.attachments.rows().collect::<Vec<_>>();
    assert_eq!(
        rows,
        vec!["[Image #2]".to_string(), "[Image #1]".to_string()]
    );
    harness.type_text("describe both");
    harness.snapshot("attachment-multi");

    // Remove by stable id, not current visual position.
    harness.app.input.clear();
    harness.type_text("/image remove #1");
    harness.key(KeyCode::Enter);
    let rows = harness.app.attachments.rows().collect::<Vec<_>>();
    assert_eq!(rows, vec!["[Image #2]".to_string()]);

    // The default test route is text-only/unconfigured. A send attempt keeps
    // both text and the remaining structured image draft.
    harness.type_text("please inspect");
    harness.key(KeyCode::Enter);
    assert!(harness.app.input.text().contains("please inspect"));
    assert_eq!(harness.app.attachments.len(), 1);
    assert!(harness.app.status.contains("cannot send images"));
}

/// The pending steering zone must make an image-bearing follow-up visible
/// without exposing its source path. Core/application tests separately lock
/// Reserved→Committed admission and provider delivery; this snapshot owns the
/// TUI presentation boundary.
#[test]
fn attachment_steering_pending_snapshot_is_path_free() {
    let mut harness = Harness::trusted("snap-attach-steering", 90, 25);
    // 用户消息时间是墙上时钟。这张快照只锁转向区的图片标记，不记录时刻。
    let (_, expanded) = harness.app.conversation.reading_preferences();
    harness
        .app
        .conversation
        .set_reading_preferences((false, expanded));
    harness
        .app
        .conversation
        .push_user("first request is still running".into());
    harness
        .app
        .conversation
        .push_pending_steering("inspect the new screenshots\n[2 image(s)]".into());
    harness.app.running = true;
    let projection = harness.draw_projection();
    check_or_refresh("attachment-steering", &projection);
    assert!(projection.contains("[2 image(s)]"));
    assert!(!projection.contains("/tmp/"));
}

/// An asynchronous pre-commit startup failure must leave both the text and
/// ordered structured image draft visible for a lossless retry.
#[test]
fn attachment_start_failure_restores_the_complete_draft_snapshot() {
    let mut harness = Harness::trusted("snap-attach-failure", 90, 25);
    let image = harness.project_root.join("retry.png");
    std::fs::write(&image, test_png(20, 10)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));

    let application = harness.app.application.as_mut().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().unwrap();
    harness.app.config = config;
    harness.app.credentials = credentials;
    application.fail_next_run_spawn_for_test();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.type_text("retry this exact draft");
    harness.key(KeyCode::Enter);
    assert!(harness.app.run_start_pending);
    assert!(harness.app.application.is_none());
    let finished = events
        .recv_timeout(ADMISSION_WAIT)
        .expect("background admission failure");
    harness.event(finished);
    assert_eq!(harness.app.input.text(), "retry this exact draft");
    assert_eq!(harness.app.attachments.len(), 1);
    assert!(harness.app.status.contains("failed to start run"));
    harness.snapshot("attachment-failure-restore");
}

#[test]
fn failed_initial_admission_keeps_core_staged_clipboard_source_retryable() {
    let mut harness = Harness::trusted("clipboard-start-failure", 90, 25);
    let image = harness
        .app
        .application
        .as_ref()
        .expect("application")
        .draft_image_store()
        .unwrap()
        .stage_png(&test_png(20, 10))
        .expect("core-staged retry image");
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));

    let application = harness.app.application.as_mut().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().unwrap();
    harness.app.config = config;
    harness.app.credentials = credentials;
    application.fail_next_run_spawn_for_test();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.type_text("retry this staged clipboard image");
    harness.key(KeyCode::Enter);
    let finished = events
        .recv_timeout(ADMISSION_WAIT)
        .expect("background admission failure");
    harness.event(finished);

    assert_eq!(harness.app.attachments.len(), 1);
    assert!(
        image.exists(),
        "failed admission keeps the core-staged raw image retryable"
    );
}

#[test]
fn session_share_standalone_picker_sends_only_the_selected_conversation() {
    let mut harness = Harness::trusted("share-session-standalone", 90, 25);
    let application = harness.app.application.as_ref().unwrap();
    crate::test_support::configure_test_model(application);
    (harness.app.config, harness.app.credentials) = application.model_state().unwrap();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    let wait_for_run = |harness: &mut Harness| {
        let deadline = std::time::Instant::now() + ADMISSION_WAIT;
        let mut submitted = None;
        while harness.app.run_start_pending || harness.app.running {
            let event = events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("run should settle");
            if let UiEvent::Worker(WorkerMessage::Event(RunEvent::RunStarted { message, .. })) =
                &event
            {
                submitted = Some(message.plain_text());
            }
            harness.event(event);
        }
        submitted.expect("run should start")
    };
    harness.type_text("original source body");
    harness.key(KeyCode::Enter);
    assert_eq!(wait_for_run(&mut harness), "original source body");
    let source = harness.app.session_id.clone().unwrap();

    harness.type_text("/new");
    harness.key(KeyCode::Enter);
    assert!(harness.app.session_id.is_none());
    harness.type_text("/share-session 1");
    harness.key(KeyCode::Enter);
    assert!(harness.app.session_picker.is_some());
    harness.key(KeyCode::Enter);
    assert_eq!(
        harness.app.session_share_submission().1[0]
            .reference
            .session,
        source.as_str()
    );
    assert!(harness.app.input.text().is_empty());
    harness.key(KeyCode::Enter);
    let submitted = wait_for_run(&mut harness);
    assert!(submitted.contains("> user:\n> original source body\n"));
    assert_ne!(harness.app.session_id.as_ref(), Some(&source));
    assert!(harness.app.session_share_submission().1.is_empty());
}

/// SL-U2（INV-SL3）：picker 归档**当前**会话（两次 A 后的 Organize 动作）
/// → 回到无会话态（session_id 清空、转录空，与 /new 一致，picker 仍在
/// 但不再把原会话当 current）；归档**非当前**会话选择与转录不变。
#[test]
fn archiving_the_current_session_from_the_picker_resets_to_no_session() {
    let mut harness = Harness::trusted("sl1-archive-current", 90, 25);
    let application = harness.app.application.as_ref().unwrap();
    crate::test_support::configure_test_model(application);
    (harness.app.config, harness.app.credentials) = application.model_state().unwrap();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    let wait_for_run = |harness: &mut Harness| {
        let deadline = std::time::Instant::now() + ADMISSION_WAIT;
        while harness.app.run_start_pending || harness.app.running {
            let event = events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("run should settle");
            harness.event(event);
        }
    };
    harness.type_text("first conversation");
    harness.key(KeyCode::Enter);
    wait_for_run(&mut harness);
    let first = harness.app.session_id.clone().unwrap();
    harness.type_text("/new");
    harness.key(KeyCode::Enter);
    harness.type_text("second conversation");
    harness.key(KeyCode::Enter);
    wait_for_run(&mut harness);
    let second = harness.app.session_id.clone().unwrap();
    assert_ne!(first, second);

    // 归档非当前会话（first）：选择与转录不变。
    harness.type_text("/resume");
    harness.key(KeyCode::Enter);
    assert!(harness.app.session_picker.is_some());
    harness
        .app
        .apply_resume_action(crate::tui::session_picker::ResumeAction::Organize {
            id: first.clone(),
            pinned: None,
            archived: Some(true),
        });
    assert_eq!(harness.app.session_id.as_ref(), Some(&second));
    assert!(!harness.app.conversation.is_empty());

    // 归档当前会话（second）：跳转无会话态——session_id 清空、转录空，
    // 与 /new 一致；picker 保留但不再把该会话当 current。
    harness
        .app
        .apply_resume_action(crate::tui::session_picker::ResumeAction::Organize {
            id: second.clone(),
            pinned: None,
            archived: Some(true),
        });
    assert!(harness.app.session_id.is_none());
    assert!(harness.app.conversation.is_empty());
    // picker 不再把原会话当 current：活跃视图（两条均已归档）为空。
    let picker = harness.app.session_picker.as_ref().unwrap();
    assert_eq!(picker.row_count(), 0);
    // 核心侧确认：两条会话都已归档，first/second 仍在列表。
    let rows = harness
        .app
        .application
        .as_ref()
        .unwrap()
        .list_sessions()
        .unwrap();
    for id in [&first, &second] {
        let row = rows
            .iter()
            .find(|row| &row.id == id)
            .unwrap_or_else(|| panic!("{} must remain listed", id.as_str()));
        assert!(row.archived, "{} must be archived", id.as_str());
    }
}

/// SL-U3 浏览态删除（2026-11-19 负责人驳回"打开中拒绝"设计）：
/// 归档列表两次 D 删除**当前打开（浏览中）**的归档会话——成功、视图
/// 回无会话态（与 /new 一致）、列表无残留，不出现"先新建会话"拒绝。
#[test]
fn deleting_the_open_archived_session_from_the_picker_resets_to_no_session() {
    let mut harness = Harness::trusted("sl1-delete-current", 90, 25);
    let application = harness.app.application.as_ref().unwrap();
    crate::test_support::configure_test_model(application);
    (harness.app.config, harness.app.credentials) = application.model_state().unwrap();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    let deadline = std::time::Instant::now() + ADMISSION_WAIT;
    harness.type_text("doomed conversation");
    harness.key(KeyCode::Enter);
    while harness.app.run_start_pending || harness.app.running {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("run should settle");
        harness.event(event);
    }
    let doomed = harness.app.session_id.clone().unwrap();
    // 归档但保持当前选择（浏览态，即负责人测到的场景）。
    harness
        .app
        .application
        .as_mut()
        .unwrap()
        .set_session_organization(doomed.as_str(), None, Some(true), true)
        .unwrap();
    assert_eq!(harness.app.session_id.as_ref(), Some(&doomed));
    // /resume → F2 归档列表 → 两次 D 删除当前会话。
    harness.type_text("/resume");
    harness.key(KeyCode::Enter);
    assert!(harness.app.session_picker.is_some());
    harness.key(KeyCode::F(2));
    harness.key(KeyCode::Char('d'));
    assert!(harness.app.session_picker.as_ref().unwrap().row_count() >= 1);
    harness.key(KeyCode::Char('d'));
    assert!(
        harness.app.session_id.is_none(),
        "deleting the open archived conversation must jump to a fresh one, not error"
    );
    assert!(harness.app.conversation.is_empty());
    assert!(
        harness
            .app
            .application
            .as_ref()
            .unwrap()
            .list_sessions()
            .unwrap()
            .iter()
            .all(|row| row.id != doomed),
        "deleted conversation must be gone from the list"
    );
}

#[test]
fn attachment_admission_handoff_restores_app_before_first_run_event() {
    let mut harness = Harness::trusted("attach-admission-handoff", 90, 25);
    let image = harness
        .app
        .application
        .as_ref()
        .expect("application")
        .draft_image_store()
        .unwrap()
        .stage_png(&test_png(40, 30))
        .expect("core-staged handoff image");
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));

    let application = harness.app.application.as_ref().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().unwrap();
    harness.app.config = config;
    harness.app.credentials = credentials;
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.type_text("inspect without blocking input");
    harness.key(KeyCode::Enter);
    assert!(harness.app.run_start_pending);
    assert!(harness.app.application.is_none());
    // Terminal edits are gated while the worker owns the application.
    harness.key(KeyCode::Char('x'));
    assert!(harness.app.input.text().is_empty());
    assert_eq!(harness.app.attachments.len(), 1);
    assert!(
        image.exists(),
        "pre-commit handoff cannot reclaim the retry source"
    );

    let prepared = events
        .recv_timeout(ADMISSION_WAIT)
        .expect("background admission success");
    assert!(matches!(
        prepared,
        UiEvent::Worker(WorkerMessage::RunStartFinished(_))
    ));
    harness.event(prepared);
    assert!(harness.app.application.is_some());
    assert!(!harness.app.run_start_pending);
    assert!(harness.app.running);
    assert!(harness.app.attachments.is_empty());
    assert!(
        !image.exists(),
        "successful durable admission reclaims the core-staged raw source"
    );
    harness
        .app
        .run_handle
        .as_ref()
        .expect("run handle")
        .cancel();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while harness.app.running && std::time::Instant::now() < deadline {
        match events.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("run event channel disconnected after handoff")
            }
        }
    }
    assert!(
        !harness.app.running,
        "test run must finish after gate opens"
    );
}

/// Image-bearing steering must not decode/normalize on the terminal thread.
/// While that admission worker owns the facade, the already-running model
/// keeps its event stream and no second input can observe the handoff. Once
/// restored, the ordinary DSH-style pending queue still reaches the next
/// model boundary with the original image draft committed exactly once.
#[test]
fn attachment_steering_admission_handoff_keeps_active_run_live() {
    let mut harness = Harness::trusted("attach-steering-admission", 90, 25);
    // This test needs a deliberately blocked first model call so `steer()`
    // is guaranteed to target an active run rather than exercise the
    // NotRunning fallback. Replace the harness's default deterministic
    // provider while preserving its trusted storage/project pair.
    harness
        .app
        .application
        .take()
        .expect("default application")
        .close()
        .expect("close default application");
    let gate = Arc::new(crate::test_support::SteerGate::default());
    let application = BootstrapApplication::open(
        Project::new(&harness.project_root),
        harness.storage_root.clone(),
    )
    .expect("reopen trusted bootstrap")
    .into_trusted_with_provider(Arc::new(TestProviderPlugin {
        behavior: TestBehavior::Steer(Arc::clone(&gate)),
    }))
    .expect("mount steering provider");
    crate::test_support::configure_test_model(&application);
    let (config, credentials) = application.model_state().expect("model state");
    harness.app.config = config;
    harness.app.credentials = credentials;
    harness.app.application = Some(application);

    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    harness.type_text("start work");
    harness.key(KeyCode::Enter);
    drive_to_steering_gate(&mut harness, &events, &gate);
    assert!(harness.app.running);

    let image = harness.project_root.join("steering-handoff.png");
    std::fs::write(&image, test_png(40, 30)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));
    harness.type_text("also run the tests");
    harness.key_with_modifiers(KeyCode::Enter, KeyModifiers::CONTROL);
    assert!(harness.app.run_start_pending);
    assert!(harness.app.application.is_none());
    // The existing run stays active, but the temporary owner handoff gates
    // all interactive mutation until admission returns.
    assert!(harness.app.running);
    harness.key(KeyCode::Char('x'));
    assert!(harness.app.input.text().is_empty());

    let admitted = loop {
        let event = events
            .recv_timeout(ADMISSION_WAIT)
            .expect("steering admission result");
        if matches!(
            event,
            UiEvent::Worker(WorkerMessage::SteeringAdmissionFinished(_))
        ) {
            break event;
        }
        harness.event(event);
    };
    harness.event(admitted);
    assert!(harness.app.application.is_some());
    assert!(!harness.app.run_start_pending);
    assert!(harness.app.running);
    assert!(harness.app.attachments.is_empty());
    assert_eq!(harness.app.conversation.pending_steering_count(), 1);

    gate.release();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while harness.app.running && std::time::Instant::now() < deadline {
        match events.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("run event channel disconnected after steering handoff")
            }
        }
    }
    assert!(!harness.app.running, "steered test run must finish");
    assert!(gate.saw_steering.load(std::sync::atomic::Ordering::Acquire));
}

/// INV-MM-I11/TUI: accepting a steering draft is not ownership transfer to
/// durable history. If cancellation seals the run before `SteeringApplied`,
/// the exact text and ordered source images return to the composer. This test
/// is red on the old `discard_pending_steering()`-only finish path.
#[test]
fn cancelled_unclaimed_image_steering_restores_the_exact_retry_draft() {
    let mut harness = Harness::trusted("attach-steering-cancel-retry", 90, 25);
    harness
        .app
        .application
        .take()
        .expect("default application")
        .close()
        .expect("close default application");
    let gate = Arc::new(crate::test_support::SteerGate::default());
    let application = BootstrapApplication::open(
        Project::new(&harness.project_root),
        harness.storage_root.clone(),
    )
    .expect("reopen trusted bootstrap")
    .into_trusted_with_provider(Arc::new(TestProviderPlugin {
        behavior: TestBehavior::Steer(Arc::clone(&gate)),
    }))
    .expect("mount steering provider");
    crate::test_support::configure_test_model(&application);
    let (config, credentials) = application.model_state().expect("model state");
    harness.app.config = config;
    harness.app.credentials = credentials;
    harness.app.application = Some(application);

    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    harness.type_text("start cancellable work");
    harness.key(KeyCode::Enter);
    drive_to_steering_gate(&mut harness, &events, &gate);

    let first = harness.project_root.join("cancel-retry-first.png");
    let second = harness.project_root.join("cancel-retry-second.png");
    std::fs::write(&first, test_png(40, 30)).unwrap();
    std::fs::write(&second, test_png(30, 40)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(first.display().to_string())));
    // Add the second file through the same validated composer surface.
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [second.clone()])
        .unwrap();
    harness.type_text("retry these images after cancellation");
    harness.key_with_modifiers(KeyCode::Enter, KeyModifiers::CONTROL);

    let admitted = loop {
        let event = events
            .recv_timeout(ADMISSION_WAIT)
            .expect("steering admission result");
        if matches!(
            event,
            UiEvent::Worker(WorkerMessage::SteeringAdmissionFinished(_))
        ) {
            break event;
        }
        harness.event(event);
    };
    harness.event(admitted);
    assert_eq!(harness.app.pending_native_steering.len(), 1);
    assert!(harness.app.attachments.is_empty());

    harness
        .app
        .run_handle
        .as_ref()
        .expect("active run")
        .cancel();
    gate.release();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while harness.app.running && std::time::Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("run event channel disconnected before cancellation settled")
            }
        }
    }

    assert!(!harness.app.running, "cancelled run must settle");
    assert_eq!(
        harness.app.input.text(),
        "retry these images after cancellation"
    );
    assert_eq!(
        harness.app.attachments.paths(),
        vec![
            first.canonicalize().unwrap(),
            second.canonicalize().unwrap()
        ]
    );
    assert!(harness.app.pending_native_steering.is_empty());
    assert!(harness.app.recovered_native_steering.is_empty());
    assert!(harness.app.status.contains("restored"));
    assert_eq!(harness.app.conversation.pending_steering_count(), 0);
    assert!(!gate.saw_steering.load(std::sync::atomic::Ordering::Acquire));
}

/// The run worker and the admission worker are distinct UI-event producers.
/// A very fast claim may therefore arrive before the frontend receives the
/// `Queued` acknowledgement. Pairing that early claim must not leave a stale
/// draft that is resurrected when the run later finishes.
#[test]
fn steering_claim_racing_ahead_of_admission_ack_consumes_the_local_draft() {
    let mut harness = Harness::trusted("attach-steering-early-claim", 80, 24);
    harness.app.run_start_pending = true;
    harness.app.steering_admission_pending = true;
    harness.run_event(RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("claimed before ack"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    assert_eq!(harness.app.native_steering_claim_credits.len(), 1);
    assert_eq!(
        harness.app.native_steering_claim_credits.front(),
        Some(&"claimed before ack".to_owned())
    );

    harness.app.remember_native_steering(
        "claimed before ack".into(),
        vec![harness.project_root.join("already-claimed.png")],
    );
    harness.app.run_start_pending = false;
    harness.app.steering_admission_pending = false;
    assert!(harness.app.native_steering_claim_credits.is_empty());
    assert!(harness.app.pending_native_steering.is_empty());

    harness
        .app
        .remember_native_steering("current run draft".into(), Vec::new());
    harness.app.run_start_pending = true;
    harness.app.steering_admission_pending = false;
    harness.run_event(RunEvent::SteeringApplied {
        message: crate::message::MessageContent::text("stale previous run claim"),
        client_message_id: None,
        request_digest: None,
        receipt: None,
    });
    assert_eq!(harness.app.pending_native_steering.len(), 1);
    assert_eq!(
        harness.app.pending_native_steering.front().unwrap().prompt,
        "current run draft"
    );
    assert!(harness.app.native_steering_claim_credits.is_empty());
}

/// MM-5 paid TUI product gate: crossterm paste/input handlers → TUI async
/// admission handoff → real Application/provider → rendered transcript. The
/// credential remains process-local through `LiveGlmProviderPlugin`.
#[test]
#[ignore = "paid GLM TUI attachment/history check; set CLAT_GLM_CODING_PLAN_KEY explicitly"]
fn live_glm_tui_multi_image_and_image_only_history() {
    if std::env::var_os("CLAT_GLM_CODING_PLAN_KEY").is_none() {
        eprintln!("live GLM TUI image gate not armed; skipping");
        return;
    }
    let mut harness = Harness::trusted("mm5-live-tui-images", 100, 30);
    harness
        .app
        .application
        .take()
        .expect("default application")
        .close()
        .expect("close default application");
    let application = BootstrapApplication::open(
        Project::new(&harness.project_root),
        harness.storage_root.clone(),
    )
    .expect("reopen trusted bootstrap")
    .into_trusted_with_provider(Arc::new(LiveGlmProviderPlugin))
    .expect("mount live GLM provider");
    let config = crate::ModelConfig {
        preset: Some("glm-5.3-flash".into()),
        overrides: crate::model::ModelOverrides {
            // This campaign accumulates several thinking/tool/image turns.
            // Pin a real override version and leave enough room for reasoning
            // before the exact-answer sentinel; 512 can end at `length` with
            // an empty visible answer even though the request is valid.
            output_limit: crate::Override::Set(4_096),
            ..crate::model::ModelOverrides::default()
        },
        overrides_version: Some(1),
        ..crate::ModelConfig::default()
    };
    application
        .save_model_state(
            &config,
            &crate::ProviderCredentials::for_protocol(config.protocol),
        )
        .expect("save GLM preset without persisted key");
    let (config, credentials) = application.model_state().expect("effective model state");
    harness.app.config = config;
    harness.app.credentials = credentials;
    harness.app.application = Some(application);
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    let green = harness.project_root.join("tui-live-green.png");
    let yellow = harness.project_root.join("tui-live-yellow.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        128,
        128,
        image::Rgb([0, 200, 0]),
    ))
    .save_with_format(&green, image::ImageFormat::Png)
    .unwrap();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        128,
        128,
        image::Rgb([250, 220, 0]),
    ))
    .save_with_format(&yellow, image::ImageFormat::Png)
    .unwrap();

    let wait_until_idle = |harness: &mut Harness| {
        let deadline = std::time::Instant::now() + Duration::from_secs(180);
        let mut steering_applied = 0usize;
        while (harness.app.run_start_pending || harness.app.running)
            && std::time::Instant::now() < deadline
        {
            match events.recv_timeout(Duration::from_millis(500)) {
                Ok(event) => {
                    if matches!(
                        &event,
                        UiEvent::Worker(WorkerMessage::Event(RunEvent::SteeringApplied { .. }))
                    ) {
                        steering_applied += 1;
                    }
                    harness.event(event);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("live TUI event channel disconnected")
                }
            }
        }
        assert!(
            !harness.app.run_start_pending && !harness.app.running,
            "live TUI run must settle within the campaign deadline"
        );
        steering_applied
    };

    harness.event(UiEvent::Terminal(Event::Paste(green.display().to_string())));
    harness
        .app
        .attachments
        .add_paths(&harness.project_root, [yellow.clone()])
        .unwrap();
    harness
        .type_text("Two solid-color images are attached in order. Reply exactly 1=green;2=yellow.");
    harness.key(KeyCode::Enter);
    let _ = wait_until_idle(&mut harness);
    let projection = harness.draw_projection().to_ascii_lowercase();
    assert!(projection.contains("1=green"), "projection: {projection}");
    assert!(projection.contains("2=yellow"), "projection: {projection}");

    harness.event(UiEvent::Terminal(Event::Paste(green.display().to_string())));
    harness.key(KeyCode::Enter);
    let _ = wait_until_idle(&mut harness);
    harness.type_text(
        "What solid color filled my immediately previous image-only message? Reply exactly HISTORY_OK_GREEN.",
    );
    harness.key(KeyCode::Enter);
    let _ = wait_until_idle(&mut harness);
    let projection = harness.draw_projection().to_ascii_uppercase();
    assert!(
        projection.contains("HISTORY_OK_GREEN"),
        "image-only history must survive the TUI pipeline: {projection}"
    );

    harness.type_text(
        "Call view_image exactly once with project_relative_path tui-live-green.png. A queued steering image will arrive before the next model step. After observing both, reply exactly TUI_STEER_OK_GREEN_YELLOW.",
    );
    harness.key(KeyCode::Enter);
    assert!(harness.app.running);
    harness.event(UiEvent::Terminal(Event::Paste(
        yellow.display().to_string(),
    )));
    harness.type_text(
        "The queued steering image is yellow. Incorporate it with the green view_image result and reply exactly TUI_STEER_OK_GREEN_YELLOW.",
    );
    harness.key(KeyCode::Enter);
    let steering_applied = wait_until_idle(&mut harness);
    assert_eq!(
        steering_applied, 1,
        "steering must cross the durable claim point"
    );
    let projection = harness.draw_projection().to_ascii_uppercase();
    assert!(
        projection.contains("TUI_STEER_OK_GREEN_YELLOW"),
        "live TUI steering/tool loop must complete: {projection}"
    );

    harness.type_text(
        "Call view_image with project_relative_path tui-live-green.png, then produce a long analysis. Do not finish before using the tool.",
    );
    harness.key(KeyCode::Enter);
    assert!(harness.app.running);
    harness.event(UiEvent::Terminal(Event::Paste(green.display().to_string())));
    harness.type_text(
        "If cancellation returns this green image draft, retry it and reply exactly TUI_CANCEL_RETRY_GREEN.",
    );
    harness.key(KeyCode::Enter);
    let admission_deadline = std::time::Instant::now() + Duration::from_secs(10);
    while harness.app.run_start_pending && std::time::Instant::now() < admission_deadline {
        match events.recv_timeout(Duration::from_millis(250)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("live TUI event channel disconnected during steering admission")
            }
        }
    }
    assert!(
        !harness.app.run_start_pending,
        "steering admission must settle"
    );
    assert_eq!(
        harness.app.pending_native_steering.len(),
        1,
        "the draft must still be unclaimed at the cancellation point"
    );
    harness
        .app
        .run_handle
        .as_ref()
        .expect("live cancellable run")
        .cancel();
    let _ = wait_until_idle(&mut harness);
    assert_eq!(
        harness.app.input.text(),
        "If cancellation returns this green image draft, retry it and reply exactly TUI_CANCEL_RETRY_GREEN."
    );
    assert_eq!(harness.app.attachments.len(), 1);
    assert!(harness.app.status.contains("restored"));

    harness.key(KeyCode::Enter);
    let _ = wait_until_idle(&mut harness);
    let assistant = harness
        .app
        .conversation
        .last_assistant_text()
        .unwrap_or_default()
        .to_ascii_uppercase();
    assert!(
        assistant.contains("TUI_CANCEL_RETRY_GREEN"),
        "retried image draft must complete through the real model: {assistant}"
    );
}

/// MM-5 manual physical-terminal gate. Unlike the TestBackend campaigns, this
/// enters the real ratatui/crossterm lifecycle, reads keys from the process
/// PTY, enables raw/bracketed-paste/mouse modes, and restores the terminal on
/// exit. Run with `--ignored --exact --nocapture` in a real terminal, type
/// `/attach physical.png`, visually confirm the `[Image #1]` rail, then press
/// Ctrl+C. It deliberately uses a generated non-sensitive fixture and an
/// isolated storage root; it neither reads the OS clipboard nor persists a
/// provider credential.
#[test]
#[ignore = "manual physical PTY TUI attachment composer gate"]
fn physical_pty_tui_attachment_composer_smoke() {
    use std::io::IsTerminal as _;

    if std::env::var_os("CLAT_PHYSICAL_PTY").as_deref() != Some(std::ffi::OsStr::new("1")) {
        eprintln!("physical PTY gate not armed; set CLAT_PHYSICAL_PTY=1");
        return;
    }
    assert!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "run this ignored gate from a real terminal/PTY with --nocapture"
    );
    let (storage_root, project_root) = roots("mm5-physical-pty");
    std::fs::create_dir_all(&project_root).expect("project dir");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        96,
        64,
        image::Rgb([20, 180, 80]),
    ))
    .save_with_format(project_root.join("physical.png"), image::ImageFormat::Png)
    .expect("physical PTY fixture");

    let project = Project::new(&project_root);
    BootstrapApplication::open(project.clone(), storage_root.clone())
        .expect("bootstrap")
        .authorize_and_mount_with_provider(std::sync::Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .expect("authorize isolated project")
        .close()
        .expect("close authorizer");
    let mut app = App::open(project, Some(storage_root.clone())).expect("open physical PTY app");
    app.test_freeze_tick = false;

    eprintln!("MM5_PHYSICAL_PTY: type /attach physical.png, verify [Image #1], then Ctrl+C");
    let result = super::run_frontend(app);
    crate::test_support::cleanup_tree(storage_root.parent().expect("isolated base"));
    result.expect("physical PTY frontend lifecycle");
}

/// Paid TUI compaction leg kept separate from the larger image campaign so a
/// transient visual-model miss does not hide whether the `/compact` command,
/// application notice lane, durable replay, and cold-remount continuation work.
/// Seed turns use the deterministic provider; only summary + post-reopen run
/// consume the process-local live credential.
#[test]
#[ignore = "paid GLM TUI compaction/cold-reopen check; set CLAT_GLM_CODING_PLAN_KEY explicitly"]
fn live_glm_tui_manual_compaction_cold_reopen_and_continue() {
    if std::env::var_os("CLAT_GLM_CODING_PLAN_KEY").is_none() {
        eprintln!("live GLM TUI compaction gate not armed; skipping");
        return;
    }
    let mut harness = Harness::trusted("mm5-live-tui-compact", 100, 30);
    let application = harness.app.application.as_ref().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().expect("test model state");
    harness.app.config = config;
    harness.app.credentials = credentials;
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    harness.app.wire_application_events();

    let wait_until_idle = |harness: &mut Harness| {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while (harness.app.run_start_pending || harness.app.running)
            && std::time::Instant::now() < deadline
        {
            match events.recv_timeout(Duration::from_millis(250)) {
                Ok(event) => harness.event(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("TUI event channel disconnected")
                }
            }
        }
        assert!(!harness.app.run_start_pending && !harness.app.running);
    };

    for turn in 0..5 {
        harness.type_text(&format!("deterministic history seed {turn}"));
        harness.key(KeyCode::Enter);
        wait_until_idle(&mut harness);
    }
    harness
        .app
        .application
        .take()
        .expect("deterministic application")
        .close()
        .expect("close deterministic seed application");

    let application = BootstrapApplication::open(
        Project::new(&harness.project_root),
        harness.storage_root.clone(),
    )
    .expect("reopen live bootstrap")
    .into_trusted_with_provider(Arc::new(LiveGlmProviderPlugin))
    .expect("mount live GLM provider");
    let config = crate::ModelConfig {
        preset: Some("glm-5.3-flash".into()),
        overrides: crate::model::ModelOverrides {
            output_limit: crate::Override::Set(512),
            ..crate::model::ModelOverrides::default()
        },
        overrides_version: Some(1),
        ..crate::ModelConfig::default()
    };
    application
        .save_model_state(
            &config,
            &crate::ProviderCredentials::for_protocol(config.protocol),
        )
        .expect("save live model state without a key");
    harness.app.application = Some(application);
    harness.app.wire_application_events();
    harness
        .app
        .adopt_snapshot()
        .expect("adopt seeded session before compact");

    harness.type_text("/compact ");
    harness.key(KeyCode::Enter);
    let compact = harness
        .app
        .compact_handle
        .as_ref()
        .expect("/compact returns a cancellable handle")
        .clone();
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    while !compact.is_finished() && std::time::Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(500)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("TUI event channel disconnected during live compaction")
            }
        }
    }
    let report = compact
        .join_report()
        .expect("join live compaction")
        .expect("live GLM compaction succeeds");
    assert!(
        report.shadowed_count > 0,
        "manual compaction shrinks history"
    );
    while let Ok(event) = events.try_recv() {
        harness.event(event);
    }

    harness
        .app
        .application
        .take()
        .expect("live application before cold remount")
        .close()
        .expect("close after live compaction");
    harness.app.compact_handle = None;
    let mut reopened = BootstrapApplication::open(
        Project::new(&harness.project_root),
        harness.storage_root.clone(),
    )
    .expect("cold reopen trusted bootstrap")
    .into_trusted_with_provider(Arc::new(LiveGlmProviderPlugin))
    .expect("cold remount live GLM provider");
    let snapshot = reopened.snapshot().expect("cold replay snapshot");
    assert!(
        snapshot.replay.iter().any(|event| matches!(
            event,
            crate::session::replay::ReplayEvent::Compaction { .. }
        )),
        "cold TUI replay contains the durable compaction summary"
    );
    assert!(
        snapshot
            .credentials
            .values()
            .iter()
            .all(|value| value.is_empty()),
        "the process-local live key never enters persisted credentials"
    );
    harness.app.application = Some(reopened);
    harness.app.wire_application_events();
    harness
        .app
        .adopt_snapshot()
        .expect("adopt cold TUI snapshot");

    harness.type_text("Reply exactly TUI_COMPACT_REOPEN_OK.");
    harness.key(KeyCode::Enter);
    wait_until_idle(&mut harness);
    let assistant = harness
        .app
        .conversation
        .last_assistant_text()
        .unwrap_or_default()
        .to_ascii_uppercase();
    assert!(
        assistant.contains("TUI_COMPACT_REOPEN_OK"),
        "cold-remounted compacted TUI session continues: {assistant}; status={}",
        harness.app.status
    );
}

/// The asynchronous steering worker must preserve the exact structured draft
/// when core refuses admission. This is a distinct outcome from an ended run:
/// no ordinary fallback may consume the images, and the user gets a lossless
/// retry in the composer.
#[test]
fn refused_image_steering_admission_restores_text_and_draft() {
    let mut harness = Harness::trusted("attach-steering-refused", 90, 25);
    let image = harness.project_root.join("refused.png");
    std::fs::write(&image, test_png(12, 12)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));
    let application = harness.app.application.take().expect("application");
    harness.app.run_start_pending = true;

    harness.event(UiEvent::Worker(WorkerMessage::SteeringAdmissionFinished(
        Box::new(SteeringAdmissionFinished {
            application,
            prompt: "keep this exact image draft".into(),
            outcome: crate::SteerOutcome::Refused {
                reason: "image is no longer admissible".into(),
                receipt: None,
            },
            share_owner: None,
            share_ids: Vec::new(),
            client_id: None,
        }),
    )));

    assert!(harness.app.application.is_some());
    assert!(!harness.app.run_start_pending);
    assert_eq!(harness.app.input.text(), "keep this exact image draft");
    assert_eq!(harness.app.attachments.len(), 1);
    assert!(harness.app.status.contains("steering refused"));
}

/// A run can seal while an image steering worker is decoding. `NotRunning`
/// must therefore restore the owner and start an ordinary image run, rather
/// than dropping the draft or leaving the UI permanently admission-gated.
#[test]
fn sealed_image_steering_admission_falls_back_to_an_ordinary_run() {
    let mut harness = Harness::trusted("attach-steering-sealed", 90, 25);
    let image = harness.project_root.join("sealed.png");
    std::fs::write(&image, test_png(24, 16)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));
    let application = harness.app.application.as_ref().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().expect("model state");
    harness.app.config = config;
    harness.app.credentials = credentials;
    let application = harness.app.application.take().expect("application");
    harness.app.run_start_pending = true;
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.event(UiEvent::Worker(WorkerMessage::SteeringAdmissionFinished(
        Box::new(SteeringAdmissionFinished {
            application,
            prompt: "send after the previous run sealed".into(),
            outcome: crate::SteerOutcome::NotRunning { receipt: None },
            share_owner: None,
            share_ids: Vec::new(),
            client_id: None,
        }),
    )));
    // Image-bearing ordinary fallback itself uses the bounded admission path.
    assert!(harness.app.run_start_pending);
    assert!(harness.app.application.is_none());
    assert_eq!(harness.app.attachments.len(), 1);

    let prepared = events
        .recv_timeout(ADMISSION_WAIT)
        .expect("fallback admission result");
    assert!(matches!(
        prepared,
        UiEvent::Worker(WorkerMessage::RunStartFinished(_))
    ));
    harness.event(prepared);
    assert!(harness.app.application.is_some());
    assert!(!harness.app.run_start_pending);
    assert!(harness.app.running);
    assert!(harness.app.attachments.is_empty());
    harness
        .app
        .run_handle
        .as_ref()
        .expect("fallback run handle")
        .cancel();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while harness.app.running && std::time::Instant::now() < deadline {
        match events.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("run event channel disconnected after fallback admission")
            }
        }
    }
    assert!(
        !harness.app.running,
        "fallback run must finish after cancellation"
    );
}

#[test]
fn ctrl_c_during_admission_waits_to_recover_application_before_exit() {
    let mut harness = Harness::trusted("attach-admission-exit", 80, 24);
    let image = harness.project_root.join("exit.png");
    std::fs::write(&image, test_png(12, 12)).unwrap();
    harness.event(UiEvent::Terminal(Event::Paste(image.display().to_string())));
    let application = harness.app.application.as_mut().expect("application");
    crate::test_support::configure_test_model(application);
    let (config, credentials) = application.model_state().unwrap();
    harness.app.config = config;
    harness.app.credentials = credentials;
    application.fail_next_run_spawn_for_test();
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);

    harness.type_text("recover owner before exit");
    harness.key(KeyCode::Enter);
    harness.event(UiEvent::Terminal(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    ))));
    assert!(!harness.app.should_quit);
    assert!(harness.app.quit_after_run_start);

    let finished = events
        .recv_timeout(ADMISSION_WAIT)
        .expect("background admission result");
    harness.event(finished);
    assert!(harness.app.application.is_some());
    assert!(harness.app.should_quit);
    assert!(!harness.app.quit_after_run_start);
}

// ---- D-2：dsh 快照族（§7.2） ----
//
// 构造原则：不走信任流、不触网——DshState 直接预置（任务/事件通道两端
// 都握在测试手里，发送静默入队），状态一律经**真实事件通路**注入
//（Reply/Frame），快照锁的是 App 单壳的完整归约渲染管线（INV-U2）。
// describe fixture 的 cwd 是固定虚拟路径：第二行 project 与状态栏
// 零环境依赖。TTL flash 有跨时钟漂移，场景收尾统一 settle 状态行。

/// describe fixture（钉靶形状：version/cwd/provider/model/
/// attachedSessions/home，client.rs looks_like_dsh 同款）。
fn dsh_describe_fixture() -> serde_json::Value {
    json!({
        "version": "0.1.1-rc.2",
        "cwd": "/home/dev/dsh-project",
        "provider": "deepseek",
        "model": "deepseek-chat",
        "attachedSessions": 1,
        "home": "/home/dev/.dsh"
    })
}

const DSH_SNAP_SESSION: &str = "session-dsh-snap-0001";

/// dsh 已连接态 harness：恢复最近活跃会话 + 空历史（各场景再叠加）。
fn harness_dsh(tag: &str, width: u16, height: u16) -> Harness {
    let (storage_root, project_root) = roots(tag);
    let mut app = App::open_dsh(3080).expect("dsh app opens");
    app.test_freeze_tick = true;
    app.clipboard_writer = recording_clipboard_sink;
    let (task_tx, _task_rx) = mpsc::channel::<DshTask>();
    let (events_tx, _events_rx) = crate::dsh::backend::event_channel();
    let mut state = DshState::new(3080, dsh_describe_fixture(), task_tx, events_tx);
    state.test_mark_ws_open();
    app.dsh = Some(state);
    app.dsh_connect = None;
    app.dsh_connect_rx = None;
    // 记忆文件改道临时路径——快照不得触碰真实 ~/.clat。
    app.dsh_memory_path = std::env::temp_dir().join(format!(
        "clat-dsh-memo-snap-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    app.default_status = "<DSH-ROOT>".into();
    app.status = "<DSH-ROOT>".into();
    let mut harness = Harness {
        app,
        terminal: Terminal::new(TestBackend::new(width, height)).expect("test terminal"),
        project_root,
        storage_root,
    };
    harness.event(UiEvent::Dsh(DshEvent::Reply(TaskReply::Restored {
        session: Some(DSH_SNAP_SESSION.into()),
        // 快照基线不携带会话 cwd：第二行保持 describe.cwd fixture
        //（workspace 显示的判别在 dsh_events 单测）。
        cwd: None,
    })));
    harness.event(UiEvent::Dsh(DshEvent::Reply(TaskReply::History {
        session: DSH_SNAP_SESSION.into(),
        events: Vec::new(),
        first_seq: None,
        has_more: false,
    })));
    harness.settle_dsh_status();
    harness
}

impl Harness {
    /// 状态行去漂移：TTL flash 换回常驻占位（快照只锁布局与内容语义）。
    fn settle_dsh_status(&mut self) {
        self.app.status = "<DSH-ROOT>".into();
        self.app.status_until = None;
    }

    fn dsh_frame(&mut self, frame: crate::dsh::frames::DshFrame) {
        // 以 App 当前代际注入（快照态的 downlink 是预置的，代际恒 0）。
        let generation = self.app.dsh.as_ref().map(|dsh| dsh.generation).unwrap_or(0);
        self.event(UiEvent::Dsh(DshEvent::Frame { generation, frame }));
    }

    fn dsh_session_event(&mut self, event: crate::session::event::SessionEvent) {
        self.dsh_frame(crate::dsh::frames::DshFrame::SessionEvent {
            session_id: DSH_SNAP_SESSION.into(),
            event,
        });
    }
}

/// 连接期形态（§1.0）：dsh=None + dsh_connect 占位 + status 文案 +
/// 标题栏 loading / ○。
#[test]
fn dsh_connecting_snapshot() {
    let (storage_root, project_root) = roots("snap-dsh-connecting");
    let mut app = App::open_dsh(3080).expect("dsh app opens");
    app.test_freeze_tick = true;
    app.clipboard_writer = recording_clipboard_sink;
    assert!(app.dsh.is_none() && app.dsh_connect.is_some());
    let mut harness = Harness {
        app,
        terminal: Terminal::new(TestBackend::new(80, 24)).expect("test terminal"),
        project_root,
        storage_root,
    };
    harness.snapshot("dsh-connecting");
}

/// 空闲已连接（§4 闪光点吸收后的本体外观）：● 在线点 + 模型蓝名 +
/// title 空格 + 第二行宿主 cwd。
#[test]
fn dsh_idle_snapshot() {
    let mut harness = harness_dsh("snap-dsh-idle", 80, 24);
    assert!(harness.app.dsh.as_ref().is_some_and(|dsh| dsh.connected));
    harness.snapshot("dsh-idle");
}

/// 运行态：turn/start + text-delta chunk → App.running + phase 派生
///（Responding）+ 输入框 Running 标题（无召回段）。
#[test]
fn dsh_running_phase_snapshot() {
    let mut harness = harness_dsh("snap-dsh-running", 80, 24);
    harness.dsh_session_event(crate::session::event::SessionEvent::new(
        "turn/start",
        10,
        1_700_000_040_000,
        json!({"turn": 1}),
    ));
    harness.dsh_session_event(crate::session::event::SessionEvent::new(
        "assistant/chunk",
        11,
        1_700_000_041_000,
        json!({"turn": 1, "step": 1, "chunk": {"type": "text-delta", "index": 0, "text": "think"}}),
    ));
    assert!(harness.app.running, "turn/start sets running");
    harness.settle_dsh_status();
    harness.snapshot("dsh-running-phase");
}

/// 宿主审批显示原始理由和一次性决定。
#[test]
fn dsh_approval_dialog_shows_reason_and_one_shot_decisions() {
    let mut harness = harness_dsh("snap-dsh-approval", 80, 24);
    harness.dsh_frame(crate::dsh::frames::DshFrame::ApprovalRequested {
        rpc_id: "rpc-approval-1".into(),
        session_id: DSH_SNAP_SESSION.into(),
        approval_id: "approval-1".into(),
        tool_name: "write_file".into(),
        call_id: Some("call-7".into()),
        reason: Some("writes outside the workspace".into()),
    });
    assert!(harness.app.dsh_approval_open());
    assert!(harness.app.pending_permission.is_none());
    harness.settle_dsh_status();
    let screen = harness.draw_projection();
    assert!(screen.contains("writes outside the workspace"));
    assert!(screen.contains("Allow once"));
    assert!(screen.contains("Reject"));
}

/// 宿主问答帧 → PendingAskUser 弹框（多题：(1/2) 前缀融入题面）。
#[test]
fn dsh_ask_dialog_snapshot() {
    let mut harness = harness_dsh("snap-dsh-ask", 80, 24);
    harness.dsh_frame(crate::dsh::frames::DshFrame::QuestionRequested {
        rpc_id: "rpc-question-1".into(),
        session_id: DSH_SNAP_SESSION.into(),
        wait: None,
        questions: json!([
            {"id": "q1", "question": "Which database?", "options": [
                {"label": "Postgres"}, {"label": "SQLite"}
            ]},
            {"id": "q2", "question": "Any migrations?", "options": []}
        ]),
    });
    assert!(harness.app.pending_ask_user.is_some());
    let question = &harness.app.pending_ask_user.as_ref().unwrap().question;
    assert!(question.question.contains("(1/2)"), "{}", question.question);
    harness.settle_dsh_status();
    harness.snapshot("dsh-ask-dialog");
}

/// /resume 选择器（返工终版·单一分组列表）：全部工作区常显、分组
/// 头 Faint 行、行内无工作区标签；打开定位当前工作区组（活跃会话
/// session-dsh-snap-0001 属 alpha 组——光标落 alpha 首行）。
#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_dsh_resume_picker_snapshot() {
    let mut harness = harness_dsh("snap-dsh-resume", 80, 24);
    let rows = dsh_resume_rows_fixture();
    harness.app.session_picker = Some(SessionPicker::new_dsh(rows, Some(DSH_SNAP_SESSION.into())));
    harness.snapshot("dsh-resume-picker");
}

fn dsh_resume_rows_fixture() -> Vec<crate::dsh::files::DshSessionRow> {
    // 活跃降序（files::read_sessions 的产出序）：alpha 组两行夹着
    // beta 组一行——分组归并后 alpha 组在前（最近活跃组）。
    vec![
        crate::dsh::files::DshSessionRow {
            session_id: DSH_SNAP_SESSION.into(),
            workspace_title: "alpha".into(),
            workspace_path: "/w/alpha".into(),
            title: Some("Fix the flaky test".into()),
            created_at_ms: 1_787_400_000_000,
            activity_ms: 1_787_493_900_000,
            migration_required: false,
        },
        crate::dsh::files::DshSessionRow {
            session_id: "session-dsh-snap-0002".into(),
            workspace_title: "beta".into(),
            workspace_path: "/w/beta".into(),
            title: None,
            created_at_ms: 1_787_400_000_000,
            activity_ms: 1_787_400_000_000,
            migration_required: false,
        },
        crate::dsh::files::DshSessionRow {
            session_id: "session-dsh-snap-0003".into(),
            workspace_title: "alpha".into(),
            workspace_path: "/w/alpha".into(),
            title: Some("Older alpha work".into()),
            created_at_ms: 1_787_300_000_000,
            activity_ms: 1_787_300_000_000,
            migration_required: false,
        },
    ]
}

/// /model 选择器（宿主动态组）：组行 + current ● + 失败组灰行 +
/// 当前档位呈现（档位接入 2026-08-23：当前模型行常显其档位）。
#[test]
fn dsh_model_picker_snapshot() {
    let mut harness = harness_dsh("snap-dsh-model", 80, 24);
    let scope = crate::dsh::backend::ModelScope {
        session: DSH_SNAP_SESSION.into(),
        generation: harness.app.dsh.as_ref().unwrap().generation,
    };
    harness.event(UiEvent::Dsh(DshEvent::Reply(TaskReply::Models {
        scope,
        result: Ok(json!({
        "groups": [
            {"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "deepseek-chat", "name": "DeepSeek Chat",
                 "description": "fast general model",
                 "reasoning": {"efforts": [
                    {"id": "off", "name": "Off"},
                    {"id": "low", "name": "Low"},
                    {"id": "high", "name": "High"}
                 ]}},
                {"id": "deepseek-reasoner", "name": "DeepSeek Reasoner"}
            ]},
            {"id": "custom-ollama", "name": "Ollama (custom)", "models": [
                {"id": "llama-local", "name": "Llama Local"}
            ]}
        ],
        "failures": [
            {"id": "broken", "name": "Broken Provider", "message": "connect ECONNREFUSED"}
        ],
        "current": {"provider": "deepseek", "model": "deepseek-chat",
                    "reasoningEffort": "high"}
        })),
    })));
    assert!(
        harness.app.picker.is_some(),
        "models reply opens the picker"
    );
    harness.settle_dsh_status();
    harness.snapshot("dsh-model-picker");
}

/// 档位循环（档位接入 2026-08-23）：二级高亮模型行 Shift+Tab 后行内
/// 呈现 pending 档位、footer 提示 ⇧Tab、标题栏档位段（当前档位）。
#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_dsh_model_effort_snapshot() {
    let mut harness = harness_dsh("snap-dsh-effort", 80, 24);
    let scope = crate::dsh::backend::ModelScope {
        session: DSH_SNAP_SESSION.into(),
        generation: harness.app.dsh.as_ref().unwrap().generation,
    };
    harness.event(UiEvent::Dsh(DshEvent::Reply(TaskReply::Models {
        scope,
        result: Ok(json!({
        "groups": [
            {"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "deepseek-chat", "name": "DeepSeek Chat",
                 "description": "fast general model",
                 "reasoning": {"efforts": [
                    {"id": "off", "name": "Off"},
                    {"id": "low", "name": "Low"},
                    {"id": "high", "name": "High"},
                    {"id": "max", "name": "Max"}
                 ]}}
            ]}
        ],
        "current": {"provider": "deepseek", "model": "deepseek-chat",
                    "reasoningEffort": "high"}
        })),
    })));
    // 进二级（Enter）→ Shift+Tab：当前 high → pending max。
    harness.key(KeyCode::Enter);
    harness.key(KeyCode::BackTab);
    harness.settle_dsh_status();
    harness.snapshot("dsh-model-effort");
}

/// /perm 选择器（DSH 三档词汇：Read Only / Workspace Write /
/// Full Access + 宿主 description 原文）。
#[test]
fn dsh_permission_picker_snapshot() {
    let mut harness = harness_dsh("snap-dsh-perm", 80, 24);
    let mut picker = PermissionPicker::dsh_loading(1);
    picker.dsh_loaded(
        1,
        Some("workspace-write"),
        Ok(serde_json::from_value(json!({
            "options": [
                {"value":"read-only", "name":"Read Only"},
                {"value":"workspace-write", "name":"Workspace Write"},
                {"value":"danger-full-access", "name":"Full Access"}
            ]
        }))
        .unwrap()),
    );
    harness.app.permission_picker = Some(picker);
    harness.settle_dsh_status();
    harness.snapshot("dsh-permission-picker");
}

/// /rename 弹框（RenameDialog 复用，预填当前标题）。
#[test]
#[ignore = "Manual visual acceptance; excluded from CI"]
fn visual_snapshot_dsh_rename_dialog_snapshot() {
    let mut harness = harness_dsh("snap-dsh-rename", 80, 24);
    harness.app.session_title = Some("Fix the flaky test".into());
    harness.app.rename_dialog = Some(RenameDialog::new("Fix the flaky test"));
    harness.snapshot("dsh-rename-dialog");
}

/// 断线（自动重连拍板）：○ 空心 + 会话区顶部通知条（Error 角色）。
#[test]
fn dsh_disconnected_snapshot() {
    let mut harness = harness_dsh("snap-dsh-disconnect", 80, 24);
    harness.event(UiEvent::Dsh(DshEvent::LinkDown {
        generation: 0,
        reason: "connection closed by peer".into(),
    }));
    let dsh = harness.app.dsh.as_ref().unwrap();
    assert!(!dsh.connected);
    assert!(dsh.banner.is_some(), "the notice banner is up");
    harness.settle_dsh_status();
    harness.snapshot("dsh-disconnected");
}

/// 词汇违规（INV-D8 呈现）：未知非 ignorable 类型 → 标题栏 ⚠ N 徽标。
#[test]
fn dsh_unknown_events_snapshot() {
    let mut harness = harness_dsh("snap-dsh-unknown", 80, 24);
    harness.dsh_session_event(crate::session::event::SessionEvent::new(
        "mystery/kind",
        10,
        1_700_000_040_000,
        json!({"payload": true}),
    ));
    assert_eq!(harness.app.dsh.as_ref().unwrap().unknown_events, 1);
    harness.settle_dsh_status();
    harness.snapshot("dsh-unknown-events");
}

/// 插话回显徽标：running 态 Enter steer → pending 回显区 → 状态栏
/// phase 行 steering·N（与 local 同族样式）。
#[test]
fn dsh_steer_badge_snapshot() {
    let mut harness = harness_dsh("snap-dsh-steer", 80, 24);
    harness.dsh_session_event(crate::session::event::SessionEvent::new(
        "turn/start",
        10,
        1_700_000_040_000,
        json!({"turn": 1}),
    ));
    harness
        .app
        .conversation
        .push_pending_steering("while you are at it…".into());
    assert_eq!(harness.app.conversation.pending_steering_count(), 1);
    harness.settle_dsh_status();
    harness.snapshot("dsh-steer-badge");
}

// The real event queue is bounded. Drive it as the frontend would while
// waiting for the test provider to record its first model request.
fn drive_to_steering_gate(
    harness: &mut Harness,
    events: &mpsc::Receiver<UiEvent>,
    gate: &crate::test_support::SteerGate,
) {
    let deadline = std::time::Instant::now() + ADMISSION_WAIT;
    while gate.request_efforts.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "model never started");
        match events.recv_timeout(std::time::Duration::from_millis(10)) {
            Ok(event) => harness.event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("event queue disconnected"),
        }
    }
    gate.wait_entered();
}

fn next_turn_tui_fixture(
    label: &str,
) -> (
    Harness,
    mpsc::Receiver<UiEvent>,
    Arc<crate::test_support::SteerGate>,
) {
    let (storage_root, project_root) = roots(label);
    std::fs::create_dir_all(&project_root).unwrap();
    let mut app =
        App::open_minimal(Project::new(&project_root), Some(storage_root.clone())).unwrap();
    app.test_freeze_tick = true;
    let gate = Arc::new(crate::test_support::SteerGate::default());
    let application = app
        .bootstrap
        .take()
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Steer(Arc::clone(&gate)),
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    let (config, credentials) = application.model_state().unwrap();
    app.config = config;
    app.credentials = credentials;
    app.application = Some(application);
    app.trust_prompt = false;
    let mut harness = Harness {
        app,
        terminal: Terminal::new(TestBackend::new(120, 30)).unwrap(),
        project_root,
        storage_root,
    };
    let (sender, events) = super::ui_event_channel();
    harness.app.event_sender = Some(sender);
    assert!(harness.app.start_run("first task".into(), Vec::new()));
    drive_to_steering_gate(&mut harness, &events, &gate);
    (harness, events, gate)
}

#[test]
fn next_turn_tui_keys_render_recall_and_automatic_dispatch() {
    let (mut harness, events, gate) = next_turn_tui_fixture("next-turn-tui");
    let queued = "second task\n2\n3\n4\n5\n6\n7\n8";
    harness.event(UiEvent::Terminal(Event::Paste(queued.into())));
    assert_ne!(harness.app.input.text(), queued);
    harness.key(KeyCode::Enter);
    assert_eq!(harness.app.input.text(), "");
    assert_eq!(
        harness
            .app
            .application
            .as_ref()
            .unwrap()
            .pending_inputs()
            .items[0]
            .text,
        queued
    );
    assert!(harness.draw_projection().contains("Next 1: second task"));
    let item = harness.app.local_pending_queue().items.remove(0);
    assert!(
        harness
            .app
            .change_pending_queue_item(&item, "update", Some("edited draft".into()))
    );
    let changed = harness.app.local_pending_queue().items.remove(0);
    assert_eq!(changed.id, item.id);
    assert_eq!(changed.placement, item.placement);
    assert_eq!(changed.text, "edited draft");
    assert!(
        harness
            .app
            .change_pending_queue_item(&changed, "delete", None)
    );
    assert!(harness.app.local_pending_queue().items.is_empty());
    harness.app.input.insert_str(queued);
    harness.key(KeyCode::Enter);

    harness.app.input.insert_str("still editing");
    harness.key_with_modifiers(KeyCode::Char('q'), KeyModifiers::ALT);
    assert_eq!(harness.app.input.text(), format!("{queued}\nstill editing"));
    harness.app.input.take();
    harness.app.input.insert_str("second task");
    harness.key_with_modifiers(KeyCode::Char('q'), KeyModifiers::CONTROL);
    gate.release();
    let deadline = std::time::Instant::now() + ADMISSION_WAIT;
    let mut outcomes = Vec::new();
    while harness.app.running {
        assert!(
            std::time::Instant::now() < deadline,
            "next-turn sequence did not settle"
        );
        let event = events.recv_timeout(ADMISSION_WAIT).unwrap();
        if let UiEvent::Worker(WorkerMessage::Done { epoch, result }) = &event {
            outcomes.push(format!("epoch {epoch}: {result:?}"));
        }
        harness.event(event);
    }
    assert!(
        harness
            .app
            .application
            .as_ref()
            .unwrap()
            .pending_inputs()
            .items
            .is_empty(),
        "queue failed to dispatch; results={outcomes:?}; projection={}",
        harness.draw_projection()
    );
    let projection = harness.draw_projection();
    assert!(projection.contains("first task"));
    assert!(projection.contains("second task"));
    assert_eq!(
        harness.app.run_epoch, 2,
        "automatic queued admission is a separate ordinary run"
    );
    assert!(
        !gate.saw_steering.load(std::sync::atomic::Ordering::Acquire),
        "next-turn text never becomes current-run steering"
    );
}

#[test]
fn next_turn_promotion_tui_uses_head_only_on_a_second_press() {
    let (mut tui, events, gate) = next_turn_tui_fixture("queue-key-press");
    tui.app.bindings = crate::tui::keymap::Bindings::with_overrides(Some(
        &serde_json::json!({"queue.add": ["F12"]}),
    ))
    .unwrap();
    tui.app.input.insert_str("also run the tests");
    tui.key(KeyCode::Enter);
    tui.app.input.insert_str("newer queued question");
    assert!(
        tui.app
            .current_help_hints()
            .iter()
            .any(|hint| hint.key == "F12" && hint.caption == "tui.shortcut_queue")
    );
    assert!(
        tui.app
            .bottom_shortcut_hints()
            .iter()
            .any(|hint| hint.key == "Enter" && hint.caption == "tui.shortcut_queue")
    );
    tui.key_with_modifiers(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert_eq!(tui.app.input.text(), "newer queued question");
    tui.key(KeyCode::F(12));
    let before = tui.app.local_pending_queue().items;
    assert_eq!(before.len(), 2);
    let first_id = before[0].id.clone();
    let mut repeat = KeyEvent::from(KeyCode::Enter);
    repeat.kind = crossterm::event::KeyEventKind::Repeat;
    tui.event(UiEvent::Terminal(Event::Key(repeat)));
    assert_eq!(
        tui.app.local_pending_queue().items[0].placement,
        clat_core::client_ports::input::InputPlacement::NextTurn
    );
    assert_eq!(tui.app.conversation.pending_steering_count(), 0);
    tui.key(KeyCode::Enter);
    let after = tui.app.local_pending_queue().items;
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].id, first_id);
    assert_eq!(
        after[0].placement,
        clat_core::client_ports::input::InputPlacement::NextStep
    );
    assert_eq!(after[1].id, before[1].id);
    gate.release();
    while tui.app.running {
        tui.event(events.recv_timeout(ADMISSION_WAIT).unwrap());
    }
    assert!(gate.saw_steering.load(std::sync::atomic::Ordering::Acquire));
    assert!(
        tui.app
            .application
            .as_ref()
            .unwrap()
            .committed_admission(&before[0].id)
            .is_some()
    );
}

#[test]
#[ignore = "QUE-1 physical PTY sequence; arm CLAT_QUE1_PTY=1"]
fn physical_next_turn_tui_sequence() {
    let Some(case) = std::env::var_os("CLAT_QUE1_PTY") else {
        return;
    };
    let promote = case == "promote";
    use std::io::IsTerminal;
    assert!(std::io::stdin().is_terminal() && std::io::stdout().is_terminal());
    let (storage_root, project_root) = roots("next-turn-physical-pty");
    std::fs::create_dir_all(&project_root).unwrap();
    let mut app =
        App::open_minimal(Project::new(&project_root), Some(storage_root.clone())).unwrap();
    let gate = Arc::new(crate::test_support::SteerGate::default());
    let application = app
        .bootstrap
        .take()
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Steer(Arc::clone(&gate)),
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    let (config, credentials) = application.model_state().unwrap();
    app.config = config;
    app.credentials = credentials;
    app.application = Some(application);
    app.trust_prompt = false;
    let release = std::thread::spawn(move || {
        gate.wait_entered();
        std::thread::sleep(Duration::from_secs(10));
        gate.release();
    });
    if promote {
        eprintln!(
            "QUE1_PTY: type first task + Enter; then also run the tests + Enter; then Enter; Ctrl+C exits"
        );
    } else {
        eprintln!(
            "QUE1_PTY: type first task + Enter; then second task + Ctrl+Q; wait for two answers; Ctrl+C exits"
        );
    }
    super::run_frontend(app).unwrap();
    release.join().unwrap();
    let replay = crate::test_support::load_replay(&storage_root);
    let users: Vec<_> = replay
        .iter()
        .filter_map(|event| {
            if let crate::client_ports::session::replay::ReplayEvent::UserMessage {
                text,
                turn,
                ..
            } = event
            {
                Some((*turn, text.as_str()))
            } else {
                None
            }
        })
        .collect();
    let second = if promote {
        "also run the tests"
    } else {
        "second task"
    };
    assert_eq!(
        users.iter().map(|&(_, text)| text).collect::<Vec<_>>(),
        ["first task", second]
    );
    assert_eq!(
        users[0].0 == users[1].0,
        promote,
        "steering enters the current turn"
    );
    crate::test_support::cleanup_tree(storage_root.parent().unwrap());
}

fn task_harness(label: &str) -> Harness {
    let (storage_root, project_root) = roots(label);
    std::fs::create_dir_all(&project_root).unwrap();
    let mut app = App::open(Project::new(&project_root), Some(storage_root.clone())).unwrap();
    let application = app
        .bootstrap
        .take()
        .unwrap()
        .with_permission_modes()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    crate::test_support::configure_test_model(&application);
    (app.config, app.credentials) = application.model_state().unwrap();
    app.application = Some(application);
    app.trust_prompt = false;
    let (sender, _events) = super::ui_event_channel();
    app.event_sender = Some(sender);
    Harness {
        app,
        terminal: Terminal::new(TestBackend::new(100, 30)).unwrap(),
        project_root,
        storage_root,
    }
}

#[test]
fn ga1_tui_task_commands_use_core_and_render_scrollable_progress() {
    let mut harness = task_harness("ga1-tui");
    let spec = json!({"objective":"TUI task","acceptance":["human review"],"budget":{"max_tokens":1000000,"max_runs":4,"max_seconds":60,"run_tokens":200000,"run_seconds":20}});
    harness.type_text(&format!("/task create {spec}"));
    harness.key(KeyCode::Enter);
    assert!(harness.app.info_dialog.is_some());
    assert!(harness.project().contains("TUI task"));
    harness.key(KeyCode::Esc);
    harness.type_text("/task check");
    harness.key(KeyCode::Enter);
    let Some(super::ContentView::Remote { text, .. }) = &harness.app.content_view else {
        panic!("task dialog")
    };
    let check: serde_json::Value = serde_json::from_str(text).unwrap();
    assert!(check["task"]["runs"].as_array().unwrap().is_empty());
    harness.key(KeyCode::Esc);
    let command = format!(
        "/task continue {} {} {}",
        check["task"]["id"].as_str().unwrap(),
        check["task"]["revision"],
        check["digest"].as_str().unwrap()
    );
    harness.type_text(&command);
    harness.key(KeyCode::Enter);
    assert!(harness.app.running, "{}", harness.app.status);
    harness.key(KeyCode::Esc);
    harness.app.run_handle.as_ref().unwrap().join().unwrap();
    let state = harness
        .app
        .application
        .as_ref()
        .unwrap()
        .task_state()
        .unwrap()
        .unwrap();
    assert_eq!(state.runs.len(), 1);
    assert!(state.runs[0].settled);
}

fn tui_task_json(h: &mut Harness, command: &str) -> serde_json::Value {
    h.type_text(command);
    h.key(KeyCode::Enter);
    let Some(super::ContentView::Remote { text, .. }) = &h.app.content_view else {
        panic!("task view: {}", h.app.status)
    };
    let value = serde_json::from_str(text).unwrap();
    h.key(KeyCode::Esc);
    value
}
#[test]
fn ga2_tui_displays_core_clause_results_and_verified_completion_without_a_model_run() {
    let mut h = task_harness("ga2-tui");
    std::fs::write(h.project_root.join("report.md"), "Results\nTotal: 5\n").unwrap();
    let s = tui_task_json(
        &mut h,
        r#"/task create {"objective":"TUI verified report","acceptance":[],"budget":{"max_tokens":1000,"max_runs":2,"max_seconds":30,"run_tokens":1000,"run_seconds":10}}"#,
    );
    let contract = include_str!("../../tests/fixtures/task-text-contract.json");
    let s = tui_task_json(
        &mut h,
        &format!(
            "/task acceptance {} {} {contract}",
            s["id"].as_str().unwrap(),
            s["revision"]
        ),
    );
    let r = tui_task_json(&mut h, "/task verify");
    assert_eq!(r["results"][0]["status"], "passed");
    assert_eq!(tui_task_json(&mut h, "/task show"), s);
    let s = tui_task_json(
        &mut h,
        &format!(
            "/task verify-save {} {}",
            s["id"].as_str().unwrap(),
            s["revision"]
        ),
    );
    let r = s["acceptance_state"]["reports"][0]["id"].as_str().unwrap();
    let done = tui_task_json(
        &mut h,
        &format!(
            "/task complete-verified {} {} {r}",
            s["id"].as_str().unwrap(),
            s["revision"]
        ),
    );
    assert_eq!(done["acceptance_state"]["completion"]["kind"], "verified");
    assert!(done["runs"].as_array().unwrap().is_empty());
    assert_eq!(
        tui_task_json(&mut h, "/task verification-status")["task"],
        done
    );
}

#[test]
fn ga3_tui_real_enter_command_uses_core_content_and_invalidates_draft_session_identity() {
    let mut harness = task_harness("ga3-tui");
    harness.type_text(r#"/capabilities {"name":"read_file"}"#);
    harness.key(KeyCode::Enter);
    let Some(super::ContentView::Remote { text, .. }) = &harness.app.content_view else {
        panic!("capability content view");
    };
    let p: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(p["domain"], "idle-user");
    assert_eq!(p["candidates"][0]["source"], "native");
    assert!(harness.project().contains("/capabilities"));
    harness.key(KeyCode::Esc);
    let command = format!("/capabilities {{\"id\":{}}}", p["candidates"][0]["id"]);
    let d = tui_task_json(&mut harness, &command);
    assert_eq!(d["tool"]["name"], "read_file");
    let app = harness.app.application.as_mut().unwrap();
    assert!(
        app.current_session_id().is_none(),
        "pure viewing must not create a session"
    );
    app.new_session().unwrap();
    assert!(
        app.capability_query(&serde_json::json!({"id":p["candidates"][0]["id"]}))
            .is_err()
    );
}

#[test]
fn p0_composer_scrolls_beyond_14_lines_and_keeps_cursor_and_click_aligned() {
    let mut harness = Harness::trusted("p0-composer-scroll", 80, 24);
    let content = (1..=18)
        .map(|i| format!("line-{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.app.input.insert_str(&content);
    let bottom = harness.draw_projection();
    assert!(
        bottom.contains("line-18") && !bottom.contains("line-01"),
        "viewport must scroll to keep the cursor at line-18 visible: {bottom}"
    );
    assert!(harness.app.input_scroll > 0);
    // 连续按 Ctrl+Home 跳回第 1 行，视口必须滚回顶部显示 line-01。
    harness.key_with_modifiers(KeyCode::Home, KeyModifiers::CONTROL);
    let top = harness.draw_projection();
    assert!(
        top.contains("line-01") && !top.contains("line-18"),
        "Ctrl+Home must scroll composer viewport back to line-01: {top}"
    );
    assert_eq!(harness.app.input_scroll, 0);

    // 跳回底部并点击视口首行：坐标应叠加 input_scroll 落到对应逻辑行而非 line-01。
    harness.key_with_modifiers(KeyCode::End, KeyModifiers::CONTROL);
    harness.draw_projection();
    let scroll_before_click = harness.app.input_scroll;
    let area = harness.app.input_area;
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x + 3,
        row: area.y + 1,
        modifiers: KeyModifiers::NONE,
    })));
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: area.x + 3,
        row: area.y + 1,
        modifiers: KeyModifiers::NONE,
    })));
    let (clicked_row, _) = harness
        .app
        .input
        .cursor_position(harness.app.input_text_width());
    assert_eq!(clicked_row, scroll_before_click);
}

#[test]
fn p0_ask_dialog_supports_input_buffer_editing_paste_and_direct_typing_on_custom_row() {
    let mut harness = Harness::trusted("p0-ask-input", 80, 24);
    let (answer_tx, answer_rx) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::AskUserRequest {
        question: ask_question_fixture(),
        answer_tx,
    }));
    // 移到自定义输入行（options.len() == 2）后直接敲字符自动进入自定义态。
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Down);
    harness.key(KeyCode::Char('h'));
    harness.key(KeyCode::Char('i'));
    harness.event(UiEvent::Terminal(Event::Paste(" there\nfriend".into())));
    // 用 Ctrl+W 删除最后一个词 "friend"，再用 Left + 插入验证真实光标编辑。
    harness.key_with_modifiers(KeyCode::Char('w'), KeyModifiers::CONTROL);
    harness.key(KeyCode::Char('!'));
    harness.key(KeyCode::Enter);
    assert!(
        matches!(answer_rx.try_recv(), Ok(crate::AskAnswer::Custom(text)) if text == "hi there !")
    );
}

#[test]
fn p0_alt_c_copies_latest_assistant_reply_when_no_selection_exists() {
    let mut harness = Harness::trusted("p0-alt-c-copy", 80, 24);
    harness
        .app
        .conversation
        .apply_run_event(&RunEvent::ModelRequested {
            provider: "p".into(),
            model: "m".into(),
            turn: 1,
        });
    harness
        .app
        .conversation
        .apply_run_event(&RunEvent::ModelStream {
            turn: 1,
            event: ModelEvent::TextDelta {
                delta: "copyable answer".into(),
            },
        });
    CLIPBOARD_BYTES.with(|cell| cell.borrow_mut().clear());
    harness.key_with_modifiers(KeyCode::Char('c'), KeyModifiers::ALT);
    let bytes = CLIPBOARD_BYTES.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    let expected = crate::tui::selection::osc52_copy_bytes("copyable answer").unwrap();
    assert_eq!(bytes, expected);
}

#[test]
fn p1_permission_inline_dock_queues_requests_allows_conversation_scroll_and_reject_feedback() {
    let mut harness = Harness::trusted("p1-inline-dock", 80, 24);
    for idx in 1..=12 {
        harness
            .app
            .conversation
            .push_user(format!("context line {idx}"));
    }
    let (tx1, rx1) = mpsc::channel();
    let (tx2, rx2) = mpsc::channel();
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "first write".into(),
            arguments: json!({"path": "a.rs", "content": "fn a() {}\n"}),
            call_id: "call-1".into(),
        },
        decision_tx: tx1,
    }));
    // 第二个审批请求到达时必须排队，绝不顶替当前正在审阅的 call-1。
    harness.event(UiEvent::Worker(WorkerMessage::PermissionRequest {
        request: PermissionRequest {
            tool: "write_file".into(),
            effect: ToolEffect::Write,
            reason: "second write".into(),
            arguments: json!({"path": "b.rs", "content": "fn b() {}\n"}),
            call_id: "call-2".into(),
        },
        decision_tx: tx2,
    }));
    assert_eq!(harness.app.permission_queue_len(), 2);
    assert_eq!(
        harness
            .app
            .pending_permission
            .as_ref()
            .unwrap()
            .request
            .call_id,
        "call-1"
    );

    let docked = harness.draw_projection();
    assert!(
        docked.contains("Queue 1/2"),
        "queue badge expected: {docked}"
    );
    assert!(
        docked.contains("Ctrl+F fullscreen"),
        "fullscreen hint expected: {docked}"
    );
    // 底部 Inline Dock 不铺全屏 DIM：上方对话区首行无 DIM 压暗。
    let conv_row = harness.app.conversation_area.y + 1;
    let buf = harness.terminal.backend().buffer();
    assert!(
        !buf[(2, conv_row)]
            .modifier
            .contains(ratatui::style::Modifier::DIM),
        "inline dock must not dim the conversation above"
    );

    // 上方对话区仍支持鼠标滚轮自由滚动核对上下文。
    let before_scroll = harness.app.conversation_scroll_from_bottom;
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: harness.app.conversation_area.x + 4,
        row: harness.app.conversation_area.y + 2,
        modifiers: KeyModifiers::NONE,
    })));
    assert!(harness.app.conversation_scroll_from_bottom > before_scroll);

    // 按 r 输入自定义拒绝理由并回车：call-1 收到自定义 reason，同时队列推进至 call-2。
    harness.key(KeyCode::Char('r'));
    for ch in "use edit_file instead".chars() {
        harness.key(KeyCode::Char(ch));
    }
    harness.key(KeyCode::Enter);
    assert!(matches!(
        rx1.try_recv(),
        Ok(crate::PermissionDecision::Deny { reason }) if reason == "use edit_file instead"
    ));
    assert_eq!(
        harness
            .app
            .pending_permission
            .as_ref()
            .unwrap()
            .request
            .call_id,
        "call-2"
    );
    assert_eq!(harness.app.permission_queue_len(), 1);

    // Ctrl+F 切换全屏居中审阅后再 Esc 拒绝 call-2。
    harness.key_with_modifiers(KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(harness.app.pending_permission.as_ref().unwrap().fullscreen);
    let full = harness.draw_projection();
    assert!(
        full.contains("Ctrl+F dock"),
        "dock toggle hint expected: {full}"
    );
    harness.key(KeyCode::Esc);
    assert!(matches!(
        rx2.try_recv(),
        Ok(crate::PermissionDecision::Deny { .. })
    ));
    assert!(harness.app.pending_permission.is_none());
}

#[test]
fn p1_at_file_picker_replaces_only_mention_token_and_external_editor_roundtrips() {
    let mut harness = Harness::trusted("p1-at-and-editor", 80, 24);
    std::fs::create_dir_all(harness.project_root.join("src/tui")).unwrap();
    std::fs::write(
        harness.project_root.join("src/tui/markdown.rs"),
        "// markdown",
    )
    .unwrap();

    // 行内 `@stmd#L1-L20` 模糊命中 src/tui/markdown.rs，Tab 仅替换 @token 保留前后文与行号尾缀。
    for ch in "review @stmd#L1-L20".chars() {
        harness.key(KeyCode::Char(ch));
    }
    assert!(harness.app.p1.file_picker.open);
    assert_eq!(
        harness
            .app
            .p1
            .file_picker
            .candidates
            .first()
            .map(String::as_str),
        Some("src/tui/markdown.rs")
    );
    harness.key(KeyCode::Tab);
    assert!(!harness.app.p1.file_picker.open);
    assert_eq!(
        harness.app.input.text(),
        "review @src/tui/markdown.rs#L1-L20 "
    );

    // Alt+E 默认键位已移除（eaa2dbcd：macOS 上 Alt/Cmd+E 到不了程序），
    // 外呼编辑器只走 /editor 本地呈现命令；回填撤回仍是本测主语。
    harness.app.handle_local_presentation_command("/editor");
    assert!(harness.app.p1.pending_external_editor);
    harness.app.p1.pending_external_editor = false;
    harness
        .app
        .apply_external_editor_result(Ok(Some("edited in vim".into())));
    assert_eq!(harness.app.input.text(), "edited in vim");
    harness.key_with_modifiers(KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(
        harness.app.input.text(),
        "review @src/tui/markdown.rs#L1-L20 "
    );
}

fn click(harness: &mut Harness, column: u16, row: u16) {
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })));
}

#[test]
fn focused_block_chrome_follows_height_and_skips_hidden_cards() {
    let mut harness = Harness::trusted("block-focus-move", 80, 24);
    harness.app.card_visibility = ToolCardVisibility::Hidden;
    harness.app.conversation.push_user("A".into());
    harness.app.conversation.open_tool_card(
        "call-read".into(),
        "read_file".into(),
        json!({"path": "src/lib.rs"}),
    );
    harness.app.conversation.settle_tool_card(
        "call-read",
        CardState::Settled {
            output: json!("file body"),
            is_error: false,
        },
    );
    harness.app.conversation.push_user("C\nC\nC".into());
    harness.draw_projection();
    harness.key_with_modifiers(KeyCode::Char('j'), KeyModifiers::ALT);
    harness.draw_projection();
    let first_key = harness.app.layout.block_focus.expect("first focused");
    let first_y = harness.app.layout.copy_button.expect("first copy button").y;
    harness.key_with_modifiers(KeyCode::Char('j'), KeyModifiers::ALT);
    harness.draw_projection();
    assert_ne!(harness.app.layout.block_focus, Some(first_key));
    assert_eq!(
        harness
            .app
            .conversation
            .block_spans(76, ToolCardVisibility::Hidden)
            .iter()
            .find(|s| Some(s.key) == harness.app.layout.block_focus)
            .unwrap()
            .index,
        2
    );
    let second_y = harness
        .app
        .layout
        .copy_button
        .expect("second copy button")
        .y;
    assert_ne!(first_y, second_y);
}

#[test]
fn hovering_the_copy_button_redraws_it_white_and_uses_the_hand() {
    let mut harness = Harness::trusted("block-button-hover", 80, 24);
    harness.app.conversation.push_user("hello block".into());
    harness.draw();
    harness.key_with_modifiers(KeyCode::Char('j'), KeyModifiers::ALT);
    harness.draw();
    let copy = harness.app.layout.copy_button.expect("copy");
    let moved = |column, row| {
        UiEvent::Terminal(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
    };
    assert!(
        !harness
            .app
            .unchanged_hover(&moved(copy.x + 1, copy.y), None)
    );
    harness.draw();
    assert!(harness.app.hover_uses_link_pointer());
    let buffer = harness.terminal.backend().buffer().clone();
    let glyph: String = (0..copy.width)
        .map(|dx| buffer[(copy.x + dx, copy.y)].symbol())
        .collect();
    assert_eq!(glyph, crate::tui::glyphs::copy_icon());
    assert_eq!(
        buffer[(copy.x + 1, copy.y)].fg,
        theme::current().text_primary
    );
    assert!(!harness.app.unchanged_hover(&moved(0, 0), None));
    harness.draw();
    assert!(!harness.app.hover_uses_link_pointer());
    let buffer = harness.terminal.backend().buffer().clone();
    assert_eq!(
        buffer[(copy.x + 1, copy.y)].fg,
        theme::style(theme::Role::Dim).fg.unwrap()
    );
}

#[test]
fn copied_block_keeps_the_hidden_middle_without_chrome_glyphs() {
    let mut harness = Harness::trusted("block-copy-middle", 80, 24);
    let output = [
        "red-head",
        "unique-middle-1",
        "unique-middle-2",
        "unique-middle-4",
        "unique-middle-5",
        "unique-middle-6",
        "unique-middle-7",
        "unique-tail-8",
        "unique-tail-9",
        "unique-tail-10",
    ]
    .join("\n");
    harness.app.conversation.open_tool_card(
        "call-cmd".into(),
        "run_command".into(),
        json!({"command": "echo probe"}),
    );
    harness.app.conversation.settle_tool_card(
        "call-cmd",
        CardState::Settled {
            output: json!(output),
            is_error: false,
        },
    );
    harness.app.clipboard_writer = reject_osc_clipboard;
    harness.app.system_clipboard_writer = record_plain_clipboard;
    COPIED_TEXT.with(|cell| cell.borrow_mut().clear());
    harness.draw_projection();
    harness.key_with_modifiers(KeyCode::Char('j'), KeyModifiers::ALT);
    harness.key(KeyCode::Char('c'));
    let copied = COPIED_TEXT.with(|cell| cell.borrow().clone());
    assert!(copied.contains("unique-middle-4"), "{copied}");
    assert!(!copied.contains('◆') && !copied.contains('┃'), "{copied}");
    harness.key(KeyCode::Enter);
    let viewer = harness.draw_projection();
    assert!(viewer.contains("unique-middle-4"), "{viewer}");
}

#[test]
fn suggestion_shortcut_is_only_advertised_in_an_eligible_composer() {
    let mut harness = harness_native("suggestion-shortcut", true);
    harness.terminal = Terminal::new(TestBackend::new(160, 24)).unwrap();
    let app = &mut harness.app;
    let (sender, _receiver) = super::ui_event_channel();
    app.event_sender = Some(sender);
    let load_policy = |app: &mut App, enabled| {
        app.handle_native_event(super::native::NativeEvent::Snapshot(
            0,
            0,
            Ok(json!({
                "builtin_availability": {"builtin.utility_model": {"enabled": true}},
                "session": {"id": "hint-session"},
                "suggestions_enabled": enabled
            })),
        ));
    };
    let terminal = &mut harness.terminal;
    let mut paint = |app: &mut App| {
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        (row(app.input_area.y), row(app.input_area.bottom() + 1))
    };
    load_policy(app, false);
    assert!(!paint(app).1.contains("Ctrl+G"));
    load_policy(app, true);
    let (border, shortcuts) = paint(app);
    assert!(shortcuts.contains("Ctrl+G"), "{shortcuts}");
    assert!(!border.contains("Ctrl+G"));

    app.layout.block_focus = Some(0);
    assert!(!paint(app).1.contains("Ctrl+G"));
    app.layout.block_focus = None;
    app.native.as_mut().unwrap().online = false;
    assert!(!paint(app).1.contains("Ctrl+G"));
    app.native.as_mut().unwrap().online = true;
    app.suggestions.begin(app.input.generation()).unwrap();
    assert!(!paint(app).1.contains("Ctrl+G"));
}

#[test]
fn wheel_reverses_immediately_after_repeated_scroll_at_top() {
    let mut harness = Harness::trusted("wheel-at-top", 80, 24);
    for index in 0..40 {
        harness.app.conversation.push_user(format!("row {index}"));
    }
    harness.draw();
    let wheel = |kind| {
        UiEvent::Terminal(Event::Mouse(MouseEvent {
            kind,
            column: 10,
            row: 8,
            modifiers: KeyModifiers::NONE,
        }))
    };
    let max_scroll = harness
        .app
        .conversation_rows
        .saturating_sub(harness.app.conversation_visible_rows());
    assert!(max_scroll > super::WHEEL_SCROLL_ROWS);
    for _ in 0..max_scroll + 4 {
        harness.event(wheel(MouseEventKind::ScrollUp));
    }
    harness.draw();
    assert_eq!(harness.app.conversation_start, 0);

    harness.event(wheel(MouseEventKind::ScrollDown));
    harness.draw();
    assert_eq!(harness.app.conversation_start, super::WHEEL_SCROLL_ROWS);
}

#[test]
fn scrollbar_uses_the_content_track_and_buttons_win() {
    let mut harness = Harness::trusted("scroll-track", 80, 24);
    harness.app.appearance.timeline = false;
    for index in 0..40 {
        harness.app.conversation.push_user(format!("row {index}"));
    }
    harness.app.conversation_has_more = true;
    harness.app.conversation_history_windowed = true;
    harness.draw_projection();
    let track = harness.app.layout.scroll_track.expect("track");
    assert_eq!(track.area.y, harness.app.conversation_area.y);
    assert_eq!(track.visible, usize::from(track.area.height));
    let right_edge = harness.terminal.backend().buffer().area.right() - 1;
    let old_column = harness.app.conversation_area.right() - 1;
    click(&mut harness, old_column, track.area.y + 1);
    assert!(!harness.app.layout.scrollbar_drag);
    click(&mut harness, right_edge, track.area.y + 1);
    assert!(harness.app.layout.scrollbar_drag);
    assert!(harness.app.conversation_scroll_from_bottom > 0);
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: right_edge,
        row: track.area.bottom() - 1,
        modifiers: KeyModifiers::NONE,
    })));
    assert_eq!(harness.app.conversation_scroll_from_bottom, 0);
    harness.event(UiEvent::Terminal(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: right_edge,
        row: track.area.y + 1,
        modifiers: KeyModifiers::NONE,
    })));
    assert!(!harness.app.layout.scrollbar_drag);
    assert!(
        (track.area.y..track.area.bottom())
            .any(|row| { harness.terminal.backend().buffer()[(right_edge, row)].symbol() != " " })
    );
    harness.key_with_modifiers(KeyCode::Char('j'), KeyModifiers::ALT);
    harness.draw_projection();
    let enlarge = harness.app.layout.enlarge_button.expect("enlarge");
    click(&mut harness, enlarge.x, enlarge.y);
    assert!(harness.app.layout.viewer.is_some());
    assert!(!harness.app.layout.scrollbar_drag);

    let mut short = Harness::trusted("scroll-short", 80, 24);
    short.app.conversation.push_user("only".into());
    short.draw_projection();
    let track = short.app.layout.scroll_track.expect("short track");
    assert!(track.total <= track.visible);
    click(&mut short, track.area.right() - 1, track.area.y);
    assert!(!short.app.layout.scrollbar_drag);
}

// Visual baselines are explicitly opt-in, independent of --all-features.
pub(in crate::tui) fn visual_snapshots_enabled() -> bool {
    std::env::var("CLAT_VISUAL_SNAPSHOTS").as_deref() == Ok("1")
}
