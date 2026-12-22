// Ladybird web client. No dependencies, no build step: this file, lb_web.js (wasm-bindgen
// glue) and lb_web_bg.wasm (VT parser + grid, crates/lb-web). See docs/web.md.
import init, { WebTerm, encode_key, paste_bytes, ctrl_byte } from './lb_web.js';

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
const M = { APP_CURSOR: 16, BRACKETED: 64, ALT: 256, ALT_SCROLL: 16384, MOUSE: 1024 | 2048 | 4096 };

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
  theme: null, palette: null, fit: false, ctrl: false,
  nextId: 1, pending: new Map(),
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
    // Keep the token out of history, bookmarks and screenshots of the address bar.
    history.replaceState(null, '', location.pathname + location.search);
  }
  return t || sessionStorage.getItem('lb.token');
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

function sendInput(view, bytes) {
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
  if (view.term && view.term.display_offset() > 0) { view.term.scroll_to_bottom(); view.schedule(); }
}
const enc = new TextEncoder();
const sendText = (view, s) => sendInput(view, enc.encode(s));
const canType = (view) => !!view && S.role !== 'viewer' && view.live;

function connect() {
  clearTimeout(S.retry);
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
  S.opened = true; S.failures = 0;
  setConn('ok');
  $('login').hidden = true; $('bar').hidden = false;
  await call('conn.binary');
  const info = await call('server.info');
  S.role = info.role || 'owner';
  S.label = info.label || null;
  call('presence.set', { name: localStorage.getItem('lb.name') || 'web' }).catch(() => {});
  await call('events.subscribe', { kinds: ['state.changed', 'pane.status', 'pane.title', 'pane.exited', 'config.changed'] });
  if (S.role === 'owner') loadTheme();
  updateChrome();
  for (const v of S.views.values()) v.attached = false;
  applyState(await call('state.get'));
  if (!TOUCH) focusInput();
}

function onClose(ws) {
  if (ws !== S.ws) return;
  for (const p of S.pending.values()) p.reject(new Error('disconnected'));
  S.pending.clear();
  setConn('bad');
  for (const v of S.views.values()) { v.attached = false; v.attaching = false; }
  if (!S.opened && ++S.failures >= 3) {
    showLogin('Could not connect. The token may be wrong, expired or revoked.');
    return;
  }
  const delay = Math.min(10000, 500 * 2 ** Math.min(S.failures, 5));
  S.retry = setTimeout(connect, delay);
}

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
  if (kind === 3) v.term.reset();
  if (kind === 1 || kind === 3) { v.term.feed(b.subarray(5)); v.schedule(); }
}

function onEvent(kind, d) {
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

function renderTabs() {
  const nav = $('tabs');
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
  if (!a) { a = new Atlas(key, `${fpx}px ${FAMILY}`, cw, ch, base); atlases.set(key, a); }
  return { px, dpr, cw, ch, base, atlas: a };
}

// ------------------------------------------------------------------ pane view

let frameQueued = false;
const dirtyViews = new Set();
function frame() {
  frameQueued = false;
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
    this.bind();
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

  // Font size that fits the server's cols x rows in the box (never above BASE_PX).
  size() {
    const w = this.box.w - 2 * PAD, h = this.box.h - 2 * PAD;
    let px = Math.min(BASE_PX, w / (this.cols * advanceK), h / (this.rows * LINE));
    px = Math.max(MIN_PX, Math.floor(px * 4) / 4);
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
      if (r.snapshot_b64) this.term.feed(b64(r.snapshot_b64));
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
    const rows = t.damaged_rows();
    if (!rows.length) return;
    const pal = this.palette();
    const cur = t.cursor();
    for (const r of rows) this.drawRow(r, t.row(r), pal, cur);
    if (this.focused) placeIme();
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

  drawRow(r, cells, pal, cur) {
    const { cw, ch, atlas } = this.m;
    const x = this.ctx, y = r * ch, n = cells.length / 4;
    const bgDefault = pal[257];
    x.fillStyle = bgDefault;
    x.fillRect(0, y, this.canvas.width, ch);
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
    let drag = null, touch = null;
    cv.addEventListener('pointerdown', (e) => {
      if (S.focus !== this.id) { S.focus = this.id; renderTabs(); layout(); }
      focusInput();
      if (!this.m) return;
      if (e.pointerType === 'mouse' && e.button === 0) {
        const [r, c] = this.cellAt(e);
        drag = { r, c };
        this.setSel(null);
        cv.setPointerCapture(e.pointerId);
        e.preventDefault();
      } else if (e.pointerType !== 'mouse') {
        touch = { x: e.clientX, y: e.clientY, acc: 0, moved: false };
        cv.setPointerCapture(e.pointerId);
      }
    });
    cv.addEventListener('pointermove', (e) => {
      if (drag) {
        const [r, c] = this.cellAt(e);
        this.setSel({ r0: drag.r, c0: drag.c, r1: r, c1: c });
      } else if (touch) {
        const dx = e.clientX - touch.x, dy = e.clientY - touch.y;
        touch.x = e.clientX; touch.y = e.clientY;
        if (Math.abs(dx) + Math.abs(dy) > 2) touch.moved = true;
        this.el.scrollLeft -= dx;
        const before = this.el.scrollTop;
        this.el.scrollTop -= dy;
        if (this.el.scrollTop === before) this.scrollLines(dy / (this.m.ch / this.m.dpr));
      }
    });
    const end = () => { drag = null; touch = null; };
    cv.addEventListener('pointerup', end);
    cv.addEventListener('pointercancel', end);
    cv.addEventListener('wheel', (e) => {
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 1 : e.deltaMode === 2 ? this.rows : 1 / (this.m.ch / this.m.dpr);
      this.scrollLines(-e.deltaY * unit);
    }, { passive: false });
  }

  // Positive = towards history. Alt screen with alternate-scroll: arrow keys to the app.
  scrollLines(delta) {
    this.wheel += delta;
    const n = Math.trunc(this.wheel);
    if (!n) return;
    this.wheel -= n;
    const modes = this.term.modes();
    if (modes & M.ALT) {
      if ((modes & M.ALT_SCROLL) && !(modes & M.MOUSE) && canType(this)) {
        const k = encode_key(n > 0 ? 'ArrowUp' : 'ArrowDown', 0, (modes & M.APP_CURSOR) !== 0);
        for (let i = 0; i < Math.min(Math.abs(n), 20); i++) sendInput(this, k);
      }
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
let composing = false, committed = null, enterAfterCompose = false;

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
    setCtrl(false);
    if (b >= 0) { e.preventDefault(); sendInput(v, new Uint8Array([b])); return; }
  }
  const bytes = encode_key(e.key, mods, (v.term.modes() & M.APP_CURSOR) !== 0);
  if (bytes.length) {
    e.preventDefault();
    sendInput(v, bytes);
    v.setSel(null);
  }
});

ime.addEventListener('compositionstart', () => {
  composing = true;
  enterAfterCompose = false;
  preedit.textContent = '';
  preedit.hidden = false;
  placeIme();
});
ime.addEventListener('compositionupdate', (e) => { preedit.textContent = e.data || ''; });
ime.addEventListener('compositionend', (e) => {
  composing = false;
  preedit.hidden = true;
  preedit.textContent = '';
  const v = focusView();
  const text = e.data || '';
  if (v && text) sendText(v, text);
  committed = text;
  setTimeout(() => { committed = null; }, 0);
  if (enterAfterCompose && v) sendText(v, '\r');
  enterAfterCompose = false;
  ime.value = '';
});

ime.addEventListener('input', (e) => {
  const v = focusView();
  if (!v) return;
  if (composing || e.isComposing) return;
  const t = e.inputType;
  if (t === 'insertFromComposition' || (committed !== null && e.data === committed)) { ime.value = ''; return; }
  if (t === 'insertText' || t === 'insertReplacementText') {
    let d = e.data ?? ime.value;
    if (S.ctrl && d.length === 1) {
      const b = ctrl_byte(d);
      setCtrl(false);
      if (b >= 0) { sendInput(v, new Uint8Array([b])); ime.value = ''; return; }
    }
    if (d) sendText(v, d);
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

$('keys').addEventListener('pointerdown', (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  e.preventDefault(); // keep the soft keyboard up
  const v = focusView();
  if (!v) return;
  const k = b.dataset.k;
  if (k === 'ctrl') { setCtrl(!S.ctrl); return; }
  const mods = S.ctrl ? 4 : 0;
  const bytes = k.length === 1 ? enc.encode(k) : encode_key(k, mods, (v.term.modes() & M.APP_CURSOR) !== 0);
  setCtrl(false);
  sendInput(v, bytes);
  focusInput();
});

$('copy').addEventListener('click', copySelection);

let fitTimer = null;
function fitSoon() {
  clearTimeout(fitTimer);
  fitTimer = setTimeout(() => {
    if (!S.fit || S.role !== 'owner') return;
    for (const v of S.views.values()) {
      const m = metrics(BASE_PX);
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

let toastTimer = null;
function toast(msg) {
  let t = document.querySelector('.toast');
  if (!t) { t = el('div', 'toast'); $('work').append(t); }
  t.textContent = msg;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.remove(), 2200);
}

function setConn(s) {
  const c = $('conn');
  c.className = 'dot' + (s === 'ok' ? ' ok' : s === 'bad' ? ' bad' : '');
  c.title = s === 'ok' ? 'Connected' : s === 'bad' ? 'Reconnecting' : 'Connecting';
}

function showLogin(msg) {
  clearTimeout(S.retry);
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
  S.failures = 0;
  connect();
});

let resizeQueued = false;
function onResize() {
  if (resizeQueued) return;
  resizeQueued = true;
  requestAnimationFrame(() => { resizeQueued = false; renderTabs(); layout(); });
}
window.addEventListener('resize', onResize);
window.visualViewport?.addEventListener('resize', onResize);
matchMedia('(prefers-color-scheme: light)').addEventListener?.('change', (e) => {
  if (S.role !== 'owner') applyTheme(e.matches ? THEMES.light : THEMES.dark);
});

// ------------------------------------------------------------------ start

async function main() {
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
};
