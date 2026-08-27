"use strict";

const $ = (id) => document.getElementById(id);
const tauriInvoke = window.__TAURI__?.core?.invoke;
const localBackendUrl = "http://127.0.0.1:8321";
const tauriDocument = Boolean(window.__TAURI__) || window.location.protocol === "tauri:" || window.location.hostname === "tauri.localhost";
let apiBase = tauriDocument ? localBackendUrl : "";
let runtimePromise = null;
let runtimeReady = !tauriDocument;
const state = {
  loggedIn: false,
  pwdId: "",
  stoken: "",
  rootItems: [],
  currentItems: [],
  currentFolder: { fid: "0", name: "分享根目录", parent: null },
  folderCache: new Map(),
  folderParents: new Map(),
  folderMeta: new Map(),
  selected: new Map(),
  sortNameDirection: "asc",
  loginPoll: null,
  jobsTimer: null,
  toastTimer: null,
};

const shareUrlDefault = "https://pan.quark.cn/s/fc249fb537cf#/list/share";

function fmtSize(value) {
  let n = Number(value || 0);
  if (!n) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i += 1; }
  return `${n.toFixed(n >= 100 || i === 0 ? 0 : 1)} ${units[i]}`;
}

function fmtDate(value) {
  if (!value) return "—";
  const numeric = Number(value);
  const date = new Date(numeric > 100000000000 ? numeric : numeric * 1000);
  return Number.isNaN(date.getTime()) ? "—" : date.toLocaleDateString("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" });
}

function fileKind(item) {
  const name = String(item?.name || "").toLowerCase();
  if (/\.(mkv|mp4|webm|mov|avi|m4v|ts)$/.test(name)) return "video";
  if (/\.(mp3|flac|m4a|wav|ogg)$/.test(name)) return "audio";
  if (/\.(jpg|jpeg|png|webp|gif|avif)$/.test(name)) return "image";
  if (/\.(ass|ssa|srt|vtt|txt|md)$/.test(name)) return "text";
  return "file";
}

function iconFor(item, open = false) {
  if (item?.is_dir) return open ? "⌄" : "›";
  return { video: "▶", audio: "♫", image: "▧", text: "≡", file: "·" }[fileKind(item)];
}

function sortItems(items) {
  return [...(items || [])].sort((left, right) => {
    if (Boolean(left.is_dir) !== Boolean(right.is_dir)) return left.is_dir ? -1 : 1;
    return String(left.name || "").localeCompare(String(right.name || ""), "zh-CN", { numeric: true, sensitivity: "base" });
  });
}

function sortVisibleItems(items) {
  const direction = state.sortNameDirection === "desc" ? -1 : 1;
  return [...(items || [])].sort((left, right) => {
    if (Boolean(left.is_dir) !== Boolean(right.is_dir)) return left.is_dir ? -1 : 1;
    return direction * String(left.name || "").localeCompare(String(right.name || ""), "zh-CN", { numeric: true, sensitivity: "base" });
  });
}

function escapeHtml(value) {
  return String(value ?? "").replace(/[&<>"']/g, (char) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[char]));
}

async function api(path, options = {}) {
  if (tauriDocument && !/^https?:\/\//i.test(path)) {
    const ready = await ensureRuntime();
    if (!ready) throw new Error("桌面服务尚未就绪，请稍候重试");
  }
  const url = /^https?:\/\//i.test(path) ? path : `${apiBase}${path}`;
  const response = await fetch(url, { headers: { "Content-Type": "application/json", ...(options.headers || {}) }, ...options });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) {
    const error = new Error(data.detail || `HTTP ${response.status}`);
    error.status = response.status;
    error.authRequired = response.headers.get("X-Quark-Auth-Required") === "1";
    throw error;
  }
  return data;
}

function toast(message, tone = "normal") {
  const box = $("toast");
  box.textContent = message;
  box.dataset.tone = tone;
  box.classList.add("visible");
  clearTimeout(state.toastTimer);
  state.toastTimer = setTimeout(() => box.classList.remove("visible"), 3600);
}

function setLoggedIn(loggedIn, nickname = "夸克用户") {
  state.loggedIn = loggedIn;
  const badge = $("sessionBadge");
  badge.className = `status-badge ${loggedIn ? "status-online" : "status-offline"}`;
  badge.innerHTML = `<span class="status-dot"></span>${loggedIn ? escapeHtml(nickname) : "未登录"}`;
  $("logoutBtn").classList.toggle("hidden", !loggedIn);
  $("loginPanel").classList.toggle("hidden", loggedIn);
  $("workspace").classList.toggle("hidden", !loggedIn);
}

async function refreshAccount() {
  try {
    const data = await api("/api/account");
    const member = data.data || {};
    setLoggedIn(true, member.nickname || member.mobilekps?.slice(0, 8) || "夸克用户");
    return true;
  } catch {
    setLoggedIn(false);
    return false;
  }
}

function closeQr() {
  clearInterval(state.loginPoll);
  state.loginPoll = null;
  $("qrBox").classList.add("hidden");
  $("loginBtn").disabled = false;
}

$("loginBtn").addEventListener("click", async () => {
  $("loginBtn").disabled = true;
  try {
    const data = await api("/api/login/start");
    $("qrImg").src = data.qr_image;
    $("qrStatus").textContent = "请用夸克 App 扫码";
    $("qrBox").classList.remove("hidden");
    state.loginPoll = setInterval(async () => {
      try {
        const result = await api(`/api/login/status?qr_token=${encodeURIComponent(data.qr_token)}&request_id=${encodeURIComponent(data.request_id)}`);
        if (result.status === "ok") {
          closeQr();
          await refreshAccount();
          toast("登录成功，分享链接可以交给 mpv 播放了", "success");
        } else if (result.status === "failed") {
          $("qrStatus").textContent = "二维码已失效，请重新获取";
          clearInterval(state.loginPoll);
          state.loginPoll = null;
          $("loginBtn").disabled = false;
        }
      } catch {
        $("qrStatus").textContent = "正在等待夸克响应…";
      }
    }, 2000);
  } catch (error) {
    $("loginBtn").disabled = false;
    toast(`二维码获取失败：${error.message}`, "error");
  }
});

$("qrCloseBtn").addEventListener("click", closeQr);
$("qrBox").addEventListener("click", (event) => { if (event.target === $("qrBox")) closeQr(); });

$("logoutBtn").addEventListener("click", async () => {
  try {
    await api("/api/logout", { method: "POST", body: "{}" });
    state.folderCache.clear();
    state.selected.clear();
    setLoggedIn(false);
    toast("已退出登录");
  } catch (error) {
    toast(`退出失败：${error.message}`, "error");
  }
});

function rememberItems(items, parent) {
  const list = sortItems(items);
  state.folderCache.set(parent, list);
  for (const item of list) {
    if (item.is_dir) state.folderParents.set(item.fid, parent);
  }
}

async function loadFolder(fid, name, parent = null, options = {}) {
  const cached = state.folderCache.get(fid);
  let items = cached;
  if (!cached || options.refresh) {
    const data = await api(`/api/share/files?pdir_fid=${encodeURIComponent(fid)}`);
    items = data.items || [];
    rememberItems(items, fid);
  }
  state.currentItems = items;
  state.currentFolder = { fid, name, parent: parent ?? state.folderParents.get(fid) ?? null };
  state.folderMeta.set(fid, state.currentFolder);
  renderFileList(items);
  renderBreadcrumb();
}

function renderBreadcrumb() {
  const nav = $("breadcrumb");
  nav.innerHTML = "";
  const chain = [];
  let cursor = state.currentFolder;
  const seen = new Set();
  while (cursor && !seen.has(cursor.fid)) {
    chain.unshift(cursor);
    seen.add(cursor.fid);
    const parentFid = cursor.parent;
    if (parentFid == null) break;
    const parentItem = state.folderMeta.get(parentFid) || (parentFid === "0" ? { fid: "0", name: state.rootName || "分享根目录", parent: null } : null);
    cursor = parentItem ? { fid: parentItem.fid, name: parentItem.name, parent: parentItem.parent ?? state.folderParents.get(parentItem.fid) ?? null } : null;
  }
  chain.forEach((item, index) => {
    if (index) {
      const slash = document.createElement("span");
      slash.textContent = "/";
      nav.appendChild(slash);
    }
    const link = document.createElement("button");
    link.type = "button";
    link.textContent = item.name;
    link.className = index === chain.length - 1 ? "current" : "";
    link.addEventListener("click", () => loadFolder(item.fid, item.name, item.parent));
    nav.appendChild(link);
  });
}

function filteredItems() {
  const needle = $("fileSearch").value.trim().toLowerCase();
  const visible = needle ? state.currentItems.filter((item) => item.name.toLowerCase().includes(needle)) : state.currentItems;
  return sortVisibleItems(visible);
}

function isSubtitle(item) {
  const extension = String(item?.name || "").split(".").pop()?.toLowerCase();
  return !item?.is_dir && ["ass", "ssa", "srt", "vtt"].includes(extension);
}

function subtitleFidsFor(item) {
  const name = String(item?.name || "");
  const stem = name.replace(/\.[^.]+$/, "").toLowerCase();
  if (!stem) return [];
  return state.currentItems
    .filter((candidate) => {
      if (!isSubtitle(candidate)) return false;
      const subtitleStem = String(candidate.name || "").replace(/\.[^.]+$/, "").toLowerCase();
      return subtitleStem === stem || subtitleStem.startsWith(`${stem}.`) || stem.startsWith(`${subtitleStem}.`);
    })
    .map((candidate) => candidate.fid);
}

function renderFileList(items = state.currentItems) {
  const list = $("fileList");
  list.innerHTML = "";
  $("currentFolderName").textContent = state.currentFolder.name;
  $("currentType").textContent = state.currentFolder.fid === "0" ? "SHARE" : "FOLDER";
  const visible = sortVisibleItems(items).filter((item) => !$("fileSearch").value.trim() || item.name.toLowerCase().includes($("fileSearch").value.trim().toLowerCase()));
  $("filesHint").classList.toggle("hidden", visible.length > 0);
  for (const item of visible) {
    const row = document.createElement("div");
    row.className = `file-row ${item.is_dir ? "is-folder" : ""} ${state.selected.has(item.fid) ? "selected" : ""}`;
    row.tabIndex = 0;
    row.setAttribute("aria-label", `${item.is_dir ? "打开目录" : "交给 mpv 播放"}：${item.name}`);
    const check = item.is_dir ? "" : `<input class="file-check" type="checkbox" ${state.selected.has(item.fid) ? "checked" : ""} aria-label="选择 ${escapeHtml(item.name)}">`;
    const encodedName = escapeHtml(item.name);
    row.innerHTML = `<div class="file-name-cell file-field" title="${encodedName}"><span class="row-check">${check}</span><span class="file-icon kind-${fileKind(item)}">${iconFor(item)}</span><span class="file-name" title="${encodedName}" data-tooltip="${encodedName}">${encodedName}</span></div><span class="file-size file-field" title="${item.is_dir ? "目录" : fmtSize(item.size)}">${item.is_dir ? "目录" : fmtSize(item.size)}</span><span class="file-date file-field" title="${fmtDate(item.updated_at)}">${fmtDate(item.updated_at)}</span>`;
    row.addEventListener("click", (event) => {
      if (event.target.closest("input")) return;
      openItem(item);
    });
    row.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      if (event.target.closest("input")) return;
      event.preventDefault();
      openItem(item);
    });
    const checkbox = row.querySelector(".file-check");
    checkbox?.addEventListener("change", () => {
      if (checkbox.checked) state.selected.set(item.fid, item);
      else state.selected.delete(item.fid);
      updateSelection();
      row.classList.toggle("selected", checkbox.checked);
    });
    list.appendChild(row);
  }
}

function updateSortControl() {
  const ascending = state.sortNameDirection === "asc";
  const direction = ascending ? "升序" : "降序";
  const nextDirection = ascending ? "降序" : "升序";
  $("sortNameBtn").dataset.sortDirection = state.sortNameDirection;
  $("sortNameBtn").setAttribute("aria-label", `按名称${direction}排列，点击切换为${nextDirection}`);
  $("sortNameIndicator").textContent = ascending ? "↑" : "↓";
  $("sortNameBtn").title = `按名称${direction}排列`;
}

function updateSelection() {
  const count = state.selected.size;
  $("selCount").textContent = `${count} 项已选`;
  $("downloadBtn").disabled = count === 0;
}

function openItem(item) {
  if (item.is_dir) {
    loadFolder(item.fid, item.name, state.currentFolder.fid).catch((error) => toast(`目录读取失败：${error.message}`, "error"));
    return;
  }
  if (typeof tauriInvoke !== "function") {
    toast("请从 Quark Flow 桌面应用打开媒体文件", "error");
    return;
  }
  if (!["video", "audio", "image"].includes(fileKind(item))) {
    toast("该文件不是可交给 mpv 播放的媒体文件");
    return;
  }
  tauriInvoke("mpv_play", {
    request: {
      fid: item.fid,
      subtitle_fids: fileKind(item) === "video" ? subtitleFidsFor(item) : [],
      title: item.name,
    },
  }).then(() => toast("已交给 mpv 播放", "success")).catch((error) => toast(`mpv 启动失败：${error}`, "error"));
}

$("fileSearch").addEventListener("input", () => renderFileList());
$("sortNameBtn").addEventListener("click", () => {
  state.sortNameDirection = state.sortNameDirection === "asc" ? "desc" : "asc";
  updateSortControl();
  renderFileList();
});
$("selectAllBtn").addEventListener("click", () => {
  for (const item of filteredItems()) if (!item.is_dir) state.selected.set(item.fid, item);
  renderFileList();
  updateSelection();
});
$("clearSelBtn").addEventListener("click", () => { state.selected.clear(); renderFileList(); updateSelection(); });
$("backBtn").addEventListener("click", () => {
  const parent = state.currentFolder.parent;
  if (parent == null) return;
  const parentItem = parent === "0" ? { fid: "0", name: state.rootName || "分享根目录" } : (state.folderCache.get(state.folderParents.get(parent) || "0") || []).find((item) => item.fid === parent);
  loadFolder(parent, parentItem?.name || "上级目录", state.folderParents.get(parent) ?? null).catch((error) => toast(`返回失败：${error.message}`, "error"));
});

$("openShareBtn").addEventListener("click", async () => {
  const url = $("shareUrl").value.trim();
  const passcode = $("sharePwd").value.trim();
  if (!url) { toast("先粘贴一个夸克分享链接", "error"); return; }
  $("openShareBtn").disabled = true;
  try {
    const data = await api("/api/share/open", { method: "POST", body: JSON.stringify({ url, passcode }) });
    state.pwdId = data.pwd_id;
    state.stoken = data.stoken;
    state.rootItems = sortItems(data.items || []);
    state.rootName = "分享根目录";
    state.folderCache.clear();
    state.folderParents.clear();
    state.folderMeta.clear();
    rememberItems(state.rootItems, "0");
    state.currentItems = state.rootItems;
    state.currentFolder = { fid: "0", name: state.rootName, parent: null };
    state.folderMeta.set("0", state.currentFolder);
    $("shareInfo").textContent = `${state.pwdId} · ${state.rootItems.length} 项 · 已启用同源流媒体代理`;
    renderFileList();
    renderBreadcrumb();
    updateSelection();
    toast("分享已打开");
  } catch (error) {
    if (error.status === 401 || error.authRequired) {
      setLoggedIn(false);
      toast("登录已过期，请重新扫码", "error");
    } else toast(`打开分享失败：${error.message}`, "error");
  } finally {
    $("openShareBtn").disabled = false;
  }
});

$("refreshFolderBtn").addEventListener("click", async () => {
  if (!state.rootItems.length) return;
  try {
    const current = state.currentFolder;
    await loadFolder(current.fid, current.name, current.parent, { refresh: true });
    if (current.fid === "0") state.rootItems = state.currentItems;
    toast("当前目录已刷新");
  } catch (error) {
    toast(`刷新失败：${error.message}`, "error");
  }
});

$("downloadBtn").addEventListener("click", async () => {
  const files = [...state.selected.values()].filter((item) => !item.is_dir);
  if (!files.length) return;
  try {
    await api("/api/download/start", { method: "POST", body: JSON.stringify({ files }) });
    toast(`已加入 ${files.length} 个下载任务`, "success");
    pollJobs();
  } catch (error) {
    toast(`下载任务创建失败：${error.message}`, "error");
  }
});

async function renderJobs() {
  try {
    const jobs = await api("/api/downloads");
    const box = $("jobsBox");
    box.innerHTML = "";
    if (!jobs.length) {
      box.innerHTML = '<span class="muted-label">选择文件后可下载到本机</span>';
      $("jobSummary").textContent = "暂无任务";
      return;
    }
    const running = jobs.filter((job) => job.status === "running").length;
    $("jobSummary").textContent = running ? `${running} 个任务进行中` : `${jobs.length} 个任务`;
    for (const job of jobs.slice(0, 3)) {
      const pct = job.total ? Math.min(100, job.done / job.total * 100) : 0;
      const item = document.createElement("div");
      item.className = "job-pill";
      item.innerHTML = `<span class="job-pill-dot ${job.status === "running" ? "running" : ""}"></span><span class="job-pill-name">#${escapeHtml(job.id)}</span><span class="job-pill-progress">${pct.toFixed(0)}% · ${escapeHtml(job.status)}</span><span class="job-pill-bar"><i style="width:${pct}%"></i></span>`;
      box.appendChild(item);
    }
    if (running && !state.jobsTimer) state.jobsTimer = setInterval(renderJobs, 1200);
    if (!running && state.jobsTimer) { clearInterval(state.jobsTimer); state.jobsTimer = null; }
  } catch { /* Login state is rendered separately. */ }
}

function applyTheme(theme) {
  document.documentElement.dataset.theme = theme;
  localStorage.setItem("quark-flow-theme", theme);
}

async function initializeRuntime() {
  if (!tauriDocument) return true;
  if (typeof tauriInvoke === "function") {
    try {
      apiBase = (await tauriInvoke("backend_url_command")) || localBackendUrl;
    } catch {
      apiBase = localBackendUrl;
    }
  }
  const ready = await waitForBackend();
  if (!ready) toast("桌面服务启动失败，请确认 Python 依赖后重试", "error");
  return ready;
}

function ensureRuntime() {
  if (!tauriDocument || runtimeReady) return Promise.resolve(true);
  if (!runtimePromise) {
    runtimePromise = initializeRuntime().then((ready) => {
      runtimeReady = ready;
      if (!ready) runtimePromise = null;
      return ready;
    });
  }
  return runtimePromise;
}

async function waitForBackend(timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${apiBase || localBackendUrl}/`, { cache: "no-store" });
      if (response.ok) return true;
    } catch {
      // The Rust shell may still be starting Python; retry until the deadline.
    }
    await new Promise((resolve) => setTimeout(resolve, 120));
  }
  return false;
}

$("themeBtn").addEventListener("click", () => applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark"));

$("shareUrl").value = shareUrlDefault;
updateSortControl();
applyTheme(localStorage.getItem("quark-flow-theme") || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"));
ensureRuntime().then((ready) => {
  if (ready) refreshAccount().then(() => { if (state.loggedIn) renderJobs(); });
});
