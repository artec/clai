const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function makeNode(tag, className = '') {
  const classes = new Set(String(className).split(/\s+/).filter(Boolean));
  const attrs = new Map();
  const node = {
    tag,
    parent: null,
    children: [],
    dataset: {},
    disabled: false,
    onclick: null,
    textContent: '',
    classList: {
      add: (...names) => names.forEach(n => classes.add(n)),
      remove: (...names) => names.forEach(n => classes.delete(n)),
      contains: name => classes.has(name),
      toggle(name, force) {
        const on = force === undefined ? !classes.has(name) : Boolean(force);
        if (on) classes.add(name);
        else classes.delete(name);
        return on;
      },
    },
    setAttribute: (name, value) => attrs.set(name, String(value)),
    getAttribute: name => attrs.get(name) ?? null,
    get parentNode() { return node.parent; },
    remove() {
      if (!node.parent) return;
      const i = node.parent.children.indexOf(node);
      if (i >= 0) node.parent.children.splice(i, 1);
      node.parent = null;
    },
    insertBefore(item, ref) {
      if (!item || typeof item !== 'object') return item;
      if (item.parent) {
        const i = item.parent.children.indexOf(item);
        if (i >= 0) item.parent.children.splice(i, 1);
      }
      item.parent = node;
      const idx = ref ? node.children.indexOf(ref) : -1;
      if (idx >= 0) node.children.splice(idx, 0, item);
      else node.children.push(item);
      return item;
    },
    appendChild(item) { return node.insertBefore(item, null); },
    append(...items) {
      for (const item of items) {
        if (!item || typeof item !== 'object') continue;
        if (item.parent) {
          const i = item.parent.children.indexOf(item);
          if (i >= 0) item.parent.children.splice(i, 1);
        }
        item.parent = node;
        node.children.push(item);
      }
    },
    after(other) {
      if (!node.parent) return;
      if (other.parent) {
        const old = other.parent.children.indexOf(other);
        if (old >= 0) other.parent.children.splice(old, 1);
      }
      other.parent = node.parent;
      const idx = node.parent.children.indexOf(node);
      node.parent.children.splice(idx + 1, 0, other);
    },
    before(other) {
      if (!node.parent) return;
      if (other.parent) {
        const old = other.parent.children.indexOf(other);
        if (old >= 0) other.parent.children.splice(old, 1);
      }
      other.parent = node.parent;
      const idx = node.parent.children.indexOf(node);
      node.parent.children.splice(idx, 0, other);
    },
    get nextSibling() {
      if (!node.parent) return null;
      const idx = node.parent.children.indexOf(node);
      return idx >= 0 ? (node.parent.children[idx + 1] ?? null) : null;
    },
    get previousSibling() {
      if (!node.parent) return null;
      const idx = node.parent.children.indexOf(node);
      return idx > 0 ? node.parent.children[idx - 1] : null;
    },
    contains(target) {
      if (target === node) return true;
      return node.children.some(child => child.contains(target));
    },
    matches(selector) {
      return selector.split(',').some(part => {
        const s = part.trim();
        if (s === '.tool-card.is-error:not(.is-warning)') {
          return classes.has('tool-card') && classes.has('is-error') && !classes.has('is-warning');
        }
        if (s === '.is-warning:not([data-event=retry_scheduled])') {
          return classes.has('is-warning') && node.dataset.event !== 'retry_scheduled';
        }
        const needed = s.split('.').filter(Boolean);
        return needed.length > 0 && needed.every(cls => classes.has(cls));
      });
    },
    querySelector(selector) {
      for (const child of node.children) {
        if (child.matches(selector)) return child;
        const nested = child.querySelector(selector);
        if (nested) return nested;
      }
      return null;
    },
    focus() {},
  };
  return node;
}

function loadRounds(overrides = {}) {
  const transcript = makeNode('div', 'transcript');
  const scrollCalls = [];
  const ctx = {
    dom: { transcript },
    state: { sessionId: 's1', processView: 'collapsed', connected: true, runActive: false, switching: false, history: { replaying: false, replayTarget: null } },
    context: { isActive: () => true },
    document: { activeElement: null },
    CLATI18n: {
      msg: (key, params = {}) => `${key}:${JSON.stringify(params)}`,
      bind: (node, prop, fn) => { node[prop] = fn(); },
    },
    el: (tag, cls) => makeNode(tag, cls),
    svgIcon: () => makeNode('svg'),
    addNoticeLine: () => makeNode('div', 'notice-line'),
    preserveHistoryPosition: fn => fn(),
    scrollIfFollowing: layoutChanged => { scrollCalls.push(Boolean(layoutChanged)); },
    syncHistoryNavigation: () => {},
    toolDisplayName: name => ({
      read_file: '读取文件',
      search: '搜索项目文件',
      web_fetch: '读取网页',
      exec_command: '执行命令',
    }[name] || '工具操作'),
    URL,
    setInterval,
    clearInterval,
    setTimeout,
    clearTimeout,
    Date,
    ...overrides,
  };
  const code = fs.readFileSync(require.resolve('../conversation-rounds.js'), 'utf8');
  vm.runInNewContext(code, ctx, { filename: 'conversation-rounds.js' });
  return {
    rounds: ctx.createConversationRounds(),
    runActivity: ctx.createRunActivity(),
    transcript,
    state: ctx.state,
    scrollCalls,
    activeMapTurn: ctx.activeMapTurn,
    heldAssistantPreview: ctx.heldAssistantPreview,
    extractActivityTarget: ctx.extractActivityTarget,
  };
}

test('completed round folds recovered tool errors while keeping denied tools and failed rounds exposed', () => {
  const { rounds, transcript } = loadRounds();

  // 第 1 轮：正常完成（completed）——含 1 次自愈工具失败和 1 次权限拒绝。
  const u1 = makeNode('article', 'msg user');
  u1.dataset.seq = '1';
  const err1 = makeNode('details', 'tool-card is-error');
  const denied1 = makeNode('details', 'tool-card is-warning');
  const a1 = makeNode('article', 'msg assistant');
  const b1 = makeNode('div', 'body');
  b1.textContent = 'fixed';
  a1.append(b1);
  const end1 = makeNode('div', 'notice-line trace-event');
  transcript.append(u1, err1, denied1, a1, end1);

  rounds.replay({ type: 'user_message', turn: 1, time_ms: 1000 }, u1);
  rounds.replay({ type: 'tool_finished', turn: 1, is_error: true }, err1);
  rounds.replay({ type: 'permission_denied', turn: 1 }, denied1);
  rounds.replay({ type: 'assistant_message', turn: 1 }, a1);
  rounds.replay({ type: 'turn_ended', turn: 1, time_ms: 2000, reason: 'completed' }, end1);
  rounds.refresh();

  assert.equal(err1.classList.contains('round-process-hidden'), true, 'completed round folds recovered tool error');
  assert.equal(denied1.classList.contains('round-process-hidden'), false, 'permission denial stays exposed');
  assert.equal(a1.classList.contains('round-process-hidden'), false, 'final answer stays exposed');

  // 第 2 轮：异常失败（reason.error）——失败工具卡必须保持外露。
  const u2 = makeNode('article', 'msg user');
  u2.dataset.seq = '10';
  const err2 = makeNode('details', 'tool-card is-error');
  const end2 = makeNode('div', 'notice-line trace-event is-error');
  transcript.append(u2, err2, end2);

  rounds.replay({ type: 'user_message', turn: 2, time_ms: 3000 }, u2);
  rounds.replay({ type: 'tool_finished', turn: 2, is_error: true }, err2);
  rounds.replay({ type: 'turn_ended', turn: 2, time_ms: 4000, reason: { error: 'boom' } }, end2);
  rounds.refresh();

  assert.equal(err2.classList.contains('round-process-hidden'), false, 'failed round keeps tool error exposed');
});

test('live round hides internal operations and reasoning while keeping prose summaries visible until completion', () => {
  const { rounds, transcript } = loadRounds();

  rounds.begin();
  const u1 = makeNode('article', 'msg user');
  // 纯思考气泡（无自然语言正文）
  const thinkOnly = makeNode('article', 'msg assistant');
  const thinkOnlyReason = makeNode('details', 'reasoning');
  const thinkOnlyBody = makeNode('div', 'body');
  thinkOnly.append(thinkOnlyReason, thinkOnlyBody);
  // 带思考 + 自然语言阶段总结的助手消息
  const summary = makeNode('article', 'msg assistant commentary');
  const summaryReason = makeNode('details', 'reasoning');
  const summaryBody = makeNode('div', 'body');
  summaryBody.textContent = '我先核对一下配置读取路径。';
  summary.append(summaryReason, summaryBody);
  // 内部工具与自愈工具错误、过程追踪、权限拒绝、计划文档
  const tool1 = makeNode('details', 'tool-card');
  const err1 = makeNode('details', 'tool-card is-error');
  const trace1 = makeNode('div', 'notice-line trace-event');
  const denied1 = makeNode('details', 'tool-card is-warning');
  const plan1 = makeNode('details', 'tool-card plan-artifact');
  const finalReply = makeNode('article', 'msg assistant');
  const finalReason = makeNode('details', 'reasoning');
  const finalBody = makeNode('div', 'body');
  finalBody.textContent = '已完成修改并验证通过。';
  finalReply.append(finalReason, finalBody);

  transcript.append(u1, thinkOnly, summary, tool1, err1, trace1, denied1, plan1);
  rounds.capture(u1);
  rounds.capture(thinkOnly);
  rounds.capture(summary);
  rounds.capture(tool1);
  rounds.capture(err1);
  rounds.capture(trace1);
  rounds.capture(denied1);
  rounds.capture(plan1);

  const header = u1.nextSibling;
  assert.equal(header.classList.contains('round-process-heading'), true);
  assert.equal(header.getAttribute('aria-expanded'), 'false', 'running round starts collapsed by default');
  assert.equal(header.disabled, false, 'running round with internal steps is expandable');

  // 进行中默认收起：纯思考、工具、进行中工具错误、追踪行全隐藏；阶段总结人话可见且隐藏思考；权限拒绝与计划外露
  assert.equal(thinkOnly.classList.contains('round-process-hidden'), true, 'thinking-only assistant hidden while running');
  assert.equal(summary.classList.contains('round-process-hidden'), false, 'prose progress update stays visible while running');
  assert.equal(summary.classList.contains('round-hide-reasoning'), true, 'prose update hides its inline reasoning');
  assert.equal(tool1.classList.contains('round-process-hidden'), true, 'tool card hidden while running');
  assert.equal(err1.classList.contains('round-process-hidden'), true, 'in-flight recoverable tool error hidden while running');
  assert.equal(trace1.classList.contains('round-process-hidden'), true, 'trace notice hidden while running');
  assert.equal(denied1.classList.contains('round-process-hidden'), false, 'permission denial stays exposed');
  assert.equal(plan1.classList.contains('round-process-hidden'), false, 'plan artifact stays exposed');

  // 进行中当纯思考气泡开始收到自然语言正文时，syncNode 立刻让它可见并隐藏思考块
  thinkOnly.dataset.hasBody = 'true';
  thinkOnlyBody.textContent = '已找到关键入口。';
  rounds.syncNode(thinkOnly);
  assert.equal(thinkOnly.classList.contains('round-process-hidden'), false, 'streaming prose becomes visible immediately');
  assert.equal(thinkOnly.classList.contains('round-hide-reasoning'), true, 'inline reasoning stays hidden');

  // 进行中点击总入口展开 / 再次点击收起
  header.onclick();
  assert.equal(header.getAttribute('aria-expanded'), 'true');
  assert.equal(tool1.classList.contains('round-process-hidden'), false, 'manual expand reveals running tools');
  assert.equal(summary.classList.contains('round-hide-reasoning'), false, 'manual expand reveals reasoning');
  header.onclick();
  assert.equal(header.getAttribute('aria-expanded'), 'false');
  assert.equal(tool1.classList.contains('round-process-hidden'), true, 'manual collapse hides tools again');

  // 最终回答到达并完成轮次：阶段总结与思考、工具一并收进总折叠入口，仅留最终回答
  transcript.append(finalReply);
  rounds.capture(finalReply);
  rounds.finish(true);
  assert.equal(summary.classList.contains('round-process-hidden'), true, 'commentary folds into process once completed');
  assert.equal(thinkOnly.classList.contains('round-process-hidden'), true, 'earlier assistant folds once completed');
  assert.equal(err1.classList.contains('round-process-hidden'), true, 'recovered tool error stays folded once completed');
  assert.equal(finalReply.classList.contains('round-process-hidden'), false, 'final answer stays visible');
  assert.equal(finalReply.classList.contains('round-hide-reasoning'), true, 'final answer hides reasoning when collapsed');

  // 第 2 轮异常失败/取消结束：未自愈工具错误在终态破壳外露
  rounds.begin();
  const u2 = makeNode('article', 'msg user');
  const err2 = makeNode('details', 'tool-card is-error');
  transcript.append(u2, err2);
  rounds.capture(u2);
  rounds.capture(err2);
  assert.equal(err2.classList.contains('round-process-hidden'), true, 'hidden while running');
  rounds.finish(false);
  assert.equal(err2.classList.contains('round-process-hidden'), false, 'exposed when cancelled/failed');
});

test('expanded processView preference reveals running and settled internal steps', () => {
  const { rounds, transcript, state } = loadRounds();
  state.processView = 'expanded';

  rounds.begin();
  const u1 = makeNode('article', 'msg user');
  const tool1 = makeNode('details', 'tool-card');
  const summary = makeNode('article', 'msg assistant commentary');
  const summaryReason = makeNode('details', 'reasoning');
  const summaryBody = makeNode('div', 'body');
  summaryBody.textContent = 'step note';
  summary.append(summaryReason, summaryBody);
  transcript.append(u1, tool1, summary);
  rounds.capture(u1);
  rounds.capture(tool1);
  rounds.capture(summary);

  assert.equal(tool1.classList.contains('round-process-hidden'), false);
  assert.equal(summary.classList.contains('round-hide-reasoning'), false);

  // 切回工作摘要后，进行中立即恢复纯净收起态
  state.processView = 'summaries';
  rounds.preference();
  assert.equal(tool1.classList.contains('round-process-hidden'), true);
  assert.equal(summary.classList.contains('round-process-hidden'), false);
  assert.equal(summary.classList.contains('round-hide-reasoning'), true);
  rounds.stop();
});

test('commentary assistant text is not chosen as the round final answer', () => {
  const { rounds, transcript } = loadRounds();
  const u = makeNode('article', 'msg user');
  u.dataset.seq = '1';
  const commentary = makeNode('article', 'msg assistant commentary');
  const body = makeNode('div', 'body');
  body.textContent = 'checking files';
  commentary.append(body);
  const tool = makeNode('details', 'tool-card');
  const end = makeNode('div', 'notice-line trace-event');
  transcript.append(u, commentary, tool, end);

  rounds.replay({ type: 'user_message', turn: 1, time_ms: 1000 }, u);
  rounds.replay({ type: 'assistant_message', turn: 1 }, commentary);
  rounds.replay({ type: 'tool_requested', turn: 1 }, tool);
  rounds.replay({ type: 'turn_ended', turn: 1, time_ms: 2000, reason: 'completed' }, end);
  rounds.refresh();

  assert.equal(commentary.classList.contains('round-final-answer'), false, 'commentary never becomes the final answer');
  assert.equal(commentary.classList.contains('round-process-hidden'), true, 'commentary folds into the process');
  assert.equal(tool.classList.contains('round-process-hidden'), true);
});

test('the first reply fills an empty map preview and the final answer replaces it', () => {
  const { heldAssistantPreview } = loadRounds();
  const held = { turn: 2, text: 'first reply' };
  assert.equal(heldAssistantPreview('', held, 2), 'first reply');
  assert.equal(heldAssistantPreview('final answer', held, 2), 'final answer');
  assert.equal(heldAssistantPreview('', held, 1), '');
});

test('a short latest round stays current when the reader is at the bottom', () => {
  const { activeMapTurn } = loadRounds();
  const turns = [
    { turn: '1', top: 80 },
    { turn: '2', top: 400 },
  ];
  assert.equal(activeMapTurn(turns, 100, false), '1');
  assert.equal(activeMapTurn(turns, 100, true), '2');
  assert.equal(activeMapTurn([], 100, true), null);
});

test('uiToolError extracts concise human-readable summary for structured recovery errors', () => {
  const source = fs.readFileSync(require.resolve('../app.js'), 'utf8');
  const start = source.indexOf('function uiToolError(');
  const end = source.indexOf('function settleToolCard(', start);
  const ctx = {};
  vm.runInNewContext(source.slice(start, end), ctx, { filename: 'app.js' });

  const recovery = {
    error: 'edit_file: `old_str` not found',
    edit_recovery: { code: 'not_found', edit_index: 0 },
  };
  assert.equal(ctx.uiToolError('edit_file', recovery, true), 'edit_file: `old_str` not found');
  assert.equal(ctx.uiToolError('edit_file', recovery, false), undefined);
  assert.equal(ctx.uiToolError('edit_file', { error: 'single field only' }, true), undefined);
  assert.equal(
    ctx.uiToolError('read_file', { message: 'range out of bounds', argument_recovery: { code: 'invalid_range' } }, true),
    'range out of bounds',
  );
  const uiPres = { key: 'ui.failed' };
  assert.deepEqual(ctx.uiToolError('ui_act', { error: 'raw', presentation: uiPres }, true), uiPres);
});

test('runActivity stays pure plain-language, prevents sub-second ghost flicker, and never detaches its anchor', () => {
  let now = 10_000;
  let nextTimerId = 1;
  const timers = new Map();
  const fakeDate = { now: () => now };
  const fakeSetTimeout = (fn, ms) => {
    const id = nextTimerId++;
    timers.set(id, { at: now + ms, fn });
    return id;
  };
  const fakeClearTimeout = id => { timers.delete(id); };
  const advance = ms => {
    now += ms;
    for (const [id, entry] of [...timers.entries()]) {
      if (entry.at <= now) {
        timers.delete(id);
        entry.fn();
      }
    }
  };

  const { runActivity, transcript, state, scrollCalls, extractActivityTarget } = loadRounds({
    Date: fakeDate,
    setTimeout: fakeSetTimeout,
    clearTimeout: fakeClearTimeout,
  });
  state.runActive = true;

  // 初始启动：单行纯人话主状态，无冗余副行。
  runActivity.begin();
  const anchor = runActivity.anchor();
  assert.ok(anchor, 'runActivity mounts an anchor node at the tail');
  assert.equal(transcript.children.at(-1), anchor);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_analyzing/);
  assert.equal(anchor.querySelector('.run-activity-detail'), null, 'bottom status stays clean single-line');
  assert.equal(scrollCalls.at(-1), true, 'mounting runActivity requests layout-guarded scroll');

  // 工具目标提取仍供上方阶段条使用（不早截断、不猜测未知 MCP），但绝不混入底部总状态行。
  const longCmd = 'sed -n \'280,385p\' src/providers/deepseek_messages.rs; echo ===; grep -rn "plan/v3" src/';
  assert.equal(extractActivityTarget('exec_command', { command: longCmd }), longCmd);
  assert.equal(extractActivityTarget('read_file', { path: 'src/plugins/conversation/todo.rs' }), 'plugins/conversation/todo.rs');
  assert.equal(extractActivityTarget('search', { query: 'Hy Token Plan' }), '“Hy Token Plan”');
  assert.equal(extractActivityTarget('web_fetch', { url: 'https://example.com' + '/document/product/1729' }), 'example.com');
  assert.equal(extractActivityTarget('mcp_custom_lookup', { path: 'secret.txt' }), '');

  // 100ms 内快速连续触发命令调用与结束：底部文案停留在初始提示，绝不 <0.1s 鬼闪！
  advance(80);
  runActivity.onToolRequested({ id: 'c1', name: 'exec_command', arguments: { command: longCmd } });
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_analyzing/, 'holds current message during 1.2s dwell');
  assert.doesNotMatch(anchor.querySelector('.run-activity-label').textContent, /sed -n|exec_command/, 'never leaks raw shell commands');

  // 满 1.2s 最小停留后，平滑切换为纯人话“正在运行终端命令”，仍然零命令行文本泄漏。
  advance(1200);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_doing_command/);
  assert.doesNotMatch(anchor.querySelector('.run-activity-label').textContent, /sed -n|deepseek_messages/);

  // 工具结束 + 50ms 阶段短说明紧跟下一工具：不会把“正在生成答复”快闪 50ms。
  advance(200);
  runActivity.onToolFinished();
  runActivity.onModelStream({ type: 'text_delta', delta: '我继续核对。' });
  advance(50);
  runActivity.onToolRequested({ id: 'c2', name: 'read_file', arguments: { path: 'docs/providers.md' } });
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_doing_command/, 'short commentary burst does not ghost-flash responding');

  // 超过最小停留后切到最新纯人话分类；再等 1.2s 进入持续回复流才切到“正在生成答复”。
  advance(1200);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_doing_read/);
  runActivity.onToolFinished();
  advance(1250);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_thinking_after/);

  runActivity.onModelStream({ type: 'text_delta', delta: '最终结论如下：' });
  advance(300);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.activity_thinking_after/, 'holds thinking summary until its 1.2s dwell elapses');
  advance(1000);
  assert.match(anchor.querySelector('.run-activity-label').textContent, /round\.responding/);

  // 权限等待属于紧急反馈，必须立刻穿透停留时间提醒用户。
  runActivity.wait(Object.assign(new String('round.waiting_approval'), { key: 'round.waiting_approval' }), 'rpc-1');
  assert.match(String(anchor.querySelector('.run-activity-label').textContent), /waiting_approval/);

  // 在锚点前插入隐藏过程节点：锚点保持在尾部，不会被拆离重插。
  let detached = false;
  const origAppend = transcript.append.bind(transcript);
  transcript.append = (...items) => {
    if (items.includes(anchor)) detached = true;
    return origAppend(...items);
  };
  const hiddenCard = makeNode('details', 'tool-card round-process-hidden');
  transcript.insertBefore(hiddenCard, runActivity.anchor());
  runActivity.sync();
  assert.equal(detached, false, 'runActivity anchor must never be detached when appending before it');
  assert.equal(transcript.children.at(-1), anchor);

  // 重连回放水合：未结束轮次保留分类汇总，turn_ended 重置旧轮次。
  runActivity.clear();
  runActivity.observeReplay({ type: 'tool_requested', call: { name: 'read_file', arguments: { path: 'old.rs' } } });
  runActivity.observeReplay({ type: 'turn_ended' });
  runActivity.observeReplay({ type: 'tool_requested', call: { name: 'web_fetch', arguments: { url: 'https://example.com' + '/doc' } } });
  runActivity.onModelRequested();
  const remounted = runActivity.anchor();
  assert.match(remounted.querySelector('.run-activity-label').textContent, /round\.activity_thinking_after/);
  assert.match(remounted.querySelector('.run-activity-label').textContent, /activity_cat_web_fetch/);

  runActivity.clear();
  assert.equal(timers.size, 0, 'clear cancels every pending dwell/debounce timer');
});

test('inline stage strip shows full-width live operations below prose, expands per-stage, and settles into a category summary', () => {
  const { rounds, transcript } = loadRounds();

  rounds.begin();
  const u1 = makeNode('article', 'msg user');
  const prose1 = makeNode('article', 'msg assistant commentary');
  prose1.dataset.hasBody = 'true';
  prose1.dataset.hasReasoning = 'true';
  const r1 = makeNode('details', 'reasoning');
  const b1 = makeNode('div', 'body');
  b1.textContent = '我先核对配置与脚本路径。';
  prose1.append(r1, b1);

  const cmd1 = makeNode('details', 'tool-card');
  cmd1.dataset.state = 'pending';
  cmd1.dataset.toolName = 'exec_command';
  cmd1.dataset.toolCategory = 'command';
  cmd1.dataset.toolTarget = 'grep -rn "models.json|model_state|plan/v3" src/plugins/';

  const read1 = makeNode('details', 'tool-card');
  read1.dataset.state = 'done';
  read1.dataset.toolName = 'read_file';
  read1.dataset.toolCategory = 'read';
  read1.dataset.toolTarget = 'docs/providers.md';

  transcript.append(u1, prose1, cmd1, read1);
  rounds.capture(u1);
  rounds.capture(prose1);
  rounds.capture(cmd1);
  rounds.capture(read1);

  // 进行中阶段条挂在 prose1 正下方，展示未过早截断的实时命令与文件。
  const stage1Btn = prose1.nextSibling;
  assert.equal(stage1Btn.classList.contains('round-stage-toggle'), true);
  assert.equal(stage1Btn.dataset.settled, 'false');
  assert.equal(stage1Btn.getAttribute('aria-expanded'), 'false');
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /stage_live_running.*"count":2/);
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /grep -rn \\"models\.json\|model_state\|plan\/v3\\" src\/plugins\//);

  // 工具全部落定后立刻切换为“已完成 N 步”实况。
  cmd1.dataset.state = 'done';
  rounds.syncNode(cmd1);
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /stage_live_done.*"count":2/);

  // 点击阶段条，仅展开本阶段操作与思考，再点收起。
  stage1Btn.onclick();
  assert.equal(stage1Btn.getAttribute('aria-expanded'), 'true');
  assert.equal(cmd1.classList.contains('round-process-hidden'), false);
  assert.equal(read1.classList.contains('round-process-hidden'), false);
  assert.equal(prose1.classList.contains('round-hide-reasoning'), false);
  stage1Btn.onclick();
  assert.equal(stage1Btn.getAttribute('aria-expanded'), 'false');
  assert.equal(cmd1.classList.contains('round-process-hidden'), true);
  assert.equal(prose1.classList.contains('round-process-hidden'), false, 'collapsing stage strip keeps its prose visible');

  // 下一阶段正文到达：第 1 阶段立即切换为“共 2 次操作 · 执行 1 次命令、读取 1 个文件”汇总态！
  const prose2 = makeNode('article', 'msg assistant commentary');
  prose2.dataset.hasBody = 'true';
  const b2 = makeNode('div', 'body');
  b2.textContent = '已找到配置，下面执行校验。';
  prose2.append(b2);
  const cmd2 = makeNode('details', 'tool-card');
  cmd2.dataset.state = 'done';
  cmd2.dataset.toolName = 'exec_command';
  cmd2.dataset.toolCategory = 'command';
  cmd2.dataset.toolTarget = 'cargo test';
  transcript.append(prose2, cmd2);
  rounds.capture(prose2);
  rounds.capture(cmd2);

  assert.equal(stage1Btn.dataset.settled, 'true', 'earlier stage switches to settled summary once next prose starts');
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /stage_summary_multi.*"count":2/);
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /stage_count_command/);
  assert.match(stage1Btn.querySelector('.round-stage-label').textContent, /stage_count_read/);

  const stage2Btn = prose2.nextSibling;
  assert.equal(stage2Btn.classList.contains('round-stage-toggle'), true);
  assert.equal(stage2Btn.dataset.settled, 'false', 'latest stage stays live while running');
  assert.match(stage2Btn.querySelector('.round-stage-label').textContent, /stage_live_done.*"count":1/);

  // 展开阶段 1 不影响阶段 2 的收起态。
  stage1Btn.onclick();
  assert.equal(cmd1.classList.contains('round-process-hidden'), false);
  assert.equal(cmd2.classList.contains('round-process-hidden'), true);

  // 最终回答到达并结束轮次：阶段 2 也转为汇总态，且收拢进总开关；总开关展开后各阶段仍可独立收起且正文不丢。
  const finalReply = makeNode('article', 'msg assistant');
  finalReply.dataset.hasBody = 'true';
  const bf = makeNode('div', 'body');
  bf.textContent = '验证全部完成。';
  finalReply.append(bf);
  transcript.append(finalReply);
  rounds.capture(finalReply);
  rounds.finish(true);

  assert.equal(stage2Btn.dataset.settled, 'true');
  assert.match(stage2Btn.querySelector('.round-stage-label').textContent, /stage_count_command.*"count":1/);
  assert.equal(stage1Btn.classList.contains('round-process-hidden'), true);
  assert.equal(stage2Btn.classList.contains('round-process-hidden'), true);
  assert.equal(finalReply.classList.contains('round-process-hidden'), false);

  const header = u1.nextSibling;
  header.onclick();
  assert.equal(prose1.classList.contains('round-process-hidden'), false);
  assert.equal(stage1Btn.classList.contains('round-process-hidden'), false);
  assert.equal(cmd1.classList.contains('round-process-hidden'), false);
  stage1Btn.onclick();
  assert.equal(prose1.classList.contains('round-process-hidden'), false, 'collapsing stage inside expanded round keeps prose visible');
  assert.equal(cmd1.classList.contains('round-process-hidden'), true, 'collapsing stage hides only that stage tools');
  assert.equal(cmd2.classList.contains('round-process-hidden'), false, 'other stages remain expanded');

  rounds.stop();
});
