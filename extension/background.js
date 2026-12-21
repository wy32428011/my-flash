"use strict";

const ext =
  typeof globalThis.browser !== "undefined" && globalThis.browser.runtime
    ? globalThis.browser
    : globalThis.chrome;

const DEFAULT_PORT = 16800;
const MAX_RESOURCES_PER_TAB = 80;
const REQUEST_TIMEOUT_MS = 5000;
const PING_TIMEOUT_MS = 2500;
const INSPECT_TIMEOUT_MS = 15000;

const DEFAULT_EXTENSIONS = [
  "zip", "rar", "7z", "tar", "gz", "tgz", "xz", "bz2", "zst",
  "iso", "dmg", "exe", "msi", "apk", "deb", "rpm", "appimage",
  "mp4", "webm", "mkv", "mov", "flv", "avi", "wmv", "m4v",
  "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus",
  "pdf", "epub",
  "gguf", "safetensors", "onnx", "pt", "pth", "ckpt", "bin", "parquet",
  "torrent"
];

const DEFAULT_CONFIG = {
  port: DEFAULT_PORT,
  token: "",
  interceptEnabled: true,
  openDialog: true,
  minFileSizeMb: 1,
  showVideoButton: true,
  extensions: DEFAULT_EXTENSIONS,
  blacklist: []
};

const STREAM_EXTS = new Set(["m3u8", "mpd"]);
const VIDEO_EXTS = new Set(["mp4", "webm", "mkv", "mov", "flv", "m4v"]);
const AUDIO_EXTS = new Set(["mp3", "flac", "wav", "m4a", "aac"]);
const ARCHIVE_EXTS = new Set(["zip", "rar", "7z", "tar", "gz", "tgz", "xz"]);
const MODEL_EXTS = new Set(["gguf", "safetensors", "onnx", "pt", "pth", "ckpt", "bin"]);
const MODEL_HOST_HINTS = [
  "huggingface.co",
  "hf-mirror.com",
  "civitai.com",
  "modelscope.cn",
  "cdn-lfs",
  "ollama.com"
];

const STREAM_MIMES = [
  "application/vnd.apple.mpegurl",
  "application/x-mpegurl",
  "audio/mpegurl",
  "audio/x-mpegurl",
  "application/dash+xml"
];

const ARCHIVE_MIMES = [
  "application/zip",
  "application/x-zip-compressed",
  "application/x-rar-compressed",
  "application/vnd.rar",
  "application/x-7z-compressed",
  "application/x-tar",
  "application/gzip",
  "application/x-gzip",
  "application/x-xz"
];

const MIN_SIZE_BY_CATEGORY = {
  stream: 0,
  video: 512 * 1024,
  audio: 100 * 1024,
  archive: 64 * 1024,
  model: 1024 * 1024
};

const CATEGORY_ORDER = {
  stream: 0,
  model: 1,
  video: 2,
  audio: 3,
  archive: 4
};

const MENU_IDS = {
  DOWNLOAD_LINK: "my-flash-download-link",
  DOWNLOAD_MEDIA: "my-flash-download-media",
  INSPECT_PAGE: "my-flash-inspect-page"
};

let cachedConfig = null;
const tabResources = new Map();
const inFlightDownloads = new Set();

function normalizePort(value) {
  const num = Number.parseInt(String(value ?? DEFAULT_PORT), 10);
  if (!Number.isFinite(num) || num < 1024 || num > 65535) {
    return DEFAULT_PORT;
  }
  return num;
}

function normalizeExtensions(input) {
  const raw = Array.isArray(input)
    ? input
    : typeof input === "string"
      ? input.split(/[\s,;]+/)
      : DEFAULT_EXTENSIONS;
  const seen = new Set();
  for (const item of raw) {
    const cleaned = String(item || "")
      .trim()
      .toLowerCase()
      .replace(/^\.+/, "")
      .replace(/[^a-z0-9]/g, "");
    if (cleaned) seen.add(cleaned);
  }
  return Array.from(seen);
}

function normalizeBlacklist(input) {
  const raw = Array.isArray(input)
    ? input
    : typeof input === "string"
      ? input.split(/\r?\n/)
      : [];
  const seen = new Set();
  for (const item of raw) {
    let host = String(item || "").trim().toLowerCase();
    if (!host) continue;
    try {
      if (host.includes("://")) {
        host = new URL(host).hostname.toLowerCase();
      } else {
        host = host.split("/")[0].split(":")[0];
      }
    } catch {
      host = host.replace(/[^a-z0-9.-]/g, "");
    }
    host = host.replace(/^\.+|\.+$/g, "");
    if (host) seen.add(host);
  }
  return Array.from(seen);
}

function normalizeConfig(raw) {
  const minMb = Number(raw?.minFileSizeMb);
  return {
    port: normalizePort(raw?.port),
    token: typeof raw?.token === "string" ? raw.token.trim() : "",
    interceptEnabled:
      typeof raw?.interceptEnabled === "boolean"
        ? raw.interceptEnabled
        : DEFAULT_CONFIG.interceptEnabled,
    openDialog:
      typeof raw?.openDialog === "boolean"
        ? raw.openDialog
        : DEFAULT_CONFIG.openDialog,
    minFileSizeMb: Number.isFinite(minMb) && minMb >= 0 ? Math.min(minMb, 10240) : DEFAULT_CONFIG.minFileSizeMb,
    showVideoButton:
      typeof raw?.showVideoButton === "boolean"
        ? raw.showVideoButton
        : DEFAULT_CONFIG.showVideoButton,
    extensions:
      raw?.extensions !== undefined
        ? normalizeExtensions(raw.extensions)
        : DEFAULT_EXTENSIONS.slice(),
    blacklist:
      raw?.blacklist !== undefined
        ? normalizeBlacklist(raw.blacklist)
        : []
  };
}

async function getConfig() {
  if (cachedConfig) return cachedConfig;
  try {
    const data = await ext.storage.local.get("myFlashConfig");
    cachedConfig = normalizeConfig(data?.myFlashConfig || {});
  } catch {
    cachedConfig = normalizeConfig({});
  }
  return cachedConfig;
}

async function saveConfig(partial) {
  const current = await getConfig();
  const next = normalizeConfig({ ...current, ...partial });
  await ext.storage.local.set({ myFlashConfig: next });
  cachedConfig = next;
  return next;
}

if (ext.storage?.onChanged) {
  ext.storage.onChanged.addListener((changes, areaName) => {
    if (areaName === "local" && changes.myFlashConfig) {
      cachedConfig = normalizeConfig(changes.myFlashConfig.newValue || {});
    }
  });
}

function parseHttpUrl(rawUrl) {
  if (typeof rawUrl !== "string" || !rawUrl.trim()) return null;
  try {
    const parsed = new URL(rawUrl.trim());
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

function isLocalBridgeUrl(parsedUrl, port) {
  const host = parsedUrl.hostname.toLowerCase();
  if (host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]") {
    if (!port) return true;
    const urlPort = parsedUrl.port ? Number.parseInt(parsedUrl.port, 10) : parsedUrl.protocol === "https:" ? 443 : 80;
    return urlPort === port;
  }
  return false;
}

function isDomainBlacklisted(rawUrl, blacklist) {
  if (!rawUrl || !Array.isArray(blacklist) || blacklist.length === 0) return false;
  let host = "";
  try {
    host = new URL(rawUrl).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (!host) return false;
  return blacklist.some((entry) => host === entry || host.endsWith("." + entry));
}

function extractExtension(nameOrPath) {
  if (!nameOrPath) return "";
  let clean = String(nameOrPath).split(/[?#]/)[0];
  try {
    clean = decodeURIComponent(clean);
  } catch {
    // Keep original text when percent-encoding is malformed.
  }
  const slash = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"));
  const base = slash >= 0 ? clean.slice(slash + 1) : clean;
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  const extName = base.slice(dot + 1).toLowerCase();
  return /^[a-z0-9]{1,16}$/.test(extName) ? extName : "";
}

function extractFileNameFromDisposition(headerVal) {
  if (!headerVal) return "";
  const utf8Match = headerVal.match(/filename\*\s*=\s*(?:UTF-8|utf-8)''([^;]+)/i);
  if (utf8Match?.[1]) {
    try {
      return decodeURIComponent(utf8Match[1].trim().replace(/^["']|["']$/g, ""));
    } catch {
      return utf8Match[1].trim().replace(/^["']|["']$/g, "");
    }
  }
  const plainMatch = headerVal.match(/filename\s*=\s*(?:"([^"]+)"|'([^']+)'|([^;]+))/i);
  const candidate = plainMatch?.[1] || plainMatch?.[2] || plainMatch?.[3] || "";
  return candidate.trim();
}

function extractBaseName(pathOrUrl) {
  if (!pathOrUrl) return "";
  try {
    const parsed = new URL(pathOrUrl);
    const segments = parsed.pathname.split("/").filter(Boolean);
    if (segments.length > 0) {
      return decodeURIComponent(segments[segments.length - 1]);
    }
  } catch {
    const parts = String(pathOrUrl).split(/[\\/]/).filter(Boolean);
    if (parts.length > 0) {
      return parts[parts.length - 1];
    }
  }
  return "";
}

function stripFragment(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    parsed.hash = "";
    return parsed.toString();
  } catch {
    return rawUrl;
  }
}

function isChunkedMediaQuery(parsedUrl) {
  const params = parsedUrl.searchParams;
  if (
    params.has("bytestart") ||
    params.has("byteend") ||
    params.has("sq") ||
    params.has("rn")
  ) {
    return true;
  }
  const range = params.get("range");
  if (range && /^\d+-\d+$/.test(range)) {
    return true;
  }
  return false;
}

function isModelHost(hostname) {
  const host = hostname.toLowerCase();
  return MODEL_HOST_HINTS.some((hint) => host === hint || host.includes(hint));
}

function classifyResource(parsedUrl, mimeRaw, fileNameHint, sizeBytes) {
  const mime = String(mimeRaw || "").split(";")[0].trim().toLowerCase();
  const extFromName = extractExtension(fileNameHint);
  const extFromPath = extractExtension(parsedUrl.pathname);
  const fileExt = extFromName || extFromPath;

  if (STREAM_EXTS.has(fileExt) || STREAM_MIMES.includes(mime)) {
    const subType = fileExt === "mpd" || mime === "application/dash+xml" ? "DASH" : "HLS";
    return { category: "stream", subType, ext: fileExt || (subType === "DASH" ? "mpd" : "m3u8") };
  }

  if (MODEL_EXTS.has(fileExt)) {
    if (fileExt === "bin") {
      const largeEnough = sizeBytes > 0 && sizeBytes >= MIN_SIZE_BY_CATEGORY.model;
      if (!largeEnough && !isModelHost(parsedUrl.hostname)) {
        return null;
      }
    }
    return { category: "model", subType: fileExt.toUpperCase(), ext: fileExt };
  }

  if (ARCHIVE_EXTS.has(fileExt) || ARCHIVE_MIMES.includes(mime)) {
    if (sizeBytes > 0 && sizeBytes < MIN_SIZE_BY_CATEGORY.archive) {
      return null;
    }
    return { category: "archive", subType: (fileExt || "zip").toUpperCase(), ext: fileExt };
  }

  if (fileExt === "ts" || fileExt === "m4s" || mime === "video/mp2t" || mime === "video/iso.segment") {
    return null;
  }

  if (isChunkedMediaQuery(parsedUrl)) {
    return null;
  }

  if (VIDEO_EXTS.has(fileExt) || mime.startsWith("video/")) {
    if (sizeBytes > 0 && sizeBytes < MIN_SIZE_BY_CATEGORY.video) {
      return null;
    }
    const label = fileExt ? fileExt.toUpperCase() : (mime.split("/")[1] || "VIDEO").toUpperCase();
    return { category: "video", subType: label, ext: fileExt };
  }

  if (AUDIO_EXTS.has(fileExt) || mime.startsWith("audio/")) {
    if (sizeBytes > 0 && sizeBytes < MIN_SIZE_BY_CATEGORY.audio) {
      return null;
    }
    const label = fileExt ? fileExt.toUpperCase() : (mime.split("/")[1] || "AUDIO").toUpperCase();
    return { category: "audio", subType: label, ext: fileExt };
  }

  return null;
}

function getHeaderValue(headers, name) {
  if (!Array.isArray(headers)) return "";
  const target = name.toLowerCase();
  for (const h of headers) {
    if (h && typeof h.name === "string" && h.name.toLowerCase() === target) {
      return typeof h.value === "string" ? h.value : "";
    }
  }
  return "";
}

function sessionKey(tabId) {
  return `tabRes_${tabId}`;
}

async function ensureTabMap(tabId) {
  let map = tabResources.get(tabId);
  if (map) return map;
  map = new Map();
  tabResources.set(tabId, map);
  if (ext.storage?.session) {
    try {
      const key = sessionKey(tabId);
      const data = await ext.storage.session.get(key);
      const list = Array.isArray(data?.[key]) ? data[key] : [];
      for (const item of list) {
        if (item?.url) map.set(item.url, item);
      }
    } catch {
      // Ignore session storage unavailability.
    }
  }
  return map;
}

async function persistTabMap(tabId, map) {
  if (!ext.storage?.session) return;
  try {
    const key = sessionKey(tabId);
    if (map.size === 0) {
      await ext.storage.session.remove(key);
    } else {
      await ext.storage.session.set({ [key]: Array.from(map.values()) });
    }
  } catch {
    // Ignore session quota errors.
  }
}

async function updateBadge(tabId, count) {
  if (tabId < 0 || !ext.action?.setBadgeText) return;
  try {
    const text = count > 0 ? (count > 99 ? "99+" : String(count)) : "";
    await ext.action.setBadgeText({ tabId, text });
    if (count > 0 && ext.action.setBadgeBackgroundColor) {
      await ext.action.setBadgeBackgroundColor({ tabId, color: "#1e6ef0" });
    }
  } catch {
    // Tab may already be closed.
  }
}

async function recordResource(tabId, candidate) {
  if (tabId < 0) return;
  const map = await ensureTabMap(tabId);
  const existing = map.get(candidate.url);
  if (existing) {
    let changed = false;
    if (!existing.size && candidate.size) {
      existing.size = candidate.size;
      changed = true;
    }
    if (!existing.mime && candidate.mime) {
      existing.mime = candidate.mime;
      changed = true;
    }
    if (candidate.fileName && candidate.fileName !== existing.fileName && candidate.fromDisposition) {
      existing.fileName = candidate.fileName;
      changed = true;
    }
    if (!existing.referer && candidate.referer) {
      existing.referer = candidate.referer;
      changed = true;
    }
    if (candidate.category && existing.category !== candidate.category) {
      existing.category = candidate.category;
      existing.subType = candidate.subType;
      changed = true;
    }
    if (changed) {
      existing.ts = Date.now();
      await persistTabMap(tabId, map);
    }
    return;
  }

  if (map.size >= MAX_RESOURCES_PER_TAB) {
    const oldestKey = map.keys().next().value;
    if (oldestKey !== undefined) map.delete(oldestKey);
  }
  map.set(candidate.url, {
    url: candidate.url,
    fileName: candidate.fileName,
    category: candidate.category,
    subType: candidate.subType,
    ext: candidate.ext,
    mime: candidate.mime || "",
    size: candidate.size || 0,
    host: candidate.host,
    referer: candidate.referer || "",
    ts: Date.now()
  });
  await persistTabMap(tabId, map);
  await updateBadge(tabId, map.size);
}

async function clearTabResources(tabId) {
  if (tabId < 0) return;
  tabResources.delete(tabId);
  if (ext.storage?.session) {
    try {
      await ext.storage.session.remove(sessionKey(tabId));
    } catch {
      // Ignore cleanup errors.
    }
  }
  await updateBadge(tabId, 0);
}

async function getSortedResources(tabId) {
  const map = await ensureTabMap(tabId);
  return Array.from(map.values()).sort((a, b) => {
    const orderDiff = (CATEGORY_ORDER[a.category] ?? 9) - (CATEGORY_ORDER[b.category] ?? 9);
    if (orderDiff !== 0) return orderDiff;
    return (b.ts || 0) - (a.ts || 0);
  });
}

async function handleSniffRequest(details, isHeadersPhase) {
  if (!details || details.tabId < 0) return;

  if (!isHeadersPhase && details.type === "main_frame" && details.frameId === 0) {
    await clearTabResources(details.tabId);
    return;
  }

  const config = await getConfig();
  const parsed = parseHttpUrl(details.url);
  if (!parsed) return;
  if (isLocalBridgeUrl(parsed, config.port)) return;

  const referer = details.initiator || details.documentUrl || "";
  if (isDomainBlacklisted(details.url, config.blacklist) || isDomainBlacklisted(referer, config.blacklist)) {
    return;
  }

  let mime = "";
  let size = 0;
  let dispositionName = "";
  if (isHeadersPhase && Array.isArray(details.responseHeaders)) {
    mime = getHeaderValue(details.responseHeaders, "content-type");
    const lenRaw = getHeaderValue(details.responseHeaders, "content-length");
    if (lenRaw) {
      const parsedLen = Number.parseInt(lenRaw, 10);
      if (Number.isFinite(parsedLen) && parsedLen > 0) size = parsedLen;
    }
    const contentRange = getHeaderValue(details.responseHeaders, "content-range");
    if (contentRange) {
      const match = contentRange.match(/\/(\d+)\s*$/);
      if (match?.[1]) {
        const total = Number.parseInt(match[1], 10);
        if (Number.isFinite(total) && total > 0) size = total;
      }
    }
    dispositionName = extractFileNameFromDisposition(
      getHeaderValue(details.responseHeaders, "content-disposition")
    );
  }

  const fallbackName = extractBaseName(parsed.toString()) || parsed.hostname;
  const fileName = dispositionName || fallbackName;
  const cls = classifyResource(parsed, mime, fileName, size);

  if (!cls) {
    if (isHeadersPhase && size > 0) {
      const canonical = stripFragment(parsed.toString());
      const map = tabResources.get(details.tabId);
      if (map?.has(canonical)) {
        const existing = map.get(canonical);
        const minSize = MIN_SIZE_BY_CATEGORY[existing.category] ?? 0;
        if (size < minSize) {
          map.delete(canonical);
          await persistTabMap(details.tabId, map);
          await updateBadge(details.tabId, map.size);
        }
      }
    }
    return;
  }

  await recordResource(details.tabId, {
    url: stripFragment(parsed.toString()),
    fileName,
    fromDisposition: Boolean(dispositionName),
    category: cls.category,
    subType: cls.subType,
    ext: cls.ext,
    mime: mime.split(";")[0].trim().toLowerCase(),
    size,
    host: parsed.hostname,
    referer
  });
}

if (ext.webRequest) {
  ext.webRequest.onBeforeRequest.addListener(
    (details) => {
      void handleSniffRequest(details, false);
    },
    { urls: ["http://*/*", "https://*/*"] }
  );
  ext.webRequest.onHeadersReceived.addListener(
    (details) => {
      void handleSniffRequest(details, true);
    },
    { urls: ["http://*/*", "https://*/*"] },
    ["responseHeaders"]
  );
}

if (ext.tabs?.onRemoved) {
  ext.tabs.onRemoved.addListener((tabId) => {
    void clearTabResources(tabId);
  });
}

function getUserAgent() {
  return typeof navigator !== "undefined" && navigator.userAgent
    ? navigator.userAgent
    : "";
}

async function collectCookies(targetUrl) {
  if (!ext.cookies?.getAll) return "";
  const parsed = parseHttpUrl(targetUrl);
  if (!parsed) return "";
  try {
    const cookies = await ext.cookies.getAll({ url: parsed.toString() });
    if (!Array.isArray(cookies) || cookies.length === 0) return "";
    return cookies
      .filter((c) => c && c.name)
      .map((c) => `${c.name}=${c.value ?? ""}`)
      .join("; ");
  } catch {
    return "";
  }
}

async function fetchBridge(port, path, options = {}, timeoutMs = REQUEST_TIMEOUT_MS) {
  const safePort = normalizePort(port);
  const url = `http://127.0.0.1:${safePort}${path}`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, {
      ...options,
      signal: controller.signal,
      cache: "no-store"
    });
    let body = null;
    const text = await response.text();
    if (text) {
      try {
        body = JSON.parse(text);
      } catch {
        body = { raw: text };
      }
    }
    return { ok: response.ok, status: response.status, body };
  } catch (err) {
    const message =
      err?.name === "AbortError"
        ? "连接桌面端超时"
        : "无法连接本地 my-flash 服务";
    return { ok: false, status: 0, error: message, body: null };
  } finally {
    clearTimeout(timer);
  }
}

async function checkBridgeStatus(overridePort, overrideToken) {
  const config = await getConfig();
  const port = overridePort !== undefined ? normalizePort(overridePort) : config.port;
  const token = overrideToken !== undefined ? String(overrideToken).trim() : config.token;

  const ping = await fetchBridge(port, "/api/v1/ping", { method: "GET" }, PING_TIMEOUT_MS);
  if (!ping.ok) {
    return {
      online: false,
      authOk: false,
      port,
      app: null,
      version: null,
      status: null,
      error: ping.error || `HTTP ${ping.status}`
    };
  }

  const headers = {};
  if (token) headers["X-MyFlash-Token"] = token;
  const statusRes = await fetchBridge(
    port,
    "/api/v1/status",
    { method: "GET", headers },
    PING_TIMEOUT_MS
  );

  if (!statusRes.ok) {
    const isAuthErr = statusRes.status === 401 || statusRes.status === 403;
    return {
      online: true,
      authOk: false,
      port,
      app: ping.body?.app || "my-flash",
      version: ping.body?.version || null,
      status: null,
      error: isAuthErr
        ? "Token 无效或未配置，请核对桌面端设置中的 X-MyFlash-Token"
        : statusRes.error || `HTTP ${statusRes.status}`
    };
  }

  return {
    online: true,
    authOk: true,
    port,
    app: ping.body?.app || statusRes.body?.app || "my-flash",
    version: ping.body?.version || statusRes.body?.version || null,
    status: statusRes.body || null,
    error: null
  };
}

function isAllowedTaskUrl(rawUrl) {
  if (typeof rawUrl !== "string" || !rawUrl.trim()) return false;
  try {
    const parsed = new URL(rawUrl.trim());
    return ["http:", "https:", "magnet:", "thunder:"].includes(parsed.protocol);
  } catch {
    return false;
  }
}

async function sendTaskToBridge(payload) {
  const rawUrl = typeof payload?.url === "string" ? payload.url.trim() : "";
  if (!isAllowedTaskUrl(rawUrl)) {
    return { ok: false, status: 0, error: "不支持的下载链接协议" };
  }

  const config = await getConfig();
  const headers = { "Content-Type": "application/json" };
  if (config.token) headers["X-MyFlash-Token"] = config.token;

  const cookie =
    typeof payload?.cookie === "string" && payload.cookie.length > 0
      ? payload.cookie
      : await collectCookies(rawUrl);
  const userAgent =
    typeof payload?.userAgent === "string" && payload.userAgent.length > 0
      ? payload.userAgent
      : getUserAgent();
  const mode =
    payload?.mode === "stream" || payload?.mode === "video" || payload?.mode === "auto"
      ? payload.mode
      : "auto";
  const openDialog =
    typeof payload?.openDialog === "boolean"
      ? payload.openDialog
      : config.openDialog;

  const body = { url: rawUrl, mode, openDialog };
  if (typeof payload?.fileName === "string" && payload.fileName.trim()) {
    body.fileName = payload.fileName.trim();
  }
  if (typeof payload?.referer === "string" && payload.referer.trim()) {
    body.referer = payload.referer.trim();
  }
  if (userAgent) {
    body.userAgent = userAgent;
  }
  if (cookie) {
    body.cookie = cookie;
  }

  const res = await fetchBridge(
    config.port,
    "/api/v1/tasks",
    {
      method: "POST",
      headers,
      body: JSON.stringify(body)
    },
    REQUEST_TIMEOUT_MS
  );

  if (!res.ok) {
    const serverMsg =
      typeof res.body?.error === "string"
        ? res.body.error
        : typeof res.body?.message === "string"
          ? res.body.message
          : "";
    const fallback =
      res.status === 401 || res.status === 403
        ? "Token 校验失败，请在扩展设置中填写正确的 Token"
        : res.error || `HTTP ${res.status}`;
    return { ok: false, status: res.status, error: serverMsg || fallback };
  }

  return { ok: true, status: res.status, data: res.body };
}

async function inspectUrlOnBridge(payload) {
  const rawUrl = typeof payload?.url === "string" ? payload.url.trim() : "";
  const parsed = parseHttpUrl(rawUrl);
  if (!parsed) {
    return { ok: false, status: 0, error: "仅支持解析 HTTP/HTTPS 页面链接" };
  }

  const config = await getConfig();
  const headers = { "Content-Type": "application/json" };
  if (config.token) headers["X-MyFlash-Token"] = config.token;

  const cookie =
    typeof payload?.cookie === "string" && payload.cookie.length > 0
      ? payload.cookie
      : await collectCookies(parsed.toString());
  const userAgent = getUserAgent();
  const body = { url: parsed.toString() };
  if (typeof payload?.referer === "string" && payload.referer.trim()) {
    body.referer = payload.referer.trim();
  }
  if (userAgent) body.userAgent = userAgent;
  if (cookie) body.cookie = cookie;

  const res = await fetchBridge(
    config.port,
    "/api/v1/inspect",
    {
      method: "POST",
      headers,
      body: JSON.stringify(body)
    },
    INSPECT_TIMEOUT_MS
  );

  if (!res.ok) {
    const serverMsg =
      typeof res.body?.error === "string"
        ? res.body.error
        : typeof res.body?.message === "string"
          ? res.body.message
          : "";
    return {
      ok: false,
      status: res.status,
      error:
        serverMsg ||
        (res.status === 401 || res.status === 403
          ? "Token 校验失败"
          : res.error || `HTTP ${res.status}`)
    };
  }

  return { ok: true, status: res.status, data: res.body };
}

async function handleDownloadCreated(item) {
  if (!item || typeof item.id !== "number") return;
  if (inFlightDownloads.has(item.id)) return;
  if (item.state && item.state !== "in_progress") return;
  if (item.byExtensionId && item.byExtensionId === ext.runtime.id) return;

  const config = await getConfig();
  if (!config.interceptEnabled) return;

  const targetUrl = item.finalUrl || item.url || "";
  const parsed = parseHttpUrl(targetUrl);
  if (!parsed) return;
  if (isLocalBridgeUrl(parsed, 0)) return;

  if (
    isDomainBlacklisted(targetUrl, config.blacklist) ||
    isDomainBlacklisted(item.referrer || "", config.blacklist)
  ) {
    return;
  }

  const fileName = item.filename ? extractBaseName(item.filename) : extractBaseName(targetUrl);
  const fileExt = extractExtension(fileName) || extractExtension(parsed.pathname);
  if (!fileExt || !config.extensions.includes(fileExt)) {
    return;
  }

  const minBytes = Math.round(config.minFileSizeMb * 1024 * 1024);
  const knownSize = Math.max(
    typeof item.totalBytes === "number" ? item.totalBytes : -1,
    typeof item.fileSize === "number" ? item.fileSize : -1
  );
  if (minBytes > 0 && knownSize > 0 && knownSize < minBytes) {
    return;
  }

  inFlightDownloads.add(item.id);
  let paused = false;
  try {
    try {
      await ext.downloads.pause(item.id);
      paused = true;
    } catch {
      paused = false;
    }

    const result = await sendTaskToBridge({
      url: targetUrl,
      fileName: fileName || undefined,
      referer: item.referrer || undefined,
      userAgent: getUserAgent(),
      mode: "auto",
      openDialog: config.openDialog
    });

    if (result.ok) {
      try {
        await ext.downloads.cancel(item.id);
      } catch {
        // Ignore if download already ended.
      }
      try {
        await ext.downloads.erase({ id: item.id });
      } catch {
        // Ignore erase failure.
      }
      return;
    }

    if (paused) {
      try {
        await ext.downloads.resume(item.id);
      } catch {
        // Browser may already have closed or canceled this download.
      }
    }
  } finally {
    inFlightDownloads.delete(item.id);
  }
}

if (ext.downloads?.onCreated) {
  ext.downloads.onCreated.addListener((item) => {
    void handleDownloadCreated(item);
  });
}

async function setupContextMenus() {
  if (!ext.contextMenus) return;
  try {
    await ext.contextMenus.removeAll();
  } catch {
    // Ignore when no previous menu items exist.
  }
  const items = [
    {
      id: MENU_IDS.DOWNLOAD_LINK,
      title: "使用 my-flash 下载此链接",
      contexts: ["link"]
    },
    {
      id: MENU_IDS.DOWNLOAD_MEDIA,
      title: "使用 my-flash 下载此视频/音频",
      contexts: ["video", "audio"]
    },
    {
      id: MENU_IDS.INSPECT_PAGE,
      title: "使用 my-flash 解析此页面视频",
      contexts: ["page", "video", "audio"]
    }
  ];
  for (const menu of items) {
    try {
      ext.contextMenus.create(menu);
    } catch {
      // Ignore duplicate registration race.
    }
  }
}

if (ext.runtime?.onInstalled) {
  ext.runtime.onInstalled.addListener(() => {
    void setupContextMenus();
  });
}

if (ext.contextMenus?.onClicked) {
  ext.contextMenus.onClicked.addListener((info, tab) => {
    const pageUrl = info.pageUrl || tab?.url || "";
    if (info.menuItemId === MENU_IDS.DOWNLOAD_LINK && info.linkUrl) {
      void sendTaskToBridge({
        url: info.linkUrl,
        referer: pageUrl,
        mode: "auto"
      });
      return;
    }
    if (info.menuItemId === MENU_IDS.DOWNLOAD_MEDIA) {
      const src = info.srcUrl || "";
      const direct = parseHttpUrl(src);
      if (direct) {
        const fileExt = extractExtension(direct.pathname);
        void sendTaskToBridge({
          url: direct.toString(),
          referer: pageUrl,
          mode: STREAM_EXTS.has(fileExt) ? "stream" : "auto"
        });
      } else if (parseHttpUrl(pageUrl)) {
        void sendTaskToBridge({
          url: pageUrl,
          referer: pageUrl,
          mode: "video"
        });
      }
      return;
    }
    if (info.menuItemId === MENU_IDS.INSPECT_PAGE && parseHttpUrl(pageUrl)) {
      void sendTaskToBridge({
        url: pageUrl,
        referer: pageUrl,
        mode: "video",
        openDialog: true
      });
    }
  });
}

async function handleMessage(message, sender) {
  const action = message?.action;
  switch (action) {
    case "getResources": {
      const tabId = typeof message.tabId === "number" ? message.tabId : sender?.tab?.id;
      if (typeof tabId !== "number" || tabId < 0) {
        return { ok: true, resources: [] };
      }
      const resources = await getSortedResources(tabId);
      return { ok: true, resources };
    }
    case "clearResources": {
      const tabId = typeof message.tabId === "number" ? message.tabId : sender?.tab?.id;
      if (typeof tabId === "number" && tabId >= 0) {
        await clearTabResources(tabId);
      }
      return { ok: true };
    }
    case "sendTask": {
      const referer =
        typeof message.referer === "string" && message.referer
          ? message.referer
          : sender?.tab?.url || "";
      return sendTaskToBridge({
        url: message.url,
        fileName: message.fileName,
        referer,
        cookie: message.cookie,
        userAgent: message.userAgent,
        mode: message.mode,
        openDialog: message.openDialog
      });
    }
    case "sendTasksBatch": {
      const items = Array.isArray(message.items) ? message.items : [];
      let succeeded = 0;
      let failed = 0;
      const errors = [];
      for (const item of items) {
        const res = await sendTaskToBridge({
          url: item?.url,
          fileName: item?.fileName,
          referer: item?.referer || sender?.tab?.url || "",
          mode: item?.mode || (item?.category === "stream" ? "stream" : "auto"),
          openDialog: typeof item?.openDialog === "boolean" ? item.openDialog : false
        });
        if (res.ok) {
          succeeded += 1;
        } else {
          failed += 1;
          if (res.error) errors.push(res.error);
        }
      }
      return { ok: failed === 0, succeeded, failed, errors };
    }
    case "inspectUrl": {
      return inspectUrlOnBridge({
        url: message.url || sender?.tab?.url || "",
        referer: message.referer || sender?.tab?.url || "",
        cookie: message.cookie
      });
    }
    case "checkStatus": {
      return checkBridgeStatus(message.port, message.token);
    }
    case "getConfig": {
      const config = await getConfig();
      return { ok: true, config, defaults: DEFAULT_CONFIG };
    }
    case "saveConfig": {
      const next = await saveConfig(message.config || {});
      return { ok: true, config: next };
    }
    case "resetConfig": {
      const next = await saveConfig(DEFAULT_CONFIG);
      return { ok: true, config: next };
    }
    default:
      return { ok: false, error: `未知消息类型: ${String(action || "")}` };
  }
}

if (ext.runtime?.onMessage) {
  ext.runtime.onMessage.addListener((message, sender, sendResponse) => {
    handleMessage(message, sender)
      .then((result) => sendResponse(result))
      .catch((err) => sendResponse({ ok: false, error: err?.message || "内部错误" }));
    return true;
  });
}
