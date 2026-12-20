/* List/detail rendering and forms; all mutations go through the workflow controller. */
function renderWorkflowView(view) {
  const {value,list,detail}=view;if(!value||view.editing)return;
  if(!view.selection)view.selection=value.documents.length?'plan:'+value.documents.at(-1).id+':'+value.documents.at(-1).revision:'goal';
  const top=list.scrollTop,read=detail.scrollTop;list.replaceChildren();detail.replaceChildren();
  list.append(el('h3','',()=>workflowText('plans')), el('p','picker-hint',()=>workflowPlanStatus(value)));
  for(const doc of [...value.documents].reverse()){
    const key='plan:'+doc.id+':'+doc.revision;list.append(navigationRow({title:doc.title,meta:()=>CLATI18n.msg('workflow.plan_revision',{revision:doc.revision,status:workflowText(doc.approved?'approved':'draft')}),icon:'plan',selected:view.selection===key,action:()=>view.select(key)}));
  }
  if(!value.documents.length)list.append(el('p','picker-hint',()=>workflowText('no_plans')));
  list.append(el('h3','',()=>workflowText('goals')), workflowGoalRow(view, value));
  list.append(el('h3','',()=>workflowText('todos')));
  for(const [index,todo]of value.todos.entries()){
    list.append(navigationRow({title:todo.content,meta:()=>workflowText('todo_'+todo.status),icon:'task-list',selected:view.selection==='todo:'+index,action:()=>view.select('todo:'+index)}));
  }
  if(value.task)list.append(navigationRow({title:value.task.objective,meta:()=>CLATI18n.msg('extension.builtin.task.name'),icon:'task-list',selected:view.selection==='task',action:()=>view.select('task')}));
  if(view.selection==='task'&&value.task){
    detail.append(el('h2','',()=>value.task.objective),el('p','',()=>value.task.progress.summary));
    if(!builtinEnabled(value,'builtin.task'))detail.append(el('p','picker-hint',()=>CLATI18n.msg('extension.retained_task')));
    const original=el('details');original.append(el('summary','',()=>CLATI18n.msg('dev.technical_details')),el('pre','review-diff',()=>JSON.stringify(value.task,null,2)));detail.append(original);
  }else if(view.selection.startsWith('plan:'))renderWorkflowPlan(view,value.documents.find(doc=>view.selection==='plan:'+doc.id+':'+doc.revision));
  else if(view.selection.startsWith('todo:')){
    const todo=value.todos[Number(view.selection.split(':')[1])];
    if(todo)detail.append(el('h2','',()=>todo.content),el('p','',()=>CLATI18n.msg('workflow.todo_status',{status:CLATI18n.msg('workflow.todo_'+todo.status)})));
  }else renderWorkflowGoal(view,value.goal?.goal);
  list.scrollTop=top;detail.scrollTop=read;
}
function workflowViewButton(view,key,run,disabled=false){
  const node=el('button','ghost',()=>workflowText(key));node.type='button';node.disabled=disabled;node.onclick=run;return node;
}
function planExecution(doc) {
  const target = doc.continue_goal;
  return target ? {
    key:'run_existing_goal_from_plan',
    intent:{action:'approve_for_goal',plan:doc.id,revision:doc.revision,goal:target.id,goal_revision:target.revision},
  } : {
    key:'run_new_goal_from_plan',
    intent:{action:'approve',plan:doc.id,revision:doc.revision,execute:true},
  };
}

function renderWorkflowPlan(view,doc){
  if(!doc){view.selection=null;return;}
  const {value,detail}=view,text=el('div','rich-text');renderMarkdown(text,doc.text);
  const actions=el('div','file-range'),latest=!value.documents.some(other=>other.id===doc.id&&other.revision>doc.revision);
  const reviewing=value.review?.id===doc.id&&value.review?.revision===doc.revision,ready=doc.projection_ready!==false;
  const execution=planExecution(doc);
  const execute=workflowViewButton(view,execution.key,()=>view.act(execution.intent),!ready||!latest||Boolean(value.handoff)||value.busy&&!reviewing);
  execute.dataset.action=execution.intent.action;
  if(doc.continue_goal) execute.title=doc.continue_goal.objective;
  actions.append(execute,
    workflowViewButton(view,'approve_exit_plan',()=>view.act({action:'approve',plan:doc.id,revision:doc.revision,execute:false}),!ready||doc.approved||!latest||value.busy&&!reviewing),
    workflowViewButton(view,'revise',async()=>{if(await view.act({action:'revise',plan:doc.id,revision:doc.revision})){workbenchShell.chat();dom.prompt.focus();}},value.busy&&!reviewing));
  if(!builtinEnabled(value,'builtin.plan_mode')){
    for(const button of actions.querySelectorAll('button'))disableBuiltin(button,value,'builtin.plan_mode');
    detail.append(el('p','picker-hint',()=>retainedPlan(value)?CLATI18n.msg('extension.retained_plan'):builtinReason(value,'builtin.plan_mode')));
  }else if(!ready)detail.append(el('p','error',()=>workflowText('projection_unavailable')));
  if(builtinEnabled(value,'builtin.plan_mode')&&!builtinEnabled(value,'builtin.goal')){
    disableBuiltin(actions.firstElementChild,value,'builtin.goal');
    detail.append(el('p','picker-hint',()=>builtinReason(value,'builtin.goal')));
  }
  detail.append(el('h2','',()=>doc.title),el('p','picker-hint',()=>CLATI18n.msg('workflow.plan_revision',{revision:doc.revision,status:workflowText(doc.approved?'approved':'draft')})),actions,text);
}
function renderWorkflowGoal(view,goal){
  const {value,detail}=view;
  if(!goal){
    const overview=navigationOverview({title:()=>workflowText('no_goal'),description:()=>workflowText('no_plans'),icon:'plan'});
    const help = builtinEnabled(value,'builtin.goal') ? ()=>workflowText('goal_composer_help') : ()=>builtinReason(value,'builtin.goal');
    overview.append(el('p','picker-hint',help));
    detail.append(overview);return;
  }
  detail.append(el('h2','workflow-objective',()=>goal.objective),el('p','workflow-goal-state',()=>workflowGoalStatus(value)));
  const action=verb=>view.act({action:'goal',verb,id:goal.id,revision:goal.revision,summary:null}),actions=el('div','file-range');
  if(goal.phase!=='complete')actions.append(
    workflowViewButton(view,'continue_goal',()=>action('start'),value.plan_mode||value.busy||Boolean(value.handoff)),
    workflowViewButton(view,'pause_goal',()=>action('pause'),!value.goal.armed&&!value.busy),
    workflowViewButton(view,'accept_goal',()=>action('complete'),value.busy),
    workflowViewButton(view,'feedback_continue',()=>renderWorkflowGoalFeedback(view,goal),value.busy||value.plan_mode),
    workflowViewButton(view,'end_goal',()=>action('clear'),value.busy));
  if(!builtinEnabled(value,'builtin.goal')){
    for(const button of actions.querySelectorAll('button'))disableBuiltin(button,value,'builtin.goal');
    detail.append(el('p','picker-hint',()=>builtinReason(value,'builtin.goal')));
  }
  detail.append(actions);
  renderGoalHandoff(view, goal);
  if(goal.lastResult) renderWorkflowGoalResult(detail, goal.lastResult);
  if(goal.blockedReason)detail.append(el('p','picker-hint',()=>goal.blockedReason.code==='awaiting-user-acceptance'?workflowText('acceptance_help'):goal.blockedReason.message));
  const linked=value.documents.findLast(doc=>doc.goal_id===goal.id);
  if(linked)detail.append(workflowViewButton(view,'view_plan',()=>view.select('plan:'+linked.id+':'+linked.revision)));
  detail.append(el('p','picker-hint',()=>CLATI18n.msg('workflow.goal_progress',{rounds:goal.roundsStarted,tokens:goal.tokensUsed})));
}
// Persisted when acceptance has no typed summary. Translate this sentence only.
const WORKFLOW_ACCEPTED_RESULT = 'Accepted by user';
function renderWorkflowGoalResult(detail, text) {
  const result = el('div', 'rich-text workflow-result');
  if (text === WORKFLOW_ACCEPTED_RESULT) result.append(el('p', '', () => workflowText('accepted_by_user')));
  else renderMarkdown(result, text);
  detail.append(el('h3', 'workflow-result-heading', () => workflowText('latest_result')), result);
}
function renderWorkflowGoalFeedback(view,goal){
  view.editing=true;const form=el('form','workflow-goal-form'),input=el('textarea','');input.rows=4;
  const label=()=>workflowText('feedback_prompt');CLATI18n.attribute(input,'aria-label',label);
  const submit=workflowViewButton(view,'feedback_continue',()=>{});submit.type='submit';
  form.append(el('label','',label),input,el('p','picker-hint',()=>workflowText('acceptance_help')),submit);
  if(!builtinEnabled(view.value,'builtin.goal')){disableBuiltin(submit,view.value,'builtin.goal');form.append(el('p','picker-hint',()=>builtinReason(view.value,'builtin.goal')));}
  if(retainedPlan(view.value)){disableBuiltin(submit,view.value,'builtin.plan_mode');form.append(el('p','picker-hint',()=>CLATI18n.msg('extension.retained_plan')));}
  view.detail.replaceChildren(form);view.page.dataset.detail='true';input.focus();
  form.onsubmit=async event=>{
    event.preventDefault();if(submit.disabled||!input.value.trim())return;submit.disabled=true;
    const token=view.intent,session=state.sessionId;
    const intent={action:'goal',verb:'feedback',id:goal.id,revision:goal.revision,summary:input.value.trim()};
    const done=await view.act(intent);
    if(token!==view.intent||session!==state.sessionId||!view.detail.contains(form))return;
    if(done){view.editing=false;renderWorkflowView(view);}else submit.disabled=retainedPlan(view.value)||!builtinEnabled(view.value,'builtin.goal');
  };
}

const goalAllowanceVendor = {
  deepseek:'DeepSeek', glm:'GLM Coding Plan', kimi:'Kimi Coding Plan',
  minimax:'MiniMax M Plan', opencode:'OpenCode Go', qianwen:'Qwen Token Plan', bailian:'Alibaba Cloud', tencent:'Tencent TokenHub',
  volcengine:'VA Token Plan (Coding)', 'volcengine-agent':'VA Token Plan (Agent)',
};
function handoffModelProvider(model) {
  return model.entry === 'zai' ? 'Z.ai' : model.entry === 'bigmodel' ? 'BigModel' : goalAllowanceVendor[model.provider];
}
function handoffModelLabel(model) {
  const base = [model.name, handoffModelProvider(model)].filter(Boolean).join(' · ');
  return model.allowanceSupported === false
    ? `${base} (${workflowText('handoff_no_allowance_badge')})`
    : base;
}

function handoffSettingsSummaryText(settings) {
  const profiles = settings?.profiles || [];
  if (!profiles.length) return workflowText('handoff_settings_empty');
  const useGoal = settings?.useForGoal !== false;
  const useFailover = Boolean(settings?.useForFailover);
  if (useGoal && useFailover) {
    return CLATI18n.msg('workflow.handoff_settings_summary_both', {count:profiles.length, percent:settings.threshold});
  }
  if (useGoal) {
    return CLATI18n.msg('workflow.handoff_settings_summary', {count:profiles.length, percent:settings.threshold});
  }
  if (useFailover) {
    return CLATI18n.msg('workflow.handoff_settings_summary_failover', {count:profiles.length});
  }
  return CLATI18n.msg('workflow.handoff_settings_summary_paused', {count:profiles.length});
}

let handoffSettingsGeneration = 0;
function renderGoalHandoffSettings({models, settings}) {
  const summary = document.getElementById('goal-handoff-settings-summary');
  const order = document.getElementById('goal-handoff-settings-order');
  const label = id => {
    const model = models.find(model => model.id === id);
    return model ? handoffModelLabel(model) : id.replace(/^(profile|preset):/, '');
  };
  const profiles = settings?.profiles || [];
  CLATI18n.bind(summary, 'textContent', () => handoffSettingsSummaryText(settings));
  order.replaceChildren(...profiles.map(id => el('li', '', label(id))));
  order.hidden = profiles.length === 0;
  const button = document.getElementById('goal-handoff-settings');
  CLATI18n.bind(button, 'textContent', () => workflowText(profiles.length ? 'handoff_edit_saved' : 'handoff_edit'));
}

async function refreshGoalHandoffSettings() {
  const generation = ++handoffSettingsGeneration;
  const errorLine = document.getElementById('goal-handoff-settings-error');
  try {
    const value = await rpc('model.handoff.get', {});
    if (generation === handoffSettingsGeneration) renderGoalHandoffSettings(value);
  } catch (error) {
    if (generation === handoffSettingsGeneration) CLATI18n.bind(errorLine, 'textContent', () => error.message);
  }
}

async function editGoalHandoffSettings() {
  const button = document.getElementById('goal-handoff-settings');
  const errorLine = document.getElementById('goal-handoff-settings-error');
  button.disabled = true;
  document.getElementById('goal-handoff-settings-status').hidden = true;
  CLATI18n.bind(errorLine, 'textContent', () => '');
  try {
    const value = await rpc('model.handoff.get', {});
    if (!pageIsOpen(dom['settings-dialog']) || !button.getClientRects().length) return;
    const result = await configureGoalHandoff(value);
    if (result === undefined) return;
    await rpc('model.handoff.set', {settings:result});
    ++handoffSettingsGeneration;
    renderGoalHandoffSettings({...value, settings:result});
    document.getElementById('goal-handoff-settings-status').hidden = false;
  } catch (error) {
    CLATI18n.bind(errorLine, 'textContent', () => error.message);
  } finally {
    button.disabled = false;
  }
}

function configureGoalHandoff({models, settings}) {
  const available = new Map(models.map(model => [model.id, model]));
  const profiles = [...(settings?.profiles || [])];
  const label = id => {
    const model = available.get(id);
    return model ? handoffModelLabel(model) : CLATI18n.msg('workflow.handoff_missing_model', {model:id.replace(/^(profile|preset):/, '')});
  };
  const form = el('div', 'workflow-goal-form handoff-editor');
  const makeLabel = (key, control) => {
    const label = el('label', '', () => workflowText(key));
    label.append(control);
    return label;
  };
  const makeCheck = (titleKey, helpKey, checked) => {
    const box = el('input');
    box.type = 'checkbox';
    box.checked = checked;
    const text = el('span');
    text.append(el('strong', '', () => workflowText(titleKey)), el('small', '', () => workflowText(helpKey)));
    const row = el('label', 'handoff-purpose-option');
    row.append(box, text);
    return {row, box};
  };
  const useGoal = makeCheck('handoff_use_goal', 'handoff_use_goal_help', settings?.useForGoal !== false);
  const useFailover = makeCheck('handoff_use_failover', 'handoff_use_failover_help', Boolean(settings?.useForFailover));
  const purposes = el('fieldset', 'handoff-purpose-options');
  purposes.append(el('legend', '', () => workflowText('handoff_purposes')), useGoal.row, useFailover.row);
  const validationError = el('p', 'error');
  validationError.hidden = true;
  const threshold = el('input');
  threshold.type = 'number';
  threshold.min = 1;
  threshold.max = 99;
  threshold.required = true;
  threshold.value = settings?.threshold ?? 10;
  const note = el('textarea');
  note.rows = 2;
  note.maxLength = 4000;
  note.value = settings?.note || '';
  const syncGoalFields = () => {
    threshold.disabled = note.disabled = !useGoal.box.checked;
  };
  syncGoalFields();
  const list = el('ol', 'workflow-handoff-queue');
  const picker = el('select');
  const add = el('button', 'secondary handoff-add');
  add.type = 'button';
  add.append(svgIcon('plus'), el('span', '', () => workflowText('handoff_add')));
  const empty = el('p', 'handoff-queue-empty', () => workflowText('handoff_empty_queue'));
  add.onclick = () => {
    if (!picker.value) return;
    profiles.push(picker.value);
    renderQueue();
  };
  function renderQueue() {
    list.replaceChildren();
    empty.hidden = profiles.length > 0;
    list.hidden = profiles.length === 0;
    profiles.forEach((name, index) => {
      const row = el('li');
      const model = available.get(name);
      const copy = el('div', 'handoff-queue-copy');
      copy.append(el('strong', '', () => model?.name ?? label(name)));
      if (model) copy.append(el('small', '', () => handoffModelProvider(model)));
      const move = (offset) => {
        const target = index + offset;
        [profiles[index], profiles[target]] = [profiles[target], profiles[index]];
        renderQueue();
        const buttons = list.children[target]?.querySelectorAll('button');
        const preferred = buttons?.[offset < 0 ? 0 : 1];
        if (preferred && !preferred.disabled) preferred.focus();
        else list.children[target]?.querySelector('button:not(:disabled)')?.focus();
      };
      const up = navigationIcon(() => workflowText('handoff_up'), 'arrow-up', () => move(-1));
      const down = navigationIcon(() => workflowText('handoff_down'), 'arrow-down', () => move(1));
      const remove = navigationIcon(() => workflowText('handoff_remove'), 'close', () => {
        profiles.splice(index, 1);
        renderQueue();
        picker.focus();
      });
      up.disabled = index === 0;
      down.disabled = index === profiles.length - 1;
      const actions = el('div', 'handoff-queue-actions');
      actions.append(up, down, remove);
      row.append(el('span', 'handoff-queue-number', String(index + 1)), copy, actions);
      list.append(row);
    });
    picker.replaceChildren();
    const candidates = models.filter(model =>
      !profiles.includes(model.id) && (useFailover.box.checked || model.allowanceSupported !== false));
    for (const model of candidates) {
      const option = el('option', '', () => handoffModelLabel(model));
      option.value = model.id;
      picker.append(option);
    }
    picker.disabled = add.disabled = picker.options.length === 0;
  }
  useGoal.box.onchange = () => {
    syncGoalFields();
    validationError.hidden = true;
  };
  useFailover.box.onchange = () => {
    validationError.hidden = true;
    renderQueue();
  };
  renderQueue();
  const controls = el('div', 'handoff-picker-row');
  controls.append(makeLabel('handoff_candidates', picker), add);
  const queue = el('div', 'handoff-queue');
  queue.append(el('h3', '', () => workflowText('handoff_order')), list, empty);
  form.append(el('p', 'picker-hint', () => workflowText(models.length ? 'handoff_settings_help' : 'handoff_no_models')),
    purposes, controls, queue, makeLabel('handoff_threshold', threshold), makeLabel('handoff_note', note), validationError);
  return CLATDialog.edit(() => workflowText('handoff_models'), form, () => {
    if (useGoal.box.checked && !threshold.reportValidity()) return undefined;
    if (profiles.length && useGoal.box.checked && !useFailover.box.checked && profiles.some(id => available.get(id)?.allowanceSupported === false)) {
      validationError.hidden = false;
      CLATI18n.bind(validationError, 'textContent', () => workflowText('handoff_requires_allowance'));
      return undefined;
    }
    validationError.hidden = true;
    return profiles.length ? {
      profiles:[...profiles],
      threshold:threshold.valueAsNumber || 10,
      note:note.value,
      useForGoal:useGoal.box.checked,
      useForFailover:useFailover.box.checked,
    } : null;
  });
}

const activationText = (key, args = {}) => CLATI18n.msg('activation.' + key, args);
function activationVendorLabel(vendor) {
  if (vendor.entry === 'bigmodel') return `${vendor.vendor} · BigModel`;
  if (vendor.entry === 'zai') return `${vendor.vendor} · Z.ai`;
  if (vendor.entry === 'cn') return `${vendor.vendor} · api.minimax.cn`;
  if (vendor.entry === 'io') return `${vendor.vendor} · api.minimax.io`;
  if (vendor.entry === 'coding') return `${vendor.vendor} · Coding`;
  if (vendor.entry === 'agent') return `${vendor.vendor} · Agent`;
  return vendor.vendor;
}
function activationVendorStatusText(vendor, mode) {
  const status = vendor.status || {};
  if (status.last_outcome === 'activated' && status.last_activated_at) {
    const time = new Date(status.last_activated_at).toLocaleTimeString([], {hour:'2-digit', minute:'2-digit'});
    return activationText('status_activated', {time});
  }
  if (status.last_outcome === 'skipped_active') return activationText('status_skipped');
  if (status.last_outcome === 'failed') return activationText('status_failed');
  if (mode === 'auto' && vendor.quota_auth && !vendor.quota_ready) return activationText('status_needs_auth');
  return '';
}

let activationSettingsGeneration = 0;
function renderModelActivationSettings({settings, vendors}) {
  const summary = document.getElementById('model-activation-settings-summary');
  const list = document.getElementById('model-activation-settings-vendors');
  const button = document.getElementById('model-activation-settings');
  if (!summary || !list || !button) return;
  const mode = settings?.mode || 'off';
  const interval = settings?.interval_hours || 1;
  const selectedIds = settings?.vendors || [];
  const byId = new Map((vendors || []).map(v => [v.id, v]));
  CLATI18n.bind(summary, 'textContent', () => {
    if (mode === 'auto') return activationText('summary_auto', {count: selectedIds.length});
    if (mode === 'scheduled') return activationText('summary_scheduled', {count: selectedIds.length, hours: interval});
    return activationText('summary_off');
  });
  list.replaceChildren(...selectedIds.map(id => {
    const vendor = byId.get(id);
    const item = el('li');
    const title = vendor ? activationVendorLabel(vendor) : id;
    item.append(el('span', '', title));
    if (vendor) {
      item.append(el('small', '', () => {
        const parts = [activationText('auto_model', {model: vendor.model})];
        const statusText = activationVendorStatusText(vendor, mode);
        if (statusText) parts.push(statusText);
        return parts.join(' · ');
      }));
    }
    return item;
  }));
  list.hidden = mode === 'off' || selectedIds.length === 0;
  CLATI18n.bind(button, 'textContent', () => activationText(mode === 'off' ? 'configure' : 'edit'));
}

async function refreshModelActivationSettings() {
  const generation = ++activationSettingsGeneration;
  const errorLine = document.getElementById('model-activation-settings-error');
  try {
    const value = await rpc('model.activation.get', {});
    if (generation === activationSettingsGeneration) renderModelActivationSettings(value);
  } catch (error) {
    if (generation === activationSettingsGeneration && errorLine) CLATI18n.bind(errorLine, 'textContent', () => error.message);
  }
}

async function editModelActivationSettings() {
  const button = document.getElementById('model-activation-settings');
  const errorLine = document.getElementById('model-activation-settings-error');
  const statusLine = document.getElementById('model-activation-settings-status');
  button.disabled = true;
  if (statusLine) statusLine.hidden = true;
  if (errorLine) CLATI18n.bind(errorLine, 'textContent', () => '');
  try {
    const value = await rpc('model.activation.get', {});
    if (!pageIsOpen(dom['settings-dialog']) || !button.getClientRects().length) return;
    await configureModelActivation(value);
  } catch (error) {
    if (errorLine) CLATI18n.bind(errorLine, 'textContent', () => error.message);
  } finally {
    button.disabled = false;
  }
}

function configureModelActivation({settings, vendors}) {
  const form = el('div', 'activation-editor');
  let mode = settings?.mode || 'off';
  let intervalHours = [1, 2, 3, 4].includes(settings?.interval_hours) ? settings.interval_hours : 1;
  const selected = new Set(settings?.vendors || []);
  const validation = el('p', 'error activation-live-status');
  validation.setAttribute('role', 'alert');
  const savedNote = el('p', 'settings-note activation-live-status');
  savedNote.setAttribute('role', 'status');

  let saving = false;
  let queued = false;
  let editGeneration = 0;

  async function persistLive() {
    if (saving) { queued = true; return; }
    saving = true;
    try {
      do {
        queued = false;
        const generationAtSend = editGeneration;
        const chosen = (vendors || []).filter(v => selected.has(v.id)).map(v => v.id);
        if (mode !== 'off') {
          if (chosen.length === 0) {
            CLATI18n.bind(savedNote, 'textContent', () => '');
            CLATI18n.bind(validation, 'textContent', () => activationText('empty_vendors'));
            break;
          }
          const unconfigured = chosen.some(id => !(vendors || []).find(v => v.id === id)?.configured);
          if (unconfigured) {
            CLATI18n.bind(savedNote, 'textContent', () => '');
            CLATI18n.bind(validation, 'textContent', () => activationText('unconfigured_vendor'));
            break;
          }
        }
        const payload = { mode, interval_hours: intervalHours, vendors: chosen };
        CLATI18n.bind(validation, 'textContent', () => '');
        try {
          await rpc('model.activation.set', {settings: payload});
          ++activationSettingsGeneration;
          renderModelActivationSettings({settings: payload, vendors});
          if (generationAtSend === editGeneration) {
            CLATI18n.bind(savedNote, 'textContent', () => activationText('saved'));
          }
        } catch (error) {
          if (generationAtSend === editGeneration && !queued) {
            CLATI18n.bind(savedNote, 'textContent', () => '');
            CLATI18n.bind(validation, 'textContent', () => error.message);
            break;
          }
        }
      } while (queued);
    } finally {
      saving = false;
    }
  }

  const triggerSave = () => {
    editGeneration++;
    void persistLive();
  };

  const modeFieldset = el('fieldset');
  modeFieldset.append(el('legend', '', () => activationText('mode_legend')));
  const modeList = el('div', 'activation-option-list');
  const intervalRow = el('label', 'activation-interval-row');
  const intervalSelect = el('select');
  intervalSelect.id = 'activation-interval-hours';
  for (const hours of [1, 2, 3, 4]) {
    const opt = el('option', '', () => activationText(`interval_${hours}h`));
    opt.value = String(hours);
    intervalSelect.append(opt);
  }
  intervalSelect.value = String(intervalHours);
  intervalSelect.onchange = () => {
    intervalHours = Number(intervalSelect.value);
    triggerSave();
  };
  intervalRow.append(el('span', '', () => activationText('interval_label')), intervalSelect);

  const syncVisibility = () => {
    intervalRow.hidden = mode !== 'scheduled';
  };
  for (const choice of ['off', 'auto', 'scheduled']) {
    const row = el('label', 'activation-option-row');
    const radio = el('input');
    radio.type = 'radio';
    radio.name = 'activation-mode';
    radio.value = choice;
    radio.checked = mode === choice;
    radio.onchange = () => {
      if (!radio.checked) return;
      mode = choice;
      syncVisibility();
      triggerSave();
    };
    const copy = el('span');
    copy.append(
      el('strong', '', () => activationText(`mode_${choice}`)),
      el('small', '', () => activationText(`mode_${choice}_desc`)),
    );
    row.append(radio, copy);
    modeList.append(row);
  }
  modeFieldset.append(modeList);
  syncVisibility();

  const vendorFieldset = el('fieldset');
  vendorFieldset.append(
    el('legend', '', () => activationText('vendors_legend')),
    el('p', 'picker-hint', () => activationText('vendors_help')),
  );
  const vendorList = el('div', 'activation-option-list');
  for (const vendor of vendors || []) {
    const row = el('label', 'activation-option-row' + (vendor.configured ? '' : ' is-disabled'));
    const checkbox = el('input');
    checkbox.type = 'checkbox';
    checkbox.value = vendor.id;
    checkbox.checked = selected.has(vendor.id);
    checkbox.disabled = !vendor.configured && !selected.has(vendor.id);
    checkbox.onchange = () => {
      if (checkbox.checked) selected.add(vendor.id);
      else selected.delete(vendor.id);
      triggerSave();
    };
    const copy = el('span');
    copy.append(el('strong', '', activationVendorLabel(vendor)));
    copy.append(el('small', '', () => {
      const parts = [activationText('auto_model', {model: vendor.model})];
      if (!vendor.configured) parts.push(activationText('vendor_unconfigured'));
      else if (vendor.quota_auth && !vendor.quota_ready) parts.push(activationText('vendor_needs_auth'));
      return parts.join(' · ');
    }));
    row.append(checkbox, copy);
    vendorList.append(row);
  }
  vendorFieldset.append(vendorList);
  form.append(modeFieldset, intervalRow, vendorFieldset, validation, savedNote);

  return CLATDialog.panel(() => activationText('title'), form);
}

function workflowGoalRow(view, value) {
  const goal = value.goal?.goal;
  const row = el('div', 'workflow-goal-list-row');
  row.dataset.selected = String(view.selection === 'goal');
  row.append(navigationRow({
    title:() => goal?.objective || workflowText('no_goal'),
    meta:() => workflowGoalStatus(value), icon:'check',
    selected:view.selection === 'goal', action:() => view.select('goal'),
  }));
  if (goal && goal.phase !== 'complete' && builtinEnabled(value, 'builtin.goal')) {
    const button = navigationIcon(() => workflowText(goal.handoff ? 'handoff_status_on' : 'handoff_status_off'),
      goal.handoff ? 'handoff' : 'handoff-off',
      () => void chooseGoalHandoff(goal.id, {
        visible: () => toolViewIsOpen(view.page),
        report: error => CLATI18n.bind(view.status, 'textContent', () => error.message),
      }));
    button.dataset.action = 'goal-handoff';
    button.dataset.configured = String(Boolean(goal.handoff));
    button.setAttribute('aria-haspopup', 'dialog');
    row.append(button);
  }
  return row;
}

function goalHandoffActions({locked, canPause, settings, handoff, busy, switching, goalEnabled = true}) {
  const actions = [];
  if (locked && canPause) actions.push('pause');
  if (!locked && settings && goalEnabled && !handoff) actions.push('apply');
  if (handoff && !busy && !switching) actions.push('remove');
  actions.push('settings');
  return actions;
}
function goalHandoffAcceptLabel(action) {
  if (action === 'pause') return workflowText('pause_goal');
  if (action === 'settings') return workflowText('handoff_open_settings');
  if (action === 'remove') return workflowText('handoff_stop');
  return workflowText('handoff_start');
}
function goalHandoffHint(action, locked, canPause, goalEnabled = true) {
  if (action === 'apply') return workflowText('handoff_consent');
  if (action === 'remove') return workflowText('handoff_disable_help');
  if (action === 'pause' || locked) return workflowText(canPause ? 'handoff_pause_required' : 'handoff_wait_required');
  if (!goalEnabled) return workflowText('handoff_goal_disabled_hint');
  return workflowText('handoff_settings_help');
}
async function chooseGoalHandoff(goalId, {visible, report}) {
  const owner = [state.sessionId, state.selectionGeneration, state.stream];
  const current = () => owner[0] === state.sessionId && owner[1] === state.selectionGeneration &&
    owner[2] === state.stream && visible();
  try {
    const [{models, settings}, value] = await Promise.all([
      rpc('model.handoff.get', {}), rpc('workflow.details', {}),
    ]);
    const goal = value.goal?.goal;
    if (!current() || goal?.id !== goalId || goal.phase === 'complete') return;
    const locked = value.busy || value.goal.armed || value.handoff;
    const canPause = goal.phase === 'active' && value.goal.armed;
    const dialog = el('div', 'workflow-goal-form');
    const labels = new Map(models.map(model => [model.id, handoffModelLabel(model)]));
    const order = settings?.profiles.map(id => labels.get(id) || id.replace(/^(profile|preset):/, '')) || [];
    const select = el('select');
    const choiceKey = {pause:'pause_goal', apply:'handoff_use_settings', remove:'handoff_disable_goal', settings:'handoff_open_settings'};
    const goalEnabled = !settings || settings.useForGoal !== false;
    for (const id of goalHandoffActions({
      locked, canPause, settings: Boolean(settings), handoff: Boolean(goal.handoff),
      busy: value.busy, switching: Boolean(value.handoff), goalEnabled,
    })) {
      const option = el('option', '', () => workflowText(choiceKey[id]));
      option.value = id;
      select.append(option);
    }
    const label = el('label', '', () => workflowText('handoff_action'));
    label.append(select);
    const hint = el('p', 'picker-hint');
    const renderHint = () => CLATI18n.bind(hint, 'textContent', () => goalHandoffHint(select.value, locked, canPause, goalEnabled));
    select.onchange = renderHint;
    renderHint();
    dialog.append(label, hint);
    if (order.length) dialog.append(el('p', '', order.join(' → ')),
      el('p', 'picker-hint', () => CLATI18n.msg('workflow.handoff_saved_threshold', {percent:settings.threshold})));
    if (goal.handoff) {
      const queue = goal.handoff;
      const active = queue.routes[queue.position].model;
      dialog.prepend(el('p', 'handoff-active-model', () => CLATI18n.msg('workflow.handoff_current', {model:active})));
    }
    const result = await CLATDialog.edit(() => workflowText('handoff_models'), dialog, () => select.value,
      () => goalHandoffAcceptLabel(select.value));
    if (!result || !current()) return;
    if (result === 'settings') { openSettings('utility'); return; }
    const target = {id:goal.id, revision:goal.revision};
    if (result === 'pause') {
      await sendWorkflowIntent({...target,action:'goal',verb:'pause',summary:null}, value);
      return;
    }
    const handoff = result === 'apply' ? settings : null;
    await sendWorkflowIntent({...target,action:'configure_goal_handoff',handoff}, value);
  } catch (error) {
    if (current()) report(error);
  }
}

function renderGoalHandoff(view, goal) {
  const queue = goal.handoff;
  if (queue) {
    const current = queue.routes[queue.position].model;
    const remaining = queue.routes.slice(queue.position + 1).map(route => route.profile || route.model).join(' → ');
    view.detail.append(el('p', 'picker-hint', () => CLATI18n.msg('workflow.handoff_current', {model:current})));
    if (remaining) view.detail.append(el('p', 'picker-hint', () => CLATI18n.msg('workflow.handoff_remaining', {models:remaining})));
  }
  for (const entry of goal.handoffRecords || []) {
    view.detail.append(goalHandoffRecord(entry));
  }

}

function goalHandoffRecord(entry) {
  const result = el('details', 'workflow-handoff-record');
  result.append(el('summary', '', () => entry.to
    ? CLATI18n.msg('workflow.handoff_transferred', {from:entry.from, to:entry.to})
    : CLATI18n.msg('workflow.handoff_paused', {from:entry.from})));
  result.append(el('p', '', () => entry.allowance
    ? CLATI18n.msg(entry.allowance.currency ? 'workflow.handoff_balance' : entry.allowance.windowHours ? 'workflow.handoff_window_low' : 'workflow.handoff_low', {
      percent:entry.allowance.remaining, hours:entry.allowance.windowHours, currency:entry.allowance.currency
    })
    : workflowText('handoff_exhausted')));
  if (entry.summary) result.append(el('p', '', entry.summary));
  for (const [model, code] of entry.skipped) {
    result.append(el('p', '', () => CLATI18n.msg('workflow.handoff_skipped', {model,reason:workflowText('handoff_' + code.replaceAll('-', '_'))})));
  }
  return result;
}

function syncGoalHandoffTranscript() {
  const goal = composerWorkflow()?.goal?.goal;
  const records = goal?.handoffRecords || [];
  const displayed = new Map([...dom.transcript.querySelectorAll('[data-goal-handoff]')]
    .map(node => [node.dataset.goalHandoff, node]));
  for (const entry of records) {
    const id = goal.id + ':' + entry.turn;
    if (displayed.delete(id)) continue;
    const node = goalHandoffRecord(entry);
    node.dataset.goalHandoff = id;
    const turnEnd = [...dom.transcript.querySelectorAll('[data-event="turn_ended"][data-turn]')]
      .find(row => Number(row.dataset.turn) === entry.turn);
    if (turnEnd) turnEnd.after(node);
    else appendTranscript(node);
  }
  for (const node of displayed.values()) node.remove();
}
