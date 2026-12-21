const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function registry(window) {
  const context = vm.createContext(window ? { window } : {});
  vm.runInContext(fs.readFileSync('web/workbench-state.js', 'utf8'), context);
  return context.CLATWorkbenchState;
}

test('Host activation can distinguish an unloaded workbench from an empty ready composer', () => {
  const state = registry();
  assert.equal(state.hasOwners(), false, 'zero registered owners is not a safe empty draft');
  const dispose = state.register('project', () => ({text:false}));
  assert.equal(state.hasOwners(), true);
  assert.equal(state.hasUnsavedWork('host'), false);
  dispose();
  assert.equal(state.hasOwners(), false);
});

test('native navigation sees inactive owners and pending non-text work', () => {
  const state = registry();
  state.register('visible-project', () => ({ text: false }));
  const hidden = { text: true };
  state.register('inactive-project', () => hidden);
  assert.equal(state.hasUnsavedWork(), true);
  hidden.text = false;
  assert.equal(state.hasUnsavedWork(), false);
  for (const key of ['images', 'submitting', 'composing']) {
    hidden[key] = true;
    assert.equal(state.hasUnsavedWork(), true, key);
    hidden[key] = false;
  }
});

test('installation preflight rejects hidden work before any project takes the input lock', () => {
  const window = new EventTarget();
  const state = registry(window);
  const hidden = { busy: true };
  state.register('hidden-project', () => hidden);
  let locked = false;
  window.addEventListener('clat-desktop-install-lock', event => {
    if (!event.defaultPrevented) locked = true;
  });
  assert.equal(window.dispatchEvent(new Event('clat-desktop-install-lock', { cancelable: true })), false);
  assert.equal(locked, false);
  hidden.busy = false;
  assert.equal(window.dispatchEvent(new Event('clat-desktop-install-lock', { cancelable: true })), true);
  assert.equal(locked, true);
});

test('a stale disposer cannot remove a replacement and failed reads fail closed', () => {
  const state = registry();
  const dispose = state.register('project', () => ({ text: false }));
  state.register('project', () => ({ text: true }));
  dispose();
  assert.equal(state.hasUnsavedWork(), true);
  state.register('project', () => { throw new Error('owner unavailable'); });
  assert.equal(state.snapshot().unavailable, true);
});

test('Inspector separator takes focus on press and saves resets by keyboard and double click', () => {
  const listeners = {}, state = { inspectorWidth: 400 };
  let focused = false, saved;
  const handle = {
    setAttribute() {}, setPointerCapture() {}, focus() { focused = true; },
    addEventListener(key, listener) { listeners[key] = listener; },
  };
  const app = { clientWidth: 1440, dataset: {}, append() {}, style: { setProperty() {} },
    getBoundingClientRect: () => ({ right: 1440 }) };
  vm.runInNewContext(fs.readFileSync('web/workbench-resize.js', 'utf8') + '\ninstallInspectorResize()', {
    state, dom: { app }, el: () => handle, CLATI18n: { attribute() {} },
    INSPECTOR_DRAWER_BREAKPOINT: 1180, DEFAULT_INSPECTOR_WIDTH: 320,
    viewListPreferences: { read: () => false },
    savePresentationPreference() { saved = state.inspectorWidth; },
  });
  listeners.pointerdown({ button: 0, clientX: 1040, preventDefault() {} });
  listeners.pointerup();
  assert.equal(focused, true);
  const press = key => listeners.keydown({ key, preventDefault() {} });
  press('Home');
  assert.equal(saved, 320);
  press('ArrowLeft');
  assert.ok(saved > 320);
  listeners.dblclick();
  assert.equal(saved, 320);
});

test('对话页左项目列表拖动范围钳制在 260~360，松开保存，双击与 Home 复位到 280，并同步全局 CSS 变量与右栏刷新', () => {
  const listeners = {}, attrs = {}, props = {};
  const state = { sidebarWidth: 280, inspectorWidth: 320 };
  let focused = false, savedCount = 0, savedWidth, inspectorRefreshes = 0;
  const handle = {
    setAttribute(key, value) { attrs[key] = value; },
    setPointerCapture() {},
    focus() { focused = true; },
    addEventListener(key, listener) { listeners[key] = listener; },
  };
  const app = {
    clientWidth: 1440,
    dataset: {},
    append() {},
    style: { setProperty(key, value) { props[key] = value; } },
    getBoundingClientRect: () => ({ left: 0, right: 1440 }),
  };
  vm.runInNewContext(fs.readFileSync('web/workbench-resize.js', 'utf8') + '\ninstallSidebarResize(onResize)', {
    state, dom: { app }, el: () => handle, CLATI18n: { attribute() {} },
    DEFAULT_SIDEBAR_WIDTH: 280, MIN_SIDEBAR_WIDTH: 260, MAX_SIDEBAR_WIDTH: 360,
    savePresentationPreference() { savedCount++; savedWidth = state.sidebarWidth; },
    onResize() { inspectorRefreshes++; },
  });
  assert.equal(props['--sidebar-width'], '280px');
  assert.equal(attrs['aria-valuemin'], '260');
  assert.equal(attrs['aria-valuemax'], '360');
  assert.equal(attrs['aria-valuenow'], '280');

  // 拖动超过上限会被钳制在 360，且拖动过程中不落盘、标记 resizing 状态
  const beforeDrag = inspectorRefreshes;
  listeners.pointerdown({ button: 0, clientX: 338, pointerId: 1, preventDefault() {} });
  assert.equal(focused, true);
  assert.equal(app.dataset.sidebarResizing, 'true');
  listeners.pointermove({ clientX: 520 });
  assert.equal(state.sidebarWidth, 360);
  assert.equal(props['--sidebar-width'], '360px');
  assert.equal(attrs['aria-valuenow'], '360');
  assert.equal(savedCount, 0);
  assert.ok(inspectorRefreshes > beforeDrag);
  // 拖动低于下限会被钳制在 260
  listeners.pointermove({ clientX: 120 });
  assert.equal(state.sidebarWidth, 260);
  assert.equal(props['--sidebar-width'], '260px');
  // 松开后清除 resizing 标记并保存
  listeners.pointermove({ clientX: 380 });
  listeners.pointerup();
  assert.equal(app.dataset.sidebarResizing, undefined);
  assert.equal(savedCount, 1);
  assert.equal(savedWidth, 322);

  // 方向键 ±24，双击与 Home 回到默认 280
  const press = key => listeners.keydown({ key, preventDefault() {} });
  press('ArrowRight');
  assert.equal(savedWidth, 346);
  press('ArrowLeft');
  assert.equal(savedWidth, 322);
  press('Home');
  assert.equal(savedWidth, 280);
  press('ArrowRight');
  assert.equal(savedWidth, 304);
  listeners.dblclick();
  assert.equal(savedWidth, 280);
  assert.equal(props['--sidebar-width'], '280px');
});

test('左列表拖动手柄无可见竖线、仅改光标，且工作区项目文件页同步跟随 --current-sidebar', () => {
  const css = fs.readFileSync('web/workbench.css', 'utf8');
  const rule = css.match(/\.sidebar-resize\s*\{([^}]+)\}/);
  assert.ok(rule, '缺少 .sidebar-resize 样式');
  assert.match(rule[1], /cursor:\s*col-resize/);
  assert.match(rule[1], /background:\s*transparent/);
  assert.doesNotMatch(css, /\.sidebar-resize:(hover|focus-visible|active)\b/);
  assert.match(css, /\.workspace-tool-host\s*>\s*\.dev-editor\s*\{\s*--editor-sidebar:\s*var\(--current-sidebar\);?\s*\}/);

  const appSrc = fs.readFileSync('web/app.js', 'utf8');
  assert.match(appSrc, /DEFAULT_SIDEBAR_WIDTH\s*=\s*280/);
  assert.match(appSrc, /MIN_SIDEBAR_WIDTH\s*=\s*260/);
  assert.match(appSrc, /MAX_SIDEBAR_WIDTH\s*=\s*360/);
  assert.match(appSrc, /sidebarWidth:\s*state\.sidebarWidth/);
  assert.match(appSrc, /dom\.app\.style\.setProperty\('--sidebar-width',\s*state\.sidebarWidth\s*\+\s*'px'\)/);
});
