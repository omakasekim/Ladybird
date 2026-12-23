// Ladybird web client. No dependencies, no build step: this file, lb_web.js (wasm-bindgen
// glue) and lb_web_bg.wasm (VT parser + grid, crates/lb-web). See docs/web.md.
import init, { WebTerm, encode_key, paste_bytes, ctrl_byte, mouse_report, alt_scroll } from './lb_web.js';

const $ = (id) => document.getElementById(id);
const IS_MAC = /Mac|iPhone|iPad|iPod/.test(navigator.platform || navigator.userAgent);
const TOUCH = matchMedia('(pointer: coarse)').matches;
const FAMILY = 'ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, "DejaVu Sans Mono", ' +
  '"Noto Sans Mono", "Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans CJK KR", monospace';
const BASE_PX = TOUCH ? 12 : 13;
const MIN_PX = 8;
const LINE = 1.22;
const SCROLLBACK = 5000;
const NARROW = 640;
const PAD = 4; // css px around the grid (app.css .pane canvas margin)

// Flags and colour encoding: crates/lb-web/src/emu.rs.
const F = { BOLD: 1, DIM: 2, ITALIC: 4, UL: 8, DUL: 16, CURL: 32, DOT: 64, DASH: 128, INV: 256,
  HID: 512, STRIKE: 1024, WIDE: 2048, SPACER: 4096, LSPACER: 8192, EXTRA: 16384 };
const ANY_UL = F.UL | F.DUL | F.CURL | F.DOT | F.DASH;
const M = { APP_CURSOR: 16, BRACKETED: 64, ALT: 256, ALT_SCROLL: 16384, MOUSE: 1024 | 2048 | 4096,
  MOTION: 4096, PIXELS: 32768 };
// Mouse buttons and actions: crates/lb-web/src/mouse.rs.
const MB = { LEFT: 0, MIDDLE: 1, RIGHT: 2, NONE: 3, UP: 4, DOWN: 5, WLEFT: 6, WRIGHT: 7, BACK: 8, FWD: 9 };
const MA = { PRESS: 0, RELEASE: 1, MOVE: 2 };
const ZOOM_MIN = 0.5, ZOOM_MAX = 3;
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
const store = (k, v) => { try { if (v === null) localStorage.removeItem(k); else localStorage.setItem(k, v); } catch { /* private mode */ } };
const load = (k) => { try { return localStorage.getItem(k); } catch { return null; } };

const THEMES = {
  dark: { background: '#141518', foreground: '#d8dade', cursor: '#e5484d', selection: '#2c3039',
    ansi: ['#1c1d21', '#e5484d', '#5fb36f', '#e0a43a', '#5b8def', '#b07cd8', '#4fb3b8', '#c9ccd2',
      '#5c616b', '#f2686c', '#7ccb8a', '#f0bd5e', '#7fa6f5', '#c79ae4', '#6fcbd0', '#f1f2f4'],
    ui: { accent: '#e5484d', sidebar: '#111215', border: '#26282d', muted: '#8b9099',
      working: '#9aa1ad', waiting: '#e0a43a', done: '#4fa864', failed: '#e5484d' }, appearance: 'dark' },
  light: { background: '#fbfbfa', foreground: '#1f2227', cursor: '#d6343a', selection: '#dde2ea',
    ansi: ['#1f2227', '#c9302f', '#2f8a45', '#a86b08', '#2f63c9', '#8a4fb8', '#1f8a90', '#e4e5e7',
      '#6b7079', '#e0484b', '#3fa258', '#c4840e', '#4a7de0', '#a167cc', '#2aa1a8', '#f6f6f5'],
    ui: { accent: '#d6343a', sidebar: '#f3f3f1', border: '#e2e2df', muted: '#6b7079',
      working: '#7b828c', waiting: '#b87809', done: '#2f8a45', failed: '#d6343a' }, appearance: 'light' },
};

// ------------------------------------------------------------------ state

const S = {
  token: null, ws: null, opened: false, failures: 0, retry: null,
  role: 'owner', label: null, model: null, session: null, tab: null, focus: null,
  views: new Map(), // pane number -> View
  theme: null, palette: null, fit: false, ctrl: false, alt: false,
  nextId: 1, pending: new Map(),
  everOpened: false, attempt: 0, retryAt: 0,
  zoom: clamp(Number(load('lb.zoom')) || 1, ZOOM_MIN, ZOOM_MAX),
};

const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
const rgbHex = (r, g, b) => '#' + [r, g, b].map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');
const num = (id) => Number(String(id).replace(/^p/, '')) >>> 0;

function basePalette(t) {
  const p = t.ansi.slice(0, 16);
  const lv = [0, 95, 135, 175, 215, 255];
  for (let i = 0; i < 216; i++) p.push(rgbHex(lv[Math.floor(i / 36)], lv[Math.floor(i / 6) % 6], lv[i % 6]));
  for (let i = 0; i < 24; i++) { const v = 8 + 10 * i; p.push(rgbHex(v, v, v)); }
  p.push(t.foreground, t.background, t.cursor); // 256 fg, 257 bg, 258 cursor
  return p;
}

function applyTheme(t) {
  S.theme = t;
  S.palette = basePalette(t);
  const r = document.documentElement.style;
  const set = (k, v) => r.setProperty(k, v);
  set('--bg', t.background); set('--fg', t.foreground); set('--sel', t.selection);
  set('--accent', t.ui.accent); set('--border', t.ui.border); set('--muted', t.ui.muted);
  set('--bar', t.ui.sidebar); set('--working', t.ui.working); set('--waiting', t.ui.waiting);
  set('--done', t.ui.done); set('--failed', t.ui.failed);
  r.colorScheme = t.appearance === 'light' ? 'light' : 'dark';
  document.querySelector('meta[name=theme-color]')?.setAttribute('content', t.ui.sidebar);
  for (const v of S.views.values()) { v.pal = null; v.term?.touch_all(); v.schedule(); }
}

// ------------------------------------------------------------------ connection

function readToken() {
  const h = new URLSearchParams(location.hash.slice(1));
  const t = h.get('token');
  if (t) {
    sessionStorage.setItem('lb.token', t);
    if (h.get('pane')) sessionStorage.setItem('lb.pane', h.get('pane'));
    // Keep the token out of history, bookmarks and screenshots of the address bar. `/app/`
    // rather than `/app`: the service worker (scope /app/) serves reloads offline.
    history.replaceState(null, '', location.pathname === '/app' ? '/app/' : location.pathname + location.search);
  }
  // A token remembered on this device (opt-in, menu) for the home-screen app.
  return t || sessionStorage.getItem('lb.token') || load('lb.token');
}

const validToken = (t) => typeof t === 'string' && /^[A-Za-z0-9_-]{16,200}$/.test(t);

function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    if (!S.ws || S.ws.readyState !== 1) { reject(new Error('offline')); return; }
    const id = S.nextId++;
    S.pending.set(id, { resolve, reject });
    S.ws.send(JSON.stringify({ id, method, params }));
  });
}

function sendInput(view, bytes, keepView) {
  if (!bytes || !bytes.length || !canType(view) || !S.ws || S.ws.readyState !== 1) return;
  const n = view.num;
  // Large pastes go out in 64 KiB frames.
  for (let off = 0; off < bytes.length; off += 65536) {
    const part = bytes.subarray(off, Math.min(bytes.length, off + 65536));
    const f = new Uint8Array(5 + part.length);
    f[0] = 2; f[1] = n & 255; f[2] = (n >>> 8) & 255; f[3] = (n >>> 16) & 255; f[4] = (n >>> 24) & 255;
    f.set(part, 5);
    S.ws.send(f);
  }
  if (!keepView && view.term && view.term.display_offset() > 0) { view.term.scroll_to_bottom(); view.schedule(); }
}
const enc = new TextEncoder();
const sendText = (view, s) => sendInput(view, enc.encode(s));
const canType = (view) => !!view && S.role !== 'viewer' && view.live;

function connect() {
  clearTimeout(S.retry);
  S.retry = null;
  setConn('wait');
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  let ws;
  try {
    ws = new WebSocket(`${proto}//${location.host}/ws`, ['ladybird', 'lb.token.' + S.token]);
  } catch (e) { showLogin('Could not open a connection.'); return; }
  ws.binaryType = 'arraybuffer';
  S.ws = ws; S.opened = false;
  ws.onopen = () => onOpen(ws).catch((e) => toast(String(e.message || e)));
  ws.onmessage = (e) => onMessage(e.data);
  ws.onclose = () => onClose(ws);
}

async function onOpen(ws) {
  if (ws !== S.ws) return;
  S.opened = true; S.failures = 0; S.attempt = 0; S.everOpened = true;
  setConn('ok');
  $('login').hidden = true; $('bar').hidden = false;
  await call('conn.binary');
  const info = await call('server.info');
  S.role = info.role || 'owner';
  S.label = info.label || null;
  call('presence.set', { name: localStorage.getItem('lb.name') || 'web' }).catch(() => {});
  const kinds = ['state.changed', 'pane.status', 'pane.title', 'pane.exited', 'config.changed'];
  // Program clipboard writes (OSC 52) are offered to the owner only; the server never sends
  // them to share guests either (share.rs scoped_event).
  if (S.role === 'owner') kinds.push('clipboard');
  await call('events.subscribe', { kinds });
  if (S.role === 'owner') loadTheme();
  updateChrome();
  for (const v of S.views.values()) v.attached = false;
  applyState(await call('state.get'));
  if (!TOUCH) focusInput();
}

async function onClose(ws) {
  if (ws !== S.ws) return;
  for (const p of S.pending.values()) p.reject(new Error('disconnected'));
  S.pending.clear();
  setConn('bad');
  for (const v of S.views.values()) { v.attached = false; v.attaching = false; }
  // A refused handshake and an unreachable server look the same to a WebSocket. Ask the
  // server something harmless: if it answers, the token is the problem.
  if (!S.opened && (await reachable()) && ++S.failures >= 3) {
    if (ws !== S.ws) return;
    if (load('lb.token') === S.token) store('lb.token', null);
    showLogin('Could not connect. The token may be wrong, expired or revoked.');
    return;
  }
  if (ws !== S.ws) return;
  // Exponential backoff with jitter: 0.5 s, 1 s, 2 s ... 15 s.
  const delay = Math.min(15000, 500 * 2 ** Math.min(S.attempt++, 5)) * (0.85 + Math.random() * 0.3);
  S.retryAt = Date.now() + delay;
  S.retry = setTimeout(connect, delay);
  showReconnect();
}

async function reachable() {
  try {
    // Not a cached shell file, so the service worker lets it through; any answer (a 404) will do.
    await fetch('/app/ping', { cache: 'no-store', credentials: 'omit' });
    return true;
  } catch { return false; }
}

// The "reconnecting" pill: counts down to the next attempt; a click retries now.
let pillTimer = null;
function showReconnect() {
  const p = $('reconn');
  clearInterval(pillTimer);
  const tick = () => {
    if (!S.token || !$('login').hidden) { p.hidden = true; clearInterval(pillTimer); return; }
    const s = S.retry ? Math.max(0, Math.ceil((S.retryAt - Date.now()) / 1000)) : 0;
    p.textContent = s > 0 ? `Reconnecting in ${s} s` : 'Reconnecting…';
    p.hidden = false;
  };
  tick();
  pillTimer = setInterval(tick, 500);
}
function retryNow() {
  if (S.retry && S.token) { S.attempt = 0; connect(); }
}
window.addEventListener('online', retryNow);
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') retryNow(); });

function onMessage(data) {
  if (typeof data === 'string') {
    let m;
    try { m = JSON.parse(data); } catch { return; }
    if (m.event) { onEvent(m.event, m.data || {}); return; }
    const p = S.pending.get(m.id);
    if (!p) return;
    S.pending.delete(m.id);
    if (m.error) p.reject(Object.assign(new Error(m.error.message || m.error.code), { code: m.error.code }));
    else p.resolve(m.result);
    return;
  }
  const b = new Uint8Array(data);
  if (b.length < 5) return;
  const kind = b[0];
  const n = (b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24)) >>> 0;
  const v = S.views.get(n);
  // Output queued before our attach answer is already inside its snapshot.
  if (!v || !v.term || v.attaching || !v.attached) return;
  if (kind === 1) { v.term.feed(b.subarray(5)); v.afterFeed(); }
  else if (kind === 3) {
    // A resync snapshot (after an overflow) is the server's truth: no re-attach for it.
    v.term.reset(); v.imgs.clear();
    v.term.feed(b.subarray(5));
    v.term.gfx_resync();
    v.schedule();
  }
}

function onEvent(kind, d) {
  if (kind === 'clipboard') { onClipboard(d); return; }
  if (kind === 'state.changed') applyState(d);
  else if (kind === 'pane.status' || kind === 'pane.title' || kind === 'pane.exited') {
    const p = S.model?.panes?.[d.pane];
    if (!p) return;
    if (d.status) p.status = d.status;
    if (d.title !== undefined) p.title = d.title;
    if (kind === 'pane.exited') p.exit_code = d.exit_code;
    renderTabs();
  } else if (kind === 'config.changed' && S.role === 'owner') loadTheme();
}

async function loadTheme() {
  try {
    const cfg = await call('config.get');
    const list = (await call('themes.list')).themes || [];
    const want = String(cfg.theme || '').toLowerCase();
    const t = list.find((x) => String(x.name).toLowerCase() === want);
    if (t && Array.isArray(t.ansi) && t.ansi.length === 16) applyTheme(t);
  } catch { /* keep the default */ }
}

// ------------------------------------------------------------------ model → views

function applyState(st) {
  if (!st || !Array.isArray(st.sessions)) return;
  S.model = st;
  const sessions = st.sessions;
  if (!sessions.find((s) => s.id === S.session)) {
    const want = sessionStorage.getItem('lb.pane');
    const withPane = want && sessions.find((s) => s.tabs.some((t) => paneIds(t.layout).includes(want)));
    S.session = (withPane || sessions[0])?.id ?? null;
  }
  const sess = sessions.find((s) => s.id === S.session);
  if (sess && !sess.tabs.find((t) => t.id === S.tab)) {
    const want = sessionStorage.getItem('lb.pane');
    const t = (want && sess.tabs.find((t) => paneIds(t.layout).includes(want))) ||
      sess.tabs.find((t) => t.id === sess.active_tab) || sess.tabs[0];
    S.tab = t?.id ?? null;
    if (want && t && paneIds(t.layout).includes(want)) S.focus = want;
  }
  renderTabs();
  layout();
}

function paneIds(node, out = []) {
  if (!node) return out;
  if (node.pane) out.push(node.pane);
  else for (const c of node.children || []) paneIds(c, out);
  return out;
}

function currentTab() {
  const s = S.model?.sessions.find((x) => x.id === S.session);
  return s?.tabs.find((t) => t.id === S.tab) || null;
}

const RANK = { failed: 4, waiting: 3, working: 2, done: 1, idle: 0 };
function tabState(t) {
  let best = 'idle';
  for (const id of paneIds(t.layout)) {
    const st = S.model.panes[id]?.status?.state || 'idle';
    if ((RANK[st] ?? 0) > RANK[best]) best = st;
  }
  return best;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

let tabsShown = '';
function renderTabs() {
  const nav = $('tabs');
  const keepScroll = nav.scrollLeft;
  nav.replaceChildren();
  const m = S.model;
  if (!m) return;
  const sessions = m.sessions;
  if (sessions.length > 1) {
    const sel = el('select', 'sess pick');
    sel.setAttribute('aria-label', 'Session');
    for (const s of sessions) {
      const o = el('option', '', s.name || s.id);
      o.value = s.id;
      o.selected = s.id === S.session;
      sel.append(o);
    }
    sel.onchange = () => { S.session = sel.value; S.tab = null; S.focus = null; applyState(S.model); };
    nav.append(sel, el('span', 'sep'));
  } else if (sessions[0]) {
    nav.append(el('span', 'sess', sessions[0].name || sessions[0].id));
  }
  const sess = sessions.find((s) => s.id === S.session);
  for (const t of sess?.tabs || []) {
    const b = el('button', 'tab' + (t.id === S.tab ? ' on' : ''));
    b.type = 'button';
    const st = tabState(t);
    b.append(el('i', 'dot ' + st), el('span', '', tabTitle(t)));
    b.title = tabTitle(t);
    b.onclick = () => { S.tab = t.id; S.focus = null; renderTabs(); layout(); };
    nav.append(b);
  }
  // Narrow screens show one pane at a time: chips pick it.
  const tab = currentTab();
  const ids = tab ? visibleIds(tab) : [];
  if (narrow() && ids.length > 1) {
    nav.append(el('span', 'sep'));
    for (const id of ids) {
      const p = m.panes[id];
      const c = el('button', 'chip' + (id === S.focus ? ' on' : ''));
      c.type = 'button';
      c.append(el('i', 'dot ' + (p?.status?.state || 'idle')), el('span', '', p?.label || p?.title || id));
      c.onclick = () => { S.focus = id; renderTabs(); layout(); };
      nav.append(c);
    }
  }
  // A phone's bar fits two or three tabs. Re-rendering (status dots change all the time) keeps
  // where the user scrolled it; switching tab or pane brings the current one into view.
  nav.scrollLeft = keepScroll;
  const shown = `${S.session}/${S.tab}/${S.focus}`;
  if (shown !== tabsShown) for (const on of nav.querySelectorAll('.tab.on, .chip.on')) {
    const nr = nav.getBoundingClientRect(), r = on.getBoundingClientRect();
    if (r.left < nr.left) nav.scrollLeft -= nr.left - r.left + 8;
    else if (r.right > nr.right) nav.scrollLeft += r.right - nr.right + 8;
  }
  tabsShown = shown;
  const active = tab && m.panes[S.focus || tab.active_pane];
  document.title = (active ? (active.label || active.title || 'Ladybird') + ' · ' : '') + 'Ladybird';
}

function tabTitle(t) {
  if (t.title) return t.title;
  const p = S.model.panes[t.active_pane];
  return p?.label || p?.title || t.id;
}

const narrow = () => $('work').clientWidth < NARROW;
const visibleIds = (tab) => (tab.zoomed ? [tab.zoomed] : paneIds(tab.layout));

function rects(node, x, y, w, h, out) {
  if (!node) return out;
  if (node.pane) { out.push({ id: node.pane, x, y, w, h }); return out; }
  const kids = node.children || [];
  const row = node.split === 'row';
  let off = 0;
  kids.forEach((c, i) => {
    const r = Number(node.ratios?.[i]) || 1 / kids.length;
    if (row) { rects(c, x + off, y, w * r, h, out); off += w * r; }
    else { rects(c, x, y + off, w, h * r, out); off += h * r; }
  });
  return out;
}

function layout() {
  const work = $('work');
  const tab = currentTab();
  const W = work.clientWidth, H = work.clientHeight;
  let rs = [];
  if (tab) {
    const ids = visibleIds(tab);
    if (!S.focus || !ids.includes(S.focus)) S.focus = ids.includes(tab.active_pane) ? tab.active_pane : ids[0];
    if (tab.zoomed) rs = [{ id: tab.zoomed, x: 0, y: 0, w: 1, h: 1 }];
    else if (narrow() && ids.length > 1) rs = [{ id: S.focus, x: 0, y: 0, w: 1, h: 1 }];
    else rs = rects(tab.layout, 0, 0, 1, 1, []);
  }
  const keep = new Set();
  for (const r of rs) {
    const p = S.model.panes[r.id];
    if (!p) continue;
    const n = num(r.id);
    keep.add(n);
    let v = S.views.get(n);
    if (!v) { v = new View(r.id, n); S.views.set(n, v); work.append(v.el); }
    const x0 = Math.round(r.x * W), y0 = Math.round(r.y * H);
    v.place(x0, y0, Math.round((r.x + r.w) * W) - x0, Math.round((r.y + r.h) * H) - y0, p);
    v.setFocus(r.id === S.focus);
  }
  for (const [n, v] of S.views) if (!keep.has(n)) { v.destroy(); S.views.delete(n); }
  work.querySelector('.empty')?.remove();
  if (!rs.length) work.append(el('div', 'empty', S.model ? 'Nothing shared here.' : 'Connecting…'));
  updateChrome();
  if (S.fit) fitSoon();
  placeIme();
}

function updateChrome() {
  const who = $('who');
  who.hidden = S.role === 'owner';
  who.textContent = S.role === 'viewer' ? 'view only' : 'guest' + (S.label ? ' · ' + S.label : '');
  if (S.role === 'viewer' && S.label) who.textContent = 'view only · ' + S.label;
  $('fit').hidden = S.role !== 'owner';
  $('fit').classList.toggle('on', S.fit);
  $('keys').hidden = !(TOUCH && S.role !== 'viewer' && S.views.size > 0);
}

// ------------------------------------------------------------------ glyph atlas

const atlases = new Map();
class Atlas {
  constructor(key, font, cw, ch, base) {
    this.font = font; this.cw = cw; this.ch = ch; this.base = base;
    this.size = 2048;
    this.c = typeof OffscreenCanvas === 'function' ? new OffscreenCanvas(this.size, this.size) : el('canvas');
    this.c.width = this.size; this.c.height = this.size;
    this.x = this.c.getContext('2d', { alpha: true });
    this.map = new Map(); this.px = 0; this.py = 0;
  }
  get(text, bold, italic, color, wide) {
    const key = text + '\u0001' + (bold ? 1 : 0) + (italic ? 2 : 0) + color + (wide ? 'w' : '');
    let g = this.map.get(key);
    if (g) return g;
    const w = this.cw * (wide ? 2 : 1), h = this.ch;
    if (this.px + w > this.size) { this.px = 0; this.py += h; }
    if (this.py + h > this.size) { this.map.clear(); this.px = 0; this.py = 0; this.x.clearRect(0, 0, this.size, this.size); }
    g = { x: this.px, y: this.py, w, h };
    this.px += w;
    const x = this.x;
    x.save();
    x.beginPath(); x.rect(g.x, g.y, w, h); x.clip();
    x.font = (italic ? 'italic ' : '') + (bold ? '600 ' : '') + this.font;
    x.fillStyle = color;
    x.textBaseline = 'alphabetic';
    // Squeeze glyphs that are wider than their cells (fallback fonts), never stretch.
    const mw = x.measureText(text).width;
    if (mw > w + 0.5) {
      x.translate(g.x, 0); x.scale(w / mw, 1); x.fillText(text, 0, g.y + this.base);
    } else {
      x.fillText(text, g.x + (wide && mw < w ? (w - mw) / 2 : 0), g.y + this.base);
    }
    x.restore();
    this.map.set(key, g);
    return g;
  }
}

const measurer = el('canvas').getContext('2d');
let advanceK = 0, ascentK = 0.8, descentK = 0.2;
function measureFont() {
  measurer.font = `100px ${FAMILY}`;
  const m = measurer.measureText('MMMMMMMMMM');
  advanceK = m.width / 1000;
  if (m.fontBoundingBoxAscent) { ascentK = m.fontBoundingBoxAscent / 100; descentK = m.fontBoundingBoxDescent / 100; }
}

function metrics(px) {
  const dpr = window.devicePixelRatio || 1;
  const fpx = px * dpr;
  const cw = Math.max(1, Math.round(advanceK * fpx));
  const ch = Math.max(2, Math.round(LINE * fpx));
  const base = Math.round((ch - (ascentK + descentK) * fpx) / 2 + ascentK * fpx);
  const key = `${fpx}`;
  let a = atlases.get(key);
  if (a) atlases.delete(key); // re-inserted below: Map order is least recently used first
  else a = new Atlas(key, `${fpx}px ${FAMILY}`, cw, ch, base);
  atlases.set(key, a);
  // A pinch walks through many sizes: keep a few atlases (16 MB each), not one per size.
  while (atlases.size > 4) atlases.delete(atlases.keys().next().value);
  return { px, dpr, cw, ch, base, atlas: a };
}

// ------------------------------------------------------------------ images

// Decoded images, shared by every pane and by re-attaches (a snapshot re-sends the same bytes):
// key = content hash. Bitmaps past the budget are closed, least recently drawn first, and decoded
// again from their Blob when they come back into view.
const IMG = { cache: new Map(), bytes: 0, max: (TOUCH ? 96 : 256) << 20 };
let imgFrame = 0;

function imgKey(d, fmt, w, h, z) {
  let x = 0x811c9dc5;
  const step = Math.max(1, Math.floor(d.length / 4096));
  for (let i = 0; i < d.length; i += step) x = Math.imul(x ^ d[i], 16777619);
  for (let i = Math.max(0, d.length - 64); i < d.length; i++) x = Math.imul(x ^ d[i], 16777619);
  return `${fmt}.${w}x${h}.${z}.${d.length}.${(x >>> 0).toString(36)}`;
}

function imgPut(data, fmt, w, h, z) {
  const key = imgKey(data, fmt, w, h, z);
  if (!IMG.cache.has(key)) {
    IMG.cache.set(key, { key, fmt, w, h, z, blob: new Blob([data], fmt === 100 ? { type: 'image/png' } : {}),
      bmp: null, state: 'new', last: imgFrame, fails: 0 });
    if (IMG.cache.size > 32) imgSweepSoon();
  }
  return key;
}
let sweepTimer = null;
function imgSweepSoon() {
  if (!sweepTimer) sweepTimer = setTimeout(() => { sweepTimer = null; imgSweep(); }, 2000);
}

// zlib (kitty o=z) through the browser, never past `max` bytes (a deflate bomb stops there).
async function inflate(blob, max) {
  const r = blob.stream().pipeThrough(new DecompressionStream('deflate')).getReader();
  const out = new Uint8Array(max);
  let n = 0;
  for (;;) {
    const { done, value } = await r.read();
    if (done) break;
    const k = Math.min(value.length, max - n);
    out.set(value.subarray(0, k), n);
    n += k;
    if (n >= max) { r.cancel().catch(() => {}); break; }
  }
  return out.subarray(0, n);
}

async function imgDecode(e) {
  e.state = 'busy';
  try {
    let bmp;
    if (e.fmt === 100) bmp = await createImageBitmap(e.blob);
    else {
      const bpp = e.fmt === 24 ? 3 : 4, n = e.w * e.h;
      const raw = e.z ? await inflate(e.blob, n * bpp) : new Uint8Array(await e.blob.arrayBuffer());
      if (raw.length < n * bpp) throw new Error('short image');
      let px;
      if (bpp === 4) px = new Uint8ClampedArray(raw.buffer, raw.byteOffset, n * 4);
      else {
        px = new Uint8ClampedArray(n * 4);
        for (let i = 0, j = 0; i < n; i++, j += 3) { px[i * 4] = raw[j]; px[i * 4 + 1] = raw[j + 1]; px[i * 4 + 2] = raw[j + 2]; px[i * 4 + 3] = 255; }
      }
      bmp = await createImageBitmap(new ImageData(px, e.w, e.h));
    }
    if (!IMG.cache.has(e.key)) { bmp.close(); return; }
    e.bmp = bmp; e.state = 'ok';
    IMG.bytes += bmp.width * bmp.height * 4;
    imgTrim();
  } catch {
    e.state = 'bad';
    // What the server's terminal made of it is the truth: ask once for a snapshot.
    if (e.fails++ === 0) for (const v of S.views.values()) if (v.usesImage(e.key)) v.resyncSoon();
  }
  for (const v of S.views.values()) if (v.usesImage(e.key)) { v.term?.touch_all(); v.schedule(); }
}

function imgTrim() {
  if (IMG.bytes <= IMG.max) return;
  const ok = [...IMG.cache.values()].filter((e) => e.state === 'ok' && e.last < imgFrame).sort((a, b) => a.last - b.last);
  for (const e of ok) {
    if (IMG.bytes <= IMG.max * 0.8) break;
    IMG.bytes -= e.bmp.width * e.bmp.height * 4;
    e.bmp.close(); e.bmp = null; e.state = 'new';
  }
}

// Forget images no pane has any more (deleted, evicted, scrolled out of history).
function imgSweep() {
  const live = new Set();
  for (const v of S.views.values()) {
    if (!v.term) continue;
    const have = new Set(v.term.gfx_ids());
    for (const [id, i] of v.imgs) if (have.has(id)) live.add(i.key); else v.imgs.delete(id);
  }
  for (const [k, e] of IMG.cache) {
    if (live.has(k)) continue;
    if (e.bmp) { IMG.bytes -= e.bmp.width * e.bmp.height * 4; e.bmp.close(); }
    IMG.cache.delete(k);
  }
}

// ------------------------------------------------------------------ pane view

let frameQueued = false;
const dirtyViews = new Set();
function frame() {
  frameQueued = false;
  imgFrame++;
  const now = performance.now();
  for (const v of [...dirtyViews]) {
    dirtyViews.delete(v);
    if (!v.term) continue;
    if (v.term.in_sync()) {
      v.syncSince ??= now;
      if (now - v.syncSince < 150) { dirtyViews.add(v); continue; }
      v.term.flush_sync();
    }
    v.syncSince = null;
    v.draw();
  }
  if (dirtyViews.size && !frameQueued) { frameQueued = true; requestAnimationFrame(frame); }
}

class View {
  constructor(id, n) {
    this.id = id; this.num = n;
    this.el = el('div', 'pane');
    this.canvas = el('canvas');
    this.el.append(this.canvas);
    this.ctx = this.canvas.getContext('2d', { alpha: false });
    this.term = null; this.cols = 0; this.rows = 0;
    this.attached = false; this.attaching = false; this.live = true;
    this.m = null; this.focused = false; this.sel = null; this.pal = null; this.palGen = -1;
    this.wheel = 0; this.syncSince = null;
    this.imgs = new Map(); // image id -> { gen, key } (key into IMG.cache)
    this.gfxRev = -1; this.cellPx = [8, 16]; this.resyncTimer = null; this.lastResync = 0;
    this.mouse = null; // last reported mouse cell (and held button)
    this.bind();
  }

  usesImage(key) {
    for (const i of this.imgs.values()) if (i.key === key) return true;
    return false;
  }

  afterFeed() {
    if (this.term.gfx_resync()) this.resyncSoon();
    this.schedule();
  }

  // Sixel, iTerm2 and kitty features this client does not mirror: re-attach for a snapshot,
  // which carries every image as a kitty transmission (server-decoded) at its place.
  resyncSoon() {
    if (this.resyncTimer) return;
    const wait = Math.max(150, 600 - (performance.now() - this.lastResync));
    this.resyncTimer = setTimeout(() => {
      this.resyncTimer = null;
      this.lastResync = performance.now();
      if (this.attached && !this.attaching && S.views.get(this.num) === this) this.attach();
    }, wait);
  }

  schedule() {
    dirtyViews.add(this);
    if (!frameQueued) { frameQueued = true; requestAnimationFrame(frame); }
  }

  place(x, y, w, h, pane) {
    const s = this.el.style;
    s.left = x + 'px'; s.top = y + 'px'; s.width = w + 'px'; s.height = h + 'px';
    this.box = { w, h };
    this.live = pane.exit_code === null || pane.exit_code === undefined || !!pane.pid;
    const cols = Math.max(2, pane.cols | 0), rows = Math.max(1, pane.rows | 0);
    if (!this.term) {
      this.term = new WebTerm(cols, rows, SCROLLBACK);
      this.cols = cols; this.rows = rows;
    } else if (cols !== this.cols || rows !== this.rows) {
      this.cols = cols; this.rows = rows;
      this.term.resize(cols, rows);
      this.attached = false; // re-attach: the snapshot rebuilds the reflowed screen exactly
    }
    if (!this.attached && !this.attaching) this.attach();
    this.size();
  }

  // Font size that fits the server's cols x rows in the box (never above BASE_PX, never
  // below MIN_PX: then the pane scrolls), times the pinch zoom.
  size() {
    const w = this.box.w - 2 * PAD, h = this.box.h - 2 * PAD;
    let px = Math.max(MIN_PX, Math.min(BASE_PX, w / (this.cols * advanceK), h / (this.rows * LINE)));
    px = clamp(Math.floor(px * S.zoom * 4) / 4, 4, 48);
    const m = metrics(px);
    const W = this.cols * m.cw, H = this.rows * m.ch;
    if (!this.m || this.m.cw !== m.cw || this.m.ch !== m.ch || this.canvas.width !== W || this.canvas.height !== H) {
      this.m = m;
      this.canvas.width = W; this.canvas.height = H;
      this.canvas.style.width = W / m.dpr + 'px';
      this.canvas.style.height = H / m.dpr + 'px';
      this.term.touch_all();
    }
    // Top-left, like a terminal; overflow (tiny screens) scrolls.
    this.schedule();
  }

  async attach() {
    this.attaching = true;
    try {
      const r = await call('pane.attach', { target: this.id });
      if (!S.views.has(this.num)) return;
      this.term.reset();
      if (r.pane?.cols && r.pane?.rows && (r.pane.cols !== this.cols || r.pane.rows !== this.rows)) {
        this.cols = r.pane.cols; this.rows = r.pane.rows;
        this.term.resize(this.cols, this.rows);
        this.size();
      }
      this.imgs.clear();
      if (Array.isArray(r.cell_px)) {
        this.cellPx = [Math.max(1, r.cell_px[0] | 0), Math.max(1, r.cell_px[1] | 0)];
        this.term.set_cell_px(this.cellPx[0], this.cellPx[1]);
      }
      if (r.snapshot_b64) this.term.feed(b64(r.snapshot_b64));
      this.term.gfx_resync(); // the snapshot is the server's truth
      this.attached = true;
      this.el.querySelector('.gone')?.remove();
    } catch (e) {
      if (e.code === 'not_found' || e.code === 'unauthorized') {
        if (!this.el.querySelector('.gone')) this.el.append(el('div', 'gone', 'Not available'));
      }
    } finally {
      this.attaching = false;
      this.schedule();
    }
  }

  destroy() {
    if (this.attached) call('pane.detach', { target: this.id }).catch(() => {});
    clearTimeout(this.resyncTimer);
    this.imgs.clear();
    imgSweepSoon();
    this.term?.free();
    this.term = null;
    dirtyViews.delete(this);
    this.el.remove();
  }

  setFocus(on) {
    if (on === this.focused) return;
    this.focused = on;
    this.el.classList.toggle('focus', on);
    this.term?.touch_all();
    this.schedule();
  }

  palette() {
    const g = this.term.palette_gen();
    if (this.pal && this.palGen === g && this.palTheme === S.theme) return this.pal;
    const p = S.palette.slice();
    if (g !== 0) {
      for (let i = 0; i < 259; i++) {
        const o = this.term.palette_override(i);
        if (o >= 0) p[i] = rgbHex(o >> 16, (o >> 8) & 255, o & 255);
      }
    }
    this.pal = p; this.palGen = g; this.palTheme = S.theme;
    return p;
  }

  draw() {
    const t = this.term, m = this.m;
    if (!t || !m) return;
    const rev = t.gfx_rev();
    if (rev !== this.gfxRev) {
      this.gfxRev = rev;
      this.pullImages();
      t.touch_all(); // placements moved: redraw under the old ones too
    }
    const rows = t.damaged_rows();
    if (!rows.length) return;
    const pal = this.palette();
    const cur = t.cursor();
    const vis = this.imgs.size ? this.placements() : null;
    for (const r of rows) this.drawRow(r, t.row(r), pal, cur, vis);
    if (this.focused) placeIme();
  }

  // New images: their bytes leave WASM memory for the browser's decoders.
  pullImages() {
    const p = this.term.gfx_pending();
    for (let i = 0; i + 5 < p.length; i += 6) {
      const [id, gen, fmt, w, h, z] = p.slice(i, i + 6);
      const data = this.term.gfx_take(id);
      if (!data.length) continue;
      this.imgs.set(id, { gen, key: imgPut(data, fmt, w, h, z) });
    }
  }

  placements() {
    const v = this.term.gfx_visible();
    const out = [];
    for (let i = 0; i + 12 < v.length; i += 13) {
      const info = this.imgs.get(v[i] >>> 0);
      if (!info || info.gen !== v[i + 1]) continue;
      out.push({ key: info.key, row: v[i + 2], col: v[i + 3], cols: v[i + 4], rows: v[i + 5],
        sx: v[i + 6], sy: v[i + 7], sw: v[i + 8], sh: v[i + 9], ox: v[i + 10], oy: v[i + 11], z: v[i + 12] });
    }
    return out;
  }

  // Draw the part of each placement that falls in row `r` (z < 0 under the text, else over).
  drawImages(r, vis, below) {
    const { cw, ch } = this.m;
    const x = this.ctx;
    for (const p of vis) {
      if ((p.z < 0) !== below || r < p.row || r >= p.row + p.rows) continue;
      const e = IMG.cache.get(p.key);
      if (!e) continue;
      e.last = imgFrame;
      if (e.state !== 'ok') { if (e.state === 'new') imgDecode(e); continue; }
      const ox = Math.round((p.ox * cw) / this.cellPx[0]), oy = Math.round((p.oy * ch) / this.cellPx[1]);
      const sw = Math.min(p.sw, e.bmp.width - p.sx), sh = Math.min(p.sh, e.bmp.height - p.sy);
      if (sw <= 0 || sh <= 0) continue;
      x.save();
      x.beginPath(); x.rect(0, r * ch, this.canvas.width, ch); x.clip();
      x.imageSmoothingQuality = 'high';
      x.drawImage(e.bmp, p.sx, p.sy, sw, sh, p.col * cw + ox, p.row * ch + oy,
        Math.max(1, p.cols * cw - ox), Math.max(1, p.rows * ch - oy));
      x.restore();
    }
  }

  color(code, fg, pal) {
    if (code === 0) return fg ? pal[256] : pal[257];
    if (code >>> 24 === 1) return pal[code & 255];
    const v = code & 0xffffff;
    return '#' + v.toString(16).padStart(6, '0');
  }

  selected(r, c) {
    const s = this.sel;
    if (!s) return false;
    let [a, b] = [[s.r0, s.c0], [s.r1, s.c1]];
    if (a[0] > b[0] || (a[0] === b[0] && a[1] > b[1])) [a, b] = [b, a];
    if (r < a[0] || r > b[0]) return false;
    if (r === a[0] && c < a[1]) return false;
    if (r === b[0] && c >= b[1]) return false;
    return true;
  }

  drawRow(r, cells, pal, cur, vis) {
    const { cw, ch, atlas } = this.m;
    const x = this.ctx, y = r * ch, n = cells.length / 4;
    const bgDefault = pal[257];
    x.fillStyle = bgDefault;
    x.fillRect(0, y, this.canvas.width, ch);
    if (vis) this.drawImages(r, vis, true);
    const fgs = new Array(n), bgs = new Array(n);
    // Backgrounds, in runs.
    let runStart = 0, runColor = null;
    for (let c = 0; c <= n; c++) {
      let bg = null;
      if (c < n) {
        const f = cells[c * 4 + 3];
        let fg = this.color(cells[c * 4 + 1], true, pal);
        let b = this.color(cells[c * 4 + 2], false, pal);
        if (f & F.INV) [fg, b] = [b, fg];
        if (f & F.DIM) fg = mix(fg, b, 0.4);
        if (this.selected(r, c)) b = S.theme.selection;
        fgs[c] = fg; bgs[c] = b;
        bg = b === bgDefault ? null : b;
      }
      if (bg !== runColor) {
        if (runColor) { x.fillStyle = runColor; x.fillRect(runStart * cw, y, (c - runStart) * cw, ch); }
        runColor = bg; runStart = c;
      }
    }
    const isCur = cur[0] === r && cur[3] === 1;
    for (let c = 0; c < n; c++) {
      const f = cells[c * 4 + 3];
      if (f & (F.SPACER | F.LSPACER)) continue;
      const code = cells[c * 4];
      const wide = (f & F.WIDE) !== 0;
      const w = wide ? 2 : 1;
      let fg = fgs[c];
      const curHere = isCur && cur[1] === c && this.focused && cur[2] !== 2 && cur[2] !== 1 && cur[2] !== 3;
      if (curHere) {
        x.fillStyle = pal[258];
        x.fillRect(c * cw, y, w * cw, ch);
        fg = bgs[c] === bgDefault ? pal[257] : bgs[c];
      }
      if (!(f & F.HID) && code !== 32 && code !== 9 && code !== 0) {
        if (code >= 0x2500 && code <= 0x259f && !(f & F.EXTRA) && drawShape(x, code, c * cw, y, w * cw, ch, fg)) continue;
        const text = f & F.EXTRA ? this.term.cell_text(r, c) : String.fromCodePoint(code);
        const g = atlas.get(text, f & F.BOLD, f & F.ITALIC, fg, wide);
        x.drawImage(atlas.c, g.x, g.y, g.w, g.h, c * cw, y, g.w, g.h);
      }
      if (f & (ANY_UL | F.STRIKE)) {
        const lw = Math.max(1, Math.round(ch / 16));
        x.fillStyle = fg;
        if (f & ANY_UL) x.fillRect(c * cw, y + ch - lw * 2, w * cw, lw);
        if (f & F.DUL) x.fillRect(c * cw, y + ch - lw * 4, w * cw, lw);
        if (f & F.STRIKE) x.fillRect(c * cw, y + Math.round(ch / 2), w * cw, lw);
      }
    }
    if (vis) this.drawImages(r, vis, false);
    if (isCur) {
      const c = cur[1];
      const w = (cells[c * 4 + 3] & F.WIDE) ? 2 : 1;
      const lw = Math.max(1, Math.round(this.m.dpr * 1.5));
      x.fillStyle = pal[258];
      if (!this.focused || cur[2] === 3) {
        x.strokeStyle = pal[258]; x.lineWidth = lw;
        x.strokeRect(c * cw + lw / 2, y + lw / 2, w * cw - lw, ch - lw);
      } else if (cur[2] === 1) x.fillRect(c * cw, y + ch - lw * 2, w * cw, lw * 2);
      else if (cur[2] === 2) x.fillRect(c * cw, y, lw, ch);
    }
  }

  cellAt(e) {
    const rc = this.canvas.getBoundingClientRect();
    const { cw, ch, dpr } = this.m;
    const c = Math.floor(((e.clientX - rc.left) * dpr) / cw + 0.5);
    const r = Math.floor(((e.clientY - rc.top) * dpr) / ch);
    return [Math.max(0, Math.min(this.rows - 1, r)), Math.max(0, Math.min(this.cols, c))];
  }

  setSel(sel) {
    const old = this.sel;
    this.sel = sel;
    const rs = [old, sel].filter(Boolean).flatMap((s) => [s.r0, s.r1]);
    if (rs.length) this.term.touch(Math.min(...rs), Math.max(...rs));
    this.schedule();
  }

  selectionText() {
    const s = this.sel;
    if (!s || (s.r0 === s.r1 && s.c0 === s.c1)) return '';
    return this.term.text(s.r0, s.c0, s.r1, s.c1);
  }

  bind() {
    const cv = this.canvas;
    let drag = null, touch = null, pinch = null;
    const touches = new Map(); // pointerId -> {x, y}
    const dist = () => { const [a, b] = [...touches.values()]; return Math.hypot(a.x - b.x, a.y - b.y) || 1; };
    cv.addEventListener('pointerdown', (e) => {
      if (S.focus !== this.id) { S.focus = this.id; renderTabs(); layout(); }
      focusInput();
      if (!this.m) return;
      if (e.pointerType === 'mouse') {
        // Programs that asked for the mouse get it; shift keeps local selection, as in xterm.
        if (this.wantsMouse() && !e.shiftKey) {
          const b = [MB.LEFT, MB.MIDDLE, MB.RIGHT, MB.BACK, MB.FWD][e.button] ?? MB.LEFT;
          this.mouse = { ...this.mousePos(e), b };
          this.report(b, MA.PRESS, e);
          cv.setPointerCapture(e.pointerId);
          e.preventDefault();
          return;
        }
        if (e.button === 0) {
          const [r, c] = this.cellAt(e);
          drag = { r, c };
          this.setSel(null);
          cv.setPointerCapture(e.pointerId);
          e.preventDefault();
        }
        return;
      }
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      cv.setPointerCapture(e.pointerId);
      if (touches.size === 2) {
        // Two fingers: pinch to zoom the font; the one-finger gesture is over.
        pinch = { d0: dist(), z0: S.zoom };
        touch = null;
      } else if (touches.size === 1) {
        touch = { x: e.clientX, y: e.clientY, x0: e.clientX, y0: e.clientY, moved: false, e };
      }
    });
    cv.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'mouse') {
        if (drag) {
          const [r, c] = this.cellAt(e);
          this.setSel({ r0: drag.r, c0: drag.c, r1: r, c1: c });
        } else if (this.wantsMouse() && (this.mouse || !e.buttons)) {
          const pos = this.mousePos(e);
          const last = this.mouse || this.hover;
          const pixels = this.term.modes() & M.PIXELS;
          if (last && pos.col === last.col && pos.row === last.row && (!pixels || (pos.px === last.px && pos.py === last.py))) return;
          const held = this.mouse ? this.mouse.b : MB.NONE;
          this.mouse = this.mouse ? { ...pos, b: held } : null;
          this.hover = pos;
          this.report(held, MA.MOVE, e, pos);
        }
        return;
      }
      if (!touches.has(e.pointerId)) return;
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (pinch && touches.size >= 2) {
        setZoom(pinch.z0 * (dist() / pinch.d0));
        return;
      }
      if (!touch) return;
      const dx = e.clientX - touch.x, dy = e.clientY - touch.y;
      touch.x = e.clientX; touch.y = e.clientY;
      if (Math.abs(e.clientX - touch.x0) + Math.abs(e.clientY - touch.y0) > 8) touch.moved = true;
      this.el.scrollLeft -= dx;
      const before = this.el.scrollTop;
      this.el.scrollTop -= dy;
      if (this.el.scrollTop === before) this.scrollLines(dy / (this.m.ch / this.m.dpr), touch.e);
    });
    const end = (e) => {
      if (e.pointerType === 'mouse') {
        if (this.mouse) {
          this.report(this.mouse.b, MA.RELEASE, e);
          this.mouse = null;
        }
        drag = null;
        return;
      }
      touches.delete(e.pointerId);
      if (pinch) {
        if (touches.size < 2) { pinch = null; store('lb.zoom', String(S.zoom)); if (S.fit) fitSoon(); }
        return;
      }
      // A tap is a click for programs that track the mouse (htop, vim with mouse=a).
      if (touch && !touch.moved && e.type === 'pointerup' && this.wantsMouse()) {
        this.report(MB.LEFT, MA.PRESS, e);
        this.report(MB.LEFT, MA.RELEASE, e);
      }
      touch = null;
    };
    cv.addEventListener('pointerup', end);
    cv.addEventListener('pointercancel', end);
    cv.addEventListener('contextmenu', (e) => { if (this.wantsMouse() && !e.shiftKey) e.preventDefault(); });
    cv.addEventListener('wheel', (e) => {
      e.preventDefault();
      if (e.ctrlKey) { setZoom(S.zoom * Math.exp(-e.deltaY / 300)); zoomDone(); return; } // trackpad pinch
      const unit = e.deltaMode === 1 ? 1 : e.deltaMode === 2 ? this.rows : 1 / (this.m.ch / this.m.dpr);
      if (e.deltaX && Math.abs(e.deltaX) > Math.abs(e.deltaY) && this.wantsMouse()) {
        this.wheelX = (this.wheelX || 0) - e.deltaX * unit;
        const n = Math.trunc(this.wheelX);
        this.wheelX -= n;
        for (let i = 0; i < Math.min(Math.abs(n), 20); i++) this.report(n > 0 ? MB.WLEFT : MB.WRIGHT, MA.PRESS, e);
        return;
      }
      this.scrollLines(-e.deltaY * unit, e);
    }, { passive: false });
  }

  wantsMouse() {
    return !!this.term && (this.term.modes() & M.MOUSE) !== 0 && canType(this);
  }

  // Cell (0-based) and position in the server's cell pixels (SGR-pixels reports).
  mousePos(e) {
    const rc = this.canvas.getBoundingClientRect();
    const { cw, ch, dpr } = this.m;
    const fx = Math.max(0, ((e.clientX - rc.left) * dpr) / cw), fy = Math.max(0, ((e.clientY - rc.top) * dpr) / ch);
    return { col: Math.min(this.cols - 1, Math.floor(fx)), row: Math.min(this.rows - 1, Math.floor(fy)),
      px: Math.floor(Math.min(fx, this.cols) * this.cellPx[0]), py: Math.floor(Math.min(fy, this.rows) * this.cellPx[1]) };
  }

  report(button, action, e, pos) {
    const p = pos || (e && e.clientX !== undefined ? this.mousePos(e) : this.hover) || { col: 0, row: 0, px: 0, py: 0 };
    const mods = (e?.shiftKey ? 1 : 0) | (e?.altKey ? 2 : 0) | (e?.ctrlKey ? 4 : 0);
    const bytes = mouse_report(button, action, p.col, p.row, p.px, p.py, mods, this.term.modes());
    if (bytes.length) sendInput(this, bytes, true);
  }

  // Positive = towards history. Like lb_term::input: mouse reporting gets wheel events, the
  // alternate screen with alternate-scroll gets arrow keys, otherwise local history scrolls.
  scrollLines(delta, e) {
    this.wheel += delta;
    const n = Math.trunc(this.wheel);
    if (!n) return;
    this.wheel -= n;
    if (this.wantsMouse()) {
      for (let i = 0; i < Math.min(Math.abs(n), 20); i++) this.report(n > 0 ? MB.UP : MB.DOWN, MA.PRESS, e);
      return;
    }
    const modes = this.term.modes();
    if (modes & M.ALT) {
      if (canType(this)) sendInput(this, alt_scroll(clamp(n, -20, 20), modes), true);
      return;
    }
    this.term.scroll(n);
    this.schedule();
  }
}

// Box drawing (U+2500..257F) and block elements (U+2580..259F) are drawn as shapes so lines
// join across cells whatever the font's metrics. BOX: 4 digits per char, up/right/down/left,
// 0 none, 1 light, 2 heavy, 3 double (generated from the Unicode names; arcs drawn square).
const BOX = '01010202101020200101020210102020010102021010202001100210012002200011001200210022110012002100220010011002200120021110121021101120212022101220222010111012201110212021201210222022011101120211021201210122022102221101110212011202210121022201220211111112121112122111112121212112221111221221221212222122222122220101020210102020030330300310013003300013003100331300310033001003300130031310313033301013303130330313013103331303310133031313313133330110001110011100000000000000000110000100001000022000020000200201102001022010';
const QUAD = { 0x2596: 4, 0x2597: 8, 0x2598: 1, 0x2599: 13, 0x259a: 9, 0x259b: 7, 0x259c: 11, 0x259d: 2, 0x259e: 6, 0x259f: 14 };
function drawShape(x, code, X, Y, w, h, color) {
  x.fillStyle = color;
  if (code >= 0x2500 && code < 0x2580) {
    const d = BOX.substr((code - 0x2500) * 4, 4);
    if (d === '0000') return false;
    const t = Math.max(1, Math.round(w / 8));
    const cx = X + Math.floor((w - t) / 2), cy = Y + Math.floor((h - t) / 2);
    const seg = (k, dir) => {
      if (k === '0') return;
      const th = k === '2' ? t * 2 : t;
      const offs = k === '3' ? [-t, t] : [0];
      for (const o of offs) {
        const ax = cx - (th - t) / 2 + o, ay = cy - (th - t) / 2 + o;
        if (dir === 0) x.fillRect(ax, Y, th, cy - Y + th);
        else if (dir === 2) x.fillRect(ax, ay, th, Y + h - ay);
        else if (dir === 1) x.fillRect(ax, ay, X + w - ax, th);
        else x.fillRect(X, ay, ax - X + th, th);
      }
    };
    for (let i = 0; i < 4; i++) seg(d[i], i);
    return true;
  }
  if (code < 0x2580 || code > 0x259f) return false;
  const e8 = (n) => Math.round((h * n) / 8), w8 = (n) => Math.round((w * n) / 8);
  if (code === 0x2580) x.fillRect(X, Y, w, e8(4));
  else if (code >= 0x2581 && code <= 0x2588) { const k = e8(code - 0x2580); x.fillRect(X, Y + h - k, w, k); }
  else if (code >= 0x2589 && code <= 0x258f) x.fillRect(X, Y, w8(0x2590 - code), h);
  else if (code === 0x2590) x.fillRect(X + w8(4), Y, w - w8(4), h);
  else if (code >= 0x2591 && code <= 0x2593) {
    x.globalAlpha = (code - 0x2590) / 4; x.fillRect(X, Y, w, h); x.globalAlpha = 1;
  } else if (code === 0x2594) x.fillRect(X, Y, w, e8(1));
  else if (code === 0x2595) x.fillRect(X + w - w8(1), Y, w8(1), h);
  else {
    const q = QUAD[code], hw = w8(4), hh = e8(4);
    if (q & 1) x.fillRect(X, Y, hw, hh);
    if (q & 2) x.fillRect(X + hw, Y, w - hw, hh);
    if (q & 4) x.fillRect(X, Y + hh, hw, h - hh);
    if (q & 8) x.fillRect(X + hw, Y + hh, w - hw, h - hh);
  }
  return true;
}

function mix(a, b, t) {
  const x = hexRgb(a), y = hexRgb(b);
  return rgbHex(x[0] + (y[0] - x[0]) * t, x[1] + (y[1] - x[1]) * t, x[2] + (y[2] - x[2]) * t);
}

function b64(s) {
  if (Uint8Array.fromBase64) return Uint8Array.fromBase64(s);
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

// ------------------------------------------------------------------ input

const ime = $('ime');
const preedit = $('preedit');
let composing = false, committed = null, committedTimer = null, enterAfterCompose = false;
// Touch keyboards (Gboard, SwiftKey) compose whole Latin words; sending only at the end would
// show nothing until a space. There, non-CJK compositions are sent as they change (`live`):
// what changed since the last update is erased with DEL and retyped. Hangul, kana and Han
// still compose in the preedit overlay and are sent once committed.
let live = false, liveSent = '';
const isCJK = (s) => /[\u1100-\u11ff\u3040-\u30ff\u3130-\u318f\u3400-\u9fff\uac00-\ud7af\uf900-\ufaff]/.test(s);
function sendDiff(v, from, to) {
  const a = [...from], b = [...to];
  let p = 0;
  while (p < a.length && p < b.length && a[p] === b[p]) p++;
  let out = '\x7f'.repeat(a.length - p) + b.slice(p).join('');
  if (out) sendText(v, out);
}

const focusView = () => [...S.views.values()].find((v) => v.id === S.focus);

function focusInput() {
  // Viewers type nothing; on desktop they still get focus for the copy shortcut.
  if (S.role === 'viewer' && TOUCH) return;
  ime.focus({ preventScroll: true });
}

function placeIme() {
  const v = focusView();
  if (!v || !v.m || !v.term) return;
  const cur = v.term.cursor();
  const rc = v.canvas.getBoundingClientRect();
  const { cw, ch, dpr, px } = v.m;
  const left = rc.left + (Math.max(0, cur[1]) * cw) / dpr;
  const top = rc.top + (Math.max(0, cur[0]) * ch) / dpr;
  for (const e of [ime, preedit]) {
    e.style.left = left + 'px';
    e.style.top = top + 'px';
  }
  preedit.style.font = `${px}px ${FAMILY}`;
  preedit.style.lineHeight = ch / dpr + 'px';
  ime.style.height = ch / dpr + 'px';
}

const isHangul = (s) => /[\u1100-\u11ff\u3130-\u318f\uac00-\ud7af]/.test(s);

ime.addEventListener('keydown', (e) => {
  const v = focusView();
  if (!v) return;
  if (e.isComposing || e.keyCode === 229) {
    // Korean IMEs commit the syllable on Enter and expect the Enter too (Japanese ones don't).
    if (e.key === 'Enter' && isHangul(preedit.textContent)) enterAfterCompose = true;
    return;
  }
  committed = null;
  const mods = (e.shiftKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.ctrlKey ? 4 : 0) | (e.metaKey ? 8 : 0);
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  // Copy / paste shortcuts: cmd+c / cmd+v on macOS, ctrl+shift+c / ctrl+shift+v elsewhere.
  const copyKey = IS_MAC ? e.metaKey && !e.ctrlKey && k === 'c' : e.ctrlKey && e.shiftKey && k === 'c';
  const pasteKey = IS_MAC ? e.metaKey && k === 'v' : e.ctrlKey && e.shiftKey && k === 'v';
  if (copyKey) { e.preventDefault(); copySelection(); return; }
  if (pasteKey) {
    if (!IS_MAC && navigator.clipboard?.readText) {
      e.preventDefault();
      navigator.clipboard.readText().then((t) => pasteText(v, t)).catch(() => {});
    }
    return; // macOS: the native paste event follows
  }
  if (e.metaKey) return;
  if (IS_MAC && e.altKey && !e.ctrlKey && e.key.length === 1 && !/^[a-z0-9]$/i.test(e.key)) return; // option-composed char
  if (S.ctrl && e.key.length === 1) {
    const b = ctrl_byte(e.key);
    const esc = S.alt;
    setCtrl(false); setAlt(false);
    if (b >= 0) { e.preventDefault(); sendInput(v, new Uint8Array(esc ? [27, b] : [b])); return; }
  }
  const sticky = (S.ctrl ? 4 : 0) | (S.alt ? 2 : 0);
  if (sticky && e.key.length > 1) { setCtrl(false); setAlt(false); }
  const bytes = encode_key(e.key, mods | (e.key.length > 1 ? sticky : 0), (v.term.modes() & M.APP_CURSOR) !== 0);
  if (bytes.length) {
    e.preventDefault();
    sendInput(v, bytes);
    v.setSel(null);
  }
});

ime.addEventListener('compositionstart', () => {
  composing = true;
  committed = null;
  enterAfterCompose = false;
  live = false; liveSent = '';
  preedit.textContent = '';
  preedit.hidden = false;
  placeIme();
});
ime.addEventListener('compositionupdate', (e) => {
  const d = e.data || '';
  const v = focusView();
  if (TOUCH && v && canType(v) && (live || (d && !isCJK(d)))) {
    live = true;
    preedit.hidden = true;
    sendDiff(v, liveSent, d);
    liveSent = d;
    return;
  }
  preedit.textContent = d;
});
ime.addEventListener('compositionend', (e) => {
  composing = false;
  preedit.hidden = true;
  preedit.textContent = '';
  const v = focusView();
  const text = e.data || '';
  if (live) { if (v) sendDiff(v, liveSent, text); }
  else if (v && text) sendText(v, modText(text));
  live = false; liveSent = '';
  // Some browsers follow compositionend with an `insertText` input carrying the same text, and
  // not always in the same task (Chrome after an IME Enter: ~20 ms later). Drop that echo once,
  // until the next key, composition or 100 ms, whichever comes first.
  committed = text || null;
  clearTimeout(committedTimer);
  committedTimer = setTimeout(() => { committed = null; }, 100);
  if (enterAfterCompose && v) sendText(v, '\r');
  enterAfterCompose = false;
  ime.value = '';
});

ime.addEventListener('input', (e) => {
  const v = focusView();
  if (!v) return;
  if (composing || e.isComposing) return;
  const t = e.inputType;
  if (t === 'insertFromComposition' || (committed !== null && e.data === committed)) { committed = null; ime.value = ''; return; }
  committed = null;
  if (t === 'insertText' || t === 'insertReplacementText') {
    let d = e.data ?? ime.value;
    if (S.ctrl && d.length === 1) {
      const b = ctrl_byte(d);
      const esc = S.alt;
      setCtrl(false); setAlt(false);
      if (b >= 0) { sendInput(v, new Uint8Array(esc ? [27, b] : [b])); ime.value = ''; return; }
    }
    if (d) sendText(v, modText(d));
  } else if (t === 'insertLineBreak' || t === 'insertParagraph') sendText(v, '\r');
  else if (t === 'deleteContentBackward') sendInput(v, new Uint8Array([0x7f]));
  else if (t === 'deleteContentForward') sendText(v, '\x1b[3~');
  ime.value = '';
});

function pasteText(v, text) {
  if (!text || !canType(v)) return;
  sendInput(v, paste_bytes(text, (v.term.modes() & M.BRACKETED) !== 0));
}

ime.addEventListener('paste', (e) => {
  e.preventDefault();
  const v = focusView();
  if (v) pasteText(v, e.clipboardData?.getData('text/plain') || '');
});

document.addEventListener('copy', (e) => {
  const v = focusView();
  const t = v?.selectionText();
  if (t) { e.clipboardData.setData('text/plain', t); e.preventDefault(); }
});

async function copySelection() {
  const v = focusView();
  if (!v || !v.term) return;
  let t = v.selectionText();
  if (!t) t = v.term.text(0, 0, v.rows - 1, v.cols).replace(/\n+$/, '');
  try { await navigator.clipboard.writeText(t); toast('Copied'); } catch { toast('Copy needs https or localhost'); }
}

function setCtrl(on) {
  S.ctrl = on;
  $('ctrlkey').classList.toggle('on', on);
}
function setAlt(on) {
  S.alt = on;
  $('altkey').classList.toggle('on', on);
}
// The sticky alt key (touch toolbar): ESC before the text, as xterm's metaSendsEscape.
function modText(t) {
  if (!S.alt) return t;
  setAlt(false);
  return '\x1b' + t;
}

$('keys').addEventListener('pointerdown', (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  e.preventDefault(); // keep the soft keyboard up
  const v = focusView();
  if (!v) return;
  const k = b.dataset.k;
  if (k === 'ctrl') { setCtrl(!S.ctrl); return; }
  if (k === 'alt') { setAlt(!S.alt); return; }
  const mods = (S.ctrl ? 4 : 0) | (S.alt ? 2 : 0);
  let bytes;
  if (k.length > 1) bytes = encode_key(k, mods, (v.term.modes() & M.APP_CURSOR) !== 0);
  else {
    const c = S.ctrl ? ctrl_byte(k) : -1;
    bytes = c >= 0 ? new Uint8Array([c]) : enc.encode(k);
    if (S.alt) bytes = new Uint8Array([27, ...bytes]);
  }
  setCtrl(false); setAlt(false);
  sendInput(v, bytes);
  focusInput();
});

$('copy').addEventListener('click', copySelection);

// ------------------------------------------------------------------ OSC 52 (owner only)

// A program in a pane wrote the clipboard (OSC 52), or another client of this server copied
// with clipboard sync on. The server sends these to owner connections only. Here they reach
// the system clipboard only by the user's choice: per write (the prompt), for this tab's
// session ("Always this session"), or always (menu setting). Default: ask.
let clipPending = null;
function clipPolicy() {
  return sessionStorage.getItem('lb.osc52') || load('lb.osc52') || 'ask';
}
function onClipboard(d) {
  if (S.role !== 'owner' || typeof d.text !== 'string' || !d.text) return;
  const pol = clipPolicy();
  if (pol === 'block') return;
  const text = d.text.slice(0, 1 << 20);
  if (pol === 'allow') {
    navigator.clipboard?.writeText(text).then(() => toast('Copied from a program'), () => askClip(text));
    return;
  }
  askClip(text);
}
function askClip(text) {
  clipPending = text;
  const n = [...text].length;
  $('clip-msg').textContent = `A program wants to copy ${n} character${n === 1 ? '' : 's'} to your clipboard.`;
  // Shown as text only, control characters made visible.
  const shown = text.length > 160 ? text.slice(0, 160) + '…' : text;
  $('clip-text').textContent = shown.replace(/[\u0000-\u001f\u007f-\u009f]/g, (c) => (c === '\n' ? '↵' : '·'));
  $('clip').hidden = false;
}
function clipDone(write, always) {
  const t = clipPending;
  clipPending = null;
  $('clip').hidden = true;
  if (always) sessionStorage.setItem('lb.osc52', 'allow');
  if (write && t) navigator.clipboard?.writeText(t).then(() => toast('Copied'), () => toast('Copy needs https or localhost'));
  if (!TOUCH) focusInput();
}
$('clip-ok').addEventListener('click', () => clipDone(true, false));
$('clip-always').addEventListener('click', () => clipDone(true, true));
$('clip-no').addEventListener('click', () => clipDone(false, false));

// ------------------------------------------------------------------ menu, install

let installEvent = null;
window.addEventListener('beforeinstallprompt', (e) => { e.preventDefault(); installEvent = e; });
const STANDALONE = matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
function toggleMenu(open) {
  const m = $('menu');
  m.hidden = !(open ?? m.hidden);
  $('more').setAttribute('aria-expanded', String(!m.hidden));
  if (m.hidden) return;
  $('m-clip-row').hidden = S.role !== 'owner';
  $('m-clip').value = load('lb.osc52') || 'ask';
  $('m-remember').checked = load('lb.token') === S.token;
  $('m-install').hidden = !installEvent || STANDALONE;
  $('m-ios').hidden = STANDALONE || !/iPhone|iPad|iPod/.test(navigator.userAgent);
}
$('more').addEventListener('click', (e) => { e.stopPropagation(); toggleMenu(); });
document.addEventListener('pointerdown', (e) => {
  if (!$('menu').hidden && !e.target.closest('#menu, #more')) toggleMenu(false);
});
$('m-clip').addEventListener('change', (e) => {
  store('lb.osc52', e.target.value === 'ask' ? null : e.target.value);
  sessionStorage.removeItem('lb.osc52');
});
$('m-remember').addEventListener('change', (e) => store('lb.token', e.target.checked ? S.token : null));
$('menu').addEventListener('click', (e) => {
  const z = e.target.closest('[data-z]')?.dataset.z;
  if (z === undefined) return;
  setZoom(z === '0' ? 1 : S.zoom * (z === '1' ? 1.15 : 1 / 1.15));
  zoomDone();
});
$('m-install').addEventListener('click', async () => {
  if (!installEvent) return;
  installEvent.prompt();
  await installEvent.userChoice.catch(() => {});
  installEvent = null;
  toggleMenu(false);
});
$('reconn').addEventListener('click', retryNow);

// The soft keyboard: iOS shrinks only the visual viewport, so size the page to it (the key
// row then sits right above the keyboard), and drop the bottom safe-area inset meanwhile.
function fitViewport() {
  const vv = window.visualViewport;
  if (!vv) return;
  const r = document.documentElement.style;
  r.setProperty('--vvh', vv.height + 'px');
  r.setProperty('--vvt', vv.offsetTop + 'px');
  document.body.classList.toggle('kb', window.innerHeight - vv.height > 120);
}

let fitTimer = null;
function fitSoon() {
  clearTimeout(fitTimer);
  fitTimer = setTimeout(() => {
    if (!S.fit || S.role !== 'owner') return;
    for (const v of S.views.values()) {
      const m = metrics(clamp(BASE_PX * S.zoom, 4, 48));
      const cols = Math.max(20, Math.floor(((v.box.w - 2 * PAD) * m.dpr) / m.cw));
      const rows = Math.max(5, Math.floor(((v.box.h - 2 * PAD) * m.dpr) / m.ch));
      if (cols !== v.cols || rows !== v.rows) call('pane.resize', { target: v.id, cols, rows }).catch(() => {});
    }
  }, 150);
}
$('fit').addEventListener('click', () => {
  S.fit = !S.fit;
  updateChrome();
  if (S.fit) { fitSoon(); toast('Panes follow this window. The desktop app may change them back.'); }
});

// Pinch (touch), ctrl+wheel (trackpad pinch) and the menu's A-/A+ change the font size.
let zoomQueued = false, zoomSave = null;
function setZoom(z) {
  S.zoom = clamp(z, ZOOM_MIN, ZOOM_MAX);
  if (zoomQueued) return;
  zoomQueued = true;
  requestAnimationFrame(() => {
    zoomQueued = false;
    for (const v of S.views.values()) if (v.box) v.size();
    placeIme();
  });
}
function zoomDone() {
  clearTimeout(zoomSave);
  zoomSave = setTimeout(() => { store('lb.zoom', String(S.zoom)); if (S.fit) fitSoon(); }, 300);
}

let toastTimer = null;
function toast(msg) {
  let t = document.querySelector('.toast');
  if (!t) { t = el('div', 'toast'); $('work').append(t); }
  t.textContent = msg;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.remove(), 2200);
}

function setConn(s) {
  if (s === 'ok') { clearInterval(pillTimer); $('reconn').hidden = true; }
  const c = $('conn');
  c.className = 'dot' + (s === 'ok' ? ' ok' : s === 'bad' ? ' bad' : '');
  c.title = s === 'ok' ? 'Connected' : s === 'bad' ? 'Reconnecting' : 'Connecting';
}

function showLogin(msg) {
  clearTimeout(S.retry);
  S.retry = null;
  clearInterval(pillTimer);
  $('reconn').hidden = true;
  if (S.ws) { S.ws.onclose = null; try { S.ws.close(); } catch { /* closed */ } }
  S.ws = null;
  $('bar').hidden = true;
  $('keys').hidden = true;
  for (const v of S.views.values()) v.destroy();
  S.views.clear();
  $('login').hidden = false;
  $('login-msg').textContent = msg || 'Paste a share link or token.';
  $('token').focus();
}

$('login').addEventListener('submit', (e) => {
  e.preventDefault();
  let t = $('token').value.trim();
  const m = t.match(/#(?:.*&)?token=([^&\s]+)/);
  if (m) t = decodeURIComponent(m[1]);
  if (!validToken(t)) { $('login-msg').textContent = 'That does not look like a Ladybird token.'; return; }
  $('token').value = '';
  S.token = t;
  sessionStorage.setItem('lb.token', t);
  store('lb.token', $('remember').checked ? t : null);
  S.failures = 0; S.attempt = 0;
  connect();
});

let resizeQueued = false;
function onResize() {
  if (resizeQueued) return;
  resizeQueued = true;
  requestAnimationFrame(() => { resizeQueued = false; renderTabs(); layout(); });
}
window.addEventListener('resize', onResize);
window.visualViewport?.addEventListener('resize', () => { fitViewport(); onResize(); });
window.visualViewport?.addEventListener('scroll', fitViewport);
matchMedia('(prefers-color-scheme: light)').addEventListener?.('change', (e) => {
  if (S.role !== 'owner') applyTheme(e.matches ? THEMES.light : THEMES.dark);
});

// ------------------------------------------------------------------ start

async function main() {
  fitViewport();
  // The offline app shell (static files only). Needs a secure context: https or localhost.
  if ('serviceWorker' in navigator && window.isSecureContext) {
    navigator.serviceWorker.register('/app/sw.js', { scope: '/app/' }).catch(() => {});
  }
  await init();
  measureFont();
  applyTheme(matchMedia('(prefers-color-scheme: light)').matches ? THEMES.light : THEMES.dark);
  // Fonts may load late: re-measure once they're ready.
  document.fonts?.ready.then(() => { measureFont(); atlases.clear(); for (const v of S.views.values()) { v.m = null; v.size(); } });
  S.token = readToken();
  if (!validToken(S.token)) { showLogin(); return; }
  connect();
}
main().catch((e) => { document.body.textContent = 'Ladybird web client failed to start: ' + e; });

// For the headless end-to-end test: read-only peek at the client.
window.__lb = {
  ready: () => S.opened && [...S.views.values()].every((v) => v.attached),
  role: () => S.role,
  text: (paneId) => {
    const v = [...S.views.values()].find((x) => x.id === paneId) || focusView();
    return v ? v.term.text(0, 0, v.rows - 1, v.cols) : null;
  },
  panes: () => [...S.views.values()].map((v) => v.id),
  tabs: () => [...document.querySelectorAll('#tabs .tab')].map((b) => b.textContent),
  modes: (paneId) => [...S.views.values()].find((x) => x.id === paneId)?.term.modes(),
  images: () => [...IMG.cache.values()].map((e) => ({ w: e.w, h: e.h, fmt: e.fmt, state: e.state })),
  placements: (paneId) => ([...S.views.values()].find((x) => x.id === paneId) || focusView())?.placements() ?? [],
  zoom: () => S.zoom,
  // Lines scrolled back into local history (0 = following the live screen).
  offset: (paneId) => ([...S.views.values()].find((x) => x.id === paneId) || focusView())?.term.display_offset() ?? 0,
  // Canvas pixel (device px) at a cell's centre, for readback checks.
  cellPixel: (paneId, row, col) => {
    const v = [...S.views.values()].find((x) => x.id === paneId) || focusView();
    if (!v?.m) return null;
    const { cw, ch } = v.m;
    return [...v.ctx.getImageData(Math.floor((col + 0.5) * cw), Math.floor((row + 0.5) * ch), 1, 1).data];
  },
};
