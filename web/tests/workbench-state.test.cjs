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
