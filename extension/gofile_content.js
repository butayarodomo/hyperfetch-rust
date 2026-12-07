(() => {
  if (window.__hyperfetchGofileInjected) return;
  window.__hyperfetchGofileInjected = true;

  let lastContextTarget = null;
  let lastContextAt = 0;

  document.addEventListener(
    "contextmenu",
    (e) => {
      lastContextTarget = e.target;
      lastContextAt = Date.now();
    },
    true
  );

  function isVisible(el) {
    if (!el || el.disabled || el.hidden) return false;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return false;
    const style = window.getComputedStyle(el);
    return Boolean(style && style.display !== "none" && style.visibility !== "hidden" && style.opacity !== "0");
  }

  function isUsableResponsiveAction(el) {
    return Boolean(
      el &&
      !el.disabled &&
      !el.hidden &&
      !el.closest("[hidden], [aria-hidden='true'], template")
    );
  }

  function findRowDownloadButton(target) {
    if (!target || typeof target.closest !== "function") return null;
    const directBtn = target.closest('[data-action="download"]');
    if (directBtn && (isVisible(directBtn) || isUsableResponsiveAction(directBtn))) return directBtn;

    const container = target.closest("[data-id], [data-item-id], tr, li, .content_item, .file-item");
    if (container) {
      const btn = container.querySelector('[data-action="download"]');
      if (btn && (isVisible(btn) || isUsableResponsiveAction(btn))) return btn;
    }
    return null;
  }

  function collectVisibleDownloadButtons() {
    const selectors = [
      '#fm-file-preview [data-action="download"]',
      'button[data-action="download"]',
      '[data-action="download"]'
    ];
    const seen = new Set();
    const out = [];
    for (const sel of selectors) {
      const nodes = document.querySelectorAll(sel);
      for (const el of nodes) {
        if (!seen.has(el) && isVisible(el)) {
          seen.add(el);
          out.push(el);
        }
      }
      if (out.length > 0) break;
    }

    if (out.length > 0) return out;

    for (const sel of selectors) {
      const nodes = document.querySelectorAll(sel);
      for (const el of nodes) {
        if (!seen.has(el) && isUsableResponsiveAction(el)) {
          seen.add(el);
          out.push(el);
        }
      }
      if (out.length > 0) return out;
    }

    const fallbackButtons = document.querySelectorAll("button, a[role='button']");
    for (const el of fallbackButtons) {
      if (!isVisible(el)) continue;
      const text = (el.textContent || "").trim().toLowerCase();
      const label = (el.getAttribute("aria-label") || el.getAttribute("title") || "").trim().toLowerCase();
      if (text === "download" || label === "download") {
        out.push(el);
      }
    }
    return out;
  }

  function findDirectDownloadLink() {
    const links = document.querySelectorAll('a[href*="/download/"]');
    const visible = new Set();
    for (const a of links) {
      const href = a.href || "";
      if (href.startsWith("https://") && isVisible(a)) {
        visible.add(href);
        if (visible.size > 1) return "";
      }
    }
    return visible.size === 1 ? visible.values().next().value : "";
  }

  chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
    if (!msg || msg.action !== "hyperfetch_gofile_capture") return false;

    if (Date.now() - lastContextAt < 30000 && lastContextTarget) {
      const targetBtn = findRowDownloadButton(lastContextTarget);
      if (targetBtn) {
        targetBtn.click();
        sendResponse({ ok: true, triggered: "click", count: 1 });
        return false;
      }
    }

    const directUrl = findDirectDownloadLink();
    if (directUrl) {
      sendResponse({ ok: true, directUrl });
      return false;
    }

    const buttons = collectVisibleDownloadButtons();
    if (buttons.length === 1) {
      buttons[0].click();
      sendResponse({ ok: true, triggered: "click", count: 1 });
      return false;
    }

    if (buttons.length > 1) {
      sendResponse({ ok: false, reason: "multiple_files", count: buttons.length });
      return false;
    }

    sendResponse({ ok: false, reason: "no_button" });
    return false;
  });
})();
