// End-to-end check of the web client in a headless browser (no window, muted).
// Usage: node e2e.mjs <chrome binary> <folder of ladybirdd and lb> <out dir>   (or: scripts/web-e2e.sh)
// Chrome runs with --headless=new and --mute-audio only, driven over CDP by ./cdp.mjs (no
// packages). Only the screenshots stay, in <out dir>.
// Starts a private ladybirdd (temp LADYBIRD_HOME), opens /app with owner, controller and viewer
// tokens, and checks rendering, typing, Korean IME composition, paste, tabs/splits, viewer
// read-only, owner fit-resize and that the CSP raised no violations. See docs/web.md.
import { spawn, execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, realpathSync, existsSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { deflateSync } from 'node:zlib';
import { freePort, launch } from './cdp.mjs';
import { remove, stop } from './stop.mjs';
import { v8 } from './v8.mjs';
import { v9 } from './v9.mjs';
import { change } from './change.mjs';
import { push } from './push.mjs';

const [chrome, bins, out] = process.argv.slice(2);
const bin = (n) => join(bins, n);
// Homes, Chrome's profiles, and what Chrome puts into the temporary folder: all of it is in here and
// goes at the end. Servers and Chrome have sockets in it, whose path can have no more than 103
// characters. So it is not in the repository, which may be anywhere, and not in a temporary folder
// with a long name, such as macOS has.
const work = mkdtempSync(join(realpathSync(tmpdir().length > 40 ? '/tmp' : tmpdir()), 'lbw-'));
process.env.TMPDIR = work;
process.env.MAC_CHROMIUM_TMPDIR = work; // on macOS Chrome asks for this one, and killed it cleans up nothing
const tmp = (p) => mkdtempSync(join(work, p));
const home = tmp('home-');
const env = { ...process.env, LADYBIRD_HOME: home, LADYBIRD_NO_OSASCRIPT: '1', SHELL: '/bin/sh' };
const lb = (...a) => execFileSync(bin('lb'), a, { env, encoding: 'utf8' }).trim();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const ok = (name, cond, detail = '') => {
  results.push({ name, pass: !!cond, detail });
  console.log(`${cond ? 'PASS' : 'FAIL'} ${name}${detail ? ' :: ' + detail : ''}`);
};

const server = spawn(bin('ladybirdd'), ['--home', home, '--port', '0', '--no-restore'], { env, stdio: 'ignore' });
let browser;
const extra = []; // the servers and browsers of single sections
// Every process this run started, and then the folder they worked in.
async function stopAll() {
  await Promise.all([server, ...extra].concat(browser?.proc ?? []).map((p) => (p.spawnfile === chrome
    ? stop(ok, 'Chrome', p, { signal: 'SIGKILL' }) : stop(ok, 'ladybirdd', p))));
  remove(ok, work);
}
// Whatever happens (Ctrl-C, a kill, a hang, an error that nobody catches), nothing of it stays.
let stopping = false;
async function hardStop(why) {
  if (stopping) return; // what is being stopped can cause more errors
  stopping = true;
  console.log(`FAIL e2e stopped: ${why}`);
  await stopAll();
  process.exit(2);
}
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(sig, () => hardStop(sig));
process.on('uncaughtException', (e) => hardStop(String(e?.stack ?? e)));
setTimeout(() => hardStop('watchdog: over 8 minutes'), 8 * 60_000).unref();

// ---- v0.5 helpers ----------------------------------------------------------------------------

// A pane in raw mode (after `setup`, mode sequences) appending every byte it receives to a file.
const dumps = tmp('dump-');
function dumper(label, setup = '') {
  writeFileSync(join(dumps, label), '');
  lb('run', '--split', 'tab', '--label', label, '--', '/bin/sh', '-c',
    `stty raw -echo; printf '${setup}'; exec cat >> ${join(dumps, label)}`);
}
const at = (label) => readFileSync(join(dumps, label)).length;
const received = (label, from = 0) => readFileSync(join(dumps, label)).subarray(from).toString('utf8');
function png(w, h, rgba) {
  const crcT = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
  const crc = (b) => { let c = 0xffffffff; for (const x of b) c = crcT[(c ^ x) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const chunk = (t, d) => { const len = Buffer.alloc(4); len.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([len, td, c]); };
  const raw = Buffer.alloc((w * 4 + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) Buffer.from(rgba).copy(raw, y * (w * 4 + 1) + 1 + x * 4);
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([0x89, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))]);
}
const red = (px) => px && px[0] > 180 && px[1] < 80 && px[2] < 80;
const blue = (px) => px && px[2] > 180 && px[0] < 80 && px[1] < 80;
const green = (px) => px && px[1] > 160 && px[0] < 80 && px[2] < 80;

main: try {
  for (let i = 0; i < 200 && !existsSync(join(home, 'server.json')); i++) await sleep(25);
  const sf = JSON.parse(readFileSync(join(home, 'server.json'), 'utf8'));
  const base = `http://127.0.0.1:${sf.port}`;

  lb('run', '--label', 'demo', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
  await sleep(300);
  lb('send', '--raw', 'demo', "printf 'hello \\344\\270\\226 web\\n'\r");
  const share = lb('share', 'create', '--pane', 'demo', '--label', 'phone', '--web');
  const shareUrl = share.match(/browser: (\S+)/)?.[1];
  ok('lb share create --web prints a /app/#token= link', shareUrl && /^http:\/\/127\.0\.0\.1:\d+\/app\/#token=lbs_[0-9a-f]+$/.test(shareUrl), shareUrl);
  const viewUrl = lb('share', 'create', '--pane', 'demo', '--read-only', '--web').match(/browser: (\S+)/)?.[1];

  // --ignore-certificate-errors (in cdp.mjs): the TLS phase uses ladybirdd's self-signed cert.
  browser = await launch({ executablePath: chrome, userDataDir: join(work, 'chrome'), port: await freePort() });

  async function open(url, w = 1100, h = 700) {
    const page = await browser.newPage();
    await page.setViewport({ width: w, height: h, deviceScaleFactor: 2 });
    page.errors = [];
    page.on('console', (m) => { if (m.type() === 'error') page.errors.push(m.text()); });
    page.on('pageerror', (e) => page.errors.push(String(e)));
    await page.evaluateOnNewDocument(() => {
      window.__csp = [];
      document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI));
    });
    const requests = [];
    page.on('request', (r) => requests.push(r.url()));
    page.requests = requests;
    await page.goto(url, { waitUntil: 'load' });
    await page.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
    return page;
  }
  const screen = (page) => page.evaluate(() => window.__lb.text());
  const capture = () => lb('capture', 'demo');
  // LB_E2E_ONLY=v6 runs only the v0.6 checks (quicker while working on them), v9:answer,stays only
  // these two sections of the v0.9 ones.
  if (process.env.LB_E2E_ONLY === 'v6') { await v6(base, sf, open); break main; }
  const [part, sections] = (process.env.LB_E2E_ONLY || '').split(':');
  const ctx = { ok, bin, tmp, env, out, work, chrome, freePort, extra, only: sections?.split(',') };
  if (part === 'v8') { await v8(ctx); break main; }
  if (part === 'v9') { await v9(ctx); break main; }
  if (part === 'push') { await push(ctx); break main; }
  if (part === 'change') { await change(ctx); break main; }

  // ---- controller (share token) --------------------------------------------------------
  const p = await open(shareUrl);
  ok('fragment token is stripped from the address bar', !(await p.evaluate(() => location.href)).includes('token'));
  ok('no request URL carries the token', p.requests.every((u) => !u.split('#')[0].includes('lbs_')), p.requests.join(' '));
  ok('role is controller', (await p.evaluate(() => window.__lb.role())) === 'controller');
  // What the shell prints can come a moment later.
  await p.waitForFunction(() => (window.__lb.text() || '').includes('hello'), { timeout: 5000 }).catch(() => {});
  ok('snapshot renders the pane (UTF-8 via the WASM grid)', (await screen(p)).includes('hello 世 web'), JSON.stringify((await screen(p)).slice(0, 200)));

  await p.click('canvas');
  await p.keyboard.type('echo typed-$((6*7))');
  await p.keyboard.press('Enter');
  await sleep(500);
  ok('typing reaches the PTY', capture().includes('typed-42'));
  ok('output streams back to the canvas', (await screen(p)).includes('typed-42'));

  // Korean IME: compose 한 then 글 through CDP (compositionstart/update/end), then Enter.
  const cdp = await p.target().createCDPSession();
  await p.keyboard.type('echo ');
  for (const [steps, final] of [[['ㅎ', '하', '한'], '한'], [['ㄱ', '그', '글'], '글']]) {
    for (const s of steps) await cdp.send('Input.imeSetComposition', { text: s, selectionStart: s.length, selectionEnd: s.length });
    await cdp.send('Input.insertText', { text: final });
  }
  await p.keyboard.press('Enter');
  await sleep(500);
  const cap = capture();
  ok('Hangul IME composition commits once per syllable', /\n한글\s*(\n|$)/.test(cap) || cap.includes('\n한글'), JSON.stringify(cap.slice(-120)));
  ok('no duplicated jamo', !cap.includes('한한') && !cap.includes('ㅎ') && !cap.includes('하한'));

  // Paste with bracketed paste off: newline becomes CR, runs.
  await p.evaluate(() => {
    const dt = new DataTransfer();
    dt.setData('text/plain', 'echo pasted-ok\n');
    document.getElementById('ime').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
  });
  await sleep(500);
  ok('paste is sent', capture().includes('pasted-ok'));

  // Selection → text (copy path, minus the clipboard permission).
  const sel = await p.evaluate(() => window.__lb.text().split('\n').find((l) => l.startsWith('hello')));
  ok('row text extraction for copy', sel && sel.includes('hello 世 web'));
  ok('controller page: no console errors', p.errors.length === 0, p.errors.join(' | '));
  ok('controller page: no CSP violations', (await p.evaluate(() => window.__csp)).length === 0, JSON.stringify(await p.evaluate(() => window.__csp)));
  await p.screenshot({ path: join(out, 'controller.png') });

  // ---- viewer ----------------------------------------------------------------------------
  const v = await open(viewUrl, 390, 760); // phone-sized
  ok('role is viewer', (await v.evaluate(() => window.__lb.role())) === 'viewer');
  ok('viewer badge shown', (await v.$eval('#who', (e) => !e.hidden && e.textContent)).includes('view only'));
  await v.click('canvas');
  await v.keyboard.type('echo viewer-typed');
  await v.keyboard.press('Enter');
  await sleep(400);
  ok('viewer input never reaches the PTY', !capture().includes('viewer-typed'));
  ok('viewer sees live output', (await screen(v)).includes('typed-42'));
  await v.screenshot({ path: join(out, 'viewer-phone.png') });

  // ---- owner: tabs, splits, fit ----------------------------------------------------------
  lb('run', '--split', 'right', '--label', 'side', '--', '/usr/bin/env', 'PS1=% ', '/bin/sh', '-i');
  lb('run', '--split', 'tab', '--label', 'second', '--', '/bin/sh', '-c', 'echo second tab; sleep 600');
  await sleep(400);
  const o = await open(`${base}/app/#token=${sf.token}`, 1200, 700);
  await sleep(300);
  ok('owner role', (await o.evaluate(() => window.__lb.role())) === 'owner');
  const tabs = await o.evaluate(() => window.__lb.tabs());
  ok('tab list shows both tabs', tabs.length === 2, JSON.stringify(tabs));
  await o.evaluate(() => document.querySelectorAll('#tabs .tab')[0].click());
  await o.waitForFunction(() => window.__lb.ready() && window.__lb.panes().length === 2, { timeout: 5000 }).catch(() => {});
  ok('split layout shows two panes', (await o.evaluate(() => window.__lb.panes())).length === 2, JSON.stringify(await o.evaluate(() => window.__lb.panes())));
  await o.screenshot({ path: join(out, 'owner-split.png') });
  await o.evaluate(() => document.querySelectorAll('#tabs .tab')[1].click());
  await o.waitForFunction(() => window.__lb.ready() && (window.__lb.text() || '').includes('second tab'), { timeout: 5000 }).catch(() => {});
  ok('switching tabs attaches the other tab', ((await screen(o)) || '').includes('second tab'));
  await o.evaluate(() => document.querySelectorAll('#tabs .tab')[0].click());
  await sleep(300);
  const before = JSON.parse(lb('ls', '--json'));
  const colsOf = (st) => Object.values(st.panes || {}).find((x) => x.label === 'demo')?.cols;
  const c0 = colsOf(before);
  await o.setViewport({ width: 700, height: 500, deviceScaleFactor: 2 });
  await o.click('#fit');
  await sleep(1000);
  const c1 = colsOf(JSON.parse(lb('ls', '--json')));
  ok('owner Fit resizes the pane to the browser', c0 && c1 && c1 !== c0, `${c0} -> ${c1}`);
  await o.waitForFunction(() => window.__lb.ready(), { timeout: 5000 }).catch(() => {});
  ok('re-attached after resize, content intact', ((await o.evaluate(() => window.__lb.text('p1'))) || '').includes('typed-42'));
  ok('owner page: no console errors', o.errors.length === 0, o.errors.join(' | '));
  ok('owner page: no CSP violations', (await o.evaluate(() => window.__csp)).length === 0);
  await o.screenshot({ path: join(out, 'owner-fit.png') });

  // ---- colours, attributes, box drawing, wide chars (screenshot for review) ---------------
  lb('run', '--split', 'tab', '--label', 'colors', '--', '/bin/sh', '-c',
    "printf '\\033[1mbold\\033[0m \\033[2mdim\\033[0m \\033[3mitalic\\033[0m \\033[4munder\\033[0m \\033[9mstrike\\033[0m \\033[7minverse\\033[0m\\n'; " +
    "for i in 0 1 2 3 4 5 6 7; do printf '\\033[4%sm  \\033[10%sm  ' $i $i; done; printf '\\033[0m\\n'; " +
    "for i in $(seq 16 51); do printf '\\033[48;5;%sm ' $i; done; printf '\\033[0m\\n'; " +
    "printf '\\033[38;2;255;120;0mtruecolor\\033[0m ┌──┬──┐ │한│글│ └──┴──┘ 🦀 e\\314\\201\\n'; sleep 600");
  await sleep(500);
  {
    const c = await open(`${base}/app/#token=${sf.token}`, 900, 400);
    await c.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('colors'))?.click());
    await c.waitForFunction(() => window.__lb.ready() && (window.__lb.text() || '').includes('truecolor'), { timeout: 5000 }).catch(() => {});
    ok('attributes and colours render without errors', ((await screen(c)) || '').includes('truecolor') && c.errors.length === 0, c.errors.join(' | '));
    await c.screenshot({ path: join(out, 'colors.png') });
    await c.close();
  }

  await v5(base, sf, open);
  await v6(base, sf, open);
  await v8(ctx);
  await v9(ctx);
  await change(ctx);
  await push(ctx);

  // ---- TLS: https page, wss socket, same-origin check on the secure scheme ---------------
  {
    const th = tmp('lbt-');
    const tenv = { ...env, LADYBIRD_HOME: th };
    const tsrv = spawn(bin('ladybirdd'), ['--home', th, '--port', '0', '--tls', '--no-restore'], { env: tenv, stdio: 'ignore' });
    extra.push(tsrv);
    try {
      for (let i = 0; i < 400 && !existsSync(join(th, 'server.json')); i++) await sleep(25);
      await sleep(200);
      const tlb = (...a) => execFileSync(bin('lb'), a, { env: tenv, encoding: 'utf8' }).trim();
      tlb('run', '--label', 'tls', '--', '/bin/sh', '-c', 'echo over-tls; sleep 600');
      const link = tlb('share', 'create', '--pane', 'tls', '--web').match(/browser: (\S+)/)?.[1] || '';
      ok('TLS server: --web prints an https link', /^https:\/\/[^/]+:\d+\/app\/#token=lbs_/.test(link), link);
      // The hostname may not resolve here: same server through 127.0.0.1.
      const url = link.replace(/^https:\/\/[^/]+:/, 'https://127.0.0.1:');
      const t = await open(url);
      await t.waitForFunction(() => (window.__lb.text() || '').includes('over-tls'), { timeout: 5000 }).catch(() => {});
      ok('https page + wss socket render the pane', ((await screen(t)) || '').includes('over-tls'));
      ok('TLS page: no CSP violations or errors', (await t.evaluate(() => window.__csp)).length === 0 && t.errors.length === 0, t.errors.join(' | '));
      await t.close();
    } finally {
      await stop(ok, 'the TLS server', tsrv);
    }
  }

  // ---- a bad token ends at the login form --------------------------------------------------
  const bad = await browser.newPage();
  await bad.goto(`${base}/app/#token=lbs_${'0'.repeat(64)}`);
  await bad.waitForFunction(() => !document.getElementById('login').hidden, { timeout: 15000 }).catch(() => {});
  ok('bad token: login form with a message', await bad.$eval('#login', (e) => !e.hidden));
} catch (e) {
  ok('e2e ran to the end', false, String(e && e.stack || e));
} finally {
  await browser?.close().catch(() => {});
  await stopAll();
  const failed = results.filter((r) => !r.pass).length;
  console.log(`\n${results.length - failed}/${results.length} passed`);
  process.exit(failed ? 1 : 0);
}

// ---- v0.5: mouse, images, OSC 52, mobile, reconnect ---------------------------------------
async function v5(base, sf, open) {
  const owner = `${base}/app/#token=${sf.token}`;
  async function ownerOn(label, w = 1000, h = 600) {
    const pg = await open(owner, w, h);
    await pg.evaluate((l) => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes(l))?.click(), label);
    await pg.waitForFunction(() => window.__lb.ready() && window.__lb.panes().length > 0, { timeout: 5000 }).catch(() => {});
    await sleep(300);
    return pg;
  }
  // ---- mouse reporting (desktop) ----
  try {
    dumper('mouse', '\\033[?1002h\\033[?1006h');
    await sleep(400);
    const pg = await ownerOn('mouse');
    const box = await pg.$eval('.pane.focus canvas', (c) => { const r = c.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height }; });
    const modes = await pg.evaluate(() => window.__lb.modes(window.__lb.panes()[0]));
    ok('mouse: the client tracks DEC 1002 + 1006 from the program', (modes & 2048) && (modes & 8192), String(modes));
    const n0 = at('mouse');
    const pane = JSON.parse(lb('ls', '--json'));
    const pinfo = Object.values(pane.panes).find((x) => x.label === 'mouse');
    const cx = (c) => box.x + ((c + 0.5) * box.w) / pinfo.cols, cy = (r) => box.y + ((r + 0.5) * box.h) / pinfo.rows;
    await pg.mouse.move(cx(4), cy(2));
    await pg.mouse.down();
    await pg.mouse.move(cx(7), cy(2), { steps: 3 });
    await pg.mouse.up();
    await sleep(600);
    const got = received('mouse', n0);
    ok('mouse: press, drag and release go out as SGR reports', got.includes('\x1b[<0;5;3M') && got.includes('\x1b[<32;8;3M') && got.includes('\x1b[<0;8;3m'), JSON.stringify(got));
    const n1 = at('mouse');
    await pg.mouse.wheel({ deltaY: -120 });
    await sleep(500);
    ok('mouse: wheel goes to the program as button 64', received('mouse', n1).includes('\x1b[<64;'), JSON.stringify(received('mouse', n1)));
    const n2 = at('mouse');
    await pg.keyboard.down('Shift');
    await pg.mouse.click(cx(1), cy(1));
    await pg.keyboard.up('Shift');
    await sleep(400);
    ok('mouse: shift+click stays local (selection)', !received('mouse', n2).includes('\x1b[<'), JSON.stringify(received('mouse', n2)));
    // X10 encoding and SGR-pixels.
    await pg.close();
    dumper('mousex', '\\033[?1000h');
    dumper('mousep', '\\033[?1000h\\033[?1016h');
    await sleep(400);
    for (const [label, check] of [['mousex', (g) => g.includes('\x1b[M !!') || /\x1b\[M .{2}/.test(g)], ['mousep', (g) => /\x1b\[<0;\d+;\d+M/.test(g)]]) {
      const q = await ownerOn(label);
      const b = await q.$eval('.pane.focus canvas', (c) => { const r = c.getBoundingClientRect(); return { x: r.left, y: r.top }; });
      const m0 = at(label);
      await q.mouse.click(b.x + 2, b.y + 2);
      await sleep(500);
      ok(`mouse: ${label === 'mousex' ? 'X10 (1000)' : 'SGR-pixels (1016)'} encoding`, check(received(label, m0)), JSON.stringify(received(label, m0)));
      await q.close();
    }
  } catch (e) { ok('mouse section ran', false, String(e.stack || e)); }

  // ---- images: kitty PNG, raw zlib RGBA, sixel (decoded in WASM) ----
  try {
    const dir = tmp('lbimg-');
    const b64 = (b) => Buffer.from(b).toString('base64');
    const kpng = `\x1b_Ga=T,f=100,i=1,q=2;${b64(png(16, 32, [230, 20, 20, 255]))}\x1b\\`;
    const rgba = Buffer.alloc(16 * 32 * 4);
    for (let i = 0; i < 16 * 32; i++) rgba.set([20, 20, 230, 255], i * 4);
    const kz = `\x1b_Ga=T,f=32,o=z,s=16,v=32,i=2,q=2;${b64(deflateSync(rgba))}\x1b\\`;
    // A 16x36 green sixel (six 6-pixel bands).
    let six = '\x1bP0;1;0q"1;1;16;32#1;2;0;90;0#1';
    for (let band = 0; band < 6; band++) six += '!16~-';
    six += '\x1b\\';
    writeFileSync(join(dir, 'img'), `A ${kpng}B\r\nC ${kz}D\r\nE ${six}F\r\n`);
    lb('run', '--split', 'tab', '--label', 'images', '--', '/bin/sh', '-c', `cat ${join(dir, 'img')}; sleep 600`);
    await sleep(600);
    const pg = await ownerOn('images');
    await pg.waitForFunction(() => window.__lb.images().filter((i) => i.state === 'ok').length >= 3, { timeout: 8000 }).catch(() => {});
    const imgs = await pg.evaluate(() => window.__lb.images());
    ok('images: kitty PNG, zlib RGBA and sixel all decode', imgs.filter((i) => i.state === 'ok').length >= 3, JSON.stringify(imgs));
    // Server cell 8x16: the 16x32 images cover 2x2 cells, the 16x36 sixel 2x3, at column 2.
    const pl = await pg.evaluate(() => window.__lb.placements());
    ok('images: three placements (2x2, 2x2, 2x3 cells)', pl.length === 3 && pl.map((p) => `${p.col}:${p.cols}x${p.rows}`).join() === '2:2x2,2:2x2,2:2x3', JSON.stringify(pl));
    const at = (p) => pg.evaluate((r, c) => window.__lb.cellPixel(null, r, c), p.row, p.col);
    const byRow = [...pl].sort((a, b) => a.row - b.row);
    const px = await Promise.all(byRow.map(at));
    ok('images: canvas readback shows red (PNG), blue (zlib RGBA), green (sixel)', red(px[0]) && blue(px[1]) && green(px[2]), JSON.stringify(px));
    ok('images: text after the image lands where lb_term puts it', /A\n {4}B\nC\n {4}D\nE\n\n\n {2}F/.test((await pg.evaluate(() => window.__lb.text())) || ''), JSON.stringify((await pg.evaluate(() => window.__lb.text())).slice(0, 200)));
    ok('images: no console errors or CSP violations', pg.errors.length === 0 && (await pg.evaluate(() => window.__csp)).length === 0, pg.errors.join(' | '));
    await pg.screenshot({ path: join(out, 'images.png') });
    await pg.close();
  } catch (e) { ok('images section ran', false, String(e.stack || e)); }

  // ---- OSC 52: owner prompt, guests never ----
  try {
    const ctx = browser.defaultBrowserContext();
    await ctx.overridePermissions(base, ['clipboard-read', 'clipboard-write', 'clipboard-sanitized-write']);
    lb('run', '--split', 'tab', '--label', 'clip', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
    await sleep(400);
    const g = lb('share', 'create', '--pane', 'clip', '--web').match(/browser: (\S+)/)?.[1];
    const vw = lb('share', 'create', '--pane', 'clip', '--read-only', '--web').match(/browser: (\S+)/)?.[1];
    const pg = await ownerOn('clip');
    const guest = await open(g, 600, 400);
    const viewer = await open(vw, 600, 400);
    lb('send', '--raw', 'clip', "printf '\\033]52;c;aGVsbG8gY2xpcA==\\007'\r");
    await pg.waitForFunction(() => !document.getElementById('clip').hidden, { timeout: 5000 }).catch(() => {});
    ok('OSC 52: the owner is asked first', await pg.$eval('#clip', (e) => !e.hidden && e.textContent.includes('10 characters')));
    await pg.click('#clip-ok');
    await sleep(300);
    ok('OSC 52: Copy writes the clipboard', (await pg.evaluate(() => navigator.clipboard.readText())) === 'hello clip');
    ok('OSC 52: a controller never gets it', await guest.$eval('#clip', (e) => e.hidden));
    ok('OSC 52: a viewer never gets it', await viewer.$eval('#clip', (e) => e.hidden));
    await pg.evaluate(() => localStorage.setItem('lb.osc52', 'block'));
    lb('send', '--raw', 'clip', "printf '\\033]52;c;YmxvY2tlZA==\\007'\r");
    await sleep(800);
    ok('OSC 52: "Block" setting drops writes', await pg.$eval('#clip', (e) => e.hidden));
    await pg.evaluate(() => localStorage.removeItem('lb.osc52'));
    for (const x of [pg, guest, viewer]) await x.close();
  } catch (e) { ok('OSC 52 section ran', false, String(e.stack || e)); }

  // ---- mobile: touch viewport, key toolbar, tap-to-click, pinch ----
  try {
    dumper('phone', '\\033[?1000h\\033[?1006h');
    await sleep(400);
    const pg = await browser.newPage();
    await pg.setViewport({ width: 390, height: 760, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
    pg.errors = [];
    pg.on('pageerror', (e) => pg.errors.push(String(e)));
    await pg.goto(owner, { waitUntil: 'load' });
    await pg.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
    await pg.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('phone'))?.click());
    await pg.waitForFunction(() => window.__lb.ready(), { timeout: 5000 }).catch(() => {});
    await sleep(300);
    ok('mobile: the key toolbar shows on a touch screen', await pg.$eval('#keys', (e) => !e.hidden && [...e.querySelectorAll('button')].map((b) => b.dataset.k).join(',') === 'Escape,Tab,ctrl,alt,ArrowLeft,ArrowDown,ArrowUp,ArrowRight,|,/,more'));
    const tapKey = (k) => pg.$eval(`#keys button[data-k="${k}"]`, (b) => {
      const r = b.getBoundingClientRect();
      b.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, pointerType: 'touch', clientX: r.left + 2, clientY: r.top + 2 }));
      b.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerType: 'touch' }));
    });
    const n0 = at('phone');
    await tapKey('Escape'); await tapKey('alt'); await tapKey('|'); await tapKey('ctrl'); await tapKey('ArrowUp');
    await sleep(600);
    ok('mobile: esc, alt+|, ctrl+up from the toolbar', received('phone', n0) === '\x1b\x1b|\x1b[1;5A', JSON.stringify(received('phone', n0)));
    const box = await pg.$eval('.pane canvas', (c) => { const r = c.getBoundingClientRect(); return { x: r.left, y: r.top }; });
    const n1 = at('phone');
    await pg.touchscreen.tap(box.x + 3, box.y + 3);
    await sleep(600);
    ok('mobile: a tap is a click for a mouse-mode program', /\x1b\[<0;1;1M\x1b\[<0;1;1m/.test(received('phone', n1)), JSON.stringify(received('phone', n1)));
    const z0 = await pg.evaluate(() => window.__lb.zoom());
    const cdp = await pg.target().createCDPSession();
    const pts = (d) => [{ x: box.x + 150 - d, y: box.y + 100 }, { x: box.x + 150 + d, y: box.y + 100 }];
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: pts(20) });
    for (let d = 30; d <= 90; d += 10) await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: pts(d) });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await sleep(300);
    const z1 = await pg.evaluate(() => window.__lb.zoom());
    ok('mobile: pinch zooms the font', z1 > z0 * 1.5, `${z0} -> ${z1}`);
    // The zoom is remembered per origin: drop it so later pages start at 1x.
    await sleep(400);
    await pg.evaluate(() => localStorage.removeItem('lb.zoom'));
    // Hangul IME on the phone: composition still goes through the preedit and commits once.
    await pg.focus('#ime');
    const n2 = at('phone');
    for (const st of ['ㅎ', '하', '한']) await cdp.send('Input.imeSetComposition', { text: st, selectionStart: st.length, selectionEnd: st.length });
    await cdp.send('Input.insertText', { text: '한' });
    await sleep(500);
    ok('mobile: Hangul composition sends the syllable once', received('phone', n2) === '한', JSON.stringify(received('phone', n2)));
    // Latin composition (Gboard-style) is sent live, corrections as DEL.
    const n3 = at('phone');
    for (const st of ['h', 'he', 'hel', 'help', 'hello']) await cdp.send('Input.imeSetComposition', { text: st, selectionStart: st.length, selectionEnd: st.length });
    await cdp.send('Input.insertText', { text: 'hello' });
    await sleep(500);
    ok('mobile: Latin composition streams with DEL for corrections', received('phone', n3) === 'help\x7flo', JSON.stringify(received('phone', n3)));
    ok('mobile: safe-area padding and viewport sizing are in place', await pg.evaluate(() => getComputedStyle(document.body).position === 'fixed'));
    ok('mobile: no page errors', pg.errors.length === 0, pg.errors.join(' | '));
    await pg.screenshot({ path: join(out, 'phone.png') });
    await pg.close();
  } catch (e) { ok('mobile section ran', false, String(e.stack || e)); }

  // ---- PWA + reconnect: its own server on a fixed port, stopped and started again ----
  try {
    const rh = tmp('lbr-');
    const renv = { ...env, LADYBIRD_HOME: rh };
    const port = await freePort();
    const start = () => { const s = spawn(bin('ladybirdd'), ['--home', rh, '--port', String(port)], { env: renv, stdio: 'ignore' }); extra.push(s); return s; };
    let rs = start();
    for (let i = 0; i < 400 && !existsSync(join(rh, 'server.json')); i++) await sleep(25);
    await sleep(200);
    const rlb = (...a) => execFileSync(bin('lb'), a, { env: renv, encoding: 'utf8' }).trim();
    rlb('run', '--label', 'keep', '--', '/bin/sh', '-c', 'echo survives-restart; sleep 600');
    await sleep(300);
    // A share link: shares.json survives the restart (the owner token is new every start).
    const link = rlb('share', 'create', '--pane', 'keep', '--web').match(/browser: (\S+)/)?.[1];
    const pg = await open(link, 800, 500);
    await pg.waitForFunction(() => navigator.serviceWorker && navigator.serviceWorker.controller !== undefined, { timeout: 3000 }).catch(() => {});
    const swState = await pg.evaluate(async () => { const r = await navigator.serviceWorker.getRegistration('/app/'); return r ? (r.active || r.waiting || r.installing)?.state || 'registered' : null; });
    ok('PWA: the service worker registers', !!swState, String(swState));
    const manifest = await pg.evaluate(async () => (await fetch('/app/manifest.json')).json());
    ok('PWA: manifest with 192/512 PNG icons and standalone display', manifest.display === 'standalone' && manifest.icons.some((i) => i.sizes === '512x512'));
    await pg.waitForFunction(async () => (await navigator.serviceWorker.getRegistration('/app/'))?.active?.state === 'activated', { timeout: 5000 }).catch(() => {});
    await sleep(500);
    const cached = await pg.evaluate(async () => (await caches.keys()).length && (await (await caches.open((await caches.keys())[0])).keys()).map((r) => new URL(r.url).pathname));
    ok('PWA: the cache holds the static shell only', Array.isArray(cached) && cached.includes('/app/app.js') && cached.every((u) => u.startsWith('/app/') && !u.includes('ws')), JSON.stringify(cached));
    await stop(ok, 'the server to come back to', rs);
    await pg.waitForFunction(() => !document.getElementById('reconn').hidden, { timeout: 8000 }).catch(() => {});
    ok('reconnect: the "reconnecting" pill shows', await pg.$eval('#reconn', (e) => !e.hidden && /Reconnecting/.test(e.textContent)));
    await sleep(3000);
    ok('reconnect: an unreachable server never ends at the token form', await pg.$eval('#login', (e) => e.hidden));
    // Offline reload: the app shell comes from the cache.
    await pg.reload({ waitUntil: 'load' }).catch(() => {});
    ok('PWA: offline reload still shows the app (cached shell)', await pg.evaluate(() => !!document.getElementById('bar')).catch(() => false));
    rs = start();
    await pg.waitForFunction(() => window.__lb && window.__lb.ready() && document.getElementById('reconn').hidden, { timeout: 25000 }).catch(() => {});
    ok('reconnect: back with backoff, pill gone', await pg.evaluate(() => window.__lb.ready() && document.getElementById('reconn').hidden));
    await pg.waitForFunction(() => (window.__lb.text() || '').includes('survives-restart'), { timeout: 5000 }).catch(() => {});
    ok('reconnect: panes resume from a fresh snapshot', ((await pg.evaluate(() => window.__lb.text())) || '').includes('survives-restart'));
    await pg.close();
    await stop(ok, 'the server that came back', rs);
  } catch (e) { ok('reconnect section ran', false, String(e.stack || e)); }
}

// ---- v0.6: scrollback, resize, iTerm2, bracketed paste, revoked share, phone layout ----------
async function v6(base, sf, open) {
  const owner = `${base}/app/#token=${sf.token}`;
  async function ownerOn(label, w = 1000, h = 600) {
    const pg = await open(owner, w, h);
    await pg.evaluate((l) => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes(l))?.click(), label);
    await pg.waitForFunction(() => window.__lb.ready() && window.__lb.panes().length > 0, { timeout: 5000 }).catch(() => {});
    await sleep(300);
    return pg;
  }
  const paneOf = (label) => Object.values(JSON.parse(lb('ls', '--json')).panes).find((x) => x.label === label);

  // ---- scrollback: the wheel scrolls local history, typing jumps back to the live screen ----
  try {
    lb('run', '--split', 'tab', '--label', 'hist', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
    await sleep(400);
    lb('send', '--raw', 'hist', 'i=1; while [ $i -le 300 ]; do echo line-$i; i=$((i+1)); done\r');
    await sleep(600);
    const pg = await ownerOn('hist');
    await pg.waitForFunction(() => (window.__lb.text() || '').includes('line-300'), { timeout: 5000 }).catch(() => {});
    const b = await pg.box('.pane.focus canvas');
    await pg.mouse.move(b.x, b.y);
    for (let i = 0; i < 5; i++) await pg.mouse.wheel({ deltaY: -400 });
    await sleep(300);
    const off = await pg.evaluate(() => window.__lb.offset());
    const txt = (await pg.evaluate(() => window.__lb.text())) || '';
    const geo = await pg.evaluate(() => { const r = document.querySelector('.pane.focus canvas').getBoundingClientRect(); return [r.left, r.top, r.width, r.height, innerWidth, innerHeight, localStorage.getItem('lb.fit')]; });
    ok('scrollback: the wheel scrolls local history', off > 0 && !txt.includes('line-300') && /line-\d+/.test(txt), `offset ${off} pane ${JSON.stringify(paneOf('hist'))?.slice(0, 300)} canvas ${geo}`);
    await pg.screenshot({ path: join(out, 'scrollback.png') });
    for (let i = 0; i < 400 && (await pg.evaluate(() => window.__lb.offset())) > 0; i += 20) await pg.mouse.wheel({ deltaY: -20000 });
    await pg.mouse.wheel({ deltaY: -100000 });
    await sleep(200);
    const top = (await pg.evaluate(() => window.__lb.text())) || '';
    ok('scrollback: history reaches the first line', top.includes('line-1\n'), JSON.stringify(top.slice(0, 80)));
    await pg.click('.pane.focus canvas');
    await pg.keyboard.type('echo back-live');
    await pg.keyboard.press('Enter');
    await sleep(500);
    ok('scrollback: typing returns to the live screen', (await pg.evaluate(() => window.__lb.offset())) === 0 && ((await pg.evaluate(() => window.__lb.text())) || '').includes('back-live'));
    await pg.close();
  } catch (e) { ok('scrollback section ran', false, String(e.stack || e)); }

  // ---- resize: a guest's window never resizes the pane; the page re-lays out cleanly ----
  try {
    const link = lb('share', 'create', '--pane', 'hist', '--web').match(/browser: (\S+)/)?.[1];
    const c0 = paneOf('hist')?.cols;
    const g = await open(link, 1100, 700);
    const w0 = await g.$eval('.pane', (c) => c.getBoundingClientRect().width);
    await g.setViewport({ width: 600, height: 400, deviceScaleFactor: 2 });
    await sleep(600);
    const w1 = await g.$eval('.pane', (c) => c.getBoundingClientRect().width);
    ok('resize: the guest pane follows the window', w1 > 0 && w1 <= 600 && w1 < w0, `${w0} -> ${w1}`);
    ok('resize: a guest never resizes the pane', paneOf('hist')?.cols === c0, `${c0} -> ${paneOf('hist')?.cols}`);
    await g.setViewport({ width: 1300, height: 800, deviceScaleFactor: 1 });
    await sleep(600);
    ok('resize: DPR change and growth redraw without errors', g.errors.length === 0 && ((await g.evaluate(() => window.__lb.text())) || '').includes('back-live'), g.errors.join(' | '));
    await g.screenshot({ path: join(out, 'guest-resized.png') });
    await g.close();
  } catch (e) { ok('resize section ran', false, String(e.stack || e)); }

  // ---- iTerm2 inline images (OSC 1337): the browser gets the file ----
  try {
    const dir = tmp('lbit-');
    const img = png(16, 32, [240, 220, 20, 255]);
    writeFileSync(join(dir, 'img'), `X \x1b]1337;File=inline=1;size=${img.length};width=16px;height=32px:${img.toString('base64')}\x07Y\r\n`);
    lb('run', '--split', 'tab', '--label', 'iterm', '--', '/bin/sh', '-c', `cat ${join(dir, 'img')}; sleep 600`);
    await sleep(600);
    const pg = await ownerOn('iterm');
    await pg.waitForFunction(() => window.__lb.placements().length > 0 && window.__lb.images().some((i) => i.state === 'ok'), { timeout: 8000 }).catch(() => {});
    const pl = await pg.evaluate(() => window.__lb.placements());
    const px = pl[0] ? await pg.evaluate((r, c) => window.__lb.cellPixel(null, r, c), pl[0].row, pl[0].col) : null;
    const yellow = px && px[0] > 180 && px[1] > 160 && px[2] < 80;
    ok('images: iTerm2 inline PNG shows (yellow readback)', pl.length === 1 && yellow, JSON.stringify({ pl, px }));
    // A JPEG, red on the left and blue on the right, whose EXIF data asks for a quarter turn, which
    // no terminal makes; then the same colours as sixels.
    const jpg = readFileSync(join(import.meta.dirname, '..', 'tests', 'fixtures', 'two-halves.jpg'));
    const exif = Buffer.from('4578696600004d4d002a00000008000101120003000000010006000000000000', 'hex');
    const turned = Buffer.concat([jpg.subarray(0, 2), Buffer.from([0xff, 0xe1, 0, exif.length + 2]), exif, jpg.subarray(2)]);
    writeFileSync(join(dir, 'img2'), `J \x1b]1337;File=inline=1:${turned.toString('base64')}\x07K\r\nL \x1bPq#1;2;90;0;0#2;2;0;0;90#1!16~#2!16~\x1b\\M\r\n`);
    writeFileSync(join(dir, 'run.sh'), `sleep 2; cat ${join(dir, 'img2')}; sleep 600`);
    lb('run', '--split', 'tab', '--label', 'jpeg', '--', '/bin/sh', join(dir, 'run.sh'));
    await sleep(300);
    const pj = await ownerOn('jpeg');
    await pj.waitForFunction(() => window.__lb.placements().length === 2 && window.__lb.images().filter((i) => i.state === 'ok').length === 2, { timeout: 8000 }).catch(() => {});
    // They are read. The next frame shows them.
    await pj.waitForFunction(() => window.__lb.placements().every((p) => (window.__lb.cellPixel(null, p.row, p.col) || [0])[0] > 150), { timeout: 8000 }).catch(() => {});
    const pls = (await pj.evaluate(() => window.__lb.placements())).sort((x, y) => x.row - y.row);
    const cells = [];
    for (const p of pls) for (const c of [p.col, p.col + p.cols - 1]) cells.push(await pj.evaluate((r, k) => window.__lb.cellPixel(null, r, k), p.row, c));
    const reddish = (p) => p && p[0] > 150 && p[2] < 90, bluish = (p) => p && p[2] > 150 && p[0] < 90;
    // A snapshot would bring the JPEG as a PNG (100) or pixels.
    const direct = await pj.evaluate(() => window.__lb.images().some((i) => i.fmt === 101));
    ok('images: a JPEG with an orientation and a sixel show red, then blue, with no snapshot', direct && pls.length === 2 && reddish(cells[0]) && bluish(cells[1]) && reddish(cells[2]) && bluish(cells[3]), JSON.stringify({ pls, cells }));
    await pj.close();
    // macOS writes file names decomposed: drawn the same as typed text, and copied as they are.
    const nfc = '한글 가뷁 が é', nfd = nfc.normalize('NFD');
    writeFileSync(join(dir, 'run.sh'), `printf '%s\\r\\n%s' '${nfc}' '${nfd}'; sleep 600`);
    lb('run', '--split', 'tab', '--label', 'nfd', '--', '/bin/sh', join(dir, 'run.sh'));
    await sleep(300);
    const pn = await ownerOn('nfd');
    await pn.waitForFunction(() => window.__lb.text(null)?.trim().split('\n').length === 2, { timeout: 8000 }).catch(() => {});
    await sleep(300);
    const drawn = await pn.evaluate(() => ({ lines: window.__lb.text(null).trim().split('\n') }));
    ok('decomposed text keeps its chars in the page', drawn.lines[0].trimEnd() === nfc && drawn.lines[1].trimEnd() === nfd, JSON.stringify(drawn));
    const same = await pn.evaluate(() => {
      const px = (r, c) => window.__lb.cellImage(null, r, c);
      const out = [];
      for (let c = 0; c < 14; c++) out.push(px(0, c) === px(1, c) && px(0, c) !== null);
      return { out, inked: px(0, 0) !== px(0, 40) };
    });
    ok('decomposed text looks like typed text', same.inked && same.out.every(Boolean), JSON.stringify(same));
    await pn.close();
    await pg.screenshot({ path: join(out, 'iterm2.png') });
    await pg.close();
  } catch (e) { ok('iTerm2 section ran', false, String(e.stack || e)); }

  // ---- bracketed paste: wrapped, ESC stripped so the paste can't end the bracket early ----
  try {
    dumper('bpaste', '\\033[?2004h');
    await sleep(400);
    const pg = await ownerOn('bpaste');
    const n0 = at('bpaste');
    await pg.evaluate(() => {
      const dt = new DataTransfer();
      dt.setData('text/plain', 'a\x1b[201~b\nc');
      document.getElementById('ime').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await sleep(500);
    ok('paste: bracketed, ESC stripped, newline as CR', received('bpaste', n0) === '\x1b[200~a[201~b\rc\x1b[201~', JSON.stringify(received('bpaste', n0)));
    await pg.close();
  } catch (e) { ok('bracketed paste section ran', false, String(e.stack || e)); }

  // ---- a revoked share token: the server drops the guest, the client ends at the token form ----
  try {
    const url = lb('share', 'create', '--pane', 'hist', '--read-only', '--label', 'gone', '--web').match(/browser: (\S+)/)?.[1];
    const v = await open(url, 800, 500);
    ok('revoke: the viewer was connected', await v.evaluate(() => window.__lb.ready()));
    lb('share', 'revoke', 'gone');
    await v.waitForFunction(() => !document.getElementById('login').hidden, { timeout: 20000 }).catch(() => {});
    ok('revoke: the viewer ends at the token form', await v.$eval('#login', (e) => !e.hidden));
    await v.close();
  } catch (e) { ok('revoke section ran', false, String(e.stack || e)); }

  // ---- IME edge cases: Enter and Backspace while composing (keyCode 229), Japanese, Han ----
  try {
    dumper('ime', '');
    await sleep(400);
    const pg = await ownerOn('ime');
    await pg.click('.pane.focus canvas');
    const cdp = await pg.target().createCDPSession();
    const compose = async (steps) => { for (const st of steps) await cdp.send('Input.imeSetComposition', { text: st, selectionStart: st.length, selectionEnd: st.length }); };
    const key229 = async (key, code) => {
      await cdp.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key, code, windowsVirtualKeyCode: 229, nativeVirtualKeyCode: 229 });
      await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: 229, nativeVirtualKeyCode: 229 });
    };
    // Korean: Enter commits the syllable and is sent too.
    let n = at('ime');
    await compose(['ㄱ', '가', '간']);
    await key229('Enter', 'Enter');
    await cdp.send('Input.insertText', { text: '간' });
    await sleep(400);
    ok('IME: Korean Enter commits the syllable, then sends Enter', received('ime', n) === '간\r', JSON.stringify(received('ime', n)));
    // Backspace inside a composition edits the preedit only: nothing reaches the program.
    n = at('ime');
    await compose(['ㅂ', '바', '반']);
    await key229('Backspace', 'Backspace');
    await compose(['바']);
    await cdp.send('Input.insertText', { text: '바' });
    await sleep(400);
    ok('IME: Backspace while composing never sends DEL', received('ime', n) === '바', JSON.stringify(received('ime', n)));
    // Japanese: Enter only confirms the conversion (no newline).
    n = at('ime');
    await compose(['か', 'かん', '漢']);
    await key229('Enter', 'Enter');
    await cdp.send('Input.insertText', { text: '漢' });
    await sleep(400);
    ok('IME: Japanese Enter confirms without a newline', received('ime', n) === '漢', JSON.stringify(received('ime', n)));
    // The preedit overlay shows while composing and sits at the cursor.
    await compose(['ㅎ', '하']);
    const pre = await pg.evaluate(() => { const p = document.getElementById('preedit'); return { shown: !p.hidden, text: p.textContent }; });
    ok('IME: the preedit overlay shows the composition', pre.shown && pre.text === '하', JSON.stringify(pre));
    await cdp.send('Input.insertText', { text: '하' });
    await sleep(300);
    ok('IME: the preedit hides after commit', await pg.$eval('#preedit', (e) => e.hidden));
    await pg.screenshot({ path: join(out, 'ime.png') });
    await pg.close();
  } catch (e) { ok('IME section ran', false, String(e.stack || e)); }

  // ---- selection: a drag selects (no mouse mode), the Copy button copies it ----
  try {
    lb('run', '--split', 'tab', '--label', 'sel', '--', '/bin/sh', '-c', 'echo alpha beta gamma; sleep 600');
    await sleep(500);
    await browser.defaultBrowserContext().overridePermissions(base, ['clipboard-read', 'clipboard-write', 'clipboard-sanitized-write']);
    const pg = await ownerOn('sel');
    const r = await pg.$eval('.pane.focus canvas', (c) => { const b = c.getBoundingClientRect(); return { x: b.left, y: b.top, w: b.width, h: b.height }; });
    const p = paneOf('sel');
    // A cell's left half starts the selection there, its right half takes it in (as alacritty).
    const cx = (c) => r.x + (c * r.w) / p.cols, cy = (row) => r.y + ((row + 0.5) * r.h) / p.rows;
    await pg.mouse.move(cx(6.2), cy(0));
    await pg.mouse.down();
    await pg.mouse.move(cx(9.8), cy(0), { steps: 4 });
    await pg.mouse.up();
    await pg.click('#copy');
    await sleep(300);
    const clip = await pg.evaluate(() => navigator.clipboard.readText()).catch((e) => 'ERR ' + e);
    ok('selection: drag + Copy puts the selected text on the clipboard', clip === 'beta', JSON.stringify(clip));
    await pg.close();
  } catch (e) { ok('selection section ran', false, String(e.stack || e)); }

  // ---- phone layout (iPhone-sized, portrait and landscape): every key fits, the tab shows ----
  try {
    for (const [w, h, name] of [[390, 844, 'phone-portrait'], [360, 740, 'phone-small'], [844, 390, 'phone-landscape']]) {
      const pg = await browser.newPage();
      await pg.setViewport({ width: w, height: h, deviceScaleFactor: 3, isMobile: true, hasTouch: true });
      pg.errors = [];
      pg.on('pageerror', (e) => pg.errors.push(String(e)));
      await pg.goto(owner);
      await pg.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
      await pg.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('hist'))?.click());
      await pg.waitForFunction(() => window.__lb.ready(), { timeout: 5000 }).catch(() => {});
      await sleep(400);
      const lay = await pg.evaluate(() => {
        const keys = [...document.querySelectorAll('#keys button')].map((b) => b.getBoundingClientRect());
        const nav = document.getElementById('tabs').getBoundingClientRect();
        const on = document.querySelector('#tabs .tab.on')?.getBoundingClientRect();
        const bar = document.getElementById('bar').getBoundingClientRect();
        const work = document.getElementById('work').getBoundingClientRect();
        const kr = document.getElementById('keys').getBoundingClientRect();
        return { W: innerWidth, H: innerHeight, keysRight: Math.max(...keys.map((r) => r.right)), keysLeft: Math.min(...keys.map((r) => r.left)), keyW: Math.min(...keys.map((r) => r.width)), on: on && { l: on.left, r: on.right }, nav: { l: nav.left, r: nav.right }, bar: bar.bottom, workTop: work.top, workBottom: work.bottom, keysTop: kr.top, keysBottom: kr.bottom };
      });
      ok(`${name}: all eleven keys fit on screen`, lay.keysLeft >= 0 && lay.keysRight <= lay.W && lay.keyW >= 28, JSON.stringify(lay));
      ok(`${name}: the current tab is visible in the bar`, lay.on && lay.on.l >= lay.nav.l - 1 && lay.on.r <= lay.nav.r + 1, JSON.stringify(lay));
      ok(`${name}: bar, panes and key row stack without overlap`, lay.bar <= lay.workTop + 1 && lay.workBottom <= lay.keysTop + 1 && lay.keysBottom <= lay.H + 1, JSON.stringify(lay));
      ok(`${name}: no page errors`, pg.errors.length === 0, pg.errors.join(' | '));
      await pg.screenshot({ path: join(out, `${name}.png`) });
      await pg.close();
    }
  } catch (e) { ok('phone layout section ran', false, String(e.stack || e)); }
}
