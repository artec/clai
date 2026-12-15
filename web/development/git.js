/* Source-control composition. Core services own repositories and all mutations. */
function installDevelopmentGit(){
  const node=el('section','workspace-review dev-git');node.id='workspace-review';const ui=createGitLayout(node);document.body.append(node);
  const seats=new Map();let repository='project',directory=[],active=false,epoch=0,graph=null;
  function seat(){if(!seats.has(repository))seats.set(repository,gitRepositorySeat(repository));return seats.get(repository);}
  const call=(method,value={},owner=seat())=>rpc(method,{...value,repositoryId:owner.id});
  const output=el('details','git-result'),outputBody=el('pre');output.hidden=true;output.append(el('summary','',()=>devText('operation_result')),ui.status,outputBody);ui.commit.parentElement.append(output);
  function result(view){
    const owner=seat(),busy=Boolean(owner.operation||owner.preparing),wasHidden=output.hidden;
    const push=view?.result?.push;
    const running=Boolean(owner.preparing||busy&&!view),visible=gitResultVisible(view,running,owner.notice);
    output.hidden=!visible;if(!visible)output.open=false;else if(wasHidden||running)output.open=true;
    outputBody.hidden=running||!view;CLATI18n.bind(outputBody,'textContent',()=>view?[push&&devText('git_push_after_commit_'+push.status),CLATI18n.present(view.presentation),view.error,push?.error,view.message,view.result?.output].filter(Boolean).join('\n\n'):'');
    ui.status.classList.toggle('error',Boolean(owner.notice||push&&push.status!=='completed'));
    if(owner.notice)devReport(ui.status,owner.notice);else if(running)devStatus(ui.status,'phase_'+(owner.phase||'pending'));else CLATI18n.bind(ui.status,'textContent',()=>'');
  }
  const report=error=>{seat().notice=error;result(seat().result);},tabs=createGitTabs(ui,{seat,call,report,openFile});
  const actions=createGitActions({seat,call,refresh,render:renderSubmission,report,result});
  // 主操作按统一顺序：分支（切换）→ 刷新 → Git 设置；同步与恢复放进更多菜单并使用语义图标。
  registerView(node,{sidebar:ui.sidebar,actions:()=>[
    viewAction('branches','branch',()=>devText('branches'),()=>branches(),true),
    viewAction('refresh','refresh',()=>devText('refresh'),()=>refresh(),true),
    viewAction('settings','settings',()=>devText('git_settings'),()=>openSettings('git'),true),
    ...[['fetch','cloud-download'],['pull','download'],['push','upload']].map(([key,icon])=>viewAction(key,icon,()=>devText(key),()=>actions.start(key),false,()=>!seat().operation)),
    viewAction('backups','restore',()=>devText('restore'),()=>backups(),false),
    viewAction('worktrees','branch',()=>CLATI18n.msg('worktree.title'),()=>openGitWorktrees(call,seat),false),
  ]});
  node.addEventListener('clat:git-selection',()=>{if(seat().snapshot)renderChanges();});
  ui.generate.onclick=()=>void actions.start('generate');ui.commit.onclick=()=>void actions.start(gitPrimaryAction(seat().snapshot).action);ui.cancel.onclick=()=>actions.cancel();
  ui.message.oninput=()=>{const owner=seat();owner.draft=ui.message.value;owner.edit++;if(owner.pending){owner.pending.edited=true;localStorage.setItem(owner.pendingKey,JSON.stringify(owner.pending));}autosize();if(owner.pending?.automatic)actions.cancel();saveDraft(owner);};
  ui.message.onkeydown=event=>{if(event.key==='Enter'&&(event.metaKey||event.ctrlKey)){event.preventDefault();void actions.start('commit');}};
  function autosize(){ui.message.style.height='auto';ui.message.style.height=Math.min(140,Math.max(36,ui.message.scrollHeight))+'px';}
  function renderSubmission(){
    const owner=seat(),files=owner.snapshot?.files||[],busy=Boolean(owner.operation||owner.preparing);

    if(ui.message.value!==owner.draft)ui.message.value=owner.draft;
    const primary=gitPrimaryAction(owner.snapshot);
    ui.commit.disabled=busy||!primary.enabled;ui.generate.disabled=busy||!files.length;
    CLATI18n.bind(ui.commit,'textContent',()=>devText(primary.key,{count:primary.count}));
    ui.cancel.hidden=!busy;
    for(const [button,key]of [[ui.commit,primary.key],[ui.generate,'generate_message']]){
      CLATI18n.attribute(button,'title',()=>devText(key,{count:primary.count}));
    }
    autosize();result(owner.result);saveDraft(owner);
  }
  async function refresh(){
    if(!devAvailable()){devUnavailable(ui.status);return;}
    const version=++epoch,owner=seat();try{const [snapshot,settings,repositories]=await Promise.all([call('git.snapshot',{},owner).catch(error=>({error})),rpc('git.settings',{}),rpc('git.repositories',{})]);if(version!==epoch||seat()!==owner||!active)return;
      directory=repositories.repositories;ui.repositoryStatus.hidden=!repositories.truncated;devStatus(ui.repositoryStatus,'repositories_truncated');if(snapshot.error){owner.snapshot=null;renderRepositories();renderSubmission();tabs.overview();report(snapshot.error);return;}
      const changed=owner.snapshot&&JSON.stringify([owner.snapshot.head,owner.snapshot.index,owner.snapshot.status,owner.snapshot.tracking])!==JSON.stringify([snapshot.head,snapshot.index,snapshot.status,snapshot.tracking]);owner.snapshot=snapshot;owner.language=settings.language;owner.autoStage=settings.autoStage;directory=repositories.repositories;
      const row=directory.find(r=>r.id===repository);owner.path=row?.path||'';ui.repoName.textContent=gitRepositoryName(row);ui.branch.textContent=(snapshot.branch||devText('detached'))+(snapshot.tracking?' · '+snapshot.tracking.behind+'↓ '+snapshot.tracking.ahead+'↑':'');renderSubmission();renderChanges();renderRepositories();
      if(changed)await tabs.reload();else tabs.refresh();if(version!==epoch||seat()!==owner||!active)return;if(!graph)installGraph(owner);await graph.load();if(version===epoch&&seat()===owner&&active)result(owner.result);
    }catch(error){if(version===epoch&&seat()===owner){report(error);if(!owner.tab)tabs.overview();}}
  }
  function renderChanges(){renderGitChanges(ui.changes,seat(),{open:tabs.open,start:actions.start,openFile});}
  function renderRepositories(){ui.repos.replaceChildren();for(const row of directory){const button=navigationRow({title:gitRepositoryName(row),meta:()=>row.available?[(row.branch||devText('detached')),row.dirty?devText('git_modified'):devText('clean')].join(' · '):devText('submodule_uninitialized'),icon:'branch',selected:row.id===repository,action:()=>choose(row)});button.disabled=!row.available;ui.repos.append(button);}}
  function installGraph(owner){graph?.invalidate();ui.history.replaceChildren();graph=createGitGraph(ui.history,{call:(m,v)=>call(m,v,owner),open:tabs.open,current:()=>seat()===owner&&active,report,showCommit:async row=>{const selection=tabs.revision;try{const value=await call('git.commit.detail',{commit:row.id},owner);if(seat()===owner&&active&&tabs.revision===selection&&owner.graph?.selected===row.id)tabs.panel(el('pre','git-commit-text',value.text));}catch(error){if(seat()===owner)report(error);}},state:owner.graph||(owner.graph={})});}
  function choose(row){if(row.id===repository)return;seat().scroll=ui.changes.scrollTop;tabs.capture();graph?.invalidate();repository=row.id;seat().path=row.path;ui.repoName.textContent=gitRepositoryName(row);ui.branch.textContent=row.branch||devText('detached');installGraph(seat());renderSubmission();renderRepositories();if(seat().snapshot)renderChanges();else ui.changes.replaceChildren(pageEmpty('loading'));tabs.refresh();void refresh();if(seat().pending)void actions.reconcile();}
  async function branches(){const owner=seat(),selection=tabs.revision;try{const value=await call('git.branches');if(seat()!==owner||!active||tabs.revision!==selection)return;const panel=el('section','git-panel');panel.append(devButton('new_branch',async()=>{const branch=await CLATDialog.prompt(devText('branch_name'));if(branch)void actions.start('branch.create',{branch});}));for(const row of value.branches){const line=el('div','dev-actions');const button=el('button','ghost',row.name+(row.current?' ✓':''));button.type='button';button.onclick=()=>void actions.start('branch.switch',{branch:row.name});line.append(button);if(!row.current&&!row.remote)line.append(navigationIcon(()=>devText('delete'),'trash',()=>void actions.start('branch.delete',{branch:row.name,confirmed:true})));panel.append(line);}tabs.panel(panel);}catch(error){report(error);}}
  async function backups(){const owner=seat(),selection=tabs.revision;try{const value=await call('git.backups');if(seat()!==owner||!active||tabs.revision!==selection)return;const panel=el('section','git-panel');for(const row of value.backups)panel.append(pageAction('restore',()=>void actions.start('restore',{backupId:row.id,confirmed:true})),el('p','',row.paths.join(', ')));if(!value.backups.length)panel.append(el('p','',()=>devText('no_backups')));tabs.panel(panel);}catch(error){report(error);}}
  async function openFile(path){const owner=seat();document.getElementById('files-open').click();await developmentEditor.openFile([owner.path,path].filter(Boolean).join('/'),{fixed:true});}
  node.addEventListener('clat:tool-enter',()=>{active=true;void refresh();if(devAvailable()&&seat().pending)void actions.reconcile();});node.addEventListener('clat:tool-leave',()=>{active=false;epoch++;tabs.leave();graph?.invalidate();closeGitFileMenu?.();for(const menu of ui.head.querySelectorAll('details'))menu.open=false;});window.addEventListener('focus',()=>{if(active&&!seat().operation)void refresh();});CLATI18n.onChange(()=>tabs.localize());
  window.addEventListener('clat:workbench-updated',()=>{if(active)void refresh();});
  return {node,refresh,start:actions.start,openFile,get snapshot(){return seat().snapshot;},get busy(){return Boolean(seat().operation);},open:()=>openWorkbenchTool(node)};
}
function openGitWorktrees(call, seat) {
  const project = state.workbench?.project?.root || '';
  const path = seat().path || '';
  return openWorktreeDialog({
    call: (method, value) => call(method, value),
    root: path ? worktreeDestination(project, path) : project,
  });
}
function gitRepositoryName(row){
  return row?.path||state.workbench?.project?.root?.split(/[\\/]/).filter(Boolean).pop()||'';
}
function gitRepositorySeat(id){
  const key='clat.git.'+context.route+'.'+id;let draft='',pending=null;try{if(devAvailable()){draft=localStorage.getItem(key+'.draft')||'';pending=JSON.parse(localStorage.getItem(id==='project'?'clat.git.pending.'+context.route:key+'.pending')||'null');}}catch(_){}
  return {id,path:'',draft,pending,pendingKey:id==='project'?'clat.git.pending.'+context.route:key+'.pending',draftKey:key+'.draft',edit:0,language:'system',snapshot:null,tabs:new Map(),tab:null,operation:null,result:null};
}
function saveDraft(owner){if(!devAvailable())return;try{localStorage.setItem(owner.draftKey,owner.draft);}catch(_){} }

function devLanguageSelect(value){const select=el('select','');for(const language of ['system','en','zh-Hans','zh-Hant']){const option=el('option','',()=>devText('language_'+language));option.value=language;select.append(option);}select.value=value;CLATI18n.attribute(select,'aria-label',()=>devText('commit_language'));return select;}
function devGitFileStatus(file){const status=file.status||'';const kind=file.untracked?'untracked':gitConflicted(file)?'conflicted':status.includes('D')?'deleted':status.includes('R')?'renamed':status.includes('A')?'added':'modified';return devText('git_'+kind);}
function gitConflicted(file){return file.status?.includes('U')||['AA','DD'].includes(file.status);}
function renderGitChanges(host,owner,{open,start,openFile}){
  const collapsed=owner.collapsed||(owner.collapsed=new Map());host.replaceChildren();
  for(const key of ['conflicts','staged','changes']){
    const staged=key==='staged',files=owner.snapshot.files.filter(f=>key==='conflicts'?gitConflicted(f):!gitConflicted(f)&&(staged?f.staged:f.unstaged||f.untracked));if(!files.length)continue;
    const operations=key==='conflicts'?[]:[{label:staged?'unstage_all':'stage_all',icon:staged?'minus':'plus',run:()=>void start(staged?'unstage':'stage',{paths:files.map(f=>f.path)})}];
    const tracked=files.filter(f=>!f.untracked);if(key==='changes'&&tracked.length)operations.push({label:'discard_all',icon:'restore',run:()=>void start('discard',{paths:tracked.map(f=>f.path),confirmed:true})});
    const group=gitSection(key,files,operations);group.dataset.group=key;group.open=collapsed.get(key)??true;group.ontoggle=()=>collapsed.set(key,group.open);
    for(const file of files){const data={...file,staged},actions=[{label:staged?'unstage':'stage',icon:staged?'minus':'plus',run:()=>void start(staged?'unstage':'stage',{paths:[file.path]})}];if(key==='changes')actions.push({label:file.untracked?'delete':'discard',icon:file.untracked?'trash':'restore',run:()=>void start(file.untracked?'delete_untracked':'discard',{paths:[file.path],confirmed:true})});group.append(gitFileRow(file,{selected:owner.tab?.file.path===file.path&&owner.tab.file.staged===staged,open:()=>void open(data),pin:()=>void open(data,true),actions,openFile}));}host.append(group);
  }
  if(!owner.snapshot.files.length)host.append(pageEmpty('git_clean'));host.scrollTop=owner.scroll||0;host.onscroll=()=>{owner.scroll=host.scrollTop;};
}

function gitResultVisible(view,running,notice){
  const push=view?.result?.push;
  return Boolean(notice||running||view&&view.phase!=='completed'||push&&push.status!=='completed');
}
