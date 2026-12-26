const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function makeNode(tag, className = '', text = '') {
  const listeners = new Map();
  const node = {
    tag,
    className,
    textContent: typeof text === 'function' ? String(text()) : String(text || ''),
    hidden: false,
    disabled: false,
    dataset: {},
    attributes: {},
    children: [],
    parent: null,
    get isConnected() { return this.parent !== null; },
    classList: {
      add(...names) {
        const set = new Set(node.className.split(/\s+/).filter(Boolean));
        for (const name of names) set.add(name);
        node.className = [...set].join(' ');
      },
      remove(...names) {
        const drop = new Set(names);
        node.className = node.className.split(/\s+/).filter(part => part && !drop.has(part)).join(' ');
      },
      toggle(name, force) {
        const has = node.classList.contains(name);
        const on = force === undefined ? !has : Boolean(force);
        if (on) node.classList.add(name); else node.classList.remove(name);
        return on;
      },
      contains(name) { return node.className.split(/\s+/).includes(name); },
    },
    setAttribute(name, value) { node.attributes[name] = String(value); },
    getAttribute(name) { return node.attributes[name]; },
    append(...kids) {
      for (const kid of kids) {
        if (!kid) continue;
        if (kid.parent) kid.remove();
        kid.parent = node;
        node.children.push(kid);
      }
    },
    replaceChildren(...kids) {
      for (const child of node.children) child.parent = null;
      node.children = [];
      node.append(...kids);
    },
    before(kid) {
      if (!node.parent) return;
      if (kid.parent) kid.remove();
      const idx = node.parent.children.indexOf(node);
      kid.parent = node.parent;
      node.parent.children.splice(idx, 0, kid);
    },
    after(kid) {
      if (!node.parent) return;
      if (kid.parent) kid.remove();
      const idx = node.parent.children.indexOf(node);
      kid.parent = node.parent;
      node.parent.children.splice(idx + 1, 0, kid);
    },
    remove() {
      if (!node.parent) return;
      const idx = node.parent.children.indexOf(node);
      if (idx !== -1) node.parent.children.splice(idx, 1);
      node.parent = null;
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    click() {
      if (node.disabled) return;
      for (const fn of listeners.get('click') || []) fn({ currentTarget: node });
    },
    querySelectorAll(classToken) {
      const want = classToken.startsWith('.') ? classToken.slice(1) : classToken;
      const out = [];
      const walk = cur => {
        if (cur.classList.contains(want)) out.push(cur);
        for (const child of cur.children) walk(child);
      };
      for (const child of node.children) walk(child);
      return out;
    },
  };
  return node;
}

function createHarness() {
  const transcript = makeNode('div', 'transcript');
  transcript.parent = { children: [transcript] };
  const rpcCalls = [];
  const inputActions = [];
  const pendingInputStore = { items: [], paused: false, interrupting: false };
  const scope = {
    Map,
    Set,
    Array,
    Promise,
    workspacePrefix: 'ws',
    state: {
      sessionId: 'sess-1',
      runActive: true,
      turnTarget: 'rpc-1:1',
      selectionGeneration: 3,
      draft: { images: [], scope: null, clientMessageId: 'draft-1' },
      workbench: { methods: ['input.submit', 'input.delete', 'input.interrupt'] },
    },
    dom: { transcript, prompt: { value: '' } },
    liveMessageNodes: [],
    pendingInputStore,
    inputOperations: new Set(),
    userMessageReader: { update() {} },
    CLATI18n: {
      locale: 'zh-Hans',
      msg: key => key,
      bind(node, prop, fn) { node[prop] = String(fn()); },
    },
    el: makeNode,
    addUserMessage(text) {
      const node = makeNode('article', 'msg user', text);
      transcript.append(node);
      return node;
    },
    scrollIfFollowing() {},
    newOpaqueClientId: prefix => `${prefix}-auto-1`,
    inputText: key => `input.${key}`,
    showAcceptedInputFeedback() {},
    updateRunState() {},
    async refreshPendingInputs() {},
    async rpc(method, params) {
      rpcCalls.push({ method, params });
      return { ok: true };
    },
    async performInputAction(action, item) {
      inputActions.push({ action, item });
    },
  };
  vm.runInNewContext(fs.readFileSync('web/composer-ux.js', 'utf8'), scope);
  return { scope, transcript, rpcCalls, inputActions, pendingInputStore };
}

test('handled steer reception preserves user bubble, detaches from liveMessageNodes, and supports skipReception forward', async () => {
  const { scope, transcript, rpcCalls } = createHarness();
  scope.echoOptimisticSteering('in-1', '做到哪一步了？');
  assert.equal(scope.liveMessageNodes.length, 1);

  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-1',
    input_text: '做到哪一步了？',
    phase: 'started',
    verdict: 'pending',
    delta: '',
    text: '',
    withdrawn: false,
  });
  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-1',
    input_text: '做到哪一步了？',
    phase: 'delta',
    verdict: 'handled',
    delta: '主模型正在检查测试，',
    text: '',
    withdrawn: false,
  });
  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-1',
    input_text: '做到哪一步了？',
    phase: 'completed',
    verdict: 'handled',
    delta: '',
    text: '主模型正在检查测试，尚未修改代码。',
    withdrawn: true,
  });

  // 撤回后从 liveMessageNodes 剥离，避免 reconcile 删除用户提问气泡或污染 durable seq。
  assert.equal(scope.liveMessageNodes.length, 0);
  scope.reconcileOptimisticSteering([]);
  assert.equal(transcript.children.length, 2);
  assert.equal(transcript.children[0].classList.contains('is-reception-handled'), true);
  assert.equal(transcript.children[0].classList.contains('provisional'), false);

  const card = transcript.children[1];
  assert.equal(card.classList.contains('is-handled'), true);
  assert.equal(card.querySelectorAll('.steer-reception-body')[0].textContent, '主模型正在检查测试，尚未修改代码。');

  // 点击“仍转交主模型”必须携带 skipReception: true 防止二次分流循环。
  const buttons = card.querySelectorAll('.steer-reception-action');
  assert.equal(buttons.length, 1);
  assert.equal(buttons[0].dataset.action, 'forward');
  buttons[0].click();
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(rpcCalls.length, 1);
  assert.equal(rpcCalls[0].method, 'input.submit');
  assert.equal(rpcCalls[0].params.placement, 'next-step');
  assert.equal(rpcCalls[0].params.skipReception, true);
  assert.equal(rpcCalls[0].params.text, '做到哪一步了？');
});

test('pass reception renders withdraw/interrupt controls, hides them on settlement, and clears on reset', () => {
  const { scope, transcript, inputActions, pendingInputStore } = createHarness();
  pendingInputStore.items.push({ id: 'in-2', version: 2, phase: 'queued', text: '把输出改成 JSON' });

  // 模拟 SSE 先于 RPC 乐观回显到达的竞态：先建卡、再回显，用户气泡仍必须排在接待卡之前。
  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-2',
    input_text: '把输出改成 JSON',
    phase: 'started',
    verdict: 'pending',
    delta: '',
    text: '',
    withdrawn: false,
  });
  scope.echoOptimisticSteering('in-2', '把输出改成 JSON');
  assert.equal(transcript.children.length, 2);
  assert.equal(transcript.children[0].classList.contains('user'), true);
  assert.equal(transcript.children[1].classList.contains('steer-reception-card'), true);

  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-2',
    input_text: '把输出改成 JSON',
    phase: 'completed',
    verdict: 'pass',
    delta: '',
    text: '收到，已转交主模型在下一步改为 JSON 输出。',
    withdrawn: false,
  });

  const card = transcript.children[1];
  const buttons = card.querySelectorAll('.steer-reception-action');
  assert.deepEqual(buttons.map(b => b.dataset.action), ['withdraw', 'interrupt']);
  buttons[1].click();
  assert.equal(inputActions.length, 1);
  assert.equal(inputActions[0].action, 'interrupt');
  assert.equal(inputActions[0].item.id, 'in-2');

  // 主模型 claim 后（settleOptimisticSteering），卡片进入 settled 态且隐藏操作按钮。
  assert.equal(scope.settleOptimisticSteering('in-2'), true);
  assert.equal(card.classList.contains('is-settled'), true);
  assert.equal(card.querySelectorAll('.steer-reception-action').length, 0);

  // 重建转录（replay/切换会话）必须清空全部临时接待卡。
  scope.resetOptimisticSteering();
  assert.equal(transcript.querySelectorAll('.steer-reception-card').length, 0);
});

test('interrupt reception marks card interrupting, survives old run finish, and settles on handoff run start', () => {
  const { scope, transcript, pendingInputStore } = createHarness();
  pendingInputStore.items.push({ id: 'in-3', version: 1, phase: 'queued', text: '停一下，改用方案 B' });
  scope.echoOptimisticSteering('in-3', '停一下，改用方案 B');

  scope.handleSteerReceptionEvent({
    session_id: 'sess-1',
    input_id: 'in-3',
    input_text: '停一下，改用方案 B',
    phase: 'delta',
    verdict: 'interrupt',
    delta: '收到，立刻停下当前步骤并切换到方案 B。',
    text: '',
    withdrawn: false,
    interrupted: true,
  });

  const card = transcript.children[1];
  assert.equal(card.classList.contains('is-interrupt'), true);
  assert.equal(card.querySelectorAll('.steer-reception-action').length, 0);
  assert.equal(card.querySelectorAll('.steer-reception-status')[0].textContent, 'reception.status_interrupt');

  // 旧 run 被打断结束（finishOptimisticSteering）时，自动切换确认卡必须保留不被抹掉。
  scope.finishOptimisticSteering();
  assert.equal(card.isConnected, true);

  // 新 handoff run 启动（resetOptimisticSteering(clientMessageId)）后，卡片平滑转为 settled。
  scope.resetOptimisticSteering('in-3');
  assert.equal(card.isConnected, true);
  assert.equal(card.classList.contains('is-settled'), true);
  assert.equal(card.querySelectorAll('.steer-reception-status')[0].textContent, 'reception.status_settled');
});
