"use strict";

const $ = (id) => document.getElementById(id);
const PAGES = {
  dashboard: ["仪表盘", "服务器运行状态、资源使用和最近日志"],
  files: ["文件管理", "浏览、上传、下载、重命名和打包服务器文件"],
  terminals: ["终端", "游戏控制台与多个自定义终端（Shell、frp 等）"],
  gateways: ["跨版本组件", "管理 ViaProxy 与 Geyser Java 组件的启停、日志和配置"],
  startup: ["启动脚本", "查看和修改服务器目录中的启动脚本"],
  config: ["配置文件", "直接编辑 server.toml，保存后重启生效"],
  settings: ["服务器设置", "崩溃自动重启、内存与 CPU 使用上限"],
  cert: ["HTTPS 证书", "使用自签证书，或上传自己的 PEM 证书和私钥"],
  logs: ["日志", "查看服务器最新日志"],
  account: ["账户安全", "登录后随时修改管理员密码"],
};

const state = {
  me: null,
  page: "dashboard",
  status: null,
  config: null,
  job: null,
  lastJobKey: "",
  pollTimer: null,
  jobTimer: null,
  filePath: "",
  files: [],
  editors: [],
  activeEditor: -1,
  configOriginal: "",
  startupScripts: [],
  startupSelected: "",
  terminals: [],
  activeTerminal: null,
  terminalTimer: null,
  terminalBusy: false,
  terminalHistory: [],
  historyIndex: -1,
  autoTerminalTried: false,
  gateways: [],
  gatewayLogId: null,
  gatewayLogName: "",
  gatewayTimer: null,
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
  stopTerminalPolling();
  stopGatewayPolling();
  $("login").hidden = false;
  $("change").hidden = true;
  $("app").hidden = true;
  closeEditorModal();
  $("login-pass").value = "";
  $("login-error").hidden = true;
}

function showChange() {
  stopPolling();
  stopTerminalPolling();
  stopGatewayPolling();
  $("login").hidden = true;
  $("change").hidden = false;
  $("app").hidden = true;
  closeEditorModal();
  $("change-current").value = "";
  $("change-new").value = "";
  $("change-confirm").value = "";
  $("change-error").hidden = true;
}

function showApp() {
  $("login").hidden = true;
  $("change").hidden = true;
  $("app").hidden = false;
  $("me-line").textContent = `${state.me?.username || "admin"} · 面板 v${state.me?.version || ""}${state.me?.cert_custom ? " · 自定义证书" : ""}`;
  switchPage(state.page, true);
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

function stopTerminalPolling() {
  if (state.terminalTimer) clearInterval(state.terminalTimer);
  state.terminalTimer = null;
}

function startTerminalPolling() {
  stopTerminalPolling();
  loadTerminalOutput();
  state.terminalTimer = setInterval(loadTerminalOutput, 1500);
}

function switchPage(page, force = false) {
  if (!PAGES[page]) page = "dashboard";
  state.page = page;
  for (const section of document.querySelectorAll("section.page")) {
    section.hidden = section.dataset.page !== page;
  }
  for (const button of document.querySelectorAll("#nav button")) {
    button.classList.toggle("active", button.dataset.page === page);
  }
  $("page-title").textContent = PAGES[page][0];
  $("page-lead").textContent = PAGES[page][1];
  if (page === "terminals") startTerminalPolling();
  else stopTerminalPolling();
  if (page === "gateways") {
    loadGateways();
    startGatewayPolling();
  } else {
    stopGatewayPolling();
  }
  if (page === "dashboard") loadDashboardLogs();
  if (page === "files") loadFiles(state.filePath);
  if (page === "terminals") loadTerminals(!state.autoTerminalTried);
  if (page === "startup") loadStartup();
  if (page === "config") loadConfigEditor();
  if (page === "settings") loadSettings();
  if (page === "cert") loadCert();
  if (page === "logs") loadLogs();
  if (force) {
    // 重新进入页面时恢复滚动到底部
    const output = $("terminal-output");
    if (output) output.scrollTop = output.scrollHeight;
  }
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
    // api() handles session expiry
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

/* ---------------- Syntax highlighting ---------------- */

const CODE_KEYWORDS = new Set([
  "if", "then", "else", "elif", "fi", "for", "do", "done", "case", "esac", "while", "until",
  "function", "in", "export", "local", "readonly", "return", "set", "unset", "source", "shift",
  "import", "from", "const", "let", "var", "class", "extends", "new", "this", "throw", "try",
  "catch", "finally", "async", "await", "yield", "typeof", "instanceof", "delete", "void",
  "default", "switch", "break", "continue", "def", "lambda", "with", "as", "pass", "raise",
  "echo", "printf", "exec", "cd", "pwd", "read", "test", "true", "false", "null", "none",
]);
const CODE_LITERALS = new Set(["true", "false", "null", "none", "yes", "no", "on", "off", "auto"]);

function escapeHtml(value) {
  return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function tok(kind, text) {
  return `<span class="tok-${kind}">${escapeHtml(text)}</span>`;
}

function langFromPath(path) {
  const name = (path || "").split("/").pop().toLowerCase();
  const ext = name.includes(".") ? name.split(".").pop() : "";
  if (ext === "toml") return "toml";
  if (["properties", "ini", "conf", "cfg", "env"].includes(ext)) return "properties";
  if (["yaml", "yml"].includes(ext)) return "yaml";
  if (ext === "json" || ext === "jsonc") return "json";
  if (["sh", "bash", "zsh"].includes(ext)) return "sh";
  if (["js", "mjs", "cjs", "ts"].includes(ext)) return "js";
  if (ext === "css") return "css";
  if (["html", "htm", "xml", "svg"].includes(ext)) return "html";
  if (["md", "markdown"].includes(ext)) return "md";
  if (ext === "log") return "log";
  if (ext === "bat" || ext === "cmd") return "sh";
  return "text";
}

function lineStart(code, i) {
  return code.lastIndexOf("\n", i - 1) + 1;
}

function nextNonSpace(code, i) {
  while (i < code.length && (code[i] === " " || code[i] === "\t")) i++;
  return i;
}

function blankBefore(code, i) {
  return code.slice(lineStart(code, i), i).trim() === "";
}

function highlightCode(code, lang) {
  let out = "";
  let i = 0;
  const n = code.length;
  const hashComment = ["toml", "properties", "yaml", "sh", "log"].includes(lang);
  const slashComment = lang === "js" || lang === "css";
  while (i < n) {
    const ch = code[i];
    if (lang === "html" && code.startsWith("<!--", i)) {
      const endAt = code.indexOf("-->", i + 4);
      const end = endAt < 0 ? n : endAt + 3;
      out += tok("comment", code.slice(i, end));
      i = end;
      continue;
    }
    if ((lang === "js" || lang === "css") && code.startsWith("/*", i)) {
      const endAt = code.indexOf("*/", i + 2);
      const end = endAt < 0 ? n : endAt + 2;
      out += tok("comment", code.slice(i, end));
      i = end;
      continue;
    }
    if (hashComment && ch === "#" && (i === 0 || /\s/.test(code[i - 1]) || code[i - 1] === ";")) {
      let end = code.indexOf("\n", i);
      if (end < 0) end = n;
      out += tok("comment", code.slice(i, end));
      i = end;
      continue;
    }
    if (slashComment && code.startsWith("//", i)) {
      let end = code.indexOf("\n", i);
      if (end < 0) end = n;
      out += tok("comment", code.slice(i, end));
      i = end;
      continue;
    }
    if (lang === "md" && ch === "#" && blankBefore(code, i)) {
      let end = code.indexOf("\n", i);
      if (end < 0) end = n;
      out += tok("section", code.slice(i, end));
      i = end;
      continue;
    }
    if (lang === "html" && ch === "<") {
      let end = i + 1;
      let quote = "";
      while (end < n) {
        const c = code[end];
        if (quote) {
          if (c === quote) quote = "";
        } else if (c === "\"" || c === "'") {
          quote = c;
        } else if (c === ">") {
          end++;
          break;
        }
        end++;
      }
      out += tok("tag", code.slice(i, end));
      i = end;
      continue;
    }
    if (ch === "\"" || ch === "'" || (ch === "`" && (lang === "js" || lang === "sh"))) {
      const start = i;
      const quote = ch;
      i++;
      while (i < n) {
        if (code[i] === "\\" && lang !== "toml") {
          i += 2;
          continue;
        }
        if (code[i] === quote) {
          i++;
          break;
        }
        if (code[i] === "\n" && quote !== "`") break;
        i++;
      }
      const raw = code.slice(start, i);
      const after = nextNonSpace(code, i);
      const isKey = (lang === "json" || lang === "yaml") && code[after] === ":";
      out += tok(isKey ? "key" : "string", raw);
      continue;
    }
    if ((lang === "toml" || lang === "properties") && ch === "[" && blankBefore(code, i)) {
      let end = code.indexOf("]", i);
      if (end < 0 || code.slice(i, end).includes("\n")) {
        end = code.indexOf("\n", i);
        if (end < 0) end = n;
      } else {
        end++;
      }
      out += tok("section", code.slice(i, end));
      i = end;
      continue;
    }
    if (lang === "sh" && ch === "$") {
      const match = /^\$(\{[^}\n]*\}|[A-Za-z_][A-Za-z0-9_]*|[0-9@*#?$!-])/.exec(code.slice(i));
      if (match) {
        out += tok("variable", match[0]);
        i += match[0].length;
        continue;
      }
    }
    if (/[0-9]/.test(ch) && (i === 0 || !/[A-Za-z0-9_]/.test(code[i - 1]))) {
      const match = /^(0x[0-9A-Fa-f]+|0b[01]+|[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)/.exec(code.slice(i));
      if (match) {
        out += tok("number", match[0]);
        i += match[0].length;
        continue;
      }
    }
    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      i++;
      while (i < n && /[A-Za-z0-9_-]/.test(code[i])) i++;
      const word = code.slice(start, i);
      const after = nextNonSpace(code, i);
      const isKey = ["toml", "properties", "yaml"].includes(lang)
        && (code[after] === "=" || code[after] === ":")
        && blankBefore(code, start);
      if (isKey) out += tok("key", word);
      else if (CODE_LITERALS.has(word.toLowerCase())) out += tok("literal", word);
      else if (CODE_KEYWORDS.has(word)) out += tok("keyword", word);
      else out += escapeHtml(word);
      continue;
    }
    if (ch === "\n") {
      out += "\n";
      i++;
      continue;
    }
    if ("{}[]():;,=+-*/<>!&|.?".includes(ch)) {
      out += tok("punct", ch);
      i++;
      continue;
    }
    out += escapeHtml(ch);
    i++;
  }
  return out;
}

function lineNumbers(text) {
  const count = text.split("\n").length;
  let out = "";
  for (let i = 1; i <= count; i++) out += `${i}${i === count ? "" : "\n"}`;
  return out;
}

function syncCodeScroll(textarea, highlight, gutter) {
  highlight.scrollTop = textarea.scrollTop;
  highlight.scrollLeft = textarea.scrollLeft;
  gutter.scrollTop = textarea.scrollTop;
}

/* ---------------- File editor (multi-tab + highlighting) ---------------- */

function captureEditor() {
  const index = state.activeEditor;
  if (index < 0 || !state.editors[index]) return;
  const editor = state.editors[index];
  const textarea = $("editor-text");
  const text = textarea.value;
  if (editor) {
    editor.content = text;
    editor.dirty = editor.original !== text;
    editor.selectionStart = textarea.selectionStart;
    editor.selectionEnd = textarea.selectionEnd;
    editor.scrollTop = textarea.scrollTop;
  }
}

function renderEditorTabs() {
  const box = $("editor-tabs");
  box.replaceChildren();
  state.editors.forEach((editor, index) => {
    const tab = document.createElement("div");
    tab.className = `editor-tab${index === state.activeEditor ? " active" : ""}`;
    const name = document.createElement("button");
    name.type = "button";
    name.className = "tab-name";
    name.textContent = `${editor.dirty ? "● " : ""}${editor.path.split("/").pop()}`;
    name.title = editor.path;
    name.addEventListener("click", () => {
      captureEditor();
      state.activeEditor = index;
      renderEditor();
    });
    const close = document.createElement("button");
    close.type = "button";
    close.className = "tab-close";
    close.textContent = "×";
    close.title = "关闭标签";
    close.addEventListener("click", (event) => {
      event.stopPropagation();
      closeEditor(index);
    });
    tab.append(name, close);
    box.append(tab);
  });
}

function refreshEditorHighlight() {
  const editor = state.editors[state.activeEditor];
  if (!editor) return;
  const lang = langFromPath(editor.path);
  $("editor-highlight-code").innerHTML = highlightCode(editor.content, lang);
  $("editor-gutter").textContent = lineNumbers(editor.content);
  $("editor-lang").textContent = lang;
  $("editor-path").textContent = editor.path;
  $("editor-state").textContent = editor.dirty ? "有未保存修改" : "已保存";
  syncCodeScroll($("editor-text"), $("editor-highlight"), $("editor-gutter"));
}

function renderEditor() {
  const editor = state.editors[state.activeEditor];
  if (!editor) {
    closeEditorModal();
    return;
  }
  const textarea = $("editor-text");
  textarea.value = editor.content;
  textarea.setSelectionRange(editor.selectionStart || 0, editor.selectionEnd || 0);
  renderEditorTabs();
  refreshEditorHighlight();
  textarea.focus({ preventScroll: true });
  textarea.scrollTop = editor.scrollTop || 0;
  syncCodeScroll(textarea, $("editor-highlight"), $("editor-gutter"));
}

async function openEditor(path) {
  let index = state.editors.findIndex((editor) => editor.path === path);
  if (index < 0) {
    try {
      const data = await api("GET", `/api/files/read?path=${encodeURIComponent(path)}`);
      index = state.editors.findIndex((editor) => editor.path === data.path);
      if (index < 0) {
        state.editors.push({
          path: data.path,
          original: data.content,
          content: data.content,
          dirty: false,
          selectionStart: 0,
          selectionEnd: 0,
          scrollTop: 0,
        });
        index = state.editors.length - 1;
      }
    } catch (error) {
      toast(error.message, "bad");
      return;
    }
  }
  captureEditor();
  state.activeEditor = index;
  $("editor-modal").hidden = false;
  document.body.classList.add("modal-open");
  renderEditor();
}

function closeEditorModal() {
  $("editor-modal").hidden = true;
  document.body.classList.remove("modal-open");
}

function closeEditor(index) {
  const editor = state.editors[index];
  if (!editor) return;
  if (editor.dirty && !window.confirm(`${editor.path} 有未保存修改，确定关闭吗？`)) return;
  if (state.activeEditor === index) captureEditor();
  state.editors.splice(index, 1);
  if (!state.editors.length) {
    state.activeEditor = -1;
    closeEditorModal();
  } else {
    if (state.activeEditor > index) state.activeEditor--;
    else if (state.activeEditor === index) state.activeEditor = Math.min(index, state.editors.length - 1);
    renderEditor();
  }
}

async function saveEditor() {
  captureEditor();
  const editor = state.editors[state.activeEditor];
  if (!editor) return;
  try {
    await api("POST", "/api/files/write", { path: editor.path, content: editor.content });
    editor.original = editor.content;
    editor.dirty = false;
    renderEditorTabs();
    $("editor-state").textContent = "已保存";
    toast("文件已保存", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

/* ---------------- Files ---------------- */

async function loadFiles(path) {
  try {
    const data = await api("GET", `/api/files?path=${encodeURIComponent(path || "")}`);
    state.filePath = data.path || "";
    state.files = data.entries || [];
    $("files-path").textContent = `/${state.filePath}`;
    renderFiles();
  } catch (error) {
    toast(error.message, "bad");
  }
}

function fileButton(label, title, handler, danger = false) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = `ghost small${danger ? " danger" : ""}`;
  button.textContent = label;
  button.title = title;
  button.addEventListener("click", (event) => {
    event.stopPropagation();
    handler();
  });
  return button;
}

function renderFiles() {
  const list = $("file-list");
  list.replaceChildren();
  if (!state.files.length) {
    const empty = document.createElement("div");
    empty.className = "file-row";
    empty.textContent = "这个目录是空的";
    list.append(empty);
    return;
  }
  for (const entry of state.files) {
    const row = document.createElement("div");
    row.className = `file-row ${entry.is_dir ? "dir" : "file"}`;
    const icon = document.createElement("span");
    icon.textContent = entry.is_dir ? "📁" : "📄";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = entry.name;
    name.title = entry.path;
    name.addEventListener("click", (event) => {
      event.stopPropagation();
      if (entry.is_dir) loadFiles(entry.path);
      else openEditor(entry.path);
    });
    const meta = document.createElement("span");
    meta.className = "size";
    meta.textContent = entry.is_dir ? "目录" : fmtBytes(entry.size);
    meta.title = entry.modified ? fmtDate(entry.modified) : "";
    const actions = document.createElement("div");
    actions.className = "file-actions";
    if (entry.is_dir) {
      actions.append(
        fileButton("打开", "打开目录", () => loadFiles(entry.path)),
        fileButton("打包", "压缩并下载这个目录", () => downloadArchive(entry.path, `${entry.name}.zip`)),
        fileButton("重命名", "重命名", () => renameEntry(entry)),
        fileButton("删除", "删除目录", () => deleteEntry(entry), true),
      );
    } else {
      actions.append(
        fileButton("编辑", "在线编辑", () => openEditor(entry.path)),
        fileButton("下载", "下载文件", () => downloadEntry(entry)),
        fileButton("压缩", "压缩并下载", () => downloadArchive(entry.path, `${entry.name}.zip`)),
        fileButton("重命名", "重命名", () => renameEntry(entry)),
        fileButton("删除", "删除文件", () => deleteEntry(entry), true),
      );
    }
    row.append(icon, name, meta, actions);
    row.addEventListener("click", () => {
      if (entry.is_dir) loadFiles(entry.path);
      else openEditor(entry.path);
    });
    list.append(row);
  }
}

function joinCurrentPath(name) {
  return state.filePath ? `${state.filePath}/${name}` : name;
}

async function newFile() {
  const name = window.prompt("新文件名（相对于当前目录）", "new.txt");
  if (!name) return;
  try {
    await api("POST", "/api/files/write", { path: joinCurrentPath(name), content: "" });
    await loadFiles(state.filePath);
    await openEditor(joinCurrentPath(name));
    toast("文件已创建", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function newFolder() {
  const name = window.prompt("新文件夹名称", "new-folder");
  if (!name) return;
  try {
    await api("POST", "/api/files/mkdir", { path: joinCurrentPath(name) });
    await loadFiles(state.filePath);
    toast("文件夹已创建", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function renameEntry(entry) {
  const name = window.prompt("新名称", entry.name);
  if (!name || name === entry.name) return;
  try {
    await api("POST", "/api/files/rename", { path: entry.path, name });
    await loadFiles(state.filePath);
    toast("已重命名", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function deleteEntry(entry) {
  if (!window.confirm(`确定删除 ${entry.path} 吗？${entry.is_dir ? "\n目录内的所有文件都会被删除。" : ""}`)) return;
  try {
    await api("POST", "/api/files/delete", { path: entry.path });
    await loadFiles(state.filePath);
    toast("已删除", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function saveBlob(blob, name) {
  if (window.showSaveFilePicker) {
    try {
      const handle = await window.showSaveFilePicker({ suggestedName: name });
      const writable = await handle.createWritable();
      await writable.write(blob);
      await writable.close();
      toast("文件已保存", "good");
      return;
    } catch (error) {
      if (error && error.name === "AbortError") return;
      // 浏览器不支持或用户手势失效时退回普通下载
    }
  }
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name;
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), 3000);
  toast("已开始下载", "good");
}

async function downloadUrl(path, fallbackName) {
  try {
    const response = await fetch(path, { credentials: "same-origin" });
    if (response.status === 401) {
      showLogin();
      throw new Error("登录已失效，请重新登录");
    }
    if (!response.ok) {
      const data = await response.json().catch(() => ({}));
      throw new Error(data.error || `下载失败 (${response.status})`);
    }
    const blob = await response.blob();
    await saveBlob(blob, fallbackName);
  } catch (error) {
    toast(error.message, "bad");
  }
}

function downloadEntry(entry) {
  downloadUrl(`/api/files/download?path=${encodeURIComponent(entry.path)}`, entry.name);
}

function downloadArchive(path, name) {
  toast("正在压缩，请稍候…");
  downloadUrl(`/api/files/archive?path=${encodeURIComponent(path)}`, name);
}

async function uploadFiles(fileList) {
  const files = Array.from(fileList);
  if (!files.length) return;
  for (const file of files) {
    let url = `/api/files/upload?path=${encodeURIComponent(state.filePath)}&name=${encodeURIComponent(file.name)}`;
    try {
      let response = await fetch(url, {
        method: "POST",
        credentials: "same-origin",
        headers: { "X-Panel": "1" },
        body: file,
      });
      let data = await response.json().catch(() => ({}));
      if (!response.ok && /已存在/.test(data.error || "") && window.confirm(`${file.name} 已存在，覆盖吗？`)) {
        url += "&overwrite=1";
        response = await fetch(url, {
          method: "POST",
          credentials: "same-origin",
          headers: { "X-Panel": "1" },
          body: file,
        });
        data = await response.json().catch(() => ({}));
      }
      if (!response.ok) throw new Error(data.error || `上传失败 (${response.status})`);
      toast(`已上传 ${file.name}`, "good");
    } catch (error) {
      toast(`${file.name}: ${error.message}`, "bad");
    }
  }
  await loadFiles(state.filePath);
}

/* ---------------- Config editor ---------------- */

function refreshConfigHighlight() {
  const text = $("config-text").value;
  $("config-highlight-code").innerHTML = highlightCode(text, "toml");
  $("config-gutter").textContent = lineNumbers(text);
  syncCodeScroll($("config-text"), $("config-highlight"), $("config-gutter"));
}

async function loadConfigEditor() {
  try {
    const data = await api("GET", "/api/files/read?path=server.toml");
    state.configOriginal = data.content;
    $("config-text").value = data.content;
    refreshConfigHighlight();
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function saveConfigEditor() {
  try {
    await api("POST", "/api/files/write", { path: "server.toml", content: $("config-text").value });
    state.configOriginal = $("config-text").value;
    toast("server.toml 已保存；重启服务器后生效", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

/* ---------------- Settings ---------------- */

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
    state.me = await api("GET", "/api/me");
    $("panel-bind-current").textContent = state.me.bind || "–";
    const configured = state.me.configured_bind || state.me.bind || "";
    const match = /:(\d+)$/.exec(configured);
    if (match) $("set-panel-port").value = match[1];
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function savePanelPort(event) {
  event.preventDefault();
  const port = Number($("set-panel-port").value);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    $("panel-port-state").textContent = "端口必须是 1～65535 的整数";
    return;
  }
  $("panel-port-state").textContent = "正在保存…";
  try {
    const data = await api("POST", "/api/panel/bind", { port });
    state.me = await api("GET", "/api/me");
    $("panel-bind-current").textContent = state.me.bind || "–";
    $("panel-port-state").textContent = data.message || "端口已保存";
    toast(data.message || "端口已保存", "good");
  } catch (error) {
    $("panel-port-state").textContent = "";
    toast(error.message, "bad");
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
  } catch (error) {
    $("settings-state").textContent = "";
    toast(error.message, "bad");
  }
}

/* ---------------- Startup scripts ---------------- */

async function loadStartup() {
  try {
    const data = await api("GET", "/api/files?path=");
    state.startupScripts = (data.entries || []).filter((entry) =>
      !entry.is_dir && /\.(sh|bash|bat|cmd|ps1)$/i.test(entry.name)
    );
    const select = $("startup-select");
    select.replaceChildren();
    for (const entry of state.startupScripts) {
      const option = document.createElement("option");
      option.value = entry.path;
      option.textContent = entry.name;
      select.append(option);
    }
    if (!state.startupScripts.some((entry) => entry.path === state.startupSelected)) {
      state.startupSelected = state.startupScripts[0]?.path || "";
    }
    if (state.startupSelected) select.value = state.startupSelected;
    await previewStartup();
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function previewStartup() {
  const path = state.startupSelected;
  if (!path) {
    $("startup-preview").textContent = "没有找到脚本；可点击“新建脚本”创建 start.sh。";
    return;
  }
  try {
    const data = await api("GET", `/api/files/read?path=${encodeURIComponent(path)}`);
    $("startup-preview").textContent = data.content || "（空文件）";
  } catch (error) {
    $("startup-preview").textContent = error.message;
  }
}

async function newStartupScript() {
  const name = window.prompt("新启动脚本名称", "start.sh");
  if (!name) return;
  try {
    const path = await api("POST", "/api/files/write", { path: name, content: "#!/usr/bin/env bash\ncd \"$(dirname \"$0\")\"\n\n" });
    await loadStartup();
    state.startupSelected = path.path;
    await previewStartup();
    await openEditor(path.path);
    await loadFiles(state.filePath);
    toast("启动脚本已创建，可继续编辑", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

/* ---------------- Certificates ---------------- */

function renderCert(data) {
  $("cert-type").textContent = data.custom ? "自定义证书" : "自签证书";
  $("cert-fingerprint").textContent = data.fingerprint || "–";
  $("cert-path").textContent = data.cert_path || "–";
  if (state.me) {
    state.me.cert_custom = data.custom;
    state.me.cert_fingerprint = data.fingerprint;
  }
  $("me-line").textContent = `${state.me?.username || "admin"} · 面板 v${state.me?.version || ""}${state.me?.cert_custom ? " · 自定义证书" : ""}`;
}

async function loadCert() {
  try {
    renderCert(await api("GET", "/api/cert"));
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function readCertFile(input, target) {
  const file = input.files && input.files[0];
  if (!file) return;
  try {
    target.value = await file.text();
    toast(`已读取 ${file.name}`, "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function installCert() {
  const cert = $("cert-pem").value.trim();
  const key = $("cert-key").value.trim();
  if (!cert || !key) {
    toast("请提供证书和私钥 PEM 内容", "bad");
    return;
  }
  try {
    const data = await api("POST", "/api/cert", { cert, key });
    renderCert(data);
    $("cert-key").value = "";
    toast("证书已安装并生效；请刷新页面并按浏览器提示信任新证书", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function resetCert() {
  if (!window.confirm("确定恢复自签证书吗？自定义证书文件会被移除。")) return;
  try {
    const data = await api("POST", "/api/cert/reset");
    renderCert(data);
    toast("已恢复自签证书；请刷新页面并重新信任证书", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

/* ---------------- Terminal ---------------- */

const GAME_PRESETS = [
  { label: "list", cmd: "list" },
  { label: "tps", cmd: "tps" },
  { label: "save-all", cmd: "save-all" },
  { label: "save-off", cmd: "save-off" },
  { label: "save-on", cmd: "save-on" },
  { label: "whitelist list", cmd: "whitelist list" },
  { label: "time set day", cmd: "time set day" },
  { label: "weather clear", cmd: "weather clear" },
  { label: "say 公告", fill: "say " },
  { label: "op 玩家", fill: "op " },
  { label: "kick 玩家", fill: "kick " },
  { label: "whitelist add", fill: "whitelist add " },
  { label: "stop", cmd: "stop" },
];

const SHELL_PRESETS = [
  { label: "ls -la", cmd: "ls -la" },
  { label: "磁盘占用", cmd: "du -sh * 2>/dev/null | sort -h | tail -20" },
  { label: "内存", cmd: "free -m" },
  { label: "磁盘空间", cmd: "df -h ." },
  { label: "进程", cmd: "ps aux | grep -E 'horizon|frp|java' | grep -v grep" },
  { label: "最新日志", cmd: "tail -n 100 logs/latest.log" },
  { label: "服务器状态", cmd: "./horizon-server --dir . status" },
  { label: "游戏备份", cmd: "./horizon-server --dir . backup" },
];

function activeTerminalInfo() {
  return state.terminals.find((terminal) => terminal.id === state.activeTerminal) || null;
}

function renderTerminalTabs() {
  const box = $("terminal-tabs");
  box.replaceChildren();
  for (const terminal of state.terminals) {
    const tab = document.createElement("div");
    tab.className = `terminal-tab${terminal.id === state.activeTerminal ? " active" : ""}`;
    tab.dataset.id = terminal.id;
    const name = document.createElement("button");
    name.type = "button";
    name.className = `tab-name${terminal.running ? " running" : ""}`;
    name.textContent = terminal.name;
    name.title = terminal.command || terminal.kind;
    name.addEventListener("click", () => switchTerminal(terminal.id));
    const close = document.createElement("button");
    close.type = "button";
    close.className = "tab-close";
    close.textContent = "×";
    close.title = "关闭终端";
    close.addEventListener("click", (event) => {
      event.stopPropagation();
      closeTerminal(terminal.id);
    });
    tab.append(name, close);
    box.append(tab);
  }
}

function renderPresets() {
  const terminal = activeTerminalInfo();
  const box = $("terminal-presets");
  box.replaceChildren();
  if (!terminal) return;
  const presets = terminal.kind === "game" ? GAME_PRESETS : SHELL_PRESETS;
  for (const preset of presets) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = preset.label;
    button.title = preset.fill ? "点击填入命令" : "点击发送";
    button.addEventListener("click", () => {
      if (preset.fill) {
        $("terminal-input").value = preset.fill;
        $("terminal-input").focus();
      } else {
        sendTerminalLine(preset.cmd);
      }
    });
    box.append(button);
  }
}

function updateTerminalMeta() {
  const terminal = activeTerminalInfo();
  if (!terminal) {
    $("terminal-name-label").textContent = "未选择终端";
    $("terminal-status").textContent = "";
    $("terminal-stop").disabled = true;
    $("terminal-restart").disabled = true;
    return;
  }
  $("terminal-name-label").textContent = `${terminal.name}${terminal.command ? ` · ${terminal.command}` : ""}`;
  $("terminal-status").textContent = terminal.kind === "game"
    ? "游戏控制台"
    : terminal.running ? "运行中" : (terminal.exit || "已停止");
  const isShell = terminal.kind !== "game";
  $("terminal-stop").disabled = !isShell || !terminal.running;
  $("terminal-restart").disabled = !isShell;
}

function switchTerminal(id) {
  state.activeTerminal = id;
  state.historyIndex = -1;
  renderTerminalTabs();
  updateTerminalMeta();
  renderPresets();
  loadTerminalOutput();
}

async function loadTerminals(autoCreate = false) {
  try {
    const data = await api("GET", "/api/terminals");
    state.terminals = data.terminals || [];
    if (!state.terminals.length && autoCreate && !state.autoTerminalTried) {
      state.autoTerminalTried = true;
      await createTerminal("game", "游戏控制台", "");
      return;
    }
    if (!state.terminals.some((terminal) => terminal.id === state.activeTerminal)) {
      state.activeTerminal = state.terminals[0]?.id || null;
    }
    renderTerminalTabs();
    updateTerminalMeta();
    renderPresets();
    if (state.activeTerminal) loadTerminalOutput();
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function createTerminal(kind, name, command) {
  try {
    const data = await api("POST", "/api/terminals", { name, kind, command });
    state.activeTerminal = data.terminal.id;
    state.autoTerminalTried = true;
    await loadTerminals();
    toast(`${data.terminal.name} 已创建`, "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function closeTerminal(id) {
  const terminal = state.terminals.find((item) => item.id === id);
  if (!terminal) return;
  if (!window.confirm(`关闭终端“${terminal.name}”？${terminal.kind === "shell" ? "\n其中的进程会停止。" : ""}`)) return;
  try {
    await api("POST", "/api/terminal/close", { id });
    if (state.activeTerminal === id) state.activeTerminal = null;
    state.terminals = state.terminals.filter((item) => item.id !== id);
    if (!state.activeTerminal) state.activeTerminal = state.terminals[0]?.id || null;
    renderTerminalTabs();
    updateTerminalMeta();
    renderPresets();
    if (state.activeTerminal) await loadTerminalOutput();
    else $("terminal-output").textContent = "";
    toast("终端已关闭", "good");
  } catch (error) {
    toast(error.message, "bad");
  }
}

function terminalLineKind(line) {
  if (line.startsWith("> ")) return "term-you";
  if (/\/(ERROR|FATAL)\]/.test(line)) return "term-error";
  if (/\/WARN\]/.test(line)) return "term-warn";
  if (/\]: System chat:/.test(line)) return "term-chat";
  if (/\]: (<[^>]+>|\[[^\]]+\] )/.test(line) && !/\[Supervisor\//.test(line)) return "term-chat";
  return "";
}

function terminalLineElement(line) {
  const span = document.createElement("span");
  span.className = `term-line ${terminalLineKind(line)}`.trim();
  span.textContent = line;
  return span;
}

function renderTerminalOutput(lines, emptyText) {
  const box = $("terminal-output");
  box.replaceChildren();
  if (!lines || !lines.length) {
    box.textContent = emptyText || "（暂无输出）";
    return;
  }
  for (const line of lines) {
    box.append(terminalLineElement(line), document.createTextNode("\n"));
  }
  box.scrollTop = box.scrollHeight;
}

function appendTerminalOutput(lines) {
  const box = $("terminal-output");
  for (const line of lines) {
    box.append(terminalLineElement(line), document.createTextNode("\n"));
  }
  box.scrollTop = box.scrollHeight;
}

async function loadTerminalOutput() {
  if (state.terminalBusy) return;
  const id = state.activeTerminal;
  if (!id) return;
  state.terminalBusy = true;
  const output = $("terminal-output");
  const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 90;
  try {
    const data = await api("GET", `/api/terminal/output?id=${encodeURIComponent(id)}&lines=500`);
    if (state.activeTerminal !== id) return;
    const terminal = data.terminal;
    const index = state.terminals.findIndex((item) => item.id === id);
    if (index >= 0) state.terminals[index] = terminal;
    renderTerminalOutput(data.lines || [], "（暂无输出）");
    if (atBottom) output.scrollTop = output.scrollHeight;
    updateTerminalMeta();
    const tabName = document.querySelector(`.terminal-tab[data-id="${CSS.escape(id)}"] .tab-name`);
    if (tabName) tabName.classList.toggle("running", Boolean(terminal.running));
  } catch (error) {
    if (state.page === "terminals") $("terminal-status").textContent = error.message;
  } finally {
    state.terminalBusy = false;
  }
}

async function sendTerminalLine(line) {
  const id = state.activeTerminal;
  if (!id) {
    toast("请先创建或选择一个终端", "bad");
    return null;
  }
  const text = (line ?? "").trim();
  if (!text) return null;
  try {
    const data = await api("POST", "/api/terminal/input", { id, line: text });
    state.terminalHistory.push(text);
    if (state.terminalHistory.length > 80) state.terminalHistory.shift();
    state.historyIndex = -1;
    $("terminal-input").value = "";
    if (data.output) {
      appendTerminalOutput([`> ${text}`, ...String(data.output).split("\n")]);
    }
    setTimeout(loadTerminalOutput, 180);
    return data;
  } catch (error) {
    toast(error.message, "bad");
    return null;
  }
}

async function terminalAction(action) {
  const id = state.activeTerminal;
  if (!id) return;
  try {
    const data = await api("POST", `/api/terminal/${action}`, { id });
    if (data.terminal) {
      const index = state.terminals.findIndex((item) => item.id === id);
      if (index >= 0) state.terminals[index] = data.terminal;
    }
    updateTerminalMeta();
    toast(action === "stop" ? "已发送停止信号" : "已重启进程", "good");
    setTimeout(loadTerminalOutput, 250);
  } catch (error) {
    toast(error.message, "bad");
  }
}

/* ---------------- Logs ---------------- */

async function loadLogs() {
  const lines = Math.max(10, Math.min(2000, Number($("logs-lines").value) || 200));
  try {
    const data = await api("GET", `/api/logs?lines=${lines}`);
    $("logs-text").textContent = data.logs || "暂无日志。";
  } catch (error) {
    $("logs-text").textContent = error.message;
  }
}

/* ---------------- Cross-version Java gateways ---------------- */

function stopGatewayPolling() {
  if (state.gatewayTimer) clearInterval(state.gatewayTimer);
  state.gatewayTimer = null;
}

function startGatewayPolling() {
  stopGatewayPolling();
  state.gatewayTimer = setInterval(() => {
    if (state.page !== "gateways" || document.hidden) return;
    loadGateways(true);
  }, 4000);
}

async function loadGateways(silent = false) {
  try {
    const data = await api("GET", "/api/gateways");
    state.gateways = data.components || [];
    renderGateways();
    if (state.gatewayLogId) await loadGatewayLogs(true);
  } catch (error) {
    if (!silent) toast(error.message, "bad");
  }
}

function gatewayFact(dl, label, value) {
  const dt = document.createElement("dt");
  dt.textContent = label;
  const dd = document.createElement("dd");
  dd.textContent = value;
  dl.append(dt, dd);
}

function renderGateways() {
  const list = $("gateways-list");
  list.replaceChildren();
  if (!state.gateways.length) {
    const empty = document.createElement("p");
    empty.className = "muted";
    empty.textContent = "没有发现可管理的跨版本组件。";
    list.append(empty);
    return;
  }
  for (const g of state.gateways) {
    const card = document.createElement("article");
    card.className = "gateway-card";
    const head = document.createElement("div");
    head.className = "gateway-head";
    const title = document.createElement("div");
    const name = document.createElement("h3");
    name.textContent = g.name;
    const desc = document.createElement("p");
    desc.className = "hint";
    desc.textContent = g.description || "";
    title.append(name, desc);
    const pill = document.createElement("span");
    pill.className = `pill ${g.running ? "running" : "stopped"}`;
    pill.textContent = g.running ? (g.pid ? `运行中 · PID ${g.pid}` : "运行中") : (g.installed ? "已停止" : "未安装");
    head.append(title, pill);
    card.append(head);

    const facts = document.createElement("dl");
    facts.className = "facts gateway-facts";
    gatewayFact(facts, "JAR", g.jar || "—");
    gatewayFact(facts, "Java", g.java || "未找到 Java");
    gatewayFact(facts, "Java 版本", g.java_version || "—");
    if (g.bind) gatewayFact(facts, "监听", g.bind);
    if (g.backend) gatewayFact(facts, "后端", g.backend);
    gatewayFact(facts, "配置", g.config);
    card.append(facts);
    if (g.error) {
      const error = document.createElement("p");
      error.className = "gateway-error";
      error.textContent = g.error;
      card.append(error);
    }

    const actions = document.createElement("div");
    actions.className = "gateway-actions";
    const addAction = (label, action, kind) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = `${kind} small`;
      button.textContent = label;
      button.disabled = !g.installed || !g.java;
      button.addEventListener("click", () => gatewayAction(g.id, action));
      actions.append(button);
    };
    if (g.running) {
      addAction("重启", "restart", "ghost");
      addAction("停止", "stop", "danger");
    } else {
      addAction("启动", "start", "primary");
    }
    const logButton = document.createElement("button");
    logButton.type = "button";
    logButton.className = "ghost small";
    logButton.textContent = "查看日志";
    logButton.addEventListener("click", () => {
      state.gatewayLogId = g.id;
      state.gatewayLogName = g.name;
      loadGatewayLogs();
    });
    actions.append(logButton);
    const editButton = document.createElement("button");
    editButton.type = "button";
    editButton.className = "ghost small";
    editButton.textContent = "编辑配置";
    editButton.disabled = !g.installed;
    editButton.addEventListener("click", () => openEditor(g.config));
    actions.append(editButton);
    card.append(actions);
    list.append(card);
  }
}

async function gatewayAction(id, action) {
  try {
    await api("POST", `/api/gateways/${action}`, { component: id });
    toast(`组件${action === "start" ? "已启动" : action === "stop" ? "已停止" : "已重启"}`, "good");
    await loadGateways();
    if (state.gatewayLogId === id) await loadGatewayLogs(true);
  } catch (error) {
    toast(error.message, "bad");
  }
}

async function loadGatewayLogs(silent = false) {
  const id = state.gatewayLogId;
  if (!id) {
    $("gateway-logs").textContent = "点击某个组件的“查看日志”后在这里显示。";
    $("gateway-log-name").textContent = "";
    return;
  }
  try {
    const data = await api("GET", `/api/gateways/logs?component=${encodeURIComponent(id)}&lines=200`);
    $("gateway-log-name").textContent = state.gatewayLogName;
    $("gateway-logs").textContent = data.logs || "暂无日志。";
  } catch (error) {
    if (!silent) toast(error.message, "bad");
  }
}

/* ---------------- Events ---------------- */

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
    } catch (error) {
      $("login-error").textContent = error.message;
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
      state.me = await api("GET", "/api/me");
      toast("密码已修改", "good");
      showApp();
    } catch (error) {
      $("change-error").textContent = error.message;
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

  // Files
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
  $("files-mkdir").addEventListener("click", newFolder);
  $("files-upload").addEventListener("click", () => $("file-upload").click());
  $("file-upload").addEventListener("change", async (event) => {
    await uploadFiles(event.target.files);
    event.target.value = "";
  });
  $("files-archive").addEventListener("click", () => {
    const name = state.filePath ? `${state.filePath.split("/").pop()}.zip` : "server.zip";
    downloadArchive(state.filePath, name);
  });

  // Editor modal
  $("editor-save").addEventListener("click", saveEditor);
  $("editor-close").addEventListener("click", closeEditorModal);
  $("editor-text").addEventListener("input", () => {
    captureEditor();
    refreshEditorHighlight();
    renderEditorTabs();
  });
  $("editor-text").addEventListener("scroll", () => {
    syncCodeScroll($("editor-text"), $("editor-highlight"), $("editor-gutter"));
  });
  $("editor-modal").addEventListener("click", (event) => {
    if (event.target === $("editor-modal")) closeEditorModal();
  });

  // Config editor
  $("config-reload").addEventListener("click", loadConfigEditor);
  $("config-save").addEventListener("click", saveConfigEditor);
  $("config-text").addEventListener("input", refreshConfigHighlight);
  $("config-text").addEventListener("scroll", () => {
    syncCodeScroll($("config-text"), $("config-highlight"), $("config-gutter"));
  });
  $("settings-form").addEventListener("submit", saveSettings);
  $("panel-port-form").addEventListener("submit", savePanelPort);

  // Cross-version gateways
  $("gateways-refresh").addEventListener("click", loadGateways);

  // Startup
  $("startup-refresh").addEventListener("click", loadStartup);
  $("startup-select").addEventListener("change", () => {
    state.startupSelected = $("startup-select").value;
    previewStartup();
  });
  $("startup-open").addEventListener("click", () => {
    if (state.startupSelected) openEditor(state.startupSelected);
  });
  $("startup-new").addEventListener("click", newStartupScript);

  // Certificate
  $("cert-file").addEventListener("change", () => readCertFile($("cert-file"), $("cert-pem")));
  $("cert-key-file").addEventListener("change", () => readCertFile($("cert-key-file"), $("cert-key")));
  $("cert-install").addEventListener("click", installCert);
  $("cert-reset").addEventListener("click", resetCert);

  // Terminal
  $("terminal-new-game").addEventListener("click", () => createTerminal("game", "游戏控制台", ""));
  $("terminal-new-shell").addEventListener("click", () => {
    $("terminal-create").hidden = false;
    $("terminal-kind").value = "shell";
    $("terminal-name").value = "";
    $("terminal-command").value = "";
    $("terminal-name").focus();
  });
  $("terminal-create-cancel").addEventListener("click", () => { $("terminal-create").hidden = true; });
  $("terminal-create-go").addEventListener("click", async () => {
    const kind = $("terminal-kind").value;
    const name = $("terminal-name").value.trim();
    const command = kind === "game" ? "" : $("terminal-command").value.trim();
    if (kind === "shell" && !command && !name) {
      toast("给终端起个名称，或填写启动命令", "bad");
      return;
    }
    await createTerminal(kind, name, command);
    $("terminal-create").hidden = true;
  });
  $("terminal-form").addEventListener("submit", (event) => {
    event.preventDefault();
    sendTerminalLine($("terminal-input").value);
  });
  const quickCommands = {
    unregister: { build: (name) => `unregister ${name}` },
    kick: { build: (name) => `kick ${name}` },
    ban: { build: (name, reason) => `ban ${name}${reason ? ` ${reason}` : ""}`, reason: true },
    pardon: { build: (name) => `pardon ${name}` },
    op: { build: (name) => `op ${name}` },
    deop: { build: (name) => `deop ${name}` },
  };
  const quickKind = $("quick-command-kind");
  const quickPlayer = $("quick-command-player");
  const quickReason = $("quick-command-reason");
  const quickResult = $("terminal-quick-result");
  function setQuickResult(text, bad = false) {
    quickResult.textContent = text;
    quickResult.classList.toggle("bad", bad);
  }
  function syncQuickReason() {
    const isBan = quickKind.value === "ban";
    quickReason.disabled = !isBan;
    quickReason.placeholder = isBan ? "原因（可选）" : "原因（仅封禁需要）";
    if (!isBan) quickReason.value = "";
  }
  syncQuickReason();
  quickKind.addEventListener("change", syncQuickReason);
  $("terminal-quick-actions").addEventListener("click", (event) => {
    const button = event.target.closest("button[data-quick]");
    if (!button) return;
    quickKind.value = button.dataset.quick;
    syncQuickReason();
    quickPlayer.focus();
  });
  $("terminal-quick-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    const terminal = activeTerminalInfo();
    if (!terminal || terminal.kind !== "game") {
      setQuickResult("请先选择游戏控制台 / Select the game console first", true);
      return;
    }
    const spec = quickCommands[quickKind.value];
    const name = quickPlayer.value.trim();
    if (!spec || !name) {
      setQuickResult("请填写玩家名 / Player name required", true);
      return;
    }
    const line = spec.build(name, quickReason.value.trim());
    setQuickResult("已发送，等待结果…");
    const data = await sendTerminalLine(line);
    const immediate = (data && data.output ? String(data.output).trim() : "");
    if (immediate) {
      const last = immediate.split("\n").filter((row) => row.trim()).pop() || immediate;
      setQuickResult(last, /错误|失败|error|failed/i.test(last));
      return;
    }
    const id = terminal.id;
    setTimeout(async () => {
      try {
        const output = await api("GET", `/api/terminal/output?id=${encodeURIComponent(id)}&lines=40`);
        const rows = (output.lines || []).map((row) => row.trim()).filter(Boolean);
        const hit = [...rows].reverse().find((row) => /\[accounts\]|已取消注册|未找到账号|unregistered|Account not found/i.test(row)) || rows[rows.length - 1] || "";
        if (hit) setQuickResult(hit, /未找到|错误|失败|error|failed/i.test(hit));
        else setQuickResult("已发送，详见终端输出 / Sent; see terminal output");
      } catch (error) {
        setQuickResult("已发送，详见终端输出 / Sent; see terminal output");
      }
    }, 700);
  });
  $("terminal-stop").addEventListener("click", () => terminalAction("stop"));
  $("terminal-restart").addEventListener("click", () => terminalAction("restart"));
  $("terminal-clear").addEventListener("click", () => {
    const output = $("terminal-output");
    output.scrollTop = output.scrollHeight;
  });
  $("terminal-input").addEventListener("keydown", (event) => {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    if (!state.terminalHistory.length) return;
    if (event.key === "ArrowUp") {
      if (state.historyIndex < 0) state.historyIndex = state.terminalHistory.length - 1;
      else if (state.historyIndex > 0) state.historyIndex--;
    } else {
      if (state.historyIndex < 0) return;
      state.historyIndex++;
      if (state.historyIndex >= state.terminalHistory.length) {
        state.historyIndex = -1;
        $("terminal-input").value = "";
        return;
      }
    }
    $("terminal-input").value = state.terminalHistory[state.historyIndex] || "";
  });

  // Account
  $("account-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    $("account-state").textContent = "";
    const current = $("account-current").value;
    const next = $("account-new").value;
    if (next !== $("account-confirm").value) {
      toast("两次输入的新密码不一致", "bad");
      return;
    }
    try {
      await api("POST", "/api/change-password", { current, new: next });
      $("account-current").value = "";
      $("account-new").value = "";
      $("account-confirm").value = "";
      $("account-state").textContent = "密码已修改";
      toast("管理员密码已修改", "good");
    } catch (error) {
      toast(error.message, "bad");
    }
  });

  // Escape closes the editor modal.
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !$("editor-modal").hidden) closeEditorModal();
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s") {
      if (!$("editor-modal").hidden) {
        event.preventDefault();
        saveEditor();
      } else if (state.page === "config") {
        event.preventDefault();
        saveConfigEditor();
      }
    }
  });
}

async function boot() {
  bindEvents();
  $("config-gutter").textContent = "1";
  refreshConfigHighlight();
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
