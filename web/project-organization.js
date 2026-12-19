/* Shared manual project intents and presentation; Host owns metadata and ordering. */
(() => {
  const text=(key,args={})=>CLATI18n.msg('project_org.'+key,args);
  function node(tag,cls='',label){const item=document.createElement(tag);item.className=cls;if(label)CLATI18n.bind(item,'textContent',label);return item;}
  function button(cls,label,run){const item=node('button',cls,label);item.type='button';item.onclick=run;return item;}
  function create({request,refresh,icon}){
    const records=new Map(),busy=new Set();let ordered=[],activeAnchor=null,closeMenu=()=>{},closeDialog=()=>{};
    const current=row=>records.get(row.root)||row;
    function accept(rows){
      const present=new Set(rows.map(row=>row.root));for(const root of records.keys())if(!present.has(root))records.delete(root);
      ordered=rows.map(row=>{const value=records.get(row.root);if(value){
        // Each directory reply is a complete snapshot; a row without the
        // activity list means no live Host-owned activity, so the cached list
        // must clear instead of lingering after a job settles.
        value.background_activities=row.background_activities||[];Object.assign(value,row);return value;}records.set(row.root,row);return row;});return ordered;
    }
    async function update(row,edit){
      row=current(row);const key=row.root;if(busy.has(key))return false;busy.add(key);
      try{const target=row.project_id?{projectId:row.project_id}:{routeId:row.route_id};await request('workspace.update',{...target,edit});await refresh(true);return true;}
      finally{busy.delete(key);}
    }
    function rename(row){
      closeMenu();closeDialog();row=current(row);
      const dialog=node('dialog','workbench-dialog project-rename-dialog'),form=node('form'),head=node('header','workbench-dialog-header'),label=node('label'),input=node('input'),error=node('p','error'),actions=node('div','workbench-dialog-actions');
      CLATI18n.attribute(dialog,'aria-label',()=>text('rename'));head.append(node('h2','',()=>text('rename')));input.type='text';input.value=row.title||'';input.autocomplete='off';label.append(node('span','',()=>text('name')),input);error.setAttribute('role','alert');
      const save=button('primary',()=>text('save'),()=>{}),cancel=button('secondary',()=>text('cancel'),()=>dialog.close());save.type='submit';actions.append(cancel,save);
      form.append(head,label,node('p','settings-note',()=>text('name_hint')),error,actions);dialog.append(form);document.body.append(dialog);
      const close=()=>{dialog.close();dialog.remove();if(closeDialog===close)closeDialog=()=>{};};closeDialog=close;dialog.onclose=()=>{dialog.remove();if(closeDialog===close)closeDialog=()=>{};};
      dialog.onkeydown=event=>{event.stopPropagation();if(event.key==='Escape'&&!event.isComposing){event.preventDefault();close();}};
      form.onsubmit=async event=>{event.preventDefault();if(save.disabled)return;save.disabled=true;CLATI18n.bind(error,'textContent',()=>'');try{if(await update(row,{title:input.value}))close();}catch(failure){if(dialog.isConnected)CLATI18n.bind(error,'textContent',()=>failure.message);}finally{save.disabled=false;}};
      dialog.showModal();input.focus();input.select();
    }
    function menu(row,anchor,event,extra=[]){
      if(!event&&activeAnchor===anchor){closeMenu();return;}
      closeMenu();activeAnchor=anchor;row=current(row);const wasPinned=!!row.pinned,popup=node('div','session-context-menu');popup.setAttribute('role','menu');
      const items=[['rename','edit',()=>rename(row)], [wasPinned?'unpin':'pin',wasPinned?'unpin':'pin',()=>update(row,{pinned:!wasPinned})],['reset','restore',()=>update(row,{reset_title:true})],['remove','trash',async()=>{if(!await CLATDialog.confirm(text('remove_confirm',{name:row.title||row.root})))return false;return update(row,{removed:true});}],...(typeof extra==='function'?extra():extra)];
      const error=node('p','error');error.setAttribute('role','alert');
      function close(){popup.remove();document.removeEventListener('pointerdown',outside,true);document.removeEventListener('keydown',key,true);if(closeMenu===close){closeMenu=()=>{};activeAnchor=null;}}
      function outside(e){if(!popup.contains(e.target)&&!anchor.contains(e.target))close();}
      function key(e){if(e.key==='Escape'){e.preventDefault();e.stopPropagation();close();if(anchor.isConnected)anchor.focus();}else if(['ArrowDown','ArrowUp'].includes(e.key)){e.preventDefault();const rows=[...popup.querySelectorAll('button:not(:disabled)')],i=rows.indexOf(document.activeElement);rows[(i+(e.key==='ArrowDown'?1:rows.length-1))%rows.length]?.focus();}}
      for(const [name,glyph,run]of items){const action=button('',null,async()=>{action.disabled=true;try{const done=await run();if(done!==false)close();}catch(failure){if(popup.isConnected)CLATI18n.bind(error,'textContent',()=>failure.message);}finally{action.disabled=false;}});action.setAttribute('role','menuitem');action.append(icon(glyph),node('span','',typeof name==='function'?name:()=>text(name)));popup.append(action);}
      popup.append(error);document.body.append(popup);const rect=anchor.getBoundingClientRect();
      popup.style.left=Math.max(12,Math.min(event?.clientX??rect.right-popup.offsetWidth,innerWidth-popup.offsetWidth-12))+'px';popup.style.top=Math.max(12,Math.min(event?.clientY??rect.bottom+6,innerHeight-popup.offsetHeight-12))+'px';
      closeMenu=close;document.addEventListener('pointerdown',outside,true);document.addEventListener('keydown',key,true);popup.querySelector('button')?.focus();
    }
    function folderPin(row, report) {
      const folder = button('project-group-toggle', null, async () => {
        folder.disabled = true;
        try { await update(row, { pinned: !current(row).pinned }); }
        catch (error) { report(error); }
        finally { folder.disabled = false; }
      });
      folder.dataset.action = 'pin-project';
      folder.append(icon('project-folder'), icon('project-folder-open'));
      return folder;
    }
    function syncFolder(folder, row, expanded) {
      folder.dataset.expanded = String(expanded);
      folder.setAttribute('aria-pressed', String(Boolean(row.pinned)));
      const label = () => text(row.pinned ? 'unpin' : 'pin');
      for (const attr of ['aria-label', 'title']) CLATI18n.attribute(folder, attr, label);
    }
    function menuButton(row,extra=[]){const item=button('icon-button project-more',null,()=>menu(row,item,null,extra));item.append(icon('more'));for(const attr of ['aria-label','title'])CLATI18n.attribute(item,attr,()=>text('more'));item.setAttribute('aria-haspopup','menu');return item;}
    function bind(target,row,anchor,extra=[]){target.classList.add('project-organizable');target.oncontextmenu=event=>{event.preventDefault();menu(row,anchor,event,extra);};}
    function close(){closeMenu();closeDialog();}
    async function reorder(projectId, beforeProjectId){
      if(!projectId||projectId===beforeProjectId)return false;
      await request('workspace.reorder',{projectId,beforeProjectId:beforeProjectId||null});
      await refresh(true);return true;
    }
    window.addEventListener('clat:project-activated',close);
    window.addEventListener('popstate',close);
    return {accept,get:root=>records.get(root),rows:()=>ordered,menuButton,bind,folderPin,syncFolder,reorder,bindReorder,close};
  }
  function reorderPeers(container, item, options) {
    const pinned = options.pinned(item);
    return [...container.querySelectorAll(options.item)].filter((el) => options.pinned(el) === pinned && el.dataset.projectId);
  }
  function reorderBox(item) {
    return item.getBoundingClientRect();
  }
  function reorderSlot(peers, item, clientY) {
    const index = peers.indexOf(item);
    const next = peers[index + 1] || null;
    const self = reorderBox(item);
    if (clientY >= self.top && clientY <= self.bottom) return { before: next, moved: false };
    let before = null;
    for (const peer of peers) {
      if (peer === item) continue;
      const rect = reorderBox(peer);
      if (clientY < rect.top + rect.height / 2) { before = peer; break; }
    }
    return { before, moved: before !== next };
  }
  function placeReorderLine(line, peers, item, before) {
    const rest = peers.filter((peer) => peer !== item);
    let above = null;
    let below = null;
    if (before) {
      const index = rest.indexOf(before);
      below = before;
      above = index > 0 ? rest[index - 1] : null;
    } else above = rest.at(-1) || null;
    const aboveRect = above ? reorderBox(above) : null;
    const belowRect = below ? reorderBox(below) : null;
    let top = 0;
    let left = 0;
    let width = 0;
    if (aboveRect && belowRect) {
      top = (aboveRect.bottom + belowRect.top) / 2;
      left = Math.min(aboveRect.left, belowRect.left);
      width = Math.max(aboveRect.width, belowRect.width);
    } else if (belowRect) {
      top = belowRect.top;
      left = belowRect.left;
      width = belowRect.width;
    } else if (aboveRect) {
      top = aboveRect.bottom;
      left = aboveRect.left;
      width = aboveRect.width;
    } else return;
    line.hidden = false;
    line.style.top = top + 'px';
    line.style.left = left + 'px';
    line.style.width = width + 'px';
  }
  function createReorderGhost(item, options, event) {
    const source = (options.anchor && item.querySelector(options.anchor)) || item;
    const rect = source.getBoundingClientRect();
    const ghost = source.cloneNode(true);
    ghost.classList.add('project-reorder-ghost');
    ghost.style.left = rect.left + 'px';
    ghost.style.top = rect.top + 'px';
    ghost.style.width = rect.width + 'px';
    ghost.style.height = rect.height + 'px';
    document.body.append(ghost);
    return { node: ghost, x: event.clientX, y: event.clientY };
  }
  function bindReorder(container, options) {
    const line = node('div', 'project-reorder-line');
    line.hidden = true;
    document.body.append(line);
    let drag = null;
    container.addEventListener('click', (event) => {
      if (Date.now() >= Number(container.dataset.reorderSuppressUntil || 0)) return;
      event.preventDefault();
      event.stopImmediatePropagation();
    }, true);
    function endDrag(event, commit) {
      if (!drag || (event && event.pointerId !== drag.pointer)) return;
      const current = drag;
      drag = null;
      line.hidden = true;
      current.ghost?.node.remove();
      current.item.classList.remove('is-dragging');
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', finish);
      window.removeEventListener('pointercancel', cancel);
      if (!current.active) return;
      container.dataset.reorderSuppressUntil = String(Date.now() + 500);
      if (!commit) return;
      const peers = reorderPeers(container, current.item, options);
      const next = peers[peers.indexOf(current.item) + 1] || null;
      if (current.before === next) return;
      options.commit(current.id, current.before?.dataset.projectId || null).catch(options.onError);
    }
    function finish(event) { endDrag(event, true); }
    function cancel(event) { endDrag(event, false); }
    function move(event) {
      if (!drag || event.pointerId !== drag.pointer) return;
      if (!drag.active) {
        if (Math.hypot(event.clientX - drag.x, event.clientY - drag.y) < 6) return;
        drag.active = true;
        drag.item.classList.add('is-dragging');
        drag.ghost = createReorderGhost(drag.item, options, event);
        container.dataset.reorderSuppressUntil = String(Date.now() + 1000);
      }
      event.preventDefault();
      drag.ghost.node.style.transform = `translate(${event.clientX - drag.ghost.x}px, ${event.clientY - drag.ghost.y}px)`;
      const peers = reorderPeers(container, drag.item, options);
      const slot = reorderSlot(peers, drag.item, event.clientY);
      drag.before = slot.before;
      if (!slot.moved) { line.hidden = true; return; }
      placeReorderLine(line, peers, drag.item, drag.before);
      container.dataset.reorderSuppressUntil = String(Date.now() + 1000);
    }
    container.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || drag) return;
      const handle = event.target.closest(options.handle);
      if (!handle || !container.contains(handle)) return;
      if (options.ignore && event.target.closest(options.ignore)) return;
      const item = handle.closest(options.item);
      if (!item?.dataset.projectId) return;
      drag = { pointer: event.pointerId, x: event.clientX, y: event.clientY, item, id: item.dataset.projectId, active: false, before: null, ghost: null };
      window.addEventListener('pointermove', move, { passive: false });
      window.addEventListener('pointerup', finish);
      window.addEventListener('pointercancel', cancel);
    });
  }
  globalThis.CLATProjectOrganization=Object.freeze({create});
})();
