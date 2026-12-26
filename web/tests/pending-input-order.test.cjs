const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function element(tag, className = '') {
  const node = {
    tag,
    id: '',
    className,
    hidden: false,
    disabled: false,
    dataset: {},
    style: { setProperty() {} },
    children: [],
    parent: null,
    get parentElement() { return this.parent; },
    classList: {
      toggle(name, force) {
        const names = node.className.split(/\s+/).filter(Boolean);
        const on = force === undefined ? !names.includes(name) : Boolean(force);
        node.className = [...names.filter(part => part !== name), ...(on ? [name] : [])].join(' ');
        return on;
      },
      contains(name) { return node.className.split(/\s+/).includes(name); },
    },
    setAttribute(name, value) { if (name === 'id') node.id = String(value); },
    append(...kids) {
      for (const kid of kids) {
        kid.parent = node;
        node.children.push(kid);
      }
    },
    before(kid) {
      const parent = node.parent;
      const index = parent.children.indexOf(node);
      kid.parent = parent;
      parent.children.splice(index, 0, kid);
    },
    querySelector(selector) {
      const want = selector.startsWith('.') ? selector.slice(1) : selector;
      const walk = current => {
        if (current.className.split(/\s+/).includes(want)) return current;
        for (const child of current.children) {
          const found = walk(child);
          if (found) return found;
        }
        return null;
      };
      for (const child of node.children) {
        const found = walk(child);
        if (found) return found;
      }
      return null;
    },
    addEventListener() {},
  };
  return node;
}

function controlOrder(root) {
  const ids = [];
  const walk = node => {
    if (node.id) ids.push(node.id);
    for (const child of node.children) walk(child);
  };
  walk(root);
  return ids.filter(id => ['pending-input-trigger', 'cancel', 'send'].includes(id));
}

function visibleControls(root) {
  const ids = [];
  const walk = (node, hidden) => {
    const concealed = hidden || node.hidden || node.classList.contains('hidden');
    if (!concealed && ['pending-input-trigger', 'cancel', 'send'].includes(node.id)) ids.push(node.id);
    for (const child of node.children) walk(child, concealed);
  };
  walk(root, false);
  return ids;
}

test('the queue stays left of both send and stop', () => {
  const actions = element('div', 'composer-actions');
  const submit = element('div', 'composer-submit');
  const cancel = element('button', 'send-button hidden');
  const send = element('button', 'send-button');
  cancel.id = 'cancel';
  send.id = 'send';
  submit.append(cancel, send);
  actions.append(submit);
  const state = { workbench: { methods: ['input.submit'] }, runActive: false };
  const scope = {
    state,
    composerGoalDraft: null,
    el: element,
    svgIcon: () => element('svg'),
    document: { addEventListener() {}, activeElement: null },
    CLATI18n: { attribute() {}, onChange() {}, msg: key => key },
    attachComposerPopup: () => ({ toggle() {}, close() {} }),
    clearRoundFollowups() {},
    rememberInputReferences() {},
    reconcileOptimisticSteering() {},
    inputPreviews: new Map(),
    dom: { send, cancel, prompt: { addEventListener() {} }, app: { dataset: {} } },
  };
  vm.runInNewContext(fs.readFileSync('web/pending-inputs.js', 'utf8'), scope);
  scope.installPendingInputs();
  scope.renderPendingInputs({ items: [{ id: 'q', phase: 'queued', version: 1 }], paused: false, interrupting: false });
  assert.deepEqual(controlOrder(actions), ['pending-input-trigger', 'cancel', 'send']);
  assert.deepEqual(visibleControls(actions), ['pending-input-trigger', 'send']);

  state.runActive = true;
  scope.syncInputSubmitButtons();
  assert.deepEqual(controlOrder(actions), ['pending-input-trigger', 'cancel', 'send']);
  assert.deepEqual(visibleControls(actions), ['pending-input-trigger', 'cancel']);
  assert.equal(send.classList.contains('is-interject'), false);

  // 运行中输入框有内容时，同一槽位从停止键 ■ 切换为向右插话箭头 →；清空后恢复为停止键。
  scope.dom.prompt.value = '帮我换个方案';
  scope.syncInputSubmitButtons();
  assert.deepEqual(visibleControls(actions), ['pending-input-trigger', 'send']);
  assert.equal(send.classList.contains('is-interject'), true);
  assert.equal(send.dataset.mode, 'interject');

  scope.dom.prompt.value = '   ';
  scope.syncInputSubmitButtons();
  assert.deepEqual(visibleControls(actions), ['pending-input-trigger', 'cancel']);
  assert.equal(send.classList.contains('is-interject'), false);
});

test('empty Enter promotes the first queued next-turn input to steering and echoes it', async () => {
  const rpcCalls = [];
  const echoed = [];
  const runStates = [];
  let releasePendingRefresh;
  const pendingInputStore = {
    items: [
      { id: 'already-step', version: 1, phase: 'queued', placement: 'next-step', prioritized: true, text: 'first' },
      { id: 'queued-head', version: 2, phase: 'queued', placement: 'next-turn', prioritized: false, text: 'follow up now' },
    ],
    paused: false,
    interrupting: false,
  };
  const scope = {
    Set,
    Map,
    Array,
    Promise,
    setTimeout,
    clearTimeout,
    state: {
      runActive: true,
      turnTarget: 'rpc-1:2',
      selectionGeneration: 7,
      draft: { sending: false, images: [] },
      switching: false,
      compactionActive: false,
      desktopUpdateLocked: false,
      composerDraftLoading: false,
      workbench: { methods: ['input.submit', 'input.interject'] },
    },
    dom: {
      prompt: { value: '' },
      'run-state': { dataset: {} },
    },
    pendingInputStore,
    pendingInputPopup: { classList: { contains: () => true } },
    pendingInputEditors: new Map(),
    pendingFileReferences: new Map(),
    composerScope: 'sess-1',
    composerReceiptIds: new Set(),
    borrowedConversation: null,
    supportsPendingInputs: () => true,
    composerOwns: owner => owner === 'sess-1',
    sessionSharesFor: () => [],
    pendingInputEditor: () => null,
    renderPendingInputPopup() {},
    renderPendingInputs(value) { Object.assign(pendingInputStore, value); },
    echoOptimisticSteering: (id, text) => echoed.push([id, text]),
    updateRunState: msg => {
      runStates.push(msg);
      scope.dom['run-state'].dataset.presentation = msg?.presentation || '';
    },
    inputText: key => ({ toString: () => key, presentation: 'input.' + key }),
    newOpaqueClientId: prefix => `${prefix}-op-1`,
    rpc: async (method, params) => {
      rpcCalls.push([method, params]);
      if (method === 'input.interject') return { outcome: 'queued' };
      if (method === 'input.pending') {
        if (releasePendingRefresh) {
          await new Promise(resolve => { releasePendingRefresh = resolve; });
        }
        return {
          items: [
            { id: 'already-step', version: 1, phase: 'queued', placement: 'next-step', prioritized: true, text: 'first' },
            { id: 'queued-head', version: 2, phase: 'queued', placement: 'next-step', prioritized: true, text: 'follow up now' },
          ],
          paused: false,
          interrupting: false,
        };
      }
      return {};
    },
  };
  vm.createContext(scope);
  vm.runInContext(fs.readFileSync('web/pending-input-actions.js', 'utf8'), scope);

  assert.equal(scope.promotePendingQueueHead(), true);
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));

  assert.equal(rpcCalls[0][0], 'input.interject');
  assert.equal(rpcCalls[0][1].id, 'queued-head');
  assert.equal(rpcCalls[0][1].version, 2);
  assert.equal(rpcCalls[0][1].expectedTurn, 'rpc-1:2');
  assert.deepEqual(echoed, [['queued-head', 'follow up now']]);
  assert.equal(runStates[0].presentation, 'input.interject_queued');

  // 全部队列均已是 next-step 后，再按空回车返回 false 不重复发 RPC
  assert.equal(scope.promotePendingQueueHead(), false);

  // 快速连按两次回车：若快照刷新仍在途，空回车会等待刷新后立刻升格新队首
  pendingInputStore.items = [];
  let finishRefresh;
  scope.rpc = async (method, params) => {
    rpcCalls.push([method, params]);
    if (method === 'input.pending') {
      return new Promise(resolve => { finishRefresh = resolve; });
    }
    return { outcome: 'queued' };
  };
  const refreshing = scope.refreshPendingInputs();
  assert.equal(scope.promotePendingQueueHead(), true);
  finishRefresh({
    items: [{ id: 'fresh-queued', version: 1, phase: 'queued', placement: 'next-turn', prioritized: false, text: 'fast double enter' }],
    paused: false,
    interrupting: false,
  });
  await refreshing;
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(rpcCalls.some(([method, params]) => method === 'input.interject' && params.id === 'fresh-queued'));
  scope.dismissAcceptedInputFeedback();
});
