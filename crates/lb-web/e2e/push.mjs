// Alerts on a phone, checked by e2e.mjs: turning them on and off in the menu, what the server keeps, what the
// service worker shows for a message, and where a tap on it leads. No push service is asked: the browser's
// subscription is made here, and Chrome's own debugging call delivers the message as a service would.
import { spawn, execFileSync } from 'node:child_process';
import { createECDH, randomBytes } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { launch } from './cdp.mjs';
import { stop } from './stop.mjs';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ADDRESS = 'https://fcm.googleapis.com/fcm/send/e2e';

// Runs in the page before its own code.
function fakeSubscriptions(address, p256dh, auth) {
  const bytes = (s) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0)).buffer;
  const kept = () => JSON.parse(localStorage.getItem('e2e.sub') || 'null');
  const made = (s) => ({
    endpoint: s.address, options: { applicationServerKey: bytes(s.key) },
    getKey: (k) => bytes(k === 'auth' ? auth : p256dh),
    unsubscribe: async () => { localStorage.removeItem('e2e.sub'); return true; },
  });
  window.__asked = [];
  PushManager.prototype.getSubscription = async () => { const s = kept(); return s && made(s); };
  PushManager.prototype.subscribe = async (o) => {
    window.__asked.push(o.userVisibleOnly);
    const key = btoa(String.fromCharCode(...new Uint8Array(o.applicationServerKey))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
    const s = { address, key };
    localStorage.setItem('e2e.sub', JSON.stringify(s));
    return made(s);
  };
}

export async function push({ ok, bin, tmp, env, out, work, chrome, freePort, extra }) {
  const home = tmp('lbp-');
  // Without certificates to trust it connects to nobody, whatever a check makes it try.
  const penv = { ...env, LADYBIRD_HOME: home, SSL_CERT_FILE: join(home, 'none.pem') };
  const lb = (...a) => execFileSync(bin('lb'), a, { env: penv, encoding: 'utf8' }).trim();
  const port = await freePort();
  const server = spawn(bin('ladybirdd'), ['--home', home, '--port', String(port)], { env: penv, stdio: 'ignore' });
  extra.push(server);
  let browser;
  try {
    for (let i = 0; i < 400 && !existsSync(join(home, 'server.json')); i++) await sleep(25);
    await sleep(200);
    browser = await launch({ executablePath: chrome, userDataDir: join(work, 'chromep'), port: await freePort() });
    extra.push(browser.proc);
    const token = JSON.parse(readFileSync(join(home, 'server.json'), 'utf8')).token;
    const origin = `http://127.0.0.1:${port}`;
    const mine = createECDH('prime256v1');
    mine.generateKeys();
    const keys = [mine.getPublicKey().toString('base64url'), randomBytes(16).toString('base64url')];
    const grant = (setting) => browser.conn.call('Browser.setPermission', { origin, permission: { name: 'notifications' }, setting });

    const asking = lb('run', '-l', 'build', '--', 'sh', '-c', 'printf "Overwrite it? [y/N] "; read a; echo got $a; sleep 600').split(/\s/)[0];
    lb('run', '-l', 'other', '--', 'sleep', '600');

    async function page(url, lang) {
      const pg = await browser.newPage();
      if (lang) await pg.s.send('Emulation.setUserAgentOverride', { userAgent: 'Mozilla/5.0 (iPhone; test)', acceptLanguage: lang });
      await pg.setViewport({ width: 390, height: 700, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
      pg.errors = [];
      pg.on('pageerror', (e) => pg.errors.push(String(e)));
      await pg.evaluateOnNewDocument(fakeSubscriptions, ADDRESS, ...keys);
      await pg.goto(url);
      await pg.waitForFunction(() => window.__lb?.ready() && window.__lb.panes().length > 0, { timeout: 15000 });
      return pg;
    }
    const menu = (pg) => pg.evaluate(() => {
      const q = (id) => document.getElementById(id);
      return {
        shown: !q('m-push').hidden, on: q('m-push-on').checked, askRow: !q('m-push-ask-row').hidden, ask: q('m-push-ask').checked,
        test: !q('m-push-test').hidden, note: q('m-push-note').textContent, busy: q('m-push-on').disabled,
      };
    });
    const settled = async (pg, want) => {
      let m;
      for (let i = 0; i < 100; i++) { m = await menu(pg); if (!m.busy && want(m)) break; await sleep(50); }
      return m;
    };
    // Opens the menu anew: where its last button is at once, and when the server has answered.
    const opened = (pg) => pg.evaluate(async () => {
      const q = (id) => document.getElementById(id);
      const at = () => Math.round(q('m-fleets').getBoundingClientRect().top);
      if (!q('menu').hidden) q('more').click();
      q('more').click();
      const first = at();
      for (let i = 0; i < 100 && q('m-push-on').disabled; i++) await new Promise((r) => setTimeout(r, 20));
      await new Promise((r) => setTimeout(r, 100));
      return [first, at()];
    });
    const press = (pg, id) => pg.evaluate((i) => document.getElementById(i).click(), id);

    // ---- a guest has none of it, and nothing is asked before the box is ticked ---------------
    await grant('granted');
    const guest = JSON.parse(lb('share', 'create', '--json')).token;
    const g = await page(`${origin}/app/#token=${guest}`);
    await press(g, 'more');
    ok('push: a guest sees nothing of it', !(await menu(g)).shown);
    await g.close();
    const p = await page(`${origin}/app/#token=${token}`);
    const off = await opened(p);
    ok('push: the menu stands still when it opens', off[0] === off[1] && off[0] > 0, JSON.stringify(off));
    let m = await settled(p, (x) => x.note);
    ok('push: off at first', m.shown && !m.on && !m.askRow && !m.test && m.note.startsWith('Off. Alerts would go from your computer, encrypted'), JSON.stringify(m));
    ok('push: nothing was asked for yet', (await p.evaluate(() => window.__asked.length)) === 0 && !existsSync(join(home, 'push.json')));
    ok('push: lb alerts says that it is off', lb('alerts').startsWith('No device gets alerts.'), lb('alerts'));

    // ---- on, with the question, and off ------------------------------------------------------
    await press(p, 'm-push-on');
    m = await settled(p, (x) => x.on);
    ok('push: on', m.on && m.askRow && !m.ask && m.test && /^On\. .* through Google\. They say which pane waits\. Remember this link too, or a tap on an alert asks for it\.$/.test(m.note), JSON.stringify(m));
    ok('push: the browser was told that every message is shown', JSON.stringify(await p.evaluate(() => window.__asked)) === '[true]');
    const dev = JSON.parse(lb('alerts', '--json')).devices[0];
    ok('push: the server has the device', dev.service === 'Google' && dev.details === false && dev.id === 'd1', JSON.stringify(dev));
    ok('push: lb alerts shows where it goes', /^d1 .*Google/m.test(lb('alerts')), lb('alerts'));
    await press(p, 'm-push-ask');
    m = await settled(p, (x) => x.ask);
    await press(p, 'm-remember');
    m = await settled(p, (x) => x.note.endsWith('locked screen.'));
    ok('push: with the question only when asked for', m.ask && m.note.endsWith('and what it asks, also on a locked screen.') && JSON.parse(lb('alerts', '--json')).devices[0].details === true, JSON.stringify(m));
    await p.screenshot({ path: join(out, 'push-menu.png') });
    const on = await opened(p);
    ok('push: also with everything in it', on[0] === on[1] && on[0] > off[0], JSON.stringify([off, on]));

    // ---- what the service worker shows -------------------------------------------------------
    // Not every headless Chrome can show notifications, so what would be shown is written down.
    const regs = [];
    p.s.on('ServiceWorker.workerRegistrationUpdated', (e) => regs.push(...e.registrations));
    await p.s.send('ServiceWorker.enable');
    // A whole Chrome can have a worker of its own in the same list, before or after the page's.
    const ours = () => regs.findLast((r) => r.scopeURL.startsWith(`${origin}/`) && !r.isDeleted);
    for (let i = 0; i < 100 && !ours(); i++) await sleep(50);
    ok('push: the page has its worker', !!ours(), JSON.stringify(regs));
    const { registrationId } = ours();
    const { targetInfos } = await browser.conn.call('Target.getTargets', {});
    const sw = targetInfos.find((t) => t.type === 'service_worker' && t.url.startsWith(origin));
    const { sessionId } = await browser.conn.call('Target.attachToTarget', { targetId: sw.targetId, flatten: true });
    const worker = async (expression) => {
      const r = await browser.conn.call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }, sessionId);
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
      return r.result.value;
    };
    await worker(`self.__shown = []; ServiceWorkerRegistration.prototype.showNotification = async (title, o) => {
      self.__shown.push({ title, body: o.body, tag: o.tag, again: o.renotify, pane: o.data.pane });
    }; 0`);
    const deliver = async (data) => {
      await worker('self.__shown.length = 0');
      await p.s.send('ServiceWorker.deliverPushMessage', { origin, registrationId, data });
      let n = [];
      for (let i = 0; i < 60 && !n.length; i++) { await sleep(50); n = await worker('self.__shown'); }
      return n;
    };
    for (const [what, data, title, body, pane] of [
      ['one pane', { v: 1, lang: 'en', panes: [{ id: asking, name: 'build', agent: 'Claude' }], more: 0 }, `Claude, build (${asking}) waits for you`, '', asking],
      ['its question', { v: 1, lang: 'en', panes: [{ id: asking, ask: 'Overwrite it?' }], more: 0 }, `${asking} waits for you`, 'Overwrite it?', asking],
      ['several', { v: 1, lang: 'en', panes: [{ id: asking, name: 'build' }, { id: 'p9' }], more: 3 }, '5 panes wait for you', `build (${asking})\np9\n3 more`, asking],
      ['Korean', { v: 1, lang: 'ko', panes: [{ id: asking, name: '빌드' }], more: 0 }, `빌드 (${asking}): 답을 기다리고 있습니다`, '', asking],
      ['a test', { v: 1, lang: 'en', test: true }, 'Alerts work', 'You get one here when a pane waits for you.', null],
      ['nonsense', { panes: 'x' }, 'A pane waits for you', '', null],
    ]) {
      const n = await deliver(JSON.stringify(data));
      ok(`push: the alert for ${what}`, n.length === 1 && n[0].title === title && n[0].body === body && n[0].pane === pane && n[0].tag === 'lb-waits' && n[0].again, JSON.stringify(n));
    }
    ok('push: an alert also for what cannot be read', (await deliver('no json'))[0]?.title === 'A pane waits for you');

    // ---- a tap on it -------------------------------------------------------------------------
    await p.evaluate(() => { document.getElementById('sheet').close(); document.getElementById('menu').hidden = true; });
    const closed = await worker(`(async () => {
      const e = new ExtendableEvent('notificationclick');
      let closed = false, done;
      e.notification = { close: () => { closed = true; }, data: { pane: ${JSON.stringify(asking)} } };
      e.waitUntil = (x) => { done = x; };
      self.dispatchEvent(e);
      await done.catch(() => {}); // only a real tap may bring the page to the front
      return closed;
    })()`);
    await p.waitForFunction(() => document.getElementById('sheet').open, { timeout: 5000 }).catch(() => {});
    const after = await p.evaluate(() => ({ open: document.getElementById('sheet').open, panes: window.__lb.panes() }));
    ok('push: a tap leads to the question, and the alert is gone', after.open && closed && after.panes.includes(asking), JSON.stringify(after));
    await p.waitForFunction(() => document.querySelector('#sheet-list li'), { timeout: 5000 }).catch(() => {});
    ok('push: it can be answered there', (await p.evaluate(() => document.getElementById('sheet-list').textContent)).includes('Overwrite it?'));
    await p.screenshot({ path: join(out, 'push-tapped.png') });

    // ---- a page that the tap opens -----------------------------------------------------------
    await p.close();
    const q = await page(`${origin}/app/#pane=${asking}`, 'ko');
    await q.waitForFunction(() => document.getElementById('sheet').open, { timeout: 5000 }).catch(() => {});
    const fresh = await q.evaluate(() => ({ open: document.getElementById('sheet').open, hash: location.hash, panes: window.__lb.panes() }));
    ok('push: a new page opens at the pane and its question', fresh.open && fresh.hash === '' && fresh.panes.includes(asking), JSON.stringify(fresh));
    await q.evaluate(() => document.getElementById('sheet').close());

    // ---- an alert that does not go out, and off ------------------------------------------------
    // The pane has asked since the beginning, and nobody has typed: the server tried to say so by itself.
    let last = null;
    for (let i = 0; i < 300 && !last; i++) { last = JSON.parse(lb('alerts', '--json')).devices[0].last; if (!last) await sleep(100); }
    ok('push: a pane that waits leads to an alert', last?.error?.includes('none.pem'), JSON.stringify(last));
    await press(q, 'more');
    m = await settled(q, (x) => x.on);
    ok('push: still on after a reload, and why the last one did not go out, in Korean', m.on && m.ask && m.note.startsWith('마지막 알림을 보내지 못했습니다: ') && m.note.includes('none.pem'), JSON.stringify(m));
    await press(q, 'm-push-test');
    m = await settled(q, (x) => x.note.startsWith('실패'));
    ok('push: a test that fails says why', m.note.includes('none.pem') && m.on, JSON.stringify(m));
    await q.screenshot({ path: join(out, 'push-ko.png') });
    await press(q, 'm-push-on');
    m = await settled(q, (x) => !x.on);
    const left = await q.evaluate(() => [localStorage.getItem('e2e.sub'), localStorage.getItem('lb.push')]);
    ok('push: off again, here and on the server', !m.on && !m.test && left.every((x) => x === null) && JSON.parse(lb('alerts', '--json')).devices.length === 0, JSON.stringify([m, left]));

    // ---- taken off the list on the computer, and a browser that blocks -------------------------
    await press(q, 'm-push-on');
    await settled(q, (x) => x.on);
    ok('push: lb alerts rm', lb('alerts', 'rm', 'd1').startsWith('d1 gets no more alerts'));
    await q.reload();
    await q.waitForFunction(() => window.__lb?.ready() && localStorage.getItem('lb.push') === null, { timeout: 10000 }).catch(() => {});
    ok('push: the page does not put itself back on the list', JSON.parse(lb('alerts', '--json')).devices.length === 0 && (await q.evaluate(() => localStorage.getItem('e2e.sub'))) === null);
    await grant('denied');
    await press(q, 'more');
    await settled(q, (x) => x.note);
    await press(q, 'm-push-on');
    m = await settled(q, (x) => x.note.includes('차단'));
    ok('push: a browser that blocks alerts is told so', !m.on && m.note.includes('차단'), JSON.stringify(m));
    ok('push: no errors in the pages', q.errors.length === 0 && p.errors.length === 0, JSON.stringify([p.errors, q.errors]));
  } catch (e) {
    ok('push: ran to its end', false, String(e.stack || e));
  } finally {
    await browser?.close();
    await stop(ok, 'the server of the alert checks', server);
  }
}
