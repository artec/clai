/* The library stores provenance, never copies of file or message bodies. */
const pendingFileReferences = new Map();
const pendingSessionShares = new Map();

function sessionSharesFor(owner = composerScope) {
  const canonical = composerOwnerAliases.get(owner) || owner;
  return pendingSessionShares.get(canonical) || [];
}

function restoreSessionShares(item, owner) {
  const selections = item.draft.sessionShares || [];
  if (!selections.length) return;
  const canonical = composerOwnerAliases.get(owner) || owner;
  if (!pendingSessionShares.has(canonical)) pendingSessionShares.set(canonical, []);
  const target = pendingSessionShares.get(canonical);
  selections.forEach((selection, index) => {
    const summary = item.draft.sessionShareSummaries?.[index];
    target.push({ ...selection, title: selection.reference.session, turns: '—', characters: '—', ...summary, needsRefresh: true });
  });
  refreshRecalledSessionShares(owner);
  if (composerOwns(owner)) { renderSessionShareDraft(); syncInputSubmitButtons(); }
}

function refreshRecalledSessionShares(owner, selection = state.selectionGeneration) {
  if (!composerOwns(owner)) return;
  const target = sessionSharesFor(owner);
  for (const share of target) {
    if (!share.needsRefresh) continue;
    const generation = selection;
    const request = share.refreshRequest = (share.refreshRequest || 0) + 1;
    rpc('history.share.preview', { reference: share.reference, recent_turns: share.recent_turns, expected_selection_generation: generation }).then(preview => {
      if (composerOwns(owner) && state.selectionGeneration === generation && target.includes(share) && share.refreshRequest === request) {
        Object.assign(share, preview, { needsRefresh: false });
        renderSessionShareDraft();
        syncInputSubmitButtons();
      }
    }).catch(error => {
      if (composerOwns(owner) && state.selectionGeneration === generation && target.includes(share) && share.refreshRequest === request) updateRunState(error.message);
    });
  }
}

function renderSessionShareDraft() {
  const shares = sessionSharesFor();
  let rail = document.getElementById('session-share-rail');
  if (!rail) {
    if (!shares.length) return;
    rail = el('div', 'attachment-rail');
    rail.id = 'session-share-rail';
    dom['attachment-rail'].before(rail);
  }
  rail.replaceChildren();
  for (const share of shares) {
    const chip = el('article', 'attachment-chip session-share-chip');
    const copy = el('div', 'attachment-copy');
    copy.append(el('strong', '', share.title || share.reference.session),
      el('small', '', () => inputText('share_count', { turns: share.turns, characters: share.characters })));
    const remove = el('button', 'attachment-remove', '×');
    remove.type = 'button';
    CLATI18n.attribute(remove, 'aria-label', () => inputText('share_remove'));
    remove.disabled = state.draft.sending;
    remove.onclick = () => {
      const shares = sessionSharesFor();
      const index = shares.indexOf(share);
      if (index >= 0) shares.splice(index, 1);
      renderSessionShareDraft();
      syncInputSubmitButtons();
    };
    chip.append(copy);
    if (share.needsRefresh) {
      const refresh = el('button', 'secondary', () => inputText('share_refresh'));
      refresh.type = 'button';
      refresh.onclick = () => refreshRecalledSessionShares(composerScope);
      chip.append(refresh);
    }
    chip.append(remove);
    rail.append(chip);
  }
  rail.hidden = !shares.length;
}

function sessionSharePickerControls() {
  const dialog = el('dialog', 'workbench-dialog session-share-dialog');
  CLATI18n.attribute(dialog, 'aria-label', () => inputText('share_session'));
  const head = el('header', 'workbench-dialog-header');
  const title = el('h2', '', () => inputText('share_session'));
  const close = el('button', 'icon-button workbench-dialog-close');
  close.type = 'button'; close.append(svgIcon('close'));
  CLATI18n.attribute(close, 'aria-label', () => CLATI18n.msg('common.close'));
  close.onclick = () => dialog.close();
  head.append(title, close);

  const fields = el('div', 'session-share-fields');
  const label = el('label');
  const picker = el('select'); picker.disabled = true;
  label.append(el('span', '', () => inputText('share_choose')), picker);
  const scope = el('fieldset', 'session-share-scope');
  const options = el('div', 'segmented');
  const scopeOption = (key, checked) => {
    const choice = el('label'), radio = el('input');
    radio.type = 'radio'; radio.name = 'session-share-scope'; radio.checked = checked;
    choice.append(radio, el('span', '', () => inputText(key))); options.append(choice);
    return radio;
  };
  const all = scopeOption('share_all', true);
  const recent = scopeOption('share_recent', false);
  const rangeLabel = el('label', 'session-share-turns');
  const range = el('input'); range.type = 'number'; range.min = '1'; range.step = '1';
  range.value = '5'; rangeLabel.hidden = true;
  rangeLabel.append(el('span', '', () => inputText('share_turns')), range);
  scope.append(el('legend', '', () => inputText('share_scope')), options, rangeLabel);
  scope.disabled = true;
  fields.append(label, scope);

  const estimate = el('div', 'workbench-dialog-summary session-share-estimate');
  const estimateLabel = el('span', '', () => inputText('share_estimate'));
  estimateLabel.hidden = true;
  const status = el('span', '', () => inputText('share_loading'));
  status.setAttribute('role', 'status');
  estimate.append(estimateLabel, status);
  const footer = el('footer', 'workbench-dialog-actions');
  const attach = el('button', 'primary', () => inputText('share_attach')); attach.type = 'button'; attach.disabled = true;
  const cancel = el('button', 'secondary', () => CLATI18n.msg('web.cancel'));
  cancel.type = 'button'; cancel.onclick = () => dialog.close();
  footer.append(cancel, attach);
  dialog.append(head, fields, estimate, footer);
  return {dialog, picker, scope, all, recent, rangeLabel, range, status, estimateLabel, attach};
}

function populateSessionSharePicker(picker, sessions) {
  for (const archived of [false, true]) {
    const rows = sessions.filter(session => Boolean(session.archived) === archived);
    if (!rows.length) continue;
    const group = el('optgroup');
    CLATI18n.attribute(group, 'label', () => CLATI18n.msg(archived ? 'web.archived_sessions_tab' : 'web.active_sessions_tab'));
    for (const session of rows) {
      const option = el('option', '', () => session.title || CLATI18n.msg('web.untitled_session'));
      option.value = session.id; group.append(option);
    }
    picker.append(group);
  }
}

async function openSessionSharePicker() {
  if (!supportsPendingInputs() || !state.workbench?.methods?.includes('history.share.preview')) {
    updateRunState(inputText('share_unavailable')); return;
  }
  const owner = composerScope, selection = state.selectionGeneration;
  const {dialog, picker, scope, all, recent, rangeLabel, range, status, estimateLabel, attach} = sessionSharePickerControls();
  let added = false;
  document.body.append(dialog);
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (!added) document.getElementById('composer-add')?.focus();
  }, { once: true });
  dialog.addEventListener('keydown', event => { if (event.key === 'Escape') event.stopPropagation(); });
  dialog.showModal();

  let request = 0, preview = null;
  const current = () => dialog.open && composerOwns(owner) && selection === state.selectionGeneration;
  function showStatus(message, ready = false) {
    estimateLabel.hidden = !ready;
    CLATI18n.bind(status, 'textContent', () => message);
  }
  async function refresh() {
    const serial = ++request; preview = null; attach.disabled = true;
    const count = recent.checked ? range.valueAsNumber : null;
    if (!picker.value) return;
    if (count !== null && (!Number.isSafeInteger(count) || count < 1)) {
      showStatus(inputText('share_turns_invalid')); return;
    }
    showStatus(inputText('share_loading'));
    const reference = { project: state.workbench.project.root, session: picker.value, seq: null };
    try {
      const value = await rpc('history.share.preview', { reference, recent_turns: count, expected_selection_generation: selection });
      if (!current() || serial !== request) return;
      preview = value;
      showStatus(inputText('share_count', { turns: value.turns, characters: value.characters }), true);
      attach.disabled = false;
    } catch (error) { if (current() && serial === request) showStatus(error.message); }
  }
  picker.onchange = () => void refresh(); range.oninput = () => void refresh();
  all.onchange = recent.onchange = () => {
    rangeLabel.hidden = !recent.checked;
    void refresh();
  };
  attach.onclick = () => {
    if (!preview || !current()) return;
    const canonical = composerOwnerAliases.get(owner) || owner;
    if (!pendingSessionShares.has(canonical)) pendingSessionShares.set(canonical, []);
    pendingSessionShares.get(canonical).push(preview);
    added = true;
    dialog.close(); renderSessionShareDraft(); syncInputSubmitButtons(); dom.prompt.focus();
  };
  try {
    const result = await rpc('session.list', {});
    if (!current()) return;
    populateSessionSharePicker(picker, result.sessions.filter(item => item.id !== state.sessionId));
    if (!picker.options.length) { showStatus(inputText('share_none')); return; }
    picker.disabled = scope.disabled = false;
    if (document.activeElement === dialog.querySelector('.workbench-dialog-close')) picker.focus();
    await refresh();
  } catch (error) { if (current()) showStatus(error.message); }
}
function queueFileReference(snapshot) {
  if (!pendingFileReferences.has(composerScope)) pendingFileReferences.set(composerScope, []);
  pendingFileReferences.get(composerScope).push({path:snapshot.path, version:snapshot.version, quote:snapshot.reference});
}
function bindFileReferenceSubmission(owner, text, params) {
  const pending=pendingFileReferences.get(owner);if(!pending?.length)return;
  if(!params.clientMessageId)params.clientMessageId=newOpaqueClientId('reference');
  for(const snapshot of pending){
    const exact=text.includes(snapshot.quote)?snapshot.quote:text.endsWith(snapshot.quote.trimEnd())?snapshot.quote.trimEnd():null;
    if(exact){snapshot.quote=exact;snapshot.clientMessageIds=[...new Set([...(snapshot.clientMessageIds||[]),params.clientMessageId])];}
  }
}
let referenceReconciliation = false;
async function reconcileFileReferences() {
  if (!state.sessionId || referenceReconciliation) return;
  const owner=composerScope, session=state.sessionId;
  for(const [previous,target]of composerOwnerAliases)if(target===owner&&pendingFileReferences.has(previous)){pendingFileReferences.set(owner,[...(pendingFileReferences.get(owner)||[]),...pendingFileReferences.get(previous)]);pendingFileReferences.delete(previous);}
  const pending=pendingFileReferences.get(owner);
  if(!pending?.length)return;referenceReconciliation=true;
  const reference={project:state.workbench.project.root,session,seq:null};
  try{let after=null;do{
    const value=await rpc('history.conversation',{reference,after_seq:after});
    for(const message of value.messages.filter(m=>m.role==='user'))for(const snapshot of [...pending])if(snapshot.clientMessageIds?.includes(message.client_message_id) && message.text.includes(snapshot.quote)){
      await rpc('library.reference.add',{reference:message.reference,snapshot});const index=pending.indexOf(snapshot);if(index>=0)pending.splice(index,1);
    }
    after=value.next_seq;
  }while(after!==null&&pending.length);}catch(_){}finally{referenceReconciliation=false;}
}

function showHistoricalAttachment(reference, attachment, trusted = false, imported = false) {
  const dialog=el('dialog','image-preview'); const status=el('p','settings-note',()=>pageText('loading'));
  const close=pageAction('cancel',()=>dialog.close());dialog.append(close,status);document.body.append(dialog);dialog.showModal();let url=null;
  dialog.addEventListener('close',()=>{if(url)URL.revokeObjectURL(url);dialog.remove();},{once:true});
  const request={reference,attachment_id:attachment.attachment_id,trusted_projects:trusted};
  const imageBlob=imported
    ? requestHistoryArchive('image',request).then(response=>response.blob())
    : rpc('history.attachment',request).then(value=>new Blob([Uint8Array.from(atob(value.base64),c=>c.charCodeAt(0))],{type:value.media_type}));
  void imageBlob.then(blob=>{
    if(!dialog.open)return;url=URL.createObjectURL(blob);
    const image=el('img');image.src=url;image.alt=attachment.display_name||attachment.attachment_id;status.replaceWith(image);
  }).catch(error=>{if(dialog.open)status.textContent=error.message;});
}
function createResourceLibrary(shell) {
  const page=el('section','resources-page');page.id='resources-dialog';
  const view=createNavigationPage(page,{title:()=>shellText('resources'),searchLabel:()=>pageText('search_resources')});
  const seats=new Map();let tab='files';
  const editorHost=el('div','resource-editor-host');editorHost.hidden=true;page.append(editorHost);
  const sectionTitle=el('span','',()=>pageText(tab));
  const sectionControl=el('button','resource-section-select');
  sectionControl.type='button';
  sectionControl.id='resource-section';
  sectionControl.setAttribute('aria-haspopup','menu');
  CLATI18n.attribute(sectionControl,'aria-label',()=>shellText('resources'));
  sectionControl.append(sectionTitle,svgIcon('chevron-down'));
  sectionControl.onclick=()=>{
    const icons={files:'folder',materials:'file',bookmarks:'bookmark'};
    editorPopup(['files','materials','bookmarks'].map(key=>({
      key,
      icon:icons[key],
      label:()=>pageText(key),
      run:()=>select(key),
    })),sectionControl);
  };
  const sectionActions=el('div','project-list-actions resource-section-actions');
  const sectionRow=el('div','section-row resource-section-row');
  sectionRow.append(sectionControl,sectionActions);
  const sectionNav=el('nav','session-nav resource-section-nav');
  sectionNav.append(sectionRow);
  view.query.closest('.session-search').after(sectionNav);
  const introduction=key=>navigationOverview({title:()=>pageText(key),description:()=>pageText('resource_'+key+'_intro'),icon:key==='bookmarks'?'bookmark':'file'});
  const status=el('div','navigation-status');view.sidebar.insertBefore(status,view.list);
  const refresh=()=>{const seat=seats.get(tab);seat?.dispose?.();seats.delete(tab);select(tab);};
  const refreshAction=navigationIcon(()=>pageText('refresh'),'refresh',refresh);
  let owningEditorActions=false;
  function fileBrowser(){return viewContexts.get('file-browser');}
  function returnEditorActions(){
    if(!owningEditorActions)return;
    const icons=fileBrowser()?.sidebar.querySelector('.editor-head-actions');
    if(icons){icons.replaceChildren(...sectionActions.childNodes);icons.hidden=false;}
    const title=fileBrowser()?.sidebar.querySelector('.navigation-head > strong');
    if(title)CLATI18n.bind(title,'textContent',()=>devText('files'));
    owningEditorActions=false;
  }
  function adoptEditorChrome(editor){
    const title=editor.sidebar.querySelector('.navigation-head > strong');
    if(title)CLATI18n.bind(title,'textContent',()=>shellText('resources'));
    const icons=editor.sidebar.querySelector('.editor-head-actions');
    if(icons&&!owningEditorActions){
      icons.hidden=true;
      sectionActions.replaceChildren(...icons.childNodes);
      owningEditorActions=true;
    }
    editor.sidebar.querySelector(':scope > .session-search').after(sectionNav);
  }
  function showLibraryChrome(){
    returnEditorActions();
    sectionActions.replaceChildren(refreshAction);
    view.query.closest('.session-search').after(sectionNav);
  }
  function crumbs(){
    const editor=tab==='files'?developmentEditor?.selected:null;
    const layout=editorHost.firstElementChild||page;
    return [{label:()=>shellText('resources'),run:()=>{delete layout.dataset.detail;}},{label:()=>projectDisplayName(state.workbench?.project?.root,state.workbench?.project?.name),run:revealProjectConversations},{label:()=>pageText(tab)},...(editor?[{label:()=>editor.path}]:seats.get(tab)?.title?[{label:()=>seats.get(tab).title}]:[])];
  }
  function showMetadata(key){
    let seat=seats.get(key);
    if(!seat){
      seat={list:el('nav'),body:el('section'),status:el('div'),query:'',scroll:[0,0],filter:()=>{},overview:()=>introduction(key)};
      seat.body.append(seat.overview());seats.set(key,seat);
    }
    view.query.value=seat.query;view.list.replaceChildren(seat.list);view.body.replaceChildren(seat.body);status.replaceChildren(seat.status);
    CLATI18n.bind(view.name,'textContent',()=>seat.title||pageText(key));if(!seat.title)delete page.dataset.detail;
    view.list.scrollTop=seat.scroll[0];view.body.scrollTop=seat.scroll[1];
    if(!seat.loaded)void loadResourceMetadata(view,seat,key,()=>pageIsOpen(page)&&tab===key&&seats.get(key)===seat&&context.isActive());
    else seat.resume?.();
  }
  function select(key){
    const changing=tab!==key,focused=document.activeElement===sectionControl;
    const prior=seats.get(tab);if(prior){prior.scroll=[view.list.scrollTop,view.body.scrollTop];prior.query=view.query.value;}
    tab=key;CLATI18n.bind(sectionTitle,'textContent',()=>pageText(key));
    const files=key==='files';page.dataset.tab=key;
    editorHost.hidden=!files;
    view.sidebar.hidden=view.detail.hidden=files;
    if(files){
      shell.tools.embed('file-browser',editorHost);
      const editor=fileBrowser();
      if(changing)delete editor.node.dataset.detail;
      adoptEditorChrome(editor);
      view.context({sidebar:editor.sidebar,layoutNode:editor.node,actions:editor.actions,crumbs});
    }else{
      if(changing)delete page.dataset.detail;
      showLibraryChrome();
      shell.tools.release('file-browser');
      view.context({sidebar:view.sidebar,layoutNode:null,actions:()=>[viewAction('refresh','refresh',()=>pageText('refresh'),refresh)],crumbs});
      showMetadata(key);
    }
    if(focused)sectionControl.focus({preventScroll:true});
  }
  view.query.addEventListener('input',()=>seats.get(tab)?.filter?.());
  page.addEventListener('clat:page-enter',()=>select(tab));
  page.addEventListener('clat:page-leave',()=>{showLibraryChrome();shell.tools.release('file-browser');});
  const trigger=shellButton('resources-open','folder',()=>shellText('resources'),()=>presentPage(page));
  trigger.hidden=true;document.body.append(trigger,page);
  window.addEventListener('clat:workbench-updated',()=>void reconcileFileReferences());
}
async function loadResourceMetadata(view,seat,key,current){
  seat.list.replaceChildren(pageEmpty('loading'));let selection=0,reader=null;
  try{
    const [library,sessions]=await Promise.all([rpc('library.list',{}),rpc('session.list',{})]);if(!current())return;seat.loaded=true;seat.dispose=()=>{selection++;reader?.dispose();seat.disposeAttachment?.();};seat.resume=()=>{if(reader&&!seat.body.querySelector('.reader-messages')?.children.length)void reader.refresh();};
    const entries=library.entries.filter(e=>e.kind===(key==='bookmarks'?'bookmark':'snapshot'));seat.list.replaceChildren();
    const listing=el('nav');seat.list.append(listing);
    const open=entry=>{const version=++selection;reader?.dispose();seat.selected=JSON.stringify(entry.reference);seat.body.replaceChildren();seat.title=entry.path||sessions.sessions.find(s=>s.id===entry.reference.session)?.title||entry.reference.session;view.show(seat.title);seat.filter();reader=createConversationReader(seat.body,entry.reference,{current:()=>current()&&version===selection});
      if(key==='bookmarks')seat.body.append(pageAction('remove_bookmark',async()=>{try{await rpc('library.bookmark.remove',{reference:entry.reference});const i=entries.indexOf(entry);if(i>=0)entries.splice(i,1);if(current()&&seat.selected===JSON.stringify(entry.reference)){reader?.dispose();seat.selected=null;seat.title=null;view.select(null);seat.body.replaceChildren(seat.overview());CLATI18n.bind(view.name,'textContent',()=>pageText('bookmarks'));delete view.page.dataset.detail;}if(current())seat.filter();}catch(error){seat.status.textContent=error.message;}}));};
    seat.filter=()=>{const query=view.query.value.trim().toLocaleLowerCase();listing.replaceChildren();for(const entry of entries){const title=entry.path||sessions.sessions.find(s=>s.id===entry.reference.session)?.title||entry.reference.session;if(query&&![title,entry.reference.session].join(' ').toLocaleLowerCase().includes(query))continue;listing.append(navigationRow({title,meta:entry.reference.session+' · #'+entry.reference.seq,icon:key==='bookmarks'?'bookmark':'file',selected:seat.selected===JSON.stringify(entry.reference),action:()=>open(entry)}));}};
    seat.filter();if(key==='materials')installResourceAttachments(view,seat,sessions.sessions,current);
  }catch(error){if(current())seat.list.replaceChildren(el('p','error',error.message),pageAction('retry',()=>void loadResourceMetadata(view,seat,key,current)));}
}
function installResourceAttachments(view,seat,sessions,current){
  const picker=el('select');CLATI18n.attribute(picker,'aria-label',()=>pageText('session'));for(const session of sessions){const option=el('option','',session.title||session.id);option.value=session.id;picker.append(option);}picker.value=state.sessionId||picker.options[0]?.value||'';seat.list.prepend(picker,el('p','settings-note',()=>pageText('material_scope')));
  const attachments=el('nav');seat.list.append(attachments);const referenceFilter=seat.filter;let generation=0,rows=[],finished=false;const resumeReader=seat.resume;seat.resume=()=>{resumeReader?.();if(!finished)void load();};
  seat.filter=()=>{referenceFilter();attachments.replaceChildren();const query=view.query.value.trim().toLocaleLowerCase();for(const {message,attachment}of rows){const title=attachment.display_name||attachment.attachment_id;if(query&&!title.toLocaleLowerCase().includes(query))continue;attachments.append(navigationRow({title,icon:'file',selected:seat.attachment===attachment.attachment_id,action:()=>{seat.disposeAttachment?.();seat.title=title;seat.attachment=attachment.attachment_id;view.show(title);seat.filter();seat.body.replaceChildren();const preview=el('section');seat.body.append(pageAction('source_message',()=>{seat.disposeAttachment?.();seat.body.replaceChildren();createConversationReader(seat.body,message.reference,{current});}),preview);seat.disposeAttachment=renderLibraryAttachment(preview,message.reference,attachment,()=>current()&&seat.attachment===attachment.attachment_id);}}));}};
  async function load(){const request=++generation;rows=[];attachments.replaceChildren(pageEmpty('loading'));try{let after=null;do{if(!picker.value)break;const value=await rpc('history.conversation',{reference:{project:state.workbench.project.root,session:picker.value,seq:null},attachments_only:true,after_seq:after});if(!current()||request!==generation)return;for(const message of value.messages)for(const attachment of message.attachments)rows.push({message,attachment});after=value.next_seq;}while(after!==null);seat.filter();finished=true;if(!rows.length)attachments.append(pageEmpty('empty_materials'));}catch(error){if(current()&&request===generation)attachments.replaceChildren(el('p','error',error.message),pageAction('retry',()=>void load()));}}
  picker.onchange=()=>{seat.disposeAttachment?.();seat.attachment=null;seat.title=null;view.select(null);finished=false;generation++;seat.body.replaceChildren(seat.overview());CLATI18n.bind(view.name,'textContent',()=>pageText('materials'));void load();};void load();
}

function decorateConversationBookmarks() {
  if(!state.sessionId||!state.workbench?.project)return;
  for(const node of dom.transcript.querySelectorAll('.msg[data-seq]')){
    if(node.querySelector('[data-action=bookmark]'))continue;
    const reference={project:state.workbench.project.root,session:state.sessionId,seq:Number(node.dataset.seq)};
    let bookmarked=false;
    const button=navigationIcon(()=>pageText(bookmarked?'bookmarked':'bookmark'),'bookmark',async()=>{
      try{await rpc('library.bookmark.add',{reference});bookmarked=true;button.setAttribute('aria-pressed','true');for(const attr of ['title','aria-label'])CLATI18n.attribute(button,attr,()=>pageText('bookmarked'));}
      catch(error){updateRunState(error.message);}
    });button.dataset.action='bookmark';button.classList.add('message-bookmark','message-action-icon');button.setAttribute('aria-pressed','false');
    let actions=node.querySelector('.message-actions');
    if(!actions){actions=el('div','message-actions');node.append(actions);}actions.insertBefore(button,actions.querySelector('.message-time'));
  }
}

function renderLibraryAttachment(host,reference,attachment,current){
  let url=null,active=true;host.append(pageEmpty('loading'));
  async function load(){try{const value=await rpc('history.attachment',{reference,attachment_id:attachment.attachment_id,trusted_projects:false});if(!active||!current())return;const bytes=Uint8Array.from(atob(value.base64),c=>c.charCodeAt(0));url=URL.createObjectURL(new Blob([bytes],{type:value.media_type}));const image=el('img','navigation-attachment');image.src=url;image.alt=attachment.display_name||attachment.attachment_id;host.replaceChildren(image);}catch(error){if(active&&current())host.replaceChildren(el('p','error',error.message),pageAction('retry',()=>void load()));}}
  void load();return()=>{active=false;if(url)URL.revokeObjectURL(url);};
}
