(() => {
  'use strict';
  // The workbench bundle sees a project document port. That port has no head,
  // and writing to it during startup aborts the whole page.
  const page = document["head"] ? document : globalThis.document;
  const view = document["head"] ? window : globalThis.window;
  if (view.CLATLicenses) {
    window.CLATLicenses = view.CLATLicenses;
    return;
  }
  const ENTRIES = [
    { key: 'clat', label: 'CLAT', match: ['CLAT'] },
    { key: 'grok', label: 'Grok' },
    { key: 'tauri', label: 'Tauri', match: ['tauri '] },
    { key: 'rust', label: 'Rust' },
    { key: 'typescript', label: 'TypeScript' },
    { key: 'codemirror', label: 'CodeMirror', match: ['@codemirror/view ', 'codemirror '] },
    { key: 'xterm', label: 'xterm', match: ['@xterm/xterm '] },
    { key: 'marked', label: 'marked', match: ['marked '] },
    { key: 'powertools', label: 'Powertools' },
    { key: 'lobe-icons', label: 'Lobe Icons' },
  ];
  const RUST_MIT = [
    'Copyright (c) The Rust Project Contributors',
    '',
    'Permission is hereby granted, free of charge, to any person obtaining a copy',
    'of this software and associated documentation files (the "Software"), to deal',
    'in the Software without restriction, including without limitation the rights',
    'to use, copy, modify, merge, publish, distribute, sublicense, and/or sell',
    'copies of the Software, and to permit persons to whom the Software is',
    'furnished to do so, subject to the following conditions:',
    '',
    'The above copyright notice and this permission notice shall be included in',
    'all copies or substantial portions of the Software.',
    '',
    'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR',
    'IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,',
    'FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE',
    'AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER',
    'LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,',
    'OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE',
    'SOFTWARE.',
  ].join('\n');
  const POWERTOOLS_MIT = [
    'MIT License',
    '',
    'Copyright (c) 2026 WhiteBr1ck and contributors',
    '',
    'Permission is hereby granted, free of charge, to any person obtaining a copy',
    'of this software and associated documentation files (the "Software"), to deal',
    'in the Software without restriction, including without limitation the rights',
    'to use, copy, modify, merge, publish, distribute, sublicense, and/or sell',
    'copies of the Software, and to permit persons to whom the Software is',
    'furnished to do so, subject to the following conditions:',
    '',
    'The above copyright notice and this permission notice shall be included in all',
    'copies or substantial portions of the Software.',
    '',
    'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR',
    'IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,',
    'FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE',
    'AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER',
    'LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,',
    'OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE',
    'SOFTWARE.',
  ].join('\n');
  const LOBE_ICONS_MIT = [
    'MIT License',
    '',
    'Copyright (c) 2023 LobeHub',
    '',
    'Permission is hereby granted, free of charge, to any person obtaining a copy',
    'of this software and associated documentation files (the "Software"), to deal',
    'in the Software without restriction, including without limitation the rights',
    'to use, copy, modify, merge, publish, distribute, sublicense, and/or sell',
    'copies of the Software, and to permit persons to whom the Software is',
    'furnished to do so, subject to the following conditions:',
    '',
    'The above copyright notice and this permission notice shall be included in all',
    'copies or substantial portions of the Software.',
    '',
    'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR',
    'IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,',
    'FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE',
    'AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER',
    'LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,',
    'OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE',
    'SOFTWARE.',
  ].join('\n');
  let dialog, sections = [], loading, revealToken = 0;

  function msg(key) {
    return () => CLATI18n.msg(key);
  }
  function node(tag, className, key) {
    const element = page.createElement(tag);
    if (className) element.className = className;
    if (key) CLATI18n.bind(element, 'textContent', msg(key));
    return element;
  }
  function slug(name) {
    return name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 80) || 'component';
  }
  function assignIds(list) {
    const used = new Set();
    for (const section of list) {
      let id = 'license-' + slug(section.name), suffix = 2;
      while (used.has(id)) id = 'license-' + slug(section.name) + '-' + suffix++;
      used.add(id);
      section.id = id;
    }
  }
  function header(lines) {
    const fields = { license: '', authors: '', source: '' };
    let index = 1;
    while (index < lines.length && lines[index] !== '') {
      const line = lines[index];
      if (line.startsWith('License: ')) fields.license = line.slice(9);
      else if (line.startsWith('Authors: ')) fields.authors = line.slice(9);
      else if (line.startsWith('Source: ')) fields.source = line.slice(8);
      else break;
      index += 1;
    }
    return { fields, body: lines.slice(index).join('\n').trim() };
  }
  function crates(text) {
    return text.split(/\n-{72}\n/).map(block => {
      const lines = block.trim().split('\n');
      const name = lines[0]?.trim();
      if (!name || name === 'Third-party components') return null;
      const parsed = header(lines);
      return { name, ...parsed.fields, body: parsed.body, kind: 'crate' };
    }).filter(Boolean);
  }
  function parseProduct(text) {
    const parts = text.split(/\n={72}\n/);
    const own = parts.find(part => part.startsWith('CLAT\n'));
    const third = parts.find(part => part.startsWith('Third-party components'));
    const list = [];
    if (own) list.push({ name: 'CLAT', license: 'MIT', authors: '', source: '', body: own.replace(/^CLAT\n+/, '').trim(), kind: 'clat' });
    if (third) list.push(...crates(third.replace(/^Third-party components\n+/, '')));
    return list;
  }
  function parseEditor(text) {
    return text.split(/\n={72}\n/).map(block => {
      const lines = block.trim().split('\n');
      const name = lines[0]?.trim();
      if (!name) return null;
      const body = lines.slice(1).join('\n').trim();
      const title = lines[1] === '' ? lines[2] : '';
      return { name, license: title && title.length < 80 && !title.startsWith('Copyright ') ? title : '', authors: '', source: '', body, kind: 'editor' };
    }).filter(Boolean);
  }
  function copyright(body) {
    return body.split('\n').find(line => line.startsWith('Copyright ')) || '';
  }
  function matchedName(body) {
    const match = body.match(/^The license text matches (.+)\.$/);
    return match ? match[1] : '';
  }
  function sourceLink(source) {
    if (!/^https?:\/\//.test(source)) return null;
    const link = page.createElement('a');
    link.href = source;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    link.textContent = source.replace(/^https?:\/\//, '');
    return link;
  }
  function sectionNode(section, byName) {
    const element = page.createElement('section');
    element.id = section.id;
    const title = page.createElement('h2');
    title.textContent = section.name.replace(/ [\d.]+$/, '');
    element.append(title);
    const meta = [copyright(section.body), section.license].filter(Boolean).join(' · ');
    if (meta) {
      const line = page.createElement('p');
      line.className = 'license-meta';
      line.textContent = meta;
      element.append(line);
    }
    const link = sourceLink(section.source);
    if (link) {
      const note = page.createElement('p');
      note.className = 'license-note';
      note.append(link);
      element.append(note);
    }
    const match = matchedName(section.body);
    const target = match && byName.get(match);
    if (target) {
      const note = page.createElement('p');
      note.className = 'license-note';
      note.append('The license text matches ');
      const anchor = page.createElement('a');
      anchor.href = '#' + target.id;
      anchor.textContent = target.name;
      anchor.addEventListener('click', event => { event.preventDefault(); reveal(page.getElementById(target.id)); });
      note.append(anchor, '.');
      element.append(note);
      return element;
    }
    const text = page.createElement('pre');
    text.textContent = section.body;
    element.append(text);
    return element;
  }
  function apacheTerms(list) {
    const donor = list.find(section => section.body.includes('Apache License') && section.body.includes('END OF TERMS AND CONDITIONS'));
    if (!donor) return '';
    const start = donor.body.indexOf('Apache License');
    const end = donor.body.indexOf('END OF TERMS AND CONDITIONS');
    if (start < 0 || end < start) return '';
    return donor.body.slice(start, end + 'END OF TERMS AND CONDITIONS'.length).trim();
  }
  function languages(list) {
    const apache = apacheTerms(list);
    return [
      { name: 'Rust', license: 'MIT OR Apache-2.0', source: 'https://www.rust-lang.org/', body: [RUST_MIT, apache].filter(Boolean).join('\n\n'), kind: 'language' },
      { name: 'TypeScript', license: 'Apache-2.0', source: 'https://www.typescriptlang.org/', body: ['Copyright (c) Microsoft Corporation.', apache].filter(Boolean).join('\n\n'), kind: 'language' },
    ];
  }
  function taken(list, match) {
    for (const name of match || []) {
      const found = list.find(section => section.name === name || section.name.startsWith(name));
      if (found) return found;
    }
    return null;
  }
  function borrowed(list) {
    const apache = apacheTerms(list);
    return [
      {
        name: 'Grok',
        license: 'Apache-2.0',
        source: 'https://github.com/xai-org/grok-build',
        body: ['Copyright 2023-2026 SpaceXAI', apache].filter(Boolean).join('\n\n'),
        kind: 'borrowed',
      },
      {
        name: 'Powertools',
        license: 'MIT',
        source: 'https://github.com/WhiteBr1ck/agy-powertools',
        body: POWERTOOLS_MIT,
        kind: 'borrowed',
      },
      {
        name: 'Lobe Icons',
        license: 'MIT',
        source: 'https://github.com/lobehub/lobe-icons',
        body: LOBE_ICONS_MIT,
        kind: 'borrowed',
      },
    ];
  }
  function principal(list) {
    const extra = new Map([...languages(list), ...borrowed(list)].map(section => [section.name, section]));
    return ENTRIES.map(entry => {
      const ready = extra.get(entry.label) || taken(list, entry.match);
      return ready ? { ...ready, name: entry.label } : null;
    }).filter(Boolean);
  }
  function render(list) {
    assignIds(list);
    const byName = new Map(list.map(section => [section.name, section]));
    const body = dialog.querySelector('.license-body');
    const toc = dialog.querySelector('.license-toc');
    body.replaceChildren(...list.map(section => sectionNode(section, byName)));
    toc.replaceChildren();
    for (const entry of ENTRIES) {
      const anchor = page.createElement('a');
      anchor.href = '#';
      anchor.textContent = entry.label;
      anchor.addEventListener('click', event => { event.preventDefault(); reveal(locate(entry.key)); });
      toc.append(anchor);
    }
  }
  function locate(key) {
    const entry = ENTRIES.find(item => item.key === key);
    if (!entry) return page.getElementById(key);
    const found = sections.find(section => section.name === entry.label);
    return found ? page.getElementById(found.id) : null;
  }
  function reveal(target) {
    if (!dialog.open) dialog.showModal();
    if (!target) return;
    const scroller = dialog.querySelector('.license-scroll');
    const bar = dialog.querySelector('.license-toc');
    const heading = target.querySelector('h2') || target;
    const gap = 16;
    // The sticky bar pins below the scroll pane's padding, so the heading
    // needs that extra room or the bar covers the title.
    const pad = Number.parseFloat(getComputedStyle(scroller).paddingTop) || 0;
    const stuckBottom = scroller.getBoundingClientRect().top + scroller.clientTop + pad + bar.offsetHeight;
    const top = scroller.scrollTop + heading.getBoundingClientRect().top - stuckBottom - gap;
    const token = ++revealToken;
    scroller.scrollTo({ top: Math.max(0, top), behavior: 'smooth' });
    scroller.addEventListener('scrollend', () => {
      if (token !== revealToken) return;
      const overlap = bar.getBoundingClientRect().bottom + gap - heading.getBoundingClientRect().top;
      if (overlap > 1) scroller.scrollTop = Math.max(0, scroller.scrollTop - overlap);
    }, { once: true });
    target.classList.remove('license-flash');
    void target.offsetWidth;
    target.classList.add('license-flash');
  }
  async function texts() {
    if (view.__TAURI__?.core?.invoke) {
      try {
        const notices = await view.__TAURI__.core.invoke('desktop_open_source_notices');
        if (notices?.product && notices?.editor) return notices;
      } catch { /* The Host routes remain available on the workbench. */ }
    }
    const [product, editor] = await Promise.all([
      fetch('/third-party-notices.txt').then(response => { if (!response.ok) throw new Error('licenses'); return response.text(); }),
      fetch('/development-licenses.txt').then(response => { if (!response.ok) throw new Error('licenses'); return response.text(); }),
    ]);
    return { product, editor };
  }
  async function ensure() {
    if (sections.length) return;
    if (loading) return loading;
    const status = dialog.querySelector('.license-status');
    CLATI18n.bind(status, 'textContent', msg('common.loading'));
    loading = texts().then(value => {
      sections = principal([...parseProduct(value.product), ...parseEditor(value.editor)]);
      render(sections);
      status.textContent = '';
    }).catch(() => {
      loading = null;
      CLATI18n.bind(status, 'textContent', msg('settings_ui.licenses_failed'));
    });
    return loading;
  }
  function installStyle() {
    if (page.getElementById('clat-license-style')) return;
    const style = page.createElement('style');
    style.id = 'clat-license-style';
    style.textContent = [
      '.open-source-notices{margin-top:28px}',
      '.open-source-notices-card{padding:16px 20px;border:1px solid var(--line);border-radius:12px;background:var(--surface-input)}',
      '.open-source-notices-card h4{margin:0 0 8px;color:var(--text);font-size:14px}',
      '.open-source-notices-card p{margin:0;color:var(--text-muted);font-size:13px;line-height:2.2}',
      '.open-source-notices-name{margin:0 8px 0 0;padding:4px 12px;border:1px solid var(--line);border-radius:8px;background:var(--surface);color:var(--text);font:500 13px/1.5 inherit;cursor:pointer}',
      '.license-dialog{width:min(760px,calc(100vw - 48px));height:min(720px,calc(100dvh - 48px));margin:auto;padding:0;border:1px solid var(--line);border-radius:12px;background:var(--surface-raised,var(--surface));color:var(--text);overflow:hidden}',
      '.license-scroll{height:100%;overflow:auto;padding:28px 56px 40px 32px}',
      '.license-dialog::backdrop{background:#0006}',
      '.license-dialog h1{margin:0 0 8px;font-size:24px;font-weight:600}',
      '.license-dialog .license-intro{margin:0 0 16px;color:var(--text-muted);font-size:13px}',
      '.license-dialog .license-close{position:absolute;top:14px;right:12px;z-index:3;width:32px;height:32px;border:0;border-radius:8px;background:var(--surface-raised,var(--surface));color:var(--text);font-size:20px;cursor:pointer}',
      '.license-toc{position:sticky;top:0;z-index:1;display:flex;flex-wrap:wrap;gap:4px 16px;padding:12px 16px;border:1px solid var(--line);border-radius:8px;background:var(--surface-raised,var(--surface))}',
      '.license-toc a{color:var(--accent);font-size:13px;text-decoration:none}',
      '.license-dialog section{margin-top:28px;scroll-margin-top:72px;border-radius:8px}',
      '.license-dialog h2{margin:0 0 8px;font-size:18px}',
      '.license-meta,.license-note{margin:0 0 8px;color:var(--text-muted);font-size:13px}',
      '.license-dialog pre{margin:0;padding:16px;border:1px solid var(--line);border-radius:8px;background:color-mix(in srgb,var(--text) 6%,transparent);color:var(--text-muted);font:12px/1.6 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;white-space:pre-wrap;overflow-wrap:anywhere}',
      '@keyframes license-flash{from{background:color-mix(in srgb,var(--accent) 24%,transparent)}to{background:transparent}}',
      '.license-flash{animation:license-flash 1.6s ease-out}',
    ].join('');
    page.head.append(style);
  }
  function createDialog() {
    installStyle();
    dialog = page.createElement('dialog');
    dialog.className = 'license-dialog';
    const close = node('button', 'license-close');
    close.type = 'button';
    close.textContent = '×';
    CLATI18n.attribute(close, 'aria-label', msg('common.close'));
    close.onclick = () => dialog.close();
    const title = node('h1', '', 'settings_ui.licenses');
    dialog.setAttribute('aria-labelledby', 'clat-license-title');
    title.id = 'clat-license-title';
    const scroller = page.createElement('div');
    scroller.className = 'license-scroll';
    scroller.append(title, node('p', 'license-intro', 'settings_ui.licenses_intro'), node('p', 'license-status'), node('nav', 'license-toc'), node('div', 'license-body'));
    dialog.append(close, scroller);
    page.body.append(dialog);
  }
  function install(host) {
    if (!host || host.querySelector('[data-open-source-notices]')) return;
    installStyle();
    const block = node('div', 'open-source-notices');
    block.dataset.openSourceNotices = 'true';
    const card = node('div', 'open-source-notices-card');
    const row = node('p');
    row.append(node('span', '', 'settings_ui.licenses_hint'));
    for (const entry of ENTRIES) {
      const button = page.createElement('button');
      button.type = 'button';
      button.className = 'open-source-notices-name';
      button.textContent = entry.label;
      button.onclick = () => { void open(entry.key); };
      row.append(page.createTextNode(' '), button);
    }
    card.append(node('h4', '', 'settings_ui.licenses'), row);
    block.append(card);
    host.append(block);
  }
  async function open(key) {
    if (!dialog) createDialog();
    if (!dialog.open) dialog.showModal();
    await ensure();
    reveal(locate(key) || page.getElementById('license-clat') || dialog.querySelector('section'));
  }
  if (page.head) installStyle();
  else page.addEventListener('DOMContentLoaded', installStyle, { once: true });
  const api = { install, open };
  window.CLATLicenses = api;
  view.CLATLicenses = api;
})();
