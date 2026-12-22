// End-to-end check of the web client in a headless browser (no window, muted).
// Usage: node e2e.mjs <chrome-headless-shell> <repo root> <out dir>
// Starts a private ladybirdd (temp LADYBIRD_HOME), opens /app with owner, controller and viewer
// tokens, and checks rendering, typing, Korean IME composition, paste, tabs/splits, viewer
// read-only, owner fit-resize and that the CSP raised no violations. See docs/web.md.
import { spawn, execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, existsSync } from 'node:fs';
import { join } from 'node:path';
import puppeteer from 'puppeteer-core';

const [chrome, root, out] = process.argv.slice(2);
const bin = (n) => join(root, 'target', 'debug', n);
const home = mkdtempSync('/tmp/lbw-');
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
try {
  for (let i = 0; i < 200 && !existsSync(join(home, 'server.json')); i++) await sleep(25);
  const sf = JSON.parse(readFileSync(join(home, 'server.json'), 'utf8'));
  const base = `http://127.0.0.1:${sf.port}`;

  lb('run', '--label', 'demo', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
  await sleep(300);
  lb('send', '--raw', 'demo', "printf 'hello \\344\\270\\226 web\\n'\r");
  const share = lb('share', 'create', '--pane', 'demo', '--label', 'phone', '--web');
  const shareUrl = share.match(/browser: (\S+)/)?.[1];
  ok('lb share create --web prints a /app#token= link', shareUrl && /^http:\/\/127\.0\.0\.1:\d+\/app#token=lbs_[0-9a-f]+$/.test(shareUrl), shareUrl);
  const viewUrl = lb('share', 'create', '--pane', 'demo', '--read-only', '--web').match(/browser: (\S+)/)?.[1];

  browser = await puppeteer.launch({
    executablePath: chrome,
    headless: 'shell',
    acceptInsecureCerts: true, // the TLS phase uses ladybirdd's self-signed certificate
    args: ['--mute-audio', '--no-first-run', '--no-default-browser-check', '--disable-gpu',
      '--disable-extensions', '--disable-background-networking', '--hide-scrollbars'],
  });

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

  // ---- controller (share token) --------------------------------------------------------
  const p = await open(shareUrl);
  ok('fragment token is stripped from the address bar', !(await p.evaluate(() => location.href)).includes('token'));
  ok('no request URL carries the token', p.requests.every((u) => !u.split('#')[0].includes('lbs_')), p.requests.join(' '));
  ok('role is controller', (await p.evaluate(() => window.__lb.role())) === 'controller');
  // ready() means connected; the pane's snapshot can land a frame later.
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
  const o = await open(`${base}/app#token=${sf.token}`, 1200, 700);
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
    const c = await open(`${base}/app#token=${sf.token}`, 900, 400);
    await c.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('colors'))?.click());
    await c.waitForFunction(() => window.__lb.ready() && (window.__lb.text() || '').includes('truecolor'), { timeout: 5000 }).catch(() => {});
    ok('attributes and colours render without errors', ((await screen(c)) || '').includes('truecolor') && c.errors.length === 0, c.errors.join(' | '));
    await c.screenshot({ path: join(out, 'colors.png') });
    await c.close();
  }

  // ---- TLS: https page, wss socket, same-origin check on the secure scheme ---------------
  {
    const th = mkdtempSync('/tmp/lbt-');
    const tenv = { ...env, LADYBIRD_HOME: th };
    const tsrv = spawn(bin('ladybirdd'), ['--home', th, '--port', '0', '--tls', '--no-restore'], { env: tenv, stdio: 'ignore' });
    try {
      for (let i = 0; i < 400 && !existsSync(join(th, 'server.json')); i++) await sleep(25);
      await sleep(200);
      const tlb = (...a) => execFileSync(bin('lb'), a, { env: tenv, encoding: 'utf8' }).trim();
      tlb('run', '--label', 'tls', '--', '/bin/sh', '-c', 'echo over-tls; sleep 600');
      const link = tlb('share', 'create', '--pane', 'tls', '--web').match(/browser: (\S+)/)?.[1] || '';
      ok('TLS server: --web prints an https link', /^https:\/\/[^/]+:\d+\/app#token=lbs_/.test(link), link);
      // The hostname may not resolve here: same server through 127.0.0.1.
      const url = link.replace(/^https:\/\/[^/]+:/, 'https://127.0.0.1:');
      const t = await open(url);
      await t.waitForFunction(() => (window.__lb.text() || '').includes('over-tls'), { timeout: 5000 }).catch(() => {});
      ok('https page + wss socket render the pane', ((await screen(t)) || '').includes('over-tls'));
      ok('TLS page: no CSP violations or errors', (await t.evaluate(() => window.__csp)).length === 0 && t.errors.length === 0, t.errors.join(' | '));
      await t.close();
    } finally {
      tsrv.kill('SIGTERM');
      await sleep(200);
      rmSync(th, { recursive: true, force: true });
    }
  }

  // ---- a bad token ends at the login form --------------------------------------------------
  const bad = await browser.newPage();
  await bad.goto(`${base}/app#token=lbs_${'0'.repeat(64)}`);
  await bad.waitForFunction(() => !document.getElementById('login').hidden, { timeout: 15000 }).catch(() => {});
  ok('bad token: login form with a message', await bad.$eval('#login', (e) => !e.hidden));
} catch (e) {
  ok('e2e ran to the end', false, String(e && e.stack || e));
} finally {
  await browser?.close().catch(() => {});
  server.kill('SIGTERM');
  await sleep(300);
  rmSync(home, { recursive: true, force: true });
  const failed = results.filter((r) => !r.pass).length;
  console.log(`\n${results.length - failed}/${results.length} passed`);
  process.exit(failed ? 1 : 0);
}
