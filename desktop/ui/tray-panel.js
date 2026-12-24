const ICONS = {
  deepseek: "tray-icons/deepseek.svg",
  glm: "tray-icons/glm.svg",
  kimi: "tray-icons/kimi.svg",
  minimax: "tray-icons/minimax.svg",
  qwen: "tray-icons/qwen.svg",
  hy: "tray-icons/hy.svg",
  va: "tray-icons/va.svg",
  opencode: "tray-icons/opencode.svg"
};

const card = document.getElementById("card");
const version = document.getElementById("version");
const settings = document.getElementById("settings");
const allowanceTab = document.getElementById("tab-allowance");
const recentTab = document.getElementById("tab-recent");
const allowanceList = document.getElementById("allowance");
const recentList = document.getElementById("recent");
const openButton = document.getElementById("open");
const quitButton = document.getElementById("quit");

function invoke(command, args) {
  return window.__TAURI__.core.invoke(command, args);
}

function act(action, id) {
  return invoke("desktop_tray_panel_act", { act: { action, id } });
}

const KIMI = '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="#027AFF" d="M19.738 5.776c.163-.209.306-.4.457-.585.07-.087.064-.153-.004-.244-.655-.861-.717-1.817-.34-2.787.283-.73.909-1.072 1.674-1.145.477-.045.945.004 1.379.236.57.305.902.77 1.01 1.412.086.512.07 1.012-.075 1.508-.257.878-.888 1.333-1.753 1.448-.718.096-1.446.108-2.17.157-.056.004-.113 0-.178 0z"/><path d="M17.962 1.844h-4.326l-3.425 7.81H5.369V1.878H1.5V22h3.87v-8.477h6.824a3.025 3.025 0 002.743-1.75V22h3.87v-8.477a3.87 3.87 0 00-3.588-3.86v-.01h-2.125a3.94 3.94 0 002.323-2.12l2.545-5.689z"/></svg>';

function badge(icon) {
  const mark = document.createElement("span");
  const src = ICONS[icon];
  const scale = icon === "kimi" || icon === "minimax" || icon === "va" ? " compact" : icon === "hy" ? " slight" : "";
  mark.className = "badge" + (src ? "" : " generic") + scale + (icon === "opencode" ? " opencode" : "");
  if (!src) {
    mark.textContent = "•";
    return mark;
  }
  if (icon === "kimi") {
    mark.innerHTML = KIMI;
    return mark;
  }
  const image = document.createElement("img");
  image.src = src;
  image.alt = "";
  mark.append(image);
  return mark;
}

function labeled(className, text, tone) {
  const node = document.createElement("span");
  node.className = className + (tone ? " tone-" + tone : "");
  node.textContent = text;
  return node;
}

function meter(ratio, tone, mark) {
  const wrap = document.createElement("span");
  wrap.className = "meter tone-" + tone;
  const track = document.createElement("span");
  track.className = "bar";
  const fill = document.createElement("span");
  const width = Math.max(0, Math.min(100, ratio));
  fill.style.width = width + "%";
  track.append(fill);
  track.setAttribute("role", "meter");
  track.setAttribute("aria-valuemin", "0");
  track.setAttribute("aria-valuemax", "100");
  track.setAttribute("aria-valuenow", String(Math.round(width)));
  wrap.append(track);
  if (Number.isFinite(mark)) {
    const tick = document.createElement("span");
    tick.className = "tick";
    tick.style.left = Math.max(1, Math.min(99, mark * 100)) + "%";
    wrap.append(tick);
  }
  return wrap;
}

let countdownWidth = "";

function when(text, tone) {
  const node = document.createElement("span");
  node.className = "when" + (text && tone ? " tone-" + tone : "");
  node.dataset.max = countdownWidth;
  const label = document.createElement("span");
  label.textContent = text;
  node.append(label);
  return node;
}

function metricRow(reading) {
  const balance = !reading.window && !reading.countdown;
  const metric = document.createElement("div");
  metric.className = "metric" + (balance ? " balance" : "");
  if (!balance) metric.append(labeled("window", reading.window || "", reading.tone));
  if (reading.percent == null) {
    if (!balance) metric.append(document.createElement("span"));
  } else {
    metric.append(meter(reading.percent, reading.tone, reading.line));
  }
  const tone = reading.percent == null ? "flat" : reading.tone;
  metric.append(labeled("value", reading.value, tone));
  if (!balance) metric.append(when(reading.countdown || "", reading.tone));
  return metric;
}

function allowanceRow(row) {
  const item = document.createElement("article");
  const head = document.createElement("div");
  head.className = "head";
  const name = document.createElement("span");
  name.className = "name";
  name.textContent = row.name;
  head.append(badge(row.icon), name);
  item.append(head);
  const meters = document.createElement("div");
  meters.className = "meters";
  const readings = row.meters && row.meters.length ? row.meters : [{ value: "—", tone: "flat" }];
  for (const reading of readings) meters.append(metricRow(reading));
  item.append(meters);
  return item;
}

function recentRow(row) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "recent";
  const title = document.createElement("strong");
  title.textContent = row.title;
  const project = document.createElement("small");
  project.textContent = row.project;
  const copy = document.createElement("span");
  copy.className = "copy";
  copy.append(title, project);
  button.append(copy);
  if (row.ended) {
    const ended = document.createElement("time");
    ended.textContent = row.ended;
    button.append(ended);
  }
  button.addEventListener("click", () => act("recent", row.id));
  return button;
}

function fill(list, rows, empty, render) {
  list.replaceChildren();
  if (!rows.length) {
    list.append(labeled("empty", empty));
    return;
  }
  for (const row of rows) list.append(render(row));
}

function fitCard() {
  const height = Math.ceil(card.getBoundingClientRect().height);
  if (height > 0) {
    return invoke("desktop_tray_panel_fit", {
      height,
      pixelRatio: window.devicePixelRatio || 1,
    });
  }
  return Promise.resolve();
}

function showTab(name) {
  const allowance = name === "allowance";
  allowanceTab.setAttribute("aria-selected", String(allowance));
  recentTab.setAttribute("aria-selected", String(!allowance));
  allowanceList.hidden = !allowance;
  recentList.hidden = allowance;
  fitCard().catch(() => {});
}

async function render() {
  try {
    const snapshot = await invoke("desktop_tray_panel_snapshot");
    const texts = snapshot.texts;
    countdownWidth = texts.countdownWidth || "";
    allowanceTab.textContent = texts.allowance;
    recentTab.textContent = texts.recent;
    settings.setAttribute("aria-label", texts.settings);
    openButton.querySelector(".pair span").textContent = texts.openMain;
    quitButton.querySelector(".pair span").textContent = texts.quit;
    version.textContent = snapshot.subtitle;
    version.dataset.update = String(snapshot.update);
    version.disabled = !snapshot.update;
    if (snapshot.loading) {
      allowanceList.replaceChildren(labeled("empty", texts.loading));
    } else {
      fill(allowanceList, snapshot.allowances, texts.emptyAllowance, allowanceRow);
    }
    fill(recentList, snapshot.recents, texts.emptyRecent, recentRow);
    await fitCard();
  } finally {
    await invoke("desktop_tray_panel_reveal").catch(() => {});
    await fitCard().catch(() => {});
  }
}

allowanceTab.addEventListener("click", () => showTab("allowance"));
recentTab.addEventListener("click", () => showTab("recent"));
settings.addEventListener("click", () => act("settings"));
openButton.addEventListener("click", () => act("open"));
quitButton.addEventListener("click", () => act("quit"));
version.addEventListener("click", () => {
  if (version.dataset.update === "true") act("update");
});

window.__TAURI__.event.listen("tray-panel-refresh", () => {
  render().catch(() => {});
});

let lastPixelRatio = window.devicePixelRatio || 1;
function observePixelRatio(ratio) {
  const query = window.matchMedia?.(`(resolution: ${ratio}dppx)`);
  query?.addEventListener("change", updatePixelRatio, { once: true });
}
function updatePixelRatio() {
  const next = window.devicePixelRatio || 1;
  if (next === lastPixelRatio) return;
  lastPixelRatio = next;
  observePixelRatio(next);
  void fitCard().catch(() => {});
}
window.addEventListener("resize", updatePixelRatio);
observePixelRatio(lastPixelRatio);

render().catch(() => {});
void card;
