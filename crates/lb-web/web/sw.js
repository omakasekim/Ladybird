// Ladybird web client service worker: the offline app shell. See docs/web.md.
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
