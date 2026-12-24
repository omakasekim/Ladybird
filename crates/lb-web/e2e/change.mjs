// Another server program takes over (`lb server restart`) while a page shows two programs. The page loses its
// connection and comes back by itself with the address and the token that it has, and both programs have gone on.
// Without and with TLS. Its own ladybirdds and its own headless Chrome, like v9.mjs.
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { launch } from './cdp.mjs';
import { stop } from './stop.mjs';

const CHANGES = 3;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// How long it took until `fn` was true, or null.
const until = async (fn, ms = 10000) => { const t = Date.now(); while (Date.now() - t < ms) { if (await fn()) return Date.now() - t; await sleep(20); } return null; };

export async function change({ ok, bin, tmp, env, out, work, chrome, freePort, extra }) {
  let browser;
  try {
    browser = await launch({ executablePath: chrome, userDataDir: join(work, 'chromeC'), port: await freePort() });
    extra.push(browser.proc);
    for (const scheme of ['http', 'https']) await pages(scheme);
  } catch (e) { ok('change section ran', false, String(e.stack || e)); } finally {
    await browser?.close().catch(() => {});
  }

  async function pages(scheme) {
    const home = tmp('lbc-');
    const penv = { ...env, LADYBIRD_HOME: home };
    const lb = (...a) => execFileSync(bin('lb'), a, { env: penv, encoding: 'utf8' }).trim();
    const server = spawn(bin('ladybirdd'), ['--home', home, '--port', '0', ...(scheme === 'https' ? ['--tls'] : [])], { env: penv, stdio: 'ignore' });
    extra.push(server);
    try {
      await until(() => existsSync(join(home, 'server.json')));
      await sleep(200);
      const { port, token } = JSON.parse(readFileSync(join(home, 'server.json'), 'utf8'));
      const [log, enough] = [join(home, 'keys'), join(home, 'enough')];
      writeFileSync(log, '');
      lb('run', '--label', 'counts', '--', '/bin/sh', '-c',
        `i=0; while [ ! -e ${enough} ]; do i=$((i+1)); echo n$i; sleep 0.005; done; echo end$i; sleep 600`);
      lb('run', '--split', 'right', '--label', 'keys', '--', '/bin/sh', '-c', `stty raw -echo; echo ready; exec cat >> ${log}`);

      const pg = await browser.newPage();
      await pg.setViewport({ width: 1000, height: 600, deviceScaleFactor: 1 });
      const errors = [];
      pg.on('pageerror', (e) => errors.push(String(e)));
      await pg.evaluateOnNewDocument(() => {
        window.__opened = 0; window.__asked = false;
        const Real = WebSocket;
        window.WebSocket = class extends Real { constructor(...a) { super(...a); window.__opened++; } };
        const look = () => { const l = document.getElementById('login'); if (window.__lb && l && !l.hidden) window.__asked = true; requestAnimationFrame(look); };
        look();
      });
      await pg.goto(`${scheme}://127.0.0.1:${port}/app/#token=${token}`);
      await pg.waitForFunction(() => window.__lb && window.__lb.ready() && window.__lb.panes().length === 2, { timeout: 15000 });
      const shown = (pane) => pg.evaluate((p) => window.__lb.text(p) || '', pane);
      const texts = async () => Object.fromEntries(await Promise.all((await pg.evaluate(() => window.__lb.panes())).map(async (p) => [p, await shown(p)])));
      const counts = async () => Object.values(await texts()).find((t) => /^(n|end)\d+$/m.test(t)) ?? '';
      const at = async () => Number([...(await counts()).matchAll(/^n(\d+)\s*$/gm)].pop()?.[1] ?? 0);
      ok(`change ${scheme}: both programs are on the page`, await until(async () => await at() > 0 && Object.values(await texts()).some((t) => t.includes('ready'))) !== null);

      let typed = '';
      for (let i = 1; i <= CHANGES; i++) {
        const seen = await at();
        const r = JSON.parse(lb('--json', 'server', 'restart'));
        const back = await until(async () => await at() > seen + 20 && await pg.evaluate(() => window.__lb.ready() && document.getElementById('reconn').hidden));
        ok(`change ${scheme} ${i}: the page is back by itself, and the program has gone on`, r.number === i && back !== null, `after ${back} ms; nothing moved for ${r.paused_ms} ms`);
        await pg.keyboard.type(`w${i} `);
        typed += `w${i} `;
        ok(`change ${scheme} ${i}: what is typed then arrives`, await until(() => readFileSync(log, 'utf8') === typed) !== null, JSON.stringify(readFileSync(log, 'utf8')));
      }
      writeFileSync(enough, '');
      ok(`change ${scheme}: the program has come to its end`, await until(async () => /^end\d+\s*$/m.test(await counts())) !== null);
      const nums = [...(await counts()).matchAll(/^n(\d+)\s*$/gm)].map((m) => Number(m[1]));
      const last = Number((await counts()).match(/^end(\d+)\s*$/m)?.[1]);
      ok(`change ${scheme}: no line is missing on the page or there twice`, nums.length > 5 && nums.every((n, i) => n === last - nums.length + 1 + i), `${nums[0]} to ${last}`);
      const { opened, asked } = await pg.evaluate(() => ({ opened: window.__opened, asked: window.__asked }));
      ok(`change ${scheme}: each time it connected once and did not ask for the token`, opened === 1 + CHANGES && !asked, JSON.stringify({ opened, asked }));
      ok(`change ${scheme}: no errors`, errors.length === 0, errors.join(' | '));
      await pg.screenshot({ path: join(out, `change-${scheme}.png`) });
      await pg.close();
    } finally {
      await stop(ok, `the ${scheme} server that was replaced`, server);
    }
  }
}
