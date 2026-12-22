/* Built-in routes come from the same Host catalog as TUI, never a second model table. */
const SAVED_KEY_MASK = '**********';
const revealedKeys = new WeakMap();
const settingsPresetRows = new Map();
const settingsPresetEntries = new Map([
  ['Qwen Token Plan', { field: 'qwen_entry', values: ['aliyun', 'qianwen'] }],
  ['GLM Coding Plan', { field: 'glm_entry', values: ['bigmodel', 'zai'] }],
  ['MiniMax M Plan', { field: 'minimax_entry', values: ['cn', 'io'] }],
  ['VA Token Plan', { field: 'va_entry', values: ['coding', 'agent'] }],
]);

function renderSettingsPresets(view) {
  const host = modelField('presets');
  if (!host) return;
  const groups = new Map();
  for (const preset of view.presets || []) {
    if (!groups.has(preset.vendor)) groups.set(preset.vendor, []);
    groups.get(preset.vendor).push(preset);
  }
  for (const [vendor, presets] of groups) {
    let row = settingsPresetRows.get(vendor);
    if (!row) { row = settingsPresetRow(vendor); settingsPresetRows.set(vendor, row); host.append(row.element); }
    // 档位可见性（2026-11-28）：Kimi 档位切换后 Host 名单变化，每次
    // 渲染按当前名单重建选项；被隐藏的未保存选择回落活动/默认预设。
    const previous = row.select.value;
    let restored = false;
    while (row.select.firstChild) row.select.removeChild(row.select.firstChild);
    for (const preset of presets) {
      const option = el('option', '', modelCapabilityName(preset.name, preset.image_input));
      option.value = preset.id;
      if (preset.id === previous) restored = true;
      row.select.append(option);
    }
    if (restored) row.select.value = previous; else row.edited = false;
    const active = !view.active_profile && presets.some(preset => preset.id === view.current.preset);
    row.element.classList.toggle('is-current', active);
    row.active.hidden = !active;
    if (!row.edited && active) row.select.value = view.current.preset;
    row.entry?.sync(view);
    row.keys?.sync(view);
    if (row.tier && !row.tierPending) {
      const currentTier = vendor === 'Kimi Coding Plan'
        ? (view.kimi_tier === 'pro' ? 'pro' : 'plus')
        : (view.hy_tier === 'common' ? 'common' : 'hy');
      for (const radio of row.tier.querySelectorAll('input')) radio.checked = radio.value === currentTier;
    }
  }
  for (const [vendor, row] of settingsPresetRows) if (!groups.has(vendor)) { row.element.remove(); settingsPresetRows.delete(vendor); }
}

function settingsPresetEntry(choice, active, key, apply) {
  const group = el('div', 'model-vendor-entry');
  group.setAttribute('role', 'radiogroup');
  CLATI18n.attribute(group, 'aria-label', () => settingsUi(choice.field));
  const radios = choice.values.map(value => {
    const label = el('label'), radio = el('input');
    radio.type = 'radio'; radio.name = choice.field; radio.value = value;
    label.append(radio, el('span', '', () => settingsUi(choice.field + '_' + value)));
    group.append(label);
    return radio;
  });
  let current = choice.values[0], pending = null, notify = () => {};
  const paint = () => { for (const radio of radios) radio.checked = radio.value === (pending ?? current); };
  const disable = disabled => { for (const radio of radios) radio.disabled = disabled; };
  const clear = () => { pending = null; paint(); };
  paint();
  group.addEventListener('change', event => {
    if (!radios.includes(event.target) || event.target.disabled) return;
    const requested = event.target.value;
    pending = requested;
    notify();
    if (active.hidden) return;
    disable(true);
    void modelAction(apply, async () => {
      const submittedKey = presetKeyDraft(key);
      const params = { entry: requested };
      if (submittedKey) params.api_key = submittedKey;
      await rpc('model.preset.entry', params);
      current = requested;
      if (submittedKey && key.value === submittedKey) key.value = '';
    }).finally(() => { clear(); disable(false); });
  });
  return {
    group, disable, clear,
    get pending() { return pending; },
    displayed() { return pending ?? current; },
    onPending(fn) { notify = fn; },
    sync(view) {
      const value = view[choice.field];
      current = choice.values.includes(value) ? value : choice.values[0];
      paint();
    },
  };
}

function settingsPlanTier(vendor, apply) {
  const plan = vendor === 'Kimi Coding Plan'
    ? { field: 'kimi_tier', name: 'kimi-coding-plan-tier', values: ['plus', 'pro'], method: 'model.preset.tier' }
    : vendor === 'Hy Token Plan'
      ? { field: 'hy_tier', name: 'hy-token-plan-tier', values: ['common', 'hy'], method: 'model.preset.hy_tier' }
      : null;
  if (!plan) return null;
  const tier = el('div', 'model-vendor-entry');
  tier.setAttribute('role', 'radiogroup');
  CLATI18n.attribute(tier, 'aria-label', () => settingsUi(plan.field));
  for (const value of plan.values) {
    const label = el('label'), radio = el('input');
    radio.type = 'radio'; radio.name = plan.name; radio.value = value; radio.checked = value === plan.values[0];
    label.append(radio, el('span', '', () => settingsUi(plan.field + '_' + value)));
    tier.append(label);
  }
  let tierPending = null;
  tier.addEventListener('change', event => {
    if (event.target.type !== 'radio' || tierPending) return;
    tierPending = event.target.value;
    for (const radio of tier.querySelectorAll('input')) radio.disabled = true;
    apply.disabled = true;
    void (async () => {
      try {
        await rpc(plan.method, { tier: tierPending });
        await refreshWorkbench();
      } catch (error) {
        CLATI18n.bind(modelField('settings-error'), 'textContent', () => error.message);
      } finally {
        tierPending = null;
        for (const radio of tier.querySelectorAll('input')) radio.disabled = false;
        apply.disabled = false;
        await refreshModelSettings();
      }
    })();
  });
  return { element: tier, get pending() { return tierPending; } };
}

function settingsPresetRow(vendor) {
  const element = el('article', 'settings-card model-vendor'), heading = el('div', 'model-vendor-heading');
  const active = el('small', '', () => settingsUi('active_model'));
  const controls = el('div', 'model-vendor-controls'), select = el('select'), key = el('input');
  const apply = el('button', 'secondary', () => settingsUi('apply_preset')); apply.type = 'button';
  preparePresetKey(key, vendor);
  let row;
  const keys = mountPresetKey(vendor, key, () => row, () => paintPresetApply(apply, key, keys.saved()));
  heading.append(el('strong', '', vendor));
  const entryChoice = settingsPresetEntries.get(vendor);
  const entry = entryChoice ? settingsPresetEntry(entryChoice, active, key, apply) : null;
  const tier = settingsPlanTier(vendor, apply);
  if (entry) { heading.append(entry.group); heading.classList.add('has-entry'); }
  if (tier) { heading.append(tier.element); heading.classList.add('has-entry'); }
  heading.append(active);
  CLATI18n.attribute(select, 'aria-label', () => vendor + ' · ' + CLATI18n.msg('web.model_id'));
  row = {
    element, active, select, entry, keys, edited: false, view: null,
    get tier() { return tier ? tier.element : null; },
    get tierPending() { return tier ? tier.pending : null; },
  };
  entry?.onPending(() => { if (row.view) row.keys.sync(row.view); });
  select.onchange = () => { row.edited = true; };
  apply.onclick = async () => {
    const submittedKey = presetKeyDraft(key);
    if (!submittedKey && !keys.saved()) return;
    const params = { id: select.value };
    if (submittedKey) params.api_key = submittedKey;
    if (entry?.pending) params.entry = entry.pending;
    select.disabled = true;
    entry?.disable(true);
    try {
      await modelAction(apply, async () => {
        await rpc('model.preset.select', params);
        row.edited = false;
        entry?.clear();
        if (key.value === submittedKey) keys.conceal(true);
      });
    } finally {
      select.disabled = false;
      entry?.disable(false);
    }
  };
  controls.append(select, keys.field, apply); element.append(heading, controls);
  return row;
}

function presetKeyDraft(input) {
  const value = input.value.trim();
  const revealed = revealedKeys.get(input) || '';
  if (!value || value === SAVED_KEY_MASK || (revealed && value === revealed)) return '';
  return value;
}

function paintPresetApply(apply, input, saved) {
  const draft = presetKeyDraft(input);
  apply.disabled = !draft && !saved;
  CLATI18n.bind(apply, 'textContent', () => settingsUi(draft ? 'save_key' : 'apply_preset'));
  if (apply.disabled) CLATI18n.bind(apply, 'title', () => settingsUi('key_required'));
  else apply.removeAttribute('title');
}

function preparePresetKey(input, vendor) {
  input.type = 'password'; input.autocomplete = 'new-password'; input.maxLength = 4096;
  CLATI18n.attribute(input, 'aria-label', () => vendor + ' · ' + CLATI18n.msg('web.api_key'));
  CLATI18n.attribute(input, 'placeholder', () => settingsUi('preset_key_hint'));
}

function keyIconButton() {
  const button = el('button', 'icon-button');
  button.type = 'button';
  return button;
}

function paintKeyActions(showButton, copyButton, clearButton, shown) {
  showButton.replaceChildren(svgIcon(shown ? 'eye-off' : 'eye'));
  showButton.setAttribute('aria-pressed', shown ? 'true' : 'false');
  CLATI18n.attribute(showButton, 'aria-label', () => settingsUi(shown ? 'hide_key' : 'show_key'));
  CLATI18n.bind(showButton, 'title', () => settingsUi(shown ? 'hide_key' : 'show_key'));
  copyButton.replaceChildren(svgIcon('copy'));
  CLATI18n.attribute(copyButton, 'aria-label', () => settingsUi('copy_key'));
  CLATI18n.bind(copyButton, 'title', () => settingsUi('copy_key'));
  clearButton.replaceChildren(svgIcon('trash'));
  CLATI18n.attribute(clearButton, 'aria-label', () => settingsUi('clear_key'));
  CLATI18n.bind(clearButton, 'title', () => settingsUi('clear_key'));
}

function runKeyAction(button, action) {
  const target = document.getElementById('model-settings-error');
  if (target) CLATI18n.bind(target, 'textContent', () => '');
  button.disabled = true;
  return Promise.resolve()
    .then(action)
    .catch((error) => { if (target) CLATI18n.bind(target, 'textContent', () => error.message); })
    .finally(() => { button.disabled = false; });
}

function bindKeyReveal(button, input, request, state, paint) {
  button.addEventListener('click', () => runKeyAction(button, async () => {
    if (state.shown) {
      state.shown = false;
      if (input.value === state.revealed) {
        input.type = 'text';
        input.value = SAVED_KEY_MASK;
      } else input.type = 'password';
      revealedKeys.delete(input);
      paint();
      state.onEdit?.();
      return;
    }
    const body = await rpc('model.credential.reveal', request());
    state.revealed = body.api_key || '';
    revealedKeys.set(input, state.revealed);
    input.value = state.revealed;
    input.type = 'text';
    state.shown = true;
    paint();
    state.onEdit?.();
  }));
}

function bindKeyCopy(button, input, request, paint) {
  button.addEventListener('click', () => runKeyAction(button, async () => {
    let text = input.value;
    if (!text || text === SAVED_KEY_MASK) text = (await rpc('model.credential.reveal', request())).api_key || '';
    if (!text || !navigator.clipboard?.writeText) throw CLATI18n.error(CLATI18n.msg('web.copy_failed', {}, 'Copy failed'));
    await navigator.clipboard.writeText(text);
    button.replaceChildren(svgIcon('check'));
    CLATI18n.attribute(button, 'aria-label', () => CLATI18n.msg('web.copied', {}, 'Copied'));
    await new Promise((resolve) => setTimeout(resolve, 900));
    paint();
  }));
}

function bindKeyClear(button, request, label, conceal, host, afterClear) {
  button.addEventListener('click', () => runKeyAction(button, async () => {
    const name = label();
    const message = CLATI18n.msg('settings_ui.clear_key_confirm', { name }, 'Clear the saved API key for {name}? This route returns to not configured.');
    if (!await CLATDialog.confirm(message)) return;
    await rpc('model.credential.clear', request());
    conceal(true);
    host.hidden = true;
    if (afterClear) await afterClear();
  }));
}

function mountKeyActions(input, host, request, label, afterClear, onEdit) {
  const showButton = keyIconButton(), copyButton = keyIconButton(), clearButton = keyIconButton();
  host.append(showButton, copyButton, clearButton);
  const state = { shown: false, revealed: '', onEdit };
  let bound = null;
  const paint = () => paintKeyActions(showButton, copyButton, clearButton, state.shown);
  function conceal(force) {
    const drop = force || input.value === state.revealed;
    state.shown = false;
    input.type = 'password';
    if (drop) input.value = '';
    state.revealed = '';
    paint();
  }
  bindKeyReveal(showButton, input, request, state, paint);
  bindKeyCopy(copyButton, input, request, paint);
  bindKeyClear(clearButton, request, label, conceal, host, afterClear);
  paint();
  return {
    conceal,
    secret() { return state.revealed; },
    ifBlank() {
      if (input.value) return;
      state.shown = false;
      input.type = 'password';
      state.revealed = '';
      paint();
    },
    noteSlot(id) {
      if (bound !== null && bound !== id && input.value && input.value === state.revealed) conceal(true);
      else if (bound !== null && bound !== id && input.value === SAVED_KEY_MASK) input.value = '';
      else if (bound !== null && bound !== id) { state.shown = false; input.type = 'password'; revealedKeys.delete(input); state.revealed = ''; paint(); }
      bound = id;
    },
    syncConfigured(configured) {
      if (!configured) conceal(false);
      host.hidden = !configured;
    },
  };
}

function presetKeySlots(vendor, row) {
  return (row?.view?.preset_keys || []).filter((slot) => slot.vendor === vendor);
}

function mountPresetKey(vendor, input, rowOf, onEdit) {
  const host = el('span', 'model-key-actions');
  host.hidden = true;
  const field = el('div', 'model-key-field');
  field.append(input, host);
  const request = () => {
    const row = rowOf();
    const split = presetKeySlots(vendor, row).some((slot) => slot.entry);
    return split ? { vendor, entry: row?.entry?.displayed() } : { vendor };
  };
  const label = () => {
    const row = rowOf();
    const entry = row?.entry?.displayed();
    const choice = settingsPresetEntries.get(vendor);
    if (!entry || !presetKeySlots(vendor, row).some((slot) => slot.entry) || !choice) return vendor;
    return vendor + ' · ' + settingsUi(choice.field + '_' + entry);
  };
  let saved = false;
  input.addEventListener('input', () => {
    if (presetKeyDraft(input)) input.type = 'password';
    onEdit?.();
  });
  const actions = mountKeyActions(input, host, request, label, async () => {
    await refreshModelSettings();
    await refreshWorkbench();
  }, onEdit);
  return {
    field,
    conceal: actions.conceal,
    saved() { return saved; },
    sync(view) {
      const row = rowOf();
      if (row) row.view = view;
      const slots = (view.preset_keys || []).filter((slot) => slot.vendor === vendor);
      const split = slots.some((slot) => slot.entry);
      const entry = split ? (row?.entry?.displayed() || '') : '';
      actions.noteSlot(vendor + '\n' + entry);
      actions.ifBlank();
      const currentSaved = slots.some((slot) => slot.configured && (!split || slot.entry === entry));
      saved = currentSaved;
      const revealed = revealedKeys.get(input) || '';
      const showingSecret = revealed && input.value === revealed;
      if (!presetKeyDraft(input) && !showingSecret) {
        input.type = currentSaved ? 'text' : 'password';
        input.value = currentSaved ? SAVED_KEY_MASK : '';
      }
      actions.syncConfigured(currentSaved);
      onEdit?.();
      if (!row?.entry) return;
      for (const radio of row.entry.group.querySelectorAll('input')) {
        const keyed = slots.some((slot) => slot.configured && (!slot.entry || slot.entry === radio.value));
        radio.closest('label')?.classList.toggle('has-key', keyed);
      }
    },
  };
}

let profileKeyControls = null;

function installProfileKeyActions() {
  const input = document.getElementById('model-profile-key');
  const host = document.getElementById('model-profile-key-actions');
  if (!input || !host || profileKeyControls) return;
  profileKeyControls = mountKeyActions(input, host, () => ({
    profile: document.getElementById('model-profile-name').value.trim(),
  }), () => document.getElementById('model-profile-name').value.trim() || CLATI18n.msg('web.profile_name', {}, 'Profile'), async () => {
    const name = document.getElementById('model-profile-name').value.trim();
    await refreshModelSettings();
    await refreshWorkbench();
    if (name) await loadModelProfile(name);
  });
  document.getElementById('model-profile-name').addEventListener('input', () => {
    if (input.value && input.value === profileKeyControls.secret()) profileKeyControls.conceal(true);
  });
}

function syncProfileKeyActions(configured) {
  profileKeyControls?.syncConfigured(Boolean(configured));
}

function resetProfileKeyField() {
  profileKeyControls?.conceal(true);
}

function concealModelKeys() {
  profileKeyControls?.conceal(true);
  for (const row of settingsPresetRows.values()) row.keys?.conceal(true);
}

function thinkingLevelLabel(level) {
  return ['minimal','low','medium','high','xhigh','max'].includes(level)
    ? CLATI18n.msg('thinking_level.'+level) : level;
}

function bindThinkingTickHover(slider, ticks) {
  const control = slider.parentElement;
  function hover(tick) {
    const previous = ticks.querySelector('[data-hovered]');
    if (previous === tick) return;
    previous?.removeAttribute('data-hovered');
    if (tick) tick.dataset.hovered = '';
  }
  control.onpointermove = (event) => {
    if (event.pointerType === 'touch' || slider.disabled && !('saving' in slider.dataset)) return hover(null);
    const { left, top, width, height } = ticks.getBoundingClientRect();
    const intervals = ticks.childElementCount - 1;
    if (intervals < 1 || width <= 0) return hover(null);
    const offset = event.clientX - left;
    const step = width / intervals;
    const index = Math.round(offset / step);
    const distance = Math.hypot(offset - index * step, event.clientY - (top + height / 2));
    hover(distance <= 9 ? ticks.children[index] : null);
  };
  control.onpointerleave = control.onpointercancel = () => hover(null);
}

function renderThinkingSlider(current) {
  const slider=document.getElementById('model-thinking'),output=document.getElementById('model-thinking-value');
  const ticks=document.getElementById('model-thinking-ticks'),levels=current.thinking_levels||[];
  const serialized = JSON.stringify(levels);
  if (slider.dataset.levels !== serialized) {
    ticks.replaceChildren(...levels.map((level,index)=>{
      const tick=el('span');
      tick.style.left=((index/(levels.length-1)||0)*100)+'%';return tick;
    }));
    slider.dataset.levels = serialized;
    bindThinkingTickHover(slider, ticks);
  }
  slider.dataset.adjustable=String(levels.length>1);
  slider.max=String(Math.max(0,levels.length-1));
  slider.value=String(levels.indexOf(current.thinking_level)>=0?levels.indexOf(current.thinking_level):Math.max(0,levels.length-1));
  slider.disabled=levels.length<2||state.modelSelectionPending||state.switching||state.compactionActive;
  function paint(preview) {
    const level=levels[Number(slider.value)];
    CLATI18n.bind(output,'textContent',()=>!levels.length?CLATI18n.msg('web.not_adjustable')
      :!preview&&!current.thinking_level?CLATI18n.msg('web.choose_intensity'):thinkingLevelLabel(level));
    CLATI18n.attribute(slider,'aria-valuetext',()=>!levels.length?CLATI18n.msg('web.not_adjustable'):thinkingLevelLabel(level));
    slider.parentElement.style.setProperty('--thinking-ratio',String(Number(slider.value)/(levels.length-1)||0));
    for(const [index,tick] of [...ticks.children].entries())tick.dataset.filled=String(index<=Number(slider.value));
  }
  slider.oninput=()=>paint(true);paint(false);
}
