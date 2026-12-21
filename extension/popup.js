(function () {
  "use strict";

  const ext =
    typeof globalThis.browser !== "undefined" && globalThis.browser.runtime
      ? globalThis.browser
      : globalThis.chrome;

  const connStatusEl = document.getElementById("connStatus");
  const connTextEl = document.getElementById("connText");
  const openOptionsBtn = document.getElementById("openOptionsBtn");
  const inspectPageBtn = document.getElementById("inspectPageBtn");
  const interceptToggle = document.getElementById("interceptToggle");
  const filterChipsEl = document.getElementById("filterChips");
  const sendAllBtn = document.getElementById("sendAllBtn");
  const clearBtn = document.getElementById("clearBtn");
  const resourceListEl = document.getElementById("resourceList");
  const toastBarEl = document.getElementById("toastBar");
  const toastTextEl = document.getElementById("toastText");

  const CATEGORY_LABELS = {
    stream: "流媒体",
    model: "大模型",
    video: "视频",
    audio: "音频",
    archive: "压缩包"
  };

  let activeTab = null;
  let allResources = [];
  let currentFilter = "all";
  let currentPort = 16800;
  let toastTimer = null;

  function showToast(text, kind) {
    toastTextEl.textContent = text;
    toastBarEl.className = "toast-bar" + (kind ? ` ${kind}` : "");
    if (toastTimer) clearTimeout(toastTimer);
    if (kind) {
      toastTimer = setTimeout(() => {
        toastTextEl.textContent = "仅与本地 127.0.0.1 通信";
        toastBarEl.className = "toast-bar";
        toastTimer = null;
      }, 3200);
    }
  }

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "未知大小";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let value = bytes;
    let unitIdx = 0;
    while (value >= 1024 && unitIdx < units.length - 1) {
      value /= 1024;
      unitIdx += 1;
    }
    return `${value >= 100 || unitIdx === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unitIdx]}`;
  }

  function matchesFilter(item, filter) {
    if (filter === "all") return true;
    if (filter === "file") {
      return item.category === "archive" || item.category === "audio";
    }
    return item.category === filter;
  }

  function getFilteredResources() {
    return allResources.filter((item) => matchesFilter(item, currentFilter));
  }

  function updateFilterCounts() {
    const chips = filterChipsEl.querySelectorAll(".chip");
    const counts = {
      all: allResources.length,
      stream: 0,
      video: 0,
      model: 0,
      file: 0
    };
    for (const item of allResources) {
      if (item.category === "stream") counts.stream += 1;
      else if (item.category === "video") counts.video += 1;
      else if (item.category === "model") counts.model += 1;
      else if (item.category === "archive" || item.category === "audio") counts.file += 1;
    }
    const labels = {
      all: "全部",
      stream: "HLS/DASH",
      video: "视频",
      model: "大模型",
      file: "文件"
    };
    for (const chip of chips) {
      const key = chip.dataset.filter;
      const count = counts[key] ?? 0;
      chip.textContent = count > 0 ? `${labels[key]} ${count}` : labels[key];
      chip.classList.toggle("active", key === currentFilter);
    }
  }

  function clearElement(el) {
    while (el.firstChild) {
      el.removeChild(el.firstChild);
    }
  }

  function renderEmptyState(title, desc) {
    clearElement(resourceListEl);
    const box = document.createElement("div");
    box.className = "empty-state";
    const t = document.createElement("div");
    t.className = "empty-title";
    t.textContent = title;
    const d = document.createElement("div");
    d.className = "empty-desc";
    d.textContent = desc;
    box.appendChild(t);
    box.appendChild(d);
    resourceListEl.appendChild(box);
  }

  async function copyText(text) {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch {
      // Fallback below.
    }
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    let ok = false;
    try {
      ok = document.execCommand("copy");
    } catch {
      ok = false;
    }
    document.body.removeChild(area);
    return ok;
  }

  async function sendSingleResource(item, button) {
    const prevText = button.textContent;
    button.disabled = true;
    button.textContent = "...";
    try {
      const res = await ext.runtime.sendMessage({
        action: "sendTask",
        url: item.url,
        fileName: item.fileName,
        referer: item.referer || activeTab?.url || "",
        mode: item.category === "stream" ? "stream" : "auto"
      });
      if (res?.ok) {
        button.textContent = "已发送";
        showToast("已发送到 my-flash", "ok");
      } else {
        button.textContent = prevText;
        showToast(res?.error || "发送失败", res?.status === 401 || res?.status === 403 ? "warn" : "err");
      }
    } catch {
      button.textContent = prevText;
      showToast("扩展后台通信失败", "err");
    } finally {
      setTimeout(() => {
        button.disabled = false;
        if (button.textContent === "已发送") {
          button.textContent = prevText;
        }
      }, 1500);
    }
  }

  function renderResources() {
    updateFilterCounts();
    const visible = getFilteredResources();
    sendAllBtn.hidden = visible.length === 0;
    sendAllBtn.textContent = visible.length > 0 ? `全部发送 (${visible.length})` : "全部发送";
    clearBtn.hidden = allResources.length === 0;

    if (visible.length === 0) {
      if (allResources.length === 0) {
        renderEmptyState(
          "暂未嗅探到资源",
          "播放视频或加载包含媒体、压缩包、大模型文件的网页后会自动显示。"
        );
      } else {
        renderEmptyState("当前分类暂无资源", "切换其他分类标签查看已嗅探的文件。");
      }
      return;
    }

    clearElement(resourceListEl);
    const fragment = document.createDocumentFragment();

    for (const item of visible) {
      const row = document.createElement("div");
      row.className = "res-item";

      const main = document.createElement("div");
      main.className = "res-main";

      const top = document.createElement("div");
      top.className = "res-top";

      const badge = document.createElement("span");
      badge.className = `badge badge-${item.category}`;
      badge.textContent = item.subType || CATEGORY_LABELS[item.category] || "FILE";
      badge.title = CATEGORY_LABELS[item.category] || "";

      const name = document.createElement("span");
      name.className = "res-name";
      name.textContent = item.fileName || item.url;
      name.title = item.url;

      top.appendChild(badge);
      top.appendChild(name);

      const meta = document.createElement("div");
      meta.className = "res-meta";

      const host = document.createElement("span");
      host.className = "res-host";
      host.textContent = item.host || "";

      const sep = document.createElement("span");
      sep.textContent = "·";

      const size = document.createElement("span");
      size.textContent = item.category === "stream" ? "流媒体" : formatBytes(item.size);

      meta.appendChild(host);
      meta.appendChild(sep);
      meta.appendChild(size);

      main.appendChild(top);
      main.appendChild(meta);

      const actions = document.createElement("div");
      actions.className = "res-actions";

      const copyBtn = document.createElement("button");
      copyBtn.type = "button";
      copyBtn.className = "sm-btn";
      copyBtn.textContent = "复制";
      copyBtn.title = "复制资源链接";
      copyBtn.addEventListener("click", async () => {
        const ok = await copyText(item.url);
        showToast(ok ? "链接已复制到剪贴板" : "复制失败", ok ? "ok" : "err");
      });

      const sendBtn = document.createElement("button");
      sendBtn.type = "button";
      sendBtn.className = "sm-btn primary";
      sendBtn.textContent = "下载";
      sendBtn.title = "发送到 my-flash";
      sendBtn.addEventListener("click", () => {
        void sendSingleResource(item, sendBtn);
      });

      actions.appendChild(copyBtn);
      actions.appendChild(sendBtn);

      row.appendChild(main);
      row.appendChild(actions);
      fragment.appendChild(row);
    }

    resourceListEl.appendChild(fragment);
  }

  function renderConnectionStatus(status) {
    currentPort = status?.port || currentPort;
    if (status?.online && status?.authOk) {
      connStatusEl.className = "conn-pill conn-online";
      const ver = status.version ? ` v${status.version}` : "";
      connTextEl.textContent = `已连接${ver} · :${currentPort}`;
    } else if (status?.online && !status?.authOk) {
      connStatusEl.className = "conn-pill conn-warn";
      connTextEl.textContent = `Token 待配置 · :${currentPort}`;
      showToast("桌面端在线，请点击右上角设置填写 Token", "warn");
    } else {
      connStatusEl.className = "conn-pill conn-offline";
      connTextEl.textContent = `未连接 · :${currentPort}`;
    }
  }

  function openOptions() {
    if (ext.runtime.openOptionsPage) {
      ext.runtime.openOptionsPage();
    } else if (ext.tabs?.create) {
      void ext.tabs.create({ url: ext.runtime.getURL("options.html") });
    }
  }

  openOptionsBtn.addEventListener("click", openOptions);

  inspectPageBtn.addEventListener("click", async () => {
    const url = activeTab?.url || "";
    if (!/^https?:\/\//i.test(url)) {
      showToast("当前标签页不是可解析的网页", "warn");
      return;
    }
    inspectPageBtn.disabled = true;
    try {
      const res = await ext.runtime.sendMessage({
        action: "sendTask",
        url,
        referer: url,
        mode: "video",
        openDialog: true
      });
      if (res?.ok) {
        showToast("已发送到 my-flash 解析视频", "ok");
      } else {
        showToast(res?.error || "发送解析请求失败", res?.status === 401 || res?.status === 403 ? "warn" : "err");
      }
    } catch {
      showToast("无法与扩展后台通信", "err");
    } finally {
      inspectPageBtn.disabled = false;
    }
  });

  interceptToggle.addEventListener("change", async () => {
    const nextVal = interceptToggle.checked;
    try {
      await ext.runtime.sendMessage({
        action: "saveConfig",
        config: { interceptEnabled: nextVal }
      });
      showToast(nextVal ? "已开启自动接管下载" : "已暂停自动接管下载", "ok");
    } catch {
      interceptToggle.checked = !nextVal;
      showToast("保存开关失败", "err");
    }
  });

  filterChipsEl.addEventListener("click", (e) => {
    const btn = e.target.closest(".chip");
    if (!btn) return;
    currentFilter = btn.dataset.filter || "all";
    renderResources();
  });

  sendAllBtn.addEventListener("click", async () => {
    const visible = getFilteredResources();
    if (visible.length === 0) return;
    sendAllBtn.disabled = true;
    try {
      const res = await ext.runtime.sendMessage({
        action: "sendTasksBatch",
        items: visible.map((item) => ({
          url: item.url,
          fileName: item.fileName,
          referer: item.referer || activeTab?.url || "",
          category: item.category,
          mode: item.category === "stream" ? "stream" : "auto",
          openDialog: false
        }))
      });
      if (res?.ok) {
        showToast(`已发送 ${res.succeeded} 个资源到 my-flash`, "ok");
      } else {
        showToast(`成功 ${res?.succeeded || 0}，失败 ${res?.failed || 0}`, "warn");
      }
    } catch {
      showToast("批量发送失败", "err");
    } finally {
      sendAllBtn.disabled = false;
    }
  });

  clearBtn.addEventListener("click", async () => {
    if (typeof activeTab?.id !== "number") return;
    try {
      await ext.runtime.sendMessage({ action: "clearResources", tabId: activeTab.id });
      allResources = [];
      renderResources();
      showToast("已清空当前页嗅探列表", "ok");
    } catch {
      showToast("清空失败", "err");
    }
  });

  async function init() {
    try {
      const tabs = await ext.tabs.query({ active: true, currentWindow: true });
      activeTab = Array.isArray(tabs) ? tabs[0] || null : null;
    } catch {
      activeTab = null;
    }

    if (!activeTab?.url || !/^https?:\/\//i.test(activeTab.url)) {
      inspectPageBtn.disabled = true;
    }

    const [cfgRes, statusRes, resRes] = await Promise.all([
      ext.runtime.sendMessage({ action: "getConfig" }).catch(() => null),
      ext.runtime.sendMessage({ action: "checkStatus" }).catch(() => null),
      typeof activeTab?.id === "number"
        ? ext.runtime.sendMessage({ action: "getResources", tabId: activeTab.id }).catch(() => null)
        : Promise.resolve({ resources: [] })
    ]);

    if (cfgRes?.config) {
      currentPort = cfgRes.config.port || 16800;
      interceptToggle.checked = Boolean(cfgRes.config.interceptEnabled);
    }

    renderConnectionStatus(statusRes || { online: false, authOk: false, port: currentPort });
    allResources = Array.isArray(resRes?.resources) ? resRes.resources : [];
    renderResources();
  }

  void init();
})();
