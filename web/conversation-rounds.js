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
  const choices=new Map();
  const key=seat=>(scopeId??'pending')+':'+(seat.nodes.find(n=>n.matches('.msg.user'))?.dataset.seq||seat.id);
  function stop(){clearInterval(timer);timer=null;}
  function reset(){modelRequestPresentation.begin();stop();seats.clear();owners=new WeakMap();live=null;scopeId=null;}
  function seat(id){
    if(!seats.has(id))seats.set(id,{id,nodes:[],start:null,end:null,ended:false,completed:false,manual:null,header:null});
    return seats.get(id);
  }
  function header(value){
    const node=el('button','round-process-heading');node.type='button';
    node.append(el('span','round-clock'),svgIcon('next'));
    node.onclick = () => preserveHistoryPosition(() => {
      value.manual = node.getAttribute('aria-expanded') !== 'true';
      choices.set(key(value), value.manual);
      paint(value);
    }, node);
    value.header=node;return node;
  }
  function paint(value){
    const nodes=value.nodes.filter(n=>dom.transcript.contains(n));if(!nodes.length)return;
    if(!value.header)header(value);
    const first=nodes[0];
    if(first.matches('.msg.user')){if(first.nextSibling!==value.header)first.after(value.header);}
    else if(first.previousSibling!==value.header)first.before(value.header);
    const manual=value.manual??choices.get(key(value));
    const expanded=!value.ended||manual===true||(manual==null&&state.processView==='expanded');
    value.header.setAttribute('aria-expanded',String(expanded));
    value.header.disabled=!value.ended;
    value.header.dataset.running=String(!value.ended);
    if(first.dataset.turn)value.header.dataset.turn=first.dataset.turn;
    const final=value.ended?nodes.findLast(n=>n.matches('.msg.assistant')&&!n.classList.contains('commentary')&&n.querySelector('.body')?.textContent.trim()):null;
    for(const node of nodes){
      // 已正常完成（completed）的轮次将自愈失败的工具卡一并收进折叠过程；
      // 权限拒绝（.is-warning）、异常中断/失败轮次与整轮终态告警继续外露。
      const recoveredToolError=value.completed&&node.matches('.tool-card.is-error:not(.is-warning)');
      const pinned=!recoveredToolError&&(node.matches('.msg.user,.is-error,.verdict,.approval-card,.question-card,.interaction-anchor,.compaction-disclosure')||node.matches('.is-warning:not([data-event=retry_scheduled])')||node.querySelector('.is-error,.is-warning'));
      const hiding=!expanded&&!pinned&&node!==final;
      if(hiding&&node.contains(document.activeElement))value.header.focus({preventScroll:true});
      node.classList.toggle('round-process-hidden',hiding);
      node.classList.toggle('round-final-answer',node===final);
      if(!expanded&&node===final&&node.querySelector('.reasoning')?.contains(document.activeElement))value.header.focus({preventScroll:true});
      node.classList.toggle('round-hide-reasoning',!expanded&&node===final);
    }
    clock(value);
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
  function capture(node){if(live&&!live.ended&&!state.history.replaying&&!state.history.replayTarget){add(live,node);if(!live.header)paint(live);}}
  function finish(completed=false){
    if(!live||live.ended)return;
    live.ended=true;live.completed=Boolean(completed);live.end=Date.now();paint(live);stop();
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
  function reveal(node){const value=owners.get(node);if(value&&node.classList.contains('round-process-hidden')){value.manual=true;choices.set(key(value),true);paint(value);}}
  function preference(){for(const value of seats.values())value.manual=null;choices.clear();refresh();}
  function scope(id){scopeId=id;refresh();}
  return {reset,begin,capture,finish,replay,refresh,stop,tick,active,reveal,preference,scope};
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

/* One live status label, independent of recorded reasoning and message bodies. */
function createRunActivity(){
  let element=null,label=null,signature='',waiting=null;
  function hide(){element?.remove();syncHistoryNavigation();}
  function clear(){hide();label=null;signature='';waiting=null;}
  function sync(){
    syncHistoryNavigation();
    if(!state.connected||!state.runActive||state.switching||!context.isActive()){hide();return;}
    if(!element){
      element=el('div','run-activity');element.setAttribute('role','status');
      element.append(svgIcon('loading'),el('span','run-activity-label'));
      element.firstChild.classList.add('run-loading');
    }
    element.dataset.waiting=String(waiting!==null);
    if(!label)label=CLATI18n.msg('web.running');
    if(element.parentNode!==dom.transcript||element.nextSibling)dom.transcript.append(element);
    const next=JSON.stringify(label);
    if(next!==signature){signature=next;const text=label;CLATI18n.bind(element.querySelector('span'),'textContent',()=>text);}
  }
  function set(value){label=value;waiting=null;sync();}
  function wait(value,id){label=value;waiting=id;sync();}
  function resume(key,id){if(label?.key===key&&waiting===id)set(CLATI18n.msg('web.running'));}
  return {set,sync,hide,clear,wait,resume};
}
const runActivity=createRunActivity();
