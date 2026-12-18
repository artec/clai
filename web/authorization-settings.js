let authorizationSettings = null;
const authorizationText = (key, args) => CLATI18n.msg('authorization.' + key, args);

function authorizationButton(key, action, icon, primary = false) {
  const button = el('button', primary ? 'primary' : 'secondary');
  button.type = 'button';
  button.dataset.action = key;
  if (icon) button.append(svgIcon(icon));
  button.append(el('span', '', () => authorizationText(key)));
  if (action) button.onclick = action;
  return button;
}

function authorizationCard(provider, icon) {
  const card = el('section', 'settings-card authorization-card');
  card.dataset.provider = provider;
  const title = el('h4', '', () => authorizationText(provider));
  title.id = 'authorization-title-' + provider;
  card.setAttribute('aria-labelledby', title.id);
  const head = el('header', 'authorization-card-head');
  const identity = el('div', 'authorization-identity'), copy = el('div');
  const mark = el('span', 'authorization-mark');
  mark.append(svgIcon(icon));
  copy.append(title, el('p', '', () => authorizationText(provider + '_method')));
  identity.append(mark, copy);
  const state = el('span', 'authorization-state');
  state.setAttribute('role', 'status');
  head.append(identity, state);
  const details = el('div', 'authorization-details');
  const quota = el('div', 'authorization-quota'), actions = el('div', 'settings-row-actions');
  details.append(quota, actions);
  const message = el('p', 'authorization-message');
  message.setAttribute('role', 'status');
  card.append(head, details, message);
  return { card, state, quota, actions, message };
}

function authorizationTimestamp(instant) {
  const date = new Date(instant);
  return Number.isFinite(date.getTime()) ? date.toLocaleString(CLATI18n.locale) : '';
}

function authorizationQuota(row, view) {
  row.replaceChildren();
  if (!view?.configured) return;
  // 火山卡读数由 Host 跟随活动入口下发（选哪个套餐显示哪个，2026-12-05）。
  const { allowance, refreshing } = view;
  // Reclaimed is the plan-lifecycle answer with no usage rows (Host
  // status "reclaimed": reclaimed or never subscribed — the wire cannot
  // tell them apart): an honest "no active subscription" line, never the
  // misleading "temporarily unavailable" read-failure wording.
  if (allowance?.status === 'reclaimed') {
    row.append(el('p', '', () => authorizationText('plan_reclaimed')));
    return;
  }
  const windows = (allowance?.items || []).filter(item => item.kind === 'quota' && Number.isFinite(Number(item.value)));
  if (!windows.length) {
    const key = refreshing ? 'checking_quota' : 'quota_unavailable';
    row.append(el('p', '', () => authorizationText(key)));
    return;
  }
  for (const item of windows) {
    const line = el('div', 'authorization-quota-window');
    const meter = el('progress');
    meter.max = 100;
    meter.value = Number(item.value);
    const name = () => railWindowLabel(Number(item.window_hours), railText);
    const amount = () => (meter.value / 100).toLocaleString(CLATI18n.locale, {
      style: 'percent', maximumFractionDigits: 2, minimumFractionDigits: 0,
    });
    CLATI18n.attribute(meter, 'aria-label', name);
    line.append(el('span', '', name), meter, el('strong', '', amount));
    if (item.reset_at && authorizationTimestamp(item.reset_at)) {
      line.append(el('small', '', () => authorizationText('reset_at', { time: authorizationTimestamp(item.reset_at) })));
    }
    row.append(line);
  }
  if (allowance.updated_at && authorizationTimestamp(allowance.updated_at)) {
    row.append(el('small', '', () => authorizationText(refreshing ? 'checking_quota' : 'quota_updated', {
      time: authorizationTimestamp(allowance.updated_at),
    })));
  }
}

/// Console providers whose authorization is a pasted account key pair
/// (cloud Access Key style) rather than a browser login.
const KEY_PROVIDERS = {
  tencent: {
    fields: ['tencent_secret_id', 'tencent_secret_key'],
    rpc: 'quota.tencent.key',
    params: values => ({ secret_id: values[0], secret_key: values[1] }),
  },
  volcengine: {
    fields: ['volcengine_access_key', 'volcengine_secret_key'],
    rpc: 'quota.volcengine.key',
    params: values => ({ access_key_id: values[0], secret_access_key: values[1] }),
  },
};

function keyCredentialForm(provider, save, close) {
  const config = KEY_PROVIDERS[provider];
  const form = el('form', 'authorization-credentials');
  form.hidden = true;
  form.autocomplete = 'off';
  function field(key) {
    const input = el('input');
    input.type = 'password';
    input.required = true;
    input.maxLength = 256;
    input.autocomplete = 'off';
    input.spellcheck = false;
    const label = el('label');
    label.append(el('span', '', () => railText(key)), input);
    form.append(label);
    return input;
  }
  const inputs = config.fields.map(field);
  const submit = authorizationButton('save_key', null, null, true);
  submit.type = 'submit';
  const cancel = authorizationButton('cancel', close);
  const actions = el('div', 'settings-row-actions');
  actions.append(cancel, submit);
  form.append(actions);
  form.onsubmit = event => {
    event.preventDefault();
    void save(config.params(inputs.map(input => input.value)));
  };
  return { form, first: inputs[0], submit, cancel };
}

function installAuthorizationSettings() {
  const page = dom['settings-dialog'];
  const panel = page.querySelector('[data-settings-panel=authorizations]');
  const qianwen = authorizationCard('qianwen', 'sparkles');
  const bailian = authorizationCard('bailian', 'alibaba-cloud');
  const tencent = authorizationCard('tencent', 'cloud');
  const volcengine = authorizationCard('volcengine', 'flame');
  const cards = { qianwen, bailian, tencent, volcengine };
  let snapshot = null, timer, epoch = 0, request = 0, mutating = false, refreshing = false;
  const loginUrls = { qianwen: null, bailian: null };
  const errors = {};
  const mobile = matchMedia('(max-width: 760px)');
  const active = () => context.isActive() && pageIsOpen(page) && !panel.hidden
    && (!mobile.matches || page.dataset.detail === 'true');

  function closeKeyForm(provider, restoreFocus = false) {
    const entry = cards[provider];
    entry.credential.form.reset();
    entry.credential.form.hidden = true;
    paint();
    if (restoreFocus) entry.primary.focus();
  }

  for (const provider of Object.keys(KEY_PROVIDERS)) {
    const entry = cards[provider];
    entry.credential = keyCredentialForm(
      provider, params => saveKey(provider, params), () => closeKeyForm(provider, true),
    );
    entry.card.append(entry.credential.form);
  }
  const refreshAll = authorizationButton('refresh_all', () => void refresh(true), 'refresh');
  const toolbar = el('div', 'authorization-toolbar');
  const feedback = el('p', 'authorization-message');
  feedback.setAttribute('role', 'status');
  toolbar.append(feedback, refreshAll);

  for (const provider of ['qianwen', 'bailian']) {
    const row = cards[provider];
    row.primary = authorizationButton('sign_in', () => void startLogin(provider), null, true);
    row.open = authorizationButton('open_login', () => void openLogin(provider), 'open', true);
    row.cancel = authorizationButton('cancel_login', () => void cancelLogin(provider));
  }
  for (const provider of Object.keys(KEY_PROVIDERS)) {
    cards[provider].primary = authorizationButton('add_key', () => showKeyForm(provider), null, true);
  }
  for (const [provider, row] of Object.entries(cards)) {
    row.remove = authorizationButton('remove', () => void remove(provider), 'trash');
    row.actions.append(row.remove, row.primary);
  }
  qianwen.actions.append(qianwen.cancel, qianwen.open);
  bailian.actions.append(bailian.cancel, bailian.open);
  panel.append(toolbar, ...Object.values(cards).map(row => row.card));

  function showKeyForm(provider) {
    if (!active() || mutating) return;
    delete errors[provider];
    panel.querySelector('.secret-cleared-note')?.remove();
    cards[provider].credential.form.hidden = false;
    paint();
    cards[provider].credential.first.focus();
  }

  function label(button, key) {
    CLATI18n.bind(button.querySelector('span'), 'textContent', () => authorizationText(key));
  }

  function paintCard(provider, row) {
    const view = snapshot?.providers.find(item => item.provider === provider);
    const keyed = Boolean(KEY_PROVIDERS[provider]);
    const phase = keyed ? null : provider === 'qianwen' ? snapshot?.qianwen_login : snapshot?.bailian_login;
    const waiting = phase === 'starting' || phase === 'pending';
    const configured = Boolean(view?.configured);
    const key = !view ? 'loading' : waiting ? 'awaiting_approval'
      : !configured ? 'disconnected' : view.allowance?.status === 'needs_auth' ? 'reauthorize'
        : keyed ? 'key_saved' : 'connected';
    row.state.dataset.state = key;
    CLATI18n.bind(row.state, 'textContent', () => view || !errors.refresh ? authorizationText(key) : '');
    authorizationQuota(row.quota, view);
    row.remove.hidden = !configured || waiting || (keyed && !row.credential.form.hidden);
    row.primary.hidden = keyed ? !row.credential.form.hidden : Boolean(waiting && loginUrls[provider]);
    row.primary.disabled = mutating || !view || phase === 'starting';
    row.remove.disabled = mutating;
    if (keyed) {
      label(row.primary, configured ? 'replace_key' : 'add_key');
    } else {
      label(row.primary, waiting ? 'continue_login' : configured ? 'sign_in_again' : 'sign_in');
      row.open.hidden = !waiting || !loginUrls[provider];
      row.open.disabled = mutating;
      row.cancel.hidden = !waiting;
      row.cancel.disabled = mutating;
    }
    const outcome = ['expired', 'denied', 'failed'].includes(phase) ? 'login_' + phase : null;
    const message = errors[provider] || outcome;
    row.message.dataset.error = String(Boolean(message));
    CLATI18n.bind(row.message, 'textContent', () => message ? authorizationText(message)
      : waiting ? authorizationText('approve_in_browser')
      : view?.configured_at && authorizationTimestamp(view.configured_at)
        ? authorizationText('configured_at', { time: authorizationTimestamp(view.configured_at) }) : '');
  }

  function paint() {
    refreshAll.disabled = refreshing || mutating || Boolean(snapshot?.providers.some(row => row.refreshing));
    for (const provider of Object.keys(KEY_PROVIDERS)) {
      const credential = cards[provider].credential;
      credential.submit.disabled = credential.cancel.disabled = mutating;
    }
    for (const [provider, row] of Object.entries(cards)) paintCard(provider, row);
    feedback.dataset.error = String(Boolean(errors.refresh));
    CLATI18n.bind(feedback, 'textContent', () => errors.refresh ? authorizationText(errors.refresh) : '');
  }

  async function refresh(force = false) {
    if (!active()) return;
    clearTimeout(timer);
    const issued = ++request;
    const current = () => active() && issued === request;
    refreshing = force;
    delete errors.refresh;
    if (force) paint();
    try {
      const value = await rpc('quota.authorizations.get', force ? { refresh: true } : {});
      if (!current()) return;
      snapshot = value;
      if (value.qianwen_login !== 'pending') loginUrls.qianwen = null;
      if (value.bailian_login !== 'pending') loginUrls.bailian = null;
      if (['starting', 'pending'].includes(value.qianwen_login)
        || ['starting', 'pending'].includes(value.bailian_login)
        || value.providers.some(row => row.refreshing)) {
        timer = setTimeout(() => void refresh(), 1000);
      }
    } catch {
      if (current()) errors.refresh = 'load_failed';
    } finally {
      if (current()) {
        refreshing = false;
        paint();
      }
    }
  }

  async function mutate(provider, failure, action) {
    if (!active() || mutating) return;
    clearTimeout(timer);
    request++;
    refreshing = false;
    mutating = true;
    const started = epoch;
    const current = () => active() && epoch === started;
    delete errors[provider];
    paint();
    try {
      await action(current);
    } catch {
      if (current()) errors[provider] = failure;
    } finally {
      mutating = false;
      if (active()) {
        paint();
        await refresh();
      }
    }
  }

  async function startLogin(provider = 'qianwen') {
    await mutate(provider, 'login_failed', async current => {
      const view = await rpc('quota.console.login', { provider });
      if (!current()) return;
      loginUrls[provider] = view.url;
      if (globalThis.CLATDesktop?.openInBrowser) await openLogin(provider);
    });
    if (active() && loginUrls[provider]) cards[provider].open.focus();
  }

  async function openLogin(provider = 'qianwen') {
    const url = loginUrls[provider];
    if (!url) return;
    const started = epoch;
    try { await openMarkdownUrl(url); }
    catch { if (active() && epoch === started) { errors[provider] = 'open_failed'; paint(); } }
  }

  async function cancelLogin(provider = 'qianwen') {
    const started = epoch;
    await mutate(provider, 'action_failed', async current => {
      await rpc('quota.console.cancel', { provider });
      if (current()) loginUrls[provider] = null;
    });
    if (active() && epoch === started) cards[provider].primary.focus();
  }

  async function saveKey(provider, params) {
    const started = epoch;
    await mutate(provider, 'save_failed', async current => {
      await rpc(KEY_PROVIDERS[provider].rpc, params);
      if (current()) closeKeyForm(provider);
    });
    if (active() && epoch === started && cards[provider].credential.form.hidden) cards[provider].primary.focus();
  }

  async function remove(provider) {
    const started = epoch;
    const name = authorizationText(provider);
    if (!await CLATDialog.confirm(authorizationText('remove_confirm', { provider: name }))) return;
    if (!active() || epoch !== started) return;
    await mutate(provider, 'action_failed', async () => { await rpc('quota.authorizations.remove', { provider }); });
    if (active() && epoch === started) cards[provider].primary.focus();
  }

  function leave() {
    epoch++;
    request++;
    clearTimeout(timer);
    loginUrls.qianwen = null;
    loginUrls.bailian = null;
    refreshing = false;
    for (const provider of Object.keys(KEY_PROVIDERS)) {
      cards[provider].credential.form.reset();
      cards[provider].credential.form.hidden = true;
    }
    for (const key of Object.keys(errors)) delete errors[key];
  }

  page.addEventListener('clat:settings-leave', leave);
  new MutationObserver(() => {
    if (mobile.matches && !page.dataset.detail && !panel.hidden) leave();
  }).observe(page, { attributes: true, attributeFilter: ['data-detail'] });
  for (const event of ['clat:page-enter', 'clat:authorizations-enter']) {
    page.addEventListener(event, () => { if (active() && !mutating) void refresh(); });
  }
  window.addEventListener('clat:project-activated', () => {
    if (active()) { if (!mutating) void refresh(); }
    else leave();
  });
  paint();
  return {
    open(provider) {
      openSettings('authorizations');
      if (!active()) return;
      if (KEY_PROVIDERS[provider]) showKeyForm(provider);
      else if (provider === 'qianwen' || provider === 'bailian') void startLogin(provider);
    },
  };
}
