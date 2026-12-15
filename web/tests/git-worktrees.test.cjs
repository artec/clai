const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync('web/development/git-worktrees.js', 'utf8');
let issued = 0;
const context = { crypto: { randomUUID: () => 'operation-' + ++issued } };
context.globalThis = context;
vm.createContext(context);
vm.runInContext(source, context);
const local = value => JSON.parse(JSON.stringify(value));

test('a worktree row offers only the actions its state allows', () => {
  const {worktreeRowActions} = context;
  assert.deepEqual(local(worktreeRowActions({current: true, managed: true})), []);
  assert.deepEqual(local(worktreeRowActions({managed: true, running: true})), ['open']);
  assert.deepEqual(local(worktreeRowActions({managed: false})), ['open']);
  assert.deepEqual(local(worktreeRowActions({managed: true})), ['open', 'remove']);
  assert.deepEqual(local(worktreeRowActions({removed: true, managed: true})), ['restore']);
  assert.deepEqual(local(worktreeRowActions({missing: true, managed: true})), []);
  assert.deepEqual(local(worktreeRowActions({bare: true, managed: true})), ['remove']);
});

test('create intent keeps the entered fields and leaves fork out of the git request', () => {
  const built = context.worktreeCreateIntent({
    name: ' feature ', base: 'main', branch: '', path: 'feature',
    existing: true, carry: true, fork: true,
  }, '/work/clat');
  assert.equal(built.fork, true);
  assert.deepEqual(local(built.intent), {
    action: 'create', name: 'feature', base: 'main', path: '/work/clat/feature',
    existing_branch: true, carry: true,
  });
  assert.equal(context.worktreeDestination('/work/clat', ' /abs '), '/abs');
  assert.equal(context.worktreeDestination('C:\\work\\clat', 'feature'), 'C:\\work\\clat\\feature');
});

test('confirming again reuses the operation id and the preview confirmation', () => {
  const preview = { confirmation: 'digest', path: '/work/clat-worktrees/feature' };
  const intent = { action: 'create', name: 'feature' };
  const first = context.worktreeConfirmAttempt({ intent, preview, fork: true });
  const second = context.worktreeConfirmAttempt(first.pending);
  assert.equal(first.operationId, 'operation-1');
  assert.equal(second.operationId, first.operationId);
  assert.equal(second.body.confirmation, 'digest');
  assert.deepEqual(local(second.body.intent), intent);
});

test('an untrusted destination is opened with trust only after confirmation', () => {
  const untrusted = { presentation: { key: 'host.project_untrusted' } };
  assert.deepEqual(local(context.worktreeMountPlan(untrusted, false)), { confirm: true, trust: false, stopped: true });
  assert.deepEqual(local(context.worktreeMountPlan(untrusted, true)), { confirm: true, trust: true });
  assert.deepEqual(local(context.worktreeMountPlan({ presentation: { key: 'worktree.not_found' } }, true)), {
    confirm: false, trust: false,
  });
});

test('restore offers the saved commit or the current branch tip', () => {
  const path = '/work/clat-worktrees/feature';
  assert.equal(context.worktreeNeedsRestoreChoice({ presentation: { key: 'worktree.restore_changed' } }), true);
  assert.equal(context.worktreeNeedsRestoreChoice({ presentation: { key: 'worktree.branch_missing' } }), true);
  assert.equal(context.worktreeNeedsRestoreChoice({ presentation: { key: 'worktree.remove_dirty' } }), false);
  assert.deepEqual(local(context.worktreeRestoreIntent(path, { mode: 'tip' })), {
    action: 'restore', path, accept_branch_tip: true,
  });
  assert.deepEqual(local(context.worktreeRestoreIntent(path, { mode: 'saved', branch: ' recovered ' })), {
    action: 'restore', path, at_removed_head: true, branch: 'recovered',
  });
});

function panelHost(extra = {}) {
  const host = context.createWorktreeHost({ sessionId: 'session-1', root: '/work/clat', ...extra });
  host.status = { hidden: true };
  host.body = { isConnected: true, replaceChildren() {}, append() {} };
  host.fail = error => { host.failure = error?.message || ''; };
  return host;
}

test('creating a forked worktree mounts and trusts the directory before forking the session', async () => {
  const calls = [];
  context.CLATI18n = { msg: key => key, bind() {}, error(message) { return new Error(String(message)); }, view: value => value, present: (_presentation, raw) => raw };
  context.rpc = async (method, params) => {
    calls.push(method);
    if (method === 'workspace.open') return { id: 'route-1' };
    if (method === 'session.fork_worktree') return { session_id: params.child };
    throw new Error(method);
  };
  context.authHeaders = () => ({});
  context.fetch = async (url, init) => {
    calls.push(url + ' ' + JSON.parse(init.body).id);
    return { json: async () => ({ ok: true, value: {} }) };
  };
  context.context = { openProject: async () => { calls.push('context.openProject'); } };
  const host = panelHost();
  await context.finishWorktree(host, { action: 'create', path: '/work/clat-worktrees/feature' }, true);
  assert.deepEqual(calls, [
    'workspace.open',
    'session.fork_worktree',
    '/workspace/route-1/api/session.switch operation-' + (issued),
    'context.openProject',
  ]);
  assert.ok(calls.indexOf('workspace.open') < calls.indexOf('session.fork_worktree'));
});

test('a preview that arrives after the user leaves does not replace the current form', async () => {
  let release;
  const host = panelHost({
    call: () => new Promise(resolve => { release = resolve; }),
  });
  let replaced = 0;
  host.body.replaceChildren = () => { replaced += 1; };
  const pending = context.previewWorktree(host, { action: 'remove', path: '/repo/alpha' }, false);
  host.show();
  release({ confirmation: 'digest', path: '/repo/alpha', branch: 'alpha', head: 'abc' });
  await pending;
  assert.equal(replaced, 1);
});

test('forking without a session fails before the worktree is created', async () => {
  const calls = [];
  const host = panelHost();
  host.sessionId = null;
  host.call = async () => { calls.push('apply'); return {}; };
  await context.submitWorktree(host, {
    body: { operationId: 'kept', intent: { action: 'create', name: 'feature' }, confirmation: 'digest' },
    pending: { intent: { action: 'create', name: 'feature' }, fork: true, preview: { confirmation: 'digest' } },
  });
  assert.deepEqual(calls, []);
  assert.equal(host.failure, 'worktree.fork_no_turn');
});

test('a created worktree that cannot be opened is reported on the list', async () => {
  context.el = () => ({ append() {}, addEventListener() {} });
  context.rpc = async (method) => {
    if (method === 'workspace.open') {
      const error = new Error('disk');
      error.presentation = { key: 'host.project_unavailable' };
      throw error;
    }
    throw new Error(method);
  };
  const host = panelHost();
  let listed = 0;
  host.call = async method => {
    if (method === 'git.worktree.list') { listed += 1; return { trees: [] }; }
    throw new Error(method);
  };
  await context.finishWorktree(host, { action: 'create', path: '/work/clat-worktrees/feature' }, false);
  assert.equal(listed, 1);
  assert.match(host.failure, /worktree\.created_unopened/);
});
