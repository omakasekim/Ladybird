// Ladybird web client service worker: the offline app shell, and the alerts of a device whose owner has
// turned them on. See docs/web.md.
// It caches only the fixed static files below. Terminal data never passes through here: the
// WebSocket is not a fetch, and every other request (including anything not in SHELL) goes to
// the network untouched. Network first, so a new ladybirdd's client is picked up at once; the
// cache answers when the server can't be reached: no network, a proxy that says 502, or a link so
// bad that the page has not come after SLOW ms.
//
// Behind a reverse proxy the client may live under a path (`/ladybird/app/`), next to other apps
// and even another Ladybird on the same origin: BASE is where this file is, and only caches with
// that name are this worker's to delete.
const BASE = new URL('./', self.location).pathname;
const AT = BASE === '/app/' ? '' : '@' + BASE;
const CACHE = 'lb-shell-v3' + AT;
const own = (k) => /^lb-shell-v\d+/.test(k) && k.replace(/^lb-shell-v\d+/, '') === AT;
const SLOW = 4000;
const SHELL = ['', 'app.js', 'app.css', 'lb_web.js', 'lb_web_bg.wasm',
  'icon.svg', 'icon-192.png', 'icon-512.png', 'manifest.json'].map((f) => BASE + f);

self.addEventListener('install', (e) => {
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (e) => {
  e.waitUntil(caches.keys()
    .then((keys) => Promise.all(keys.filter((k) => own(k) && k !== CACHE).map((k) => caches.delete(k))))
    .then(() => self.clients.claim()));
});

self.addEventListener('fetch', (e) => {
  const req = e.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  const path = url.pathname === BASE + 'index.html' ? BASE : url.pathname;
  if (!SHELL.includes(path) || url.search) return;
  const nav = req.mode === 'navigate';
  e.respondWith(answer(path, nav, nav ? e.resultingClientId : e.clientId));
});

// Pages that came from the cache take their other files from it too: one version, and no waiting.
const cached = new Set();

async function answer(path, nav, client) {
  const cache = await caches.open(CACHE);
  const hit = async () => {
    const h = await cache.match(path);
    if (h && nav) cached.add(client);
    return h;
  };
  if (!nav && cached.has(client)) {
    const h = await hit();
    if (h) return h;
  }
  let gaveUp = false;
  // By path, not by the request: a navigation request can't be re-issued with options.
  const net = fetch(path, { cache: 'no-store' }).then((res) => {
    if (!gaveUp && res.ok && res.type === 'basic' && !res.redirected) cache.put(path, res.clone());
    return res;
  });
  let res;
  try {
    res = await (nav ? Promise.race([net, new Promise((r) => setTimeout(r, SLOW))]) : net);
  } catch (err) {
    const h = await hit();
    if (h) return h;
    throw err;
  }
  if (res && res.status < 500) return res;
  const h = await hit();
  if (!h) return res || net;
  gaveUp = true;
  net.catch(() => { /* answered from the cache */ });
  return h;
}

// ------------------------------------------------------------------ alerts

// What comes here was encrypted by the owner's own server (lb-server push), so it says what that server knows:
// { v, lang, panes: [{ id, name?, agent?, ask? }], more } or { v, lang, test: true }.
const TAG = 'lb-waits'; // as in app.js
const TEXTS = {
  en: {
    test: ['Alerts work', 'You get one here when a pane waits for you.'],
    one: (who) => `${who} waits for you`, many: (n) => `${n} panes wait for you`, more: (n) => `${n} more`, some: 'A pane waits for you',
  },
  ko: {
    test: ['알림이 켜져 있습니다', '패널이 답을 기다리면 여기로 알려 드립니다.'],
    one: (who) => `${who}: 답을 기다리고 있습니다`, many: (n) => `패널 ${n}개가 답을 기다립니다`, more: (n) => `외 ${n}개`, some: '패널이 답을 기다립니다',
  },
};

function words(m) {
  const t = TEXTS[m?.lang] ?? (/^ko\b/i.test(self.navigator.language || '') ? TEXTS.ko : TEXTS.en);
  if (m?.test) return { title: t.test[0], body: t.test[1] };
  const panes = Array.isArray(m?.panes) ? m.panes : [];
  // A browser wants to see something for every message, also for one that makes no sense.
  if (!panes.length) return { title: t.some, body: '' };
  const who = (p) => [p.agent, p.name ? `${p.name} (${p.id})` : p.id].filter(Boolean).join(', ');
  const more = Number(m.more) || 0;
  if (panes.length === 1 && !more) return { title: t.one(who(panes[0])), body: panes[0].ask ?? '' };
  const lines = panes.map((p) => who(p) + (p.ask ? `: ${p.ask}` : ''));
  if (more) lines.push(t.more(more));
  return { title: t.many(panes.length + more), body: lines.join('\n') };
}

self.addEventListener('push', (e) => {
  let m = null;
  try { m = e.data?.json(); } catch { /* shown as "a pane waits" */ }
  const { title, body } = words(m);
  const pane = /^p\d+$/.test(m?.panes?.[0]?.id) ? m.panes[0].id : null;
  e.waitUntil(self.registration.showNotification(title, {
    body, tag: TAG, renotify: true, icon: 'icon-192.png', lang: m?.lang, data: { pane },
  }));
});

self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  e.waitUntil(goTo(e.notification.data?.pane));
});

// The page that is there, or a new one.
async function goTo(pane) {
  const all = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const mine = all.find((c) => new URL(c.url).pathname === BASE);
  if (!mine) return self.clients.openWindow(BASE + (pane ? '#pane=' + pane : ''));
  if (pane) mine.postMessage({ lbPane: pane });
  return mine.focus();
}
