/// Embedded offline-ready HTML/CSS/JS frontend for U-Lang Studio.
/// The backend replaces `__UL_STUDIO_TOKEN__` with a per-session loopback token.
pub fn studio_index_html() -> &'static str {
    INDEX_HTML
}

const INDEX_HTML: &str = r####"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>U-Lang Studio</title>
<style>
:root {
  --bg: #f6f7f9;
  --bg-elevated: #ffffff;
  --bg-panel: #fbfcfd;
  --bg-subtle: #eef0f4;
  --bg-hover: #e6eaf0;
  --bg-editor: #ffffff;
  --bg-gutter: #f8f9fb;
  --border: #d9dee7;
  --border-subtle: #e7ebf1;
  --text: #161b26;
  --text-muted: #586274;
  --text-subtle: #7e889b;
  --accent: #4f46e5;
  --accent-hover: #4338ca;
  --accent-soft: #eef2ff;
  --accent-text: #ffffff;
  --run: #059669;
  --run-hover: #047857;
  --run-soft: #ecfdf5;
  --ok: #059669;
  --ok-bg: #ecfdf5;
  --ok-border: #a7f3d0;
  --warn: #b45309;
  --warn-bg: #fffbeb;
  --warn-border: #fde68a;
  --err: #dc2626;
  --err-bg: #fef2f2;
  --err-border: #fecaca;
  --info: #2563eb;
  --info-bg: #eff6ff;
  --diff-add-bg: #e6ffec;
  --diff-add-fg: #116329;
  --diff-del-bg: #ffebe9;
  --diff-del-fg: #a40e26;
  --diff-hunk-bg: #eef2ff;
  --diff-hunk-fg: #3730a3;
  --shadow: 0 8px 24px rgba(15, 23, 42, 0.12);
  --radius: 8px;
  --radius-sm: 6px;
  --syn-kw: #7c3aed;
  --syn-type: #0284c7;
  --syn-fn: #2563eb;
  --syn-str: #059669;
  --syn-num: #b45309;
  --syn-comment: #6b7280;
  --syn-attr: #c026d3;
  --syn-punct: #475569;
  --editor-selection: rgba(79, 70, 229, 0.22);
  --bp-red: #dc2626;
  --debug: #c2410c;
  --debug-hover: #9a3412;
  --font-sans: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  --font-mono: ui-monospace, "Cascadia Code", "JetBrains Mono", "SFMono-Regular", Menlo, Monaco, Consolas, "Liberation Mono", monospace;
}

@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #0e1116;
    --bg-elevated: #161b22;
    --bg-panel: #13171f;
    --bg-subtle: #1c222c;
    --bg-hover: #252c38;
    --bg-editor: #0d1117;
    --bg-gutter: #10151c;
    --border: #2a313e;
    --border-subtle: #1f2530;
    --text: #e6edf3;
    --text-muted: #98a3b3;
    --text-subtle: #6e7a8d;
    --accent: #6366f1;
    --accent-hover: #818cf8;
    --accent-soft: rgba(99, 102, 241, 0.18);
    --accent-text: #ffffff;
    --run: #10b981;
    --run-hover: #34d399;
    --run-soft: rgba(16, 185, 129, 0.16);
    --ok: #34d399;
    --ok-bg: rgba(16, 185, 129, 0.14);
    --ok-border: rgba(52, 211, 153, 0.35);
    --warn: #fbbf24;
    --warn-bg: rgba(245, 158, 11, 0.14);
    --warn-border: rgba(251, 191, 36, 0.35);
    --err: #f87171;
    --err-bg: rgba(248, 113, 113, 0.14);
    --err-border: rgba(248, 113, 113, 0.35);
    --info: #60a5fa;
    --info-bg: rgba(96, 165, 250, 0.14);
    --diff-add-bg: rgba(46, 160, 67, 0.18);
    --diff-add-fg: #7ee787;
    --diff-del-bg: rgba(248, 81, 73, 0.18);
    --diff-del-fg: #ffa198;
    --diff-hunk-bg: rgba(99, 102, 241, 0.16);
    --diff-hunk-fg: #a5b4fc;
    --syn-kw: #c084fc;
    --syn-type: #38bdf8;
    --syn-fn: #60a5fa;
    --syn-str: #34d399;
    --syn-num: #fbbf24;
    --syn-comment: #8b949e;
    --syn-attr: #e879f9;
    --syn-punct: #94a3b8;
    --editor-selection: rgba(99, 102, 241, 0.35);
    --bp-red: #ef4444;
    --debug: #d97706;
    --debug-hover: #b45309;
    --shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
  }
}

:root[data-theme="dark"] {
  --bg: #0e1116;
  --bg-elevated: #161b22;
  --bg-panel: #13171f;
  --bg-subtle: #1c222c;
  --bg-hover: #252c38;
  --bg-editor: #0d1117;
  --bg-gutter: #10151c;
  --border: #2a313e;
  --border-subtle: #1f2530;
  --text: #e6edf3;
  --text-muted: #98a3b3;
  --text-subtle: #6e7a8d;
  --accent: #6366f1;
  --accent-hover: #818cf8;
  --accent-soft: rgba(99, 102, 241, 0.18);
  --accent-text: #ffffff;
  --run: #10b981;
  --run-hover: #34d399;
  --run-soft: rgba(16, 185, 129, 0.16);
  --ok: #34d399;
  --ok-bg: rgba(16, 185, 129, 0.14);
  --ok-border: rgba(52, 211, 153, 0.35);
  --warn: #fbbf24;
  --warn-bg: rgba(245, 158, 11, 0.14);
  --warn-border: rgba(251, 191, 36, 0.35);
  --err: #f87171;
  --err-bg: rgba(248, 113, 113, 0.14);
  --err-border: rgba(248, 113, 113, 0.35);
  --info: #60a5fa;
  --info-bg: rgba(96, 165, 250, 0.14);
  --diff-add-bg: rgba(46, 160, 67, 0.18);
  --diff-add-fg: #7ee787;
  --diff-del-bg: rgba(248, 81, 73, 0.18);
  --diff-del-fg: #ffa198;
  --diff-hunk-bg: rgba(99, 102, 241, 0.16);
  --diff-hunk-fg: #a5b4fc;
  --syn-kw: #c084fc;
  --syn-type: #38bdf8;
  --syn-fn: #60a5fa;
  --syn-str: #34d399;
  --syn-num: #fbbf24;
  --syn-comment: #8b949e;
  --syn-attr: #e879f9;
  --syn-punct: #94a3b8;
  --editor-selection: rgba(99, 102, 241, 0.35);
  --bp-red: #ef4444;
  --debug: #d97706;
  --debug-hover: #b45309;
  --shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
}

*, *::before, *::after {
  box-sizing: border-box;
}

html, body {
  height: 100%;
  margin: 0;
  padding: 0;
  background: var(--bg);
  color: var(--text);
  font-family: var(--font-sans);
  font-size: 13px;
  line-height: 1.45;
  overflow: hidden;
  -webkit-font-smoothing: antialiased;
}

button, input, select, textarea {
  font: inherit;
  color: inherit;
}

button:focus-visible, input:focus-visible, select:focus-visible, textarea:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 1px;
}

.app {
  display: flex;
  flex-direction: column;
  height: 100vh;
  width: 100vw;
  overflow: hidden;
}

/* Top bar */
.topbar {
  height: 50px;
  min-height: 50px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 0 12px;
  background: var(--bg-elevated);
  border-bottom: 1px solid var(--border);
  z-index: 20;
}

.topbar-left, .topbar-center, .topbar-right {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.brand {
  display: flex;
  align-items: center;
  gap: 8px;
  font-weight: 700;
  font-size: 14px;
  letter-spacing: -0.015em;
  white-space: nowrap;
}

.brand-mark {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  display: grid;
  place-items: center;
  background: linear-gradient(135deg, #4f46e5, #06b6d4);
  color: #fff;
  box-shadow: 0 2px 6px rgba(79, 70, 229, 0.3);
  flex-shrink: 0;
}

.project-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 3px 9px;
  border-radius: 999px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
  color: var(--text-muted);
  font-size: 12px;
  max-width: 210px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.mode-switch {
  display: inline-flex;
  padding: 2px;
  background: var(--bg-subtle);
  border: 1px solid var(--border);
  border-radius: 999px;
  gap: 2px;
}

.mode-btn {
  border: 0;
  background: transparent;
  color: var(--text-muted);
  padding: 3px 12px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: background 0.14s ease, color 0.14s ease, box-shadow 0.14s ease;
}

.mode-btn:hover {
  color: var(--text);
}

.mode-btn.active {
  background: var(--bg-elevated);
  color: var(--accent);
  box-shadow: 0 1px 3px rgba(15, 23, 42, 0.12);
}

.target-select {
  height: 30px;
  padding: 0 8px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border);
  background: var(--bg-panel);
  color: var(--text);
  font-size: 12px;
  font-weight: 500;
  cursor: pointer;
}

.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 30px;
  padding: 0 11px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border);
  background: var(--bg-panel);
  color: var(--text);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
  transition: background 0.12s ease, border-color 0.12s ease, opacity 0.12s ease, transform 0.06s ease;
}

.btn:hover:not(:disabled) {
  background: var(--bg-hover);
  border-color: var(--text-subtle);
}

.btn:active:not(:disabled) {
  transform: translateY(1px);
}

.btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.btn-sm {
  height: 25px;
  padding: 0 8px;
  font-size: 11.5px;
}

.btn-icon {
  width: 28px;
  height: 28px;
  padding: 0;
}

.btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--accent-text);
}

.btn-primary:hover:not(:disabled) {
  background: var(--accent-hover);
  border-color: var(--accent-hover);
}

.btn-run {
  background: var(--run);
  border-color: var(--run);
  color: #ffffff;
}

.btn-run:hover:not(:disabled) {
  background: var(--run-hover);
  border-color: var(--run-hover);
}

.btn-debug {
  background: var(--debug);
  border-color: var(--debug);
  color: #ffffff;
}

.btn-debug:hover:not(:disabled) {
  background: var(--debug-hover);
  border-color: var(--debug-hover);
}

.btn-ghost {
  background: transparent;
  border-color: transparent;
  color: var(--text-muted);
}

.btn-ghost:hover:not(:disabled) {
  background: var(--bg-subtle);
  border-color: transparent;
  color: var(--text);
}

.btn-ai {
  background: var(--accent-soft);
  border-color: rgba(99, 102, 241, 0.35);
  color: var(--accent);
}

.btn-ai:hover:not(:disabled) {
  background: rgba(99, 102, 241, 0.25);
  border-color: var(--accent);
}

/* Main Workspace Grid */
.workspace {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: 248px minmax(0, 1fr) 316px;
  background: var(--border);
  gap: 1px;
  overflow: hidden;
}

body[data-mode="simple"] .workspace {
  grid-template-columns: 236px minmax(0, 1fr) 292px;
}

body[data-mode="simple"] .pro-only {
  display: none !important;
}

body[data-mode="pro"] .simple-only {
  display: none !important;
}

.panel {
  background: var(--bg-panel);
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

/* Left Sidebar */
.sidebar {
  overflow-y: auto;
  padding-bottom: 12px;
}

.section {
  border-bottom: 1px solid var(--border-subtle);
}

.section-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 9px 12px 7px;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--text-muted);
}

.section-actions {
  display: flex;
  align-items: center;
  gap: 4px;
}

.file-filter-wrap {
  padding: 0 10px 6px;
}

.text-input {
  width: 100%;
  height: 27px;
  padding: 0 8px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border);
  background: var(--bg-elevated);
  color: var(--text);
  font-size: 12px;
}

.text-input::placeholder {
  color: var(--text-subtle);
}

.file-list {
  display: flex;
  flex-direction: column;
  gap: 1px;
  padding: 0 6px 8px;
}

.file-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  width: 100%;
  border: 0;
  background: transparent;
  padding: 5px 8px;
  border-radius: var(--radius-sm);
  cursor: pointer;
  text-align: left;
  font-size: 12.5px;
  color: var(--text-muted);
  transition: background 0.1s ease, color 0.1s ease;
}

.file-item:hover {
  background: var(--bg-subtle);
  color: var(--text);
}

.file-item.active {
  background: var(--accent-soft);
  color: var(--accent);
  font-weight: 600;
}

.file-item-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--font-mono);
  font-size: 12px;
}

.dirty-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--warn);
  flex-shrink: 0;
}

.template-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 4px 10px 10px;
}

.template-card {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 2px;
  width: 100%;
  padding: 8px 10px;
  border-radius: var(--radius);
  border: 1px solid var(--border);
  background: var(--bg-elevated);
  cursor: pointer;
  text-align: left;
  transition: border-color 0.14s ease, background 0.14s ease, transform 0.08s ease;
}

.template-card:hover {
  border-color: var(--accent);
  background: var(--accent-soft);
}

.template-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  width: 100%;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--text);
}

.template-desc {
  font-size: 11px;
  color: var(--text-muted);
}

.template-chip {
  font-family: var(--font-mono);
  font-size: 10px;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--bg-subtle);
  color: var(--text-muted);
}

details.side-details {
  border-bottom: 1px solid var(--border-subtle);
}

details.side-details > summary {
  list-style: none;
  cursor: pointer;
  padding: 8px 12px;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--text-muted);
  display: flex;
  align-items: center;
  justify-content: space-between;
  user-select: none;
}

details.side-details > summary::-webkit-details-marker {
  display: none;
}

details.side-details > summary::after {
  content: "+";
  font-weight: 700;
  font-size: 13px;
  color: var(--text-subtle);
}

details.side-details[open] > summary::after {
  content: "−";
}

.badge-list {
  display: flex;
  flex-direction: column;
  gap: 5px;
  padding: 0 10px 10px;
}

.status-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 5px 7px;
  border-radius: var(--radius-sm);
  background: var(--bg-elevated);
  border: 1px solid var(--border-subtle);
  font-size: 11.5px;
}

.status-row-name {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.pill {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 1px 7px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 600;
  white-space: nowrap;
  flex-shrink: 0;
}

.pill-ok {
  background: var(--ok-bg);
  color: var(--ok);
  border: 1px solid var(--ok-border);
}

.pill-warn {
  background: var(--warn-bg);
  color: var(--warn);
  border: 1px solid var(--warn-border);
}

.pill-err {
  background: var(--err-bg);
  color: var(--err);
  border: 1px solid var(--err-border);
}

.pill-info {
  background: var(--info-bg);
  color: var(--info);
  border: 1px solid rgba(96, 165, 250, 0.35);
}

.pill-muted {
  background: var(--bg-subtle);
  color: var(--text-muted);
  border: 1px solid var(--border);
}

.security-note {
  margin: 0 10px 10px;
  padding: 7px 9px;
  border-radius: var(--radius-sm);
  background: var(--bg-subtle);
  border: 1px dashed var(--border);
  font-size: 11px;
  color: var(--text-muted);
  line-height: 1.4;
}

/* Outline list */
.outline-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 0 8px 10px;
  max-height: 220px;
  overflow-y: auto;
}

.outline-item {
  display: grid;
  grid-template-columns: auto 1fr auto;
  align-items: center;
  gap: 6px;
  width: 100%;
  border: 0;
  background: transparent;
  padding: 4px 6px;
  border-radius: var(--radius-sm);
  cursor: pointer;
  text-align: left;
  font-size: 12px;
  color: var(--text);
  transition: background 0.1s ease, color 0.1s ease;
}

.outline-item:hover {
  background: var(--accent-soft);
  color: var(--accent);
}

.outline-kind {
  font-family: var(--font-mono);
  font-size: 9.5px;
  font-weight: 700;
  padding: 1px 4px;
  border-radius: 4px;
  background: var(--bg-subtle);
  color: var(--text-muted);
  text-transform: lowercase;
}

.outline-kind-fn { background: var(--info-bg); color: var(--info); }
.outline-kind-struct, .outline-kind-enum, .outline-kind-trait { background: var(--accent-soft); color: var(--accent); }
.outline-kind-const { background: var(--warn-bg); color: var(--warn); }
.outline-kind-actor { background: var(--ok-bg); color: var(--ok); }

.outline-name {
  font-family: var(--font-mono);
  font-size: 11.5px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.outline-line {
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: var(--text-subtle);
}

/* Center column: Editor/Preview/Diff + Bottom panel */
.center-col {
  display: grid;
  grid-template-rows: minmax(220px, 1fr) 232px;
  gap: 1px;
  background: var(--border);
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

.pane {
  display: flex;
  flex-direction: column;
  background: var(--bg-elevated);
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

.tabbar {
  height: 36px;
  min-height: 36px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 8px 0 6px;
  background: var(--bg-panel);
  border-bottom: 1px solid var(--border);
  gap: 8px;
}

.tabs {
  display: flex;
  align-items: center;
  gap: 2px;
  min-width: 0;
  overflow-x: auto;
}

.tab {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  padding: 0 11px;
  border: 0;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text-muted);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
  transition: background 0.12s ease, color 0.12s ease;
}

.tab:hover {
  background: var(--bg-subtle);
  color: var(--text);
}

.tab.active {
  background: var(--accent-soft);
  color: var(--accent);
}

.tab-count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 17px;
  height: 17px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--bg-subtle);
  color: var(--text-muted);
  font-size: 10.5px;
  font-weight: 700;
}

.tab-count.err {
  background: var(--err-bg);
  color: var(--err);
}

.tab-count.warn {
  background: var(--warn-bg);
  color: var(--warn);
}

.tab-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.tab-panel {
  flex: 1;
  min-height: 0;
  display: none;
  flex-direction: column;
  overflow: hidden;
  position: relative;
}

.tab-panel.active {
  display: flex;
}

/* Editor */
.editor-shell {
  flex: 1;
  min-height: 0;
  display: flex;
  background: var(--bg-editor);
  overflow: hidden;
  position: relative;
}

.gutter {
  width: 56px;
  min-width: 56px;
  background: var(--bg-gutter);
  border-right: 1px solid var(--border-subtle);
  color: var(--text-subtle);
  font-family: var(--font-mono);
  font-size: 13px;
  line-height: 20px;
  padding: 12px 0;
  user-select: none;
  overflow: hidden;
  flex-shrink: 0;
}

.gutter-line {
  height: 20px;
  line-height: 20px;
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 5px;
  padding: 0 8px 0 6px;
  cursor: pointer;
}

.gutter-line:hover {
  background: var(--bg-subtle);
  color: var(--text);
}

.bp-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: transparent;
  flex-shrink: 0;
  transition: background 0.1s ease, transform 0.1s ease;
}

.gutter-line:hover .bp-dot {
  background: rgba(220, 38, 38, 0.3);
}

.gutter-line.has-bp .bp-dot {
  background: var(--bp-red);
  box-shadow: 0 0 0 1px rgba(220, 38, 38, 0.25);
}

.gutter-line.has-bp .line-num {
  color: var(--text);
  font-weight: 600;
}

.editor-stage {
  position: relative;
  flex: 1;
  min-width: 0;
  height: 100%;
  overflow: hidden;
  background: var(--bg-editor);
}

.code-highlight,
.code-editor {
  margin: 0;
  border: 0;
  padding: 12px 14px;
  font-family: var(--font-mono);
  font-size: 13px;
  line-height: 20px;
  letter-spacing: normal;
  word-spacing: normal;
  font-variant-ligatures: none;
  tab-size: 4;
  white-space: pre;
  box-sizing: border-box;
}

.code-highlight {
  position: absolute;
  inset: 0;
  overflow: hidden;
  pointer-events: none;
  color: var(--text);
  background: transparent;
  z-index: 0;
}

.code-editor {
  position: relative;
  z-index: 1;
  width: 100%;
  height: 100%;
  outline: none;
  resize: none;
  background: transparent;
  color: transparent;
  -webkit-text-fill-color: transparent;
  caret-color: var(--text);
  overflow: auto;
}

.code-editor::selection {
  background: var(--editor-selection);
  color: transparent;
  -webkit-text-fill-color: transparent;
}

.code-editor:focus-visible {
  outline: none;
}

/* Syntax tokens */
.tok-kw { color: var(--syn-kw); font-weight: 600; }
.tok-type { color: var(--syn-type); }
.tok-fn { color: var(--syn-fn); }
.tok-str { color: var(--syn-str); }
.tok-num { color: var(--syn-num); }
.tok-comment { color: var(--syn-comment); font-style: italic; }
.tok-attr { color: var(--syn-attr); }
.tok-punct { color: var(--syn-punct); }

/* Autocomplete popup */
.ac-popup {
  position: absolute;
  z-index: 40;
  min-width: 240px;
  max-width: 380px;
  max-height: 220px;
  overflow-y: auto;
  background: var(--bg-elevated);
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  box-shadow: var(--shadow);
  padding: 4px;
  display: flex;
  flex-direction: column;
  gap: 1px;
}

.ac-item {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  gap: 8px;
  width: 100%;
  border: 0;
  background: transparent;
  color: var(--text);
  padding: 5px 8px;
  border-radius: 4px;
  cursor: pointer;
  text-align: left;
  font-size: 12px;
}

.ac-item:hover,
.ac-item.selected {
  background: var(--accent-soft);
  color: var(--accent);
}

.ac-label {
  font-family: var(--font-mono);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ac-detail {
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: var(--text-subtle);
  max-width: 140px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Hover info card */
.hover-card {
  position: absolute;
  z-index: 45;
  min-width: 240px;
  max-width: 440px;
  max-height: 240px;
  overflow-y: auto;
  background: var(--bg-elevated);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  box-shadow: var(--shadow);
  padding: 9px 11px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.hover-card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.hover-symbol {
  font-family: var(--font-mono);
  font-size: 12px;
  font-weight: 700;
  color: var(--accent);
}

.hover-sig {
  margin: 0;
  padding: 5px 7px;
  border-radius: 4px;
  background: var(--bg-subtle);
  font-family: var(--font-mono);
  font-size: 11.5px;
  color: var(--text);
  white-space: pre-wrap;
  word-break: break-word;
}

.hover-doc {
  font-size: 12px;
  color: var(--text-muted);
  white-space: pre-wrap;
  word-break: break-word;
  line-height: 1.45;
}

.dap-status-subhead {
  padding: 4px 12px 4px;
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  color: var(--text-subtle);
}

.editor-empty {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 24px;
  background: var(--bg-editor);
  color: var(--text-muted);
  text-align: center;
}

.editor-empty.hidden {
  display: none;
}

.editor-empty h3 {
  margin: 0;
  font-size: 15px;
  color: var(--text);
}

.editor-empty p {
  margin: 0;
  max-width: 360px;
  font-size: 12.5px;
}

.quick-row {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 8px;
  margin-top: 4px;
}

/* Preview */
.preview-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 6px 10px;
  background: var(--bg-panel);
  border-bottom: 1px solid var(--border-subtle);
  font-size: 11.5px;
}

.preview-url {
  font-family: var(--font-mono);
  color: var(--text-muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.preview-frame {
  flex: 1;
  width: 100%;
  border: 0;
  background: #ffffff;
}

.preview-empty {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 24px;
  text-align: center;
  color: var(--text-muted);
}

/* Diff viewer */
.diff-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
  padding: 8px 12px;
  background: var(--bg-panel);
  border-bottom: 1px solid var(--border-subtle);
}

.diff-body {
  flex: 1;
  overflow: auto;
  background: var(--bg-editor);
  font-family: var(--font-mono);
  font-size: 12px;
  line-height: 1.5;
  padding: 8px 0;
}

.diff-line {
  padding: 0 12px;
  white-space: pre-wrap;
  word-break: break-word;
  border-left: 3px solid transparent;
}

.diff-add {
  background: var(--diff-add-bg);
  color: var(--diff-add-fg);
  border-left-color: var(--ok);
}

.diff-del {
  background: var(--diff-del-bg);
  color: var(--diff-del-fg);
  border-left-color: var(--err);
}

.diff-hunk {
  background: var(--diff-hunk-bg);
  color: var(--diff-hunk-fg);
  font-weight: 600;
  margin-top: 4px;
}

.diff-meta {
  color: var(--text-subtle);
  font-weight: 600;
}

/* Bottom panel contents */
.console-out {
  flex: 1;
  margin: 0;
  padding: 10px 12px;
  overflow: auto;
  font-family: var(--font-mono);
  font-size: 12px;
  line-height: 1.5;
  background: var(--bg-editor);
  color: var(--text);
  white-space: pre-wrap;
  word-break: break-word;
}

.console-err {
  color: var(--err);
}

.console-meta {
  color: var(--text-subtle);
}

.problems-list {
  flex: 1;
  overflow: auto;
  padding: 6px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  background: var(--bg-editor);
}

.problem-item {
  display: grid;
  grid-template-columns: auto 1fr auto;
  align-items: start;
  gap: 8px;
  padding: 7px 10px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border-subtle);
  background: var(--bg-panel);
  cursor: pointer;
  text-align: left;
  width: 100%;
  transition: border-color 0.12s ease, background 0.12s ease;
}

.problem-item:hover {
  border-color: var(--accent);
  background: var(--accent-soft);
}

.problem-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.problem-explain-btn {
  height: 22px;
  padding: 0 7px;
  font-size: 11px;
}

.explain-modal {
  width: 540px;
  max-width: 92vw;
}

.explain-section-label {
  font-size: 11px;
  font-weight: 700;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--text-muted);
  margin: 10px 0 4px;
}

.modal-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 10px;
}

.modal-field label {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--text-muted);
}

.problem-msg {
  font-size: 12.5px;
  color: var(--text);
  word-break: break-word;
}

.problem-help {
  margin-top: 2px;
  font-size: 11.5px;
  color: var(--text-muted);
}

.problem-loc {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--text-subtle);
  white-space: nowrap;
}

.empty-state {
  padding: 20px 14px;
  color: var(--text-muted);
  font-size: 12.5px;
  text-align: center;
}

.package-box {
  flex: 1;
  overflow: auto;
  padding: 10px 12px;
  background: var(--bg-editor);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.pkg-kv {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
  font-size: 12px;
}

.mono-chip {
  font-family: var(--font-mono);
  font-size: 11.5px;
  padding: 2px 7px;
  border-radius: 4px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
  color: var(--text);
}

/* Right panel: AI Copilot */
.copilot-header {
  padding: 10px 12px;
  border-bottom: 1px solid var(--border-subtle);
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.copilot-title-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.copilot-title {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 700;
}

.copilot-meta {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  font-size: 11px;
  color: var(--text-muted);
}

.copilot-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.copilot-card {
  padding: 9px 10px;
  border-radius: var(--radius);
  border: 1px solid var(--border-subtle);
  background: var(--bg-elevated);
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.copilot-card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  font-size: 11.5px;
  font-weight: 700;
  color: var(--text-muted);
}

.copilot-text {
  font-size: 12px;
  color: var(--text);
  white-space: pre-wrap;
  word-break: break-word;
  line-height: 1.5;
}

.copilot-code {
  margin: 0;
  padding: 8px 9px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border-subtle);
  background: var(--bg-editor);
  font-family: var(--font-mono);
  font-size: 11.5px;
  line-height: 1.45;
  overflow-x: auto;
  white-space: pre;
}

.copilot-composer {
  padding: 10px 12px;
  border-top: 1px solid var(--border);
  background: var(--bg-elevated);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.prompt-input {
  width: 100%;
  min-height: 68px;
  max-height: 150px;
  resize: vertical;
  padding: 8px 9px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border);
  background: var(--bg-panel);
  color: var(--text);
  font-size: 12px;
  line-height: 1.45;
}

.copilot-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px;
}

/* Status bar */
.statusbar {
  height: 24px;
  min-height: 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 10px;
  background: var(--bg-elevated);
  border-top: 1px solid var(--border);
  font-size: 11px;
  color: var(--text-muted);
  gap: 12px;
}

.status-group {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
  white-space: nowrap;
}

.status-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--ok);
  display: inline-block;
  margin-right: 4px;
}

.status-dot.busy {
  background: var(--accent);
  animation: pulse 0.9s infinite ease-in-out;
}

.status-dot.err {
  background: var(--err);
}

@keyframes pulse {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.35; }
}

/* Native dialog */
dialog.modal {
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 16px;
  background: var(--bg-elevated);
  color: var(--text);
  box-shadow: var(--shadow);
  min-width: 320px;
  max-width: 92vw;
}

dialog.modal::backdrop {
  background: rgba(15, 23, 42, 0.45);
}

.modal h3 {
  margin: 0 0 6px;
  font-size: 14px;
}

.modal p {
  margin: 0 0 12px;
  font-size: 12px;
  color: var(--text-muted);
}

.modal-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 14px;
}

/* Toast */
.toast-wrap {
  position: fixed;
  right: 14px;
  bottom: 34px;
  display: flex;
  flex-direction: column;
  gap: 6px;
  z-index: 60;
  pointer-events: none;
}

.toast {
  padding: 8px 12px;
  border-radius: var(--radius-sm);
  background: var(--bg-elevated);
  color: var(--text);
  border: 1px solid var(--border);
  box-shadow: var(--shadow);
  font-size: 12px;
  font-weight: 500;
  max-width: 320px;
}

.toast.ok {
  border-color: var(--ok-border);
  background: var(--ok-bg);
  color: var(--ok);
}

.toast.err {
  border-color: var(--err-border);
  background: var(--err-bg);
  color: var(--err);
}

.hidden {
  display: none !important;
}

/* Scrollbars */
::-webkit-scrollbar {
  width: 9px;
  height: 9px;
}

::-webkit-scrollbar-track {
  background: transparent;
}

::-webkit-scrollbar-thumb {
  background: var(--border);
  border-radius: 999px;
  border: 2px solid transparent;
  background-clip: content-box;
}

::-webkit-scrollbar-thumb:hover {
  background: var(--text-subtle);
  background-clip: content-box;
}

@media (max-width: 1040px) {
  .workspace {
    grid-template-columns: 205px minmax(0, 1fr) 265px;
  }
  .project-chip {
    display: none;
  }
}

@media (max-width: 820px) {
  .workspace {
    grid-template-columns: 1fr;
    grid-template-rows: 170px minmax(260px, 1fr) 230px;
    overflow-y: auto;
  }
  .topbar {
    flex-wrap: wrap;
    height: auto;
    padding: 8px 10px;
  }
}
</style>
</head>
<body data-mode="simple">
<div class="app">
  <header class="topbar">
    <div class="topbar-left">
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round">
            <path d="M6 4v9a6 6 0 0 0 12 0V4"/>
            <path d="M9 19h6"/>
          </svg>
        </span>
        <span>U-Lang Studio</span>
      </div>
      <span id="project-name" class="project-chip" title="Workspace">Workspace</span>
    </div>

    <div class="topbar-center">
      <div class="mode-switch" role="group" aria-label="Workspace mode">
        <button id="mode-simple" class="mode-btn active" type="button" aria-pressed="true">Simple</button>
        <button id="mode-pro" class="mode-btn" type="button" aria-pressed="false">Pro</button>
      </div>
    </div>

    <div class="topbar-right">
      <select id="target-select" class="target-select" aria-label="Package target">
        <option value="web">web (WASM)</option>
        <option value="android-apk">android-apk</option>
        <option value="windows">windows</option>
        <option value="linux-x86_64">linux-x86_64</option>
        <option value="linux-aarch64">linux-aarch64</option>
        <option value="linux-riscv64">linux-riscv64</option>
        <option value="rv32e-no-alloc">rv32e-no-alloc</option>
      </select>
      <button id="btn-check" class="btn" type="button" title="Check & Lint current file">Check</button>
      <button id="btn-fmt" class="btn" type="button" title="Format current file">Format</button>
      <button id="btn-run" class="btn btn-run" type="button" title="Run current file (Ctrl+Enter)">Run</button>
      <button id="btn-debug" class="btn btn-debug pro-only" type="button" title="Debug with breakpoints (DAP)">Debug</button>
      <button id="btn-package" class="btn btn-primary" type="button" title="Package for selected target">Package</button>
      <button id="btn-theme" class="btn btn-icon btn-ghost" type="button" title="Toggle light / dark theme" aria-label="Toggle theme">
        <svg id="theme-icon" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
          <circle cx="12" cy="12" r="4"/>
          <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/>
        </svg>
      </button>
    </div>
  </header>

  <main class="workspace">
    <!-- Left Sidebar -->
    <aside class="panel sidebar" aria-label="Explorer">
      <div class="section">
        <div class="section-header">
          <span>Templates</span>
          <div class="section-actions">
            <button id="btn-new-project" class="btn btn-sm" type="button" title="Scaffold a new U-Lang project">+ Project</button>
          </div>
        </div>
        <div class="template-list">
          <button class="template-card" type="button" data-template="calc">
            <span class="template-title">
              <span>Calculadora</span>
              <span class="template-chip">calc</span>
            </span>
            <span class="template-desc simple-only">Starter arithmetic CLI in 1 click</span>
          </button>
          <button class="template-card" type="button" data-template="web">
            <span class="template-title">
              <span>Web/WASM</span>
              <span class="template-chip">web</span>
            </span>
            <span class="template-desc simple-only">Interactive app with live preview</span>
          </button>
          <button class="template-card" type="button" data-template="rv32e">
            <span class="template-title">
              <span>RV32E no-alloc</span>
              <span class="template-chip">rv32e</span>
            </span>
            <span class="template-desc simple-only">Bare-metal RISC-V starter</span>
          </button>
        </div>
      </div>

      <div class="section">
        <div class="section-header">
          <span>Files</span>
          <div class="section-actions">
            <button id="btn-refresh-files" class="btn btn-sm btn-ghost pro-only" type="button" title="Refresh files">↻</button>
            <button id="btn-new-file" class="btn btn-sm" type="button" title="Create a new .ul file">+ New .ul</button>
          </div>
        </div>
        <div class="file-filter-wrap pro-only">
          <input id="file-filter" class="text-input" type="search" placeholder="Filter files…" aria-label="Filter files">
        </div>
        <div id="file-list" class="file-list">
          <div class="empty-state">Loading workspace…</div>
        </div>
      </div>

      <details id="outline-details" class="side-details pro-only" open>
        <summary>Outline</summary>
        <div id="outline-list" class="outline-list">
          <div class="empty-state">No symbols yet.</div>
        </div>
      </details>

      <details class="side-details pro-only" open>
        <summary>Tooling</summary>
        <div id="tools-list" class="badge-list">
          <div class="empty-state">Loading…</div>
        </div>
        <div class="dap-status-subhead">Debugger (DAP)</div>
        <div id="dap-status-wrap" class="badge-list">
          <div class="empty-state">Checking DAP…</div>
        </div>
      </details>

      <details class="side-details pro-only" open>
        <summary>Secrets</summary>
        <div id="secrets-list" class="badge-list">
          <div class="empty-state">Loading…</div>
        </div>
        <p id="keyring-note" class="security-note">API keys stay strictly inside the Rust backend and are never exposed to the browser.</p>
      </details>
    </aside>

    <!-- Center Column -->
    <div class="center-col">
      <!-- Top Center Pane: Editor / Preview / AI Diff -->
      <section class="pane" aria-label="Editor workspace">
        <div class="tabbar">
          <div class="tabs" role="tablist">
            <button id="tab-editor" class="tab active" type="button" role="tab" aria-selected="true">
              <span id="editor-tab-label">Editor</span>
              <span id="editor-dirty-dot" class="dirty-dot hidden" title="Unsaved changes"></span>
            </button>
            <button id="tab-preview" class="tab" type="button" role="tab" aria-selected="false">
              <span>Preview</span>
              <span id="preview-badge" class="tab-count hidden">●</span>
            </button>
            <button id="tab-diff" class="tab" type="button" role="tab" aria-selected="false">
              <span>AI Diff</span>
              <span id="diff-badge" class="tab-count hidden">!</span>
            </button>
          </div>
          <div class="tab-actions">
            <span id="save-state" class="mono-chip hidden">Saved</span>
            <button id="btn-hover" class="btn btn-sm" type="button" title="Show symbol hover info (F1 / Ctrl+K)">Hover</button>
            <button id="btn-save" class="btn btn-sm" type="button" title="Save file (Ctrl+S)">Save</button>
          </div>
        </div>

        <div id="panel-editor" class="tab-panel active">
          <div class="editor-shell">
            <div id="editor-gutter" class="gutter" aria-label="Line numbers and breakpoints"></div>
            <div id="editor-stage" class="editor-stage">
              <pre id="editor-highlight" class="code-highlight" aria-hidden="true"></pre>
              <textarea id="editor" class="code-editor" spellcheck="false" autocomplete="off" autocapitalize="off" wrap="off" aria-label="U-Lang code editor"></textarea>
            </div>
          </div>
          <div id="autocomplete-popup" class="ac-popup hidden" role="listbox" aria-label="Code completions"></div>
          <div id="hover-card" class="hover-card hidden" role="dialog" aria-label="Symbol info"></div>
          <div id="editor-empty" class="editor-empty">
            <h3>Start building in U-Lang</h3>
            <p>Pick a starter template or create a new <code>.ul</code> file to open the editor.</p>
            <div class="quick-row">
              <button class="btn btn-primary" type="button" data-template="calc">Calculadora</button>
              <button class="btn" type="button" data-template="web">Web/WASM</button>
              <button class="btn" type="button" data-template="rv32e">RV32E no-alloc</button>
              <button id="btn-empty-new" class="btn" type="button">+ New .ul</button>
            </div>
          </div>
        </div>

        <div id="panel-preview" class="tab-panel">
          <div class="preview-toolbar">
            <span id="preview-url" class="preview-url">No web preview built yet</span>
            <div class="section-actions">
              <button id="btn-reload-preview" class="btn btn-sm" type="button" disabled>Reload</button>
            </div>
          </div>
          <div id="preview-empty" class="preview-empty">
            <p>Package your project with target <strong>web</strong> to see the live WASM preview here.</p>
            <button id="btn-preview-pkg" class="btn btn-primary" type="button">Package Web</button>
          </div>
          <iframe id="preview-frame" class="preview-frame hidden" sandbox="allow-scripts allow-same-origin" title="U-Lang Web Preview"></iframe>
        </div>

        <div id="panel-diff" class="tab-panel">
          <div class="diff-header">
            <div class="pkg-kv">
              <span id="diff-status-pill" class="pill pill-muted">No diff yet</span>
              <span id="diff-meta-text" class="console-meta">Run AI Fix to preview a validated patch before applying.</span>
            </div>
            <button id="btn-diff-apply" class="btn btn-sm btn-primary" type="button" disabled>Apply Fix</button>
          </div>
          <div id="diff-body" class="diff-body">
            <div class="empty-state">No AI diff generated yet.</div>
          </div>
        </div>
      </section>

      <!-- Bottom Panel: Output / Problems / Package -->
      <section class="pane" aria-label="Console and diagnostics">
        <div class="tabbar">
          <div class="tabs" role="tablist">
            <button id="btab-output" class="tab active" type="button" role="tab" aria-selected="true">Output</button>
            <button id="btab-problems" class="tab" type="button" role="tab" aria-selected="false">
              <span>Problems</span>
              <span id="problems-count" class="tab-count">0</span>
            </button>
            <button id="btab-package" class="tab" type="button" role="tab" aria-selected="false">Package</button>
          </div>
          <div class="tab-actions">
            <button id="btn-auto-fix" class="btn btn-sm" type="button" title="Apply deterministic quickfixes (W0102, E0409, E0310)">Auto-Fix</button>
            <button id="btn-ai-fix-problems" class="btn btn-sm btn-ai" type="button">Arreglar con IA</button>
            <button id="btn-clear-output" class="btn btn-sm btn-ghost" type="button">Clear</button>
          </div>
        </div>

        <div id="bpanel-output" class="tab-panel active">
          <pre id="output-console" class="console-out">Ready. Press Run (Ctrl+Enter) to execute your U-Lang file.</pre>
        </div>

        <div id="bpanel-problems" class="tab-panel">
          <div id="problems-list" class="problems-list">
            <div class="empty-state">No diagnostics yet. Click Check to analyze your code.</div>
          </div>
        </div>

        <div id="bpanel-package" class="tab-panel">
          <div id="package-box" class="package-box">
            <div class="empty-state">Choose a target in the top bar and click Package.</div>
          </div>
        </div>
      </section>
    </div>

    <!-- Right Panel: AI Copilot -->
    <aside class="panel" aria-label="AI Copilot">
      <div class="copilot-header">
        <div class="copilot-title-row">
          <div class="copilot-title">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M12 3l1.9 5.8L20 11l-6.1 2.2L12 19l-1.9-5.8L4 11l6.1-2.2L12 3z"/>
            </svg>
            <span>AI Copilot</span>
          </div>
          <span id="ai-key-badge" class="pill pill-muted">Key: —</span>
        </div>
        <div class="copilot-meta">
          <span id="ai-provider-chip" class="mono-chip">provider: —</span>
          <span id="ai-model-chip" class="mono-chip">model: —</span>
        </div>
      </div>

      <div id="copilot-feed" class="copilot-body">
        <div class="copilot-card">
          <div class="copilot-card-head">
            <span>Offline-first Assistant</span>
            <span class="pill pill-info">Ready</span>
          </div>
          <div class="copilot-text">Explain code, propose validated fixes, generate new .ul modules, or create tests. API credentials remain strictly inside the Rust backend.</div>
        </div>
      </div>

      <div class="copilot-composer">
        <input id="ai-out-path" class="text-input pro-only" type="text" placeholder="Optional out_path for Gen / Test (e.g. demo.ul)" aria-label="Optional AI output path">
        <textarea id="ai-prompt" class="prompt-input" placeholder="Ask a question or describe what to generate…"></textarea>
        <div class="copilot-grid">
          <button id="btn-ai-explain" class="btn" type="button">Explain</button>
          <button id="btn-ai-fix" class="btn btn-ai" type="button">Fix</button>
          <button id="btn-ai-gen" class="btn" type="button">Gen</button>
          <button id="btn-ai-test" class="btn" type="button">Test</button>
        </div>
        <button id="btn-ai-apply" class="btn btn-primary" type="button" disabled>Apply Fix</button>
      </div>
    </aside>
  </main>

  <footer class="statusbar">
    <div class="status-group">
      <span><span id="conn-dot" class="status-dot"></span><span id="status-text">Ready</span></span>
      <span id="status-file">No file open</span>
    </div>
    <div class="status-group">
      <span id="status-cursor">Ln 1, Col 1</span>
      <span class="pro-only">UTF-8</span>
      <span class="pro-only">Spaces: 4</span>
      <span id="status-mode">Simple</span>
    </div>
  </footer>
</div>

<dialog id="new-file-dialog" class="modal">
  <h3>New U-Lang file</h3>
  <p>Enter a workspace-relative path. If omitted, <code>.ul</code> is added automatically.</p>
  <form id="new-file-form">
    <input id="new-file-input" class="text-input" type="text" placeholder="src/app.ul" autocomplete="off">
    <div class="modal-actions">
      <button id="new-file-cancel" class="btn" type="button">Cancel</button>
      <button class="btn btn-primary" type="submit">Create</button>
    </div>
  </form>
</dialog>

<dialog id="new-project-dialog" class="modal">
  <h3>New U-Lang project</h3>
  <p>Scaffold a complete project inside the current workspace.</p>
  <form id="new-project-form">
    <div class="modal-field">
      <label for="new-project-name">Project name</label>
      <input id="new-project-name" class="text-input" type="text" placeholder="my-app" autocomplete="off" required>
    </div>
    <div class="modal-field">
      <label for="new-project-template">Template</label>
      <select id="new-project-template" class="target-select">
        <option value="cli">cli — Command-line app</option>
        <option value="lib">lib — Library package</option>
        <option value="web-app">web-app — Web/WASM app</option>
        <option value="gui">gui — Desktop GUI app</option>
        <option value="embedded">embedded — Bare-metal no-alloc</option>
        <option value="android">android — Hybrid Android APK (WebView + WASM32)</option>
        <option value="ios">ios — iOS SwiftPM / XCFramework template</option>
      </select>
    </div>
    <div class="modal-field">
      <label for="new-project-dir">Subfolder (optional)</label>
      <input id="new-project-dir" class="text-input" type="text" placeholder="e.g. apps" autocomplete="off">
    </div>
    <div class="modal-actions">
      <button id="new-project-cancel" class="btn" type="button">Cancel</button>
      <button class="btn btn-primary" type="submit">Create Project</button>
    </div>
  </form>
</dialog>

<dialog id="explain-dialog" class="modal explain-modal">
  <div id="explain-body"></div>
  <div class="modal-actions">
    <button id="explain-close" class="btn btn-primary" type="button">Close</button>
  </div>
</dialog>

<div id="toast-wrap" class="toast-wrap" aria-live="polite"></div>

<script>
(() => {
  "use strict";

  const STUDIO_TOKEN = "__UL_STUDIO_TOKEN__";
  let nextRpcId = 1;

  const state = {
    mode: "simple",
    theme: "auto",
    files: [],
    activePath: null,
    dirty: false,
    lastSavedContent: "",
    problems: [],
    previewUrl: null,
    lastFix: null,
    lastPackage: null,
    workspace: null,
    busyCount: 0,
    breakpointsByFile: new Map(),
    gutterLineCount: 0,
    symbols: [],
    outlineReqId: 0,
    outlineTimer: null,
    acItems: [],
    acIndex: 0,
    acOpen: false,
    acReqId: 0,
    monoCharWidth: 0,
    dapStatus: null,
  };

  const UL_KEYWORDS = new Set([
    "fn", "let", "var", "mut", "const", "return", "if", "else", "elif",
    "while", "for", "in", "loop", "break", "continue", "match", "struct",
    "enum", "trait", "impl", "type", "alias", "import", "use", "pub",
    "priv", "mod", "as", "true", "false", "null", "none", "some", "async",
    "await", "actor", "spawn", "send", "recv", "unsafe", "extern", "where",
    "self", "Self", "try", "catch", "throw", "defer", "test", "assert",
    "macro",
  ]);

  const UL_TYPES = new Set([
    "i8", "i16", "i32", "i64", "i128", "isize",
    "u8", "u16", "u32", "u64", "u128", "usize",
    "f32", "f64", "bool", "char", "str", "void",
    "String", "Vec", "HashMap", "BTreeMap", "HashSet",
    "Option", "Result", "Box", "Arc", "Rc", "Any",
  ]);

  const MAX_HIGHLIGHT_CHARS = 120000;
  const EDITOR_LINE_HEIGHT = 20;
  const EDITOR_PAD_TOP = 12;
  const EDITOR_PAD_LEFT = 14;

  // DOM helpers (no HTML string interpolation anywhere)
  const $ = (id) => document.getElementById(id);

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function asString(value, fallback = "") {
    if (typeof value === "string") return value;
    if (value === null || value === undefined) return fallback;
    return String(value);
  }

  function asArray(value) {
    return Array.isArray(value) ? value : [];
  }

  function toast(message, kind = "info") {
    const wrap = $("toast-wrap");
    const node = el("div", kind === "ok" ? "toast ok" : kind === "err" ? "toast err" : "toast", message);
    wrap.appendChild(node);
    window.setTimeout(() => {
      if (node.parentNode) node.parentNode.removeChild(node);
    }, 3200);
  }

  function setBusy(delta, label) {
    state.busyCount = Math.max(0, state.busyCount + delta);
    const dot = $("conn-dot");
    const txt = $("status-text");
    if (state.busyCount > 0) {
      dot.className = "status-dot busy";
      txt.textContent = label || "Working…";
    } else {
      dot.className = "status-dot";
      txt.textContent = label || "Ready";
    }
  }

  function setErrorStatus(label) {
    $("conn-dot").className = "status-dot err";
    $("status-text").textContent = label || "Error";
  }

  async function rpc(method, params = {}, statusLabel = "") {
    setBusy(1, statusLabel || method);
    try {
      const resp = await fetch("/rpc", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-UL-Studio-Token": STUDIO_TOKEN,
        },
        body: JSON.stringify({
          id: nextRpcId++,
          method,
          params,
        }),
      });
      const rawText = await resp.text();
      let payload;
      try {
        payload = rawText ? JSON.parse(rawText) : {};
      } catch (_parseErr) {
        throw new Error(`Invalid JSON response from backend (HTTP ${resp.status})`);
      }
      if (!resp.ok) {
        const msg = payload && payload.error ? asString(payload.error.message || payload.error) : `HTTP ${resp.status}`;
        throw new Error(msg);
      }
      if (payload && payload.ok === false) {
        const errVal = payload.error;
        const msg = typeof errVal === "string"
          ? errVal
          : errVal && typeof errVal === "object"
            ? asString(errVal.message || JSON.stringify(errVal))
            : "RPC request failed";
        throw new Error(msg);
      }
      setBusy(-1, "Ready");
      return payload && Object.prototype.hasOwnProperty.call(payload, "result") ? payload.result : payload;
    } catch (err) {
      setBusy(-1, "Error");
      setErrorStatus("Error");
      throw err;
    }
  }

  function isSafeSameOriginUrl(raw) {
    if (typeof raw !== "string") return false;
    const trimmed = raw.trim();
    if (!trimmed) return false;
    if (trimmed.startsWith("//")) return false;
    if (trimmed.startsWith("/")) return true;
    try {
      const resolved = new URL(trimmed, window.location.origin);
      return resolved.origin === window.location.origin && (resolved.protocol === "http:" || resolved.protocol === "https:");
    } catch (_e) {
      return false;
    }
  }

  // Tabs & Mode
  function setMode(mode) {
    state.mode = mode === "pro" ? "pro" : "simple";
    document.body.dataset.mode = state.mode;
    const isSimple = state.mode === "simple";
    $("mode-simple").classList.toggle("active", isSimple);
    $("mode-simple").setAttribute("aria-pressed", String(isSimple));
    $("mode-pro").classList.toggle("active", !isSimple);
    $("mode-pro").setAttribute("aria-pressed", String(!isSimple));
    $("status-mode").textContent = isSimple ? "Simple" : "Pro";
  }

  function toggleTheme() {
    const root = document.documentElement;
    const prefersDark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    const current = root.getAttribute("data-theme") || (prefersDark ? "dark" : "light");
    const next = current === "dark" ? "light" : "dark";
    root.setAttribute("data-theme", next);
    state.theme = next;
  }

  function selectCenterTab(name) {
    for (const key of ["editor", "preview", "diff"]) {
      const active = key === name;
      $("tab-" + key).classList.toggle("active", active);
      $("tab-" + key).setAttribute("aria-selected", String(active));
      $("panel-" + key).classList.toggle("active", active);
    }
  }

  function selectBottomTab(name) {
    for (const key of ["output", "problems", "package"]) {
      const active = key === name;
      $("btab-" + key).classList.toggle("active", active);
      $("btab-" + key).setAttribute("aria-selected", String(active));
      $("bpanel-" + key).classList.toggle("active", active);
    }
  }

  // Editor, Syntax Highlighting, Breakpoints & Gutter
  function getActiveBreakpoints() {
    if (!state.activePath) return new Set();
    let set = state.breakpointsByFile.get(state.activePath);
    if (!set) {
      set = new Set();
      state.breakpointsByFile.set(state.activePath, set);
    }
    return set;
  }

  function toggleBreakpoint(lineNum, rowEl) {
    if (!state.activePath) return;
    const bps = getActiveBreakpoints();
    if (bps.has(lineNum)) {
      bps.delete(lineNum);
      if (rowEl) rowEl.classList.remove("has-bp");
    } else {
      bps.add(lineNum);
      if (rowEl) rowEl.classList.add("has-bp");
    }
  }

  function syncEditorScroll() {
    const ed = $("editor");
    const hl = $("editor-highlight");
    const gutter = $("editor-gutter");
    hl.scrollTop = ed.scrollTop;
    hl.scrollLeft = ed.scrollLeft;
    gutter.scrollTop = ed.scrollTop;
  }

  function updateGutter(forceRebuild = false) {
    const ed = $("editor");
    const gutter = $("editor-gutter");
    const lines = Math.max(1, ed.value.split("\n").length);
    const bps = getActiveBreakpoints();

    if (forceRebuild || lines !== state.gutterLineCount || gutter.childElementCount !== lines) {
      const frag = document.createDocumentFragment();
      for (let i = 1; i <= lines; i++) {
        const row = el("div", bps.has(i) ? "gutter-line has-bp" : "gutter-line");
        row.dataset.line = String(i);
        row.title = `Toggle breakpoint on line ${i}`;
        row.appendChild(el("span", "bp-dot"));
        row.appendChild(el("span", "line-num", String(i)));
        frag.appendChild(row);
      }
      gutter.replaceChildren(frag);
      state.gutterLineCount = lines;
    } else {
      const children = gutter.children;
      for (let i = 0; i < children.length; i++) {
        const lineNum = i + 1;
        children[i].classList.toggle("has-bp", bps.has(lineNum));
      }
    }
    gutter.scrollTop = ed.scrollTop;
  }

  function isIdentStart(ch) {
    const c = ch.charCodeAt(0);
    return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95;
  }

  function isIdentChar(ch) {
    const c = ch.charCodeAt(0);
    return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || (c >= 48 && c <= 57) || c === 95;
  }

  function isDigit(ch) {
    const c = ch.charCodeAt(0);
    return c >= 48 && c <= 57;
  }

  function updateSyntaxHighlight() {
    const ed = $("editor");
    const hl = $("editor-highlight");
    const src = ed.value;

    if (!src) {
      hl.replaceChildren();
      syncEditorScroll();
      return;
    }

    if (src.length > MAX_HIGHLIGHT_CHARS) {
      hl.replaceChildren(document.createTextNode(src + "\n"));
      syncEditorScroll();
      return;
    }

    const frag = document.createDocumentFragment();
    let plain = "";
    const flushPlain = () => {
      if (plain) {
        frag.appendChild(document.createTextNode(plain));
        plain = "";
      }
    };
    const emit = (cls, text) => {
      flushPlain();
      frag.appendChild(el("span", cls, text));
    };

    const len = src.length;
    let i = 0;
    while (i < len) {
      const ch = src[i];
      const next = i + 1 < len ? src[i + 1] : "";

      // Line comment //...
      if (ch === "/" && next === "/") {
        let end = i + 2;
        while (end < len && src[end] !== "\n") end++;
        emit("tok-comment", src.slice(i, end));
        i = end;
        continue;
      }

      // Block comment /* ... */
      if (ch === "/" && next === "*") {
        let end = i + 2;
        while (end + 1 < len && !(src[end] === "*" && src[end + 1] === "/")) end++;
        end = Math.min(len, end + 2);
        emit("tok-comment", src.slice(i, end));
        i = end;
        continue;
      }

      // Attribute #[...]
      if (ch === "#" && next === "[") {
        let end = i + 2;
        let depth = 1;
        while (end < len && depth > 0) {
          const c = src[end];
          if (c === "[") depth++;
          else if (c === "]") depth--;
          else if (c === "\n") break;
          end++;
        }
        emit("tok-attr", src.slice(i, end));
        i = end;
        continue;
      }

      // f-string f"..." or r"..."
      if ((ch === "f" || ch === "r") && next === '"') {
        let end = i + 2;
        while (end < len) {
          if (src[end] === "\\" && end + 1 < len) {
            end += 2;
            continue;
          }
          if (src[end] === '"') {
            end++;
            break;
          }
          end++;
        }
        emit("tok-str", src.slice(i, end));
        i = end;
        continue;
      }

      // String / char literals
      if (ch === '"' || ch === "'") {
        const quote = ch;
        let end = i + 1;
        while (end < len) {
          if (src[end] === "\\" && end + 1 < len) {
            end += 2;
            continue;
          }
          if (src[end] === quote) {
            end++;
            break;
          }
          if (quote === "'" && src[end] === "\n") break;
          end++;
        }
        emit("tok-str", src.slice(i, end));
        i = end;
        continue;
      }

      // Numbers (hex, bin, oct, int, float, suffix)
      if (isDigit(ch)) {
        let end = i + 1;
        if (ch === "0" && (src[end] === "x" || src[end] === "X" || src[end] === "b" || src[end] === "B" || src[end] === "o" || src[end] === "O")) {
          end++;
          while (end < len && (isIdentChar(src[end]))) end++;
        } else {
          while (end < len && (isDigit(src[end]) || src[end] === "_")) end++;
          if (end < len && src[end] === "." && end + 1 < len && isDigit(src[end + 1])) {
            end++;
            while (end < len && (isDigit(src[end]) || src[end] === "_")) end++;
          }
          if (end < len && (src[end] === "e" || src[end] === "E")) {
            end++;
            if (end < len && (src[end] === "+" || src[end] === "-")) end++;
            while (end < len && isDigit(src[end])) end++;
          }
          while (end < len && isIdentChar(src[end])) end++;
        }
        emit("tok-num", src.slice(i, end));
        i = end;
        continue;
      }

      // Identifiers / keywords / types / function calls
      if (isIdentStart(ch)) {
        let end = i + 1;
        while (end < len && isIdentChar(src[end])) end++;
        const word = src.slice(i, end);
        if (UL_KEYWORDS.has(word)) {
          emit("tok-kw", word);
        } else if (UL_TYPES.has(word)) {
          emit("tok-type", word);
        } else {
          let look = end;
          while (look < len && (src[look] === " " || src[look] === "\t")) look++;
          if (look < len && src[look] === "(") {
            emit("tok-fn", word);
          } else {
            plain += word;
          }
        }
        i = end;
        continue;
      }

      // Punctuation & operators
      if ("{}()[]:;,.+-*/%=<>!&|^?~@".includes(ch)) {
        let end = i + 1;
        const two = ch + next;
        if (two === "->" || two === "=>" || two === "::" || two === "==" || two === "!=" || two === "<=" || two === ">=" || two === "&&" || two === "||" || two === ".." || two === "+=" || two === "-=") {
          end = i + 2;
        }
        emit("tok-punct", src.slice(i, end));
        i = end;
        continue;
      }

      plain += ch;
      i++;
    }

    flushPlain();
    // Keep trailing empty line height identical to textarea
    if (src.endsWith("\n")) {
      frag.appendChild(document.createTextNode("\n"));
    }
    hl.replaceChildren(frag);
    syncEditorScroll();
  }

  function getCursorPosition() {
    const ed = $("editor");
    const pos = ed.selectionStart || 0;
    const before = ed.value.slice(0, pos);
    const parts = before.split("\n");
    return {
      offset: pos,
      line: parts.length,
      col: parts[parts.length - 1].length + 1,
      lineTextBefore: parts[parts.length - 1],
    };
  }

  function measureMonoCharWidth() {
    if (state.monoCharWidth > 0) return state.monoCharWidth;
    const probe = el("span", "", "MMMMMMMMMM");
    probe.style.position = "absolute";
    probe.style.visibility = "hidden";
    probe.style.fontFamily = "var(--font-mono)";
    probe.style.fontSize = "13px";
    probe.style.letterSpacing = "normal";
    probe.style.fontVariantLigatures = "none";
    probe.style.whiteSpace = "pre";
    document.body.appendChild(probe);
    const w = probe.getBoundingClientRect().width / 10;
    document.body.removeChild(probe);
    state.monoCharWidth = w > 0 ? w : 7.8;
    return state.monoCharWidth;
  }

  function positionOverlayNearCursor(overlayEl, maxW, maxH) {
    const ed = $("editor");
    const panel = $("panel-editor");
    const edRect = ed.getBoundingClientRect();
    const panelRect = panel.getBoundingClientRect();
    const cur = getCursorPosition();
    const cw = measureMonoCharWidth();

    let x = (edRect.left - panelRect.left) + EDITOR_PAD_LEFT + (cur.col - 1) * cw - ed.scrollLeft;
    let y = (edRect.top - panelRect.top) + EDITOR_PAD_TOP + (cur.line - 1) * EDITOR_LINE_HEIGHT - ed.scrollTop + 22;

    const availW = panelRect.width || 600;
    const availH = panelRect.height || 360;
    const widthHint = maxW || 320;
    const heightHint = maxH || 200;

    if (x + widthHint > availW - 10) x = Math.max(8, availW - widthHint - 10);
    if (x < 8) x = 8;
    if (y + heightHint > availH - 8) {
      const aboveY = y - heightHint - 26;
      y = aboveY >= 8 ? aboveY : Math.max(8, availH - heightHint - 8);
    }
    if (y < 8) y = 8;

    overlayEl.style.left = `${Math.round(x)}px`;
    overlayEl.style.top = `${Math.round(y)}px`;
  }

  function updateCursorStatus() {
    const cur = getCursorPosition();
    $("status-cursor").textContent = `Ln ${cur.line}, Col ${cur.col}`;
  }

  function setDirty(isDirty) {
    state.dirty = Boolean(isDirty);
    $("editor-dirty-dot").classList.toggle("hidden", !state.dirty);
    const saveState = $("save-state");
    if (state.activePath) {
      saveState.classList.remove("hidden");
      saveState.textContent = state.dirty ? "Modified" : "Saved";
    } else {
      saveState.classList.add("hidden");
    }
    renderFileList();
  }

  function updateActiveEditorChrome(forceGutterRebuild = false) {
    const hasFile = Boolean(state.activePath);
    $("editor-empty").classList.toggle("hidden", hasFile);
    $("editor").disabled = !hasFile;
    $("btn-save").disabled = !hasFile;
    $("btn-hover").disabled = !hasFile;
    $("btn-debug").disabled = !hasFile;
    $("editor-tab-label").textContent = hasFile ? basename(state.activePath) : "Editor";
    $("editor-tab-label").title = hasFile ? state.activePath : "";
    $("status-file").textContent = hasFile ? state.activePath : "No file open";
    updateGutter(forceGutterRebuild);
    updateSyntaxHighlight();
    updateCursorStatus();
  }

  function basename(path) {
    const s = asString(path);
    const parts = s.split(/[\\/]/);
    return parts[parts.length - 1] || s;
  }

  function jumpToLine(lineNum, colNum) {
    if (!state.activePath) return;
    hideAutocomplete();
    selectCenterTab("editor");
    const ed = $("editor");
    const targetLine = Math.max(1, parseInt(lineNum, 10) || 1);
    const targetCol = Math.max(1, parseInt(colNum, 10) || 1);
    const lines = ed.value.split("\n");
    let offset = 0;
    const clampedLine = Math.min(targetLine, lines.length);
    for (let i = 0; i < clampedLine - 1; i++) {
      offset += lines[i].length + 1;
    }
    const maxCol = lines[clampedLine - 1] ? lines[clampedLine - 1].length : 0;
    const start = offset + Math.min(targetCol - 1, maxCol);
    const end = offset + maxCol;
    ed.focus();
    ed.setSelectionRange(start, Math.max(start, end));
    ed.scrollTop = Math.max(0, (clampedLine - 4) * EDITOR_LINE_HEIGHT);
    updateGutter();
    syncEditorScroll();
    updateCursorStatus();
  }

  // Output helper
  function writeOutput(segments, clear = true) {
    const consoleEl = $("output-console");
    if (clear) consoleEl.replaceChildren();
    for (const seg of segments) {
      if (typeof seg === "string") {
        consoleEl.appendChild(document.createTextNode(seg));
      } else {
        consoleEl.appendChild(el("span", seg.cls || "", seg.text));
      }
    }
  }

  function appendOutputError(title, err) {
    const msg = err && err.message ? err.message : asString(err);
    writeOutput([
      { cls: "console-err", text: `[${title}] ${msg}\n` },
    ], false);
    selectBottomTab("output");
    toast(msg, "err");
  }

  // Renderers (100% DOM / textContent)
  function renderWorkspaceInfo(info) {
    state.workspace = info || {};
    const name = asString(info && info.name, "Workspace");
    const root = asString(info && info.root, "");
    $("project-name").textContent = name;
    $("project-name").title = root || name;

    const toolsList = $("tools-list");
    toolsList.replaceChildren();
    const tools = asArray(info && info.tools);
    if (!tools.length) {
      toolsList.appendChild(el("div", "empty-state", "No tooling metadata returned."));
    } else {
      for (const tool of tools) {
        const row = el("div", "status-row");
        const nm = el("span", "status-row-name", asString(tool.name, "tool"));
        nm.title = asString(tool.detail, "");
        const badge = el("span", tool.found ? "pill pill-ok" : "pill pill-warn", tool.found ? "Found" : "Missing");
        if (tool.detail) badge.title = asString(tool.detail);
        row.appendChild(nm);
        row.appendChild(badge);
        toolsList.appendChild(row);
      }
    }

    const ai = (info && info.ai) || {};
    $("ai-provider-chip").textContent = `provider: ${asString(ai.provider, "none")}`;
    $("ai-model-chip").textContent = `model: ${asString(ai.model, "—")}`;
    if (ai.endpoint) $("ai-provider-chip").title = asString(ai.endpoint);
    const keyBadge = $("ai-key-badge");
    const keySet = Boolean(ai.api_key_set);
    keyBadge.className = keySet ? "pill pill-ok" : "pill pill-warn";
    keyBadge.textContent = keySet ? "Key: Set" : "Key: Missing";
    keyBadge.title = ai.api_key_env ? `Env var: ${asString(ai.api_key_env)} (checked in Rust backend)` : "Checked in Rust backend";
  }

  function renderSecretsStatus(data) {
    const list = $("secrets-list");
    list.replaceChildren();
    const vars = asArray(data && data.vars);
    if (!vars.length) {
      list.appendChild(el("div", "empty-state", "No secret status entries."));
    } else {
      for (const item of vars) {
        const row = el("div", "status-row");
        row.appendChild(el("span", "status-row-name", asString(item.name, "VAR")));
        const isSet = Boolean(item.set);
        row.appendChild(el("span", isSet ? "pill pill-ok" : "pill pill-muted", isSet ? "Set" : "Missing"));
        list.appendChild(row);
      }
    }
    if (data && data.keyring_note) {
      $("keyring-note").textContent = asString(data.keyring_note);
    }
  }

  function renderDapStatus(data) {
    state.dapStatus = data || null;
    const wrap = $("dap-status-wrap");
    wrap.replaceChildren();
    if (!data) {
      wrap.appendChild(el("div", "empty-state", "DAP status unavailable."));
      return;
    }
    const backend = asString(data.backend, "none");
    const backendOk = Boolean(backend && backend !== "none" && backend !== "unavailable");
    const headRow = el("div", "status-row");
    headRow.appendChild(el("span", "status-row-name", "backend"));
    headRow.appendChild(el("span", backendOk ? "pill pill-ok" : "pill pill-warn", backend));
    wrap.appendChild(headRow);

    for (const [label, key] of [["u-dap", "u_dap"], ["gdb", "gdb"], ["lldb", "lldb"]]) {
      const found = Boolean(data[key]);
      const row = el("div", "status-row");
      row.appendChild(el("span", "status-row-name", label));
      row.appendChild(el("span", found ? "pill pill-ok" : "pill pill-muted", found ? "Found" : "Missing"));
      wrap.appendChild(row);
    }
  }

  function renderOutline(symbols) {
    state.symbols = asArray(symbols);
    const list = $("outline-list");
    list.replaceChildren();
    if (!state.activePath) {
      list.appendChild(el("div", "empty-state", "Open a file to view outline."));
      return;
    }
    if (!state.symbols.length) {
      list.appendChild(el("div", "empty-state", "No symbols found."));
      return;
    }
    for (const sym of state.symbols) {
      const kind = asString(sym.kind, "sym").toLowerCase();
      const name = asString(sym.name, "?");
      const line = parseInt(sym.line, 10) || 1;
      const detail = asString(sym.detail, "");
      const btn = el("button", "outline-item");
      btn.type = "button";
      btn.title = detail ? `${name} — ${detail}` : `${name} (L${line})`;
      let kindCls = "outline-kind";
      if (kind.includes("fn") || kind.includes("func")) kindCls += " outline-kind-fn";
      else if (kind.includes("struct")) kindCls += " outline-kind-struct";
      else if (kind.includes("enum")) kindCls += " outline-kind-enum";
      else if (kind.includes("trait")) kindCls += " outline-kind-trait";
      else if (kind.includes("const")) kindCls += " outline-kind-const";
      else if (kind.includes("actor")) kindCls += " outline-kind-actor";
      const shortKind = kind.replace("function", "fn").slice(0, 6);
      btn.appendChild(el("span", kindCls, shortKind));
      btn.appendChild(el("span", "outline-name", name));
      btn.appendChild(el("span", "outline-line", `L${line}`));
      btn.addEventListener("click", () => jumpToLine(line, 1));
      list.appendChild(btn);
    }
  }

  function scheduleOutlineRefresh(delayMs = 450) {
    if (state.outlineTimer) {
      window.clearTimeout(state.outlineTimer);
      state.outlineTimer = null;
    }
    state.outlineTimer = window.setTimeout(() => {
      state.outlineTimer = null;
      refreshOutline().catch(() => {});
    }, delayMs);
  }

  async function refreshOutline() {
    if (!state.activePath) {
      renderOutline([]);
      return;
    }
    const reqId = ++state.outlineReqId;
    const res = await rpc("lsp.symbols", {
      path: state.activePath,
      content: $("editor").value,
    }, "Updating outline…");
    if (reqId !== state.outlineReqId) return;
    renderOutline(res && res.symbols);
  }

  function hideAutocomplete() {
    state.acOpen = false;
    state.acItems = [];
    state.acIndex = 0;
    $("autocomplete-popup").classList.add("hidden");
  }

  function renderAutocomplete() {
    const popup = $("autocomplete-popup");
    popup.replaceChildren();
    if (!state.acItems.length) {
      hideAutocomplete();
      return;
    }
    for (let i = 0; i < state.acItems.length; i++) {
      const item = state.acItems[i];
      const row = el("button", i === state.acIndex ? "ac-item selected" : "ac-item");
      row.type = "button";
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(i === state.acIndex));
      const kind = asString(item.kind, "sym").toLowerCase().slice(0, 6);
      row.appendChild(el("span", "outline-kind", kind));
      row.appendChild(el("span", "ac-label", asString(item.label, item.insert || "")));
      row.appendChild(el("span", "ac-detail", asString(item.detail, "")));
      row.addEventListener("mousedown", (ev) => {
        ev.preventDefault();
        applyAutocompleteItem(item);
      });
      popup.appendChild(row);
    }
    state.acOpen = true;
    popup.classList.remove("hidden");
    positionOverlayNearCursor(popup, 300, 220);
    const activeEl = popup.children[state.acIndex];
    if (activeEl && typeof activeEl.scrollIntoView === "function") {
      activeEl.scrollIntoView({ block: "nearest" });
    }
  }

  function applyAutocompleteItem(item) {
    const ed = $("editor");
    const pos = ed.selectionStart || 0;
    const before = ed.value.slice(0, pos);
    const after = ed.value.slice(ed.selectionEnd || pos);
    const insertText = asString(item.insert, asString(item.label, ""));
    const match = before.match(/[A-Za-z0-9_]+$/);
    const prefix = match ? match[0] : "";
    const replaceStart = prefix && insertText.toLowerCase().startsWith(prefix.toLowerCase())
      ? pos - prefix.length
      : pos;
    ed.value = ed.value.slice(0, replaceStart) + insertText + after;
    const nextPos = replaceStart + insertText.length;
    ed.focus();
    ed.setSelectionRange(nextPos, nextPos);
    hideAutocomplete();
    updateGutter();
    updateSyntaxHighlight();
    updateCursorStatus();
    if (state.activePath) {
      setDirty(ed.value !== state.lastSavedContent);
      scheduleOutlineRefresh(500);
    }
  }

  async function triggerAutocomplete(explicit = false) {
    if (!state.activePath) return;
    const ed = $("editor");
    const cur = getCursorPosition();
    const reqId = ++state.acReqId;
    try {
      const res = await rpc("lsp.complete", {
        path: state.activePath,
        content: ed.value,
        line: cur.line,
        col: cur.col,
      }, explicit ? "Completing…" : "");
      if (reqId !== state.acReqId) return;
      const items = asArray(res && res.items);
      if (!items.length) {
        hideAutocomplete();
        if (explicit) toast("No completions at cursor.", "info");
        return;
      }
      state.acItems = items;
      state.acIndex = 0;
      renderAutocomplete();
    } catch (err) {
      if (reqId !== state.acReqId) return;
      hideAutocomplete();
      if (explicit) appendOutputError("lsp.complete", err);
    }
  }

  function hideHoverCard() {
    $("hover-card").classList.add("hidden");
  }

  function renderHoverCard(info) {
    const card = $("hover-card");
    card.replaceChildren();
    if (!info || !info.found) {
      hideHoverCard();
      toast("No hover info at cursor.", "info");
      return;
    }
    const head = el("div", "hover-card-head");
    head.appendChild(el("span", "hover-symbol", asString(info.symbol, "Symbol")));
    const closeBtn = el("button", "btn btn-sm btn-ghost", "×");
    closeBtn.type = "button";
    closeBtn.setAttribute("aria-label", "Close hover info");
    closeBtn.addEventListener("click", hideHoverCard);
    head.appendChild(closeBtn);
    card.appendChild(head);

    if (info.signature) {
      card.appendChild(el("pre", "hover-sig", asString(info.signature)));
    }
    if (info.doc) {
      card.appendChild(el("div", "hover-doc", asString(info.doc)));
    }
    card.classList.remove("hidden");
    positionOverlayNearCursor(card, 380, 220);
  }

  async function triggerHover() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    hideAutocomplete();
    const cur = getCursorPosition();
    const res = await rpc("lsp.hover", {
      path: state.activePath,
      content: $("editor").value,
      line: cur.line,
      col: cur.col,
    }, "Hover info…");
    renderHoverCard(res);
  }

  async function triggerGotoDef() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    hideAutocomplete();
    hideHoverCard();
    const cur = getCursorPosition();
    const res = await rpc("lsp.goto_def", {
      path: state.activePath,
      content: $("editor").value,
      line: cur.line,
      col: cur.col,
    }, "Go to definition…");
    if (!res || !res.found) {
      toast("No definition found at cursor.", "info");
      return;
    }
    const targetPath = asString(res.path, "");
    const line = parseInt(res.line, 10) || 1;
    const col = parseInt(res.col, 10) || 1;
    if (targetPath && targetPath !== state.activePath) {
      await openFile(targetPath);
    }
    jumpToLine(line, col);
    toast(`Jumped to ${asString(res.symbol, targetPath || "definition")} (L${line})`, "ok");
  }

  function renderFileList() {
    const container = $("file-list");
    container.replaceChildren();
    const filter = ($("file-filter").value || "").trim().toLowerCase();
    const filtered = state.files.filter((p) => !filter || p.toLowerCase().includes(filter));

    if (!filtered.length) {
      container.appendChild(el("div", "empty-state", state.files.length ? "No matching files." : "No .ul files yet."));
      return;
    }

    for (const filePath of filtered) {
      const btn = el("button", "file-item" + (filePath === state.activePath ? " active" : ""));
      btn.type = "button";
      btn.title = filePath;
      btn.appendChild(el("span", "file-item-name", filePath));
      if (filePath === state.activePath && state.dirty) {
        btn.appendChild(el("span", "dirty-dot"));
      }
      btn.addEventListener("click", () => {
        openFile(filePath).catch((err) => appendOutputError("fs.read", err));
      });
      container.appendChild(btn);
    }
  }

  function renderProblems() {
    const list = $("problems-list");
    list.replaceChildren();
    const countEl = $("problems-count");
    const items = state.problems;
    countEl.textContent = String(items.length);
    const hasErr = items.some((i) => asString(i.severity).toLowerCase() === "error");
    const hasWarn = items.some((i) => asString(i.severity).toLowerCase().includes("warn"));
    countEl.className = "tab-count" + (hasErr ? " err" : hasWarn ? " warn" : "");

    if (!items.length) {
      list.appendChild(el("div", "empty-state", "No problems found. Looking clean!"));
      return;
    }

    for (const item of items) {
      const row = el("div", "problem-item");
      const sev = asString(item.severity, "error").toLowerCase();
      const sevClass = sev === "error" ? "pill pill-err" : sev.includes("warn") ? "pill pill-warn" : "pill pill-info";
      const code = asString(item.code, "").trim();
      const badgeText = code ? `${item.source || sev}: ${code}` : (item.source || sev);
      row.appendChild(el("span", sevClass, badgeText));

      const body = el("div");
      body.appendChild(el("div", "problem-msg", asString(item.message, "Diagnostic")));
      if (item.help) {
        body.appendChild(el("div", "problem-help", `Hint: ${asString(item.help)}`));
      }
      row.appendChild(body);

      const line = item.line || 0;
      const col = item.col || 1;
      const actions = el("div", "problem-actions");
      if (/^[EW]\d{4}$/i.test(code)) {
        const expBtn = el("button", "btn btn-sm problem-explain-btn", "Explain");
        expBtn.type = "button";
        expBtn.title = `Explain diagnostic ${code}`;
        expBtn.addEventListener("click", (ev) => {
          ev.stopPropagation();
          explainDiagnostic(code).catch((err) => appendOutputError("diagnostics.explain", err));
        });
        actions.appendChild(expBtn);
      }
      actions.appendChild(el("span", "problem-loc", line ? `L${line}:${col}` : "—"));
      row.appendChild(actions);

      row.addEventListener("click", () => {
        if (line) jumpToLine(line, col);
      });
      list.appendChild(row);
    }
  }

  function renderPackageResult(res, target) {
    state.lastPackage = res;
    const box = $("package-box");
    box.replaceChildren();

    const header = el("div", "pkg-kv");
    header.appendChild(el("span", "pill pill-ok", "Packaged"));
    header.appendChild(el("span", "mono-chip", `target: ${target}`));
    if (res && res.out_dir) {
      header.appendChild(el("span", "mono-chip", asString(res.out_dir)));
    }
    box.appendChild(header);

    const summary = asString(res && res.summary, "Packaging finished.");
    box.appendChild(el("pre", "copilot-code", summary));

    const previewUrl = res && res.preview_url ? asString(res.preview_url) : "";
    if (previewUrl) {
      if (isSafeSameOriginUrl(previewUrl)) {
        state.previewUrl = previewUrl;
        updatePreviewFrame(previewUrl);
        const openBtn = el("button", "btn btn-sm btn-primary", "Open Preview");
        openBtn.type = "button";
        openBtn.addEventListener("click", () => selectCenterTab("preview"));
        const actions = el("div", "pkg-kv");
        actions.appendChild(openBtn);
        actions.appendChild(el("span", "mono-chip", previewUrl));
        box.appendChild(actions);
      } else {
        box.appendChild(el("div", "problem-help", `Ignored non-same-origin preview URL: ${previewUrl}`));
      }
    }
  }

  function updatePreviewFrame(url) {
    const frame = $("preview-frame");
    const empty = $("preview-empty");
    const reload = $("btn-reload-preview");
    const badge = $("preview-badge");
    if (url && isSafeSameOriginUrl(url)) {
      $("preview-url").textContent = url;
      frame.src = url;
      frame.classList.remove("hidden");
      empty.classList.add("hidden");
      reload.disabled = false;
      badge.classList.remove("hidden");
    } else {
      $("preview-url").textContent = "No web preview built yet";
      frame.removeAttribute("src");
      frame.classList.add("hidden");
      empty.classList.remove("hidden");
      reload.disabled = true;
      badge.classList.add("hidden");
    }
  }

  function renderDiff(fixResult) {
    state.lastFix = fixResult || null;
    const body = $("diff-body");
    body.replaceChildren();
    const pill = $("diff-status-pill");
    const meta = $("diff-meta-text");
    const badge = $("diff-badge");
    const canApply = Boolean(fixResult && fixResult.validated && !fixResult.applied && !fixResult.already_ok);

    $("btn-ai-apply").disabled = !canApply;
    $("btn-diff-apply").disabled = !canApply;

    if (!fixResult) {
      pill.className = "pill pill-muted";
      pill.textContent = "No diff yet";
      meta.textContent = "Run AI Fix to preview a validated patch before applying.";
      badge.classList.add("hidden");
      body.appendChild(el("div", "empty-state", "No AI diff generated yet."));
      return;
    }

    badge.classList.remove("hidden");
    if (fixResult.already_ok) {
      pill.className = "pill pill-ok";
      pill.textContent = "Already OK";
      meta.textContent = "No fix needed; checks already pass.";
      badge.className = "tab-count";
      badge.textContent = "✓";
      body.appendChild(el("div", "empty-state", "Your file already passes checks. No patch generated."));
      return;
    }

    if (fixResult.applied) {
      pill.className = "pill pill-ok";
      pill.textContent = "Applied";
      meta.textContent = "Validated fix was written to disk.";
      badge.className = "tab-count";
      badge.textContent = "✓";
    } else if (fixResult.validated) {
      pill.className = "pill pill-ok";
      pill.textContent = "Validated";
      meta.textContent = "Patch passed compiler validation. Ready to apply.";
      badge.className = "tab-count";
      badge.textContent = "1";
    } else {
      pill.className = "pill pill-err";
      pill.textContent = "Validation failed";
      meta.textContent = "Apply Fix is locked until validation passes.";
      badge.className = "tab-count err";
      badge.textContent = "!";
    }

    const valErrors = asArray(fixResult.validation_errors);
    if (valErrors.length) {
      const errWrap = el("div", "copilot-card");
      errWrap.style.margin = "8px 12px";
      errWrap.appendChild(el("div", "copilot-card-head", "Validation errors"));
      for (const ve of valErrors) {
        errWrap.appendChild(el("div", "problem-msg console-err", asString(ve)));
      }
      body.appendChild(errWrap);
    }

    const diffText = asString(fixResult.diff, "");
    if (!diffText.trim()) {
      body.appendChild(el("div", "empty-state", "No unified diff lines returned."));
      return;
    }

    for (const line of diffText.split("\n")) {
      let cls = "diff-line";
      if (line.startsWith("+++") || line.startsWith("---")) cls += " diff-meta";
      else if (line.startsWith("@@")) cls += " diff-hunk";
      else if (line.startsWith("+")) cls += " diff-add";
      else if (line.startsWith("-")) cls += " diff-del";
      body.appendChild(el("div", cls, line || " "));
    }
  }

  function addCopilotCard(title, badgeText, badgeKind, bodyText, codeText, extraNode) {
    const feed = $("copilot-feed");
    const card = el("div", "copilot-card");
    const head = el("div", "copilot-card-head");
    head.appendChild(el("span", "", title));
    if (badgeText) {
      head.appendChild(el("span", "pill " + (badgeKind || "pill-muted"), badgeText));
    }
    card.appendChild(head);

    if (bodyText) {
      // Safe markdown-lite split for fenced code blocks using textContent only
      const segments = asString(bodyText).split(/```/);
      for (let i = 0; i < segments.length; i++) {
        const part = segments[i];
        if (!part.trim()) continue;
        if (i % 2 === 1) {
          const cleaned = part.replace(/^[a-zA-Z0-9_-]+\r?\n/, "");
          card.appendChild(el("pre", "copilot-code", cleaned.trimEnd()));
        } else {
          card.appendChild(el("div", "copilot-text", part.trim()));
        }
      }
    }

    if (codeText) {
      card.appendChild(el("pre", "copilot-code", codeText));
    }
    if (extraNode) {
      card.appendChild(extraNode);
    }
    feed.appendChild(card);
    feed.scrollTop = feed.scrollHeight;
  }

  // Backend Operations
  async function loadInitialState() {
    const results = await Promise.allSettled([
      rpc("workspace.info", {}, "Loading workspace…"),
      rpc("secrets.status", {}, "Checking secrets…"),
      rpc("dap.status", {}, "Checking DAP…"),
      refreshFiles(),
    ]);
    if (results[0].status === "fulfilled") {
      renderWorkspaceInfo(results[0].value);
    } else {
      appendOutputError("workspace.info", results[0].reason);
    }
    if (results[1].status === "fulfilled") {
      renderSecretsStatus(results[1].value);
    } else {
      renderSecretsStatus({ vars: [], keyring_note: "Unable to query secret status from backend." });
    }
    if (results[2].status === "fulfilled") {
      renderDapStatus(results[2].value);
    } else {
      renderDapStatus(null);
    }
    if (results[3].status === "rejected") {
      appendOutputError("fs.list", results[3].reason);
    }
  }

  async function refreshFiles() {
    const res = await rpc("fs.list", {}, "Listing files…");
    const rawList = asArray(res && res.files);
    state.files = rawList
      .map((entry) => (typeof entry === "string" ? entry : asString(entry && entry.path, "")))
      .filter(Boolean)
      .sort((a, b) => a.localeCompare(b));
    renderFileList();
    if (!state.activePath && state.files.length > 0) {
      const firstUl = state.files.find((f) => f.endsWith(".ul")) || state.files[0];
      await openFile(firstUl);
    }
  }

  async function openFile(path) {
    if (!path) return;
    hideAutocomplete();
    hideHoverCard();
    const res = await rpc("fs.read", { path }, `Opening ${basename(path)}…`);
    const resolvedPath = asString(res && res.path, path);
    const content = asString(res && res.content, "");
    state.activePath = resolvedPath;
    state.lastSavedContent = content;
    $("editor").value = content;
    setDirty(false);
    updateActiveEditorChrome(true);
    renderFileList();
    scheduleOutlineRefresh(60);
  }

  async function saveActiveFile(silent = false) {
    if (!state.activePath) return false;
    const content = $("editor").value;
    await rpc("fs.write", { path: state.activePath, content }, `Saving ${basename(state.activePath)}…`);
    state.lastSavedContent = content;
    setDirty(false);
    if (!silent) toast(`Saved ${basename(state.activePath)}`, "ok");
    scheduleOutlineRefresh(60);
    return true;
  }

  async function ensureSavedIfDirty() {
    if (state.activePath && state.dirty) {
      await saveActiveFile(true);
    }
  }

  function suggestUniquePath(baseName) {
    const existing = new Set(state.files);
    if (!existing.has(baseName)) return baseName;
    const dot = baseName.lastIndexOf(".");
    const stem = dot > 0 ? baseName.slice(0, dot) : baseName;
    const ext = dot > 0 ? baseName.slice(dot) : ".ul";
    for (let i = 2; i < 999; i++) {
      const candidate = `${stem}_${i}${ext}`;
      if (!existing.has(candidate)) return candidate;
    }
    return `${stem}_${Date.now()}${ext}`;
  }

  async function createTemplate(template) {
    const defaultNames = {
      calc: "calc.ul",
      web: "web_app.ul",
      rv32e: "rv32e_demo.ul",
    };
    const path = suggestUniquePath(defaultNames[template] || "starter.ul");
    const res = await rpc("fs.create_template", { template, path }, `Creating ${path}…`);
    const createdPath = asString(res && res.path, path);
    const content = asString(res && res.content, "");
    if (!state.files.includes(createdPath)) {
      state.files.push(createdPath);
      state.files.sort((a, b) => a.localeCompare(b));
    }
    state.activePath = createdPath;
    state.lastSavedContent = content;
    $("editor").value = content;
    setDirty(false);
    updateActiveEditorChrome(true);
    renderFileList();
    selectCenterTab("editor");
    if (template === "web") {
      $("target-select").value = "web";
    } else if (template === "rv32e") {
      $("target-select").value = "rv32e-no-alloc";
    }
    scheduleOutlineRefresh(60);
    toast(`Created ${createdPath}`, "ok");
  }

  async function explainDiagnostic(code) {
    const trimmed = asString(code).trim();
    if (!trimmed) return;
    const res = await rpc("diagnostics.explain", { code: trimmed }, `Explaining ${trimmed}…`);
    const body = $("explain-body");
    body.replaceChildren();
    if (!res || !res.found || !res.info) {
      body.appendChild(el("h3", "", trimmed.toUpperCase()));
      body.appendChild(el("p", "", asString(res && res.message, `No documentation found for ${trimmed}.`)));
    } else {
      const info = res.info;
      const head = el("div", "pkg-kv");
      head.appendChild(el("span", asString(info.code, trimmed).startsWith("W") ? "pill pill-warn" : "pill pill-err", asString(info.code, trimmed)));
      head.appendChild(el("h3", "", asString(info.title, "Diagnostic")));
      body.appendChild(head);
      body.appendChild(el("p", "copilot-text", asString(info.explanation, "")));
      if (info.bad_example) {
        body.appendChild(el("div", "explain-section-label", "Before (error)"));
        body.appendChild(el("pre", "copilot-code", asString(info.bad_example)));
      }
      if (info.fixed_example) {
        body.appendChild(el("div", "explain-section-label", "After (fixed)"));
        body.appendChild(el("pre", "copilot-code", asString(info.fixed_example)));
      }
    }
    const dlg = $("explain-dialog");
    if (typeof dlg.showModal === "function") dlg.showModal();
  }

  async function runAutoFix() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    await ensureSavedIfDirty();
    const res = await rpc("diagnostics.fix", { path: state.activePath, dry_run: false }, "Applying auto-fixes…");
    const appliedCount = res && typeof res.applied_count === "number" ? res.applied_count : 0;
    const skippedCount = res && typeof res.skipped_count === "number" ? res.skipped_count : 0;
    const applied = asArray(res && res.applied);
    if (appliedCount > 0) {
      const lines = [
        { cls: "console-meta", text: `> auto-fix ${state.activePath}: applied ${appliedCount} fix(es)` + (skippedCount ? `, skipped ${skippedCount}` : "") + "\n" },
      ];
      for (const edit of applied) {
        const ln = edit && edit.span && edit.span.line ? `L${edit.span.line}: ` : "";
        lines.push(`  ${ln}${asString(edit && edit.description, "fix")}\n`);
      }
      writeOutput(lines, true);
      await openFile(state.activePath);
      await runCheckAndLint();
      toast(`Applied ${appliedCount} auto-fix(es)`, "ok");
    } else if (skippedCount > 0) {
      toast(`No safe fixes applied (${skippedCount} skipped due to overlap).`, "info");
    } else {
      toast("No auto-fixable issues found.", "info");
    }
  }

  async function createNewProject(name, template, rawDir) {
    const cleanName = asString(name).trim();
    const cleanTpl = asString(template).trim() || "cli";
    const cleanDir = asString(rawDir).trim();
    if (!cleanName) {
      toast("Project name is required.", "err");
      return;
    }
    const params = { name: cleanName, template: cleanTpl };
    if (cleanDir) params.dir = cleanDir;
    const res = await rpc("project.new", params, `Scaffolding ${cleanName}…`);
    const createdFiles = asArray(res && res.files_created);
    const createdRoot = asString(res && res.root, "");
    const prefix = cleanDir && cleanDir !== "." ? `${cleanDir.replace(/[\\/]+$/g, "")}/${cleanName}` : cleanName;
    const entryRel = createdFiles.find((f) => f === "src/main.ul")
      || createdFiles.find((f) => f === "src/lib.ul")
      || createdFiles.find((f) => asString(f).endsWith(".ul"))
      || "";
    const workspaceEntry = entryRel ? `${prefix}/${entryRel}` : "";

    writeOutput([
      { cls: "console-meta", text: `> project.new ${cleanName} (${cleanTpl})\n` },
      `  root: ${createdRoot}\n`,
      `  files: ${createdFiles.join(", ")}\n`,
    ], true);

    await refreshFiles();
    if (workspaceEntry && state.files.includes(workspaceEntry)) {
      await openFile(workspaceEntry);
      selectCenterTab("editor");
    }
    toast(`Created project ${cleanName} (${cleanTpl})`, "ok");
  }

  async function createNewFile(rawPath) {
    let path = asString(rawPath).trim();
    if (!path) return;
    if (!path.includes(".")) path += ".ul";
    await rpc("fs.write", { path, content: "// New U-Lang module\n" }, `Creating ${path}…`);
    if (!state.files.includes(path)) {
      state.files.push(path);
      state.files.sort((a, b) => a.localeCompare(b));
    }
    await openFile(path);
    selectCenterTab("editor");
    toast(`Created ${path}`, "ok");
  }

  async function runCheckAndLint() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    const payload = { path: state.activePath, content: $("editor").value };
    const [checkSettled, lintSettled] = await Promise.allSettled([
      rpc("ul.check", payload, "Checking…"),
      rpc("ul.lint", payload, "Linting…"),
    ]);

    const combined = [];
    if (checkSettled.status === "fulfilled") {
      const diags = asArray(checkSettled.value && checkSettled.value.diagnostics);
      for (const d of diags) {
        combined.push({
          source: "check",
          code: d.code || "",
          severity: d.severity || "error",
          message: d.message || "",
          line: d.line || 0,
          col: d.col || 1,
          help: d.help || "",
        });
      }
    } else {
      appendOutputError("ul.check", checkSettled.reason);
    }

    if (lintSettled.status === "fulfilled") {
      const issues = asArray(lintSettled.value && lintSettled.value.issues);
      for (const issue of issues) {
        combined.push({
          source: "lint",
          code: issue.code || "",
          severity: issue.severity || "warning",
          message: issue.message || "",
          line: issue.line || 0,
          col: issue.col || 1,
          help: "",
        });
      }
    } else {
      appendOutputError("ul.lint", lintSettled.reason);
    }

    state.problems = combined;
    renderProblems();
    selectBottomTab("problems");
    if (combined.length === 0) {
      toast("No problems found!", "ok");
    } else {
      toast(`${combined.length} problem(s) reported.`, "err");
    }
  }

  async function runFormat() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    const ed = $("editor");
    const res = await rpc("ul.fmt", { content: ed.value }, "Formatting…");
    const formatted = asString(res && res.formatted, ed.value);
    if (formatted !== ed.value) {
      const top = ed.scrollTop;
      ed.value = formatted;
      ed.scrollTop = top;
      setDirty(ed.value !== state.lastSavedContent);
      updateGutter();
      updateSyntaxHighlight();
      updateCursorStatus();
      scheduleOutlineRefresh(200);
      toast("Formatted", "ok");
    } else {
      toast("Already formatted", "ok");
    }
  }

  async function runCode() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    const res = await rpc("ul.run", { path: state.activePath, content: $("editor").value }, "Running…");
    const code = res && typeof res.exit_code === "number" ? res.exit_code : 0;
    const stdout = asString(res && res.stdout, "");
    const stderr = asString(res && res.stderr, "");
    const segments = [
      { cls: "console-meta", text: `> run ${state.activePath}  (exit ${code})\n` },
    ];
    if (stdout) segments.push(stdout.endsWith("\n") ? stdout : stdout + "\n");
    if (stderr) segments.push({ cls: "console-err", text: stderr.endsWith("\n") ? stderr : stderr + "\n" });
    if (!stdout && !stderr) segments.push({ cls: "console-meta", text: "(no output)\n" });
    writeOutput(segments, true);
    selectBottomTab("output");
    if (code === 0) toast("Run completed", "ok");
  }

  async function runDebugWithTrace() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    const bps = Array.from(getActiveBreakpoints()).sort((a, b) => a - b);
    const res = await rpc("dap.run_with_trace", {
      path: state.activePath,
      content: $("editor").value,
      breakpoints: bps,
    }, "Debugging…");
    const code = res && typeof res.exit_code === "number" ? res.exit_code : 0;
    const backend = asString(res && res.debug_backend, "none");
    const verified = asArray(res && res.verified_breakpoints);
    const note = asString(res && res.note, "");
    const stdout = asString(res && res.stdout, "");
    const stderr = asString(res && res.stderr, "");

    const segments = [
      { cls: "console-meta", text: `> debug ${state.activePath}  (exit ${code})  backend: ${backend}\n` },
      { cls: "console-meta", text: `  breakpoints requested: [${bps.join(", ")}]  verified: [${verified.join(", ")}]\n` },
    ];
    if (note) segments.push({ cls: "console-meta", text: `  note: ${note}\n` });
    if (stdout) segments.push(stdout.endsWith("\n") ? stdout : stdout + "\n");
    if (stderr) segments.push({ cls: "console-err", text: stderr.endsWith("\n") ? stderr : stderr + "\n" });
    if (!stdout && !stderr) segments.push({ cls: "console-meta", text: "(no output)\n" });
    writeOutput(segments, true);
    selectBottomTab("output");
    toast(code === 0 ? `Debug finished (${backend})` : `Debug exited ${code}`, code === 0 ? "ok" : "err");
  }

  async function runPackage() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    await ensureSavedIfDirty();
    const target = $("target-select").value;
    const res = await rpc("ul.package", { target, path: state.activePath }, `Packaging (${target})…`);
    renderPackageResult(res, target);
    selectBottomTab("package");
    if (target === "web" && res && isSafeSameOriginUrl(res.preview_url)) {
      selectCenterTab("preview");
    }
    toast(`Packaged for ${target}`, "ok");
  }

  async function runAiExplain() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    await ensureSavedIfDirty();
    const question = $("ai-prompt").value.trim() || "Explain what this U-Lang program does clearly and concisely.";
    const res = await rpc("ai.explain", { path: state.activePath, question }, "AI explaining…");
    addCopilotCard("Explain", basename(state.activePath), "pill-info", asString(res && res.text, "(no explanation returned)"));
  }

  async function runAiFix(apply = false) {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    if (apply && !(state.lastFix && state.lastFix.validated && !state.lastFix.applied && !state.lastFix.already_ok)) {
      toast("Only validated fixes can be applied.", "err");
      return;
    }
    await ensureSavedIfDirty();
    const res = await rpc("ai.fix", { path: state.activePath, apply: Boolean(apply) }, apply ? "Applying AI fix…" : "AI generating fix…");
    renderDiff(res);
    selectCenterTab("diff");

    if (res && res.already_ok) {
      addCopilotCard("Fix", "Already OK", "pill-ok", "Your file already passes checks.");
      toast("Already OK", "ok");
      return;
    }
    if (apply && res && res.applied) {
      addCopilotCard("Fix Applied", "Validated", "pill-ok", `Applied patch to ${state.activePath}.`);
      await openFile(state.activePath);
      await runCheckAndLint();
      toast("Fix applied!", "ok");
    } else if (res && res.validated) {
      addCopilotCard("Fix Proposed", "Validated", "pill-ok", "Review the AI Diff tab, then click Apply Fix.");
      toast("Validated fix ready in AI Diff", "ok");
    } else {
      const errs = asArray(res && res.validation_errors).join("\n");
      addCopilotCard("Fix", "Failed validation", "pill-err", errs || "Proposed patch did not pass compiler validation.");
      toast("Fix failed validation", "err");
    }
  }

  async function runAiGen() {
    const prompt = $("ai-prompt").value.trim();
    if (!prompt) {
      toast("Describe what you want AI Gen to create.", "err");
      $("ai-prompt").focus();
      return;
    }
    const outPath = $("ai-out-path").value.trim() || suggestUniquePath("ai_gen.ul");
    const res = await rpc("ai.gen", { prompt, out_path: outPath }, "AI generating code…");
    const validated = Boolean(res && res.validated);
    const writtenTo = asString(res && res.written_to, "");
    const errs = asArray(res && res.validation_errors);
    const source = asString(res && res.source, "");

    let extra = null;
    if (writtenTo) {
      extra = el("button", "btn btn-sm", `Open ${basename(writtenTo)}`);
      extra.type = "button";
      extra.addEventListener("click", () => {
        openFile(writtenTo).catch((e) => appendOutputError("fs.read", e));
      });
    }
    addCopilotCard(
      "Generate",
      validated ? "Validated" : "Unvalidated",
      validated ? "pill-ok" : "pill-warn",
      errs.length ? `Validation issues:\n${errs.join("\n")}` : (writtenTo ? `Written to ${writtenTo}` : "Generated source:"),
      source,
      extra
    );
    if (writtenTo) {
      await refreshFiles();
      await openFile(writtenTo);
      toast(`Generated ${writtenTo}`, "ok");
    }
  }

  async function runAiTest() {
    if (!state.activePath) {
      toast("Open or create a .ul file first.", "err");
      return;
    }
    await ensureSavedIfDirty();
    const base = basename(state.activePath).replace(/\.ul$/i, "");
    const outPath = $("ai-out-path").value.trim() || suggestUniquePath(`${base}_test.ul`);
    const res = await rpc("ai.test", { path: state.activePath, out_path: outPath }, "AI generating tests…");
    const validated = Boolean(res && res.validated);
    const writtenTo = asString(res && res.written_to, "");
    const errs = asArray(res && res.validation_errors);
    const source = asString(res && res.source, "");

    let extra = null;
    if (writtenTo) {
      extra = el("button", "btn btn-sm", `Open ${basename(writtenTo)}`);
      extra.type = "button";
      extra.addEventListener("click", () => {
        openFile(writtenTo).catch((e) => appendOutputError("fs.read", e));
      });
    }
    addCopilotCard(
      "Tests",
      validated ? "Validated" : "Unvalidated",
      validated ? "pill-ok" : "pill-warn",
      errs.length ? `Validation issues:\n${errs.join("\n")}` : (writtenTo ? `Tests written to ${writtenTo}` : "Generated test suite:"),
      source,
      extra
    );
    if (writtenTo) {
      await refreshFiles();
      toast(`Created tests: ${writtenTo}`, "ok");
    }
  }

  // Event Wiring
  function bindSafe(id, eventName, handler, label) {
    $(id).addEventListener(eventName, (ev) => {
      Promise.resolve(handler(ev)).catch((err) => appendOutputError(label || id, err));
    });
  }

  function openNewFileModal() {
    const dlg = $("new-file-dialog");
    $("new-file-input").value = "";
    if (typeof dlg.showModal === "function") {
      dlg.showModal();
      $("new-file-input").focus();
    }
  }

  function openNewProjectModal() {
    const dlg = $("new-project-dialog");
    $("new-project-name").value = "";
    $("new-project-dir").value = "";
    if (typeof dlg.showModal === "function") {
      dlg.showModal();
      $("new-project-name").focus();
    }
  }

  function initEvents() {
    $("mode-simple").addEventListener("click", () => setMode("simple"));
    $("mode-pro").addEventListener("click", () => setMode("pro"));
    $("btn-theme").addEventListener("click", toggleTheme);

    bindSafe("btn-check", "click", runCheckAndLint, "Check");
    bindSafe("btn-fmt", "click", runFormat, "Format");
    bindSafe("btn-run", "click", runCode, "Run");
    bindSafe("btn-debug", "click", runDebugWithTrace, "Debug");
    bindSafe("btn-hover", "click", triggerHover, "Hover");
    bindSafe("btn-package", "click", runPackage, "Package");
    bindSafe("btn-save", "click", () => saveActiveFile(false), "Save");
    bindSafe("btn-refresh-files", "click", refreshFiles, "fs.list");

    $("btn-new-file").addEventListener("click", openNewFileModal);
    $("btn-empty-new").addEventListener("click", openNewFileModal);
    $("new-file-cancel").addEventListener("click", () => $("new-file-dialog").close());
    $("new-file-form").addEventListener("submit", (ev) => {
      ev.preventDefault();
      const val = $("new-file-input").value;
      $("new-file-dialog").close();
      createNewFile(val).catch((err) => appendOutputError("fs.write", err));
    });

    $("btn-new-project").addEventListener("click", openNewProjectModal);
    $("new-project-cancel").addEventListener("click", () => $("new-project-dialog").close());
    $("new-project-form").addEventListener("submit", (ev) => {
      ev.preventDefault();
      const name = $("new-project-name").value;
      const tpl = $("new-project-template").value;
      const dir = $("new-project-dir").value;
      $("new-project-dialog").close();
      createNewProject(name, tpl, dir).catch((err) => appendOutputError("project.new", err));
    });

    $("explain-close").addEventListener("click", () => $("explain-dialog").close());

    document.querySelectorAll("[data-template]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tpl = btn.getAttribute("data-template");
        createTemplate(tpl).catch((err) => appendOutputError("fs.create_template", err));
      });
    });

    $("file-filter").addEventListener("input", renderFileList);

    $("tab-editor").addEventListener("click", () => selectCenterTab("editor"));
    $("tab-preview").addEventListener("click", () => selectCenterTab("preview"));
    $("tab-diff").addEventListener("click", () => selectCenterTab("diff"));

    $("btab-output").addEventListener("click", () => selectBottomTab("output"));
    $("btab-problems").addEventListener("click", () => selectBottomTab("problems"));
    $("btab-package").addEventListener("click", () => selectBottomTab("package"));

    $("btn-clear-output").addEventListener("click", () => writeOutput([], true));
    $("btn-reload-preview").addEventListener("click", () => {
      if (state.previewUrl && isSafeSameOriginUrl(state.previewUrl)) {
        $("preview-frame").src = state.previewUrl;
      }
    });
    bindSafe("btn-preview-pkg", "click", async () => {
      $("target-select").value = "web";
      await runPackage();
    }, "Package Web");

    bindSafe("btn-auto-fix", "click", runAutoFix, "Auto-Fix");
    bindSafe("btn-ai-fix-problems", "click", () => runAiFix(false), "AI Fix");
    bindSafe("btn-ai-explain", "click", runAiExplain, "AI Explain");
    bindSafe("btn-ai-fix", "click", () => runAiFix(false), "AI Fix");
    bindSafe("btn-ai-gen", "click", runAiGen, "AI Gen");
    bindSafe("btn-ai-test", "click", runAiTest, "AI Test");
    bindSafe("btn-ai-apply", "click", () => runAiFix(true), "Apply Fix");
    bindSafe("btn-diff-apply", "click", () => runAiFix(true), "Apply Fix");

    // Gutter breakpoint clicks
    $("editor-gutter").addEventListener("click", (ev) => {
      const row = ev.target && ev.target.closest ? ev.target.closest(".gutter-line") : null;
      if (!row) return;
      const lineNum = parseInt(row.dataset.line, 10);
      if (lineNum > 0) toggleBreakpoint(lineNum, row);
    });

    // Editor input, scroll sync, syntax highlight, LSP shortcuts, Tab = 4 spaces, Ctrl+S, Ctrl+Enter
    const ed = $("editor");
    ed.addEventListener("input", (ev) => {
      updateGutter();
      updateSyntaxHighlight();
      updateCursorStatus();
      hideHoverCard();
      if (state.activePath) {
        setDirty(ed.value !== state.lastSavedContent);
        scheduleOutlineRefresh(450);
        const cur = getCursorPosition();
        const data = ev && typeof ev.data === "string" ? ev.data : "";
        if (data === "." || (data === " " && /\bimport $/.test(cur.lineTextBefore))) {
          triggerAutocomplete(false);
        } else if (state.acOpen) {
          if (/[A-Za-z0-9_]$/.test(cur.lineTextBefore)) {
            triggerAutocomplete(false);
          } else {
            hideAutocomplete();
          }
        }
      }
    });
    ed.addEventListener("scroll", () => {
      syncEditorScroll();
      if (state.acOpen) hideAutocomplete();
    });
    ed.addEventListener("blur", () => {
      window.setTimeout(() => hideAutocomplete(), 120);
    });
    ed.addEventListener("click", () => {
      updateCursorStatus();
      hideAutocomplete();
    });
    ed.addEventListener("keyup", (ev) => {
      updateCursorStatus();
      if (state.acOpen && (ev.key === "ArrowLeft" || ev.key === "ArrowRight" || ev.key === "Home" || ev.key === "End")) {
        hideAutocomplete();
      }
    });
    ed.addEventListener("keydown", (ev) => {
      // Autocomplete navigation when open
      if (state.acOpen) {
        if (ev.key === "ArrowDown") {
          ev.preventDefault();
          state.acIndex = (state.acIndex + 1) % state.acItems.length;
          renderAutocomplete();
          return;
        }
        if (ev.key === "ArrowUp") {
          ev.preventDefault();
          state.acIndex = (state.acIndex - 1 + state.acItems.length) % state.acItems.length;
          renderAutocomplete();
          return;
        }
        if (ev.key === "Enter" || ev.key === "Tab") {
          ev.preventDefault();
          const chosen = state.acItems[state.acIndex];
          if (chosen) applyAutocompleteItem(chosen);
          return;
        }
        if (ev.key === "Escape") {
          ev.preventDefault();
          hideAutocomplete();
          return;
        }
      }

      if (ev.key === "Escape") {
        hideHoverCard();
        return;
      }

      // Ctrl+Space -> lsp.complete
      if (ev.ctrlKey && !ev.altKey && (ev.code === "Space" || ev.key === " ")) {
        ev.preventDefault();
        triggerAutocomplete(true);
        return;
      }

      // F1 or Ctrl+K -> lsp.hover
      if (ev.key === "F1" || ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k")) {
        ev.preventDefault();
        triggerHover().catch((err) => appendOutputError("lsp.hover", err));
        return;
      }

      // F12 -> lsp.goto_def
      if (ev.key === "F12") {
        ev.preventDefault();
        triggerGotoDef().catch((err) => appendOutputError("lsp.goto_def", err));
        return;
      }

      if (ev.key === "Tab") {
        ev.preventDefault();
        const start = ed.selectionStart;
        const end = ed.selectionEnd;
        const value = ed.value;
        if (ev.shiftKey) {
          const lineStart = value.lastIndexOf("\n", Math.max(0, start - 1)) + 1;
          const chunk = value.slice(lineStart, end);
          const unindented = chunk.replace(/^ {1,4}/gm, "");
          const diff = chunk.length - unindented.length;
          ed.value = value.slice(0, lineStart) + unindented + value.slice(end);
          ed.selectionStart = Math.max(lineStart, start - Math.min(4, start - lineStart));
          ed.selectionEnd = Math.max(ed.selectionStart, end - diff);
        } else {
          ed.value = value.slice(0, start) + "    " + value.slice(end);
          ed.selectionStart = start + 4;
          ed.selectionEnd = start + 4;
        }
        updateGutter();
        updateSyntaxHighlight();
        updateCursorStatus();
        if (state.activePath) {
          setDirty(ed.value !== state.lastSavedContent);
          scheduleOutlineRefresh(450);
        }
        return;
      }
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "s") {
        ev.preventDefault();
        saveActiveFile(false).catch((err) => appendOutputError("Save", err));
        return;
      }
      if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter") {
        ev.preventDefault();
        runCode().catch((err) => appendOutputError("Run", err));
      }
    });

    window.addEventListener("keydown", (ev) => {
      if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "s" && document.activeElement !== ed) {
        ev.preventDefault();
        saveActiveFile(false).catch((err) => appendOutputError("Save", err));
      } else if (ev.key === "Escape") {
        hideAutocomplete();
        hideHoverCard();
      }
    });
  }

  // Boot
  initEvents();
  updateActiveEditorChrome();
  renderProblems();
  loadInitialState().catch((err) => appendOutputError("boot", err));
})();
</script>
</body>
</html>
"####;

#[cfg(test)]
mod tests {
    use super::studio_index_html;

    #[test]
    fn studio_index_html_has_token_and_rpc_contract() {
        let html = studio_index_html();
        assert!(html.contains("__UL_STUDIO_TOKEN__"));
        assert!(html.contains("X-UL-Studio-Token"));
        assert!(html.contains("/rpc"));

        for method in [
            "workspace.info",
            "secrets.status",
            "fs.list",
            "fs.read",
            "fs.write",
            "fs.create_template",
            "project.new",
            "diagnostics.explain",
            "diagnostics.fix",
            "ul.check",
            "ul.fmt",
            "ul.lint",
            "ul.run",
            "ul.package",
            "ai.explain",
            "ai.fix",
            "ai.gen",
            "ai.test",
            "lsp.complete",
            "lsp.hover",
            "lsp.goto_def",
            "lsp.symbols",
            "dap.status",
            "dap.run_with_trace",
        ] {
            assert!(html.contains(method), "missing RPC method: {method}");
        }

        for target in [
            "web",
            "android-apk",
            "windows",
            "linux-x86_64",
            "linux-aarch64",
            "linux-riscv64",
            "rv32e-no-alloc",
        ] {
            assert!(html.contains(target), "missing package target: {target}");
        }
    }

    #[test]
    fn studio_index_html_is_offline_and_secure() {
        let html = studio_index_html();
        assert!(!html.contains("http://"), "must not contain http:// links");
        assert!(!html.contains("https://"), "must not contain https:// links");
        assert!(!html.contains("localStorage"), "must not use localStorage");
        assert!(!html.contains("sessionStorage"), "must not use sessionStorage");
        assert!(!html.contains("innerHTML"), "must not use innerHTML");
        assert!(!html.contains("outerHTML"), "must not use outerHTML");
        assert!(!html.contains("document.write"), "must not use document.write");
        assert!(
            !html.contains("type=\"password\""),
            "must not contain secret/password inputs"
        );
    }

    #[test]
    fn studio_index_html_has_expected_structure_and_controls() {
        let html = studio_index_html();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("prefers-color-scheme: dark"));
        assert!(html.contains("sandbox=\"allow-scripts allow-same-origin\""));
        assert!(html.contains("Arreglar con IA"));
        assert!(html.contains("Calculadora"));
        assert!(html.contains("RV32E no-alloc"));
        assert!(html.contains("id=\"editor-highlight\""));
        assert!(html.contains("id=\"autocomplete-popup\""));
        assert!(html.contains("id=\"hover-card\""));
        assert!(html.contains("id=\"outline-list\""));
        assert!(html.contains("id=\"dap-status-wrap\""));
        assert!(html.contains("id=\"btn-debug\""));
        assert!(html.contains("id=\"btn-hover\""));
        assert!(html.contains("id=\"btn-auto-fix\""));
        assert!(html.contains("id=\"btn-new-project\""));
        assert!(html.contains("id=\"new-project-dialog\""));
        assert!(html.contains("id=\"explain-dialog\""));
    }
}
