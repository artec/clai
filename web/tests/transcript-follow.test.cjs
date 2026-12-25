const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const appSource = fs.readFileSync('web/app.js', 'utf8').replace(/\r\n/g, '\n');

function loadAppFunctions(scope, start, end) {
  const from = appSource.indexOf(start);
  assert.notEqual(from, -1, start);
  const to = appSource.indexOf(end, from + start.length);
  assert.notEqual(to, -1, end);
  vm.runInContext(appSource.slice(from, to), scope);
}

function fixture() {
  class Viewport extends EventTarget {
    dataset = {};
    clientHeight = 400;
    scrollHeight = 1200;
    fractionalExtent = 0;
    #top = 800;
    get scrollTop() { return this.#top; }
    set scrollTop(top) {
      this.#top = Math.max(0, Math.min(top, this.scrollHeight - this.clientHeight + this.fractionalExtent));
    }
  }
  const viewport = new Viewport();
  const frames = new Map();
  let nextFrame = 0;
  const scope = {
    requestAnimationFrame(callback) { frames.set(++nextFrame, callback); return nextFrame; },
    cancelAnimationFrame(id) { frames.delete(id); },
    getComputedStyle(node) { return node.style; },
  };
  vm.createContext(scope);
  vm.runInContext(fs.readFileSync('web/navigation-help.js', 'utf8'), scope);
  const follow = scope.createTranscriptFollow(viewport, () => {});
  return {
    viewport, follow, scope,
    frame() { for (const [id, callback] of [...frames]) { frames.delete(id); callback(); } },
    scroll(top) { viewport.scrollTop = top; viewport.dispatchEvent(new Event('scroll')); },
    wheel(deltaY, target = viewport) {
      const event = Object.assign(new Event('wheel'), { deltaY, deltaX: 0 });
      Object.defineProperty(event, 'target', { value: target });
      viewport.dispatchEvent(event);
    },
  };
}

test('a small upward wheel gesture releases follow before queued output can scroll', () => {
  const { viewport, follow, frame, scroll, wheel } = fixture();
  follow.schedule();
  wheel(-4);
  viewport.scrollHeight += 12;
  frame(); // The browser has yet to apply the wheel movement.
  assert.equal(viewport.scrollTop, 800);
  scroll(796);
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 796);

  scroll(809);
  assert.equal(follow.isPinned(), false);
  scroll(812);
  assert.equal(follow.isPinned(), true);
  viewport.scrollHeight += 10;
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 822);
});

test('following reaches the actual end when the exposed scroll range is rounded down', () => {
  const { viewport, follow, frame } = fixture();
  viewport.scrollHeight += 20;
  viewport.fractionalExtent = 0.5;
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 820.5);
});

test('a position change before the scroll event releases follow, while layout clamping preserves it', () => {
  const { viewport, follow, frame, scroll } = fixture();
  viewport.scrollTop = 798;
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 798);
  assert.equal(follow.isPinned(), false);

  follow.resume();
  viewport.scrollHeight = 1100;
  scroll(815); // Simulate the browser clamping after a round collapses.
  assert.equal(follow.isPinned(), true);
  viewport.scrollHeight += 20;
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 720);
});

test('rendering that momentarily clamps the viewport does not stop following live output', () => {
  const { viewport, follow, frame, scroll } = fixture();
  viewport.scrollHeight = 1140;
  viewport.scrollTop = 800; // The browser clamps the old bottom as content shrinks.
  viewport.scrollHeight = 1220; // New output arrives before the scroll event is delivered.
  scroll(viewport.scrollTop);
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 820);
});

test('layout is corrected before paint and late browser adjustments keep following', () => {
  const { viewport, follow, frame, scroll, wheel } = fixture();
  viewport.scrollHeight += 40;
  follow.syncLayout();
  assert.equal(viewport.scrollTop, 840);

  frame();
  // The previous layout's scroll position can arrive after the next animation callback.
  scroll(833);
  assert.equal(follow.isPinned(), true);
  frame();
  assert.equal(viewport.scrollTop, 840);

  scroll(820);
  assert.equal(follow.isPinned(), false);
  follow.resume();
  follow.syncLayout();
  wheel(-4);
  scroll(836);
  frame();
  assert.equal(viewport.scrollTop, 836);
  assert.equal(follow.isPinned(), false);
});

test('a shrinking composer and first reply can preserve the full scroll range without releasing follow', async () => {
  const { viewport, scope, follow, frame, scroll, send } = composerFixture(true);
  scope.findActive = false;
  await send();
  const frames = new Map();
  const composer = {};
  const seat = { style: {
    getPropertyValue() { return '150px'; },
    setProperty(_name, value) {
      viewport.scrollHeight += Number.parseInt(value, 10) - 150;
      viewport.scrollTop = viewport.scrollTop; // Clamp to the temporarily shorter transcript.
    },
  } };
  scope.dom['message-map-track'] = {};
  scope.document.querySelector = selector => selector === '.conversation' ? seat : composer;
  scope.ResizeObserver = class {
    constructor(callback) { this.callback = callback; }
    observe(target) { frames.set(target, this.callback); }
  };
  scope.renderMapWindow = () => {};
  loadAppFunctions(scope, 'const composerSeat =', 'function openImagePicker()');
  frames.get(composer)([{ contentRect: { height: 145 } }]);
  assert.equal(viewport.scrollTop, 795);
  viewport.scrollHeight += 5; // The first assistant update replaces the lost height.
  scroll(viewport.scrollTop);
  scope.scrollIfFollowing();
  frame();
  assert.equal(viewport.scrollTop, 800);
  assert.equal(follow.isPinned(), true);
  viewport.scrollHeight += 36;
  scope.scrollIfFollowing();
  frame();
  assert.equal(viewport.scrollTop, 836);
});

test('a layout change that puts the reader at the bottom does not resume paused follow', () => {
  const { viewport, follow, frame, scroll } = fixture();
  scroll(600);
  viewport.scrollHeight = 1010;
  scroll(610); // Layout shifts the reading anchor onto the new bottom.
  viewport.scrollHeight += 20;
  follow.schedule();
  frame();
  assert.equal(viewport.scrollTop, 610);
});

test('scrolling inside tool output leaves the transcript following until the gesture reaches it', () => {
  const { viewport, follow, wheel } = fixture();
  const tool = { parentElement: viewport, scrollTop: 10, style: { overflowY: 'auto' } };
  wheel(-4, tool);
  assert.equal(follow.isPinned(), true);
  tool.scrollTop = 0;
  wheel(-4, tool);
  assert.equal(follow.isPinned(), false);
});

function composerFixture(modern, running = false) {
  const view = fixture();
  const { scope, viewport, follow } = view;
  Object.assign(scope, {
    transcriptFollow: follow, syncHistoryNavigation() {},
    context: { isActive: () => true },
    state: { selectionGeneration: 1, runActive: running, turnTarget: running ? 'turn-1' : null, draft: { images: [], queuedClientMessageId: null } },
    dom: { prompt: { value: 'A new question' }, 'transcript-scroll': viewport },
    document: { getElementById: () => ({ classList: { contains: () => true } }) },
    composerScope: 'session', composerOwns: owner => owner === scope.composerScope,
    composerOwnerAliases: new Map(), pendingFileReferences: new Map(),
    supportsPendingInputs: () => modern,
    borrowedConversation: null, sessionSharesFor: () => [],
    newOpaqueClientId: purpose => purpose + '-id',
    composerSubmissionParams: text => ({ text }),
    bindFileReferenceSubmission() {}, renderSessionShareDraft() {}, renderDraft() {},
    rememberSubmittedInput() {}, clearOwnedSubmittedText() {}, showAcceptedInputFeedback() {},
    persistComposerSubmission() {}, finishComposerSubmission() {}, clearOwnedComposerImages() {},
    echoOptimisticSteering() {}, recoverComposerSubmission() {},
    composerReceiptIds: new Set(),
    rpc: async () => ({ outcome: 'queued' }),
  });
  loadAppFunctions(scope, 'function isFollowingLatest()', 'function syncHistoryStatus()');
  loadAppFunctions(scope, 'async function submitConfiguredPrompt(', 'function settleQueuedDraft(');
  vm.runInContext(fs.readFileSync('web/pending-input-actions.js', 'utf8'), scope);
  return { ...view, send: () => scope.submitConfiguredPrompt(scope.state.runActive, scope.state.turnTarget) };
}

test('sending a new question resumes following even when reading earlier messages', async () => {
  for (const modern of [true, false]) {
    const { viewport, follow, scroll, frame, send } = composerFixture(modern);
    scroll(600);
    viewport.scrollHeight += 20;
    await send();
    assert.equal(viewport.scrollTop, 820);
    viewport.scrollHeight += 20;
    follow.schedule();
    frame();
    assert.equal(viewport.scrollTop, 840);
  }
});

test('an interjection or a later manual scroll keeps the chosen reading position', async () => {
  const interjection = composerFixture(true, true);
  interjection.scroll(600);
  await interjection.send();
  assert.equal(interjection.viewport.scrollTop, 600);

  const { scope, viewport, scroll, send } = composerFixture(true);
  scroll(600);
  let accept;
  scope.rpc = () => new Promise(resolve => { accept = resolve; });
  const sending = send();
  scroll(500);
  accept({ outcome: 'queued' });
  await sending;
  assert.equal(viewport.scrollTop, 500);
});

test('live status text updates and hidden node insertions keep auto-follow pinned against WebKit scroll clamps', () => {
  const { viewport, follow, frame, scroll, wheel } = fixture();

  // 模拟隐藏工具节点与底部实时状态文本刷新触发 syncLayout：即使 WebKit 随后回弹 40px，仍保持贴底不跳脱。
  follow.syncLayout();
  assert.equal(viewport.scrollTop, 800);
  scroll(760);
  assert.equal(follow.isPinned(), true, 'transient clamp within layoutFrames window must not unpin');
  frame();
  assert.equal(viewport.scrollTop, 800, 'follow snaps back to latest before paint');
  frame();

  // 真实向上滚轮仍立刻退出贴底，绝不与用户抢滚动权。
  follow.syncLayout();
  wheel(-6);
  scroll(794);
  frame();
  assert.equal(follow.isPinned(), false, 'genuine upward wheel still pauses auto-follow immediately');
  assert.equal(viewport.scrollTop, 794);
});
