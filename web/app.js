/* CLAT web workbench — a thin projection of Application/RPC/SSE facts.
 *
 * Browser persistence contains presentation preferences and unsent composer
 * drafts. Authentication uses a private HttpOnly browser session.
 * Local requests enter through the host protocol trust fence. Session content, run state, permission mode, model and MCP
 * state are rebuilt from serve. Dynamic model/tool text is written through
 * text nodes and DOM construction; this file never uses innerHTML.
 */

'use strict';

const PRESENTATION_KEY = 'clat.presentation.v1';
const AUTH_KEY = 'clat.auth.v1';
const MOBILE_BREAKPOINT = 760;
const INSPECTOR_DRAWER_BREAKPOINT = 1180;
const DEFAULT_SIDEBAR_WIDTH = 280;
const MIN_SIDEBAR_WIDTH = 260;
const MAX_SIDEBAR_WIDTH = 360;
const DEFAULT_INSPECTOR_WIDTH = 320;
const MAP_ITEM_HEIGHT = 9;
const MAP_FULL_RENDER_LIMIT = 120;
const MAP_OVERSCAN = 12;
const requestedWorkspace = context.route === 'default' ? null : context.route;
const workspacePrefix = requestedWorkspace === null ? '' : '/workspace/' + (
  /^(default|[a-f0-9-]{36})$/.test(requestedWorkspace) ? requestedWorkspace : 'invalid'
);

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) CLATI18n.bind(node, "textContent", typeof text === "function" ? text : () => text);
  return node;
}

// A deliberately small Markdown surface: no raw HTML, remote images, or
// arbitrary URL schemes. The DOM is assembled from text nodes only.
const INLINE_MARKDOWN = /(`[^`\n]+`|\*\*[^*\n]+\*\*|__[^_\n]+__|~~[^~\n]+~~|\*[^*\n]+\*|_[^_\n]+_|\[[^\]\n]+\]\((?:<[^<>\n]+>|(?:[^\s()\n]|\([^\s()\n]*\))+)\))/g;
const URL_TEXT = /[^\s<>"`“”‘’，。；、！？（）【】]/.source;
const REPLY_REFERENCES = [
  `https?://${URL_TEXT}+`,
  String.raw`(?:localhost|127\.0\.0\.1|\[::1\]):\d{1,5}(?![\p{L}\p{N}])(?:[/#?]${URL_TEXT}*)?`,
  /(?:file:\/\/|[a-z]:[\\/]|\.{1,2}[\\/]|\/|[\p{L}\p{N}_.-]+[\\/])[\p{L}\p{N}\p{M}._%+~@\\/:#-]+/u.source,
];
const REPLY_REFERENCE_MARKDOWN = new RegExp(
  String.raw`(^|[^\p{L}\p{N}_@/\\:])(${REPLY_REFERENCES.join('|')})`, 'giu',
);

// Keep Markdown syntax out of the Unicode reference regexp: system macOS
// JavaScriptCore can misparse the combined alternatives even when newer WebKit
// passes. Merge independent scans, preferring complete syntax at equal starts.
function* inlineMarkdownTokens(text, replyLinks) {
  const syntax = text.matchAll(INLINE_MARKDOWN);
  const references = replyLinks ? text.matchAll(REPLY_REFERENCE_MARKDOWN) : null;
  let nextSyntax = syntax.next(), nextReference = references?.next() ?? {done:true};
  let covered = 0;
  while (!nextSyntax.done || !nextReference.done) {
    const referenceStart = nextReference.done ? Infinity
      : nextReference.value.index + nextReference.value[1].length;
    const implicit = nextSyntax.done || referenceStart < nextSyntax.value.index;
    const match = implicit ? nextReference.value : nextSyntax.value;
    const index = implicit ? referenceStart : match.index;
    const token = implicit ? trimReplyReference(match[2]) : match[0];
    if (implicit) nextReference = references.next();
    else nextSyntax = syntax.next();
    if (index < covered) continue;
    covered = index + token.length;
    yield {index, token, implicit};
  }
}

// File operations always go through the project editor's path fence.
function localMarkdownTarget(destination, decode) {
  if (!destination || /^[\\/]{2}/.test(destination)) return null;
  let value, fragment;
  try {
    if (/^file:\/\//i.test(destination)) {
      const url = new URL(destination);
      if (url.host && url.host !== 'localhost') return null;
      value = decodeURIComponent(url.pathname).replace(/^\/(?=[a-z]:\/)/i, '');
      fragment = url.hash;
    } else {
      const hash = decode ? destination.indexOf('#') : destination.search(/#L\d+(?:-L\d+)?$/i);
      value = hash < 0 ? destination : destination.slice(0, hash);
      fragment = hash < 0 ? '' : destination.slice(hash);
      if (decode) value = decodeURIComponent(value);
    }
  } catch (_) { return null; }
  if (!value || /[\u0000-\u001f\u007f]/.test(value) || /^[\\/]{2}/.test(value)) return null;
  const suffix = /:(\d+)(?::\d+)?$/.exec(value);
  if (suffix) value = value.slice(0, suffix.index);
  value = value.replace(/\\/g, '/');
  if (!value || (!/^[a-z]:\//i.test(value) && /^[a-z][a-z0-9+.-]*:/i.test(value))) return null;
  const line = Number(/^#L(\d+)(?:-L\d+)?$/i.exec(fragment)?.[1] ?? suffix?.[1]);
  return {path:value, line:Number.isSafeInteger(line) && line > 0 ? line : null};
}

function localMarkdownPath(value, projectRoot) {
  const root = projectRoot.replace(/\\/g, '/').replace(/\/+$/, '');
  const windows = /^[a-z]:/i.test(root);
  const native = path => windows ? path.replace(/\//g, '\\') : path;
  const absolute = value.startsWith('/') || /^[a-z]:\//i.test(value);
  if (absolute) {
    const compare = windows ? s => s.toLowerCase() : s => s;
    if (!compare(value).startsWith(compare(root + '/'))) return { relative: null, absolute: native(value) };
    value = value.slice(root.length + 1);
  }
  const parts = [];
  for (const part of value.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') { if (!parts.length) return null; parts.pop(); }
    else parts.push(part);
  }
  if (!parts.length) return null;
  const relative = parts.join('/');
  return { relative, absolute: native(root + '/' + relative) };
}

const pendingMarkdownFiles = new Map();
let markdownFileCheckScheduled = false, validatingMarkdownFiles = false;

function scheduleMarkdownFileCheck() {
  if (markdownFileCheckScheduled || !pendingMarkdownFiles.size) return;
  markdownFileCheckScheduled = true;
  queueMicrotask(() => {
    markdownFileCheckScheduled = false;
    void verifyMarkdownFiles();
  });
}

function localMarkdownReference(label, target, projectRoot, {implicit, code, direct}) {
  const placeholder = el(code ? 'code' : 'span', '', label);
  if (pendingMarkdownFiles.size >= 512) return placeholder;
  pendingMarkdownFiles.set(placeholder, {label, target, projectRoot, implicit, code, direct});
  scheduleMarkdownFileCheck();
  return placeholder;
}

async function verifyMarkdownFiles() {
  const root = state.workbench?.project?.root;
  if (!root || validatingMarkdownFiles || !pendingMarkdownFiles.size) return;
  validatingMarkdownFiles = true;
  const paths = new Map();
  try {
    for (const [placeholder, reference] of pendingMarkdownFiles) {
      if (!placeholder.isConnected || (reference.projectRoot && reference.projectRoot !== root)) continue;
      const path = localMarkdownPath(reference.target.path, root);
      if (!path) continue;
      const replace = () => {
        if (placeholder.isConnected && root === state.workbench?.project?.root) {
          placeholder.replaceWith(localMarkdownLink(reference, path, root));
        }
      };
      if (!path.relative) {
        // An explicit external path can be copied as written. It receives no project lookup.
        if (!reference.implicit) replace();
        continue;
      }
      if (!paths.has(path.relative)) paths.set(path.relative, []);
      paths.get(path.relative).push(replace);
    }
    pendingMarkdownFiles.clear();
    const entries = [...paths.keys()];
    for (let index = 0; index < entries.length && root === state.workbench?.project?.root; index += 64) {
      const requested = entries.slice(index, index + 64);
      const result = await rpc('files.resolve', {paths:requested});
      for (const path of requested) {
        if (result.paths?.includes(path)) for (const replace of paths.get(path)) replace();
      }
    }
  } catch (_) { /* Leave unverified references as ordinary text. */ }
  finally {
    validatingMarkdownFiles = false;
    scheduleMarkdownFileCheck();
  }
}

function localMarkdownLink({label, target, code, direct}, path, root) {
  const node = markdownActionLink(label, 'markdown-file-link', code, direct && 'file');
  const canOpen = () => path.relative && root === state.workbench?.project?.root && devAvailable();
  const openFile = () => {
    if (!canOpen()) { updateRunState(CLATI18n.msg('web.local_link_unavailable')); return; }
    node.closest('.user-message-reader[open]')?.close();
    document.getElementById('files-open').click();
    return developmentEditor?.openFile(path.relative, {fixed:true, line:target.line});
  };
  const items = () => root === state.workbench?.project?.root ? [
    {key:'open_file',icon:'open',disabled:!canOpen(),run:openFile},
    {key:'copy_absolute_path',icon:'copy',run:()=>copyMarkdownReference(path.absolute)},
    {key:'copy_path',icon:'copy',disabled:!path.relative,run:()=>copyMarkdownReference(path.relative)},
  ] : [];
  node.title = target.line ? path.absolute + ':' + target.line : path.absolute;
  setMarkdownLinkActions(node, items, direct ? openFile : null);
  return node;
}

function markdownActionLink(label, className, code, icon) {
  const node = el('button', className);
  node.type = 'button';
  if (icon) node.append(svgIcon(icon));
  node.append(el(code ? 'code' : 'span', '', label));
  return node;
}

function setMarkdownLinkActions(node, getItems, primary) {
  node.setAttribute('aria-haspopup', 'menu');
  const menu = event => {
    const items = getItems();
    if (!items.length) { updateRunState(CLATI18n.msg('web.local_link_unavailable')); return; }
    node.dispatchEvent(new Event('clat:transcript-menu-open', {bubbles:true}));
    if (event?.button === 2) editorMenu(items, node, event.clientX, event.clientY);
    else editorPopup(items, node);
  };
  if (!primary) {
    node.onclick = () => menu();
    return;
  }
  node.onclick = async () => {
    try { await primary(); }
    catch (error) { updateRunState(error.message); }
  };
  node.oncontextmenu = event => { event.preventDefault(); menu(event); };
  node.onkeydown = event => {
    if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
      event.preventDefault();
      menu();
    }
  };
}

async function copyMarkdownReference(text) {
  try { await navigator.clipboard.writeText(text); }
  catch (_) { throw CLATI18n.error(CLATI18n.msg('web.copy_failed')); }
}

function markdownWebAddress(value) {
  const destination = /^(?:localhost|127\.0\.0\.1|\[::1\]):\d/i.test(value) ? 'http://' + value : value;
  if (!/^https?:\/\/[^/]/i.test(destination) || /[\s\\]/.test(destination)) return null;
  try {
    const url = new URL(destination);
    return url.username || url.password ? null : destination;
  } catch (_) { return null; }
}

function markdownWebLink(label, destination, replyLinks, code, implicit) {
  if (replyLinks) {
    const node = markdownActionLink(label, 'markdown-web-link', code, !implicit && 'open');
    const open = () => openMarkdownUrl(destination);
    node.title = destination;
    setMarkdownLinkActions(node, () => [
      {key:'open_in_browser',icon:'open',run:open},
      {key:'copy_url',icon:'copy',run:()=>copyMarkdownReference(destination)},
    ], implicit ? null : open);
    return node;
  }
  const node = el('a', '', label);
  node.href = destination;
  node.target = '_blank';
  node.rel = 'noopener noreferrer';
  return node;
}

async function openMarkdownUrl(destination) {
  try {
    if (globalThis.CLATDesktop?.openInBrowser) await globalThis.CLATDesktop.openInBrowser(destination);
    else globalThis.open(destination, '_blank', 'noopener,noreferrer');
  } catch (error) {
    throw CLATI18n.error(CLATI18n.present(error, CLATI18n.msg('web.open_url_failed')));
  }
}

function markdownReference(label, destination, options, {implicit = false, code = false} = {}) {
  const address = markdownWebAddress(destination);
  if (address) return markdownWebLink(label, address, options.replyLinks, code, implicit);
  if (options.projectRoot === null) return null;
  const target = localMarkdownTarget(destination, !implicit);
  if (!target) return null;
  if (implicit && !/^file:\/\//i.test(destination)) {
    const path = target.path.split('/');
    const name = path.at(-1);
    if (/[?*"<>|=:]/.test(target.path.replace(/^[a-z]:\//i, ''))
      || !/^[\p{L}\p{N}_.%+~ -]+$/u.test(name)
      || path.length === 1 || /\s/.test(path[0])) return null;
  }
  const root = options.projectRoot === undefined ? state.workbench?.project?.root : options.projectRoot;
  return localMarkdownReference(label, target, root, {implicit, code, direct:options.replyLinks && !implicit});
}

function trimReplyReference(value) {
  let trimmed = value.replace(/[.,;:!?]+$/, '');
  for (const [open, close] of [['(', ')'], ['[', ']'], ['{', '}']]) {
    const excess = trimmed.split(close).length - trimmed.split(open).length;
    for (let count = 0; count < excess && trimmed.endsWith(close); count++) trimmed = trimmed.slice(0, -1);
  }
  return trimmed;
}

function appendStyledMarkdown(tag, value, options) {
  if (!options.replyLinks) return el(tag, null, value);
  const node = el(tag);
  appendInlineMarkdown(node, value, options);
  return node;
}

function appendInlineMarkdown(parent, text, options) {
  let offset = 0;
  for (const match of inlineMarkdownTokens(text, options.replyLinks)) {
    const start = match.index;
    parent.append(document.createTextNode(text.slice(offset, start)));
    const token = match.token;
    let node;
    if (match.implicit) {
      node = markdownReference(token, token, options, {implicit:true}) || document.createTextNode(token);
    } else if (token.startsWith('`')) {
      const code = token.slice(1, -1);
      node = options.replyLinks && markdownReference(code, code, options, {implicit:true,code:true});
      node ||= el('code', null, code);
    } else if (token.startsWith('**') || token.startsWith('__')) node = appendStyledMarkdown('strong', token.slice(2, -2), options);
    else if (token.startsWith('~~')) node = appendStyledMarkdown('del', token.slice(2, -2), options);
    else if (token.startsWith('*') || token.startsWith('_')) node = appendStyledMarkdown('em', token.slice(1, -1), options);
    else {
      const parts = /^\[([^\]]+)\]\((?:<(.+)>|([^\s]+))\)$/.exec(token);
      node = parts && markdownReference(parts[1], parts[2] ?? parts[3], options);
      node ||= document.createTextNode(token);
    }
    parent.append(node);
    offset = start + token.length;
  }
  parent.append(document.createTextNode(text.slice(offset)));
}

function markdownBlockStart(line) {
  return /^ {0,3}(?:#{1,4}\s+|>|[-*+]\s+|\d+[.)]\s+|`{3,}|~{3,})/.test(line)
    || /^ {0,3}(?:-{3,}|\*{3,}|_{3,})\s*$/.test(line);
}

function tableCells(line) {
  const source = line.trim();
  const cells = [''];
  let codeTicks = 0;
  let hasPipe = false;
  let lastDelimiter = false;
  for (let index = 0; index < source.length; index += 1) {
    const char = source[index];
    if (char === '\\' && source[index + 1] === '|') {
      cells[cells.length - 1] += '|';
      index += 1;
    } else if (char === '`') {
      const run = /^`+/.exec(source.slice(index))[0];
      if (codeTicks === 0) codeTicks = run.length;
      else if (codeTicks === run.length) codeTicks = 0;
      cells[cells.length - 1] += run;
      index += run.length - 1;
    } else if (char === '|' && codeTicks === 0) {
      cells.push('');
      hasPipe = true;
      lastDelimiter = true;
      continue;
    } else cells[cells.length - 1] += char;
    lastDelimiter = false;
  }
  if (!hasPipe) return null;
  if (source.startsWith('|')) cells.shift();
  if (lastDelimiter) cells.pop();
  return cells.map((cell) => cell.trim());
}

function tableDefinition(lines, index) {
  if (index + 1 >= lines.length) return null;
  const header = tableCells(lines[index]);
  const separators = tableCells(lines[index + 1]);
  if (!header || !separators || header.length === 0 || header.length !== separators.length
    || !separators.every((cell) => /^:?-{3,}:?$/.test(cell))) return null;
  const alignments = separators.map((cell) => cell.startsWith(':') && cell.endsWith(':')
    ? 'center' : cell.endsWith(':') ? 'right' : 'left');
  return { header, alignments };
}

function renderMarkdownTable(lines, index, definition, inline) {
  const table = el('table');
  const head = el('thead');
  const heading = el('tr');
  definition.header.forEach((value, column) => {
    const cell = el('th');
    cell.style.textAlign = definition.alignments[column];
    inline(cell, value);
    heading.append(cell);
  });
  head.append(heading);
  const body = el('tbody');
  index += 2;
  while (index < lines.length && lines[index].trim()) {
    const values = tableCells(lines[index]);
    if (!values) break;
    const row = el('tr');
    definition.header.forEach((_header, column) => {
      const cell = el('td');
      cell.style.textAlign = definition.alignments[column];
      inline(cell, values[column] || '');
      row.append(cell);
    });
    body.append(row);
    index += 1;
  }
  table.append(head, body);
  const scroll = el('div', 'table-scroll');
  scroll.append(table);
  return { node: scroll, nextIndex: index };
}

function renderFencedCode(lines, index, fence) {
  const marker = fence[1];
  const codeLines = [];
  index += 1;
  while (index < lines.length) {
    const close = lines[index].trim();
    if (close.length >= marker.length && [...close].every((char) => char === marker[0])) {
      index += 1;
      break;
    }
    codeLines.push(lines[index]);
    index += 1;
  }
  const pre = el('pre');
  pre.append(el('code', null, () => (codeLines.join('\n'))));
  pre.appendChild(copyTextButton(CLATI18n.msg("web.copy_code", {}, "Copy code"), () => codeLines.join('\n')));
  return { node: pre, nextIndex: index };
}

function appendMarkdownLines(node, lines, preserveLineBreaks, inline) {
  if (!preserveLineBreaks) return inline(node, lines.join(' '));
  for (const [index, line] of lines.entries()) {
    if (index > 0) node.append(el('br'));
    inline(node, line);
  }
}

function markdownListItem(line) {
  const item = /^ {0,3}([-*+]|\d+[.)])\s+(.+)$/.exec(line);
  return item && { ordered: /\d/.test(item[1][0]), marker: item[1], body: item[2] };
}

function renderMarkdownList(lines, index, inline) {
  const first = markdownListItem(lines[index]);
  const ordered = first.ordered;
  const group = el(ordered ? 'ol' : 'ul');
  const start = Number.parseInt(first.marker, 10);
  if (ordered && start !== 1) group.start = start;
  while (index < lines.length) {
    if (!lines[index].trim()) {
      let look = index + 1;
      while (look < lines.length && !lines[look].trim()) look += 1;
      const next = markdownListItem(lines[look] || '');
      if (!next || next.ordered !== ordered) break;
      index = look;
      continue;
    }
    const item = markdownListItem(lines[index]);
    if (!item || item.ordered !== ordered) break;
    const row = el('li');
    inline(row, item.body);
    group.append(row);
    index += 1;
  }
  return { node: group, nextIndex: index };
}

function renderMarkdown(container, source, options = {}) {
  const inline = (node, text) => appendInlineMarkdown(node, text, options);
  const {preserveLineBreaks = false} = options;
  const lines = String(source || '').replace(/\r\n?/g, '\n').split('\n');
  const fragment = document.createDocumentFragment();
  for (let index = 0; index < lines.length;) {
    const line = lines[index];
    if (!line.trim()) { index += 1; continue; }
    const fence = /^ {0,3}(`{3,}|~{3,})/.exec(line);
    if (fence) {
      const rendered = renderFencedCode(lines, index, fence);
      fragment.append(rendered.node);
      index = rendered.nextIndex;
      continue;
    }
    const definition = tableDefinition(lines, index);
    if (definition) {
      const rendered = renderMarkdownTable(lines, index, definition, inline);
      fragment.append(rendered.node);
      index = rendered.nextIndex;
      continue;
    }
    const heading = /^ {0,3}(#{1,4})\s+(.+?)\s*#*\s*$/.exec(line);
    if (heading) {
      const node = el(`h${Math.min(heading[1].length + 1, 5)}`);
      inline(node, heading[2]);
      fragment.append(node);
      index += 1;
      continue;
    }
    if (/^ {0,3}(?:-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
      fragment.append(el('hr'));
      index += 1;
      continue;
    }
    if (markdownListItem(line)) {
      const rendered = renderMarkdownList(lines, index, inline);
      fragment.append(rendered.node);
      index = rendered.nextIndex;
      continue;
    }
    if (/^ {0,3}>/.test(line)) {
      const quote = el('blockquote');
      const copy = [];
      while (index < lines.length && /^ {0,3}>/.test(lines[index])) {
        copy.push(lines[index].replace(/^ {0,3}>\s?/, ''));
        index += 1;
      }
      appendMarkdownLines(quote, copy, preserveLineBreaks, inline);
      fragment.append(quote);
      continue;
    }
    const paragraph = [];
    while (index < lines.length && lines[index].trim()
      && (paragraph.length === 0
        || (!markdownBlockStart(lines[index]) && !tableDefinition(lines, index)))) {
      paragraph.push(lines[index].trim());
      index += 1;
    }
    const node = el('p');
    appendMarkdownLines(node, paragraph, preserveLineBreaks, inline);
    fragment.append(node);
  }
  container.replaceChildren(fragment);
  container.classList.add('is-rendered');
}

const ICON_PATHS = {
  'crosshair': ['M12 3v3m0 12v3M3 12h3m12 0h3', 'M12 5.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13Z', 'M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z'],
  brain: ['M12 5a3 3 0 0 0-5.8-1A4 4 0 0 0 3 10a4 4 0 0 0 1 7.5A4 4 0 0 0 12 20V5Z', 'M12 5a3 3 0 0 1 5.8-1A4 4 0 0 1 21 10a4 4 0 0 1-1 7.5A4 4 0 0 1 12 20', 'M7 8c-2 1-2 3 0 4m-1 5c2 0 3-1 3-3m8-6c2 1 2 3 0 4m1 5c-2 0-3-1-3-3'],
  globe: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z', 'M3 12h18M12 3c-5 5-5 13 0 18 5-5 5-13 0-18Z'],
  loading: ['M12 3v3m0 12v3M3 12h3m12 0h3M5.6 5.6l2.1 2.1m8.6 8.6 2.1 2.1M5.6 18.4l2.1-2.1m8.6-8.6 2.1-2.1'],
  clock: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z', 'M12 7v5l3 2'],
  // 模型交接：左右两个节点代表当前模型与接手模型，弧线箭头表示任务移交；
  // 关闭态在弧线正中断开，保留同源骨架以清晰表达“未开启交接”。
  handoff: ['M6 14a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M18 14a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M6 11a6 6 0 0 1 12 0', 'm15.75 9.25 2.25 2.25 2.25-2.25'],
  'handoff-off': ['M6 14a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M18 14a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M6 11a6 6 0 0 1 3-5.2', 'M15 5.8A6 6 0 0 1 18 11', 'm15.75 9.25 2.25 2.25 2.25-2.25'],
  'arrow-up': ['M12 20V4m-7 7 7-7 7 7'],
  'arrow-down': ['M12 4v16m-7-7 7 7 7-7'],
  'history-up': ['M12 20V7m-6 6 6-6 6 6M5 3h14'],
  upload: ['M12 14V4m-5 5 5-5 5 5', 'M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3'],
  download: ['M12 4v10m-5-5 5 5 5-5', 'M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3'],
  // 归档导入/导出：统一表达「进入容器 / 离开容器」，与 Git pull/push 方向一致。
  import: ['M12 3v12m-4-4 4 4 4-4', 'M8 10H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7a2 2 0 0 0-2-2h-2'],
  export: ['M12 15V3m-4 4 4-4 4 4', 'M8 10H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7a2 2 0 0 0-2-2h-2'],
  'cloud-download': ['M7 17a4 4 0 0 1-.7-7.9 5.8 5.8 0 0 1 11-.8A4.4 4.4 0 0 1 18 17', 'M12 12v8m-3-3 3 3 3-3'],
  code: ['m8 5-6 7 6 7m8-14 6 7-6 7m-3-16-2 18'],
  document: ['M5 3h14v18H5zM8 8h8M8 12h8M8 16h5'],
  data: ['M8 3H5v6l-2 3 2 3v6h3M16 3h3v6l2 3-2 3v6h-3'],
  save: ['M4 3h13l4 4v14H3V3zM7 3v6h10V3M7 21v-8h10v8'],
  'save-all': ['M8 3h10l3 3v12H7V3zM11 3v5h6V3M10 18v-6h8v6M3 7v14h14'],
  'file-plus': ['M5 3h9l5 5v13H5zM14 3v6h5M8 14h8M12 10v8'],
  'folder-plus': ['M3 7h7l2-3h9v16H3zM8 13h8M12 9v8'],
  'panel-collapse': ['M4 4h16v16H4z', 'M4 9h16', 'm9 15 3-3 3 3'],
  'panel-expand': ['M4 4h16v16H4z', 'M4 9h16', 'm9 13 3 3 3-3'],
  'collapse-all': ['M4 3h14v14H4zM8 21h13V8M7 10h8'],
  'activity-log': ['M3 11a9 9 0 1 1 3 8', 'M3 4v7h7', 'M12 7v5l3 2'],
  'task-list': ['M9 6h12M9 12h12M9 18h12', 'm2 6 2 2 3-4m-5 8 2 2 3-4m-5 8 2 2 3-4'],
  'process-logs': ['M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z', 'M14 3v5h5', 'm8 10.5 2.5 2.5L8 15.5m5 0h3m-8 3h8'],
  branch: ['M6 7.5v9M6 14c0-2 2-3 4-3h4a4 4 0 0 0 4-3.5', 'M6 2.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M18 2.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z', 'M6 16.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z'],
  minus: ['M5 12h14'],
  sparkles: ['m13 3 2 6 6 2-6 2-2 6-2-6-6-2 6-2Z', 'M5 2v4M3 4h4'],
  file: ['M5 3h9l5 5v13H5Z','M14 3v6h5'],
  bookmark: ['M6 3h12v18l-6-4-6 4Z'],
  search: ['M10.5 3a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15Z', 'm16 16 5 5'],
  plus: ["M12 5v14M5 12h14"],
  "chevron-down": ["m6 9 6 6 6-6"],
  refresh: ["M20 11a8 8 0 1 0-2 7M20 4v7h-7"],
  key: ['M14.5 14.5a5.5 5.5 0 1 0-5-3.2L3 17.8V21h3.2l1.6-1.6V17h2.4l2.1-2.9c.7.3 1.4.4 2.2.4Z','M16 7.5h.01'],
  cloud: ['M7 18a4 4 0 0 1-.7-7.9 5.8 5.8 0 0 1 11-.8A4.4 4.4 0 0 1 18 18Z'],
  flame: ['M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z'],
  'alibaba-cloud': ['M8 6H5L3 8v8l2 2h3M16 6h3l2 2v8l-2 2h-3M10 12h4'],
  edit: ['M3.5 20.5 5.1 14.1 15 4.2a2.65 2.65 0 0 1 3.75 0l1.05 1.05a2.65 2.65 0 0 1 0 3.75L9.9 18.9Z', 'M13.2 6l4.8 4.8'],
  goal: ['M20.6 10a9 9 0 1 1-6.6-6.6M17 12a5 5 0 1 1-5-5M12 12l7-7m-3 0h3v3'],
  pause: ['M9 5v14m6-14v14'],
  play: ['m8 5 12 7-12 7z'],
  trash: ["M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7M14 10v7"],
  terminal: ['M6 4h12a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3Z', 'm7.5 8.5 3.5 3.5-3.5 3.5M14 15.5h3'],
  remote: ['M7 3h6a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM9 18h2', 'M17 5a6 6 0 0 1 4 6M17 8a3 3 0 0 1 1.5 3'],
  'task-handoff': [
    'M4 3.5h6a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5H4a1.5 1.5 0 0 1-1.5-1.5V5A1.5 1.5 0 0 1 4 3.5Z',
    'M16 12.5h4a1.5 1.5 0 0 1 1.5 1.5v5a1.5 1.5 0 0 1-1.5 1.5h-4a1.5 1.5 0 0 1-1.5-1.5v-5a1.5 1.5 0 0 1 1.5-1.5Z',
    'M5.5 7.5h3M7 14v1.5a1 1 0 0 0 1 1h3.5m-2-2 2 2-2 2',
  ],
  'terminal-take-input': ['M9 8V6a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-8a2 2 0 0 1-2-2v-2', 'M3 12h12m-4-4 4 4-4 4m5 0h2'],
  'terminal-clear-screen': ['M13 5H5a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-6M3 9h10', 'm18 3 1.2 3.8L23 8l-3.8 1.2L18 13l-1.2-3.8L13 8l3.8-1.2Z'],
  chat: ['M4 4h16v12H9l-5 4V4Z', 'M8 8h8M8 12h5'],
  'session-summary': [
    'M12 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-6',
    'M8 12h5m-5 4h3',
    'M18 2.5 19 5l2.5 1L19 7l-1 2.5L17 7l-2.5-1L17 5Z',
  ],
  panel: ['M3 5h18v14H3zM9 5v14'],
  'panel-right': ['M3 5h18v14H3zM15 5v14'],
  close: ['m6 6 12 12M18 6 6 18'],
  'project-folder': [
    'M2.5 8.5V6a2 2 0 0 1 2-2h4l3 2.5h8a2 2 0 0 1 2 2',
    'M2.5 9.5h19V18a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2Z',
  ],
  'project-folder-open': [
    'M3 19 2 6a2 2 0 0 1 2-2h4l3 2.5h7a2 2 0 0 1 2 2',
    'M3 19 6 11.5a2 2 0 0 1 1.9-1.3h13a1.5 1.5 0 0 1 1.4 2l-2.6 6.5a2 2 0 0 1-1.9 1.3H4.5Q3 20 3 19Z',
  ],
  folder: ['M3 7h7l2-3h9v16H3z'],
  settings: [
    'M10.22 4.30 10 1.69 14 1.69 13.78 4.30A7.9 7.9 0 0 1 17.78 6.61' +
    'L19.92 5.11 21.93 8.58 19.55 9.69A7.9 7.9 0 0 1 19.55 14.31' +
    'L21.93 15.42 19.92 18.89 17.78 17.39A7.9 7.9 0 0 1 13.78 19.70' +
    'L14 22.31 10 22.31 10.22 19.70A7.9 7.9 0 0 1 6.22 17.39' +
    'L4.08 18.89 2.07 15.42 4.45 14.31A7.9 7.9 0 0 1 4.45 9.69' +
    'L2.07 8.58 4.08 5.11 6.22 6.61A7.9 7.9 0 0 1 10.22 4.30Z',
    'M15.5 12a3.5 3.5 0 1 0-7 0 3.5 3.5 0 0 0 7 0Z',
  ],
  plan: ['M9 18h6m-6 3h6M8 14c-5-5-2-11 4-11s9 6 4 11l-1 2H9z'],
  // 权限三档：闭锁 / 盾牌+铅笔 / 开锁；只读不复用 vision（视觉能力徽标、Markdown 预览共用）。
  'permission-read': ['M7 11h10a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2Z', 'M8 11V7a4 4 0 0 1 8 0v4', 'M12 15v2'],
  'permission-write': ['M12 2 20 6v6c0 5-4 8-8 10-4-2-8-5-8-10V6z', 'M7.8 15.1 8.5 11.1 13.2 6.4l3.3 3.3-4.7 4.7Z', 'M10.9 8.7l3.3 3.3'],
  'permission-full': ['M7 11h10a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2Z', 'M8 11V7a4 4 0 0 1 7.86-1.04', 'M12 15v2'],
  pending: ['M3 3h18v14H8l-5 4V3Z', 'M7 8h10M7 12h7'],
  help: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z', 'M9 9a3 3 0 1 1 4 3l-1 2m0 3h.01'],
  previous: ['m14 6-6 6 6 6'], next: ['m10 6 6 6-6 6'],
  return: ['M9 14 4 9l5-5', 'M20 20v-7a4 4 0 0 0-4-4H4'],
  more: ['M5 12h.01M12 12h.01M19 12h.01'],
  open: ['M7 17 17 7M7 7h10v10'],
  'external-link': ['M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6', 'M15 3h6v6', 'M10 14 21 3'],
  copy: ['M9 9h12v12H9z', 'M5 15H3V3h12v2'],
  pin: ['M8 3h8a1.5 1.5 0 0 1 0 3H15v4.5l3 2.5v2.5H6V13l3-2.5V6H8a1.5 1.5 0 0 1 0-3Z', 'M12 15.5V21'],
  unpin: ['M9 3h7a1.5 1.5 0 0 1 0 3H15v4.5l3 2.5v.75M9 10.5 6 13v2.5h7m-1 0V21', 'M3 3l18 18'],
  archive: ['M3 4h18v4H3z', 'M5 8v12h14V8M10 12h4'],
  restore: ['M3 4h18v4H3z', 'M5 8v12h14V8m-10 7 3-3 3 3m-3-3v5'],
  schedule: ['M5 5h14v15H5zM8 3v4m8-4v4M5 10h14', 'M12 12v3l2 1'],
  jobs: ['M3 4h18v16H3z', 'm7 9 3 3-3 3m6 0h4'],
  history: ['M10 3a7 7 0 1 0 0 14 7 7 0 0 0 0-14Z', 'm15 15 6 6M7 8h6m-6 4h4'],
  user: ['M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z', 'M5 21c.8-4 3.1-6 7-6s6.2 2 7 6'],
  // PU-9（2026-09-06 负责人令）：品牌像素机器人剪影（fill + evenodd 挖出面部）。
  agent: ['M6 4h12v4h4v4h-4v4h4v4h-4v-4h-4v4h-4v-4h-4v4H2v-4h4v-4H2V8h4V4z M6.2 8.2h11.6v3.8h-3.8v4H10.2v-4H6.2z'],
  tool: ['M20.5 6.5a5.5 5.5 0 0 1-7.4 6.7l-7 7a2 2 0 0 1-2.8-2.8l7-7a5.5 5.5 0 0 1 6.7-7.4l-3.5 3.5 3.5 3.5Z'],
  tools: ['M21 7.5a6 6 0 0 1-8.1 5.6l-6.8 6.8a2.1 2.1 0 0 1-3-3l6.8-6.8A6 6 0 0 1 16.5 3L13 6.5l4.5 4.5L21 7.5Z'],
  trace: ['M5 17 9 8l4 7 3-12 3 14', 'M4 21h16'],
  info: ['M7 3h10a4 4 0 0 1 4 4v10a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4V7a4 4 0 0 1 4-4Z', 'M12 7h.01M10 11h2v6m-2 0h4'],
  check: ['m5 12 4 4L19 6'],
  wasm: ['M5 5h14v14H5z', 'M9 9h6v6H9z'],
  chip: ['M8 6h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2Z', 'M9 3v3m6-3v3M9 18v3m6-3v3M3 9h3m-3 6h3m12-6h3m-3 6h3', 'M10 10h4v4h-4Z'],
  'book-open': ['M12 6C9 4 6 4 3 5v13c3-1 6-1 9 1 3-2 6-2 9-1V5c-3-1-6-1-9 1v13', 'M6 9c1-.1 2 .1 3 .5M6 13c1-.1 2 .1 3 .5m6-4c1-.4 2-.6 3-.5m-3 4.5c1-.4 2-.6 3-.5'],
  'monitor-pointer': ['M5 4h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM12 17v4m-4 0h8', 'm10 7 6 4-3.5.5-2.5 2.5Z'],
  extensions: ['M3 4h5v2a2 2 0 0 0 4 0V4h5v5h1a3 3 0 0 1 0 6h-1v5H3Z'],
  mcp: ['M4 12h5m6-5h5m-5 10h5', 'M9 12l6-5m-6 5 6 5'],
  'skill-call': ['M4 19L17 6m-3-2 5 5', 'M5 2v4M3 4h4', 'M19 15v4m-2-2h4'],
  'acp-call': ['M3 3h7v7H3z', 'M14 14h7v7h-7z', 'M10 7h5a2 2 0 0 1 2 2v5', 'm-2-2 2 2 2-2'],
  'mcp-call': [
    'M9.65 6.5a3.15 3.15 0 1 0-6.3 0 3.15 3.15 0 1 0 6.3 0Z',
    'M20.65 6.5a3.15 3.15 0 1 0-6.3 0 3.15 3.15 0 1 0 6.3 0Z',
    'M9.65 17.5a3.15 3.15 0 1 0-6.3 0 3.15 3.15 0 1 0 6.3 0Z',
    'M20.65 17.5a3.15 3.15 0 1 0-6.3 0 3.15 3.15 0 1 0 6.3 0Z',
    'M8.73 15.27 15.27 8.73',
  ],
  vision: ['M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6S2.5 12 2.5 12Z', 'M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6Z'],
  eye: ['M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6S2.5 12 2.5 12Z', 'M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z'],
  'eye-off': ['M3 4.5 20 19.5', 'M9.9 5.6A9.7 9.7 0 0 1 12 5.2c6 0 9.5 6.8 9.5 6.8a17 17 0 0 1-3.1 3.7', 'M6.1 7.2C3.8 8.9 2.5 12 2.5 12s3.5 6.8 9.5 6.8c1.4 0 2.7-.4 3.8-.9', 'M9.9 9.9a2.5 2.5 0 0 0 3.4 3.4'],
  // 模型家族极简单色线稿图标（24x24，统一 1.7 描边随 currentColor 渲染，15-16px 下保持清晰识别）。
  'model-default': ['m3 7 9-4 9 4-9 4-9-4Z', 'm3 12 9 4 9-4', 'm3 17 9 4 9-4'],
  'model-deepseek': [
    'M3 14.2C3 8.8 6.8 6 11.4 6c3.2 0 5.3 2.1 5.6 5.4 1.6-.6 3.1-2.2 4.1-4.4.4 2.8-.2 5-1.9 6.6 1.2.6 2.1 1.7 2.5 3.1-2-.2-3.6-.9-4.9-2.1-1.4 2.1-4 3.2-7.1 3.2-4 0-6.7-1.4-6.7-3.6Z',
    'M7.6 11.2h.01',
  ],
  'model-openai': [
    'M8.18 5.39A4.25 4.25 0 0 1 15.82 5.39A4.25 4.25 0 0 1 19.64 12A4.25 4.25 0 0 1 15.82 18.61A4.25 4.25 0 0 1 8.18 18.61A4.25 4.25 0 0 1 4.36 12A4.25 4.25 0 0 1 8.18 5.39Z',
    'M12 8.7 14.86 10.35v3.3L12 15.3 9.14 13.65v-3.3Z',
    'M12 8.7 15.82 5.39M14.86 10.35 19.64 12M14.86 13.65 15.82 18.61M12 15.3 8.18 18.61M9.14 13.65 4.36 12M9.14 10.35 8.18 5.39',
  ],
  'model-claude': ['M12 3v18M3 12h18', 'M5.8 5.8 18.2 18.2M18.2 5.8 5.8 18.2'],
  'model-gemini': ['M12 2.5C12 9.2 14.8 12 21.5 12 14.8 12 12 14.8 12 21.5 12 14.8 9.2 12 2.5 12 9.2 12 12 9.2 12 2.5Z'],
  // Grok 黑洞视界（渐细引力透镜与吸积射线轮廓，走 FILL_ICONS 随 currentColor 渲染以保持与线稿一致的视觉线宽）。
  'model-grok': [
    'M17.4 5.1C13.8 2.5 8.6 2.8 5.4 6c-3.1 3.1-3.5 8-1.2 11.6.4.7.3 1.5-.3 2.1L1.8 22.2l6.1-4.8c-2.6-2.5-2.9-6.8-.5-9.7 2.1-2.6 5.7-3.4 8.7-1.9l1.3-.7Z',
    'M22.2 1.8 8.9 15.1l7.4-5.4c1.1-.8 2.3-.2 2.6 1.1.7 3-.5 6.3-3.2 7.8-2.2 1.2-5 1.3-7.2.1l-1.5 1.4c3.8 2.1 8.7 1.5 11.7-1.6 3-3 3.7-7.6 2-11.5-.4-1-.3-2.2.4-3.1l1.1-2.1Z',
  ],
  // 智谱 GLM 早期经典小象极简线稿（单线勾勒上翘象鼻，15-16px 下依然清晰不粘连；无外环与喷水）。
  'model-glm': [
    'M6.4 9.6C4 10.2 3.2 12 3.2 14.6v3.7a1 1 0 0 0 1 1h2.7v-1.4a2.1 2.1 0 0 1 4.2 0v1.4h2.6a1 1 0 0 0 1-1v-3.5',
    'M11.1 6.1c3.4-.2 5.6 1.7 5.9 5.5.2 2.9.6 5.2 2.1 5.9 1.3.6 2.5-.3 2.4-1.9',
    'M11.2 6.1C10.1 4.7 7.6 4.6 6.9 6c-.8 1.5-.1 5.1 1.7 6.7.8.7 1.9.7 2.6 0',
    'M13.4 10.7h.01',
  ],
  'model-kimi': ['M19.35 14.06A8 8 0 1 1 11.46 4.5A6.2 6.2 0 0 0 19.35 14.06Z', 'M17.8 4.2v4M15.8 6.2h4'],
  // 千问 Qwen 三重旋转对称互锁折带六角形线稿（中央倒三角 + 3 组 120° 互锁折带）。
  'model-qwen': [
    'M7.11 7.24L9.77 2.63 12 2.63 13.11 4.56 18.32 4.56 20.05 7.57 18.57 10.14 21.23 14.75 20.11 16.68 17.88 16.68 15.28 21.19 11.81 21.19 10.33 18.62 5 18.62 3.89 16.68 5 14.75 2.4 10.25 4.13 7.24Z',
    'M8.78 10.14L18.57 10.14',
    'M15.22 10.14L10.33 18.62',
    'M12 15.72L7.11 7.24',
  ],
  'model-minimax': ['M4 10v8M8 5v14M12 9v6M16 5v14M20 10v8'],
  'model-doubao': [
    'M12 3.5C7 6.5 4.8 10.7 4.8 14.2a7.2 7.2 0 0 0 14.4 0c0-3.5-2.2-7.7-7.2-10.7Z',
    'M12 21v-9.5',
    'M12 15.5c2.2-.2 3.6-1.4 4.2-3.2',
  ],
  'model-hunyuan': [
    'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17Z',
    'M12 3.5c3.2 0 4.2 2.2 4.2 4.25S14.2 12 12 12s-4.2 2.2-4.2 4.25S8.8 20.5 12 20.5',
    'M12 7.8h.01M12 16.2h.01',
  ],
  'model-step': ['M4 19h5v-4.5h5V10h6', 'M7.5 4v5M5 6.5h5'],
  'model-llama': [
    'M7 7.2c-2.4 0-4 2.1-4 4.8s1.6 4.8 4 4.8c2.7 0 4.1-2.8 5-4.8.9-2 2.3-4.8 5-4.8 2.4 0 4 2.1 4 4.8s-1.6 4.8-4 4.8c-2.7 0-4.1-2.8-5-4.8-.9-2-2.3-4.8-5-4.8Z',
  ],
  'model-mistral': ['M4 18.5V5.5h3.5v4h2.5v4h4v-4h2.5v-4H20v13', 'M3 18.5h4.5M16.5 18.5H21'],
  'model-mimo': ['M4 17.5V7h7.8a3.7 3.7 0 0 1 3.7 3.7v6.8', 'M9.8 11.5v6M20 7v10.5'],
  'model-ernie': ['M12 4 19.5 10.5 12 20 4.5 10.5Z', 'M4.5 10.5h15', 'M12 4 9.2 10.5 12 20l2.8-9.5Z'],
  // 微信、Telegram、飞书与艾聊互联单色轮廓（24x24，统一走 FILL_ICONS 填充管线，随通道主题色渲染）。
  atlink: ['M12 2C6.48 2 2 6.32 2 11.64c0 2.28.82 4.38 2.2 6.04l-.84 2.86a.78.78 0 0 0 1.03.96l2.98-1.16c1.38.62 2.94.96 4.63.96 2.1 0 4.06-.58 5.68-1.6a1.45 1.45 0 1 0-1.54-2.46A7.3 7.3 0 0 1 12 18.42c-3.96 0-7.12-3-7.12-6.78C4.88 7.86 8.04 4.88 12 4.88s7.1 2.98 7.1 6.76c0 1.82-.68 2.98-1.52 2.98-.48 0-.78-.34-.78-1.02V9.1a1.28 1.28 0 0 0-2.5-.38 4.55 4.55 0 1 0-.08 5.96c.66.96 1.66 1.66 3.02 1.66 2.74 0 4.76-2.14 4.76-4.7C22 6.32 17.52 2 12 2Zm-.18 7.28a2.32 2.32 0 1 1 0 4.64 2.32 2.32 0 0 1 0-4.64Z'],
  wechat: ['M8.691 2.188C3.891 2.188 0 5.476 0 9.53c0 2.212 1.17 4.203 3.002 5.55a.59.59 0 0 1 .213.665l-.39 1.48c-.019.07-.048.141-.048.213 0 .163.13.295.29.295a.326.326 0 0 0 .167-.054l1.903-1.114a.864.864 0 0 1 .717-.098 10.16 10.16 0 0 0 2.837.403c.276 0 .543-.027.811-.05-.857-2.578.157-4.972 1.932-6.446 1.703-1.415 3.882-1.98 5.853-1.838-.576-3.583-4.196-6.348-8.596-6.348zM5.785 5.991c.642 0 1.162.529 1.162 1.18a1.17 1.17 0 0 1-1.162 1.178A1.17 1.17 0 0 1 4.623 7.17c0-.651.52-1.18 1.162-1.18zm5.813 0c.642 0 1.162.529 1.162 1.18a1.17 1.17 0 0 1-1.162 1.178 1.17 1.17 0 0 1-1.162-1.178c0-.651.52-1.18 1.162-1.18zm5.34 2.867c-1.797-.052-3.746.512-5.28 1.786-1.72 1.428-2.687 3.72-1.78 6.22.942 2.453 3.666 4.229 6.884 4.229.826 0 1.622-.12 2.361-.336a.722.722 0 0 1 .598.082l1.584.926a.272.272 0 0 0 .14.047c.134 0 .24-.111.24-.247 0-.06-.023-.12-.038-.177l-.327-1.233a.582.582 0 0 1-.023-.156.49.49 0 0 1 .201-.398C23.024 18.48 24 16.82 24 14.98c0-3.21-2.931-5.837-6.656-6.088V8.89c-.135-.01-.27-.027-.407-.03zm-2.53 3.274c.535 0 .969.44.969.982a.976.976 0 0 1-.969.983.976.976 0 0 1-.969-.983c0-.542.434-.982.97-.982zm4.844 0c.535 0 .969.44.969.982a.976.976 0 0 1-.969.983.976.976 0 0 1-.969-.983c0-.542.434-.982.969-.982z'],
  telegram: ['M22.28 3.42c.46-.19.93.21.82.72l-3.38 15.96c-.19.86-.98 1.23-1.74.75l-4.78-3.54-2.52 2.43c-.33.32-.88.16-.99-.29l-1.14-4.63-5.08-1.61c-.87-.28-.89-1.5-.02-1.84L22.28 3.42Zm-3.65 4.22c.24-.2-.04-.55-.31-.38L8.1 13.74c-.2.13-.29.37-.22.6l.88 2.94c.05.17.29.16.33-.02l.34-2.25c.03-.23.14-.44.32-.59l8.88-6.78Z'],
  feishu: [
    'M8.84 20.92c5.15 0 9.6-2.93 11.79-7.23-1.13 2.2-3.54 3.25-5.94 2.66-1.38-.35-2.73-.84-4.04-1.39-3.53-1.52-6.72-3.75-9.34-6.55-.11-.12-.32-.04-.31.12l.01 8.49v.69c0 .4.2.77.53 1a13.09 13.09 0 0 0 7.3 2.21Z',
    'M12.42 12.07a28.09 28.09 0 0 0-7.75-8.67.18.18 0 0 1 .11-.33h9.62c.36 0 .71.16.94.45a13.17 13.17 0 0 1 2.38 4.58c-1.22.38-2.33 1.03-3.22 1.92-.3.3-.62.61-.93.92-.34.34-.7.69-1.04 1.02l-.11.11Z',
    'M10.22 14.29c.88-.52 1.7-1.14 2.45-1.84l.05-.05c.04-.04.08-.07.11-.11.65-.63 1.32-1.31 1.97-1.94 2.11-2.12 5.45-2.74 8.2-1.6l-.3.35c-.48.56-.89 1.19-1.2 1.87l-.25.5c-.32.64-.98 1.96-1.02 2.03-.35.66-.81 1.22-1.34 1.62-.08.06-.16.12-.25.17-.74.51-1.67.78-2.63.78-.3 0-.6-.03-.89-.08-.11-.02-.21-.04-.31-.07-.88-.23-1.8-.52-2.73-.87-.43-.16-.88-.35-1.36-.55l-.5-.21Z',
  ],
};

// Fill-based glyphs (brand marks and tapered single-color silhouettes) bypass the uniform stroke pipeline while still honoring currentColor.
const FILL_ICONS = new Set(['agent', 'wechat', 'feishu', 'telegram', 'atlink', 'model-grok']);

function svgIcon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  // The brain outline reaches the edges of the standard viewBox.
  svg.setAttribute('viewBox', name === 'brain' ? '-3 -3 30 30' : '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  for (const data of ICON_PATHS[name] || ICON_PATHS.info) {
    const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    path.setAttribute('d', data);
    if (FILL_ICONS.has(name)) {
      path.setAttribute('fill', 'currentColor');
      path.setAttribute('fill-rule', 'evenodd');
      path.setAttribute('stroke', 'none');
    }
    svg.appendChild(path);
  }
  return svg;
}

function sidebarToolButton(id, icon, label) {
  const button = el('button', 'sidebar-footer-button');
  button.id = id;
  button.type = 'button';
  button.append(svgIcon(icon), el('span', 'sidebar-expanded-only', label));
  CLATI18n.attribute(button, 'aria-label', label);
  CLATI18n.bind(button, 'title', label);
  return button;
}

// 按模型家族匹配单色极简线稿图标；优先依据真实 model ID，不按中转/聚合平台归类，未知模型统一回退至 model-default。
const MODEL_FAMILY_RULES = [
  ['model-deepseek', /(?:^|[\s/_-])deepseek/],
  ['model-claude', /(?:^|[\s/_-])(?:claude|anthropic)/],
  ['model-openai', /(?:^|[\s/_-])(?:gpt|chatgpt|codex|openai|o[134](?=$|[-_\s]))/],
  ['model-gemini', /(?:^|[\s/_-])(?:gemini|gemma)/],
  ['model-grok', /(?:^|[\s/_-])grok/],
  ['model-glm', /(?:^|[\s/_-])(?:chatglm|glm|codegeex|zhipu)/],
  ['model-kimi', /(?:^|[\s/_-])(?:kimi|moonshot|k[23](?:\.\d+)?(?=$|[-_\s]))/],
  ['model-qwen', /(?:^|[\s/_-])(?:qwen|qwq|qvq|tongyi)/],
  ['model-minimax', /(?:^|[\s/_-])(?:minimax|abab)/],
  ['model-doubao', /(?:^|[\s/_-])(?:doubao|skylark|seed(?:[-_\s]?\d|[-_\s]?(?:pro|lite|flash|thinking)))/],
  ['model-hunyuan', /(?:^|[\s/_-])(?:hunyuan|hy\s*[2-9](?:\.\d+)?(?=$|[-_\s]))/],
  ['model-step', /(?:^|[\s/_-])(?:stepfun|step[-_\s]*\d)/],
  ['model-llama', /(?:^|[\s/_-])(?:meta-llama|codellama|llama)/],
  ['model-mistral', /(?:^|[\s/_-])(?:mistral|mixtral|codestral|devstral|pixtral|ministral|magistral)/],
  ['model-mimo', /(?:^|[\s/_-])mimo(?=$|[-_\s\d/])/],
  ['model-ernie', /(?:^|[\s/_-])(?:ernie|wenxin)/],
];

function matchModelFamilyIcon(raw) {
  if (typeof raw !== 'string' || !raw.trim()) return null;
  const text = raw.trim().toLowerCase();
  for (const [icon, pattern] of MODEL_FAMILY_RULES) {
    if (pattern.test(text)) return icon;
  }
  return null;
}

function modelFamilyIcon(source) {
  if (!source) return 'model-default';
  if (typeof source === 'string') return matchModelFamilyIcon(source) || 'model-default';
  // 先匹配真实模型 ID，再匹配显示名称 / 自定义配置名；故意忽略聚合平台名（vendor）以避免串标。
  for (const candidate of [source.model, source.name, source.label, source.active_profile]) {
    const matched = matchModelFamilyIcon(candidate);
    if (matched) return matched;
  }
  return 'model-default';
}

function renderModelPickerIcon(model) {
  const trigger = dom['model-picker-trigger'];
  if (!trigger) return;
  const iconName = modelFamilyIcon(model);
  if (trigger.dataset.modelFamily === iconName) return;
  trigger.dataset.modelFamily = iconName;
  const next = svgIcon(iconName);
  next.classList.add('model-family-icon');
  const current = trigger.querySelector('svg:not(.picker-chevron)');
  if (current) current.replaceWith(next);
  else trigger.prepend(next);
}

function renderModelIdentity(target, name, imageInput) {
  target.removeAttribute('data-i18n');
  CLATI18n.bind(target, 'textContent', () => '');
  target.replaceChildren(el('span', 'model-name', () => (name)));
  if (!imageInput) return;
  const badge = el('span', 'vision-capability');
  CLATI18n.bind(badge, "title", () => CLATI18n.msg("web.accepts_images", {}, "Accepts images"));
  CLATI18n.attribute(badge,'aria-label',()=>CLATI18n.msg("web.accepts_images", {}, "Accepts images"));
  badge.appendChild(svgIcon('vision'));
  target.appendChild(badge);
}

function modelCapabilityName(name, imageInput) {
  return name + (imageInput ? ' ⧉' : '');
}

const EVENT_LABELS = {
  run_started: CLATI18n.msg("web.run_started", {}, "Run started"),
  model_requested: CLATI18n.msg("web.model_request_started", {}, "Model request started"),
  model_stream: CLATI18n.msg("web.model_response_streaming", {}, "Model response streaming"),
  model_responded: CLATI18n.msg("web.model_response_ready", {}, "Model response ready"),
  text_delta: CLATI18n.msg("web.answer_text", {}, "Answer text"),
  refusal_delta: CLATI18n.msg("web.model_refusal", {}, "Model refusal"),
  reasoning_delta: CLATI18n.msg("web.reasoning_trace", {}, "Reasoning trace"),
  reasoning_summary_delta: CLATI18n.msg("web.reasoning_summary", {}, "Reasoning summary"),
  tool_requested: CLATI18n.msg("web.tool_requested", {}, "Tool requested"),
  permission_checked: CLATI18n.msg("web.permission_checked", {}, "Permission checked"),
  permission_denied: CLATI18n.msg("web.permission_denied", {}, "Permission denied"),
  tool_started: CLATI18n.msg("web.tool_running", {}, "Tool running"),
  tool_finished: CLATI18n.msg("web.tool_finished", {}, "Tool finished"),
  steering_applied: CLATI18n.msg("web.steering_applied", {}, "Steering applied"),
  retry_scheduled: CLATI18n.msg("web.retry_scheduled", {}, "Retry scheduled"),
  model_failover: CLATI18n.msg("web.model_failover", {}, "Model failover"),
  turn_ended: CLATI18n.msg("web.turn_ended", {}, "Turn ended"),
  compaction: CLATI18n.msg("web.history_compacted", {}, "History compacted"),
  run_completed: CLATI18n.msg("web.run_completed", {}, "Run completed"),
  run_cancelled: CLATI18n.msg("web.run_cancelled", {}, "Run cancelled"),
  run_failed: CLATI18n.msg("web.run_failed", {}, "Run failed"),
};

function humanEventName(id) {
  if (!id) return CLATI18n.msg("web.runtime_event", {}, "Runtime event");
  return EVENT_LABELS[id] || String(id)
    .replace(/[._-]+/g, ' ')
    .replace(/\b\w/g, (letter) => letter.toUpperCase());
}

function show(node) { node.classList.remove('hidden'); }
function hide(node) { node.classList.add('hidden'); }

function readAuthToken() {
  try {
    const token = localStorage.getItem(AUTH_KEY);
    return token && token.trim() ? token : '';
  } catch (_) { return ''; }
}

function clearAuthToken() {
  try { localStorage.removeItem(AUTH_KEY); } catch (_) { /* migration storage is optional */ }
}

function readPresentationPreference() {
  try {
    const value = JSON.parse(localStorage.getItem(PRESENTATION_KEY) || 'null');
    if (value && typeof value === 'object') return value;
  } catch (_) { /* corrupt preference: use defaults */ }
  return {};
}

function savePresentationPreference() {
  localStorage.setItem(PRESENTATION_KEY, JSON.stringify({
    language: CLATI18n.preference,
    theme: state.theme,
    sidebar: state.sidebar,
    sidebarWidth: state.sidebarWidth,
    inspector: state.inspector,
    inspectorWidth: state.inspectorWidth,
    messageLayout: state.messageLayout,
    processView: window.__TAURI__ ? originalProcessView : state.processView,
  }));
}

const presentation = readPresentationPreference();
const originalProcessView = presentation.processView === 'expanded' ? 'expanded' : 'summaries';
const state = {
  token: '',
  connected: false,
  runActive: false,
  turnTarget: null,
  nextTurnTarget: null,
  nextTurnRpcId: null,
  activeRewind: null,
  pendingRewind: null,
  runStateText: '',
  turnRevision: 0,
  compactionActive: false,
  switching: false,
  composerDraftLoading: true,
  sessionId: null,
  sessions: [],
  workbench: null,
  builtinAvailability: null,
  builtinAvailabilityRequest: 0,
  lastUsage: null,
  reconnectDelayMs: 1000,
  stream: null,
  run: null,
  theme: ['system', 'light', 'dark'].includes(presentation.theme) ? presentation.theme : 'system',
  sidebar: presentation.sidebar === 'collapsed' ? 'collapsed' : 'expanded',
  sidebarWidth: Number.isFinite(presentation.sidebarWidth)
    ? Math.round(Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, presentation.sidebarWidth)))
    : DEFAULT_SIDEBAR_WIDTH,
  inspector: window.innerWidth <= INSPECTOR_DRAWER_BREAKPOINT
    ? 'closed'
    : (presentation.inspector === 'open' ? 'open' : 'closed'),
  messageLayout: presentation.messageLayout === 'column' ? 'column' : 'bubbles',
  inspectorWidth: Number.isFinite(presentation.inspectorWidth) ? Math.max(280, Math.min(640, presentation.inspectorWidth)) : DEFAULT_INSPECTOR_WIDTH,
  processView: originalProcessView,
  showMessageTime: true,
  marketPackages: [],
  marketLoaded: false,
  marketFallback: false,
  workbenchRequest: 0,
  sessionsRequest: 0,
  sessionsLoaded: false,
  composerGeneration: 0,
  desktopUpdateLocked: false,
  suggestionRequest: 0,
  suggestionPending: false,
  suggestion: null,
  utilitySettings: null,
  modelSelectionPending: false,
  transcriptAttachmentUrls: new Set(),
  // ORDER-1（O1/O3）：call-id → 工具卡配对注册表。live 键 = call_id（run
  // 开工即清场，run 内配对）；replay 键 = `${turn}::${call_id}`（journal
  // 侧 turn 一定可得，页界不切 turn，跨 turn/run 同名 id 不误合并）。
  toolCards: new Map(),
  lastCallId: null,
  // CONT-1（C4）：本 run 范围已渲染的终态通知类别与 settled rpc 去重，
  // 迟到/重复完成帧不重复立卡。
  runOutcomeNoted: null,
  settledRpcIds: new Set(),
  // CONT-1（O3）：未尽项交代去重键（settled:<rpc> / live:<outcome> /
  // turn:<seq>）；live 终态、settled 帧与重载回放三条入口同一交代只出一次。
  accountedKeys: new Set(),
  // R2-F4/R3-F1：挂起中的交代键→发起时的 owner 快照（同键排他；旧
  // 请求的清理只作用于仍映射到自己的占位）。
  accountingInFlightOwners: new Map(),
  // O3：回放流中最新的 turn_ended 原因（replay.end 时用于复现未尽项交代）。
  lastTurnEndReason: null,
  lastTurnEndSeq: null,
  history: {
    hasMore: false,
    loading: false,
    firstSeq: null,
    replayTarget: null,
    outline: [],
    mapItems: [],
    mapSpace: null,
    mapRange: null,
    mapSeqToIndex: new Map(),
    mapPreviewByTurn: new Map(),
    liveReplyPreview: null,
    activeMapSeq: null,
    jumping: false,
    replaying: false,
  },
  draft: {
    clientDraftId: newOpaqueClientId('draft'),
    clientMessageId: newOpaqueClientId('message'),
    scope: null,
    images: [],
    epoch: 0,
    sending: false,
    queuedClientMessageId: null,
    notice: '',
  },
};

const dom = {};
for (const id of [
  'landing', 'connect-form', 'connect-token', 'connect-error', 'app', 'sidebar',
  'mobile-sidebar-open', 'mobile-sidebar-close', 'sidebar-backdrop',
  'project-name', 'project-root', 'session-title', 'conn-status', 'sidebar-connection', 'sidebar-footnote',
  'header-model', 'header-permission', 'sessions-open', 'session-search', 'session-count',
  'session-list', 'session-empty', 'transcript-scroll', 'empty-state', 'transcript',
  'history-status', 'message-map', 'message-map-track', 'message-map-preview',
  'prompt', 'send', 'suggest', 'cancel', 'run-state', 'composer-permission', 'composer-shell',
  'model-picker-trigger', 'model-picker-label', 'model-picker',
  'model-picker-current', 'model-picker-list', 'model-picker-key', 'model-picker-error',
  'model-picker-manage',
  'attachment-input', 'attachment-open', 'attachment-rail', 'attachment-summary', 'drop-overlay',
  'suggestion-panel', 'suggestion-text', 'suggestion-use', 'suggestion-ignore', 'suggestion-dismiss',
  'composer-permission-label', 'plan-mode-badge', 'inspector', 'inspector-toggle', 'inspector-close',
  'detail-run', 'detail-seq', 'detail-session', 'detail-model', 'detail-protocol',
  'detail-context', 'detail-budget', 'compact-session', 'capability-list', 'detail-mcp', 'mcp-servers',
  'settings-open', 'settings-dialog', 'theme-options', 'reading-options', 'reading-settings-error',
  'utility-naming-enabled', 'utility-summary-enabled', 'utility-suggestions-enabled', 'utility-followups-enabled', 'utility-steer-reception-enabled',
  'utility-settings-error', 'utility-settings-saved',
  'market-open', 'market-dialog', 'market-close', 'market-search',
  'market-status', 'market-list',
]) {
  dom[id] = document.getElementById(id);
}
dom['session-search'].before(svgIcon('search'));

// The desktop shell asks synchronously before starting an installation wait.
// No RPC or draft mutation is performed by these display-only guards.
window.addEventListener('clat-desktop-install-lock',event=>{
  if(!window.__TAURI__||event.defaultPrevented)return;
  const heldText=[...composerDrafts].some(([owner,draft])=>owner!==composerScope&&draft.text.trim());
  if(dom.prompt.value.trim()||state.draft.images.length||state.draft.sending||pendingTextSteering.size||heldText||state.switching||state.compactionActive) {event.preventDefault();return;}
  state.desktopUpdateLocked=true;syncInteractionControls();
});
window.addEventListener('clat-desktop-install-unlock',()=>{
  if(!window.__TAURI__)return;
  state.desktopUpdateLocked=false;syncInteractionControls();
});

function applyPresentation() {
  if (context.isActive()) document.documentElement.dataset.theme = state.theme;
  dom.app.dataset.sidebar = state.sidebar;
  dom.app.style.setProperty('--sidebar-width', state.sidebarWidth + 'px');
  dom.app.dataset.inspector = state.inspector;
  dom.app.style.setProperty('--inspector-width', state.inspectorWidth + 'px');
  dom.app.dataset.messageLayout = state.messageLayout;
  dom.app.dataset.showMessageTime = String(state.showMessageTime);
  dom['reading-options'].querySelector('[name="showMessageTime"]').checked = state.showMessageTime;
  dom['sessions-open'].setAttribute('aria-expanded', String(state.sidebar === 'expanded'));
  dom['inspector-toggle'].setAttribute('aria-expanded', String(state.inspector === 'open'));
  const themeRadio = document.querySelector(`input[name="theme"][value="${state.theme}"]`);
  if (themeRadio) themeRadio.checked = true;
  for (const key of ['messageLayout', 'processView']) {
    const radio = dom['reading-options'].querySelector(`input[name="${key}"][value="${state[key]}"]`);
    if (radio) radio.checked = true;
  }
  syncPanelAccessibility();
  workbenchShell?.workProgress?.redrawTheme();
}

applyPresentation();

/* —— RPC and stream transport ————————————————————————————— */

function authHeaders() {
  return state.token ? { Authorization: 'Bearer ' + state.token } : {};
}

async function rpc(method, params, options) {
  if (/^(editor|git|terminal)\./.test(method)) requireBuiltin("builtin.development");
  if (method === "draft.open") requireBuiltin("builtin.draft_images");
  if ((method.startsWith('editor.') || method.startsWith('terminal.')) && params?.clientId) {
    await developmentClientSession.ready;params={...params,clientId:developmentClientSession.id};
  }
  if (Number.isSafeInteger(state.selectionGeneration) && [
    'session.new', 'session.switch', 'session.rename', 'session.compact', 'permission.set',
    'draft.open', 'prompt.settings.save', 'prompt.suggest', 'command.run', 'prompt.send', 'steer.send', 'run.cancel', 'model.overrides.set', 'turn.restore', 'session.organize',
    'input.submit', 'input.update', 'input.recall', 'input.delete', 'input.interject',
  ].includes(method)) {
    params = { ...params, expected_selection_generation: (params?.expected_selection_generation ?? state.selectionGeneration) };
  }
  const response = await fetch((method === 'host.describe' ? '' : workspacePrefix) + '/api/' + method, {
    method: 'POST',
    headers: {
      ...authHeaders(),
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(params || {}),
    signal: options?.signal,
  });
  const body = await response.json().catch(() => null);
  if (!body || typeof body.ok !== 'boolean') {
    throw Object.assign(CLATI18n.error(CLATI18n.msg("web.malformed_rpc_reply", {}, "malformed rpc reply")), { code: 'internal' });
  }
  if (body.ok) return body.value;
  const raw = (body.error && body.error.message) || CLATI18n.msg("web.request_failed", {}, "request failed");
  const presentation = body.error && body.error.presentation;
  const error = CLATI18n.error(CLATI18n.view(() => CLATI18n.present(presentation,raw)));
  error.code = (body.error && body.error.code) || 'internal';
  error.authentication = body.error && body.error.authentication;
  error.presentation = presentation;
  error.technical = raw;
  throw error;
}

function parseSseBlock(block) {
  let event = null;
  const dataLines = [];
  for (const rawLine of block.split('\n')) {
    const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine;
    if (line === '' || line.startsWith(':')) continue;
    if (line.startsWith('event:')) event = line.slice(6).trim();
    else if (line.startsWith('data:')) dataLines.push(line.slice(5).replace(/^ /, ''));
  }
  if (dataLines.length === 0) return null;
  return { event: event || 'message', data: dataLines.join('\n') };
}

function parseJson(text) {
  try { return JSON.parse(text); } catch (_) { return null; }
}

async function openStream() {
  closeQuestionCards();
  if (state.stream) state.stream.abort();
  const controller = new AbortController();
  state.stream = controller;
  const response = await fetch(workspacePrefix + '/api/events', {
    headers: authHeaders(),
    signal: controller.signal,
  });
  if (!response.ok || !response.body) {
    const reply = await response.json().catch(() => null);
    throw Object.assign(new Error('event stream rejected: HTTP ' + response.status), {
      code: reply?.error?.code || 'internal',
      authentication: reply?.error?.authentication,
    });
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let scanned = 0;
  let sliceStart = performance.now();
  for (;;) {
    const { done, value } = await reader.read();
    if (state.stream !== controller) return;
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let boundary;
    while ((boundary = buffer.indexOf('\n\n', scanned)) !== -1) {
      const block = buffer.slice(0, boundary + 2);
      buffer = buffer.slice(boundary + 2);
      scanned = 0;
      const frame = parseSseBlock(block);
      if (frame && state.stream === controller) handleFrame(frame);
      // Buffered reads can drain the whole transcript without a browser task
      // boundary. Leave room for sidebar input and paint during long replays.
      if (state.history.replaying && performance.now() - sliceStart >= 12) {
        await new Promise(resolve => setTimeout(resolve, 0));
        if (state.stream !== controller) return;
        sliceStart = performance.now();
      }
    }
    scanned = Math.max(0, buffer.length - 1);
  }
  throw Object.assign(new Error('event stream ended'), { code: 'stream-ended' });
}

function setConnStatus(text, stateName) {
  CLATI18n.bind(dom['conn-status'], "textContent", () => text);
  dom['conn-status'].dataset.state = stateName;
  const loading = document.getElementById('conversation-loading');
  loading.hidden = stateName === 'live' || (state.sessionsLoaded && !state.switching);
  CLATI18n.bind(loading, 'textContent', () => CLATI18n.msg(stateName === 'reconnecting'
    ? 'web.reconnecting' : 'web.loading_conversation'));
  dom['conn-status'].dispatchEvent(new Event('clat:connection-state'));
  dom['sidebar-footnote'].dataset.state = stateName;
  const alert=document.getElementById('context-connection');
  if(alert){alert.hidden=stateName==='live';CLATI18n.bind(alert,'textContent',()=>text);}
  CLATI18n.bind(dom['sidebar-connection'], "textContent", () => stateName === 'live'
    ? CLATI18n.msg("web.local_runtime_connected", {}, "Local runtime connected")
    : String(text).replace('…', ''));
}

async function refreshBuiltinAvailability() {
  const request = state.builtinAvailabilityRequest = (state.builtinAvailabilityRequest || 0) + 1;
  const prefix = workspacePrefix;
  try {
    const description = await rpc('host.describe', {});
    if (request !== state.builtinAvailabilityRequest || prefix !== workspacePrefix) return;
    if (typeof description.instance_id === 'string' && description.builtin_availability) {
      state.builtinAvailability = description.builtin_availability;
    }
    state.composerStorageRoot = description.storage_root ?? null;
    void hydrateComposerDraft(state.workbench);
    if (state.workbench) void stageReadyComposerImages();
    window.dispatchEvent(new Event('clat:builtin-availability'));
  } catch (error) {
    if (request === state.builtinAvailabilityRequest) {
      state.composerStorageRoot ??= null;
      void hydrateComposerDraft(state.workbench);
      console.warn('[clat] startup availability failed:', error.message);
    }
  }
}

async function connect() {
  resetRewindAction();
  state.workbench = null;
  state.workbenchRequest = (state.workbenchRequest || 0) + 1;
  state.builtinAvailability = null;
  window.dispatchEvent(new Event('clat:builtin-availability'));
  void refreshBuiltinAvailability();
  const availabilityRequest = state.builtinAvailabilityRequest;
  setConnStatus(CLATI18n.msg("web.connecting", {}, "connecting…"), 'connecting');
  try {
    await openStream();
  } catch (error) {
    if (availabilityRequest !== state.builtinAvailabilityRequest) return;
    state.builtinAvailabilityRequest++;
    state.builtinAvailability = null;
    state.workbench = null;
    state.workbenchRequest++;
    window.dispatchEvent(new Event('clat:builtin-availability'));
    if (error.name === 'AbortError') return;
    resetRewindAction();
    closeQuestionCards();
    state.connected = false;
    conversationRounds.stop();
    runActivity.hide();
    state.runActive = false;
    state.turnTarget = null;
    state.nextTurnTarget = null;
    state.turnRevision++;
    context.changed();
    updateRunState('');
    updateRunDetail();
    if (error.authentication === 'invalid_credentials') {
      state.token = '';
      clearAuthToken();
      await boot();
      return;
    }
    setConnStatus(CLATI18n.msg('web.reconnecting'), 'reconnecting');
    const delay = state.reconnectDelayMs;
    state.reconnectDelayMs = Math.min(delay * 2, 10000);
    setTimeout(connect, delay);
  }
}

function stopApp() {
  conversationRounds.stop();
  runActivity.hide();
  closeQuestionCards();
  if (state.stream) state.stream.abort();
  clearTranscriptAttachmentUrls();
  hide(dom.app);
  show(dom.landing);
  dom['connect-token'].focus();
}

function resubscribe() {
  if (state.stream) state.stream.abort();
  state.reconnectDelayMs = 1000;
  connect();
}

/* —— SSE projection ——————————————————————————————————————— */

// 事故隔离（2026-11-08 插话冻结事故）：任何事件处理异常只损失该事件
// 的 UI 效果，绝不冒泡进 openStream 的泵循环——否则一次 ReferenceError
// 就会 reject 整个事件流，触发「重连 → 全量重放 → 再抛」风暴（会话运
// 行中↔停止横跳、界面与队列冻结、host serve 层被重放锤死）。
function handleFrame(frame) {
  try {
    dispatchFrame(frame);
  } catch (error) {
    console.error('[clat] event frame handler failed:', frame.event, error);
  }
}

function dispatchFrame(frame) {
  const payload = parseJson(frame.data);
  if (!payload) {
    console.warn('[clat] non-JSON frame dropped:', frame.event);
    return;
  }
  observePageNotification(frame.event, payload.ctl);
  switch (frame.event) {
    case 'replay': handleReplay(payload.replay); break;
    case 'event': handleLive(payload.event); break;
    case 'subscribed': onSubscribed(payload.ctl || payload); break;
    case 'approval.requested': onApprovalRequested(payload.ctl); break;
    case 'prompt.settled': onSettled(payload.ctl); break;
    case 'notice': onNotice(payload.ctl); break;
    case 'replay.begin':
      resetRewindAction();
      state.nextTurnRpcId = null;
      composerReceiptIds.clear();
      conversationRounds.reset();
      runActivity.clear();
      workbenchShell?.workProgress?.resetReplay();
      resetConversationFind();
      clearTranscriptAttachmentUrls();
      dom.transcript.replaceChildren();
      show(dom['empty-state']);
      state.run = null;
      state.runActive = false;
      state.turnTarget = null;
      state.nextTurnTarget = null;
      state.turnRevision++;
      state.lastUsage = null;
      // ORDER-1/CONT-1：转录重建即清配对注册表与终态去重记忆，随后
      // replay/live 重建等价逻辑序（O3）。
      clearToolCardScope();
      resetOptimisticSteering();
      state.runOutcomeNoted = null;
      state.settledRpcIds.clear();
      state.accountedKeys.clear();
      state.accountingInFlightOwners.clear();
      state.lastTurnEndReason = null;
      state.lastTurnEndSeq = null;
      state.history.hasMore = Boolean(payload.has_more);
      state.history.firstSeq = null;
      state.history.loading = false;
      state.history.replayTarget = null;
      state.history.replaying = true;
      syncHistoryStatus();
      updateRunDetail();
      break;
    case 'replay.end':
      syncEmptyState();
      state.history.replaying = false;
      conversationRounds.refresh();
      workbenchShell?.workProgress?.finishReplay();
      snapToLatest();
      syncActiveMapItem();
      // O3/C1（J1 冷恢复/重连，AG5-R1 F5）：回放重建后，最后一个 turn
      // 的真实终态同样要可再现——run 状态栏恢复与 live 相同词汇的常驻
      // 终态文案（活跃 Run 到来时 run_started 会重置为 running）；
      // 已完成 turn 的未尽项交代以 turn seq 去重再现。
      if (!state.runActive) {
        // R2-F1：刚完成的回放重建就是当前转录的权威状态——常驻文案随
        // 重建内容覆盖（前一会话/前一运行的文案不得阻挡恢复）。活跃
        // Run 到来时 run_started 会重置为 running。
        const idle = replayedIdleText(state.lastTurnEndReason);
        if (idle) updateRunState(idle);
        if (state.lastTurnEndReason === 'completed') {
          accountUnfinishedWork('completed', 'turn:' + state.lastTurnEndSeq);
        }
      }
      break;
    default:
      console.warn('[clat] unknown frame type:', frame.event);
  }
}

function handleReplay(event) {
  if (!event || !event.type) return;
  if (Number.isSafeInteger(event.seq)) {
    state.history.firstSeq = state.history.firstSeq === null
      ? event.seq : Math.min(state.history.firstSeq, event.seq);
  }
  let node = null;
  switch (event.type) {
    case 'user_message':
      acceptComposerReceipt(event.client_message_id);
      pendingTextSteering.delete(event.client_message_id);
      settleQueuedDraft(event.client_message_id);
      node = addUserMessage(event.text, event.content_blocks, event.client_message_id);
      break;
    case 'assistant_message': {
      // ORDER-LIVE-1/O1：无正文且无 reasoning 的中间模型步（纯 tool_calls
      // 声明）不渲染空回复气泡——与 live 的懒开气泡同形，live/回放等价。
      if (!(event.text || '').trim() && !event.reasoning) break;
      const bubble = addAssistantMessage();
      node = bubble.node;
      if (event.phase === 'commentary') bubble.node.classList.add('commentary');
      if (event.reasoning) bubble.setReasoning(event.reasoning);
      bubble.appendBody(event.text || '');
      bubble.finishBody();
      // ORDER-1：assistant 的 tool_calls 声明不单独开卡——TUI 将其作为
      // assistant 项数据不渲染；卡由 tool_requested 在请求位点唯一创建。
      break;
    }
    case 'permission_checked':
      node = addPermissionNotice(event);
      break;
    case 'tool_requested':
      // 请求位点唯一开卡；缺失 call.id 的旧协议事件不注册（结果卡自建）。
      node = openToolCard(
        event.call && event.call.name,
        jsonText(event.call && event.call.arguments),
        (event.call && event.call.id) || null,
        toolCardKey(event.call && event.call.id, event.turn),
      );
      break;
    case 'tool_finished': {
      const key = toolCardKey(event.call_id, event.turn);
      const settled = settleToolCard(
        event.call_id || null,
        key,
        '← ' + jsonText(event.output),
        Boolean(event.is_error),
        event.tool,
        undefined,
        uiToolError(event.tool, event.output, event.is_error),
      );
      node = settled;
      if (node && Number.isSafeInteger(event.seq)) node.dataset.resultSeq = String(event.seq);
      break;
    }
    case 'retry_scheduled':
      node = addNoticeLine(CLATI18n.msg("web.line_value_in_valuems",{value1:(event.retry),value2:(event.delay_ms)},"#{value1} in {value2}ms"), event.type);
      break;
    case 'model_failover':
      node = addNoticeLine(formatModelFailover(event), event.type);
      break;
    case 'turn_ended':
      // R2-F1：保持生产的 reason 原形状（字符串或 {error}/{aborted} 对象
      // ——serve shapes.rs 两种都发），终态恢复层负责解释；入口不再丢弃。
      state.lastTurnEndReason = event.reason === undefined ? null : event.reason;
      state.lastTurnEndSeq = Number.isSafeInteger(event.seq) ? event.seq : state.lastTurnEndSeq;
      node = addTurnEndNotice(event);
      break;
    case 'compaction': node = renderCompactionDisclosure(event); break;
    default: console.warn('[clat] unknown replay type:', event.type);
  }
  if (node && Number.isSafeInteger(event.seq)) {
    node.dataset.seq = String(event.seq);
    if (node.classList.contains("msg")) messageTime(node,event.time_ms);
    node.dataset.turn = String(event.turn || 0);
    decorateConversationBookmarks();
    updateConversationFind();
  }
  conversationRounds.replay(event,node);
  runActivity.observeReplay(event);
  workbenchShell?.workProgress?.onReplayEvent(event);
}

function handleLive(event) {
  if (!event || !event.type) return;
  switch (event.type) {
    case 'run_started': {
      state.lastFailedAssistantNode = null;
      resetRewindAction();
      const previousPencil = lastUserBubble()?.querySelector('.message-rewind-pencil');
      if (previousPencil) previousPencil.hidden = true;
      acceptComposerReceipt(event.client_message_id);
      conversationRounds.begin();
      void refreshWorkbench();
      void refreshSessions();
      liveMessageBase=boundOutlineBase(state.history.outline); liveMessageNodes=[];
      resetOptimisticSteering(event.client_message_id);
      invalidateSuggestion(); clearRoundFollowups();
      state.runActive = true;
      state.turnTarget = state.nextTurnTarget;
      state.nextTurnTarget = null;
      state.turnRevision++;
      runActivity.begin();
      workbenchShell?.workProgress?.onRunStarted();
      // ORDER-1/CONT-1：新 run 开工即清配对与终态去重记忆——不同 run 的
      // 同名 call_id 不误合并，旧 run 的重复完成帧不再立第二张终态卡。
      clearToolCardScope();
      state.runOutcomeNoted = null;
      for (const key of state.accountedKeys) if (key.startsWith('live:')) state.accountedKeys.delete(key);
      updateRunState(CLATI18n.msg('web.running'));
      updateRunDetail();
      syncInteractionControls();
      state.run = null;
      if (event.prompt || event.content_blocks?.length) {
        const message = addUserMessage(event.prompt, event.content_blocks, event.client_message_id);
        liveMessageNodes.push(message);
        exposeActiveRewind(message, state.nextTurnRpcId);
      }
      state.nextTurnRpcId = null;
      break;
    }
    case 'model_requested':
      runActivity.onModelRequested();
      outputSpeed?.onModelRequested(event);
      workbenchShell?.workProgress?.onModelRequested();
      // ORDER-LIVE-1/O1：不急开回复气泡——气泡由首个正文/reasoning 增量懒
      // 开（无正文的纯工具步不产生空气泡）；气泡位置因此落在它之前的
      // 工具卡之后，保持因果顺序。重试（无 model_responded 分隔）继续追
      // 加到同一气泡。
      addModelRequestTrace(event);
      state.run = state.run || {};
      break;
    case 'model_failover':
      addNoticeLine(formatModelFailover(event), event.type);
      break;
    case 'model_stream': {
      // ORDER-LIVE-1/O1：气泡懒开仅由带内容的增量触发——tool_call_completed
      // 等非正文帧不得开空气泡（无正文的纯工具步不渲染回复项）。
      const inner = event.event || {};
      outputSpeed?.onModelStream(inner);
      workbenchShell?.workProgress?.onModelStream(inner);
      runActivity.onModelStream(inner);
      if (inner.type === 'text_delta' || inner.type === 'refusal_delta') {
        ensureAssistant().appendBody(inner.delta || '');
      } else if (inner.type === 'reasoning_delta' || inner.type === 'reasoning_summary_delta') {
        const bubble = ensureAssistant();
        bubble.setTraceKind(inner.type);
        bubble.appendReasoning(inner.delta || '');
      }
      break;
    }
    case 'model_responded':
      outputSpeed?.onModelResponded();
      if (state.run && state.run.assistant) {
        const commentary = Boolean(event.outcome && event.outcome.tool_calls > 0);
        if (commentary) state.run.assistant.node.classList.add('commentary');
        state.run.assistant.finishReasoning();
        state.run.assistant.finishBody();
        if (!commentary) noteLiveMapReply(state.run.assistant.node);
        // ORDER-LIVE-1/O1：解除复用资格——下一个模型步的增量必须懒开新气
        // 泡（落在已完成的工具卡之后），不得回填到工具前的旧回复项。
        state.run.assistant = null;
      }
      addTraceEvent(event.type, turnEndText(event.finish_reason));
      break;
    case 'tool_requested': {
      state.run = state.run || {};
      runActivity.onToolRequested(event.call);
      workbenchShell?.workProgress?.onToolRequested(event);
      const callId = event.call && event.call.id;
      state.lastCallId = callId || state.lastCallId;
      // live 帧 run 内配对：键 = call_id（run_started 已清场）。
      openToolCard(event.call && event.call.name, jsonText(event.call && event.call.arguments), callId || null, callId || null);
      break;
    }
    case 'permission_checked':
      addPermissionNotice(event);
      break;
    case 'permission_denied':
      addPermissionRecord(event.tool, {deny:event.reason || ''}, event.type);
      // 与 TUI 同语义：live 拒绝不带 call id，落定最近一次请求的卡。
      denyToolCard(state.lastCallId, event.reason);
      workbenchShell?.workProgress?.onPermissionDenied(state.lastCallId, event.tool);
      break;
    case 'tool_started':
      runActivity.onToolStarted(event);
      workbenchShell?.workProgress?.onToolStarted(event);
      break;
    case 'tool_finished': {
      runActivity.onToolFinished(event.result);
      workbenchShell?.workProgress?.onToolFinished(event);
      const result = event.result || {};
      settleToolCard(
        result.call_id || null,
        result.call_id || null,
        '← ' + jsonText(result.output),
        Boolean(result.is_error),
        result.tool_name,
        undefined,
        uiToolError(result.tool_name, result.output, result.is_error),
      );
      if (!result.is_error && ['todo_write', 'update_plan', 'exit_plan_mode'].includes(result.tool_name)) {
        if (result.tool_name === 'exit_plan_mode') refreshWorkbench();
        void refreshShellContext();
      }
      break;
    }
    case 'steering_applied':
      acceptComposerReceipt(event.client_message_id);
      dismissAcceptedInputFeedback(event.client_message_id);
      void refreshPendingInputs();
      pendingTextSteering.delete(event.client_message_id);
      settleQueuedDraft(event.client_message_id);
      // INV-OE2：乐观回显命中则原地转正；未命中（他端发送 / 重放路径）
      // 维持现状 push 正式节点。
      if (!settleOptimisticSteering(event.client_message_id)) {
        liveMessageNodes.push(addUserMessage(event.text || '', event.content_blocks));
      }
      addNoticeLine('', event.type);
      break;
    case 'run_completed':
    case 'run_cancelled':
    case 'run_failed':
      finishRun(event);
      break;
    default:
      console.warn('[clat] unknown RunEvent type:', event.type);
  }
  bindLiveMessageSeqs(state.history.outline);
  syncActiveMapItem();
  scrollIfFollowing();
}

function finishRun(event) {
  hideActiveRewind();
  invalidateSuggestion();
  outputSpeed?.onRunFinished(event);
  workbenchShell?.workProgress?.onRunFinished(event);
  if (state.run && state.run.assistant) {
    state.run.assistant.finishReasoning();
    state.run.assistant.finishBody();
  }
  state.lastFailedAssistantNode =
    event.type === 'run_failed' && state.run && state.run.assistant ? state.run.assistant.node : null;
  state.runActive = false;
  state.turnTarget = null;
  state.turnRevision++;
  state.run = null;
  runActivity.clear();
  conversationRounds.finish(event.type === 'run_completed');
  const restoredText = finishTextSteering();
  // INV-OE3：未 claim 的乐观回显在终态一并移除（现代 input.submit 路径
  // 的条目仍留在 Host 队列，由队列 UI 继续展示，下一 run 重新入转录）。
  finishOptimisticSteering();
  const restoredDraft = restoreQueuedDraft() || restoredText;
  updateRunState(restoredDraft ? CLATI18n.msg("web.run_ended_before_steering_was_applied_draft_restored", {}, "run ended before steering was applied; draft restored") : '');
  updateRunDetail();
  syncInteractionControls();
  if (event.type === 'run_failed') {
    // CONT-1（C4）：live 终态与 prompt.settled 是同一终点的两条腿，任一
    // 先到即立唯一终态卡（noteRunOutcome 去重），另一条不再重复。
    if (noteRunOutcome('failed')) {
      addVerdict('failed', CLATI18n.msg("web.line_run_failed_value",{value1:((event.message || CLATI18n.msg("web.unknown_error", {}, "unknown error")))},"run failed — {value1}"));
    }
    updateRunState(CLATI18n.msg("web.line_run_failed_value",{value1:((event.message || CLATI18n.msg("web.unknown_error", {}, "unknown error")))},"run failed — {value1}"));
    refreshStoppedMessageEditor();
  }
}

/// CONT-1（C4）：本 run 范围内每个终态类别只立一次卡；run_started 与
/// replay.begin 清场。返回 false 表示该类别已呈现，调用方跳过。
function noteRunOutcome(kind) {
  if (state.runOutcomeNoted === kind) return false;
  state.runOutcomeNoted = kind;
  return true;
}

function onSubscribed(ctl) {
  invalidateSuggestion();
  observeComposerSession(ctl.session_id || null, ctl.selection_generation);
  closeCommandPanel();
  refreshCommandCatalog();
  state.selectionGeneration = ctl.selection_generation;
  anchorAccountingOwner();
  state.connected = true;
  state.reconnectDelayMs = 1000;
  setConnStatus(CLATI18n.msg('web.live'), 'live');
  setSwitching(false);
  if (ctl && Object.prototype.hasOwnProperty.call(ctl, 'session_id')) {
    state.sessionId = ctl.session_id || null;
  }
  outputSpeed?.onSessionChange(state.sessionId);
  workbenchShell?.workProgress?.onSessionChange(state.sessionId);
  renderConversationSummary();
  syncContextUsageReader();
  conversationRounds.scope(state.sessionId);
  state.history.liveReplyPreview = null;
  state.history.outline = Array.isArray(ctl && ctl.message_outline) ? ctl.message_outline : [];
  renderMessageMap(); syncMessageTimes(); void refreshUsage();
  if (stoppedTurnCanRewind(state.lastTurnEndReason)) refreshStoppedMessageEditor();
  if(!state.runActive)void loadRoundFollowups('', 'read');
  syncPlanModeBadge();
  refreshWorkbench();
  refreshUtilitySettings();
  refreshSessions();
}

function onApprovalResolved(ctl) {
  if (!ctl || !ctl.rpc_id) return;
  runActivity.resume('round.waiting_approval',ctl.rpc_id);
  workbenchShell?.workProgress?.onWaitingChange(ctl.rpc_id, false, 'approval');
  for (const card of document.querySelectorAll('.approval-card')) {
    if (card.dataset.rpcId !== ctl.rpc_id) continue;
    // A confirmed local answer owns its final wording. Other clients retain
    // their late-answer path; the host remains the first-answer-wins arbiter.
    if (!card.querySelector('.actions button')) continue;
    card.classList.add('resolved');
    CLATI18n.bind(card.querySelector('.resolution'), "textContent", () => CLATI18n.msg("web.answered_or_closed_by_host", {}, "answered or closed by host"));
  }
}

function onApprovalRequested(ctl) {
  if (!ctl || !ctl.rpc_id) return;
  const request = ctl.request || {};
  if(!ctl.acp_session_id && (!ctl.automatic_session_id||ctl.automatic_session_id===state.sessionId)){runActivity.wait(CLATI18n.msg('round.waiting_approval'),ctl.rpc_id);workbenchShell?.workProgress?.onWaitingChange(ctl.rpc_id,true,'approval');}
  const card = el('div', 'approval-card');
  card.dataset.rpcId = ctl.rpc_id;
  const title = el('div', 'title', () => (CLATI18n.msg("web.line_permission_required_value",{value1:toolDisplayName(request.tool)},"Permission required — {value1}")));
  const meta = el('div', 'note', () => (permissionEffectLabel(request.effect) + ' · ' + CLATI18n.present(request.presentation, request.reason || '')));
  const args = el('div', 'args', () => CLATI18n.msg('web.tool_action.identifier', {name:request.tool || ''}) + '\n' + jsonText(request.arguments));
  const actions = el('div', 'actions');
  const note = el('div', 'note resolution', () => (''));
  const resolve = (text) => {
    card.classList.add('resolved');
    CLATI18n.bind(note, "textContent", () => text);
    actions.replaceChildren();
  };

  for (const decision of ['allow', 'deny']) {
    const button = el(
      'button', decision === 'allow' ? 'primary' : 'ghost', () => (decision === 'allow' ? CLATI18n.msg("web.allow_short",{},"Allow") : CLATI18n.msg("web.deny_short",{},"Deny")),
    );
    button.type = 'button';
    button.addEventListener('click', async () => {
      button.disabled = true;
      try {
        await rpc('approval.respond', { rpcId: ctl.rpc_id, decision });
        resolve(CLATI18n.msg("web.line_answered_value",{value1:(decision)},"answered: {value1}"));
      } catch (error) {
        if (error.code === 'not-pending') resolve(CLATI18n.msg("web.already_answered_elsewhere", {}, "already answered elsewhere"));
        else {
          button.disabled = false;
          CLATI18n.bind(note, "textContent", () => CLATI18n.msg("web.line_error_value",{value1:(error.message)},"error: {value1}"));
        }
      }
    });
    actions.appendChild(button);
  }
  card.append(title, meta, args, actions, note);
  if (ctl.acp_session_id) appendAcpInteraction(ctl.acp_session_id, card);
  else appendHostInteraction(card, ctl.automatic_session_id);
  scrollIfFollowing();
}

function onSettled(ctl) {
  if (ctl?.receipt?.state === 'committed') acceptComposerReceipt(ctl.receipt.client_message_id);
  const outcome = (ctl && ctl.outcome) || {};
  if (Array.isArray(ctl && ctl.message_outline)) {
    state.history.liveReplyPreview = null;
    state.history.outline = ctl.message_outline;
    renderMessageMap(); syncMessageTimes();
  }
  state.lastUsage = outcome.usage || null;
  // CONT-1（C4）/AG5-R1 F4：settled 帧双门——
  // ① prompt_rpc_id 去重（重连/迟到重复不重复立卡）；
  // ② 归属检查：只有当前没有活跃 Run 且不在回放重建窗口时，该 settled
  //   才属于"当前终端窗口"。新 run_started 之后到达的旧 settled（未见
  //   过的 rpc id）不立 verdict、不改 run 状态、不做交代——runActive
  //   是活跃 Run 的事实来源，终态文案不得与它矛盾。
  const rpcId = typeof (ctl && ctl.prompt_rpc_id) === 'string' ? ctl.prompt_rpc_id : null;
  const editingStoppedTurn = settlePendingRewind(rpcId, outcome.type, ctl?.stopped_prompt);
  const ownsTerminal = !state.runActive;
  const fresh = !rpcId || !state.settledRpcIds.has(rpcId);
  if (fresh && ownsTerminal) {
    if (rpcId) state.settledRpcIds.add(rpcId);
    switch (outcome.type) {
      case 'completed':
        if (noteRunOutcome('completed')) {
          addVerdict('completed', CLATI18n.msg("web.line_completed_value_turns_value",{value1:((outcome.turns || 0)),value2:(usageText(outcome.usage))},"completed · {value1} turns · {value2}"));
        }
        break;
      case 'cancelled':
        if (!editingStoppedTurn) refreshStoppedMessageEditor();
        if (noteRunOutcome('cancelled')) {
          addVerdict('cancelled', CLATI18n.msg("web.line_cancelled_after_value_turns",{value1:((outcome.turns || 0))},"cancelled after {value1} turns"));
        }
        break;
      case 'failed':
        // INV-DSF3：安全拒答时撤回已流式展示的拒绝回复节点，不得当最终回答保留。
        if (outcome.hint === 'content_refused') {
          const refusedNode = state.lastFailedAssistantNode || (state.run && state.run.assistant && state.run.assistant.node) || null;
          if (refusedNode) {
            refusedNode.remove();
            const liveIdx = liveMessageNodes.indexOf(refusedNode);
            if (liveIdx !== -1) liveMessageNodes.splice(liveIdx, 1);
          }
          state.lastFailedAssistantNode = null;
        }
        refreshStoppedMessageEditor();
        if (noteRunOutcome('failed')) {
          addVerdict('failed', CLATI18n.msg("web.line_failed_value",{value1:((outcome.error || CLATI18n.msg("web.unknown_error", {}, "unknown error")))},"failed — {value1}"));
        }
        break;
      default: console.warn('[clat] unknown settled outcome:', outcome.type);
    }
    // 失败终态的定向提示行——不依赖哪条腿先立终态卡（verdict 去重
    // 与提示行独立；settled 帧自带 hint 码，重复帧已被 fresh 门拦下）。
    if (outcome.type === 'failed' && outcome.hint) {
      const hintText = turnHintText(outcome.hint);
      if (hintText) addNoticeLine(hintText);
    }
    if (outcome.type === 'completed' && rpcId && context.isActive() && !dom.transcript.closest('.hidden,[hidden]') && state.utilitySettings?.automatic_followups !== false && builtinReady('builtin.utility_model')) void loadRoundFollowups(rpcId);
    accountUnfinishedWork(outcome.type, rpcId ? `settled:${rpcId}` : `live:${outcome.type}`);
    const idleText = settledIdleText(outcome.type);
    if (idleText && (!String(state.runStateText) || state.runStateText?.key === 'web.running')) {
      updateRunState(idleText);
    }
  }
  refreshSessions();
  refreshWorkbench(); void refreshUsage();
  scrollIfFollowing();
}



/// AG5-R1 F5：journal turn_ended reason → 常驻终态文案（与 settled
/// 路径同词汇）。用户中止（aborted: user）与 interrupted 视为取消；
/// error/其它异常终态如实标注失败可见；未知形状退守中性文案，不虚构。
function replayedIdleText(reason) {
  if (reason === 'completed') return CLATI18n.msg("web.run_completed_send_a_message_to_continue", {}, "run completed — send a message to continue");
  if (reason === 'interrupted') return CLATI18n.msg("web.run_cancelled_send_a_message_to_continue", {}, "run cancelled — send a message to continue");
  if (reason && typeof reason === 'object') {
    if (reason.aborted === 'user') return CLATI18n.msg("web.run_cancelled_send_a_message_to_continue", {}, "run cancelled — send a message to continue");
    if (typeof reason.error === 'string') return CLATI18n.msg("web.run_failed_see_the_failure_notice_above", {}, "run failed — see the failure notice above");
    return CLATI18n.msg("web.run_ended_see_the_transcript_above", {}, "run ended — see the transcript above");
  }
  if (typeof reason === 'string' && reason) return CLATI18n.msg("web.line_run_ended_value_see_the_transcript_above",{value1:(reason)},"run ended ({value1}) — see the transcript above");
  return '';
}

/// CONT-1（C1）：settled 后的常驻 run 状态文本——run 真实终态持续可见，
/// 不随瞬时提示一起消失；新 run 的 run_started 会重置为 running。
function settledIdleText(type) {
  switch (type) {
    case 'completed': return CLATI18n.msg("web.run_completed_send_a_message_to_continue", {}, "run completed — send a message to continue");
    case 'cancelled': return CLATI18n.msg("web.run_cancelled_send_a_message_to_continue", {}, "run cancelled — send a message to continue");
    case 'failed': return CLATI18n.msg("web.run_failed_see_the_failure_notice_above", {}, "run failed — see the failure notice above");
    default: return '';
  }
}

/// CONT-1（C2/C3）：RunCompleted 只说明本次 Run 终止，不等于用户业务
/// 目标已核验完成。从既有 workflow.details 投影读取 todos（不加新协议面），
/// 存在未完成项时在转录给出诚实交代：可观察的未完成项 + 未核验声明 +
/// 下一步由用户决定（发消息继续）；读不到工作事实就不编造交代，也不做
/// 自动任务完成评分。默认绝不自动开启新 run。
function accountUnfinishedWork(outcomeType, key) {
  if (outcomeType !== 'completed' && outcomeType !== 'cancelled') return;
  if (!key) {
    void renderUnfinishedWorkAccounting(outcomeType, key, null);
    return;
  }
  // R2-F4：同键 in-flight 排他——挂起期间重复的 replay.end/settled 不
  // 发起第二份；归属丢弃时归还（不占名额，保 F1 串会话性质）。
  // R3-F1：占位记录发起时的 owner 快照（key→owner 映射）——同名键在
  // 切换后属于后来者，旧请求的清理只作用于仍映射到自己的占位。
  if (state.accountedKeys.has(key) || state.accountingInFlightOwners.has(key)) return;
  const gateOwner = accountingOwner();
  state.accountingInFlightOwners.set(key, gateOwner);
  void renderUnfinishedWorkAccounting(outcomeType, key, gateOwner);
}


/// AG5-R1 F1：挂起中的异步交代在订阅身份物化的当下锚定（同一订阅握手
/// 的 null→具体填充）；此后（含比较时）任何具体身份变化都是真切换。
function anchorAccountingOwner() {
  // R3-F1：并发挂起可能不止一个——对每个挂起 owner 应用同一物化锚定
  // 规则（未物化身份在订阅握手落地时锁定；锚定后的变化都是真切换）。
  const owners = [
    ...(state.accountingInFlight ? [state.accountingInFlight] : []),
    ...state.accountingInFlightOwners.values(),
  ];
  for (const owner of owners) {
    if (owner.session == null && state.sessionId != null) owner.session = state.sessionId;
    if (owner.selection == null && state.selectionGeneration != null) {
      owner.selection = state.selectionGeneration;
    }
  }
}

/// AG5-R1 F1：异步交代的归属快照——RPC 期间会话/选择代/流任一变化
/// （切会话、重连、重放重建），旧回复一律丢弃且不占用去重名额。
function accountingOwner() {
  return {
    session: state.sessionId,
    selection: state.selectionGeneration,
    stream: state.stream,
  };
}

function sameAccountingOwner(owner) {
  const current = accountingOwner();
  // 锚定语义（AG5-R1 F1）：reload/attach 时 replay.end 先于 subscribed，
  // 发起快照的身份可能尚未物化——首次观察到具体值即锚定为该身份
  // （同一订阅握手的填充）；锚定之后任何具体值的变化都是真切换，
  // 一律丢弃。流对象全程严格同一。
  if (owner.session == null && current.session != null) owner.session = current.session;
  if (owner.selection == null && current.selection != null) {
    owner.selection = current.selection;
  }
  // 见 anchorAccountingOwner：物化锚定发生在订阅身份更新的当下，而不是
  // 比较时——挂起期间后续的身份替换（真切换）不会被误锚。
  return owner.session === current.session
    && owner.selection === current.selection
    && current.stream === owner.stream;
}

async function renderUnfinishedWorkAccounting(outcomeType, key, gateOwner) {
  const owner = gateOwner || accountingOwner();
  if (gateOwner) state.accountingInFlight = gateOwner;
  // R3-F1：清理只作用于本请求自己的资源——占位仍映射到自己的 owner
  // 快照才删除；跨会话/跨连接后同值键的占位属于后来者。in-flight 锚
  // 定槽同样只有仍是自己时才清空。
  const settleKeys = () => {
    if (key && state.accountingInFlightOwners.get(key) === owner) {
      state.accountingInFlightOwners.delete(key);
    }
    if (state.accountingInFlight === owner) state.accountingInFlight = null;
  };
  let todos = null;
  try {
    const details = await rpc('workflow.details', {});
    todos = Array.isArray(details && details.todos) ? details.todos : [];
  } catch (_) {
    settleKeys();
    return;
  }
  const owned = sameAccountingOwner(owner);
  settleKeys();
  if (!owned) return;
  // 归属有效才占用去重名额（丢弃路径不记键，切换回来仍可重新交代）。
  if (key) state.accountedKeys.add(key);
  const open = todos.filter((todo) => todo && todo.status !== 'completed');
  if (open.length === 0) return;
  const total = todos.length;
  const sample = open.slice(0, 5).map((todo) => '"' + (todo.content || 'untitled') + '"').join(', ');
  const more = open.length > 5 ? CLATI18n.msg('web.more_count',{count:open.length-5}) : '';
  const line = addNoticeLine(
    CLATI18n.msg("web.line_value_run_ended_value_of_value_todos_unfinished_task_completion_not_verified_valuevalue_send_a_message_to_continue",{value1:(outcomeType),value2:(open.length),value3:(total),value4:(sample),value5:(more)},"{value1} run ended — {value2} of {value3} todos unfinished · task completion not verified: {value4}{value5} · send a message to continue"),
  );
  line.classList.add('is-warning');
  CLATI18n.attribute(line,'aria-label',()=>CLATI18n.msg("web.unfinished_work_accounting", {}, "Unfinished work accounting"))
}

function onNotice(ctl) {
  if (onQuestionNotice(ctl)) return;
  if (ctl && ctl.kind === 'approval_resolved') {
    onApprovalResolved(ctl.payload);
    return;
  }
  const payload = ctl && ctl.payload;
  switch (ctl && ctl.kind) {
    case 'run_turn_target':
      state.nextTurnTarget = payload?.turn_target || null;
      state.nextTurnRpcId = payload?.prompt_rpc_id || null;
      break;
    case 'message_outline':
      if (Array.isArray(payload?.entries)) {
        state.history.outline = payload.entries;
        renderMessageMap();
      }
      break;
    case 'background_job':
      window.dispatchEvent(new CustomEvent('clat:job-change',{detail:payload}));
      break;
    case 'background_run':
      window.dispatchEvent(new CustomEvent('clat:background-run',{detail:payload}));
      if (payload?.phase === 'settled' && payload.session_id === state.sessionId) resubscribe();
      if (payload?.phase !== 'event') refreshWorkbench();
      break;
    case 'pending_inputs_changed':
      void refreshPendingInputs();
      break;
    case 'workflow_error':
      updateRunState(CLATI18n.present(payload?.presentation, payload?.message));
      refreshWorkbench();
      break;
    case 'input_error':
      updateRunState(CLATI18n.present(payload?.presentation, inputText('failed')));
      refreshWorkbench();
      break;
    case 'selection':
      invalidateSuggestion();
      if (state.stream) state.stream.abort();
      connect();
      refreshWorkbench();
      refreshSessions();
      break;
    case 'models':
      refreshWorkbench();
      refreshUtilitySettings();
      if (pageIsOpen(dom['settings-dialog']) || modelPickerOpen()) refreshModelSettings();
      break;
    case 'run':
      invalidateSuggestion();
      break;
    case 'monitor': void refreshUsage(); break;
    case 'compaction':
      if (payload && payload.status === 'started') {
        state.compactionActive = true;
        updateRunState(CLATI18n.msg("web.compacting_history", {}, "compacting history"));
      } else if (payload && payload.status === 'finished') {
        state.compactionActive = false;
        updateRunState(payload.note ? CLATI18n.present(payload.presentation, String(payload.note)) : CLATI18n.msg("web.compaction_finished", {}, "compaction finished"));
        if (payload.succeeded) {
          void refreshCompactionDisclosure();
        } else {
          addNoticeLine(payload.note ? CLATI18n.present(payload.presentation, String(payload.note)) : CLATI18n.msg("web.compaction_did_not_change_history", {}, "compaction did not change history"));
        }
        refreshWorkbench();
      }
      syncInteractionControls();
      break;
    case 'conversation_summary':
      if (payload?.session_id === state.sessionId) void refreshWorkbench();
      break;
    case 'steer_reception':
      if (typeof handleSteerReceptionEvent === 'function') handleSteerReceptionEvent(payload);
      break;
    case 'title':
      if (payload && payload.title) {
        CLATI18n.bind(dom['session-title'], "textContent", () => payload.title);
        refreshSessions();
        refreshWorkbench();
      }
      break;
    case 'mcp_startup':
      addNoticeLine(CLATI18n.msg("web.line_mcp_startup_value",{value1:(jsonText(payload))},"mcp startup: {value1}"));
      refreshWorkbench();
      break;
    case 'vision_probe':
      addNoticeLine(CLATI18n.present(payload?.presentation, `vision probe ${payload?.outcome || ''} · ${payload?.note || ''}`));
      break;
    case 'process_finished': {
      const id = payload && payload.session_id;
      const state = payload && payload.timed_out
        ? CLATI18n.msg("web.timed_out", {}, "timed out")
        : payload && payload.cancelled
          ? CLATI18n.msg("tui.process_cancelled")
          : payload && payload.terminated
            ? CLATI18n.msg("tui.process_terminated")
            : payload && payload.signal
              ? CLATI18n.msg("web.line_signal_value",{value1:(payload.signal)},"signal {value1}")
            : payload && payload.exit_code !== null && payload.exit_code !== undefined
              ? CLATI18n.msg("web.line_exit_value",{value1:(payload.exit_code)},"exit {value1}")
              : CLATI18n.msg("tui.process_finished");
      addNoticeLine(CLATI18n.msg("web.line_process_value_value",{value1:(id),value2:(state)},"process {value1}: {value2}"));
      break;
    }
    default: break;
  }
}

/* —— Transcript rendering ———————————————————————————————— */

function resolveQuestionCard(card, message) {
  card.classList.add('resolved');
  card.querySelector('.actions').replaceChildren();
  CLATI18n.bind(card.querySelector('.resolution'), "textContent", () => message);
}

function closeQuestionCards() {
  for (const card of document.querySelectorAll('.question-card:not(.resolved)')) {
    resolveQuestionCard(card, CLATI18n.msg("web.connection_changed_pending_questions_return_after_reconnect", {}, "Connection changed — pending questions return after reconnect."));
  }
}

function onQuestionNotice(ctl) {
  if (!ctl || !['question_requested', 'question_resolved'].includes(ctl.kind)) return false;
  const payload = ctl.payload;
  if (!payload || typeof payload.rpc_id !== 'string') return true;
  const existing = [...document.querySelectorAll('.question-card')]
    .find((card) => card.dataset.rpcId === payload.rpc_id);
  if (ctl.kind === 'question_resolved') {
    runActivity.resume('round.waiting_answer',payload.rpc_id);
    workbenchShell?.workProgress?.onWaitingChange(payload.rpc_id, false, 'question');
    if (existing && !existing.classList.contains('resolved')) {
      resolveQuestionCard(existing, CLATI18n.msg("web.answered_or_closed_by_host_2", {}, "Answered or closed by host."));
    }
  } else if (!existing && payload.question && typeof payload.question.question === 'string') {
    if(!payload.acp_session_id && (!payload.automatic_session_id||payload.automatic_session_id===state.sessionId)){runActivity.wait(CLATI18n.msg('round.waiting_answer'),payload.rpc_id);workbenchShell?.workProgress?.onWaitingChange(payload.rpc_id,true,'question');}
    const card = createQuestionCard(payload);
    if (payload.acp_session_id) appendAcpInteraction(payload.acp_session_id, card);
    else appendHostInteraction(card, payload.automatic_session_id);
    scrollIfFollowing();
  }
  return true;
}

function createQuestionCard(payload) {
  if(payload.plan_review) return createPlanReviewCard(payload);
  const card = el('section', 'question-card');
  card.dataset.rpcId = payload.rpc_id;
  CLATI18n.attribute(card,'aria-label',()=>CLATI18n.msg("web.question_from_agent", {}, "Question from agent"));
  const question = payload.question;
  const actions = el('form', 'actions');
  const note = el('div', 'note resolution', () => (CLATI18n.msg("web.shared_with_connected_clients_first_answer_wins", {}, "Shared with connected clients · first answer wins")));
  note.setAttribute('role', 'status');
  card.append(el('div', 'eyebrow', () => (CLATI18n.msg("web.your_input", {}, "YOUR INPUT"))), el('h3', 'title', () => CLATI18n.present(question.presentation?.question,question.question)), actions, note);
  const options = Array.isArray(question.options) ? question.options : [];
  const choices = el('div', 'question-choices');
  let selected = null, input = null; const optionButtons = [];
  for (const [index,option] of options.entries()) {
    const label=()=>CLATI18n.present(question.presentation?.options?.[index],option.label);
    const button = el('button', 'question-option');
    button.dataset.answerValue = option.label;
    button.type = 'button';
    CLATI18n.attribute(button,'aria-label',label);
    button.setAttribute('aria-pressed', 'false');
    const copy = el('span', 'question-option-copy'); copy.append(el('strong', 'question-option-label', label));
    if (option.description) copy.append(el('span', 'question-description', () => option.description));
    button.append(copy, el('span', 'question-option-indicator'));
    button.addEventListener('click', () => {
      selected = option.label;
      for (const choice of optionButtons) choice.setAttribute('aria-pressed', String(choice === button));
    });
    optionButtons.push(button); choices.appendChild(button);
  }
  if (options.length) actions.append(choices);
  const submit = el('div', 'question-submit');
  if (question.allow_custom || options.length === 0) {
    const label = el('label', 'question-custom');
    input = el('textarea');
    input.rows = 1;
    const answerLabel = () => CLATI18n.msg("web.your_answer", {}, "Your answer");
    CLATI18n.attribute(input, 'aria-label', answerLabel);
    CLATI18n.attribute(input, 'placeholder', answerLabel);
    input.addEventListener('input', () => {
      if (!input.value.trim()) return;
      selected = null;
      for (const choice of optionButtons) choice.setAttribute('aria-pressed', 'false');
    });
    label.appendChild(input);
    submit.append(label);
  }
  const send = el('button', 'primary', () => (CLATI18n.msg("web.send_answer", {}, "Send answer")));
  send.type = 'submit';
  actions.addEventListener('submit', (event) => {
      event.preventDefault();
      if (selected !== null) return submitQuestionAnswer(card, { kind: 'selected', value: selected });
      if (!input || !input.value.trim() || new TextEncoder().encode(input.value).length > 65536) {
        CLATI18n.bind(note, "textContent", () => CLATI18n.msg(input && input.value.trim() ? 'web.enter_a_nonblank_answer_of_at_most_64_kib' : 'web.question_select_or_answer'));
        input?.focus();
        return;
      }
      submitQuestionAnswer(card, { kind: 'custom', value: input.value });
  });
  const decline = el('button', 'ghost', () => (CLATI18n.msg("web.decline_short",{},"Decline")));
  decline.type = 'button';
  decline.addEventListener('click', () => submitQuestionAnswer(card, { kind: 'declined' }));
  submit.append(decline, send);
  actions.append(submit);
  return card;
}

async function submitQuestionAnswer(card, answer) {
  if (card.dataset.sending === 'true' || card.classList.contains('resolved')) return;
  const stream = state.stream;
  const current = () => context.root.contains(card) && state.stream === stream
    && !card.classList.contains('resolved');
  card.dataset.sending = 'true';
  const controls = card.querySelectorAll('button, textarea');
  controls.forEach((control) => { control.disabled = true; });
  try {
    await rpc('question.respond', { rpcId: card.dataset.rpcId, answer });
    if (current()) resolveQuestionCard(card, CLATI18n.msg("web.answer_accepted", {}, "Answer accepted."));
  } catch (error) {
    if (!current()) return;
    if (error.code === 'not-pending') resolveQuestionCard(card, CLATI18n.msg("web.already_answered_or_closed_by_host", {}, "Already answered or closed by host."));
    else {
      CLATI18n.bind(card.querySelector('.resolution'), "textContent", () => CLATI18n.msg("web.line_answer_retained_check_the_host_before_retrying_value",{value1:(error.message)},"Answer retained. Check the host before retrying: {value1}"));
      controls.forEach((control) => { control.disabled = false; });
    }
  } finally {
    card.dataset.sending = 'false';
  }
}

function appendTranscript(node) {
  hide(dom['empty-state']);
  const target=state.history.replayTarget || dom.transcript;
  if(node.parentNode!==target){
    // 新节点始终插入在底部实时状态锚点之前，避免每次追加都把 .run-activity 拆离重插导致滚动跳脱。
    const anchor=target===dom.transcript?runActivity.anchor():null;
    if(anchor)target.insertBefore(node,anchor);
    else target.appendChild(node);
  }
  conversationRounds.capture(node);
  runActivity.sync();
  return node;
}

// Labels are presentation only; the round presenter owns process visibility.
// Moving neither answers nor existing nodes keeps map seqs and tool state stable.
// Presentation only: journal identifiers, model text and tool payloads stay intact.
const TOOL_PRESENTATION_KEYS = {
  web_search: 'search_web', web_fetch: 'read_web', web_search_prime: 'search_web',
  read_file: 'read_file', list_files: 'list_files', search: 'search_files', grep_search: 'search_files', tool_output_search: 'search_tool_output',
  edit_file: 'edit_file', write_file: 'write_file', apply_patch: 'edit_file',
  run_command: 'run_command', exec_command: 'run_command', write_stdin: 'run_command',
  skill: 'use_skill', view_image: 'view_image', ask_user: 'ask_user',
  ui_apps: 'ui_apps', ui_tree: 'ui_tree', ui_wait: 'ui_wait', ui_act: 'ui_act',
  ask_user_question: 'ask_user', update_plan: 'update_plan', todo_write: 'update_plan', exit_plan_mode: 'finish_plan',
  request_plan_mode: 'request_plan_mode', propose_goal: 'propose_goal',
};
function permissionEffectLabel(effect) {
  const keys = {pure:'pure', read:'read', write:'write', execute:'execute', network:'network', external_read:'external_read', destructive:'destructive', session_write:'session_write', ui_structure_read:'ui_structure_read', ui_action:'ui_action'};
  return Object.hasOwn(keys, effect) ? CLATI18n.msg('remote.effect_' + keys[effect]) : CLATI18n.msg('web.side_effect');
}
function toolDisplayName(name) {
  const raw = String(name || '');
  if (raw.startsWith('acp.')) {
    const action = raw === 'acp.terminal' ? 'run_command'
      : raw === 'acp.write_text_file' ? 'write_file' : 'other';
    return CLATI18n.msg('web.tool_action.acp_operation', {action:CLATI18n.msg(`web.tool_action.${action}`)});
  }
  let action = Object.hasOwn(TOOL_PRESENTATION_KEYS, raw) ? TOOL_PRESENTATION_KEYS[raw] : null;
  const hostAction = raw.match(/:host:(ui_apps|ui_tree|ui_wait|ui_act)$/)?.[1];
  const external = Boolean(hostAction) || /^(mcp_|mcp__|plugin_)/.test(raw);
  if (hostAction) action = hostAction;
  if (!action && external) {
    const suffix = Object.keys(TOOL_PRESENTATION_KEYS).sort((a,b) => b.length-a.length)
      .find(candidate => raw.endsWith('_' + candidate));
    action = TOOL_PRESENTATION_KEYS[suffix];
  }
  const label = CLATI18n.msg(`web.tool_action.${action || 'other'}`);
  if (raw.startsWith('mcp_')) return CLATI18n.msg('web.tool_action.mcp_operation', {action:label});
  return external ? CLATI18n.msg('web.tool_action.external', {action: label}) : label;
}
function toolCallDisplayName(name, argsText) {
  const label = toolDisplayName(name);
  if (name !== 'skill') return label;
  try {
    const skill = JSON.parse(argsText)?.name;
    if (typeof skill === 'string' && skill.length > 0 && skill.length <= 64) return label + ' · ' + skill;
  } catch (_) { /* Keep the generic label if there is no valid skill name. */ }
  return label;
}
function toolPreview(text) {
  return String(text || '').replace(/\b(?:mcp_[a-zA-Z0-9_]+|plugin_[a-zA-Z0-9_]+|[a-z]+(?:_[a-z]+)+)\b/g,
    name => TOOL_PRESENTATION_KEYS[name] || /^(mcp_|plugin_)/.test(name) ? toolDisplayName(name) : name);
}
function appendToolIdentity(body, name) {
  if (!name || body.querySelector('.tool-identity')) return;
  body.append(el('div', 'tool-identity', () => CLATI18n.msg('web.tool_action.identifier', {name})));
}
function permissionDisplay(decision) {
  const kind = typeof decision === 'string' ? decision : Object.keys(decision || {})[0];
  return CLATI18n.msg(`web.tool_action.${kind === 'allow' ? 'allowed' : ['deny', 'unavailable'].includes(kind) ? 'denied' : 'approval'}`);
}
function addPermissionRecord(tool, decision, eventId) {
  const allowed = decision === 'allow' || Boolean(decision && typeof decision === 'object' && 'allow' in decision);
  const line = el('details', 'notice-line trace-event' + (allowed ? '' : ' is-warning'));
  line.append(el('summary', null, () => toolDisplayName(tool) + ' · ' + permissionDisplay(decision)),
    el('pre', 'tool-identity', () => CLATI18n.msg('web.tool_action.identifier', {name:tool || ''}) + '\n' + jsonText(decision)));
  line.dataset.event = eventId;
  return allowed ? appendWorkRecord(line, tool) : appendTranscript(line);
}

function appendWorkRecord(node, toolName) {
  return appendTranscript(node);
}

function addPermissionNotice(event) {
  return addPermissionRecord(event.tool, event.decision, event.type);
}

function addTurnEndNotice(event) {
  const completed = event.reason === 'completed';
  const line = addNoticeLine(CLATI18n.msg("web.line_turn_value_value",{value1:(event.turn),value2:(turnEndText(event.reason))},"turn {value1} · {value2}"), event.type, completed);
  if (!completed) line.classList.add(event.reason?.error ? 'is-error' : 'is-warning');
  // 失败终态自带的定向提示码 → 紧随终态行的可行动建议（未知码不渲染）。
  if (event.reason?.hint) {
    const hintText = turnHintText(event.reason.hint);
    if (hintText) addNoticeLine(hintText);
  }
  return line;
}

/// 失败终态结构化提示码（ModelErrorHint）→ 可行动建议文本；未知码返回 null。
function turnHintText(code) {
  switch (code) {
    case 'gateway_first_byte':
      return CLATI18n.msg("web.turn_hint_gateway_first_byte", {}, "The gateway closed the connection while waiting for the first response byte: at peak times a large uncached context can be cut before the first byte arrives, and retries will fail the same way. Start a new session on this vendor, or compact the context before switching.");
    case 'content_refused':
      return CLATI18n.msg("web.turn_hint_content_refused", {}, "The model refused to answer due to its safety policy. Rephrase your request or adjust the prompt; the refused response was not saved to conversation history.");
    case 'quota_exhausted':
      return CLATI18n.msg("web.turn_hint_quota_exhausted", {}, "Your provider account has insufficient balance or exhausted its quota. Top up your account or switch to another configured model or provider.");
    case 'empty_response':
      return CLATI18n.msg("web.turn_hint_empty_response", {}, "The model returned an empty response with no text or tool calls even after automatic retries. Try sending your message again or switching models.");
    case 'invalid_tool_arguments':
      return CLATI18n.msg("web.turn_hint_invalid_tool_arguments", {}, "The model produced malformed tool arguments that could not be parsed as a JSON object even after automatic retries. Try rephrasing your request or switching models.");
    case 'context_capacity':
      return CLATI18n.msg("web.turn_hint_context_capacity", {}, "The conversation still exceeds the model's context window even after automatic compaction. Start a new session, run /compact, or switch to a model with a larger context window.");
    case 'pre_switch_compaction_failed':
      return CLATI18n.msg("web.turn_hint_pre_switch_compaction_failed", {}, "Failover tried to compact the conversation to fit a smaller-window fallback model, but compaction could not shrink it enough. Run /compact, start a new session, or configure a fallback with a larger context window.");
    default:
      return null;
  }
}

function syncEmptyState() {
  if (dom.transcript.childElementCount === 0) show(dom['empty-state']);
  else hide(dom['empty-state']);
}

function attachmentBlocks(blocks) {
  if (!Array.isArray(blocks)) return [];
  return blocks
    .filter((block) => block && block.type === 'image' && block.attachment)
    .map((block) => block.attachment)
    .filter((attachment) => attachment && typeof attachment.attachment_id === 'string'
      && ['image/png', 'image/jpeg'].includes(attachment.media_type));
}

function clearTranscriptAttachmentUrls() {
  document.getElementById('image-lightbox')?.close();
  for (const url of state.transcriptAttachmentUrls) URL.revokeObjectURL(url);
  state.transcriptAttachmentUrls.clear();
  if (typeof refreshShellResources === 'function') refreshShellResources();
}

const transcriptImageBlobs = new WeakMap();

async function loadTranscriptImage(img, attachment) {
  try {
    let response;
    // A steering descriptor is forwarded only after its journal flush. The
    // projection fold is normally in that same call, but retry a tiny bounded
    // window so an independently scheduled reader never turns that handoff
    // race into a permanent “unavailable” thumbnail.
    for (let attempt = 0; attempt < 8; attempt += 1) {
      response = await fetch(`${workspacePrefix}/api/attachments/${encodeURIComponent(attachment.attachment_id)}`, {
        headers: authHeaders(),
        cache: 'no-store',
      });
      if (response.ok || (response.status !== 404 && response.status !== 503)) break;
      await new Promise((resolve) => setTimeout(resolve, 80 * (attempt + 1)));
    }
    if (!response || !response.ok) throw new Error(`HTTP ${response && response.status}`);
    const blob = await response.blob();
    if (!['image/png', 'image/jpeg'].includes(blob.type)) throw new Error('unexpected image type');
    const url = URL.createObjectURL(blob);
    if (!context.root.contains(img)) {
      URL.revokeObjectURL(url);
      return;
    }
    state.transcriptAttachmentUrls.add(url);
    transcriptImageBlobs.set(img, blob);
    img.alt = '';
    img.src = url;
    img.classList.remove('is-loading');
    img.closest('.message-attachment')?.classList.remove('is-unavailable');
    if (typeof refreshShellResources === 'function') refreshShellResources();
  } catch (_) {
    const card = img.closest('.message-attachment');
    card?.classList.add('is-unavailable');
    if (card) {
      CLATI18n.bind(card, 'title', () => CLATI18n.msg("web.dynamic_value_unavailable", {value1: CLATI18n.msg("web.attached_image", {}, "attached image")}, "{value1} unavailable"));
    }
    if (typeof refreshShellResources === 'function') refreshShellResources();
  }
}

async function transcriptImagePng(blob) {
  if (blob?.type === 'image/png') return blob;
  if (!['image/jpeg', 'image/webp'].includes(blob?.type)) throw new Error('Attachment image unavailable');

  const bitmap = await createImageBitmap(blob);
  const canvas = document.createElement('canvas');
  try {
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    canvas.getContext('2d').drawImage(bitmap, 0, 0);
    return await new Promise((resolve, reject) => {
      canvas.toBlob(png => png ? resolve(png) : reject(new Error('PNG encoding failed')), 'image/png');
    });
  } finally {
    bitmap.close();
    canvas.width = canvas.height = 1;
  }
}

async function copyTranscriptImage(image) {
  try {
    const clipboard = navigator.clipboard;
    if (!clipboard?.write || typeof ClipboardItem !== 'function') throw new Error('Image clipboard unavailable');
    // WebKit needs write() within the click gesture. Only the image data waits.
    const png = transcriptImagePng(transcriptImageBlobs.get(image));
    void png.catch(() => {});
    await clipboard.write([new ClipboardItem({'image/png': png})]);
  } catch (_) {
    throw CLATI18n.error(CLATI18n.msg('web.copy_failed'));
  }
}

function bindAttachmentMenu(card, image) {
  card.setAttribute('aria-haspopup', 'menu');
  const item = {
    key: 'copy_image',
    label: () => CLATI18n.msg('web.copy_image'),
    icon: 'copy',
    run: async () => {
      await copyTranscriptImage(image);
      updateRunState(CLATI18n.msg('web.copied'));
    },
  };
  card.addEventListener('contextmenu', event => {
    if (!image.src) return;
    event.preventDefault();
    editorMenu([item], card, event.clientX, event.clientY);
  });
  card.addEventListener('keydown', event => {
    if (image.src && (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))) {
      event.preventDefault();
      card.dispatchEvent(new Event('clat:transcript-menu-open', {bubbles: true}));
      editorPopup([item], card);
    }
  });
}

function addMessageAttachments(attachments) {
  if (attachments.length === 0) return null;
  const rail = el('div', 'message-attachments');
  for (const attachment of attachments) {
    const card = el('button', 'message-attachment');
    card.type = 'button';
    if (typeof attachment.display_name === 'string' && attachment.display_name) {
      card.dataset.displayName = attachment.display_name;
    }
    CLATI18n.attribute(card, 'aria-label', () => CLATI18n.msg('web.attached_image', {}, 'attached image'));
    const image = el('img', 'message-attachment-preview is-loading');
    image.alt = '';
    card.append(image);
    card.addEventListener('click', event => {
      if (!image.src) return;
      event.preventDefault();
      event.stopPropagation();
      openImageLightbox(image);
    });
    bindAttachmentMenu(card, image);
    rail.appendChild(card);
    void loadTranscriptImage(image, attachment);
  }
  queueMicrotask(() => { if (typeof refreshShellResources === 'function') refreshShellResources(); });
  return rail;
}

// Both frames use viewport coordinates. Changing the box with object-fit:cover
// reveals the cropped thumbnail edges as it reaches the full image aspect ratio.
function lightboxFrame(rect) {
  return {
    left: rect.left + rect.width / 2 + 'px', top: rect.top + rect.height / 2 + 'px',
    width: rect.width + 'px', height: rect.height + 'px',
  };
}

function lightboxNavigation(dialog, initial, select, options = {}) {
  const rail = options.rail || initial.closest('.message-attachments');
  if (!rail) return;
  const navSelector = options.navSelector || '.message-attachment-preview';
  const images = Array.from(rail.querySelectorAll(navSelector));
  if (images.length < 2) return;
  let current = initial;
  const available = () => images.filter(node => node.naturalWidth && node.isConnected);
  function move(step) {
    const loaded = available();
    const index = loaded.indexOf(current);
    if (index < 0 || loaded.length < 2) return;
    const next = loaded[(index + step + loaded.length) % loaded.length];
    if (select(next)) current = next;
  }
  function button(side, glyph, key, step) {
    const node = el('button', 'image-lightbox-nav ' + side, glyph);
    node.type = 'button';
    CLATI18n.attribute(node, 'aria-label', () => CLATI18n.msg(key));
    CLATI18n.attribute(node, 'title', () => CLATI18n.msg(key));
    node.onclick = () => move(step);
    dialog.append(node);
    return node;
  }
  const previous = button('previous', '‹', 'web.previous_image', -1);
  const next = button('next', '›', 'web.next_image', 1);
  const update = () => { previous.hidden = next.hidden = available().length < 2; };
  update();
  rail.addEventListener('load', update, true);
  dialog.addEventListener('close', () => rail.removeEventListener('load', update, true), {once:true});
  dialog.addEventListener('keydown', event => {
    if (event.altKey || event.ctrlKey || event.metaKey || !['ArrowLeft','ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    move(event.key === 'ArrowLeft' ? -1 : 1);
  });
}

function closeLightboxIfShowing(url) {
  if (!url) return;
  const dialog = document.getElementById('image-lightbox');
  if (dialog?.dataset.activeSrc === url) dialog.close();
}

async function openImageLightbox(source, options = {}) {
  if (!source.src) return;
  if (!source.naturalWidth) {
    try { await source.decode(); } catch (_) { return; }
  }
  if (!source.isConnected || !context.isActive() || document.getElementById('image-lightbox')) return;
  const dialog = el('dialog', 'image-lightbox');
  dialog.id = 'image-lightbox';
  CLATI18n.attribute(dialog, 'aria-label', () => CLATI18n.msg('web.attached_image'));
  const image = el('img', 'image-lightbox-image');
  function showSource(node) {
    source = node;
    image.src = node.src;
    image.alt = node.alt;
    dialog.dataset.activeSrc = node.src;
    image.style.setProperty('--image-ratio', String(node.naturalWidth / node.naturalHeight));
    transcriptImageBlobs.set(image, transcriptImageBlobs.get(node));
  }
  showSource(source);
  const close = el('button', 'icon-button image-lightbox-close', '×');
  close.type = 'button';
  CLATI18n.attribute(close, 'aria-label', () => CLATI18n.msg('web.close_image_preview'));
  CLATI18n.attribute(close, 'title', () => CLATI18n.msg('web.close_image_preview'));
  const copy = copyActionButton(() => CLATI18n.msg('web.copy_image'), () => copyTranscriptImage(image), true);
  copy.classList.add('image-lightbox-copy');
  dialog.append(image, copy, close);
  document.body.appendChild(dialog);
  dialog.showModal();
  close.focus({preventScroll:true});

  const motion = source.ownerDocument.defaultView.matchMedia('(prefers-reduced-motion: reduce)');
  const timing = {duration:300, easing:'cubic-bezier(.22,.7,.2,1)'};
  const from = source.getBoundingClientRect();
  source.classList.add('is-lifted');
  let flight, closing = false;
  if (!motion.matches && from.width && from.height) {
    flight = image.animate([lightboxFrame(from), lightboxFrame(image.getBoundingClientRect())], timing);
  }
  lightboxNavigation(dialog, source, next => {
    if (closing) return false;
    flight?.cancel();
    source.classList.remove('is-lifted');
    showSource(next);
    source.classList.add('is-lifted');
    return true;
  }, options);
  function dismiss() {
    if (closing) return;
    closing = true;
    const current = image.getBoundingClientRect();
    flight?.cancel();
    const target = source.getBoundingClientRect();
    if (motion.matches || !target.width || !target.height) { dialog.close(); return; }
    flight = image.animate([lightboxFrame(current), lightboxFrame(target)], {...timing, fill:'forwards'});
    flight.onfinish = () => dialog.close();
  }
  close.onclick = dismiss;
  dialog.onclick = event => { if (event.target === dialog) dismiss(); };
  dialog.oncancel = event => { event.preventDefault(); dismiss(); };
  dialog.onkeydown = event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); dismiss(); }
  };
  dialog.onclose = () => {
    flight?.cancel();
    source.classList.remove('is-lifted');
    transcriptImageBlobs.delete(image);
    dialog.remove();
  };
}

function addUserMessage(text, blocks, clientMessageId) {
  const msg = el('article', 'msg user');
  CLATI18n.attribute(msg,'aria-label',()=>CLATI18n.msg("web.your_message", {}, "Your message"));
  const marker = el('span', 'marker');
  marker.appendChild(svgIcon('user'));
  const body = el('div', 'body rich-text' + (text ? '' : ' image-only'));
  userMessageReader.attach(msg, body, text, clientMessageId);
  const attachments = addMessageAttachments(attachmentBlocks(blocks));
  msg.append(marker);
  if (attachments) msg.appendChild(attachments);
  msg.append(body);
  if (text) addMessageCopyAction(msg, () => String(text));
  if (text && !attachments) attachLastTurnEditor(msg, body, text);
  rememberFindMessage(msg, CLATI18n.msg("web.user_short",{},"User"), () => String(text || ''));
  return appendTranscript(msg);
}

const stoppedMessageEditors = new WeakMap();

function lastUserBubble() {
  const users = dom.transcript.querySelectorAll('.msg.user');
  return users[users.length - 1];
}

function stoppedTurnCanRewind(reason) {
  return reason?.aborted === 'user' || typeof reason?.error === 'string';
}

function refreshStoppedMessageEditor() {
  stoppedMessageEditors.get(lastUserBubble())?.refresh();
}

function exposeActiveRewind(message, rpcId) {
  const editor = stoppedMessageEditors.get(message);
  if (!editor || !rpcId || !state.turnTarget) return;
  state.activeRewind = { message, target: state.turnTarget, rpcId };
  editor.showRunning(true);
}

function hideActiveRewind() {
  const active = state.activeRewind;
  if (active) stoppedMessageEditors.get(active.message)?.showRunning(false);
  state.activeRewind = null;
}

function clearPendingRewind() {
  const pending = state.pendingRewind;
  if (pending) stoppedMessageEditors.get(pending.message)?.setPending(false);
  state.pendingRewind = null;
  renderRunState();
}

function resetRewindAction() {
  hideActiveRewind();
  if (state.pendingRewind) clearPendingRewind();
}

async function stopForRewind(message) {
  const active = state.activeRewind;
  if (state.pendingRewind || !state.connected || state.switching || !state.runActive
    || state.stream?.signal.aborted || active?.message !== message || active.target !== state.turnTarget) return;
  const intent = { ...active, stream: state.stream, generation: state.selectionGeneration, settled: false };
  state.pendingRewind = intent;
  stoppedMessageEditors.get(message).setPending(true);
  renderRunState();
  try {
    await rpc('run.cancel', { expectedTurn: intent.target, expected_selection_generation: intent.generation });
  } catch (error) {
    if (state.pendingRewind !== intent || intent.settled) return;
    clearPendingRewind();
    updateRunState(CLATI18n.msg('web.line_cancel_failed_value', {value1:error.message}));
  }
}

function settlePendingRewind(rpcId, outcome, stoppedPrompt) {
  const intent = state.pendingRewind;
  if (!intent || intent.settled || intent.rpcId !== rpcId) return false;
  intent.settled = true;
  const target = stoppedPrompt?.session_id && Number.isSafeInteger(stoppedPrompt?.seq)
    ? { id: stoppedPrompt.session_id, seq: stoppedPrompt.seq } : null;
  void openRewindAfterStop(intent, outcome, target);
  return true;
}

async function openRewindAfterStop(intent, outcome, target) {
  const editor = stoppedMessageEditors.get(intent.message);
  if (outcome === 'cancelled') {
    if (!target && !state.sessionId) await refreshWorkbench();
    await editor.refresh(target, true);
  }
  if (state.pendingRewind !== intent) return;
  clearPendingRewind();
  if (state.stream !== intent.stream || state.selectionGeneration !== intent.generation
    || state.switching || !context.isActive() || intent.message.closest('.hidden,[hidden]')) return;
  if (outcome !== 'cancelled' || !editor.open(target)) updateRunState(CLATI18n.msg('web.rewind_unavailable'));
}

function attachLastTurnEditor(message, body, original) {
  const actions = message.querySelector('.message-actions');
  const pencil = el('button', 'icon-button message-action-icon message-rewind-pencil');
  pencil.type = 'button';
  pencil.append(svgIcon('edit'));
  let running = false;
  const label = () => CLATI18n.msg(running ? 'web.rewind_stop_edit' : 'web.rewind_edit');
  const bindLabel = () => {
    CLATI18n.attribute(pencil, 'aria-label', label);
    CLATI18n.attribute(pencil, 'title', label);
  };
  bindLabel();
  pencil.hidden = true;
  actions.prepend(pencil);
  let receipt = null;
  let checking = false;
  const current = () => state.connected && !state.stream?.signal.aborted
    && !state.switching && !state.history.replaying
    && !state.runActive && !state.compactionActive && lastUserBubble() === message;
  const refresh = async (target = null, afterStop = false) => {
    if ((state.pendingRewind && !afterStop) || checking || !current() || body.hidden) return;
    const { selectionGeneration: generation, stream } = state;
    const id = target?.id ?? state.sessionId;
    const seq = target?.seq ?? Number(message.dataset.seq);
    const matchingSession = () => (state.sessionId ?? target?.id) === id;
    if (!id || !Number.isSafeInteger(seq) || !matchingSession()) return;
    // Keep the confirmed action available while the Host checks it again.
    checking = true;
    try {
      const result = await rpc('session.rewind.check', { id, seq });
      if (!current() || stream !== state.stream || !matchingSession()
        || generation !== state.selectionGeneration || (!target && seq !== Number(message.dataset.seq))) return;
      receipt = result.eligible && result.generation === generation
        ? { id, seq, revision: result.revision, expected_selection_generation: generation }
        : null;
      if (receipt && target) message.dataset.seq = String(seq);
      pencil.hidden = body.hidden || !receipt;
    } catch { /* A failed refresh does not change the last confirmed result. */ }
    finally { checking = false; }
  };
  const open = (target = null) => {
    if (!receipt || body.hidden || !current() || receipt.id !== (state.sessionId ?? target?.id)
      || receipt.seq !== Number(message.dataset.seq)
      || receipt.expected_selection_generation !== state.selectionGeneration) return false;
    editLastTurn(message, body, pencil, original, receipt, () => current() && Boolean(receipt));
    return true;
  };
  stoppedMessageEditors.set(message, {
    refresh, open,
    showRunning(active) {
      running = active;
      pencil.hidden = !active;
      bindLabel();
    },
    setPending(pending) { pencil.disabled = pending; },
  });
  message.addEventListener('pointerenter', () => void refresh());
  message.addEventListener('focusin', () => {
    if (pencil.hidden && !body.hidden) void refresh();
  });
  pencil.addEventListener('click', () => {
    if (state.activeRewind?.message === message) void stopForRewind(message);
    else if (!state.pendingRewind) open();
  });
}

function fitRewindInput(input) {
  const fit = () => {
    const scrollTop = input.scrollTop;
    input.style.height = 'auto';
    input.style.height = input.scrollHeight + 'px';
    input.scrollTop = scrollTop;
  };
  let width;
  const observer = new ResizeObserver(([entry]) => {
    if (!input.isConnected) {
      observer.disconnect();
      return;
    }
    if (entry.contentRect.width !== width) {
      width = entry.contentRect.width;
      fit();
    }
  });
  input.addEventListener('input', fit);
  observer.observe(input);
  fit();
  return () => observer.disconnect();
}

function editLastTurn(message, body, pencil, original, receipt, canEdit) {
  const editor = el('form', 'message-rewind-editor');
  const input = el('textarea', 'message-rewind-input');
  input.rows = 1;
  input.value = original;
  CLATI18n.attribute(input, 'aria-label', () => CLATI18n.msg('web.rewind_edit'));
  const send = el('button', 'primary');
  send.type = 'submit';
  CLATI18n.bind(send, 'textContent', () => CLATI18n.msg('web.rewind_send'));
  const cancel = el('button', 'ghost');
  cancel.type = 'button';
  CLATI18n.bind(cancel, 'textContent', () => CLATI18n.msg('web.rewind_cancel'));
  const error = el('p', 'message-rewind-status');
  error.setAttribute('role', 'status');
  const footer = el('div', 'message-rewind-footer');
  const actions = el('div', 'message-rewind-actions');
  actions.append(cancel, send);
  footer.append(error, actions);
  editor.append(input, footer);
  body.after(editor);
  body.hidden = true;
  pencil.hidden = true;
  const stopFitting = fitRewindInput(input);
  cancel.addEventListener('click', () => {
    stopFitting();
    editor.remove();
    body.hidden = false;
    pencil.hidden = !canEdit();
    if (!pencil.hidden) pencil.focus();
  });
  editor.addEventListener('submit', async event => {
    event.preventDefault();
    if (send.disabled || !input.value.trim()) return;
    send.disabled = cancel.disabled = input.disabled = true;
    try {
      await rpc('session.rewind.send', { ...receipt, text: input.value });
      if (message.isConnected) resubscribe();
    } catch {
      if (message.isConnected) {
        CLATI18n.bind(error, 'textContent', () => CLATI18n.msg('web.rewind_failed'));
        send.disabled = cancel.disabled = input.disabled = false;
        input.focus();
      } else if (state.sessionId === receipt.id) {
        dom.prompt.value += (dom.prompt.value ? '\n\n' : '') + input.value;
        dom.prompt.dispatchEvent(new Event('input'));
      }
    }
  });
  input.focus();
}

// Coalesce stream updates and retain the source for final rendering and copying.
function streamingMarkdown(container, source, projectRoot) {
  let timer = null;
  function flush(replyLinks = false) {
    if (timer !== null) clearTimeout(timer);
    timer = null;
    renderMarkdown(container, source(), {projectRoot, replyLinks});
    if (container.isConnected) scrollIfFollowing();
  }
  return {
    schedule() {
      if (timer !== null) return;
      // Longer output is refreshed less often to keep input responsive.
      timer = setTimeout(flush, Math.min(1000, 80 + Math.floor(source().length / 1000) * 20));
    },
    flush,
  };
}

function addAssistantMessage() {
  const msg = el('article', 'msg assistant');
  CLATI18n.attribute(msg,'aria-label',()=>CLATI18n.msg("web.agent_reply", {}, "Agent reply"));
  const marker = el('span', 'marker');
  marker.appendChild(svgIcon('agent'));
  msg.append(marker);
  const body = el('div', 'body rich-text');
  const bodyChunks = [];
  rememberFindMessage(msg, CLATI18n.msg("web.agent_short",{},"Agent"), () => bodyChunks.join(''));
  let bodyRendered = false;
  const reasoning = el('details', 'reasoning hidden');
  const reasoningSummary = el('summary');
  const reasoningTitle = el('span', 'reasoning-title', () => (CLATI18n.msg("web.think_short",{},"Think")));
  const reasoningDot = el('span', 'reasoning-dot');
  const reasoningPreview = el('span', 'reasoning-preview');
  const reasoningRunning = el('span', 'visually-hidden reasoning-running', () => (CLATI18n.msg("web.thinking_in_progress", {}, "Thinking in progress")));
  reasoningSummary.append(
    svgIcon('brain'), reasoningTitle, reasoningDot, reasoningPreview, reasoningRunning,
  );
  const reasoningCopy = el('div', 'reasoning-copy rich-text');
  let reasoningText = '';
  const bodyStream = streamingMarkdown(body, () => bodyChunks.join(''), state.workbench?.project?.root);
  const reasoningStream = streamingMarkdown(reasoningCopy, () => reasoningText);
  reasoning.append(reasoningSummary, reasoningCopy);
  msg.append(reasoning, body);
  appendTranscript(msg);
  let hasBody = false;
  let hasReasoning = false;
  return {
    node: msg,
    appendBody(text) {
      bodyChunks.push(text);
      bodyRendered = false;
      if (!hasBody && String(text || '').trim()) {
        hasBody = true;
        msg.dataset.hasBody = 'true';
        conversationRounds.syncNode(msg);
      }
      bodyStream.schedule();
      updateConversationFind();
    },
    finishBody() {
      if (bodyRendered) return;
      bodyStream.flush(true);
      bodyRendered = true;
      if (!hasBody && bodyChunks.join('').trim()) {
        hasBody = true;
        msg.dataset.hasBody = 'true';
        conversationRounds.syncNode(msg);
      }
      addMessageCopyAction(msg, () => bodyChunks.join(''), true);
    },
    appendReasoning(text) {
      show(reasoning);
      reasoningText += text;
      if (!hasReasoning && reasoningText.trim()) {
        hasReasoning = true;
        msg.dataset.hasReasoning = 'true';
        conversationRounds.syncNode(msg);
      }
      reasoningStream.schedule();
      reasoning.dataset.running = 'true';
      const lines = reasoningText.split(/\r?\n/).filter((line) => line.trim());
      CLATI18n.bind(reasoningPreview, "textContent", () => toolPreview(lines.at(-1) || reasoningText));
    },
    setReasoning(text) {
      show(reasoning);
      reasoningText = text;
      if (String(text || '').trim()) {
        hasReasoning = true;
        msg.dataset.hasReasoning = 'true';
      }
      reasoningStream.flush();
      delete reasoning.dataset.running;
      CLATI18n.bind(reasoningRunning, "textContent", () => '');
      CLATI18n.bind(reasoningPreview, "textContent", () => toolPreview(text.split(/\r?\n/).find((line) => line.trim()) || text));
    },
    setTraceKind(eventId) {
      CLATI18n.bind(reasoningTitle, "textContent", () => eventId === 'reasoning_summary_delta' ? CLATI18n.msg("web.summary_short",{},"Summary") : CLATI18n.msg("web.think_short",{},"Think"));
      CLATI18n.bind(reasoningSummary, "title", () => CLATI18n.msg("web.line_event_id_value",{value1:(eventId)},"Event ID: {value1}"));
    },
    finishReasoning() {
      delete reasoning.dataset.running;
      CLATI18n.bind(reasoningRunning, "textContent", () => '');
      reasoningStream.flush();
      const first = reasoningText.split(/\r?\n/).find((line) => line.trim());
      if (first) CLATI18n.bind(reasoningPreview, "textContent", () => toolPreview(first));
    },
  };
}

function ensureAssistant() {
  if (!state.run || !state.run.assistant) {
    state.run = state.run || {};
    state.run.assistant = addAssistantMessage();
    liveMessageNodes.push(state.run.assistant.node);
  }
  return state.run.assistant;
}

// —— 工具卡配对（ORDER-1 O1：同一 call 一张卡，与 TUI ConversationModel
// 的 open_tool_card/settle_tool_card 语义镜像）——
//
// 请求位点开卡（Pending），tool_finished/permission_denied 按 call-id 原
// 地落定；缺失 call-id、迟到或重复事件有明确降级：无 id 的结果卡在完成
// 位点自建（结果不许丢），重复落定幂等（输出行替换，不叠加第二张）。
// 错误落定时卡移出 work-summary（WEB-3 不变量：错误卡在摘要外）。

function toolCardKey(callId, turn) {
  if (!callId) return null;
  return Number.isSafeInteger(turn) ? `${turn}::${callId}` : String(callId);
}

/// 键解析：显式键优先；live 帧（无 turn，裸键）落在 replay 前缀开的卡
/// （turn 键）时按唯一后缀匹配回退——活跃 run 重连的混合作用域下，
/// 完成事件仍落定同一张卡，而不是丢失配对（O3，AG5-R1 F3b）。
function resolveToolCardKey(rawId, explicitKey) {
  if (explicitKey && state.toolCards.has(explicitKey)) return explicitKey;
  // R2-F2：后缀回退只用于无 turn 的裸 id（live 帧落 replay 前缀开的
  // 卡）；键已带明确 turn 时不做跨 turn 猜测——缺请求记录的结果走
  // fallback 新卡并注册到自己的作用域，不同 turn 的同名 id 各自可辨。
  if (!rawId) return null;
  if (explicitKey && explicitKey.includes('::')) return null;
  const suffix = '::' + rawId;
  const matches = [...state.toolCards.keys()].filter((key) => key.endsWith(suffix));
  return matches.length === 1 ? matches[0] : null;
}

function openToolCard(name, argsText, rawId, key) {
  // AG5-R1 F2：同作用域重复/迟到的 tool_requested 复用同一张卡——
  // 不新增第二张卡、不把已落定状态重置回 Pending。R3-F2：结果先到、
  // 请求迟到时补齐缺失的请求参数（请求/过程/结果均可辨）；已渲染的
  // 请求信息不被重复请求覆盖。
  if (key) {
    const existing = state.toolCards.get(key);
    if (existing) {
      const body = existing.querySelector('.tool-body');
      if (body && argsText && !existing.querySelector('.tool-args')) {
        const args = el('div', 'tool-args', () => (argsText));
        body.insertBefore(args, body.querySelector('.tool-output') || body.firstChild);
      }
      if (decoratePlanToolCard(existing, name, argsText)) {
        const group = existing.closest('.work-summary'); if (group) detachWorkRecord(existing, group);
        appendTranscript(existing);
      }
      return existing;
    }
  }
  const card = el('details', 'tool-card');
  card.dataset.state = 'pending';
  card.dataset.toolName = String(name || '');
  card.dataset.toolCategory = typeof activityToolCategory === 'function' ? activityToolCategory(name) : 'other';
  card.dataset.toolTarget = typeof extractActivityTarget === 'function' ? extractActivityTarget(name, argsText, 96) : '';
  // data-call-id 是裸 call id（live 与 replay 一致，供检索/测试断言）；
  // 配对键（replay 带 turn 前缀）只进注册表。
  if (rawId) card.dataset.callId = rawId;
  const summary = el('summary');
  summary.append(
    svgIcon(toolPresentationIcon(name)),
    el('span', null, () => toolCallDisplayName(name, argsText)),
    el('span', 'tool-state', () => (CLATI18n.msg("web.running_short",{},"Running"))),
  );
  const body = el('div', 'tool-body');
  appendToolIdentity(body, name);
  if (argsText) body.appendChild(el('div', 'tool-args', () => (argsText)));
  card.append(summary, body);
  if (key) state.toolCards.set(key, card);
  if (decoratePlanToolCard(card, name, argsText)) return appendTranscript(card);
  return appendWorkRecord(card, name);
}

function uiToolError(toolName, output, isError) {
  if (!isError || !output || typeof output !== 'object') return undefined;
  if (/^ui_(apps|tree|wait|act)$/.test(toolName) && output.presentation) return output.presentation;
  // 结构化错误含额外机器恢复字段（如 argument_recovery / edit_recovery）时，
  // 顶部呈现人类可读的 error/message 摘要，原始 JSON 保留在下方技术详情中。
  const keys = Object.keys(output);
  const summary = typeof output.error === 'string'
    ? output.error
    : typeof output.message === 'string'
      ? output.message
      : '';
  if (summary.trim() && keys.length > 1) {
    return summary.trim();
  }
  return undefined;
}

function settleToolCard(rawId, explicitKey, outputText, isError, toolName, stateText, presentation) {
  const key = resolveToolCardKey(rawId, explicitKey);
  let card = key ? state.toolCards.get(key) : null;
  if (!card) {
    // AG5-R1 F3：无注册卡（旧协议缺 id / 无请求记录的迟到结果）时，
    // 成功结果同样必须进入转录——fallback 卡在完成位点自建，带可辨
    // 工具名；结果不许凭空消失。
    card = el('details', 'tool-card');
    card.dataset.state = 'pending';
    card.dataset.toolName = String(toolName || '');
    card.dataset.toolCategory = typeof activityToolCategory === 'function' ? activityToolCategory(toolName) : 'other';
    card.dataset.toolTarget = '';
    const summary = el('summary');
    summary.append(svgIcon(toolPresentationIcon(toolName)), el('span', null, () => toolDisplayName(toolName)), el('span', 'tool-state'));
    card.append(summary, el('div', 'tool-body'));
    const nameSpan = card.querySelector('.tool-state');
    if (!isError) appendWorkRecord(card, toolName || null);
    card.dataset.state = isError ? 'error' : 'done';
    card.classList.toggle('is-error', Boolean(isError));
    if (nameSpan) CLATI18n.bind(nameSpan, "textContent", () => isError ? CLATI18n.msg("web.failed_short",{},"Failed") : CLATI18n.msg("web.done_short",{},"Done"));
    if (rawId) card.dataset.callId = rawId;
  }
  card.dataset.state = isError ? 'error' : 'done';
  card.classList.toggle('is-error', Boolean(isError));
  const stateSpan = card.querySelector('.tool-state');
  if (stateSpan) CLATI18n.bind(stateSpan, "textContent", () => stateText || (isError ? CLATI18n.msg("web.failed_short",{},"Failed") : CLATI18n.msg("web.done_short",{},"Done")));
  const body = card.querySelector('.tool-body');
  if (body) {
    appendToolIdentity(body, toolName);
    let output = body.querySelector('.tool-output');
    if (!output) {
      output = el('div', 'tool-output');
      body.appendChild(output);
    }
    body.querySelector('.tool-output-presentation')?.remove();
    if (presentation) {
      output.before(el('div', 'tool-output-presentation', () => typeof presentation === 'string' ? presentation : CLATI18n.present(presentation)));
    }
    // 幂等：重复/迟到落定替换同一输出行，不追加第二份结果。
    output.replaceChildren(document.createTextNode(outputText || ''));
  }
  if (isError) {
    // 错误卡必须位于过程摘要之外（WEB-3 不变量），移出并回落计数；
    // 轮次折叠可见性统一由 conversationRounds 按进行中/完成/失败状态裁定。
    const group = card.closest('.work-summary');
    if (group) detachWorkRecord(card, group);
    if (!card.parentNode) appendTranscript(card);
  }
  conversationRounds.syncNode(card);
  // R2-F3：fallback 卡也注册其稳定身份（显式键优先）——重复结果/
  // 迟到请求命中注册保持同一张卡；无 id 的兼容输入不伪造全局身份。
  const registerKey = explicitKey || key;
  if (registerKey) state.toolCards.set(registerKey, card);
  return card;
}

function denyToolCard(rawId, reason) {
  if (!rawId) return;
  const key = resolveToolCardKey(rawId, rawId);
  const card = key ? state.toolCards.get(key) : null;
  if (!card) return;
  card.dataset.state = 'denied';
  card.classList.add('is-warning');
  conversationRounds.syncNode(card);
  const stateSpan = card.querySelector('.tool-state');
  if (stateSpan) CLATI18n.bind(stateSpan, "textContent", () => CLATI18n.msg("web.denied_short",{},"Denied"));
  const body = card.querySelector('.tool-body');
  if (body && reason) {
    let output = body.querySelector('.tool-output');
    if (!output) {
      output = el('div', 'tool-output');
      body.appendChild(output);
    }
    output.replaceChildren(CLATI18n.textNode(CLATI18n.msg("web.line_denied_value",{value1:(reason)},"denied — {value1}")));
  }
}

function detachWorkRecord(card, group) {
  const records = group.querySelector('.work-records');
  if (records && card.parentElement === records) records.removeChild(card);
  const rest = records ? records.childElementCount : 0;
  group.dataset.records = String(rest);
  const label = group.querySelector('.work-summary-label');
  if (label) {
    CLATI18n.bind(label, "textContent", () => CLATI18n.msg('web.work_records',{count:rest,tool:group.dataset.tool?' · '+toolDisplayName(group.dataset.tool):''}));
  }
  if (rest === 0) group.remove();
}

/// 兼容入口：既有 WEB-3 e2e 布局测试直接在页面里调用旧签名填充 DOM
/// （生产代码不经过这里；语义 = 无配对的自建结果卡）。
function addToolCard(name, argsText, outputText, isError) {
  const card = settleToolCard(null, null, outputText, Boolean(isError), name);
  const body = card.querySelector('.tool-body');
  if (body && argsText && !card.querySelector('.tool-args')) {
    body.insertBefore(el('div', 'tool-args', () => (argsText)), body.firstChild);
  }
  return card;
}

function clearToolCardScope() {
  state.toolCards.clear();
  state.lastCallId = null;
}

function addVerdict(kind, text) {
  appendTranscript(el('div', `verdict ${kind}`, () => (text)));
  scrollIfFollowing();
}

function addNoticeLine(text, eventId, ordinary = ['model_requested', 'model_responded'].includes(eventId)) {
  const line = el('div', 'notice-line');
  line.appendChild(svgIcon(eventId ? 'trace' : 'info'));
  const label = eventId ? humanEventName(eventId) : text;
  const copy = el('span');
  if (eventId) {
    copy.append(el('b', null, () => (label)));
    if (text) copy.append(el('small', null, () => (' · ' + text)));
    line.classList.add('trace-event');
    CLATI18n.bind(line, "title", () => CLATI18n.msg("web.line_event_id_value",{value1:(eventId)},"Event ID: {value1}"));
  } else {
    CLATI18n.bind(copy, "textContent", typeof text==='function'?text:() => text);
  }
  line.appendChild(copy);
  if (eventId) line.dataset.event=eventId;
  if (['permission_denied', 'retry_scheduled', 'model_failover'].includes(eventId)) line.classList.add('is-warning');
  if (ordinary) appendWorkRecord(line);
  else appendTranscript(line);
  return line;
}

function formatModelFailover(event) {
  const reasonKey = 'web.failover_reason_' + String(event.reason_kind || 'transport');
  const reason = CLATI18n.msg(reasonKey, {}, event.reason_kind || 'transport');
  let line = CLATI18n.msg(
    'web.model_failover_detail',
    { from: event.from_model || '', to: event.to_model || '', reason },
    `${event.from_model || ''} -> ${event.to_model || ''} (${reason})`,
  );
  const skipped = Array.isArray(event.skipped) ? event.skipped : [];
  if (skipped.length) {
    const items = skipped
      .map(entry => Array.isArray(entry) ? `${entry[0]} (${entry[1]})` : `${entry.model} (${entry.reason})`)
      .join(', ');
    line += ' · ' + CLATI18n.msg('web.model_failover_skipped', { items }, `skipped: ${items}`);
  }
  return line;
}

function addContextSnapshot(snapshot) {
  const line = addNoticeLine(()=>formatContextSnapshot(snapshot));
  line.classList.add('context-notice');
  CLATI18n.attribute(line,'aria-label',()=>CLATI18n.msg("web.context_estimate", {}, "Context estimate"));
}

function syncPlanModeBadge() {
  const info = state.workbench;
  const sameSession = info && (info.session?.id || null) === state.sessionId;
  dom['plan-mode-badge'].classList.toggle('hidden', !(sameSession && info.plan_mode_active));
}

function addTraceEvent(eventId, detail) {
  addNoticeLine(detail || '', eventId);
}

const transcriptFollow = createTranscriptFollow(dom['transcript-scroll'], syncHistoryNavigation);
function isFollowingLatest() { return transcriptFollow.isPinned(); }
function snapToLatest() { transcriptFollow.resume(); }

function followAcceptedPrompt(owner) {
  const selection = state.selectionGeneration;
  const viewport = dom['transcript-scroll'];
  const position = viewport.scrollTop;
  const wasFollowing = isFollowingLatest();
  return () => {
    // Preserve a reading position chosen while the submission was in flight.
    if (!context.isActive() || state.switching || !composerOwns(owner)
      || selection !== state.selectionGeneration || !viewport.clientHeight) return;
    if (isFollowingLatest() || wasFollowing || viewport.scrollTop !== position) return;
    if (!document.getElementById('find-bar').classList.contains('hidden')) setConversationFindOpen(false);
    snapToLatest();
  };
}

function scrollIfFollowing(layoutChanged = false) {
  if (findActive && !document.getElementById('find-bar').classList.contains('hidden')) return;
  if (layoutChanged) transcriptFollow.syncLayout();
  else transcriptFollow.schedule();
}

function syncHistoryStatus() {
  const status = dom['history-status'];
  if (!state.history.hasMore && !state.history.loading) {
    hide(status);
    return;
  }
  show(status);
  status.disabled = state.history.loading;
  status.dataset.loading=String(state.history.loading);
  status.setAttribute('aria-busy',String(state.history.loading));
  status.replaceChildren(svgIcon(state.history.loading?'loading':'history-up'));
  for(const attr of ['title','aria-label'])CLATI18n.attribute(status,attr,()=>state.history.loading
    ? CLATI18n.msg('web.loading_earlier_messages') : CLATI18n.msg('web.load_earlier'));
  syncHistoryNavigation();
}

function viewportAnchor() {
  const viewportTop = dom['transcript-scroll'].getBoundingClientRect().top;
  const rows = [...dom.transcript.querySelectorAll(':scope > [data-seq]')]
    .filter(row => row.getClientRects().length > 0);
  return rows.find((row) => row.getBoundingClientRect().bottom >= viewportTop) || rows[0] || null;
}

async function loadOlderHistory() {
  if (state.switching || state.history.loading || !state.history.hasMore || state.history.firstSeq === null) return false;
  state.history.loading = true;
  syncHistoryStatus();
  const fragment = document.createDocumentFragment();
  const selection = state.selectionGeneration;
  const stream = state.stream;
  try {
    const page = await rpc('session.history', {
      before_seq: state.history.firstSeq,
      max_messages: 50,
      expected_selection_generation: selection,
    });
    if (selection !== state.selectionGeneration || stream !== state.stream) return false;
    const events = Array.isArray(page.events) ? page.events : [];
    state.history.replayTarget = fragment;
    for (const event of events) handleReplay(event);
    state.history.replayTarget = null;
    preserveHistoryPosition(() => {
      if (fragment.childNodes.length > 0) dom.transcript.insertBefore(fragment, dom.transcript.firstChild);
      conversationRounds.refresh();
      userMessageReader.refresh();
      state.history.hasMore = Boolean(page.has_more);
      state.history.loading = false;
      // Include the final loader removal in the layout being compensated.
      syncHistoryStatus();
    });
    syncEmptyState();
    syncActiveMapItem();
    return events.length > 0;
  } catch (error) {
    if (selection !== state.selectionGeneration || stream !== state.stream) return false;
    console.warn('[clat] earlier history failed:', error.message);
    updateRunState(CLATI18n.msg("web.line_earlier_history_failed_value",{value1:(error.message)},"earlier history failed: {value1}"));
    return false;
  } finally {
    if (selection !== state.selectionGeneration || stream !== state.stream) return;
    state.history.replayTarget = null;
    state.history.loading = false;
    syncHistoryStatus();
    updateConversationFind();
  }
}

function plainOutlinePreview(value) {
  return String(value || '').replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .split('\n').map((line) => line
      .replace(/^\s{0,3}(?:#{1,6}\s+|[-*+]\s+|\d+[.)]\s+|>\s?)/, '')
      .replace(/^(`{3,}|~{3,}).*$/, '')
      .replace(/`([^`]+)`/g, '$1')
      .replace(/\*\*([^*]+)\*\*|__([^_]+)__|~~([^~]+)~~/g,
        (_match, strong, underline, deleted) => strong || underline || deleted)
      .replace(/\*([^*]+)\*|_([^_]+)_/g, (_match, star, underscore) => star || underscore)
      .trim())
    .filter(Boolean).join('\n');
}

function noteLiveMapReply(node) {
  if (state.history.liveReplyPreview) return;
  const text = plainOutlinePreview(node?.querySelector('.body')?.textContent || '').split('\n').filter(Boolean).slice(0, 3).join('\n');
  if (!text) return;
  const user = liveMessageNodes.findLast((item) => item.classList.contains('user'));
  const bound = Number(user?.dataset.turn);
  const turn = Number.isInteger(bound) ? bound : Number(state.history.mapItems.at(-1)?.turn);
  if (!Number.isInteger(turn)) return;
  state.history.liveReplyPreview = { turn, text };
  renderMessageMap();
}

function buildMapPreviews(outline) {
  const turns = new Map();
  for (const item of outline) {
    const turn = item.turn || 0;
    if (!turns.has(turn)) turns.set(turn, { user: '', assistant: [] });
    const preview = plainOutlinePreview(item.preview);
    const entry = turns.get(turn);
    if (item.role === 'user' && !entry.user) entry.user = preview;
    if (item.role === 'assistant' && preview) {
      entry.assistant.push(preview);
      if (entry.assistant.length > 1) entry.assistant.shift();
    }
  }
  for (const [turn, entry] of turns) {
    const held = heldAssistantPreview(entry.assistant[0], state.history.liveReplyPreview, turn);
    if (held && entry.assistant.length === 0) entry.assistant.push(held);
  }
  return new Map([...turns].map(([turn, entry]) => [turn,
    [
      entry.user && { role: 'user', text: entry.user },
      entry.assistant.length > 0 && { role: 'assistant', text: entry.assistant.join('\n') },
    ].filter(Boolean)]));
}

function showMapPreview(item) {
  const rows = state.history.mapPreviewByTurn.get(item.turn || 0);
  const fallback = [{ role: item.role, text: plainOutlinePreview(item.preview) || CLATI18n.msg("web.empty_message", {}, "Empty message") }];
  const fragment = document.createDocumentFragment();
  for (const row of rows && rows.length > 0 ? rows : fallback) {
    const line = el('div', `map-preview-row ${row.role === 'user' ? 'is-user' : 'is-assistant'}`);
    CLATI18n.attribute(line, 'aria-label', () => row.role === 'user' ? CLATI18n.msg('web.you_short') : CLATI18n.msg('web.agent_short'));
    line.setAttribute('role', 'group');
    line.append(el('span', 'map-preview-text', () => row.text));
    fragment.append(line);
  }
  dom['message-map-preview'].replaceChildren(fragment);
  show(dom['message-map-preview']);
}

function renderMapWindow() {
  const { mapItems, mapSpace } = state.history;
  if (!mapSpace) return;
  const track = dom['message-map-track'];
  const first = mapItems.length <= MAP_FULL_RENDER_LIMIT ? 0
    : Math.max(0, Math.floor(track.scrollTop / MAP_ITEM_HEIGHT) - MAP_OVERSCAN);
  const last = mapItems.length <= MAP_FULL_RENDER_LIMIT ? mapItems.length
    : Math.min(mapItems.length,
      Math.ceil((track.scrollTop + track.clientHeight) / MAP_ITEM_HEIGHT) + MAP_OVERSCAN);
  if (state.history.mapRange && state.history.mapRange[0] === first
    && state.history.mapRange[1] === last) return;
  state.history.mapRange = [first, last];
  const fragment = document.createDocumentFragment();
  for (let index = first; index < last; index += 1) {
    const item = mapItems[index];
    const bar = el('button', `message-map-item ${item.role === 'user' ? 'is-user' : 'is-assistant'}`);
    bar.type = 'button';
    bar.style.top = `${index * MAP_ITEM_HEIGHT}px`;
    bar.dataset.seq = String(item.seq);
    CLATI18n.attribute(bar,'aria-label',()=>CLATI18n.msg('view.turn_number',{turn:item.turn||0}));
    const preview = () => showMapPreview(item);
    bar.addEventListener('mouseenter', preview);
    bar.addEventListener('focus', preview);
    bar.addEventListener('click', () => jumpToMessage(item.seq));
    if (String(item.seq) === state.history.activeMapSeq) bar.classList.add('is-active');
    fragment.appendChild(bar);
  }
  mapSpace.replaceChildren(fragment);
}

function renderMessageMap() {
  const track = dom['message-map-track'];
  const oldScroll = track.scrollTop;
  const outline = state.history.outline;
  const items = conversationMapTurns(outline);
  state.history.mapItems = items;
  const turnIndex=new Map(items.map((item,index)=>[item.turn||0,index]));
  state.history.mapSeqToIndex = new Map(outline.map(item=>[String(item.seq),turnIndex.get(item.turn||0)]));
  state.history.mapPreviewByTurn = buildMapPreviews(outline);
  state.history.mapRange = null;
  state.history.mapSpace = el('div', 'message-map-space');
  state.history.mapSpace.style.height = `${items.length * MAP_ITEM_HEIGHT}px`;
  track.replaceChildren(state.history.mapSpace);
  dom['message-map'].classList.toggle('hidden', items.length === 0);
  track.scrollTop = oldScroll;
  renderMapWindow();
  bindLiveMessageSeqs(outline);
  conversationRounds.refresh();
  syncActiveMapItem();
  decorateConversationBookmarks();
}

function boundOutlineBase(outline) {
  let base = -1;
  for (const item of outline) {
    if (!Number.isSafeInteger(item?.seq)) continue;
    if (dom.transcript.querySelector(`:scope > [data-seq="${item.seq}"]`)) base = Math.max(base, item.seq);
  }
  return base;
}
function bindLiveMessageSeqs(outline) {
  const pending=outline.filter(item=>item.seq>liveMessageBase && item.renderable);
  // A live reply bubble can appear before its outline row. Bind the matching
  // prefix and leave later bubbles unbound. Pure tool steps have journal
  // identities but no bubble, so a role mismatch stops rather than guessing.
  const count=Math.min(pending.length, liveMessageNodes.length);
  for(let index=0; index<count; index+=1){
    const item=pending[index], node=liveMessageNodes[index];
    if(!node.classList.contains(item.role==='user'?'user':'assistant'))return;
    node.dataset.seq=String(item.seq);
    node.dataset.turn=String(item.turn);
  }
}

async function jumpToMessage(seq) {
  if (state.history.jumping) return;
  state.history.jumping = true;
  const bar = dom['message-map-track'].querySelector(`[data-seq="${seq}"]`);
  if (bar) bar.classList.add('is-jumping');
  try {
    let row = dom.transcript.querySelector(`:scope > [data-seq="${seq}"]`);
    for (let page = 0; !row && state.history.hasMore && page < 128; page += 1) {
      if (!await loadOlderHistory()) break;
      row = dom.transcript.querySelector(`:scope > [data-seq="${seq}"]`);
    }
    if (row) {
      transcriptFollow.pause();
      conversationRounds.reveal(row);
      userMessageReader.reveal(row);
      row.scrollIntoView({ block: 'center', behavior: 'smooth' });
    }
  } finally {
    state.history.jumping = false;
    dom['message-map-track'].querySelector(`[data-seq="${seq}"]`)?.classList.remove('is-jumping');
  }
}

function syncActiveMapItem() {
  const seq=conversationMapActiveSeq();
  state.history.activeMapSeq = seq || null;
  const track = dom['message-map-track'];
  const index = state.history.mapSeqToIndex.get(seq);
  if (index !== undefined && !dom['message-map'].matches(':hover')
    && !track.contains(document.activeElement)) {
    const top = index * MAP_ITEM_HEIGHT;
    if (top < track.scrollTop || top + MAP_ITEM_HEIGHT > track.scrollTop + track.clientHeight) {
      track.scrollTop = Math.max(0, top - Math.floor(track.clientHeight / 2));
    }
  }
  renderMapWindow();
  for (const bar of track.querySelectorAll('.message-map-item')) {
    bar.classList.toggle('is-active', bar.dataset.seq === seq);
  }
}

dom['history-status'].addEventListener('click', () => { void loadOlderHistory(); });
dom['message-map-track'].addEventListener('mouseleave', () => hide(dom['message-map-preview']));
dom['message-map-track'].addEventListener('focusout', (event) => {
  if (!dom['message-map-track'].contains(event.relatedTarget)) hide(dom['message-map-preview']);
});
dom['message-map-track'].addEventListener('scroll', renderMapWindow, { passive: true });
dom['message-map-track'].addEventListener('keydown', (event) => {
  const track = dom['message-map-track'];
  const steps = {
    ArrowUp: -MAP_ITEM_HEIGHT,
    ArrowDown: MAP_ITEM_HEIGHT,
    PageUp: -track.clientHeight,
    PageDown: track.clientHeight,
    Home: -track.scrollHeight,
    End: track.scrollHeight,
  };
  if (event.target !== track || !Object.hasOwn(steps, event.key)) return;
  event.preventDefault();
  track.scrollTop += steps[event.key];
});
dom['transcript-scroll'].addEventListener('scroll', () => {
  if (!context.isActive() || !dom['transcript-scroll'].clientHeight) return;
  captureProjectReading();
  if (!state.history.replaying && dom['transcript-scroll'].scrollTop <= 512) {
    void loadOlderHistory();
  }
  syncActiveMapItem();
}, { passive: true });

function jsonText(value) {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return value;
  try { return JSON.stringify(value, null, 2); } catch (_) { return String(value); }
}

function turnEndText(reason) {
  if (typeof reason === 'string') return humanEventName(reason);
  if (reason && typeof reason === 'object') {
    const key = Object.keys(reason)[0];
    return humanEventName(key) + (reason[key] ? ` (${reason[key]})` : '');
  }
  return '?';
}

function usageText(usage) {
  if (!usage) return CLATI18n.msg("web.usage_unavailable", {}, "usage unavailable");
  const parts = [CLATI18n.msg("web.line_value_in",{value1:((usage.input_tokens || 0))},"{value1} in"), CLATI18n.msg("web.line_value_out",{value1:((usage.output_tokens || 0))},"{value1} out")];
  if (usage.cached_input_tokens !== undefined) parts.push(CLATI18n.msg("web.line_value_cached",{value1:(usage.cached_input_tokens)},"{value1} cached"));
  return CLATI18n.view(()=>parts.join(' · '));
}

function compactNumber(value) {
  if (value === null || value === undefined) return '—';
  if (value >= 1_000_000) return (value / 1_000_000).toFixed(value >= 10_000_000 ? 0 : 1) + 'm';
  if (value >= 1_000) return (value / 1_000).toFixed(value >= 10_000 ? 0 : 1) + 'k';
  return String(value);
}

/* —— Workbench and session read models ——————————————————— */

const PERMISSION_LABELS = {
  'read-only': CLATI18n.msg("web.read_only", {}, "Read Only"),
  'workspace-write': CLATI18n.msg("web.project_write", {}, "Project Write"),
  'danger-full-access': CLATI18n.msg("web.full_access", {}, "Full Access"),
};

function updateDocumentTitle(sessionTitle) {
  const session = (state.workbench && state.workbench.session) || {};
  const hasSession = sessionTitle !== undefined || Boolean(session.id);
  const name = sessionTitle !== undefined ? sessionTitle : (session.title || CLATI18n.msg("web.untitled_session", {}, "Untitled session"));
  CLATI18n.bind(document, "title", () => hasSession ? name + ' - CLAT' : CLATI18n.msg("web.clat_local_agent_workbench", {}, "CLAT · local agent workbench"));
}

async function refreshWorkbench() {
  const request = ++state.workbenchRequest;
  const selection = state.selectionGeneration;
  const turnRevision = state.turnRevision;
  try {
    const info = await rpc('workbench.info', {});
    if (request !== state.workbenchRequest || state.switching || selection !== state.selectionGeneration) return;
    if (Number.isSafeInteger(info.selection_generation) && info.selection_generation !== selection) return;
    state.workbench = info;
    scheduleMarkdownFileCheck();
    decorateConversationBookmarks();
    void reconcileFileReferences();
    const project = info.project || {};
    const session = info.session || {};
    const model = info.model || {};
    const permission = info.permission || {};
    observeComposerSession(session.id || null, state.selectionGeneration);
    const previousSessionId = state.sessionId;
    state.sessionId = session.id || null;
    if (state.sessionId !== previousSessionId) {
      outputSpeed?.onSessionChange(state.sessionId);
      workbenchShell?.workProgress?.onSessionChange(state.sessionId);
      conversationRounds.scope(state.sessionId);
    }
    // Scope usage to the new session and effective model after a switch,
    // not the previous session that existed before this Host response.
    void refreshUsage();
    syncContextUsageReader();
    // HIST-PWA-1/W1：当前 Session 的已提交输入（journal transcript 权威，
    // 含其它客户端提交）——过期响应已在上方 request/switching/selection
    // 三重门拦截，此处落地即为当前会话列表。
    observeInputHistory(session.recent_inputs);
    if (turnRevision === state.turnRevision) {
      state.runActive = Boolean(info.active_run);
      state.turnTarget = info.active_run?.turn_target || null;
      if (info.active_run) workbenchShell?.workProgress?.syncActiveRun(info.active_run);
    }
    const rewind = state.activeRewind;
    if (rewind && info.active_run?.turn_target === rewind.target) {
      messageTime(rewind.message, info.active_run.started);
    }
    state.compactionActive = Boolean(info.active_compaction);
    void hydrateComposerDraft(info);
    void stageReadyComposerImages();
    syncRunPresentation(info);
    renderPendingInputs(info.pending_inputs);
    syncPlanModeBadge();

    CLATI18n.bind(dom['project-name'], "textContent", () => projectDisplayName(project.root,project.name) || CLATI18n.msg("web.current_project", {}, "Current project"));
    CLATI18n.bind(dom['project-root'], "textContent", () => project.root || '');
    CLATI18n.bind(dom['project-root'], "title", () => project.root || '');
    CLATI18n.bind(dom['session-title'], "textContent", () => session.title || CLATI18n.msg("web.untitled_session", {}, "Untitled session"));
    updateDocumentTitle();
    renderModelIdentity(
      dom['header-model'],
      model.model || CLATI18n.msg("web.model_unavailable", {}, "model unavailable"),
      Boolean(model.image_input),
    );
    renderModelPickerIcon(model);
    CLATI18n.bind(dom['model-picker-label'], "textContent", () => (model.model || CLATI18n.msg("web.choose_model", {}, "Choose model"))
      + (model.thinking_level ? ' · ' + model.thinking_level : ''));
    CLATI18n.bind(dom['model-picker-trigger'], "aria-label", () => CLATI18n.msg("web.dynamic_model_for_next_run_value", {value1:(model.model || CLATI18n.msg("web.not_configured", {}, "not configured"))}, "Model for next run: {value1}"));
    const modeLabel = (Object.hasOwn(PERMISSION_LABELS, permission.mode) && PERMISSION_LABELS[permission.mode]) || permission.label || CLATI18n.msg("web.permission_mode", {}, "Permission mode");
    CLATI18n.bind(dom['header-permission'], "textContent", () => modeLabel);
    CLATI18n.bind(dom['composer-permission-label'], "textContent", () => modeLabel);
    renderComposerPermission(permission.mode);
    dom['header-permission'].dataset.mode = permission.mode || '';
    dom['composer-permission'].dataset.mode = permission.mode || '';
    CLATI18n.attribute(dom['composer-permission'], 'aria-label', () => modeLabel);

    CLATI18n.bind(dom['detail-seq'], "textContent", () => session.committed_seq === null || session.committed_seq === undefined
      ? '—' : String(session.committed_seq));
    CLATI18n.bind(dom['detail-session'], "textContent", () => session.id ? shortenId(session.id) : CLATI18n.msg("web.fresh", {}, "Fresh"));
    CLATI18n.bind(dom['detail-session'], "title", () => session.id || '');
    renderModelIdentity(dom['detail-model'], model.model || '—', Boolean(model.image_input));
    CLATI18n.bind(dom['detail-protocol'], "textContent", () => [model.protocol, model.active_profile || model.preset]
      .filter(Boolean).join(' / ') || '—');
    CLATI18n.bind(dom['detail-context'], "textContent", () => model.max_context_tokens
      ? compactNumber(model.max_context_tokens) + ' tok' : CLATI18n.msg("web.manual_only", {}, "manual only"));
    CLATI18n.bind(dom['detail-budget'], "textContent", () => model.run_token_budget === 0
      ? 'off' : compactNumber(model.run_token_budget) + ' tok');

    renderCapabilities(info.capabilities || []);
    renderMcp(info.mcp || {});
    updateRunDetail(Boolean(info.active_run));
    syncInteractionControls();
    renderSessions();
  } catch (error) {
    console.warn('[clat] workbench.info failed:', error.message);
  }
  window.dispatchEvent(new Event('clat:workbench-updated'));
}

function shortenId(id) {
  if (!id || id.length <= 16) return id;
  return id.slice(0, 8) + '…' + id.slice(-6);
}

function renderCapabilities(capabilities) {
  dom['capability-list'].replaceChildren();
  for (const capability of capabilities) {
    dom['capability-list'].appendChild(el('span', null, () => (String(capability).replaceAll('-', ' '))));
  }
}

function renderMcp(mcp) {
  const configured = mcp.configured || 0;
  const connected = mcp.connected || 0;
  const connecting = mcp.connecting || 0;
  CLATI18n.bind(dom['detail-mcp'], "textContent", () => configured === 0
    ? CLATI18n.msg("web.no_servers_configured", {}, "No servers configured")
    : CLATI18n.msg("web.dynamic_value_value_connectedvalue", {value1:(connected),value2:(configured),value3:(connecting ? ` · ${connecting} connecting` : '')}, "{value1}/{value2} connected{value3}"));
  dom['mcp-servers'].replaceChildren();
  for (const server of mcp.servers || []) {
    const card = el('div', 'mcp-server');
    card.append(
      el('strong', null, () => (server.name || 'unnamed')),
      el('span', null, () => (CLATI18n.msg("web.dynamic_value_value_tools", {value1:(server.transport || 'transport'),value2:(server.tools || 0)}, "{value1} · {value2} tools"))),
    );
    dom['mcp-servers'].appendChild(card);
  }
}

function updateRunDetail(serverActive) {
  const active = serverActive === undefined ? state.runActive : serverActive;
  CLATI18n.bind(dom['detail-run'], "textContent", () => state.compactionActive
    ? CLATI18n.msg("web.compacting_short",{},"Compacting")
    : active ? CLATI18n.msg("web.running_short",{},"Running") : (state.connected ? CLATI18n.msg("web.idle", {}, "Idle") : CLATI18n.msg("web.disconnected_short",{},"Disconnected")));
  context.changed();
}

async function refreshSessions() {
  const request = ++state.sessionsRequest;
  const stream = state.stream;
  const selection = state.selectionGeneration;
  try {
    const value = await rpc('session.list', {});
    if (request !== state.sessionsRequest || stream !== state.stream || selection !== state.selectionGeneration) return;
    state.sessions = value.sessions || [];
    state.sessionsLoaded = true;
    renderSessions();
  } catch (error) {
    console.warn('[clat] session.list failed:', error.message);
  }
}

async function refreshUtilitySettings() {
  // 代次围栏：本函数与保存共享策态。保存前发出、保存后落地的响应
  // 会拿旧策略把刚保存的值打回去（2026-09-16 病历：全量 e2e ~50%
  // 偶发红）；落地前校验代次，过期即弃。
  const generation = ++utilitySettingsRefresh;
  const formGeneration = utilityFormGeneration;
  try {
    const settings = await rpc('model.utility.get', {});
    if (generation !== utilitySettingsRefresh) return;
    if (formGeneration !== utilityFormGeneration || utilitySaveInFlight || utilitySaveQueued) return;
    state.utilitySettings = settings;
    renderUtilitySettings(state.utilitySettings);
    syncSuggestionControl();
  } catch (error) {
    if (generation !== utilitySettingsRefresh) return;
    if (formGeneration !== utilityFormGeneration) return;
    state.utilitySettings = null;
    syncSuggestionControl();
    if (dom['utility-settings-error']) CLATI18n.bind(dom['utility-settings-error'], "textContent", () => error.message);
  }
}

function renderSessions() {
  const focus = rememberSessionFocus();
  closeSessionMenu();
  const query = dom['session-search'].value.trim().toLocaleLowerCase();
  const filtered = state.sessions.filter((session) => {
    if (Boolean(session.archived) !== Boolean(showArchivedSessions)) return false;
    const title = session.title || 'untitled';
    return !query || title.toLocaleLowerCase().includes(query) || session.id.toLocaleLowerCase().includes(query);
  });
  dom['session-list'].replaceChildren();
  CLATI18n.bind(dom['session-count'], "textContent", () => String(state.sessions.length));
  for (const session of filtered) {
    const item = el('li', session.id === state.sessionId ? 'active' : '');
    item.dataset.sessionId = session.id;
    item.dataset.pinned = String(Boolean(session.pinned));
    const button = el('button', 'session-item');
    button.type = 'button';
    button.disabled = state.switching || state.compactionActive;
    CLATI18n.bind(button, "title", () => session.title || CLATI18n.msg("web.untitled_session", {}, "Untitled session"));
    const title = session.title || CLATI18n.msg("web.untitled_session", {}, "Untitled session");
    const glyph = el('span', 'session-glyph', () => (String(title).trim().slice(0, 1).toLocaleUpperCase() || '·'));
    const copy = el('span', 'session-copy');
    copy.append(
      el('strong', null, () => (`${title}${session.archived ? CLATI18n.t('web.archived_suffix') : ''}`)),
      el('small', null, () => (CLATI18n.msg("web.dynamic_value_turns_value_messages", {value1:(session.turns || 0),value2:(session.message_count || 0)}, "{value1} turns · {value2} messages"))),
    );
    button.append(glyph, copy);
    button.addEventListener('click', () => switchSession(session.id));
    item.appendChild(button);
    const more = el('button', 'session-more', () => ('⋯'));
    more.type = 'button';
    CLATI18n.attribute(more,'aria-label',()=>CLATI18n.msg("web.dynamic_actions_for_value", {value1:(title)}, "Actions for {value1}"));
    CLATI18n.bind(more, "title", () => CLATI18n.msg("web.dynamic_more_actions_for_value", {value1:(title)}, "More actions for {value1}"));
    more.setAttribute('aria-haspopup', 'menu');
    more.addEventListener('click', () => {
      const bounds = more.getBoundingClientRect();
      toggleSessionMenu(session, bounds.right, bounds.bottom, more);
    });
    button.addEventListener('contextmenu', (event) => {
      event.preventDefault();
      openSessionMenu(session, event.clientX, event.clientY, button);
    });
    button.addEventListener('keydown', (event) => {
      if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
        event.preventDefault();
        const bounds = button.getBoundingClientRect();
        openSessionMenu(session, bounds.left, bounds.bottom, button);
      }
    });
    item.appendChild(more);
    dom['session-list'].appendChild(item);
  }
  if (filtered.length === 0 && state.sessions.length > 0) show(dom['session-empty']);
  else hide(dom['session-empty']);
  context.changed();
  restoreSessionFocus(focus);
}

let sessionMenu = null;
let sessionMenuSource = null;

function rememberSessionFocus() {
  const active = document.activeElement;
  const source = sessionMenu?.contains(active) ? sessionMenuSource : active;
  if (!source || !dom['session-list'].contains(source)) return null;
  const control = source.classList.contains('session-more') ? '.session-more'
    : source.classList.contains('session-pin') ? '.session-pin' : '.session-item';
  return { id: source.closest('li')?.dataset.sessionId, control };
}

function restoreSessionFocus(focus) {
  if (!focus) return;
  const item = [...dom['session-list'].children].find((row) => row.dataset.sessionId === focus.id);
  const button = item?.querySelector(focus.control) || item?.querySelector('.session-item');
  if (button && !button.disabled) button.focus({ preventScroll: true });
}

function closeSessionMenu() {
  if (sessionMenu) sessionMenu.remove();
  sessionMenu = null;
  sessionMenuSource = null;
}

function toggleSessionMenu(session, x, y, source) {
  if (sessionMenu && sessionMenuSource === source) closeSessionMenu();
  else openSessionMenu(session, x, y, source);
}

function openSessionMenu(session, x, y, source) {
  closeSessionMenu();
  const menu = el('div', 'session-context-menu');
  menu.setAttribute('role', 'menu');
  CLATI18n.attribute(menu,'aria-label',()=>CLATI18n.msg("web.session_actions", {}, "Session actions"));
  const actions = [
    ['chat', 'web.open_session', () => switchSession(session.id), state.switching || state.compactionActive],
    ['branch', 'worktree.continue_here', () => openWorktreeDialog({ preset: 'create', fork: true, sessionId: session.id }), state.switching || state.compactionActive],
    ['tool', 'web.rename_session', () => dom['session-title'].click(), session.id !== state.sessionId || state.switching || state.compactionActive],
    ['copy', 'web.copy_session_id', () => navigator.clipboard.writeText(session.id), false],
    [session.archived ? 'restore' : 'archive', session.archived ? 'web.restore_archived_session' : 'web.archive_session', () => organizeSession(session, { archived: !session.archived }), state.switching || state.compactionActive],
  ];
  if (!session.archived) actions.splice(3, 0, [session.pinned ? 'unpin' : 'pin', session.pinned ? 'web.unpin_session' : 'web.pin_session', () => organizeSession(session, { pinned: !session.pinned }), state.runActive || state.switching || state.compactionActive]);
  // SL-U3：删除入口只出现在归档行——活动列表不显示灰置死项（2026-11-19
  // 负责人裁定）。强制力不靠 UI：INV-SL1 由 core 的 session.delete 仅
  // 归档守卫兜底，UI 只做诚实展示。
  if (session.archived) {
    actions.push(['trash', 'web.delete_archived_session', () => deleteArchivedSession(session), state.runActive || state.switching || state.compactionActive]);
  }
  for (const [icon, key, action, disabled] of actions) {
    const button = el('button');
    button.append(svgIcon(icon), el('span', '', () => CLATI18n.msg(key)));
    button.type = 'button';
    button.setAttribute('role', 'menuitem');
    button.disabled = disabled;
    button.addEventListener('click', async () => {
      closeSessionMenu();
      source.focus();
      try { await action(); } catch (error) { updateRunState(error.message); }
    });
    menu.appendChild(button);
  }
  menu.addEventListener('keydown', (event) => {
    const buttons = [...menu.querySelectorAll('button:not(:disabled)')];
    const index = buttons.indexOf(document.activeElement);
    if (event.key === 'Escape' || event.key === 'Tab') {
      closeSessionMenu();
      if (event.key === 'Escape') { event.preventDefault(); source.focus(); }
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      buttons[(index + (event.key === 'ArrowDown' ? 1 : buttons.length - 1)) % buttons.length]?.focus();
    }
  });
  document.body.appendChild(menu);
  sessionMenu = menu;
  sessionMenuSource = source;
  positionSessionMenu(menu, x, y, source);
  menu.querySelector('button:not(:disabled)')?.focus();
}

function positionSessionMenu(menu, x, y, source) {
  const style = getComputedStyle(menu);
  const inset = parseFloat(style.getPropertyValue('--menu-inset'));
  const toolbar = source.closest('.application-toolbar');
  const gap = parseFloat(style.getPropertyValue(toolbar ? '--toolbar-menu-gap' : '--menu-gap'));
  const anchor = toolbar || (source.classList.contains('session-more') ? source : null);
  if (anchor) {
    const bounds = anchor.getBoundingClientRect();
    const rightInset = toolbar ? parseFloat(style.getPropertyValue('--toolbar-menu-inset')) : 0;
    x = Math.min(bounds.right, innerWidth) - rightInset - menu.offsetWidth;
    y = bounds.bottom + gap;
    if (y + menu.offsetHeight > innerHeight - inset && bounds.top - gap - menu.offsetHeight >= inset) {
      y = bounds.top - gap - menu.offsetHeight;
    }
  }
  menu.style.left = Math.max(inset, Math.min(x, innerWidth - menu.offsetWidth - inset)) + 'px';
  menu.style.top = Math.max(inset, Math.min(y, innerHeight - menu.offsetHeight - inset)) + 'px';
}

document.addEventListener('pointerdown', (event) => {
  if (sessionMenu && !sessionMenu.contains(event.target) && !sessionMenuSource?.contains(event.target)) closeSessionMenu();
});
window.addEventListener('resize', () => {
  const focus = rememberSessionFocus();
  closeSessionMenu();
  restoreSessionFocus(focus);
});

function setSwitching(active) {
  state.switching = active;
  renderConversationSummary();
  if(active)conversationRounds.stop();else conversationRounds.tick();
  syncInteractionControls();
  renderSessions();
  if (active) updateRunState(CLATI18n.msg("web.switching_session", {}, "switching session"));
  else if (dom['run-state'].dataset.presentation === 'web.switching_session') updateRunState('');
}

function invalidateSuggestion() {
  state.suggestionRequest += 1;
  state.suggestionPending = false;
  state.suggestion = null;
  hide(dom['suggestion-panel']);
  CLATI18n.bind(dom['suggestion-text'], "textContent", () => '');
  syncInteractionControls();
}

function renderSuggestion() {
  if (!state.suggestion) {
    hide(dom['suggestion-panel']);
    return;
  }
  CLATI18n.bind(dom['suggestion-text'], "textContent", () => state.suggestion.text);
  dom.transcript.append(dom['suggestion-panel']);
  show(dom['suggestion-panel']);
}

function syncSuggestionControl() {
  const available = builtinReady('builtin.utility_model');
  const enabled = available && Boolean(state.utilitySettings && state.utilitySettings.suggestions_enabled);
  const disabled = state.desktopUpdateLocked || state.suggestionPending || !enabled || state.runActive
    || state.compactionActive || state.switching || !state.sessionId;
  dom.suggest.disabled = disabled;
  dom.suggest.dataset.pending = String(state.suggestionPending);
  dom.suggest.setAttribute('aria-busy', String(state.suggestionPending));
  const menuSuggestion = document.getElementById('add-suggestion');
  if (menuSuggestion) { menuSuggestion.disabled = disabled; CLATI18n.attribute(menuSuggestion,'title',()=>available?'':builtinUnavailableReason('builtin.utility_model')); }
  if (!available) CLATI18n.bind(dom.suggest, 'title', () => builtinUnavailableReason('builtin.utility_model'));
  else if (state.suggestionPending) CLATI18n.bind(dom.suggest, "title", () => CLATI18n.msg("web.generating_a_prompt_suggestion", {}, "Generating a prompt suggestion…"));
  else if (!enabled) CLATI18n.bind(dom.suggest, "title", () => CLATI18n.msg("web.enable_manual_suggestions_in_workbench_settings", {}, "Enable manual suggestions in Workbench settings"));
  else if (!state.sessionId) CLATI18n.bind(dom.suggest, "title", () => CLATI18n.msg("web.start_a_session_before_requesting_a_suggestion", {}, "Start a session before requesting a suggestion"));
  else if (state.runActive || state.compactionActive || state.switching) CLATI18n.bind(dom.suggest, "title", () => CLATI18n.msg("web.suggestions_are_available_while_idle", {}, "Suggestions are available while idle"));
  else CLATI18n.bind(dom.suggest, "title", () => CLATI18n.msg("web.generate_prompt_suggestion", {}, "Generate prompt suggestion"));
}

function syncInteractionControls() {
  const locked = state.switching || state.compactionActive || state.desktopUpdateLocked || state.composerDraftLoading;
  composerBeam?.setActive(Boolean(state.runActive && context.isActive()));
  syncInputSubmitButtons();
  syncComposerGoal();
  dom.prompt.disabled = locked;
  dom['attachment-open'].disabled = locked || !builtinReady('builtin.draft_images');
  dom['attachment-input'].disabled = dom['attachment-open'].disabled;
  dom['model-picker-trigger'].disabled = locked || state.modelSelectionPending;
  const thinking = document.getElementById('model-thinking');
  thinking.disabled = locked || state.modelSelectionPending
    || thinking.dataset.adjustable !== 'true';
  const fresh = dom['session-list'].closest('.project-group')?.querySelector('[data-action="new-project-session"]');
  if (fresh) fresh.disabled = locked;
  dom['session-title'].disabled = locked || !state.sessionId;
  CLATI18n.bind(dom['compact-session'], "textContent", () => state.compactionActive
    ? CLATI18n.msg("web.cancel_compaction", {}, "Cancel compaction")
    : CLATI18n.msg("web.compact_history", {}, "Compact history"));
  dom['compact-session'].disabled = state.switching
    || !state.sessionId
    || (state.runActive && !state.compactionActive);
  syncSuggestionControl();
  syncUsageTrigger();
  renderDraft();
  runActivity.sync();
  context.changed();
}

async function switchSession(id) {
  if (id === state.sessionId) {
    closeMobileSidebar();
    return;
  }
  if (!await confirmAttachmentSelection()) return;
  setSwitching(true);
  try {
    await rpc('session.switch', { id });
    closeMobileSidebar();
    resubscribe();
  } catch (error) {
    setSwitching(false);
    updateRunState(CLATI18n.msg("web.line_switch_failed_value",{value1:(error.message)},"switch failed: {value1}"));
  }
}

async function newSession() {
  if (state.switching || state.compactionActive || state.desktopUpdateLocked) return;
  if (!await confirmAttachmentSelection()) return;
  setSwitching(true);
  try {
    await rpc('session.new', {});
    closeMobileSidebar();
    resubscribe();
  } catch (error) {
    setSwitching(false);
    updateRunState(CLATI18n.msg("web.line_new_session_failed_value",{value1:(error.message)},"new session failed: {value1}"));
  }
}

// 跟随服务端已发生的选区跳转（删除当前浏览中的归档会话：core 已把
// 选择腾空到 Fresh、serve 已推进选择代际并广播 notice）。不发任何
// mutating RPC——rpc() 注入的 expected_selection_generation 此刻必然
// 过期，会撞 "session selection changed"（首版返工病例）；重开事件流
// 即可：subscribed 帧带回新代际与空会话、replay 清空转录，onSubscribed
// 顺带刷新工作台与会话列表。侧栏归档视图随跳转复位（被删行已不存在）。
// **不得有任何静默 bail**（2026-11-19 负责人真机返工 5）：switching/
// 压缩/桌面安装锁/在途附件回执等守卫保护的是"客户端主动新建"——这里
// 旧会话已删除、旧状态不可回，任一守卫命中都会把客户端晾在原地
//（"删除没反应"）；重入安全由 setSwitching 幂等 + resubscribe 中断旧
// 流保证，在途回执属于已删会话、随重订阅交由 observeComposerSession 重置。
async function followServerSelectionJump() {
  setSwitching(true);
  closeMobileSidebar();
  setArchivedView(false);
  resubscribe();
}

// 原生 window.prompt 在桌面 webview（wry WKWebView 未实现 JS 对话框面板）
// 中是无 UI 的静默 no-op；重命名一律走共享应用内对话框（CLATDialog）。
dom['session-title'].addEventListener('click', async () => {
  if (!state.sessionId || state.switching || state.compactionActive) return;
  const title = await CLATDialog.prompt(CLATI18n.msg("web.session_title", {}, "Session title"), dom['session-title'].textContent || '');
  if (title === null || !title.trim()) return;
  try {
    await rpc('session.rename', { id: state.sessionId, title: title.trim() });
    CLATI18n.bind(dom['session-title'], "textContent", () => title.trim());
    updateDocumentTitle(title.trim());
    refreshSessions();
    refreshWorkbench();
  } catch (error) {
    updateRunState(CLATI18n.msg("web.line_rename_failed_value",{value1:(error.message)},"rename failed: {value1}"));
  }
});

dom['session-search'].addEventListener('input', renderSessions);

async function compactCurrentSession() {
  if (state.switching || state.desktopUpdateLocked || (state.runActive && !state.compactionActive)) return;
  const action = state.compactionActive ? 'cancel' : 'start';
  dom['compact-session'].disabled = true;
  try {
    const value = await rpc('session.compact', { action });
    if (action === 'start') {
      // HTTP and SSE are independent lanes: a very fast compaction may finish
      // before this response is observed. Re-read the server-owned slot rather
      // than resurrecting stale local "active" state after a finished notice.
      await refreshWorkbench();
      if (state.compactionActive) updateRunState(CLATI18n.msg("web.compacting_history", {}, "compacting history"));
    } else if (value && value.status === 'cancelling') {
      updateRunState(CLATI18n.msg("web.cancelling_compaction",{},"cancelling compaction"));
    } else {
      state.compactionActive = false;
      updateRunState('');
    }
  } catch (error) {
    updateRunState(CLATI18n.msg("web.line_compaction_failed_value",{value1:(error.message)},"compaction failed: {value1}"));
    await refreshWorkbench();
  } finally {
    syncInteractionControls();
    renderSessions();
  }
}
dom['compact-session'].addEventListener('click', compactCurrentSession);

/* —— Layout and settings —————————————————————————————————— */

const MARKET_CATALOG_URL = 'https://pi.at.cn/catalog.json';
const MARKET_FALLBACK = [
  {
    id: 'dev.clat.digest', name: CLATI18n.msg("web.digest_lab", {}, "Digest Lab"), runtime: 'wasm-component', status: 'preview',
    summary: CLATI18n.msg("web.a_minimal_permission_rust_wasm_component_for_deterministic_digests", {}, "A minimal-permission Rust/WASM component for deterministic digests."),
    tags: ['WASM', 'Pure', 'Rust'],
  },
  {
    id: 'dev.clat.greeter', name: CLATI18n.msg("web.greeter_component", {}, "Greeter Component"), runtime: 'wasm-component', status: 'preview',
    summary: CLATI18n.msg("web.an_end_to_end_starter_for_the_rust_sdk_configuration_and_host_context", {}, "An end-to-end starter for the Rust SDK, configuration and host context."),
    tags: ['WASM', 'SDK', 'Starter'],
  },
  {
    id: 'cn.at.clat.dsh-port', name: CLATI18n.msg("web.dsh_porting_bridge", {}, "DSH Porting Bridge"), runtime: 'mcp-stdio', status: 'preview',
    summary: CLATI18n.msg("web.project_dsh_cordis_tools_prompts_sampling_and_elicitation_into_clat", {}, "Project DSH/Cordis tools, prompts, sampling and elicitation into CLAT."),
    tags: ['DSH', 'Cordis', 'MCP'],
  },
];

const pluginMarket = installPluginMarket();

function renderMarket() {
  const packages=state.marketPackages;
  dom['market-list'].replaceChildren();
  for (const plugin of packages) {
    const card = el('article', 'market-item');
    const top = el('div', 'market-item-top');
    const icon = el('span', 'market-item-icon');
    icon.appendChild(svgIcon(plugin.runtime === 'wasm-component' ? 'wasm' : 'mcp'));
    const statusLabel = { available: CLATI18n.msg("web.available_short",{},"Available"), preview: CLATI18n.msg("web.preview_short",{},"Preview"), withdrawn: CLATI18n.msg("web.withdrawn_short",{},"Withdrawn") };
    top.append(
      icon,
      el('span', 'market-item-state', () => (statusLabel[plugin.status])),
    );
    const tags = el('div', 'market-tags');
    for (const tag of plugin.tags || []) tags.appendChild(el('span', null, () => (tag)));
    card.append(
      top,
      el('h3', null, () => (plugin.name || plugin.id)),
      el('p', 'market-id', () => (plugin.id)),
      el('p', 'market-summary', () => (plugin.summary || CLATI18n.msg("web.no_summary_provided", {}, "No summary provided."))),
      tags,
    );
    pluginMarket.decorate(card, plugin);
    dom['market-list'].appendChild(card);
  }
  if (packages.length === 0) {
    dom['market-list'].appendChild(el('div', 'market-item market-empty', () => (CLATI18n.msg("web.no_matching_plugins", {}, "No matching plugins."))));
  }
  pluginMarket.presentCatalog([...dom['market-list'].children].slice(0,packages.length),packages);
  const source = state.marketFallback ? CLATI18n.msg("web.built_in_preview_pi_at_cn_unavailable", {}, "built-in preview · pi.at.cn unavailable") : CLATI18n.msg("web.public_catalog", {}, "public catalog");
  CLATI18n.bind(dom['market-status'], "textContent", () => CLATI18n.msg("web.dynamic_value_of_value_value", {value1:(packages.length),value2:(state.marketPackages.length),value3:(source)}, "{value1} of {value2} · {value3}"));
}

async function loadMarket() {
  if (state.marketLoaded) return;
  CLATI18n.bind(dom['market-status'], "textContent", () => CLATI18n.msg("web.loading_public_catalog", {}, "Loading public catalog…"));
  try {
    const response = await fetch(MARKET_CATALOG_URL, {
      method: 'GET',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      cache: 'no-cache',
      headers: { Accept: 'application/json' },
    });
    if (!response.ok) throw new Error('HTTP ' + response.status);
    const catalog = await readBoundedCatalog(response);
    state.marketPackages = normalizeMarketCatalog(catalog);
    state.marketFallback = false;
  } catch (error) {
    state.marketPackages = MARKET_FALLBACK;
    state.marketFallback = true;
    console.warn('[clat] public plugin catalog unavailable:', error.message);
  }
  state.marketLoaded = true;
  renderMarket();
}

async function readBoundedCatalog(response) {
  const cap = 1024 * 1024;
  const advertised = Number(response.headers.get('content-length') || 0);
  if (advertised > cap) throw new Error('catalog exceeds 1 MiB');
  if (!response.body) throw new Error('catalog response has no body');
  const reader = response.body.getReader();
  const chunks = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > cap) {
      reader.cancel();
      throw new Error('catalog exceeds 1 MiB');
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  try { return JSON.parse(new TextDecoder().decode(bytes)); }
  catch (_) { throw new Error('catalog is not valid JSON'); }
}

function normalizeMarketCatalog(catalog) {
  if (!catalog || catalog.schemaVersion !== 1 || !Array.isArray(catalog.packages)
      || catalog.packages.length > 256) {
    throw new Error('unsupported catalog schema');
  }
  return catalog.packages.map((plugin) => {
    if (!plugin || typeof plugin.id !== 'string' || !/^[a-z0-9][a-z0-9._-]{0,127}$/.test(plugin.id)
        || typeof plugin.name !== 'string' || plugin.name.length > 128
        || typeof plugin.summary !== 'string' || plugin.summary.length > 1024
        || !['wasm-component', 'mcp-stdio'].includes(plugin.runtime)
        || !['preview', 'available', 'withdrawn'].includes(plugin.status)) {
      throw new Error('catalog contains an invalid package record');
    }
    return {
      id: plugin.id,
      name: plugin.name,
      summary: plugin.summary,
      runtime: plugin.runtime,
      manifestVersion: plugin.manifestVersion === 2 ? 2 : 1,
      status: plugin.status,
      tags: Array.isArray(plugin.tags)
        ? plugin.tags.slice(0, 12).filter((tag) => typeof tag === 'string').map((tag) => tag.slice(0, 48))
        : [],
    };
  });
}

function openMarket() {
  if (!pageIsOpen(dom['market-dialog'])) presentPage(dom['market-dialog']);
  void loadMarket();
  void pluginMarket.refresh();
  if (workbenchShell?.surfaces.get('market-dialog')?.type !== 'page') {
    setTimeout(() => dom['market-search'].focus(), 0);
  }
}

dom['market-open'].addEventListener('click', openMarket);



function isMobile() { return window.innerWidth <= MOBILE_BREAKPOINT; }

function syncPanelAccessibility() {
  const sidebarVisible = !dom.app.dataset.page && !dom.app.dataset.tool && (isMobile() ? dom.app.dataset.mobileSidebar === 'open' : !viewListPreferences.read('conversation'));
  if(workbenchShell?.toolbar)syncViewList(activeViewContext(workbenchShell));
  dom.sidebar.inert = !sidebarVisible;
  dom.sidebar.setAttribute('aria-hidden', String(!sidebarVisible));

  const inspectorVisible = state.inspector === 'open' && !dom.app.dataset.tool && !dom.app.dataset.page;
  dom.inspector.inert = !inspectorVisible;
  dom.inspector.setAttribute('aria-hidden', String(!inspectorVisible));
  workbenchShell?.workProgress?.setVisible(Boolean(inspectorVisible && context.isActive()));
}

function closeMobileSidebar() {
  dom.app.dataset.mobileSidebar = 'closed';
  syncPanelAccessibility();
}

function toggleProjectList() {
  if(workbenchShell?.toolbar){toggleViewList(workbenchShell);return;}
  state.sidebar = state.sidebar === 'expanded' ? 'collapsed' : 'expanded';
  applyPresentation();
  savePresentationPreference();
}

dom['sessions-open'].addEventListener('click', () => {
  state.sidebar = 'expanded';viewListPreferences.write('conversation',false);refreshViewContext();
  applyPresentation();
  savePresentationPreference();
  dom['session-search'].focus();
});

dom['mobile-sidebar-open'].addEventListener('click', () => {
  dom.app.dataset.mobileSidebar = 'open';
  syncPanelAccessibility();
});
dom['mobile-sidebar-close'].addEventListener('click', closeMobileSidebar);
dom['sidebar-backdrop'].addEventListener('click', closeMobileSidebar);

function setInspector(next) {
  state.inspector = next;
  applyPresentation();
  savePresentationPreference();
}

dom['inspector-toggle'].addEventListener('click', () => {
  setInspector(state.inspector === 'open' ? 'closed' : 'open');
});
dom['inspector-close'].addEventListener('click', () => setInspector('closed'));

let currentSettingsCategory = 'appearance';
function selectSettingsCategory(category) {
  if (category === 'wechat' || category === 'feishu' || category === 'telegram' || category === 'atlink') {
    const channel = category;
    category = 'remote';
    dom['settings-dialog'].dispatchEvent(new CustomEvent('clat:remote-channel-link', { detail: channel }));
  }
  if(currentSettingsCategory !== category) { pageSettingsLeave(); concealModelKeys(); for(const input of dom['settings-dialog'].querySelectorAll('input[type=password]')) input.value = ''; }
  settingsLayout?.capture(currentSettingsCategory);
  currentSettingsCategory = category;refreshViewContext();
  for (const panel of document.querySelectorAll('[data-settings-panel]')) {
    panel.hidden = panel.dataset.settingsPanel !== category;
  }
  for (const button of document.querySelectorAll('[data-settings-category]')) {
    if (button.dataset.settingsCategory === category) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  }
  settingsLayout?.select(category);
  if (category === 'prompts' && pageIsOpen(dom['settings-dialog'])) dom['settings-dialog'].dispatchEvent(new Event('clat:prompts-enter'));
  if (category === 'acp') void acpSettingsRefresh?.();
  if (category === 'authorizations' && pageIsOpen(dom['settings-dialog'])) {
    dom['settings-dialog'].dispatchEvent(new Event('clat:authorizations-enter'));
  }
  if (category === 'utility') {
    void refreshGoalHandoffSettings();
    void refreshModelActivationSettings();
  }
  if (category === 'computer-use') dom['settings-dialog'].dispatchEvent(new Event('clat:computer-use-settings'));
  if (category === 'git') dom['settings-dialog'].dispatchEvent(new Event('clat:git-settings-enter'));
  if (category === 'projects') {
    renderWorkspaceDirectory(context.organization.rows());
    void refreshWorkspaces();
  }
  if (category === 'remote' && pageIsOpen(dom['settings-dialog'])) {
    dom['settings-dialog'].dispatchEvent(new Event('clat:remote-enter'));
  }
}

function openSettings(category = currentSettingsCategory) {
  selectSettingsCategory(typeof category === 'string' ? category : currentSettingsCategory);
  closeModelPicker();
  if (!pageIsOpen(dom['settings-dialog'])) presentPage(dom['settings-dialog']);
  void refreshDesktopReadingSettings();
  window.dispatchEvent(new Event('clat-desktop-settings-open'));
  refreshModelSettings();
}

let desktopReadingRequest = 0;
let desktopReadingSavePending = false;

function applyDesktopReadingSettings(settings) {
  if (typeof settings?.showMessageTime !== 'boolean') return;
  for (const nativeSetting of dom['reading-options'].querySelectorAll('[data-native-reading]')) {
    nativeSetting.hidden = false;
  }
  const nextProcessView = settings.processView ?? originalProcessView;
  const processChanged = nextProcessView !== state.processView;
  const timeChanged = state.showMessageTime !== settings.showMessageTime;
  if (!processChanged && !timeChanged) return;
  const anchor = viewportAnchor();
  preserveHistoryPosition(() => {
    state.processView = nextProcessView;
    state.showMessageTime = settings.showMessageTime;
    applyPresentation();
    if (processChanged) {
      conversationRounds.refresh();
      if (anchor) conversationRounds.reveal(anchor);
    }
  }, anchor);
}

async function refreshDesktopReadingSettings() {
  if (!window.__TAURI__ || desktopReadingSavePending || !context.isActive()) return;
  const request = ++desktopReadingRequest;
  try {
    const settings = await window.__TAURI__.core.invoke('desktop_shared_settings');
    if (request === desktopReadingRequest && context.isActive()) applyDesktopReadingSettings(settings);
  } catch (error) {
    if (request === desktopReadingRequest && context.isActive() && pageIsOpen(dom['settings-dialog'])) {
      CLATI18n.bind(dom['reading-settings-error'], 'textContent', () => CLATI18n.present(error));
    }
  }
}

async function saveDesktopReadingSetting(control, edit) {
  if (desktopReadingSavePending) {
    applyPresentation();
    return;
  }
  desktopReadingSavePending = true;
  ++desktopReadingRequest;
  const inputs = Array.from(dom['reading-options'].querySelectorAll('[name="processView"], [name="showMessageTime"]'));
  applyPresentation();
  for (const input of inputs) input.disabled = true;
  CLATI18n.bind(dom['reading-settings-error'], 'textContent', () => '');
  try {
    const settings = await window.__TAURI__.core.invoke('desktop_shared_settings', { edit });
    applyDesktopReadingSettings(settings);
  } catch (error) {
    CLATI18n.bind(dom['reading-settings-error'], 'textContent', () => CLATI18n.present(error));
  } finally {
    desktopReadingSavePending = false;
    for (const input of inputs) input.disabled = false;
    if (context.isActive() && pageIsOpen(dom['settings-dialog'])) control.focus();
  }
}

if (window.__TAURI__) {
  window.addEventListener('focus', refreshDesktopReadingSettings);
  window.addEventListener('clat:activated', refreshDesktopReadingSettings);
}

const modelField = (name) => document.getElementById('model-' + name);
installProfileKeyActions();
let modelSettingsRefresh = 0;
let utilitySettingsRefresh = 0;
let utilityFormGeneration = 0;
let utilitySaveInFlight = false;
let utilitySaveQueued = false;
let modelProfileGeneration = 0;
const modelSetup = createModelSetup();

document.getElementById('goal-handoff-settings').addEventListener('click', () => void editGoalHandoffSettings());
document.getElementById('model-activation-settings').addEventListener('click', () => void editModelActivationSettings());

function defaultPathForProtocol(protocol) {
  if (protocol === 'open_ai_responses') return '/responses';
  if (protocol === 'deepseek_messages') return '/v1/messages';
  return '/chat/completions';
}

modelField('profile-editor').addEventListener('input', () => { modelProfileGeneration++; });
modelField('profile-editor').addEventListener('change', () => { modelProfileGeneration++; });
modelField('profile-protocol').addEventListener('change', () => {
  const pathInput = modelField('profile-path');
  const current = pathInput.value.trim();
  if (!current || current === '/chat/completions' || current === '/responses' || current === '/v1/messages') {
    pathInput.value = defaultPathForProtocol(modelField('profile-protocol').value);
  }
});
modelField('profile-new').addEventListener('click', () => {
  modelProfileGeneration++;
  for (const field of ['name', 'model', 'endpoint', 'key']) modelField('profile-' + field).value = '';
  modelField('profile-protocol').value = 'open_ai_compatible';
  modelField('profile-family').value = '';
  modelField('profile-family').dataset.initialFamily = '';
  modelField('profile-path').value = '/chat/completions';
  modelField('profile-clear-key').checked = false;
  resetProfileKeyField();
  syncProfileKeyActions(false);
  CLATI18n.bind(modelField('profile-key-state'), "textContent", () => '');
  CLATI18n.bind(modelField('settings-saved'), "textContent", () => '');
  CLATI18n.bind(modelField('settings-error'), "textContent", () => '');
  setProfileEditorOpen(true);
  modelField('profile-name').focus();
});

async function refreshModelSettings() {
  const generation = ++modelSettingsRefresh;
  const utilityFormGenerationAtIssue = utilityFormGeneration;
  try {
    const view = await rpc('model.settings.get', {});
    if (generation !== modelSettingsRefresh) return;
    CLATI18n.bind(modelField('current'), "textContent", () => CLATI18n.msg("web.line_value_key_value",{value1:((view.current.model || CLATI18n.msg("web.no_model_selected", {}, "No model selected"))),value2:((view.current.credential_set ? CLATI18n.msg('pages.configured') : CLATI18n.msg("web.not_set", {}, "not set")))},"{value1} · key {value2}"));
    renderModelPicker(view);
    renderSettingsPresets(view);
    const savedProfiles = view.profiles || [];
    modelField('profiles').replaceChildren();
    for (const name of savedProfiles) renderModelProfile(name, name === view.active_profile, view.profile_image_input?.[name]);
    document.getElementById('model-saved-profiles').hidden = savedProfiles.length === 0;
    // 表单代次围栏（与 profile 编辑器同款）：正在实时保存或用户刚修改过的表单
    // 不被迟到的后台读取重绘——策态（#suggest 门）仍随最新数据更新。
    if (utilityFormGenerationAtIssue === utilityFormGeneration && !utilitySaveInFlight && !utilitySaveQueued) {
      state.utilitySettings = view.utility || null;
      renderUtilitySettings(state.utilitySettings);
    }
    if (pageIsOpen(dom['settings-dialog']) && currentSettingsCategory === 'utility') {
      void refreshGoalHandoffSettings();
      void refreshModelActivationSettings();
    }
    syncSuggestionControl();
  } catch (error) {
    if (pageIsOpen(dom['settings-dialog'])) CLATI18n.bind(modelField('settings-error'), "textContent", () => error.message);
    if (modelPickerOpen()) CLATI18n.bind(dom['model-picker-error'], "textContent", () => error.message);
  }
}

function modelPickerOpen() {
  return !dom['model-picker'].classList.contains('hidden');
}

let modelPickerPopover = null, modelPickerLoading = Promise.resolve();
function installModelPickerPopup() {
  modelPickerPopover = attachComposerPopup(dom['model-picker-trigger'], dom['model-picker-trigger'], dom['model-picker'],
    () => { modelPickerLoading = loadModelPicker(); }, 'center', { onClose: () => {
      dom['model-picker-key'].value = '';
      CLATI18n.bind(dom['model-picker-error'], 'textContent', () => '');
    } });
}
function closeModelPicker({ focus = false } = {}) { modelPickerPopover?.close({ focus }); }
async function loadModelPicker() {
  CLATI18n.bind(dom['model-picker-error'], 'textContent', () => '');
  dom['model-picker-list'].replaceChildren(el('p', 'model-picker-current', () => CLATI18n.msg('web.loading_model_routes')));
  await refreshModelSettings();
}
async function openModelPicker({ keyboard = false } = {}) {
  const focusOrigin = document.activeElement;
  if (!modelPickerPopover?.open({ pin: true })) return;
  await modelPickerLoading;
  if (keyboard && modelPickerOpen() && document.activeElement === focusOrigin) {
    const choices = dom['model-picker-list'];
    (choices.querySelector('[aria-checked="true"]:not(:disabled)') || choices.querySelector('button:not(:disabled)'))?.focus({ preventScroll: true });
  }
}

function renderModelPicker(view) {
  renderThinkingSlider(view.current);
  CLATI18n.bind(dom['model-picker-current'], "textContent", () => CLATI18n.msg("web.dynamic_current_value", {value1:([view.current.vendor, view.current.model].filter(Boolean).join(' · ') || CLATI18n.msg("web.not_configured", {}, "not configured"))}, "Current · {value1}"));
  dom['model-picker-list'].replaceChildren();
  const presets = (view.presets || []).map((preset) => ({
    // 选择器不显示套餐限定后缀（负责人令 2026-11-28）：设置页名单保留全名。
    label: preset.name.replace(/\s+\(Hy Common\)$/, ''),
    detail: CLATI18n.msg("web.dynamic_value_built_in_preset", {value1:(preset.vendor)}, "{value1} · built-in preset"),
    active: !view.active_profile && view.current.preset === preset.id,
    method: 'model.preset.select',
    params: { id: preset.id },
    preset: true,
    imageInput: preset.image_input,
  }));
  appendModelChoiceGroup(CLATI18n.msg("web.built_in_presets", {}, "Built-in presets"), presets);
  const profiles = (view.profiles || []).map((name) => ({
    label: name,
    detail: CLATI18n.msg("web.saved_profile", {}, "Saved profile"),
    active: view.active_profile === name,
    method: 'model.profile.activate',
    params: { name },
    preset: false,
    imageInput: view.profile_image_input?.[name],
  }));
  appendModelChoiceGroup(CLATI18n.msg("web.saved_profiles", {}, "Saved profiles"), profiles);
}

function appendModelChoiceGroup(label, choices) {
  if (choices.length === 0) return;
  dom['model-picker-list'].appendChild(el('p', 'model-picker-group', () => (label)));
  for (const choice of choices) {
    const button = el('button', 'model-choice');
    button.type = 'button';
    button.setAttribute('role', 'radio');
    button.setAttribute('aria-checked', String(choice.active));
    CLATI18n.attribute(button,'aria-label',()=>CLATI18n.msg("web.dynamic_use_value", {value1:(choice.label)}, "Use {value1}") + (choice.imageInput ? ' · ' + CLATI18n.msg('web.accepts_images') : ''));
    const copy = el('span');
    const title = el('strong', '', modelCapabilityName(choice.label, choice.imageInput));
    copy.append(title, el('small', '', () => (choice.detail)));
    button.append(copy, el('span', 'model-choice-mark', () => (choice.active ? '●' : '')));
    button.addEventListener('click', () => selectModelChoice(choice));
    dom['model-picker-list'].appendChild(button);
  }
}

async function selectModelChoice(choice) {
  if (state.modelSelectionPending) return;
  state.modelSelectionPending = true;
  CLATI18n.bind(dom['model-picker-error'], "textContent", () => '');
  syncInteractionControls();
  const params = { ...choice.params };
  if (choice.preset && dom['model-picker-key'].value) params.api_key = dom['model-picker-key'].value;
  dom['model-picker-key'].value = '';
  try {
    await rpc(choice.method, params);
    closeModelPicker();
    await refreshModelSettings();
    await refreshWorkbench();
  } catch (error) {
    CLATI18n.bind(dom['model-picker-error'], "textContent", () => error.message);
  } finally {
    state.modelSelectionPending = false;
    syncInteractionControls();
  }
}

function renderUtilitySettings(settings) {
  if (!settings) return;
  syncUtilityAvailability();
  if (!builtinReady('builtin.utility_model') || settings.automatic_followups === false) clearRoundFollowups();
  dom['utility-naming-enabled'].checked = settings.naming_enabled !== false;
  dom['utility-summary-enabled'].checked = settings.summary_enabled !== false;
  dom['utility-suggestions-enabled'].checked = settings.suggestions_enabled === true;
  document.getElementById('utility-followups-enabled').checked = settings.automatic_followups !== false;
  if (dom['utility-steer-reception-enabled']) {
    dom['utility-steer-reception-enabled'].checked = settings.steer_reception_enabled !== false;
  }
}

function setProfileEditorOpen(open, editing = false) {
  const editor = modelField('profile-editor');
  if (!editor) return;
  editor.hidden = !open;
  modelField('profile-new').hidden = open;
  const heading = document.getElementById('model-profile-heading');
  if (heading) CLATI18n.bind(heading, 'textContent', () => CLATI18n.msg(editing ? 'web.edit_short' : 'web.new_profile', {}, editing ? 'Edit' : 'New profile'));
  if (open) editor.closest('.settings-group-block')?.scrollIntoView({ block: 'nearest' });
}

function renderModelProfile(name, active, imageInput) {
  const row = el('div', 'model-profile-row' + (active ? ' is-current' : ''));
  row.appendChild(el('strong', '', () => modelCapabilityName(name, imageInput) + (active ? CLATI18n.t('web.active_suffix') : '')));
  for (const action of ['Edit','Delete']) {
    const label=CLATI18n.msg(action==='Edit'?'web.edit_short':'web.delete_short',{},action);
    const button = el('button', 'ghost', () => (label));
    button.type = 'button';
    CLATI18n.attribute(button,'aria-label',()=>CLATI18n.msg("web.line_value_profile_value",{value1:(label),value2:(name)},"{value1} profile {value2}"));
    button.addEventListener('click', () => modelAction(button, async () => {
      if (action === 'Edit') return loadModelProfile(name);
      if (action === 'Delete' && !await CLATDialog.confirm(CLATI18n.msg("web.line_delete_profile_value_an_active_profile_falls_back_to_the_next_saved_profile_or_an_unconfigured_model",{value1:(name)},"Delete profile “{value1}”? An active profile falls back to the next saved profile, or an unconfigured model."))) return;
      await rpc('model.profile.delete', { name });
    }));
    row.appendChild(button);
  }
  modelField('profiles').appendChild(row);
}

async function loadModelProfile(name) {
  const generation = ++modelProfileGeneration;
  const view = await rpc('model.profile.get', { name });
  if (generation !== modelProfileGeneration || !pageIsOpen(dom['settings-dialog'])) return;
  if (!view) throw CLATI18n.error(CLATI18n.msg("web.profile_no_longer_exists", {}, "Profile no longer exists"));
  modelField('profile-name').value = name;
  for (const [field, key] of [['protocol', 'protocol'], ['model', 'model'], ['endpoint', 'endpoint'], ['path', 'request_path']]) {
    modelField('profile-' + field).value = view[key];
  }
  const familyValue = view.model_family || '';
  modelField('profile-family').value = familyValue;
  modelField('profile-family').dataset.initialFamily = familyValue;
  modelField('profile-key').value = '';
  modelField('profile-clear-key').checked = false;
  resetProfileKeyField();
  syncProfileKeyActions(Boolean(view.credential_set));
  CLATI18n.bind(modelField('profile-key-state'), "textContent", () => CLATI18n.msg("web.line_key_valuevalue",{value1:((view.credential_set ? CLATI18n.msg("web.key_set",{},"is set") : CLATI18n.msg("web.is_not_set", {}, "is not set"))),value2:((view.advanced_settings_present ? CLATI18n.msg("web.advanced_settings_are_retained_only_on_an_unchanged_route", {}, " · Advanced settings are retained only on an unchanged route.") : ''))},"Key {value1}{value2}"));
  setProfileEditorOpen(true, true);
}

async function modelAction(button, action) {
  button.disabled = true;button.dataset.saving='true';
  CLATI18n.bind(modelField('settings-error'), "textContent", () => '');
  CLATI18n.bind(modelField('settings-saved'), "textContent", () => '');
  try {
    await action();
    await refreshModelSettings();
    await refreshWorkbench();
  } catch (error) { CLATI18n.bind(modelField('settings-error'), "textContent", () => error.message); }
  finally { button.disabled = false;delete button.dataset.saving; }
}

modelField('profile-save').addEventListener('click', (event) => modelAction(event.currentTarget, async () => {
  const params = {};
  for (const [field, key] of [['name', 'name'], ['protocol', 'protocol'], ['model', 'model'], ['endpoint', 'endpoint'], ['path', 'request_path']]) {
    params[key] = modelField('profile-' + field).value.trim();
  }
  const familySelect = modelField('profile-family');
  if (familySelect) {
    const nextFamily = familySelect.value.trim();
    const initialFamily = familySelect.dataset.initialFamily || '';
    if (nextFamily !== initialFamily) {
      params.model_family = nextFamily ? { set: nextFamily } : 'clear';
    }
  }
  if (modelField('profile-clear-key').checked) params.api_key = '';
  else if (modelField('profile-key').value) params.api_key = modelField('profile-key').value;
  modelField('profile-key').value = '';
  const section=modelField('profile-editor').closest('[data-settings-panel]'), token=settingsSaveToken(section);
  await rpc('model.profile.save', params);
  acknowledgeSettingsSave(section,token);
  CLATI18n.bind(modelField('settings-saved'), "textContent", () => CLATI18n.msg("web.profile_saved_choose_use_to_activate_it", {}, "Profile saved. Choose Use to activate it."));
}));

modelField('profile-cancel').addEventListener('click', () => {
  modelProfileGeneration++;
  concealModelKeys();
  setProfileEditorOpen(false);
  CLATI18n.bind(modelField('settings-saved'), "textContent", () => '');
  CLATI18n.bind(modelField('settings-error'), "textContent", () => '');
  modelField('profile-new').focus();
});

dom['settings-dialog'].addEventListener('clat:page-leave', () => {
  modelProfileGeneration++;
  concealModelKeys();
  setProfileEditorOpen(false);
});

function readUtilitySettingsForm() {
  return {
    naming_enabled: dom['utility-naming-enabled'].checked,
    summary_enabled: dom['utility-summary-enabled'].checked,
    suggestions_enabled: dom['utility-suggestions-enabled'].checked,
    automatic_followups: document.getElementById('utility-followups-enabled').checked,
    steer_reception_enabled: dom['utility-steer-reception-enabled'] ? dom['utility-steer-reception-enabled'].checked : true,
    profile: state.utilitySettings?.profile || null,
  };
}

async function saveUtilitySettings() {
  if (utilitySaveInFlight) {
    utilitySaveQueued = true;
    return;
  }
  utilitySaveInFlight = true;
  try {
    do {
      utilitySaveQueued = false;
      const settings = readUtilitySettingsForm();
      const formGenerationAtSend = utilityFormGeneration;
      CLATI18n.bind(dom['utility-settings-error'], "textContent", () => '');
      CLATI18n.bind(dom['utility-settings-saved'], "textContent", () => '');
      try {
        await rpc('model.utility.set', settings);
        // 作废保存前的在途策略/模型设置读取：晚到的旧响应不得覆盖刚保存的策略。
        modelSettingsRefresh++;
        utilitySettingsRefresh++;
        state.utilitySettings = settings;
        if (formGenerationAtSend === utilityFormGeneration) {
          CLATI18n.bind(dom['utility-settings-saved'], "textContent", () => CLATI18n.msg("web.utility_policy_saved_for_every_connected_frontend", {}, "Utility policy saved for every connected frontend."));
        }
        syncSuggestionControl();
        await refreshWorkbench();
      } catch (error) {
        if (formGenerationAtSend === utilityFormGeneration && !utilitySaveQueued) {
          if (state.utilitySettings) renderUtilitySettings(state.utilitySettings);
          CLATI18n.bind(dom['utility-settings-saved'], "textContent", () => '');
          CLATI18n.bind(dom['utility-settings-error'], "textContent", () => error.message);
          break;
        }
      }
    } while (utilitySaveQueued);
  } finally {
    utilitySaveInFlight = false;
  }
}

// 智能辅助开关改动后立即自动保存（单飞串行，连点不丢最新状态）。
for (const field of ['utility-naming-enabled', 'utility-summary-enabled', 'utility-suggestions-enabled', 'utility-followups-enabled', 'utility-steer-reception-enabled']) {
  if (!dom[field]) continue;
  dom[field].addEventListener('change', () => {
    utilityFormGeneration++;
    void saveUtilitySettings();
  });
}

async function refreshWorkspaces() {
  try { await context.refreshDirectory(); }
  catch(failure){if(context.isActive())CLATI18n.bind(document.getElementById('workspace-error'),'textContent',()=>failure.message);}
}
function renderWorkspaceDirectory(projects){
  const list=document.getElementById('workspace-list'),error=document.getElementById('workspace-error');list.replaceChildren();
  for(const workspace of projects){
    const row=el('article','project-setting-row'),copy=el('div'),name=el('strong','project-title-line');
    name.append(el('span','',()=>workspace.title));copy.append(name,el('small','',workspace.root));
    if(workspace.root===state.workbench?.project?.root){
      name.append(el('span','project-current-label',()=>pageText('current_project')));
    }
    if(workspace.run_active)copy.append(el('small','',()=>pageText('running')));
    const open=pageAction('switch_project',()=>void context.openProject(workspace).catch(failure=>{error.textContent=failure.message;}));
    const link=el('a','workspace-link',()=>pageText('new_window'));link.href='/?workspace='+encodeURIComponent(workspace.route_id||'default');link.hidden=!workspace.route_id;link.target='_blank';link.rel='noopener';
    const more=context.organization.menuButton(workspace);context.organization.bind(row,workspace,more);
    row.dataset.projectId = workspace.project_id || '';
    row.dataset.pinned = workspace.pinned ? 'true' : 'false';
    row.append(svgIcon('folder'),copy,more,open);if(!window.__TAURI__)row.append(link);list.append(row);
  }
  if (!list.dataset.reorder) {
    list.dataset.reorder = '1';
    context.organization.bindReorder(list, {
      handle: '.project-setting-row',
      item: '.project-setting-row',
      ignore: 'button, a',
      pinned: (el) => el.dataset.pinned === 'true',
      commit: (id, before) => context.organization.reorder(id, before),
      onError: (failure) => { error.textContent = failure.message; },
    });
  }
}

document.getElementById('workspace-open').addEventListener('click', async () => {
  const button = document.getElementById('workspace-open');
  const error = document.getElementById('workspace-error');
  button.dataset.saving='true';
  const root = document.getElementById('workspace-root').value.trim();
  const trust = document.getElementById('workspace-trust').checked;
  const navigationAtIssue = context.navigationToken();
  const section=button.closest('[data-settings-panel]'), token=settingsSaveToken(section);
  button.disabled = true;
  CLATI18n.bind(error, "textContent", () => '');
  try {
    const result = await rpc('workspace.open', { root, trust });
    acknowledgeSettingsSave(section,token);
    await refreshWorkspaces();
    // Explicit alternate-window entry remains available beside same-window navigation.
    const link = el('a', 'workspace-link', () => (CLATI18n.msg("web.open_project_in_a_new_tab", {}, "Open project in a new tab")));
    link.href = '/?workspace=' + encodeURIComponent(result.id);
    link.target = '_blank';
    link.rel = 'noopener';
    if(!window.__TAURI__)error.replaceChildren(link);
    document.getElementById('workspace-trust').checked = false;
    await context.openProject({ route_id: result.id, root }, { expectedNavigation: navigationAtIssue });
  } catch (failure) { CLATI18n.bind(error, "textContent", () => failure.message); }
  finally { button.disabled = false;delete button.dataset.saving; }
});

dom['settings-open'].addEventListener('click', () => openSettings());
document.getElementById('inspector-models').addEventListener('click', () => openSettings('models'));
document.getElementById('inspector-refresh').addEventListener('click', async (event) => {
  event.currentTarget.disabled = true;
  try { await refreshWorkbench(); }
  finally { document.getElementById('inspector-refresh').disabled = false; }
});
document.getElementById('inspector-context').addEventListener('click', async (event) => {
  const button = event.currentTarget;
  const session = state.sessionId;
  const selection = state.selectionGeneration;
  const navigation = context.navigationToken();
  const isCurrent = () => context.isActive() && navigation === context.navigationToken()
    && !dom.inspector.inert && !state.switching
    && session === state.sessionId && selection === state.selectionGeneration;
  button.disabled = true;
  const feedback = document.getElementById('inspector-feedback');
  CLATI18n.bind(feedback, "textContent", () => CLATI18n.msg("web.reading_context", {}, "Reading context…"));
  try {
    const value = await rpc('command.run', { command: '/context' });
    if (!isCurrent()) return;
    if (value.kind !== 'context' || !value.context) throw CLATI18n.error(CLATI18n.msg('web.context_is_unavailable'));
    showContextUsageReader(value.context, button, isCurrent);
    CLATI18n.bind(feedback, 'textContent', () => '');
  } catch (error) { if (isCurrent()) CLATI18n.bind(feedback, "textContent", () => error.message); }
  finally {
    if (!isCurrent()) CLATI18n.bind(feedback, "textContent", () => '');
    button.disabled = false;
  }
});
document.getElementById('model-thinking').addEventListener('change', async (event) => {
  const slider = event.currentTarget;
  const value = JSON.parse(slider.dataset.levels||'[]')[Number(slider.value)];
  if (!value || slider.disabled || state.modelSelectionPending || state.switching || state.compactionActive) return;
  state.modelSelectionPending = true;
  slider.dataset.saving = '';
  slider.disabled = true;
  try {
    await rpc('model.overrides.set', { field: 'thinking_level', state: 'set', value });
    await refreshWorkbench();
  } catch (error) { CLATI18n.bind(dom['model-picker-error'], "textContent", () => error.message); }
  finally {
    await refreshModelSettings();
    state.modelSelectionPending = false;
    syncInteractionControls();
    delete slider.dataset.saving;
  }
});
dom['model-picker-trigger'].addEventListener('click', () => modelPickerPopover?.toggle());
dom['model-picker-manage'].addEventListener('click', () => openSettings('models'));
for (const button of document.querySelectorAll('[data-settings-category]')) {
  button.addEventListener('click', () => selectSettingsCategory(button.dataset.settingsCategory));
}

dom['theme-options'].addEventListener('change', () => {
  const radio = document.querySelector('input[name="theme"]:checked');
  state.theme = radio ? radio.value : 'system';
  applyPresentation();
  savePresentationPreference();
});

dom['reading-options'].addEventListener('change', (event) => {
  const { name, value, checked } = event.target;
  if (window.__TAURI__ && (name === 'processView' || name === 'showMessageTime')) {
    void saveDesktopReadingSetting(event.target, { key: name, value: name === 'processView' ? value : checked });
    return;
  }
  if (!['messageLayout', 'processView'].includes(name)) return;
  state[name] = value;
  if (name === 'processView') conversationRounds.preference();
  applyPresentation();
  savePresentationPreference();
});

for (const button of document.querySelectorAll('[data-prompt]')) {
  button.addEventListener('click', () => {
    dom.prompt.value = button.dataset.prompt || '';
    state.composerGeneration += 1;
    saveComposerText();
    resizePrompt();
    dom.prompt.focus();
  });
}

document.addEventListener('keydown', (event) => {
  if (event.defaultPrevented || dom.app.dataset.page || dom.app.dataset.tool) return;
  const target = event.target;
  const typing = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement;
  if (event.key === '/' && !typing && !pageIsOpen(dom['settings-dialog']) && !pageIsOpen(dom['market-dialog'])) {
    event.preventDefault();
    if (isMobile()) dom.app.dataset.mobileSidebar = 'open';
    else if (viewListPreferences.read('conversation')) {
      state.sidebar = 'expanded';viewListPreferences.write('conversation',false);refreshViewContext();
      applyPresentation();
    }
    setTimeout(() => dom['session-search'].focus(), 0);
  }
  if (event.key === 'Escape' && modelPickerOpen()) {
    event.preventDefault();
    closeModelPicker({ focus: true });
  } else if (event.key === 'Escape' && pageIsOpen(dom['market-dialog'])) {
    leavePage(dom['market-dialog']);
  } else if (event.key === 'Escape' && !pageIsOpen(dom['settings-dialog'])) {
    closeMobileSidebar();
    if (isMobile() && state.inspector === 'open') setInspector('closed');
  }
});

window.addEventListener('resize', () => {
  renderMapWindow();
  if (!isMobile()) closeMobileSidebar();
  refreshViewContext();syncPanelAccessibility();
});

/* —— Composer ————————————————————————————————————————————— */

const MAX_DRAFT_IMAGES = 8;
const MAX_DRAFT_IMAGE_BYTES = 12 * 1024 * 1024;
const MAX_DRAFT_BATCH_BYTES = 32 * 1024 * 1024;
const MAX_DRAFT_PIXELS = 16 * 1024 * 1024;

function newOpaqueClientId(prefix) {
  if (globalThis.crypto && typeof globalThis.crypto.randomUUID === 'function') {
    return `${prefix}-${globalThis.crypto.randomUUID()}`;
  }
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 14)}`;
}

function formatBytes(bytes) {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.ceil(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(bytes >= 10 * 1024 * 1024 ? 0 : 1)} MB`;
}

function uploadDisplayName(file, index) {
  const extension = file.type === 'image/jpeg' ? 'jpg' : file.type === 'image/webp' ? 'webp' : 'png';
  const original = String(file.name || '').replace(/[^\x20-\x7e]/g, '_').replace(/[\\/\r\n]/g, '_');
  const stem = original.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9._ -]/g, '_').slice(0, 170) || `image-${index + 1}`;
  return `${stem}.${extension}`;
}

async function imageDimensions(file) {
  if (typeof createImageBitmap === 'function') {
    const bitmap = await createImageBitmap(file);
    try { return { width: bitmap.width, height: bitmap.height }; }
    finally { bitmap.close(); }
  }
  const url = URL.createObjectURL(file);
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    return { width: image.naturalWidth, height: image.naturalHeight };
  } finally {
    URL.revokeObjectURL(url);
  }
}

function totalDraftBytes() {
  return state.draft.images.reduce((total, image) => total + image.bytes, 0);
}

function createDraftPreviewButton(image) {
  const trigger = el('button', 'attachment-preview-trigger');
  trigger.type = 'button';
  const label = () => CLATI18n.msg('web.preview_image_named', { name: image.name }, 'Preview image: {name}');
  CLATI18n.attribute(trigger, 'aria-label', label);
  CLATI18n.bind(trigger, 'title', label);
  const thumb = el('img', 'attachment-thumb');
  thumb.src = image.url;
  thumb.alt = '';
  // 直接绑定内存中的 File，预览弹层内复制按钮可直接复用。
  transcriptImageBlobs.set(thumb, image.file);
  trigger.appendChild(thumb);
  trigger.addEventListener('click', event => {
    if (!image.url) return;
    event.preventDefault();
    event.stopPropagation();
    void openImageLightbox(thumb, {
      rail: dom['attachment-rail'],
      navSelector: '.attachment-thumb',
    });
  });
  return trigger;
}

function renderDraft() {
  renderSessionShareDraft();
  syncInputSubmitButtons();
  const images = state.draft.images;
  dom['attachment-rail'].replaceChildren();
  if (images.length === 0) {
    hide(dom['attachment-rail']);
    CLATI18n.bind(dom['attachment-summary'], "textContent", () => state.draft.notice);
    return;
  }
  show(dom['attachment-rail']);
  for (const [index, image] of images.entries()) {
    const chip = el('article', `attachment-chip is-${image.status}`);
    chip.dataset.imageId = image.id;
    const previewTrigger = createDraftPreviewButton(image);
    const indexMark = el('span', 'attachment-index', () => (String(index + 1).padStart(2, '0')));
    const controls = el('div', 'attachment-controls');
    const moveEarlier = el('button', 'attachment-order', () => ('↑'));
    moveEarlier.type = 'button';
    CLATI18n.bind(moveEarlier, "title", () => CLATI18n.msg("web.move_image_earlier", {}, "Move image earlier"));
    moveEarlier.disabled = state.compactionActive || index === 0 || state.draft.sending || state.draft.queuedClientMessageId !== null;
    moveEarlier.addEventListener('click', () => moveDraftImage(index, index - 1));
    const moveLater = el('button', 'attachment-order', () => ('↓'));
    moveLater.type = 'button';
    CLATI18n.bind(moveLater, "title", () => CLATI18n.msg("web.move_image_later", {}, "Move image later"));
    moveLater.disabled = state.compactionActive || index === images.length - 1 || state.draft.sending || state.draft.queuedClientMessageId !== null;
    moveLater.addEventListener('click', () => moveDraftImage(index, index + 1));
    if (image.status === 'failed') {
      const retry = el('button', 'attachment-retry', () => ('↻'));
      retry.type = 'button';
      CLATI18n.bind(retry, "title", () => CLATI18n.msg("web.dynamic_retry_staging_value", {value1:(image.name)}, "Retry staging {value1}"));
      retry.disabled = state.compactionActive;
      retry.addEventListener('click', () => retryDraftImage(image));
      controls.appendChild(retry);
      const failure = () => CLATI18n.msg("web.dynamic_not_staged_value", {value1:(image.error || CLATI18n.msg("web.retry_required", {}, "retry required"))}, "not staged · {value1}");
      chip.append(el('small', 'attachment-state', failure));
      CLATI18n.bind(chip, 'title', failure);
    }
    const remove = el('button', 'attachment-remove', () => ('×'));
    remove.type = 'button';
    CLATI18n.bind(remove, "title", () => CLATI18n.msg("web.dynamic_remove_value", {value1:(image.name)}, "Remove {value1}"));
    remove.disabled = state.compactionActive || state.draft.sending || state.draft.queuedClientMessageId !== null;
    remove.addEventListener('click', () => removeDraftImage(image.id));
    controls.append(moveEarlier, moveLater, remove);
    chip.append(previewTrigger, indexMark, controls);
    dom['attachment-rail'].appendChild(chip);
  }
  const staged = images.filter((image) => image.status === 'uploaded').length;
  const failed = images.filter((image) => image.status === 'failed').length;
  let summary = failed
    ? CLATI18n.msg("web.images_attention",{count:failed},"{count} images need attention")
    : state.draft.queuedClientMessageId !== null
      ? CLATI18n.msg("web.images_queued",{count:images.length},"{count} images queued with the active run · draft held until claimed")
    : staged === images.length
      ? CLATI18n.msg("web.images_ready",{count:staged,size:formatBytes(totalDraftBytes())},"{count} images ready · {size}")
      : CLATI18n.msg("web.dynamic_value_value_images_staged", {value1:(staged),value2:(images.length)}, "{value1}/{value2} images staged");
  const notice=state.draft.notice;
  CLATI18n.bind(dom['attachment-summary'], "textContent", () => String(summary)+(notice ? ' · '+String(notice):''));
}

function clearDraft(retain = false) {
  state.draft.epoch += 1;
  for (const image of state.draft.images) {
    closeLightboxIfShowing(image.url);
    URL.revokeObjectURL(image.url);
  }
  state.draft.clientDraftId = newOpaqueClientId('draft');
  state.draft.clientMessageId = newOpaqueClientId('message');
  state.draft.scope = null;
  state.draft.images = [];
  state.draft.sending = false;
  state.draft.queuedClientMessageId = null;
  state.draft.notice = '';
  dom['attachment-input'].value = '';
  if (!retain) saveComposerImages();
  renderDraft();
}

function removeDraftImage(id) {
  if (state.draft.queuedClientMessageId !== null) return;
  const index = state.draft.images.findIndex((image) => image.id === id);
  if (index < 0) return;
  const [image] = state.draft.images.splice(index, 1);
  closeLightboxIfShowing(image.url);
  URL.revokeObjectURL(image.url);
  if (state.draft.images.length === 0) state.draft.scope = null;
  saveComposerImages();
  renderDraft();
}

function moveDraftImage(from, to) {
  if (to < 0 || to >= state.draft.images.length || state.draft.sending || state.draft.queuedClientMessageId !== null) return;
  const [image] = state.draft.images.splice(from, 1);
  state.draft.images.splice(to, 0, image);
  saveComposerImages();
  renderDraft();
}

async function ensureDraftScope() {
  requireBuiltin("builtin.draft_images");
  if (state.draft.scope) return state.draft.scope;
  const epoch = state.draft.epoch;
  const clientDraftId = state.draft.clientDraftId;
  const scope = await rpc('draft.open', { clientDraftId });
  if (epoch !== state.draft.epoch || clientDraftId !== state.draft.clientDraftId) {
    throw CLATI18n.error(CLATI18n.msg('web.draft_owner_changed'));
  }
  if (!scope || typeof scope.draftScopeId !== 'string') throw CLATI18n.error(CLATI18n.msg('web.invalid_draft_scope'));
  state.draft.scope = scope;
  return scope;
}

async function uploadDraftImage(image, epoch) {
  image.status = 'uploading';
  image.error = '';
  renderDraft();
  try {
    const scope = await ensureDraftScope();
    if (epoch !== state.draft.epoch || !state.draft.images.includes(image)) return;
    const response = await fetch(`${workspacePrefix}/api/drafts/${encodeURIComponent(scope.draftScopeId)}/images`, {
      method: 'POST',
      headers: {
        ...authHeaders(),
        'Content-Type': image.type,
        'X-CLAT-Display-Name': image.uploadName,
      },
      body: image.file,
    });
    const body = await response.json().catch(() => null);
    if (!response.ok || !body || !body.ok || !body.value || typeof body.value.uploadId !== 'string') {
      const message = body && body.error && body.error.message ? body.error.message : CLATI18n.msg("web.dynamic_upload_rejected_http_value", {value1:(response.status)}, "upload rejected (HTTP {value1})");
      throw CLATI18n.error(CLATI18n.present(body?.error?.presentation,message));
    }
    if (epoch !== state.draft.epoch || !state.draft.images.includes(image)) return;
    image.uploadId = body.value.uploadId;
    image.status = 'uploaded';
  } catch (error) {
    if (epoch !== state.draft.epoch || !state.draft.images.includes(image)) return;
    image.status = 'failed';
    image.error = CLATI18n.view(() => error.message || CLATI18n.t("web.upload_failed"));
  }
  renderDraft();
}

async function addDraftFiles(files) {
  if (state.workbench?.model?.image_input === false) { updateRunState(CLATI18n.msg('web.model_images_unsupported')); return; }
  if (!builtinReady("builtin.draft_images")) { updateRunState(CLATI18n.view(()=>builtinUnavailableReason("builtin.draft_images"))); return; }
  if(state.desktopUpdateLocked || state.composerDraftLoading)return;
  if (state.draft.sending) { updateRunState(inputText('draft_busy')); return; }
  if (state.compactionActive || state.switching) {
    updateRunState(CLATI18n.msg("web.wait_for_history_compaction_to_finish", {}, "wait for history compaction to finish"));
    return;
  }
  if (state.draft.queuedClientMessageId !== null) {
    updateRunState(CLATI18n.msg("web.waiting_for_queued_steering_to_be_claimed_or_the_run_to_end", {}, "waiting for queued steering to be claimed or the run to end"));
    return;
  }
  const list = Array.from(files || []);
  if (list.length === 0) return;
  const issues = [];
  const available = MAX_DRAFT_IMAGES - state.draft.images.length;
  const accepted = [];
  let nextBytes = totalDraftBytes();
  for (const file of list) {
    if (accepted.length >= available) { issues.push(CLATI18n.msg("web.dynamic_at_most_value_images_per_message", {value1:(MAX_DRAFT_IMAGES)}, "at most {value1} images per message")); break; }
    if (!(file instanceof File) || !['image/png', 'image/jpeg', 'image/webp'].includes(file.type)) {
      issues.push(CLATI18n.msg("web.dynamic_value_is_not_a_png_or_jpeg", {value1:(file && file.name ? file.name : 'file')}, "{value1} is not a PNG, JPEG, or WebP"));
      continue;
    }
    if (file.size === 0 || file.size > MAX_DRAFT_IMAGE_BYTES) {
      issues.push(CLATI18n.msg("web.dynamic_value_must_be_1_value", {value1:(file.name),value2:(formatBytes(MAX_DRAFT_IMAGE_BYTES))}, "{value1} must be 1..{value2}"));
      continue;
    }
    if (nextBytes + file.size > MAX_DRAFT_BATCH_BYTES) {
      issues.push(CLATI18n.msg("web.dynamic_all_images_together_may_use_at_most_value", {value1:(formatBytes(MAX_DRAFT_BATCH_BYTES))}, "all images together may use at most {value1}"));
      continue;
    }
    nextBytes += file.size;
    accepted.push(file);
  }
  state.draft.notice = CLATI18n.view(()=>issues.join(' · '));
  const offset = state.draft.images.length;
  state.draft.images.push(...accepted.map((file, index) => composerImage(file, offset + index)));
  if (accepted.length) saveComposerImages();
  renderDraft();
  await stageReadyComposerImages();
}

function composerImage(file, index, id = newOpaqueClientId('image')) {
  return {id, file, name: file.name || `image-${index + 1}`, uploadName: uploadDisplayName(file, index),
    type: file.type, bytes: file.size, width: 0, height: 0, url: URL.createObjectURL(file),
    status: 'ready', uploadId: null, error: ''};
}

function restoreComposerImages(images) {
  if (state.draft.images.length) return;
  state.draft.images = images.map(({file, id}, index) => composerImage(file, index, id));
  renderDraft();
  void stageReadyComposerImages();
}

async function stageReadyComposerImages() {
  if (state.switching || state.compactionActive || state.desktopUpdateLocked || state.composerDraftLoading
    || state.workbench?.model?.image_input === false || !builtinReady('builtin.draft_images')) return;
  const epoch = state.draft.epoch;
  for (const image of state.draft.images) {
    if (epoch !== state.draft.epoch) return;
    if (image.status !== 'ready') continue;
    await stageComposerImage(image, epoch);
  }
}

async function stageComposerImage(image, epoch) {
  image.status = 'uploading';
  renderDraft();
  try {
    const dimensions = await imageDimensions(image.file);
    if (dimensions.width * dimensions.height > MAX_DRAFT_PIXELS) throw CLATI18n.error(CLATI18n.msg("web.dynamic_exceeds_the_value_pixel_limit", {value1:(MAX_DRAFT_PIXELS)}, "exceeds the {value1}-pixel limit"));
    if (epoch !== state.draft.epoch || !state.draft.images.includes(image)) return;
    image.width = dimensions.width;
    image.height = dimensions.height;
    renderDraft();
    await uploadDraftImage(image, epoch);
  } catch (error) {
    if (epoch !== state.draft.epoch || !state.draft.images.includes(image)) return;
    image.status = 'failed';
    image.error = error.message || CLATI18n.msg("web.image_failed",{},"image validation failed");
    renderDraft();
  }
}

async function retryDraftImage(image) {
  if (!image || state.draft.sending || state.draft.queuedClientMessageId !== null) return;
  if (state.workbench?.model?.image_input === false) {
    updateRunState(CLATI18n.msg('web.model_images_unsupported'));
    return;
  }
  image.uploadId = null;
  await stageComposerImage(image, state.draft.epoch);
}

function updateRunState(text) {
  state.runStateText = text;
  renderRunState();
}

function renderRunState() {
  syncComputerUsePreview();
  const text = state.pendingRewind ? CLATI18n.msg('web.rewind_stopping') : state.runStateText;
  dom['run-state'].dataset.presentation = text?.key || '';
  CLATI18n.bind(dom['run-state'], "textContent", () => text);
}

function resizePrompt() {
  syncInputSubmitButtons();
  dom.prompt.style.height = 'auto';
  dom.prompt.style.height = Math.min(dom.prompt.scrollHeight, 220) + 'px';
}

function clearSubmittedPrompt(generation) {
  if (generation !== state.composerGeneration) return;
  dom.prompt.value = inputHistory.draft ?? '';
  state.composerGeneration += 1;
  if (state.composerDraftLoading) setComposerTextDraft(composerScope, null);
  else saveComposerText();
  resizePrompt();
}

async function requestSuggestion() {
  if (!builtinReady('builtin.utility_model') || state.suggestionPending || dom.suggest.disabled) return;
  const request = ++state.suggestionRequest;
  const sessionId = state.sessionId;
  const selectionGeneration = state.selectionGeneration;
  const composerGeneration = state.composerGeneration;
  state.suggestionPending = true;
  syncSuggestionControl();
  try {
    const result = await rpc('prompt.suggest', {});
    if (!builtinReady('builtin.utility_model') || request !== state.suggestionRequest || sessionId !== state.sessionId
      || selectionGeneration !== state.selectionGeneration) return;
    if (result.session_id !== sessionId || result.selection_generation !== selectionGeneration) return;
    clearRoundFollowups();
    state.suggestion = { text: String(result.text || ''), composerGeneration };
    renderSuggestion();
  } catch (error) {
    if (request === state.suggestionRequest) updateRunState(CLATI18n.msg("web.line_suggestion_unavailable_value",{value1:(error.message)},"suggestion unavailable: {value1}"));
  } finally {
    if (request === state.suggestionRequest) {
      state.suggestionPending = false;
      syncSuggestionControl();
    }
  }
}

function useSuggestion() {
  if(state.desktopUpdateLocked)return;
  if (!state.suggestion || state.suggestion.composerGeneration !== state.composerGeneration) {
    hide(dom['suggestion-panel']);
    return;
  }
  dom.prompt.value = state.suggestion.text;
  state.composerGeneration += 1;
  saveComposerText();
  resizePrompt();
  dom.prompt.focus();
  state.suggestion = null;
  hide(dom['suggestion-panel']);
}

dom.suggest.addEventListener('click', requestSuggestion);
dom['suggestion-use'].addEventListener('click', useSuggestion);
for (const id of ['suggestion-ignore', 'suggestion-dismiss']) {
  dom[id].addEventListener('click', () => { state.suggestion = null; hide(dom['suggestion-panel']); });
}

async function submitPrompt(placement = 'next-turn') {
  if (composerGoalDraft) return submitComposerGoal();
  const generation = state.composerGeneration, owner = composerScope;
  const interjecting = state.runActive, turnTarget = state.turnTarget;
  if (!dom.prompt.value.trim().startsWith('/') && !await modelSetup.ensure()) return;
  if (generation !== state.composerGeneration || !composerOwns(owner)) return;
  return submitConfiguredPrompt(interjecting, turnTarget, placement === 'next-step' ? placement : 'next-turn');
}

async function submitConfiguredPrompt(interjecting, turnTarget, placement = 'next-turn') {
  if (state.draft.sending) { updateRunState(inputText('draft_busy')); return; }
  if(borrowedConversation && borrowedConversation.session !== state.sessionId) {updateRunState(pageText('conversation_unavailable'));return;}
  if(state.desktopUpdateLocked || state.composerDraftLoading)return;
  if (state.compactionActive || state.switching) {
    updateRunState(CLATI18n.msg("web.wait_for_history_compaction_to_finish", {}, "wait for history compaction to finish"));
    return;
  }
  const text = dom.prompt.value.trim();
  const composerGeneration = state.composerGeneration;
  const images = state.draft.images;
  if (images.length && state.workbench?.model?.image_input === false) { updateRunState(CLATI18n.msg('web.model_images_unsupported')); return; }
  if (images.length && !builtinReady('builtin.draft_images')) {
    updateRunState(CLATI18n.view(() => builtinUnavailableReason('builtin.draft_images')));
    return;
  }
  const draftEpoch = state.draft.epoch;
  const owner = composerScope;
  if (!text && images.length === 0 && !sessionSharesFor(owner).length) return;
  if (state.draft.queuedClientMessageId !== null) {
    updateRunState(CLATI18n.msg("web.steering_is_queued_waiting_for_the_active_run", {}, "steering is queued; waiting for the active run"));
    return;
  }
  if (images.some((image) => image.status === 'uploading' || image.status === 'ready')) {
    updateRunState(CLATI18n.msg("web.waiting_for_images_to_stage", {}, "waiting for images to stage"));
    return;
  }
  if (images.some((image) => image.status !== 'uploaded')) {
    updateRunState(CLATI18n.msg("web.resolve_image_staging_failures_before_sending", {}, "resolve image staging failures before sending"));
    return;
  }
  if (text.startsWith('/') && images.length > 0) {
    updateRunState(CLATI18n.msg("web.commands_do_not_accept_draft_images_draft_retained", {}, "commands do not accept draft images; draft retained"));
    return;
  }
  state.draft.sending = images.length > 0 || sessionSharesFor(owner).length > 0;
  renderDraft();
  const submission = { text, composerGeneration, images, draftEpoch, owner, interjecting, turnTarget, placement };
  try {
    if (supportsPendingInputs() && (interjecting || !text.startsWith('/'))) {
      try { await submitPendingInput(submission); }
      catch (error) {
        if (composerOwns(owner)) {
          if (error.presentation?.key === 'history.source_changed') {
            for (const share of sessionSharesFor(owner)) share.needsRefresh = true;
            renderSessionShareDraft();
          }
          updateRunState(error.presentation?.key === 'input.turn_changed' ? inputText('turn_changed') : error.message);
        }
      }
      return;
    }
    if (state.runActive) {
      await submitComposerSteering(submission);
      return;
    } else if (text.startsWith('/')) {
      if (!await submitComposerCommand(submission)) return;
    } else {
      const params=composerSubmissionParams(text,images,images.length ? state.draft.clientMessageId : newOpaqueClientId('message'));
      bindFileReferenceSubmission(owner,text,params);
      const resumeFollow = followAcceptedPrompt(owner);
      const saved = persistComposerSubmission(params.clientMessageId, images);
      if (saved) await saved;
      if (!composerOwns(owner) || composerGeneration !== state.composerGeneration) return;
      await rpc('prompt.send', params);
      resumeFollow();
      // HIST-PWA-1/T2 + B8-R1：接纳即入史（回执在 journal 入账后），但仅当
      // 提交仍归属当前会话（owner 未变）——迟到的成功回执不得把旧会话
      // 提示词写进新会话历史。失败路径不入史；steering 走
      // submitComposerSteering，由 durable claim 后的快照补录。
      if (composerOwns(owner)) rememberSubmittedInput(text);
      clearOwnedSubmittedText(owner, composerGeneration);
      clearOwnedComposerImages(owner, images, draftEpoch);
      finishComposerSubmission(owner, params.clientMessageId);
      return;
    }
    clearOwnedSubmittedText(owner, composerGeneration);
  } catch (error) {
    await recoverComposerSubmission(error, submission);
  } finally {
    if (draftEpoch === state.draft.epoch) {
      state.draft.sending = false;
      renderDraft();
    }
  }
}

function settleQueuedDraft(clientMessageId) {
  if (!clientMessageId) return false;
  const queuedClaim = state.draft.queuedClientMessageId === clientMessageId;
  // The durable steering event and the RPC response travel over independent
  // connections. A fast run may claim/flush the message and deliver SSE while
  // `steer.send` is still awaiting its HTTP response. In that window the local
  // draft is still marked `sending`, not `queued`; the durable event is already
  // authoritative and must retire the matching draft instead of letting the
  // later acknowledgement resurrect it as unclaimed.
  const inFlightClaim = state.draft.sending
    && state.draft.images.length > 0
    && state.draft.clientMessageId === clientMessageId;
  if (!queuedClaim && !inFlightClaim) return false;
  clearDraft();
  finishComposerSubmission(composerScope, clientMessageId);
  return true;
}

function restoreQueuedDraft() {
  if (state.draft.queuedClientMessageId === null) return false;
  const id = state.draft.queuedClientMessageId;
  state.draft.queuedClientMessageId = null;
  for (const image of state.draft.images) {
    if (image.status === 'queued') image.status = 'uploaded';
  }
  finishComposerSubmission(composerScope, id);
  state.draft.notice = CLATI18n.msg("web.the_run_ended_before_this_steering_was_claimed_draft_restored", {}, "the run ended before this steering was claimed; draft restored");
  renderDraft();
  return true;
}

dom.send.addEventListener('click', () => {
  void submitPrompt(state.runActive ? 'next-step' : 'next-turn');
});
dom.prompt.addEventListener('input', () => {
  exitInputHistoryBrowse();
  state.composerGeneration += 1;
  saveComposerText();
  if (state.suggestionPending || state.suggestion) invalidateSuggestion();
  resizePrompt();
});
/// HIST-PWA-1/W2 + B8-R4：方向键触发历史的边界判定。textarea 的**软折
/// 行**意味着“没有换行符”≠“只有一个视觉行”——用镜像测量 caret 与首/末
/// 字符所在视觉行的行顶，相等才视为边界；正文内部保持原生上下移动。
const CARET_MIRROR_STYLE_PROPS = [
  'fontFamily', 'fontSize', 'fontWeight', 'fontStyle', 'letterSpacing', 'lineHeight',
  'textTransform', 'wordSpacing', 'paddingTop', 'paddingRight', 'paddingBottom',
  'paddingLeft', 'borderTopWidth', 'borderBottomWidth', 'boxSizing', 'tabSize',
];
let caretLineMirror = null;

function caretVisualLineTop(index) {
  if (!caretLineMirror) {
    caretLineMirror = document.createElement('div');
    caretLineMirror.setAttribute('aria-hidden', 'true');
    caretLineMirror.style.position = 'absolute';
    caretLineMirror.style.visibility = 'hidden';
    caretLineMirror.style.top = '0';
    caretLineMirror.style.left = '-99999px';
    document.body.appendChild(caretLineMirror);
  }
  const style = window.getComputedStyle(dom.prompt);
  for (const prop of CARET_MIRROR_STYLE_PROPS) caretLineMirror.style[prop] = style[prop];
  caretLineMirror.style.width = dom.prompt.clientWidth + 'px';
  caretLineMirror.style.whiteSpace = 'pre-wrap';
  caretLineMirror.style.overflowWrap = 'break-word';
  caretLineMirror.style.height = 'auto';
  CLATI18n.bind(caretLineMirror, "textContent", () => dom.prompt.value.slice(0, index));
  const marker = document.createElement('span');
  CLATI18n.bind(marker, "textContent", () => '\u200b');
  caretLineMirror.appendChild(marker);
  return marker.offsetTop;
}

function inputHistoryBoundaryKey(key) {
  const caret = dom.prompt.selectionStart;
  if (key === 'ArrowUp') {
    return caretVisualLineTop(caret) === caretVisualLineTop(0);
  }
  return caretVisualLineTop(caret) === caretVisualLineTop(dom.prompt.value.length);
}

dom.prompt.addEventListener('keydown', (event) => {
  if ((event.key === 'ArrowUp' || event.key === 'ArrowDown')
    && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey
    && !event.isComposing && event.keyCode !== 229
    && !commandPanelOpen()
    && dom.prompt.selectionStart === dom.prompt.selectionEnd
    && inputHistoryBoundaryKey(event.key)) {
    if (navigateInputHistory(event.key === 'ArrowUp' ? -1 : 1)) event.preventDefault();
    return;
  }
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault();
    // 与 TUI 对齐：运行中输入框完全为空且无草稿附件/引用时，再次回车直接将队首待发消息升格为插话。
    if (!event.ctrlKey && !event.altKey && !event.metaKey
      && !commandPanelOpen()
      && !composerGoalDraft
      && dom.prompt.value === ''
      && state.draft.images.length === 0
      && !sessionSharesFor(composerScope).length
      && typeof promotePendingQueueHead === 'function'
      && promotePendingQueueHead()) {
      return;
    }
    submitPrompt(event.ctrlKey && state.runActive ? 'next-step' : 'next-turn');
  }
});
installPendingInputs();
installWebSettings();
installHistoryQuery();
installBackgroundJobs();
installScheduledWork();
installSelectionQuote();
installCommandPicker();
installConversationFind();
  installWorkspaceReview();
  installTurnReview();
  installFileBrowser();
  developmentTerminal = installDevelopmentTerminal();
  installSessionOrganization();
  installWorkflowDetails();
  installNavigationHelp();
  installTaskReview();
  installWorkbenchTools();
  const restoreWorkbenchPage = installWorkbenchShell();
  installComputerUsePreview();
  installNavigationPages();
  installDevelopmentSettings();
  installAcpSettings();
  installAcpRail();
  installSettingsLayout();

const composerSeat = document.querySelector('.conversation');
const composer = document.querySelector('.composer');
if (composerSeat && composer && typeof ResizeObserver === 'function') {
  const composerObserver = new ResizeObserver(([entry]) => {
    const height = Math.ceil(entry.borderBoxSize?.[0]?.blockSize || entry.contentRect.height) + 'px';
    if (composerSeat.style.getPropertyValue('--composer-height') === height) return;
    composerSeat.style.setProperty('--composer-height', height);
    scrollIfFollowing(true);
  });
  composerObserver.observe(composer);
  const mapObserver = new ResizeObserver(renderMapWindow);
  mapObserver.observe(dom['message-map-track']);
}

function openImagePicker() {
  if (state.workbench?.model?.image_input === false) { updateRunState(CLATI18n.msg('web.model_images_unsupported')); return; }
  dom['attachment-input'].click();
}
dom['attachment-open'].addEventListener('click', openImagePicker);
dom['attachment-input'].addEventListener('change', async () => {
  await addDraftFiles(dom['attachment-input'].files);
  dom['attachment-input'].value = '';
});

for (const eventName of ['dragenter', 'dragover']) {
  dom['composer-shell'].addEventListener(eventName, (event) => {
    if (!event.dataTransfer || !Array.from(event.dataTransfer.types || []).includes(CLATI18n.msg("web.files",{},"Files"))) return;
    event.preventDefault();
    show(dom['drop-overlay']);
  });
}
for (const eventName of ['dragleave', 'dragend']) {
  dom['composer-shell'].addEventListener(eventName, () => hide(dom['drop-overlay']));
}
dom['composer-shell'].addEventListener('drop', async (event) => {
  hide(dom['drop-overlay']);
  if (!event.dataTransfer || !event.dataTransfer.files.length) return;
  event.preventDefault();
  await addDraftFiles(event.dataTransfer.files);
});
dom.prompt.addEventListener('paste', async (event) => {
  const items = Array.from(event.clipboardData ? event.clipboardData.items : []);
  if(items.some(item=>item.kind==='file')&&!builtinReady('builtin.draft_images')){event.preventDefault();updateRunState(CLATI18n.view(()=>builtinUnavailableReason('builtin.draft_images')));return;}
  const files = items.filter((item) => item.kind === 'file').map((item) => item.getAsFile()).filter(Boolean);
  if (files.length === 0) return;
  event.preventDefault();
  await addDraftFiles(files);
});

dom.cancel.addEventListener('click', async () => {
  try { await rpc('run.cancel', borrowedConversation && borrowedConversation.session !== state.sessionId ? {session_id:borrowedConversation.session} : {}); }
  catch (error) { updateRunState(CLATI18n.msg("web.line_cancel_failed_value",{value1:(error.message)},"cancel failed: {value1}")); }
});

/* —— Landing and boot ————————————————————————————————————— */

async function authenticate(credential = '') {
  const response = await fetch('/auth', {
    method: 'POST', credentials: 'same-origin',
    headers: credential ? { Authorization: 'Bearer ' + credential } : {}, body: '',
  });
  if (response.ok) return;
  const reply = await response.json().catch(() => null);
  throw Object.assign(new Error(reply?.error?.message || 'HTTP ' + response.status), {
    code: reply?.error?.code || 'internal', authentication: reply?.error?.authentication,
  });
}

function enterWorkbench() {
  state.token = '';
  hide(dom.landing);
  show(dom.app);
  syncInteractionControls();
  restoreWorkbenchPage();
  context.changed();
  void refreshDesktopReadingSettings();
  connect();
}

dom['connect-form'].addEventListener('submit', async (event) => {
  event.preventDefault();
  const credential = dom['connect-token'].value.trim();
  CLATI18n.bind(dom['connect-error'], "textContent", () => '');
  if (!credential) {
    CLATI18n.bind(dom['connect-error'], "textContent", () => CLATI18n.msg("web.enter_the_access_credential_supplied_by_your_host_operator", {}, "Enter the access credential supplied by your host operator."));
    return;
  }
  const button = dom['connect-form'].querySelector('button[type="submit"]');
  button.disabled = true;
  try {
    await authenticate(credential);
    clearAuthToken(); // successful migration never retains the raw credential
    dom['connect-token'].value = '';
    enterWorkbench();
  } catch (error) {
    if (error.authentication === 'invalid_credentials') clearAuthToken();
    CLATI18n.bind(dom['connect-error'], "textContent", () => CLATI18n.msg("web.line_connection_failed_value",{value1:(error.message)},"Connection failed: {value1}"));
  } finally {
    button.disabled = false;
  }
});

async function boot() {
  sessionStorage.removeItem('clat.connect');
  const current = new URL(location.href);
  if (current.searchParams.has('t')) {
    current.searchParams.delete('t');
    history.replaceState(history.state, '', current.pathname + current.search + current.hash);
  }
  state.token = readAuthToken(); // one-time migration of pre-UX-1 installations
  try {
    try { await authenticate(state.token); }
    catch (error) {
      if (error.authentication !== 'invalid_credentials' || !state.token) throw error;
      clearAuthToken();
      state.token = '';
      await authenticate(); // local trust recovers silently from stale credentials
    }
    if (state.token) clearAuthToken();
    enterWorkbench();
  } catch (error) {
    if (error.authentication === 'invalid_credentials') clearAuthToken();
    if (error.code === 'forbidden' || error.authentication === 'invalid_credentials') {
      CLATI18n.bind(dom['connect-error'], "textContent", () => error.authentication === 'untrusted_request'
        ? CLATI18n.msg("web.this_request_did_not_pass_the_host_security_checks", {}, "This request did not pass the host security checks.") : '');
      stopApp();
    } else {
      show(dom.app);
      setConnStatus(CLATI18n.msg('web.reconnecting'), 'reconnecting');
      setTimeout(boot, 3000);
    }
  }
}
installComposerGuard();
installConversationExperience();
boot();

CLATI18n.bind(document.getElementById('connect-help'), 'textContent', () => CLATI18n.msg('web.local_connection_hint', {command:'clat serve',port:2691}));
