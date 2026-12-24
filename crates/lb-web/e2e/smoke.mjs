// Browserless smoke test of the web client: the real app.js, lb_web.js and wasm (fetched from a
// private ladybirdd, so exactly what it embeds) run in Node on a jsdom document, against that
// server. No browser, no window, no screen. Canvas 2D and createImageBitmap are stubs that
// record calls (no pixels: the browser e2e, e2e.mjs, reads pixels back).
//
// Usage: JSDOM=<path to jsdom/lib/api.js> node smoke.mjs <repo root>
// Checks: startup and attach, mouse modes and wheel, OSC 52 policy by role, kitty/zlib/sixel
// images (placement rects drawn), the touch toolbar with sticky ctrl/alt, live Latin and
// Hangul composition, pinch zoom, and reconnect with backoff across a server restart.
import { spawn, execFileSync, fork } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, existsSync, writeFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { createServer } from 'node:net';
import { deflateSync } from 'node:zlib';
import { pathToFileURL, fileURLToPath } from 'node:url';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(f, ms = 5000) {
  const t = Date.now();
  for (;;) {
    let v;
    try { v = await f(); } catch { v = false; }
    if (v || Date.now() - t > ms) return v;
    await sleep(40);
  }
}

if (process.argv[2] === '--page') await pageMain(process.argv[3], process.argv[4], process.argv[5] === '1');
else await main(process.argv[2]);

// ================================================================ one page (child process)
// app.js reads its globals (document, window...) at call time, so every page gets its own
// process. The parent sends function source to run here.
async function pageMain(dir, url, touch) {
  const { JSDOM } = (await import(pathToFileURL(process.env.JSDOM).href)).default;
  const html = readFileSync(join(dir, 'index.html'), 'utf8').replace(/<script[^>]*><\/script>/g, '');
  const dom = new JSDOM(html, { url, pretendToBeVisual: true });
  const w = dom.window;
  const clip = { text: null };
  const draws = [];
  const drawnPx = new Set(); // first pixel of every raw-pixel bitmap drawn
  w.HTMLCanvasElement.prototype.getContext = function () {
    const c = this;
    let font = '10px x';
    const t = {};
    return new Proxy(t, {
      get(_, k) {
        if (k === 'canvas') return c;
        if (k === 'measureText') {
          return (s) => { const px = parseFloat(font) || 10; return { width: 0.6 * px * [...s].length, fontBoundingBoxAscent: 0.8 * px, fontBoundingBoxDescent: 0.2 * px }; };
        }
        if (k === 'drawImage') {
          return (img, ...args) => {
            if (!img || !img.__bmp) return;
            draws.push(args.slice(4).map(Math.round).join(','));
            if (img.px) drawnPx.add(img.px);
          };
        }
        if (k === 'getImageData') return (x, y, ww, hh) => ({ data: new Uint8ClampedArray(ww * hh * 4) });
        if (k in t) return t[k];
        return () => {};
      },
      set(_, k, v) { if (k === 'font') font = v; t[k] = v; return true; },
    });
  };
  w.Element.prototype.setPointerCapture = () => {};
  Object.defineProperty(w.HTMLElement.prototype, 'clientWidth', { get() { return 1000; } });
  Object.defineProperty(w.HTMLElement.prototype, 'clientHeight', { get() { return 600; } });
  w.matchMedia = (q) => ({ matches: q.includes('coarse') ? touch : false, addEventListener() {}, media: q });
  Object.defineProperty(w.navigator, 'clipboard', { value: { writeText: async (s) => { clip.text = s; }, readText: async () => clip.text } });
  const g = globalThis;
  for (const n of ['window', 'document', 'navigator', 'location', 'history', 'localStorage', 'sessionStorage',
    'matchMedia', 'requestAnimationFrame', 'WebSocket', 'KeyboardEvent', 'DataTransfer', 'ClipboardEvent',
    'PointerEvent', 'WheelEvent', 'CompositionEvent', 'InputEvent', 'MouseEvent', 'HTMLElement']) {
    Object.defineProperty(g, n, { value: n === 'window' ? w : w[n], configurable: true, writable: true });
  }
  const nodeFetch = g.fetch;
  g.fetch = async (u, o) => {
    const x = new URL(String(u), w.location.href);
    if (x.protocol === 'file:') {
      return new Response(readFileSync(fileURLToPath(x)), { headers: { 'Content-Type': x.pathname.endsWith('.wasm') ? 'application/wasm' : 'text/javascript' } });
    }
    return nodeFetch(x, o);
  };
  g.ImageData = class { constructor(d, ww, hh) { this.data = d; this.width = ww; this.height = hh; } };
  g.createImageBitmap = async (src) => {
    let width = src.width, height = src.height;
    if (src instanceof Blob) {
      const b = Buffer.from(await src.arrayBuffer());
      if (b.toString('latin1', 1, 4) !== 'PNG') throw new Error('not png');
      width = b.readUInt32BE(16); height = b.readUInt32BE(20);
    }
    const px = src.data ? Array.from(src.data.subarray(0, 4)).join(',') : null;
    return { __bmp: true, width, height, px, close() {} };
  };
  // Helpers the parent's functions can call.
  const $ = (s) => w.document.querySelector(s);
  g.H = {
    w, $, clip, draws, drawnPx,
    canvas: () => $('.pane.focus canvas') || $('.pane canvas'),
    mouse(type, x, y, extra = {}) {
      g.H.canvas().dispatchEvent(new w.PointerEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, pointerType: 'mouse', button: 0, buttons: type === 'pointerup' ? 0 : 1, pointerId: 1, ...extra }));
    },
    touch(type, id, x, y) {
      g.H.canvas().dispatchEvent(new w.PointerEvent(type, { bubbles: true, cancelable: true, pointerType: 'touch', pointerId: id, clientX: x, clientY: y }));
    },
    wheel(dy, x, y) {
      g.H.canvas().dispatchEvent(new w.WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: dy, deltaMode: 0, clientX: x, clientY: y }));
    },
    key(k) {
      const b = $(`#keys button[data-k="${k}"]`);
      b.dispatchEvent(new w.PointerEvent('pointerdown', { bubbles: true, cancelable: true, pointerType: 'touch' }));
      b.dispatchEvent(new w.PointerEvent('pointerup', { bubbles: true, pointerType: 'touch' }));
    },
    comp(type, data) { $('#ime').dispatchEvent(new w.CompositionEvent(type, { bubbles: true, data })); },
    input(data) { $('#ime').dispatchEvent(new w.InputEvent('input', { bubbles: true, inputType: 'insertText', data })); },
    async pick(label) {
      [...w.document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes(label))?.click();
      const t = Date.now();
      while (Date.now() - t < 5000 && !(w.__lb.ready() && w.__lb.panes().length)) await sleep(40);
      await sleep(250);
      return w.__lb.panes();
    },
  };
  const errors = [];
  process.on('uncaughtException', (e) => errors.push(String(e.stack || e)));
  process.on('unhandledRejection', (e) => errors.push(String(e && e.stack || e)));
  g.H.errors = errors;
  w.addEventListener('error', (e) => errors.push(String(e.error?.stack || e.message)));
  await import(pathToFileURL(join(dir, 'app.js')).href);
  process.on('message', async (m) => {
    try {
      const f = new Function('return (' + m.fn + ')')();
      process.send({ id: m.id, v: (await f(...m.args)) ?? null });
    } catch (e) {
      process.send({ id: m.id, err: String(e.stack || e) });
    }
  });
}

// ================================================================ the driver
async function main(root) {
  const bin = (n) => join(root, 'target', 'debug', n);
  const results = [];
  const ok = (name, cond, detail = '') => {
    results.push({ name, pass: !!cond });
    console.log(`${cond ? 'PASS' : 'FAIL'} ${name}${!cond && detail ? ' :: ' + detail : ''}`);
  };
  const freePort = () => new Promise((res) => { const s = createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => res(p)); }); });
  const procs = [];
  const home = mkdtempSync('/tmp/lbs-');
  const port = await freePort();
  let srvEnv;
  const startServer = () => {
    srvEnv = { ...process.env, LADYBIRD_HOME: home, LADYBIRD_NO_OSASCRIPT: '1', SHELL: '/bin/sh' };
    const p = spawn(bin('ladybirdd'), ['--home', home, '--port', String(port)], { env: srvEnv, stdio: 'ignore' });
    procs.push(p);
    return p;
  };
  let server = startServer();
  await until(() => existsSync(join(home, 'server.json')), 8000);
  await sleep(200);
  const lb = (...a) => execFileSync(bin('lb'), a, { env: srvEnv, encoding: 'utf8' }).trim();
  const base = `http://127.0.0.1:${port}`;
  const ownerUrl = () => `${base}/app/#token=${JSON.parse(readFileSync(join(home, 'server.json'), 'utf8')).token}`;

  // The client files, as the server serves them.
  const dir = mkdtempSync('/tmp/lbs-app-');
  for (const f of ['app.js', 'lb_web.js', 'lb_web_bg.wasm', 'index.html']) {
    const r = await fetch(`${base}/app/${f}`);
    writeFileSync(join(dir, f), Buffer.from(await r.arrayBuffer()));
  }

  async function page(url, touch = false) {
    const child = fork(fileURLToPath(import.meta.url), ['--page', dir, url, touch ? '1' : '0'], { stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
    procs.push(child);
    let seq = 0;
    const waits = new Map();
    child.on('message', (m) => { const x = waits.get(m.id); if (x) { waits.delete(m.id); if (m.err) x.rej(new Error(m.err)); else x.res(m.v); } });
    const ev = (fn, ...args) => new Promise((res, rej) => { const id = ++seq; waits.set(id, { res, rej }); child.send({ id, fn: String(fn), args }); });
    await until(() => ev(() => window.__lb && window.__lb.ready()), 15000);
    return { ev, close: () => child.kill() };
  }
  // A pane in raw mode that appends every byte it receives to a file.
  const dumps = mkdtempSync('/tmp/lbs-dump-');
  function dumper(label, setup = '') {
    writeFileSync(join(dumps, label), '');
    lb('run', '--split', 'tab', '--label', label, '--', '/bin/sh', '-c',
      `stty raw -echo; printf '${setup}'; exec cat >> ${join(dumps, label)}`);
  }
  const at = (label) => readFileSync(join(dumps, label)).length;
  const received = (label, from = 0) => readFileSync(join(dumps, label)).subarray(from).toString('utf8');
  // Desktop metrics with the stub font: 13 px, so a cell is 8 x 16 device px at (0, 0).
  const cx = (c) => (c + 0.5) * 8, cy = (r) => (r + 0.5) * 16;

  try {
    // ---- mouse ----
    dumper('mouse', '\\033[?1002h\\033[?1006h');
    await sleep(500);
    const p = await page(ownerUrl());
    ok('client starts and attaches as owner', await p.ev(() => window.__lb.ready() && window.__lb.role() === 'owner'));
    await p.ev((l) => H.pick(l), 'mouse');
    const modes = await p.ev(() => window.__lb.modes(window.__lb.panes()[0]));
    ok('mouse: DEC 1002 + 1006 tracked', (modes & (2048 | 8192)) === (2048 | 8192), String(modes));
    let n = at('mouse');
    await p.ev((a, b, c, d) => { H.mouse('pointerdown', a, b); H.mouse('pointermove', c, b); H.mouse('pointermove', c, b); H.mouse('pointerup', d, b); }, cx(4), cy(2), cx(6), cx(7));
    await sleep(700);
    ok('mouse: press, drag, release as SGR (one report per cell)', received('mouse', n) === '\x1b[<0;5;3M\x1b[<32;7;3M\x1b[<0;8;3m', JSON.stringify(received('mouse', n)));
    n = at('mouse');
    await p.ev((x, y) => H.wheel(-40, x, y), cx(1), cy(1));
    await sleep(500);
    ok('mouse: wheel up is button 64 (40 px = 2 lines)', received('mouse', n) === '\x1b[<64;2;2M\x1b[<64;2;2M', JSON.stringify(received('mouse', n)));
    n = at('mouse');
    await p.ev((x, y, z) => { H.mouse('pointerdown', x, y, { shiftKey: true }); H.mouse('pointerup', z, y, { shiftKey: true }); }, cx(1), cy(1), cx(3));
    await sleep(400);
    ok('mouse: shift+drag stays local (selection)', received('mouse', n) === '', JSON.stringify(received('mouse', n)));
    dumper('mousep', '\\033[?1003h\\033[?1016h');
    await sleep(500);
    await p.ev((l) => H.pick(l), 'mousep');
    n = at('mousep');
    await p.ev(() => H.mouse('pointermove', 20, 40, { buttons: 0 }));
    await sleep(500);
    ok('mouse: any-motion with SGR-pixels (1016)', received('mousep', n) === '\x1b[<35;21;41M', JSON.stringify(received('mousep', n)));
    dumper('mousex', '\\033[?1000h');
    await sleep(500);
    await p.ev((l) => H.pick(l), 'mousex');
    n = at('mousex');
    await p.ev((x, y) => { H.mouse('pointerdown', x, y); H.mouse('pointerup', x, y); }, cx(0), cy(0));
    await sleep(500);
    ok('mouse: X10 encoding (1000)', received('mousex', n) === '\x1b[M !!\x1b[M#!!', JSON.stringify(received('mousex', n)));

    // ---- images ----
    const b64 = (b) => Buffer.from(b).toString('base64');
    const crcT = Array.from({ length: 256 }, (_, k) => { let c = k; for (let i = 0; i < 8; i++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
    const crc = (b) => { let c = 0xffffffff; for (const x of b) c = crcT[(c ^ x) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
    const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
    const png = (wd, ht) => {
      const ih = Buffer.alloc(13); ih.writeUInt32BE(wd, 0); ih.writeUInt32BE(ht, 4); ih.set([8, 6, 0, 0, 0], 8);
      const raw = Buffer.alloc((wd * 4 + 1) * ht, 200);
      for (let y = 0; y < ht; y++) raw[y * (wd * 4 + 1)] = 0; // filter: none
      return Buffer.concat([Buffer.from([0x89, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ih), chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
    };
    const rgba = Buffer.alloc(16 * 32 * 4, 90);
    let six = '\x1bP0;1;0q"1;1;16;32#1;2;0;90;0#1';
    for (let band = 0; band < 6; band++) six += '!16~-';
    six += '\x1b\\';
    const imgdir = mkdtempSync('/tmp/lbs-img-');
    writeFileSync(join(imgdir, 'img'), `A \x1b_Ga=T,f=100,i=1,q=2;${b64(png(16, 32))}\x1b\\B\r\nC \x1b_Ga=T,f=32,o=z,s=16,v=32,i=2,q=2;${b64(deflateSync(rgba))}\x1b\\D\r\nE ${six}F\r\n`);
    lb('run', '--split', 'tab', '--label', 'images', '--', '/bin/sh', '-c', `cat ${join(imgdir, 'img')}; sleep 600`);
    await sleep(700);
    await p.ev(() => { H.draws.length = 0; });
    await p.ev((l) => H.pick(l), 'images');
    await until(() => p.ev(() => window.__lb.images().filter((i) => i.state === 'ok').length >= 3 && H.draws.length >= 3), 8000);
    const imgs = await p.ev(() => window.__lb.images());
    ok('images: PNG, zlib RGBA and sixel (server snapshot) decode', imgs.filter((i) => i.state === 'ok').length >= 3, JSON.stringify(imgs));
    const pl = await p.ev(() => window.__lb.placements());
    // Server cells are 8x16: 16x32 px is 2x2 cells, the 16x36 sixel 2x3.
    ok('images: placements of 2x2, 2x2 and 2x3 cells at column 2', pl.length === 3 && pl.every((q) => q.cols === 2 && q.col === 2) &&
      pl.map((q) => q.rows).join() === '2,2,3', JSON.stringify(pl));
    const rects = [...new Set(await p.ev(() => H.draws))].sort();
    ok('images: drawn into their cells (16 px wide at x=16, 32 or 48 px high)', rects.length >= 3 && rects.every((r) => /^16,\d+,16,(32|48)$/.test(r)), JSON.stringify(rects));
    const txt = (await p.ev(() => window.__lb.text())) || '';
    // After a kitty image the cursor ends on its last row, right of it; after a sixel, below it.
    ok('images: the cursor moves past each image as in lb_term', /A\n {4}B\nC\n {4}D\nE\n\n\n {2}F/.test(txt), JSON.stringify(txt.slice(0, 160)));
    // An animation whose current frame is the opaque RGB frame 2, and a relative child of
    // its placement two cells right of it.
    const red = Buffer.alloc(16 * 32 * 4, 255);
    const rgb = Buffer.alloc(16 * 32 * 3, 40);
    writeFileSync(join(imgdir, 'anim'), `G \x1b_Ga=t,f=32,s=16,v=32,i=5,q=2;${b64(red)}\x1b\\` +
      `\x1b_Ga=f,f=24,s=16,v=32,i=5,q=2;${b64(rgb)}\x1b\\\x1b_Ga=a,i=5,c=2,q=2\x1b\\` +
      `\x1b_Ga=p,i=5,p=1,q=2\x1b\\\x1b_Ga=p,i=5,p=2,P=5,Q=1,H=3,c=1,r=1,q=2\x1b\\H\r\n`);
    lb('run', '--split', 'tab', '--label', 'anim', '--', '/bin/sh', '-c', `cat ${join(imgdir, 'anim')}; sleep 600`);
    await sleep(700);
    await p.ev(() => { H.draws.length = 0; H.drawnPx.clear(); });
    await p.ev((l) => H.pick(l), 'anim');
    await until(() => p.ev(() => window.__lb.placements().length >= 2 && H.draws.length >= 2), 8000);
    const apl = await p.ev(() => window.__lb.placements());
    ok('images: a relative placement sits next to its parent', apl.length === 2 &&
      apl.map((q) => `${q.row}:${q.col}:${q.cols}x${q.rows}`).join() === '0:2:2x2,0:5:1x1', JSON.stringify(apl));
    const apx = await p.ev(() => [...H.drawnPx]);
    ok('images: an animation shows lb_term\'s current frame (frame 2, not the red root)',
      apx.includes('40,40,40,255') && !apx.includes('255,255,255,255'), JSON.stringify(apx));
    rmSync(imgdir, { recursive: true, force: true });

    // ---- OSC 52 ----
    lb('run', '--split', 'tab', '--label', 'clip', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
    await sleep(500);
    const shareUrl = lb('share', 'create', '--pane', 'clip', '--web').match(/browser: (\S+)/)?.[1];
    const viewUrl = lb('share', 'create', '--pane', 'clip', '--read-only', '--web').match(/browser: (\S+)/)?.[1];
    await p.ev((l) => H.pick(l), 'clip');
    const guest = await page(shareUrl);
    const viewer = await page(viewUrl);
    ok('guest roles', (await guest.ev(() => window.__lb.role())) === 'controller' && (await viewer.ev(() => window.__lb.role())) === 'viewer');
    const clipShown = (x) => x.ev(() => !H.$('#clip').hidden);
    lb('send', '--raw', 'clip', "printf '\\033]52;c;aGVsbG8gY2xpcA==\\007'\r");
    await until(() => clipShown(p));
    ok('OSC 52: the owner is asked, with the size', await p.ev(() => !H.$('#clip').hidden && H.$('#clip-msg').textContent.includes('10 characters')));
    ok('OSC 52: nothing is written before the click', (await p.ev(() => H.clip.text)) === null);
    await p.ev(() => H.$('#clip-ok').click());
    await sleep(100);
    ok('OSC 52: Copy writes it', (await p.ev(() => H.clip.text)) === 'hello clip');
    ok('OSC 52: a controller and a viewer never see it', !(await clipShown(guest)) && !(await clipShown(viewer)) &&
      (await guest.ev(() => H.clip.text)) === null && (await viewer.ev(() => H.clip.text)) === null);
    await p.ev(() => localStorage.setItem('lb.osc52', 'block'));
    lb('send', '--raw', 'clip', "printf '\\033]52;c;YmxvY2s=\\007'\r");
    await sleep(800);
    ok('OSC 52: the Block setting drops writes', !(await clipShown(p)) && (await p.ev(() => H.clip.text)) === 'hello clip');
    await p.ev(() => localStorage.setItem('lb.osc52', 'allow'));
    lb('send', '--raw', 'clip', "printf '\\033]52;c;YWxsb3c=\\007'\r");
    await until(async () => (await p.ev(() => H.clip.text)) === 'allow');
    ok('OSC 52: the Allow setting writes without a prompt', (await p.ev(() => H.clip.text)) === 'allow' && !(await clipShown(p)));
    await p.ev(() => localStorage.removeItem('lb.osc52'));
    for (const x of [guest, viewer]) {
      const errs = await x.ev(() => H.errors);
      ok('guest page: no errors', errs.length === 0, errs.join(' | '));
      x.close();
    }

    // ---- touch: toolbar, tap, IME, pinch ----
    dumper('phone', '\\033[?1000h\\033[?1006h');
    await sleep(500);
    const t = await page(ownerUrl(), true);
    await t.ev((l) => H.pick(l), 'phone');
    const keys = await t.ev(() => !H.$('#keys').hidden && [...document.querySelectorAll('#keys button')].map((b) => b.dataset.k).join(','));
    ok('touch: toolbar with esc tab ctrl alt arrows | / more', keys === 'Escape,Tab,ctrl,alt,ArrowLeft,ArrowDown,ArrowUp,ArrowRight,|,/,more', String(keys));
    n = at('phone');
    await t.ev(() => { for (const k of ['Escape', 'alt', '|', 'ctrl', 'ArrowUp', 'ctrl', 'alt', 'Tab']) H.key(k); });
    await sleep(600);
    ok('touch: esc, alt+|, ctrl+up, ctrl+alt+tab', received('phone', n) === '\x1b\x1b|\x1b[1;5A\x1b\t', JSON.stringify(received('phone', n)));
    n = at('phone');
    await t.ev(() => { H.key('ctrl'); H.input('c'); });
    await sleep(400);
    ok('touch: sticky ctrl + c from the soft keyboard', received('phone', n) === '\x03', JSON.stringify(received('phone', n)));
    n = at('phone');
    await t.ev(() => { H.touch('pointerdown', 5, 3, 3); H.touch('pointerup', 5, 3, 3); });
    await sleep(500);
    ok('touch: a tap is a click for a mouse-mode program', received('phone', n) === '\x1b[<0;1;1M\x1b[<0;1;1m', JSON.stringify(received('phone', n)));
    n = at('phone');
    await t.ev(() => { H.comp('compositionstart', ''); for (const s of ['ㅎ', '하', '한']) H.comp('compositionupdate', s); H.comp('compositionend', '한'); });
    await sleep(400);
    ok('touch IME: Hangul syllable sent once, at commit', received('phone', n) === '한', JSON.stringify(received('phone', n)));
    n = at('phone');
    await t.ev(() => { H.comp('compositionstart', ''); for (const s of ['h', 'he', 'hel', 'help']) H.comp('compositionupdate', s); });
    await sleep(300);
    const mid = received('phone', n);
    await t.ev(() => { H.comp('compositionupdate', 'hello'); H.comp('compositionend', 'hello'); });
    await sleep(400);
    ok('touch IME: Latin composition streams live', mid === 'help', JSON.stringify(mid));
    ok('touch IME: corrections become DEL + retype', received('phone', n) === 'help\x7flo', JSON.stringify(received('phone', n)));
    const z0 = await t.ev(() => window.__lb.zoom());
    await t.ev(() => {
      H.touch('pointerdown', 1, 100, 100); H.touch('pointerdown', 2, 140, 100);
      for (let d = 50; d <= 120; d += 10) H.touch('pointermove', 2, 100 + d, 100);
      H.touch('pointerup', 2, 220, 100); H.touch('pointerup', 1, 100, 100);
    });
    await sleep(200);
    const z1 = await t.ev(() => window.__lb.zoom());
    ok('touch: pinch zooms the font (3x spread)', z1 > z0 * 2.5, `${z0} -> ${z1}`);
    ok('touch: the zoom is remembered', Number(await t.ev(() => localStorage.getItem('lb.zoom'))) === z1);
    const terr = await t.ev(() => H.errors);
    ok('touch page: no errors', terr.length === 0, terr.join(' | '));
    t.close();

    // ---- reconnect ----
    lb('run', '--split', 'tab', '--label', 'keep', '--', '/bin/sh', '-c', 'echo survives-restart; sleep 600');
    await sleep(400);
    const keep = lb('share', 'create', '--pane', 'keep', '--web').match(/browser: (\S+)/)?.[1];
    const r = await page(keep);
    await until(async () => ((await r.ev(() => window.__lb.text())) || '').includes('survives'));
    ok('reconnect: share page attached', ((await r.ev(() => window.__lb.text())) || '').includes('survives-restart'));
    server.kill('SIGTERM');
    await until(() => r.ev(() => !H.$('#reconn').hidden), 8000);
    ok('reconnect: the pill shows while the server is down', await r.ev(() => !H.$('#reconn').hidden && /Reconnecting/.test(H.$('#reconn').textContent)));
    await sleep(4000);
    ok('reconnect: an unreachable server never ends at the token form', await r.ev(() => H.$('#login').hidden));
    await until(() => !existsSync(join(home, 'server.json')), 5000);
    server = startServer();
    await until(() => r.ev(() => window.__lb.ready() && H.$('#reconn').hidden), 30000);
    ok('reconnect: back after the restart, pill gone', await r.ev(() => window.__lb.ready() && H.$('#reconn').hidden));
    await until(async () => ((await r.ev(() => window.__lb.text())) || '').includes('survives'), 8000);
    ok('reconnect: the pane resumes from a fresh snapshot', ((await r.ev(() => window.__lb.text())) || '').includes('survives-restart'));
    const rerr = await r.ev(() => H.errors);
    ok('reconnect page: no errors', rerr.length === 0, rerr.join(' | '));
    r.close();
    const perr = await p.ev(() => H.errors);
    ok('owner page: no errors', perr.length === 0, perr.join(' | '));
    p.close();
  } catch (e) {
    ok('smoke ran to the end', false, String(e && e.stack || e));
  } finally {
    for (const x of procs) x.kill('SIGTERM');
    await sleep(300);
    rmSync(home, { recursive: true, force: true });
    rmSync(dir, { recursive: true, force: true });
    rmSync(dumps, { recursive: true, force: true });
    const failed = results.filter((x) => !x.pass).length;
    console.log(`\n${results.length - failed}/${results.length} passed`);
    process.exit(failed ? 1 : 0);
  }
}
