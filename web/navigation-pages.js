/* Page ownership is explicit. Only temporary overlays use native dialog APIs. */
const navigationPages = new Map();

const pageText = (key, args = {}) => CLATI18n.msg('pages.' + key, args);
function pageIsOpen(node) { return Boolean(node && navigationPages.get(node.id)?.active); }
function presentPage(node) { workbenchShell?.show(node.id); }
function leavePage(node) {
  const seat = navigationPages.get(node.id);
  if (!seat?.active) return;
  node.dispatchEvent(new Event('clat:page-capture'));
  seat.scrollTop = workbenchShell?.pageHost?.scrollTop || 0;
  seat.active = false; node.classList.add('hidden'); node.hidden = true;
  node.dispatchEvent(new Event('clat:page-leave'));
}
function pageAction(key, action, primary = false) {
  const button = el('button', primary ? 'primary' : 'secondary', () => pageText(key));
  button.type = 'button'; button.dataset.action = key; button.onclick = action; return button;
}
function pageEmpty(key, action) {
  const empty = el('section', 'page-empty'); empty.append(svgIcon('info'), el('p', '', () => pageText(key)));
  if (action) empty.append(action); return empty;
}
function pageHeader(node, title, scope) {
  const head = el('header', 'page-header'); const copy = el('div', '');
  copy.append(el('small', 'page-scope', scope), el('h2', '', title)); head.append(copy); node.prepend(head); return head;
}
function settingsSaveToken(section) {
  return JSON.stringify([...section.querySelectorAll('input,select,textarea')].map(input=>[input.value,input.checked]));
}
function pageSettingsLeave() {
  const settings = dom['settings-dialog'];
  for (const input of settings.querySelectorAll('input[type=password]')) {
    if(input.value){const section=input.closest('[data-settings-panel]');if(section&&section.dataset.settingsPanel!=='remote'&&!section.querySelector('.secret-cleared-note'))section.append(el('p','settings-note secret-cleared-note',()=>pageText('secrets_cleared')));}
    input.value = '';
  }
  settings.dispatchEvent(new Event('clat:settings-leave'));
}
function setupSettingsSections() {
  const general = document.querySelector('[data-settings-panel=appearance]');
  const notificationSection = document.getElementById('desktop-notification-sound-section')
    || document.getElementById('page-notifications')?.closest('.notification-settings');
  if (notificationSection) general.append(notificationSection);
  for (const section of document.querySelectorAll('[data-settings-panel]')) {
    const scope = el('p', 'page-scope', () => settingsScope(section.dataset.settingsPanel));
    section.prepend(scope);
  }
  const advanced = el('details', 'settings-advanced'); advanced.append(el('summary', '', () => pageText('advanced')));
  const grid = document.querySelector('.model-form-grid');
  for (const id of ['model-profile-protocol', 'model-profile-path']) advanced.append(document.getElementById(id).closest('label'));
  grid.after(advanced);
  dom['settings-dialog'].addEventListener('clat:page-leave', pageSettingsLeave);
}
function settingsScope(category) {
  if (category === 'appearance' || category === 'terminal') return pageText('client_scope');
  if (category === 'prompts') return CLATI18n.msg('prompts.page_scope');
  if (category === 'projects' || category === 'git') return pageText('project_scope');
  if (category === 'desktop') return pageText('app_scope');
  return pageText('host_scope');
}
function setupSettingsDirtyProtection() {
  const settings=dom['settings-dialog'], initial=new WeakMap();
  const fields=section=>[...section.querySelectorAll('input,select,textarea')].filter(input=>input.type!=='password');
  const capture=section=>{if(!initial.has(section))initial.set(section,fields(section).map(input=>[input,input.value,input.checked]));};
  settings.addEventListener('focusin',event=>{const section=event.target.closest('[data-settings-panel]');if(section&&section.dataset.settingsPanel!=='prompts'&&!section.dataset.unsaved)capture(section);});
  settings.addEventListener('input',event=>{
    const section=event.target.closest('[data-settings-panel]');
    if(!section||event.target.closest('.model-vendor')||['appearance','terminal','git','authorizations','remote','utility','prompts'].includes(section.dataset.settingsPanel))return;
    section.dataset.unsaved='true';
    let bar=section.querySelector('.settings-draft-bar');
    if(!bar){bar=el('div','settings-draft-bar');bar.append(el('span','',()=>pageText('unsaved')),pageAction('discard',()=>{
      for(const [input,value,checked]of initial.get(section)||[]){input.value=value;input.checked=checked;}
      for(const input of section.querySelectorAll('input[type=password]'))input.value='';
      acknowledgeSettingsSave(section);CLATI18n.render();
    }));section.append(bar);}bar.hidden=false;
  });
  settings.addEventListener('clat:settings-saved',event=>{const section=event.detail;initial.delete(section);delete section.dataset.unsaved;section.querySelector('.settings-draft-bar')?.setAttribute('hidden','');});
  return (section,token)=>{if(token!==undefined && token!==settingsSaveToken(section))return false;settings.dispatchEvent(new CustomEvent('clat:settings-saved',{detail:section}));return true;};
}

let acknowledgeSettingsSave = () => {};
function installNavigationPages() {
  authorizationSettings = installAuthorizationSettings();
  const mcpSettings=installMcpSettings();
  const skillSettings=installSkillSettings();
  installComputerUseSettings();
  const projects=document.querySelector('[data-settings-panel=projects]');
  const projectCapabilities=settingsGroup(projects,()=>settingsUi('project_capabilities'));
  for(const [key,icon,controller] of [
    ['mcp_settings.title','mcp',mcpSettings],
    ['skill_settings.title','file',skillSettings],
  ]){
    const button=el('button','settings-row settings-link-row');
    button.type='button';button.onclick=()=>controller.selectProject();
    button.append(svgIcon(icon),el('span','settings-row-copy',()=>CLATI18n.msg(key)),svgIcon('next'));
    projectCapabilities.append(button);
  }
  setupWebAbout(); setupProjectPicker(); installRemoteSettings(); installTaskNotifications();
  setupSettingsSections(); acknowledgeSettingsSave = setupSettingsDirtyProtection();
  installPromptSettings();

}
