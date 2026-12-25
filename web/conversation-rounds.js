/* Presentation only: retain original nodes, message identities and chronological order. */
const roundText=(key,params={})=>CLATI18n.msg('round.'+key,params);
function roundDuration(milliseconds){
  if(!Number.isFinite(milliseconds)||milliseconds<0)return roundText('unknown');
  const seconds=Math.floor(milliseconds/1000),minutes=Math.floor(seconds/60);
  return roundText('duration',{minutes,seconds:seconds%60});
}
function modelRequestDetail(event, route){
  const sameRoute=route?.protocol===event.provider&&route?.model===event.model;
  return [sameRoute&&route.vendor||event.provider,event.model].filter(Boolean).join(' · ');
}
function createModelRequestPresentation(){
  let notices=[],route=null,runId=null;
  function begin(){notices=[];route=null;runId=null;}
  function observe(info){
    const run=info?.active_run;
    if(!run?.model||!run.prompt_rpc_id||info.session?.id!==state.sessionId)return;
    if(runId&&runId!==run.prompt_rpc_id)return;
    runId=run.prompt_rpc_id;route=run.model;
    let changed=false;
    for(const notice of notices)if(paintNotice(notice))changed=true;
    return changed;
  }
  function paintNotice(notice){
    const label=modelRequestDetail(notice.event,route);
    if(notice.label===label)return false;
    notice.label=label;
    notice.paint(label);
    return true;
  }
  function add(event,paint){
    // Keep each event's original protocol/model; only its presentation changes.
    const notice={event:{provider:event.provider,model:event.model},paint};
    notices.push(notice);paintNotice(notice);
  }
  return {begin,observe,add};
}
const modelRequestPresentation=createModelRequestPresentation();
function addModelRequestTrace(event){
  const line=addNoticeLine('',event.type),detail=el('small');
  line.querySelector('span').append(detail);
  modelRequestPresentation.add(event,value=>CLATI18n.bind(detail,'textContent',()=> ' · '+value));
}
function toolPresentationIcon(name){
  const icons={
    run_command:'terminal',exec_command:'terminal',write_stdin:'terminal',
    read_file:'book-open',list_files:'folder',search:'search',tool_output_search:'search',view_image:'file',
    web_search:'globe',web_search_prime:'globe',web_fetch:'globe',
    edit_file:'edit',write_file:'edit',apply_patch:'edit',
    ask_user:'help',ask_user_question:'help',update_plan:'plan',exit_plan_mode:'plan',
  };
  // A call's authoritative name identifies its protocol. Never guess from
  // its arguments or invent tool activity from the mere presence of a skill.
  if (name === 'skill') return 'skill-call';
  if (typeof name === 'string' && name.startsWith('mcp_')) return 'mcp-call';
  if (typeof name === 'string' && name.startsWith('acp.')) return 'acp-call';
  return Object.hasOwn(icons,name)?icons[name]:'tool';
}
function createConversationRounds(){
  let seats=new Map(),owners=new WeakMap(),live=null,timer=null,serial=0,scopeId=null;
  let stageNodeIds=new WeakMap(),stageSeq=0;
  const choices=new Map();
  const key=seat=>(scopeId??'pending')+':'+(seat.nodes.find(n=>n.matches('.msg.user'))?.dataset.seq||seat.id);
  function stop(){clearInterval(timer);timer=null;}
  function clearStages(value){
    for(const entry of value.stages.values())entry.button?.remove();
    value.stages.clear();
    value.stageExpanded.clear();
  }
  function reset(){
    modelRequestPresentation.begin();stop();
    for(const value of seats.values())clearStages(value);
    seats.clear();owners=new WeakMap();stageNodeIds=new WeakMap();live=null;scopeId=null;
  }
  function seat(id){
    if(!seats.has(id))seats.set(id,{id,nodes:[],start:null,end:null,ended:false,completed:false,manual:null,header:null,stages:new Map(),stageExpanded:new Map()});
    return seats.get(id);
  }
  function header(value){
    const node=el('button','round-process-heading');node.type='button';
    node.append(el('span','round-clock'),svgIcon('next'));
    node.onclick = () => preserveHistoryPosition(() => {
      value.manual = node.getAttribute('aria-expanded') !== 'true';
      value.stageExpanded.clear();
      choices.set(key(value), value.manual);
      paint(value);
    }, node);
    value.header=node;return node;
  }
  function stageIdFor(node){
    if(!node)return 'lead';
    let id=stageNodeIds.get(node);
    if(!id){id='stage:'+ ++stageSeq;stageNodeIds.set(node,id);}
    return id;
  }
  function ensureStageButton(value,stageKey){
    let entry=value.stages.get(stageKey);
    if(entry)return entry;
    const button=el('button','round-stage-toggle');button.type='button';
    const label=el('span','round-stage-label');
    button.append(label,svgIcon('next'));
    button.onclick = () => preserveHistoryPosition(() => {
      const expanded=button.getAttribute('aria-expanded')==='true';
      value.stageExpanded.set(stageKey,!expanded);
      paint(value);
    }, button);
    entry={button,label,signature:''};
    value.stages.set(stageKey,entry);
    return entry;
  }
  function stageToolInfo(node){
    const tool=String(node.dataset.toolName||'');
    const category=node.dataset.toolCategory||activityToolCategory(tool);
    const target=String(node.dataset.toolTarget||'');
    return {tool,category,target,running:node.dataset.state==='pending'};
  }
  function formatStageAction(item){
    const base=item.tool&&typeof toolDisplayName==='function'
      ?toolDisplayName(item.tool)
      :roundText('activity_cat_'+item.category);
    return item.target?`${base} ${item.target}`:base;
  }
  function buildStageLabel(stage,settled){
    if(settled){
      if(!stage.tools.length){
        return {sig:'settled:thought',compute:()=>roundText('stage_summary_thought')};
      }
      const counts=new Map();
      for(const item of stage.tools)counts.set(item.category,(counts.get(item.category)||0)+1);
      const entries=[...counts.entries()];
      const sig='settled:'+entries.map(([c,n])=>`${c}=${n}`).join(',');
      return {
        sig,
        compute:()=>{
          const sep=roundText('activity_list_sep');
          const parts=entries.map(([cat,count])=>roundText('stage_count_'+cat,{count}));
          if(entries.length===1)return parts[0];
          return roundText('stage_summary_multi',{count:stage.tools.length,details:parts.join(sep)});
        },
      };
    }
    if(!stage.tools.length){
      return {sig:'live:thought',compute:()=>roundText('stage_live_thinking')};
    }
    const dedup=[];
    for(const item of stage.tools){
      const prev=dedup.at(-1);
      if(!prev||prev.tool!==item.tool||prev.target!==item.target)dedup.push(item);
    }
    const recent=dedup.slice(-3);
    const running=stage.tools.some(item=>item.running);
    const sig=`live:${running?'run':'done'}:${stage.tools.length}:${recent.map(i=>i.tool+':'+i.target).join('|')}`;
    return {
      sig,
      compute:()=>{
        const sep=roundText('activity_list_sep');
        const text=recent.map(formatStageAction).join(sep);
        return roundText(running?'stage_live_running':'stage_live_done',{count:stage.tools.length,recent:text});
      },
    };
  }
  function hasAssistantBody(node){
    return node.matches('.msg.assistant')&&(node.dataset.hasBody==='true'||Boolean(node.querySelector('.body')?.textContent.trim()));
  }
  function hasAssistantReasoning(node){
    if(!node.matches('.msg.assistant'))return false;
    if(node.dataset.hasReasoning==='true')return true;
    const reasoning=node.querySelector('.reasoning');
    return Boolean(reasoning&&!reasoning.classList.contains('hidden'));
  }
  function toggleClass(node,name,force){
    if(node.classList.contains(name)===force)return false;
    node.classList.toggle(name,force);
    return true;
  }
  function paint(value){
    const nodes=value.nodes.filter(n=>dom.transcript.contains(n));if(!nodes.length)return false;
    let changed=false;
    if(!value.header){header(value);changed=true;}
    const first=nodes[0];
    if(first.matches('.msg.user')){if(first.nextSibling!==value.header){first.after(value.header);changed=true;}}
    else if(first.previousSibling!==value.header){first.before(value.header);changed=true;}
    const manual=value.manual??choices.get(key(value));
    const roundExpanded=manual===true||(manual==null&&state.processView==='expanded');
    const final=value.ended?nodes.findLast(n=>hasAssistantBody(n)&&!n.classList.contains('commentary')):null;
    let hasProcess=false;

    // 将本轮节点按自然语言阶段切片：每条正文说明之后的工具/思考归入该阶段，
    // 方便在正文正下方挂出“进行中实况 / 阶段结束总结”可展开条。
    const stages=[];
    let currentStage=null;
    const nodeStage=new WeakMap();
    const proseStage=new WeakMap();
    const classifications=new WeakMap();
    for(const node of nodes){
      // 进行中与正常完成（completed）轮次都将工具失败收进折叠过程（允许模型自愈，不打断阅读）；
      // 权限拒绝（.is-warning）、异常中断/失败结束轮次与交互/终态告警继续外露。
      const foldedToolError=(!value.ended||value.completed)&&node.matches('.tool-card.is-error:not(.is-warning)');
      const pinned=!foldedToolError&&(node.matches('.msg.user,.is-error,.verdict,.approval-card,.question-card,.interaction-anchor,.compaction-disclosure,.plan-artifact')||node.matches('.is-warning:not([data-event=retry_scheduled])')||node.querySelector('.is-error,.is-warning'));
      const isProse=hasAssistantBody(node);
      const keepAssistant=value.ended?node===final:isProse;
      const foldable=!pinned&&!keepAssistant;
      const reasoning=isProse&&hasAssistantReasoning(node);
      if(foldable||reasoning)hasProcess=true;
      classifications.set(node,{pinned,isProse,keepAssistant,foldable,reasoning});
      if(isProse&&node!==final){
        currentStage={key:stageIdFor(node),anchor:node,ownerProse:node,nodes:[],tools:[],hasReasoning:reasoning,hasInspectable:false};
        stages.push(currentStage);
        proseStage.set(node,currentStage);
        continue;
      }
      if(foldable){
        if(!currentStage){
          currentStage={key:'lead',anchor:value.header,ownerProse:null,nodes:[],tools:[],hasReasoning:false,hasInspectable:false};
          stages.push(currentStage);
        }
        currentStage.nodes.push(node);
        nodeStage.set(node,currentStage);
        if(node.matches('.tool-card')){
          currentStage.tools.push(stageToolInfo(node));
          currentStage.hasInspectable=true;
        }else if(hasAssistantReasoning(node)){
          currentStage.hasReasoning=true;
          currentStage.hasInspectable=true;
        }else if(!node.matches('.notice-line.trace-event')){
          currentStage.hasInspectable=true;
        }
      }
    }

    const activeStageKeys=new Set();
    const stageOpenMap=new Map();
    for(let i=0;i<stages.length;i++){
      const stage=stages[i];
      const showStrip=stage.tools.length>0||stage.hasInspectable||stage.hasReasoning;
      const explicit=value.stageExpanded.get(stage.key);
      const stageExpanded=value.ended&&!roundExpanded
        ?false
        :(explicit!==undefined?explicit:roundExpanded);
      stageOpenMap.set(stage.key,stageExpanded);
      if(!showStrip)continue;
      activeStageKeys.add(stage.key);
      const settled=value.ended||i<stages.length-1;
      const entry=ensureStageButton(value,stage.key);
      if(stage.anchor.nextSibling!==entry.button){stage.anchor.after(entry.button);changed=true;}
      const labelSpec=buildStageLabel(stage,settled);
      if(entry.signature!==labelSpec.sig){
        entry.signature=labelSpec.sig;
        CLATI18n.bind(entry.label,'textContent',labelSpec.compute);
        changed=true;
      }
      entry.button.setAttribute('aria-expanded',String(stageExpanded));
      entry.button.dataset.settled=String(settled);
      // 轮次结束后若总开关仍折叠，则中间阶段条随中间过程一并收进顶层入口，只留最终回答。
      const hideStrip=value.ended&&!roundExpanded;
      if(hideStrip&&entry.button.contains(document.activeElement))value.header.focus({preventScroll:true});
      if(toggleClass(entry.button,'round-process-hidden',hideStrip))changed=true;
    }
    for(const [stageKey,entry] of [...value.stages.entries()]){
      if(!activeStageKeys.has(stageKey)){
        entry.button.remove();
        value.stages.delete(stageKey);
        changed=true;
      }
    }

    for(const node of nodes){
      const info=classifications.get(node);
      const insideStage=nodeStage.get(node);
      const anchorStage=proseStage.get(node);
      const hiding=info.foldable&&(insideStage?!stageOpenMap.get(insideStage.key):!roundExpanded);
      const hideReasoning=(info.keepAssistant||(info.isProse&&!hiding))
        &&(node===final?!roundExpanded:!(anchorStage?stageOpenMap.get(anchorStage.key):roundExpanded));
      if(hiding&&node.contains(document.activeElement))value.header.focus({preventScroll:true});
      if(toggleClass(node,'round-process-hidden',hiding))changed=true;
      node.classList.toggle('round-final-answer',node===final);
      if(hideReasoning&&node.querySelector('.reasoning')?.contains(document.activeElement))value.header.focus({preventScroll:true});
      if(toggleClass(node,'round-hide-reasoning',hideReasoning))changed=true;
    }
    value.header.setAttribute('aria-expanded',String(roundExpanded));
    value.header.disabled=!hasProcess;
    value.header.dataset.running=String(!value.ended);
    value.header.dataset.hasProcess=String(hasProcess);
    if(first.dataset.turn)value.header.dataset.turn=first.dataset.turn;
    if(clock(value))changed=true;
    return changed;
  }
  function clock(value){
    if(!value?.header)return;
    const end=value.ended?value.end:Date.now();
    const seconds=value.start===null||end===null?null:Math.floor((end-value.start)/1000);
    const key=seconds===null?'unknown':value.ended?(value.approximate?'elapsed_estimated':'elapsed'):'processing';
    if(value.clock?.key===key&&value.clock.seconds===seconds)return false;
    value.clock={key,seconds};
    CLATI18n.bind(value.header.querySelector('.round-clock'),'textContent',()=>roundText(key,{duration:roundDuration(seconds*1000)}));
    return true;
  }

  function add(value,node){
    if(!node||node.classList.contains('compaction-disclosure'))return;
    if(!owners.has(node)){owners.set(node,value);value.nodes.push(node);}
  }
  function begin(){modelRequestPresentation.begin();scopeId=state.sessionId;live=seat('live:'+ ++serial);live.start=Date.now();live.approximate=true;tick();}
  function capture(node){if(live&&!live.ended&&!state.history.replaying&&!state.history.replayTarget){add(live,node);if(paint(live))scrollIfFollowing(true);}}
  function syncNode(node){const value=owners.get(node);if(value&&!state.history.replaying&&!state.history.replayTarget&&paint(value))scrollIfFollowing(true);}
  function finish(completed=false){
    if(!live||live.ended)return;
    live.ended=true;live.completed=Boolean(completed);live.end=Date.now();
    const changed=paint(live);stop();
    if(changed)scrollIfFollowing(true);
  }
  function replay(event,node){
    if(event.type==='compaction')return;
    const value=seat('turn:'+event.turn);add(value,node);
    if(event.type==='user_message'&&value.start===null&&event.time_ms>0){value.start=event.time_ms;value.approximate=true;}
    if(event.type==='turn_ended'){value.ended=true;value.completed=event.reason==='completed';value.end=event.time_ms>0?event.time_ms:null;}
  }
  function refresh(){for(const value of seats.values())paint(value);if(!live)live=[...seats.values()].findLast(value=>!value.ended);}
  function tick(){
    stop();
    if(live&&!live.ended&&state.connected&&context.isActive())timer=setInterval(()=>{
      if(clock(live))scrollIfFollowing(true);
    },1000);
  }
  function active(info){
    if(info&&(!live||live.ended))live=[...seats.values()].findLast(value=>!value.ended);
    if(!info){stop();return false;}
    if(timer===null)tick();
    if(!info.started||!live||live.ended||(!live.approximate&&live.start===info.started))return false;
    live.start=info.started;live.approximate=false;
    return clock(live);
  }
  function reveal(node){const value=owners.get(node);if(value&&node.classList.contains('round-process-hidden')){value.manual=true;value.stageExpanded.clear();choices.set(key(value),true);paint(value);}}
  function preference(){for(const value of seats.values()){value.manual=null;value.stageExpanded.clear();}choices.clear();refresh();}
  function scope(id){if(scopeId===id)return;scopeId=id;refresh();}
  return {reset,begin,capture,syncNode,finish,replay,refresh,stop,tick,active,reveal,preference,scope};
}
const conversationRounds=createConversationRounds();
function syncRunPresentation(info){
  const modelChanged=modelRequestPresentation.observe(info);
  const clockChanged=conversationRounds.active(info.active_run);
  // WKWebView can adjust the scroll position even if new text has the same height.
  if(modelChanged||clockChanged)scrollIfFollowing(true);
}

function conversationMapTurns(outline){
  const turns=new Map();
  for(const item of outline){
    if(!item||!Number.isSafeInteger(item.seq)||item.renderable===false||!['user','assistant'].includes(item.role))continue;
    if(item.renderable!==true&&item.role==='assistant'&&!String(item.preview||'').trim())continue;
    const id=item.turn||0,prior=turns.get(id);
    if(!prior||prior.role!=='user'&&item.role==='user')turns.set(id,item);
  }
  return [...turns.values()];
}
function renderCompactionDisclosure(event){
  const target=state.history.replayTarget||dom.transcript;
  const id=event.disclosure?.id||'seq:'+event.seq;
  const existing=[...target.querySelectorAll('.compaction-disclosure')].find(n=>n.dataset.compactionId===id);
  if(existing)return existing;
  const card=el('details','compaction-disclosure'),summary=el('summary');card.dataset.compactionId=id;
  const value=event.disclosure||{},body=el('div','compaction-disclosure-body');
  summary.append(svgIcon('collapse-all'),el('span','',()=>value.records==null?roundText('compacted'):roundText('compacted_records',{count:value.records})));card.append(summary,body);
  if(value.range)body.append(el('p','',()=>roundText('range',{start:value.range[0],end:value.range[1]})));
  if(value.estimated_tokens!=null)body.append(el('p','',()=>roundText('tokens',{count:value.estimated_tokens})));
  if(event.summary_text){body.append(el('h4','',()=>roundText('summary')));const text=el('div','rich-text');renderMarkdown(text,event.summary_text);body.append(text);}
  return appendTranscript(card);
}
function heldAssistantPreview(existing, held, turn){
  if(String(existing||'').trim())return existing;
  if(held&&Number(held.turn)===Number(turn)&&String(held.text||'').trim())return held.text;
  return '';
}
function activeMapTurn(turns, edgeTop, atLatest){
  if(!turns.length)return null;
  if(atLatest)return turns[turns.length-1].turn;
  return (turns.findLast(item=>item.top<=edgeTop)||turns[0]).turn;
}
function conversationMapActiveSeq(){
  const scroller=dom['transcript-scroll'];
  const visible=[...dom.transcript.children].filter(node=>node.dataset.turn&&node.getClientRects().length&&!node.classList.contains('round-process-hidden'));
  const atLatest=Boolean(scroller?.clientHeight)&&(scroller.scrollTop>=scroller.scrollHeight-scroller.clientHeight-1||(typeof isFollowingLatest==='function'&&isFollowingLatest()));
  const turn=activeMapTurn(visible.map(node=>({turn:node.dataset.turn,top:node.getBoundingClientRect().top})),scroller?scroller.getBoundingClientRect().top+72:0,atLatest);
  return state.history.mapItems.find(item=>String(item.turn||0)===String(turn))?.seq?.toString()||null;
}
async function refreshCompactionDisclosure(){
  const generation=state.selectionGeneration,stream=state.stream;
  const marker=el('div','compaction-disclosure',()=>roundText('compacted'));
  appendTranscript(marker); // Reserve the completion position before awaiting history.
  try{
    const page=await rpc('session.history',{before_seq:null,max_messages:50,expected_selection_generation:generation});
    if(generation!==state.selectionGeneration||stream!==state.stream)return;
    const event=(page.events||[]).findLast(event=>event.type==='compaction');if(!event)return;
    const id=event.disclosure?.id||'seq:'+event.seq;
    const existing=[...dom.transcript.querySelectorAll('[data-compaction-id]')].find(node=>node.dataset.compactionId===id);
    if(existing){marker.remove();return;}
    const card=renderCompactionDisclosure(event);card.dataset.seq=String(event.seq);marker.replaceWith(card);
  }catch(_){ /* Keep the completion label; cold replay restores disclosure metadata. */ }
}

/* 底部实时总状态：仅展示纯“人话”宏观进度，不混入原始命令/参数，并通过最小停留时间防鬼闪。 */
const ACTIVITY_MIN_DISPLAY_MS = 1200;
const ACTIVITY_RESPONSE_DEBOUNCE_MS = 260;
function activityToolCategory(name){
  const raw=String(name||'');
  if(raw==='read_file'||raw==='view_image')return 'read';
  if(raw==='search'||raw==='grep_search'||raw==='tool_output_search')return 'search';
  if(raw==='list_files')return 'list';
  if(raw==='edit_file'||raw==='write_file'||raw==='apply_patch')return 'edit';
  if(raw==='run_command'||raw==='exec_command'||raw==='write_stdin')return 'command';
  if(raw==='web_search'||raw==='web_search_prime')return 'web_search';
  if(raw==='web_fetch')return 'web_fetch';
  if(raw==='update_plan'||raw==='todo_write'||raw==='exit_plan_mode'||raw==='request_plan_mode')return 'plan';
  return 'other';
}
function compactActivityText(value,max=96){
  const clean=String(value||'').replace(/\s+/g,' ').trim();
  if(!clean)return '';
  return clean.length>max?clean.slice(0,max-1)+'…':clean;
}
function shortActivityPath(raw,max=72){
  const norm=String(raw||'').replace(/\\/g,'/').replace(/\/+$/,'').trim();
  if(!norm||norm==='.'||norm==='./')return '';
  const parts=norm.split('/').filter(Boolean);
  if(!parts.length)return '';
  const tail3=parts.length>=3?parts.slice(-3).join('/'):'';
  const tail2=parts.length>=2?parts.slice(-2).join('/'):'';
  const chosen=tail3&&tail3.length<=max?tail3:(tail2&&tail2.length<=max?tail2:parts.at(-1));
  return compactActivityText(chosen,max);
}
function parseActivityArgs(raw){
  if(!raw)return null;
  if(typeof raw==='object')return raw;
  if(typeof raw!=='string')return null;
  try{const parsed=JSON.parse(raw);return parsed&&typeof parsed==='object'?parsed:null;}catch(_){return null;}
}
function extractActivityTarget(name,rawArgs,max=96){
  const raw=String(name||'');
  if(!raw||raw.startsWith('mcp_')||raw.startsWith('mcp__')||raw.startsWith('plugin_')||raw.includes(':host:'))return '';
  const args=parseActivityArgs(rawArgs);
  if(!args)return '';
  if(['read_file','edit_file','write_file','view_image','list_files'].includes(raw)){
    return shortActivityPath(args.path||args.file_path||args.file||args.directory||args.dir||'',Math.min(max,72));
  }
  if(raw==='apply_patch'){
    const patch=String(args.patch||args.input||'');
    const match=patch.match(/\*\*\*\s+(?:Update|Add|Delete)\s+File:\s*([^\r\n]+)/);
    return match?shortActivityPath(match[1],Math.min(max,72)):'';
  }
  if(['search','grep_search','tool_output_search','web_search','web_search_prime'].includes(raw)){
    const q=compactActivityText(args.query||args.pattern||args.q||args.text||'',Math.min(max,68));
    return q?`“${q}”`:'';
  }
  if(raw==='web_fetch'){
    const urlText=String(args.url||'').trim();
    if(!urlText)return '';
    try{return compactActivityText(new URL(urlText).hostname.replace(/^www\./,''),Math.min(max,64));}catch(_){return '';}
  }
  if(raw==='run_command'||raw==='exec_command'){
    const cmd=String(args.command||args.cmd||'').split(/\r?\n/,1)[0];
    return compactActivityText(cmd,max);
  }
  if(raw==='skill')return compactActivityText(args.name||'',Math.min(max,64));
  if(raw==='update_plan'||raw==='todo_write'){
    const items=Array.isArray(args.plan)?args.plan:Array.isArray(args.todos)?args.todos:[];
    const current=items.find(item=>item?.status==='in_progress')||items[0];
    return compactActivityText(current?.step||current?.content||'',Math.min(max,68));
  }
  return '';
}
function createRunActivity(){
  let element=null,primaryNode=null;
  let displayedKey='',displayedAt=0,displayedUrgent=false,pendingView=null,dwellTimer=null,responseTimer=null;
  let customLabel=null,waiting=null;
  let phase='analyzing',stepCount=0,recentCategories=[],activeCategory=null;
  function clearTimers(){
    if(dwellTimer!==null){if(typeof clearTimeout==='function')clearTimeout(dwellTimer);dwellTimer=null;}
    if(responseTimer!==null){if(typeof clearTimeout==='function')clearTimeout(responseTimer);responseTimer=null;}
    pendingView=null;
  }
  function resetProgress(){
    clearTimers();
    phase='analyzing';stepCount=0;recentCategories=[];
    activeCategory=null;customLabel=null;waiting=null;
    displayedKey='';displayedAt=0;displayedUrgent=false;
  }
  function notifyHistory(){if(typeof syncHistoryNavigation==='function')syncHistoryNavigation();}
  function hide(){
    clearTimers();
    const removed=Boolean(element?.parentNode);
    element?.remove();
    if(removed)scrollIfFollowing(true);
    notifyHistory();
  }
  function clear(){resetProgress();hide();}
  function anchor(){return element?.parentNode===dom.transcript?element:null;}
  function summarizeCategories(){
    const cats=recentCategories.slice(-2).map(cat=>roundText('activity_cat_'+cat));
    if(!cats.length)return '';
    if(cats.length===1)return cats[0];
    return roundText('activity_join_pair',{first:cats[0],second:cats[1]});
  }
  function buildPrimary(){
    if(waiting){
      return {
        primary:()=>waiting.value,
        key:`wait:${waiting.id}:${JSON.stringify(waiting.value)}`,
        urgent:true,
      };
    }
    if(customLabel){
      return {
        primary:()=>customLabel,
        key:`custom:${JSON.stringify(customLabel)}`,
        urgent:false,
      };
    }
    if(activeCategory&&phase!=='responding'&&phase!=='retrying'){
      const cat=activeCategory;
      return {
        primary:()=>roundText('activity_doing_'+cat),
        key:`doing:${cat}`,
        urgent:false,
      };
    }
    if(phase==='responding'){
      return {primary:()=>roundText('responding'),key:'resp',urgent:false};
    }
    if(phase==='retrying'){
      return {primary:()=>roundText('activity_retrying'),key:'retry',urgent:false};
    }
    if(stepCount>0){
      return {
        primary:()=>roundText('activity_thinking_after',{summary:summarizeCategories()}),
        key:`think:${recentCategories.slice(-2).join(',')}`,
        urgent:false,
      };
    }
    return {primary:()=>roundText('activity_analyzing'),key:'analyze',urgent:false};
  }
  function recordTool(tool){
    const category=activityToolCategory(tool);
    stepCount+=1;
    recentCategories=recentCategories.filter(c=>c!==category);
    recentCategories.push(category);
    return category;
  }
  function commitView(view,now){
    if(!primaryNode)return false;
    pendingView=null;
    if(dwellTimer!==null){if(typeof clearTimeout==='function')clearTimeout(dwellTimer);dwellTimer=null;}
    if(displayedKey===view.key)return false;
    displayedKey=view.key;
    displayedAt=now;
    displayedUrgent=Boolean(view.urgent);
    CLATI18n.bind(primaryNode,'textContent',view.primary);
    return true;
  }
  function sync(now=Date.now()){
    if(!state.connected||!state.runActive||state.switching||!context.isActive()){hide();return;}
    let mutated=false;
    if(!element){
      element=el('div','run-activity');element.setAttribute('role','status');
      const icon=svgIcon('loading');icon.classList.add('run-loading');
      primaryNode=el('span','run-activity-label');
      element.append(icon,primaryNode);
      mutated=true;
    }
    element.dataset.waiting=String(waiting!==null);
    if(element.parentNode!==dom.transcript||element.nextSibling){
      dom.transcript.append(element);
      mutated=true;
    }
    const view=buildPrimary();
    if(view.key===displayedKey){
      pendingView=null;
      if(dwellTimer!==null){if(typeof clearTimeout==='function')clearTimeout(dwellTimer);dwellTimer=null;}
    }else if(!displayedKey||view.urgent||displayedUrgent){
      if(commitView(view,now))mutated=true;
    }else{
      const elapsed=now-displayedAt;
      if(elapsed>=ACTIVITY_MIN_DISPLAY_MS){
        if(commitView(view,now))mutated=true;
      }else{
        pendingView=view;
        if(dwellTimer===null&&typeof setTimeout==='function'){
          dwellTimer=setTimeout(()=>{
            dwellTimer=null;
            const next=pendingView||buildPrimary();
            if(state.connected&&state.runActive&&!state.switching&&context.isActive()&&commitView(next,Date.now())){
              scrollIfFollowing(true);
              notifyHistory();
            }
          },Math.max(16,ACTIVITY_MIN_DISPLAY_MS-elapsed));
        }
      }
    }
    if(mutated)scrollIfFollowing(true);
    notifyHistory();
  }
  function cancelResponseDebounce(){
    if(responseTimer!==null){if(typeof clearTimeout==='function')clearTimeout(responseTimer);responseTimer=null;}
  }
  function begin(){resetProgress();sync();}
  function observeReplay(event){
    if(!event||!event.type)return;
    if(event.type==='turn_ended'){resetProgress();return;}
    if(event.type==='tool_requested')recordTool(event.call?.name);
  }
  function onModelRequested(){
    cancelResponseDebounce();
    customLabel=null;
    activeCategory=null;
    phase='thinking';
    sync();
  }
  function onModelStream(inner){
    if(!inner||!inner.type)return;
    customLabel=null;
    if(inner.type==='text_delta'||inner.type==='refusal_delta'){
      // 阶段短说明通常在几十毫秒内就紧跟 tool_requested，稍作防抖避免把“正在生成答复”一闪而过。
      if(phase==='responding')return;
      if(typeof setTimeout==='function'){
        if(responseTimer===null){
          responseTimer=setTimeout(()=>{
            responseTimer=null;
            if(!activeCategory){phase='responding';sync();}
          },ACTIVITY_RESPONSE_DEBOUNCE_MS);
        }
      }else{
        activeCategory=null;phase='responding';sync();
      }
    }else if(inner.type==='reasoning_delta'||inner.type==='reasoning_summary_delta'){
      cancelResponseDebounce();
      if(!activeCategory){phase='thinking';sync();}
    }else if(inner.type==='retry_scheduled'){
      cancelResponseDebounce();
      activeCategory=null;phase='retrying';sync();
    }
  }
  function onToolRequested(call){
    cancelResponseDebounce();
    customLabel=null;
    activeCategory=recordTool(call?.name);
    phase='tool';
    sync();
  }
  function onToolStarted(event){
    cancelResponseDebounce();
    customLabel=null;
    const name=String(event?.tool||'');
    if(name)activeCategory=activityToolCategory(name);
    phase='tool';
    sync();
  }
  function onToolFinished(){
    activeCategory=null;
    if(phase==='tool')phase='thinking';
    sync();
  }
  function set(value){cancelResponseDebounce();customLabel=value;waiting=null;sync();}
  function wait(value,id){cancelResponseDebounce();waiting={value,id,key:value?.key||null};sync();}
  function resume(key,id){if(waiting&&waiting.key===key&&waiting.id===id){waiting=null;customLabel=null;sync();}}
  return {begin,observeReplay,onModelRequested,onModelStream,onToolRequested,onToolStarted,onToolFinished,set,sync,hide,clear,wait,resume,anchor};
}
const runActivity=createRunActivity();
