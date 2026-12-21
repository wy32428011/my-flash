(function () {
  "use strict";

  const ext =
    typeof globalThis.browser !== "undefined" && globalThis.browser.runtime
      ? globalThis.browser
      : globalThis.chrome;

  if (!ext?.runtime?.sendMessage || globalThis.__myFlashContentLoaded) {
    return;
  }
  globalThis.__myFlashContentLoaded = true;

  const MIN_VIDEO_WIDTH = 160;
  const MIN_VIDEO_HEIGHT = 100;
  const MUTATION_DEBOUNCE_MS = 250;
  const HIDE_DELAY_MS = 260;

  const VIDEO_PLATFORM_HOSTS = [
    "youtube.com",
    "youtu.be",
    "bilibili.com",
    "b23.tv",
    "x.com",
    "twitter.com",
    "tiktok.com",
    "reddit.com",
    "v.redd.it",
    "vimeo.com",
    "twitch.tv",
    "douyin.com",
    "kuaishou.com"
  ];

  let enabled = true;
  let blacklist = [];
  let currentUrl = location.href;
  let trackedVideos = new Set();
  let activeVideo = null;
  let hoveringButton = false;
  let sending = false;
  let disposed = false;

  let hostEl = null;
  let btnEl = null;
  let labelEl = null;

  let hideTimer = null;
  let feedbackTimer = null;
  let mutationTimer = null;
  let rafId = null;
  let observer = null;

  function isHostInList(hostname, list) {
    const host = String(hostname || "").toLowerCase();
    if (!host || !Array.isArray(list) || list.length === 0) return false;
    return list.some((entry) => host === entry || host.endsWith("." + entry));
  }

  function isVideoPlatformPage() {
    return isHostInList(location.hostname, VIDEO_PLATFORM_HOSTS);
  }

  function isPageAllowed() {
    return enabled && !isHostInList(location.hostname, blacklist);
  }

  function isContextValid() {
    try {
      return Boolean(ext.runtime?.id);
    } catch {
      return false;
    }
  }

  function createArrowSvg() {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("width", "14");
    svg.setAttribute("height", "14");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "2.2");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");

    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", "M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 19.5h14");
    svg.appendChild(path);
    return svg;
  }

  function getOverlayParent() {
    const fsEl = document.fullscreenElement;
    if (fsEl && fsEl.tagName !== "VIDEO" && fsEl.tagName !== "IFRAME") {
      return fsEl;
    }
    return document.documentElement;
  }

  function ensureOverlay() {
    if (hostEl && btnEl) {
      const targetParent = getOverlayParent();
      if (targetParent && hostEl.parentNode !== targetParent) {
        targetParent.appendChild(hostEl);
      }
      return;
    }

    hostEl = document.createElement("div");
    hostEl.setAttribute("data-myflash-overlay", "true");
    hostEl.style.cssText =
      "all:initial;position:fixed;top:0;left:0;z-index:2147483647;pointer-events:none;display:none;";

    const shadow = hostEl.attachShadow({ mode: "open" });

    const style = document.createElement("style");
    style.textContent = [
      ":host { all: initial; }",
      ".mf-btn {",
      "  pointer-events: auto;",
      "  display: inline-flex;",
      "  align-items: center;",
      "  gap: 5px;",
      "  height: 28px;",
      "  padding: 0 10px;",
      "  border: 1px solid rgba(255,255,255,0.18);",
      "  border-radius: 999px;",
      "  background: rgba(18, 22, 29, 0.72);",
      "  backdrop-filter: blur(8px);",
      "  -webkit-backdrop-filter: blur(8px);",
      "  color: #f4f6fa;",
      "  font: 600 12px/1 'Segoe UI', 'Microsoft YaHei', system-ui, sans-serif;",
      "  letter-spacing: 0.01em;",
      "  cursor: pointer;",
      "  opacity: 0.88;",
      "  box-shadow: 0 4px 14px rgba(0,0,0,0.28);",
      "  transition: background-color 140ms ease, opacity 140ms ease, transform 120ms ease;",
      "  user-select: none;",
      "}",
      ".mf-btn:hover { background: #1e6ef0; border-color: rgba(255,255,255,0.32); opacity: 1; }",
      ".mf-btn:active { transform: scale(0.96); }",
      ".mf-btn:focus-visible { outline: 2px solid #4c8dff; outline-offset: 2px; }",
      ".mf-btn[data-state='ok'] { background: #1a9d5b; opacity: 1; }",
      ".mf-btn[data-state='err'] { background: #d9363e; opacity: 1; }",
      ".mf-btn[data-state='busy'] { opacity: 0.95; cursor: progress; }"
    ].join("\n");

    btnEl = document.createElement("button");
    btnEl.type = "button";
    btnEl.className = "mf-btn";
    btnEl.title = "使用 my-flash 下载当前视频";
    btnEl.setAttribute("aria-label", "使用 my-flash 下载当前视频");
    btnEl.appendChild(createArrowSvg());

    labelEl = document.createElement("span");
    labelEl.textContent = "my-flash";
    btnEl.appendChild(labelEl);

    btnEl.addEventListener("pointerenter", () => {
      hoveringButton = true;
      cancelHide();
    });
    btnEl.addEventListener("pointerleave", () => {
      hoveringButton = false;
      scheduleHide();
    });
    btnEl.addEventListener("mousedown", (e) => {
      e.stopPropagation();
    });
    btnEl.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      void handleButtonClick();
    });

    shadow.appendChild(style);
    shadow.appendChild(btnEl);

    const parent = getOverlayParent();
    if (parent) parent.appendChild(hostEl);
  }

  function setButtonState(state, text) {
    if (!btnEl || !labelEl) return;
    btnEl.dataset.state = state;
    labelEl.textContent = text;
    if (feedbackTimer) {
      clearTimeout(feedbackTimer);
      feedbackTimer = null;
    }
    if (state === "ok" || state === "err") {
      feedbackTimer = setTimeout(() => {
        if (btnEl && labelEl) {
          delete btnEl.dataset.state;
          labelEl.textContent = "my-flash";
        }
        feedbackTimer = null;
      }, 2200);
    }
  }

  function cancelHide() {
    if (hideTimer) {
      clearTimeout(hideTimer);
      hideTimer = null;
    }
  }

  function hideOverlay() {
    cancelHide();
    activeVideo = null;
    if (hostEl) hostEl.style.display = "none";
  }

  function scheduleHide() {
    if (hoveringButton || sending) return;
    cancelHide();
    hideTimer = setTimeout(() => {
      hideTimer = null;
      if (!hoveringButton && !sending) {
        hideOverlay();
      }
    }, HIDE_DELAY_MS);
  }

  function isVideoEligible(video) {
    if (!video || !video.isConnected) return false;
    const style = window.getComputedStyle(video);
    if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) {
      return false;
    }
    const rect = video.getBoundingClientRect();
    if (rect.width < MIN_VIDEO_WIDTH || rect.height < MIN_VIDEO_HEIGHT) {
      return false;
    }
    if (rect.bottom <= 0 || rect.right <= 0 || rect.top >= window.innerHeight || rect.left >= window.innerWidth) {
      return false;
    }
    return true;
  }

  function positionOverlay(video) {
    if (!isPageAllowed() || !isVideoEligible(video)) {
      hideOverlay();
      return;
    }
    if (document.fullscreenElement && document.fullscreenElement.tagName === "VIDEO") {
      hideOverlay();
      return;
    }
    ensureOverlay();
    const rect = video.getBoundingClientRect();
    hostEl.style.display = "block";
    const btnWidth = btnEl.offsetWidth || 92;
    const left = Math.min(window.innerWidth - btnWidth - 8, Math.max(8, rect.right - btnWidth - 12));
    const top = Math.min(window.innerHeight - 36, Math.max(8, rect.top + 12));
    hostEl.style.transform = `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`;
  }

  function resolveVideoTarget(video) {
    const pageUrl = location.href;
    if (isVideoPlatformPage()) {
      return { url: pageUrl, mode: "video" };
    }

    let directSrc = "";
    if (video) {
      const candidates = [video.currentSrc, video.getAttribute("src")];
      const sourceEls = video.querySelectorAll("source[src]");
      for (const s of sourceEls) {
        candidates.push(s.src || s.getAttribute("src"));
      }
      for (const raw of candidates) {
        if (!raw || typeof raw !== "string") continue;
        if (/^(blob:|data:|mediasource:)/i.test(raw)) continue;
        try {
          const parsed = new URL(raw, pageUrl);
          if (parsed.protocol === "http:" || parsed.protocol === "https:") {
            directSrc = parsed.toString();
            break;
          }
        } catch {
          // Ignore malformed src values.
        }
      }
    }

    if (directSrc) {
      const isStream = /\.(m3u8|mpd)([?#]|$)/i.test(directSrc);
      return { url: directSrc, mode: isStream ? "stream" : "auto" };
    }

    return { url: pageUrl, mode: "video" };
  }

  async function handleButtonClick() {
    if (sending) return;
    if (!isContextValid()) {
      dispose();
      return;
    }
    const target = resolveVideoTarget(activeVideo);
    sending = true;
    setButtonState("busy", "发送中...");
    try {
      const response = await ext.runtime.sendMessage({
        action: "sendTask",
        url: target.url,
        mode: target.mode,
        referer: location.href
      });
      if (response?.ok) {
        setButtonState("ok", "已发送");
      } else if (response?.status === 401 || response?.status === 403) {
        setButtonState("err", "Token错误");
      } else {
        setButtonState("err", "未连接");
      }
    } catch {
      setButtonState("err", "发送失败");
    } finally {
      sending = false;
    }
  }

  function scanVideos() {
    const next = new Set();
    const list = document.querySelectorAll("video");
    for (const v of list) {
      next.add(v);
    }
    trackedVideos = next;
    if (activeVideo && !trackedVideos.has(activeVideo)) {
      hideOverlay();
    }
  }

  function findVideoAtPoint(x, y) {
    let best = null;
    let bestArea = Infinity;
    for (const video of trackedVideos) {
      if (!isVideoEligible(video)) continue;
      const rect = video.getBoundingClientRect();
      if (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom) {
        const area = rect.width * rect.height;
        if (area < bestArea) {
          bestArea = area;
          best = video;
        }
      }
    }
    return best;
  }

  function handlePointerMove(e) {
    if (disposed || !isPageAllowed() || trackedVideos.size === 0) return;
    if (hoveringButton) return;
    if (rafId !== null) return;
    const x = e.clientX;
    const y = e.clientY;
    rafId = requestAnimationFrame(() => {
      rafId = null;
      if (disposed || !isPageAllowed()) return;
      const video = findVideoAtPoint(x, y);
      if (video) {
        cancelHide();
        activeVideo = video;
        positionOverlay(video);
      } else if (activeVideo && !hoveringButton) {
        scheduleHide();
      }
    });
  }

  function handleViewportChange() {
    if (activeVideo) {
      positionOverlay(activeVideo);
    }
  }

  function handleUrlChange() {
    if (location.href !== currentUrl) {
      currentUrl = location.href;
      hideOverlay();
      scanVideos();
    }
  }

  function scheduleMutationScan() {
    if (mutationTimer) return;
    mutationTimer = setTimeout(() => {
      mutationTimer = null;
      if (disposed) return;
      handleUrlChange();
      scanVideos();
      if (activeVideo) {
        positionOverlay(activeVideo);
      }
    }, MUTATION_DEBOUNCE_MS);
  }

  function startObserver() {
    if (observer || !document.documentElement) return;
    observer = new MutationObserver(scheduleMutationScan);
    observer.observe(document.documentElement, {
      childList: true,
      subtree: true
    });
  }

  function applyConfig(cfg) {
    if (cfg) {
      enabled = cfg.showVideoButton !== false;
      blacklist = Array.isArray(cfg.blacklist) ? cfg.blacklist : [];
    }
    if (!isPageAllowed()) {
      hideOverlay();
    }
  }

  async function loadConfig() {
    if (!isContextValid()) {
      dispose();
      return;
    }
    try {
      const data = await ext.storage.local.get("myFlashConfig");
      applyConfig(data?.myFlashConfig);
    } catch {
      // Fall back to defaults.
    }
  }

  function handleStorageChange(changes, areaName) {
    if (areaName === "local" && changes.myFlashConfig) {
      applyConfig(changes.myFlashConfig.newValue);
    }
  }

  function handleDocumentLeave() {
    if (!hoveringButton) {
      scheduleHide();
    }
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    hideOverlay();
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    if (mutationTimer) clearTimeout(mutationTimer);
    if (feedbackTimer) clearTimeout(feedbackTimer);
    if (rafId !== null) cancelAnimationFrame(rafId);
    document.removeEventListener("pointermove", handlePointerMove, true);
    document.removeEventListener("mouseleave", handleDocumentLeave);
    window.removeEventListener("scroll", handleViewportChange, true);
    window.removeEventListener("resize", handleViewportChange);
    window.removeEventListener("fullscreenchange", handleViewportChange);
    window.removeEventListener("popstate", handleUrlChange);
    window.removeEventListener("hashchange", handleUrlChange);
    if (ext.storage?.onChanged) {
      ext.storage.onChanged.removeListener(handleStorageChange);
    }
    if (hostEl && hostEl.parentNode) {
      hostEl.parentNode.removeChild(hostEl);
    }
    hostEl = null;
    btnEl = null;
    labelEl = null;
    trackedVideos.clear();
  }

  void loadConfig();
  scanVideos();
  startObserver();

  document.addEventListener("pointermove", handlePointerMove, { passive: true, capture: true });
  document.addEventListener("mouseleave", handleDocumentLeave);
  window.addEventListener("scroll", handleViewportChange, { passive: true, capture: true });
  window.addEventListener("resize", handleViewportChange, { passive: true });
  window.addEventListener("fullscreenchange", handleViewportChange);
  window.addEventListener("popstate", handleUrlChange);
  window.addEventListener("hashchange", handleUrlChange);
  if (ext.storage?.onChanged) {
    ext.storage.onChanged.addListener(handleStorageChange);
  }
})();
