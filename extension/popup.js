document.addEventListener("DOMContentLoaded", () => {
  const statusDot = document.getElementById("statusDot");
  const statusText = document.getElementById("statusText");
  const chkEnabled = document.getElementById("chkEnabled");
  const txtUrl = document.getElementById("txtUrl");
  const btnSend = document.getElementById("btnSend");
  const txtExts = document.getElementById("txtExts");
  const btnSaveExts = document.getElementById("btnSaveExts");
  const txtExcluded = document.getElementById("txtExcluded");
  const btnSaveExcluded = document.getElementById("btnSaveExcluded");
  const queueList = document.getElementById("queueList");
  const btnQueueStart = document.getElementById("btnQueueStart");
  const btnQueuePause = document.getElementById("btnQueuePause");
  const mediaList = document.getElementById("mediaList");
  const mediaCountBadge = document.getElementById("mediaCountBadge");
  const btnRefreshMedia = document.getElementById("btnRefreshMedia");
  const grabList = document.getElementById("grabList");
  const btnGrabLinks = document.getElementById("btnGrabLinks");
  const btnQueueBatch = document.getElementById("btnQueueBatch");
  const msg = document.getElementById("msg");

  let queueTimer = null;

  function sendMsg(payload) {
    return new Promise((resolve) => {
      try {
        chrome.runtime.sendMessage(payload, (resp) => {
          const err = chrome.runtime.lastError;
          resolve({ res: resp || null, err: err ? (err.message || "runtime error") : null });
        });
      } catch (e) {
        resolve({ res: null, err: e && e.message ? e.message : String(e || "sendMessage error") });
      }
    });
  }

  async function sendCheckStatusWithRetry(maxAttempts = 3, delayMs = 150) {
    let lastErr = null;
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      const result = await sendMsg({ action: "checkStatus" });
      if (result.res) return { res: result.res, swError: null };
      lastErr = result.err || "no response";
      if (attempt < maxAttempts - 1) await new Promise((r) => setTimeout(r, delayMs));
    }
    return { res: null, swError: lastErr };
  }

  async function getConfiguredServerAndToken() {
    return new Promise((resolve) => {
      try {
        chrome.storage.local.get(
          { serverUrl: "http://127.0.0.1:10014", bridgeToken: "" },
          (items) => resolve({
            serverUrl: (items && items.serverUrl) || "http://127.0.0.1:10014",
            bridgeToken: (items && items.bridgeToken) || ""
          })
        );
      } catch {
        resolve({ serverUrl: "http://127.0.0.1:10014", bridgeToken: "" });
      }
    });
  }

  async function probeDirectHttpPing() {
    const { serverUrl, bridgeToken } = await getConfiguredServerAndToken();
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 2000);
    try {
      const headers = bridgeToken ? { "X-Hyperfetch-Token": bridgeToken } : {};
      const resp = await fetch(`${serverUrl}/api/ping`, {
        cache: "no-store",
        headers,
        signal: ctrl.signal
      });
      clearTimeout(timer);
      if (!resp.ok) return { ok: false, error: `direct HTTP ${resp.status}` };
      const data = await resp.json();
      return data && data.ok ? { ok: true, error: null } : { ok: false, error: "direct invalid JSON" };
    } catch (e) {
      clearTimeout(timer);
      const errMsg = e && e.name === "AbortError"
        ? "direct timeout (>2000ms)"
        : (e && e.message ? e.message : String(e || "direct fetch failed"));
      return { ok: false, error: errMsg };
    }
  }

  function clearChildren(el) {
    while (el.firstChild) el.removeChild(el.firstChild);
  }

  async function refreshQueue() {
    const { res } = await sendMsg({ action: "getQueue" });
    clearChildren(queueList);
    if (!res || !res.ok || !Array.isArray(res.downloads)) {
      const d = document.createElement("div");
      d.className = "list-meta";
      d.textContent = (res && res.error) || "Queue unavailable (start Hyperfetch).";
      queueList.appendChild(d);
      return;
    }
    if (res.downloads.length === 0) {
      const d = document.createElement("div");
      d.className = "list-meta";
      d.textContent = "Queue is empty.";
      queueList.appendChild(d);
      return;
    }
    for (const item of res.downloads.slice(0, 12)) {
      const row = document.createElement("div");
      row.className = "list-item";
      const name = document.createElement("span");
      name.className = "list-name";
      name.textContent = item.FileName || item.Url || item.Id;
      const meta = document.createElement("span");
      meta.className = "list-meta";
      const pct = Number(item.ProgressPercent || 0).toFixed(0);
      meta.textContent = `${item.Status || ""} ${pct}%`;
      row.appendChild(name);
      row.appendChild(meta);
      if (item.Status !== "Completed" && item.Status !== "Verifying") {
        const btn = document.createElement("button");
        btn.className = "ghost mini";
        btn.textContent = item.Status === "Downloading" || item.Status === "Queued" ? "Pause" : "Resume";
        btn.addEventListener("click", async () => {
          await sendMsg({ action: "queueAction", id: item.Id, op: "toggle" });
          void refreshQueue();
        });
        row.appendChild(btn);
      }
      queueList.appendChild(row);
    }
  }

  async function refreshTabMedia() {
    chrome.tabs.query({ active: true, currentWindow: true }, async (tabs) => {
      void chrome.runtime.lastError;
      const tab = Array.isArray(tabs) && tabs[0] ? tabs[0] : null;
      const tabId = tab && typeof tab.id === "number" ? tab.id : -1;
      const { res } = await sendMsg({ action: "getTabMedia", tabId });
      const items = (res && Array.isArray(res.items)) ? res.items : [];
      mediaCountBadge.textContent = items.length > 0 ? `(${items.length})` : "";
      clearChildren(mediaList);
      if (items.length === 0) {
        const d = document.createElement("div");
        d.className = "list-meta";
        d.textContent = "No media captured in this tab yet.";
        mediaList.appendChild(d);
        return;
      }
      for (const m of items) {
        const row = document.createElement("div");
        row.className = "list-item";
        const label = document.createElement("span");
        label.className = "list-name";
        label.title = m.url;
        label.textContent = m.label || m.url;
        const btn = document.createElement("button");
        btn.className = "mini";
        btn.textContent = "Send";
        btn.addEventListener("click", async () => {
          btn.disabled = true;
          const r = await sendMsg({
            action: "manualDownload",
            url: m.url,
            tabId,
            tabUrl: tab && tab.url ? tab.url : "",
            referer: tab && tab.url ? tab.url : ""
          });
          btn.disabled = false;
          msg.textContent = r.res && r.res.ok ? "Media sent to Hyperfetch." : ((r.res && r.res.error) || "Failed.");
        });
        row.appendChild(label);
        row.appendChild(btn);
        mediaList.appendChild(row);
      }
    });
  }

  for (const tabBtn of document.querySelectorAll(".tab-btn")) {
    tabBtn.addEventListener("click", () => {
      for (const b of document.querySelectorAll(".tab-btn")) b.classList.remove("active");
      for (const p of document.querySelectorAll(".panel")) p.classList.remove("active");
      tabBtn.classList.add("active");
      const target = document.getElementById("panel-" + tabBtn.dataset.tab);
      if (target) target.classList.add("active");
      if (tabBtn.dataset.tab === "queue") void refreshQueue();
      if (tabBtn.dataset.tab === "media") void refreshTabMedia();
    });
  }

  (async () => {
    const { res, swError } = await sendCheckStatusWithRetry(3, 150);
    if (res) {
      chkEnabled.checked = Boolean(res.enabled);
      if (Array.isArray(res.extensions)) txtExts.value = res.extensions.join(" ");
      if (Array.isArray(res.excludedHosts)) {
        txtExcluded.value = res.excludedHosts.join(" ");
      } else if (res.remoteExcludedHosts) {
        txtExcluded.value = res.remoteExcludedHosts;
      }
    }

    let directPing = { ok: false, error: null };
    if (!res || (!res.httpAlive && !res.pingAlive)) {
      directPing = await probeDirectHttpPing();
    }

    statusDot.classList.remove("online", "offline");
    if ((res && (res.httpAlive || res.pingAlive)) || directPing.ok) {
      statusDot.classList.add("online");
      statusText.textContent = "connected";
    } else if (res && res.nativeAlive) {
      statusDot.classList.add("online");
      statusText.textContent = "host ready";
    } else {
      statusDot.classList.add("offline");
      statusText.textContent = res ? "Hyperfetch closed" : "no response";
      const parts = [];
      if (swError) parts.push(`SW: ${swError}`);
      if (res && res.httpError) parts.push(`HTTP: ${res.httpError}`);
      if (directPing.error) parts.push(`Direct: ${directPing.error}`);
      if (res && res.nativeError) parts.push(`Host: ${res.nativeError}`);
      if (parts.length > 0) msg.textContent = parts.join(" | ");
    }

    void refreshTabMedia();
    void refreshQueue();
    queueTimer = setInterval(() => {
      const qPanel = document.getElementById("panel-queue");
      if (qPanel && qPanel.classList.contains("active")) {
        void refreshQueue();
      }
    }, 1500);
  })();

  window.addEventListener("unload", () => {
    if (queueTimer) {
      clearInterval(queueTimer);
      queueTimer = null;
    }
  });

  chkEnabled.addEventListener("change", () => {
    chrome.storage.local.set({ enabled: chkEnabled.checked }, () => {
      msg.textContent = chrome.runtime.lastError
        ? ("Error: " + chrome.runtime.lastError.message)
        : (chkEnabled.checked ? "Capture enabled." : "Capture paused.");
    });
  });

  function dispatchManualUrl() {
    const url = txtUrl.value.trim();
    if (!url) return;
    if (!/^https?:\/\//i.test(url)) {
      msg.textContent = "Enter an http:// or https:// URL.";
      return;
    }
    btnSend.disabled = true;
    msg.textContent = "Dispatching...";
    chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
      void chrome.runtime.lastError;
      const activeTab = Array.isArray(tabs) && tabs.length > 0 ? tabs[0] : null;
      chrome.runtime.sendMessage(
        {
          action: "manualDownload",
          url,
          tabId: activeTab && typeof activeTab.id === "number" ? activeTab.id : -1,
          tabUrl: activeTab && activeTab.url ? activeTab.url : ""
        },
        (res) => {
          btnSend.disabled = false;
          const err = chrome.runtime.lastError;
          if (err) {
            msg.textContent = "Extension error: " + (err.message || "sendMessage failed");
            return;
          }
          if (res && res.ok) {
            msg.textContent = "Queued via " + res.transport + ".";
            txtUrl.value = "";
          } else {
            msg.textContent = (res && res.error) ? res.error : "Failed. Start Hyperfetch and try again.";
          }
        }
      );
    });
  }

  btnSend.addEventListener("click", dispatchManualUrl);
  txtUrl.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      dispatchManualUrl();
    }
  });

  btnSaveExts.addEventListener("click", () => {
    const seen = new Set();
    const list = [];
    for (const raw of txtExts.value.split(/[\s,;]+/)) {
      const item = raw.trim().toLowerCase().replace(/^\.+/, "");
      if (item && !seen.has(item)) { seen.add(item); list.push(item); }
    }
    chrome.storage.local.set({ extensions: list }, () => {
      msg.textContent = chrome.runtime.lastError
        ? ("Error: " + chrome.runtime.lastError.message)
        : ("Saved " + list.length + " file types.");
    });
  });

  btnSaveExcluded.addEventListener("click", () => {
    const seen = new Set();
    const list = [];
    for (const raw of txtExcluded.value.split(/[\s,;]+/)) {
      const item = raw.trim().toLowerCase();
      if (item && !seen.has(item)) { seen.add(item); list.push(item); }
    }
    chrome.storage.local.set({ excludedHosts: list }, () => {
      msg.textContent = chrome.runtime.lastError
        ? ("Error: " + chrome.runtime.lastError.message)
        : ("Saved " + list.length + " excluded hosts.");
    });
  });

  btnQueueStart.addEventListener("click", async () => {
    await sendMsg({ action: "queueAction", id: "", op: "startall" });
    void refreshQueue();
  });
  btnQueuePause.addEventListener("click", async () => {
    await sendMsg({ action: "queueAction", id: "", op: "pauseall" });
    void refreshQueue();
  });
  btnRefreshMedia.addEventListener("click", () => void refreshTabMedia());

  btnGrabLinks.addEventListener("click", () => {
    chrome.tabs.query({ active: true, currentWindow: true }, async (tabs) => {
      void chrome.runtime.lastError;
      const tab = Array.isArray(tabs) && tabs[0] ? tabs[0] : null;
      if (!tab || typeof tab.id !== "number") return;
      msg.textContent = "Scanning page links...";
      const { res } = await sendMsg({ action: "grabPageLinks", tabId: tab.id });
      clearChildren(grabList);
      const links = (res && Array.isArray(res.links)) ? res.links : [];
      if (links.length === 0) {
        const d = document.createElement("div");
        d.className = "list-meta";
        d.textContent = (res && res.error) || "No links found on page.";
        grabList.appendChild(d);
        msg.textContent = "";
        return;
      }
      for (const link of links) {
        const row = document.createElement("label");
        row.className = "list-item";
        row.style.cursor = "pointer";
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.checked = true;
        cb.dataset.url = link;
        const txt = document.createElement("span");
        txt.className = "list-name";
        txt.title = link;
        txt.textContent = link;
        row.appendChild(cb);
        row.appendChild(txt);
        grabList.appendChild(row);
      }
      msg.textContent = `Found ${links.length} links.`;
    });
  });

  btnQueueBatch.addEventListener("click", () => {
    const urls = Array.from(grabList.querySelectorAll('input[type="checkbox"]:checked'))
      .map((el) => el.dataset.url)
      .filter(Boolean);
    if (urls.length === 0) {
      msg.textContent = "Select links first.";
      return;
    }
    chrome.tabs.query({ active: true, currentWindow: true }, async (tabs) => {
      void chrome.runtime.lastError;
      const tab = Array.isArray(tabs) && tabs[0] ? tabs[0] : null;
      msg.textContent = `Queueing ${urls.length} URLs...`;
      const { res } = await sendMsg({
        action: "batchDownload",
        urls,
        referer: tab && tab.url ? tab.url : ""
      });
      msg.textContent = res && res.ok
        ? `Queued ${res.queued || urls.length} URLs (${res.transport}).`
        : ((res && res.error) || "Batch queue failed.");
    });
  });
});
