const BADGE = {
  deepseek: "D", glm: "G", kimi: "K", minimax: "M", qwen: "Q", hy: "H", va: "V", opencode: ">"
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

function badge(icon) {
  const mark = document.createElement("span");
  mark.className = "badge " + (BADGE[icon] ? icon : "generic");
  mark.textContent = BADGE[icon] || "•";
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
  const metric = document.createElement("div");
  metric.className = "metric";
  metric.append(labeled("window", reading.window || "", reading.tone));
  if (reading.percent == null) {
    metric.append(document.createElement("span"));
  } else {
    metric.append(meter(reading.percent, reading.tone, reading.line));
  }
  const tone = reading.percent == null ? "flat" : reading.tone;
  metric.append(labeled("value", reading.value, tone), when(reading.countdown || "", reading.tone));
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
  button.append(title, project);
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

function showTab(name) {
  const allowance = name === "allowance";
  allowanceTab.setAttribute("aria-selected", String(allowance));
  recentTab.setAttribute("aria-selected", String(!allowance));
  allowanceList.hidden = !allowance;
  recentList.hidden = allowance;
}

async function render() {
  const snapshot = await invoke("desktop_tray_panel_snapshot");
  const texts = snapshot.texts;
  countdownWidth = texts.countdownWidth || "";
  allowanceTab.textContent = texts.allowance;
  recentTab.textContent = texts.recent;
  settings.setAttribute("aria-label", texts.settings);
  openButton.querySelector("span").textContent = texts.openMain;
  quitButton.querySelector("span").textContent = texts.quit;
  version.textContent = snapshot.subtitle;
  version.dataset.update = String(snapshot.update);
  version.disabled = !snapshot.update;
  if (snapshot.loading) {
    allowanceList.replaceChildren(labeled("empty", texts.loading));
  } else {
    fill(allowanceList, snapshot.allowances, texts.emptyAllowance, allowanceRow);
  }
  fill(recentList, snapshot.recents, texts.emptyRecent, recentRow);
  const height = Math.ceil(card.getBoundingClientRect().height);
  if (height > 0) {
    await invoke("desktop_tray_panel_fit", { height });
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
render().catch(() => {});
void card;
