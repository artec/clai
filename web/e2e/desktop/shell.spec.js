// Native commands are mocked here; WKWebView/ACL and installer claims stay separate.
const { test, expect } = require('@playwright/test');
const fs = require('fs');
const path = require('path');
const ui = path.resolve(__dirname, '../../../desktop/ui');
const localized = (page, key, args = {}) => page.evaluate(({key,args}) => CLATI18n.t(key,args), {key,args});

async function welcome(page, busy = false, withSidebar = false, loading = false, platform = 'macos') {
  await page.route('http://desktop.test/**', route => {
    const name = new URL(route.request().url()).pathname.slice(1) || 'index.html';
    if (!['index.html', 'welcome.css', 'welcome.js', 'icon.png'].includes(name)) return route.abort();
    const types = {html:'text/html',css:'text/css',js:'application/javascript',png:'image/png'};
    let body=fs.readFileSync(path.join(ui,name));
    if(withSidebar&&name==='index.html')body=Buffer.from(body.toString().replace('<footer>','<footer class="sidebar-footer">'));
    return route.fulfill({ body, contentType:types[name.split('.').pop()] });
  });
  const bridge = fs.readFileSync(path.join(ui, 'bridge.js'), 'utf8');
  const nativeMock = ({busy, catalogs,manifest,loading,platform}) => {
    // Mirrors the platform marker injected by the native window builder.
    window.__CLAT_NATIVE_FRAME__ = platform;
    window.desktopCalls = []; window.desktopEvents = {};
    window.desktopLanguage='zh-Hans';
    const localeInfo=()=>({manifest,preference:window.desktopLanguage,locale:window.desktopLanguage==='system'?'en':window.desktopLanguage,catalogs});
    window.desktopInfo = { desktopVersion:'2.1.2',backendVersion:'2.1.2',hostVersion:'2.1.2',hostConnected:false,autoCheck:true,
      updateAvailable:busy,downloaded:busy,updateBusy:busy,updateStatus:busy ? '等待项目空闲' : '' };
    window.__TAURI__ = { event:{listen:async(name,callback)=>{window.desktopEvents[name]=callback;return()=>{};}}, core: { invoke:async (command, args) => {
      window.desktopCalls.push({command,args});
      if (command === 'desktop_window') return {platform};
      if (command === 'desktop_locale') return localeInfo();
      if (command === 'desktop_preferences') { if(args?.language)window.desktopLanguage=args.language; return localeInfo(); }
      if (command === 'desktop_info') return {...structuredClone(window.desktopInfo),startupLoading:window.startupLoading ?? loading};
      if (command === 'desktop_take_tray_intent') {
        const intent = window.desktopTrayIntent;
        window.desktopTrayIntent = null;
        return intent;
      }
      if (command === 'desktop_open_project' && window.desktopOpenError) throw window.desktopOpenError;
      if (command === 'desktop_check_update') {
        if(window.deferDesktopCheck) await new Promise(resolve=>{window.finishDesktopCheck=resolve;});
        if(window.desktopCheckError) throw window.desktopCheckError;
        window.desktopInfo.updateAvailable = true;
      }
      if (command === 'desktop_download_update') window.desktopInfo.downloaded = true;
      if (command === 'desktop_install_update' && window.deferDesktopInstall) {
        window.desktopInfo.updateBusy = true;
        await new Promise(resolve => { window.finishDesktopInstall = resolve; });
      }
      if (command === 'desktop_cancel_update') {
        window.desktopInfo.updateBusy = false;
        window.finishDesktopInstall?.();
      }
      if (command === 'desktop_activate_backend') {
        window.desktopInfo.hostVersion = window.desktopInfo.backendVersion;
        window.desktopInfo.hostInstance = 'new-host-instance';
        window.desktopInfo.backendPending = false;
      }
    }}};
  };
  // One script pins initialization order, including the native API shim.
  const runtime = fs.readFileSync(path.resolve(ui,'../../web/i18n.js'),'utf8');
  const catalogs=Object.fromEntries(['en','zh-Hans','zh-Hant'].map(id=>[id,JSON.parse(fs.readFileSync(path.resolve(ui,'../../locales',id+'.json'),'utf8'))]));
  const windowBar = fs.readFileSync(path.join(ui, 'window-bar.js'), 'utf8');
  const pageZoom = fs.readFileSync(path.join(ui, 'page-zoom.js'), 'utf8');
  const popover = fs.readFileSync(path.resolve(ui,'../../web/rail-popover.js'),'utf8');
  const updates = ['update-controller.js', 'update-rail.js'].map(name => fs.readFileSync(path.join(ui, name), 'utf8')).join('\n');
  await page.addInitScript({content:`(${nativeMock.toString()})(${JSON.stringify({busy,catalogs,loading,platform,manifest:JSON.parse(fs.readFileSync(path.resolve(ui,'../../locales/manifest.json'),'utf8'))})});\n${runtime}\n${windowBar}\n${pageZoom}\n${popover}\n${updates}\n${bridge}`});
  await page.goto('http://desktop.test/index.html');
  if (loading) return;
  await page.locator('#settings').click();
  await expect(page.locator('#clat-desktop-settings')).toBeVisible();
}

test('Windows page zoom shortcuts dispatch the guarded action instead of WebView2 defaults', async ({ page }) => {
  await welcome(page, false, false, false, 'windows');
  await page.keyboard.press('Control+=');
  await page.keyboard.press('Control+Shift+=');
  await page.keyboard.press('Control+-');
  await page.keyboard.press('Control+0');
  await expect.poll(() => page.evaluate(() => window.desktopCalls
    .filter(call => call.command === 'desktop_page_zoom')
    .map(call => call.args.action))).toEqual(['zoom_in', 'zoom_in', 'zoom_out', 'zoom_reset']);
  const calls = await page.evaluate(() => window.desktopCalls.filter(call => call.command === 'desktop_page_zoom').length);
  await page.keyboard.press('Alt+Control+=');
  expect(await page.evaluate(() => window.desktopCalls.filter(call => call.command === 'desktop_page_zoom').length)).toBe(calls);
});

test('macOS page zoom shortcuts stay with the native menu accelerators', async ({ page }) => {
  await welcome(page, false, false, false, 'macos');
  await page.keyboard.press('Control+=');
  await page.keyboard.press('Meta+=');
  expect(await page.evaluate(() => window.desktopCalls.filter(call => call.command === 'desktop_page_zoom'))).toEqual([]);
});

test('native titlebar controls dispatch window operations without quitting or stopping the Host', async ({ page }) => {
  await welcome(page, false, false, false, 'windows');
  await page.locator('#clat-desktop-settings [data-action="close"]').click();
  for (const action of ['minimize', 'toggle_maximize', 'close']) {
    const button = page.locator(`[data-window-action="${action}"]`);
    await expect(button).toHaveAccessibleName(/.+/);
    await button.click();
    await expect.poll(() => page.evaluate(action => window.desktopCalls.some(call =>
      call.command === 'desktop_window' && call.args.action === action), action)).toBe(true);
  }
  await page.locator('.native-fallback-bar').dispatchEvent('mousedown', { button: 0, detail: 1 });
  await expect.poll(() => page.evaluate(() => window.desktopCalls.some(call => call.args?.action === 'drag'))).toBe(true);
  expect(await page.evaluate(() => window.desktopCalls.some(call => ['desktop_quit','desktop_stop_host'].includes(call.command)))).toBe(false);
});

test('startup shows only the logo until restoration settles, then reveals welcome only when needed', async ({page}) => {
  await welcome(page, false, false, true);
  await expect(page.locator('#startup-loading')).toBeVisible();
  await expect(page.locator('main')).toBeHidden();
  for (const locale of ['en','zh-Hans','zh-Hant']) {
    const label = await page.evaluate(async locale => { await CLATI18n.setLanguage(locale); return CLATI18n.t('desktop.opening_workbench'); },locale);
    await expect(page.locator('#startup-loading')).toContainText(label);
    await expect(page.locator('main')).toBeHidden();
  }
  await page.emulateMedia({colorScheme:'dark',reducedMotion:'reduce'});

  await page.waitForTimeout(2200); // Cross a status poll while restoration is still pending.
  await expect(page.locator('main')).toBeHidden();
  await page.evaluate(() => { window.startupLoading=false; window.desktopInfo.hostConnected=true; });
  await page.waitForTimeout(2200);
  await expect(page.locator('main')).toBeHidden();
  await page.evaluate(() => { window.desktopInfo.hostConnected=false; });
  await expect(page.locator('main')).toBeVisible();
  await expect(page.locator('#startup-loading')).toBeHidden();
});

test('startup failure replaces the logo with a translated recovery page',async({page})=>{
  await welcome(page,false,false,true);
  await page.evaluate(()=>{
    window.desktopInfo.connectionError='English diagnostic';
    window.desktopInfo.connectionPresentation={key:'desktop.restore_needs_trust',args:{}};
  });
  await expect(page.locator('main')).toBeVisible();
  await expect(page.locator('#startup-loading')).toBeHidden();
  await expect(page.locator('#status')).toContainText(await localized(page, 'desktop.restore_needs_trust'));
  await expect(page.locator('#open')).toBeEnabled();
});


test('Host compatibility errors retain their reason across live language changes', async ({page}) => {
  await welcome(page);
  await page.evaluate(() => {
    window.desktopInfo.connectionError = 'English diagnostic';
    window.desktopInfo.connectionPresentation = {key:'host.same_version_different_build',args:{}};
  });
  const dialog = page.locator('#clat-desktop-settings');
  for (const language of ['zh-Hans','zh-Hant','en']) {
    await dialog.locator('[data-language-select]').selectOption(language);
    const text = await localized(page, 'host.same_version_different_build');
    await expect(dialog.locator('#clat-desktop-update')).toContainText(text);
    await expect(page.locator('#status')).toContainText(text);
    await expect(page.locator('#status')).toContainText('clat host stop');
  }
  expect(await page.evaluate(() => window.desktopCalls.filter(c => ['desktop_stop_host','desktop_open_project'].includes(c.command)))).toEqual([]);
});

test('opening a project keeps a rejected Host reason localizable in welcome and settings', async ({page}) => {
  await welcome(page);
  await page.evaluate(() => { window.desktopOpenError = {key:'host.same_version_different_build',args:{}}; });
  const dialog = page.locator('#clat-desktop-settings');
  await dialog.locator('[data-action=open]').click();
  await expect(dialog.locator('#clat-desktop-update')).toContainText(await localized(page, 'host.same_version_different_build'));
  await dialog.locator('[data-action=close]').click();
  await page.locator('#open').click();
  await expect(page.locator('#status')).toContainText(await localized(page, 'host.same_version_different_build'));
  await page.locator('#settings').click();
  await dialog.locator('[data-language-select]').selectOption('zh-Hant');
  await expect(dialog.locator('#clat-desktop-update')).toContainText(await localized(page, 'host.same_version_different_build'));
  await expect(page.locator('#status')).toContainText(await localized(page, 'host.same_version_different_build'));
  await expect(page.locator('#status')).toContainText('clat host stop');
  expect(await page.evaluate(() => window.desktopCalls.filter(c => c.command==='desktop_stop_host'))).toEqual([]);
});

test('upgraded Desktop exposes running old Host and protects drafts through deferred takeover', async ({page}) => {
  await welcome(page);
  const dialog = page.locator('#clat-desktop-settings');
  const apply = dialog.locator('[data-action=host]');
  await page.evaluate(() => {
    Object.assign(window.desktopInfo, {
      hostConnected:true, hostInstance:'old-host-instance',
      backendPending:true, hostVersion:'2.2.0', backendVersion:'2.3.8',
      hostStatus:{ready:false,busy_workspaces:['default']}
    });
  });
  await expect(apply).toBeVisible();
  await expect(apply).toBeDisabled();
  await expect(dialog.locator('#clat-desktop-host-update')).toContainText('2.2.0');
  await page.evaluate(() => {
    window.CLATWorkbenchState = {snapshot:()=>({text:false,images:false}),hasOwners:()=>true};
    const input = document.createElement('textarea');
    input.id = 'prompt';
    input.value = 'draft to keep';
    document.body.append(input);
    window.desktopInfo.hostStatus = {ready:true,busy_workspaces:[]};
  });
  await expect(apply).toBeEnabled();
  // The autonomous timer must not bypass the same draft guard.
  await page.waitForTimeout(1200);
  expect(await page.evaluate(() => window.desktopCalls.some(c=>c.command==='desktop_activate_backend'))).toBe(false);
  await apply.click();
  await expect(dialog.locator('#clat-desktop-update')).toContainText(await localized(page,'desktop.draft_warning'));
  expect(await page.locator('#prompt').inputValue()).toBe('draft to keep');
  // This welcome-page fixture creates a synthetic textarea without the
  // real workbench composer; explicitly update its DOM value and input event.
  await page.evaluate(() => {
    const input = document.getElementById('prompt');
    input.value = '';
    input.dispatchEvent(new Event('input', {bubbles:true}));
  });
  await expect(page.locator('#prompt')).toHaveValue('');
  await apply.click();
  await expect.poll(()=>page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_activate_backend').length)).toBe(1);
  await expect(apply).toBeHidden();
  await expect(dialog.locator('[data-version=host]')).toContainText('2.3.8');
});

test('install requires a downloaded update and never discards unsent input', async ({page}) => {
  await welcome(page);
  const dialog = page.locator('#clat-desktop-settings');
  await expect(dialog.locator('[data-action=download]')).toBeDisabled();
  await expect(dialog.locator('[data-action=install]')).toBeDisabled();
  await dialog.locator('[data-action=check]').click();
  await expect(dialog.locator('[data-action=download]')).toBeEnabled();
  await expect(dialog.locator('[data-action=install]')).toBeDisabled();
  await dialog.locator('[data-action=download]').click();
  await expect(dialog.locator('[data-action=install]')).toBeEnabled();
  await page.evaluate(() => {
    const input = document.createElement('textarea'); input.id = 'prompt'; input.value = '不能丢失的中文草稿'; document.body.append(input);
  });
  await dialog.locator('[data-action=install]').click();
  await expect(dialog.locator('#clat-desktop-update')).toContainText(await localized(page, 'desktop.draft_warning'));
  const infoCalls = await page.evaluate(() => window.desktopCalls.filter(c => c.command === 'desktop_info').length);
  await page.waitForFunction(count => window.desktopCalls.filter(c => c.command === 'desktop_info').length > count, infoCalls);
  await expect(dialog.locator('#clat-desktop-update')).toContainText(await localized(page, 'desktop.draft_warning'));
  expect(await page.evaluate(() => document.querySelector('#prompt').value)).toBe('不能丢失的中文草稿');
  expect(await page.evaluate(() => window.desktopCalls.filter(c => c.command === 'desktop_install_update'))).toHaveLength(0);
  await page.evaluate(() => { document.querySelector('#prompt').value = ''; });
  await dialog.locator('[data-action=install]').click();
  expect(await page.evaluate(() => window.desktopCalls.filter(c => c.command === 'desktop_install_update'))).toHaveLength(1);
});

test('busy update can be cancelled without stopping the shared Host', async ({page}) => {
  await welcome(page, true);
  const dialog = page.locator('#clat-desktop-settings');
  await expect(dialog.locator('[data-action=install]')).toBeDisabled();
  await expect(dialog.locator('[data-action=cancel]')).toBeEnabled();
  await dialog.locator('[data-action=cancel]').click();
  await expect(dialog.locator('[data-action=install]')).toBeEnabled();
  const commands = await page.evaluate(() => window.desktopCalls.map(c => c.command));
  expect(commands).toContain('desktop_cancel_update');
  expect(commands).not.toContain('desktop_stop_host');
});

test('waiting for installation prevents new unsaved text and cancellation restores editing', async ({page}) => {
  await welcome(page);
  const dialog = page.locator('#clat-desktop-settings');
  await dialog.locator('[data-action=check]').click();
  await expect(dialog.locator('[data-action=download]')).toBeEnabled();
  await dialog.locator('[data-action=download]').click();
  await expect(dialog.locator('[data-action=install]')).toBeEnabled();
  await page.evaluate(() => {
    window.deferDesktopInstall = true;
    const input = document.createElement('textarea'); input.id = 'prompt'; document.body.append(input);
  });
  await dialog.locator('[data-action=install]').click();
  await expect(page.locator('#prompt')).not.toBeEditable();
  await expect(dialog.locator('[data-action=cancel]')).toBeEnabled();
  await dialog.locator('[data-action=cancel]').click();
  await expect(page.locator('#prompt')).toBeEditable();
});

test('connection failure and recovery refresh on welcome and in settings', async ({page}) => {
  await welcome(page);
  await page.evaluate(() => {
    Object.assign(window.desktopInfo, { hostVersion:null, hostConnected:false, backendPending:false,
      connectionError:'后台协议不兼容，请从当前客户端重新启动后台。' });
  });
  await expect(page.locator('#status')).toContainText('后台协议不兼容');
  // Reopen to refresh the about panel immediately, without changing native state.
  await page.locator('[data-action=close]').click();
  await page.locator('#settings').click();
  await expect(page.locator('#clat-desktop-versions')).toContainText(await localized(page, 'desktop.not_connected'));
  await expect(page.locator('[data-action=stop]')).toBeDisabled();
  await expect(page.locator('#clat-desktop-update')).toContainText('后台协议不兼容');
  await page.evaluate(() => Object.assign(window.desktopInfo, {
    hostVersion:'2.2.0',hostConnected:true,backendPending:false,connectionError:null,
  }));
  await expect(page.locator('#status')).toContainText(await localized(page, 'desktop.welcome'));
  await page.locator('[data-action=close]').click();
  await page.locator('#settings').click();
  await expect(page.locator('#clat-desktop-versions')).toContainText('2.2.0');
  await expect(page.locator('[data-action=stop]')).toBeEnabled();
  expect(await page.evaluate(() => window.desktopCalls.some(c => c.command === 'desktop_stop_host'))).toBe(false);
});

test('three desktop languages switch without reloading or losing a draft and pending update', async ({page}) => {
  await welcome(page,true);
  await page.evaluate(()=>{ const input=document.createElement('textarea'); input.id='prompt'; input.value='中文草稿 {path}';document.body.append(input); window.marker={}; });
  const dialog=page.locator('#clat-desktop-settings');
  const language=dialog.locator('[data-language-select]');
  for(const id of ['en','zh-Hant','zh-Hans']) {
    await language.selectOption(id);
    const close = await localized(page, 'common.close');
    const button=dialog.locator('[data-action=close]');
    await expect(button).toHaveAccessibleName(close);

    await expect(page.locator('#prompt')).toHaveValue('中文草稿 {path}');
    await expect(dialog.locator('[data-action=cancel]')).toBeEnabled();
    expect(await page.evaluate(()=>!!window.marker)).toBe(true);
  }
  const commands=await page.evaluate(()=>window.desktopCalls.map(c=>c.command));
  expect(commands.filter(c=>!['desktop_info','desktop_locale','desktop_preferences','desktop_take_tray_intent','desktop_window'].includes(c))).toEqual([]);
});

test('native menu opens update panel and starts exactly one check',async({page})=>{
  await welcome(page);
  await page.locator('[data-action=close]').click();
  await page.evaluate(()=>window.desktopEvents['desktop-check-update']?.({payload:null}));
  await expect(page.locator('#clat-desktop-settings')).toBeVisible();
  await expect.poll(()=>page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_check_update').length)).toBe(1);
  await expect(page.locator('[data-action=download]')).toBeEnabled();
});
test('slow check excludes repeated page and native menu actions',async({page})=>{
  await welcome(page); await page.evaluate(()=>{window.deferDesktopCheck=true;});
  await page.locator('[data-action=check]').click();
  await expect(page.locator('[data-action=check]')).toBeDisabled();
  await page.evaluate(()=>window.desktopEvents['desktop-check-update']?.({payload:null}));
  expect(await page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_check_update').length)).toBe(1);
  await page.evaluate(()=>window.finishDesktopCheck());
  await expect(page.locator('[data-action=download]')).toBeEnabled();
});
test('failed update explanation changes language and offers manual recovery without losing state',async({page})=>{
  await welcome(page);
  await page.evaluate(()=>{window.desktopCheckError={key:'update.index_network',args:{},fallback:'network failure'};});
  await page.locator('[data-action=check]').click();
  await expect(page.locator('#clat-desktop-update')).toContainText(await localized(page, 'update.index_network'));
  await page.locator('#clat-desktop-settings [data-language-select]').selectOption('en');
  await expect(page.locator('#clat-desktop-update')).toContainText(await localized(page, 'update.index_network'));
  await expect(page.locator('a[data-update-manual]')).toHaveAttribute('href','https://github.com/artec/clat/releases/latest');
  await page.evaluate(()=>{window.desktopCheckError=null;});
  await page.locator('[data-action=check]').click();
  await expect(page.locator('[data-action=download]')).toBeEnabled();
});
test('image-only and composing drafts cannot start installation',async({page})=>{
  await welcome(page); await page.locator('[data-action=check]').click();await page.locator('[data-action=download]').click();
  await page.evaluate(()=>{
    const input=document.createElement('textarea');input.id='prompt';document.body.append(input);
    const rail=document.createElement('div');rail.id='attachment-rail';rail.innerHTML='<article class="attachment-chip">image.png</article>';document.body.append(rail);
  });
  await page.locator('[data-action=install]').click();
  await expect(page.locator('#clat-desktop-update')).toContainText(await localized(page, 'desktop.draft_warning'));
  await page.evaluate(()=>{document.querySelector('#attachment-rail').remove();document.querySelector('#prompt').dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));});
  await page.locator('[data-action=install]').click();
  expect(await page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_install_update').length)).toBe(0);
  await page.evaluate(()=>document.querySelector('#prompt').dispatchEvent(new CompositionEvent('compositionend',{bubbles:true})));
  await page.locator('[data-action=install]').click();
  expect(await page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_install_update').length)).toBe(1);
});

test('native installation disables cancellation and quit without blocking status refresh',async({page})=>{
  await welcome(page,true);
  await page.evaluate(()=>Object.assign(window.desktopInfo,{updatePhase:'installing',updateCancellable:false,updatePresentation:{key:'update.installing',args:{},fallback:'Installing'}}));
  await expect(page.locator('[data-action=cancel]')).toBeDisabled();
  await expect(page.locator('[data-action=quit]')).toBeDisabled();
  await expect(page.locator('[data-action=stop]')).toBeDisabled();
  await expect(page.locator('#clat-desktop-update')).toContainText(await localized(page, 'update.installing'));
  await page.locator('#clat-desktop-settings [data-language-select]').selectOption('en');
  await expect(page.locator('#clat-desktop-update')).toContainText(await localized(page, 'update.installing'));
});

test('tray update opens About with the verified package ready to install', async ({ page }) => {
  await welcome(page);
  const dialog = page.locator('#clat-desktop-settings');
  await dialog.locator('[data-action=close]').click();
  await page.evaluate(() => {
    Object.assign(window.desktopInfo, { updateAvailable: true, downloaded: true, updateVersion: '2.2.0' });
    window.desktopTrayIntent = { settings: true, openUpdate: true };
    window.desktopEvents['desktop-tray-intent']();
  });
  await expect(dialog).toBeVisible();
  await expect(dialog.locator('[data-action=install]')).toBeEnabled();
  expect(await page.evaluate(() => window.desktopCalls.filter(call =>
    ['desktop_check_update', 'desktop_download_update', 'desktop_install_update'].includes(call.command)
  ))).toEqual([]);
});

test('verified package remains installable after a native install error',async({page})=>{
  await welcome(page);
  await page.locator('[data-action=check]').click();await page.locator('[data-action=download]').click();
  await page.evaluate(()=>{
    const invoke=window.__TAURI__.core.invoke;let first=true;
    window.__TAURI__.core.invoke=async(command,args)=>{
      if(command==='desktop_install_update'&&first){first=false;throw {key:'update.install_failed',args:{detail:'fixture disk full'},fallback:'Install failed'};}
      return invoke(command,args);
    };
  });
  await page.locator('[data-action=install]').click();
  await expect(page.locator('#clat-desktop-update')).toContainText('fixture disk full');
  await expect(page.locator('[data-action=install]')).toBeEnabled();
  await expect(page.locator('[data-action=download]')).toBeDisabled();
  await page.locator('[data-action=install]').click();
  expect(await page.evaluate(()=>window.desktopCalls.filter(c=>c.command==='desktop_install_update').length)).toBe(1);
});

test('native navigation respects unsaved work owned outside the visible composer', async ({page}) => {
  await welcome(page);
  await page.evaluate(() => {
    window.addEventListener('clat-desktop-action-request', event => event.preventDefault());
    window.desktopInfo.updateAvailable = true;
    window.desktopInfo.downloaded = true;
  });
  await expect(page.locator('[data-action=install]')).toBeEnabled();
  await page.locator('[data-action=install]').click();
  await page.locator('[data-action=open]').click();
  const actions = await page.evaluate(() => window.desktopCalls.filter(call =>
    ['desktop_install_update','desktop_open_project'].includes(call.command)));
  expect(actions).toEqual([]);
});

test('refresh reconnects the backend only after requesting missing Accessibility access', async ({page}) => {
  await welcome(page);
  await page.addScriptTag({path: path.resolve(ui, '../../web/project-context.js')});
  await page.addScriptTag({path: path.resolve(ui, '../../web/computer-use-preview.js')});
  const settingsSource = fs.readFileSync(path.resolve(ui, '../../web/settings-pages.js'), 'utf8');
  await page.evaluate(() => {
    const settings = document.createElement('div');
    settings.innerHTML = '<nav class="settings-nav"></nav><div class="settings-content"></div>';
    document.body.append(settings);
    const host = {active: null, changed() {}};
    const context = CLATProjectContext.create(settings, 'default', host);
    host.active = context;
    Object.assign(window, {
      computerUseContext: context,
      activateComputerUseContext: active => { host.active = active ? context : null; },
      dom: {'settings-dialog': settings},
      currentSettingsCategory: 'computer-use',
      accessGranted: true,
      workspacePrefix: 'fixture',
      state: {sessionId:'test',selectionGeneration:1,workbench:{builtin_availability:{'builtin.native_ui':{enabled:true}}}},
      pageIsOpen: () => true,
      rpc: async (_method, {command}) => command.endsWith('request-accessibility')
        ? {message:'request accepted'}
        : {accessibility_granted: window.accessGranted, consents: []},
      el(tag, cls, label) {
        const node = document.createElement(tag);
        node.className = cls;
        if (label) node.textContent = typeof label === 'function' ? label() : label;
        return node;
      },
      settingsGroup(parent, label) {
        const group = document.createElement('div');
        const heading = document.createElement('h4');
        heading.textContent = typeof label === 'function' ? label() : label || '';
        const body = document.createElement('div');
        group.append(heading, body);
        parent.append(group);
        return body;
      },
    });
  });
  await page.addScriptTag({content: `{
    const window = computerUseContext.window, document = computerUseContext.document;
    ${settingsSource}
    installComputerUseSettings();
    dom['settings-dialog'].querySelector('[data-settings-panel="computer-use"]').hidden = false;
    dom['settings-dialog'].dispatchEvent(new Event('clat:page-enter'));
  }`});
  await page.evaluate(() => document.getElementById('clat-desktop-settings').close());
  const refresh = page.locator('[data-action="refresh-accessibility"]');
  const request = page.locator('[data-action="request-accessibility"]');
  const restarts = () => page.evaluate(() => window.desktopCalls.filter(c => c.command === 'desktop_refresh_accessibility').length);
  await refresh.click();
  await expect(refresh).toBeEnabled();
  expect(await restarts()).toBe(0);
  const status = page.locator('[data-settings-panel="computer-use"] [role="status"]');
  await page.evaluate(() => {
    window.accessGranted = false;
    dom['settings-dialog'].dispatchEvent(new Event('clat:page-enter'));
  });
  await expect(request).toBeVisible();
  await refresh.click();
  await expect(refresh).toBeEnabled();
  expect(await restarts()).toBe(0);
  await request.click();
  await expect(status).toHaveText('request accepted');
  expect(await restarts()).toBe(0);
  await page.evaluate(() => { activateComputerUseContext(false); });
  await refresh.click();
  await expect(status).toHaveText(await localized(page, 'cua_settings.restart_unavailable'));
  expect(await restarts()).toBe(0);
  await page.evaluate(() => { activateComputerUseContext(true); });
  await page.evaluate(() => {
    window.blockBackendStop = event => event.preventDefault();
    window.addEventListener('clat-desktop-action-request', window.blockBackendStop);
  });
  await refresh.click();
  await expect(status).toHaveText(await localized(page, 'desktop.draft_warning'));
  expect(await restarts()).toBe(0);
  await page.evaluate(() => window.removeEventListener('clat-desktop-action-request', window.blockBackendStop));
  await refresh.click();
  await expect.poll(restarts).toBe(1);
  await expect(refresh).toBeEnabled();
  await refresh.click();
  await expect(refresh).toBeEnabled();
  expect(await restarts()).toBe(1);
});
