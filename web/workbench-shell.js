/* Shared workbench navigation and view composition. Business actions use existing ports. */
let workbenchShell = null;

function shellText(key, args = {}) { return CLATI18n.msg('workbench.' + key, args); }
function shellButton(id, icon, label, action, tooltip = true) {
  const button = el('button', 'shell-button');
  button.id = id; button.type = 'button';
  button.append(svgIcon(icon), el('span', 'shell-label', label));
  CLATI18n.attribute(button, 'aria-label', label);
  if (tooltip) CLATI18n.attribute(button, 'title', label);
  button.addEventListener('click', action);
  return button;
}

function createShellRail(shell) {
  const rail = el('nav', 'global-rail'); rail.id = 'global-nav';
  CLATI18n.attribute(rail, 'aria-label', () => shellText('navigation'));
  const links = el('div', 'global-links');
  const home = shellButton('nav-workbench', 'agent', () => shellText('workbench'), () => { closeMobileSidebar(); shell.chat(); }, false);
  const logo = el('span', 'clat-status-icon'); logo.setAttribute('aria-hidden', 'true');
  home.querySelector('svg').replaceWith(logo); links.append(home);
  for (const [id, icon, label, run] of [
    ['nav-terminal', 'terminal', 'terminal', () => shell.open('terminal-page')],
    ['nav-resources', 'folder', 'resources', () => shell.open('resources-dialog')],
    ['nav-tasks', 'schedule', 'tasks', () => shell.open('jobs-dialog')],
    ['nav-history', 'history', 'history', () => shell.open('history-dialog')],
    ['nav-extensions', 'extensions', 'extensions', () => openMarket()],
  ]) links.append(shellButton(id, icon, () => shellText(label), () => { closeMobileSidebar(); run(); }, false));
  const bottom = el('div', 'global-bottom sidebar-footer');
  bottom.append(shellButton('nav-settings', 'settings', () => shellText('settings'), () => openSettings(), false),
    shellButton('nav-help', 'help', () => shellText('help'), () => openHelp(), false));
  rail.append(links, bottom);
  rail.querySelectorAll('.shell-label').forEach(label=>label.setAttribute('aria-hidden','true'));
  dom.app.prepend(rail);
  return rail;
}

function createShellPages(shell) {
  const host = el('section', 'shell-pages hidden'); host.id = 'page-host';
  const taskNav = el('nav', 'page-tabs'); taskNav.id = 'task-page-tabs';
  taskNav.append(shellButton('task-page-jobs', 'jobs', () => CLATI18n.msg('job.open'), () => shell.open('jobs-dialog')),
    shellButton('task-page-schedules', 'schedule', () => CLATI18n.msg('schedule.open'), () => shell.open('schedules-dialog')));
  taskNav.hidden = true; host.append(taskNav); document.getElementById('content-area').append(host);
  for (const [id, trigger, route] of [
    ['settings-dialog', 'settings-open', 'settings'], ['market-dialog', 'market-open', 'extensions'],
    ['jobs-dialog', 'jobs-open', 'tasks'],
    ['history-dialog', 'history-open', 'history'], ['help-dialog', 'help-open', 'help'],
    ['resources-dialog', 'resources-open', 'resources'],
    ['terminal-page', 'terminal-open', 'terminal'],
  ]) shell.mount(id, trigger, route, host, 'page');
  return host;
}


function createShellInspector(shell) {
  const scroll = dom.inspector.querySelector('.inspector-scroll');
  const details = el('details', 'session-technical');
  details.append(el('summary', '', () => shellText('session_details')));
  while (scroll.firstChild) details.append(scroll.firstChild);
  const overview = el('section', 'context-overview'); overview.id = 'context-overview';
  const connection = el('div', 'context-status'); connection.id = 'context-connection'; connection.hidden=true; connection.setAttribute('role','status');
  const status = el('div', 'context-status'); status.id = 'context-status'; status.hidden = true;
  const plan = el('div', 'context-plan'); plan.id = 'context-plan';
  const resources = el('section', 'context-resources'); resources.id = 'context-resources';
  shell.conversationSummary = createConversationSummary();
  shell.workProgress = installWorkProgressPanel(plan);
  const back = shellButton('context-overview-open', 'previous', () => experienceText('overview'), () => shell.overview());
  back.classList.add('extension-back'); back.hidden = true;
  const cards = el('nav', 'extension-modules');
  for (const {entry:id,icon,key,trigger} of WORKSPACE_TOOLS) {
    // 操作记录入口收拢至下方任务进度的「查看全部操作记录」，顶部功能入口不再重复展示。
    if (key === 'turn') continue;
    const button = shellButton(id,icon,() => experienceText(key),() => document.getElementById(trigger).click());
    const content = el('span', 'extension-module-content');
    const copy = el('span', 'extension-module-copy');
    copy.append(button.querySelector('.shell-label'), el('small','',() => experienceText(key+'_hint')));
    content.append(button.querySelector('svg'), copy);
    button.append(content); cards.append(button);
  }
  // 任务进度放在五个工作区功能入口下方，保持无框清爽层级。
  overview.append(connection, shell.conversationSummary.card, status, cards, plan, resources, details);
  scroll.append(back,overview);
  for (const {id,key} of WORKSPACE_TOOLS) shell.tools.register(id,key);
}

// The summary body shows at most this many lines until the reader expands it.
const SUMMARY_LINES = 5;

function createConversationSummary() {
  const card = el('section', 'conversation-summary');
  card.id = 'conversation-summary';
  card.hidden = true;
  CLATI18n.attribute(card, 'aria-label', () => shellText('session_summary'));
  const meta = el('div', 'conversation-summary-meta');
  const time = el('time');
  const text = el('p', 'conversation-summary-text');
  meta.append(svgIcon('session-summary'), time);
  card.append(meta, text);
  // Overflow is measured, not guessed from length: wrapping follows the
  // inspector width, the font and the summary language. Only a body that
  // really overflows fades, focuses and toggles; the fade is the only
  // expand affordance, so nothing is added when the text already fits.
  let expanded = false;
  const measure = () => {
    if (!text.getClientRects().length) return;
    const overflowing = text.scrollHeight > parseFloat(getComputedStyle(text).lineHeight) * SUMMARY_LINES + 1;
    text.classList.toggle('is-overflowing', overflowing);
    text.classList.toggle('is-clamped', overflowing && !expanded);
    if (!overflowing) {
      for (const name of ['tabindex', 'role', 'aria-expanded']) text.removeAttribute(name);
      return;
    }
    text.setAttribute('tabindex', '0');
    text.setAttribute('role', 'button');
    text.setAttribute('aria-expanded', String(expanded));
  };
  text.onclick = () => {
    // A drag selection inside the body is reading, not a toggle request.
    if (text.classList.contains('is-overflowing') && !window.getSelection()?.toString()) {
      expanded = !expanded;
      measure();
    }
  };
  text.onkeydown = event => {
    if (text.classList.contains('is-overflowing') && ['Enter', ' '].includes(event.key)) { event.preventDefault(); text.click(); }
  };
  // The inspector is resizable and the window changes width.
  new ResizeObserver(measure).observe(text);
  return { card, time, text, measure };
}

function renderConversationSummary() {
  const view = workbenchShell?.conversationSummary;
  if (!view) return;
  const session = state.workbench?.session;
  const summary = !state.switching && session?.id === state.sessionId ? session?.summary : null;
  const date = new Date(summary?.updated_at_ms);
  view.card.hidden = !(summary?.text && Number.isFinite(date.getTime()));
  view.text.textContent = view.card.hidden ? '' : summary.text;
  if (view.card.hidden) return;
  view.text.lang = summary.locale;
  view.time.dateTime = date.toISOString();
  CLATI18n.bind(view.time, 'textContent', () => shellText('session_summary_updated', {
    time: new Intl.DateTimeFormat(CLATI18n.locale, { dateStyle: 'medium', timeStyle: 'short' }).format(date),
  }));
  view.measure();
}

function mountShellDialog(shell, id, trigger, route, host, type) {
  const dialog = document.getElementById(id);
  if (!dialog) return;
  if (type === 'page') {
    host.append(dialog); dialog.hidden = true; dialog.classList.add('shell-surface', 'hidden');
    dialog.setAttribute('role', 'region');
    const seat = { dialog, trigger, route, type, active: false };
    shell.surfaces.set(id, seat); navigationPages.set(id, seat); return;
  }
  const nativeClose = dialog.close.bind(dialog);
  host.append(dialog); dialog.classList.add('shell-surface', 'hidden');
  dialog.setAttribute('aria-modal', 'false');
  dialog.setAttribute('role', 'region');
  shell.surfaces.set(id, { dialog, trigger, route, type });
  dialog.showModal = () => shell.show(id);
  dialog.close = value => {
    nativeClose(value); dialog.classList.add('hidden');
    if (type === 'page') shell.chat(); else shell.overview();
  };
  dialog.addEventListener('close', () => {
    if (dialog.open) return;
    if (type === 'page' && shell.page === id) shell.chat();
    if (type === 'side' && shell.side === id) shell.overview();
  });
  dialog.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !event.defaultPrevented) { event.preventDefault(); dialog.close(); }
  });
}

function shellShow(shell, id, updateRoute = true) {
  const seat = shell.surfaces.get(id); if (!seat) return;
  if(seat.type==='page'&&!mayLeaveShellPages(shell,id,()=>shellShow(shell,id,updateRoute)))return;
  shell[seat.type] = id;
  for (const [key, other] of shell.surfaces) {
    if (other.type !== seat.type || key === id) continue;
    if (other.type === 'page') leavePage(other.dialog);
    else if (other.dialog.open) HTMLDialogElement.prototype.close.call(other.dialog);
    other.dialog.classList.add('hidden');
  }
  if (seat.type === 'page') {
    captureProjectReading(); shell.tools?.global();
    closeMobileSidebar();
    shell.pageHost.classList.remove('hidden');
    dom.app.dataset.page = seat.route;
    document.getElementById('conversation-page').classList.add('hidden');
    syncPanelAccessibility();
    document.getElementById('task-page-tabs').hidden = true;
    markShellNavigation(seat.route.split('/')[0]);
    if (context.isActive() && updateRoute && !shell.routing) context.navigatePage(seat.route);
  } else {
    document.getElementById('context-overview').hidden = true;
    document.getElementById('context-overview-open').hidden = false;
    setInspector('open');
  }
  seat.dialog.classList.remove('hidden');
  // Full pages retain navigation focus; dialog.show() would focus the first control.
  if (seat.type === 'page') {
    const entering = !seat.active; seat.active = true; seat.dialog.hidden = false;
    if (entering) {seat.dialog.dispatchEvent(new Event('clat:page-enter'));shell.pageHost.scrollTop = seat.scrollTop || 0;}
  }
  else seat.dialog.show();
  refreshApplicationToolbar(shell);
}

function shellChat(shell, updateRoute = true) {
  if(!mayLeaveShellPages(shell,null,()=>shellChat(shell,updateRoute)))return;
  returnConversationPane(); shell.page = null;
  for (const seat of shell.surfaces.values()) if (seat.type === 'page') leavePage(seat.dialog);
  shell.pageHost.classList.add('hidden'); delete dom.app.dataset.page;
  document.getElementById('conversation-page').classList.remove('hidden');
  restoreProjectReading();
  syncPanelAccessibility();
  markShellNavigation('workbench');
  if (context.isActive() && updateRoute && !shell.routing) context.navigatePage('workbench');
  shell.tools?.chat(false);
  refreshApplicationToolbar(shell);
}

function shellOverview(shell) {
  shell.side = null;
  for (const seat of shell.surfaces.values()) if (seat.type === 'side') {
    if (seat.dialog.open) HTMLDialogElement.prototype.close.call(seat.dialog);
    seat.dialog.classList.add('hidden');
  }
  document.getElementById('context-overview').hidden = false;
  document.getElementById('context-overview-open').hidden = true;
  setInspector('open'); void refreshShellContext();
}

function markShellNavigation(route) {
  for (const button of document.querySelectorAll('#global-nav .shell-button')) {
    if (button.id === 'nav-' + route) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  }
}

function installShellDesktopSettings() {
  window.addEventListener('clat-desktop-settings-mount', event => {
    const { panel } = event.detail;
    const category = document.querySelector('[data-settings-category="desktop"]') || el('button', '', () => shellText('updates_about'));
    category.type = 'button'; category.dataset.settingsCategory = 'desktop';
    category.onclick = () => selectSettingsCategory('desktop');
    const nav=document.querySelector('.settings-nav');if(!nav.contains(category))nav.append(category);
    const section = document.querySelector('[data-settings-panel="desktop"]') || el('section', 'settings-section desktop-settings-section');
    section.dataset.settingsPanel = 'desktop'; section.hidden = currentSettingsCategory !== 'desktop';
    section.replaceChildren(panel); document.querySelector('.settings-content').append(section);
    panel.classList.add('desktop-settings-integrated');
    decorateDesktopSettings(section,panel);
    panel.querySelector('[data-action="close"]').hidden = true;
    panel.querySelector('.desktop-language').hidden = true;
    if (!panel.open) panel.show();
    event.detail.show = () => openSettings('desktop');
    event.detail.handled = true;
  });
}

async function refreshShellContext() {
  const shell = workbenchShell;
  if (!shell || !state.connected) return;
  const generation = ++shell.contextRequest;
  const owner = [state.stream, state.selectionGeneration];
  try {
    const value = await rpc('workflow.details', {});
    if (generation !== shell.contextRequest || owner[0] !== state.stream || owner[1] !== state.selectionGeneration) return;
    shell.workflow = value;
    [shell.workflowStream,shell.workflowSelection] = owner;
    const status = document.getElementById('context-status');
    status.hidden = true;
    renderShellWorkSummary(value);
    syncGoalHandoffTranscript();
    const badge = document.getElementById('composer-plan-toggle');
    if (badge) badge.disabled = false;
    disableBuiltin(document.getElementById('add-skills'),value,'builtin.skills');
    syncInteractionControls();
    refreshShellResources();
  } catch (_) {
    if (generation !== shell.contextRequest || owner[0] !== state.stream || owner[1] !== state.selectionGeneration) return;
    const status=document.getElementById('context-status');status.hidden=false;
    CLATI18n.bind(status,'textContent',()=>experienceText('unavailable'));
  }
}

function renderShellWorkSummary(value){
  workbenchShell?.workProgress?.syncWorkflow(value);
}

const CONTEXT_RESOURCE_COLLAPSE_LIMIT = 9;
let shellResourcesExpanded = false;
let shellResourcesRenderedSources = [];
let shellResourcesSessionId = '';
let shellResourcesRenderedExpanded = false;

function contextResourceLayout(count) {
  if (count <= 1) return 'single';
  if (count === 2) return 'pair';
  if (count === 4) return 'quad';
  return 'grid';
}

function syncContextResourceTile(tile, source, displayIndex) {
  const thumb = tile.querySelector('.context-resource-thumb');
  const sourceImg = source.querySelector('.message-attachment-preview');
  const unavailable = source.classList.contains('is-unavailable');
  const loaded = Boolean(sourceImg?.src && !sourceImg.classList.contains('is-loading') && !unavailable);
  const label = () => source.dataset.displayName
    || shellText('resources_image_index', { index: displayIndex });
  CLATI18n.attribute(tile, 'aria-label', label);
  CLATI18n.attribute(tile, 'title', label);
  tile.classList.toggle('is-loading', !loaded && !unavailable);
  tile.classList.toggle('is-unavailable', unavailable);
  if (!thumb) return;
  if (loaded) {
    if (thumb.src !== sourceImg.src) thumb.src = sourceImg.src;
    thumb.classList.remove('is-loading');
    const blob = transcriptImageBlobs.get(sourceImg);
    if (blob) transcriptImageBlobs.set(thumb, blob);
  } else {
    thumb.removeAttribute('src');
    thumb.classList.add('is-loading');
    transcriptImageBlobs.delete(thumb);
  }
}

function createContextResourceTile(source, displayIndex, grid) {
  const tile = el('button', 'context-resource-tile');
  tile.type = 'button';
  const thumb = el('img', 'context-resource-thumb is-loading');
  thumb.alt = '';
  const placeholder = el('span', 'context-resource-placeholder');
  placeholder.setAttribute('aria-hidden', 'true');
  placeholder.append(svgIcon('vision'));
  const badge = el('span', 'context-resource-index', String(displayIndex).padStart(2, '0'));
  badge.setAttribute('aria-hidden', 'true');
  tile.append(thumb, placeholder, badge);
  syncContextResourceTile(tile, source, displayIndex);
  tile.addEventListener('click', event => {
    event.preventDefault();
    event.stopPropagation();
    if (thumb.src && !tile.classList.contains('is-loading') && !tile.classList.contains('is-unavailable')) {
      void openImageLightbox(thumb, { rail: grid, navSelector: '.context-resource-thumb' });
      return;
    }
    source.click();
  });
  return tile;
}

function createContextResourceOverflowTile(hiddenCount, totalCount) {
  const tile = el('button', 'context-resource-tile context-resource-more', `+${hiddenCount}`);
  tile.type = 'button';
  const label = () => shellText('resources_show_all', { count: totalCount });
  CLATI18n.attribute(tile, 'aria-label', label);
  CLATI18n.attribute(tile, 'title', label);
  tile.addEventListener('click', () => {
    shellResourcesExpanded = true;
    refreshShellResources();
    document.querySelector('#context-resources .context-resources-toggle')?.focus({ preventScroll: true });
  });
  return tile;
}

function refreshShellResources() {
  const target = document.getElementById('context-resources');
  if (!target) return;
  const sessionId = state.sessionId || '';
  if (sessionId !== shellResourcesSessionId) {
    shellResourcesSessionId = sessionId;
    shellResourcesExpanded = false;
    shellResourcesRenderedSources = [];
  }
  const sources = [...dom.transcript.querySelectorAll('.message-attachment')];
  target.hidden = sources.length === 0;
  if (!sources.length) {
    shellResourcesRenderedSources = [];
    shellResourcesExpanded = false;
    target.replaceChildren();
    return;
  }
  const overflowed = sources.length > CONTEXT_RESOURCE_COLLAPSE_LIMIT;
  const showAll = !overflowed || shellResourcesExpanded;
  const visibleSources = showAll ? sources : sources.slice(-(CONTEXT_RESOURCE_COLLAPSE_LIMIT - 1));
  const startIndex = sources.length - visibleSources.length;

  // 若图片节点集合与展开状态未变，仅原地同步加载状态与缩略图地址，避免闪烁或丢失焦点。
  const sameSources = shellResourcesRenderedExpanded === shellResourcesExpanded
    && shellResourcesRenderedSources.length === sources.length
    && shellResourcesRenderedSources.every((node, idx) => node === sources[idx]);
  if (sameSources) {
    const tiles = target.querySelectorAll('.context-resource-tile:not(.context-resource-more)');
    visibleSources.forEach((source, idx) => {
      if (tiles[idx]) syncContextResourceTile(tiles[idx], source, startIndex + idx + 1);
    });
    return;
  }
  shellResourcesRenderedSources = sources;
  shellResourcesRenderedExpanded = shellResourcesExpanded;

  const head = el('div', 'context-resources-head');
  const count = el('span', 'context-resources-count', String(sources.length));
  CLATI18n.attribute(count, 'aria-label', () => shellText('resources_image_count', { count: sources.length }));
  head.append(el('h2', '', () => shellText('resources')), count);
  if (overflowed && shellResourcesExpanded) {
    const collapse = el('button', 'context-resources-toggle', () => shellText('resources_collapse'));
    collapse.type = 'button';
    collapse.addEventListener('click', () => {
      shellResourcesExpanded = false;
      refreshShellResources();
      document.querySelector('#context-resources .context-resource-more')?.focus({ preventScroll: true });
    });
    head.append(collapse);
  }

  const grid = el('div', 'context-resources-grid');
  const tileCount = showAll ? visibleSources.length : visibleSources.length + 1;
  grid.dataset.layout = contextResourceLayout(tileCount);
  grid.dataset.expanded = String(overflowed && shellResourcesExpanded);
  visibleSources.forEach((source, idx) => {
    grid.append(createContextResourceTile(source, startIndex + idx + 1, grid));
  });
  if (!showAll) {
    grid.append(createContextResourceOverflowTile(sources.length - visibleSources.length, sources.length));
  }

  const filesButton = shellButton('context-resources-files', 'folder', () => shellText('reference_file'), () => document.getElementById('files-open').click());
  if (typeof builtinReady === 'function' && !builtinReady('builtin.development')) {
    filesButton.disabled = true;
    if (typeof builtinUnavailableReason === 'function') {
      CLATI18n.attribute(filesButton, 'title', () => builtinUnavailableReason('builtin.development'));
    }
  }
  target.replaceChildren(head, grid, filesButton);
}

function createShellComposer(shell) {
  const trigger = shellButton('composer-add', 'open', () => shellText('add'), () => popover.toggle(), false);
  trigger.classList.add('composer-add');
  trigger.replaceChildren(dom['attachment-open'].querySelector('svg').cloneNode(true));
  const menu = el('section', 'composer-add-menu'); menu.id = 'composer-add-menu'; menu.hidden = true;
  menu.setAttribute('role', 'dialog'); trigger.setAttribute('aria-haspopup', 'dialog');
  trigger.setAttribute('aria-controls', menu.id); trigger.setAttribute('aria-expanded', 'false');
  CLATI18n.attribute(menu, 'aria-label', () => shellText('add'));
  const group = (label, rows) => {
    const block = el('div', 'composer-add-group'); block.append(el('h3', '', label));
    for (const [id, icon, text, run, hint] of rows) {
      const button = shellButton(id, icon, text, () => { popover.close(); run(); }, !hint);
      if (hint) CLATI18n.attribute(button, 'title', hint);
      block.append(button);
    }
    menu.append(block);
  };
  group(() => shellText('add_content'), [
    ['add-image', 'vision', () => CLATI18n.msg('web.add_images'), () => openImagePicker()],
    ['add-project-file', 'open', () => shellText('reference_file'), () => document.getElementById('files-open').click()],
    ['add-session-share', 'chat', () => CLATI18n.msg('input.share_session'), () => openSessionSharePicker()],
  ]);
  group(() => shellText('work_mode'), [
    ['add-plan', 'plan', () => shellText('plan_mode'), () => toggleShellPlan()],
    ['add-goal', 'goal', () => workflowText('goal_mode'), () => chooseComposerGoal()],
    ['add-suggestion','trace',()=>experienceText('manual_suggestion'),()=>requestSuggestion()],
  ]);
  group(() => shellText('capabilities'), [
    ['add-skills', 'tool', () => shellText('skills'), () => { dom.prompt.focus(); dom.prompt.value += (dom.prompt.value ? '\n' : '') + '/'; state.composerGeneration++; resizePrompt(); dom.prompt.dispatchEvent(new Event('input', {bubbles:true})); }],
    ['add-extensions', 'extensions', () => shellText('extensions'), () => openMarket()],
    ['add-acp-delegation', 'task-handoff', () => acpText('external_help'), () => openAcpPicker(true), () => acpText('delegate')],
  ]);
  const plan = shellButton('composer-plan-toggle', 'plan', () => workflowText(composerGoalDraft?'goal_mode':'work_mode'), () => {}, false);
  installWorkModeMenu(plan);
  dom['attachment-open'].classList.add('hidden');
  dom['attachment-open'].before(trigger);
  (dom['composer-permission'].closest('.permission-seat') || dom['composer-permission']).after(plan);
  const popover = attachComposerPopup(trigger, trigger, menu, syncComposerGoal, 'left');
}

async function toggleShellPlan() {
  if (state.runActive || state.compactionActive || state.switching || workbenchShell.planPending) return;
  workbenchShell.planPending = true;
  const owner = [state.selectionGeneration, state.stream], draft = composerGoalDraft;
  const current = () => owner[0] === state.selectionGeneration && owner[1] === state.stream;
  try {
    const value = await rpc('workflow.details', {});
    if (!current()) return;
    const result = await sendWorkflowIntent({action:'mode',mode:value.plan_mode?'normal':'plan'},value);
    if (result !== undefined && current() && draft && composerGoalDraft === draft) setComposerGoalMode(false);
    if (current()) { await refreshWorkbench(); await refreshShellContext(); }
  } catch (error) { if (current()) updateRunState(error.message); }
  finally { workbenchShell.planPending = false; void refreshShellContext(); }
}

function installWorkbenchShell() {
  const shell = { surfaces: new Map(), contextRequest: 0, workflow: null };
  workbenchShell = shell;
  shell.mount = (...args) => mountShellDialog(shell, ...args);
  shell.show = (id, route) => shellShow(shell, id, route);
  shell.chat = route => shellChat(shell, route);
  shell.overview = () => shellOverview(shell);
  shell.open = id => { if(id === 'schedules-dialog') { taskCenter.openSchedules(); return; } const seat = shell.surfaces.get(id); if (seat) document.getElementById(seat.trigger)?.click(); };
  createShellRail(shell); shell.allowance=createRailAllowance(); createResourceLibrary(shell); shell.pageHost = createShellPages(shell);
  shell.tools = installWorkspaceTools(shell);
  createShellInspector(shell); createShellComposer(shell);
  registerGlobalViewContexts(shell);createApplicationToolbar(shell);
  installShellDesktopSettings(); installInteractionDock(); const inspectorResize = installInspectorResize(); installSidebarResize(inspectorResize?.refresh); markShellNavigation('workbench');
  const route = () => {
    const raw=location.hash.slice(2), path=raw.split('?')[0];
    const target = [...shell.surfaces].find(([, seat]) => seat.type === 'page' && seat.route === path);
    if(path==='tasks/schedules'){taskCenter.restore(new URLSearchParams('type=schedules'));}
    else if(path==='tasks/jobs'){taskCenter.restore(new URLSearchParams('type=jobs'));}
    else if(path==='tasks')taskCenter.restore(new URLSearchParams(raw.split('?')[1]||''));
    shell.routing = true;
    try { if (path === 'settings/computer-use') openSettings('computer-use'); else if (target) shell.open(target[0]); else if(path.startsWith('tasks/'))shell.open('jobs-dialog'); else { shell.chat(false); shell.tools.restore(new URLSearchParams(raw.split('?')[1] || '')); } }
    finally { shell.routing = false; }
  };
  window.addEventListener('popstate', route);
  window.addEventListener('clat:activated', route);
  window.addEventListener('clat:builtin-availability', renderConversationSummary);
  window.addEventListener('clat:workbench-updated', () => {
    renderConversationSummary();
    refreshApplicationToolbar(shell);
    void refreshShellContext();
  });
  if (context.isActive() && location.hash && location.hash !== '#/workbench'
      && location.hash !== '#/settings/computer-use') route();
  context.renderDirectory();
  // This route is used on a fresh document after restarting Desktop's Host.
  // Its category and listeners are installed after the shell.
  return () => {
    if (context.isActive() && location.hash === '#/settings/computer-use') route();
  };
}

function mayLeaveShellPages(shell,next,retry){
  for(const [id,seat]of shell.surfaces){
    if(id===next||seat.type!=='page'||!seat.active||seat.dialog.builtinLeaveApproved)continue;
    if(!seat.dialog.dispatchEvent(new CustomEvent('clat:page-before-leave',{cancelable:true,detail:{retry}})))return false;
  }
  return true;
}
