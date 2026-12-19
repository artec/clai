const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

class FakeNode {
  constructor(tag, css, content) {
    this.tag = tag;
    this.css = css;
    this.text = typeof content === 'function' ? content() : content;
    this.children = [];
    this.handlers = {};
    this.parent = null;
    // 表单控件的 DOM 初值是空串（settings-models 读 key.value.trim()）。
    if (tag === 'input' || tag === 'select') this.value = '';
    const classes = new Set();
    // toggle 按 DOM 语义落进集合，供断言读取（is-current / has-key）。
    this.classList = {
      add(...names) { names.forEach(name => classes.add(name)); },
      toggle(name, force) {
        const on = force === undefined ? !classes.has(name) : Boolean(force);
        if (on) classes.add(name); else classes.delete(name);
        return on;
      },
      contains: name => classes.has(name),
    };
  }
  adopt(children) { for (const child of children) child.parent = this; }
  append(...children) { this.adopt(children); this.children.push(...children); }
  replaceChildren(...children) { this.adopt(children); this.children = [...children]; }
  closest(selector) {
    for (let node = this; node; node = node.parent) if (node.tag === selector) return node;
    return null;
  }
  setAttribute() {}
  removeAttribute() {}
  addEventListener(event, handler) { this.handlers[event] = handler; }
  querySelectorAll(tag) {
    return this.children.flatMap(child => [
      ...(child.tag === tag ? [child] : []),
      ...child.querySelectorAll(tag),
    ]);
  }
  remove() {}
}

function harness(view, update = () => {}) {
  const host = new FakeNode('div');
  const calls = [];
  const scope = {
    el: (tag, css, content) => new FakeNode(tag, css, content),
    // 产品 bundle 里 svgIcon 来自 app.js（同一函数作用域提升）；单测 VM
    // 只载 settings-models.js，按 app.js 契约给一个返回节点的桩。
    svgIcon: name => new FakeNode('span', '', name),
    modelField: name => name === 'presets' ? host : new FakeNode('div'),
    modelCapabilityName: name => name,
    settingsUi: key => key,
    CLATI18n: {attribute() {}, bind() {}, msg: key => key},
    rpc: async (method, params) => {
      calls.push({method, params});
      if (method === 'model.preset.tier') view.kimi_tier = params.tier;
      update(method, params);
    },
    refreshWorkbench: async () => {},
    modelAction: async (_button, callback) => {
      try { await callback(); await scope.refreshModelSettings(); }
      catch (error) { scope.error = error.message; }
    },
  };
  scope.refreshModelSettings = async () => scope.renderSettingsPresets(view);
  vm.createContext(scope);
  vm.runInContext(fs.readFileSync('web/settings-models.js', 'utf8'), scope);
  const card = vendor => host.children.find(element => element.children[0].children[0].text === vendor);
  const kimi = () => card('Kimi Coding Plan');
  const tier = () => kimi().children[0].children.find(node => node.css === 'model-vendor-entry');
  return {scope, host, calls, card, kimi, tier};
}
const kimiPreset = {id: 'k3.1-pro', name: 'Kimi K3.1 Pro',
  vendor: 'Kimi Coding Plan', image_input: true};
const qwenPreset = {id: 'qwen4-max', name: 'Qwen4 Max',
  vendor: 'Qwen Token Plan', image_input: true};
const glmPreset = {id: 'glm-5.3', name: 'GLM 5.3', vendor: 'GLM Coding Plan'};

test('Kimi tier radios use the Qwen heading layout and persist selection immediately', async () => {
  // 凭据批后卡上按钮是「Use model」：有密钥草稿或已存密钥才可用
  // （settings_ui.key_required）。Kimi 给一个已存密钥槽，Qwen 保持未配置，
  // 同一份 view 覆盖两头合同。
  const view = {presets: [qwenPreset, kimiPreset], active_profile: null,
    current: {preset: 'qwen4-max'}, kimi_tier: 'plus', qwen_entry: 'aliyun',
    preset_keys: [{vendor: 'Kimi Coding Plan', configured: true}]};
  const h = harness(view);
  h.scope.renderSettingsPresets(view);
  const tier = h.tier();
  assert.equal(tier.tag, 'div');
  assert.equal(tier.css, 'model-vendor-entry');
  const radios = tier.querySelectorAll('input');
  assert.deepEqual(radios.map(r => r.value), ['plus', 'pro']);
  assert.equal(radios[0].checked, true);
  assert.equal(radios[1].checked, false);

  // 当前厂商卡带 is-current；未配置密钥的路由 Use model 禁用且不发 RPC。
  assert.equal(h.card('Qwen Token Plan').classList.contains('is-current'), true);
  assert.equal(h.kimi().classList.contains('is-current'), false);
  const keylessApply = h.card('Qwen Token Plan').children[1].children[2];
  assert.equal(keylessApply.disabled, true);
  await keylessApply.onclick();
  assert.equal(h.calls.length, 0);

  // Inactive Kimi: changing the account tier commits now, before Apply.
  tier.handlers.change({target: radios[1]});
  assert.equal(h.kimi().children[1].children[2].disabled, true);
  await new Promise(setImmediate);
  assert.equal(h.calls.length, 1);
  assert.equal(h.calls[0].method, 'model.preset.tier');
  assert.equal(h.calls[0].params.tier, 'pro');
  assert.equal(radios[1].checked, true);
  assert.equal(h.kimi().children[1].children[2].disabled, false);

  // Re-render and switch active model: persisted server view stays authoritative.
  view.current.preset = 'k3.1-pro';
  h.scope.renderSettingsPresets(view);
  assert.equal(h.tier().querySelectorAll('input')[1].checked, true);
  assert.equal(h.kimi().classList.contains('is-current'), true);
  h.kimi().children[1].children[0].value = 'k3.1-pro';
  await h.kimi().children[1].children[2].onclick();
  assert.equal(h.calls.at(-1).method, 'model.preset.select');
  assert.equal(h.calls.at(-1).params.id, 'k3.1-pro');
  // 输入框里的已存密钥掩码只是显示态，不随请求提交。
  assert.equal(h.calls.at(-1).params.api_key, undefined);
});

test('GLM sends the chosen entry with Apply and switches an active model immediately', async () => {
  const view = {presets: [qwenPreset, glmPreset], active_profile: null,
    current: {preset: qwenPreset.id}, qwen_entry: 'qianwen', glm_entry: 'bigmodel'};
  let rejected = false;
  const h = harness(view, (method, params) => {
    if (rejected) throw Error('fixture failure');
    if (method === 'model.preset.select') view.current.preset = params.id;
    if (params.entry) view.glm_entry = params.entry;
  });
  h.scope.renderSettingsPresets(view);
  const [heading, controls] = h.card(glmPreset.vendor).children;
  const group = heading.children.find(node => node.css === 'model-vendor-entry');
  const [bigmodel, zai] = group.querySelectorAll('input');
  // 凭据工作批后 controls 第二子节点是 model-key-field 包装器（input + 动作组），
  // 行为合同不变（Apply 携带 input 的 api_key），取件按新结构入轨。
  const [select, keyField, apply] = controls.children;
  const key = keyField.children[0];
  assert.equal(bigmodel.checked, true);
  group.handlers.change({target: zai});
  h.scope.renderSettingsPresets(view);
  assert.equal(zai.checked, true);
  assert.equal(h.calls.length, 0);
  select.value = glmPreset.id;
  key.value = 'international-key';
  await apply.onclick();
  assert.equal(h.calls[0].method, 'model.preset.select');
  assert.equal(h.calls[0].params.entry, 'zai');
  assert.equal(h.calls[0].params.api_key, 'international-key');
  assert.equal(key.value, '');
  assert.equal(zai.checked, true);

  rejected = true;
  key.value = 'domestic-key';
  group.handlers.change({target: bigmodel});
  assert.equal(bigmodel.disabled && zai.disabled, true);
  await new Promise(setImmediate);
  assert.equal(zai.checked, true);
  assert.equal(key.value, 'domestic-key');

  rejected = false;
  group.handlers.change({target: bigmodel});
  await new Promise(setImmediate);
  assert.equal(h.calls.at(-1).method, 'model.preset.entry');
  assert.equal(h.calls.at(-1).params.entry, 'bigmodel');
  assert.equal(h.calls.at(-1).params.api_key, 'domestic-key');
  assert.equal(bigmodel.checked, true);
  assert.equal(key.value, '');
  assert.equal(view.qwen_entry, 'qianwen');
});
