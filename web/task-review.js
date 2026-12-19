/* Background jobs: retained Host jobs with bounded output; schedules stay in Task Center. */
function installTaskReview() {
  const trigger = el('button', 'ghost', () => CLATI18n.msg('job.title')); trigger.type = 'button'; trigger.id = 'tasks-open';
  document.getElementById('review-open').after(trigger);
  const dialog = el('section', 'workspace-review'); dialog.id = 'task-review'; CLATI18n.attribute(dialog,'aria-label',()=>CLATI18n.msg('job.title'));
  const ui=createWorkspaceToolView(dialog,'tasks'),status=ui.status,list=ui.list,detail=ui.body;document.body.append(dialog);
  let generation=0,detailGeneration=0,selected=null;
  const owner=()=>[state.stream,state.selectionGeneration,workspacePrefix];
  const owns=captured=>captured.every((v,i)=>v===owner()[i]);
  function show(job,captured){
    selected=job.id;const request=++detailGeneration;
    ui.show(job.label||String(job.id));
    for(const button of list.querySelectorAll('.navigation-row'))button.setAttribute('aria-current',String(button.dataset.job===String(job.id)));
    const current=()=>toolViewIsOpen(dialog)&&request===detailGeneration&&owns(captured);
    const fail=error=>{if(current())detail.replaceChildren(el('p','error',()=>error.message));};
    detail.replaceChildren();
    renderJobDetail(detail,job,current,fail);
    detail.querySelector(':scope > h3')?.remove();
  }
  async function load(){
    const request=++generation,captured=owner(),top=list.scrollTop,read=detail.scrollTop;detailGeneration++;
    list.replaceChildren();if(!selected)ui.overview();
    CLATI18n.bind(status,'textContent',()=>'');
    try{
      const result=await rpc('jobs.list',{});
      if(!toolViewIsOpen(dialog)||request!==generation||!owns(captured))return;
      if(!result.jobs.length){ui.overview();list.append(el('p','picker-hint',()=>CLATI18n.msg('job.empty')));}
      for(const job of result.jobs){
        const button=navigationRow({title:job.label,meta:()=>CLATI18n.msg('job.'+job.state),icon:'jobs',selected:job.id===selected,action:()=>show(job,captured)});
        button.dataset.job=String(job.id);list.append(button);
      }
      const prior=result.jobs.find(job=>job.id===selected);if(prior)show(prior,captured);else{selected=null;ui.overview();}
      if(toolViewIsOpen(dialog)&&request===generation&&owns(captured)){list.scrollTop=top;detail.scrollTop=read;}
    }catch(error){if(toolViewIsOpen(dialog)&&request===generation&&owns(captured))CLATI18n.bind(status,'textContent',()=>error.message);}
  }
  registerView(dialog,{sidebar:ui.sidebar,actions:()=>[viewAction('refresh','refresh',()=>pageText('refresh'),()=>load())]});
  trigger.onclick=()=>openWorkbenchTool(dialog);
  dialog.addEventListener('clat:tool-enter',()=>void load());
  dialog.addEventListener('clat:tool-refresh',()=>void load());
  dialog.addEventListener('clat:tool-leave',()=>{generation++;detailGeneration++;});
  dialog.addEventListener('clat:tool-reset',()=>{selected=null;generation++;detailGeneration++;});
  window.addEventListener('clat:job-change',()=>{if(toolViewIsOpen(dialog))void load();});
  window.addEventListener('clat:background-run',event=>{if(event.detail?.phase!=='event'&&toolViewIsOpen(dialog))void load();});
}

function focusWorkbenchTool(){document.getElementById('project-list-toggle')?.focus({preventScroll:true});}
// Legacy trigger nodes retain their action contracts; chrome owns their presentation.
function installWorkbenchTools(){for(const tool of WORKSPACE_TOOLS)document.getElementById(tool.trigger).hidden=true;}
