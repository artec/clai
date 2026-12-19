const { test, expect } = require('@playwright/test');
const { openWorkbench, hostInfo, addWorkbenchProject, fetchBrowserRequest, LIVE, createWorkbenchConversation: conversation } = require('../helpers/workbench');

const group = (page, route) => page.locator(`[data-project-owner="${route}"]`);
const entry = (page, id) => page.locator(`[data-session-id="${id}"] .session-item`);

test('collapsing a project restores its initial conversation list', async ({ page }) => {
  await openWorkbench(page, hostInfo('project-tree'));
  const project = group(page, 'default');
  const visible = project.locator('.session-item:visible');
  const more = project.locator('[data-action="more-project-sessions"]');
  const toggle = project.locator('[data-action="open-project"]');
  await expect(more).toBeVisible(LIVE);
  const initialCount = await visible.count();
  await more.click();
  await expect.poll(() => visible.count()).toBeGreaterThan(initialCount);
  await toggle.click();
  await expect(visible).toHaveCount(0);
  await toggle.press('Enter');
  await expect(visible).toHaveCount(initialCount, { timeout: 3000 });
  await expect(more).toBeVisible();
});

test('project conversations open their own session and retain each project draft; pinning does not activate another project', async ({ page }) => {
  const fixture = hostInfo('project-tree');
  const root = fixture.secondaryProject.root;
  await openWorkbench(page, fixture);
  const a1 = await conversation(page, 'Project A first');
  const a2 = await conversation(page, 'Project A second');
  await page.fill('#prompt', 'Unsent A second');
  const route = await addWorkbenchProject(page, root);
  const [b1, b2] = fixture.secondaryProject.sessions;
  await entry(page, b2).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(b2);
  await page.fill('#prompt', 'Unsent B second');
  await entry(page, a1).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(a1);
  await expect(page.locator('#prompt')).toHaveValue('');
  await entry(page, a2).click();
  await expect(page.locator('#prompt')).toHaveValue('Unsent A second', LIVE);
  await entry(page, b2).click();
  await expect(page.locator('#prompt')).toHaveValue('Unsent B second', LIVE);
  await group(page, 'default').locator('[data-action="new-project-session"]').click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBeNull();
  await expect(page.locator('#prompt')).toHaveValue('');
  await entry(page, a2).click();
  await expect(page.locator('#prompt')).toHaveValue('Unsent A second', LIVE);
  // A clean document has no retained B view. Browsing B metadata must not subscribe or mutate it.
  const streams = [], writes = [];
  page.on('request', request => {
    if (request.url().endsWith(`/workspace/${route}/api/events`)) streams.push(request.url());
    if (/\/api\/(session\.(switch|new)|prompt\.send)$/.test(request.url())) writes.push(request.url());
  });
  await page.reload();
  await expect(entry(page, b1)).toBeVisible(LIVE);
  await page.fill('#prompt', 'Read-only browsing keeps this draft');
  const pin = group(page, route).locator('[data-action="pin-project"]');
  await pin.click();
  await expect(pin).toHaveAttribute('aria-pressed', 'true');
  await expect(entry(page, b1)).toBeVisible();
  await pin.click();
  await expect(pin).toHaveAttribute('aria-pressed', 'false');
  await expect(entry(page, b1)).toBeVisible();
  await expect(page.locator('#prompt')).toHaveValue('Read-only browsing keeps this draft');
  expect(await page.evaluate(() => state.sessionId)).toBe(a2);
  expect(streams).toEqual([]); expect(writes).toEqual([]);
  await entry(page, b1).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(b1);
  await expect(page.locator('#project-root')).toHaveText(root);
});

test('independent background commands show only on their owning session and settle without changing Agent loading', async ({ page }) => {
  const fixture = hostInfo('project-tree');
  await openWorkbench(page, fixture);
  const source = await conversation(page, 'A background command owner');
  const other = await conversation(page, 'Ordinary foreground conversation');
  let running = false;
  await page.route('**/api/workspace.directory', async route => {
    const response = await fetchBrowserRequest(route);
    const body = await response.json();
    const row = body.value.projects.find(project => project.route_id === 'default');
    if (row) {
      // Settled rows omit the empty list entirely, matching the real wire shape.
      if (running) row.background_activities = [{session_id:source, kind:'terminal', count:2}];
      else delete row.background_activities;
    }
    await route.fulfill({response, json:body});
  });

  // A normal session, even one with an ordinary Agent Run, is not a background job.
  await page.reload();
  await expect(entry(page, source)).toBeVisible(LIVE);
  await expect(page.locator('.session-background-activity')).toHaveCount(0);
  running = true;
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  const activity = page.locator(`[data-session-id="${source}"] .session-background-activity`);
  const more = page.locator(`[data-session-id="${source}"] .session-more`);
  await expect(activity).toBeVisible(LIVE);
  await expect(activity).toHaveAttribute('data-count', '2');
  await expect(more).toBeHidden();
  await expect(page.locator(`[data-session-id="${other}"] .session-background-activity`)).toHaveCount(0);

  // Reconnecting reconstructs exactly the same background job from Host state.
  await page.reload();
  await expect(activity).toBeVisible(LIVE);
  await expect(more).toBeHidden();
  running = false;
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(activity).toBeHidden(LIVE);
  await expect(more).toBeVisible();
  await expect(page.locator(`[data-session-id="${source}"]`)).toHaveAttribute('data-background-active', 'false');
  // The original foreground indicator is an independent element.
  await expect(page.locator(`[data-session-id="${source}"] .session-running`)).toHaveCount(0);
});

test('settings projects panel lists trusted projects', async ({ page }) => {
  // 回归（a3355a6d）：renderWorkspaceDirectory 仍调用已被移除的
  // organization.pin，首行即抛 TypeError，已信任项目列表在所有前端为空。
  await openWorkbench(page, hostInfo('project-tree'));
  await page.click('#nav-settings');
  await page.click('[data-settings-category="projects"]');
  await expect(page.locator('[data-settings-panel="projects"]')).toBeVisible(LIVE);
  await expect(page.locator('#workspace-list .project-setting-row').first()).toBeVisible(LIVE);
});

test('double-clicking a project row activates it and opens the project files work area', async ({ page }) => {
  const fixture = hostInfo('project-tree'), root = fixture.secondaryProject.root;
  await openWorkbench(page, fixture);
  const route = await addWorkbenchProject(page, root);
  await group(page, route).locator('[data-action="open-project"]').dblclick();
  await expect(page.locator('#workspace-tool-host')).toBeVisible();
  await expect(page.locator('#file-browser')).toBeVisible();
  await expect.poll(() => page.evaluate(() => dom.app.dataset.tool), LIVE).toBe('files');
});

test('folder and menu share pin state without toggling expansion', async ({ page }) => {
  const fixture = hostInfo('project-tree'), root = fixture.secondaryProject.root;
  await openWorkbench(page, fixture);
  const route = await addWorkbenchProject(page, root);
  const group = page.locator(`[data-project-owner="${route}"]`);
  await group.locator('.project-group-head').hover();
  await group.locator('.project-more').click();
  await page.locator('[role="menuitem"]').filter({ has: page.locator('[data-i18n-key="project_org.pin"]') }).click();
  await group.locator('.project-group-head').hover();
  const toggle = group.locator('[data-action="pin-project"]');
  await expect(group).toHaveClass(/pinned/, LIVE);
  const pinned = () => page.evaluate(async root => {
    const response = await fetch('/api/workspace.directory', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}',
    });
    const directory = (await response.json()).value;
    return directory.projects.find(project => project.root === root)?.pinned;
  }, root);
  await expect.poll(pinned, LIVE).toBe(true);
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(pinned, LIVE).toBe(false);
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await expect(group.locator('[data-action="open-project"]')).toHaveAttribute('aria-expanded','true');
  expect(await pinned()).toBe(true);
  await group.locator('.project-more').click();
  await page.locator('[role="menuitem"]').filter({ has: page.locator('[data-i18n-key="project_org.unpin"]') }).click();
  await expect.poll(pinned, LIVE).toBe(false);
});

test('a conversation waiting for another project to connect cannot override a newer navigation', async ({ page }) => {
  const fixture = hostInfo('project-tree'), root = fixture.secondaryProject.root;
  let release;
  try {
    await openWorkbench(page, fixture);
    const route = await addWorkbenchProject(page, root);
    const target = fixture.secondaryProject.sessions[0];
    const other = fixture.secondaryProject.sessions[1];
    await entry(page, other).click();
    await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(other);
    await page.click('[data-project-route="default"]'); await page.click('#nav-workbench');
    await page.reload(); await expect(entry(page, target)).toBeVisible(LIVE);
    await page.fill('#prompt', 'Newer navigation wins');
    let issued;
    const started = new Promise(resolve => { issued = resolve; });
    const held = new Promise(resolve => { release = resolve; });
    const switches = [];
    page.on('request', request => { if (request.url().endsWith(`/workspace/${route}/api/session.switch`)) switches.push(request.url()); });
    await page.route(`**/workspace/${route}/api/workbench.info`, async request => {
      const response = await fetchBrowserRequest(request); issued(); await held; await request.fulfill({ response });
    });
    await entry(page, target).click(); await started;
    await page.click('[data-project-route="default"]'); release();
    await page.unrouteAll({ behavior: 'wait' });
    await expect(page.locator('#prompt')).toHaveValue('Newer navigation wins', LIVE);
    expect(new URL(page.url()).searchParams.get('workspace')).toBeNull();
    expect(switches).toEqual([]);
  } finally { release?.(); }
});


test('archive tabs classify selected conversations in both active and retained projects', async ({ page }) => {
  const fixture = hostInfo('project-tree');
  await openWorkbench(page, fixture);
  const a = await conversation(page, 'Archive classification A');
  const archive = async id => {
    await expect.poll(() => page.evaluate(() => state.switching), LIVE).toBe(false);
    await page.locator(`[data-session-id="${id}"] .session-more`).click();
    await page.getByRole('menuitem', { name: 'Archive session…', exact: true }).click();
    await expect(entry(page,id)).toBeHidden(LIVE);
    await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBeNull();
  };
  await archive(a);
  await addWorkbenchProject(page, fixture.secondaryProject.root);
  const b = fixture.secondaryProject.sessions[1];
  await entry(page,b).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(b);
  await archive(b);
  await expect(entry(page,a)).toBeHidden(LIVE);
  await page.click('#archived-sessions');
  await expect(entry(page,a)).toBeVisible(LIVE);
  await expect(entry(page,b)).toBeVisible(LIVE);
  await expect(entry(page,fixture.secondaryProject.sessions[0])).toBeHidden();
  await entry(page,b).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(b);
  await page.fill('#prompt','Keep B draft when filtering');
  await page.click('#archived-sessions');
  await expect(entry(page,a)).toBeHidden(LIVE);
  await expect(entry(page,b)).toBeHidden(LIVE);
  await expect(entry(page,fixture.secondaryProject.sessions[0])).toBeVisible(LIVE);
  await expect(page.locator('#prompt')).toHaveValue('Keep B draft when filtering');
  expect(await page.evaluate(() => state.sessionId)).toBe(b);
});

for (const desktop of [false, true]) test(`active archive asks before stopping the turn in ${desktop ? 'Desktop renderer' : 'PWA'}`, async ({ page }) => {
  if (desktop) {
    await page.addInitScript(() => {
      window.__CLAT_NATIVE_FRAME__ = 'macos';
      window.__TAURI__ = { event: { listen: async () => () => {} }, core: { invoke: async () => ({}) } };
    });
  }
  await openWorkbench(page, hostInfo('queue-command'));
  const previousSelection = await page.evaluate(() => state.selectionGeneration);
  await page.click('.project-group:has(#session-list) [data-action=new-project-session]');
  await page.waitForFunction(previous => state.connected && !state.switching
    && state.sessionId === null && state.selectionGeneration !== previous, previousSelection, LIVE);
  await page.evaluate(() => rpc('permission.set', { mode: 'read-only' }));
  const start = async text => {
    await page.fill('#prompt', text);
    await page.click('#send');
    const card = page.locator('.approval-card').last();
    await expect(card).toBeVisible(LIVE);
    return card;
  };
  const first = await start('Materialize the archive test conversation');
  await first.getByRole('button', { name: 'Allow', exact: true }).click();
  await expect.poll(() => page.evaluate(() => state.runActive), LIVE).toBe(false);
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).not.toBeNull();
  const id = await page.evaluate(() => state.sessionId);
  const approval = await start('Block this turn on an approval');
  const row = page.locator(`[data-session-id="${id}"]`);
  await expect(row).toHaveAttribute('data-running', 'true', LIVE);
  const dialog = page.locator('dialog.clat-dialog[open]');
  const requestArchive = async () => {
    await row.hover();
    await row.locator('.session-more').click();
    await page.getByRole('menuitem', { name: 'Archive session…', exact: true }).click();
    await expect(dialog).toBeVisible(LIVE);
  };

  await requestArchive();
  await dialog.locator('[data-role="cancel"]').click();
  await expect(dialog).toBeHidden();
  await expect(entry(page, id)).toBeVisible();
  await expect(approval).toBeVisible();
  expect(await page.evaluate(() => state.runActive)).toBe(true);
  await requestArchive();
  const confirmed = page.waitForResponse(response => response.url().endsWith('/api/session.organize')
    && response.request().postDataJSON()?.stopActivity === true);
  await dialog.locator('[data-role="accept"]').click();
  const response = await confirmed;
  expect((await response.json()).ok).toBe(true);
  await expect.poll(() => page.evaluate(() => state.runActive), LIVE).toBe(false);
  await expect(entry(page, id)).toBeHidden(LIVE);
  await page.click('#archived-sessions');
  await expect(entry(page, id)).toBeVisible(LIVE);
});

test('cold project lists are usable before replay and only the last selection is applied', async ({ page }) => {
  const fixture = hostInfo('project-tree');
  await openWorkbench(page, fixture);
  const route = await addWorkbenchProject(page, fixture.secondaryProject.root);
  const [second, , first] = fixture.secondaryProject.sessions;
  await entry(page, first).click();
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(first);
  await page.addInitScript(() => {
    const fetchHost = window.fetch;
    const gate = new Promise(resolve => { window.releaseReplay = resolve; });
    window.fetch = async (url, options) => {
      if (String(url).endsWith('/api/events')) await gate;
      return fetchHost(url, options);
    };
  });
  const switches = [];
  page.on('request', request => {
    if (request.url().endsWith('/api/session.switch')) switches.push(request.postDataJSON().id);
  });
  await page.reload();
  await expect(entry(page, first)).toBeVisible({ timeout: 5000 });
  await expect(group(page, route).locator('[data-action="open-project"]')).toHaveAttribute('aria-current', 'true');
  await expect(page.locator('#conversation-loading')).toBeVisible();
  await entry(page, first).click();
  await entry(page, second).click();
  await expect(group(page, route).locator('[aria-busy=true][data-session-id]')).toHaveAttribute('data-session-id', second);
  expect(switches).toEqual([]);
  await page.evaluate(() => window.releaseReplay());
  await expect.poll(() => page.evaluate(() => state.sessionId), LIVE).toBe(second);
  await expect(page.locator('#conversation-loading')).toBeHidden(LIVE);
  expect(switches).toEqual([second]);
});

test('clicking an unopened project gives feedback during mount and shows its list during replay', async ({ page }) => {
  const fixture = hostInfo('project-tree');
  await openWorkbench(page, fixture);
  const route = await addWorkbenchProject(page, fixture.secondaryProject.root);
  const id = fixture.secondaryProject.sessions[0];
  await page.addInitScript(target => {
    let mounted = false;
    const mount = new Promise(resolve => { window.releaseMount = resolve; });
    const replay = new Promise(resolve => { window.releaseReplay = resolve; });
    const fetchHost = window.fetch;
    window.fetch = async (url, options) => {
      const path = String(url);
      if (path.endsWith('/api/workspace.open')) { await mount; mounted = true; }
      if (path.endsWith('/workspace/' + target + '/api/events')) await replay;
      const response = await fetchHost(url, options);
      if (!mounted && path.endsWith('/api/workspace.directory')) {
        const body = await response.json();
        const row = body.value.projects.find(p => p.route_id === target);
        if (row) row.route_id = row.api_prefix = null;
        return Response.json(body);
      }
      return response;
    };
  }, route);
  await page.goto(fixture.origin + '/');
  const title = page.locator('[data-project-key]').filter({has: page.locator('[data-project-route=""]')})
    .locator('[data-action="open-project"]');
  await title.click();
  await expect(title).toHaveAttribute('aria-busy', 'true');
  await expect(title).toHaveAttribute('aria-expanded', 'true');
  await page.evaluate(() => window.releaseMount());
  await expect(group(page, route).locator('[data-action="open-project"]')).toHaveAttribute('aria-current', 'true');
  await expect(entry(page, id)).toBeVisible(LIVE);
  await expect(page.locator('#conversation-loading')).toBeVisible();
  await page.evaluate(() => window.releaseReplay());
  await expect(page.locator('#conversation-loading')).toBeHidden(LIVE);
  await expect(entry(page, id)).toBeVisible(LIVE);
});
