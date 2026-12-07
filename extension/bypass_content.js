(() => {
  if (window.__hyperfetchBypassInstalled) return;
  window.__hyperfetchBypassInstalled = true;

  document.addEventListener(
    "click",
    (ev) => {
      if (!ev.altKey) return;
      const target = ev.target;
      if (!target || typeof target.closest !== "function") return;
      const anchor = target.closest("a[href]");
      if (!anchor || !anchor.href) return;
      const href = anchor.href;
      if (!href.startsWith("http://") && !href.startsWith("https://")) return;
      try {
        chrome.runtime.sendMessage({ action: "altBypass", url: href }, () => {
          void chrome.runtime.lastError;
        });
      } catch {}
    },
    true
  );
})();
