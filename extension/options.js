(function () {
  "use strict";

  const ext =
    typeof globalThis.browser !== "undefined" && globalThis.browser.runtime
      ? globalThis.browser
      : globalThis.chrome;

  const formEl = document.getElementById("settingsForm");
  const portInput = document.getElementById("portInput");
  const tokenInput = document.getElementById("tokenInput");
  const toggleTokenBtn = document.getElementById("toggleTokenBtn");
  const testConnBtn = document.getElementById("testConnBtn");
  const testResultEl = document.getElementById("testResult");
  const interceptInput = document.getElementById("interceptInput");
  const openDialogInput = document.getElementById("openDialogInput");
  const showVideoBtnInput = document.getElementById("showVideoBtnInput");
  const minSizeInput = document.getElementById("minSizeInput");
  const extensionsInput = document.getElementById("extensionsInput");
  const blacklistInput = document.getElementById("blacklistInput");
  const saveBtn = document.getElementById("saveBtn");
  const resetBtn = document.getElementById("resetBtn");
  const saveResultEl = document.getElementById("saveResult");

  let saveTimer = null;

  function showBox(el, text, kind) {
    el.textContent = text;
    el.className = `status-box ${kind}`;
    el.hidden = false;
  }

  function applyConfigToForm(config) {
    portInput.value = String(config.port ?? 16800);
    tokenInput.value = config.token || "";
    interceptInput.checked = Boolean(config.interceptEnabled);
    openDialogInput.checked = Boolean(config.openDialog);
    showVideoBtnInput.checked = config.showVideoButton !== false;
    minSizeInput.value = String(config.minFileSizeMb ?? 1);
    extensionsInput.value = Array.isArray(config.extensions)
      ? config.extensions.join(", ")
      : "";
    blacklistInput.value = Array.isArray(config.blacklist)
      ? config.blacklist.join("\n")
      : "";
  }

  function readPortFromInput() {
    const num = Number.parseInt(portInput.value.trim(), 10);
    if (!Number.isFinite(num) || num < 1024 || num > 65535) {
      return null;
    }
    return num;
  }

  function readMinSizeFromInput() {
    const num = Number(minSizeInput.value.trim());
    if (!Number.isFinite(num) || num < 0 || num > 10240) {
      return null;
    }
    return num;
  }

  toggleTokenBtn.addEventListener("click", () => {
    const showing = tokenInput.type === "text";
    tokenInput.type = showing ? "password" : "text";
    toggleTokenBtn.textContent = showing ? "显示" : "隐藏";
  });

  testConnBtn.addEventListener("click", async () => {
    const port = readPortFromInput();
    if (port === null) {
      showBox(testResultEl, "端口必须是 1024 到 65535 之间的整数", "err");
      portInput.focus();
      return;
    }
    const token = tokenInput.value.trim();
    testConnBtn.disabled = true;
    showBox(testResultEl, `正在连接 http://127.0.0.1:${port} ...`, "warn");
    try {
      const res = await ext.runtime.sendMessage({
        action: "checkStatus",
        port,
        token
      });
      if (res?.online && res?.authOk) {
        const ver = res.version ? ` v${res.version}` : "";
        showBox(
          testResultEl,
          `连接成功：${res.app || "my-flash"}${ver}（127.0.0.1:${res.port}），Token 校验通过`,
          "ok"
        );
      } else if (res?.online && !res?.authOk) {
        showBox(
          testResultEl,
          res.error || "桌面端在线，但 Token 校验失败，请核对 X-MyFlash-Token",
          "warn"
        );
      } else {
        showBox(
          testResultEl,
          res?.error || `无法连接 http://127.0.0.1:${port}，请确认 my-flash 已启动`,
          "err"
        );
      }
    } catch {
      showBox(testResultEl, "扩展后台通信失败，请刷新页面后重试", "err");
    } finally {
      testConnBtn.disabled = false;
    }
  });

  formEl.addEventListener("submit", async (e) => {
    e.preventDefault();
    const port = readPortFromInput();
    if (port === null) {
      showBox(saveResultEl, "端口必须是 1024 到 65535 之间的整数", "err");
      portInput.focus();
      return;
    }
    const minFileSizeMb = readMinSizeFromInput();
    if (minFileSizeMb === null) {
      showBox(saveResultEl, "最小文件大小必须是 0 到 10240 之间的数字", "err");
      minSizeInput.focus();
      return;
    }

    saveBtn.disabled = true;
    try {
      const res = await ext.runtime.sendMessage({
        action: "saveConfig",
        config: {
          port,
          token: tokenInput.value.trim(),
          interceptEnabled: interceptInput.checked,
          openDialog: openDialogInput.checked,
          showVideoButton: showVideoBtnInput.checked,
          minFileSizeMb,
          extensions: extensionsInput.value,
          blacklist: blacklistInput.value
        }
      });
      if (res?.ok && res.config) {
        applyConfigToForm(res.config);
        showBox(saveResultEl, "设置已保存", "ok");
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = setTimeout(() => {
          saveResultEl.hidden = true;
          saveTimer = null;
        }, 2500);
      } else {
        showBox(saveResultEl, res?.error || "保存失败", "err");
      }
    } catch {
      showBox(saveResultEl, "扩展后台通信失败", "err");
    } finally {
      saveBtn.disabled = false;
    }
  });

  resetBtn.addEventListener("click", async () => {
    resetBtn.disabled = true;
    try {
      const res = await ext.runtime.sendMessage({ action: "resetConfig" });
      if (res?.ok && res.config) {
        applyConfigToForm(res.config);
        showBox(saveResultEl, "已恢复默认设置，请按需重新填写 Token", "warn");
      } else {
        showBox(saveResultEl, "恢复默认失败", "err");
      }
    } catch {
      showBox(saveResultEl, "扩展后台通信失败", "err");
    } finally {
      resetBtn.disabled = false;
    }
  });

  async function init() {
    try {
      const res = await ext.runtime.sendMessage({ action: "getConfig" });
      if (res?.config) {
        applyConfigToForm(res.config);
      }
    } catch {
      showBox(saveResultEl, "读取配置失败，请重试", "err");
    }
  }

  void init();
})();
