// A tiny Chrome DevTools Protocol driver for e2e.mjs: no packages, only Node's built-in
// WebSocket (Node 22+). It implements the small part of puppeteer's page API the test uses.
//
// Chrome always runs headless (`--headless=new`), muted, with a throwaway profile in
// `userDataDir`, and is killed in `close()`. It never opens a window.
import { spawn } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// A port for a program that has to be told one. Not one that the system chose (`listen(0)`): it gives the same one
// to the next who asks, or to a connection that goes out, while the program is still starting. Neither
// macOS (from 49152 on) nor Linux (from 32768 on) chooses one of these.
export async function freePort() {
  let why;
  for (let i = 0; i < 100; i++) {
    const port = 20000 + Math.floor(Math.random() * 12000);
    why = await new Promise((res) => {
      const s = createServer();
      s.once('error', res);
      s.listen(port, '127.0.0.1', () => s.close(() => res(null)));
    });
    if (!why) return port;
  }
  throw new Error(`no free port: ${why.message}`);
}

const KEYS = {
  Enter: { code: 'Enter', vk: 13, text: '\r' },
  Tab: { code: 'Tab', vk: 9 },
  Escape: { code: 'Escape', vk: 27 },
  Backspace: { code: 'Backspace', vk: 8 },
  Delete: { code: 'Delete', vk: 46 },
  Shift: { code: 'ShiftLeft', vk: 16, mod: 8 },
  Control: { code: 'ControlLeft', vk: 17, mod: 2 },
  Alt: { code: 'AltLeft', vk: 18, mod: 1 },
  Meta: { code: 'MetaLeft', vk: 91, mod: 4 },
  ArrowLeft: { code: 'ArrowLeft', vk: 37 },
  ArrowUp: { code: 'ArrowUp', vk: 38 },
  ArrowRight: { code: 'ArrowRight', vk: 39 },
  ArrowDown: { code: 'ArrowDown', vk: 40 },
  PageUp: { code: 'PageUp', vk: 33 },
  PageDown: { code: 'PageDown', vk: 34 },
};

function charKey(ch) {
  const up = ch.toUpperCase();
  let code = '', vk = 0;
  if (/^[a-z]$/i.test(ch)) { code = 'Key' + up; vk = up.charCodeAt(0); }
  else if (/^[0-9]$/.test(ch)) { code = 'Digit' + ch; vk = ch.charCodeAt(0); }
  else if (ch === ' ') { code = 'Space'; vk = 32; }
  return { code, vk, text: ch };
}

class Session {
  constructor(conn, id) { this.conn = conn; this.id = id; this.handlers = new Map(); }
  send(method, params = {}) { return this.conn.call(method, params, this.id); }
  on(method, fn) { (this.handlers.get(method) || this.handlers.set(method, []).get(method)).push(fn); }
  emit(method, params) { for (const fn of this.handlers.get(method) || []) fn(params); }
}

class Conn {
  constructor(ws) {
    this.ws = ws; this.next = 1; this.pending = new Map(); this.sessions = new Map();
    this.root = new Session(this, undefined);
    ws.addEventListener('message', (ev) => {
      const m = JSON.parse(typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString());
      if (m.id && this.pending.has(m.id)) {
        const { ok, err, method } = this.pending.get(m.id);
        this.pending.delete(m.id);
        if (m.error) err(new Error(`${method}: ${m.error.message}`)); else ok(m.result);
      } else if (m.method) {
        (m.sessionId ? this.sessions.get(m.sessionId) : this.root)?.emit(m.method, m.params);
      }
    });
    ws.addEventListener('close', () => {
      for (const { err, method } of this.pending.values()) err(new Error(`${method}: connection closed`));
      this.pending.clear();
    });
  }
  call(method, params, sessionId) {
    const id = this.next++;
    const msg = { id, method, params };
    if (sessionId) msg.sessionId = sessionId;
    // No call may hang the suite: a page promise that never settles fails after 20 s.
    return new Promise((ok, err) => {
      const t = setTimeout(() => { this.pending.delete(id); err(new Error(`${method}: timed out`)); }, 20000);
      this.pending.set(id, { ok: (v) => { clearTimeout(t); ok(v); }, err: (e) => { clearTimeout(t); err(e); }, method });
      this.ws.send(JSON.stringify(msg));
    });
  }
}

const fnExpr = (fn, args) => `(${fn.toString()})(...${JSON.stringify(args)})`;

class Page {
  constructor(browser, targetId, s) {
    this.browser = browser; this.targetId = targetId; this.s = s;
    this.listeners = { console: [], pageerror: [], request: [] };
    this.x = 0; this.y = 0; this.buttons = 0; this.mods = 0; this.touch = false;
    this.loaded = null;
    s.on('Runtime.consoleAPICalled', (p) => {
      const text = p.args.map((a) => a.value ?? a.description ?? '').join(' ');
      for (const fn of this.listeners.console) fn({ type: () => p.type, text: () => text });
    });
    s.on('Runtime.exceptionThrown', (p) => {
      const d = p.exceptionDetails;
      for (const fn of this.listeners.pageerror) fn(d.exception?.description || d.text);
    });
    s.on('Network.requestWillBeSent', (p) => { for (const fn of this.listeners.request) fn({ url: () => p.request.url }); });
    s.on('Page.loadEventFired', () => { this.loaded?.(); });
    this.keyboard = {
      down: (k) => this.key('keyDown', k),
      up: (k) => this.key('keyUp', k),
      press: async (k) => { await this.key('keyDown', k); await this.key('keyUp', k); },
      type: async (t) => { for (const ch of t) await this.keyboard.press(ch); },
    };
    this.mouse = {
      move: async (x, y, o = {}) => {
        const n = o.steps || 1, x0 = this.x, y0 = this.y;
        for (let i = 1; i <= n; i++) await this.mouseEv('mouseMoved', x0 + ((x - x0) * i) / n, y0 + ((y - y0) * i) / n);
      },
      down: () => { this.buttons = 1; return this.mouseEv('mousePressed', this.x, this.y, { clickCount: 1 }); },
      up: () => { this.buttons = 0; return this.mouseEv('mouseReleased', this.x, this.y, { clickCount: 1 }); },
      click: async (x, y) => { await this.mouse.move(x, y); await this.mouse.down(); await this.mouse.up(); },
      wheel: (o) => this.s.send('Input.dispatchMouseEvent', { type: 'mouseWheel', x: this.x, y: this.y, deltaX: o.deltaX || 0, deltaY: o.deltaY || 0, modifiers: this.mods }),
    };
    this.touchscreen = {
      tap: async (x, y) => {
        await this.s.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
        await this.s.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
      },
    };
  }
  async init() {
    await Promise.all(['Page.enable', 'Runtime.enable', 'Network.enable'].map((m) => this.s.send(m)));
  }
  on(ev, fn) { this.listeners[ev]?.push(fn); }
  target() { return { createCDPSession: async () => this.s }; }
  mouseEv(type, x, y, extra = {}) {
    this.x = x; this.y = y;
    const button = type === 'mouseMoved' ? (this.buttons ? 'left' : 'none') : 'left';
    return this.s.send('Input.dispatchMouseEvent', { type, x, y, button, buttons: this.buttons, modifiers: this.mods, ...extra });
  }
  async key(type, k) {
    const d = KEYS[k] || charKey(k);
    if (d.mod) this.mods = type === 'keyDown' ? this.mods | d.mod : this.mods & ~d.mod;
    const shifted = (this.mods & 8) && k.length === 1 ? k.toUpperCase() : k;
    const text = type === 'keyDown' && !(this.mods & 2) ? (d.text && k.length === 1 ? shifted : d.text) : undefined;
    await this.s.send('Input.dispatchKeyEvent', {
      type: text ? 'keyDown' : (type === 'keyDown' ? 'rawKeyDown' : 'keyUp'),
      key: shifted, code: d.code, windowsVirtualKeyCode: d.vk, nativeVirtualKeyCode: d.vk,
      text, unmodifiedText: text, modifiers: this.mods,
    });
  }
  async setViewport({ width, height, deviceScaleFactor = 1, isMobile = false, hasTouch = false }) {
    await this.s.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor, mobile: isMobile });
    if (hasTouch !== this.touch) {
      this.touch = hasTouch;
      await this.s.send('Emulation.setTouchEmulationEnabled', { enabled: hasTouch, maxTouchPoints: hasTouch ? 5 : 1 });
      await this.s.send('Emulation.setEmitTouchEventsForMouse', { enabled: hasTouch, configuration: 'mobile' });
    }
  }
  async evaluateOnNewDocument(fn, ...args) {
    await this.s.send('Page.addScriptToEvaluateOnNewDocument', { source: fnExpr(fn, args) });
  }
  waitLoad(timeout = 15000) {
    return new Promise((ok, err) => {
      const t = setTimeout(() => { this.loaded = null; err(new Error('load timeout')); }, timeout);
      this.loaded = () => { clearTimeout(t); this.loaded = null; ok(); };
    });
  }
  async goto(url) { const l = this.waitLoad(); await this.s.send('Page.navigate', { url }); await l; }
  async reload() { const l = this.waitLoad(); await this.s.send('Page.reload', {}); await l; }
  async evalExpr(expression) {
    const r = await this.s.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  }
  evaluate(fn, ...args) { return this.evalExpr(typeof fn === 'string' ? fn : fnExpr(fn, args)); }
  $eval(sel, fn, ...args) {
    return this.evalExpr(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) throw new Error('no element ' + ${JSON.stringify(sel)}); return (${fn.toString()})(e, ...${JSON.stringify(args)}); })()`);
  }
  async waitForFunction(fn, { timeout = 5000 } = {}, ...args) {
    const end = Date.now() + timeout;
    for (;;) {
      try { if (await this.evaluate(fn, ...args)) return true; } catch { /* page navigating */ }
      if (Date.now() > end) throw new Error('waitForFunction timeout: ' + fn.toString().slice(0, 80));
      await sleep(50);
    }
  }
  async box(sel) {
    return this.$eval(sel, (e) => { const r = e.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; });
  }
  async click(sel) { const b = await this.box(sel); await this.mouse.click(b.x, b.y); }
  async focus(sel) { await this.$eval(sel, (e) => e.focus()); }
  async screenshot({ path }) {
    const r = await this.s.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(path, Buffer.from(r.data, 'base64'));
  }
  async close() { await this.browser.conn.call('Target.closeTarget', { targetId: this.targetId }).catch(() => {}); }
}

export async function launch({ executablePath, userDataDir, port, args = [] }) {
  rmSync(userDataDir, { recursive: true, force: true });
  mkdirSync(userDataDir, { recursive: true });
  const proc = spawn(executablePath, [
    '--headless=new', '--mute-audio', '--no-first-run', '--no-default-browser-check',
    `--user-data-dir=${userDataDir}`, `--remote-debugging-port=${port}`,
    '--disable-extensions', '--disable-background-networking', '--disable-sync',
    '--disable-component-update', '--disable-default-apps', '--hide-scrollbars',
    '--password-store=basic', '--use-mock-keychain', '--ignore-certificate-errors',
    '--no-pings', '--disable-domain-reliability', '--disable-client-side-phishing-detection',
    '--safebrowsing-disable-auto-update', '--metrics-recording-only',
    // MacAppCodeSignClone: without it a killed Chrome leaves a copy of its app in the temp folder.
    '--disable-features=Translate,MediaRouter,OptimizationHints,OptimizationGuideModelDownloading,MacAppCodeSignClone',
    // No traffic leaves the machine: every non-loopback request goes to a dead proxy
    // (loopback always bypasses a proxy, so ladybirdd on 127.0.0.1 is reached directly).
    '--proxy-server=http://127.0.0.1:9',
    ...args, 'about:blank',
  ], { stdio: ['ignore', 'ignore', 'pipe'] });
  // What it says is only for the case that it does not start.
  let said = '';
  proc.stderr.on('data', (d) => { said = (said + d).slice(0, 20_000); });
  proc.stderr.unref();
  const why = () => said.split('\n').filter((l) => /ERROR|FATAL/.test(l)).join('\n') || said.slice(-500);
  let wsUrl;
  for (const start = Date.now(); Date.now() - start < 30_000 && !wsUrl;) {
    await sleep(50);
    const end = proc.exitCode ?? proc.signalCode;
    if (end !== null) throw new Error(`chrome exited: ${end}: ${why()}`);
    try {
      const r = await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(5000) });
      wsUrl = (await r.json()).webSocketDebuggerUrl;
    } catch { /* not listening yet, or it is another program */ }
  }
  if (!wsUrl) { proc.kill('SIGKILL'); throw new Error(`chrome did not start on port ${port}: ${why()}`); }
  const ws = new WebSocket(wsUrl);
  await new Promise((ok, err) => { ws.addEventListener('open', ok); ws.addEventListener('error', err); });
  const conn = new Conn(ws);
  const browser = {
    conn, proc,
    async newPage() {
      const { targetId } = await conn.call('Target.createTarget', { url: 'about:blank' });
      const { sessionId } = await conn.call('Target.attachToTarget', { targetId, flatten: true });
      const s = new Session(conn, sessionId);
      conn.sessions.set(sessionId, s);
      const page = new Page(browser, targetId, s);
      await page.init();
      return page;
    },
    defaultBrowserContext() {
      return {
        overridePermissions: (origin, perms) => conn.call('Browser.grantPermissions', {
          origin,
          permissions: perms.map((p) => ({ 'clipboard-read': 'clipboardReadWrite', 'clipboard-write': 'clipboardReadWrite', 'clipboard-sanitized-write': 'clipboardSanitizedWrite' })[p] || p),
        }),
      };
    },
    async close() {
      await conn.call('Browser.close', {}).catch(() => {});
      for (let i = 0; i < 40 && proc.exitCode === null; i++) await sleep(50);
      if (proc.exitCode === null) proc.kill('SIGKILL');
      ws.close();
    },
  };
  return browser;
}
