const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function makeClassList() {
  const set = new Set();
  return {
    add: (...names) => names.forEach(n => set.add(n)),
    remove: (...names) => names.forEach(n => set.delete(n)),
    toggle: (name, force) => {
      if (force === undefined) {
        if (set.has(name)) { set.delete(name); return false; }
        set.add(name); return true;
      }
      if (force) set.add(name); else set.delete(name);
      return Boolean(force);
    },
    contains: name => set.has(name),
    toString: () => [...set].join(' '),
  };
}

function makeElement(tag, className = '', text = '') {
  const listeners = new Map();
  const children = [];
  const attrs = new Map();
  const node = {
    tagName: tag.toUpperCase(),
    className,
    classList: makeClassList(),
    dataset: {},
    style: { setProperty() {} },
    hidden: false,
    disabled: false,
    type: '',
    alt: '',
    src: '',
    textContent: typeof text === 'function' ? text() : String(text),
    children,
    parentNode: null,
    append(...items) {
      for (const item of items) {
        if (item == null) continue;
        item.parentNode = node;
        children.push(item);
      }
    },
    appendChild(item) { node.append(item); return item; },
    replaceChildren(...items) { children.length = 0; node.append(...items); },
    setAttribute(k, v) { attrs.set(k, String(v)); if (k === 'id') node.id = String(v); },
    getAttribute(k) { return attrs.get(k) ?? null; },
    removeAttribute(k) { attrs.delete(k); if (k === 'src') node.src = ''; },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatchEvent(event) {
      for (const fn of listeners.get(event.type) || []) fn(event);
    },
    click() {
      const event = { type: 'click', preventDefault() {}, stopPropagation() {} };
      node.dispatchEvent(event);
      if (typeof node.onclick === 'function') node.onclick(event);
    },
    focus() { node.focused = true; },
    querySelector(selector) { return node.querySelectorAll(selector)[0] || null; },
    querySelectorAll(selector) {
      const out = [];
      const match = el => {
        if (!el || !el.classList) return false;
        if (selector === '.message-attachment') return el.classList.contains('message-attachment');
        if (selector === '.message-attachment-preview') return el.classList.contains('message-attachment-preview');
        if (selector === '.context-resource-thumb') return el.classList.contains('context-resource-thumb');
        if (selector === '.context-resource-tile:not(.context-resource-more)') {
          return el.classList.contains('context-resource-tile') && !el.classList.contains('context-resource-more');
        }
        if (selector === '.context-resource-more') return el.classList.contains('context-resource-more');
        if (selector === '.context-resources-toggle') return el.classList.contains('context-resources-toggle');
        if (selector === '#context-resources .context-resources-toggle') return el.classList.contains('context-resources-toggle');
        if (selector === '#context-resources .context-resource-more') return el.classList.contains('context-resource-more');
        return false;
      };
      const walk = cur => {
        for (const child of cur.children || []) {
          if (match(child)) out.push(child);
          walk(child);
        }
      };
      walk(node);
      return out;
    },
  };
  if (className) className.split(/\s+/).filter(Boolean).forEach(n => node.classList.add(n));
  return node;
}

function makeSourceAttachment(index, { loaded = true, unavailable = false, displayName = '' } = {}) {
  const card = makeElement('button', 'message-attachment');
  if (displayName) card.dataset.displayName = displayName;
  if (unavailable) card.classList.add('is-unavailable');
  const img = makeElement('img', loaded ? 'message-attachment-preview' : 'message-attachment-preview is-loading');
  if (loaded) img.src = `blob:img-${index}`;
  card.append(img);
  card.clicked = 0;
  card.addEventListener('click', () => { card.clicked += 1; });
  return { card, img };
}

function loadResourcesShell() {
  const target = makeElement('section', 'context-resources');
  target.id = 'context-resources';
  const transcript = makeElement('div', 'transcript');
  const lightboxCalls = [];
  const blobs = new WeakMap();
  const byId = new Map([['context-resources', target]]);
  const scope = {
    console,
    WeakMap,
    Map,
    Set,
    String,
    Boolean,
    Array,
    Math,
    dom: { transcript },
    state: { sessionId: 'sess-1' },
    transcriptImageBlobs: blobs,
    CLATI18n: {
      msg: (key, args = {}) => `${key}:${JSON.stringify(args)}`,
      attribute: (node, name, fn) => node.setAttribute(name, fn()),
      bind: (node, prop, fn) => { node[prop] = fn(); },
    },
    el: makeElement,
    svgIcon: name => makeElement('svg', `icon-${name}`),
    shellText: (key, args = {}) => `${key}:${JSON.stringify(args)}`,
    shellButton: (id, icon, label, action) => {
      const btn = makeElement('button', 'shell-button', label);
      btn.id = id;
      btn.append(makeElement('svg', `icon-${icon}`), makeElement('span', 'shell-label', label));
      btn.addEventListener('click', action);
      byId.set(id, btn);
      return btn;
    },
    document: {
      getElementById: id => byId.get(id) || null,
      querySelector: sel => target.querySelector(sel),
    },
    openImageLightbox: (img, options) => lightboxCalls.push({ img, options }),
    builtinReady: () => true,
    builtinUnavailableReason: () => '',
  };
  vm.createContext(scope);
  const src = fs.readFileSync('web/workbench-shell.js', 'utf8');
  const start = src.indexOf('const CONTEXT_RESOURCE_COLLAPSE_LIMIT');
  const end = src.indexOf('function createShellComposer(');
  assert.ok(start >= 0 && end > start, 'unable to slice refreshShellResources');
  vm.runInContext(src.slice(start, end), scope);
  return { scope, target, transcript, lightboxCalls, blobs };
}

test('contextResourceLayout picks balanced grid modes for 1, 2, 4 and 3+/5+ images', () => {
  const { scope } = loadResourcesShell();
  assert.equal(scope.contextResourceLayout(1), 'single');
  assert.equal(scope.contextResourceLayout(2), 'pair');
  assert.equal(scope.contextResourceLayout(3), 'grid');
  assert.equal(scope.contextResourceLayout(4), 'quad');
  assert.equal(scope.contextResourceLayout(5), 'grid');
  assert.equal(scope.contextResourceLayout(9), 'grid');
});

test('refreshShellResources renders quad thumbnails, syncs in place, and expands/collapses overflow', () => {
  const { scope, target, transcript, lightboxCalls, blobs } = loadResourcesShell();

  // 空会话隐藏资料区
  scope.refreshShellResources();
  assert.equal(target.hidden, true);

  // 4 张图采用 2×2 平衡网格，未加载图后补完成时原地同步不重建按钮
  const items = [1, 2, 3, 4].map(i => makeSourceAttachment(i, {
    loaded: i !== 4,
    displayName: `shot-${i}.png`,
  }));
  items.forEach(item => transcript.append(item.card));
  blobs.set(items[0].img, { type: 'image/png', id: 1 });
  scope.refreshShellResources();

  assert.equal(target.hidden, false);
  const grid = target.children[1];
  assert.equal(grid.dataset.layout, 'quad');
  const firstTile = grid.children[0];
  const fourthTile = grid.children[3];
  assert.equal(fourthTile.classList.contains('is-loading'), true);
  assert.equal(firstTile.getAttribute('aria-label'), 'shot-1.png');

  // 第 4 张图加载完成后原地同步，DOM 节点引用不变
  items[3].img.src = 'blob:img-4';
  items[3].img.classList.remove('is-loading');
  scope.refreshShellResources();
  assert.strictEqual(target.children[1].children[3], fourthTile);
  assert.equal(fourthTile.classList.contains('is-loading'), false);
  assert.equal(fourthTile.querySelector('.context-resource-thumb').src, 'blob:img-4');

  // 点击缩略图在当前资料网格内打开灯箱并传递 blob
  firstTile.click();
  assert.equal(lightboxCalls.length, 1);
  assert.equal(lightboxCalls[0].options.navSelector, '.context-resource-thumb');
  assert.strictEqual(lightboxCalls[0].options.rail, grid);
  assert.deepEqual(blobs.get(lightboxCalls[0].img), { type: 'image/png', id: 1 });

  // 超过 9 张时默认折叠为最新 8 张 + "+N" 瓦片，展开/收起可切换并保持焦点
  for (let i = 5; i <= 11; i++) {
    transcript.append(makeSourceAttachment(i).card);
  }
  scope.refreshShellResources();
  const collapsedGrid = target.children[1];
  assert.equal(collapsedGrid.dataset.layout, 'grid');
  assert.equal(collapsedGrid.children.length, 9);
  const more = collapsedGrid.querySelector('.context-resource-more');
  assert.equal(more.textContent, '+3');

  more.click();
  assert.equal(target.children[1].children.length, 11);
  const collapse = target.querySelector('.context-resources-toggle');
  assert.ok(collapse && collapse.focused);

  collapse.click();
  assert.equal(target.children[1].children.length, 9);
  assert.equal(target.querySelector('.context-resource-more').focused, true);

  // 切换会话后自动重置展开态并隐藏空区
  scope.state.sessionId = 'sess-2';
  transcript.replaceChildren();
  scope.refreshShellResources();
  assert.equal(target.hidden, true);
});

test('draft composer thumbnails open lightbox with attachment rail navigation and copy blob binding', () => {
  const appSrc = fs.readFileSync('web/app.js', 'utf8');
  const start = appSrc.indexOf('function createDraftPreviewButton(');
  const end = appSrc.indexOf('function renderDraft(');
  assert.ok(start >= 0 && end > start, 'missing createDraftPreviewButton helper');

  const rail = makeElement('div', 'attachment-rail');
  const blobs = new WeakMap();
  const opened = [];
  const scope = {
    dom: { 'attachment-rail': rail },
    transcriptImageBlobs: blobs,
    CLATI18n: {
      msg: (key, args = {}) => `${key}:${JSON.stringify(args)}`,
      attribute: (node, name, fn) => node.setAttribute(name, fn()),
      bind: (node, prop, fn) => { node[prop] = fn(); },
    },
    el: makeElement,
    openImageLightbox: (img, options) => opened.push({ img, options }),
  };
  vm.createContext(scope);
  vm.runInContext(appSrc.slice(start, end), scope);

  const webpFile = { name: 'pasted.webp', type: 'image/webp' };
  const button = scope.createDraftPreviewButton({
    name: 'pasted.webp',
    url: 'blob:draft-1',
    file: webpFile,
  });
  assert.equal(button.type, 'button');
  assert.ok(button.getAttribute('aria-label').includes('pasted.webp'));
  const thumb = button.children[0];
  assert.equal(thumb.src, 'blob:draft-1');
  assert.equal(thumb.alt, '');
  assert.strictEqual(blobs.get(thumb), webpFile);

  button.click();
  assert.equal(opened.length, 1);
  assert.strictEqual(opened[0].img, thumb);
  assert.strictEqual(opened[0].options.rail, rail);
  assert.equal(opened[0].options.navSelector, '.attachment-thumb');

  // 确认 transcriptImagePng 支持 WebP 转 PNG，且 clearDraft/removeDraftImage 会安全关闭已撤销图片的灯箱
  assert.match(appSrc, /\['image\/jpeg',\s*'image\/webp'\]\.includes\(blob\?\.type\)/);
  assert.match(appSrc, /closeLightboxIfShowing\(image\.url\);/);
});
