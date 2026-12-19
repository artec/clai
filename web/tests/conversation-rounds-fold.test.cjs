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

function loadRounds() {
  const transcript = makeNode('div', 'transcript');
  const ctx = {
    dom: { transcript },
    state: { sessionId: 's1', processView: 'collapsed', connected: true, history: { replaying: false, replayTarget: null } },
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
    scrollIfFollowing: () => {},
    setInterval,
    clearInterval,
    Date,
  };
  const code = fs.readFileSync(require.resolve('../conversation-rounds.js'), 'utf8');
  vm.runInNewContext(code, ctx, { filename: 'conversation-rounds.js' });
  return {
    rounds: ctx.createConversationRounds(),
    transcript,
    activeMapTurn: ctx.activeMapTurn,
    heldAssistantPreview: ctx.heldAssistantPreview,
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

test('live round folds recovered tool error only when finishing with run_completed', () => {
  const { rounds, transcript } = loadRounds();

  rounds.begin();
  const u1 = makeNode('article', 'msg user');
  const err1 = makeNode('details', 'tool-card is-error');
  const a1 = makeNode('article', 'msg assistant');
  const b1 = makeNode('div', 'body');
  b1.textContent = 'done';
  a1.append(b1);
  transcript.append(u1, err1, a1);
  rounds.capture(u1);
  rounds.capture(err1);
  rounds.capture(a1);
  assert.equal(err1.classList.contains('round-process-hidden'), false, 'visible while running');

  rounds.finish(true);
  assert.equal(err1.classList.contains('round-process-hidden'), true, 'folded once completed');

  rounds.begin();
  const u2 = makeNode('article', 'msg user');
  const err2 = makeNode('details', 'tool-card is-error');
  transcript.append(u2, err2);
  rounds.capture(u2);
  rounds.capture(err2);
  rounds.finish(false);
  assert.equal(err2.classList.contains('round-process-hidden'), false, 'exposed when cancelled/failed');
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
