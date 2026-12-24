// A small https reverse proxy for v8.mjs, standing in for `tailscale serve`: it ends TLS, keeps
// `Host`, adds the headers such proxies add and passes WebSockets through. On top of that it can
// misbehave on request (`mode`), the way networks and proxies do.
//
//   ok       forward
//   502      answer every request with 502 and cut WebSockets: the server behind is down
//   nows     forward requests, refuse WebSocket upgrades
//   frozen   take connections, answer nothing; what is open stays open and goes silent
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:https';
import { request } from 'node:http';
import { connect } from 'node:net';
import { join } from 'node:path';

export async function startProxy(dir, backend, names) {
  const key = join(dir, 'key.pem'), crt = join(dir, 'crt.pem');
  execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes',
    '-keyout', key, '-out', crt, '-days', '2', '-subj', `/CN=${names[0]}`,
    '-addext', `subjectAltName=${names.map((n) => 'DNS:' + n).join(',')}`], { stdio: 'ignore' });
  // `log` is what a proxy's access log has: the request lines.
  // `strip`: a path this proxy serves the backend under and takes off (`tailscale serve --set-path`).
  const p = { mode: 'ok', backend, strip: '', log: [], heads: [], cookies: 0, rate: 0, pages: {}, sockets: new Set() };
  const inner = (url) => (p.strip && url.startsWith(p.strip + '/') ? url.slice(p.strip.length) : url);
  const forwarded = (req) => ({ ...req.headers, 'x-forwarded-for': '100.64.0.9', 'x-forwarded-proto': 'https',
    'x-forwarded-host': req.headers.host, 'tailscale-user-login': 'owner@example.com' });
  const srv = createServer({ key: readFileSync(key), cert: readFileSync(crt) }, (req, res) => {
    p.log.push(`${req.method} https://${req.headers.host}${req.url}`);
    if (req.headers.cookie) p.cookies++;
    if (p.mode === 'frozen') return;
    if (p.mode === '502') { res.writeHead(502, { 'content-type': 'text/html' }).end('<h1>502 Bad Gateway</h1>'); return; }
    const own = p.pages[req.headers.host + req.url];
    if (own) { res.writeHead(200, { 'content-type': 'text/html' }).end(own); return; }
    const up = request({ host: '127.0.0.1', port: p.backend, path: inner(req.url), method: req.method, headers: forwarded(req) }, (r) => {
      if (r.headers['set-cookie']) p.cookies++;
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    up.on('error', () => { if (!res.headersSent) res.writeHead(502); res.end(); });
    req.pipe(up);
  });
  srv.on('upgrade', (req, sock, head) => {
    p.log.push(`UPGRADE https://${req.headers.host}${req.url}`);
    sock.on('error', () => {});
    if (p.mode === 'frozen') return;
    if (p.mode === '502' || p.mode === 'nows') { sock.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n'); return; }
    const up = connect(p.backend, '127.0.0.1', () => {
      const h = Object.entries(forwarded(req)).map(([k, v]) => `${k}: ${v}`).join('\r\n');
      up.write(`${req.method} ${inner(req.url)} HTTP/1.1\r\n${h}\r\n\r\n`);
      if (head.length) up.write(head);
    });
    up.on('error', () => sock.destroy());
    const pair = { sock, up, dead: false };
    p.sockets.add(pair);
    sock.on('data', (d) => { if (!pair.dead) up.write(d); });
    // `rate` bytes a second towards the browser, for all of the connection.
    up.on('data', (d) => {
      if (pair.dead) return;
      sock.write(d);
      if (p.rate) { up.pause(); setTimeout(() => up.resume(), (d.length / p.rate) * 1000); }
    });
    const done = () => { p.sockets.delete(pair); if (!pair.dead) { sock.destroy(); up.destroy(); } };
    sock.on('close', done);
    up.on('close', done);
  });
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  p.port = srv.address().port;
  // Every open WebSocket goes silent without being closed: what a phone's sleep leaves behind.
  p.freeze = () => { for (const s of p.sockets) s.dead = true; };
  p.cut = () => { for (const s of p.sockets) { s.sock.destroy(); s.up.destroy(); } };
  p.close = () => { p.cut(); srv.closeAllConnections(); srv.close(); };
  return p;
}
