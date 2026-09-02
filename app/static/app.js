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
  rootItems: [],
  currentItems: [],
  currentFolder: { fid: "0", name: "分享根目录", parent: null },
  folderCache: new Map(),
  folderParents: new Map(),
  folderMeta: new Map(),
  selected: new Map(),
  sortKey: "name",
  sortDirection: "asc",
  activeView: "files",
  nickname: "夸克用户",
  loginPoll: null,
  jobsTimer: null,
  history: [],
  historyTimer: null,
  historySaving: false,
  activePlayback: null,
  playbackHintShown: false,
  toastTimer: null,
};

const shareUrlDefault = "https://pan.quark.cn/s/fc249fb537cf#/list/share";

const SORT_LABELS = { name: "名称", size: "大小", date: "修改时间", watched: "上一次观看时间" };
const SORT_DEFAULTS = { name: "asc", size: "desc", date: "desc", watched: "desc" };
const NAME_COLLATOR = new Intl.Collator("zh-CN", { numeric: true, sensitivity: "base" });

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

function iconFor(item) {
  if (item?.is_dir) return "›";
  return { video: "▶", audio: "♫", image: "▧", text: "≡", file: "·" }[fileKind(item)];
}

function sortItems(items) {
  return [...(items || [])].sort((left, right) => {
    if (Boolean(left.is_dir) !== Boolean(right.is_dir)) return left.is_dir ? -1 : 1;
    return String(left.name || "").localeCompare(String(right.name || ""), "zh-CN", { numeric: true, sensitivity: "base" });
  });
}

function sortVisibleItems(items) {
  const direction = state.sortDirection === "desc" ? -1 : 1;
  const key = state.sortKey;
  return [...(items || [])].sort((left, right) => {
    if (Boolean(left.is_dir) !== Boolean(right.is_dir)) return left.is_dir ? -1 : 1;
    if (key === "name") {
      return direction * NAME_COLLATOR.compare(String(left.name || ""), String(right.name || ""));
    }
    const delta = (Number(sortValue(left, key)) || 0) - (Number(sortValue(right, key)) || 0);
    return direction * delta || NAME_COLLATOR.compare(String(left.name || ""), String(right.name || ""));
  });
}

function sortValue(item, key) {
  if (key === "size") return Number(item?.size) || 0;
  if (key === "date") return Number(item?.updated_at) || 0;
  if (key === "watched") return watchedTimestamp(item);
  return 0;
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

function nicknameInitial(nickname) {
  return Array.from(String(nickname || "夸克用户").trim())[0] || "夸";
}

function closeAccountMenu() {
  const menu = $("accountMenu");
  const trigger = $("accountBtn");
  if (!menu || !trigger) return;
  menu.classList.add("hidden");
  trigger.setAttribute("aria-expanded", "false");
}

function setView(view = "files") {
  const views = { files: "filesView", history: "historyView", downloads: "downloadsView" };
  const nextView = views[view] ? view : "files";
  state.activeView = nextView;
  for (const [name, id] of Object.entries(views)) $(id)?.classList.toggle("hidden", name !== nextView);
  document.querySelectorAll(".account-menu-item[data-view]").forEach((item) => {
    const active = item.dataset.view === nextView;
    item.classList.toggle("active", active);
    if (active) item.setAttribute("aria-current", "page");
    else item.removeAttribute("aria-current");
  });
  if (nextView === "history") renderHistory();
  if (nextView === "downloads") renderJobs();
}

function setLoggedIn(loggedIn, nickname = "夸克用户") {
  state.loggedIn = loggedIn;
  state.nickname = loggedIn ? String(nickname || "夸克用户") : "夸克用户";
  const badge = $("sessionBadge");
  badge.className = `status-badge ${loggedIn ? "status-online" : "status-offline"}`;
  badge.innerHTML = `<span class="status-dot"></span>${loggedIn ? escapeHtml(state.nickname) : "未登录"}`;
  badge.classList.toggle("hidden", loggedIn);
  $("accountBtn").classList.toggle("hidden", !loggedIn);
  $("accountName").textContent = state.nickname;
  $("menuAccountName").textContent = state.nickname;
  $("accountAvatar").textContent = nicknameInitial(state.nickname);
  $("menuAvatar").textContent = nicknameInitial(state.nickname);
  $("loginPanel").classList.toggle("hidden", loggedIn);
  $("workspace").classList.toggle("hidden", !loggedIn);
  if (loggedIn) {
    if (!tauriDocument && !state.playbackHintShown) {
      state.playbackHintShown = true;
      toast("网页模式仅支持浏览与下载，播放请使用 Quark Flow 桌面应用");
    }
    setView(state.activeView);
  }
  if (!loggedIn) {
    closeAccountMenu();
    setView("files");
    if (state.jobsTimer) {
      clearInterval(state.jobsTimer);
      state.jobsTimer = null;
    }
  }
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

$("accountBtn").addEventListener("click", (event) => {
  event.stopPropagation();
  const menu = $("accountMenu");
  const isOpen = !menu.classList.contains("hidden");
  if (isOpen) closeAccountMenu();
  else {
    menu.classList.remove("hidden");
    $("accountBtn").setAttribute("aria-expanded", "true");
  }
});

document.querySelectorAll(".account-menu-item[data-view]").forEach((item) => {
  item.addEventListener("click", () => {
    setView(item.dataset.view);
    closeAccountMenu();
  });
});

document.addEventListener("click", (event) => {
  if (!event.target.closest(".top-actions")) closeAccountMenu();
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") closeAccountMenu();
});

$("logoutBtn").addEventListener("click", async () => {
  try {
    await api("/api/logout", { method: "POST", body: "{}" });
    stopPlaybackTracking();
    state.folderCache.clear();
    state.selected.clear();
    setLoggedIn(false);
    toast("已退出登录");
  } catch (error) {
    toast(`退出失败：${error.message}`, "error");
  }
});

$("clearHistoryBtn").addEventListener("click", clearHistory);
$("backToFilesFromHistory").addEventListener("click", () => setView("files"));
$("backToFilesFromDownloads").addEventListener("click", () => setView("files"));
$("refreshJobsBtn").addEventListener("click", () => renderJobs());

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
  renderFileList();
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

function renderFileList() {
  const list = $("fileList");
  list.innerHTML = "";
  $("currentFolderName").textContent = state.currentFolder.name;
  $("currentType").textContent = state.currentFolder.fid === "0" ? "SHARE" : "FOLDER";
  const visible = filteredItems();
  $("filesHint").classList.toggle("hidden", visible.length > 0);
  for (const item of visible) {
    const row = document.createElement("div");
    row.className = `file-row ${item.is_dir ? "is-folder" : ""} ${state.selected.has(item.fid) ? "selected" : ""}`;
    row.tabIndex = 0;
    const lastWatched = lastWatchedLabel(item);
    const openAction = item.is_dir ? "打开目录" : tauriDocument ? "交给 mpv 播放" : "需桌面应用播放";
    row.setAttribute("aria-label", `${openAction}：${item.name}，上一次观看时间：${lastWatched}`);
    const check = item.is_dir ? "" : `<input class="file-check" type="checkbox" ${state.selected.has(item.fid) ? "checked" : ""} aria-label="选择 ${escapeHtml(item.name)}">`;
    const encodedName = escapeHtml(item.name);
    const watchedTitle = lastWatched === "-" ? "尚未观看" : lastWatched;
    row.innerHTML = `<div class="file-name-cell file-field" title="${encodedName}"><span class="row-check">${check}</span><span class="file-icon kind-${fileKind(item)}">${iconFor(item)}</span><span class="file-name" title="${encodedName}" data-tooltip="${encodedName}">${encodedName}</span></div><span class="file-size file-field" title="${item.is_dir ? "目录" : fmtSize(item.size)}">${item.is_dir ? "目录" : fmtSize(item.size)}</span><span class="file-date file-field" title="${fmtDate(item.updated_at)}">${fmtDate(item.updated_at)}</span><span class="file-last-watched file-field" title="${watchedTitle}">${lastWatched}</span>`;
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

function updateSortControls() {
  const ascending = state.sortDirection === "asc";
  document.querySelectorAll(".file-list-head .head-sort").forEach((button) => {
    const key = button.dataset.sortKey;
    const label = SORT_LABELS[key] || key;
    const active = key === state.sortKey;
    button.classList.toggle("active", active);
    button.querySelector(".head-arrow").textContent = active ? (ascending ? "↑" : "↓") : "";
    const direction = ascending ? "升序" : "降序";
    const nextDirection = ascending ? "降序" : "升序";
    button.setAttribute("aria-label", active ? `按${label}${direction}排列，点击切换为${nextDirection}` : `按${label}排序`);
    button.title = active ? `按${label}${direction}排列` : `按${label}排序`;
  });
}

function updateSelection() {
  const count = state.selected.size;
  $("selCount").textContent = `${count} 项已选`;
  $("downloadBtn").disabled = count === 0;
}

function fmtDuration(value) {
  const seconds = Math.max(0, Math.round(Number(value) || 0));
  if (!seconds) return "—";
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const remainder = seconds % 60;
  if (hours) return `${hours}:${String(minutes).padStart(2, "0")}:${String(remainder).padStart(2, "0")}`;
  return `${minutes}:${String(remainder).padStart(2, "0")}`;
}

function fmtHistoryTime(value) {
  const numeric = Number(value || 0);
  if (!numeric) return "最近";
  const timestamp = numeric > 100000000000 ? numeric : numeric * 1000;
  const elapsed = Math.max(0, Date.now() - timestamp);
  if (elapsed < 60000) return "刚刚";
  if (elapsed < 3600000) return `${Math.floor(elapsed / 60000)} 分钟前`;
  if (elapsed < 86400000) return `${Math.floor(elapsed / 3600000)} 小时前`;
  return fmtDate(numeric);
}

function historyEntryFor(item) {
  if (!item?.fid) return null;
  const shareId = String(state.pwdId || "");
  return state.history.find((candidate) => String(candidate?.fid || "") === String(item.fid) && String(candidate?.pwd_id || "") === shareId) || null;
}

function watchedTimestamp(item) {
  return Number(historyEntryFor(item)?.updated_at) || 0;
}

function lastWatchedLabel(item) {
  const entry = historyEntryFor(item);
  return entry && Number(entry.updated_at) > 0 ? fmtHistoryTime(entry.updated_at) : "-";
}

function currentFolderPath() {
  const path = [];
  let cursor = state.currentFolder;
  const seen = new Set();
  while (cursor && cursor.fid !== "0" && !seen.has(cursor.fid)) {
    path.unshift({ fid: cursor.fid, name: cursor.name });
    seen.add(cursor.fid);
    const parentFid = cursor.parent ?? state.folderParents.get(cursor.fid);
    const parent = parentFid ? state.folderMeta.get(parentFid) : null;
    cursor = parentFid && parent ? parent : null;
  }
  return path;
}

function historyKey(entry) {
  return `${entry?.pwd_id || ""}:${entry?.fid || ""}`;
}

function historyPercent(entry) {
  const duration = Math.max(0, Number(entry?.duration) || 0);
  const position = Math.max(0, Number(entry?.position) || 0);
  return duration ? Math.min(100, position / duration * 100) : 0;
}

function historyProgressLabel(entry) {
  const duration = Math.max(0, Number(entry?.duration) || 0);
  const position = Math.max(0, Number(entry?.position) || 0);
  if (!duration) return "尚未读取时长";
  if (historyPercent(entry) >= 99.5) return `已看完 · ${fmtDuration(duration)}`;
  return `${fmtDuration(position)} / ${fmtDuration(duration)}`;
}

function renderHistory() {
  const box = $("historyBox");
  if (!box) return;
  const entries = Array.isArray(state.history) ? state.history : [];
  $("historySummary").textContent = entries.length ? `${entries.length} 条记录` : "暂无记录";
  $("clearHistoryBtn").disabled = entries.length === 0;
  box.innerHTML = "";
  if (!entries.length) {
    box.innerHTML = '<div class="history-empty">打开媒体文件后，观看进度会显示在这里</div>';
    return;
  }
  for (const entry of entries) {
    const item = document.createElement("article");
    const kind = ["video", "audio", "image"].includes(entry.kind) ? entry.kind : fileKind(entry);
    const percent = historyPercent(entry);
    const title = escapeHtml(entry.name || entry.fid);
    const shareLabel = entry.pwd_id ? `分享 ${escapeHtml(String(entry.pwd_id).slice(0, 12))}` : "当前分享";
    item.className = "history-item";
    item.tabIndex = 0;
    item.innerHTML = `<div class="history-item-top"><span class="history-item-icon kind-${kind}">${iconFor({ name: entry.name })}</span><span class="history-item-name" title="${title}">${title}</span><span class="history-item-actions"><button class="history-action" type="button" title="继续播放" aria-label="继续播放 ${title}">▶</button><button class="history-remove" type="button" title="移除记录" aria-label="移除 ${title}">×</button></span></div><div class="history-item-meta"><span>${shareLabel}</span><span>${fmtHistoryTime(entry.updated_at)}</span></div><div class="history-progress-wrap"><div class="history-progress" role="progressbar" aria-label="${title} 的观看进度" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${percent.toFixed(1)}"><i style="width:${percent}%"></i></div><span class="history-progress-label">${historyProgressLabel(entry)}</span></div>`;
    item.addEventListener("click", (event) => {
      if (event.target.closest("button")) return;
      resumeHistory(entry);
    });
    item.addEventListener("keydown", (event) => {
      if (event.target.closest("button") || (event.key !== "Enter" && event.key !== " ")) return;
      event.preventDefault();
      resumeHistory(entry);
    });
    item.querySelector(".history-action")?.addEventListener("click", () => resumeHistory(entry));
    item.querySelector(".history-remove")?.addEventListener("click", () => removeHistory(entry));
    box.appendChild(item);
  }
}

async function refreshHistory() {
  try {
    const data = await api("/api/history");
    state.history = Array.isArray(data) ? data : [];
    renderHistory();
    if (state.currentItems.length) renderFileList();
  } catch {
    // History is local metadata; an unavailable endpoint should not hide the file manager.
  }
}

function historyPayload(item, position, duration) {
  return {
    fid: String(item.fid),
    name: String(item.name || item.fid),
    size: Math.max(0, Number(item.size) || 0),
    kind: fileKind(item),
    pwd_id: state.pwdId,
    folder_path: currentFolderPath(),
    position: Math.max(0, Number(position) || 0),
    duration: Math.max(0, Number(duration) || 0),
  };
}

async function saveHistoryEntry(item, position, duration, quiet = true) {
  if (!state.pwdId || !item?.fid) return null;
  try {
    const saved = await api("/api/history", {
      method: "POST",
      body: JSON.stringify(historyPayload(item, position, duration)),
    });
    state.history = [saved, ...state.history.filter((entry) => historyKey(entry) !== historyKey(saved))];
    renderHistory();
    if (state.currentItems.length) renderFileList();
    return saved;
  } catch (error) {
    if (!quiet) toast(`观看历史保存失败：${error.message}`, "error");
    return null;
  }
}

async function persistActivePlayback(force = false) {
  const active = state.activePlayback;
  if (!active || state.historySaving) return;
  const now = Date.now();
  if (!force && now - active.lastSavedAt < 1400) return;
  state.historySaving = true;
  try {
    const saved = await saveHistoryEntry(active.item, active.lastPosition, active.lastDuration);
    if (saved && state.activePlayback === active) active.lastSavedAt = now;
  } finally {
    state.historySaving = false;
  }
}

function stopPlaybackTracking() {
  clearInterval(state.historyTimer);
  state.historyTimer = null;
  state.activePlayback = null;
}

function startPlaybackTracking() {
  clearInterval(state.historyTimer);
  state.historyTimer = null;
  const poll = async () => {
    const active = state.activePlayback;
    if (!active || active.polling || typeof tauriInvoke !== "function") return;
    active.polling = true;
    try {
      const progress = await tauriInvoke("mpv_progress");
      if (!progress || progress.fid !== active.item.fid) {
        active.missingPolls += 1;
        if (active.missingPolls >= 8) {
          await persistActivePlayback(true);
          stopPlaybackTracking();
        }
        return;
      }
      active.missingPolls = 0;
      active.lastPosition = Math.max(0, Number(progress.position) || 0);
      active.lastDuration = Math.max(active.lastDuration, Number(progress.duration) || 0);
      if (active.lastDuration) active.lastPosition = Math.min(active.lastPosition, active.lastDuration);
      await persistActivePlayback();
    } catch {
      active.missingPolls += 1;
    } finally {
      active.polling = false;
    }
  };
  poll();
  state.historyTimer = setInterval(poll, 2000);
}

async function resumeHistory(entry) {
  if (!state.pwdId || (entry.pwd_id && entry.pwd_id !== state.pwdId)) {
    if (entry.pwd_id) $("shareUrl").value = `https://pan.quark.cn/s/${encodeURIComponent(entry.pwd_id)}`;
    toast("请先打开这条记录对应的分享链接");
    return;
  }
  setView("files");
  try {
    await loadFolder("0", state.rootName || "分享根目录", null);
    let parent = "0";
    for (const folder of entry.folder_path || []) {
      await loadFolder(folder.fid, folder.name, parent);
      parent = folder.fid;
    }
    const item = state.currentItems.find((candidate) => candidate.fid === entry.fid);
    if (!item) throw new Error("当前分享中找不到该文件");
    openItem(item, { resumePosition: entry.position, duration: entry.duration });
  } catch (error) {
    toast(`恢复观看记录失败：${error.message}`, "error");
  }
}

async function removeHistory(entry) {
  try {
    const query = entry.pwd_id ? `?pwd_id=${encodeURIComponent(entry.pwd_id)}` : "";
    await api(`/api/history/${encodeURIComponent(entry.fid)}${query}`, { method: "DELETE" });
    state.history = state.history.filter((candidate) => historyKey(candidate) !== historyKey(entry));
    renderHistory();
    if (state.currentItems.length) renderFileList();
  } catch (error) {
    toast(`移除观看记录失败：${error.message}`, "error");
  }
}

async function clearHistory() {
  if (!state.history.length || !window.confirm("清空全部观看历史？")) return;
  try {
    await api("/api/history", { method: "DELETE" });
    state.history = [];
    renderHistory();
    if (state.currentItems.length) renderFileList();
  } catch (error) {
    toast(`清空观看历史失败：${error.message}`, "error");
  }
}

function openItem(item, options = {}) {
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
  stopPlaybackTracking();
  const resumePosition = Math.max(0, Number(options.resumePosition) || 0);
  const duration = Math.max(0, Number(options.duration) || 0);
  tauriInvoke("mpv_play", {
    request: {
      fid: item.fid,
      subtitle_fids: fileKind(item) === "video" ? subtitleFidsFor(item) : [],
      title: item.name,
      start_seconds: resumePosition || null,
    },
  }).then(async () => {
    state.activePlayback = {
      item,
      lastPosition: resumePosition,
      lastDuration: duration,
      lastSavedAt: 0,
      missingPolls: 0,
      polling: false,
    };
    await persistActivePlayback(true);
    startPlaybackTracking();
    toast(resumePosition ? "已从上次位置继续播放" : "已交给 mpv 播放", "success");
  }).catch((error) => toast(`mpv 启动失败：${error}`, "error"));
}

$("fileSearch").addEventListener("input", () => renderFileList());
document.querySelectorAll(".file-list-head .head-sort").forEach((button) => {
  button.addEventListener("click", () => {
    const key = button.dataset.sortKey;
    if (state.sortKey === key) {
      state.sortDirection = state.sortDirection === "asc" ? "desc" : "asc";
    } else {
      state.sortKey = key;
      state.sortDirection = SORT_DEFAULTS[key] || "asc";
    }
    updateSortControls();
    renderFileList();
  });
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
    stopPlaybackTracking();
    state.pwdId = data.pwd_id;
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
    renderHistory();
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
    let data = await api("/api/download/start", { method: "POST", body: JSON.stringify({ files }) });
    if (data.cleanup_required) {
      const candidates = (data.deletions || []).map((item) => `${item.name}（${fmtSize(item.size)}）`);
      const listed = candidates.slice(0, 8).join("、");
      const more = candidates.length > 8 ? ` 等 ${candidates.length} 项` : "";
      const message = `网盘剩余空间 ${fmtSize(data.free)}，本次下载需要 ${fmtSize(data.required)}。将删除 ${listed}${more}以腾出空间，是否继续？`;
      if (!window.confirm(message)) {
        toast("已取消下载，未删除任何文件");
        return;
      }
      data = await api("/api/download/start", { method: "POST", body: JSON.stringify({ files, allow_cleanup: true }) });
    }
    const cleaned = Array.isArray(data.cleaned) ? data.cleaned.length : 0;
    toast(cleaned ? `已清理 ${cleaned} 项并开始下载` : `已加入 ${files.length} 个下载任务`, "success");
    setView("downloads");
  } catch (error) {
    toast(`下载任务创建失败：${error.message}`, "error");
  }
});

function downloadStatusLabel(status) {
  return { running: "下载中", finished: "已完成", cancelled: "已取消", error: "失败" }[status] || "等待中";
}

function downloadPercent(job) {
  const total = Math.max(0, Number(job?.total) || 0);
  const done = Math.max(0, Number(job?.done) || 0);
  if (job?.status === "finished") return 100;
  return total ? Math.min(100, done / total * 100) : 0;
}

function fileDownloadStatusLabel(status) {
  return { downloading: "下载中", done: "完成", error: "失败" }[status] || "等待中";
}

function fileDownloadPercent(file) {
  if (file?.status === "done") return 100;
  const total = Math.max(0, Number(file?.size) || 0);
  const downloaded = Math.max(0, Number(file?.downloaded) || 0);
  return total ? Math.min(100, downloaded / total * 100) : 0;
}

async function cancelDownload(jobId) {
  try {
    await api("/api/downloads/cancel", { method: "POST", body: JSON.stringify({ job_id: jobId }) });
    toast("已请求取消下载");
    await renderJobs();
  } catch (error) {
    toast(`取消下载失败：${error.message}`, "error");
  }
}

async function renderJobs() {
  const box = $("jobsBox");
  if (!box) return;
  try {
    const data = await api("/api/downloads");
    const jobs = (Array.isArray(data) ? data : []).sort((left, right) => String(right.started_at || "").localeCompare(String(left.started_at || "")));
    box.innerHTML = "";
    if (!jobs.length) {
      box.innerHTML = '<div class="empty-state compact-empty"><span class="empty-icon">⇩</span><p>选择文件后可下载到本机</p></div>';
      $("jobSummary").textContent = "暂无任务";
      if (state.jobsTimer) { clearInterval(state.jobsTimer); state.jobsTimer = null; }
      return;
    }
    const running = jobs.filter((job) => job.status === "running").length;
    $("jobSummary").textContent = running ? `${running} 个任务进行中` : `${jobs.length} 个任务`;
    for (const job of jobs) {
      const pct = downloadPercent(job);
      const files = Array.isArray(job.files) ? job.files : [];
      const fileMarkup = files.slice(0, 12).map((file) => {
        const filePct = fileDownloadPercent(file);
        const error = file.error ? `<span class="download-file-error" title="${escapeHtml(file.error)}">${escapeHtml(file.error)}</span>` : "";
        return `<div class="download-file-row"><span class="download-file-status status-${escapeHtml(file.status || "pending")}">${fileDownloadStatusLabel(file.status)}</span><span class="download-file-name" title="${escapeHtml(file.name || file.fid)}">${escapeHtml(file.name || file.fid)}</span><span class="download-file-size">${fmtSize(file.downloaded)} / ${fmtSize(file.size)}</span><span class="download-file-bar"><i style="width:${filePct}%"></i></span>${error}</div>`;
      }).join("");
      const cancel = job.status === "running" ? `<button class="download-cancel small-icon-button" type="button" title="取消任务" aria-label="取消任务 ${escapeHtml(job.id)}">×</button>` : "";
      const current = job.current_name ? `<div class="download-current">当前文件：<strong title="${escapeHtml(job.current_name)}">${escapeHtml(job.current_name)}</strong><span>${fmtSize(job.current_downloaded)} / ${fmtSize(job.current_total)}</span></div>` : "";
      const remainder = files.length > 12 ? `<div class="download-file-more">还有 ${files.length - 12} 个文件</div>` : "";
      const item = document.createElement("article");
      item.className = `download-job status-${escapeHtml(job.status || "pending")}`;
      item.innerHTML = `<div class="download-job-heading"><div><span class="download-job-id">#${escapeHtml(job.id)}</span><span class="download-job-status">${downloadStatusLabel(job.status)}</span></div>${cancel}</div><div class="download-job-meta"><span title="${escapeHtml(job.save_dir || "")}">${escapeHtml(job.save_dir || "本机下载目录")}</span><span>${files.length} 个文件</span></div><div class="download-job-progress-row"><div class="download-job-bar" role="progressbar" aria-label="任务 ${escapeHtml(job.id)} 的下载进度" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${pct.toFixed(1)}"><i style="width:${pct}%"></i></div><strong>${pct.toFixed(0)}%</strong><span>${fmtSize(job.done)} / ${fmtSize(job.total)}</span></div>${current}<div class="download-file-list">${fileMarkup}</div>${remainder}`;
      item.querySelector(".download-cancel")?.addEventListener("click", () => cancelDownload(job.id));
      box.appendChild(item);
    }
    if (running && !state.jobsTimer) state.jobsTimer = setInterval(renderJobs, 1200);
    if (!running && state.jobsTimer) { clearInterval(state.jobsTimer); state.jobsTimer = null; }
  } catch {
    // Login state is rendered separately.
  }
}

function applyTheme(theme) {
  const nextTheme = theme === "dark" ? "dark" : "light";
  document.documentElement.dataset.theme = nextTheme;
  localStorage.setItem("quark-flow-theme", nextTheme);
  const value = $("themeMenuValue");
  const button = $("themeMenuBtn");
  if (value) value.textContent = nextTheme === "dark" ? "深色" : "浅色";
  if (button) button.setAttribute("aria-label", `切换到${nextTheme === "dark" ? "浅色" : "深色"}主题`);
}

async function initializeRuntime() {
  if (!tauriDocument) return true;
  if (typeof tauriInvoke === "function") {
    try {
      apiBase = (await tauriInvoke("backend_url_command")) || localBackendUrl;
    } catch (error) {
      apiBase = "";
      toast(`Rust 服务启动失败：${error?.toString?.() || "请稍候重试"}`, "error");
      return false;
    }
  }
  const ready = await waitForBackend();
  if (!ready) toast("桌面 Rust 服务启动失败，请稍候重试", "error");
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
      const base = apiBase || localBackendUrl;
      const response = await fetch(`${base}/`, { cache: "no-store" });
      if (response.ok) {
        if (!tauriDocument) return true;
        const runtime = await fetch(`${base}/api/runtime`, { cache: "no-store" });
        const payload = await runtime.json().catch(() => ({}));
        if (runtime.ok && payload.backend === "rust") return true;
      }
    } catch {
      // The Rust shell may still be starting its local HTTP service.
    }
    await new Promise((resolve) => setTimeout(resolve, 120));
  }
  return false;
}

$("themeMenuBtn").addEventListener("click", () => applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark"));

$("shareUrl").value = shareUrlDefault;
updateSortControls();
applyTheme(localStorage.getItem("quark-flow-theme") || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"));
ensureRuntime().then((ready) => {
  if (ready) refreshAccount().then(() => { if (state.loggedIn) { renderJobs(); refreshHistory(); } });
});
