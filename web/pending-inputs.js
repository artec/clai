/* Pending input presentation; the Core owns scheduling. */
const pendingInputStore = { items: [], paused: false, interrupting: false };
const pendingInputEditors = new Map();
let pendingInputPopup = null, pendingInputTrigger = null, pendingInputPopover = null;
function inputText(key, params = {}) { return CLATI18n.msg('input.' + key, params); }
function supportsPendingInputs() { return state.workbench?.methods?.includes('input.submit'); }
function inputGlyph(name) {
  const glyph = el('span', 'input-glyph'); glyph.setAttribute('aria-hidden', 'true');
  glyph.style.setProperty('--input-icon', `url('/icons/input-${name}.svg')`); return glyph;
}
function pendingButton(key, action, icon) {
  const button = el('button', 'text-action input-action'); button.type = 'button';
  CLATI18n.attribute(button, 'title', () => inputText(key));
  CLATI18n.attribute(button, 'aria-label', () => inputText(key));
  if (icon) button.append(typeof icon === 'string' ? inputGlyph(icon) : icon);
  button.onclick = action; return button;
}
function installPendingInputs() {
  const seat = el('div', 'usage-seat pending-input-seat');
  seat.hidden = true;
  const trigger = pendingInputTrigger = el('button', 'icon-button pending-input-trigger'); trigger.type = 'button'; trigger.disabled = true;
  trigger.id = 'pending-input-trigger'; trigger.setAttribute('aria-haspopup', 'dialog'); trigger.setAttribute('aria-expanded', 'false');
  CLATI18n.attribute(trigger, 'aria-label', () => inputText('title'));
  const badge = el('span', 'pending-input-count'); badge.hidden = true; trigger.append(svgIcon('pending'), badge);
  const popup = pendingInputPopup = el('section', 'usage-popover input-popover hidden'); popup.setAttribute('role', 'dialog');
  CLATI18n.attribute(popup, 'aria-label', () => inputText('title')); seat.append(trigger, popup);
  // Keep the queue left of both Send and Stop. Anchoring on #send puts Stop
  // on the left once a run hides Send.
  dom.send.parentElement.before(seat);
  pendingInputPopover = attachComposerPopup(seat, trigger, popup, renderPendingInputPopup, 'right');
  trigger.onclick = pendingInputPopover.toggle;
  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (activeComposerPopup) { event.preventDefault(); activeComposerPopup.close(); return; }
    if (!supportsPendingInputs() || dom.app.dataset.tool) return;
    if ((dom.app.dataset.page && !borrowedConversation) || commandPanelOpen() || pageIsOpen(dom['settings-dialog']) || pageIsOpen(dom['market-dialog'])) return;
    if (!popup.classList.contains('hidden')) { event.preventDefault(); pendingInputPopover.close(); return; }
  });
  dom.prompt.addEventListener('keydown', event => {
    if (!supportsPendingInputs() || event.key.toLowerCase() !== 'q' || event.isComposing) return;
    if (event.ctrlKey && !event.altKey) {
      event.preventDefault();
      void submitPrompt();
    } else if (event.altKey && !event.ctrlKey) {
      event.preventDefault();
      const item = pendingInputStore.items.findLast(item => item.phase === 'queued');
      if (item) void recallPendingInput(item);
    }
  });
  CLATI18n.onChange(() => { renderPendingInputs(pendingInputStore); });
}
function renderPendingInputs(value) {
  if (!pendingInputTrigger) return;
  Object.assign(pendingInputStore, value || { items: [], paused: false, interrupting: false });
  pendingInputTrigger.disabled = !pendingInputStore.items.length;
  pendingInputTrigger.parentElement.hidden = !supportsPendingInputs();
  if (!supportsPendingInputs()) return;
  const badge = pendingInputTrigger.querySelector('.pending-input-count');
  badge.hidden = !pendingInputStore.items.length; badge.textContent = String(pendingInputStore.items.length);
  pendingInputTrigger.setAttribute('aria-busy', String(pendingInputStore.interrupting));
  if (pendingInputStore.items.length || pendingInputStore.interrupting) clearRoundFollowups();
  for (const item of pendingInputStore.items) rememberInputReferences(item);
  reconcileOptimisticSteering(pendingInputStore.items);
  for (const [key, preview] of inputPreviews) {
    if (!pendingInputStore.items.some(item => JSON.parse(key)[0] === item.id && JSON.parse(key)[1] === item.version)) {
      preview.then(value => URL.revokeObjectURL(value.url)).catch(() => {}); inputPreviews.delete(key);
    }
  }
  if (!pendingInputPopup.classList.contains('hidden')) renderPendingInputPopup();
  syncInputSubmitButtons();
}
function composerHasDraftContent() {
  const text = Boolean(dom.prompt && typeof dom.prompt.value === 'string' && dom.prompt.value.trim());
  const images = Boolean(state.draft && Array.isArray(state.draft.images) && state.draft.images.length > 0);
  const shares = typeof sessionSharesFor === 'function' && typeof composerScope !== 'undefined'
    ? sessionSharesFor(composerScope).length > 0
    : false;
  return text || images || shares;
}
function syncInputSubmitButtons() {
  const interrupting = supportsPendingInputs() && pendingInputStore.interrupting;
  const busy = state.runActive || interrupting;
  // 运行中复用同一个提交按钮槽位：输入框为空时显示停止键 ■，有内容时切换为向右插话箭头 →。
  const showInterjectSend = Boolean(state.runActive && !interrupting && composerHasDraftContent());
  const showCancel = busy && !showInterjectSend;
  dom.send.classList.toggle('hidden', showCancel);
  dom.cancel.classList.toggle('hidden', !showCancel);
  dom.send.classList.toggle('is-interject', showInterjectSend);
  if (dom.send.dataset) dom.send.dataset.mode = showInterjectSend ? 'interject' : 'send';
  if (typeof CLATI18n !== 'undefined' && typeof CLATI18n.attribute === 'function') {
    const label = () => showInterjectSend
      ? CLATI18n.msg('input.send_interject', {}, 'Send interjection')
      : CLATI18n.msg('web.send_message', {}, 'Send message');
    CLATI18n.attribute(dom.send, 'aria-label', label);
    CLATI18n.attribute(dom.send, 'title', label);
  }
  dom.send.disabled = composerSendDisabled();
}
function composerSendDisabled() {
  return state.switching || state.compactionActive || state.desktopUpdateLocked || state.composerDraftLoading
    || (Boolean(composerGoalDraft) && !canComposeGoal(composerWorkflow()));
}
function renderPendingInputPopup() {
  if (!pendingInputPopup) return;
  const active = document.activeElement, editing = active?.dataset.inputEditor;
  const selection = editing ? [active.selectionStart, active.selectionEnd] : null;
  const header = el('div', 'usage-row input-popup-heading'); header.append(el('span', '', () => inputText('title')), el('span', '', String(pendingInputStore.items.length)));
  pendingInputPopup.replaceChildren(header, el('small', '', () => inputText(pendingInputStore.paused ? 'paused' : 'placement_hint')));
  if (!pendingInputStore.items.length) pendingInputPopup.append(el('p', 'input-empty', () => inputText('empty')));
  pendingInputStore.items.forEach((item, index) => pendingInputPopup.append(renderPendingInputRow(item, index)));
  for (const editor of pendingInputEditors.values()) {
    if (composerOwns(editor.owner) && !pendingInputStore.items.some(item => item.id === editor.id)) pendingInputPopup.append(renderInputEditor({ id:editor.id, version: editor.version, phase: 'received' }));
  }
  for (const recovery of inputRecallRecoveries.values()) {
    if (!composerOwns(recovery.owner)) continue;
    const retry = el('button', 'text-action', () => inputText('retry_recall'));
    retry.type = 'button'; retry.onclick = () => recallPendingInput(recovery.item, recovery); pendingInputPopup.append(retry);
  }
  if (editing) {
    const editor = [...pendingInputPopup.querySelectorAll('textarea')].find(node => node.dataset.inputEditor === editing);
    if (editor) { editor.focus(); editor.setSelectionRange(...selection); }
  }
}
function renderPendingInputRow(item, index) {
  const row = el('div', 'pending-input-row'); row.dataset.inputId = item.id;
  const preview = el('div', 'pending-input-preview');
  preview.append(el('span', 'pending-input-number', String(index + 1)), el('span', 'pending-input-text', item.text || (() => inputText('images_only')))); row.append(preview);
  row.dataset.placement = item.placement || (item.prioritized ? 'next-step' : 'next-turn');
  const placementKey = row.dataset.placement === 'next-step' ? 'tui.dsh_queue_next_step' : 'tui.dsh_queue_next_turn';
  preview.prepend(el('small', 'pending-input-placement', () => CLATI18n.msg(placementKey)));
  const attachments = el('div', 'pending-input-attachments');
  item.draft.uploads.forEach((_, i) => { const image = el('img', 'pending-input-image'); image.alt = String(inputText('image')); inputPreview(item, i).then(value => { image.src = value.url; }).catch(() => image.remove()); attachments.append(image); });
  for (const reference of item.draft.references) attachments.append(el('span', 'pending-input-reference', reference.path || reference.quote || ''));
  (item.draft.sessionShares || []).forEach((share, index) => {
    const summary = item.draft.sessionShareSummaries?.[index];
    attachments.append(el('span', 'pending-input-reference', () => summary
      ? summary.title + ' · ' + inputText('share_count', summary)
      : share.reference.session));
  });
  if (attachments.children.length) row.append(attachments);
  if (pendingInputEditor(item.id)) { row.append(renderInputEditor(item)); return row; }
  const actions = el('div', 'pending-input-actions');
  if (state.workbench?.methods?.includes('input.interject')) {
    actions.append(renderPendingInterjection(item));
  }
  const edit = pendingButton('edit', () => beginPendingInputEdit(item), svgIcon('edit'));
  const recall = pendingButton('recall', () => recallPendingInput(item), 'corner-up-left');
  const remove = pendingButton('delete', () => performInputAction('delete', item), 'trash-2');
  for (const button of [edit, recall, remove]) { button.disabled = item.phase !== 'queued' || inputOperations.has(item.id); actions.append(button); }
  if (item.phase !== 'queued') actions.append(el('small', '', () => inputText(item.phase === 'interrupting' ? 'interrupting' : 'receiving')));
  row.append(actions); return row;
}
function renderPendingInterjection(item) {
  const sending = pendingInterjections.has(item.id);
  const key = sending ? 'interject_submitting' : item.prioritized ? 'interject_queued' : 'interject';
  const button = pendingButton(key, () => {
    const extra = { expectedTurn: state.turnTarget || 'unavailable' };
    if (typeof CLATI18n !== 'undefined' && CLATI18n.locale) extra.summaryLocale = CLATI18n.locale;
    void performInputAction('interject', item, extra);
  });
  button.dataset.action = 'interject';
  button.disabled = !state.runActive || item.phase !== 'queued' || item.placement === 'next-step' || item.prioritized || inputOperations.has(item.id);
  button.append(el('span', '', () => inputText(key)));
  return button;
}
