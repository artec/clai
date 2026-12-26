const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function loadModelFamilyModule() {
  const src = fs.readFileSync('web/app.js', 'utf8');
  const iconStart = src.indexOf('const ICON_PATHS =');
  const iconEnd = src.indexOf('function sidebarToolButton(');
  assert.ok(iconStart >= 0 && iconEnd > iconStart, 'unable to slice ICON_PATHS and svgIcon');
  const familyStart = src.indexOf('// 按模型家族匹配单色极简线稿图标');
  const familyEnd = src.indexOf('function renderModelIdentity(');
  assert.ok(familyStart >= 0 && familyEnd > familyStart, 'unable to slice modelFamilyIcon helpers');

  const triggerSvg = {
    tagName: 'SVG',
    classList: { add() {}, contains: () => false },
    replacedWith: null,
    replaceWith(next) {
      trigger.children[0] = next;
      this.replacedWith = next;
    },
  };
  const chevronSvg = {
    tagName: 'SVG',
    classList: { add() {}, contains: name => name === 'picker-chevron' },
  };
  const trigger = {
    dataset: {},
    children: [triggerSvg, chevronSvg],
    querySelector(sel) {
      if (sel === 'svg:not(.picker-chevron)') return this.children.find(c => !c.classList.contains('picker-chevron')) || null;
      return null;
    },
    prepend(node) { this.children.unshift(node); },
  };

  const scope = {
    Set,
    Array,
    RegExp,
    dom: { 'model-picker-trigger': trigger },
    document: {
      createElementNS(_ns, tag) {
        const attrs = new Map();
        const classes = new Set();
        const children = [];
        return {
          tagName: tag.toUpperCase(),
          attrs,
          children,
          classList: {
            add: (...names) => names.forEach(n => classes.add(n)),
            contains: name => classes.has(name),
          },
          setAttribute: (k, v) => attrs.set(k, v),
          appendChild: child => children.push(child),
          replaceWith(next) {
            const idx = trigger.children.indexOf(this);
            if (idx >= 0) trigger.children[idx] = next;
          },
        };
      },
    },
  };
  vm.createContext(scope);
  vm.runInContext(src.slice(iconStart, iconEnd), scope);
  vm.runInContext(src.slice(familyStart, familyEnd), scope);
  return { scope, trigger, chevronSvg };
}

test('every model family icon key exists in ICON_PATHS with non-empty single-color paths', () => {
  const { scope } = loadModelFamilyModule();
  const keys = vm.runInContext("['model-default', ...MODEL_FAMILY_RULES.map(r => r[0])]", scope);
  const unique = new Set(keys);
  assert.equal(unique.size, keys.length, 'duplicate model icon key in MODEL_FAMILY_RULES');
  // model-grok 使用渐细黑洞视界单色剪影以还原引力透镜尖端，仍随 currentColor 渲染；其余均走等宽描边管线。
  const allowedFill = new Set(['model-grok']);
  for (const key of keys) {
    const paths = vm.runInContext(`ICON_PATHS[${JSON.stringify(key)}]`, scope);
    assert.ok(Array.isArray(paths) && paths.length > 0, `missing ICON_PATHS entry for ${key}`);
    assert.equal(vm.runInContext(`FILL_ICONS.has(${JSON.stringify(key)})`, scope), allowedFill.has(key),
      `unexpected FILL_ICONS pipeline for ${key}`);
  }
});

test('all built-in preset models and aggregator routes map to their true model family without vendor bleed', () => {
  const { scope } = loadModelFamilyModule();
  const cases = [
    // DeepSeek（含第三方聚合入口：百炼、VA、Hy、MiniMax、OpenCode）
    [{ model: 'deepseek-flash', vendor: 'DeepSeek' }, 'model-deepseek'],
    [{ model: 'deepseek-v4-pro', vendor: 'DeepSeek' }, 'model-deepseek'],
    [{ model: 'deepseek-v4.1-flash-1214', vendor: 'Qwen Token Plan' }, 'model-deepseek'],
    [{ model: 'DeepSeek-Flash', vendor: 'MiniMax M Plan' }, 'model-deepseek'],
    [{ model: 'deepseek-v4.1-flash', vendor: 'VA Token Plan' }, 'model-deepseek'],
    [{ model: 'deepseek-v4-pro', vendor: 'Hy Token Plan' }, 'model-deepseek'],
    // GLM（含百炼 / VA / Hy / OpenCode）
    [{ model: 'glm-5.4', vendor: 'GLM Coding Plan' }, 'model-glm'],
    [{ model: 'glm-5.3-flash', vendor: 'VA Token Plan' }, 'model-glm'],
    [{ model: 'glm-5.3', vendor: 'Qwen Token Plan' }, 'model-glm'],
    // Kimi / Moonshot
    [{ model: 'k3.1-pro', vendor: 'Kimi Coding Plan' }, 'model-kimi'],
    [{ model: 'k3.1-pro-highspeed', vendor: 'Kimi Coding Plan' }, 'model-kimi'],
    [{ model: 'k3.2-flash', vendor: 'Kimi Coding Plan' }, 'model-kimi'],
    [{ model: 'kimi-for-coding', vendor: 'Kimi Coding Plan' }, 'model-kimi'],
    [{ model: 'kimi-k3.1-pro', vendor: 'Hy Token Plan' }, 'model-kimi'],
    [{ model: 'moonshot-v1-128k' }, 'model-kimi'],
    // Qwen
    [{ model: 'qwen4-max', vendor: 'Qwen Token Plan' }, 'model-qwen'],
    [{ model: 'qwen3.8-flash', vendor: 'OpenCode Go' }, 'model-qwen'],
    [{ model: 'qwq-32b' }, 'model-qwen'],
    // MiniMax
    [{ model: 'MiniMax-M4', vendor: 'MiniMax M Plan' }, 'model-minimax'],
    [{ model: 'MiniMax-M3.1-Flash', vendor: 'MiniMax M Plan' }, 'model-minimax'],
    [{ model: 'minimax-m4', vendor: 'VA Token Plan' }, 'model-minimax'],
    // Doubao / Seed
    [{ model: 'doubao-seed-2.1-pro', vendor: 'VA Token Plan' }, 'model-doubao'],
    [{ model: 'doubao-seed-2.1-lite', vendor: 'VA Token Plan' }, 'model-doubao'],
    [{ model: 'seed-1.6-thinking' }, 'model-doubao'],
    // Hunyuan 混元
    [{ model: 'hy4', vendor: 'Hy Token Plan' }, 'model-hunyuan'],
    [{ model: 'hy4-flash', vendor: 'Hy Token Plan' }, 'model-hunyuan'],
    [{ model: 'hunyuan-turbos' }, 'model-hunyuan'],
    // StepFun 阶跃星辰
    [{ model: 'step-5', vendor: 'Hy Token Plan' }, 'model-step'],
    [{ model: 'step-5', vendor: 'OpenCode Go' }, 'model-step'],
    // 海外四大内置闭源（OpenCode Go）与常见自定义家族
    [{ model: 'claude-haiku-5.5', vendor: 'OpenCode Go' }, 'model-claude'],
    [{ model: 'anthropic/claude-sonnet-4.5' }, 'model-claude'],
    [{ model: 'gpt-6-luna', vendor: 'OpenCode Go' }, 'model-openai'],
    [{ model: 'o3-mini' }, 'model-openai'],
    [{ model: 'o4-mini' }, 'model-openai'],
    [{ model: 'openai/codex-mini' }, 'model-openai'],
    [{ model: 'gemini-4-argon', vendor: 'OpenCode Go' }, 'model-gemini'],
    [{ model: 'gemma-3-27b' }, 'model-gemini'],
    [{ model: 'grok-4.7', vendor: 'OpenCode Go' }, 'model-grok'],
    // 扩展知名模型家族
    [{ model: 'meta-llama/llama-4-maverick' }, 'model-llama'],
    [{ model: 'mistral-large-latest' }, 'model-mistral'],
    [{ model: 'codestral-2501' }, 'model-mistral'],
    [{ model: 'devstral-small' }, 'model-mistral'],
    [{ model: 'mimo-v2-flash' }, 'model-mimo'],
    [{ model: 'xiaomi/mimo-7b' }, 'model-mimo'],
    [{ model: 'ernie-4.5-turbo' }, 'model-ernie'],
    // 端点别名兜底到自定义配置名
    [{ model: 'ep-20261225-custom', active_profile: 'Doubao Seed 2.1' }, 'model-doubao'],
    // 未知/易混淆词优雅回退至统一图标，不误判
    [{ model: 'something-custom', vendor: 'VA Token Plan' }, 'model-default'],
    [{ model: 'hybrid-router-v1' }, 'model-default'],
    [{ model: 'next-step-assistant' }, 'model-default'],
    [{ model: 'hero3-local' }, 'model-default'],
    [null, 'model-default'],
    [{}, 'model-default'],
  ];
  for (const [input, expected] of cases) {
    assert.equal(scope.modelFamilyIcon(input), expected, `unexpected icon for ${JSON.stringify(input)}`);
  }
});

test('renderModelPickerIcon swaps only the leading icon SVG and preserves picker chevron', () => {
  const { scope, trigger, chevronSvg } = loadModelFamilyModule();

  scope.renderModelPickerIcon({ model: 'deepseek-v4.1-flash-1214', vendor: 'Qwen Token Plan' });
  assert.equal(trigger.dataset.modelFamily, 'model-deepseek');
  const first = trigger.children[0];
  assert.equal(first.classList.contains('model-family-icon'), true);
  assert.equal(first.attrs.get('aria-hidden'), 'true');
  assert.strictEqual(trigger.children[1], chevronSvg);

  // 同家族重复渲染不重建 DOM
  scope.renderModelPickerIcon({ model: 'deepseek-v4-pro', vendor: 'DeepSeek' });
  assert.strictEqual(trigger.children[0], first);

  // 切换到其他家族时即时替换，回到未知模型时恢复默认图标
  scope.renderModelPickerIcon({ model: 'k3.1-pro', vendor: 'Kimi Coding Plan' });
  assert.equal(trigger.dataset.modelFamily, 'model-kimi');
  assert.notStrictEqual(trigger.children[0], first);
  assert.strictEqual(trigger.children[1], chevronSvg);

  scope.renderModelPickerIcon({ model: 'my-local-gguf' });
  assert.equal(trigger.dataset.modelFamily, 'model-default');
});
