// clat web e2e — worklist PWA-4 验收①②③④。
// 宿主：global-setup 拉起的门控 cargo 测试（真 clat serve + TestProvider）。
const { test, expect } = require('@playwright/test');
const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const zlib = require('zlib');
const { LIVE, hostInfo, openWorkbench, fetchBrowserRequest, useLegacyInputRoutes, createWorkbenchConversation } = require('../helpers/workbench');

async function chooseModel(page, label) {
  await page.click('#model-picker-trigger');
  await expect(page.locator('#model-picker')).toBeVisible(LIVE);
  await page.getByRole('radio', { name: 'Use ' + label, exact: true }).click();
  await expect(page.locator('#model-picker')).not.toBeVisible(LIVE);
}

async function openDetails(page) {
  if (await page.locator('#inspector-toggle').getAttribute('aria-expanded') !== 'true') {
    await page.click('.application-toolbar [data-action="inspector"]');
  }
  const technical = page.locator('.session-technical');
  if (await technical.getAttribute('open') === null) await technical.locator('summary').first().click();
}

async function revealWorkRecord(record) {
  await expect(record).toBeAttached(LIVE);
  await record.evaluate(node => {
    let previous=node.closest('#transcript > *')?.previousElementSibling;
    while(previous&&!previous.classList.contains('round-process-heading'))previous=previous.previousElementSibling;
    if(previous?.getAttribute('aria-expanded')==='false')previous.click();
  });
}

test('UX-1 text drafts stay with their session while switching', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  const materialize = async (text) => {
    await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
    await expect(page.locator('#send')).toBeEnabled(LIVE);
    await expect(page.locator('.msg')).toHaveCount(0, LIVE);
    await page.fill('#prompt', text);
    await page.click('#send');
    await expect(page.locator('.msg.assistant').last()).toBeVisible(LIVE);
    await expect(page.locator('#cancel')).not.toBeVisible(LIVE);
    await page.evaluate(() => refreshWorkbench());
    await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).not.toBeNull();
    return page.evaluate(() => state.sessionId);
  };
  const first = await materialize('UX first session');
  const second = await materialize('UX second session');
  await page.locator(`[data-session-id="${first}"] .session-item`).click();
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', '仅属于第一会话的未发送文本');
  await page.locator(`[data-session-id="${second}"] .session-item`).click();
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await expect(page.locator('#prompt')).toHaveValue('');
  await page.fill('#prompt', '第二会话草稿');
  await page.locator(`[data-session-id="${first}"] .session-item`).click();
  await expect(page.locator('#prompt')).toHaveValue('仅属于第一会话的未发送文本', LIVE);
  await expect.poll(() => page.evaluate(() => CLATWorkbenchState.snapshot('quit').text), LIVE).toBe(false);
  await page.reload();
  await expect(page.locator('#prompt')).toHaveValue('仅属于第一会话的未发送文本', LIVE);
  await page.locator(`[data-session-id="${second}"] .session-item`).click();
  await expect(page.locator('#prompt')).toHaveValue('第二会话草稿', LIVE);
  const saved = await page.evaluate(() => Object.keys(localStorage).filter((key) => /draft/i.test(key)));
  expect(saved).toEqual([]);
});

test('composer drafts survive a new document with ordered images and clear after admission', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBeNull();
  await expect(page.locator('#prompt')).toBeEnabled(LIVE);
  const text = '未发送的文字\nSecond line';
  await page.fill('#prompt', text);
  await page.locator('#prompt').evaluate((prompt, bytes) => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([new Uint8Array(bytes)], 'first.png', {type: 'image/png'}));
    prompt.dispatchEvent(new ClipboardEvent('paste', {clipboardData, bubbles: true, cancelable: true}));
  }, [...solidPng(2, 2, [30, 60, 90])]);
  await page.locator('#attachment-input').setInputFiles([
    {name: 'second.png', mimeType: 'image/png', buffer: solidPng(3, 2, [90, 60, 30])},
  ]);
  const chips = page.locator('#attachment-rail .attachment-chip');
  await expect(page.locator('#attachment-rail .is-uploaded')).toHaveCount(2, LIVE);
  await chips.nth(1).locator('.attachment-order').first().click();
  await expect.poll(() => page.evaluate(() => CLATWorkbenchState.snapshot('quit').images), LIVE).toBe(false);
  await page.reload();
  await expect(page.locator('#prompt')).toHaveValue(text, LIVE);
  await expect.poll(() => page.evaluate(() => state.draft.images.map((image) => image.name)), LIVE).toEqual(['second.png', 'first.png']);
  await expect(page.locator('#attachment-rail .is-uploaded')).toHaveCount(2, LIVE);
  await expect(page.locator('.msg.user')).toHaveCount(0);
  await page.click('#send');
  await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
  await expect(page.locator('#prompt')).toHaveValue('', LIVE);
  await expect(chips).toHaveCount(0, LIVE);
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).not.toBeNull();
  await page.reload();
  await expect(page.locator('#prompt')).toBeEnabled(LIVE);
  await expect(page.locator('#prompt')).toHaveValue('');
  await expect(chips).toHaveCount(0);
  await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
});

test('a lost first-send reply does not restore the accepted text or erase newer edits', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBeNull();
  await expect(page.locator('#prompt')).toBeEnabled(LIVE);
  let received;
  const admitted = new Promise(resolve => { received = resolve; });
  let release;
  const hold = new Promise(resolve => { release = resolve; });
  await page.route('**/api/input.submit', async route => {
    const response = await fetchBrowserRequest(route);
    received(response.ok());
    await hold;
    await route.abort().catch(() => {});
  }, {times: 1});
  try {
    await page.fill('#prompt', 'Accepted before the browser reloads');
    await page.click('#send');
    expect(await admitted).toBe(true);
    await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
    await page.fill('#prompt', 'Keep this later edit');
    await expect.poll(() => page.evaluate(() => CLATWorkbenchState.snapshot('quit').text), LIVE).toBe(false);
    await page.reload();
    await expect(page.locator('#prompt')).toHaveValue('Keep this later edit', LIVE);
    await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
  } finally { release(); }
});

test('UX-1 copies original Markdown and code and quotes without losing a newer draft', async ({ page }) => {
  await page.addInitScript(() => {
    window.copiedText = [];
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (text) => window.copiedText.push(text) }, configurable: true,
    });
  });
  await openWorkbench(page, hostInfo('success'));
  const text = '## 原始回答\n\n```rust\nlet x = "中文";\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |';
  await page.evaluate((value) => {
    handleReplay({ type: 'assistant_message', seq: 991991, turn: 990, text: value });
    handleReplay({ type: 'turn_ended', seq: 991992, turn: 990, reason: 'completed' });
    handleFrame({event:'replay.end', data:'{}'});
  }, text);
  const reply = page.locator('.msg.assistant[data-seq="991991"]');
  await reply.hover();
  await reply.locator('[data-action="copy-reply"]').click(LIVE);
  await reply.getByRole('button', { name: 'Copy code', exact: true }).click();
  expect(await page.evaluate(() => window.copiedText)).toEqual([text, 'let x = "中文";']);
  await page.fill('#prompt', '保留用户自己的草稿');
  const generation = await page.evaluate(() => state.composerGeneration);
  await page.evaluate(() => {
    const body = document.querySelector('.msg.assistant[data-seq="991991"] .body');
    const range = document.createRange();
    range.selectNodeContents(body.firstElementChild);
    const selection = window.getSelection(); selection.removeAllRanges(); selection.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  });
  await page.getByRole('button', { name: 'Quote selection', exact: true }).click();
  await expect(page.locator('#prompt')).toHaveValue(/保留用户自己的草稿[\s\S]*> 原始回答/);
  await page.evaluate((old) => clearSubmittedPrompt(old), generation);
  await expect(page.locator('#prompt')).toHaveValue(/原始回答/);
});

test('UX-1 switching conversations preserves text and staged images for their owner', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  const owner = await createWorkbenchConversation(page, 'Image draft owner');
  await page.fill('#prompt', '附件草稿');
  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  const images = page.locator('.attachment-chip');
  await expect(images).toHaveCount(1, LIVE);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBeNull();
  await expect(page.locator('#prompt')).toHaveValue('', LIVE);
  await expect(images).toHaveCount(0, LIVE);
  await page.locator(`[data-session-id="${owner}"] .session-item`).click();
  await expect(page.locator('#prompt')).toHaveValue('附件草稿', LIVE);
  await expect(images).toHaveCount(1, LIVE);
});

test('WEB-3 conversation defaults to open reading space and respects saved details', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await expect(page.locator('#inspector-toggle')).toHaveAttribute('aria-expanded', 'false');
  await expect(page.locator('#inspector')).toHaveAttribute('inert', '');
  await page.click('.application-toolbar [data-action="inspector"]');
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(page.locator('#inspector-toggle')).toHaveAttribute('aria-expanded', 'true');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(page.locator('#inspector-toggle')).toHaveAttribute('aria-expanded', 'false');
});

test('WEB-3 idle session switch clears its progress label without erasing a newer notice', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await expect(page.locator('#run-state')).toBeEmpty();
  await page.evaluate(() => {
    setSwitching(true);
    updateRunState('send failed: retain this notice');
    setSwitching(false);
  });
  await expect(page.locator('#run-state')).toHaveText('send failed: retain this notice');
});

test('WEB-3 process content agrees in live and replay and preserves history node ownership', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  const result = await page.evaluate(() => {
    const call = { name: 'read_file', arguments: { path: 'file.rs' } };
    const reset = () => handleFrame({ event: 'replay.begin', data: '{}' });
    const live = [
      { type: 'tool_requested', call },
      { type: 'permission_checked', tool: 'read_file', decision: { allow: null } },
      { type: 'tool_finished', result: { tool_name: 'read_file', output: 'ok', is_error: false } },
    ];
    const replay = [
      { type: 'tool_requested', call },
      { type: 'permission_checked', tool: 'read_file', decision: { allow: null } },
      { type: 'tool_finished', tool: 'read_file', output: 'ok', is_error: false },
    ];
    const snapshot = () => [...dom.transcript.querySelectorAll(':scope > .tool-card, :scope > .notice-line')]
      .map((node) => [node.className, node.textContent]);
    reset(); live.forEach(handleLive); const liveView = snapshot();
    reset(); replay.forEach(handleReplay); const replayView = snapshot();
    const tail = dom.transcript.lastElementChild;
    tail.open = true;
    const fragment = document.createDocumentFragment();
    state.history.replayTarget = fragment;
    replay.forEach(handleReplay);
    state.history.replayTarget = null;
    const separate = fragment.lastElementChild !== tail && tail.parentNode === dom.transcript;
    dom.transcript.prepend(fragment);
    handleLive({ type: 'tool_requested', call });
    return { liveView, replayView, separate,
      tailKept: tail.parentNode === dom.transcript && tail.open };
  });
  expect(result.liveView).toEqual(result.replayView);
  expect(result.separate).toBe(true);
  expect(result.tailKept).toBe(true);
});

test('WEB-3 display preferences survive reload without storing conversation content', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('#nav-settings');
  await page.getByText('Single column', { exact: true }).click();
  await page.getByText('All steps', { exact: true }).click();
  const saved = await page.evaluate(() => JSON.parse(localStorage.getItem('clat.presentation.v1')));
  expect(saved).toMatchObject({ language:'system',messageLayout: 'column', processView: 'expanded' });
  expect(Object.keys(saved).sort()).toEqual(['inspector', 'inspectorWidth', 'language','messageLayout', 'processView', 'sidebar', 'theme']);
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(page.locator('#app')).toHaveAttribute('data-message-layout', 'column');
  expect(await page.evaluate(() => state.processView)).toBe('expanded');
});

test('WEB-3 background session repaint restores its own focus and never steals the draft focus', async ({ page }) => {
  await openWorkbench(page, hostInfo('history'));
  await expect(page.locator('.session-item').first()).toBeVisible(LIVE);
  const focus = await page.evaluate(() => {
    const button = dom['session-list'].querySelector('.session-item');
    openSessionMenu(state.sessions[0], 20, 20, button);
    renderSessions();
    const returned = document.activeElement === dom['session-list'].querySelector('.session-item');
    openSessionMenu(state.sessions[0], 20, 20, dom['session-list'].querySelector('.session-item'));
    window.dispatchEvent(new Event('resize'));
    const resized = document.activeElement === dom['session-list'].querySelector('.session-item');
    dom.prompt.focus();
    renderSessions();
    return { returned, resized, retained: document.activeElement === dom.prompt };
  });
  expect(focus).toEqual({ returned: true, resized: true, retained: true });
});

test('WEB-3 layout variants preserve drafts and disclosure node identity', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.evaluate(() => {
    addUserMessage('长中文提问 '.repeat(20));
    addToolCard('read_file', 'file.rs', null, false);
    addNoticeLine('read_file → allowed', 'permission_checked');
    const reply = addAssistantMessage();
    reply.appendBody('结论'); reply.finishBody();
  });
  const tool = page.locator('.tool-card').last();
  await expect(tool).toBeAttached({ timeout: 3000 });
  await tool.locator('summary').click();
  await page.fill('#prompt', '尚未提交的草稿');
  await page.click('#nav-settings');
  await page.getByText('Single column', { exact: true }).click();
  await page.getByText('All steps', { exact: true }).click();
  await expect(page.locator('#app')).toHaveAttribute('data-message-layout', 'column');
  await expect(tool).toHaveAttribute('open', '');
  await page.getByText('Work summaries', { exact: true }).click();
  await page.getByText('User bubbles', { exact: true }).click();
  await page.keyboard.press('Escape');
  await expect(page.locator('#prompt')).toHaveValue('尚未提交的草稿');
  await expect(page.locator('#app')).toHaveAttribute('data-message-layout', 'bubbles');
  await expect(tool).toHaveAttribute('open', '');
});

test('WEB-3 retains answers interactive cards errors and retry signals in event order', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.evaluate(() => {
    handleFrame({ event: 'replay.begin', data: '{}' });
    const events = [
      { type: 'user_message', seq: 1, turn: 1, text: 'inspect' },
      { type: 'tool_requested', seq: 2, call: { name: 'read_file', arguments: {} } },
      { type: 'permission_checked', seq: 3, tool: 'read_file', decision: 'allow' },
      { type: 'tool_finished', seq: 4, tool: 'read_file', output: 'ok' },
      { type: 'assistant_message', seq: 5, text: 'answer' },
      { type: 'permission_checked', seq: 6, tool: 'bash', decision: 'deny' },
      { type: 'retry_scheduled', seq: 7, retry: 1, delay_ms: 10 },
      { type: 'tool_finished', seq: 8, tool: 'bash', output: 'broken', is_error: true },
      { type: 'turn_ended', seq: 9, turn: 1, reason: { error: 'failed on replay' } },
      { type: 'turn_ended', seq: 10, turn: 1, reason: 'blocked' },
      { type: 'turn_ended', seq: 11, turn: 1, reason: { aborted: 'user' } },
      { type: 'turn_ended', seq: 12, turn: 1, reason: 'max_tokens' },
      { type: 'turn_ended', seq: 13, turn: 1, reason: 'interrupted' },
    ];
    events.forEach(handleReplay);
    onApprovalRequested({ rpc_id: 'web3-approval', request: { tool: 'bash' } });
    onQuestionNotice({ kind: 'question_requested', payload: {
      rpc_id: 'web3-question', question: { question: '继续吗？', options: [], allow_custom: true },
    } });
    // The live tool_finished shape (result.is_error) is a separate code path
    // from replay (event.is_error); drive both so F1 routing holds on each.
    handleLive({ type: 'tool_finished', result: { tool_name: 'bash', output: 'live broken', is_error: true } });
  });
  await expect(page.locator('.transcript > .tool-card.is-error')).toHaveCount(2);
  // F1: each failed card keeps its own event position and stays individually
  // visible. Replay seq=8 must sit between its retry notice and its turn-end
  // error notice; the live card must land after all earlier transcript
  // content — prepending either card is a regression, not a style choice.
  const failedCard = page.locator('.transcript > .tool-card.is-error[data-seq="8"]');
  await expect(failedCard).toHaveCount(1);
  await expect(failedCard).toBeVisible();
  expect(await page.evaluate(() => {
    const after = (earlier, later) => Boolean(earlier && later
      && (earlier.compareDocumentPosition(later) & Node.DOCUMENT_POSITION_FOLLOWING));
    const transcript = dom.transcript;
    const replayCard = transcript.querySelector('.tool-card.is-error[data-seq="8"]');
    const turnEndError = [...transcript.querySelectorAll('.trace-event')]
      .find((node) => node.textContent.includes('failed on replay'));
    const liveCard = transcript.querySelector('.tool-card.is-error:not([data-seq])');
    return {
      replayAfterRetry: after(transcript.querySelector('.trace-event[data-seq="7"]'), replayCard),
      replayBeforeOwnTurnEnd: after(replayCard, turnEndError),
      liveAfterEarlierContent: after(transcript.querySelector('.interaction-anchor:last-of-type'), liveCard),
    };
  })).toEqual({ replayAfterRetry: true, replayBeforeOwnTurnEnd: true, liveAfterEarlierContent: true });
  await expect(page.locator('.trace-event[data-event="retry_scheduled"][data-seq="7"]')).toBeVisible();
  const denied = page.locator('.trace-event[data-event="permission_checked"][data-seq="6"]');
  await expect(denied).toBeVisible();
  await denied.locator('summary').click();
  await expect(denied.locator('.tool-identity')).toContainText('bash');
  await expect(denied.locator('.tool-identity')).toHaveText(/\bdeny$/);
  for (const seq of [9, 10, 11, 12, 13]) {
    await expect(page.locator(`.trace-event[data-event="turn_ended"][data-seq="${seq}"]`)).toBeVisible();
  }
  await expect(page.locator('.approval-card')).toBeVisible();
  await page.click('#interaction-next');
  await expect(page.locator('.question-card')).toBeVisible();
  await expect(page.locator('.transcript > .msg[data-seq="5"]')).toBeVisible();
  // Live path routes the failed card identically: transcript child outside
  // summaries, Failed label preserved.
  const liveFailed = page.locator('.transcript > .tool-card.is-error', { hasText: 'live broken' });
  await expect(liveFailed).toHaveCount(1);
  await expect(liveFailed).toBeVisible();
});

test('settings categories and composer controls open their destinations', async ({ page }, testInfo) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('#nav-settings');
  for (const category of ['appearance', 'projects', 'models', 'utility', 'prompts', 'remote']) {
    await page.click(`[data-settings-category="${category}"]`);
    await expect(page.locator(`[data-settings-panel="${category}"]`)).toBeVisible();
  }
  await page.click('#nav-workbench');
  await page.click('#composer-permission');
  await expect(page.getByRole('dialog', { name: 'Permission mode' })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.click('#nav-workbench');
  await page.click('#model-picker-trigger');
  await page.click('#model-picker-manage');
  await expect(page.locator('[data-settings-panel="models"]')).toBeVisible();

  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'Back to list' }).click();
  await page.click('[data-settings-category="prompts"]');
  await expect(page.locator('.prompt-overview')).toBeVisible(LIVE);
});

test('session actions support right click keyboard and more button', async ({ page, context }, testInfo) => {
  await openWorkbench(page, hostInfo('history'));
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const row = page.locator('.session-item').first();
  await expect(row).toBeVisible(LIVE);
  await row.click({ button: 'right' });
  await expect(page.getByRole('menu', { name: 'Session actions' })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Copy session ID' })).toBeEnabled();

  await page.keyboard.press('Escape');
  await expect(row).toBeFocused();
  // A background snapshot may close a now-stale menu and repaint its source.
  // Keyboard focus must return to the same session, not to a detached button.
  await page.keyboard.press('Shift+F10');
  await expect(page.getByRole('menu')).toBeVisible();
  await page.evaluate(() => renderSessions());
  await expect(row).toBeFocused();
  await page.keyboard.press('Shift+F10');
  await expect(page.getByRole('menu')).toBeVisible();
  await page.getByRole('menuitem', { name: 'Copy session ID' }).click();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied).toMatch(/^[0-9a-f-]+$/i);
  expect(copied.length).toBeGreaterThan(16);
  await page.locator('.session-more').first().click();
  await page.getByRole('menuitem', { name: 'Rename session' }).click();
  const renameDialog = page.locator('dialog.clat-dialog');
  await expect(renameDialog).toBeVisible(LIVE);
  await renameDialog.locator('.workbench-dialog-actions .secondary').click();
  await expect(renameDialog).toBeHidden(LIVE);
  await page.locator('.session-more').first().click();
  await page.getByRole('menuitem', { name: 'Open session' }).click();
  await expect(page.getByRole('menu')).toHaveCount(0);
});

test('an idle conversation can be archived directly from the session menu', async ({ page }) => {
  await page.addInitScript(() => { window.confirm = () => false; });
  await openWorkbench(page, hostInfo('history'));
  const row = page.locator('#session-list li.active .session-item').first();
  await expect(row).toBeVisible(LIVE);
  await row.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Archive session…', exact: true }).click();
  await expect(page.locator('#session-list li.active')).toHaveCount(0, LIVE);
});

test('model intensity can be saved for the next run while the current run waits for approval', async ({ page }) => {
  let intensity = 'high';
  await page.route('**/api/model.settings.get', async (route) => {
    const response = await fetchBrowserRequest(route);
    const body = await response.json();
    body.value.current.thinking_levels = ['low', 'high', 'max'];
    body.value.current.thinking_level = intensity;
    await route.fulfill({ response, json: body });
  });
  await page.route('**/api/model.overrides.set', async (route) => {
    expect(route.request().postDataJSON()).toMatchObject({ field: 'thinking_level', state: 'set', value: 'max' });
    const response = await fetchBrowserRequest(route);
    const body = await response.json();
    if (body.ok) intensity = body.value.override.value;
    await route.fulfill({ response, json: body });
  });
  await openWorkbench(page, hostInfo('run-command'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.fill('#prompt', 'Start a run');
  await page.click('#send');
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await page.fill('#prompt', 'Keep this draft');
  await page.click('#model-picker-trigger');
  await expect(page.locator('#model-thinking')).toHaveValue('1', LIVE);
  await expect(page.locator('#model-thinking')).toBeEnabled();
  const save = page.waitForResponse('**/api/model.overrides.set');
  await page.locator('#model-thinking').press('End');
  const result = await (await save).json();
  expect(result.value?.override).toEqual({state: 'set', value: 'max'});
  await expect(page.locator('#model-thinking')).toBeEnabled(LIVE);
  await expect(page.locator('#model-thinking')).toHaveValue('2');
  await expect(page.locator('#prompt')).toHaveValue('Keep this draft');
  await page.keyboard.press('Escape');
  await expect(approval).toBeVisible();
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
});

test('session details show a copyable context report without changing the conversation or draft', async ({ page }) => {
  const entry = hostInfo('success');
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: entry.origin });
  await openWorkbench(page, entry);
  await page.fill('#prompt', 'Do not submit this draft');
  await page.click('#model-picker-trigger');
  await expect(page.locator('#model-thinking')).toBeDisabled();
  await page.keyboard.press('Escape');
  await openDetails(page);
  await page.click('#inspector-refresh');
  await expect(page.locator('#inspector-refresh')).toBeEnabled(LIVE);
  const response = page.waitForResponse('**/api/command.run');
  await page.click('#inspector-context');
  const { value: { context: snapshot } } = await (await response).json();
  const report = page.locator('#context-usage-reader');
  await expect(report).toBeVisible(LIVE);
  await expect(report.locator('[data-context-metric="total"]')).toContainText(snapshot.total.toLocaleString('en'));
  await expect(page.locator('.context-notice')).toHaveCount(0);
  await report.locator('footer button').click();
  await expect(report.getByRole('status')).not.toBeEmpty();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  const totalLabel = await page.evaluate(() => CLATI18n.t('context.total'));
  expect(copied).toContain(`${totalLabel}: ${snapshot.total} ${snapshot.unit}`);
  expect(copied).toContain(snapshot.estimator);
  await page.keyboard.press('Escape');
  await expect(report).toBeHidden();
  await expect(page.locator('#inspector-context')).toBeFocused();
  await expect(page.locator('#prompt')).toHaveValue('Do not submit this draft');
  await page.click('#inspector-models');
  await expect(page.locator('[data-settings-panel="models"]')).toBeVisible();
});

test('details context response cannot land in a newly selected session', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await openDetails(page);
  let release;
  const barrier = new Promise((resolve) => { release = resolve; });
  let received;
  const arrived = new Promise((resolve) => { received = resolve; });
  await page.route('**/api/command.run', async (route) => {
    const response = await fetchBrowserRequest(route);
    received();
    await barrier;
    await route.fulfill({ response });
  });
  await page.click('#inspector-context');
  await arrived;
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('.project-group:has(#session-list) [data-action=new-project-session]')).toBeEnabled(LIVE);
  release();
  await expect(page.locator('#inspector-context')).toBeEnabled(LIVE);
  await expect(page.locator('#context-usage-reader')).toBeHidden();
  await expect(page.locator('.context-notice')).toHaveCount(0);
  await expect(page.locator('#inspector-feedback')).toBeEmpty();
});

test('question cards replay to another client and first answer closes both', async ({ page, context }, testInfo) => {
  const entry = hostInfo('question');
  await openWorkbench(page, entry);
  await page.fill('#prompt', 'ask me');
  await page.click('#send');
  const card = page.locator('.question-card').last();
  await expect(card).toBeVisible(LIVE);
  await card.getByRole('button', { name: 'Decline', exact: true }).scrollIntoViewIfNeeded();
  await expect(card.locator('.question-description')).toHaveText('recommended');

  const other = await context.newPage();
  await other.goto(entry.origin);
  await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(other.locator('.question-card')).toHaveCount(1);
  await other.reload();
  await expect(other.locator('.question-card')).toHaveCount(1, LIVE);
  await other.locator('.question-card').getByRole('button', { name: 'stable', exact: true }).click();
  await other.locator('.question-card').getByRole('button', { name: 'Send answer', exact: true }).click();
  await expect(card.locator('button')).toHaveCount(0, LIVE);
  await expect(other.locator('.question-card button')).toHaveCount(0, LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await other.close();
});

test('question response failure retains custom input and retries only explicitly', async ({ page }) => {
  const entry = hostInfo('question');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
  await page.fill('#prompt', 'ask again');
  await page.click('#send');
  const card = page.locator('.question-card').last();
  await expect(card).toBeVisible(LIVE);
  let calls = 0;
  await page.route('**/api/question.respond', async (route) => {
    calls++;
    if (calls === 1) await route.fulfill({ status: 503, body: 'temporarily unavailable' });
    else await route.continue();
  });
  await card.getByRole('textbox', { name: 'Your answer' }).fill('my own answer');
  await card.getByRole('button', { name: 'Send answer', exact: true }).click();
  await expect(card.locator('.resolution')).toHaveAttribute('data-i18n-key', 'web.line_answer_retained_check_the_host_before_retrying_value', LIVE);
  await expect(card.getByRole('textbox')).toHaveValue('my own answer');
  expect(calls).toBe(1);
  await card.getByRole('button', { name: 'Send answer', exact: true }).click();
  await expect(card.locator('button')).toHaveCount(0, LIVE);
  expect(calls).toBe(2);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
});

test('question notices deduplicate safely and stale failures cannot reopen a resolved card', async ({ page }, testInfo) => {
  await openWorkbench(page, hostInfo('success'));
  await page.setViewportSize({ width: 390, height: 844 });
  const requested = (id) => ({ kind: 'question_requested', payload: {
    rpc_id: id, question: { question: '<img src=x onerror=alert(1)>', options: [], allow_custom: false },
  } });
  await page.evaluate((notice) => { onNotice(notice); onNotice(notice); }, requested('first'));
  await expect(page.locator('.question-card')).toHaveCount(1);
  await expect(page.locator('.question-card img')).toHaveCount(0);
  let release;
  const barrier = new Promise((resolve) => { release = resolve; });
  let started;
  const inFlight = new Promise((resolve) => { started = resolve; });
  let calls = 0;
  await page.route('**/api/question.respond', async (route) => {
    calls++;
    started();
    await barrier;
    await route.fulfill({ status: 503, body: 'delayed failure' });
  });
  const first = page.locator('.question-card').first();
  await first.getByRole('button', { name: 'Send answer', exact: true }).click();
  await expect(first.locator('.resolution')).toHaveAttribute('data-i18n-key', 'web.question_select_or_answer');
  expect(calls).toBe(0);
  await first.getByRole('textbox').fill('retained draft');
  await first.getByRole('button', { name: 'Send answer', exact: true }).click();
  await inFlight;
  await expect(first.getByRole('button', { name: 'Decline', exact: true })).toBeDisabled();
  await page.evaluate((notice) => {
    onNotice({ kind: 'question_resolved', payload: { rpc_id: 'first' } });
    onNotice(notice);
  }, requested('second'));
  const second = page.locator('.question-card').last();
  await second.getByRole('textbox').fill('new question draft');

  release();
  await expect(first).toHaveAttribute('data-sending', 'false');
  await expect(first.locator('button')).toHaveCount(0);
  await expect(second.getByRole('textbox')).toHaveValue('new question draft');
  await page.evaluate(() => closeQuestionCards());
  await expect(page.locator('.question-card button')).toHaveCount(0);
  expect(calls).toBe(1);
});

test('question options without custom input allow explicit decline', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.evaluate(() => onNotice({ kind: 'question_requested', payload: {
    rpc_id: 'options-only', question: { question: 'Proceed?',
      options: [{ label: 'Yes', description: 'Continue work' }], allow_custom: false },
  } }));
  const card = page.locator('.question-card').last();
  await expect(card.getByRole('textbox')).toHaveCount(0);
  await page.route('**/api/question.respond', async (route) => {
    expect(route.request().postDataJSON()).toEqual({ rpcId: 'options-only', answer: { kind: 'declined' } });
    await route.fulfill({ json: { ok: true, value: {} } });
  });
  await card.getByRole('button', { name: 'Decline', exact: true }).click();
  await expect(card.locator('.resolution')).toHaveAttribute('data-i18n-key', 'web.answer_accepted');
  await expect(card.locator('button')).toHaveCount(0);
});

test('reconnect during approval shows each identical admission once', async ({ page, context }) => {
  const entry = hostInfo('run-command');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
  for (let round = 1; round <= 2; round++) {
    await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
    await page.fill('#prompt', 'same admitted input');
    await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
    await page.click('#send');
    await expect(page.locator('.approval-card').last()).toBeVisible(LIVE);
    const other = await context.newPage();
    await other.goto(entry.origin);
    await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await expect(other.locator('.approval-card').last()).toBeVisible(LIVE);
    await expect(other.locator('.msg.user')).toHaveCount(round, LIVE);
    await other.reload();
    await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await expect(other.locator('.approval-card').last()).toBeVisible(LIVE);
    await expect(other.locator('.msg.user')).toHaveCount(round, LIVE);
    await other.locator('.approval-card').last().locator('button.ghost').click();
    await expect(other.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
    await other.reload();
    await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await expect(other.locator('.msg.user')).toHaveCount(round, LIVE);
    await other.close();
  }
  // This fixture is shared with the original fresh-session acceptance test.
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
});

test('model profiles are editable in PWA and broadcast without echoing API keys', async ({ page, context }) => {
  const entry = hostInfo('success');
  await openWorkbench(page, entry);
  await page.click('#model-picker-trigger');
  await expect(page.locator('#model-picker-list .model-choice')).not.toHaveCount(0);
  await page.keyboard.press('Escape');
  await page.click('#nav-settings');
  await page.click('[data-settings-category="models"]');
  const other = await context.newPage();
  await other.goto(entry.origin);
  await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await other.click('#nav-settings');
  await other.click('[data-settings-category="models"]');
  const name = 'browser-profile-' + Date.now();
  const secret = 'browser-key-do-not-return';
  const responseBodies = [];
  page.on('response', (response) => {
    if (response.url().includes('/api/model.')) responseBodies.push(response.text());
  });
  await page.click('#model-profile-new');
  await page.fill('#model-profile-name', name);
  await page.fill('#model-profile-model', 'browser-test-model');
  await page.fill('#model-profile-endpoint', 'https://example.invalid/v1');
  await page.fill('#model-profile-key', secret);
  await page.click('#model-profile-save');
  await expect(page.locator('#model-settings-saved')).toHaveAttribute('data-i18n-key', 'web.profile_saved_choose_use_to_activate_it', LIVE);
  await expect(page.locator('#model-profile-key')).toHaveValue('');
  await page.click('#nav-workbench');
  await chooseModel(page, name);
  await expect(other.locator('#model-current')).toContainText('browser-test-model', LIVE);
  await expect.poll(()=>other.evaluate(name=>rpc('model.profile.get',{name}).then(view=>view.credential_set),name),LIVE).toBe(true);
  await page.click('#nav-settings');
  await page.click('[data-settings-category="models"]');
  await page.getByRole('button', { name: 'Edit profile ' + name, exact: true }).click();
  expect((await page.evaluate(name=>rpc('model.profile.get',{name}),name)).credential_set).toBe(true);
  await expect(page.locator('#model-profile-key')).toHaveValue('');
  await page.click('#model-profile-save');
  await expect(page.locator('#model-settings-saved')).toHaveAttribute('data-i18n-key', 'web.profile_saved_choose_use_to_activate_it', LIVE);
  await expect.poll(()=>other.evaluate(name=>rpc('model.profile.get',{name}).then(view=>view.credential_set),name),LIVE).toBe(true);
  await page.check('#model-profile-clear-key');
  await page.click('#model-profile-save');
  await expect(page.locator('#model-settings-saved')).toHaveAttribute('data-i18n-key', 'web.profile_saved_choose_use_to_activate_it', LIVE);
  await page.getByRole('button', { name: 'Edit profile ' + name, exact: true }).click();
  await expect.poll(()=>page.evaluate(name=>rpc('model.profile.get',{name}).then(view=>view.credential_set),name),LIVE).toBe(false);
  await page.click('#nav-workbench');
  await chooseModel(page, name);
  await expect.poll(()=>other.evaluate(name=>rpc('model.profile.get',{name}).then(view=>view.credential_set),name),LIVE).toBe(false);
  await page.click('#nav-settings');
  await page.click('[data-settings-category="models"]');
  await page.getByRole('button', { name: 'Edit profile ' + name, exact: true }).click();
  await page.fill('#model-profile-model', 'browser-edited-model');
  await page.click('#model-profile-save');
  await expect(page.locator('#model-settings-saved')).toHaveAttribute('data-i18n-key', 'web.profile_saved_choose_use_to_activate_it', LIVE);
  await page.click('#nav-workbench');
  await chooseModel(page, name);
  await expect(other.locator('#model-current')).toContainText('browser-edited-model', LIVE);
  const responses = await Promise.all(responseBodies);
  expect(responses.every((response) => !response.includes(secret))).toBeTruthy();
  await page.click('#nav-settings');
  await page.click('[data-settings-category="models"]');
  await page.getByRole('button', { name: 'Delete profile ' + name, exact: true }).click();
  const deleteProfile = page.locator('dialog.clat-dialog');
  await expect(deleteProfile).toBeVisible(LIVE);
  await deleteProfile.locator('[data-role="accept"]').click();
  await other.click('#nav-workbench');
  await other.click('#model-picker-trigger');
  await expect(other.getByRole('radio', { name: 'Use ' + name, exact: true })).toHaveCount(0, LIVE);
  await other.close();
});

test('companion utility policy and manual suggestion stay preview-only', async ({ page }) => {
  const entry = hostInfo('success');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  const suggestionAction = page.locator('#add-suggestion');
  await expect(suggestionAction).toBeDisabled();

  await page.click('#nav-settings');
  await page.click('[data-settings-category="utility"]');
  await expect(page.locator('#utility-naming-enabled')).toBeChecked();
  await page.check('#utility-suggestions-enabled');
  await expect(page.locator('#utility-settings-saved')).toHaveAttribute('data-i18n-key', 'web.utility_policy_saved_for_every_connected_frontend', LIVE);
  await page.click('#nav-workbench');
  await page.fill('#prompt', 'Review the current session state.');
  await page.click('#send');
  await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', { timeout: 30_000 });
  await expect(page.locator('#prompt')).toHaveValue('');
  await page.click('#composer-add');
  await expect(suggestionAction).toBeEnabled();
  await suggestionAction.click();
  await expect(page.locator('#suggestion-panel')).toBeVisible(LIVE);
  const suggestion = await page.locator('#suggestion-text').textContent();
  expect(suggestion.trim()).not.toBe('');
  await page.click('#suggestion-use');
  await expect(page.locator('#prompt')).toHaveValue(suggestion.trim());
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await page.click('#nav-settings');
  await page.click('[data-settings-category="utility"]');
  await page.uncheck('#utility-suggestions-enabled');
  await expect(page.locator('#utility-settings-saved')).toHaveAttribute('data-i18n-key', 'web.utility_policy_saved_for_every_connected_frontend', LIVE);
  await page.click('#nav-workbench');
  await expect(suggestionAction).toBeDisabled();
});

test('delayed utility policy reads cannot overwrite a saved policy', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  const suggestionAction = page.locator('#add-suggestion');
  await expect(suggestionAction).toBeDisabled();

  // 2026-09-16 病历的两类全量负载时序，本测试各钉一条：
  // ①保存前发出的策态读取在保存完成后才落地（晚于保存触发的新鲜
  //   重取），旧响应成为最后一次写入，把刚保存的策略打回旧值；
  // ②后台刷新重绘表单，把用户未保存的编辑（uncheck）复位。
  const gates = [];
  await page.route('**/api/model.utility.get', async (route) => {
    const gate = gates.shift();
    if (!gate) {
      await route.continue();
      return;
    }
    const response = await fetchBrowserRequest(route);
    await gate.promise;
    await route.fulfill({ response });
  });

  await page.click('#nav-settings');
  await page.click('[data-settings-category="utility"]');
  await expect(page.locator('#utility-naming-enabled')).toBeChecked();

  let releaseStaleRead;
  gates.push({ promise: new Promise((resolve) => { releaseStaleRead = resolve; }) });
  await page.evaluate(() => { refreshUtilitySettings() });
  await page.check('#utility-suggestions-enabled');
  await expect(page.locator('#utility-settings-saved')).toHaveAttribute('data-i18n-key', 'web.utility_policy_saved_for_every_connected_frontend', LIVE);
  await page.click('#nav-workbench');
  await page.fill('#prompt', 'Review the current session state.');
  await page.click('#send');
  await expect(page.locator('.msg.user')).toHaveCount(1, LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', { timeout: 30_000 });
  await expect(page.locator('#prompt')).toHaveValue('');
  await expect(suggestionAction).toBeEnabled();
  let releaseFreshRead;
  gates.push({ promise: new Promise((resolve) => { releaseFreshRead = resolve; }) });
  await page.evaluate(() => { refreshUtilitySettings() });
  releaseStaleRead();
  // 让扣住的旧响应落地并被消费——未修复时它会把策态打回旧值。
  await page.waitForTimeout(500);
  await expect(suggestionAction).toBeEnabled();
  releaseFreshRead();

  // ②后台重绘不覆盖用户最新编辑：扣住保存后的新鲜读取（内容为
  // ON），uncheck 之后放行——重绘不得把勾选框复位。
  let releasePostEditRead;
  gates.push({ promise: new Promise((resolve) => { releasePostEditRead = resolve; }) });
  await page.evaluate(() => { refreshUtilitySettings() });
  await page.click('#nav-settings');
  await page.click('[data-settings-category="utility"]');
  await expect(page.locator('#utility-suggestions-enabled')).toBeChecked();
  await page.uncheck('#utility-suggestions-enabled');
  releasePostEditRead();
  // 未修复时这条新鲜读取落地会把勾选框复位成 ON（渲染覆盖用户编辑）
  await page.waitForTimeout(500);
  await expect(page.locator('#utility-suggestions-enabled')).not.toBeChecked();
  await expect(page.locator('#utility-settings-saved')).toHaveAttribute('data-i18n-key', 'web.utility_policy_saved_for_every_connected_frontend', LIVE);
  await page.click('#nav-workbench');
  await expect(suggestionAction).toBeDisabled();
});

test('model picker closes with Escape and restores keyboard focus', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.click('#model-picker-trigger');
  await expect(page.locator('#model-picker')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.locator('#model-picker')).not.toBeVisible();
  await expect(page.locator('#model-picker-trigger')).toBeFocused();
});

for (const transition of ['input', 'new', 'close']) {
test(`delayed profile reads cannot overwrite newer form state: ${transition}`, async ({ page }, testInfo) => {
  const entry = hostInfo('success');
  const name = 'mf2-stale-profile';
  const api = (method, data) => page.request.post(`${entry.origin}/api/${method}`, {
    headers: { Authorization: `Bearer ${entry.token}` }, data,
  });
  await api('model.profile.save', { name, protocol: 'open_ai_compatible', model: 'old-model',
    endpoint: 'https://example.invalid/v1', request_path: '/chat/completions' });
  await openWorkbench(page, entry);
  await page.click('#nav-settings');
  await page.click('[data-settings-category="models"]');
  await page.click('#model-profile-new');
  let release;
  const barrier = new Promise((resolve) => { release = resolve; });
  let requested;
  const started = new Promise((resolve) => { requested = resolve; });
  await page.route('**/api/model.profile.get', async (route) => {
    const response = await fetchBrowserRequest(route);
    requested();
    await barrier;
    await route.fulfill({ response });
  });
  const edit = page.getByRole('button', { name: 'Edit profile ' + name, exact: true });
  await page.fill('#model-profile-model', 'newer-user-draft');
  await page.fill('#model-profile-key', 'unsaved-key');
  await page.check('#model-profile-clear-key');
  await edit.click();
  await started;
  if (transition === 'input') {
    await page.fill('#model-profile-model', 'newer-user-draft-after-read');
  } else if (transition === 'new') {
    await page.click('#model-profile-cancel');
    await page.click('#model-profile-new');
    await expect(page.locator('#model-profile-name')).toBeFocused();
    await expect(page.locator('#model-profile-key')).toHaveValue('');
    await expect(page.locator('#model-profile-clear-key')).not.toBeChecked();
  } else if (transition === 'close') {
    await page.click('#nav-workbench');
    await expect(page.locator('#settings-dialog')).not.toBeVisible();
    await page.click('#nav-settings');
    await page.click('[data-settings-category="models"]');
  }
  release();
  await expect(edit).toBeEnabled(LIVE);
  const expected = { input: 'newer-user-draft-after-read', new: '', close: 'newer-user-draft' };
  await expect(page.locator('#model-profile-model')).toHaveValue(expected[transition]);
  await api('model.profile.delete', { name });
});
}

test('project tabs keep drafts and permission state isolated', async ({ page, context }) => {
  const entry = hostInfo('success');
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'clat-project-tab-'));
  try {
    await openWorkbench(page, entry);
    await page.fill('#prompt', 'Keep this draft in the first project');
    await page.click('#nav-settings');
    await page.click('[data-settings-category="projects"]');
    await page.fill('#workspace-root', directory);
    await page.click('#workspace-open');
    // B 档：错误面板非空即行为（诊断措辞不钉死）。
    await expect(page.locator('#workspace-error')).not.toHaveText('', LIVE);
    await page.check('#workspace-trust');
    await page.click('#workspace-open');
    await expect(page.locator("#project-root")).toHaveText(fs.realpathSync(directory), LIVE);
    const secondUrl=page.url();
    const other = await context.newPage();
    await other.goto(secondUrl);
    await expect(other.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await other.locator('#composer-permission:visible').click();
    await other.locator('.composer-permission-option[data-mode=read-only]:visible').click();
    await expect(other.locator('#composer-permission')).toHaveAttribute('data-mode','read-only', LIVE);
    await page.click('[data-project-route=default]');
    await expect(page.locator('#prompt')).toHaveValue('Keep this draft in the first project');
    await expect(page.locator('#composer-permission')).toHaveAttribute('data-mode','workspace-write');
    await other.close();
    await page.click('#nav-workbench');
    await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live');
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
});

function currentRssBytes(pid) {
  const kib = Number.parseInt(
    execFileSync('ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8' }).trim(),
    10,
  );
  if (!Number.isFinite(kib)) throw new Error(`invalid RSS for pid ${pid}`);
  return kib * 1024;
}

async function measureRss(pid, action) {
  const idleRssBytes = currentRssBytes(pid);
  let peakRssBytes = idleRssBytes;
  const started = Date.now();
  const sampler = setInterval(() => {
    peakRssBytes = Math.max(peakRssBytes, currentRssBytes(pid));
  }, 50);
  try {
    await action();
    await new Promise((resolve) => setTimeout(resolve, 100));
    peakRssBytes = Math.max(peakRssBytes, currentRssBytes(pid));
  } finally {
    clearInterval(sampler);
  }
  return { idleRssBytes, peakRssBytes, elapsedMs: Date.now() - started };
}

function crc32(parts) {
  const table = new Uint32Array(256);
  for (let index = 0; index < 256; index += 1) {
    let value = index;
    for (let bit = 0; bit < 8; bit += 1) {
      value = (value >>> 1) ^ ((value & 1) ? 0xedb88320 : 0);
    }
    table[index] = value >>> 0;
  }
  let crc = 0xffffffff;
  for (const part of parts) {
    for (const byte of part) crc = table[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const name = Buffer.from(type, 'ascii');
  const chunk = Buffer.allocUnsafe(data.length + 12);
  chunk.writeUInt32BE(data.length, 0);
  name.copy(chunk, 4);
  data.copy(chunk, 8);
  chunk.writeUInt32BE(crc32([name, data]), chunk.length - 4);
  return chunk;
}

function solidPng(width, height, rgb) {
  const rowBytes = 1 + (width * 3);
  const raw = Buffer.alloc(rowBytes * height);
  for (let y = 0; y < height; y += 1) {
    const row = y * rowBytes;
    raw[row] = 0;
    for (let x = 0; x < width; x += 1) {
      const offset = row + 1 + (x * 3);
      raw[offset] = rgb[0];
      raw[offset + 1] = rgb[1];
      raw[offset + 2] = rgb[2];
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 2;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk('IHDR', header),
    pngChunk('IDAT', zlib.deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function makeLiveColorFixtures() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'clat-live-glm-pwa-'));
  const green = path.join(root, 'green.png');
  const yellow = path.join(root, 'yellow.png');
  fs.writeFileSync(green, solidPng(256, 256, [0, 210, 0]));
  fs.writeFileSync(yellow, solidPng(256, 256, [235, 225, 0]));
  return { root, green, yellow };
}

function makeNearLimitPngFixtures() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'clat-mm5-pwa-'));
  const source = fs.readFileSync(path.join(__dirname, '..', '..', 'icons', 'icon-512.png'));
  if (source.subarray(source.length - 8, source.length - 4).toString('ascii') !== 'IEND') {
    throw new Error('fixture source does not end in IEND');
  }
  const targetBytes = (8 * 1024 * 1024) - 4096;
  const payloadBytes = targetBytes - source.length - 12;
  const type = Buffer.from('rNDm', 'ascii'); // ancillary, private, reserved bit valid
  const paths = [];
  for (let imageIndex = 0; imageIndex < 4; imageIndex += 1) {
    const payload = Buffer.allocUnsafe(payloadBytes);
    let state = (0x9e3779b9 ^ imageIndex) >>> 0;
    for (let offset = 0; offset < payload.length; offset += 1) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      payload[offset] = state & 0xff;
    }
    const chunk = Buffer.allocUnsafe(payload.length + 12);
    chunk.writeUInt32BE(payload.length, 0);
    type.copy(chunk, 4);
    payload.copy(chunk, 8);
    chunk.writeUInt32BE(crc32([type, payload]), chunk.length - 4);
    const output = Buffer.concat([source.subarray(0, source.length - 12), chunk, source.subarray(source.length - 12)]);
    const fixturePath = path.join(root, `near-limit-${imageIndex + 1}.png`);
    fs.writeFileSync(fixturePath, output);
    paths.push(fixturePath);
  }
  return { root, paths, rawBytes: targetBytes * paths.length };
}

async function dispatchImageFileGesture(page, selector, eventName, fixturePath) {
  const base64 = fs.readFileSync(fixturePath).toString('base64');
  await page.evaluate(({ targetSelector, type, bytes }) => {
    const binary = atob(bytes);
    const data = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) data[index] = binary.charCodeAt(index);
    const transfer = new DataTransfer();
    transfer.items.add(new File([data], 'gesture.png', { type: 'image/png' }));
    const event = type === 'paste'
      ? new ClipboardEvent(type, { bubbles: true, cancelable: true, clipboardData: transfer })
      : new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer });
    document.querySelector(targetSelector).dispatchEvent(event);
  }, { targetSelector: selector, type: eventName, bytes: base64 });
}

// —— 验收①：一轮真实 run（流式 → 工具卡 → 审批 Allow → 终审）——
test.describe('acceptance ① approval + run lifecycle', () => {
  test('prompt → approval allow → tool executes → settled completed', async ({ page }) => {
    const entry = hostInfo('run-command');
    await openWorkbench(page, entry);

    await page.fill('#prompt', 'run echo please');
    await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
    await page.click('#send');
    await expect(page.locator('.msg.user .body')).toHaveText('run echo please', LIVE);

    const card = page.locator('.approval-card').first();
    await expect(card).toBeVisible(LIVE);
    await expect(card.locator('.args')).toContainText('run_command', LIVE);
    await card.locator('button.primary').click(); // Allow

    await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
    // ORDER-1（AG-DOGFOOD-5）：同一 call_id 恰一张卡——请求与结果合并在
    // 同一张 run_command 卡上（旧断言的 2 张 = 三卡缺陷的计数）。
    const results = page.locator('.tool-card').filter({ has: page.locator('.tool-identity', { hasText: 'run_command' }) });
    await expect(results).toHaveCount(1, LIVE);
    await revealWorkRecord(results.first());
    await expect(results.first()).toBeVisible(LIVE);
  });

  // —— 验收①的 Deny 腿 + 验收②：会话管理（新会话 → 拒绝 → 侧栏/重命名）
  test('fresh session → approval deny → no tool → sessions + rename', async ({ page }) => {
    const entry = hostInfo('run-command');
    await openWorkbench(page, entry);

    // 新会话（上一条测试的会话已含 run_command 结果——模型不再请求
    // 工具；新会话保证审批确定性）。等待重建完成的确定性屏障：历史
    // user 消息被清（重放骨架清空）+ composer 解锁（切换防抖）——
    // 点击不等待异步处理器，直接发 prompt 会与 session.new 跨连接
    // 竞态（e2e 实锤：prompt.send 先落地 → run 活跃 → new 被拒）。
    await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
    await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
    await expect(page.locator('#send')).toBeEnabled(LIVE);
    await page.fill('#prompt', 'try a command');
    await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
    await page.click('#send');

    const card = page.locator('.approval-card').first();
    await expect(card).toBeVisible(LIVE);
    await card.locator('button.ghost').click(); // Deny

    await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
    // 被拒调用「从不执行」：只有模型请求卡（1 张），没有执行结果卡
    //（tool_finished 才带结果体）。
    await expect(page.locator('.tool-card')).toHaveCount(1);

    // 当前会话进入侧栏，刷新后仍能从 journal 重建。宿主在其他
    // 用例中也会产生会话，不能把整个侧栏数量钉为 2。
    await expect(page.locator('#session-list li.active')).toHaveCount(1, LIVE);
    await page.reload();
    await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await expect(page.locator('#session-list li.active')).toHaveCount(1, LIVE);
    await expect(page.locator('.msg.user .body').last()).toHaveText('try a command', LIVE);

    // 重命名走「会话菜单 → 应用内对话框」：原生 window.prompt 在桌面
    // webview（wry WKWebView 未实现 JS 对话框面板）中是静默 no-op。
    await page.locator('#session-list li.active .session-more').click();
    await page.getByRole('menuitem', { name: 'Rename session' }).click();
    const renameDialog = page.locator('dialog.clat-dialog');
    await expect(renameDialog).toBeVisible(LIVE);
    await renameDialog.locator('input').fill('renamed by e2e');
    await renameDialog.locator('.workbench-dialog-actions .primary').click();
    await expect(page.locator('#session-title')).toHaveText('renamed by e2e', LIVE);
  });
});

// User titles are data; visual clipping is reviewed manually.
test('session titles retain full user text across rename and reload', async ({ page }) => {
  // 模拟桌面 webview：window.prompt 不可用时重命名仍须可用（应用内对话框）。
  await page.addInitScript(() => { window.prompt = () => undefined; });
  await openWorkbench(page, hostInfo('success'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]'); await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'title persistence'); await page.click('#send');
  await expect(page.locator('.msg.assistant').last()).toBeVisible(LIVE);
  await expect(page.locator('#cancel')).toBeHidden(LIVE);
  await page.evaluate(() => refreshWorkbench());
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).not.toBeNull();
  const id = await page.evaluate(() => state.sessionId);
  const titles = ['这条标题用来验证窄视口下会话标题只做视觉省略而完整保存不会把残缺词句写回存储层',
    '修复生产环境中用户登录失败以及无法访问的问题场景'];
  for (const title of titles) {
    await page.locator('#session-list li.active .session-item').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Rename session' }).click();
    const renameDialog = page.locator('dialog.clat-dialog');
    await expect(renameDialog).toBeVisible(LIVE);
    await renameDialog.locator('input').fill(title);
    await renameDialog.locator('.workbench-dialog-actions .primary').click();
    await expect(page.locator('#session-title')).toHaveText(title, LIVE);
    expect(await page.evaluate(async id => (await rpc('session.list', {})).sessions.find(s => s.id === id).title, id)).toBe(title);
  }
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state','live',LIVE);
  await expect(page.locator('#session-title')).toHaveText(titles.at(-1), LIVE);
});

test('settings expose the default-deny WeChat binding surface', async ({ page }) => {
  const entry = hostInfo('success');
  await openWorkbench(page, entry);

  await page.click('#nav-settings');
  await page.click('[data-settings-category="remote"]');
  await expect(page.locator('#settings-dialog')).toBeVisible(LIVE);

  await expect(page.locator('#remote-tab-wechat-state')).toHaveAttribute('data-bound', 'false', LIVE);
  await expect(page.locator('#remote-tab-wechat-counts')).toHaveAttribute('data-paired', '0', LIVE);
  await expect(page.locator('#remote-tab-wechat-counts')).toHaveAttribute('data-chats', '0', LIVE);

  await expect(page.locator('#remote-bind')).toBeEnabled();
  await expect(page.locator('#remote-pair')).toBeHidden();
  await expect(page.locator('#remote-unbind')).toBeHidden();
  await expect(page.locator('#wechat-qr')).toBeHidden();
  await expect(page.locator('#remote-pairing')).toBeHidden();
  await expect(page.locator('#remote-feishu-receive')).toBeHidden();
  for (const language of ['zh-Hans', 'zh-Hant', 'en']) {
    await page.evaluate(async language => { await CLATI18n.setLanguage(language); }, language);
    // B 档：绑定状态跨语言切换不变（机器契约，措辞随语言自由变）。
    await expect(page.locator('#remote-tab-wechat-state')).toHaveAttribute('data-bound', 'false');
    await expect(page.locator('#remote-pair')).toBeHidden();
    await expect(page.locator('#wechat-qr')).toBeHidden();
  }
  await page.locator('#remote-tab-feishu').click();
  await expect(page.locator('#remote-tab-feishu')).toHaveAttribute('aria-selected', 'true');
  await page.evaluate(() => {
    const original = rpc;
    globalThis.remoteNavigationCalls = [];
    rpc = async (method, params) => {
      globalThis.remoteNavigationCalls.push(method);
      return original(method, params);
    };
    openSettings('wechat');
  });
  await expect(page.locator('[data-settings-panel="remote"]')).toBeVisible();
  await expect(page.locator('#remote-tab-wechat')).toHaveAttribute('aria-selected', 'true');
  await page.evaluate(() => openSettings('feishu'));
  await expect(page.locator('#remote-tab-feishu')).toHaveAttribute('aria-selected', 'true');
  await page.evaluate(() => openSettings('wechat'));
  await expect(page.locator('#remote-tab-wechat')).toHaveAttribute('aria-selected', 'true');
  const calls = await page.evaluate(() => globalThis.remoteNavigationCalls);
  expect(calls).not.toContain('wechat.binding.start');
  expect(calls).not.toContain('wechat.binding.unbind');
  expect(calls).not.toContain('wechat.pairing.create');
});

test('a new prompt in an overflowing conversation stays at the bottom through the first reply', async ({ page }) => {
  await page.setViewportSize({ width: 1080, height: 480 });
  await openWorkbench(page, hostInfo('reasoning'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  const viewport = page.locator('#transcript-scroll');
  const replies = page.locator('#transcript > .msg.assistant .body');
  const completed = page.locator('#transcript > .verdict.completed');
  const longQuestion = title => [title, ...Array.from({ length: 9 }, (_, i) => `Line ${i + 1}`)].join('\n');
  for (const turn of [1, 2]) {
    await page.fill('#prompt', longQuestion(`Earlier question ${turn}`));
    await page.click('#send');
    await expect(completed).toHaveCount(turn, LIVE);
  }

  await viewport.evaluate(node => {
    const transcript = node.querySelector('#transcript');
    globalThis.bottomFollowFrames = [];
    const observer = new ResizeObserver(() => {
      if (transcript.querySelectorAll(':scope > .msg.user').length !== 3) return;
      globalThis.bottomFollowFrames.push({
        gap: node.scrollHeight - node.clientHeight - node.scrollTop,
        following: node.dataset.followingLatest === 'true',
      });
    });
    observer.observe(transcript);
    observer.observe(node);
  });
  await page.fill('#prompt', longQuestion('Next question in an existing conversation'));
  if (await viewport.getAttribute('data-following-latest') === 'false') await page.click('#back-to-latest');
  await expect.poll(() => viewport.evaluate(node => ({
    overflowing: node.scrollHeight > node.clientHeight * 2,
    atBottom: Math.abs(node.scrollHeight - node.clientHeight - node.scrollTop) <= 1,
  }))).toEqual({ overflowing: true, atBottom: true });
  await page.click('#send');
  await expect(completed).toHaveCount(3, LIVE);
  await expect(replies.last()).not.toBeEmpty();
  const frames = await page.evaluate(() => globalThis.bottomFollowFrames);
  expect(frames.length).toBeGreaterThan(1);
  expect(frames.filter(({ gap, following }) => gap > 1 || !following)).toEqual([]);
  await expect.poll(() => viewport.evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop)).toBeLessThanOrEqual(1);

  await viewport.hover();
  await page.mouse.wheel(0, -160);
  await expect(viewport).toHaveAttribute('data-following-latest', 'false');
  await page.click('#back-to-latest');
  await expect(viewport).toHaveAttribute('data-following-latest', 'true');
  await expect.poll(() => viewport.evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop)).toBeLessThanOrEqual(1);
});

test('refreshing unchanged run status leaves the visible round text in place', async ({ page }) => {
  await openWorkbench(page, hostInfo('run-command'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'Keep the round running while an approval is pending');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);

  const retained = await page.evaluate(async () => {
    const now = Date.now;
    const fixed = now();
    Date.now = () => fixed;
    try {
      await refreshWorkbench();
      const clock = document.querySelector('.round-process-heading[data-running=true] .round-clock');
      const request = document.querySelector('#transcript [data-event=model_requested] small');
      const clockText = clock.firstChild, requestText = request.firstChild;
      await refreshWorkbench();
      return { clock: clockText === clock.firstChild, request: requestText === request.firstChild };
    } finally { Date.now = now; }
  });
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed').last()).toBeVisible(LIVE);
  expect(retained).toEqual({ clock: true, request: true });
});

// —— 验收③：run 进行中 F5 → 视图完整恢复、流式继续（INV-W3）——
test('refresh mid-run rebuilds the view and streaming continues', async ({ page }) => {
  const entry = hostInfo('long-stream');
  await openWorkbench(page, entry);

  await page.fill('#prompt', 'long stream');
  await page.click('#send');
  await page.waitForFunction(
    () => {
      const bodies = document.querySelectorAll('.msg.assistant .body');
      return bodies.length > 0 && bodies[bodies.length - 1].textContent.length > 4_000;
    },
    null,
    LIVE,
  );

  // F5：视图只从重放 + 活流重建（不依赖任何本地会话状态）。
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(page.locator('.msg.user .body')).toHaveText('long stream', LIVE);
  await expect(page.locator('.msg.assistant .body').first()).toBeVisible(LIVE);

  // 流式继续：重建后的正文仍在增长，最终 settled。
  await page.waitForFunction(
    () => {
      const bodies = document.querySelectorAll('.msg.assistant .body');
      return bodies.length > 0 && bodies[bodies.length - 1].textContent.length > 8_000;
    },
    null,
    LIVE,
  );
  await expect(page.locator('.verdict.completed')).toBeVisible({
    timeout: 60_000,
  });
});


test('tail history opens at the newest message and prepends without moving the reading anchor', async ({ page }) => {
  const entry = hostInfo('history');
  let historyRequests = 0;
  page.on('request', (request) => {
    if (request.url().endsWith('/api/session.history')) historyRequests += 1;
  });
  await openWorkbench(page, entry);

  await expect(page.locator('.transcript > .msg')).toHaveCount(50, LIVE);
  await expect(page.locator('.msg.user .body').last()).toHaveText('history question 27', LIVE);
  await expect(page.locator('#history-status')).toBeVisible(LIVE);
  const anchor = await page.evaluate(() => {
    const viewport = document.querySelector('#transcript-scroll').getBoundingClientRect();
    const rows = [...document.querySelectorAll('.transcript > [data-seq]')];
    const row = rows.find((candidate) => candidate.getBoundingClientRect().bottom >= viewport.top);
    return { seq: row.dataset.seq };
  });

  await page.click('#history-status');
  await expect(page.locator('.transcript > .msg')).toHaveCount(56, LIVE);
  await expect(page.locator('#history-status')).toBeHidden(LIVE);
  await expect(page.locator(`.transcript > [data-seq="${anchor.seq}"]`)).toBeInViewport();
  expect(historyRequests).toBe(1);
});

test('conversation map previews a turn and loads an unloaded message before jumping', async ({ page }) => {
  const entry = hostInfo('history');
  let historyRequests = 0;
  page.on('request', (request) => {
    if (request.url().endsWith('/api/session.history')) historyRequests += 1;
  });
  await openWorkbench(page, entry);
  const bars = page.locator('.message-map-item');
  const firstBar = bars.first();
  await firstBar.hover();
  await expect(page.locator('#message-map-preview')).toContainText('history question 00', LIVE);
  await bars.nth(1).hover();
  await expect(page.locator('#message-map-preview')).toBeVisible();
  await firstBar.hover();
  await expect(page.locator('#message-map-preview')).toContainText('history question 00', LIVE);
  const seq = await firstBar.getAttribute('data-seq');
  await firstBar.click();
  await expect(page.locator(`.transcript > .msg[data-seq="${seq}"]`)).toBeVisible(LIVE);
  expect(historyRequests).toBe(1);
});

test('a new round stays current when its outline arrives after the first reply', async ({ page }) => {
  await openWorkbench(page, hostInfo('success'));
  await page.fill('#prompt', 'map anchor round');
  await page.click('#send');
  await expect(page.locator('.msg.assistant').last()).toBeVisible(LIVE);
  await expect.poll(() => page.evaluate(() => state.runActive), LIVE).toBe(false);
  const outline = await page.evaluate(() => state.history.outline.slice());
  const next = await page.evaluate((entries) => {
    const last = entries.at(-1);
    const seq = last.seq + 10;
    const turn = last.turn + 1;
    handleLive({ type: 'run_started', prompt: 'map race round', client_message_id: 'map-race' });
    handleLive({ type: 'model_stream', event: { type: 'text_delta', delta: 'token before outline' } });
    onNotice({ kind: 'message_outline', payload: { entries: entries.concat([{
      seq, turn, role: 'user', renderable: true, preview: 'map race round', time_ms: Date.now(),
    }]) } });
    return { seq: String(seq), turn: String(turn) };
  }, outline);
  const user = page.locator('.transcript > .msg.user').last();
  await expect(user).toHaveAttribute('data-seq', next.seq);
  await expect(user).toHaveAttribute('data-turn', next.turn);
  await expect(page.locator('.message-map-item').last()).toHaveClass(/is-active/);
  await expect(page.locator('.message-map-item').last()).toHaveAttribute('data-seq', next.seq);
});

test('reloading during a run marks the round that is still running', async ({ page }) => {
  await openWorkbench(page, hostInfo('long-stream'));
  await page.fill('#prompt', 'map reload round');
  await page.click('#send');
  await expect(page.locator('.msg.user').last()).toContainText('map reload round', LIVE);
  await expect.poll(() => page.evaluate(() => state.runActive), LIVE).toBe(true);
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(page.locator('.msg.user').last()).toContainText('map reload round', LIVE);
  const current = page.locator('.transcript > .msg.user').last();
  await expect(current).toHaveAttribute('data-seq', /\d+/);
  await expect(page.locator('.message-map-item').last()).toHaveClass(/is-active/);
  await expect(page.locator('.message-map-item').last()).toHaveAttribute('data-seq', await current.getAttribute('data-seq'));
});

test('message Markdown is readable without turning model text into executable HTML', async ({ page }, testInfo) => {
  await openWorkbench(page, hostInfo('success'));
  await page.evaluate(() => {
    const bubble = addAssistantMessage();
    bubble.node.dataset.web2 = 'markdown';
    bubble.appendBody('**streaming**');
    window.web2Bubble = bubble;
  });
  const body = page.locator('[data-web2="markdown"] .body');
  await expect(body.locator('strong')).toHaveText('streaming', LIVE);
  await page.evaluate(() => window.web2Bubble.appendReasoning('**thinking**'));
  await expect(page.locator('[data-web2="markdown"] .reasoning-copy strong')).toHaveText('thinking', LIVE);
  await page.evaluate(() => window.web2Bubble.finishReasoning());
  await page.evaluate(() => {
    window.web2Bubble.appendBody('\n\n## Result\n- one\n- two\n\n```js\nconst x = 1\n```'
      + '\n\n<script id="web2-attack">alert(1)</script>'
      + '\n\n[bad](javascript:alert(1)) [good](https://example.com)'
      + '\n\n| Name | Count |\n| :--- | ---: |\n| **Ada** | 2 |'
      + '\n| `a\\|b` | <img id="table-attack" src=x onerror=alert(1)> |');
    window.web2Bubble.finishBody();
  });
  await expect(body.locator('strong').first()).toHaveText('streaming');
  await expect(body.locator('h3')).toHaveText('Result');
  await expect(body.locator('li')).toHaveCount(2);
  await expect(body.locator('pre code')).toHaveText('const x = 1');
  await expect(body).toContainText('<script id="web2-attack">');
  await expect(page.locator('#web2-attack')).toHaveCount(0);
  await expect(body.getByRole('button', {name:'good', exact:true})).toBeVisible();
  await expect(body.getByRole('button', {name:'bad', exact:true})).toHaveCount(0);
  await expect(body.getByRole('link', {name:'bad', exact:true})).toHaveCount(0);
  await expect(body.locator('table')).toHaveCount(1);
  await expect(body.locator('th')).toHaveCount(2);
  await expect(body.locator('tbody tr')).toHaveCount(2);
  await expect(body.locator('tbody tr').last().locator('code')).toHaveText('a|b');
  await expect(body.locator('tbody tr').last()).toContainText('<img id="table-attack"');
  await expect(page.locator('#table-attack')).toHaveCount(0);

  // A later model phase may resume the same bubble after an earlier response.
  await page.evaluate(() => {
    window.web2Bubble.appendBody('\n\nFinal `note`');
    window.web2Bubble.finishBody();
  });
  await expect(body.locator('code')).toHaveCount(3);
  await expect(body).toContainText('Final note');
});

test('long conversation map keeps bounded DOM and can jump from a virtual window', async ({ page }, testInfo) => {
  await openWorkbench(page, hostInfo('history'));
  const target = await page.locator('.msg.user[data-seq]').last().getAttribute('data-seq');
  await page.evaluate((targetSeq) => {
    state.history.outline = Array.from({ length: 5000 }, (_, index) => ({
      seq: index === 2500 ? Number(targetSeq) : 10000 + index,
      turn: Math.floor(index / 2) + 1,
      role: index % 2 ? 'assistant' : 'user',renderable:true,
      preview: index === 2500 ? '## **Jump** [here](https://example.com)' : `message ${index}`,
    }));
    renderMessageMap();
    const track = document.querySelector('#message-map-track');
    track.scrollTop = 1250 * MAP_ITEM_HEIGHT;
  }, target);
  const bars = page.locator('.message-map-item');
  await expect(page.locator(`.message-map-item[data-seq="${target}"]`)).toBeVisible(LIVE);
  expect(await bars.count()).toBeLessThanOrEqual(120);
  const selected = page.locator(`.message-map-item[data-seq="${target}"]`);
  await selected.hover();
  await expect(page.locator('#message-map-preview')).not.toContainText('**');
  const userPreview = page.locator('#message-map-preview .map-preview-row.is-user');
  const agentPreview = page.locator('#message-map-preview .map-preview-row.is-assistant');
  await expect(agentPreview).toContainText('message 2501');

  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });

  await selected.click();
  await expect(page.locator(`.transcript > .msg[data-seq="${target}"]`)).toBeVisible(LIVE);
  expect(await bars.count()).toBeLessThanOrEqual(120);
  await page.locator('#message-map-track').focus();
  await page.keyboard.press('Home');
  await expect(page.locator('.message-map-item[data-seq="10000"]')).toBeVisible(LIVE);
  await page.keyboard.press('End');
  await expect(page.locator('.message-map-item[data-seq="14998"]')).toBeVisible(LIVE);
  await page.locator('#message-map-track').evaluate((track) => { track.scrollTop = 1250 * 9; });
  await page.setViewportSize({ width: 1440, height: 1100 });
  const bottomVisibleSeq = await page.locator('#message-map-track').evaluate((track) =>
    10000 + 2 * (Math.ceil((track.scrollTop + track.clientHeight) / 9) - 1));
  await expect(page.locator(`.message-map-item[data-seq="${bottomVisibleSeq}"]`)).toBeAttached(LIVE);
});

test('scrolling within 512px of the top automatically loads one earlier page', async ({ page }) => {
  const entry = hostInfo('history');
  let historyRequests = 0;
  page.on('request', (request) => {
    if (request.url().endsWith('/api/session.history')) historyRequests += 1;
  });
  await openWorkbench(page, entry);
  await expect(page.locator('.transcript > .msg')).toHaveCount(50, LIVE);
  await page.locator('#transcript-scroll').evaluate((viewport) => { viewport.scrollTop = 400; });
  await expect(page.locator('.transcript > .msg')).toHaveCount(56, LIVE);
  expect(historyRequests).toBe(1);
});

test('Think disclosure follows the latest live line, then the first settled line', async ({ page }) => {
  const entry = hostInfo('reasoning');
  let historyRequests = 0;
  page.on('request', (request) => {
    if (request.url().endsWith('/api/session.history')) historyRequests += 1;
  });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await openWorkbench(page, entry);
  await page.fill('#prompt', 'show reasoning');
  await page.click('#send');
  const reasoning = page.locator('.msg.assistant .reasoning').last();
  await expect(reasoning).toHaveAttribute('data-running', 'true', LIVE);
  await expect(reasoning.locator('.reasoning-preview')).toHaveText('latest thought', LIVE);
  await expect(reasoning).not.toHaveAttribute('data-running', 'true', LIVE);
  await expect(reasoning.locator('.reasoning-preview')).toHaveText('first thought', LIVE);
  await revealWorkRecord(reasoning);
  await reasoning.locator('summary').click();
  await expect(reasoning.locator('.reasoning-copy')).toHaveText('first thought latest thought', LIVE);
  await expect(page.locator('.msg.user[data-seq]')).toHaveCount(1, LIVE);
  await expect(page.locator('.msg.assistant[data-seq]')).toHaveCount(1, LIVE);
  expect(historyRequests).toBe(0);

  // Audit F1: this is a fresh replay, not the live node above. Settled Think
  // must still summarize with its first non-empty line.
  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  const replayed = page.locator('.msg.assistant .reasoning').last();
  await expect(replayed.locator('.reasoning-preview')).toHaveText('first thought', LIVE);
  await expect(replayed.locator('.reasoning-copy')).toHaveText('first thought latest thought', LIVE);
});

// —— 验收④：双标签页——同 run 双观察；首答即赢；次答者见 not-pending ——
test('dual tabs observe the same run; first answer wins', async ({ browser }) => {
  const entry = hostInfo('run-command');
  const tabA = await browser.newPage();
  const tabB = await browser.newPage();
  await openWorkbench(tabA, entry);
  await openWorkbench(tabB, entry);

  // 新会话（宿主历史里已有 run_command 结果，保证审批触发）；
  // 等待重建完成（同上：切换防抖屏障）。
  await tabA.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(tabA.locator('.msg.user')).toHaveCount(0, LIVE);
  await expect(tabA.locator('#send')).toBeEnabled(LIVE);
  await tabA.fill('#prompt', 'dual tab run');
  await tabA.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await tabA.click('#send');

  const cardA = tabA.locator('.approval-card').first();
  const cardB = tabB.locator('.approval-card').first();
  await expect(cardA).toBeVisible(LIVE);
  await expect(cardB).toBeVisible(LIVE); // 双观察：两端都收到审批卡

  await cardA.locator('button.primary').click(); // A 先答
  await expect(tabA.locator('.verdict.completed')).toBeVisible(LIVE);
  await expect(tabB.locator('.verdict.completed')).toBeVisible(LIVE); // B 收敛

  // 广播已到达后仍可迟答；不能靠点在广播之前偶然通过。
  await expect(cardB.locator('.note.resolution')).toBeVisible(LIVE);
  await expect(cardB.locator('button.primary')).toBeEnabled({ timeout: 5000 });

  await cardB.locator('button.primary').click(); // B 迟到应答 → not-pending
  await expect(cardB.locator('.note.resolution')).toHaveAttribute('data-i18n-key', 'web.already_answered_elsewhere', LIVE);
  await expect(cardA.locator('.note.resolution')).toHaveAttribute('data-i18n-key', 'web.line_answered_value', LIVE);

  // 故意在 RPC 已确认后再交付一次通知，钉死另一种网络顺序。
  for (const tab of [tabA, tabB]) {
    await tab.evaluate(() => {
      const rpc_id = document.querySelector('.approval-card').dataset.rpcId;
      onApprovalResolved({ rpc_id });
    });
  }
  await expect(cardA.locator('.note.resolution')).toHaveAttribute('data-i18n-key', 'web.line_answered_value', LIVE);
  await expect(cardB.locator('.note.resolution')).toHaveAttribute('data-i18n-key', 'web.already_answered_elsewhere', LIVE);

  await tabA.close();
  await tabB.close();
});

// —— Phase 4：公开市场只读投影；跨源请求绝不携带本地 Bearer token。——
test('plugin index panel is searchable and never leaks the local token', async ({ page }) => {
  const entry = hostInfo('run-command');
  let catalogRequest;
  await page.route('https://pi.at.cn/catalog.json', async (route) => {
    catalogRequest = route.request();
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        schemaVersion: 1,
        market: { name: 'CLAT Plugin Index' },
        packages: [
          {
            id: 'dev.clat.digest',
            name: 'Digest Lab',
            runtime: 'wasm-component',
            status: 'preview',
            summary: 'Deterministic local digests.',
            tags: ['WASM', 'Rust'],
          },
          {
            id: 'cn.at.clat.dsh-port',
            name: 'DSH Porting Bridge',
            runtime: 'mcp-stdio',
            status: 'preview',
            summary: 'Cordis compatibility bridge.',
            tags: ['DSH', 'MCP'],
          },
        ],
      }),
    });
  });
  await openWorkbench(page, entry);
  await page.click('#nav-extensions');
  await expect(page.locator('#market-dialog')).toBeVisible(LIVE);
  const marketplace = page.locator('#market-dialog');
  await marketplace.getByRole('tab').and(marketplace.locator('[data-i18n-key="pages.discover"]')).click(LIVE);
  const digest = marketplace.locator('[data-plugin-id="dev.clat.digest"]');
  const bridge = marketplace.locator('[data-plugin-id="cn.at.clat.dsh-port"]');
  await expect(digest).toBeVisible(LIVE);
  await expect(bridge).toBeVisible(LIVE);
  expect(catalogRequest).toBeTruthy();
  expect(catalogRequest.headers().authorization).toBeUndefined();
  expect(catalogRequest.headers().cookie).toBeUndefined();
  await page.fill('#market-search', 'DSH');
  await expect(digest).toBeHidden();
  await expect(bridge).toBeVisible();

});

// 模型协议 ID 保留在 title 供诊断，视觉层显示可理解的事件名称。
test('model trace renders human-readable event names instead of raw protocol ids', async ({ page }) => {
  const entry = hostInfo('run-command');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'trace labels');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const trace = page.locator('.trace-event[data-event="model_requested"]').first();
  await revealWorkRecord(trace);
  await expect(trace).toBeVisible(LIVE);
  await expect(trace).toHaveAttribute('title', /model_requested/);
  await expect(trace).toContainText(/\S/);
  await expect(trace).not.toContainText('model_requested');
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);


});

test('image-capable model has an accessible indicator in the picker', async ({ page }) => {
  const entry = hostInfo('success');
  await openWorkbench(page, entry);

  await page.click('#model-picker-trigger');
  const capability = page.locator('#model-picker-current .vision-capability');
  await expect(capability).toBeVisible(LIVE);
  await expect(capability).toHaveAttribute('aria-label', /\S/);
});

// FE-1：斜杠桥仍只返回 core 事实；PWA 负责格式化 context，并让 Plan Mode
// 在普通 notice 退场后仍有持续、可撤销的视觉状态。
test('context is readable and the plan-mode marker appears and clears', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  const entry = hostInfo('run-command');
  await openWorkbench(page, entry);

  // /context 可在 Fresh 状态读取，但 durable Plan Mode 需要已物化会话。
  // 新建后跑一轮并拒绝 Execute，既得到真实 session，也不产生命令副作用。
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'materialize a session for plan mode');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
  await expect(page.locator('#detail-session')).not.toHaveAttribute('data-i18n-key', 'web.fresh', LIVE);

  await page.fill('#prompt', '/context');
  await page.click('#send');
  const context = page.locator('.context-notice').last();
  await expect(context).toBeVisible(LIVE);
  for (const field of ['task_policy', 'invoked_skill', 'runtime_context']) {
    const label = await page.evaluate(key => CLATI18n.t('context.' + key), field);
    await expect(context).toContainText(label);
  }
  // B 档：/context 报告按数据形正则断言（分量带数值即行为）；分节
  // 标题措辞不钉死（原 17 条标签清单已按呈现清理）。
  await expect(context).toContainText(/Goal policy: \d+ tokens · (injected|not injected)/);
  await expect(context).toContainText(/Memory injection: \d+ \/ \d+ bytes · (injected|not injected)/);
  await expect(context).toContainText(/Input estimate: \d+/);
  await expect(context).toContainText(/Total estimate: \d+/);
  await expect(context).not.toContainText('{"estimator"');

  await page.fill('#prompt', '/plan');
  await page.click('#send');
  const badge = page.locator('#composer-plan-toggle[data-mode="plan"]');
  await expect(badge).toBeVisible(LIVE);
  await expect(badge).toHaveAttribute('aria-pressed', 'true');

  // 另一条命令完成后仍常显，不是转录区里一闪而过的 status notice。
  await page.fill('#prompt', '/context');
  await page.click('#send');
  await expect(page.locator('.context-notice')).toHaveCount(2, LIVE);
  await expect(badge).toBeVisible();

  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(badge).toBeVisible(LIVE);
  // The explicit off command exits Plan Mode, including after a cold reload.
  await page.fill('#prompt', '/plan off');
  await page.click('#send');
  await expect(badge).toBeHidden(LIVE);
});

test('stale command completion preserves and submits newer composer input', async ({ page }) => {
  const entry = hostInfo('run-command');
  await openWorkbench(page, entry);

  // Plan Mode is durable, so materialize an otherwise fresh session first.
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'materialize the FL-F1 regression session');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
  await expect(page.locator('#detail-session')).not.toHaveAttribute('data-i18n-key', 'web.fresh', LIVE);

  let markRefreshBlocked;
  const refreshBlocked = new Promise((resolve) => { markRefreshBlocked = resolve; });
  let releaseRefresh;
  const refreshReleased = new Promise((resolve) => { releaseRefresh = resolve; });
  let holdNextRefresh = false;
  let heldRefresh = false;
  await page.route('**/api/workbench.info', async (route) => {
    if (!holdNextRefresh || heldRefresh) {
      await route.continue();
      return;
    }
    heldRefresh = true;
    const response = await fetchBrowserRequest(route);
    const body = await response.json();
    body.value.session.title = 'FL-F1 refresh applied';
    markRefreshBlocked();
    await refreshReleased;
    await route.fulfill({ response, json: body });
  });

  holdNextRefresh = true;
  await page.fill('#prompt', '/context');
  await page.click('#send');
  await refreshBlocked;
  let sendPressed = false;
  try {
    await page.fill('#prompt', '/plan');
    const sendBox = await page.locator('#send').boundingBox();
    expect(sendBox).not.toBeNull();
    await page.mouse.move(sendBox.x + (sendBox.width / 2), sendBox.y + (sendBox.height / 2));
    await page.mouse.down();
    sendPressed = true;
    // Resume the stale /context tail between pointer-down and click. This
    // deterministically exercises the race seen in the FL-HUNT trace.
    releaseRefresh();

    // The title proves the old /context tail resumed and completed. It may clear
    // only the text that /context submitted, never the newer /plan generation.
    await expect(page.locator('#session-title')).toHaveText('FL-F1 refresh applied', LIVE);
    await expect(page.locator('#prompt')).toHaveValue('/plan');

    const planRequest = page.waitForRequest((request) => {
      if (!request.url().endsWith('/api/command.run')) return false;
      return request.postDataJSON().command === '/plan';
    });
    await page.mouse.up();
    sendPressed = false;
    await planRequest;
  } finally {
    releaseRefresh();
    if (sendPressed) await page.mouse.up();
  }
  await expect(page.locator('#composer-plan-toggle[data-mode="plan"]')).toBeVisible(LIVE);
});

test('PU content notices and Goal strip follow core workflow state', async ({ page }, testInfo) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await openWorkbench(page, hostInfo('run-command'));
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  const selection = await page.evaluate(() => state.selectionGeneration);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect.poll(() => page.evaluate(() => state.selectionGeneration), LIVE).not.toBe(selection);
  await expect(page.locator('.msg.user')).toHaveCount(0, LIVE);
  await expect(page.locator('#composer-plan-toggle[data-mode="plan"]')).toBeHidden();
  await expect(page.locator('#goal-badge')).toBeHidden();
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  const command = async (text) => {
    await expect(page.locator('#send')).toBeEnabled(LIVE);
    await page.fill('#prompt', text);
    await page.click('#send');
    await expect(page.locator('#prompt')).toHaveValue('', LIVE);
  };
  await command('/help');
  await expect(page.locator('.notice-line', { hasText: '/help' }).last()).toBeVisible(LIVE);
  await command('/local-memory add project PU first line\nPU second line');
  await command('/local-memory list');
  const memory = page.locator('.content-notice[aria-label="memory"]').last();
  await expect(memory).toContainText('PU first line\nPU second line');
  await command('/sub on');
  await command('/sub status');
  const sub = page.locator('.content-notice[aria-label="subagent status"]').last();
  await expect(sub).toContainText('/sub off');
  await command('/goal inspect PU changes');
  await command('/goal');
  await expect(page.locator('.content-notice[aria-label="goal"]').last()).toContainText('inspect PU changes');
  await expect(page.locator('#goal-badge')).toContainText('inspect PU changes', LIVE);

  // Materialize before entering durable Plan Mode; an ordinary run disarms.
  await command('materialize PU workflow session');
  await expect(page.locator('.approval-card').last()).toBeVisible(LIVE);
  await page.locator('.approval-card').last().locator('button.ghost').click();
  // run_completed updates the UI before core settlement releases the run.
  // Wait for prompt.settled, not the transient Idle presentation alone.
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await command('/plan');
  await expect(page.locator('#composer-plan-toggle[data-mode="plan"]')).toBeVisible(LIVE);
  await expect(page.locator('#composer-goal-start')).toBeDisabled();
  await command('/plan off');
  await page.locator('#composer-goal-start').click();
  const goalBadge = page.locator('#goal-badge');
  await expect(goalBadge).toBeVisible(LIVE);
  await expect(page.locator('#composer-goal-pause')).toBeVisible(LIVE);
  await expect(page.locator('#composer-plan-toggle[data-mode="plan"]')).toBeHidden();
  await page.emulateMedia({ colorScheme: 'light' });
  await page.emulateMedia({ colorScheme: 'dark' });

  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(goalBadge).toBeVisible(LIVE);
  await page.click('#cancel');
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  await expect(page.locator('#composer-goal-start')).toBeEnabled(LIVE);
  await command('/goal');
  await expect.poll(() => page.evaluate(async () => {
    const goal = await rpc('workflow.details', {});
    return [goal.goal.armed, goal.busy];
  }), LIVE).toEqual([false, false]);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#goal-badge')).toBeHidden();
});

test('project navigation preserves selection and draft through mouse, keyboard and phone drawer', async ({page}) => {
  await page.setViewportSize({width:1280,height:900});
  await openWorkbench(page,hostInfo('success'));
  const selected=await createWorkbenchConversation(page, 'Navigation owner');
  const item=page.locator(`[data-session-id="${selected}"] .session-item`);
  await expect(item).toBeVisible(LIVE);
  await page.fill('#prompt','Opening the list must retain this draft');
  await page.click('#project-list-toggle');
  const entry=page.locator('#project-list-toggle');
  await entry.click();
  await expect(item).toBeVisible();
  expect(await page.evaluate(()=>state.sessionId)).toBe(selected);
  const more=page.locator(`[data-session-id="${selected}"] .session-more`);
  await item.hover();
  await more.click();
  await expect(page.getByRole('menu')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(more).toBeFocused();
  await page.click('#project-list-toggle');
  await entry.focus(); await entry.press('Enter');
  await expect(item).toBeVisible();
  await page.setViewportSize({width:390,height:844});
  await page.click('#project-list-toggle');
  await expect(page.locator('#project-list-toggle')).toHaveAttribute('aria-expanded', 'true');
  await expect(item).toBeVisible();
  await expect(page.locator('#prompt')).toHaveValue('Opening the list must retain this draft');
  expect(await page.evaluate(()=>state.sessionId)).toBe(selected);
});

// PU-8（附加工单 2026-09-06 负责人验收附加）：Full Access 与 TUI 同语——
// 权限文字（页眉徽标 + 输入框上方 pill）转警示黄；其余模式保持默认色。
test('permission controls reflect explicitly confirmed full access and restore project write', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await openWorkbench(page, hostInfo('success'));
  const pill = page.locator('#composer-permission');
  const badge = page.locator('#header-permission');

  await pill.click();
  await page.click('.composer-permission-option[data-mode=read-only]');
  await expect(pill).toHaveAttribute('data-mode','read-only');
  await page.click('.composer-permission-option[data-mode=danger-full-access]');
  await expect(page.locator('.permission-apply')).toBeDisabled();
  await expect(pill).toHaveAttribute('data-mode','read-only');
  await page.check('.composer-permission-confirm input');
  await page.click('.permission-apply');
  await expect(pill).toHaveAttribute('data-mode','danger-full-access');
  await expect(badge).toHaveAttribute('data-mode','danger-full-access');
  await page.click('.composer-permission-option[data-mode=workspace-write]');
  await expect(pill).toHaveAttribute('data-mode','workspace-write');
  await expect(badge).toHaveAttribute('data-mode','workspace-write');
});

// Manual history compaction is a first-class PWA surface, not a slash-command
// dead end. It must lock conflicting UI, persist the replacement family, and
// remain visible after a cold browser projection rebuild.
test('history compaction completes, cold-replays, and allows the next run', async ({ page }) => {
  const entry = hostInfo('success');
  await openWorkbench(page, entry);
  await openDetails(page);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);

  for (let turn = 0; turn < 5; turn += 1) {
    const observations = Array.from({length:48}, (_, row) =>
      `Observation ${turn}.${row}: checked the project input, reproduced the result, and recorded a follow-up.`);
    await page.fill('#prompt', observations.join('\n'));
    await page.click('#send');
    await expect(page.locator('.verdict.completed')).toHaveCount(turn + 1, LIVE);
    await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  }

  const compact = page.locator('#compact-session');
  const disclosure = page.locator('#transcript .compaction-disclosure');
  await expect(compact).toBeEnabled(LIVE);
  await compact.click();
  await expect(disclosure.last()).toBeVisible(LIVE);
  await expect(compact).toHaveAttribute('data-i18n-key', 'web.compact_history', LIVE);
  await expect(compact).toBeEnabled(LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);

  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await expect(disclosure.last()).toBeVisible(LIVE);
  await expect(compact).toBeEnabled(LIVE);

  await page.fill('#prompt', 'continue after compact');
  await page.click('#send');
  await expect(page.locator('.verdict.completed')).toHaveCount(1, LIVE);
});

test('active history compaction survives refresh and remains cancellable', async ({ page }) => {
  const entry = hostInfo('compact-slow');
  await openWorkbench(page, entry);
  await openDetails(page);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);

  for (let turn = 0; turn < 5; turn += 1) {
    await page.fill('#prompt', `cancellable history ${turn}`);
    await page.click('#send');
    await expect(page.locator('.verdict.completed')).toHaveCount(turn + 1, LIVE);
    await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
  }

  const compact = page.locator('#compact-session');
  await compact.click();
  await expect(compact).toHaveAttribute('data-i18n-key', 'web.cancel_compaction', LIVE);
  await expect(page.locator('#prompt')).toBeDisabled(LIVE);
  await expect(page.locator('.project-group:has(#session-list) [data-action=new-project-session]')).toBeDisabled(LIVE);

  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  await openDetails(page);
  await expect(compact).toHaveAttribute('data-i18n-key', 'web.cancel_compaction', LIVE);
  await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.compacting_short', LIVE);
  await compact.click();

  await expect(compact).toHaveAttribute('data-i18n-key', 'web.compact_history', LIVE);
  await expect(compact).toBeEnabled(LIVE);
  await expect(page.locator('#prompt')).toBeEnabled(LIVE);
  await expect(page.locator('#transcript .compaction-disclosure')).toHaveCount(0);

  await page.fill('#prompt', 'continue after cancelled compaction');
  await page.click('#send');
  await expect(page.locator('.verdict.completed')).toHaveCount(1, LIVE);
});

// MM-4：浏览器文件不以路径进入 RPC；先上传到 server-minted draft scope，
// prompt 只携带 opaque upload id。回放/实时消息再经受 Bearer 保护的
// attachment endpoint 取回 blob URL，页面不把 token 塞进图片 URL。
test('image draft stages, sends image-only, and rebuilds a protected history preview', async ({ page }) => {
  const entry = hostInfo('run-command');
  const attachmentRequests = [];
  page.on('request', (request) => {
    if (request.url().includes('/api/attachments/')) attachmentRequests.push(request);
  });
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);

  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  await expect(page.locator('.attachment-chip')).toHaveCount(1, LIVE);
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.setViewportSize({ width: 390, height: 844 });

  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));

  await page.click('#send');
  const preview = page.locator('.msg.user .message-attachment-preview').last();
  await expect(preview).toBeVisible(LIVE);
  await expect(preview).toHaveAttribute('src', /^blob:/, LIVE);

  await preview.click();
  await expect(page.locator('#image-lightbox')).toBeVisible(LIVE);
  await expect(page.locator('#image-lightbox .image-lightbox-image')).toHaveAttribute('src', /^blob:/, LIVE);
  await page.locator('#image-lightbox .image-lightbox-close').click();
  await expect(page.locator('#image-lightbox')).toBeHidden(LIVE);
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  expect(attachmentRequests).not.toHaveLength(0);
  expect(attachmentRequests[0].headers().authorization).toBeUndefined();
  expect(attachmentRequests[0].url()).not.toContain(entry.token);

  // 服务端 TestProvider 会请求 run_command；拒绝即可收束本用例，不让
  // 图片 UI 验收依赖副作用获批。
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible(LIVE);

  await page.reload();
  await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
  const replayPreview = page.locator('.msg.user .message-attachment-preview').last();
  await expect(replayPreview).toHaveAttribute('src', /^blob:/, LIVE);

  const lightbox = page.locator('#image-lightbox');
  const expanded = lightbox.locator('img');
  const source = await replayPreview.getAttribute('src');
  await replayPreview.click();
  await expect(lightbox).toBeVisible(LIVE);
  await expect(expanded).toHaveAttribute('src', source);
  await expanded.evaluate(image => image.decode());
  await lightbox.locator('.image-lightbox-close').click();
  await expect(lightbox).toBeHidden(LIVE);

  await page.emulateMedia({reducedMotion:'reduce'});
  await replayPreview.click();
  await expect(lightbox).toBeVisible(LIVE);
  await expect(expanded).toHaveAttribute('src', source);
  await expect(lightbox.locator('.image-lightbox-nav')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(lightbox).toBeHidden(LIVE);
  await expect(replayPreview).toBeVisible();
});

test('active run accepts an image steering draft without exposing a host path', async ({ page }) => {
  const entry = hostInfo('run-command');
  await useLegacyInputRoutes(page);
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'hold at an approval boundary');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);
  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.fill('#prompt', 'use this screenshot for the next step');
  await page.locator('#prompt').press('Enter');
  await expect(page.locator('.attachment-chip.is-queued')).toHaveCount(1, LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  await expect(page.locator('.msg.user .message-attachment-preview').last()).toHaveAttribute('src', /^blob:/, LIVE);
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

test('durable image steering claim can beat its RPC acknowledgement without restoring the draft', async ({ page }) => {
  const entry = hostInfo('run-command');
  await useLegacyInputRoutes(page);
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'hold at an approval boundary for an early claim');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const approval = page.locator('.approval-card').first();
  await expect(approval).toBeVisible(LIVE);

  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.fill('#prompt', 'claim this image before the HTTP acknowledgement');

  let markSteerProcessed;
  const steerProcessed = new Promise((resolve) => { markSteerProcessed = resolve; });
  let releaseSteerResponse;
  const steerResponseReleased = new Promise((resolve) => { releaseSteerResponse = resolve; });
  await page.route('**/api/steer.send', async (route) => {
    const response = await fetchBrowserRequest(route);
    markSteerProcessed();
    await steerResponseReleased;
    await route.fulfill({ response });
  });

  await page.locator('#prompt').press('Enter');
  await steerProcessed;
  try {
    // Release the approval while the successful steer.send response remains
    // withheld. The next model turn claims and durably emits the steering SSE
    // first; pre-fix, settleQueuedDraft ignored that event because the local
    // state had not yet advanced from sending → queued.
    await approval.locator('button.ghost').click();
    await expect(page.locator('.msg.user .message-attachment-preview').last()).toHaveAttribute('src', /^blob:/, LIVE);
    await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  } finally {
    releaseSteerResponse();
  }
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
  await expect(page.locator('.attachment-chip')).toHaveCount(0);
});

test('cancelled unclaimed image steering restores the draft for a normal retry', async ({ page }) => {
  const entry = hostInfo('run-command');
  await useLegacyInputRoutes(page);
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await page.fill('#prompt', 'hold at an approval boundary');
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  await expect(page.locator('.approval-card').first()).toBeVisible(LIVE);

  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.fill('#prompt', 'keep this image for the next run');
  await page.locator('#prompt').press('Enter');
  await expect(page.locator('.attachment-chip.is-queued')).toHaveCount(1, LIVE);

  await page.click('#cancel');
  await expect(page.locator('#cancel')).toBeHidden(LIVE);
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);

  // 输入框已在 steering 入队时清空；这里以图片-only prompt 验证恢复的
  // opaque upload 可直接复用，而不是要求浏览器重新读本地文件。
  await page.click('#send');
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  await expect(page.locator('.msg.user .message-attachment-preview').last()).toHaveAttribute('src', /^blob:/, LIVE);
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

test('multiple image draft preserves ordering through image-only admission', async ({ page }) => {
  const entry = hostInfo('run-command');
  const image = path.join(__dirname, '..', '..', 'icons', 'icon-192.png');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);

  await page.setInputFiles('#attachment-input', [image, image]);
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(2, LIVE);
  await page.locator('.attachment-chip').nth(1).locator('button[title="Move image earlier"]').click();
  await expect(page.locator('.attachment-index')).toHaveText(['01', '02'], LIVE);

  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));

  await page.click('#send');
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  const user = page.locator('.msg.user').last();
  await expect(user.locator('.message-attachment-preview')).toHaveCount(2, LIVE);
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

test('conversation attachments copy PNG and JPEG image pixels from the menu and preview', async ({ page }) => {
  await page.addInitScript(() => {
    window.copiedImages = [];
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        async write([item]) {
          const png = await item.getType('image/png');
          const bitmap = await createImageBitmap(png);
          const canvas = document.createElement('canvas');
          const context = canvas.getContext('2d');
          context.drawImage(bitmap, 0, 0);
          window.copiedImages.push([bitmap.width, bitmap.height, ...context.getImageData(0, 0, 1, 1).data]);
          bitmap.close();
        },
      },
    });
  });
  await openWorkbench(page, hostInfo('run-command'));
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  const jpeg = await page.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 24;
    canvas.height = 16;
    const context = canvas.getContext('2d');
    context.fillStyle = '#808080';
    context.fillRect(0, 0, canvas.width, canvas.height);
    return canvas.toDataURL('image/jpeg').split(',')[1];
  });
  await page.setInputFiles('#attachment-input', [
    { name: 'png-attachment.png', mimeType: 'image/png', buffer: solidPng(16, 24, [32, 64, 96]) },
    { name: 'jpeg-attachment.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(jpeg, 'base64') },
  ]);
  await expect(page.locator('#attachment-rail .is-uploaded')).toHaveCount(2, LIVE);
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  const attachments = page.locator('.msg.user').last().locator('.message-attachment');
  await expect(attachments.locator('img[src^="blob:"]')).toHaveCount(2, LIVE);

  await attachments.filter({ hasText: 'png-attachment.png' }).click({ button: 'right' });
  await page.locator('[role="menuitem"][data-action="copy_image"]').click();
  await expect.poll(() => page.evaluate(() => window.copiedImages), LIVE).toEqual([
    [16, 24, 32, 64, 96, 255],
  ]);

  await attachments.filter({ hasText: 'png-attachment.png' }).click();
  const preview = page.locator('#image-lightbox');
  await expect(preview).toBeVisible();
  const enlarged = preview.locator('.image-lightbox-image');
  const jpegThumbnail = attachments.filter({hasText:'jpeg-attachment.jpg'}).locator('img');
  const png = attachments.filter({hasText:'png-attachment.png'}).locator('img');
  await preview.getByRole('button', {name:'Next image'}).click({timeout:3000});
  await expect(enlarged).toHaveAttribute('src', await jpegThumbnail.getAttribute('src'));
  await page.keyboard.press('ArrowLeft');
  await expect(enlarged).toHaveAttribute('src', await png.getAttribute('src'));
  await preview.getByRole('button', {name:'Previous image'}).click();
  await expect(enlarged).toHaveAttribute('src', await jpegThumbnail.getAttribute('src'));
  await expect(jpegThumbnail).toHaveClass(/is-lifted/);
  await preview.locator('.image-lightbox-copy').click();
  await expect.poll(() => page.evaluate(() => window.copiedImages), LIVE).toEqual([
    [16, 24, 32, 64, 96, 255], [24, 16, 128, 128, 128, 255],
  ]);
  await page.keyboard.press('Escape');
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

test('drop and clipboard image paste enter the same staged draft pipeline', async ({ page }) => {
  const entry = hostInfo('run-command');
  const image = path.join(__dirname, '..', '..', 'icons', 'icon-192.png');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);

  await dispatchImageFileGesture(page, '#composer-shell', 'drop', image);
  await expect(page.locator('.attachment-chip')).toHaveCount(1, LIVE);
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.locator('.attachment-remove').click();
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);

  await dispatchImageFileGesture(page, '#prompt', 'paste', image);
  await expect(page.locator('.attachment-chip')).toHaveCount(1, LIVE);
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  await expect(page.locator('.msg.user').last().locator('.message-attachment-preview')).toHaveCount(1, LIVE);
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

test('failed image staging keeps the draft and retry reuses the original file', async ({ page }) => {
  const entry = hostInfo('run-command');
  let rejectOnce = true;
  await page.route('**/api/drafts/**/images', async (route) => {
    if (rejectOnce) {
      rejectOnce = false;
      await route.fulfill({
        status: 503,
        contentType: 'application/json',
        body: JSON.stringify({ ok: false, error: { message: 'temporary staging outage' } }),
      });
    } else {
      await route.continue();
    }
  });
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-192.png'));
  await expect(page.locator('.attachment-chip.is-failed')).toHaveCount(1, LIVE);

  await page.locator('button.attachment-retry').click();
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  await page.click('#send');
  await expect(page.locator('.attachment-chip')).toHaveCount(0, LIVE);
  const approval = page.locator('.approval-card').last();
  await expect(approval).toBeVisible(LIVE);
  await approval.locator('button.ghost').click();
  await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });
});

// 对抗式性能腿：长流正在持续写入转录区时，浏览器仍须能完成本地预览、
// draft scope RPC 与 raw upload；上传不能被 O(n²) 文本渲染饿死。
test('image staging stays responsive while a long stream is updating the transcript', async ({ page }) => {
  const entry = hostInfo('long-stream');
  await openWorkbench(page, entry);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await expect(page.locator('#send')).toBeEnabled(LIVE);
  await page.fill('#prompt', 'long stream with an image draft');
  await page.click('#send');
  await page.waitForFunction(
    () => {
      const body = document.querySelector('.msg.assistant .body');
      return body && body.textContent.length > 4_000;
    },
    null,
    LIVE,
  );

  const before = await page.locator('.msg.assistant .body').textContent();
  await page.setInputFiles('#attachment-input', path.join(__dirname, '..', '..', 'icons', 'icon-512.png'));
  await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, { timeout: 5_000 });
  await page.waitForFunction(
    (previousLength) => {
      const body = document.querySelector('.msg.assistant .body');
      return body && body.textContent.length > previousLength;
    },
    (before || '').length,
    { timeout: 5_000 },
  );

  await page.click('#cancel');
  await expect(page.locator('#cancel')).toBeHidden(LIVE);
});

// MM-5 手工性能腿：真实 Chromium → PWA → streaming upload → core
// admission，再经 F5/SSE 重连恢复四张受保护历史图。默认跳过，避免把
// 近 32 MiB fixture 与高频 RSS 采样加入普通前端回归。
test('MM-5 PWA near-limit upload and reconnect RSS profile', async ({ page }) => {
  test.skip(process.env.CLAT_MM5_PERF !== '1', 'set CLAT_MM5_PERF=1 for the manual RSS profile');
  test.setTimeout(300_000);
  const entry = hostInfo('run-command');
  const fixtures = makeNearLimitPngFixtures();
  try {
    await openWorkbench(page, entry);
    await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
    await expect(page.locator('#send')).toBeEnabled(LIVE);

    const upload = await measureRss(entry.pid, async () => {
      await page.setInputFiles('#attachment-input', fixtures.paths);
      await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(4, { timeout: 120_000 });
    });

    await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));

    await page.click('#send');
    await expect(page.locator('.attachment-chip')).toHaveCount(0, { timeout: 120_000 });
    await expect(page.locator('.msg.user').last().locator('.message-attachment-preview')).toHaveCount(4, LIVE);
    const approval = page.locator('.approval-card').last();
    await expect(approval).toBeVisible(LIVE);
    await approval.locator('button.ghost').click();
    await expect(page.locator('.verdict.completed')).toBeVisible({ timeout: 60_000 });

    const reconnect = await measureRss(entry.pid, async () => {
      await page.reload();
      await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
      await expect(page.locator('.msg.user').last().locator('.message-attachment-preview')).toHaveCount(4, {
        timeout: 60_000,
      });
      for (const preview of await page.locator('.msg.user').last().locator('.message-attachment-preview').all()) {
        await expect(preview).toHaveAttribute('src', /^blob:/, LIVE);
      }
    });

    console.log(`MM5_PWA_PERF ${JSON.stringify({
      profile: process.env.CLAT_E2E_RELEASE === '1' ? 'release' : 'test',
      images: fixtures.paths.length,
      rawBytes: fixtures.rawBytes,
      upload,
      reconnect,
    })}`);
  } finally {
    fs.rmSync(fixtures.root, { recursive: true, force: true });
  }
});

// MM-5 paid product campaign: real Chromium/PWA, real CLAT Application and
// real GLM provider. It remains default-off and requires a process-local key.
test('MM-5 live GLM PWA multi-image, image-only history, and replay', async ({ page }) => {
  test.skip(process.env.CLAT_LIVE_GLM_E2E !== '1', 'set CLAT_LIVE_GLM_E2E=1 and provide the live key');
  test.setTimeout(300_000);
  const entry = hostInfo('live-glm');
  const fixtures = makeLiveColorFixtures();
  try {
    await openWorkbench(page, entry);
    await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
    await expect(page.locator('#send')).toBeEnabled(LIVE);

    await page.setInputFiles('#attachment-input', [fixtures.green, fixtures.yellow]);
    await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(2, LIVE);
    await page.fill('#prompt', "Two solid-color images are attached in order. Reply exactly '1=green;2=yellow' and nothing else.");
    await page.click('#send');
    await expect(page.locator('.verdict.completed')).toHaveCount(1, { timeout: 180_000 });
    const orderedReply = (await page.locator('.msg.assistant .body').last().textContent() || '').toLowerCase();
    expect(orderedReply).toMatch(/1\s*=\s*green/);
    expect(orderedReply).toMatch(/2\s*=\s*yellow/);
    await expect(page.locator('.msg.user').last().locator('.message-attachment-preview')).toHaveCount(2, LIVE);

    await page.reload();
    await expect(page.locator('#conn-status')).toHaveAttribute('data-state', 'live', LIVE);
    await expect(page.locator('#detail-run')).toHaveAttribute('data-i18n-key', 'web.idle', LIVE);
    await expect(page.locator('.msg.user').last().locator('.message-attachment-preview')).toHaveCount(2, LIVE);
    const replayedReply = (await page.locator('.msg.assistant .body').last().textContent() || '').toLowerCase();
    expect(replayedReply).toContain('green');
    expect(replayedReply).toContain('yellow');

    await page.setInputFiles('#attachment-input', fixtures.green);
    await expect(page.locator('.attachment-chip.is-uploaded')).toHaveCount(1, LIVE);
    await page.click('#send');
    await expect(page.locator('.verdict.completed, .verdict.failed')).toHaveCount(1, {
      timeout: 180_000,
    });
    await expect(page.locator('.verdict.completed')).toHaveCount(1);
    await expect(page.locator('#send')).toBeEnabled(LIVE);

    await page.fill(
      '#prompt',
      'What solid color filled the image in my immediately previous image-only message? Reply exactly HISTORY_OK_GREEN and nothing else.',
    );
    await page.click('#send');
    await expect(page.locator('.verdict.completed')).toHaveCount(2, { timeout: 180_000 });
    await expect(page.locator('.msg.assistant .body').last()).toContainText('HISTORY_OK_GREEN', {
      timeout: 180_000,
    });
  } finally {
    fs.rmSync(fixtures.root, { recursive: true, force: true });
  }
});
