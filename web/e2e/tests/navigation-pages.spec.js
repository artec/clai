const {test,expect}=require('@playwright/test');
const fs=require('node:fs'),path=require('node:path');
const {hostInfo,openWorkbench,LIVE,createWorkbenchConversation,addWorkbenchProject}=require('../helpers/workbench');

test('task overview clears the selected route and preserves filters and the conversation draft',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));
 const session=await createWorkbenchConversation(page,'Task overview target');
 const rule=await page.evaluate(async session=>(await rpc('schedule.create',{session,title:'Overview task fixture',instruction:'Summarize the project.',trigger:{kind:'time',rule:{kind:'at',at_ms:Date.now()+3600000}},budget:{max_runs:1,max_tokens:100000,max_seconds:300,run_tokens:100000,run_seconds:300,max_paid_web_calls:0,run_paid_web_calls:0},model_profile:null})).rule,session);
 await page.fill('#prompt','Draft retained after closing task details');
 await page.click('#nav-tasks');
 const tasks=page.locator('#jobs-dialog'),row=tasks.locator('[data-task-id="'+rule.id+'"]');
 await tasks.locator('#task-type').selectOption('schedules');
 await row.click();
 await expect(page.locator('#prompt')).toBeVisible(LIVE);
 await page.locator('.application-location button.breadcrumb-name').first().click();
 await expect(tasks.locator('.navigation-overview')).toBeVisible({timeout:3000});
 await expect(row).toHaveAttribute('aria-current','false');
 await expect(tasks.locator('#task-type')).toHaveValue('schedules');
 expect(new URLSearchParams(new URL(page.url()).hash.split('?')[1]).has('task')).toBe(false);
 await page.click('#application-back');
 await expect(row).toHaveAttribute('aria-current','true',LIVE);
 await expect(page.locator('#prompt')).toHaveValue('Draft retained after closing task details');
 await tasks.locator('[data-action=back-overview]').click();
 await page.click('#nav-history');
 await page.click('#nav-tasks');
 await expect(tasks.locator('.navigation-overview')).toBeVisible(LIVE);
});

test('history overview retains the search results and releases the selected trajectory',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));
 await createWorkbenchConversation(page,'History overview target');
 await page.click('#nav-history');
 const history=page.locator('#history-dialog'),search=history.getByRole('searchbox');
 await expect(history.locator('button[data-reference]').first()).toBeVisible(LIVE);
 await search.fill('History overview target'); await search.press('Enter');
 const result=history.locator('button[data-reference]').filter({hasText:'History overview target'}).first();
 await result.click();
 await expect(result).toHaveAttribute('aria-current','true');
 await page.locator('.application-location button.breadcrumb-name').first().click();
 await expect(history.locator('.navigation-overview')).toBeVisible({timeout:3000});
 await expect(search).toHaveValue('History overview target');
 await expect(result).toHaveAttribute('aria-current','false');
 await result.click();
 await history.locator('[data-action=back-overview]').click();
 await expect(history.locator('.navigation-overview .navigation-option').first()).toBeVisible();
});

test('extensions overview clears the detail while retaining the current category and search',async({page})=>{
 await page.route('https://pi.at.cn/catalog.json',route=>route.fulfill({json:{schemaVersion:1,packages:[]}}));
 await openWorkbench(page,hostInfo('workbench'));
 await page.click('#nav-extensions');
 const extensions=page.locator('#market-dialog'),search=extensions.getByRole('searchbox');
 const first=extensions.locator('.navigation-row[data-plugin-id]').first();
 const id=await first.getAttribute('data-plugin-id');
 await search.fill(id);
 await first.click();
 await expect(first).toHaveAttribute('aria-current','true',LIVE);
 await page.locator('.application-location button.breadcrumb-name').first().click();
 await expect(extensions.locator('.navigation-overview')).toBeVisible({timeout:3000});
 await expect(search).toHaveValue(id);
 await expect(first).toHaveAttribute('aria-current','false');
 await first.click();
 await extensions.locator('[data-action=back-overview]').click();
 await expect(extensions.locator('.navigation-overview')).toBeVisible();
});

test('a first-message file snapshot is linked to its committed message and bookmarks survive reopening',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));await page.evaluate(()=>CLATI18n.setLanguage('en'));
 await page.click('.project-group:has(#session-list) [data-action=new-project-session]');await expect.poll(()=>page.evaluate(()=>state.sessionId),LIVE).toBeNull();await expect(page.locator('#send')).toBeEnabled(LIVE);
 await expect.poll(()=>page.evaluate(()=>!!state.workbench),LIVE).toBe(true);const root=await page.evaluate(()=>state.workbench.project.root),file=path.join(root,'navigation-reference.md');fs.writeFileSync(file,'Exact navigation snapshot\n');
 try{
  const resources=page.locator('#resources-dialog');
  await page.click('#nav-resources');await resources.getByRole('searchbox').fill('navigation-reference');
  await resources.getByRole('treeitem',{name:'navigation-reference.md'}).click();
  await expect(resources.locator('.editor-markdown-preview')).toContainText('Exact navigation snapshot',LIVE);
  await resources.getByRole('treeitem',{name:'navigation-reference.md'}).click({button:'right'});
  await page.locator('[role=menuitem][data-action=quote]').click();
  await expect(page.locator('#prompt')).toHaveValue(/Exact navigation snapshot/);
  await page.click('#send');
  const message=page.locator('.msg.user[data-seq]').filter({hasText:'Exact navigation snapshot'});
  await expect(message).toBeVisible(LIVE);
  const reference={session:await page.evaluate(()=>state.sessionId),seq:Number(await message.getAttribute('data-seq'))};
  const snapshots=()=>page.evaluate(async ref=>(await rpc('library.list',{})).entries.filter(e=>e.kind==='snapshot'&&e.reference.session===ref.session&&e.reference.seq===ref.seq),reference);
  await expect.poll(async()=>(await snapshots()).length,LIVE).toBe(1);
  const [metadata]=await snapshots();expect(metadata.path).toBe('navigation-reference.md');expect(metadata.quote).toBeUndefined();expect(metadata.excerpt).toBeUndefined();
  const storage=await page.evaluate(async()=>(await rpc('host.describe',{})).storage_root);const privateMetadata=fs.readFileSync(path.join(storage,'library-v1.json'),'utf8');expect(privateMetadata).not.toContain('Exact navigation snapshot');
  await message.hover();
  const button=message.locator('[data-action=bookmark]');await button.click();await expect(button).toHaveAttribute('aria-pressed','true');
  await page.reload();await expect(page.locator('#conn-status')).toHaveAttribute('data-state','live',LIVE);
  const entries=await page.evaluate(async()=>(await rpc('library.list',{})).entries);
  expect(entries).toContainEqual(expect.objectContaining({kind:'bookmark',reference:expect.objectContaining(reference)}));
  await page.click('#nav-resources');await resources.locator('#resource-section').click();await page.locator('[role=menuitem][data-action=bookmarks]').click();
  await resources.getByRole('button').filter({hasText:reference.session+' · #'+reference.seq}).click();
  await expect(resources.locator('.reader-messages')).toContainText('Exact navigation snapshot',LIVE);
 }finally{fs.rmSync(file,{force:true});}
});

test('a task retains its conversation and draft across feature and project navigation',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));const session=await createWorkbenchConversation(page,'Task conversation navigation');
 const rule=await page.evaluate(async session=>(await rpc('schedule.create',{session,title:'Navigation task',instruction:'Inspect this project without modifying files.',trigger:{kind:'time',rule:{kind:'at',at_ms:Date.now()+3600000}},budget:{max_runs:1,max_tokens:100000,max_seconds:300,run_tokens:100000,run_seconds:300,max_paid_web_calls:0,run_paid_web_calls:0},model_profile:null})).rule,session);
 await page.click('#nav-tasks');await page.locator('[data-task-id="'+rule.id+'"]').click();await expect(page.locator('#prompt')).toBeVisible(LIVE);await page.fill('#prompt','Retained task draft');
 await page.click('#nav-history');await page.keyboard.press('Escape');await expect(page.locator('#history-dialog')).toBeVisible();
 await page.click('#nav-tasks');await expect(page.locator('#prompt')).toBeVisible(LIVE);await expect(page.locator('#prompt')).toHaveValue('Retained task draft');
 const root=fs.realpathSync(fs.mkdtempSync(path.join(require('node:os').tmpdir(),'clat-navigation-project-')));
 try {
   const currentRoute=await addWorkbenchProject(page,root);
   await page.click('#nav-tasks');
   const task=page.locator('[data-task-id="'+rule.id+'"]');
   const scope=page.locator('#task-project-scope');
   await expect(task).toBeVisible(LIVE);
   await scope.click();
   const currentRoot=await page.evaluate(()=>state.workbench.project.root);
   await page.locator('[role=menuitem]').evaluateAll((items,root)=>{
     const match=items.find(item=>item.dataset.action===root);
     if(!match)throw new Error('missing project scope: '+root);
     match.click();
   },currentRoot);
   await expect(task).toHaveCount(0);
   await scope.click();
   await page.locator('[role=menuitem][data-action=trusted]').click();
   await expect(task).toBeVisible(LIVE);
   expect(new URL(page.url()).searchParams.get('workspace')).toBe(currentRoute);
   await page.selectOption('#task-status','running');
   await expect(task).toHaveCount(0);
   await page.selectOption('#task-status','attention');
   await expect(task).toBeVisible();
   await page.selectOption('#task-type','jobs');
   await expect(task).toHaveCount(0);
   await page.selectOption('#task-type','schedules');
   await expect(task).toBeVisible();
   await task.click();
   await expect(page.locator('#conn-status')).toHaveAttribute('data-state','live',LIVE);
   await expect(scope).toContainText(/All trusted projects|全部已信任项目|全部已信任專案/);
   await expect(page.locator('#prompt')).toBeVisible(LIVE);
   await expect(page.locator('#prompt')).toHaveValue('Retained task draft');
 }
 finally{fs.rmSync(root,{recursive:true,force:true});}
});

test('late setting saves retain newer input and leaving clears a delayed pairing secret',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));await page.click('#nav-settings');await page.click('[data-settings-category=utility]');
 await page.evaluate(()=>{const original=rpc;globalThis.utilitySaves=[];globalThis.releaseUtility=null;rpc=async(method,params)=>{if(method==='model.utility.set'){globalThis.utilitySaves.push(params);if(globalThis.utilitySaves.length===1)return new Promise(resolve=>{globalThis.releaseUtility=()=>resolve({});});return {};}return original(method,params);};});
 const naming=page.locator('#utility-naming-enabled');await expect(naming).toBeChecked(LIVE);await naming.uncheck();await expect.poll(()=>page.evaluate(()=>!!globalThis.releaseUtility)).toBe(true);await naming.check();await page.evaluate(()=>globalThis.releaseUtility());await expect.poll(()=>page.evaluate(()=>globalThis.utilitySaves.length)).toBe(2);await expect(naming).toBeChecked();expect(await page.evaluate(()=>globalThis.utilitySaves[1].naming_enabled)).toBe(true);
 await page.evaluate(()=>{const original=rpc;rpc=async(method,params)=>{
   // 进入面板前桩住 status：绑定态让 #remote-pair 由产品渲染自然启用。
   if(method==='wechat.binding.status')return {bound:true,paired_users:1,mapped_chats:0};
   if(method==='wechat.pairing.create')return new Promise(resolve=>{globalThis.releasePair=()=>resolve({code:'private-delayed-code'});});
   return original(method,params);};});
 await page.click('[data-settings-category=remote]');
 await page.click('#remote-pair');await expect.poll(()=>page.evaluate(()=>!!globalThis.releasePair)).toBe(true);await page.click('#nav-help');await page.evaluate(()=>globalThis.releasePair());await page.click('#nav-settings');await page.click('[data-settings-category=remote]');await expect(page.locator('[data-settings-panel=remote]')).toBeVisible();await expect(page.locator('#remote-pairing-code')).toBeEmpty();
 await page.click('[data-settings-category=appearance]');
 await page.evaluate(()=>{const original=rpc;globalThis.remoteRead=0;globalThis.remoteUsers=[{user_id:'user-a',paired:true,manual:true,sessions:[]}];globalThis.revokedUser=null;rpc=async(method,params)=>{
   if(method==='wechat.binding.status'){if(++globalThis.remoteRead===1)return new Promise(resolve=>{globalThis.releaseOldStatus=()=>resolve({bound:true,paired_users:1,mapped_chats:0});});return {bound:false,paired_users:0,mapped_chats:0};}
   if(method==='wechat.users.list')return {users:globalThis.remoteUsers};
   if(method==='wechat.user.revoke'){globalThis.revokedUser=params.userId;globalThis.remoteUsers=[];return {};}
   return original(method,params);
 };});
 await page.click('[data-settings-category=remote]');await expect.poll(()=>page.evaluate(()=>!!globalThis.releaseOldStatus)).toBe(true);
 await page.click('[data-settings-category=appearance]');await page.click('[data-settings-category=remote]');
 await expect.poll(()=>page.evaluate(()=>globalThis.remoteRead)).toBeGreaterThanOrEqual(2);
 await expect(page.locator('#remote-pair')).toBeDisabled();await expect(page.locator('[data-settings-panel=remote]')).toContainText('user-a');
 await page.evaluate(()=>globalThis.releaseOldStatus());await expect(page.locator('#remote-pair')).toBeDisabled();
 await page.locator('[data-settings-panel=remote] [data-action=revoke]').click();
 const revokeDialog=page.locator('dialog.clat-dialog');
 await expect(revokeDialog).toBeVisible(LIVE);
 await revokeDialog.locator('[data-role="accept"]').click();
 await expect.poll(()=>page.evaluate(()=>globalThis.revokedUser)).toBe('user-a');await expect(page.locator('[data-settings-panel=remote]')).not.toContainText('user-a');
 await page.evaluate(()=>{const original=rpc;rpc=async(method,params)=>method==='wechat.binding.start'?{qr_svg:'<svg xmlns="http://www.w3.org/2000/svg"/>'}:method==='wechat.binding.poll'?{state:'need_verify_code'}:original(method,params);});
 await page.click('#remote-bind');await expect(page.locator('#wechat-verify-code')).toBeVisible();
 for(const language of ['zh-Hans','zh-Hant','en']){const expected=await page.evaluate(async language=>{await CLATI18n.setLanguage(language);return CLATI18n.t('web.enter_the_verification_code_shown_by_wechat');},language);await expect(page.locator('#wechat-qr-state')).toHaveText(expected);}
 await page.fill('#wechat-verify-code','1234');await page.click('[data-settings-category=appearance]');await expect(page.locator('#wechat-qr')).toBeHidden();await expect(page.locator('#wechat-verify-code')).toHaveValue('');
});

test('remote settings manage both channels in one panel without crossing user grants or pairing codes', async ({ page }) => {
 const credentials = { appId: 'test-feishu-app', appSecret: 'test-feishu-secret', replace: false };
 await openWorkbench(page, hostInfo('workbench'));
 await page.evaluate(() => {
   const original = rpc;
   globalThis.remoteWrites = [];
   let feishuBound = false, feishuReceiving = false;
   let telegramBound = false, telegramReceiving = false;
   const users = {
     wechat: [{ user_id: 'shared-user-id', paired: true, manual: true, sessions: ['wechat-session'] }],
     feishu: [],
   };
   rpc = async (method, params) => {
     const [channel, ...parts] = method.split('.');
     const operation = parts.join('.');
     if (channel !== 'wechat' && channel !== 'feishu' && channel !== 'telegram') return original(method, params);
     if (!users[channel]) users[channel] = [];
     if (operation === 'binding.status') return {
       bound: channel === 'wechat' || (channel === 'feishu' && feishuBound) || (channel === 'telegram' && telegramBound),
       paired_users: users[channel].length,
       mapped_chats: users[channel].reduce((count, user) => count + user.sessions.length, 0),
       receiving: (channel === 'feishu' && feishuReceiving) || (channel === 'telegram' && telegramReceiving),
       online: (channel === 'feishu' && feishuReceiving) || (channel === 'telegram' && telegramReceiving),
       ...(channel === 'feishu' && feishuBound ? { app_id: 'test-feishu-app' } : {}),
     };
     if (operation === 'users.list') return { users: users[channel] };
     if (operation === 'pairing.create' && channel === 'wechat') {
       return new Promise(resolve => { globalThis.releaseWechatPairing = () => resolve({ code: 'wechat-private-code' }); });
     }
     globalThis.remoteWrites.push([method, params]);
     if (method === 'feishu.binding.save') { feishuBound = true; return { bound: true }; }
     if (method === 'feishu.connection.set') {
       feishuReceiving = Boolean(params.receiving);
       return { receiving: feishuReceiving, online: feishuReceiving };
     }
     if (method === 'feishu.pairing.create') {
       users.feishu = [{ user_id: 'shared-user-id', paired: true, manual: false, sessions: ['feishu-session'] }];
       return { code: 'feishu-private-code' };
     }
     if (method === 'feishu.user.revoke') { users.feishu = []; return {}; }
     if (method === 'feishu.binding.unbind') { feishuBound = false; feishuReceiving = false; return { bound: false }; }
     if (method === 'telegram.binding.save') { telegramBound = true; return { bound: true }; }
     if (method === 'telegram.connection.set') {
       telegramReceiving = Boolean(params.receiving);
       return { receiving: telegramReceiving, online: telegramReceiving };
     }
     throw new Error('Unexpected remote operation ' + method);
   };
 });
 await page.click('#nav-settings');
 await page.click('[data-settings-category=remote]');
 const channels = page.locator('#remote-channels');
 const panel = page.locator('#remote-channel-panel');
 const users = panel.locator('#remote-users');
 const code = panel.locator('#remote-pairing-code');
 const bind = panel.locator('#remote-bind');
 const pair = panel.locator('#remote-pair');
 const wechat = channels.locator('[data-channel=wechat]');
 const feishu = channels.locator('[data-channel=feishu]');
 const confirm = page.locator('dialog.clat-dialog [data-role=accept]');
 const manualGrant = () => page.evaluate(() => CLATI18n.t('pages.manual_grant'));
 const expectAuthorizedUser = async (sessionId, manual) => {
   await expect(users).toContainText('shared-user-id');
   await expect(users).not.toContainText(sessionId);
   const grant = await manualGrant();
   if (manual) await expect(users).toContainText(grant);
   else await expect(users).not.toContainText(grant);
 };
 await expect(channels.getByRole('tab')).toHaveCount(3);
 await expect(wechat).toHaveAttribute('aria-selected', 'true');
 await expectAuthorizedUser('wechat-session', true);
 await pair.click();
 await expect.poll(() => page.evaluate(() => Boolean(globalThis.releaseWechatPairing))).toBe(true);
 await wechat.focus();
 await wechat.press('ArrowRight');
 await expect(feishu).toBeFocused();
 await expect(feishu).toHaveAttribute('aria-selected', 'true');
 await expect(panel.locator('#remote-feishu-receive')).toBeHidden();
 await expect(users).toBeEmpty();
 await page.evaluate(() => globalThis.releaseWechatPairing());
 await expect(pair).toBeHidden();
 await expect(code).toBeEmpty();
 await expect(panel.locator('#feishu-app-secret')).toBeHidden();
 await bind.click();
 await panel.locator('#feishu-app-id').fill(credentials.appId);
 await panel.locator('#feishu-app-secret').fill(credentials.appSecret);
 await wechat.click();
 await expect(panel.locator('#feishu-app-secret')).toHaveValue('');
 await expect(panel.locator('#feishu-app-id')).toHaveValue('');
 await expectAuthorizedUser('wechat-session', true);
 await feishu.click();
 await bind.click();
 await panel.locator('#feishu-app-id').fill(credentials.appId);
 await panel.locator('#feishu-app-secret').fill(credentials.appSecret);
 await panel.locator('#feishu-save').click();
 await expect(panel.locator('#feishu-binding-form')).toBeHidden();
 await expect(panel.locator('#remote-binding-detail')).toContainText(credentials.appId);
 await expect(panel.locator('#feishu-app-secret')).toHaveValue('');
 const receive = panel.locator('#remote-feishu-receive');
 await expect(receive).toBeVisible();
 await receive.click();
 await expect(panel.locator('#remote-feishu-connection')).toBeHidden();
 await expect(panel.locator('#remote-binding-detail')).toHaveText(await page.evaluate(appId => CLATI18n.t('web.feishu_receive_on', { app_id: appId }), credentials.appId));
 await receive.click();
 await expect(panel.locator('#remote-feishu-connection')).toHaveText(await page.evaluate(() => CLATI18n.t('web.feishu_receive_off')));
 await pair.click();
 await expect(code).toHaveText('feishu-private-code');
 await page.locator('#remote-refresh').click();
 await expectAuthorizedUser('feishu-session', false);
 await users.locator('[data-action=revoke]').click();
 await confirm.click();
 await expect(users).toBeEmpty();
 await panel.locator('#remote-unbind').click();
 await confirm.click();
 await expect(pair).toBeHidden();
 await expect(receive).toBeHidden();
 await expect(code).toBeEmpty();
 const telegram = channels.locator('[data-channel=telegram]');
 const token = '123456:telegram-secret-token';
 await telegram.click();
 await expect(telegram).toHaveAttribute('aria-selected', 'true');
 await expect(receive).toBeHidden();
 await bind.click();
 await expect(panel.locator('#telegram-token')).toBeVisible();
 await panel.locator('#telegram-token').fill(token);
 await panel.locator('#telegram-save').click();
 await expect(panel.locator('#telegram-binding-form')).toBeHidden();
 await expect(panel).not.toContainText('telegram-secret-token');
 await expect(receive).toBeVisible();
 await receive.click();
 await expect(panel.locator('#remote-binding-detail')).toHaveText(await page.evaluate(() => CLATI18n.t('web.telegram_receive_on')));
 await expect(panel).not.toContainText('telegram-secret-token');
 await receive.click();
 await expect(panel.locator('#remote-feishu-connection')).toHaveText(await page.evaluate(() => CLATI18n.t('web.telegram_receive_off')));
 await wechat.click();
 await expect(receive).toBeHidden();
 await expectAuthorizedUser('wechat-session', true);
 expect(await page.evaluate(() => globalThis.remoteWrites)).toEqual([
   ['feishu.binding.save', credentials],
   ['feishu.connection.set', { receiving: true }],
   ['feishu.connection.set', { receiving: false }],
   ['feishu.pairing.create', {}],
   ['feishu.user.revoke', { userId: 'shared-user-id' }],
   ['feishu.binding.unbind', { confirm: 'unbind-feishu' }],
   ['telegram.binding.save', { token, replace: false }],
   ['telegram.connection.set', { receiving: true }],
   ['telegram.connection.set', { receiving: false }],
 ]);
});

test('run now executes its authorized conversation without changing the regular schedule',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));const session=await createWorkbenchConversation(page,'Manual schedule execution');
 const rule=await page.evaluate(async session=>(await rpc('schedule.create',{session,title:'Run once now',instruction:'Report the current project status.',trigger:{kind:'time',rule:{kind:'interval',anchor_ms:Date.now()+3600000,every_ms:3600000}},budget:{max_runs:1,max_tokens:100000,max_seconds:300,run_tokens:100000,run_seconds:300,max_paid_web_calls:0,run_paid_web_calls:0},model_profile:null})).rule,session);
 await page.click('#nav-tasks');await page.locator('[data-task-id="'+rule.id+'"]').click();await page.locator('#jobs-dialog [data-action=review]').click();await page.locator('.schedule-review [data-action=confirm]').click();
 const before=await page.evaluate(async id=>(await rpc('schedule.list',{})).rules.find(r=>r.id===id),rule.id);await page.locator('#jobs-dialog [data-action=run_now]').click();
 await expect.poll(()=>page.evaluate(async id=>(await rpc('schedule.deliveries',{})).deliveries.find(d=>d.rule_id===id)?.phase,rule.id),LIVE).toBe('completed');
 const result=await page.evaluate(async id=>({rule:(await rpc('schedule.list',{})).rules.find(r=>r.id===id),deliveries:(await rpc('schedule.deliveries',{})).deliveries.filter(d=>d.rule_id===id)}),rule.id);
 expect(result.deliveries.length).toBe(1);expect(result.deliveries[0].scope.session).toBe(session);expect(result.rule.spec.trigger).toEqual(before.spec.trigger);expect(result.rule.used.runs).toBe(1);
});

test('the conversation project breadcrumb returns to that project conversation list',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));
 const session=await createWorkbenchConversation(page,'Project breadcrumb target');
 const item=page.locator(`[data-session-id="${session}"] .session-item`);
 await expect(item).toBeVisible(LIVE);
 await page.fill('#prompt','Draft kept after the project breadcrumb');
 await page.click('#project-list-toggle');
 await expect(page.locator('#project-list-toggle')).toHaveAttribute('aria-expanded','false');
 await expect(item).toBeHidden();
 const projectCrumb=page.locator('.application-location button.breadcrumb-name').nth(1);
 await expect(projectCrumb).toBeVisible(LIVE);
 await projectCrumb.click();
 await expect(page.locator('#settings-dialog')).toBeHidden();
 await expect(page.locator('[data-settings-panel="projects"]')).toBeHidden();
 await expect(page.locator('#prompt')).toBeVisible(LIVE);
 await expect(page.locator('#prompt')).toHaveValue('Draft kept after the project breadcrumb');
 await expect(page.locator('#project-list-toggle')).toHaveAttribute('aria-expanded','true');
 await expect(item).toBeVisible(LIVE);
 expect(await page.evaluate(()=>state.sessionId)).toBe(session);
 await page.click('#nav-resources');
 await expect(page.locator('#resources-dialog')).toBeVisible(LIVE);
 await page.locator('.application-location button.breadcrumb-name').nth(1).click();
 await expect(page.locator('#settings-dialog')).toBeHidden();
 await expect(page.locator('#prompt')).toBeVisible(LIVE);
 await expect(page.locator('#prompt')).toHaveValue('Draft kept after the project breadcrumb');
 await expect(item).toBeVisible(LIVE);
});

test('a permission draft cannot be applied to a conversation selected after the edit began',async({page})=>{
 await openWorkbench(page,hostInfo('workbench'));
 await createWorkbenchConversation(page,'Permission owner A');
 await page.click('#composer-permission');
 await page.click('.composer-permission-option[data-mode=danger-full-access]');
 await page.check('.composer-permission-confirm input');
 await page.keyboard.press('Escape');
 await createWorkbenchConversation(page,'Permission owner B');
 const before=await page.evaluate(async()=>(await rpc('workbench.info',{})).permission.mode);
 await page.click('#composer-permission');
 await page.click('.composer-permission-option[data-mode=danger-full-access]');
 await expect(page.locator('.composer-permission-confirm input')).not.toBeChecked();
 await expect(page.locator('.permission-apply')).toBeDisabled();
 expect(await page.evaluate(async()=>(await rpc('workbench.info',{})).permission.mode)).toBe(before);
});
