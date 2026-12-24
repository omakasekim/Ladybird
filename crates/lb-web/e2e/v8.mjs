// v0.8 checks for e2e.mjs: the client behind a reverse proxy (proxy.mjs), after sleep and on a bad
// link, for a screen reader and the keyboard, and on a phone. Its own ladybirdd and its own
// headless Chrome, which finds the proxy under a real-looking https name.
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { launch } from './cdp.mjs';
import { startProxy } from './proxy.mjs';

const NAME = 'mac.tail1234.ts.net', EVIL = 'evil.example';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function v8({ ok, bin, tmp, env, out, work, chrome, freePort, extra, only }) {
  const home = tmp('lbp-');
  const penv = { ...env, LADYBIRD_HOME: home };
  const lb = (...a) => execFileSync(bin('lb'), a, { env: penv, encoding: 'utf8' }).trim();
  const port = await freePort();
  const start = async () => {
    rmSync(join(home, 'server.json'), { force: true });
    const s = spawn(bin('ladybirdd'), ['--home', home, '--port', String(port)], { env: penv, stdio: 'ignore' });
    extra.push(s);
    for (let i = 0; i < 400 && !existsSync(join(home, 'server.json')); i++) await sleep(25);
    await sleep(200);
    return s;
  };
  let server = await start(), proxy, browser;
  const section = async (name, fn) => {
    if (only && !only.includes(name)) return;
    try { await fn(); } catch (e) { ok(`${name} section ran`, false, String(e.stack || e)); }
  };
  try {
    proxy = await startProxy(home, port, [NAME, EVIL]);
    browser = await launch({ executablePath: chrome, userDataDir: join(work, 'chrome8'), port: await freePort(),
      args: [`--host-resolver-rules=MAP ${NAME}:443 127.0.0.1:${proxy.port}, MAP ${EVIL}:443 127.0.0.1:${proxy.port}`,
        `--proxy-bypass-list=${NAME};${EVIL}`] });
    extra.push(browser.proc);
    const shell = (label) => { lb('run', '--split', 'tab', '--label', label, '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i'); };
    lb('run', '--label', 'main', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
    await sleep(400);

    async function page(url, { w = 900, h = 560, touch = false, dpr = 2, ready = true, lang } = {}) {
      const pg = await browser.newPage();
      if (lang) await pg.s.send('Emulation.setUserAgentOverride', { userAgent: 'Mozilla/5.0 test', acceptLanguage: lang });
      await pg.setViewport({ width: w, height: h, deviceScaleFactor: dpr, isMobile: touch, hasTouch: touch });
      pg.errors = [];
      pg.on('pageerror', (e) => pg.errors.push(String(e)));
      await pg.evaluateOnNewDocument(() => {
        window.__csp = []; window.__opened = [];
        document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI));
        window.open = (...a) => { window.__opened.push(a); return null; };
      });
      await pg.goto(url);
      if (ready) await pg.waitForFunction(() => window.__lb && window.__lb.ready() && window.__lb.panes().length > 0, { timeout: 15000 });
      return pg;
    }
    const pick = async (pg, label) => {
      await pg.evaluate((l) => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes(l))?.click(), label);
      await pg.waitForFunction((l) => window.__lb.ready() && document.querySelector('#tabs .tab.on')?.textContent.includes(l), { timeout: 5000 }, label);
      await sleep(250);
    };
    const until = async (fn, ms) => { const t = Date.now(); while (Date.now() - t < ms) { if (await fn()) return Date.now() - t; await sleep(50); } return null; };
    const text = (pg) => pg.evaluate(() => window.__lb.text() || '');
    const token = () => JSON.parse(readFileSync(join(home, 'server.json'), 'utf8')).token;
    const direct = () => `http://127.0.0.1:${port}/app/#token=${token()}`;

    // 100 KB/s and a program that prints without end: ctrl+c has to get through, and be seen.
    const flood = async (pg, name, label, command) => {
      shell(label);
      await sleep(300);
      await pick(pg, label);
      proxy.rate = 100_000;
      await pg.focus('#ime');
      await pg.keyboard.type(command);
      await pg.keyboard.press('Enter');
      await sleep(4000);
      await pg.keyboard.down('Control'); await pg.keyboard.press('c'); await pg.keyboard.up('Control');
      const t0 = Date.now();
      await pg.keyboard.type('echo stopped-$((1+1))');
      await pg.keyboard.press('Enter');
      const slow = await until(async () => (await text(pg)).includes('stopped-2'), 40000);
      ok(name, slow !== null && slow < 12000, `${slow === null ? 'never' : Date.now() - t0} ms at 100 KB/s`);
    };
    const YES = 'yes "$(seq 1 40 | tr \'\\n\' \' \')"';
    if (only) lb('share', 'host', 'add', NAME);
    // Only when it is asked for: that check $LB_E2E_TIMES times, as one that passes says little.
    if (only?.includes('flood')) await section('flood', async () => {
      const pg = await page(`https://${NAME}/app/#token=${token()}`);
      const times = Number(process.env.LB_E2E_TIMES || 10);
      for (let k = 1; k <= times; k++) {
        await flood(pg, `slow link: the screen follows ctrl+c out of a flood, ${k} of ${times}`, `flood${k}`, YES);
        proxy.rate = 0;
        lb('close', `flood${k}`);
        await sleep(500);
      }
      await pg.close();
    });

    // ---- behind a reverse proxy ------------------------------------------------------------
    await section('proxy', async () => {
      const closed = await page(`https://${NAME}/app/#token=${token()}`, { ready: false });
      ok('proxy: a name nobody allowed gets nothing', (await closed.evaluate(() => document.body.innerText)).startsWith('forbidden host') && await closed.evaluate(() => !window.__lb));
      await closed.close();

      lb('share', 'host', 'add', NAME);
      const link = lb('share', 'create', '--pane', 'main', '--label', 'phone', '--web').match(/browser: (\S+)/)?.[1];
      ok('proxy: lb share create --web prints the https name', link?.startsWith(`https://${NAME}/app/#token=lbs_`), link);
      const pg = await page(link);
      ok('proxy: the page is a secure context at the public name', await pg.evaluate(() => isSecureContext && location.origin) === `https://${NAME}`);
      await pg.focus('#ime');
      await pg.keyboard.type('echo via-$((40+2))');
      await pg.keyboard.press('Enter');
      ok('proxy: typing and output go through it', await until(async () => (await text(pg)).includes('via-42'), 5000) !== null);
      ok('proxy: no CSP violations or errors', (await pg.evaluate(() => window.__csp)).length === 0 && pg.errors.length === 0, JSON.stringify([await pg.evaluate(() => window.__csp), pg.errors]));
      ok('proxy: its access log has no token', proxy.log.length > 5 && !proxy.log.some((l) => /lbs_|token/.test(l)), proxy.log.find((l) => /lbs_|token/.test(l)) || `${proxy.log.length} lines`);
      ok('proxy: no cookies either way', proxy.cookies === 0 && (await pg.evaluate(() => document.cookie)) === '');
      ok('proxy: the service worker installs', await until(() => pg.evaluate(async () => (await navigator.serviceWorker.getRegistration('/app/'))?.active?.state === 'activated'), 5000) !== null);

      // Another site, with a real browser's Origin and even the right token.
      proxy.pages[`${EVIL}/x`] = '<!doctype html><title>evil</title>';
      const evil = await page(`https://${EVIL}/x`, { ready: false });
      const attempt = (host) => evil.evaluate((h, t) => new Promise((res) => {
        const ws = new WebSocket(`wss://${h}/ws`, ['ladybird', 'lb.token.' + t]);
        ws.onopen = () => res('open');
        ws.onclose = () => res('closed');
      }), host, token());
      ok('proxy: a page on another site cannot connect', await attempt(NAME) === 'closed');
      ok('proxy: nor by its own name (DNS rebinding)', await attempt(EVIL) === 'closed');
      ok('proxy: nor read anything', await evil.evaluate((n) => fetch(`https://${n}/health`).then((r) => r.text(), () => 'blocked'), NAME) === 'blocked');
      await evil.close();

      // The server restarts: the proxy answers 502 meanwhile. The remembered link must survive.
      await pg.evaluate(() => { document.getElementById('more').click(); document.getElementById('m-remember').click(); document.getElementById('more').click(); });
      proxy.mode = '502';
      proxy.cut();
      await sleep(6000);
      const mid = await pg.evaluate(() => ({ login: !document.getElementById('login').hidden, kept: !!localStorage.getItem('lb.token'), pill: !document.getElementById('reconn').hidden }));
      ok('proxy: 502 while the server is down is no reason to forget the link', !mid.login && mid.kept && mid.pill, JSON.stringify(mid));
      await pg.reload();
      ok('proxy: a reload during it shows the cached app', await until(() => pg.evaluate(() => !!window.__lb), 5000) !== null);
      proxy.mode = 'ok';
      ok('proxy: back when the server is', await until(() => pg.evaluate(() => window.__lb.ready() && document.getElementById('reconn').hidden), 20000) !== null);

      proxy.mode = 'nows';
      proxy.cut();
      ok('proxy: one that blocks WebSockets is named', await until(() => pg.evaluate(() => /WebSocket/.test(document.getElementById('reconn').textContent) && !document.getElementById('reconn').hidden), 15000) !== null, await pg.$eval('#reconn', (e) => e.textContent));
      proxy.mode = 'ok';
      await until(() => pg.evaluate(() => { document.getElementById('reconn').click(); return window.__lb.ready(); }), 15000);

      // Taking the name off the list ends it at once, and the page says why.
      const at = Date.now();
      lb('share', 'host', 'rm', NAME);
      const gone = await until(() => pg.evaluate(() => !document.getElementById('login').hidden), 10000);
      const why = await pg.$eval('#login-msg', (e) => e.textContent);
      ok('proxy: removing the name cuts the page off and says what to do', gone !== null && why.includes(`lb share host add ${NAME}`), `${Date.now() - at} ms: ${why}`);
      ok('proxy: the link itself is not forgotten for that', await pg.evaluate(() => !!localStorage.getItem('lb.token')));
      lb('share', 'host', 'add', NAME);
      await pg.close();

      const p2 = await page(lb('share', 'create', '--pane', 'main', '--label', 'soon-gone', '--web').match(/browser: (\S+)/)[1]);
      lb('share', 'revoke', 'soon-gone');
      const ms = await until(() => p2.evaluate(() => !document.getElementById('login').hidden), 10000);
      ok('proxy: a revoked link ends at the token form at once', ms !== null && ms < 4000 && /refused/.test(await p2.$eval('#login-msg', (e) => e.textContent)), `${ms} ms`);
      await p2.close();
    });

    // ---- sleep and bad links ---------------------------------------------------------------
    await section('link', async () => {
      const pg = await page(`https://${NAME}/app/#token=${token()}`);
      const wake = () => pg.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      const n = proxy.sockets.size;
      await wake();
      await sleep(5000);
      ok('sleep: a connection that works is kept', proxy.sockets.size === n && await pg.evaluate(() => window.__lb.ready()));
      // Half-open: nothing arrives any more, and nothing says so.
      proxy.freeze();
      lb('send', '--raw', 'main', 'echo while-asleep\r');
      await sleep(500);
      ok('sleep: (the dead connection still looks open)', await pg.evaluate(() => window.__lb.ready() && document.getElementById('reconn').hidden));
      await wake();
      const ms = await until(async () => (await text(pg)).includes('while-asleep'), 15000);
      ok('sleep: looked at again, a dead connection is replaced within seconds', ms !== null && ms < 8000, `${ms} ms`);
      // The network is there again, but the first connection attempt fell into a hole.
      proxy.mode = 'frozen';
      proxy.cut();
      await sleep(5000);
      proxy.mode = 'ok';
      await wake();
      const ms2 = await until(() => pg.evaluate(() => window.__lb.ready()), 15000);
      ok('sleep: a connection attempt that hangs is not waited for', ms2 !== null && ms2 < 5000, `${ms2} ms`);

      await flood(pg, 'slow link: the screen follows ctrl+c out of a flood', 'flood', YES);
      await flood(pg, 'slow link: the same for text that compresses badly', 'letters',
        'LC_ALL=C tr -dc a-zA-Z0-9 < /dev/urandom | fold -w 60');
      // That history was cut short. The rest of it comes when somebody scrolls up to where it ends.
      const offset = () => pg.evaluate(() => window.__lb.offset());
      const up = async (px) => { await pg.mouse.wheel({ deltaY: -px }); await sleep(100); };
      const middle = await pg.box('canvas');
      await pg.mouse.move(middle.x, middle.y);
      await up(1e6);
      const had = await offset(), oldest = (await text(pg)).split('\n')[0];
      const more = await until(async () => { await up(60); return (await offset()) > had; }, 10000);
      const above = (await text(pg)).split('\n').indexOf(oldest);
      ok('slow link: scrolled up to the end of a cut history, older lines come above it', had > 0 && had < 5000 && more !== null && above > 0,
        `${had} lines, more after ${more} ms, the oldest one is in row ${above} now`);
      proxy.rate = 0;

      // The page itself does not wait for a link that hangs: the cached app comes up.
      await until(() => pg.evaluate(async () => (await navigator.serviceWorker.getRegistration('/app/'))?.active?.state === 'activated'), 5000);
      await pg.reload();
      await pg.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
      proxy.mode = 'frozen';
      const r0 = Date.now();
      await pg.s.send('Page.reload', {});
      await sleep(1000);
      const shown = await until(() => pg.evaluate(() => !!window.__lb && !document.hidden).catch(() => false), 15000);
      ok('slow link: a reload falls back to the cached app', shown !== null && Date.now() - r0 < 9000, `${Date.now() - r0} ms`);
      proxy.mode = 'ok';
      await pg.close();
    });

    // ---- screen reader and keyboard --------------------------------------------------------
    await section('a11y', async () => {
      shell('reader');
      await sleep(300);
      const pg = await page(direct());
      await pick(pg, 'reader');
      await pg.s.send('Accessibility.enable');
      const { nodes } = await pg.s.send('Accessibility.getFullAXTree');
      const ax = nodes.filter((x) => !x.ignored).map((x) => ({ role: x.role?.value, name: x.name?.value || '', desc: x.description?.value || '' }));
      const has = (role, name) => ax.some((x) => x.role === role && name.test(x.name));
      ok('a11y: the pane is a named region', has('region', /reader/), JSON.stringify(ax.filter((x) => x.role === 'region')));
      const input = ax.find((x) => x.role === 'textbox' && x.name === 'Terminal input');
      ok('a11y: the input says how to leave it', /Ctrl\+Shift\+F6/.test(input?.desc || ''), JSON.stringify(input));
      ok('a11y: every button has a name', ax.filter((x) => x.role === 'button').every((x) => x.name.trim()), JSON.stringify(ax.filter((x) => x.role === 'button')));
      ok('a11y: the connection state has words', has('image', /^Connected$/) || has('img', /^Connected$/));

      await pg.focus('#ime');
      await pg.keyboard.type('echo spoken-$((3*3)); echo second-line');
      await sleep(900);
      const before = await pg.$eval('#live', (e) => e.textContent);
      ok('a11y: the echo of typing is not read out', !before.includes('echo spoken'), JSON.stringify(before));
      await pg.keyboard.press('Enter');
      const live = async () => pg.$eval('#live', (e) => [...e.children].map((c) => c.textContent));
      ok('a11y: new output is announced, line by line', await until(async () => { const l = await live(); return l.includes('spoken-9') && l.includes('second-line'); }, 4000) !== null, JSON.stringify(await live()));
      ok('a11y: the screen can be read as text', (await pg.$eval('.pane.focus .sr', (e) => [...e.children].map((c) => c.textContent))).includes('spoken-9'));
      await pg.keyboard.type('seq 1 3000');
      await pg.keyboard.press('Enter');
      await sleep(2000);
      const many = await live();
      ok('a11y: a flood is summed up', many.length <= 40 && many.some((l) => /lines of output/.test(l)), `${many.length} lines`);

      await pg.keyboard.down('Control'); await pg.keyboard.down('Shift');
      await pg.keyboard.press('F6');
      await pg.keyboard.up('Shift'); await pg.keyboard.up('Control');
      ok('keyboard: ctrl+shift+f6 leaves the terminal for the current tab', await pg.evaluate(() => document.activeElement.classList.contains('tab')));
      lb('status', 'reader', 'waiting');
      await until(() => pg.evaluate(() => !!document.querySelector('.tab .dot.waiting')), 3000);
      ok('keyboard: a status change does not take the focus away', await pg.evaluate(() => document.activeElement.classList.contains('tab')));
      ok('a11y: a tab says its state', (await pg.evaluate(() => document.querySelector('.tab.on').getAttribute('aria-label'))) === 'reader, waiting', await pg.evaluate(() => document.querySelector('.tab.on').outerHTML));
      ok('a11y: the title counts who waits', (await pg.evaluate(() => document.title)).startsWith('(1) '), await pg.evaluate(() => document.title));
      await pg.focus('#more');
      await pg.keyboard.press('Enter');
      const open = await pg.$eval('#menu', (e) => !e.hidden);
      await pg.keyboard.press('Escape');
      ok('keyboard: Escape closes the menu and goes back to its button', open && await pg.evaluate(() => document.getElementById('menu').hidden && document.activeElement.id === 'more'));
      await pg.focus('#skip');
      ok('keyboard: the skip button shows when focused', await pg.$eval('#skip', (e) => e.getBoundingClientRect().width > 40));
      await pg.keyboard.press('Enter');
      ok('keyboard: and leads to the terminal', await pg.evaluate(() => document.activeElement.id === 'ime'));
      await pg.close();

      const ko = await page(direct(), { lang: 'ko-KR' });
      ok('language: Korean by the browser', await ko.evaluate(() => document.documentElement.lang === 'ko' && document.getElementById('copy').textContent === '복사' && document.getElementById('conn').title === '연결됨'));
      const left = await ko.evaluate(() => [...document.querySelectorAll('[data-t],[data-tt],[data-tl]')].flatMap((e) => [e.dataset.t && e.textContent, e.dataset.tt && e.title, e.dataset.tl && e.getAttribute('aria-label')]).filter((s) => s && !/[가-힣]/.test(s)));
      ok('language: every label of the page is translated', left.length === 0, JSON.stringify(left));
      await ko.screenshot({ path: join(out, 'korean.png') });
      await ko.close();
    });

    // ---- selection with the mouse ----------------------------------------------------------
    const cell = (pg) => pg.evaluate(() => {
      const c = document.querySelector('.pane.focus canvas').getBoundingClientRect();
      const [cols, rows] = window.__lb.size();
      return { x: c.left, y: c.top, w: c.width / cols, h: c.height / rows };
    });
    const at = (g, row, col) => [g.x + (col + 0.5) * g.w, g.y + (row + 0.5) * g.h];
    await section('selection', async () => {
      lb('run', '--split', 'tab', '--label', 'words', '--', '/bin/sh', '-c', 'echo see https://a.example/x?q=1, src/main.rs:12 end; read x; seq 1 60; sleep 600');
      await sleep(400);
      const pg = await page(direct());
      await pick(pg, 'words');
      const g = await cell(pg);
      const click = async (row, col, n = 1) => { for (let i = 0; i < n; i++) await pg.mouse.click(...at(g, row, col)); };
      const sel = () => pg.evaluate(() => window.__lb.selection());
      await click(0, 34, 2);
      ok('selection: a double click takes the word', await sel() === 'src/main.rs:12', JSON.stringify(await sel()));
      lb('send', '--raw', 'words', '\r');
      await until(async () => (await text(pg)).includes('60'), 3000);
      ok('selection: stays on its text while output scrolls it away', await sel() === 'src/main.rs:12', JSON.stringify(await sel()));
      await sleep(500);
      const b = await pg.box('.pane.focus canvas');
      await pg.mouse.move(b.x, b.y);
      await pg.mouse.wheel({ deltaY: -20000 });
      await sleep(300);
      ok('scrolled back: a button leads to the live end', await pg.$eval('#tail', (e) => !e.hidden));
      await click(0, 6, 3);
      ok('selection: a triple click takes the line', (await sel()).startsWith('see https://a.example/x?q=1, src'), JSON.stringify(await sel()));
      const mac = process.platform === 'darwin' ? 'Meta' : 'Control';
      await pg.keyboard.down(mac);
      await click(0, 10);
      await click(0, 1);
      await pg.keyboard.up(mac);
      const opened = await pg.evaluate(() => window.__opened);
      ok('links: cmd/ctrl+click opens the address, without a handle on this page', JSON.stringify(opened) === JSON.stringify([['https://a.example/x?q=1', '_blank', 'noopener,noreferrer']]), JSON.stringify(opened));
      await pg.click('#tail');
      ok('scrolled back: and it does', await pg.evaluate(() => window.__lb.offset() === 0 && document.getElementById('tail').hidden));
      ok('selection: no page errors', pg.errors.length === 0, pg.errors.join(' | '));
      await pg.close();
    });

    // ---- a phone ---------------------------------------------------------------------------
    await section('phone', async () => {
      lb('run', '--split', 'tab', '--label', 'touch', '--', '/bin/sh', '-c', 'seq 1 80; echo go https://b.example/path now; exec cat -v');
      await sleep(400);
      await browser.defaultBrowserContext().overridePermissions(`http://127.0.0.1:${port}`, ['clipboard-read', 'clipboard-write', 'clipboard-sanitized-write']);
      const pg = await page(direct(), { w: 360, h: 740, touch: true, dpr: 3 });
      await pick(pg, 'touch');
      await sleep(300);
      const g = await cell(pg);
      const row = (await text(pg)).split('\n').findIndex((l) => l.startsWith('go https'));
      const touch = (type, pts) => pg.s.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([x, y]) => ({ x, y })) });
      const blur = () => pg.evaluate(() => document.activeElement.blur());
      await blur();
      const [x, y] = at(g, Math.min(row, 10), 4);
      await touch('touchStart', [[x, y]]);
      for (let i = 1; i <= 8; i++) await touch('touchMove', [[x, y + i * 12]]);
      // The finger rests before it leaves. After a flick, Chrome on Linux keeps the next tap for itself, on any page.
      await sleep(150);
      await touch('touchEnd', []);
      await sleep(200);
      ok('phone: scrolling does not bring up the keyboard', await pg.evaluate(() => window.__lb.offset() > 0 && document.activeElement.id !== 'ime'), String(await pg.evaluate(() => window.__lb.offset())));
      const tail = await pg.box('#tail');
      await pg.touchscreen.tap(tail.x, tail.y);
      await sleep(200);
      ok('phone: one tap back to the live end', await pg.evaluate(() => window.__lb.offset() === 0));

      const u = at(g, row, 8);
      await touch('touchStart', [u]);
      await sleep(700);
      await touch('touchEnd', []);
      await sleep(200);
      const held = await pg.evaluate(() => ({ sel: window.__lb.selection(), bar: !document.getElementById('selbar').hidden, open: !document.getElementById('sel-open').hidden, ime: document.activeElement.id }));
      ok('phone: press and hold selects the address and offers what to do', held.sel === 'https://b.example/path' && held.bar && held.open && held.ime !== 'ime', JSON.stringify(held));
      await pg.screenshot({ path: join(out, 'phone-select.png') });
      const sb = await pg.box('#sel-copy');
      await pg.touchscreen.tap(sb.x, sb.y);
      await sleep(400);
      ok('phone: Copy copies it and puts the bar away', await pg.evaluate(() => navigator.clipboard.readText()) === 'https://b.example/path' && await pg.$eval('#selbar', (e) => e.hidden));
      await touch('touchStart', [at(g, row, 0)]);
      await sleep(700);
      await touch('touchMove', [at(g, row, 14)]);
      await touch('touchMove', [at(g, row, 15)]);
      await touch('touchEnd', []);
      await sleep(200);
      const grown = await pg.evaluate(() => window.__lb.selection());
      ok('phone: dragging on extends the selection', /^go https:\/\/b\.e/.test(grown), JSON.stringify(grown));
      const free = at(g, 2, 10);
      await pg.touchscreen.tap(...free);
      await sleep(200);
      const after = await pg.evaluate(() => [window.__lb.selection(), document.getElementById('selbar').hidden, document.activeElement.id]);
      ok('phone: a tap puts it away and brings up the keyboard', JSON.stringify(after) === '["",true,"ime"]', JSON.stringify(after));

      const more = await pg.box('#keys [data-k=more]');
      await pg.touchscreen.tap(more.x, more.y);
      await sleep(300);
      const rows = await pg.evaluate(() => { const r = (i) => document.getElementById(i).getBoundingClientRect().toJSON(); return { k2: r('keys2'), k: r('keys'), w: r('work'), H: innerHeight }; });
      ok('phone: more keys come as a second row, over nothing', rows.k2.height > 20 && rows.w.bottom <= rows.k2.top + 1 && rows.k2.bottom <= rows.k.top + 1 && rows.k.bottom <= rows.H + 1, JSON.stringify(rows));
      await pg.screenshot({ path: join(out, 'phone-keys.png') });
      const f = await pg.box('#keys2 [data-k=PageUp]');
      await pg.touchscreen.tap(f.x, f.y);
      const pasteKey = await pg.box('#keys2 [data-k=paste]');
      await pg.touchscreen.tap(pasteKey.x, pasteKey.y);
      await until(async () => /\^\[\[5~https:\/\/b\.example\/path/.test((await text(pg)).replace(/\n/g, '')), 3000);
      const typed = (await text(pg)).replace(/\n/g, '');
      ok('phone: page up and Paste from the second row', /\^\[\[5~https:\/\/b\.example\/path/.test(typed), JSON.stringify(typed.slice(-80)));
      const up = await pg.box('#keys [data-k=ArrowUp]');
      await touch('touchStart', [[up.x, up.y]]);
      await sleep(900);
      await touch('touchEnd', []);
      await sleep(400);
      const n = ((await text(pg)).replace(/\n/g, '').match(/\^\[\[A/g) || []).length;
      await sleep(400);
      const n2 = ((await text(pg)).replace(/\n/g, '').match(/\^\[\[A/g) || []).length;
      ok('phone: a held arrow repeats, and stops', n >= 4 && n2 === n, `${n}, then ${n2}`);
      ok('phone: fields are large enough that iOS does not zoom', await pg.evaluate(() => ['token', 'm-clip'].every((i) => parseFloat(getComputedStyle(document.getElementById(i)).fontSize) >= 16)));
      ok('phone: no page errors', pg.errors.length === 0, pg.errors.join(' | '));
      await pg.close();
    });
  } catch (e) { ok('v8 section ran', false, String(e.stack || e)); } finally {
    await browser?.close().catch(() => {});
    proxy?.close();
    server.kill('SIGTERM');
    await sleep(300);
    rmSync(home, { recursive: true, force: true });
  }
}
