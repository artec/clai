/* 右侧工作区任务进度状态机与卡片视图：整合 3D 粒子球、20 点进度条、步骤清单、工具轨迹与实时用时。 */
const WORK_DOT_COUNT = 20;
const WORK_MAX_TRAIL = 12;

function formatWorkClock(ms) {
  if (!Number.isFinite(ms) || ms < 0) return '0:00';
  const sec = Math.floor(ms / 1000);
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  return h > 0
    ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
    : `${m}:${String(s).padStart(2, '0')}`;
}

function formatWorkDur(ms) {
  if (!Number.isFinite(ms) || ms < 0) return '';
  if (ms < 1000) return `${(Math.max(100, Math.round(ms / 100) * 100) / 1000).toFixed(1)}s`;
  if (ms < 60000) return `${(ms / 1000).toFixed(1)}s`;
  const sec = Math.floor(ms / 1000);
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  return h > 0 ? `${h}h ${m}m ${s}s` : `${m}m ${s}s`;
}

function createWorkProgressTracker() {
  const sessions = new Map();
  const FRESH_KEY = '__fresh__';
  const REPLAY_KEY = '__replay__';

  const bucketKey = sessionId => sessionId || FRESH_KEY;

  function makeBucket() {
    return {
      status: 'idle',
      phase: 'idle',
      activeToolName: '',
      waitingKeys: new Map(),
      runStartMs: null,
      elapsedBaseMs: 0,
      replayTurnStartMs: null,
      toolCount: 0,
      openTools: new Map(),
      recentTools: [],
      todos: [],
      planMode: false,
      approvedPlan: false,
      retainedPlan: false,
      hasRun: false,
    };
  }

  function ensure(sessionId) {
    const key = bucketKey(sessionId);
    if (!sessions.has(key)) sessions.set(key, makeBucket());
    return sessions.get(key);
  }

  function commitPendingReplay(sessionId) {
    if (sessions.has(REPLAY_KEY)) commitReplay(sessionId);
  }

  function ensureLive(sessionId, now = performance.now()) {
    commitPendingReplay(sessionId);
    const bucket = ensure(sessionId);
    if (bucket.status !== 'running') {
      bucket.status = 'running';
      bucket.hasRun = true;
      bucket.runStartMs = bucket.runStartMs ?? now;
    }
    return bucket;
  }

  function materialize(newSessionId) {
    if (!newSessionId || !sessions.has(FRESH_KEY)) return;
    const fresh = sessions.get(FRESH_KEY);
    sessions.delete(FRESH_KEY);
    const existing = sessions.get(newSessionId);
    if (!existing) {
      sessions.set(newSessionId, fresh);
      return;
    }
    // 新会话物化时，若目标桶已先由 workflow.details 建壳，则合并 fresh 桶的实时运行态与工具轨迹。
    if (fresh.status === 'running' || fresh.hasRun || fresh.toolCount > 0) {
      existing.status = fresh.status;
      existing.phase = fresh.phase;
      existing.activeToolName = fresh.activeToolName;
      existing.waitingKeys = fresh.waitingKeys;
      existing.runStartMs = fresh.runStartMs ?? existing.runStartMs;
      existing.elapsedBaseMs = Math.max(existing.elapsedBaseMs, fresh.elapsedBaseMs);
      existing.toolCount = Math.max(existing.toolCount, fresh.toolCount);
      if (fresh.openTools.size > 0) existing.openTools = fresh.openTools;
      if (fresh.recentTools.length > 0) existing.recentTools = fresh.recentTools;
      existing.hasRun = existing.hasRun || fresh.hasRun;
    }
    if (fresh.todos.length > 0 && existing.todos.length === 0) existing.todos = fresh.todos;
    existing.planMode = existing.planMode || fresh.planMode;
    existing.approvedPlan = existing.approvedPlan || fresh.approvedPlan;
    existing.retainedPlan = existing.retainedPlan || fresh.retainedPlan;
  }

  function pushTrail(bucket, entry) {
    bucket.recentTools.push(entry);
    if (bucket.recentTools.length > WORK_MAX_TRAIL) {
      bucket.recentTools.splice(0, bucket.recentTools.length - WORK_MAX_TRAIL);
    }
  }

  function settleTool(bucket, { id = null, tool = '', isError = false, now = performance.now() } = {}) {
    let entry = id ? bucket.openTools.get(id) : null;
    if (entry) {
      bucket.openTools.delete(id);
    } else if (tool) {
      for (let i = bucket.recentTools.length - 1; i >= 0; i--) {
        const candidate = bucket.recentTools[i];
        if (candidate.status === 'running' && candidate.tool === tool) {
          entry = candidate;
          if (candidate.id) bucket.openTools.delete(candidate.id);
          break;
        }
      }
    }
    if (entry) {
      entry.status = isError ? 'error' : 'complete';
      if (entry.startedAt != null && Number.isFinite(now) && now >= entry.startedAt) {
        entry.durationMs = Math.round(now - entry.startedAt);
      }
    } else if (tool) {
      bucket.toolCount += 1;
      pushTrail(bucket, {
        id: id || null,
        tool,
        status: isError ? 'error' : 'complete',
        startedAt: null,
        durationMs: null,
      });
    }
    if (bucket.status === 'running') {
      const remaining = [...bucket.openTools.values()].at(-1);
      if (remaining) {
        bucket.phase = 'tool';
        bucket.activeToolName = remaining.tool;
      } else {
        bucket.phase = 'thinking';
        bucket.activeToolName = '';
      }
    }
  }

  function resetReplay() {
    sessions.set(REPLAY_KEY, makeBucket());
  }

  function commitReplay(sessionId) {
    if (!sessions.has(REPLAY_KEY)) return;
    const staged = sessions.get(REPLAY_KEY);
    sessions.delete(REPLAY_KEY);
    const key = bucketKey(sessionId);
    const existing = sessions.get(key);
    if (existing) {
      staged.todos = existing.todos;
      staged.planMode = existing.planMode;
      staged.approvedPlan = existing.approvedPlan;
      staged.retainedPlan = existing.retainedPlan;
    }
    sessions.set(key, staged);
  }

  function onReplayEvent(event) {
    if (!event || !event.type) return;
    const bucket = ensure(REPLAY_KEY);
    const timeMs = Number.isFinite(event.time_ms) && event.time_ms > 0 ? event.time_ms : null;
    if (event.type === 'user_message') {
      // 每轮新用户消息开启本轮计时，避免把跨轮/隔天的空闲等待算进用时。
      if (timeMs != null && bucket.replayTurnStartMs == null) bucket.replayTurnStartMs = timeMs;
    } else if (timeMs != null && bucket.replayTurnStartMs == null && event.type !== 'turn_ended') {
      bucket.replayTurnStartMs = timeMs;
    }
    if (event.type === 'tool_requested') {
      const id = event.call?.id || null;
      const tool = String(event.call?.name || '');
      bucket.toolCount += 1;
      const entry = { id, tool, status: 'running', startedAt: timeMs, durationMs: null };
      if (id) bucket.openTools.set(id, entry);
      pushTrail(bucket, entry);
    } else if (event.type === 'tool_finished') {
      settleTool(bucket, {
        id: event.call_id || null,
        tool: String(event.tool || ''),
        isError: Boolean(event.is_error),
        now: timeMs ?? undefined,
      });
    } else if (event.type === 'turn_ended') {
      bucket.hasRun = true;
      if (timeMs != null && bucket.replayTurnStartMs != null && timeMs >= bucket.replayTurnStartMs) {
        bucket.elapsedBaseMs += timeMs - bucket.replayTurnStartMs;
      }
      bucket.replayTurnStartMs = null;
      for (const entry of bucket.openTools.values()) {
        if (entry.status === 'running') entry.status = 'complete';
      }
      bucket.openTools.clear();
      const reason = event.reason;
      if (reason && typeof reason === 'object' && reason.aborted) bucket.status = 'stopped';
      else if ((reason && typeof reason === 'object' && reason.error) || reason === 'failed') bucket.status = 'error';
      else bucket.status = 'complete';
      bucket.phase = 'idle';
      bucket.activeToolName = '';
    }
  }

  function onRunStarted(sessionId, { now = performance.now() } = {}) {
    commitPendingReplay(sessionId);
    const bucket = ensure(sessionId);
    bucket.status = 'running';
    bucket.phase = 'thinking';
    bucket.activeToolName = '';
    bucket.waitingKeys.clear();
    bucket.openTools.clear();
    bucket.runStartMs = now;
    bucket.hasRun = true;
  }

  function onModelRequested(sessionId, { now = performance.now() } = {}) {
    const bucket = ensureLive(sessionId, now);
    bucket.phase = 'waiting_model';
    bucket.activeToolName = '';
  }

  function onModelStream(sessionId, inner, { now = performance.now() } = {}) {
    if (!inner || !inner.type) return;
    const bucket = ensureLive(sessionId, now);
    if (inner.type === 'text_delta' || inner.type === 'refusal_delta') {
      bucket.phase = 'streaming';
      bucket.activeToolName = '';
    } else if (inner.type === 'reasoning_delta' || inner.type === 'reasoning_summary_delta') {
      bucket.phase = 'thinking';
      bucket.activeToolName = '';
    } else if (inner.type === 'retry_scheduled') {
      bucket.phase = 'retrying';
      bucket.activeToolName = '';
    }
  }

  function onToolRequested(sessionId, { id = null, tool = '', now = performance.now() } = {}) {
    const bucket = ensureLive(sessionId, now);
    const name = String(tool || '');
    bucket.toolCount += 1;
    const entry = { id, tool: name, status: 'running', startedAt: now, durationMs: null };
    if (id) bucket.openTools.set(id, entry);
    pushTrail(bucket, entry);
    bucket.phase = 'tool';
    bucket.activeToolName = name;
  }

  function onToolStarted(sessionId, { tool = '', now = performance.now() } = {}) {
    const bucket = ensureLive(sessionId, now);
    bucket.phase = 'tool';
    if (tool) bucket.activeToolName = String(tool);
  }

  function onToolFinished(sessionId, opts) {
    commitPendingReplay(sessionId);
    settleTool(ensure(sessionId), opts);
  }

  function onPermissionDenied(sessionId, opts) {
    commitPendingReplay(sessionId);
    settleTool(ensure(sessionId), { ...opts, isError: true });
  }

  function onWaitingChange(sessionId, { key = 'default', waiting = false, kind = 'waiting' } = {}) {
    commitPendingReplay(sessionId);
    const bucket = ensure(sessionId);
    if (waiting) bucket.waitingKeys.set(String(key), kind);
    else bucket.waitingKeys.delete(String(key));
  }

  function onRunFinished(sessionId, { type = 'run_completed', now = performance.now() } = {}) {
    commitPendingReplay(sessionId);
    const bucket = ensure(sessionId);
    if (bucket.runStartMs != null) {
      bucket.elapsedBaseMs += Math.max(0, now - bucket.runStartMs);
      bucket.runStartMs = null;
    }
    bucket.waitingKeys.clear();
    for (const entry of bucket.openTools.values()) {
      entry.status = type === 'run_failed' ? 'error' : 'complete';
      if (entry.startedAt != null && now >= entry.startedAt) {
        entry.durationMs = Math.round(now - entry.startedAt);
      }
    }
    bucket.openTools.clear();
    bucket.status = type === 'run_failed' ? 'error' : type === 'run_cancelled' ? 'stopped' : 'complete';
    bucket.phase = 'idle';
    bucket.activeToolName = '';
  }

  function syncActiveRun(sessionId, activeRun, { now = performance.now(), wallNow = Date.now() } = {}) {
    if (!activeRun) return;
    commitPendingReplay(sessionId);
    const bucket = ensure(sessionId);
    bucket.status = 'running';
    bucket.hasRun = true;
    if (bucket.phase === 'idle') {
      const open = [...bucket.openTools.values()].at(-1);
      if (open) {
        bucket.phase = 'tool';
        bucket.activeToolName = open.tool;
      } else {
        bucket.phase = 'thinking';
      }
    }
    if (bucket.runStartMs == null) {
      const started = Number(activeRun.started);
      bucket.runStartMs = Number.isFinite(started) && started > 0
        ? now - Math.max(0, wallNow - started)
        : now;
    }
  }

  function syncWorkflow(sessionId, workflow, { now = performance.now(), runActive = false } = {}) {
    const bucket = ensure(sessionId);
    if (!workflow || typeof workflow !== 'object') return;
    bucket.todos = Array.isArray(workflow.todos)
      ? workflow.todos.map(item => ({
        content: String(item.content || ''),
        status: String(item.status || 'pending'),
      }))
      : [];
    bucket.planMode = Boolean(workflow.plan_mode);
    bucket.approvedPlan = Boolean(workflow.approved_plan);
    bucket.retainedPlan = typeof retainedPlan === 'function' ? Boolean(retainedPlan(workflow)) : Boolean(workflow.retained_plan);
    if (workflow.busy && bucket.status !== 'running') {
      bucket.status = 'running';
      bucket.phase = bucket.phase === 'idle' ? 'thinking' : bucket.phase;
      bucket.runStartMs = bucket.runStartMs ?? now;
      bucket.hasRun = true;
    } else if (!workflow.busy && !runActive && bucket.status === 'running') {
      onRunFinished(sessionId, { type: 'run_completed', now });
    }
  }

  function snapshot(sessionId, now = performance.now()) {
    const bucket = sessions.get(REPLAY_KEY) || sessions.get(bucketKey(sessionId));
    if (!bucket) {
      return {
        visible: false, status: 'idle', phase: 'idle', orbMode: 'idle', activeToolName: '',
        todos: [], done: 0, total: 0, percent: null, toolCount: 0, recentTools: [],
        elapsedMs: 0, planMode: false, approvedPlan: false, retainedPlan: false,
      };
    }
    const total = bucket.todos.length;
    const done = bucket.todos.filter(item => item.status === 'completed').length;
    const percent = total > 0 ? Math.round((done / total) * 100) : null;
    const status = bucket.status === 'running'
      ? 'running'
      : bucket.status !== 'idle'
        ? bucket.status
        : (total > 0 && done === total ? 'complete' : 'idle');
    const phase = status === 'running' && bucket.waitingKeys.size > 0 ? 'waiting' : bucket.phase;
    const orbMode = resolveWorkOrbMode({ status, phase, toolName: bucket.activeToolName });
    const elapsedMs = status === 'running' && bucket.runStartMs != null
      ? bucket.elapsedBaseMs + Math.max(0, now - bucket.runStartMs)
      : bucket.elapsedBaseMs;
    const visible = status === 'running' || total > 0 || bucket.planMode || bucket.approvedPlan
      || bucket.retainedPlan || bucket.toolCount > 0;
    return {
      visible,
      status,
      phase,
      orbMode,
      activeToolName: bucket.activeToolName,
      todos: bucket.todos,
      done,
      total,
      percent,
      toolCount: bucket.toolCount,
      recentTools: bucket.recentTools.slice(),
      elapsedMs,
      planMode: bucket.planMode,
      approvedPlan: bucket.approvedPlan,
      retainedPlan: bucket.retainedPlan,
    };
  }

  return {
    materialize,
    resetReplay,
    commitReplay,
    onReplayEvent,
    onRunStarted,
    onModelRequested,
    onModelStream,
    onToolRequested,
    onToolStarted,
    onToolFinished,
    onPermissionDenied,
    onWaitingChange,
    onRunFinished,
    syncActiveRun,
    syncWorkflow,
    snapshot,
  };
}

function workProgressMiniIcon(kind) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.5');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('class', `work-step-icon is-${kind}`);
  if (kind === 'complete') {
    const circle = document.createElementNS(ns, 'circle');
    circle.setAttribute('cx', '8'); circle.setAttribute('cy', '8'); circle.setAttribute('r', '6');
    const check = document.createElementNS(ns, 'path');
    check.setAttribute('d', 'M5.5 8.1l1.7 1.7 3.4-3.5');
    svg.append(circle, check);
  } else if (kind === 'running') {
    const arc = document.createElementNS(ns, 'path');
    arc.setAttribute('d', 'M8 2.2A5.8 5.8 0 1 1 3 5.2');
    svg.append(arc);
  } else if (kind === 'paused') {
    const circle = document.createElementNS(ns, 'circle');
    circle.setAttribute('cx', '8'); circle.setAttribute('cy', '8'); circle.setAttribute('r', '6');
    const bar1 = document.createElementNS(ns, 'line');
    bar1.setAttribute('x1', '6.5'); bar1.setAttribute('y1', '5.8'); bar1.setAttribute('x2', '6.5'); bar1.setAttribute('y2', '10.2');
    const bar2 = document.createElementNS(ns, 'line');
    bar2.setAttribute('x1', '9.5'); bar2.setAttribute('y1', '5.8'); bar2.setAttribute('x2', '9.5'); bar2.setAttribute('y2', '10.2');
    svg.append(circle, bar1, bar2);
  } else if (kind === 'chevron') {
    svg.setAttribute('class', 'work-progress-chev');
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', 'M6 4l4 4-4 4');
    svg.append(path);
  } else {
    const circle = document.createElementNS(ns, 'circle');
    circle.setAttribute('cx', '8'); circle.setAttribute('cy', '8'); circle.setAttribute('r', '5.6');
    svg.append(circle);
  }
  return svg;
}

function workPhaseHeadline(snap) {
  if (snap.status === 'running') {
    if (snap.phase === 'waiting') return shellText('progress_phase_waiting');
    if (snap.phase === 'retrying') return shellText('progress_phase_retrying');
    if (snap.phase === 'streaming') return shellText('progress_phase_streaming');
    if (snap.phase === 'waiting_model') return shellText('progress_phase_waiting_model');
    if (snap.phase === 'tool') {
      const label = snap.activeToolName && typeof toolDisplayName === 'function'
        ? toolDisplayName(snap.activeToolName)
        : shellText('progress_phase_thinking');
      return shellText('progress_phase_running_tool', { tool: label });
    }
    return shellText('progress_phase_thinking');
  }
  if (snap.status === 'complete') return shellText('progress_phase_complete');
  if (snap.status === 'stopped') return shellText('progress_phase_stopped');
  if (snap.status === 'error') return shellText('progress_phase_error');
  if (snap.planMode) return shellText('planning');
  if (snap.approvedPlan) return shellText('approved_plan');
  return shellText('progress_phase_idle');
}

function renderWorkDotBar(percent, barState) {
  const p = Math.max(0, Math.min(100, Number(percent) || 0));
  const bar = el('div', 'work-dot-progress');
  bar.dataset.state = barState;
  bar.setAttribute('role', 'progressbar');
  bar.setAttribute('aria-valuenow', String(p));
  bar.setAttribute('aria-valuemin', '0');
  bar.setAttribute('aria-valuemax', '100');
  CLATI18n.attribute(bar, 'aria-label', () => `${shellText('task_progress')} ${p}%`);

  const fill = el('div', 'work-dot-progress-fill');
  fill.style.width = `${p}%`;
  if (p >= 100) fill.dataset.full = 'true';
  if (p > 0 && p < 100) fill.append(el('span', 'work-dot-progress-edge'));

  const dots = el('div', 'work-dot-progress-dots');
  for (let i = 0; i < WORK_DOT_COUNT; i++) {
    const pip = el('span', 'work-dot-progress-pip');
    const filled = p === 100 || (p > 0 && ((i + 0.5) / WORK_DOT_COUNT) * 100 <= p);
    pip.dataset.filled = filled ? 'true' : 'false';
    pip.setAttribute('aria-hidden', 'true');
    dots.append(pip);
  }
  bar.append(fill, dots);
  return bar;
}

function installWorkProgressPanel(container) {
  const tracker = createWorkProgressTracker();
  const orb = createWorkProgressOrb(40);
  let collapsed = false;
  let trailOpen = false;
  let panelVisible = true;
  let clockTimer = 0;
  let lastSessionKey = '';

  // 持久卡片骨架，确保 3D 粒子球 Canvas 在进度刷新期间不被重建
  const card = el('section', 'work-progress-card');
  const head = el('div', 'work-progress-head');
  const toggle = el('button', 'work-progress-toggle');
  toggle.type = 'button';
  toggle.setAttribute('aria-expanded', 'true');
  const titleLabel = el('span', 'work-progress-head-title', () => shellText('task_progress'));
  const badge = el('span', 'work-progress-badge');
  badge.hidden = true;
  toggle.append(titleLabel, badge, workProgressMiniIcon('chevron'));

  const openPlan = shellButton('context-plan-open', 'open', () => shellText('plan_details'),
    () => document.getElementById('workflow-open')?.click());
  openPlan.classList.add('context-work-open', 'work-progress-plan-btn');
  openPlan.hidden = true;
  head.append(toggle, openPlan);

  const body = el('div', 'work-progress-body');
  const retainedHint = el('p', 'picker-hint work-progress-retained', () => CLATI18n.msg('extension.retained_plan'));
  retainedHint.hidden = true;

  const statusRow = el('div', 'work-progress-status');
  const heading = el('div', 'work-progress-heading');
  const phaseTitle = el('div', 'work-progress-title');
  const phaseSub = el('div', 'work-progress-sub');
  phaseSub.hidden = true;
  heading.append(phaseTitle, phaseSub);
  const pctLabel = el('span', 'work-progress-pct');
  pctLabel.hidden = true;
  statusRow.append(orb.element, heading, pctLabel);

  const barSlot = el('div', 'work-progress-bar-slot');
  const listSlot = el('div', 'work-task-list');
  const foot = el('div', 'work-progress-foot');
  const toolsBtn = el('button', 'work-progress-tools-btn');
  toolsBtn.type = 'button';
  toolsBtn.setAttribute('aria-expanded', 'false');
  const toolsBtnText = el('span', '');
  toolsBtn.append(toolsBtnText, workProgressMiniIcon('chevron'));
  const elapsedLabel = el('span', 'work-progress-elapsed');
  foot.append(toolsBtn, elapsedLabel);

  const trailWrap = el('div', 'work-trail-wrap');
  trailWrap.hidden = true;

  body.append(retainedHint, statusRow, barSlot, listSlot, foot, trailWrap);
  card.append(head, body);
  container.replaceChildren(card);
  container.hidden = true;

  const currentSession = () => state.sessionId || null;

  function syncClock(running) {
    if (running && panelVisible && !collapsed) {
      if (!clockTimer) {
        clockTimer = setInterval(() => {
          const snap = tracker.snapshot(currentSession());
          if (snap.status !== 'running' || !panelVisible || collapsed) {
            clearInterval(clockTimer);
            clockTimer = 0;
            return;
          }
          elapsedLabel.textContent = shellText('progress_elapsed_time', { time: formatWorkClock(snap.elapsedMs) });
        }, 1000);
      }
    } else if (clockTimer) {
      clearInterval(clockTimer);
      clockTimer = 0;
    }
  }

  function renderTrail(snap) {
    trailWrap.hidden = !trailOpen || snap.recentTools.length === 0;
    if (trailWrap.hidden) return;
    trailWrap.replaceChildren();
    const list = el('div', 'work-trail');
    for (const item of snap.recentTools) {
      const node = el('div', 'work-trail-node');
      node.dataset.status = item.status;
      const dotWrap = el('span', 'work-trail-dot-wrap');
      dotWrap.append(el('span', 'work-trail-dot'));
      const label = el('span', 'work-trail-label');
      const display = item.tool && typeof toolDisplayName === 'function' ? toolDisplayName(item.tool) : item.tool;
      label.textContent = display;
      label.title = display;
      const dur = el('span', 'work-trail-dur');
      dur.textContent = item.status === 'running'
        ? shellText('progress_step_running')
        : (item.durationMs != null ? formatWorkDur(item.durationMs) : '');
      node.append(dotWrap, label, dur);
      list.append(node);
    }
    const more = el('button', 'work-trail-more', () => shellText('progress_view_all_operations'));
    more.type = 'button';
    more.onclick = () => document.getElementById('turn-review-open')?.click();
    trailWrap.append(list, more);
  }

  function render() {
    const sid = currentSession();
    const snap = tracker.snapshot(sid);
    container.dataset.session = sid || '';
    container.hidden = !snap.visible;
    orb.setVisible(panelVisible && snap.visible && !collapsed);
    syncClock(snap.status === 'running' && snap.visible);
    if (!snap.visible) return;

    toggle.setAttribute('aria-expanded', String(!collapsed));
    body.hidden = collapsed;

    if (snap.total > 0) {
      badge.hidden = false;
      badge.textContent = `${snap.done}/${snap.total}`;
      badge.dataset.tone = snap.status === 'error' ? 'error' : (snap.status === 'running' ? 'active' : 'neutral');
    } else if (snap.toolCount > 0) {
      badge.hidden = false;
      badge.textContent = String(snap.toolCount);
      badge.dataset.tone = snap.status === 'running' ? 'active' : 'neutral';
    } else {
      badge.hidden = true;
    }

    openPlan.hidden = !(snap.total > 0 || snap.planMode || snap.approvedPlan);
    retainedHint.hidden = !snap.retainedPlan;

    const headline = workPhaseHeadline(snap);
    phaseTitle.textContent = headline;
    phaseTitle.title = headline;
    phaseTitle.dataset.phase = snap.phase;
    phaseTitle.dataset.status = snap.status;

    const showPlanSub = snap.total > 0 && (snap.planMode || snap.approvedPlan);
    phaseSub.hidden = !showPlanSub;
    if (showPlanSub) {
      phaseSub.textContent = shellText(snap.approvedPlan ? 'approved_plan' : 'planning');
    }

    pctLabel.hidden = snap.percent === null;
    if (snap.percent !== null) pctLabel.textContent = `${snap.percent}%`;

    const orbAria = snap.percent == null
      ? `${shellText('task_progress')} ${headline}`
      : `${shellText('task_progress')} ${headline} ${snap.percent}%`;
    orb.update({ mode: snap.orbMode, percent: snap.percent, ariaLabel: orbAria });

    barSlot.replaceChildren();
    if (snap.percent !== null) {
      const barState = snap.status === 'error' ? 'error'
        : snap.status === 'stopped' ? 'stopped'
          : (snap.phase === 'waiting' || snap.phase === 'retrying') ? 'warning'
            : 'normal';
      barSlot.append(renderWorkDotBar(snap.percent, barState));
    }

    listSlot.replaceChildren();
    listSlot.hidden = snap.todos.length === 0;
    for (const todo of snap.todos) {
      const itemStatus = todo.status === 'completed' ? 'complete' : todo.status === 'in_progress' ? 'running' : 'pending';
      const paused = itemStatus === 'running' && snap.status !== 'running';
      const row = el('div', 'work-task');
      row.dataset.status = itemStatus;
      if (paused) row.dataset.paused = 'true';
      const iconKind = itemStatus === 'complete' ? 'complete' : itemStatus === 'running' ? (paused ? 'paused' : 'running') : 'pending';
      const text = el('span', 'work-task-label', todo.content);
      text.title = todo.content;
      row.append(workProgressMiniIcon(iconKind), text);
      listSlot.append(row);
    }

    const showFoot = snap.toolCount > 0 || snap.elapsedMs > 0 || snap.status === 'running';
    foot.hidden = !showFoot;
    if (showFoot) {
      toolsBtn.hidden = snap.toolCount === 0;
      toolsBtn.setAttribute('aria-expanded', String(trailOpen));
      toolsBtnText.textContent = shellText('progress_tool_calls_count', { count: snap.toolCount });
      const showElapsed = snap.elapsedMs > 0 || snap.status === 'running';
      elapsedLabel.hidden = !showElapsed;
      if (showElapsed) {
        elapsedLabel.textContent = shellText('progress_elapsed_time', { time: formatWorkClock(snap.elapsedMs) });
      }
    }
    renderTrail(snap);
  }

  toggle.onclick = () => {
    collapsed = !collapsed;
    render();
  };
  toolsBtn.onclick = () => {
    trailOpen = !trailOpen;
    render();
  };
  CLATI18n.onChange(render);

  return {
    onSessionChange(nextSessionId) {
      const nextKey = nextSessionId || '';
      tracker.commitReplay(nextSessionId);
      if (nextSessionId) tracker.materialize(nextSessionId);
      if (nextKey !== lastSessionKey) {
        lastSessionKey = nextKey;
        trailOpen = false;
      }
      render();
    },
    resetReplay() {
      tracker.resetReplay();
      trailOpen = false;
      render();
    },
    onReplayEvent(event) {
      tracker.onReplayEvent(event);
    },
    finishReplay() {
      render();
    },
    onRunStarted() {
      tracker.onRunStarted(currentSession());
      render();
    },
    onModelRequested() {
      tracker.onModelRequested(currentSession());
      render();
    },
    onModelStream(inner) {
      const sid = currentSession();
      const prev = tracker.snapshot(sid);
      tracker.onModelStream(sid, inner);
      const next = tracker.snapshot(sid);
      if (next.phase !== prev.phase || next.status !== prev.status) render();
    },
    onToolRequested(event) {
      tracker.onToolRequested(currentSession(), {
        id: event?.call?.id || null,
        tool: event?.call?.name || '',
      });
      render();
    },
    onToolStarted(event) {
      tracker.onToolStarted(currentSession(), { tool: event?.tool || '' });
      render();
    },
    onToolFinished(event) {
      const result = event?.result || {};
      tracker.onToolFinished(currentSession(), {
        id: result.call_id || null,
        tool: result.tool_name || '',
        isError: Boolean(result.is_error),
      });
      render();
    },
    onPermissionDenied(callId, tool) {
      tracker.onPermissionDenied(currentSession(), { id: callId || null, tool: tool || '' });
      render();
    },
    onWaitingChange(key, waiting, kind) {
      tracker.onWaitingChange(currentSession(), { key, waiting, kind });
      render();
    },
    onRunFinished(event) {
      tracker.onRunFinished(currentSession(), { type: event?.type || 'run_completed' });
      render();
    },
    syncActiveRun(activeRun) {
      tracker.syncActiveRun(currentSession(), activeRun);
      render();
    },
    syncWorkflow(workflow) {
      tracker.syncWorkflow(currentSession(), workflow, { runActive: Boolean(state.runActive) });
      render();
    },
    setVisible(flag) {
      panelVisible = Boolean(flag);
      const snap = tracker.snapshot(currentSession());
      orb.setVisible(panelVisible && snap.visible && !collapsed);
      syncClock(snap.status === 'running' && snap.visible);
    },
    redrawTheme() {
      orb.redrawTheme();
    },
    snapshot: () => tracker.snapshot(currentSession()),
    destroy() {
      if (clockTimer) clearInterval(clockTimer);
      orb.destroy();
    },
  };
}
