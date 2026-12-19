/* Project/session navigation only. Core remains the owner of selection and runs. */
(() => {
  'use strict';
  const text = (key, args) => CLATI18n.msg('workbench.' + key, args);
  const INITIAL_SESSION_COUNT = 5;
  const SESSION_BATCH_SIZE = 6;
  // WKWebView never synthesizes dblclick on project rows; pair clicks manually.
  const DOUBLE_CLICK_MS = 500;
  let lastProjectClick = { key: null, at: 0 };
  function node(tag, className = '', label) {
    const element = document.createElement(tag); element.className = className;
    if (label) CLATI18n.bind(element, 'textContent', label);
    return element;
  }
  function button(className, label, action) {
    const element = node('button', className); element.type = 'button';
    labelButton(element, label);
    element.addEventListener('click', action); return element;
  }
  function labelButton(element, label) {
    CLATI18n.attribute(element, 'aria-label', label);
    CLATI18n.attribute(element, 'title', label);
  }
  function glyph(path) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24'); svg.setAttribute('aria-hidden', 'true');
    const shape = document.createElementNS(svg.namespaceURI, 'path'); shape.setAttribute('d', path);
    svg.append(shape); return svg;
  }
  class ProjectTree {
    constructor(host) {
      this.host = host; this.branches = new Map(); this.contexts = new WeakMap();
      this.rows = []; this.views = new Map();
    }
    key(row) { return row.root; }
    state(row) {
      let value = this.branches.get(this.key(row));
      if (!value || value.route !== row.route_id) {
        value = { route: row.route_id, expanded: Boolean(row.route_id), extraSessions: 0, items: null };
        this.branches.set(this.key(row), value);
      }
      return value;
    }
    seat(context) {
      if (this.contexts.has(context)) return this.contexts.get(context);
      const tree = node('nav', 'project-directory'); tree.id = 'project-directory';
      CLATI18n.attribute(tree, 'aria-label', () => text('projects'));
      const error = node('p', 'project-directory-error'); error.id = 'project-directory-error'; error.setAttribute('role', 'status');
      const panel = context.root.querySelector('#session-panel');
      panel.append(tree, error);
      this.host.organization.bindReorder(tree, {
        handle: '.project-directory-row',
        item: '.project-group',
        anchor: '.project-group-head',
        pinned: (el) => el.classList.contains('pinned'),
        commit: (id, before) => this.host.organization.reorder(id, before),
        onError: (error) => this.failure(error),
      });
      const value = { tree, error, groups: new Map(), list: panel.querySelector('#session-list'), empty: panel.querySelector('#session-empty') };
      this.contexts.set(context, value); return value;
    }
    projectMenu(row) {
      return () => {
        const active = this.host.active;
        if (!row.route_id || row.route_id !== active?.route) return [];
        const items = [];
        if (!active.view.navigation().locked) {
          items.push([() => CLATI18n.msg('acp.new_session'), 'external-link', () => {
            if (active === this.host.active && !active.view.navigation().locked)
              return this.host.openConversation(row, null, 'acp');
          }]);
        }
        if (typeof active.view.openWorktrees === 'function')
          items.push([() => CLATI18n.msg('worktree.title'), 'branch', () => active.view.openWorktrees()]);
        return items;
      };
    }
    failure(error) {
      const target = this.seat(this.host.active).error;
      CLATI18n.bind(target, 'textContent', () => error.message);
    }
    async open(row, session, fresh = false) {
      this.seat(this.host.active).error.replaceChildren();
      const request = this.host.openConversation(row, session, fresh);
      const pending = { route: row.route_id, session, token: this.host.navigationToken() };
      this.pending = pending;
      this.host.render();
      try { await request; } catch (error) { this.failure(error); }
      finally {
        if (this.pending === pending) { this.pending = null; this.host.render(); }
      }
    }
    createGroup(row, context) {
      const group = node('section', 'project-group'); group.dataset.projectKey = this.key(row);
      group.dataset.projectOwner = row.route_id || '';
      const header = node('div', 'project-group-head');
      const toggleBranch = () => {
        const branch = this.state(row);
        branch.expanded = !branch.expanded;
        if (!branch.expanded) branch.extraSessions = 0;
        return branch;
      };
      const toggle = this.host.organization.folderToggle(() => {
        const branch = toggleBranch();
        this.host.render();
        if (branch.expanded && row.route_id && (branch.error || !this.views.get(row.route_id))) void this.load(row, true);
      });
      const title = button('project-directory-row', () => row.title || row.root, () => {
        const tree = title.closest('#project-directory');
        if (tree && Date.now() < Number(tree.dataset.reorderSuppressUntil || 0)) return;
        const branch = toggleBranch();
        if (row.route_id === context.route) this.host.render();
        if (!row.route_id) {
          branch.opening = true;
          this.host.render();
        }
        void this.host.open(row).catch(error => this.failure(error)).finally(() => {
          if (branch.opening) { branch.opening = false; this.host.render(); }
        });
      });
      title.dataset.projectRoute = row.route_id || '';
      title.dataset.action = 'open-project';
      // Double-click mirrors the work-area Project files entry. WKWebView does not
      // synthesize dblclick for this row, so consecutive clicks are paired manually
      // with the shared, render-stable project key. Pairing clicks the same hidden
      // trigger the work-area entry clicks; its disabled state carries the builtin
      // gate. No page globals: this file's scope cannot resolve all of them.
      title.addEventListener('click', () => {
        const tree = title.closest('#project-directory');
        if (tree && Date.now() < Number(tree.dataset.reorderSuppressUntil || 0)) return;
        const key = this.key(row), now = Date.now();
        if (lastProjectClick.key === key && now - lastProjectClick.at <= DOUBLE_CLICK_MS) {
          lastProjectClick = { key: null, at: 0 };
          document.getElementById('files-open')?.click();
          return;
        }
        lastProjectClick = { key, at: now };
      });
      title.append(node('span', 'project-directory-name', () => row.title || row.root));
      CLATI18n.attribute(title, 'title', () => row.root);
      const badge = node('small', '', () => text('project_pending'));
      const fresh = button('project-new-session', () => text('new_in_project', { name: row.title }), () => {
        this.state(row).expanded = true; this.host.render(); void this.open(row, null, true);
      });
      fresh.dataset.action = 'new-project-session'; fresh.append(glyph('M12 5v14M5 12h14'));
      const body = node('div', 'project-group-body');
      const list = node('ul', 'session-list');
      const status = node('p', 'project-branch-status'); status.setAttribute('role', 'status');
      const showMore = () => text('show_more');
      const more = button('project-sessions-more', showMore, () => {
        this.state(row).extraSessions += SESSION_BATCH_SIZE;
        this.host.render();
      });
      more.dataset.action = 'more-project-sessions'; CLATI18n.bind(more, 'textContent', showMore);
      const retry = button('project-sessions-retry', () => text('retry_project'), () => { void this.load(row, true); });
      CLATI18n.bind(retry, 'textContent', () => text('retry_project'));
      const extra = this.projectMenu(row);
      const organization = this.host.organization.menuButton(row, extra);
      this.host.organization.bind(header, row, organization, extra);
      header.append(toggle, title, organization, fresh); body.append(list, status, more, retry); group.append(header, body);
      return { group, body, toggle, title, badge, list, status, more, retry, fresh,
        identity: JSON.stringify([row.route_id, row.root]) };
    }
    renderSession(row, session) {
      const item = node('li'); item.dataset.sessionId = session.id;
      item.dataset.pinned = String(Boolean(session.pinned));
      const label = () => (session.title || CLATI18n.t('web.untitled_session'))
        + (session.archived ? CLATI18n.t('web.archived_suffix') : '');
      const link = button('session-item', label, () => { void this.open(row, session.id); });
      link.dataset.action = 'open-project-session';
      const copy = node('span', 'session-copy'); copy.append(node('strong', '', label));
      link.append(copy); item.append(link); return item;
    }
    renderHeader(group, row, context, snapshot) {
      const value = this.state(row), active = row.route_id === context.route;
      const summary = this.views.get(row.route_id)?.view?.summary();
      const navigation = this.views.get(row.route_id)?.view?.navigation();
      group.fresh.disabled = Boolean(navigation?.locked);
      group.group.dataset.active = String(active);
      group.toggle.setAttribute('aria-expanded', String(value.expanded));
      labelButton(group.toggle, () => text(value.expanded ? 'collapse_project' : 'expand_project', { name: row.title || row.root }));
      group.title.setAttribute('aria-expanded', String(value.expanded));
      group.title.setAttribute('aria-current', String(active));
      group.title.setAttribute('aria-busy', String(Boolean(value.opening)));
      group.body.hidden = !value.expanded;
      group.group.dataset.projectId = row.project_id || '';
      group.group.classList.toggle('pinned', !!row.pinned);
      CLATI18n.bind(group.title.querySelector('.project-directory-name'),'textContent',()=>row.title||row.root);
      if (summary?.pending) group.title.append(group.badge); else group.badge.remove();
      // A newly activated workbench can be ready before its first session.list.
      // Keep the project preview mounted until the live list can replace it.
      if (active && group.list !== snapshot.list && navigation?.sessionsLoaded) {
        group.list.remove(); group.list = snapshot.list; group.body.prepend(snapshot.list, snapshot.empty);
      }
    }
    previewItems(row, source, navigation, remaining) {
      const query = navigation.query.trim().toLocaleLowerCase();
      const visible = new Set((row.background_activities || []).filter(a => a.count > 0).map(a => a.session_id));
      const view = this.views.get(row.route_id)?.view;
      const running = view ? view.summary().runningSession : row.run_active && row.active_session_id;
      if (running) visible.add(running);
      const items = [];
      let more = false;
      for (const item of source || []) {
        if (Boolean(item.archived) !== Boolean(navigation.archived)) continue;
        if (query && !(item.title || '').toLocaleLowerCase().includes(query) &&
            !item.id.toLocaleLowerCase().includes(query)) continue;
        if (!query && items.length >= INITIAL_SESSION_COUNT && !visible.has(item.id)) {
          if (!remaining) { more = true; continue; }
          remaining--;
        }
        items.push(item);
      }
      return { items, more };
    }
    renderChildren(group, row, context, navigation) {
      const value = this.state(row), active = row.route_id === context.route;
      const summary = this.views.get(row.route_id)?.view?.navigation();
      const source = summary?.sessionsLoaded ? summary.items : value.items;
      let restoreFocus;
      group.status.hidden = true; group.retry.hidden = true;
      if (active && summary?.sessionsLoaded && !group.list.children.length && navigation.ready && !navigation.query) {
        group.status.hidden = false;
        CLATI18n.bind(group.status, 'textContent', () => text('no_project_sessions'));
      }
      if (!active || !summary?.sessionsLoaded) {
        const { items, more } = this.previewItems(row, source, navigation, value.extraSessions);
        group.more.hidden = !more;
        const revision = JSON.stringify(items);
        if (group.list.dataset.revision !== revision) {
          const focused = group.list.contains(document.activeElement) ? document.activeElement : null;
          const focusedId = focused?.closest('li')?.dataset.sessionId;
          const focusSelector = focused?.classList.contains('session-pin') ? '.session-pin' : '.session-item';
          group.list.dataset.revision = revision;
          group.list.replaceChildren(...items.map(item => this.renderSession(row, item)));
          if (focusedId) restoreFocus = () => [...group.list.children].find(item => item.dataset.sessionId === focusedId)
            ?.querySelector(focusSelector)?.focus({ preventScroll: true });
        }
        if (!row.route_id || value.error || !source) {
          group.status.hidden = false;
          CLATI18n.bind(group.status, 'textContent', () => value.error?.message || CLATI18n.msg(row.route_id || value.opening ? 'web.loading' : 'workbench.project_unopened'));
          group.retry.hidden = !value.error;
        } else if (!items.length) {
          group.status.hidden = false;
          CLATI18n.bind(group.status, 'textContent', () => text(navigation.query ? 'no_matching_project_sessions' : 'no_project_sessions'));
        }
        // A validated directory entry can be read independently of transcript replay.
        if (value.expanded && row.route_id && !source && !value.error && this.rows.includes(row))
          void this.load(row);
      }
      this.renderSessionIndicators(group, row);
      if (active && summary?.sessionsLoaded) this.renderSessionLimit(group, value.extraSessions, navigation.query);
      restoreFocus?.();
    }
    renderSessionLimit(group, remaining, query) {
      let hasHiddenSessions = false;
      [...group.list.children].forEach((item, index) => {
        const alwaysVisible = query || index < INITIAL_SESSION_COUNT
          || item.classList.contains('active') || item.dataset.running === 'true'
          || item.dataset.backgroundActive === 'true';
        const hidden = !alwaysVisible && remaining === 0;
        if (!alwaysVisible && !hidden) remaining--;
        if (item.hidden !== hidden) item.hidden = hidden;
        if (hidden) hasHiddenSessions = true;
      });
      group.more.hidden = !hasHiddenSessions;
    }
    createSessionPin(row, item) {
      const pinned = () => item.dataset.pinned === 'true';
      const pin = button('session-pin', () => CLATI18n.msg(pinned() ? 'web.unpin_session' : 'web.pin_session'), async () => {
        if ('pending' in pin.dataset) return;
        pin.dataset.pending = '';
        try { await this.host.setSessionPinned(row, item.dataset.sessionId, !pinned()); }
        catch (error) { this.failure(error); }
        finally { delete pin.dataset.pending; }
      });
      pin.append(this.host.icon('pin'));
      pin.setAttribute('aria-pressed', String(pinned()));
      item.append(pin);
      return pin;
    }
    renderSessionIndicators(group, row) {
      const view = this.views.get(row.route_id)?.view;
      const summary = view?.summary();
      const session = summary ? summary.runningSession : (row.run_active ? row.active_session_id : null);
      const busy = (summary?.running ?? (row.run_active || row.compacting))
        || view?.navigation().locked || this.state(row).loading;
      const pending = this.pending;
      const waiting = pending?.route === row.route_id && pending?.session && pending.token === this.host.navigationToken();
      for (const item of group.list.children) {
        if (waiting && pending.session === item.dataset.sessionId) item.setAttribute('aria-busy', 'true');
        else item.removeAttribute('aria-busy');
        const running = Boolean(session && item.dataset.sessionId === session);
        item.dataset.running = String(running);
        const pin = item.querySelector('.session-pin') || this.createSessionPin(row, item);
        pin.disabled = Boolean(busy || running);
        let indicator=item.querySelector('.session-running');
        if(running&&!indicator){
          indicator=node('span','session-running');indicator.setAttribute('role','img');
          CLATI18n.attribute(indicator,'aria-label',()=>CLATI18n.msg('web.running_short'));
          CLATI18n.attribute(indicator,'title',()=>CLATI18n.msg('web.running_short'));item.append(indicator);
        }
        if(indicator)indicator.hidden=!running;

        // An ordinary active Agent Run never creates this separate badge.
        // Only a Host-owned background process in this exact session can do so.
        const activity = (row.background_activities || []).find(value =>
          value.session_id === item.dataset.sessionId && value.count > 0);
        item.dataset.backgroundActive = String(Boolean(activity));
        const more = item.querySelector('.session-more');
        let background = item.querySelector('.session-background-activity');
        if (activity) {
          if (more) {
            more.hidden = true;
            more.style.display = 'none';
          }
          if (!background || background.dataset.kind !== activity.kind) {
            background?.remove();
            background = node('span', 'session-background-activity');
            background.dataset.kind = activity.kind;
            background.setAttribute('role', 'img');
            // Precise miniature line art: unframed > and a lighter blinking _.
            // Avoid font glyphs, whose weight and baseline differ across platforms.
            if (activity.kind === 'terminal') {
              const symbol = glyph('M5.2 5.7 8.9 10 5.2 14.3');
              symbol.classList.add('session-background-symbol');
              symbol.setAttribute('viewBox', '0 0 20 20');
              const cursor = document.createElementNS(symbol.namespaceURI, 'path');
              // Lower the faint cursor past the > baseline for optical alignment.
              cursor.setAttribute('d', 'M10.5 15.4h4.8');
              cursor.setAttribute('class', 'session-background-cursor');
              symbol.append(cursor);
              background.append(symbol);
            } else {
              background.append(node('span', 'session-background-other', '···'));
            }
            item.append(background);
          }
          background.hidden = false;
          background.style.removeProperty('display');
          background.dataset.count = String(activity.count);
          const description = () => [
            CLATI18n.msg(activity.kind === 'terminal' ? 'web.tool_action.run_command' : 'web.running_short'),
            CLATI18n.msg('job.running'),
            activity.count > 1 ? '×' + activity.count : '',
          ].filter(Boolean).join(' · ');
          for (const attr of ['title', 'aria-label']) CLATI18n.attribute(background, attr, description);
        } else {
          background?.remove();
          if (more) {
            more.hidden = false;
            more.style.removeProperty('display');
          }
        }
      }
    }
    async load(row, retry = false) {
      const value = this.state(row);
      if (value.loading || (!retry && value.items)) return;
      value.loading = true; value.error = null;
      if (retry) this.host.render();
      try {
        const result = await this.host.readSessions(row);
        if (this.branches.get(this.key(row)) === value) value.items = result.sessions || [];
      } catch (error) { if (this.branches.get(this.key(row)) === value) value.error = error; }
      finally { value.loading = false; this.host.render(); }
    }
    render(context, directory, projectViews) {
      this.rows = directory; this.views = projectViews;
      if (!context.view) return;
      const snapshot = this.seat(context), navigation = context.view.navigation();
      const current = this.views.get(context.route)?.view?.summary();
      const entries = this.rows.some(row => row.route_id === context.route) ? this.rows : [...this.rows, {
        route_id: context.route, root: current.root, title: context.root.querySelector('#project-name').textContent,
      }];
      for (const [index, row] of entries.entries()) {
        let group = snapshot.groups.get(this.key(row));
        if (!group || group.identity !== JSON.stringify([row.route_id, row.root])) {
          group?.group.remove(); group = this.createGroup(row, context); snapshot.groups.set(this.key(row), group);
        }
        if (snapshot.tree.children[index] !== group.group) snapshot.tree.insertBefore(group.group, snapshot.tree.children[index] || null);
        this.renderHeader(group, row, context, snapshot); this.renderChildren(group, row, context, navigation);
      }
      const present = new Set(entries.map(row => this.key(row)));
      for (const [id, group] of snapshot.groups) if (!present.has(id)) { group.group.remove(); snapshot.groups.delete(id); }
    }
  }
  globalThis.CLATProjectTree = Object.freeze({ create: host => new ProjectTree(host) });
})();
