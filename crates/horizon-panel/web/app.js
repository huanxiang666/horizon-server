"use strict";

const $ = (id) => document.getElementById(id);
const PAGES = {
  dashboard: ["仪表盘", "服务器运行状态、资源使用和最近日志"],
  files: ["文件管理", "浏览服务器目录，编辑文本文件与配置"],
  config: ["配置文件", "直接编辑 server.toml，保存后重启生效"],
  settings: ["服务器设置", "崩溃自动重启、内存与 CPU 使用上限"],
  logs: ["日志", "查看服务器最新日志"],
};

const state = {
  me: null,
  page: "dashboard",
  status: null,
  config: null,
  job: null,
  lastJobKey: "",
  filePath: "",
  editing: null,
  original: "",
  pollTimer: null,
  jobTimer: null,
};

async function rawFetch(method, path, body) {
  return fetch(path, {
    method,
    credentials: "same-origin",
    headers: {
      "X-Panel": "1",
      ...(body === undefined ? {} : { "Content-Type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

async function api(method, path, body) {
  let response;
  try {
    response = await rawFetch(method, path, body);
  } catch (e) {
    throw new Error("面板没有响应");
  }
  const data = await response.json().catch(() => ({}));
  if (response.status === 401) {
    showLogin();
    throw new Error("登录已失效，请重新登录");
  }
  if (response.status === 403 && data.code === "must_change_password") {
    showChange();
    throw new Error(data.error || "请先修改默认密码");
  }
  if (!response.ok) throw new Error(data.error || `请求失败 (${response.status})`);
  return data;
}

let toastTimer = null;
function toast(message, kind = "") {
  const el = $("toast");
  el.textContent = message;
  el.className = `toast ${kind}`.trim();
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, 5200);
}

function showLogin() {
  stopPolling();
  $("login").hidden = false;
  $("change").hidden = true;
  $("app").hidden = true;
  $("login-pass").value = "";
  $("login-error").hidden = true;
}

function showChange() {
  stopPolling();
  $("login").hidden = true;
  $("change").hidden = false;
  $("app").hidden = true;
  $("change-current").value = "";
  $("change-new").value = "";
  $("change-confirm").value = "";
  $("change-error").hidden = true;
}

function showApp() {
  $("login").hidden = true;
  $("change").hidden = true;
  $("app").hidden = false;
  $("me-line").textContent = `${state.me?.username || "admin"} · 面板 v${state.me?.version || ""}`;
  switchPage(state.page);
  startPolling();
}

function stopPolling() {
  if (state.pollTimer) clearInterval(state.pollTimer);
  if (state.jobTimer) clearInterval(state.jobTimer);
  state.pollTimer = null;
  state.jobTimer = null;
}

function startPolling() {
  stopPolling();
  loadStatus();
  state.pollTimer = setInterval(loadStatus, 3000);
  state.jobTimer = setInterval(loadJob, 1200);
}

function switchPage(page) {
  state.page = page;
  for (const section of document.querySelectorAll("section.page")) {
    section.hidden = section.dataset.page !== page;
  }
  for (const button of document.querySelectorAll("#nav button")) {
    button.classList.toggle("active", button.dataset.page === page);
  }
  $("page-title").textContent = PAGES[page][0];
  $("page-lead").textContent = PAGES[page][1];
  if (page === "dashboard") loadDashboardLogs();
  if (page === "files") loadFiles(state.filePath);
  if (page === "config") loadConfigEditor();
  if (page === "settings") loadSettings();
  if (page === "logs") loadLogs();
}

function phaseLabel(phase) {
  return {
    running: "运行中",
    starting: "启动中",
    restarting: "重启中",
    stopping: "停止中",
    stopped: "已停止",
    unknown: "未知",
  }[phase] || phase || "未知";
}

function fmtDuration(seconds) {
  if (seconds == null) return "–";
  const s = Number(seconds);
  const d = Math.floor(s / 86400);
  const h = Math.floor(s / 3600) % 24;
  const m = Math.floor(s / 60) % 60;
  if (d) return `${d} 天 ${h} 小时`;
  if (h) return `${h} 小时 ${m} 分钟`;
  return `${m} 分钟 ${Math.floor(s % 60)} 秒`;
}

function fmtBytes(bytes) {
  if (bytes == null) return "–";
  const n = Number(bytes);
  if (n >= 1073741824) return `${(n / 1073741824).toFixed(2)} GB`;
  if (n >= 1048576) return `${(n / 1048576).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(n / 1024))} KB`;
}

function fmtDate(seconds) {
  if (!seconds) return "";
  const date = new Date(seconds * 1000);
  return date.toLocaleString();
}

async function loadStatus() {
  try {
    const status = await api("GET", "/api/status");
    state.status = status;
    renderStatus(status);
  } catch (e) {
    renderStatus({ phase: "unknown", error: e.message });
  }
}

function renderStatus(status) {
  const phase = status.phase || "unknown";
  const pill = $("phase-pill");
  pill.textContent = phaseLabel(phase);
  pill.className = `pill ${phase}`;
  $("s-phase").textContent = phaseLabel(phase);
  const uptime = status.engine_uptime_seconds ?? status.uptime_seconds;
  $("s-uptime").textContent = uptime == null ? (status.error || "–") : `已运行 ${fmtDuration(uptime)}`;
  const sample = status.sample || {};
  const game = sample.game || {};
  $("s-tps").textContent = game.tps == null ? "–" : Number(game.tps).toFixed(1);
  const mspt = game.mspt?.average;
  $("s-mspt").textContent = mspt == null ? "–" : `MSPT ${Number(mspt).toFixed(2)} ms`;
  const players = Array.isArray(game.players) ? game.players.length : null;
  $("s-players").textContent = players == null ? "–" : String(players);
  $("s-maxplayers").textContent = game.max_players == null ? "–" : `上限 ${game.max_players}`;
  $("s-ram").textContent = fmtBytes(sample.rss_bytes);
  $("s-cpu").textContent = sample.cpu_percent == null ? "–" : `${Number(sample.cpu_percent).toFixed(1)}%`;
  $("s-crashes").textContent = status.crashes == null ? "–" : String(status.crashes);
  $("s-lastcrash").textContent = status.last_crash ? `最近：${status.last_crash}` : "无崩溃记录";
  $("f-dir").textContent = state.me?.server_dir || "–";
  $("f-bind").textContent = state.me?.bind || "–";
  $("f-cert").textContent = state.me?.cert_fingerprint || "–";
  const running = phase === "running" || phase === "starting" || phase === "restarting" || phase === "stopping";
  $("start").disabled = running || (state.job && state.job.running);
  $("stop").disabled = phase === "stopped" || (state.job && state.job.running);
  $("restart").disabled = phase === "stopped" || (state.job && state.job.running);
}

async function loadJob() {
  try {
    const job = await api("GET", "/api/job");
    state.job = job;
    renderJob(job);
    if (!job.running && job.success !== null && job.success !== undefined) {
      const key = `${job.action}|${job.success}|${job.output || ""}`;
      if (key !== state.lastJobKey) {
        state.lastJobKey = key;
        const text = job.output?.trim() || (job.success ? "完成" : "失败");
        toast(`${job.action} ${job.success ? "完成" : "失败"}\n${text.slice(0, 800)}`, job.success ? "good" : "bad");
        loadStatus();
      }
    }
  } catch (e) {
    // 401 already handled
  }
}

function renderJob(job) {
  if (!job || !job.action) {
    $("f-job").textContent = "空闲";
    return;
  }
  $("f-job").textContent = `${job.action} ${job.running ? "执行中…" : job.success ? "完成" : "失败"}`;
}

async function serverAction(action) {
  try {
    await api("POST", `/api/server/${action}`);
    toast(`已发送 ${action} 指令`, "good");
    loadJob();
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function loadDashboardLogs() {
  try {
    const data = await api("GET", "/api/logs?lines=40");
    $("dash-logs").textContent = data.logs || "暂无日志。";
  } catch (e) {
    $("dash-logs").textContent = e.message;
  }
}

async function loadLogs() {
  const lines = Math.max(10, Math.min(2000, Number($("logs-lines").value) || 200));
  try {
    const data = await api("GET", `/api/logs?lines=${lines}`);
    $("logs-text").textContent = data.logs || "暂无日志。";
  } catch (e) {
    $("logs-text").textContent = e.message;
  }
}

async function loadFiles(path) {
  try {
    const data = await api("GET", `/api/files?path=${encodeURIComponent(path || "")}`);
    state.filePath = data.path || "";
    $("files-path").textContent = `/${state.filePath}`;
    const list = $("file-list");
    list.replaceChildren();
    if (!data.entries.length) {
      const empty = document.createElement("div");
      empty.className = "file-row";
      empty.textContent = "这个目录是空的";
      list.append(empty);
    }
    for (const entry of data.entries) {
      const row = document.createElement("div");
      row.className = `file-row ${entry.is_dir ? "dir" : "file"}`;
      const icon = document.createElement("span");
      icon.textContent = entry.is_dir ? "📁" : "📄";
      const name = document.createElement("span");
      name.className = "name";
      name.textContent = entry.name;
      const meta = document.createElement("span");
      meta.className = "size";
      meta.textContent = entry.is_dir ? "目录" : fmtBytes(entry.size);
      meta.title = entry.modified ? fmtDate(entry.modified) : "";
      row.append(icon, name, meta);
      row.addEventListener("click", () => {
        if (entry.is_dir) loadFiles(entry.path);
        else openEditor(entry.path);
      });
      list.append(row);
    }
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function openEditor(path) {
  try {
    const data = await api("GET", `/api/files/read?path=${encodeURIComponent(path)}`);
    state.editing = data.path;
    state.original = data.content;
    $("editor").hidden = false;
    $("editor-path").textContent = data.path;
    $("editor-text").value = data.content;
    $("editor-state").textContent = `已加载 ${fmtBytes(data.size)}`;
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function saveEditor() {
  if (!state.editing) return;
  try {
    await api("POST", "/api/files/write", { path: state.editing, content: $("editor-text").value });
    state.original = $("editor-text").value;
    $("editor-state").textContent = "已保存";
    toast("文件已保存", "good");
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function newFile() {
  const name = window.prompt("新文件名（相对于当前目录）", "new.txt");
  if (!name) return;
  const path = state.filePath ? `${state.filePath}/${name}` : name;
  try {
    await api("POST", "/api/files/write", { path, content: "" });
    await loadFiles(state.filePath);
    await openEditor(path);
    toast("文件已创建", "good");
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function loadConfigEditor() {
  try {
    const data = await api("GET", "/api/files/read?path=server.toml");
    $("config-text").value = data.content;
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function saveConfigEditor() {
  try {
    await api("POST", "/api/files/write", { path: "server.toml", content: $("config-text").value });
    toast("server.toml 已保存；重启服务器后生效", "good");
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function loadSettings() {
  try {
    const data = await api("GET", "/api/config");
    state.config = data.config || {};
    const engine = state.config.engine || {};
    $("set-restart").checked = engine.restart_on_crash !== false;
    const memory = Number(engine.memory_limit_mb || 0);
    $("set-memory-on").checked = memory > 0;
    $("set-memory").value = memory > 0 ? memory : 1024;
    const cpu = Number(engine.cpu_limit_percent || 0);
    $("set-cpu-on").checked = cpu > 0;
    $("set-cpu").value = cpu > 0 ? cpu : 50;
  } catch (e) {
    toast(e.message, "bad");
  }
}

async function saveSettings(event) {
  event.preventDefault();
  const memoryOn = $("set-memory-on").checked;
  const cpuOn = $("set-cpu-on").checked;
  const memory = Math.max(64, Math.min(1048576, Number($("set-memory").value) || 1024));
  const cpu = Math.max(1, Math.min(100, Number($("set-cpu").value) || 50));
  $("set-memory").value = memory;
  $("set-cpu").value = cpu;
  const changes = {
    "engine.restart_on_crash": $("set-restart").checked,
    "engine.memory_limit_mb": memoryOn ? memory : 0,
    "engine.cpu_limit_percent": cpuOn ? cpu : 0,
  };
  try {
    const data = await api("PATCH", "/api/config", { changes });
    $("settings-state").textContent = "已保存；资源限制需重启服务器生效";
    toast(data.output?.trim() || "设置已保存；重启服务器后生效", "good");
    await loadSettings();
  } catch (e) {
    $("settings-state").textContent = "";
    toast(e.message, "bad");
  }
}

function bindEvents() {
  $("login-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    $("login-error").hidden = true;
    try {
      const response = await rawFetch("POST", "/api/login", {
        username: $("login-user").value,
        password: $("login-pass").value,
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(data.error || `登录失败 (${response.status})`);
      state.me = { username: data.username, must_change_password: data.must_change_password };
      const me = await api("GET", "/api/me");
      state.me = me;
      if (me.must_change_password) showChange();
      else showApp();
    } catch (e) {
      $("login-error").textContent = e.message;
      $("login-error").hidden = false;
    }
  });

  $("change-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    $("change-error").hidden = true;
    const current = $("change-current").value;
    const next = $("change-new").value;
    if (next !== $("change-confirm").value) {
      $("change-error").textContent = "两次输入的新密码不一致";
      $("change-error").hidden = false;
      return;
    }
    try {
      await api("POST", "/api/change-password", { current, new: next });
      state.me.must_change_password = false;
      toast("密码已修改", "good");
      showApp();
    } catch (e) {
      $("change-error").textContent = e.message;
      $("change-error").hidden = false;
    }
  });

  $("change-logout").addEventListener("click", async () => {
    try { await api("POST", "/api/logout"); } catch (e) {}
    state.me = null;
    showLogin();
  });

  $("logout").addEventListener("click", async () => {
    try { await api("POST", "/api/logout"); } catch (e) {}
    state.me = null;
    showLogin();
  });

  for (const button of document.querySelectorAll("#nav button")) {
    button.addEventListener("click", () => switchPage(button.dataset.page));
  }
  $("start").addEventListener("click", () => serverAction("start"));
  $("stop").addEventListener("click", () => serverAction("stop"));
  $("restart").addEventListener("click", () => serverAction("restart"));
  $("dash-logs-refresh").addEventListener("click", loadDashboardLogs);
  $("logs-refresh").addEventListener("click", loadLogs);
  $("logs-lines").addEventListener("change", loadLogs);
  $("files-refresh").addEventListener("click", () => loadFiles(state.filePath));
  $("files-up").addEventListener("click", () => {
    if (!state.filePath) return;
    const parts = state.filePath.split("/");
    parts.pop();
    loadFiles(parts.join("/"));
  });
  $("files-new").addEventListener("click", newFile);
  $("editor-save").addEventListener("click", saveEditor);
  $("editor-text").addEventListener("input", () => {
    $("editor-state").textContent = "有未保存修改";
  });
  $("config-reload").addEventListener("click", loadConfigEditor);
  $("config-save").addEventListener("click", saveConfigEditor);
  $("settings-form").addEventListener("submit", saveSettings);
}

async function boot() {
  bindEvents();
  try {
    const response = await rawFetch("GET", "/api/me");
    if (!response.ok) {
      showLogin();
      return;
    }
    const me = await response.json();
    state.me = me;
    if (me.must_change_password) showChange();
    else showApp();
  } catch (e) {
    showLogin();
  }
}

document.addEventListener("DOMContentLoaded", boot);
