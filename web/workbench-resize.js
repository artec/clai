function installInspectorResize() {
  const handle = el('div', 'inspector-resize'); handle.id = 'inspector-resize';
  handle.tabIndex = 0; handle.setAttribute('role', 'separator');
  handle.setAttribute('aria-orientation', 'vertical');
  CLATI18n.attribute(handle, 'aria-label', () => shellText('resize_work_area'));
  dom.app.append(handle);
  function resize(width) {
    const viewportWidth = dom.app.clientWidth || window.innerWidth;
    const listWidth = !dom.app.dataset.page && !viewListPreferences.read('conversation')
      ? (Number.isFinite(state.sidebarWidth) ? state.sidebarWidth : 280)
      : 0;
    const available = viewportWidth > INSPECTOR_DRAWER_BREAKPOINT ? viewportWidth - 58 - listWidth - 420 : 640;
    state.inspectorWidth = Math.round(Math.max(280, Math.min(width, 640, available)));
    dom.app.style.setProperty('--inspector-width', state.inspectorWidth + 'px');
    handle.setAttribute('aria-valuemin', '280'); handle.setAttribute('aria-valuemax', String(Math.max(280, Math.min(640,available))));
    handle.setAttribute('aria-valuenow', String(state.inspectorWidth));
  }
  let dragging = false, pointerOffset = 0;
  handle.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    handle.focus({ preventScroll: true });
    dragging = true;
    pointerOffset = dom.app.getBoundingClientRect().right - event.clientX - state.inspectorWidth;
    handle.setPointerCapture(event.pointerId);
  });
  handle.addEventListener('pointermove', event => {
    if (dragging) resize(dom.app.getBoundingClientRect().right - event.clientX - pointerOffset);
  });
  const finish = () => { if (dragging) { dragging = false; savePresentationPreference(); } };
  handle.addEventListener('pointerup', finish); handle.addEventListener('lostpointercapture', finish);
  function resetWidth() {
    resize(DEFAULT_INSPECTOR_WIDTH);
    savePresentationPreference();
  }
  handle.addEventListener('dblclick', resetWidth);
  handle.addEventListener('keydown', event => {
    if (!['ArrowLeft','ArrowRight','Home'].includes(event.key)) return;
    event.preventDefault();
    if (event.key === 'Home') return resetWidth();
    resize(state.inspectorWidth + (event.key === 'ArrowLeft' ? 24 : -24));
    savePresentationPreference();
  });
  resize(state.inspectorWidth);
  return { refresh: () => resize(state.inspectorWidth) };
}

// 对话页左项目列表拖动：不绘制竖线，仅切换光标，并通过 --sidebar-width 同步全站左列表宽度。
function installSidebarResize(onResize) {
  const handle = el('div', 'sidebar-resize'); handle.id = 'sidebar-resize';
  handle.tabIndex = 0; handle.setAttribute('role', 'separator');
  handle.setAttribute('aria-orientation', 'vertical');
  CLATI18n.attribute(handle, 'aria-label', () => shellText('resize_project_list'));
  dom.app.append(handle);
  function resize(width) {
    state.sidebarWidth = Math.round(Math.max(MIN_SIDEBAR_WIDTH, Math.min(MAX_SIDEBAR_WIDTH, width)));
    dom.app.style.setProperty('--sidebar-width', state.sidebarWidth + 'px');
    handle.setAttribute('aria-valuemin', String(MIN_SIDEBAR_WIDTH));
    handle.setAttribute('aria-valuemax', String(MAX_SIDEBAR_WIDTH));
    handle.setAttribute('aria-valuenow', String(state.sidebarWidth));
    onResize?.();
  }
  let dragging = false, pointerOffset = 0;
  handle.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    handle.focus({ preventScroll: true });
    dragging = true;
    dom.app.dataset.sidebarResizing = 'true';
    pointerOffset = event.clientX - dom.app.getBoundingClientRect().left - state.sidebarWidth;
    handle.setPointerCapture(event.pointerId);
  });
  handle.addEventListener('pointermove', event => {
    if (dragging) resize(event.clientX - dom.app.getBoundingClientRect().left - pointerOffset);
  });
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    delete dom.app.dataset.sidebarResizing;
    savePresentationPreference();
  };
  handle.addEventListener('pointerup', finish);
  handle.addEventListener('lostpointercapture', finish);
  function resetWidth() {
    resize(DEFAULT_SIDEBAR_WIDTH);
    savePresentationPreference();
  }
  handle.addEventListener('dblclick', resetWidth);
  handle.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight', 'Home'].includes(event.key)) return;
    event.preventDefault();
    if (event.key === 'Home') return resetWidth();
    resize(state.sidebarWidth + (event.key === 'ArrowRight' ? 24 : -24));
    savePresentationPreference();
  });
  resize(state.sidebarWidth);
}
