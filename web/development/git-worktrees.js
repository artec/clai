/* Shared worktree dialog for the conversation sidebar and the Git page.
   Host methods stay the source of truth; this file only collects intent. */
const WORKTREE_RESTORE_CHOICE = new Set([
  'worktree.restore_changed',
  'worktree.branch_in_use',
  'worktree.branch_missing',
  'worktree.restore_new_branch',
]);

function worktreeRowActions(row) {
  if (row.removed) return ['restore'];
  const actions = [];
  if (!row.current && !row.missing && !row.bare) actions.push('open');
  if (!row.current && !row.missing && row.managed && !row.running) actions.push('remove');
  return actions;
}

function worktreeStale(host, token) {
  return token !== host.token || !host.connected();
}

function worktreeForkBlocked(fork, sessionId) {
  return Boolean(fork) && !sessionId;
}

function worktreeDestination(root, path) {
  const trimmed = String(path || '').trim();
  if (!trimmed) return undefined;
  if (/^(?:[A-Za-z]:[\\/]|\\\\|\/)/.test(trimmed)) return trimmed;
  const base = String(root || '').replace(/[\\/]+$/, '');
  if (!base) return trimmed;
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  return base + sep + trimmed.replace(/^[\\/]+/, '');
}

function worktreeCreateIntent(form, root) {
  const intent = { action: 'create', name: String(form.name || '').trim() };
  const base = String(form.base || '').trim();
  const branch = String(form.branch || '').trim();
  const path = worktreeDestination(root, form.path);
  if (base) intent.base = base;
  if (branch) intent.branch = branch;
  if (path) intent.path = path;
  if (form.existing) intent.existing_branch = true;
  if (form.carry) intent.carry = true;
  return { intent, fork: Boolean(form.fork) };
}

function worktreeRestoreIntent(path, choice) {
  const intent = { action: 'restore', path };
  if (choice.mode === 'tip') intent.accept_branch_tip = true;
  else {
    intent.at_removed_head = true;
    const branch = String(choice.branch || '').trim();
    if (branch) intent.branch = branch;
  }
  return intent;
}

function worktreeApplyBody(operationId, intent, preview) {
  return { operationId, intent, confirmation: preview.confirmation };
}

function worktreeConfirmAttempt(pending) {
  const operationId = pending.operationId || globalThis.crypto.randomUUID();
  return {
    operationId,
    body: worktreeApplyBody(operationId, pending.intent, pending.preview),
    pending: { ...pending, operationId },
  };
}

function worktreeMustConfirmTrust(error) {
  return error?.presentation?.key === 'host.project_untrusted';
}

function worktreeMountPlan(error, confirmed) {
  if (!worktreeMustConfirmTrust(error)) return { confirm: false, trust: false };
  if (!confirmed) return { confirm: true, trust: false, stopped: true };
  return { confirm: true, trust: true };
}

function worktreeNeedsRestoreChoice(error) {
  return WORKTREE_RESTORE_CHOICE.has(error?.presentation?.key);
}

function worktreeReviewKey(intent) {
  if (intent.action === 'remove') return 'remove_review';
  if (intent.action === 'restore') return 'restore_review';
  return intent.carry ? 'carry_review' : 'clean_review';
}

function worktreeMessage(key, args) {
  return CLATI18n.msg(key.includes('.') ? key : 'worktree.' + key, args);
}

function worktreeButton(key, run, kind = 'ghost') {
  const button = el('button', kind, () => worktreeMessage(key));
  button.type = 'button';
  button.onclick = () => void run();
  return button;
}

function worktreeActions(buttons) {
  const row = el('div', 'worktree-actions');
  for (const button of buttons) row.append(button);
  return row;
}

function worktreeField(name, key, value) {
  const label = el('label', 'worktree-field');
  const input = document.createElement('input');
  input.type = 'text';
  input.name = name;
  input.autocomplete = 'off';
  input.value = value || '';
  label.append(el('span', '', () => worktreeMessage(key)), input);
  return label;
}

function worktreeCheck(name, key, checked) {
  const label = el('label', 'checkbox-row');
  const input = document.createElement('input');
  input.type = 'checkbox';
  input.name = name;
  input.checked = Boolean(checked);
  label.append(input, el('span', '', () => worktreeMessage(key)));
  return label;
}

function readWorktreeForm(form) {
  return {
    name: form.elements.name.value,
    base: form.elements.base.value,
    branch: form.elements.branch.value,
    path: form.elements.path.value,
    existing: form.elements.existing_branch.checked,
    carry: form.elements.carry.checked,
    fork: form.elements.fork.checked,
  };
}

function createWorktreeHost(options) {
  const host = {
    call: options.call || ((method, params) => rpc(method, params)),
    rootPath: options.root || '',
    sessionId: options.sessionId || null,
    fork: Boolean(options.fork),
    preset: options.preset || (options.fork ? 'create' : 'list'),
    token: 0,
    onClose: null,
    connected: () => Boolean(host.body?.isConnected),
    show() {
      host.token += 1;
      host.status.hidden = true;
      host.body.replaceChildren();
    },
    fail(error) {
      host.status.hidden = false;
      CLATI18n.bind(host.status, 'textContent', () => error?.message || worktreeMessage('dev.failed'));
    },
  };
  return host;
}

function openWorktreeDialog(options = {}) {
  const host = createWorktreeHost({
    ...options,
    root: options.root || state.workbench?.project?.root || '',
    sessionId: options.sessionId || state.sessionId || null,
  });
  const root = el('div', 'worktree-panel');
  host.status = el('p', 'error');
  host.status.hidden = true;
  host.body = el('div', 'worktree-body');
  root.append(host.status, host.body);
  const done = CLATDialog.panel(() => worktreeMessage('title'), root);
  void done.then(() => { host.token += 1; host.onClose?.(); });
  if (host.preset === 'create') renderWorktreeCreate(host);
  else void renderWorktreeList(host);
  return done;
}

function worktreeRowTitle(row) {
  const marks = ['current', 'main', 'removed', 'missing', 'running', 'dirty'].filter(mark => row[mark]);
  const name = row.branch || row.path || '';
  return () => [name, ...marks.map(mark => worktreeMessage(mark))].filter(Boolean).join(' · ');
}

function worktreeRow(host, row) {
  const line = el('div', 'worktree-row');
  const copy = el('p');
  copy.append(el('strong', '', worktreeRowTitle(row)), el('small', '', row.path || ''));
  line.append(copy);
  for (const action of worktreeRowActions(row)) {
    const key = action === 'open' ? 'open_or_restore' : action;
    line.append(worktreeButton(key, () => runWorktreeRow(host, row, action)));
  }
  return line;
}

async function renderWorktreeList(host) {
  host.show();
  const token = host.token;
  const list = el('div', 'worktree-list');
  host.body.append(el('p', 'settings-note', () => worktreeMessage('description')), list);
  host.body.append(worktreeActions([worktreeButton('new', () => renderWorktreeCreate(host), 'primary')]));
  try {
    const value = await host.call('git.worktree.list', {});
    if (token !== host.token || !host.connected()) return;
    const rows = value.trees || [];
    list.replaceChildren(...(rows.length ? rows.map(row => worktreeRow(host, row)) : [el('p', '', () => worktreeMessage('no_matches'))]));
  } catch (error) {
    if (token === host.token && host.connected()) host.fail(error);
  }
}

function renderWorktreeCreate(host, draft = {}) {
  host.show();
  const form = el('form', 'worktree-form');
  form.append(
    worktreeField('name', 'name', draft.name),
    worktreeField('base', 'base', draft.base),
    worktreeField('branch', 'branch', draft.branch),
    worktreeField('path', 'path', draft.path),
    worktreeCheck('existing_branch', 'existing_branch', draft.existing),
    worktreeCheck('carry', 'carry', draft.carry),
    worktreeCheck('fork', 'fork', draft.fork ?? host.fork),
  );
  form.addEventListener('submit', event => submitWorktreeCreate(host, form, event));
  host.body.append(form, worktreeActions([
    worktreeButton('common.cancel', () => renderWorktreeList(host)),
    worktreeButton('common.apply', () => form.requestSubmit(), 'primary'),
  ]));
}

function submitWorktreeCreate(host, form, event) {
  event.preventDefault();
  const draft = readWorktreeForm(form);
  if (!draft.name.trim()) return host.fail({ message: worktreeMessage('invalid_name') });
  const built = worktreeCreateIntent(draft, host.rootPath);
  if (worktreeForkBlocked(built.fork, host.sessionId)) {
    return host.fail({ message: worktreeMessage('fork_no_turn') });
  }
  void previewWorktree(host, built.intent, built.fork, draft);
}

async function runWorktreeRow(host, row, action) {
  try {
    if (action === 'open') return await finishWorktree(host, { action: 'open', path: row.path }, false);
    const intent = action === 'remove'
      ? { action: 'remove', path: row.path }
      : { action: 'restore', path: row.path };
    await previewWorktree(host, intent, false);
  } catch (error) {
    if (host.connected()) host.fail(error);
  }
}

async function previewWorktree(host, intent, fork, draft) {
  const token = host.token;
  try {
    const preview = await host.call('git.worktree.preview', intent);
    if (worktreeStale(host, token)) return;
    renderWorktreeConfirm(host, { intent, preview, fork, draft });
  } catch (error) {
    if (worktreeStale(host, token)) return;
    if (intent.action === 'restore' && worktreeNeedsRestoreChoice(error)) {
      renderWorktreeRestore(host, intent.path, error);
      return;
    }
    host.fail(error);
  }
}

function renderWorktreeConfirm(host, pending) {
  host.show();
  const attempt = worktreeConfirmAttempt(pending);
  host.body.append(el('p', '', () => worktreeMessage(worktreeReviewKey(pending.intent))));
  host.body.append(el('p', 'settings-note', () => worktreeMessage('preview', {
    branch: pending.preview.branch || '',
    head: pending.preview.head || '',
    path: pending.preview.path || '',
  })));
  const files = pending.preview.files || [];
  if (files.length) host.body.append(el('pre', 'worktree-files', files.join('\n')));
  if (pending.fork) host.body.append(el('p', '', () => worktreeMessage('fork_review', { session: host.sessionId || '' })));
  else if (pending.intent.action === 'create') host.body.append(el('p', '', () => worktreeMessage('new_conversation')));
  host.body.append(worktreeActions([
    worktreeButton('common.cancel', () => pending.draft ? renderWorktreeCreate(host, pending.draft) : renderWorktreeList(host)),
    worktreeButton('common.confirm', () => submitWorktree(host, attempt), 'primary'),
  ]));
}

async function submitWorktree(host, attempt) {
  const token = host.token;
  if (worktreeForkBlocked(attempt.pending.fork, host.sessionId)) {
    return host.fail({ message: worktreeMessage('fork_no_turn') });
  }
  let result;
  try {
    result = await host.call('git.worktree.apply', attempt.body);
  } catch (error) {
    if (worktreeStale(host, token)) return;
    if (attempt.pending.intent.action === 'restore' && worktreeNeedsRestoreChoice(error)) {
      renderWorktreeRestore(host, attempt.pending.intent.path, error);
      return;
    }
    renderWorktreeConfirm(host, attempt.pending);
    host.fail(error);
    return;
  }
  if (attempt.pending.intent.action === 'remove') {
    if (!worktreeStale(host, token)) await renderWorktreeList(host);
    return;
  }
  await finishWorktree(host, result, attempt.pending.fork);
}

function renderWorktreeRestore(host, path, error) {
  host.show();
  host.fail(error);
  const changed = error.presentation?.key === 'worktree.restore_changed';
  const form = el('form', 'worktree-form');
  form.append(worktreeField('branch', 'branch', ''));
  form.addEventListener('submit', event => submitWorktreeRestore(host, form, path, changed, event));
  const hint = changed ? 'restore_choice_both' : 'restore_choice_historical';
  host.body.append(el('p', '', () => worktreeMessage(hint)), form, worktreeActions([
    worktreeButton('common.cancel', () => renderWorktreeList(host)),
    worktreeButton('common.apply', () => form.requestSubmit(), 'primary'),
  ]));
}

function submitWorktreeRestore(host, form, path, changed, event) {
  event.preventDefault();
  const branch = form.elements.branch.value;
  const tip = changed && !branch.trim();
  if (!tip && !branch.trim()) return host.fail({ message: worktreeMessage('invalid_branch') });
  void previewWorktree(host, worktreeRestoreIntent(path, { mode: tip ? 'tip' : 'saved', branch }), false);
}

function askWorktreeTrust(host, message) {
  return new Promise(resolve => {
    let settled = false;
    const finish = value => { if (!settled) { settled = true; host.onClose = null; resolve(value); } };
    host.onClose = () => finish(false);
    host.show();
    host.body.append(el('p', '', message), worktreeActions([
      worktreeButton('common.cancel', () => { finish(false); void renderWorktreeList(host); }),
      worktreeButton('common.confirm', () => finish(true), 'primary'),
    ]));
  });
}

async function mountWorktree(host, root) {
  try {
    return await rpc('workspace.open', { root, trust: false });
  } catch (error) {
    const plan = worktreeMountPlan(error, false);
    if (!plan.confirm || !host.connected()) throw error;
    const confirmed = await askWorktreeTrust(host, error.message);
    const retry = worktreeMountPlan(error, confirmed);
    if (!retry.trust || !host.connected()) return null;
    return rpc('workspace.open', { root, trust: true });
  }
}

async function postWorkspace(prefix, method, params) {
  const response = await fetch(prefix + '/api/' + method, {
    method: 'POST',
    headers: { ...authHeaders(), 'Content-Type': 'application/json' },
    body: JSON.stringify(params || {}),
  });
  const body = await response.json().catch(() => null);
  if (!body || body.ok !== true) {
    const raw = body?.error?.message || worktreeMessage('dev.failed');
    const error = CLATI18n.error(CLATI18n.view(() => CLATI18n.present(body?.error?.presentation, raw)));
    error.presentation = body?.error?.presentation;
    throw error;
  }
  return body.value;
}

function worktreeUnopenedKey(action) {
  if (action === 'create') return 'created_unopened';
  if (action === 'restore') return 'restored_unopened';
  return 'open_failed';
}

async function reportUnopened(host, result, error) {
  if (!host.connected()) return;
  const detail = error?.message || '';
  await renderWorktreeList(host);
  if (!host.connected()) return;
  const message = worktreeMessage(worktreeUnopenedKey(result.action));
  host.fail({ message: detail ? message + ' ' + detail : message });
}

async function finishWorktree(host, result, fork) {
  const path = result.path;
  if (!path) return host.fail({ message: worktreeMessage('invalid_result') });
  try {
    const opened = await mountWorktree(host, path);
    if (!opened) return reportUnopened(host, result, null);
    const prefix = opened.id && opened.id !== 'default' ? '/workspace/' + opened.id : '';
    if (result.action === 'create' && fork) {
      host.forkChild = host.forkChild || globalThis.crypto.randomUUID();
      await rpc('session.fork_worktree', { source: host.sessionId, child: host.forkChild, path });
      await postWorkspace(prefix, 'session.switch', { id: host.forkChild });
    } else if (result.action === 'create') {
      await postWorkspace(prefix, 'session.new', {});
    }
    if (!host.connected()) return reportUnopened(host, result, null);
    await context.openProject({ route_id: opened.id, root: path });
  } catch (error) {
    await reportUnopened(host, result, error);
  }
}
