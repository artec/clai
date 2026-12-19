/* Project-scoped settings. The Host owns the effective view and all token counts. */
function promptRefreshButton(click) {
  const button = el('button', 'secondary');
  button.type = 'button';
  button.dataset.promptAction = 'refresh';
  button.append(svgIcon('refresh'), el('span', '', () => CLATI18n.msg('prompts.refresh')));
  button.onclick = click;
  return button;
}
function installPromptSettings() {
  const page = dom['settings-dialog'];
  const panel = page.querySelector('[data-settings-panel=prompts]');
  const mobile = matchMedia('(max-width: 760px)');
  const active = () => context.isActive() && pageIsOpen(page) && !panel.hidden
    && (!mobile.matches || page.dataset.detail === 'true') && dom['conn-status'].dataset.state === 'live';
  const t = (key, args = {}) => CLATI18n.msg('prompts.' + key, args);
  const text = (tag, key, args, cls = '') => el(tag, cls, () => t(key, args));
  const button = (key, click, cls = 'secondary') => {
    const b = text('button', key, {}, cls);
    b.type = 'button'; b.dataset.promptAction = key; b.onclick = click;
    return b;
  };
  const scopes = el('fieldset', 'segmented');
  CLATI18n.attribute(scopes, 'aria-label', () => t('page_scope'));
  const notice = el('p', 'prompt-notice');
  notice.setAttribute('role', 'status');
  const body = el('div', 'prompt-body');
  const toolbar = el('div', 'prompt-toolbar');
  toolbar.append(scopes, promptRefreshButton(() => { if (!draft) load(); }));
  panel.append(toolbar, notice, body);
  let epoch = 0, scope = 'project', view = null, draft = null, saving = false;
  for (const key of ['user', 'project']) {
    const label = el('label'), radio = el('input');
    label.dataset.promptAction = key;
    radio.type = 'radio'; radio.name = 'promptScope'; radio.value = key;
    radio.checked = key === scope;
    radio.onchange = () => { leave(); scope = key; load(); };
    label.append(radio, text('span', key)); scopes.append(label);
  }
  function status(message, error = false) {
    notice.classList.toggle('error', error);
    CLATI18n.bind(notice, 'textContent', message);
  }
  function leave() {
    epoch++; saving = false; view = null; draft = null;
    body.replaceChildren(); body.inert = false; status(() => '');
  }
  async function load(action = null, conflict = false) {
    if (!active() || saving || (action && !view)) return;
    const request = ++epoch;
    const valid = () => request === epoch && active();
    saving = Boolean(action); body.inert = true;
    status(() => t(action ? 'saving' : 'loading'));
    try {
      const next = action
        ? await rpc('prompt.settings.save', { scope, expectedRevision: view.revision, action })
        : await rpc('prompt.settings.get', {});
      if (!valid()) return;
      view = next;
      if (conflict && draft) {
        // Keep the editor mounted. Retry uses the new revision, Cancel renders the new view.
        status(() => t('conflict_draft'), true);
        return;
      }
      draft = null;
      render();
      status(() => conflict ? t('conflict_refresh') : action ? t('saved') : '', conflict);
    } catch (error) {
      if (!valid()) return;
      if (action && error.code === 'prompt_settings_conflict') {
        saving = false;
        return load(null, true);
      }
      if (!draft && view) render();
      status(() => CLATI18n.present(error.presentation, error.message), true);
    } finally {
      if (valid()) { saving = false; body.inert = false; }
    }
  }
  function render() {
    const opened = new Set([...body.querySelectorAll('details[open]')].map(node => node.dataset.preview));
    const focus = document.activeElement?.closest('[data-prompt-id]')?.dataset.promptId;
    body.replaceChildren(summary(view), text('p', scope + '_hint', {project:view.project_label}, 'settings-note'));
    const group = (key, match, collapsed = false) => {
      const rows = view.entries.filter(match);
      if (!rows.length && key !== 'custom') return;
      const box = el(collapsed ? 'details' : 'section', 'settings-group-block');
      const heading = text(collapsed ? 'summary' : 'h4', key);
      if (collapsed) { box.dataset.preview = key; box.open = opened.has(key); }
      if (key === 'custom') heading.append(button('add', () => edit(null, box)));
      const list = el('div', 'settings-card');
      for (const row of rows) list.append(entry(row, box, opened));
      if (!rows.length) list.append(text('p','empty',{},'prompt-empty'));
      box.append(heading, list); body.append(box);
    };
    group('builtin', r => r.group.startsWith('builtin_'));
    group('instructions', r => r.group === 'project_instructions');
    group('custom', r => r.group.startsWith('custom_'));
    group('extension', r => r.group === 'extension');
    group('dynamic', r => r.group === 'readonly_dynamic', true);
    body.append(button('reset_scope', () => confirmAction('confirm_reset', {type:'reset_scope'})));
    if (focus) [...body.querySelectorAll('[data-prompt-id]')].find(n => n.dataset.promptId === focus)
      ?.querySelector('input')?.focus({preventScroll:true});
  }
  function summary({summary:s, segments, project_label}) {
    const card = el('section','settings-card prompt-overview');
    const numbers = el('div','prompt-numbers');
    const metric = (key, value, detail) => {
      const item = el('div');
      item.append(text('small',key),el('strong','',String(value)),el('small','',detail));
      numbers.append(item);
    };
    metric('total', s.total_prompt_tokens, () => s.prompt_share_percent == null ? t('unknown') :
      t('window', {percent:s.prompt_share_percent.toFixed(2),size:s.context_window_tokens}));
    metric('counts', s.enabled_configurable_count + ' / ' + s.disabled_configurable_count, () => project_label);
    metric('saved_tokens', s.saved_by_disabled_tokens, () => t('estimated'));
    metric('tools', s.tool_schemas_tokens, () => t('separate',{count:s.tool_count}));
    const bar = el('div','prompt-bar'), legend = el('div','prompt-legend');
    bar.setAttribute('aria-hidden','true');
    for (const part of segments) {
      const label = () => t('part',{name:t(part.category),tokens:part.tokens,percent:part.share_percent.toFixed(1)});
      const band = el('span'), key = el('span','',label);
      band.dataset.part = key.dataset.part = part.category;
      band.style.width = part.share_percent + '%';
      CLATI18n.attribute(band,'title',label);
      bar.append(band); legend.append(key);
    }
    const meta = text('summary','sizes',{bytes:s.total_bytes,chars:s.total_chars});
    const method = el('details','prompt-method');
    method.append(meta,text('p','method',{budget:s.memory_budget_bytes}),el('code','',s.estimator));
    card.append(numbers,bar,legend,method);
    return card;
  }
  function entry(row, box, opened) {
    const item = el('article','prompt-item');
    item.dataset.promptId = row.id;
    const title = () => row.title ?? CLATI18n.msg(row.title_key);
    const top = el('div','prompt-item-top'), meta = el('div','prompt-meta');
    const customProject = row.group === 'custom_project', dynamic = row.group === 'readonly_dynamic';
    top.append(el('strong','',title), text('small','source_' + row.source));
    if (!dynamic && (scope === 'project' || !customProject)) {
      const control = el('input','settings-switch');
      control.type = 'checkbox'; control.disabled = !row.configurable;
      control.checked = !row.plugin_disabled && (scope === 'user' ? row.user_enabled : row.effective_enabled);
      CLATI18n.attribute(control,'aria-label',title);
      control.onchange = () => load({type:'set_enabled', id:row.id, enabled:control.checked});
      top.append(control);
    }
    item.append(top);
    if (row.summary_key) item.append(el('p','',() => CLATI18n.msg(row.summary_key)));
    if (row.plugin_disabled) item.append(text('p','unmounted'));
    meta.append(text('span',row.effective_enabled ? 'on' : 'off',{},row.effective_enabled?'prompt-active':''));
    if (!dynamic && !row.plugin_disabled && !customProject) {
      meta.append(text('span',row.project_override == null ? 'inherited' : 'overridden'));
      if (scope === 'project' && row.project_override != null)
        meta.append(button('inherit',() => load({type:'reset_override',id:row.id})));
    }
    meta.append(text('span','stats',{tokens:row.tokens,bytes:row.bytes,percent:row.share_percent.toFixed(1)},'prompt-stats'));
    item.append(meta);
    const actions = el('div','prompt-item-actions');
    if (row.preview || row.source_details.length) {
      const details = el('details');
      details.dataset.preview = row.id; details.open = opened.has(row.id);
      details.append(text('summary','preview'));
      for (const source of row.source_details) details.append(el('code','',source));
      const pre = el('pre'); pre.textContent = row.preview; details.append(pre);
      if (row.preview_truncated) details.append(text('small','truncated'));
      actions.append(details);
    }
    if (row.group === 'custom_' + scope) {
      actions.append(button('edit',() => edit(row,box)),
        button('delete',() => confirmAction('confirm_delete',{type:'remove_custom',id:row.id})));
    }
    item.append(actions);
    return item;
  }
  async function confirmAction(key,action) {
    const started = epoch;
    if (await CLATDialog.confirm(t(key)) && started === epoch && active() && !draft) load(action);
  }
  function edit(row, box) {
    if (draft) return;
    const form = el('form','settings-card prompt-editor');
    const title = el('input'), content = el('textarea'), enabled = el('input','settings-switch');
    title.value = row?.title ?? ''; title.required = true;
    content.rows = 6; content.required = true; content.value = row?.preview ?? '';
    enabled.type = 'checkbox'; enabled.checked = (scope === 'user' ? row?.user_enabled : row?.effective_enabled) ?? true;
    for (const [key,field] of [['name',title],['body',content],['enabled',enabled]]) {
      const label = text('span',key); const line = el('label');
      line.append(label,field); form.append(line);
    }
    const size = el('small'), footer = el('div','prompt-item-actions');
    const save = button('save',null,'primary'); save.type = 'submit';
    const close = () => {
      draft = null; render(); status(() => '');
    };
    footer.append(size,button('cancel',close),save); form.append(footer);
    const validate = () => {
      const bytes = new TextEncoder().encode(content.value).length;
      CLATI18n.bind(size,'textContent',() => t('bytes',{bytes}));
      save.disabled = !title.value.trim() || !content.value.trim() || bytes>16384 || [...title.value.trim()].length>120;
    };
    form.oninput = validate;
    form.onsubmit = event => {
      event.preventDefault();
      if (!save.disabled && draft === form) load({type:'upsert_custom',id:row?.id ?? null,
        title:title.value,text:content.value,enabled:enabled.checked});
    };
    draft = form;
    for (const node of body.children) node.inert = node !== box;
    for (const node of box.children) node.inert = true;
    box.children[0].after(form); validate(); title.focus();
  }
  const enter = () => { if (active() && !draft) load(); };
  page.addEventListener('clat:settings-leave', leave);
  page.addEventListener('clat:page-enter', enter);
  page.addEventListener('clat:prompts-enter', enter);
  dom['conn-status'].addEventListener('clat:connection-state', () => { leave(); enter(); });
  mobile.addEventListener('change', () => {
    if (!active()) leave();
    else if (!view) enter();
  });
  new MutationObserver(() => { if (!active()) leave(); })
    .observe(page,{attributes:true,attributeFilter:['data-detail']});
}
