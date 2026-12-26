const inputOperations = new Set(), inputPreviews = new Map();
const pendingInterjections = new Set();
const inputSubmissions = new Map();
const inputRetryOperations = new Map(), inputRecallRecoveries = new Map();
function rememberInputReferences(item, owner = composerScope) {
  if (!owner || !item.draft.references.length) return;
  const refs = pendingFileReferences.get(owner) || [];
  for (const ref of item.draft.references) {
    let existing = refs.find(r => r.path === ref.path && r.version === ref.version && r.quote === ref.quote);
    if (!existing) { existing = { ...ref }; refs.push(existing); }
    existing.clientMessageIds = [...new Set([...(existing.clientMessageIds || []), item.id])];
  }
  pendingFileReferences.set(owner, refs);
}
async function inputPreview(item, index) {
  const key = JSON.stringify([item.id,item.version,index]);
  if (!inputPreviews.has(key)) inputPreviews.set(key, rpc('input.image', { id: item.id, version: item.version, index }).then(value => {
    const bytes = Uint8Array.from(atob(value.base64), c => c.charCodeAt(0));
    const isWebp = bytes.length >= 12 && bytes[0] === 82 && bytes[1] === 73 && bytes[2] === 70 && bytes[3] === 70 && bytes[8] === 87 && bytes[9] === 69 && bytes[10] === 66 && bytes[11] === 80;
    const type = bytes[0] === 255 && bytes[1] === 216 ? 'image/jpeg' : isWebp ? 'image/webp' : 'image/png';
    const blob = new Blob([bytes], { type });
    return { ...value, blob, url: URL.createObjectURL(blob) };
  }).catch(error => { inputPreviews.delete(key); throw error; }));
  return inputPreviews.get(key);
}
let pendingInputsRefresh = null;
async function refreshPendingInputs() {
  if (!supportsPendingInputs()) return;
  const owner = composerScope;
  const request = rpc('input.pending', {}).then(value => {
    if (composerOwns(owner)) renderPendingInputs(value);
  }).catch(() => {}).finally(() => {
    if (pendingInputsRefresh === request) pendingInputsRefresh = null;
  });
  pendingInputsRefresh = request;
  return request;
}

function eligibleNextTurnPendingInput() {
  return pendingInputStore.items.find(item =>
    item.phase === 'queued'
    && (item.placement || (item.prioritized ? 'next-step' : 'next-turn')) === 'next-turn'
    && !item.prioritized
    && !inputOperations.has(item.id)
  ) || null;
}

function canPromotePendingQueueHead() {
  if (!state.runActive || !supportsPendingInputs() || !state.workbench?.methods?.includes('input.interject')) return false;
  if (state.draft.sending || state.switching || state.compactionActive || state.desktopUpdateLocked || state.composerDraftLoading) return false;
  if (pendingInputStore.interrupting) return false;
  if (typeof borrowedConversation !== 'undefined' && borrowedConversation && borrowedConversation.session !== state.sessionId) return false;
  return true;
}

function promotePendingQueueHead() {
  if (!canPromotePendingQueueHead()) return false;
  const runPromote = item => {
    const extra = { expectedTurn: state.turnTarget || 'unavailable' };
    if (typeof CLATI18n !== 'undefined' && CLATI18n.locale) extra.summaryLocale = CLATI18n.locale;
    void performInputAction('interject', item, extra);
  };
  const item = eligibleNextTurnPendingInput();
  if (item) {
    runPromote(item);
    return true;
  }
  // 刚入队后立刻再按回车：若刷新请求仍在途，等快照返回后立即补促队首。
  if (pendingInputsRefresh) {
    const owner = composerScope, turn = state.turnTarget;
    void pendingInputsRefresh.then(() => {
      if (!composerOwns(owner) || !canPromotePendingQueueHead() || state.turnTarget !== turn) return;
      if (dom.prompt.value !== '' || state.draft.images.length !== 0 || sessionSharesFor(owner).length !== 0) return;
      const next = eligibleNextTurnPendingInput();
      if (next) runPromote(next);
    });
    return true;
  }
  return false;
}
async function submitPendingInput({ text, images, owner, draftEpoch, composerGeneration, turnTarget, interjecting, placement }) {
  const params = { ...composerSubmissionParams(text, images, images.length ? state.draft.clientMessageId : newOpaqueClientId('input')) };
  const shares = [...sessionSharesFor(owner)];
  if (shares.some(share => share.needsRefresh)) throw CLATI18n.error(inputText('share_refresh_required'));
  if (shares.length) params.sessionShares = shares.map(({reference, recent_turns, version}) => ({reference, recent_turns, version}));
  params.clientMessageId ||= newOpaqueClientId('input');
  const signature = JSON.stringify([text, images.map(i => i.uploadId), params.sessionShares, placement]);
  const canonical = composerOwnerAliases.get(owner) || owner;
  let submission = inputSubmissions.get(canonical);
  if (!submission || submission.signature !== signature) {
    submission = { signature, operationId: newOpaqueClientId('input-op'), clientMessageId: params.clientMessageId, selection: state.selectionGeneration, turnTarget, interjecting, placement };
    inputSubmissions.set(canonical, submission);
  }
  Object.assign(params, { operationId: submission.operationId, clientMessageId: submission.clientMessageId });
  bindFileReferenceSubmission(owner, text, params);
  params.references = (pendingFileReferences.get(owner) || []).filter(ref => text.includes(ref.quote)).map(({path,version,quote}) => ({path,version,quote}));
  params.expected_selection_generation = submission.selection;
  params.placement = submission.placement;
  if (submission.placement === 'next-step' && submission.interjecting) params.expectedTurn = submission.turnTarget || 'unavailable';
  const resumeFollow = submission.interjecting ? null : followAcceptedPrompt(owner);
  try {
    const saved = persistComposerSubmission(submission.clientMessageId, images);
    if (saved) await saved;
    if (!composerOwns(owner) || composerGeneration !== state.composerGeneration) return;
    await rpc('input.submit', params);
  } catch (error) {
    if (error.presentation?.key === 'input.turn_changed') {
      finishComposerSubmission(owner, submission.clientMessageId);
      forgetInputSubmission(owner, submission);
    } else if (error.code === 'busy' && submission.selection !== state.selectionGeneration) {
      forgetInputSubmission(owner, submission);
    }
    throw error;
  }
  forgetInputSubmission(owner, submission);
  const retained = sessionSharesFor(owner);
  for (const share of shares) { const index = retained.indexOf(share); if (index >= 0) retained.splice(index, 1); }
  if (composerOwns(owner)) renderSessionShareDraft();
  if (submission.placement === 'next-step' && submission.interjecting && composerOwns(owner) && state.runActive
    && (!submission.turnTarget || submission.turnTarget === state.turnTarget)
    && !composerReceiptIds.has(params.clientMessageId)) echoOptimisticSteering(params.clientMessageId, text);
  resumeFollow?.();
  clearOwnedSubmittedText(owner, composerGeneration);
  clearOwnedComposerImages(owner, images, draftEpoch);
  if (composerOwns(owner)) {
    showAcceptedInputFeedback();
    void refreshPendingInputs();
  }
  finishComposerSubmission(owner, submission.clientMessageId);
}

function forgetInputSubmission(owner, submission) {
  const canonical = composerOwnerAliases.get(owner) || owner;
  if (inputSubmissions.get(canonical) === submission) inputSubmissions.delete(canonical);
}

/// 事故修复（2026-11-08 插话冻结事故）：82d7b3df 引入了对本函数的调用
/// 但未随附定义，steering_applied 处理链在第一行即 ReferenceError；异常
/// 沿 openStream 泵循环 reject 整个事件流 → connect 重连 → 全量重放，
/// 形成「重连→重放→再抛」风暴（会话运行中↔停止横跳、UI 与输入队列冻
/// 结、host serve 层被重放锤死需强杀）。
/// 语义按 owner 红测试 "queued input feedback clears on receipt or
/// expiry without hiding newer status"：accepted 提示在 steering_applied
///（任意 receipt——队列在移动即提示已过时）时清除，或 5s 自动过期；
/// 清除与过期都只作用于仍处 input.accepted 的提示，较新状态（如
/// input.failed / interrupting / 错误文本）永不被掩盖。
let acceptedFeedbackExpiry = null;
const ACCEPTED_FEEDBACK_TTL_MS = 5000;

function acceptedPresentationShowing() {
  const key = dom['run-state'].dataset.presentation || '';
  return key === 'input.accepted' || key === 'input.interject_queued';
}

function showAcceptedInputFeedback(message = inputText('accepted')) {
  updateRunState(message);
  if (acceptedFeedbackExpiry) clearTimeout(acceptedFeedbackExpiry);
  acceptedFeedbackExpiry = setTimeout(() => {
    acceptedFeedbackExpiry = null;
    if (acceptedPresentationShowing()) updateRunState('');
  }, ACCEPTED_FEEDBACK_TTL_MS);
}

function dismissAcceptedInputFeedback(clientMessageId) {
  void clientMessageId; // 保留调用方签名：per-input 反馈语义的未来扩展点。
  if (acceptedFeedbackExpiry) {
    clearTimeout(acceptedFeedbackExpiry);
    acceptedFeedbackExpiry = null;
  }
  if (!acceptedPresentationShowing()) return;
  updateRunState('');
}
async function performInputAction(action, item, extra = {}) {
  if (inputOperations.has(item.id)) return;
  const owner = composerScope, editor = pendingInputEditor(item.id);
  const retryKey = JSON.stringify([owner, action, item.id, item.version, extra]);
  if (!inputRetryOperations.has(retryKey)) inputRetryOperations.set(retryKey, newOpaqueClientId('input-op'));
  inputOperations.add(item.id);
  if (action === 'interject') pendingInterjections.add(item.id);
  renderPendingInputPopup();
  try {
    const result = await rpc('input.' + action, { id: item.id, version: item.version, operationId: inputRetryOperations.get(retryKey), expected_selection_generation: state.selectionGeneration, ...extra });
    inputRetryOperations.delete(retryKey);
    if (action === 'update' && editor) pendingInputEditors.delete(editor.key);
    if (action === 'interject' && result?.outcome === 'queued' && composerOwns(owner)) {
      const current = pendingInputStore.items.find(entry => entry.id === item.id);
      if (current) { current.prioritized = true; current.placement = 'next-step'; }
      if (item.text && state.runActive
        && (!extra.expectedTurn || extra.expectedTurn === state.turnTarget)
        && !composerReceiptIds.has(item.id)) {
        echoOptimisticSteering(item.id, item.text);
      }
      showAcceptedInputFeedback(inputText('interject_queued'));
    }
    return result;
  } catch (error) {
    if (error.code === 'not-pending') inputRetryOperations.delete(retryKey);
    if (composerOwns(owner)) updateRunState(error.message);
  }
  finally {
    inputOperations.delete(item.id);
    pendingInterjections.delete(item.id);
    if (composerOwns(owner)) {
      if (action === 'interject' && !pendingInputPopup.classList.contains('hidden')) renderPendingInputPopup();
      await refreshPendingInputs();
    }
  }
}
function renderInputEditor(item) { return buildInputEditor(item, pendingInputEditor(item.id)); }
async function recallPendingInput(item, recovery = null) {
  if (inputOperations.has(item.id) || state.draft.sending || state.draft.images.some(i => i.status !== 'uploaded')) return;
  const owner = recovery?.owner || composerScope;
  const draftEpoch = state.draft.epoch;
  state.draft.sending = true; renderDraft();
  try {
    if (state.draft.images.length + item.draft.uploads.length > MAX_DRAFT_IMAGES) { updateRunState(inputText('merge_limit')); return; }
    const previews = recovery?.previews || await Promise.all(item.draft.uploads.map((_, index) => inputPreview(item, index)));
    const scope = recovery?.scope || await ensureDraftScope();
    recovery ||= {item, owner, previews, scope, selection:state.selectionGeneration, operationId:newOpaqueClientId('recall-input'), draftUploads:state.draft.images.map(image=>image.uploadId)};
    inputRecallRecoveries.set(item.id, recovery);
    const result = await performInputAction('recall', item, { draftScopeId: scope.draftScopeId, draftUploads:recovery.draftUploads, operationId:recovery.operationId, expected_selection_generation:recovery.selection });
    if (!result?.item) return;
    const recalled = result.item;
    restoreTextSteering('', { owner, text: recalled.text });
    rememberInputReferences(recalled, owner);
    restoreSessionShares(recalled, owner);
    const files = previews.map(preview => new File([preview.blob], preview.name || String(inputText('image')), {type:preview.blob.type}));
    inputRecallRecoveries.delete(item.id);
    if (!composerOwns(owner)) {
      const target = composerOwnerAliases.get(owner) || owner;
      const images = [...(composerImageDrafts.get(target) || []), ...files.map(file => ({file, id: newOpaqueClientId('image')}))];
      composerImageDrafts.set(target, images);
      void writeComposerDraft(composerDraftKeys.get(target), {images});
      return;
    }
    recalled.draft.uploads.forEach((uploadId, index) => {
      const preview = previews[index];
      state.draft.images.push({ id: newOpaqueClientId('image'), uploadId, url: URL.createObjectURL(preview.blob), name: files[index].name, bytes: preview.bytes, type: files[index].type, width:0, height:0, status: 'uploaded', file:files[index] });
      URL.revokeObjectURL(preview.url);
      inputPreviews.delete(JSON.stringify([item.id,item.version,index]));
    });
    state.draft.scope = scope; state.draft.clientMessageId = newOpaqueClientId('message');
    saveComposerImages(); renderDraft(); dom.prompt.focus();
  } catch (error) { if (composerOwns(owner)) updateRunState(error.message); }
  finally { if (draftEpoch === state.draft.epoch) { state.draft.sending = false; renderDraft(); if (!pendingInputPopup.classList.contains('hidden')) renderPendingInputPopup(); } }
}
