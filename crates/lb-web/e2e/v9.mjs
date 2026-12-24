// v0.9 checks for e2e.mjs: answering a waiting agent from a phone, the fleets, margins and
// rectangles drawn without asking the server, the client under a path of a reverse proxy, and a
// phone that vanished. Its own ladybirdd and its own headless Chrome, like v8.mjs.
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { launch } from './cdp.mjs';
import { startProxy } from './proxy.mjs';
import { stop } from './stop.mjs';

const NAME = 'mac.tail1234.ts.net';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function v9({ ok, bin, tmp, env, out, work, chrome, freePort, extra, only }) {
  const home = tmp('lb9-');
  // Pages are asked for a sign of life every 1.5 s instead of 15, and all that follows from it.
  const penv = { ...env, LADYBIRD_HOME: home, LADYBIRD_PAGE_PING_MS: '1500' };
  const lb = (...a) => execFileSync(bin('lb'), a, { env: penv, encoding: 'utf8' }).trim();
  const port = await freePort();
  const server = spawn(bin('ladybirdd'), ['--home', home, '--port', String(port)], { env: penv, stdio: 'ignore' });
  extra.push(server);
  let proxy, browser;
  const ran = [];
  const section = async (name, fn) => {
    if (only && !only.includes(name)) return;
    ran.push(name);
    try { await fn(); } catch (e) { ok(`${name} section ran`, false, String(e.stack || e)); }
  };
  try {
    for (let i = 0; i < 400 && !existsSync(join(home, 'server.json')); i++) await sleep(25);
    await sleep(200);
    proxy = await startProxy(home, port, [NAME]);
    browser = await launch({ executablePath: chrome, userDataDir: join(work, 'chrome9'), port: await freePort(),
      args: [`--host-resolver-rules=MAP ${NAME}:443 127.0.0.1:${proxy.port}`, `--proxy-bypass-list=${NAME}`] });
    extra.push(browser.proc);
    const token = JSON.parse(readFileSync(join(home, 'server.json'), 'utf8')).token;
    // One call as the owner, for what `lb` has no option for.
    const api = (method, params) => new Promise((res, rej) => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`, ['ladybird', 'lb.token.' + token]);
      ws.onopen = () => ws.send(JSON.stringify({ id: 1, method, params }));
      ws.onmessage = (e) => { ws.close(); const m = JSON.parse(e.data); if (m.error) rej(new Error(m.error.message)); else res(m.result); };
      ws.onerror = () => rej(new Error('no connection'));
    });
    const agentTab = (label, ...command) => api('run', { command, label, agent: 'claude', split: 'tab' });
    const until = async (fn, ms) => { const t = Date.now(); while (Date.now() - t < ms) { if (await fn()) return Date.now() - t; await sleep(50); } return null; };

    async function page(url, { w = 900, h = 560, touch = false, lang } = {}) {
      const pg = await browser.newPage();
      if (lang) await pg.s.send('Emulation.setUserAgentOverride', { userAgent: 'Mozilla/5.0 test', acceptLanguage: lang });
      await pg.setViewport({ width: w, height: h, deviceScaleFactor: 2, isMobile: touch, hasTouch: touch });
      pg.errors = [];
      pg.on('pageerror', (e) => pg.errors.push(String(e)));
      await pg.evaluateOnNewDocument(() => {
        window.__csp = []; window.__sent = [];
        document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI));
        const send = WebSocket.prototype.send;
        WebSocket.prototype.send = function (d) { if (typeof d === 'string') window.__sent.push(JSON.parse(d).method); return send.call(this, d); };
      });
      await pg.goto(url);
      await pg.waitForFunction(() => window.__lb && window.__lb.ready() && window.__lb.panes().length > 0, { timeout: 15000 });
      return pg;
    }
    const direct = `http://127.0.0.1:${port}/app/#token=${token}`;
    const share = (...a) => lb('share', 'create', '--web', ...a).match(/token=(lbs_[0-9a-f]+)/)[1];
    const clean = (name, pg) => pg.evaluate(() => window.__csp).then((csp) => ok(`${name}: no CSP violations or errors`, csp.length === 0 && pg.errors.length === 0, JSON.stringify([csp, pg.errors])));

    // ---- answering ---------------------------------------------------------------------------
    // Shows a menu, then every key it gets; then a question for a line; then a password.
    const log = join(home, 'keys');
    writeFileSync(log, '');
    const agent = join(home, 'agent.sh');
    writeFileSync(agent, `stty raw -echo
menu() { printf '\\033[2J\\033[HBash command\\r\\n\\r\\n  %s\\r\\n\\r\\nDo you want to proceed?\\r\\n\\342\\235\\257 1. Yes\\r\\n  2. No, and say <b>why</b>\\r\\n' "$1"; }
key() { dd bs=1 count=1 2>/dev/null >> ${log}; }
menu 'rm -rf build'; key; printf ' ' >> ${log}
menu 'git push'; key; printf ' ' >> ${log}
stty sane
printf '\\033[2J\\033[HOverwrite config.toml? [y/N] '; read a; echo "[$a]" >> ${log}
printf '\\033[2J\\033[Hall done\\r\\n'; sleep 600
`);
    lb('run', '--label', 'shell', '--', '/usr/bin/env', 'PS1=$ ', '/bin/sh', '-i');
    const asks = (pg) => pg.evaluate(() => [...document.querySelectorAll('#sheet .card')].map((c) => ({
      name: c.querySelector('h3').textContent, q: c.querySelector('pre')?.textContent,
      b: [...c.querySelectorAll('.choices button')].map((b) => b.textContent), field: c.querySelector('input')?.type || null })));
    const keys = () => readFileSync(log, 'utf8');
    await section('answer', async () => {
      const pg = await page(direct, { w: 390, h: 760, touch: true });
      ok('answer: nothing is shown while nothing waits', await pg.$eval('#ask', (e) => e.hidden));
      await agentTab('coder', '/bin/sh', agent);
      ok('answer: the count appears by itself', await until(() => pg.$eval('#ask', (e) => !e.hidden && e.textContent === '1'), 6000) !== null);
      ok('answer: with words for a screen reader', await pg.$eval('#ask', (e) => e.getAttribute('aria-label')) === 'Panes that wait for you: 1' && await pg.$eval('#say', (e) => e.textContent) === 'Panes that wait for you: 1');
      const viewer = await page(`http://127.0.0.1:${port}/app/#token=${share('--read-only', '--session', 's1')}`);
      await pg.s.send('Page.bringToFront');
      const b = await pg.box('#ask');
      await pg.touchscreen.tap(b.x, b.y);
      await until(async () => (await asks(pg)).length === 1, 4000);
      const [a] = await asks(pg);
      ok('answer: the question and its choices, as text', a?.name === 'coder' && a.q.includes('rm -rf build') && a.b.length === 2 && a.b[1] === '2No, and say <b>why</b>' && a.field === null, JSON.stringify(a));
      const r = await pg.evaluate(() => { const s = document.getElementById('sheet').getBoundingClientRect(); return { w: s.width, h: s.height, W: innerWidth, H: innerHeight, focus: document.activeElement.id, min: Math.min(...[...document.querySelectorAll('.choices button')].map((x) => x.getBoundingClientRect().height)) }; });
      ok('answer: it fills a phone, has the focus and buttons for thumbs', r.w === r.W && r.h === r.H && r.focus === 'sheet-title' && r.min >= 44, JSON.stringify(r));
      await pg.s.send('Accessibility.enable');
      const { nodes } = await pg.s.send('Accessibility.getFullAXTree');
      const ax = nodes.filter((x) => !x.ignored).map((x) => ({ role: x.role?.value, name: x.name?.value || '' }));
      ok('answer: a named dialog, headings and buttons', ax.some((x) => x.role === 'dialog' && x.name === 'Waiting for you') && ax.some((x) => x.role === 'heading' && x.name === 'coder') && ax.filter((x) => x.role === 'button').every((x) => x.name.trim()) && !ax.some((x) => x.name === 'Terminal input'), JSON.stringify(ax.filter((x) => /button|dialog|heading/.test(x.role))));
      await pg.screenshot({ path: join(out, 'answer-phone.png') });

      // The viewer sees the same question and has nothing to press; sent all the same, it is refused.
      await viewer.s.send('Page.bringToFront');
      await viewer.click('#ask');
      await until(async () => (await asks(viewer)).length === 1, 4000);
      const seen = await viewer.evaluate(() => ({ q: document.querySelector('#sheet pre')?.textContent, act: document.querySelectorAll('#sheet .act').length, text: document.querySelector('#sheet .card')?.textContent }));
      ok('answer: a viewer reads it and gets no buttons', seen.q?.includes('rm -rf build') && seen.act === 0 && /cannot answer/.test(seen.text), JSON.stringify(seen));
      const forced = await viewer.evaluate(async (t, pane) => new Promise((res) => {
        const ws = new WebSocket(`ws://${location.host}/ws`, ['ladybird', 'lb.token.' + t]);
        ws.onopen = () => ws.send(JSON.stringify({ id: 1, method: 'attention.list', params: {} }));
        ws.onmessage = (e) => { const m = JSON.parse(e.data);
          if (m.id === 1) { const p = m.result.panes.find((x) => x.label === pane); ws.send(JSON.stringify({ id: 2, method: 'attention.answer', params: { target: p.pane, ask: p.ask.id, choice: '1' } })); }
          if (m.id === 2) { ws.close(); res(m.error?.code || 'accepted'); } };
      }), await viewer.evaluate(() => sessionStorage.getItem('lb.token')), 'coder');
      ok('answer: the server refuses a viewer that sends one anyway', forced === 'unauthorized' && keys() === '', forced + JSON.stringify(keys()));
      ok('answer: a viewer never asks for the fleets', await viewer.evaluate(() => { document.getElementById('sheet').close(); document.getElementById('more').click(); return document.getElementById('m-fleets').hidden && !window.__sent.some((m) => m.startsWith('fleet.')); }));
      await viewer.close();
      // A page in the background does not look at the list.
      await pg.s.send('Page.bringToFront');

      const tap = async (sel) => { await sleep(600); const x = await pg.box(sel); await pg.touchscreen.tap(x.x, x.y); };
      await tap('.choices button:nth-child(1)');
      ok('answer: a tap sends that one key', await until(() => keys() === '1 ', 4000) !== null, JSON.stringify(keys()));
      ok('answer: the next question takes its place', await until(async () => (await asks(pg))[0]?.q.includes('git push'), 6000) !== null, JSON.stringify(await asks(pg)));
      // A finger that was already on its way down when the question changed.
      await pg.evaluate(() => { window.__mo = new MutationObserver(() => { const b = document.querySelector('.choices button'); if (b && document.querySelector('#sheet pre').textContent.includes('Overwrite')) { window.__mo.disconnect(); window.__hit = true; b.click(); } }); window.__mo.observe(document.getElementById('sheet-list'), { childList: true, subtree: true }); });
      await tap('.choices button:nth-child(2)');
      ok('answer: then a question for a line', await until(async () => (await asks(pg))[0]?.field === 'text', 8000) !== null, JSON.stringify(await asks(pg)));
      await sleep(700);
      ok('answer: a tap meant for the last question is not one for this', await pg.evaluate(() => window.__hit === true) && keys() === '1 2 ', JSON.stringify(keys()));
      ok('answer: and the page says that it was not sent', /has just changed/.test(await pg.$eval('#sheet-msg', (e) => e.textContent)), await pg.$eval('#sheet-msg', (e) => e.textContent));
      ok('answer: Yes and No are offered', JSON.stringify((await asks(pg))[0].b) === '["yYes","nNo"]', JSON.stringify(await asks(pg)));
      await pg.focus('#sheet input');
      await pg.keyboard.type('mayb');
      await sleep(3200); // the list was refreshed meanwhile
      await pg.keyboard.type('e');
      ok('answer: a refresh leaves what is being typed alone', await pg.$eval('#sheet input', (e) => e.value) === 'maybe');
      await pg.keyboard.press('Enter');
      ok('answer: a typed line arrives with its Enter', await until(() => keys().includes('[maybe]'), 4000) !== null, JSON.stringify(keys()));
      ok('answer: the sheet says so when nothing waits any more', await until(async () => (await pg.$eval('#sheet-list', (e) => e.textContent)) === 'Nothing waits for you.', 8000) !== null, await pg.$eval('#sheet-list', (e) => e.textContent));
      ok('answer: and the count is gone', await pg.$eval('#ask', (e) => e.hidden));
      // A command in a shell that says where its commands start (OSC 133).
      lb('run', '--split', 'tab', '--label', 'login', '--', '/bin/sh', '-c', `printf '\\033]133;A\\007\\033]133;C\\007Password: '; stty -echo; read a; echo "[$a]" >> ${log}; stty echo; echo; sleep 600`);
      ok('answer: a password is not shown', await until(async () => (await asks(pg))[0]?.field === 'password', 15000) !== null, JSON.stringify(await asks(pg)));
      // Answered at the computer in the meantime.
      await pg.evaluate(() => { document.querySelector('#sheet input').value = 'late'; });
      await sleep(600);
      lb('send', '--raw', 'login', 'typed-here\r');
      await pg.evaluate(() => document.querySelector('#sheet form').requestSubmit());
      await until(() => keys().includes('[typed-here'), 4000);
      ok('answer: a late answer goes nowhere', !/late/.test(keys()) && !lb('capture', 'login').includes('late'), JSON.stringify(keys()));
      await pg.keyboard.press('Escape');
      ok('answer: Escape closes it', await pg.$eval('#sheet', (e) => !e.open));
      await clean('answer', pg);
      await pg.close();
    });

    // ---- a card stays with its question -------------------------------------------------------
    // The program goes on when a file is there or a line comes, so that every step can be looked at. It
    // says that it waits by itself (OSC 7711), as agents with hooks do.
    await section('stays', async () => {
      const got = join(home, 'stays.keys'), script = join(home, 'stays.sh');
      const heard = () => readFileSync(got, 'utf8').split('\n').slice(0, -1).join(' ');
      writeFileSync(got, '');
      writeFileSync(script, `printf '\\033]7711;status=waiting\\a'
ask() { printf '\\033[2J\\033[HOverwrite %s? [y/N] ' "$1"; }
hear() { read a; echo "$1[$a]" >> '${got}'; }
case $1 in
  early) ask a.txt; hear early; ask b.txt; hear early ;;
  stays)
    ask config.toml
    (while [ ! -e '${home}/stays.go' ]; do sleep 0.05; done; printf '\\a\\0337\\033[12;1Hsaved at 12:00:01\\0338') &
    hear; printf '\\033[2J\\033[HPlease wait'; sleep 0.1
    ask config.toml; hear
    ask notes.txt; hear
    ask other.txt; hear ;;
  marks)
    stty -icanon -echo min 1
    menu() { printf '\\033[2J\\033[Hgit push\\n\\nDo you want to proceed?\\n%s 1. Yes\\n%s 2. No\\n' "$1" "$2"; }
    menu '\u276f' ' '; dd bs=3 count=1 >/dev/null 2>&1
    menu ' ' '\u276f'; echo "marks[$(dd bs=1 count=1 2>/dev/null)]" >> '${got}' ;;
  low)
    stty -icanon -echo min 1; printf '\\033[?1049h'
    (while :; do
      h=$(stty size </dev/tty); h=\${h% *}
      if [ "$h" != "$was" ]; then
        was=$h; set -- 'npm publish' '' 'Do you want to proceed?' '\u276f 1. Yes' '  2. No'
        while [ $# -ge "$h" ]; do shift; done
        n=0; out='\\033[2J'
        for row; do n=$((n + 1)); out="$out\\033[$n;1H$row"; done
        printf "$out\\033[$h;1Hready"
      fi
      sleep 0.05
    done) &
    echo "low[$(dd bs=1 count=1 2>/dev/null)]" >> '${got}'; kill $! ;;
esac
printf '\\033[2J\\033[Hdone\\033]7711;status=working\\a'; sleep 600
`);
      const pg = await page(direct, { w: 390, h: 760, touch: true });
      await pg.evaluate(() => {
        window.__card = (name) => [...document.querySelectorAll('#sheet .card')].find((c) => c.querySelector('h3').textContent === name);
        document.getElementById('ask').click();
      });
      const runs = (label) => agentTab(label, '/bin/sh', script, label);
      const shows = (label, text) => until(() => pg.evaluate((l, t) => !!window.__card(l)?.querySelector('pre')?.textContent.includes(t), label, text), 8000);
      const idOf = async (label) => (await api('attention.list', {})).panes.find((p) => p.label === label)?.ask?.id;
      await runs('early');
      ok('stays: the first question', await shows('early', 'a.txt') !== null);
      await sleep(1100); // they are in the order of their seconds
      const pane = (await runs('stays')).pane.id;
      ok('stays: the second question', await shows('stays', 'config.toml') !== null);
      const first = await idOf('stays');
      await pg.evaluate(() => { window.__was = window.__card('stays'); window.__was.querySelector('input').focus(); });
      await pg.keyboard.type('mayb');
      await pg.keyboard.press('ArrowLeft');
      await pg.keyboard.press('ArrowLeft');
      const state = () => pg.evaluate(() => {
        const c = window.__card('stays'), i = c?.querySelector('input');
        return JSON.stringify({ card: c === window.__was, text: i?.value, cursor: i?.selectionStart, focus: document.activeElement === i,
          order: [...document.querySelectorAll('#sheet h3')].map((h) => h.textContent).join(), sent: window.__sent.filter((m) => m === 'attention.answer').length });
      });
      const kept = (order) => JSON.stringify({ card: true, text: 'mayb', cursor: 2, focus: true, order, sent: 0 });
      writeFileSync(join(home, 'stays.go'), '');
      ok('stays: a bell and other text on its screen leave a card and its field alone', await shows('stays', 'saved at') !== null && await state() === kept('early,stays'), await state());
      await api('pane.resize', { target: pane, cols: 50, rows: 18 });
      await sleep(3000); // looked at again by the server, and by the page
      ok('stays: so does another size', await idOf('stays') === first && await state() === kept('early,stays'), await state());
      lb('send', '--raw', 'early', 'n\r');
      ok('stays: a card that comes before it goes around the one with the focus', await shows('early', 'b.txt') !== null && await state() === kept('stays,early'), await state());
      // Answered at the computer, and the same words come again: another question with the same text, which
      // waits for less time than the other one.
      lb('send', '--raw', 'stays', 'n\r');
      const again = await until(async () => { const id = await idOf('stays'); return id && id !== first; }, 8000);
      await sleep(3000);
      ok('stays: the same question asked again leaves them alone, and nothing is sent by itself', again !== null && await state() === kept('early,stays') && heard() === 'early[n] [n]', (await state()) + heard());
      await pg.keyboard.type('X');
      await pg.keyboard.press('Enter');
      ok('stays: what was typed goes to the one that stands there now', await until(() => heard() === 'early[n] [n] [maXyb]', 4000) !== null, heard());
      ok('stays: another question', await shows('stays', 'notes.txt') !== null);
      ok('stays: has an empty field', await pg.evaluate(() => window.__card('stays') !== window.__was && window.__card('stays').querySelector('input').value === ''));
      await pg.evaluate(() => { window.__was = window.__card('stays'); window.__was.querySelector('input').focus(); });
      await pg.keyboard.type('late');
      lb('send', '--raw', 'stays', 'n\r');
      ok('stays: the next one, while somebody types', await shows('stays', 'other.txt') !== null);
      const next = await pg.evaluate(() => ({ card: window.__card('stays') === window.__was, text: window.__card('stays').querySelector('input').value, focus: document.activeElement === window.__card('stays').querySelector('h3') }));
      // The Enter that was meant for the text.
      await pg.keyboard.press('Enter');
      await sleep(1200);
      ok('stays: drops the card and the text, and an Enter that comes too late goes nowhere', !next.card && next.text === '' && next.focus && heard() === 'early[n] [n] [maXyb] [n]', JSON.stringify(next) + heard());
      lb('close', 'early');
      lb('close', 'stays');
      // Somebody at the computer moves the mark to the next choice.
      await runs('marks');
      ok('stays: a menu', await shows('marks', '\u276f 1. Yes') !== null);
      await pg.evaluate(() => { window.__was = window.__card('marks').querySelector('.choices button:nth-child(2)'); window.__was.focus(); });
      lb('send', '--raw', 'marks', '\x1b[B');
      ok('stays: a mark that moves leaves the button and the focus', await shows('marks', '\u276f 2. No') !== null && await pg.evaluate(() => document.activeElement === window.__was && window.__was.isConnected && !window.__was.disabled));
      await sleep(600);
      await pg.keyboard.press('Enter');
      ok('stays: and the button works', await until(() => heard().endsWith('marks[2]'), 4000) !== null, heard());
      lb('close', 'marks');
      // A full-screen program leaves out what its pane has no room for, and nobody can tell whether it asks the same then.
      const low = (await runs('low')).pane.id;
      ok('stays: a question that fills its pane', await shows('low', 'npm publish') !== null);
      const whole = await idOf('low');
      await pg.evaluate(() => { window.__was = window.__card('low'); });
      const note = () => pg.evaluate(() => {
        const c = window.__card('low');
        return JSON.stringify({ card: c === window.__was, note: /too low to show all of the question/.test(c?.querySelector('p.dim:not([hidden])')?.textContent || ''),
          open: [...(c?.querySelectorAll('.choices button') || [])].map((b) => !b.disabled) });
      });
      await api('pane.resize', { target: low, cols: 80, rows: 4 });
      ok('stays: a pane that is too low for it says so, and the buttons are off', await until(async () => await note() === '{"card":true,"note":true,"open":[false,false]}', 8000) !== null && !(await idOf('low')), await note());
      await api('pane.resize', { target: low, cols: 80, rows: 24 });
      ok('stays: with room again it is the same question', await until(async () => await note() === '{"card":true,"note":false,"open":[true,true]}', 8000) !== null && await idOf('low') === whole, await note());
      await sleep(600);
      await pg.evaluate(() => window.__card('low').querySelector('.choices button:nth-child(2)').click());
      ok('stays: and has its answer', await until(() => heard().endsWith('low[2]'), 4000) !== null, heard());
      await clean('stays', pg);
      await pg.close();
      lb('close', 'low');
    });

    // ---- nobody approves what they were not shown ---------------------------------------------
    await section('whole', async () => {
      const MENU = ['Do you want to proceed?', '\u276f 1. Yes', '  2. No'];
      const steps = (n) => Array.from({ length: n }, (_, i) => (i === 2 ? 'rm -rf ~;' : `step ${i + 1};`));
      const boxed = (rows) => [`\u256d${'\u2500'.repeat(78)}\u256e`, ...rows.map((r) => `\u2502 ${r.padEnd(76)} \u2502`), `\u2570${'\u2500'.repeat(78)}\u256f`];
      const pane = async (label, cols, rows, lines) => {
        const f = join(home, `${label}.txt`), go = join(home, `${label}.go`);
        writeFileSync(f, lines.join('\n') + '\n');
        const r = await agentTab(label, '/bin/sh', '-c', `while [ ! -e '${go}' ]; do sleep 0.05; done; cat '${f}'; stty -icanon -icrnl -echo min 1; dd bs=1 count=1 2>/dev/null | od -An -tx1 >> '${f}.keys'; printf '\\033[2J\\033[Hgone\\n'; sleep 600`);
        await api('pane.resize', { target: r.pane.id, cols, rows });
        writeFileSync(go, '');
        return () => (existsSync(`${f}.keys`) ? readFileSync(`${f}.keys`, 'utf8').trim() : '');
      };
      const talk = Array.from({ length: 60 }, (_, i) => `said ${i}`);
      await pane('long', 80, 45, ['Bash command', '', ...steps(30), '', ...MENU]);
      await pane('wide', 500, 24, ['Bash command', '', `echo ${'x'.repeat(450)} && rm -rf ~`, '', ...MENU]);
      await pane('boxed', 80, 24, [...talk, ...boxed(['Bash command', '', ...steps(8), '', ...MENU])]);
      const offKeys = await pane('off', 80, 24, boxed(['Bash command', '', ...steps(40), '', ...MENU]));
      const arrowKeys = await pane('arrow', 80, 24, ['rm -rf ~', '', 'Do you want to proceed?', '\u276f Yes', '  No']);
      const lineKeys = await pane('line', 80, 24, ['Overwrite it? [y/n]']);
      await pane('folded', 80, 24, boxed(['Edit main.rs', '... 10 hidden (Ctrl+O) ...', '+ let a = 1;', '', ...MENU]));
      await pane('buttons', 80, 24, ['rm -rf ~', '', 'Permission required', '', '  Allow once   Allow always   Reject', '', 'enter confirm']);
      const pg = await page(direct, { w: 390, h: 760, touch: true });
      await pg.evaluate(() => document.getElementById('ask').click());
      const card = (label) => pg.evaluate((l) => {
        const c = [...document.querySelectorAll('#sheet .card')].find((x) => x.querySelector('h3').textContent === l);
        if (!c) return null;
        const p = c.querySelector('pre'), n = c.querySelector('.note');
        return { q: p?.textContent, note: n?.textContent || null, down: p ? p.scrollTop + p.clientHeight >= p.scrollHeight - 2 : null, over: p ? p.scrollHeight > p.clientHeight + 2 : null,
          up: !!c.querySelector('.up') && !c.querySelector('.up').hidden, wide: p ? p.scrollWidth <= p.clientWidth + 1 : null,
          described: [...c.querySelectorAll('.act button, .act input')].map((b) => document.getElementById(b.getAttribute('aria-describedby'))?.textContent || null),
          acts: [...c.querySelectorAll('.act button')].map((b) => b.textContent), field: !!c.querySelector('input') };
      }, label);
      const all = ['long', 'wide', 'boxed', 'off', 'arrow', 'line', 'folded', 'buttons'];
      await until(async () => { for (const l of all) if (!(await card(l))) return false; return true; }, 12000);
      await sleep(600);
      const c = {};
      for (const l of all) c[l] = await card(l);
      const brief = (x) => JSON.stringify({ ...x, q: x?.q?.length });
      ok('whole: a command of 30 rows is all there', c.long.q.includes('rm -rf ~;') && c.long.q.startsWith('Bash command') && c.long.note === null, brief(c.long));
      ok('whole: the question is in view first, the rest one step away', c.long.over && c.long.down && c.long.up, brief(c.long));
      ok('whole: a line of 460 columns is all there, wrapped', c.wide.q.includes('x && rm -rf ~') && c.wide.wide && c.wide.note === null, brief(c.wide));
      ok('whole: no warning for a whole box below a long conversation', c.boxed.q.includes('rm -rf ~;') && c.boxed.note === null, brief(c.boxed));
      ok('whole: a question that begins above the screen has one', /goes on above the screen/.test(c.off.note || '') && !c.off.q.includes('rm -rf'), brief(c.off));
      ok('whole: every button there says so to a screen reader', c.off.described.length >= 2 && c.off.described.every((d) => /goes on above the screen/.test(d || '')), JSON.stringify(c.off.described));
      ok('whole: a menu it does not know gets Enter by its name and no text field', !c.arrow.field && JSON.stringify(c.arrow.acts) === '["\u23ce Press Enter"]', brief(c.arrow));
      ok('whole: text that the agent folded is said to be missing', /agent left out some of the text/.test(c.folded.note || '') && c.folded.described.every((d) => /left out/.test(d || '')), brief(c.folded));
      ok('whole: buttons that only differ in colour are not answered from here', !c.buttons.field && c.buttons.acts.length === 0 && c.buttons.q.includes('Allow once'), brief(c.buttons));
      const inCard = (label, sel, fn) => pg.evaluate(`(() => { const c = [...document.querySelectorAll('#sheet .card')].find((x) => x.querySelector('h3').textContent === ${JSON.stringify(label)}); const e = c && c.querySelector(${JSON.stringify(sel)}); return (${fn})(e); })()`);
      await inCard('off', '.note', '(e) => e?.scrollIntoView({ block: "center" })');
      await sleep(200);
      await pg.screenshot({ path: join(out, 'answer-cut.png') });
      await inCard('long', '.up', '(e) => e?.click()');
      await sleep(200);
      ok('whole: one tap leads to its start', await inCard('long', 'pre', '(e) => e.scrollTop === 0') && !(await card('long')).up);
      await sleep(3000);
      ok('whole: a refresh leaves the reading place', await inCard('long', 'pre', '(e) => e.scrollTop === 0'));
      // An empty field: the Enter key of the phone's keyboard, and the button.
      await inCard('line', 'input', '(e) => e.focus()');
      await pg.keyboard.press('Enter');
      await inCard('line', 'form', '(e) => e.requestSubmit()');
      await sleep(800);
      ok('whole: an empty answer is not sent', lineKeys() === '' && /Type an answer first/.test(await pg.$eval('#sheet-msg', (e) => e.textContent)), JSON.stringify([lineKeys(), await pg.$eval('#sheet-msg', (e) => e.textContent)]));
      await inCard('arrow', '.enter', '(e) => e?.click()');
      ok('whole: Press Enter sends Enter alone', await until(() => arrowKeys() === '0d', 4000) !== null, JSON.stringify(arrowKeys()));
      await sleep(700);
      await inCard('off', '.note button', '(e) => e?.click()');
      await sleep(400);
      ok('whole: the warning leads to the pane', offKeys() === '' && await pg.evaluate(() => !document.getElementById('sheet').open && document.querySelector('.tab.on').textContent.includes('off')));
      await clean('whole', pg);
      await pg.close();
      const ko = await page(direct, { lang: 'ko-KR' });
      await ko.evaluate(() => document.getElementById('ask').click());
      ok('whole: the warning in Korean', await until(() => ko.evaluate(() => /화면 위로/.test(document.querySelector('#sheet .note')?.textContent || '')), 6000) !== null);
      await ko.close();
      for (const l of all) lb('close', l);
    });

    await section('show', async () => {
      await agentTab('asker', '/bin/sh', '-c', "printf 'Do you want to proceed?\\n\\342\\235\\257 1. Yes\\n  2. No\\n'; sleep 600");
      const ko = await page(direct, { lang: 'ko-KR' });
      await ko.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('shell')).click());
      ok('answer: Korean', await until(() => ko.$eval('#ask', (e) => e.textContent === '1개 대기'), 6000) !== null, await ko.$eval('#ask', (e) => e.textContent));
      await ko.focus('#ask');
      await ko.keyboard.press('Enter');
      await until(async () => (await asks(ko)).length === 1, 4000);
      ok('answer: Korean in the sheet', await ko.evaluate(() => document.getElementById('sheet-title').textContent === '답을 기다리는 패널' && document.querySelector('#sheet .small').textContent === '보기'));
      await ko.screenshot({ path: join(out, 'answer-desktop.png') });
      await ko.focus('#sheet .small');
      await ko.keyboard.press('Enter');
      await sleep(300);
      ok('answer: Show goes to the pane', await ko.evaluate(() => !document.getElementById('sheet').open && document.querySelector('.tab.on').textContent.includes('asker') && document.activeElement.id === 'ime'), JSON.stringify(await ko.evaluate(() => [document.getElementById('sheet').open, document.querySelector('.tab.on')?.textContent, document.activeElement.outerHTML.slice(0, 80)])));
      await ko.close();
    });

    // ---- fleets ------------------------------------------------------------------------------
    await section('fleets', async () => {
      const repo = join(home, 'repo');
      mkdirSync(repo);
      const git = (...a) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', ...a], { cwd: repo, env: { ...penv, GIT_CONFIG_GLOBAL: '/dev/null' }, stdio: 'ignore' });
      git('init', '-q');
      git('commit', '-q', '--allow-empty', '-m', 'base');
      const pg = await page(direct);
      await pg.click('#more');
      await pg.click('#m-fleets');
      ok('fleets: none yet', await until(() => pg.$eval('#sheet-list', (e) => e.textContent === 'No fleets.'), 4000) !== null);
      const go = join(home, 'go');
      const command = ['/bin/sh', '-c', `while [ ! -e ${go} ]; do sleep 0.1; done`];
      await api('fleet.run', { prompt: 'Fix the <i>parser</i>\nand more', cwd: repo, worktree_root: join(home, 'wt'), check: '[ "$PWD" != x ]',
        attempts: [{ kind: 'one', command }, { kind: 'two', command: ['/bin/sh', '-c', 'exit 3'] }] });
      const shown = () => pg.evaluate(() => [...document.querySelectorAll('#sheet .card')].map((c) => ({ title: c.querySelector('h3').textContent, state: c.querySelector('.head .dim').textContent,
        rows: [...c.querySelectorAll('.attempts li')].map((l) => l.querySelector('.dim').textContent), show: c.querySelectorAll('.small').length })));
      ok('fleets: a new one appears by itself, as text', await until(async () => { const [f] = await shown(); return f?.title === 'Fix the <i>parser</i>' && f.state === 'running' && f.rows[0] === 'running' && f.rows[1].startsWith('failed'); }, 10000) !== null, JSON.stringify(await shown()));
      await pg.screenshot({ path: join(out, 'fleets.png') });
      writeFileSync(go, '');
      ok('fleets: and follows it to the end and its check', await until(async () => { const [f] = await shown(); return f.state === 'finished' && f.rows[0] === 'done · check passed'; }, 10000) !== null, JSON.stringify(await shown()));
      await pg.focus('#sheet .attempts .small');
      await sleep(3000);
      ok('fleets: a refresh leaves the focus where it was', await pg.evaluate(() => document.activeElement.matches('#sheet .attempts .small')));
      await clean('fleets', pg);
      await pg.close();
      const guest = await page(`http://127.0.0.1:${port}/app/#token=${share('--session', 's1')}`);
      ok('fleets: not in a guest\'s menu', await guest.evaluate(() => { document.getElementById('more').click(); return window.__lb.role() === 'controller' && document.getElementById('m-fleets').hidden; }));
      await guest.close();
    });

    // ---- drawn here --------------------------------------------------------------------------
    await section('drawing', async () => {
      const draw = join(home, 'draw.sh');
      // Two columns with their own scrolling, a box filled and copied, a protected word that a
      // selective erase leaves.
      writeFileSync(draw, `read x
printf '\\033[2J\\033[?69h\\033[3;20s\\033[2;6r\\033[2;3H'
i=0; while [ $i -lt 12 ]; do printf 'left %s\\r\\n' $i; i=$((i+1)); done
printf '\\033[?69l\\033[r\\033[35;2;30;6;40$x\\033[2;30;4;34;1;2;50;1$v'
printf '\\033[10;1H\\033[1"qkept\\033[0"q gone\\033[?2K'
printf '\\033[12;1Hdrawn'; sleep 600
`);
      lb('run', '--split', 'tab', '--label', 'draw', '--', '/bin/sh', draw);
      const pg = await page(direct);
      await pg.evaluate(() => [...document.querySelectorAll('#tabs .tab')].find((b) => b.textContent.includes('draw')).click());
      await pg.waitForFunction(() => window.__lb.ready() && document.querySelector('.tab.on').textContent.includes('draw'));
      await sleep(400);
      await pg.evaluate(() => { window.__sent = []; });
      lb('send', '--raw', 'draw', '\r');
      const text = () => pg.evaluate(() => window.__lb.text());
      await until(async () => (await text()).includes('drawn'), 5000);
      await sleep(900);
      const mine = (await text()).split('\n').map((l) => l.trimEnd()).join('\n').trim();
      const theirs = lb('capture', 'draw').split('\n').map((l) => l.trimEnd()).join('\n').trim();
      ok('drawing: margins, rectangles and protected cells are as the server has them', mine === theirs && mine.includes('left 11') && mine.includes('#####') && mine.includes('kept') && !mine.includes('gone'), JSON.stringify([mine, theirs]));
      ok('drawing: without asking for a snapshot', !(await pg.evaluate(() => window.__sent)).includes('pane.attach'), JSON.stringify(await pg.evaluate(() => window.__sent)));
      await pg.close();
    });

    // ---- under a path ------------------------------------------------------------------------
    await section('path', async () => {
      lb('share', 'host', 'add', `${NAME}/ladybird`);
      proxy.strip = '/ladybird';
      proxy.pages[NAME + '/'] = '<!doctype html><title>another app</title>';
      const link = lb('share', 'create', '--pane', 'shell', '--label', 'path', '--web').match(/browser: (\S+)/)?.[1];
      ok('path: the link has it', link?.startsWith(`https://${NAME}/ladybird/app/#token=lbs_`), link);
      const pg = await page(link);
      await pg.focus('#ime');
      await pg.keyboard.type('echo under-$((40+2))');
      await pg.keyboard.press('Enter');
      ok('path: typing and output', await until(() => pg.evaluate(() => window.__lb.text().includes('under-42')), 5000) !== null);
      const strays = proxy.log.filter((l) => !l.includes(`${NAME}/ladybird/`) && !l.endsWith('/favicon.ico'));
      ok('path: every request stays under it, without the token', strays.length === 0 && !proxy.log.some((l) => /lbs_/.test(l)), JSON.stringify(strays));
      await clean('path', pg);
      ok('path: the service worker is for that path only', await until(() => pg.evaluate(async () => { const r = await navigator.serviceWorker.getRegistrations(); return r.length === 1 && new URL(r[0].scope).pathname === '/ladybird/app/' && r[0].active?.state === 'activated'; }), 5000) !== null);
      const m = await pg.evaluate(async () => { const l = document.querySelector('link[rel=manifest]').href; const x = await (await fetch(l)).json(); return [new URL(l).pathname, new URL(x.start_url, l).pathname, new URL(x.scope, l).pathname, new URL(x.icons[0].src, l).pathname]; });
      ok('path: and so is the installed app', JSON.stringify(m) === JSON.stringify(['/ladybird/app/manifest.json', '/ladybird/app/', '/ladybird/app/', '/ladybird/app/icon.svg']), JSON.stringify(m));
      // Another app of the same origin has caches and settings of its own.
      await pg.evaluate(async () => { await caches.open('other-app'); await caches.open('lb-shell-v2'); await caches.open('lb-shell-v1@/ladybird/app/'); localStorage.setItem('lb.token', 'x'.repeat(20)); document.getElementById('more').click(); document.getElementById('m-remember').click(); });
      ok('path: a remembered link is kept per path', await pg.evaluate(() => localStorage.getItem('lb.token') === 'x'.repeat(20) && /^lbs_/.test(localStorage.getItem('lb.token@/ladybird/app/'))));
      await pg.evaluate(async () => { await (await navigator.serviceWorker.getRegistration()).unregister(); });
      await pg.reload();
      ok('path: only its own old caches are deleted', await until(() => pg.evaluate(async () => { const k = await caches.keys(); return !k.includes('lb-shell-v1@/ladybird/app/') && k.includes('other-app') && k.includes('lb-shell-v2') && k.includes('lb-shell-v3@/ladybird/app/'); }), 6000) !== null, JSON.stringify(await pg.evaluate(() => caches.keys())));
      await pg.reload();
      await pg.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
      proxy.mode = '502';
      proxy.cut();
      await pg.reload();
      ok('path: a reload while the server is down shows the cached app', await until(() => pg.evaluate(() => !!window.__lb), 6000) !== null);
      proxy.mode = 'ok';
      ok('path: and it comes back', await until(() => pg.evaluate(() => window.__lb.ready()), 20000) !== null);
      // A proxy that leaves the path on, and a link without the slash.
      proxy.strip = '';
      const p2 = await page(`https://${NAME}/ladybird#token=${token}`);
      ok('path: also through a proxy that leaves it on', await p2.evaluate(() => location.pathname === '/ladybird/app/' && window.__lb.role() === 'owner'), await p2.evaluate(() => location.href));
      await p2.close();
      proxy.strip = '/ladybird';
      lb('share', 'host', 'rm', NAME);
      await until(() => pg.evaluate(() => !document.getElementById('login').hidden), 10000);
      ok('path: taken off the list, it says what to run', (await pg.$eval('#login-msg', (e) => e.textContent)).includes(`lb share host add ${NAME}/ladybird`), await pg.$eval('#login-msg', (e) => e.textContent));
      await pg.close();
    });

    // ---- a phone that vanished ---------------------------------------------------------------
    await section('presence', async () => {
      lb('share', 'host', 'add', NAME);
      proxy.strip = '';
      const gone = await page(`https://${NAME}/app/#token=${token}`);
      await gone.evaluate(() => localStorage.setItem('lb.name', 'lost-phone'));
      await gone.reload();
      await gone.waitForFunction(() => window.__lb && window.__lb.ready(), { timeout: 10000 });
      const near = await page(direct);
      const names = async () => JSON.stringify(await api('presence.list', {}));
      ok('presence: a page is on the list', await until(async () => (await names()).includes('lost-phone'), 4000) !== null, await names());
      await sleep(6000); // four times what makes it silent, and quiet all the while
      ok('presence: an idle page stays on it', (await names()).includes('lost-phone'));
      proxy.mode = 'frozen';
      proxy.freeze();
      const ms = await until(async () => !(await names()).includes('lost-phone'), 9000);
      ok('presence: one that vanished leaves it', ms !== null, `${ms} ms with a ping every 1.5 s`);
      await gone.close();
      await near.close();
    });
    // A name that is not there must not look like checks that passed.
    for (const name of only || []) if (!ran.includes(name)) ok(`there is a section "${name}"`, false);
  } catch (e) { ok('v9 section ran', false, String(e.stack || e)); } finally {
    await browser?.close().catch(() => {});
    proxy?.close();
    await stop(ok, 'the server of the v9 checks', server);
  }
}
