// Ladybird web client service worker: the offline app shell. See docs/web.md.
// It caches only the fixed static files below. Terminal data never passes through here: the
// WebSocket is not a fetch, and every other request (including anything not in SHELL) goes to
// the network untouched. Network first, so a new ladybirdd's client is picked up at once;
// the cache answers only when the server can't be reached.
const CACHE = 'lb-shell-v1';
const SHELL = ['/app/', '/app/app.js', '/app/app.css', '/app/lb_web.js', '/app/lb_web_bg.wasm',
  '/app/icon.svg', '/app/icon-192.png', '/app/icon-512.png', '/app/manifest.json'];

self.addEventListener('install', (e) => {
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (e) => {
  e.waitUntil(caches.keys()
    .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
    .then(() => self.clients.claim()));
});

self.addEventListener('fetch', (e) => {
  const req = e.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  // `/app` and `/app/index.html` are the same page as `/app/`.
  const path = url.pathname === '/app' || url.pathname === '/app/index.html' ? '/app/' : url.pathname;
  if (!SHELL.includes(path) || url.search) return;
  e.respondWith((async () => {
    const cache = await caches.open(CACHE);
    try {
      // By path, not by `req`: a navigation request can't be re-issued with options.
      const res = await fetch(path, { cache: 'no-store', credentials: 'omit' });
      if (res.ok && res.type === 'basic') cache.put(path, res.clone());
      return res;
    } catch (err) {
      const hit = await cache.match(path);
      if (hit) return hit;
      throw err;
    }
  })());
});
