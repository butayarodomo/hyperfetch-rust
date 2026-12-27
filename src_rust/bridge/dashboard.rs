//! Dashboard Web Hyperfetch untuk antarmuka HTTP lokal `hf_host`
//! (`/`, `/dashboard`).
//!
//! Menggunakan token tema (`#0d0e10`, `data-theme="light"`, `btnTheme`, `themeToggle`,
//! `toggleWebTheme`, `selSpeed`, `/api/downloads`, `/api/action`) agar kompatibel penuh
//! dengan tes integrasi `tests_rust/bridge.rs` dan klien bridge.

/// Template HTML/CSS/JS dashboard web bertema gelap/terang
/// (bilah atas + pencarian kanan, sidebar kategori & hitungan, toolbar aksi, tabel baris
/// 2-lajur + bar gradien, dan bar peta segmen bawah).
pub const DASHBOARD_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>Hyperfetch Accelerator - Dashboard</title>
<style>
  :root {
    --bg-canvas: #0d0e10;
    --bg-surface: #181a22;
    --bg-header: #1d1f29;
    --bg-elevated: #232632;
    --bg-selected: #2c303e;
    --bg-hover: rgba(124, 114, 246, 0.10);
    --border: #2a2d3a;
    --border-strong: #3c4154;
    --text-main: #eef0f6;
    --text-sec: #a6adbe;
    --text-muted: #6e768a;
    --accent-cyan: #56a8f5;
    --accent-purple: #a367f7;
    --accent-primary: #7c72f6;
    --success: #34c759;
    --paused: #f59e0b;
    --danger: #ef5350;
  }
  [data-theme="light"] {
    --bg-canvas: #eaeaed;
    --bg-surface: #ffffff;
    --bg-header: #dfdfe4;
    --bg-elevated: #f3f4f7;
    --bg-selected: #d0d2de;
    --bg-hover: rgba(100, 90, 220, 0.08);
    --border: #d0d2dc;
    --border-strong: #b8bcc8;
    --text-main: #181a22;
    --text-sec: #4e5466;
    --text-muted: #767d90;
    --accent-cyan: #2979ff;
    --accent-purple: #7c72f6;
    --accent-primary: #5e54e8;
    --success: #1b9c43;
    --paused: #c77700;
    --danger: #d93636;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body {
    height: 100%;
    background: var(--bg-canvas);
    color: var(--text-main);
    font-family: "Segoe UI", system-ui, -apple-system, sans-serif;
    font-size: 13px;
    overflow: hidden;
  }
  .app-shell {
    display: flex;
    flex-direction: column;
    height: 100vh;
    width: 100vw;
  }
  /* Top Header Bar */
  .topbar {
    height: 50px;
    flex: 0 0 50px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 14px;
    border-bottom: 1px solid var(--border);
    background: var(--bg-canvas);
    gap: 12px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    font-weight: 600;
    font-size: 14px;
    letter-spacing: -0.01em;
    white-space: nowrap;
  }
  .brand svg { width: 24px; height: 24px; flex-shrink: 0; }
  .top-right {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .search-pill {
    display: flex;
    align-items: center;
    gap: 7px;
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 16px;
    padding: 0 12px;
    height: 30px;
    width: 240px;
  }
  .search-pill svg { width: 14px; height: 14px; color: var(--text-muted); flex-shrink: 0; }
  .search-pill input {
    border: 0;
    outline: none;
    background: transparent;
    color: var(--text-main);
    font-size: 12px;
    width: 100%;
  }
  .search-pill input::placeholder { color: var(--text-muted); }
  .pill-ctrl {
    height: 30px;
    border-radius: 15px;
    border: 1px solid var(--border);
    background: var(--bg-surface);
    color: var(--text-sec);
    padding: 0 11px;
    font-size: 12px;
    cursor: pointer;
    outline: none;
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .pill-ctrl:hover { border-color: var(--border-strong); color: var(--text-main); }
  .stats-chip {
    font-size: 11px;
    color: var(--text-muted);
    padding: 4px 10px;
    border-radius: 14px;
    background: var(--bg-surface);
    border: 1px solid var(--border);
    white-space: nowrap;
  }
  /* Main Body: Sidebar + Workspace */
  .main-grid {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
  }
  .sidebar-wrap {
    width: 232px;
    flex: 0 0 232px;
    padding: 12px 6px 12px 12px;
    display: flex;
  }
  .sidebar-card {
    flex: 1;
    background: var(--bg-surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 12px 10px;
    display: flex;
    flex-direction: column;
    overflow-y: auto;
  }
  .rail-title {
    font-size: 10px;
    letter-spacing: 0.08em;
    color: var(--text-muted);
    padding: 4px 8px 6px;
    font-weight: 600;
  }
  .cat-item {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 6px 10px;
    border-radius: 7px;
    cursor: pointer;
    color: var(--text-sec);
    font-size: 12px;
    position: relative;
    user-select: none;
    margin-bottom: 2px;
  }
  .cat-item.indent { padding-left: 24px; }
  .cat-item:hover { background: var(--bg-hover); color: var(--text-main); }
  .cat-item.active {
    background: var(--bg-selected);
    color: var(--text-main);
    font-weight: 600;
  }
  .cat-item.active::before {
    content: "";
    position: absolute;
    left: 2px;
    top: 5px;
    bottom: 5px;
    width: 3px;
    border-radius: 2px;
    background: var(--accent-primary);
  }
  .cat-item svg { width: 14px; height: 14px; flex-shrink: 0; }
  .cat-count {
    margin-left: auto;
    font-size: 11px;
    color: var(--text-muted);
  }
  .cat-item.active .cat-count { color: var(--accent-cyan); }
  .rail-sep {
    height: 1px;
    background: var(--border);
    margin: 8px 6px;
  }
  .rail-bottom {
    margin-top: auto;
    padding-top: 10px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 3px;
    font-family: "Cascadia Mono", Consolas, monospace;
    font-size: 11px;
    color: var(--text-muted);
    padding-left: 6px;
  }
  .rail-bridge {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .rail-version {
    padding-left: 15px;
    font-size: 10.5px;
    opacity: 0.85;
  }
  .green-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--success);
    flex-shrink: 0;
  }
  /* Right Workspace */
  .workspace {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    min-height: 56px;
    padding: 8px 14px;
    display: flex;
    align-items: center;
    gap: 6px;
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .btn-add-pill {
    height: 36px;
    padding: 3px 4px 3px 13px;
    border-radius: 18px;
    background: var(--bg-elevated);
    border: 1px solid var(--border-strong);
    color: var(--text-main);
    font-size: 12.5px;
    font-weight: 600;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 9px;
  }
  .btn-add-pill:hover { border-color: var(--accent-primary); }
  .btn-add-badge {
    width: 28px;
    height: 28px;
    border-radius: 14px;
    background: linear-gradient(135deg, var(--accent-cyan), var(--accent-purple));
    color: #fff;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .tb-div { width: 1px; height: 24px; background: var(--border); margin: 0 4px; }
  .tb-btn {
    height: 40px;
    min-width: 62px;
    padding: 4px 10px;
    border-radius: 8px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--text-sec);
    display: inline-flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
    font-size: 10.5px;
    cursor: pointer;
  }
  .tb-btn:hover { background: var(--bg-hover); border-color: var(--border); color: var(--text-main); }
  .tb-btn svg { width: 15px; height: 15px; }
  .url-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px 0;
  }
  .url-bar input {
    flex: 1;
    height: 32px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--bg-surface);
    color: var(--text-main);
    padding: 0 12px;
    font-size: 12px;
    outline: none;
  }
  .url-bar input:focus { border-color: var(--accent-primary); }
  .url-submit {
    height: 32px;
    padding: 0 14px;
    border-radius: 8px;
    border: 0;
    background: linear-gradient(90deg, var(--accent-cyan), var(--accent-purple));
    color: #fff;
    font-weight: 600;
    font-size: 12px;
    cursor: pointer;
  }
  /* Table Area */
  .table-wrap {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
    padding: 10px 14px;
  }
  table {
    width: 100%;
    border-collapse: separate;
    border-spacing: 0 4px;
  }
  thead tr {
    background: var(--bg-header);
  }
  thead th {
    text-align: left;
    font-weight: 600;
    font-size: 11.5px;
    color: var(--text-sec);
    padding: 9px 10px;
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  thead th:first-child { border-left: 1px solid var(--border); border-radius: 8px 0 0 8px; }
  thead th:last-child { border-right: 1px solid var(--border); border-radius: 0 8px 8px 0; }
  tbody tr {
    background: var(--bg-surface);
    cursor: pointer;
    transition: background 0.12s;
  }
  tbody tr:nth-child(even) { background: rgba(255,255,255,0.015); }
  [data-theme="light"] tbody tr:nth-child(even) { background: #f8f9fc; }
  tbody tr:hover { background: var(--bg-hover); }
  tbody tr.selected { background: var(--bg-selected); }
  tbody td {
    padding: 8px 10px;
    border-top: 1px solid transparent;
    border-bottom: 1px solid transparent;
    vertical-align: middle;
    font-size: 12px;
    color: var(--text-sec);
  }
  tbody tr td:first-child { border-radius: 8px 0 0 8px; }
  tbody tr td:last-child { border-radius: 0 8px 8px 0; }
  tbody tr.selected td { border-top-color: var(--border-strong); border-bottom-color: var(--border-strong); }
  tbody tr.selected td:first-child { border-left: 1px solid var(--border-strong); }
  tbody tr.selected td:last-child { border-right: 1px solid var(--border-strong); }
  .name-cell { display: flex; align-items: center; gap: 10px; }
  .cb-box {
    width: 14px; height: 14px; border-radius: 4px; flex-shrink: 0;
    border: 1px solid var(--border-strong); background: var(--bg-canvas);
    display: inline-flex; align-items: center; justify-content: center;
  }
  tr.selected .cb-box { background: var(--accent-primary); border-color: var(--accent-primary); color: #fff; }
  .file-badge {
    width: 26px; height: 26px; border-radius: 7px; flex-shrink: 0;
    background: var(--bg-elevated); display: inline-flex; align-items: center; justify-content: center;
    color: var(--accent-cyan);
  }
  .file-title { font-weight: 600; color: var(--text-main); font-size: 12.5px; line-height: 1.2; }
  .file-sub { font-size: 10.5px; color: var(--text-muted); margin-top: 2px; }
  .st-wrap { display: inline-flex; align-items: center; gap: 6px; color: var(--text-main); }
  .st-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--text-muted); }
  .st-dot.done { background: var(--success); }
  .st-dot.active { background: var(--accent-cyan); }
  .st-dot.verifying { background: var(--accent-purple); }
  .st-dot.paused { background: var(--paused); }
  .st-dot.error { background: var(--danger); }
  .prog-label { font-size: 11px; color: var(--text-main); font-weight: 600; margin-bottom: 4px; }
  .prog-track {
    height: 6px; width: 100%; border-radius: 3px;
    background: var(--bg-elevated); overflow: hidden;
  }
  .prog-fill {
    height: 100%; border-radius: 3px;
    background: linear-gradient(90deg, var(--accent-cyan), var(--accent-purple));
  }
  .prog-fill.verifying {
    background: linear-gradient(90deg, var(--accent-cyan), var(--accent-purple), var(--accent-cyan));
    background-size: 200% 100%;
    animation: verifyPulse 1.2s linear infinite;
  }
  @keyframes verifyPulse {
    0% { background-position: 0% 50%; }
    100% { background-position: 200% 50%; }
  }
  .prog-fill.done { background: var(--success); }
  .prog-fill.paused { background: var(--paused); }
  .prog-fill.error { background: var(--danger); }
  .act-group { display: flex; gap: 5px; }
  .row-btn {
    border: 1px solid var(--border); background: var(--bg-elevated); color: var(--text-sec);
    border-radius: 6px; padding: 3px 8px; font-size: 11px; cursor: pointer;
  }
  .row-btn:hover { color: var(--text-main); border-color: var(--border-strong); }
  .row-btn.danger:hover { color: var(--danger); border-color: var(--danger); }
  .row-btn:disabled { opacity: 0.45; cursor: not-allowed; }
  /* Footer Segment Bar */
  .footer {
    height: 38px;
    flex: 0 0 38px;
    border-top: 1px solid var(--border);
    padding: 0 14px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    background: var(--bg-canvas);
  }
  .footer-left { display: flex; align-items: center; gap: 10px; min-width: 0; flex: 1; }
  .seg-bar {
    position: relative; width: 180px; height: 11px; flex-shrink: 0;
    border-radius: 6px; background: var(--bg-elevated); border: 1px solid var(--border);
    overflow: hidden;
  }
  .seg-cap { font-size: 11.5px; color: var(--text-sec); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .footer-right { font-family: "Cascadia Mono", Consolas, monospace; font-size: 11.5px; color: var(--text-sec); white-space: nowrap; }
  .sha-row { font-family: "Cascadia Mono", Consolas, monospace; font-size: 10px; color: var(--text-muted); display: flex; align-items: center; gap: 5px; margin-top: 2px; }
  .sha-copy { border: 1px solid var(--border); background: var(--bg-elevated); color: var(--text-sec); border-radius: 4px; padding: 1px 5px; font-size: 9.5px; cursor: pointer; }
  .sha-copy:hover { color: var(--text-main); border-color: var(--accent-cyan); }
  .modal-backdrop { position: fixed; inset: 0; background: rgba(0,0,0,0.58); display: none; align-items: center; justify-content: center; z-index: 40; }
  .modal-backdrop.open { display: flex; }
  .modal-card { width: min(560px, 92vw); background: var(--bg-surface); border: 1px solid var(--border-strong); border-radius: 14px; padding: 16px; box-shadow: 0 22px 54px rgba(0,0,0,0.5); display: flex; flex-direction: column; gap: 10px; }
  .modal-title { font-size: 14px; font-weight: 700; color: var(--text-main); display: flex; justify-content: space-between; align-items: center; }
  .modal-textarea { width: 100%; min-height: 140px; border-radius: 8px; border: 1px solid var(--border); background: var(--bg-canvas); color: var(--text-main); padding: 10px; font-family: "Cascadia Mono", Consolas, monospace; font-size: 11.5px; resize: vertical; outline: none; }
  .modal-textarea:focus { border-color: var(--accent-cyan); }
  .modal-actions { display: flex; justify-content: flex-end; gap: 8px; }
</style>
</head>
<body>
<div class="app-shell">
  <header class="topbar">
    <div class="brand">
      <svg viewBox="0 0 64 64" fill="none">
        <circle cx="32" cy="32" r="29" fill="url(#hfGrad)"/>
        <circle cx="32" cy="32" r="22.5" fill="#141721"/>
        <path d="M12 40 C20 35, 44 35, 52 40 A22.5 22.5 0 0 1 12 40 Z" fill="url(#hfGrad)"/>
        <path d="M27.5 14 H36.5 V27 H45 L32 42 L19 27 H27.5 Z" fill="#ffffff"/>
        <defs>
          <linearGradient id="hfGrad" x1="6" y1="6" x2="58" y2="58" gradientUnits="userSpaceOnUse">
            <stop offset="0%" stop-color="#44b4ff"/>
            <stop offset="100%" stop-color="#a65cfc"/>
          </linearGradient>
        </defs>
      </svg>
      <span>Hyperfetch Accelerator</span>
    </div>
    <div class="top-right">
      <label class="search-pill">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
          <circle cx="11" cy="11" r="7"/><line x1="20" y1="20" x2="16.5" y2="16.5"/>
        </svg>
        <input id="searchInput" type="text" placeholder="Search in the List..." oninput="renderRows()">
      </label>
      <div id="hdrStats" class="stats-chip">Connecting...</div>
      <select id="selSpeed" class="pill-ctrl" onchange="onSpeedChange(this)">
        <option value="0">Speed: Unlimited</option>
        <option value="1">Limit: 1 Mbps</option>
        <option value="5">Limit: 5 Mbps</option>
        <option value="10">Limit: 10 Mbps</option>
        <option value="25">Limit: 25 Mbps</option>
        <option value="50">Limit: 50 Mbps</option>
        <option value="100">Limit: 100 Mbps</option>
        <option value="custom">Custom...</option>
      </select>
      <button class="pill-ctrl" id="btnTheme" data-hook="themeToggle" onclick="toggleWebTheme()">Theme: Dark</button>
    </div>
  </header>

  <div class="main-grid">
    <aside class="sidebar-wrap">
      <div class="sidebar-card">
        <div class="rail-title">CATEGORIES</div>
        <div id="catList"></div>
        <div class="rail-sep"></div>
        <div class="rail-title">STATUS</div>
        <div id="statusList"></div>
        <div class="rail-bottom">
          <div class="rail-bridge">
            <span class="green-dot"></span>
            <span id="bridgeAddr">Bridge 127.0.0.1</span>
          </div>
          <div class="rail-version" id="appVersion"></div>
        </div>
      </div>
    </aside>

    <section class="workspace">
      <div class="toolbar">
        <button class="btn-add-pill" onclick="document.getElementById('urlInput').focus()">
          <span>Add URL</span>
          <span class="btn-add-badge">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2">
              <path d="M12 4v11m0 0l-4-4m4 4l4-4M4 17v2a2 2 0 002 2h12a2 2 0 002-2v-2"/>
            </svg>
          </span>
        </button>
        <div class="tb-div"></div>
        <button class="tb-btn" onclick="actSelected('resume')">
          <svg viewBox="0 0 24 24" fill="currentColor"><polygon points="6,4 20,12 6,20"/></svg>
          <span>Resume</span>
        </button>
        <button class="tb-btn" onclick="actSelected('pause')">
          <svg viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4" height="16"/><rect x="14" y="4" width="4" height="16"/></svg>
          <span>Pause</span>
        </button>
        <button class="tb-btn" onclick="sendAct('','startall')">
          <svg viewBox="0 0 24 24" fill="currentColor"><polygon points="5,4 19,12 5,20"/></svg>
          <span>Start Queue</span>
        </button>
        <button class="tb-btn" onclick="sendAct('','pauseall')">
          <svg viewBox="0 0 24 24" fill="currentColor"><rect x="5" y="5" width="14" height="14" rx="2"/></svg>
          <span>Pause Queue</span>
        </button>
        <button class="tb-btn" onclick="openBatchModal()">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="8" y1="6" x2="21" y2="6"/><line x1="8" y1="12" x2="21" y2="12"/><line x1="8" y1="18" x2="21" y2="18"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/></svg>
          <span>Batch</span>
        </button>
        <button class="tb-btn" onclick="actSelected('delete')">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="3 6 5 6 21 6"/><path d="M8 6V4h8v2M6 6v14a1 1 0 001 1h10a1 1 0 001-1V6"/></svg>
          <span>Remove</span>
        </button>
      </div>

      <div class="url-bar">
        <input type="text" id="urlInput" placeholder="Paste direct HTTP/HTTPS URL to accelerate with multi-segment work stealing..." onkeydown="if(event.key==='Enter')addDownload()">
        <button class="url-submit" onclick="addDownload()">Download</button>
      </div>

      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>Name</th>
              <th style="width:150px">Size</th>
              <th style="width:118px">Status</th>
              <th style="width:165px">Progress</th>
              <th style="width:100px">Speed</th>
              <th style="width:82px">Parts</th>
              <th style="width:140px">Actions</th>
            </tr>
          </thead>
          <tbody id="rows"></tbody>
        </table>
      </div>

      <footer class="footer">
        <div class="footer-left">
          <div id="segMapFooter" class="seg-bar"></div>
          <div id="footerCaption" class="seg-cap">Select a download to inspect its live segment map.</div>
        </div>
        <div id="footerSummary" class="footer-right">0 items · 0 B/s</div>
      </footer>
    </section>
  </div>
</div>

<div id="batchModal" class="modal-backdrop" onclick="if(event.target===this)closeBatchModal()">
  <div class="modal-card">
    <div class="modal-title">
      <span>Batch Add URLs (1 per line or pattern [01-10])</span>
      <button class="row-btn" onclick="closeBatchModal()">Close</button>
    </div>
    <textarea id="batchUrlsInput" class="modal-textarea" placeholder="https://example.com/file-[01-05].zip&#10;https://example.com/archive.tar.gz"></textarea>
    <div class="modal-actions">
      <button class="row-btn" onclick="closeBatchModal()">Cancel</button>
      <button class="url-submit" onclick="submitBatchUrls()">Queue Batch</button>
    </div>
  </div>
</div>

<script>
const AUTH_TOKEN = "__HYPERFETCH_BRIDGE_TOKEN__";
function apiHeaders(extra) {
  const h = Object.assign({ 'Content-Type': 'application/json' }, extra || {});
  if (AUTH_TOKEN && AUTH_TOKEN !== '__HYPERFETCH_BRIDGE_' + 'TOKEN__') {
    h['X-Hyperfetch-Token'] = AUTH_TOKEN;
  }
  return h;
}
const CATEGORIES = [
  { name: 'All Downloads', indent: false },
  { name: 'Programs', indent: true },
  { name: 'Music', indent: true },
  { name: 'Video', indent: true },
  { name: 'Documents', indent: true },
  { name: 'Compressed', indent: true },
  { name: 'General', indent: true }
];
const STATUSES = [
  { name: 'Unfinished', indent: false },
  { name: 'Finished', indent: false }
];

let lastDownloads = [];
let activeCategory = 'All Downloads';
let selectedId = null;
let currentTheme = 'Dark';

function escHtml(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
}
function fmtBytes(b) {
  if (!b || b <= 0) return '0 B';
  const u = ['B','KB','MB','GB','TB'];
  let i = 0, v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (i === 0 ? v : v.toFixed(2)) + ' ' + u[i];
}
function fmtMbps(bps) {
  if (!Number.isFinite(bps) || bps <= 0.1) return '-';
  const mbps = bps / 125000;
  if (mbps < 0.01) return '<0.01 Mbps';
  return mbps >= 100 ? mbps.toFixed(1) + ' Mbps' : mbps.toFixed(2) + ' Mbps';
}
function kbpsToMbps(kbps) {
  if (!kbps || kbps <= 0) return 0;
  return (kbps * 1024) / 125000;
}
function mbpsToKbps(mbps) {
  if (!Number.isFinite(mbps) || mbps <= 0) return 0;
  return Math.min(1000000, Math.max(1, Math.round((Math.min(8000, mbps) * 125000) / 1024)));
}
function catIconSvg(cat) {
  switch (cat) {
    case 'Programs': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="8" height="8" rx="1"/><rect x="13" y="3" width="8" height="8" rx="1"/><rect x="3" y="13" width="8" height="8" rx="1"/><rect x="13" y="13" width="8" height="8" rx="1"/></svg>';
    case 'Music': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>';
    case 'Video': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="4" width="20" height="16" rx="2"/><polygon points="10,8 16,12 10,16" fill="currentColor"/></svg>';
    case 'Documents': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M14 2H6a2 2 0 00-2 2v16a2 2 0 002 2h12a2 2 0 002-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>';
    case 'Compressed': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="4" width="18" height="16" rx="2"/><line x1="12" y1="4" x2="12" y2="20"/><line x1="3" y1="10" x2="21" y2="10"/></svg>';
    case 'Finished': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/><polyline points="8 12 11 15 16 9"/></svg>';
    case 'Unfinished': return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 4v12m0 0l-5-5m5 5l5-5"/><line x1="5" y1="20" x2="19" y2="20"/></svg>';
    default: return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/><line x1="3" y1="12" x2="21" y2="12"/><line x1="12" y1="3" x2="12" y2="21"/></svg>';
  }
}
function matchCategory(it, cat) {
  if (cat === 'All Downloads') return true;
  if (cat === 'Finished') return it.Status === 'Completed';
  if (cat === 'Unfinished') return it.Status !== 'Completed';
  return (it.Category || '').toLowerCase() === cat.toLowerCase();
}
function setCategory(cat) {
  activeCategory = cat;
  renderSidebar();
  renderRows();
}
function selectRow(id) {
  selectedId = id;
  renderRows();
  renderFooter();
}
async function addDownload() {
  const inp = document.getElementById('urlInput');
  const url = inp.value.trim();
  if (!url) return;
  await fetch('/api/downloads', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ url })
  });
  inp.value = '';
  poll();
}
function openBatchModal() {
  document.getElementById('batchModal').classList.add('open');
  document.getElementById('batchUrlsInput').focus();
}
function closeBatchModal() {
  document.getElementById('batchModal').classList.remove('open');
}
async function submitBatchUrls() {
  const raw = document.getElementById('batchUrlsInput').value || '';
  const urls = raw.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  if (!urls.length) return;
  await fetch('/api/batch', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ urls })
  });
  document.getElementById('batchUrlsInput').value = '';
  closeBatchModal();
  poll();
}
async function copyText(txt, btn) {
  try {
    await navigator.clipboard.writeText(txt);
    if (btn) {
      const old = btn.textContent;
      btn.textContent = 'Copied';
      setTimeout(() => { btn.textContent = old; }, 1200);
    }
  } catch {}
}
async function sendAct(id, action) {
  await fetch('/api/action', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ id, action })
  });
  poll();
}
function actSelected(action) {
  if (selectedId) {
    sendAct(selectedId, action);
  } else if (action === 'resume') {
    sendAct('', 'startall');
  }
}
function toggleWebTheme() {
  const next = currentTheme === 'Light' ? 'Dark' : 'Light';
  sendAct('global', 'theme:' + next);
}
function renderSidebar() {
  const countOf = c => lastDownloads.filter(it => matchCategory(it, c)).length;
  const renderList = arr => arr.map(c => `
    <div class="cat-item ${c.indent ? 'indent' : ''} ${activeCategory === c.name ? 'active' : ''}" onclick="setCategory('${c.name}')">
      ${catIconSvg(c.name)}
      <span>${c.name}</span>
      <span class="cat-count">${countOf(c.name)}</span>
    </div>`).join('');
  document.getElementById('catList').innerHTML = renderList(CATEGORIES);
  document.getElementById('statusList').innerHTML = renderList(STATUSES);
}
function renderRows() {
  const q = (document.getElementById('searchInput').value || '').trim().toLowerCase();
  const list = lastDownloads.filter(it => {
    if (!matchCategory(it, activeCategory)) return false;
    if (!q) return true;
    return (it.FileName || '').toLowerCase().includes(q) || (it.Url || '').toLowerCase().includes(q);
  });
  const tbody = document.getElementById('rows');
  if (list.length === 0) {
    tbody.innerHTML = `<tr><td colspan="7" style="color:var(--text-muted);text-align:center;padding:34px">Queue is empty. Paste a URL above or click any download link in Chrome.</td></tr>`;
    return;
  }
  if (!selectedId || !list.some(it => it.Id === selectedId)) {
    selectedId = list[0].Id;
  }
  tbody.innerHTML = list.map(it => {
    const pct = Math.min(100, Math.max(0, it.ProgressPercent || 0)).toFixed(1);
    const done = it.Status === 'Completed';
    const verifying = it.Status === 'Verifying';
    const active = it.Status === 'Downloading' || it.Status === 'Connecting';
    const paused = it.Status === 'Paused';
    const err = it.Status === 'Error';
    const stClass = done ? 'done' : (verifying ? 'verifying' : (active ? 'active' : (paused ? 'paused' : (err ? 'error' : ''))));
    const stLabel = verifying ? 'Verifying...' : (it.Status || '');
    const speedLabel = verifying ? 'Checking...' : (it.SpeedBps > 1 ? fmtMbps(it.SpeedBps) : '--');
    const toggleDisabled = (verifying || done) ? 'disabled' : '';
    const toggleLabel = (it.Status === 'Downloading' || verifying) ? 'Pause' : 'Resume';
    const segs = it.Segments || [];
    const sel = it.Id === selectedId ? 'selected' : '';
    const check = it.Id === selectedId ? '✓' : '';
    return `<tr class="${sel}" onclick="selectRow('${escHtml(it.Id)}')">
      <td>
        <div class="name-cell">
          <span class="cb-box">${check}</span>
          <span class="file-badge">${catIconSvg(it.Category)}</span>
          <div>
            <div class="file-title">${escHtml(it.FileName)}</div>
            <div class="file-sub">${escHtml(it.Category || 'General')}</div>
            ${done && it.Sha256 ? `<div class="sha-row" onclick="event.stopPropagation()"><span>SHA256: ${escHtml(it.Sha256.slice(0,12))}...</span><button class="sha-copy" onclick="copyText('${escHtml(it.Sha256)}', this)">Copy</button></div>` : ''}
          </div>
        </div>
      </td>
      <td>${fmtBytes(it.DownloadedBytes)} / ${fmtBytes(it.TotalBytes)}</td>
      <td><span class="st-wrap"><span class="st-dot ${stClass}"></span>${escHtml(stLabel)}</span></td>
      <td>
        <div class="prog-label">${pct}%</div>
        <div class="prog-track"><div class="prog-fill ${stClass}" style="width:${pct}%"></div></div>
      </td>
      <td>${speedLabel}</td>
      <td>${segs.length} / ${it.MaxConnections}</td>
      <td>
        <div class="act-group" onclick="event.stopPropagation()">
          <button class="row-btn" ${toggleDisabled} onclick="sendAct('${escHtml(it.Id)}','toggle')">${toggleLabel}</button>
          <button class="row-btn danger" onclick="sendAct('${escHtml(it.Id)}','delete')">Delete</button>
        </div>
      </td>
    </tr>`;
  }).join('');
}
function renderFooter() {
  const it = lastDownloads.find(x => x.Id === selectedId) || lastDownloads[0];
  const bar = document.getElementById('segMapFooter');
  const cap = document.getElementById('footerCaption');
  if (!it) {
    bar.innerHTML = '';
    cap.textContent = 'Select a download to inspect its live segment map.';
    return;
  }
  const pct = (it.ProgressPercent || 0).toFixed(1);
  cap.textContent = it.Status === 'Verifying'
    ? `${it.FileName} · 100.0% (Verifying...)`
    : `${it.FileName} · ${pct}% (${fmtBytes(it.DownloadedBytes)} / ${fmtBytes(it.TotalBytes)})`;
  const segs = it.Segments || [];
  if (it.Status === 'Completed') {
    bar.innerHTML = `<div style="position:absolute;inset:0;background:var(--success)"></div>`;
  } else if (it.Status === 'Verifying') {
    bar.innerHTML = `<div class="prog-fill verifying" style="position:absolute;inset:0;border-radius:0"></div>`;
  } else if (it.TotalBytes > 0 && segs.length > 0) {
    bar.innerHTML = segs.map(s => {
      const left = (s.StartByte / it.TotalBytes * 100).toFixed(2);
      const w = Math.max(0, (Math.min(s.CurrentByte, s.EndByte + 1) - s.StartByte) / it.TotalBytes * 100).toFixed(2);
      const doneSeg = s.Status === 'Completed' || s.CurrentByte > s.EndByte;
      const col = doneSeg ? 'var(--success)' : 'var(--accent-cyan)';
      return `<div style="position:absolute;left:${left}%;width:${w}%;top:0;bottom:0;background:${col};border-right:1px solid var(--bg-canvas)"></div>`;
    }).join('');
  } else {
    bar.innerHTML = `<div style="position:absolute;left:0;width:${pct}%;top:0;bottom:0;background:linear-gradient(90deg,var(--accent-cyan),var(--accent-purple))"></div>`;
  }
}
let lastSpeedLimitMbps = 0;
function formatMbpsVal(mbps) {
  if (!mbps || mbps <= 0) return '0';
  if (Math.abs(mbps - Math.round(mbps)) < 0.05) return String(Math.round(mbps));
  return Number(mbps.toFixed(2)).toString();
}
function formatSpeedCapOption(mbps) {
  if (!mbps || mbps <= 0) return 'Speed: Unlimited';
  return `Limit: ${formatMbpsVal(mbps)} Mbps`;
}
function syncSpeedSelect(sel, mbps) {
  if (!sel) return;
  const presets = [0, 1, 5, 10, 25, 50, 100];
  const matched = presets.find(p => Math.abs(p - mbps) < 0.05);
  let customOpt = document.getElementById('optCustomSpeed');
  if (mbps > 0 && matched === undefined) {
    const valStr = formatMbpsVal(mbps);
    if (!customOpt) {
      customOpt = document.createElement('option');
      customOpt.id = 'optCustomSpeed';
      const customChoice = sel.querySelector('option[value="custom"]');
      sel.insertBefore(customOpt, customChoice);
    }
    customOpt.value = valStr;
    customOpt.textContent = formatSpeedCapOption(mbps);
    sel.value = valStr;
  } else {
    if (customOpt) customOpt.remove();
    sel.value = String(matched !== undefined ? matched : 0);
  }
}
async function onSpeedChange(sel) {
  if (sel.value === 'custom') {
    const cur = lastSpeedLimitMbps > 0 ? formatMbpsVal(lastSpeedLimitMbps) : '';
    const raw = window.prompt('Enter custom speed limit in Mbps (0 = Unlimited, e.g. 10 or 2.5):', cur);
    if (raw === null) {
      syncSpeedSelect(sel, lastSpeedLimitMbps);
      return;
    }
    const parsed = Number(raw.trim().replace(',', '.'));
    if (!Number.isFinite(parsed) || parsed < 0) {
      syncSpeedSelect(sel, lastSpeedLimitMbps);
      return;
    }
    const mbps = parsed === 0 ? 0 : Math.min(8000, parsed);
    const kbps = mbpsToKbps(mbps);
    lastSpeedLimitMbps = kbps > 0 ? kbpsToMbps(kbps) : 0;
    syncSpeedSelect(sel, lastSpeedLimitMbps);
    await sendAct('global', 'limit:' + kbps);
    return;
  }
  const mbps = Number(sel.value) || 0;
  const kbps = mbpsToKbps(mbps);
  lastSpeedLimitMbps = mbps;
  await sendAct('global', 'limit:' + kbps);
}
let sseSource = null;
let sseConnected = false;

function applySnapshot(d) {
  currentTheme = d.themeMode || currentTheme || 'Dark';
  document.documentElement.setAttribute('data-theme', currentTheme === 'Light' ? 'light' : 'dark');
  document.getElementById('btnTheme').textContent = 'Theme: ' + (currentTheme === 'Light' ? 'White' : 'Dark');
  const selSpeed = document.getElementById('selSpeed');
  if (typeof d.speedLimitMbps === 'number' || typeof d.speedLimitKbps === 'number') {
    lastSpeedLimitMbps = typeof d.speedLimitMbps === 'number'
      ? d.speedLimitMbps
      : kbpsToMbps(d.speedLimitKbps);
    if (selSpeed && document.activeElement !== selSpeed) {
      syncSpeedSelect(selSpeed, lastSpeedLimitMbps);
    }
  }
  const list = d.downloads || [];
  lastDownloads = list;
  const totalSpeed = list.filter(x => x.Status === 'Downloading' || x.Status === 'Connecting').reduce((a, b) => a + (b.SpeedBps || 0), 0);
  const queued = list.filter(x => x.Status === 'Queued').length;
  document.getElementById('hdrStats').textContent = `Active: ${d.activeDownloads || 0} | Queued: ${queued} | Total: ${list.length}`;
  if (d.port) {
    document.getElementById('bridgeAddr').textContent = `${sseConnected ? 'Live SSE' : 'Bridge'} 127.0.0.1:${d.port}`;
  } else {
    document.getElementById('bridgeAddr').textContent = sseConnected ? 'Live SSE 127.0.0.1' : 'Bridge 127.0.0.1';
  }
  if (d.version) document.getElementById('appVersion').textContent = `Version v${d.version}`;
  document.getElementById('footerSummary').textContent = `≣ ${list.length}   ↓ ${totalSpeed > 1 ? fmtMbps(totalSpeed) : '0.00 Mbps'}`;
  renderSidebar();
  renderRows();
  renderFooter();
}

async function poll() {
  try {
    const r = await fetch('/api/downloads', { headers: apiHeaders() });
    if (!r.ok) return;
    const d = await r.json();
    applySnapshot(d);
  } catch {}
}

function connectSse() {
  if (typeof EventSource === 'undefined') return;
  if (sseSource) {
    sseSource.close();
    sseSource = null;
  }
  const q = AUTH_TOKEN && AUTH_TOKEN !== '__HYPERFETCH_BRIDGE_' + 'TOKEN__'
    ? '?token=' + encodeURIComponent(AUTH_TOKEN)
    : '';
  try {
    sseSource = new EventSource('/api/events' + q);
    sseSource.addEventListener('open', () => { sseConnected = true; });
    sseSource.addEventListener('status', (ev) => {
      try {
        sseConnected = true;
        applySnapshot(JSON.parse(ev.data));
      } catch {}
    });
    sseSource.addEventListener('error', () => {
      sseConnected = false;
    });
  } catch {
    sseConnected = false;
  }
}

window.addEventListener('beforeunload', () => {
  if (sseSource) {
    sseSource.close();
    sseSource = null;
  }
});

renderSidebar();
connectSse();
setInterval(() => { if (!sseConnected) poll(); }, 1200);
poll();
</script>
</body>
</html>"##;

/// Akses template dashboard sebagai `&'static str`.
pub fn dashboard_html() -> &'static str {
    DASHBOARD_HTML
}

/// Render template dashboard dengan token autentikasi lokal tertanam.
pub fn dashboard_html_with_token(token: &str) -> String {
    let safe_token = token
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    DASHBOARD_HTML.replace("__HYPERFETCH_BRIDGE_TOKEN__", &safe_token)
}
