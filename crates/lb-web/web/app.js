// Ladybird web client. No dependencies, no build step: this file, lb_web.js (wasm-bindgen
// glue) and lb_web_bg.wasm (VT parser + grid, crates/lb-web). See docs/web.md.
import init, { WebTerm, encode_key, paste_bytes, ctrl_byte, mouse_report, alt_scroll } from './lb_web.js';

const $ = (id) => document.getElementById(id);
const IS_MAC = /Mac|iPhone|iPad|iPod/.test(navigator.platform || navigator.userAgent);
const TOUCH = matchMedia('(pointer: coarse)').matches;
const FAMILY = 'ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, "DejaVu Sans Mono", ' +
  '"Noto Sans Mono", "Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans CJK KR", monospace';
const BASE_PX = TOUCH ? 12 : 13;
const MIN_PX = 8;
const LINE = 1.22;
const SCROLLBACK = 5000;
const NARROW = 640;
const PAD = 4; // css px around the grid (app.css .pane canvas margin)

// Flags and colour encoding: crates/lb-web/src/emu.rs.
const F = { BOLD: 1, DIM: 2, ITALIC: 4, UL: 8, DUL: 16, CURL: 32, DOT: 64, DASH: 128, INV: 256,
  HID: 512, STRIKE: 1024, WIDE: 2048, SPACER: 4096, LSPACER: 8192, EXTRA: 16384 };
const ANY_UL = F.UL | F.DUL | F.CURL | F.DOT | F.DASH;
const M = { APP_CURSOR: 16, BRACKETED: 64, ALT: 256, ALT_SCROLL: 16384, MOUSE: 1024 | 2048 | 4096,
  MOTION: 4096, PIXELS: 32768 };
// Mouse buttons and actions: crates/lb-web/src/mouse.rs.
const MB = { LEFT: 0, MIDDLE: 1, RIGHT: 2, NONE: 3, UP: 4, DOWN: 5, WLEFT: 6, WRIGHT: 7, BACK: 8, FWD: 9 };
const MA = { PRESS: 0, RELEASE: 1, MOVE: 2 };
const ZOOM_MIN = 0.5, ZOOM_MAX = 3;
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
// Where this page is: `/app/`, or `/some/path/app/` behind a reverse proxy. Two Ladybirds may share
// an origin that way: each keeps its own link and settings.
const BASE = new URL('./', location.href).pathname;
const PREFIX = BASE.replace(/\/app\/$/, '');
const at = (k) => (BASE === '/app/' ? k : `${k}@${BASE}`);
const store = (k, v) => { try { if (v === null) localStorage.removeItem(at(k)); else localStorage.setItem(at(k), v); } catch { /* private mode */ } };
const load = (k) => { try { return localStorage.getItem(at(k)); } catch { return null; } };
// The same for this tab only.
const tabStore = (k, v) => { if (v === null) sessionStorage.removeItem(at(k)); else sessionStorage.setItem(at(k), v); };
const tabLoad = (k) => sessionStorage.getItem(at(k));

const THEMES = {
  dark: { background: '#141518', foreground: '#d8dade', cursor: '#e5484d', selection: '#2c3039',
    ansi: ['#1c1d21', '#e5484d', '#5fb36f', '#e0a43a', '#5b8def', '#b07cd8', '#4fb3b8', '#c9ccd2',
      '#5c616b', '#f2686c', '#7ccb8a', '#f0bd5e', '#7fa6f5', '#c79ae4', '#6fcbd0', '#f1f2f4'],
    ui: { accent: '#e5484d', sidebar: '#111215', border: '#26282d', muted: '#8b9099',
      working: '#9aa1ad', waiting: '#e0a43a', done: '#4fa864', failed: '#e5484d' }, appearance: 'dark' },
  light: { background: '#fbfbfa', foreground: '#1f2227', cursor: '#d6343a', selection: '#dde2ea',
    ansi: ['#1f2227', '#c9302f', '#2f8a45', '#a86b08', '#2f63c9', '#8a4fb8', '#1f8a90', '#e4e5e7',
      '#6b7079', '#e0484b', '#3fa258', '#c4840e', '#4a7de0', '#a167cc', '#2aa1a8', '#f6f6f5'],
    ui: { accent: '#d6343a', sidebar: '#f3f3f1', border: '#e2e2df', muted: '#6b7079',
      working: '#7b828c', waiting: '#b87809', done: '#2f8a45', failed: '#d6343a' }, appearance: 'light' },
};

// ------------------------------------------------------------------ words

// English is the key. Elements in index.html name theirs with data-t (text), data-tt (title) and
// data-tl (aria-label); the language is the browser's, or the owner's `locale` setting.
const KO = {
  'Connected': '연결됨', 'Connecting': '연결 중', 'Connecting…': '연결 중…', 'Reconnecting': '다시 연결 중',
  'Reconnecting…': '다시 연결 중…', 'Reconnecting in {0} s': '{0}초 후 다시 연결', 'Retry now': '지금 다시 시도',
  'Connection lost. Reconnecting.': '연결이 끊겼습니다. 다시 연결합니다.', 'Connected again.': '다시 연결되었습니다.',
  'The proxy blocks WebSockets': '프록시가 WebSocket을 막고 있음',
  'Not connected: what you type is not sent.': '연결되지 않아 입력한 내용이 전송되지 않습니다.',
  'Could not open a connection.': '연결을 열 수 없습니다.',
  'The link was refused: it is wrong, has expired or was revoked.': '링크가 거부되었습니다. 잘못되었거나 만료 또는 취소된 링크입니다.',
  'The server does not allow the name {0}. On that computer, run: lb share host add {1}': '서버가 {0} 이름을 허용하지 않습니다. 해당 컴퓨터에서 실행하세요: lb share host add {1}',
  'Paste a share link or token.': '공유 링크나 토큰을 붙여넣으세요.', 'Share link or token': '공유 링크 또는 토큰',
  'That does not look like a Ladybird token.': 'Ladybird 토큰이 아닌 것 같습니다.',
  'Remember on this device': '이 기기에 저장', 'Remember this link on this device': '이 링크를 이 기기에 저장', 'Connect': '연결',
  'Session': '세션', 'Sessions, tabs and panes': '세션, 탭, 패널', 'Nothing shared here.': '공유된 내용이 없습니다.', 'Not available': '사용할 수 없음',
  'view only': '보기 전용', 'guest': '게스트', 'Fit': '맞춤', 'Copy': '복사', 'Copied': '복사됨', 'Settings': '설정', 'Paste': '붙여넣기',
  'Resize the shared pane to this screen': '공유 패널을 이 화면 크기에 맞추기',
  'Panes follow this window. The desktop app may change them back.': '패널이 이 창 크기를 따릅니다. 데스크톱 앱이 되돌릴 수 있습니다.',
  'Copy the selection, or the visible screen': '선택 영역 또는 보이는 화면 복사',
  'Copy needs https or localhost': '복사하려면 https 또는 localhost가 필요합니다',
  'Paste needs https or localhost, and your permission': '붙여넣으려면 https 또는 localhost와 권한이 필요합니다',
  'Copied from a program': '프로그램에서 복사됨',
  'A program wants to copy {0} characters to your clipboard.': '프로그램이 클립보드에 {0}자를 복사하려고 합니다.',
  'Always this session': '이 세션에서 항상', 'Ignore': '무시', 'Clipboard from programs': '프로그램의 클립보드 쓰기',
  'Ask': '묻기', 'Allow': '허용', 'Block': '차단', 'Text size': '글자 크기', 'Smaller': '작게', 'Larger': '크게', 'Reset': '초기화',
  'Announce output to screen readers': '스크린 리더로 출력 읽기', 'Install app': '앱 설치',
  'To install: Share, then Add to Home Screen.': '설치: 공유 버튼을 누른 다음 홈 화면에 추가를 선택하세요.',
  'Go to the terminal': '터미널로 이동', 'Terminal input': '터미널 입력', 'Terminal keys': '터미널 키', 'More keys': '키 더 보기',
  'Everything you type goes to the terminal, Tab too. Ctrl+Shift+F6 leaves it.': '입력한 모든 키(Tab 포함)가 터미널로 전달됩니다. Ctrl+Shift+F6을 누르면 벗어납니다.',
  'left': '왼쪽', 'right': '오른쪽', 'up': '위', 'down': '아래', 'Back to live output': '최신 출력으로', 'Selection': '선택 영역',
  'Open link': '링크 열기', 'Close': '닫기', '{0} lines of output': '출력 {0}줄',
  '{0} waiting': '{0}개 대기', 'Panes that wait for you: {0}': '답을 기다리는 패널: {0}개', 'Waiting for you': '답을 기다리는 패널',
  'Nothing waits for you.': '기다리는 패널이 없습니다.', 'Show': '보기', 'Send': '보내기', 'Your answer': '답변', 'Password': '비밀번호',
  'Answer for {0}': '{0}에 보낼 답변', 'It rang the bell.': '벨이 울렸습니다.', 'Sent to {0}.': '{0}에 보냈습니다.',
  'View only: this link cannot answer.': '보기 전용 링크로는 답할 수 없습니다.',
  'Not sent: {0} does not ask that just now.': '보내지 않았습니다. {0}의 질문이 바뀌었거나 끝났거나, 화면이 바뀌는 중입니다.', 'Not sent: {0}': '보내지 않았습니다: {0}',
  'Not sent: this has just changed. Press again if you mean it.': '보내지 않았습니다. 방금 내용이 바뀌었습니다. 맞으면 다시 누르세요.',
  'It waits, but its screen is still changing.': '답을 기다리지만 화면이 아직 바뀌고 있습니다.',
  'Its pane is too low to show all of the question. Make it higher, or answer there.': '패널이 낮아서 질문이 다 보이지 않습니다. 패널을 높이거나 패널에서 답하세요.',
  'It has its answer. If it goes on waiting, answer in the pane.': '답을 받았습니다. 계속 기다리면 패널에서 답하세요.',
  'Yes': '예', 'No': '아니요', 'Press Enter': 'Enter 누르기', 'Type an answer first.': '먼저 답을 입력하세요.',
  'Go to the start of the text': '글의 처음으로', 'Open the pane': '패널 열기',
  'Not all of it is here: the text goes on above the screen, and the question may begin there.': '전부 보이지 않습니다. 화면 위로 글이 이어지고, 질문이 거기서 시작될 수 있습니다.',
  'Not all of it is here: the agent left out some of the text. Unfold it in the pane.': '전부 보이지 않습니다. 에이전트가 글의 일부를 접어 두었습니다. 창에서 펼쳐 보세요.',
  'Answer in the pane: nobody can tell from here which button is chosen.': '창에서 답하세요. 어느 버튼이 선택되어 있는지 여기서는 알 수 없습니다.',
  'Not all of it is here: the text is too long.': '전부 보이지 않습니다. 글이 너무 깁니다.',
  'Ladybird does not know these choices. Enter takes the marked one.': 'Ladybird가 알지 못하는 선택지입니다. Enter를 누르면 표시된 항목이 선택됩니다.',
  'Alert this device when a pane waits': '패널이 답을 기다리면 이 기기에 알림', 'Show the question in the alert': '알림에 질문 표시',
  'Send a test alert': '시험 알림 보내기',
  'Off. Alerts would go from your computer, encrypted, through the service of this browser\'s maker (Apple, Google, Mozilla or Microsoft). They say which pane waits.':
    '꺼짐. 켜면 알림이 컴퓨터에서 암호화되어 이 브라우저 제조사(Apple, Google, Mozilla, Microsoft)의 서비스를 거쳐 옵니다. 어느 패널이 기다리는지 알려 줍니다.',
  'On. Alerts go from your computer, encrypted, through {0}. They say which pane waits.': '켜짐. 알림은 컴퓨터에서 암호화되어 {0}의 서비스를 거쳐 옵니다. 어느 패널이 기다리는지 알려 줍니다.',
  'On. Alerts go from your computer, encrypted, through {0}. They say which pane waits and what it asks, also on a locked screen.':
    '켜짐. 알림은 컴퓨터에서 암호화되어 {0}의 서비스를 거쳐 옵니다. 어느 패널이 무엇을 묻는지 잠금 화면에도 표시됩니다.',
  'Remember this link too, or a tap on an alert asks for it.': '이 링크도 저장하세요. 저장하지 않으면 알림을 누를 때 링크를 묻습니다.',
  'The last alert did not go out: {0}': '마지막 알림을 보내지 못했습니다: {0}', 'The test alert is on its way.': '시험 알림을 보냈습니다.',
  'This browser blocks alerts from this page. Allow them in its settings first.': '이 브라우저가 이 페이지의 알림을 차단합니다. 먼저 브라우저 설정에서 허용하세요.',
  'This did not work: {0}': '실패했습니다: {0}', 'One moment…': '잠시만요…',
  'Alerts need the installed app: Share, then Add to Home Screen.': '알림을 받으려면 앱을 설치해야 합니다. 공유 버튼을 누른 다음 홈 화면에 추가를 선택하세요.',
  'Agent fleets': '에이전트 플릿', 'No fleets.': '플릿이 없습니다.', 'check {0}': '검사 {0}', 'merged': '병합됨', 'chosen': '선택됨', 'cleaned': '정리됨',
  'queued': '대기열', 'starting': '시작 중', 'running': '실행 중', 'checking': '검사 중', 'finished': '끝남', 'timed out': '시간 초과',
  'stopped': '중지됨', 'interrupted': '중단됨', 'passed': '통과',
  '{0} s': '{0}초', '{0} min': '{0}분', '{0} h': '{0}시간', '{0} d': '{0}일',
  'working': '작업 중', 'waiting': '대기 중', 'done': '완료', 'failed': '실패',
};
let lang = 'en';
function tr(s, ...a) {
  const w = (lang === 'ko' && KO[s]) || s;
  return a.length ? w.replace(/\{(\d)\}/g, (_, i) => String(a[i])) : w;
}
function setLang(l) {
  lang = l;
  document.documentElement.lang = l;
  for (const e of document.querySelectorAll('[data-t]')) e.textContent = tr(e.dataset.t);
  for (const e of document.querySelectorAll('[data-tt]')) e.title = tr(e.dataset.tt);
  for (const e of document.querySelectorAll('[data-tl]')) e.setAttribute('aria-label', tr(e.dataset.tl));
}
const browserLang = () => (/^ko\b/i.test(navigator.language || '') ? 'ko' : 'en');

// ------------------------------------------------------------------ state

const S = {
  token: null, ws: null, opened: false, retry: null,
  role: 'owner', label: null, model: null, session: null, tab: null, focus: null,
  views: new Map(), // pane number -> View
  theme: null, palette: null, fit: false, ctrl: false, alt: false,
  nextId: 1, pending: new Map(),
  attempt: 0, retryAt: 0, since: 0, guard: null, blocked: 0, toldOffline: false,
  speak: load('lb.speak') !== '0', alerted: null,
  zoom: clamp(Number(load('lb.zoom')) || 1, ZOOM_MIN, ZOOM_MAX), moreKeys: false,
};

const hexRgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
const rgbHex = (r, g, b) => '#' + [r, g, b].map((v) => Math.round(v).toString(16).padStart(2, '0')).join('');
const num = (id) => Number(String(id).replace(/^p/, '')) >>> 0;

function basePalette(t) {
  const p = t.ansi.slice(0, 16);
  const lv = [0, 95, 135, 175, 215, 255];
  for (let i = 0; i < 216; i++) p.push(rgbHex(lv[Math.floor(i / 36)], lv[Math.floor(i / 6) % 6], lv[i % 6]));
  for (let i = 0; i < 24; i++) { const v = 8 + 10 * i; p.push(rgbHex(v, v, v)); }
  p.push(t.foreground, t.background, t.cursor); // 256 fg, 257 bg, 258 cursor
  return p;
}

function applyTheme(t) {
  S.theme = t;
  S.palette = basePalette(t);
  const r = document.documentElement.style;
  const set = (k, v) => r.setProperty(k, v);
  set('--bg', t.background); set('--fg', t.foreground); set('--sel', t.selection);
  set('--accent', t.ui.accent); set('--border', t.ui.border); set('--muted', t.ui.muted);
  set('--bar', t.ui.sidebar); set('--working', t.ui.working); set('--waiting', t.ui.waiting);
  set('--done', t.ui.done); set('--failed', t.ui.failed);
  r.colorScheme = t.appearance === 'light' ? 'light' : 'dark';
  document.querySelector('meta[name=theme-color]')?.setAttribute('content', t.ui.sidebar);
  for (const v of S.views.values()) { v.pal = null; v.term?.touch_all(); v.schedule(); }
}

// ------------------------------------------------------------------ connection

function readToken() {
  const h = new URLSearchParams(location.hash.slice(1));
  const t = h.get('token'), pane = h.get('pane');
  // An alert was tapped (sw.js): its pane, and its question once it is known.
  if (!t && /^p\d+$/.test(pane)) {
    S.alerted = pane;
    tabStore('lb.pane', pane);
    history.replaceState(null, '', location.pathname + location.search);
  }
  if (t) {
    tabStore('lb.token', t);
    if (pane) tabStore('lb.pane', pane);
    // Keep the token out of history, bookmarks and screenshots of the address bar.
    history.replaceState(null, '', location.pathname + location.search);
  }
  // A token remembered on this device (opt-in, menu) for the home-screen app.
  return t || tabLoad('lb.token') || load('lb.token');
}

const validToken = (t) => typeof t === 'string' && /^[A-Za-z0-9_-]{16,200}$/.test(t);

function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    if (!S.ws || S.ws.readyState !== 1) { reject(new Error('offline')); return; }
    const id = S.nextId++;
    S.pending.set(id, { resolve, reject });
    S.ws.send(JSON.stringify({ id, method, params }));
  });
}

function sendInput(view, bytes, keepView) {
  if (!bytes || !bytes.length || !canType(view)) return;
  if (!S.ws || S.ws.readyState !== 1) {
    // Never kept for later: by then the screen may ask something else.
    if (!S.toldOffline) { S.toldOffline = true; toast(tr('Not connected: what you type is not sent.')); }
    return;
  }
  const n = view.num;
  // Large pastes go out in 64 KiB frames.
  for (let off = 0; off < bytes.length; off += 65536) {
    const part = bytes.subarray(off, Math.min(bytes.length, off + 65536));
    const f = new Uint8Array(5 + part.length);
    f[0] = 2; f[1] = n & 255; f[2] = (n >>> 8) & 255; f[3] = (n >>> 16) & 255; f[4] = (n >>> 24) & 255;
    f.set(part, 5);
    S.ws.send(f);
  }
  if (!keepView && view.term && view.term.display_offset() > 0) { view.term.scroll_to_bottom(); view.schedule(); updateTail(); }
}
const enc = new TextEncoder();
const sendText = (view, s) => { if (view) view.typed = (view.typed + s).slice(-200); sendInput(view, enc.encode(s)); };
const canType = (view) => !!view && S.role !== 'viewer' && view.live;

const CONNECT_MS = 12000;
// Output on its way to us per pane. Small, so that on a slow link ctrl+c is not behind megabytes.
const FLOW_WINDOW = 128 * 1024;

function connect() {
  clearTimeout(S.retry);
  S.retry = null;
  setConn('wait');
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  let ws;
  try {
    ws = new WebSocket(`${proto}//${location.host}${PREFIX}/ws`, ['ladybird', 'lb.token.' + S.token]);
  } catch (e) { showLogin(tr('Could not open a connection.')); return; }
  ws.binaryType = 'arraybuffer';
  S.ws = ws; S.opened = false; S.since = Date.now();
  ws.onopen = () => onOpen(ws).catch((e) => { if (ws === S.ws && S.opened) toast(String(e.message || e)); });
  ws.onmessage = (e) => onMessage(e.data);
  ws.onclose = () => onClose(ws);
  // An address that answers nothing (no network yet, the computer sleeps) would say
  // "connecting" for minutes.
  clearTimeout(S.guard);
  S.guard = setTimeout(() => { if (ws === S.ws && ws.readyState === 0) lost(ws); }, CONNECT_MS);
}

// Give up on a socket now. A dead link never answers the closing handshake, so the browser's own
// close event would come minutes later.
function drop(ws) {
  ws.onopen = ws.onmessage = ws.onclose = null;
  try { ws.close(); } catch { /* closed */ }
}
function lost(ws) { drop(ws); onClose(ws); }

async function onOpen(ws) {
  if (ws !== S.ws) return;
  clearTimeout(S.guard);
  const again = S.attempt > 0;
  S.opened = true; S.attempt = 0; S.blocked = 0; S.toldOffline = false;
  lastRx = Date.now();
  setConn('ok');
  if (again) say(tr('Connected again.'));
  $('login').hidden = true; $('bar').hidden = false;
  // Sent together: one round trip on a slow link instead of three.
  const [, , info] = await Promise.all([
    call('conn.binary', { deflate: true }), call('conn.flow', { window: FLOW_WINDOW, lines: SCROLLBACK }), call('server.info')]);
  S.role = info.role || 'owner';
  S.label = info.label || null;
  call('presence.set', { name: load('lb.name') || 'web' }).catch(() => {});
  const kinds = ['state.changed', 'pane.status', 'pane.title', 'pane.exited', 'pane.attention', 'config.changed'];
  // Program clipboard writes (OSC 52) are offered to the owner only; the server never sends
  // them to share guests either (share.rs scoped_event).
  // The same goes for the fleets.
  if (S.role === 'owner') kinds.push('clipboard', 'fleet.changed');
  if (S.role === 'owner') loadTheme();
  const [, st] = await Promise.all([call('events.subscribe', { kinds }), call('state.get')]);
  updateChrome();
  for (const v of S.views.values()) v.attached = false;
  applyState(st);
  pushCheck().catch(() => {});
  clearAlerts().catch(() => {});
  sheetSoon(0);
  if (!TOUCH && (document.activeElement === document.body || !document.activeElement)) focusInput();
}

async function onClose(ws) {
  if (ws !== S.ws) return;
  clearTimeout(S.guard);
  const was = S.opened;
  S.opened = false;
  for (const p of S.pending.values()) p.reject(new Error('disconnected'));
  S.pending.clear();
  setConn('bad');
  if (was) say(tr('Connection lost. Reconnecting.'));
  for (const v of S.views.values()) { v.attached = false; v.attaching = false; }
  // A refused handshake and an unreachable server look the same to a WebSocket.
  if (!was) {
    const a = await askServer();
    if (ws !== S.ws) return;
    if (a === 'refused') {
      if (load('lb.token') === S.token) store('lb.token', null);
      tabStore('lb.token', null);
      showLogin(tr('The link was refused: it is wrong, has expired or was revoked.'));
      return;
    }
    if (a === 'host') {
      showLogin(tr('The server does not allow the name {0}. On that computer, run: lb share host add {1}', location.host, location.host + PREFIX));
      return;
    }
    S.blocked = a === 'ok' ? S.blocked + 1 : 0;
  }
  // Exponential backoff with jitter: 0.5 s, 1 s, 2 s ... 15 s; a minute while nobody looks.
  const base = Math.min(15000, 500 * 2 ** Math.min(S.attempt++, 5));
  const delay = (document.hidden && S.attempt > 3 ? 60000 : base) * (0.85 + Math.random() * 0.3);
  S.retryAt = Date.now() + delay;
  S.retry = setTimeout(connect, delay);
  showReconnect();
}

// What does the server say to this token over plain HTTP? Only its own words count: a proxy in
// front answers 502 while the server restarts, or 401 for reasons of its own, and neither means
// that the token is bad.
async function askServer() {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), 8000);
  try {
    // Not a cached shell file, so the service worker lets it through.
    const r = await fetch(PREFIX + '/ws', { cache: 'no-store', redirect: 'manual', signal: ctl.signal,
      headers: { Authorization: 'Bearer ' + S.token } });
    const text = (await r.text()).slice(0, 200);
    if (r.status === 401 && text.includes('"unauthorized"')) return 'refused';
    if (r.status === 403 && text.startsWith('forbidden host')) return 'host';
    if (r.status === 400 && text.startsWith('websocket upgrade')) return 'ok';
  } catch { /* unreachable */ } finally { clearTimeout(timer); }
  return 'down';
}

// A phone that slept, a laptop lid, another wifi: the socket still looks open, but nothing comes
// through it and nothing says so. Ask, and give the answer a few seconds.
let lastRx = 0, probing = null, patience = 1;
function probe(ms) {
  const ws = S.ws;
  if (!ws || !S.opened || probing === ws) return;
  probing = ws;
  const sent = Date.now();
  call('conn.binary').catch(() => {});
  // A snapshot on a slow link arrives as one piece: silence is no proof while one is coming, and
  // after a wrong guess the next one waits longer.
  const coming = [...S.views.values()].some((v) => v.attaching);
  setTimeout(() => {
    if (probing === ws) probing = null;
    if (ws !== S.ws || !S.opened) return;
    if (lastRx >= sent) { patience = 1; return; }
    patience = Math.min(8, patience * 2);
    lost(ws);
  }, Math.max(ms * patience, coming ? 30000 : 0));
}

// The page is looked at again, or the network is back.
function wake() {
  if (!S.token || !$('login').hidden) return;
  S.attempt = 0;
  if (S.retry) { connect(); return; }
  const ws = S.ws;
  if (!ws) return;
  if (ws.readyState === 0 && Date.now() - S.since > 3000) { drop(ws); connect(); } else probe(4000);
}
window.addEventListener('online', wake);
window.addEventListener('pageshow', (e) => { if (e.persisted) wake(); });
document.addEventListener('resume', wake);
document.addEventListener('visibilitychange', () => { if (!document.hidden) wake(); });
// A laptop that wakes up fires none of these: the clock jumped. Otherwise ask after 25 quiet
// seconds, which also keeps a proxy from closing an idle connection.
let lastTick = Date.now();
setInterval(() => {
  const now = Date.now(), gap = now - lastTick;
  lastTick = now;
  if (gap > 20000 && !document.hidden) wake();
  else if (S.opened && now - lastRx > 25000) probe(12000);
}, 5000);

// The "reconnecting" pill: counts down to the next attempt; a click retries now.
let pillTimer = null;
function showReconnect() {
  const p = $('reconn');
  clearInterval(pillTimer);
  const tick = () => {
    if (!S.token || !$('login').hidden) { p.hidden = true; clearInterval(pillTimer); return; }
    const s = S.retry ? Math.max(0, Math.ceil((S.retryAt - Date.now()) / 1000)) : 0;
    p.textContent = S.blocked >= 3 ? tr('The proxy blocks WebSockets') : s > 0 ? tr('Reconnecting in {0} s', s) : tr('Reconnecting…');
    p.hidden = false;
  };
  tick();
  pillTimer = setInterval(tick, 500);
}

// Tell the server how much of a pane's output has been taken in (conn.flow).
function ack(v, n) {
  v.unacked += n;
  if (v.unacked < FLOW_WINDOW / 4 || !S.ws || S.ws.readyState !== 1) return;
  const f = new DataView(new ArrayBuffer(9));
  f.setUint8(0, 5); f.setUint32(1, v.num, true); f.setUint32(5, v.unacked, true);
  v.unacked = 0;
  S.ws.send(f.buffer);
}

function onMessage(data) {
  lastRx = Date.now();
  if (typeof data === 'string') {
    let m;
    try { m = JSON.parse(data); } catch { return; }
    if (m.event) { onEvent(m.event, m.data || {}); return; }
    const p = S.pending.get(m.id);
    if (!p) return;
    S.pending.delete(m.id);
    if (m.error) p.reject(Object.assign(new Error(m.error.message || m.error.code), { code: m.error.code }));
    else p.resolve(m.result);
    return;
  }
  const b = new Uint8Array(data);
  if (b.length < 5) return;
  const kind = b[0];
  const n = (b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24)) >>> 0;
  const v = S.views.get(n);
  if (!v) return;
  ack(v, b.length - 5);
  // Output queued before our attach answer is already inside its snapshot.
  if (!v.term || v.attaching || !v.attached) return;
  if (kind === 1) { v.term.feed(b.subarray(5)); v.afterFeed(); }
  // A resync snapshot (after an overflow) is the server's truth: no re-attach for it.
  else if (kind === 3 || kind === 6) { v.asked = -1; v.load(b.subarray(5), kind === 6); }
}

function onEvent(kind, d) {
  if (kind === 'clipboard') { onClipboard(d); return; }
  if (kind === 'state.changed') applyState(d);
  else if (kind === 'pane.status' || kind === 'pane.title' || kind === 'pane.exited') {
    const p = S.model?.panes?.[d.pane];
    if (!p) return;
    if (d.status) p.status = d.status;
    if (d.title !== undefined) p.title = d.title;
    if (kind === 'pane.exited') p.exit_code = d.exit_code;
    renderTabs();
  } else if (kind === 'pane.attention') {
    const p = S.model?.panes?.[d.pane];
    if (p) p.attention = d.attention;
    updateAsk();
    if (sheet === 'asks') sheetSoon();
  } else if (kind === 'fleet.changed') {
    if (sheet === 'fleets') sheetSoon();
  } else if (kind === 'config.changed' && S.role === 'owner') loadTheme();
}

async function loadTheme() {
  try {
    const cfg = await call('config.get');
    const list = (await call('themes.list')).themes || [];
    const want = String(cfg.theme || '').toLowerCase();
    const th = list.find((x) => String(x.name).toLowerCase() === want);
    if (th && Array.isArray(th.ansi) && th.ansi.length === 16) applyTheme(th);
    const loc = cfg.settings?.locale;
    const l = loc === 'ko' || loc === 'en' ? loc : browserLang();
    if (l !== lang) { setLang(l); setConn(S.opened ? 'ok' : 'wait'); renderTabs(); updateChrome(); updateAsk(); }
  } catch { /* keep the default */ }
}

// ------------------------------------------------------------------ model → views

function applyState(st) {
  if (!st || !Array.isArray(st.sessions)) return;
  S.model = st;
  const sessions = st.sessions;
  if (!sessions.find((s) => s.id === S.session)) {
    const want = tabLoad('lb.pane');
    const withPane = want && sessions.find((s) => s.tabs.some((t) => paneIds(t.layout).includes(want)));
    S.session = (withPane || sessions[0])?.id ?? null;
  }
  const sess = sessions.find((s) => s.id === S.session);
  if (sess && !sess.tabs.find((t) => t.id === S.tab)) {
    const want = tabLoad('lb.pane');
    const t = (want && sess.tabs.find((t) => paneIds(t.layout).includes(want))) ||
      sess.tabs.find((t) => t.id === sess.active_tab) || sess.tabs[0];
    S.tab = t?.id ?? null;
    if (want && t && paneIds(t.layout).includes(want)) S.focus = want;
  }
  renderTabs();
  updateAsk();
  layout();
  if (S.alerted) { const p = S.alerted; S.alerted = null; showAlerted(p); }
}

function paneIds(node, out = []) {
  if (!node) return out;
  if (node.pane) out.push(node.pane);
  else for (const c of node.children || []) paneIds(c, out);
  return out;
}

function currentTab() {
  const s = S.model?.sessions.find((x) => x.id === S.session);
  return s?.tabs.find((t) => t.id === S.tab) || null;
}

const RANK = { failed: 4, waiting: 3, working: 2, done: 1, idle: 0 };
function tabState(t) {
  let best = 'idle';
  for (const id of paneIds(t.layout)) {
    const st = S.model.panes[id]?.status?.state || 'idle';
    if ((RANK[st] ?? 0) > RANK[best]) best = st;
  }
  return best;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

let tabsShown = '';
function renderTabs() {
  const nav = $('tabs');
  const keepScroll = nav.scrollLeft;
  // Status dots change all the time: the keyboard focus stays on the button it was on.
  const held = nav.contains(document.activeElement) ? document.activeElement.dataset.key : null;
  nav.replaceChildren();
  const m = S.model;
  if (!m) return;
  const sessions = m.sessions;
  if (sessions.length > 1) {
    const sel = el('select', 'sess pick');
    sel.setAttribute('aria-label', tr('Session'));
    sel.dataset.key = 'session';
    for (const s of sessions) {
      const o = el('option', '', s.name || s.id);
      o.value = s.id;
      o.selected = s.id === S.session;
      sel.append(o);
    }
    sel.onchange = () => { S.session = sel.value; S.tab = null; S.focus = null; applyState(S.model); };
    nav.append(sel, el('span', 'sep'));
  } else if (sessions[0]) {
    nav.append(el('span', 'sess', sessions[0].name || sessions[0].id));
  }
  const sess = sessions.find((s) => s.id === S.session);
  for (const t of sess?.tabs || []) {
    const st = tabState(t);
    const b = tabButton('tab', t.id, t.id === S.tab, st, tabTitle(t));
    b.title = tabTitle(t);
    b.onclick = () => { S.tab = t.id; S.focus = null; renderTabs(); layout(); };
    nav.append(b);
  }
  // Narrow screens show one pane at a time: chips pick it. Elsewhere they are for the keyboard
  // and show up when they get the focus.
  const tab = currentTab();
  const ids = tab ? visibleIds(tab) : [];
  if (ids.length > 1) {
    if (narrow()) nav.append(el('span', 'sep'));
    for (const id of ids) {
      const p = m.panes[id];
      const c = tabButton(narrow() ? 'chip' : 'chip peek', id, id === S.focus, p?.status?.state || 'idle', paneTitle(id));
      c.onclick = () => { S.focus = id; renderTabs(); layout(); if (!narrow()) focusInput(); };
      nav.append(c);
    }
  }
  if (held) [...nav.children].find((c) => c.dataset.key === held)?.focus({ preventScroll: true });
  // A phone's bar fits two or three tabs. Re-rendering (status dots change all the time) keeps
  // where the user scrolled it; switching tab or pane brings the current one into view.
  nav.scrollLeft = keepScroll;
  const shown = `${S.session}/${S.tab}/${S.focus}`;
  if (shown !== tabsShown) for (const on of nav.querySelectorAll('.tab.on, .chip.on')) {
    const nr = nav.getBoundingClientRect(), r = on.getBoundingClientRect();
    if (r.left < nr.left) nav.scrollLeft -= nr.left - r.left + 8;
    else if (r.right > nr.right) nav.scrollLeft += r.right - nr.right + 8;
  }
  tabsShown = shown;
  const active = tab && (S.focus || tab.active_pane);
  const waiting = Object.values(m.panes).filter((p) => p.status?.state === 'waiting').length;
  document.title = (waiting ? `(${waiting}) ` : '') + (active && m.panes[active] ? paneTitle(active) + ' · ' : '') + 'Ladybird';
}

// The dot's colour is said in words too.
function tabButton(cls, key, on, st, text) {
  const b = el('button', cls + (on ? ' on' : ''));
  b.type = 'button';
  b.dataset.key = key;
  if (on) b.setAttribute('aria-current', 'true');
  b.append(el('i', 'dot ' + st), el('span', '', text));
  if (st !== 'idle') b.setAttribute('aria-label', `${text}, ${tr(st)}`);
  return b;
}

const paneTitle = (id) => { const p = S.model?.panes?.[id]; return p?.label || p?.title || id; };

function tabTitle(t) {
  if (t.title) return t.title;
  const p = S.model.panes[t.active_pane];
  return p?.label || p?.title || t.id;
}

const narrow = () => $('work').clientWidth < NARROW;
const visibleIds = (tab) => (tab.zoomed ? [tab.zoomed] : paneIds(tab.layout));

function rects(node, x, y, w, h, out) {
  if (!node) return out;
  if (node.pane) { out.push({ id: node.pane, x, y, w, h }); return out; }
  const kids = node.children || [];
  const row = node.split === 'row';
  let off = 0;
  kids.forEach((c, i) => {
    const r = Number(node.ratios?.[i]) || 1 / kids.length;
    if (row) { rects(c, x + off, y, w * r, h, out); off += w * r; }
    else { rects(c, x, y + off, w, h * r, out); off += h * r; }
  });
  return out;
}

function layout() {
  const work = $('work');
  const tab = currentTab();
  const W = work.clientWidth, H = work.clientHeight;
  let rs = [];
  if (tab) {
    const ids = visibleIds(tab);
    if (!S.focus || !ids.includes(S.focus)) S.focus = ids.includes(tab.active_pane) ? tab.active_pane : ids[0];
    if (tab.zoomed) rs = [{ id: tab.zoomed, x: 0, y: 0, w: 1, h: 1 }];
    else if (narrow() && ids.length > 1) rs = [{ id: S.focus, x: 0, y: 0, w: 1, h: 1 }];
    else rs = rects(tab.layout, 0, 0, 1, 1, []);
  }
  const keep = new Set();
  for (const r of rs) {
    const p = S.model.panes[r.id];
    if (!p) continue;
    const n = num(r.id);
    keep.add(n);
    let v = S.views.get(n);
    if (!v) { v = new View(r.id, n); S.views.set(n, v); work.append(v.el); }
    const x0 = Math.round(r.x * W), y0 = Math.round(r.y * H);
    v.place(x0, y0, Math.round((r.x + r.w) * W) - x0, Math.round((r.y + r.h) * H) - y0, p);
    v.setFocus(r.id === S.focus);
  }
  for (const [n, v] of S.views) if (!keep.has(n)) { v.destroy(); S.views.delete(n); }
  work.querySelector('.empty')?.remove();
  if (!rs.length) work.append(el('div', 'empty', S.model ? tr('Nothing shared here.') : tr('Connecting…')));
  updateChrome();
  if (S.fit) fitSoon();
  placeIme();
}

function updateChrome() {
  const who = $('who');
  who.hidden = S.role === 'owner';
  who.textContent = tr(S.role === 'viewer' ? 'view only' : 'guest') + (S.label ? ' · ' + S.label : '');
  $('fit').hidden = S.role !== 'owner';
  $('fit').classList.toggle('on', S.fit);
  $('fit').setAttribute('aria-pressed', String(S.fit));
  const keys = TOUCH && S.role !== 'viewer' && S.views.size > 0;
  $('keys').hidden = !keys;
  $('keys2').hidden = !(keys && S.moreKeys);
  updateTail();
}

// ------------------------------------------------------------------ glyph atlas

const atlases = new Map();
class Atlas {
  constructor(key, font, cw, ch, base) {
    this.font = font; this.cw = cw; this.ch = ch; this.base = base;
    this.size = 2048;
    this.c = typeof OffscreenCanvas === 'function' ? new OffscreenCanvas(this.size, this.size) : el('canvas');
    this.c.width = this.size; this.c.height = this.size;
    this.x = this.c.getContext('2d', { alpha: true });
    this.map = new Map(); this.px = 0; this.py = 0;
  }
  get(text, bold, italic, color, wide) {
    const key = text + '\u0001' + (bold ? 1 : 0) + (italic ? 2 : 0) + color + (wide ? 'w' : '');
    let g = this.map.get(key);
    if (g) return g;
    const w = this.cw * (wide ? 2 : 1), h = this.ch;
    if (this.px + w > this.size) { this.px = 0; this.py += h; }
    if (this.py + h > this.size) { this.map.clear(); this.px = 0; this.py = 0; this.x.clearRect(0, 0, this.size, this.size); }
    g = { x: this.px, y: this.py, w, h };
    this.px += w;
    const x = this.x;
    x.save();
    x.beginPath(); x.rect(g.x, g.y, w, h); x.clip();
    x.font = (italic ? 'italic ' : '') + (bold ? '600 ' : '') + this.font;
    x.fillStyle = color;
    x.textBaseline = 'alphabetic';
    // Squeeze glyphs that are wider than their cells (fallback fonts), never stretch.
    const mw = x.measureText(text).width;
    if (mw > w + 0.5) {
      x.translate(g.x, 0); x.scale(w / mw, 1); x.fillText(text, 0, g.y + this.base);
    } else {
      x.fillText(text, g.x + (wide && mw < w ? (w - mw) / 2 : 0), g.y + this.base);
    }
    x.restore();
    this.map.set(key, g);
    return g;
  }
}

const measurer = el('canvas').getContext('2d');
let advanceK = 0, ascentK = 0.8, descentK = 0.2;
function measureFont() {
  measurer.font = `100px ${FAMILY}`;
  const m = measurer.measureText('MMMMMMMMMM');
  advanceK = m.width / 1000;
  if (m.fontBoundingBoxAscent) { ascentK = m.fontBoundingBoxAscent / 100; descentK = m.fontBoundingBoxDescent / 100; }
}

function metrics(px) {
  const dpr = window.devicePixelRatio || 1;
  const fpx = px * dpr;
  const cw = Math.max(1, Math.round(advanceK * fpx));
  const ch = Math.max(2, Math.round(LINE * fpx));
  const base = Math.round((ch - (ascentK + descentK) * fpx) / 2 + ascentK * fpx);
  const key = `${fpx}`;
  let a = atlases.get(key);
  if (a) atlases.delete(key); // re-inserted below: Map order is least recently used first
  else a = new Atlas(key, `${fpx}px ${FAMILY}`, cw, ch, base);
  atlases.set(key, a);
  // A pinch walks through many sizes: keep a few atlases (16 MB each), not one per size.
  while (atlases.size > 4) atlases.delete(atlases.keys().next().value);
  return { px, dpr, cw, ch, base, atlas: a };
}

// ------------------------------------------------------------------ images

// Decoded images, shared by every pane and by re-attaches (a snapshot re-sends the same bytes):
// key = content hash. Bitmaps past the budget are closed, least recently drawn first, and decoded
// again from their Blob when they come back into view.
const IMG = { cache: new Map(), bytes: 0, max: (TOUCH ? 96 : 256) << 20 };
let imgFrame = 0;

function imgKey(d, fmt, w, h, z) {
  let x = 0x811c9dc5;
  const step = Math.max(1, Math.floor(d.length / 4096));
  for (let i = 0; i < d.length; i += step) x = Math.imul(x ^ d[i], 16777619);
  for (let i = Math.max(0, d.length - 64); i < d.length; i++) x = Math.imul(x ^ d[i], 16777619);
  return `${fmt}.${w}x${h}.${z}.${d.length}.${(x >>> 0).toString(36)}`;
}

function imgPut(data, fmt, w, h, z) {
  const key = imgKey(data, fmt, w, h, z);
  if (!IMG.cache.has(key)) {
    IMG.cache.set(key, { key, fmt, w, h, z, blob: new Blob([data], fmt >= 100 ? { type: fmt === 100 ? 'image/png' : 'image/jpeg' } : {}),
      bmp: null, state: 'new', last: imgFrame, fails: 0 });
    if (IMG.cache.size > 32) imgSweepSoon();
  }
  return key;
}
let sweepTimer = null;
function imgSweepSoon() {
  if (!sweepTimer) sweepTimer = setTimeout(() => { sweepTimer = null; imgSweep(); }, 2000);
}

// zlib (kitty o=z) through the browser, never past `max` bytes (a deflate bomb stops there).
async function inflate(blob, max) {
  const r = blob.stream().pipeThrough(new DecompressionStream('deflate')).getReader();
  const out = new Uint8Array(max);
  let n = 0;
  for (;;) {
    const { done, value } = await r.read();
    if (done) break;
    const k = Math.min(value.length, max - n);
    out.set(value.subarray(0, k), n);
    n += k;
    if (n >= max) { r.cancel().catch(() => {}); break; }
  }
  return out.subarray(0, n);
}

async function imgDecode(e) {
  e.state = 'busy';
  try {
    let bmp;
    if (e.fmt >= 100) bmp = await createImageBitmap(e.blob);
    else {
      const bpp = e.fmt === 24 ? 3 : 4, n = e.w * e.h;
      const raw = e.z ? await inflate(e.blob, n * bpp) : new Uint8Array(await e.blob.arrayBuffer());
      if (raw.length < n * bpp) throw new Error('short image');
      let px;
      if (bpp === 4) px = new Uint8ClampedArray(raw.buffer, raw.byteOffset, n * 4);
      else {
        px = new Uint8ClampedArray(n * 4);
        for (let i = 0, j = 0; i < n; i++, j += 3) { px[i * 4] = raw[j]; px[i * 4 + 1] = raw[j + 1]; px[i * 4 + 2] = raw[j + 2]; px[i * 4 + 3] = 255; }
      }
      bmp = await createImageBitmap(new ImageData(px, e.w, e.h));
    }
    if (!IMG.cache.has(e.key)) { bmp.close(); return; }
    e.bmp = bmp; e.state = 'ok';
    IMG.bytes += bmp.width * bmp.height * 4;
    imgTrim();
  } catch {
    e.state = 'bad';
    // What the server's terminal made of it is the truth: ask once for a snapshot.
    if (e.fails++ === 0) for (const v of S.views.values()) if (v.usesImage(e.key)) v.resyncSoon();
  }
  for (const v of S.views.values()) if (v.usesImage(e.key)) { v.term?.touch_all(); v.schedule(); }
}

function imgTrim() {
  if (IMG.bytes <= IMG.max) return;
  const ok = [...IMG.cache.values()].filter((e) => e.state === 'ok' && e.last < imgFrame).sort((a, b) => a.last - b.last);
  for (const e of ok) {
    if (IMG.bytes <= IMG.max * 0.8) break;
    IMG.bytes -= e.bmp.width * e.bmp.height * 4;
    e.bmp.close(); e.bmp = null; e.state = 'new';
  }
}

// Forget images no pane has any more (deleted, evicted, scrolled out of history).
function imgSweep() {
  const live = new Set();
  for (const v of S.views.values()) {
    if (!v.term) continue;
    const have = new Set(v.term.gfx_ids());
    for (const [id, i] of v.imgs) if (have.has(id)) live.add(i.key); else v.imgs.delete(id);
  }
  for (const [k, e] of IMG.cache) {
    if (live.has(k)) continue;
    if (e.bmp) { IMG.bytes -= e.bmp.width * e.bmp.height * 4; e.bmp.close(); }
    IMG.cache.delete(k);
  }
}

// ------------------------------------------------------------------ pane view

let frameQueued = false;
const dirtyViews = new Set();
function frame() {
  frameQueued = false;
  imgFrame++;
  const now = performance.now();
  for (const v of [...dirtyViews]) {
    dirtyViews.delete(v);
    if (!v.term) continue;
    if (v.term.in_sync()) {
      v.syncSince ??= now;
      if (now - v.syncSince < 150) { dirtyViews.add(v); continue; }
      v.term.flush_sync();
    }
    v.syncSince = null;
    v.draw();
  }
  if (dirtyViews.size && !frameQueued) { frameQueued = true; requestAnimationFrame(frame); }
}

class View {
  constructor(id, n) {
    this.id = id; this.num = n;
    this.el = el('div', 'pane');
    this.el.setAttribute('role', 'region');
    this.canvas = el('canvas');
    this.canvas.setAttribute('aria-hidden', 'true');
    // What the canvas shows, as text a screen reader can walk through.
    this.mirror = el('div', 'sr');
    this.el.append(this.canvas, this.mirror);
    this.mirrorTimer = null; this.mirrorAt = 0; this.said = null; this.typed = '';
    this.unacked = 0; this.wasAlt = false;
    this.ctx = this.canvas.getContext('2d', { alpha: false });
    this.term = null; this.cols = 0; this.rows = 0;
    this.attached = false; this.attaching = false; this.live = true;
    this.m = null; this.focused = false; this.sel = null; this.pal = null; this.palGen = -1;
    this.wheel = 0; this.syncSince = null;
    this.imgs = new Map(); // image id -> { gen, key } (key into IMG.cache)
    this.gfxRev = -1; this.cellPx = [8, 16]; this.resyncTimer = null; this.lastResync = 0;
    this.olderTimer = null; this.loadedAt = 0; this.asked = -1;
    this.mouse = null; // last reported mouse cell (and held button)
    this.bind();
  }

  usesImage(key) {
    for (const i of this.imgs.values()) if (i.key === key) return true;
    return false;
  }

  afterFeed() {
    if (this.term.gfx_resync()) this.resyncSoon();
    this.schedule();
    this.mirrorSoon();
  }

  // Start over from a snapshot, at the same distance from the end when scrolled back.
  load(bytes, compressed) {
    const back = this.term.display_offset();
    this.term.reset();
    this.imgs.clear();
    this.sel = null; this.said = null;
    let ok = true;
    if (!compressed) this.term.feed(bytes); else ok = this.term.feed_deflated(bytes);
    if (back) this.term.scroll(back);
    this.loadedAt = performance.now();
    if (back) this.older();
    this.term.gfx_resync();
    this.schedule();
    this.mirrorSoon();
    updateTail();
    return ok;
  }

  // GIFs, kitty features this client does not mirror and the like: re-attach for a snapshot,
  // which carries every image as a kitty transmission (server-decoded) at its place.
  resyncSoon() {
    if (this.resyncTimer) return;
    const wait = Math.max(150, 600 - (performance.now() - this.lastResync));
    this.resyncTimer = setTimeout(() => {
      this.resyncTimer = null;
      this.lastResync = performance.now();
      if (this.attached && !this.attaching && S.views.get(this.num) === this) this.attach();
    }, wait);
  }

  // On a slow link the server leaves old lines out of a snapshot. Whoever scrolls up to the oldest
  // one here gets some more, once the pane has been quiet for a moment.
  older() {
    clearTimeout(this.olderTimer);
    const wanted = () => !this.sel && this.term?.lacks_older() && this.term.display_offset() === this.term.history_len();
    if (!wanted()) return;
    this.olderTimer = setTimeout(() => {
      const have = this.term?.history_len();
      if (!wanted() || have === this.asked || !this.attached || this.attaching) return;
      this.attach(4 * have + 500).then(() => { this.asked = have; });
    }, Math.max(0, this.loadedAt + 1500 - performance.now()));
  }

  schedule() {
    dirtyViews.add(this);
    if (!frameQueued) { frameQueued = true; requestAnimationFrame(frame); }
  }

  place(x, y, w, h, pane) {
    const s = this.el.style;
    s.left = x + 'px'; s.top = y + 'px'; s.width = w + 'px'; s.height = h + 'px';
    this.box = { w, h };
    this.live = pane.exit_code === null || pane.exit_code === undefined || !!pane.pid;
    const cols = Math.max(2, pane.cols | 0), rows = Math.max(1, pane.rows | 0);
    if (!this.term) {
      this.term = new WebTerm(cols, rows, SCROLLBACK);
      this.cols = cols; this.rows = rows;
    } else if (cols !== this.cols || rows !== this.rows) {
      this.cols = cols; this.rows = rows;
      this.term.resize(cols, rows);
      this.sel = null;
      this.attached = false; // re-attach: the snapshot rebuilds the reflowed screen exactly
    }
    if (!this.attached && !this.attaching) this.attach();
    this.el.setAttribute('aria-label', paneTitle(this.id));
    this.size();
  }

  // Font size that fits the server's cols x rows in the box (never above BASE_PX, never
  // below MIN_PX: then the pane scrolls), times the pinch zoom.
  size() {
    const w = this.box.w - 2 * PAD, h = this.box.h - 2 * PAD;
    let px = Math.max(MIN_PX, Math.min(BASE_PX, w / (this.cols * advanceK), h / (this.rows * LINE)));
    px = clamp(Math.floor(px * S.zoom * 4) / 4, 4, 48);
    const m = metrics(px);
    const W = this.cols * m.cw, H = this.rows * m.ch;
    if (!this.m || this.m.cw !== m.cw || this.m.ch !== m.ch || this.canvas.width !== W || this.canvas.height !== H) {
      this.m = m;
      this.canvas.width = W; this.canvas.height = H;
      this.canvas.style.width = W / m.dpr + 'px';
      this.canvas.style.height = H / m.dpr + 'px';
      this.term.touch_all();
    }
    // Top-left, like a terminal; overflow (tiny screens) scrolls.
    this.schedule();
  }

  async attach(want = 0) {
    this.attaching = true;
    try {
      // The first screen must not wait for a long history: whoever wants more of it scrolls up.
      const most = want ? { lines: Math.min(want, SCROLLBACK) } : { lines: SCROLLBACK, bytes: FLOW_WINDOW };
      const r = await call('pane.attach', { target: this.id, ...most });
      if (!S.views.has(this.num)) return;
      this.unacked = 0;
      if (r.pane?.cols && r.pane?.rows && (r.pane.cols !== this.cols || r.pane.rows !== this.rows)) {
        this.cols = r.pane.cols; this.rows = r.pane.rows;
        this.term.resize(this.cols, this.rows);
        this.size();
      }
      if (Array.isArray(r.cell_px)) {
        this.cellPx = [Math.max(1, r.cell_px[0] | 0), Math.max(1, r.cell_px[1] | 0)];
        this.term.set_cell_px(this.cellPx[0], this.cellPx[1]);
      }
      const z = r.snapshot_z_b64, text = z || r.snapshot_b64 || '';
      ack(this, text.length);
      if (!this.load(b64(text), !!z)) throw new Error('damaged snapshot');
      this.attached = true;
      this.el.querySelector('.gone')?.remove();
    } catch (e) {
      if (e.code === 'not_found' || e.code === 'unauthorized') {
        if (!this.el.querySelector('.gone')) this.el.append(el('div', 'gone', tr('Not available')));
      }
    } finally {
      this.attaching = false;
      this.schedule();
    }
  }

  destroy() {
    if (this.attached) call('pane.detach', { target: this.id }).catch(() => {});
    clearTimeout(this.resyncTimer);
    clearTimeout(this.olderTimer);
    clearTimeout(this.mirrorTimer);
    clearTimeout(this.press);
    clearInterval(this.edge);
    this.imgs.clear();
    imgSweepSoon();
    this.term?.free();
    this.term = null;
    dirtyViews.delete(this);
    this.el.remove();
  }

  setFocus(on) {
    if (on === this.focused) return;
    this.focused = on;
    this.el.classList.toggle('focus', on);
    this.said = null;
    this.term?.touch_all();
    this.schedule();
  }

  // At most every 0.4 s, and not for nobody: output may come a thousand times a second.
  mirrorSoon() {
    if (this.mirrorTimer) return;
    const wait = Math.max(120, 400 - (performance.now() - this.mirrorAt));
    this.mirrorTimer = setTimeout(() => {
      this.mirrorTimer = null;
      this.mirrorAt = performance.now();
      if (!this.term || !this.attached) return;
      // Half a drawing is not read out either.
      if (this.term.in_sync()) { this.mirrorSoon(); return; }
      const m = this.mirror;
      while (m.childElementCount > this.rows) m.lastChild.remove();
      while (m.childElementCount < this.rows) m.append(el('div'));
      let row = m.firstChild;
      for (let r = 0; r < this.rows; r++, row = row.nextSibling) {
        const text = this.term.text(r, 0, r, this.cols);
        if (row.textContent !== text) row.textContent = text;
      }
      if (this.focused && S.speak) this.announce();
    }, wait);
  }

  // New output for the live region: what was added since last time, without the echo of what
  // was just typed. Full-screen programs redraw at will: there, the line the cursor went to.
  announce() {
    const tm = this.term, cols = this.cols;
    const alt = (tm.modes() & M.ALT) !== 0, line = tm.cursor_line();
    const text = tm.text_abs(line, 0, line, cols);
    const was = this.said, typed = this.typed;
    this.said = { alt, line, text };
    this.typed = '';
    if (!was || was.alt !== alt || line < was.line) return;
    if (alt) {
      if (line !== was.line || (text !== was.text && !typed)) announce(text);
      return;
    }
    const first = tm.text_abs(was.line, 0, was.line, cols);
    let head = was.text.startsWith(first) ? '' : first.startsWith(was.text) ? first.slice(was.text.length) : first;
    if (typed && typed.includes(head.trim())) head = '';
    if (line === was.line) { announce(head); return; }
    const n = line - was.line;
    if (n > 20) announce(tr('{0} lines of output', n) + '\n' + tm.text_abs(line - 10, 0, line, cols));
    else announce(head + '\n' + tm.text_abs(was.line + 1, 0, line, cols));
  }

  palette() {
    const g = this.term.palette_gen();
    if (this.pal && this.palGen === g && this.palTheme === S.theme) return this.pal;
    const p = S.palette.slice();
    if (g !== 0) {
      for (let i = 0; i < 259; i++) {
        const o = this.term.palette_override(i);
        if (o >= 0) p[i] = rgbHex(o >> 16, (o >> 8) & 255, o & 255);
      }
    }
    this.pal = p; this.palGen = g; this.palTheme = S.theme;
    return p;
  }

  draw() {
    const t = this.term, m = this.m;
    if (!t || !m) return;
    const rev = t.gfx_rev();
    if (rev !== this.gfxRev) {
      this.gfxRev = rev;
      this.pullImages();
      t.touch_all(); // placements moved: redraw under the old ones too
    }
    const alt = (t.modes() & M.ALT) !== 0;
    if (alt !== this.wasAlt) { this.wasAlt = alt; this.sel = null; } // other lines now
    const rows = t.damaged_rows();
    if (!rows.length) return;
    this.top = t.view_top();
    const pal = this.palette();
    const cur = t.cursor();
    const vis = this.imgs.size ? this.placements() : null;
    for (const r of rows) this.drawRow(r, t.row(r), pal, cur, vis);
    if (this.focused) placeIme();
  }

  // New images: their bytes leave WASM memory for the browser's decoders.
  pullImages() {
    const p = this.term.gfx_pending();
    for (let i = 0; i + 5 < p.length; i += 6) {
      const [id, gen, fmt, w, h, z] = p.slice(i, i + 6);
      const data = this.term.gfx_take(id);
      if (!data.length) continue;
      this.imgs.set(id, { gen, key: imgPut(data, fmt, w, h, z) });
    }
  }

  placements() {
    const v = this.term.gfx_visible();
    const out = [];
    for (let i = 0; i + 12 < v.length; i += 13) {
      const info = this.imgs.get(v[i] >>> 0);
      if (!info || info.gen !== v[i + 1]) continue;
      out.push({ key: info.key, row: v[i + 2], col: v[i + 3], cols: v[i + 4], rows: v[i + 5],
        sx: v[i + 6], sy: v[i + 7], sw: v[i + 8], sh: v[i + 9], ox: v[i + 10], oy: v[i + 11], z: v[i + 12] });
    }
    return out;
  }

  // Draw the part of each placement that falls in row `r` (z < 0 under the text, else over).
  drawImages(r, vis, below) {
    const { cw, ch } = this.m;
    const x = this.ctx;
    for (const p of vis) {
      if ((p.z < 0) !== below || r < p.row || r >= p.row + p.rows) continue;
      const e = IMG.cache.get(p.key);
      if (!e) continue;
      e.last = imgFrame;
      if (e.state !== 'ok') { if (e.state === 'new') imgDecode(e); continue; }
      const ox = Math.round((p.ox * cw) / this.cellPx[0]), oy = Math.round((p.oy * ch) / this.cellPx[1]);
      const sw = Math.min(p.sw, e.bmp.width - p.sx), sh = Math.min(p.sh, e.bmp.height - p.sy);
      if (sw <= 0 || sh <= 0) continue;
      x.save();
      x.beginPath(); x.rect(0, r * ch, this.canvas.width, ch); x.clip();
      x.imageSmoothingQuality = 'high';
      x.drawImage(e.bmp, p.sx, p.sy, sw, sh, p.col * cw + ox, p.row * ch + oy,
        Math.max(1, p.cols * cw - ox), Math.max(1, p.rows * ch - oy));
      x.restore();
    }
  }

  color(code, fg, pal) {
    if (code === 0) return fg ? pal[256] : pal[257];
    if (code >>> 24 === 1) return pal[code & 255];
    const v = code & 0xffffff;
    return '#' + v.toString(16).padStart(6, '0');
  }

  // `sel` is in absolute lines, so it stays on its text while output scrolls.
  selected(r, c) {
    const s = this.sel;
    if (!s) return false;
    const [a, b] = ordered(s), l = this.top + r;
    if (l < a[0] || l > b[0]) return false;
    if (l === a[0] && c < a[1]) return false;
    if (l === b[0] && c >= b[1]) return false;
    return true;
  }

  drawRow(r, cells, pal, cur, vis) {
    const { cw, ch, atlas } = this.m;
    const x = this.ctx, y = r * ch, n = cells.length / 4;
    const bgDefault = pal[257];
    x.fillStyle = bgDefault;
    x.fillRect(0, y, this.canvas.width, ch);
    if (vis) this.drawImages(r, vis, true);
    const fgs = new Array(n), bgs = new Array(n);
    // Backgrounds, in runs.
    let runStart = 0, runColor = null;
    for (let c = 0; c <= n; c++) {
      let bg = null;
      if (c < n) {
        const f = cells[c * 4 + 3];
        let fg = this.color(cells[c * 4 + 1], true, pal);
        let b = this.color(cells[c * 4 + 2], false, pal);
        if (f & F.INV) [fg, b] = [b, fg];
        if (f & F.DIM) fg = mix(fg, b, 0.4);
        if (this.selected(r, c)) b = S.theme.selection;
        fgs[c] = fg; bgs[c] = b;
        bg = b === bgDefault ? null : b;
      }
      if (bg !== runColor) {
        if (runColor) { x.fillStyle = runColor; x.fillRect(runStart * cw, y, (c - runStart) * cw, ch); }
        runColor = bg; runStart = c;
      }
    }
    const isCur = cur[0] === r && cur[3] === 1;
    for (let c = 0; c < n; c++) {
      const f = cells[c * 4 + 3];
      if (f & (F.SPACER | F.LSPACER)) continue;
      const code = cells[c * 4];
      const wide = (f & F.WIDE) !== 0;
      const w = wide ? 2 : 1;
      let fg = fgs[c];
      const curHere = isCur && cur[1] === c && this.focused && cur[2] !== 2 && cur[2] !== 1 && cur[2] !== 3;
      if (curHere) {
        x.fillStyle = pal[258];
        x.fillRect(c * cw, y, w * cw, ch);
        fg = bgs[c] === bgDefault ? pal[257] : bgs[c];
      }
      if (!(f & F.HID) && code !== 32 && code !== 9 && code !== 0) {
        if (code >= 0x2500 && code <= 0x259f && !(f & F.EXTRA) && drawShape(x, code, c * cw, y, w * cw, ch, fg)) continue;
        const text = f & F.EXTRA ? this.term.cell_text(r, c) : String.fromCodePoint(code);
        const g = atlas.get(text, f & F.BOLD, f & F.ITALIC, fg, wide);
        x.drawImage(atlas.c, g.x, g.y, g.w, g.h, c * cw, y, g.w, g.h);
      }
      if (f & (ANY_UL | F.STRIKE)) {
        const lw = Math.max(1, Math.round(ch / 16));
        x.fillStyle = fg;
        if (f & ANY_UL) x.fillRect(c * cw, y + ch - lw * 2, w * cw, lw);
        if (f & F.DUL) x.fillRect(c * cw, y + ch - lw * 4, w * cw, lw);
        if (f & F.STRIKE) x.fillRect(c * cw, y + Math.round(ch / 2), w * cw, lw);
      }
    }
    if (vis) this.drawImages(r, vis, false);
    if (isCur) {
      const c = cur[1];
      const w = (cells[c * 4 + 3] & F.WIDE) ? 2 : 1;
      const lw = Math.max(1, Math.round(this.m.dpr * 1.5));
      x.fillStyle = pal[258];
      if (!this.focused || cur[2] === 3) {
        x.strokeStyle = pal[258]; x.lineWidth = lw;
        x.strokeRect(c * cw + lw / 2, y + lw / 2, w * cw - lw, ch - lw);
      } else if (cur[2] === 1) x.fillRect(c * cw, y + ch - lw * 2, w * cw, lw * 2);
      else if (cur[2] === 2) x.fillRect(c * cw, y, lw, ch);
    }
  }

  cellAt(e) {
    const rc = this.canvas.getBoundingClientRect();
    const { cw, ch, dpr } = this.m;
    const c = Math.floor(((e.clientX - rc.left) * dpr) / cw + 0.5);
    const r = Math.floor(((e.clientY - rc.top) * dpr) / ch);
    return [Math.max(0, Math.min(this.rows - 1, r)), Math.max(0, Math.min(this.cols, c))];
  }

  setSel(sel) {
    if (!sel && !this.sel) return;
    const top = this.term.view_top();
    const rs = [this.sel, sel].filter(Boolean).flatMap((s) => [s.l0 - top, s.l1 - top]);
    this.sel = sel;
    this.term.touch(clamp(Math.min(...rs), 0, this.rows - 1), clamp(Math.max(...rs), 0, this.rows - 1));
    this.schedule();
  }

  selectionText() {
    const s = this.sel;
    if (!s || !this.term || (s.l0 === s.l1 && s.c0 === s.c1)) return '';
    return this.term.text_abs(s.l0, s.c0, s.l1, s.c1);
  }

  // The word or address at an event, as a selection (`url`: it is an address); null on blanks.
  wordAt(e) {
    const p = this.mousePos(e);
    const w = this.term.word_at(this.term.view_top() + p.row, p.col);
    return w.length ? { l0: w[0], c0: w[1], l1: w[2], c1: w[3], url: w[4] === 1 } : null;
  }

  bind() {
    const cv = this.canvas;
    let drag = null, touch = null, pinch = null, clicks = { n: 0, at: 0, row: -1, col: -1 };
    const here = (e) => { const [r, c] = this.cellAt(e); return [this.term.view_top() + r, c]; };
    // Dragging past the top or bottom edge scrolls on, as in the desktop app.
    const edge = (e) => {
      const rc = this.el.getBoundingClientRect();
      const d = e && e.clientY < rc.top ? 1 : e && e.clientY > rc.bottom ? -1 : 0;
      clearInterval(this.edge);
      if (d) this.edge = setInterval(() => { this.term.scroll(d); this.schedule(); updateTail(); extend(e); }, 60);
    };
    const extend = (e) => {
      const [l, c] = here(e), a = drag || touch?.anchor;
      if (!a) return;
      // A selection that began with a whole word keeps it, whichever way it grows.
      if (l < a.l0 || (l === a.l0 && c < a.c0)) this.setSel({ l0: a.l1, c0: a.c1, l1: l, c1: c });
      else this.setSel({ l0: a.l0, c0: a.c0, l1: l, c1: c });
    };
    const touches = new Map(); // pointerId -> {x, y}
    const dist = () => { const [a, b] = [...touches.values()]; return Math.hypot(a.x - b.x, a.y - b.y) || 1; };
    cv.addEventListener('pointerdown', (e) => {
      if (S.focus !== this.id) { S.focus = this.id; renderTabs(); layout(); }
      // Touch: only a tap brings up the keyboard (below), not every scroll.
      if (e.pointerType === 'mouse' || !TOUCH) focusInput();
      if (!this.m || !this.term) return;
      if (e.pointerType === 'mouse') {
        const linkKey = IS_MAC ? e.metaKey : e.ctrlKey && (e.shiftKey || !this.wantsMouse());
        if (linkKey && e.button === 0) {
          const w = this.wordAt(e);
          if (w?.url) { e.preventDefault(); openLink(this.term.text_abs(w.l0, w.c0, w.l1, w.c1)); return; }
        }
        // Programs that asked for the mouse get it; shift keeps local selection, as in xterm.
        if (this.wantsMouse() && !e.shiftKey) {
          const b = [MB.LEFT, MB.MIDDLE, MB.RIGHT, MB.BACK, MB.FWD][e.button] ?? MB.LEFT;
          this.mouse = { ...this.mousePos(e), b };
          this.report(b, MA.PRESS, e);
          cv.setPointerCapture(e.pointerId);
          e.preventDefault();
          return;
        }
        if (e.button === 0) {
          const p = this.mousePos(e), now = performance.now();
          const same = now - clicks.at < 400 && p.row === clicks.row && Math.abs(p.col - clicks.col) <= 1;
          clicks = { n: same ? (clicks.n % 3) + 1 : 1, at: now, row: p.row, col: p.col };
          const [l, c] = here(e);
          drag = { l0: l, c0: c, l1: l, c1: c };
          this.setSel(null);
          // Twice: the word; three times: the line, however often it wraps.
          const line = clicks.n === 3 ? this.term.line_at(this.term.view_top() + p.row) : [];
          const w = clicks.n === 2 ? this.wordAt(e) : line.length ? { l0: line[0], c0: line[1], l1: line[2], c1: line[3] } : null;
          if (w) { drag = w; this.setSel({ ...w }); }
          cv.setPointerCapture(e.pointerId);
          e.preventDefault();
        }
        return;
      }
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      cv.setPointerCapture(e.pointerId);
      if (touches.size === 2) {
        // Two fingers: pinch to zoom the font; the one-finger gesture is over.
        pinch = { d0: dist(), z0: S.zoom };
        touch = null;
        clearTimeout(this.press);
      } else if (touches.size === 1) {
        touch = { x: e.clientX, y: e.clientY, x0: e.clientX, y0: e.clientY, moved: false, anchor: null, held: false, e };
        // Press and hold: select the word (or address) there; without lifting, drag to extend.
        clearTimeout(this.press);
        this.press = setTimeout(() => {
          if (!touch || touch.moved || !this.term) return;
          touch.held = true;
          touch.anchor = this.wordAt(e);
          this.setSel(touch.anchor && { ...touch.anchor });
          navigator.vibrate?.(8);
        }, 450);
      }
    });
    cv.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'mouse') {
        if (drag) {
          if (clicks.n > 1 && Math.abs(e.movementX) + Math.abs(e.movementY) < 2) return;
          extend(e);
          edge(e);
        } else if (this.wantsMouse() && (this.mouse || !e.buttons)) {
          const pos = this.mousePos(e);
          const last = this.mouse || this.hover;
          const pixels = this.term.modes() & M.PIXELS;
          if (last && pos.col === last.col && pos.row === last.row && (!pixels || (pos.px === last.px && pos.py === last.py))) return;
          const held = this.mouse ? this.mouse.b : MB.NONE;
          this.mouse = this.mouse ? { ...pos, b: held } : null;
          this.hover = pos;
          this.report(held, MA.MOVE, e, pos);
        }
        return;
      }
      if (!touches.has(e.pointerId)) return;
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (pinch && touches.size >= 2) {
        setZoom(pinch.z0 * (dist() / pinch.d0));
        return;
      }
      if (!touch) return;
      const dx = e.clientX - touch.x, dy = e.clientY - touch.y;
      if (Math.abs(e.clientX - touch.x0) + Math.abs(e.clientY - touch.y0) > 8) touch.moved = true;
      // A finger is never still: nothing scrolls until it has clearly moved.
      if (!touch.moved) return;
      if (touch.held) { extend(e); edge(e); return; }
      clearTimeout(this.press);
      touch.x = e.clientX; touch.y = e.clientY;
      this.el.scrollLeft -= dx;
      const before = this.el.scrollTop;
      this.el.scrollTop -= dy;
      if (this.el.scrollTop === before) this.scrollLines(dy / (this.m.ch / this.m.dpr), touch.e);
    });
    const end = (e) => {
      edge(null);
      clearTimeout(this.press);
      if (e.pointerType === 'mouse') {
        if (this.mouse) {
          this.report(this.mouse.b, MA.RELEASE, e);
          this.mouse = null;
        }
        drag = null;
        return;
      }
      touches.delete(e.pointerId);
      if (pinch) {
        if (touches.size < 2) { pinch = null; store('lb.zoom', String(S.zoom)); if (S.fit) fitSoon(); }
        return;
      }
      if (touch?.held && e.type === 'pointerup') showSelBar(this);
      else if (touch && !touch.moved && e.type === 'pointerup') {
        const had = this.sel || !$('selbar').hidden;
        this.setSel(null);
        hideSelBar();
        // A tap is a click for programs that track the mouse (htop, vim with mouse=a); the one
        // that puts a selection away is only that.
        if (this.wantsMouse() && !had) {
          this.report(MB.LEFT, MA.PRESS, e);
          this.report(MB.LEFT, MA.RELEASE, e);
        }
        focusInput();
      }
      touch = null;
    };
    cv.addEventListener('pointerup', end);
    cv.addEventListener('pointercancel', end);
    cv.addEventListener('contextmenu', (e) => { if (TOUCH || (this.wantsMouse() && !e.shiftKey)) e.preventDefault(); });
    // After a tap the browser sends mouse events too, and `mousedown` on something that takes no
    // focus takes it from the input: the phone's keyboard would go away again. Safari brings the
    // keyboard up for sure only from `click`.
    cv.addEventListener('mousedown', (e) => { if (TOUCH) e.preventDefault(); });
    cv.addEventListener('click', () => { if (TOUCH && $('selbar').hidden) focusInput(); });
    cv.addEventListener('wheel', (e) => {
      e.preventDefault();
      if (e.ctrlKey) { setZoom(S.zoom * Math.exp(-e.deltaY / 300)); zoomDone(); return; } // trackpad pinch
      const unit = e.deltaMode === 1 ? 1 : e.deltaMode === 2 ? this.rows : 1 / (this.m.ch / this.m.dpr);
      if (e.deltaX && Math.abs(e.deltaX) > Math.abs(e.deltaY) && this.wantsMouse()) {
        this.wheelX = (this.wheelX || 0) - e.deltaX * unit;
        const n = Math.trunc(this.wheelX);
        this.wheelX -= n;
        for (let i = 0; i < Math.min(Math.abs(n), 20); i++) this.report(n > 0 ? MB.WLEFT : MB.WRIGHT, MA.PRESS, e);
        return;
      }
      this.scrollLines(-e.deltaY * unit, e);
    }, { passive: false });
  }

  wantsMouse() {
    return !!this.term && (this.term.modes() & M.MOUSE) !== 0 && canType(this);
  }

  // Cell (0-based) and position in the server's cell pixels (SGR-pixels reports).
  mousePos(e) {
    const rc = this.canvas.getBoundingClientRect();
    const { cw, ch, dpr } = this.m;
    const fx = Math.max(0, ((e.clientX - rc.left) * dpr) / cw), fy = Math.max(0, ((e.clientY - rc.top) * dpr) / ch);
    return { col: Math.min(this.cols - 1, Math.floor(fx)), row: Math.min(this.rows - 1, Math.floor(fy)),
      px: Math.floor(Math.min(fx, this.cols) * this.cellPx[0]), py: Math.floor(Math.min(fy, this.rows) * this.cellPx[1]) };
  }

  report(button, action, e, pos) {
    const p = pos || (e && e.clientX !== undefined ? this.mousePos(e) : this.hover) || { col: 0, row: 0, px: 0, py: 0 };
    const mods = (e?.shiftKey ? 1 : 0) | (e?.altKey ? 2 : 0) | (e?.ctrlKey ? 4 : 0);
    const bytes = mouse_report(button, action, p.col, p.row, p.px, p.py, mods, this.term.modes());
    if (bytes.length) sendInput(this, bytes, true);
  }

  // Positive = towards history. Like lb_term::input: mouse reporting gets wheel events, the
  // alternate screen with alternate-scroll gets arrow keys, otherwise local history scrolls.
  scrollLines(delta, e) {
    this.wheel += delta;
    const n = Math.trunc(this.wheel);
    if (!n) return;
    this.wheel -= n;
    if (this.wantsMouse()) {
      for (let i = 0; i < Math.min(Math.abs(n), 20); i++) this.report(n > 0 ? MB.UP : MB.DOWN, MA.PRESS, e);
      return;
    }
    const modes = this.term.modes();
    if (modes & M.ALT) {
      if (canType(this)) sendInput(this, alt_scroll(clamp(n, -20, 20), modes), true);
      return;
    }
    this.term.scroll(n);
    if (n > 0) this.older();
    this.schedule();
    this.mirrorSoon();
    updateTail();
  }
}

// A selection's ends in reading order.
function ordered(s) {
  const a = [s.l0, s.c0], b = [s.l1, s.c1];
  return a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]) ? [b, a] : [a, b];
}

// Only what the program printed as an address, only http(s), and the new page gets no handle on
// this one.
function openLink(url) {
  if (/^https?:\/\/[^\s]+$/i.test(url)) window.open(url, '_blank', 'noopener,noreferrer');
}

// ------------------------------------------------------------------ selection on a touch screen

let selView = null;
function showSelBar(v) {
  selView = v;
  $('sel-copy').hidden = !v.selectionText();
  $('sel-open').hidden = !v.sel?.url || !v.selectionText();
  $('sel-paste').hidden = !canType(v);
  $('selbar').hidden = false;
}
function hideSelBar() { $('selbar').hidden = true; selView = null; }
$('sel-copy').addEventListener('click', () => { copySelection(); selView?.setSel(null); hideSelBar(); });
$('sel-open').addEventListener('click', () => { openLink(selView?.selectionText() || ''); selView?.setSel(null); hideSelBar(); });
$('sel-paste').addEventListener('click', () => { const v = selView; hideSelBar(); v?.setSel(null); pasteClipboard(v); });
$('sel-close').addEventListener('click', () => { selView?.setSel(null); hideSelBar(); });

// Scrolled back: one tap to where the output goes on.
function updateTail() {
  const v = focusView();
  $('tail').hidden = !(v?.term && v.term.display_offset() > 0);
}
$('tail').addEventListener('click', () => {
  const v = focusView();
  if (v?.term) { v.term.scroll_to_bottom(); v.schedule(); v.mirrorSoon(); }
  updateTail();
});

// ------------------------------------------------------------------ screen readers

// Short news about the client itself (connection, copied).
function say(text) { $('say').textContent = text; }
// Terminal output, line by line into a polite live region that forgets old lines.
function announce(text) {
  const box = $('live');
  for (const l of text.split('\n')) if (l.trim()) box.append(el('div', '', l));
  while (box.childElementCount > 40) box.firstChild.remove();
}

// Box drawing (U+2500..257F) and block elements (U+2580..259F) are drawn as shapes so lines
// join across cells whatever the font's metrics. BOX: 4 digits per char, up/right/down/left,
// 0 none, 1 light, 2 heavy, 3 double (generated from the Unicode names; arcs drawn square).
const BOX = '01010202101020200101020210102020010102021010202001100210012002200011001200210022110012002100220010011002200120021110121021101120212022101220222010111012201110212021201210222022011101120211021201210122022102221101110212011202210121022201220211111112121112122111112121212112221111221221221212222122222122220101020210102020030330300310013003300013003100331300310033001003300130031310313033301013303130330313013103331303310133031313313133330110001110011100000000000000000110000100001000022000020000200201102001022010';
const QUAD = { 0x2596: 4, 0x2597: 8, 0x2598: 1, 0x2599: 13, 0x259a: 9, 0x259b: 7, 0x259c: 11, 0x259d: 2, 0x259e: 6, 0x259f: 14 };
function drawShape(x, code, X, Y, w, h, color) {
  x.fillStyle = color;
  if (code >= 0x2500 && code < 0x2580) {
    const d = BOX.substr((code - 0x2500) * 4, 4);
    if (d === '0000') return false;
    const t = Math.max(1, Math.round(w / 8));
    const cx = X + Math.floor((w - t) / 2), cy = Y + Math.floor((h - t) / 2);
    const seg = (k, dir) => {
      if (k === '0') return;
      const th = k === '2' ? t * 2 : t;
      const offs = k === '3' ? [-t, t] : [0];
      for (const o of offs) {
        const ax = cx - (th - t) / 2 + o, ay = cy - (th - t) / 2 + o;
        if (dir === 0) x.fillRect(ax, Y, th, cy - Y + th);
        else if (dir === 2) x.fillRect(ax, ay, th, Y + h - ay);
        else if (dir === 1) x.fillRect(ax, ay, X + w - ax, th);
        else x.fillRect(X, ay, ax - X + th, th);
      }
    };
    for (let i = 0; i < 4; i++) seg(d[i], i);
    return true;
  }
  if (code < 0x2580 || code > 0x259f) return false;
  const e8 = (n) => Math.round((h * n) / 8), w8 = (n) => Math.round((w * n) / 8);
  if (code === 0x2580) x.fillRect(X, Y, w, e8(4));
  else if (code >= 0x2581 && code <= 0x2588) { const k = e8(code - 0x2580); x.fillRect(X, Y + h - k, w, k); }
  else if (code >= 0x2589 && code <= 0x258f) x.fillRect(X, Y, w8(0x2590 - code), h);
  else if (code === 0x2590) x.fillRect(X + w8(4), Y, w - w8(4), h);
  else if (code >= 0x2591 && code <= 0x2593) {
    x.globalAlpha = (code - 0x2590) / 4; x.fillRect(X, Y, w, h); x.globalAlpha = 1;
  } else if (code === 0x2594) x.fillRect(X, Y, w, e8(1));
  else if (code === 0x2595) x.fillRect(X + w - w8(1), Y, w8(1), h);
  else {
    const q = QUAD[code], hw = w8(4), hh = e8(4);
    if (q & 1) x.fillRect(X, Y, hw, hh);
    if (q & 2) x.fillRect(X + hw, Y, w - hw, hh);
    if (q & 4) x.fillRect(X, Y + hh, hw, h - hh);
    if (q & 8) x.fillRect(X + hw, Y + hh, w - hw, h - hh);
  }
  return true;
}

function mix(a, b, t) {
  const x = hexRgb(a), y = hexRgb(b);
  return rgbHex(x[0] + (y[0] - x[0]) * t, x[1] + (y[1] - x[1]) * t, x[2] + (y[2] - x[2]) * t);
}

function b64(s) {
  if (Uint8Array.fromBase64) return Uint8Array.fromBase64(s);
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

// ------------------------------------------------------------------ input

const ime = $('ime');
const preedit = $('preedit');
let composing = false, committed = null, committedTimer = null, enterAfterCompose = false;
// Touch keyboards (Gboard, SwiftKey) compose whole Latin words; sending only at the end would
// show nothing until a space. There, non-CJK compositions are sent as they change (`live`):
// what changed since the last update is erased with DEL and retyped. Hangul, kana and Han
// still compose in the preedit overlay and are sent once committed.
let live = false, liveSent = '';
const isCJK = (s) => /[\u1100-\u11ff\u3040-\u30ff\u3130-\u318f\u3400-\u9fff\uac00-\ud7af\uf900-\ufaff]/.test(s);
function sendDiff(v, from, to) {
  const a = [...from], b = [...to];
  let p = 0;
  while (p < a.length && p < b.length && a[p] === b[p]) p++;
  let out = '\x7f'.repeat(a.length - p) + b.slice(p).join('');
  if (out) sendText(v, out);
}

const focusView = () => [...S.views.values()].find((v) => v.id === S.focus);

function focusInput() {
  // Viewers type nothing; on desktop they still get focus for the copy shortcut.
  if (S.role === 'viewer' && TOUCH) return;
  ime.focus({ preventScroll: true });
}

function placeIme() {
  const v = focusView();
  if (!v || !v.m || !v.term) return;
  const cur = v.term.cursor();
  const rc = v.canvas.getBoundingClientRect();
  const { cw, ch, dpr, px } = v.m;
  const left = rc.left + (Math.max(0, cur[1]) * cw) / dpr;
  const top = rc.top + (Math.max(0, cur[0]) * ch) / dpr;
  for (const e of [ime, preedit]) {
    e.style.left = left + 'px';
    e.style.top = top + 'px';
  }
  preedit.style.font = `${px}px ${FAMILY}`;
  preedit.style.lineHeight = ch / dpr + 'px';
  ime.style.height = ch / dpr + 'px';
}

const isHangul = (s) => /[\u1100-\u11ff\u3130-\u318f\uac00-\ud7af]/.test(s);

ime.addEventListener('keydown', (e) => {
  if (e.key === 'F6' && e.ctrlKey && e.shiftKey) { e.preventDefault(); leaveTerminal(); return; }
  const v = focusView();
  if (!v) return;
  if (e.isComposing || e.keyCode === 229) {
    // Korean IMEs commit the syllable on Enter and expect the Enter too (Japanese ones don't).
    if (e.key === 'Enter' && isHangul(preedit.textContent)) enterAfterCompose = true;
    return;
  }
  committed = null;
  const mods = (e.shiftKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.ctrlKey ? 4 : 0) | (e.metaKey ? 8 : 0);
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  // Copy / paste shortcuts: cmd+c / cmd+v on macOS, ctrl+shift+c / ctrl+shift+v elsewhere.
  const copyKey = IS_MAC ? e.metaKey && !e.ctrlKey && k === 'c' : e.ctrlKey && e.shiftKey && k === 'c';
  const pasteKey = IS_MAC ? e.metaKey && k === 'v' : e.ctrlKey && e.shiftKey && k === 'v';
  if (copyKey) { e.preventDefault(); copySelection(); return; }
  if (pasteKey) {
    if (!IS_MAC && navigator.clipboard?.readText) {
      e.preventDefault();
      navigator.clipboard.readText().then((t) => pasteText(v, t)).catch(() => {});
    }
    return; // macOS: the native paste event follows
  }
  if (e.metaKey) return;
  if (IS_MAC && e.altKey && !e.ctrlKey && e.key.length === 1 && !/^[a-z0-9]$/i.test(e.key)) return; // option-composed char
  if (S.ctrl && e.key.length === 1) {
    const b = ctrl_byte(e.key);
    const esc = S.alt;
    setCtrl(false); setAlt(false);
    if (b >= 0) { e.preventDefault(); sendInput(v, new Uint8Array(esc ? [27, b] : [b])); return; }
  }
  const sticky = (S.ctrl ? 4 : 0) | (S.alt ? 2 : 0);
  if (sticky && e.key.length > 1) { setCtrl(false); setAlt(false); }
  const bytes = encode_key(e.key, mods | (e.key.length > 1 ? sticky : 0), (v.term.modes() & M.APP_CURSOR) !== 0);
  if (bytes.length) {
    e.preventDefault();
    if (e.key.length === 1) v.typed = (v.typed + e.key).slice(-200);
    sendInput(v, bytes);
    v.setSel(null);
  }
});

ime.addEventListener('compositionstart', () => {
  composing = true;
  committed = null;
  enterAfterCompose = false;
  live = false; liveSent = '';
  preedit.textContent = '';
  preedit.hidden = false;
  placeIme();
});
ime.addEventListener('compositionupdate', (e) => {
  const d = e.data || '';
  const v = focusView();
  if (TOUCH && v && canType(v) && (live || (d && !isCJK(d)))) {
    live = true;
    preedit.hidden = true;
    sendDiff(v, liveSent, d);
    liveSent = d;
    return;
  }
  preedit.textContent = d;
});
ime.addEventListener('compositionend', (e) => {
  composing = false;
  preedit.hidden = true;
  preedit.textContent = '';
  const v = focusView();
  const text = e.data || '';
  if (live) { if (v) sendDiff(v, liveSent, text); }
  else if (v && text) sendText(v, modText(text));
  live = false; liveSent = '';
  // Some browsers follow compositionend with an `insertText` input carrying the same text, and
  // not always in the same task (Chrome after an IME Enter: ~20 ms later). Drop that echo once,
  // until the next key, composition or 100 ms, whichever comes first.
  committed = text || null;
  clearTimeout(committedTimer);
  committedTimer = setTimeout(() => { committed = null; }, 100);
  if (enterAfterCompose && v) sendText(v, '\r');
  enterAfterCompose = false;
  ime.value = '';
});

ime.addEventListener('input', (e) => {
  const v = focusView();
  if (!v) return;
  if (composing || e.isComposing) return;
  const t = e.inputType;
  if (t === 'insertFromComposition' || (committed !== null && e.data === committed)) { committed = null; ime.value = ''; return; }
  committed = null;
  if (t === 'insertText' || t === 'insertReplacementText') {
    let d = e.data ?? ime.value;
    if (S.ctrl && d.length === 1) {
      const b = ctrl_byte(d);
      const esc = S.alt;
      setCtrl(false); setAlt(false);
      if (b >= 0) { sendInput(v, new Uint8Array(esc ? [27, b] : [b])); ime.value = ''; return; }
    }
    if (d) sendText(v, modText(d));
  } else if (t === 'insertLineBreak' || t === 'insertParagraph') sendText(v, '\r');
  else if (t === 'deleteContentBackward') sendInput(v, new Uint8Array([0x7f]));
  else if (t === 'deleteContentForward') sendText(v, '\x1b[3~');
  ime.value = '';
});

function pasteText(v, text) {
  if (!text || !canType(v)) return;
  sendInput(v, paste_bytes(text, (v.term.modes() & M.BRACKETED) !== 0));
}

ime.addEventListener('paste', (e) => {
  e.preventDefault();
  const v = focusView();
  if (v) pasteText(v, e.clipboardData?.getData('text/plain') || '');
});

document.addEventListener('copy', (e) => {
  if (sheet) return;
  const v = focusView();
  const t = v?.selectionText();
  if (t) { e.clipboardData.setData('text/plain', t); e.preventDefault(); }
});

// Every key belongs to the terminal, so Tab cannot leave it: this can.
function leaveTerminal() {
  const to = !$('clip').hidden ? $('clip-no') : $('bar').querySelector('.tab.on') || $('more');
  to.focus();
}

async function pasteClipboard(v) {
  if (!v) return;
  try { pasteText(v, await navigator.clipboard.readText()); focusInput(); }
  catch { toast(tr('Paste needs https or localhost, and your permission')); }
}

async function copySelection() {
  const v = focusView();
  if (!v || !v.term) return;
  let t = v.selectionText();
  if (!t) t = v.term.text(0, 0, v.rows - 1, v.cols).replace(/\n+$/, '');
  try { await navigator.clipboard.writeText(t); toast(tr('Copied')); } catch { toast(tr('Copy needs https or localhost')); }
}

function setCtrl(on) {
  S.ctrl = on;
  $('ctrlkey').classList.toggle('on', on);
  $('ctrlkey').setAttribute('aria-pressed', String(on));
}
function setAlt(on) {
  S.alt = on;
  $('altkey').classList.toggle('on', on);
  $('altkey').setAttribute('aria-pressed', String(on));
}
// The sticky alt key (touch toolbar): ESC before the text, as xterm's metaSendsEscape.
function modText(t) {
  if (!S.alt) return t;
  setAlt(false);
  return '\x1b' + t;
}

function pressKey(b) {
  const v = focusView();
  if (!v) return;
  const k = b.dataset.k;
  if (k === 'ctrl') { setCtrl(!S.ctrl); return; }
  if (k === 'alt') { setAlt(!S.alt); return; }
  if (k === 'more') {
    S.moreKeys = !S.moreKeys;
    b.setAttribute('aria-expanded', String(S.moreKeys));
    b.classList.toggle('on', S.moreKeys);
    updateChrome();
    layout();
    return;
  }
  if (k === 'paste') { pasteClipboard(v); return; }
  const mods = (S.ctrl ? 4 : 0) | (S.alt ? 2 : 0);
  let bytes;
  if (k.length > 1) bytes = encode_key(k, mods, (v.term.modes() & M.APP_CURSOR) !== 0);
  else {
    const c = S.ctrl ? ctrl_byte(k) : -1;
    bytes = c >= 0 ? new Uint8Array([c]) : enc.encode(k);
    if (S.alt) bytes = new Uint8Array([27, ...bytes]);
  }
  setCtrl(false); setAlt(false);
  sendInput(v, bytes);
}
// Held arrows, page and delete keys repeat, as on a keyboard.
let keyHeld = null, keyDown = 0;
const releaseKey = () => { clearTimeout(keyHeld); clearInterval(keyHeld); keyHeld = null; };
for (const row of [$('keys'), $('keys2')]) {
  row.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    e.preventDefault(); // keep the soft keyboard up
    // The clipboard is only readable from a click; the second row must stay scrollable.
    if (b.dataset.k === 'paste' || row.id === 'keys2') return;
    releaseKey();
    keyDown = performance.now();
    pressKey(b);
    focusInput();
    if (/^Arrow/.test(b.dataset.k)) keyHeld = setTimeout(() => { keyHeld = setInterval(() => pressKey(b), 60); }, 400);
  });
  // The second row, and assistive tech and keyboards, which click without a pointer.
  row.addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (!b || (row.id === 'keys' && performance.now() - keyDown < 5000 && e.detail !== 0)) return;
    pressKey(b);
    if (e.detail !== 0) focusInput();
  });
}
for (const ev of ['pointerup', 'pointercancel', 'blur']) window.addEventListener(ev, releaseKey, true);
document.addEventListener('visibilitychange', releaseKey);

$('copy').addEventListener('click', copySelection);

// ------------------------------------------------------------------ OSC 52 (owner only)

// A program in a pane wrote the clipboard (OSC 52), or another client of this server copied
// with clipboard sync on. The server sends these to owner connections only. Here they reach
// the system clipboard only by the user's choice: per write (the prompt), for this tab's
// session ("Always this session"), or always (menu setting). Default: ask.
let clipPending = null;
function clipPolicy() {
  return tabLoad('lb.osc52') || load('lb.osc52') || 'ask';
}
function onClipboard(d) {
  if (S.role !== 'owner' || typeof d.text !== 'string' || !d.text) return;
  const pol = clipPolicy();
  if (pol === 'block') return;
  const text = d.text.slice(0, 1 << 20);
  if (pol === 'allow') {
    navigator.clipboard?.writeText(text).then(() => toast(tr('Copied from a program')), () => askClip(text));
    return;
  }
  askClip(text);
}
function askClip(text) {
  clipPending = text;
  const n = [...text].length;
  $('clip-msg').textContent = tr('A program wants to copy {0} characters to your clipboard.', n);
  // Shown as text only, control characters made visible.
  const shown = text.length > 160 ? text.slice(0, 160) + '…' : text;
  $('clip-text').textContent = shown.replace(/[\u0000-\u001f\u007f-\u009f]/g, (c) => (c === '\n' ? '↵' : '·'));
  $('clip').hidden = false;
  // The focus stays where it is: the next Enter was meant for the terminal.
  say($('clip-msg').textContent);
}
function clipDone(write, always) {
  const t = clipPending;
  clipPending = null;
  $('clip').hidden = true;
  if (always) tabStore('lb.osc52', 'allow');
  if (write && t) navigator.clipboard?.writeText(t).then(() => toast(tr('Copied')), () => toast(tr('Copy needs https or localhost')));
  if (!TOUCH) focusInput();
}
$('clip-ok').addEventListener('click', () => clipDone(true, false));
$('clip-always').addEventListener('click', () => clipDone(true, true));
$('clip-no').addEventListener('click', () => clipDone(false, false));

// ------------------------------------------------------------------ menu, install

let installEvent = null;
window.addEventListener('beforeinstallprompt', (e) => { e.preventDefault(); installEvent = e; });
const STANDALONE = matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
function toggleMenu(open) {
  const m = $('menu');
  m.hidden = !(open ?? m.hidden);
  $('more').setAttribute('aria-expanded', String(!m.hidden));
  if (m.hidden) return;
  $('m-clip-row').hidden = S.role !== 'owner';
  $('m-fleets').hidden = S.role !== 'owner';
  $('m-clip').value = load('lb.osc52') || 'ask';
  $('m-speak').checked = S.speak;
  $('m-remember').checked = load('lb.token') === S.token;
  $('m-install').hidden = !installEvent || STANDALONE;
  const ios = !STANDALONE && /iPhone|iPad|iPod/.test(navigator.userAgent);
  $('m-ios').hidden = !ios;
  $('m-ios').textContent = tr(ios && S.role === 'owner' ? 'Alerts need the installed app: Share, then Add to Home Screen.' : 'To install: Share, then Add to Home Screen.');
  showPush();
}
$('more').addEventListener('click', (e) => { e.stopPropagation(); toggleMenu(); });
document.addEventListener('pointerdown', (e) => {
  if (!$('menu').hidden && !e.target.closest('#menu, #more')) toggleMenu(false);
});
$('m-clip').addEventListener('change', (e) => {
  store('lb.osc52', e.target.value === 'ask' ? null : e.target.value);
  tabStore('lb.osc52', null);
});
$('m-speak').addEventListener('change', (e) => {
  S.speak = e.target.checked;
  store('lb.speak', S.speak ? null : '0');
  if (!S.speak) $('live').replaceChildren();
});
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  if (e.target.closest?.('#clip')) { clipDone(false, false); focusInput(); }
  else if (!$('menu').hidden && e.target.closest?.('#menu, #bar')) { toggleMenu(false); $('more').focus(); }
});
$('skip').addEventListener('click', focusInput);
$('m-remember').addEventListener('change', (e) => { store('lb.token', e.target.checked ? S.token : null); showPush(); });
$('menu').addEventListener('click', (e) => {
  const z = e.target.closest('[data-z]')?.dataset.z;
  if (z === undefined) return;
  setZoom(z === '0' ? 1 : S.zoom * (z === '1' ? 1.15 : 1 / 1.15));
  zoomDone();
});
$('m-install').addEventListener('click', async () => {
  if (!installEvent) return;
  installEvent.prompt();
  await installEvent.userChoice.catch(() => {});
  installEvent = null;
  toggleMenu(false);
});
$('reconn').addEventListener('click', wake);

// ------------------------------------------------------------------ alerts on this device

// Off until the owner turns it on here. The browser gives an address at its maker's service and two keys; the
// server sends there, and sw.js shows what comes. Nothing of it is asked for before the box is ticked.
const PUSH = 'PushManager' in window && 'Notification' in window && 'serviceWorker' in navigator && window.isSecureContext;
const PUSH_TAG = 'lb-waits'; // as in sw.js
// A browser that takes its permission back drops the subscription too, so that says whether they are on.
let pushBusy = false;
// What the server said last. The menu opens with it, so that nothing in it moves away from under a finger.
let pushKnown = null;

const b64url = (b) => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const unb64url = (s) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
const pushReg = async () => (await navigator.serviceWorker.getRegistration()) ?? navigator.serviceWorker.ready;
const pushSub = async () => (await pushReg()).pushManager.getSubscription();
const deviceName = () => {
  const ua = navigator.userAgent;
  for (const [re, name] of [[/iPhone/, 'iPhone'], [/iPad/, 'iPad'], [/Android/, 'Android'], [/Macintosh/, 'Mac'], [/Windows/, 'Windows PC']]) {
    if (re.test(ua)) return name === 'Mac' && navigator.maxTouchPoints > 1 ? 'iPad' : name;
  }
  return 'Linux';
};

// What the server knows of this device, or null.
async function pushHere() {
  const sub = await pushSub();
  if (!sub) return null;
  const r = await call('push.status', { device: sub.endpoint });
  return r.devices.find((d) => d.id === r.this) ?? null;
}

async function pushOn(details) {
  const { key } = await call('push.key');
  const reg = await pushReg();
  let sub = await reg.pushManager.getSubscription();
  const old = sub?.options?.applicationServerKey;
  // One that was made for another server is of no use to this one.
  if (sub && old && b64url(old) !== key) { await sub.unsubscribe(); sub = null; }
  sub ??= await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: unb64url(key) });
  const { device } = await call('push.subscribe', {
    endpoint: sub.endpoint, p256dh: b64url(sub.getKey('p256dh')), auth: b64url(sub.getKey('auth')),
    name: deviceName(), details, lang,
  });
  store('lb.push', sub.endpoint);
  return device;
}

async function pushOff() {
  const sub = await pushSub();
  store('lb.push', null);
  if (!sub) return;
  try { await call('push.unsubscribe', { device: sub.endpoint }); } finally { await sub.unsubscribe(); }
}

// The address of a browser can change, and the owner can take a device off the list on the computer.
async function pushCheck() {
  const was = load('lb.push');
  if (!PUSH || !was || S.role !== 'owner') return;
  const sub = await pushSub();
  if (!sub) { store('lb.push', null); return; }
  pushKnown = await pushHere();
  if (pushKnown) return;
  if (sub.endpoint === was) { store('lb.push', null); await sub.unsubscribe(); } else await pushOn(false);
}

function drawPush(d, note) {
  $('m-push-on').checked = !!d;
  $('m-push-ask-row').hidden = $('m-push-test').hidden = !d;
  $('m-push-ask').checked = !!d?.details;
  const on = d?.details ? 'On. Alerts go from your computer, encrypted, through {0}. They say which pane waits and what it asks, also on a locked screen.'
    : 'On. Alerts go from your computer, encrypted, through {0}. They say which pane waits.';
  $('m-push-note').textContent = note ?? (d?.last?.error ? tr('The last alert did not go out: {0}', d.last.error)
    : d ? tr(on, d.service) + (load('lb.token') ? '' : ' ' + tr('Remember this link too, or a tap on an alert asks for it.'))
      : tr('Off. Alerts would go from your computer, encrypted, through the service of this browser\'s maker (Apple, Google, Mozilla or Microsoft). They say which pane waits.'));
}

// One thing at a time; whatever went wrong, the boxes show what is true in the end.
async function pushDo(fn) {
  if (pushBusy) return;
  pushBusy = true;
  for (const id of ['m-push-on', 'm-push-ask', 'm-push-test']) $(id).disabled = true;
  let note;
  try { note = await fn(); } catch (e) { note = tr('This did not work: {0}', String(e?.message || e)); }
  let d = null;
  try { d = await pushHere(); } catch { /* not connected: the note says so */ }
  pushBusy = false;
  for (const id of ['m-push-on', 'm-push-ask', 'm-push-test']) $(id).disabled = false;
  pushKnown = d;
  drawPush(d, note ?? undefined);
}
function showPush() {
  $('m-push').hidden = !PUSH || S.role !== 'owner';
  if ($('m-push').hidden) return;
  if (!pushBusy) drawPush(pushKnown);
  pushDo(async () => {});
}
$('m-push-on').addEventListener('change', (e) => {
  const on = e.target.checked;
  pushDo(async () => {
    if (!on) { await pushOff(); return undefined; }
    $('m-push-note').textContent = tr('One moment…');
    // First of all: browsers ask only as long as the tap is fresh.
    if (await Notification.requestPermission() !== 'granted') {
      return tr('This browser blocks alerts from this page. Allow them in its settings first.');
    }
    await pushOn(false);
    return undefined;
  });
});
$('m-push-ask').addEventListener('change', (e) => {
  const details = e.target.checked;
  pushDo(async () => { await pushOn(details); });
});
$('m-push-test').addEventListener('click', () => pushDo(async () => {
  await call('push.test', { device: (await pushSub())?.endpoint ?? '' });
  return tr('The test alert is on its way.');
}));

// Whoever looks at the page needs no alert any more.
async function clearAlerts() {
  if (!PUSH || document.hidden) return;
  const reg = await navigator.serviceWorker.getRegistration();
  for (const n of await reg?.getNotifications({ tag: PUSH_TAG }) ?? []) n.close();
}
document.addEventListener('visibilitychange', () => { clearAlerts().catch(() => {}); });

// An alert was tapped: its pane, and its question when it still waits.
function showAlerted(pane) {
  showPane(pane);
  if (waits(S.model?.panes?.[pane]) && !$('sheet').open) openSheet('asks');
}
if ('serviceWorker' in navigator) {
  navigator.serviceWorker.addEventListener('message', (e) => {
    const pane = e.data?.lbPane;
    if (!/^p\d+$/.test(pane)) return;
    if (S.model) showAlerted(pane); else S.alerted = pane;
  });
}

// ------------------------------------------------------------------ who waits, and the fleets

// One dialog with two contents. `asks`: the panes that wait for an answer, for everybody who may
// see them; answering is typing, and the server refuses it to view-only links. `fleets`: an
// overview for the owner. What programs print is only ever set as text.
let sheet = null, sheetTimer = null, sheetBusy = false, movedAt = 0;
const cards = new Map(); // pane id -> what askCard returns
// Taps this soon after the list changed were meant for what was there before.
const SETTLE_MS = 500;
const SHEET_MS = 2500;

const waits = (p) => ['approval', 'input', 'bell'].includes(p?.attention?.need);
function updateAsk() {
  const n = Object.values(S.model?.panes || {}).filter(waits).length;
  const b = $('ask');
  if (!n && document.activeElement === b) $('more').focus();
  b.hidden = !n;
  const text = narrow() ? String(n) : tr('{0} waiting', n);
  if (b.textContent === text) return;
  b.textContent = text;
  b.setAttribute('aria-label', tr('Panes that wait for you: {0}', n));
  if (n) say(b.getAttribute('aria-label'));
}

function openSheet(kind) {
  toggleMenu(false);
  sheet = kind;
  cards.clear();
  $('sheet-list').replaceChildren();
  $('sheet-msg').textContent = '';
  $('sheet-title').textContent = tr(kind === 'asks' ? 'Waiting for you' : 'Agent fleets');
  $('sheet').showModal();
  $('sheet-title').focus();
  sheetSoon(0);
}
$('ask').addEventListener('click', () => openSheet('asks'));
$('m-fleets').addEventListener('click', () => openSheet('fleets'));
$('sheet-close').addEventListener('click', () => $('sheet').close());
$('sheet').addEventListener('click', (e) => { if (e.target === $('sheet')) $('sheet').close(); });
$('sheet').addEventListener('close', () => {
  sheet = null;
  clearTimeout(sheetTimer);
  cards.clear();
  // Typed answers do not stay behind.
  $('sheet-list').replaceChildren();
  if (!TOUCH && $('login').hidden) focusInput();
});

// A question can be on its way to the screen when its event comes, and times go on: the open
// sheet looks again now and then.
function sheetSoon(ms = 120) {
  clearTimeout(sheetTimer);
  if (sheet) sheetTimer = setTimeout(refreshSheet, ms);
}
async function refreshSheet() {
  const kind = sheet;
  if (!kind || sheetBusy) return;
  if (S.opened && !document.hidden) {
    sheetBusy = true;
    try {
      const r = await call(kind === 'asks' ? 'attention.list' : 'fleet.list', kind === 'asks' ? { needs: true } : {});
      if (sheet === kind) (kind === 'asks' ? showAsks : showFleets)(kind === 'asks' ? r.panes : r.fleets);
    } catch (e) {
      if (sheet === kind && S.opened) $('sheet-msg').textContent = String(e.message || e);
    } finally { sheetBusy = false; }
  }
  sheetSoon(sheet === kind ? SHEET_MS : 0);
}

function ago(s) {
  if (s < 60) return tr('{0} s', Math.floor(s));
  if (s < 3600) return tr('{0} min', Math.floor(s / 60));
  return s < 172800 ? tr('{0} h', Math.floor(s / 3600)) : tr('{0} d', Math.floor(s / 86400));
}

function button(cls, text, fn) {
  const b = el('button', cls, text);
  b.type = 'button';
  b.onclick = fn;
  return b;
}

// Go to a pane that this page can show.
function showPane(id) {
  for (const s of S.model?.sessions || []) for (const t of s.tabs) {
    if (!paneIds(t.layout).includes(id)) continue;
    $('sheet').close();
    S.session = s.id; S.tab = t.id; S.focus = id;
    renderTabs();
    layout();
    return;
  }
}

// What there is to press and to fill in.
const askForm = (a) => JSON.stringify([a.choices, a.text, a.enter, a.secret]);

function showAsks(rows) {
  const list = $('sheet-list');
  // One that only rang comes after those that ask, also while a question is drawn or has its answer.
  const asks = (r) => r.ask || r.answered || r.drawing;
  rows = rows.filter((r) => asks(r) || waits(r)).sort((a, b) => !asks(a) - !asks(b) || a.since - b.since);
  list.querySelector('.none')?.remove();
  const live = new Set(rows.map((r) => r.pane));
  let moved = false;
  for (const [id, c] of cards) if (!live.has(id)) { c.el.remove(); cards.delete(id); moved = true; }
  const shown = rows.map((r) => {
    let c = cards.get(r.pane);
    // A card stays until its pane asks something else: somebody may be typing into it. The same words
    // under another id are the same to whoever types.
    const stays = c?.made === S.role + lang && (r.ask
      ? c.form === askForm(r.ask) && (c.id === r.ask.id || c.wording === r.ask.wording) : asks(r) || !c.form);
    if (!stays) {
      const n = askCard(r);
      const held = c?.el.contains(document.activeElement);
      c?.el.replaceWith(n.el);
      cards.set(r.pane, n);
      if (held) n.el.querySelector('h3').focus();
      c = n;
      moved = true;
    }
    return c;
  });
  if (arrange(list, shown.map((c) => c.el))) moved = true;
  rows.forEach((r, i) => { if (shown[i].show(r)) moved = true; });
  if (moved) movedAt = performance.now();
  if (!rows.length) list.append(el('li', 'none', tr('Nothing waits for you.')));
}

// Put the cards in this order. The one with the focus stays where it is and the others go around it:
// an element that is moved loses the focus, and a phone closes its keyboard then.
function arrange(list, els) {
  const held = els.find((e) => e.parentNode === list && e.contains(document.activeElement));
  let next = list.firstElementChild, moved = false;
  for (const e of els) {
    while (e === held && next !== held) {
      const other = next;
      next = other.nextElementSibling;
      held.after(other);
      moved = true;
    }
    if (e === next) next = e.nextElementSibling;
    else { list.insertBefore(e, next); moved = true; }
  }
  return moved;
}

// The whole screen of the pane is in the card, the question at its end: that is in view first. Text
// that is no part of the question may change; the reading place stays. Says whether the size changed.
function showQuestion(li, text) {
  const q = li.querySelector('pre');
  const fresh = !q.dataset.shown;
  if (!fresh && q.textContent === text) return false;
  const height = q.offsetHeight, end = q.scrollTop + q.clientHeight >= q.scrollHeight - 2;
  q.dataset.shown = '1';
  q.textContent = text;
  if (fresh || end) q.scrollTop = q.scrollHeight;
  q.onscroll();
  return q.offsetHeight !== height;
}

const CUT = {
  above: 'Not all of it is here: the text goes on above the screen, and the question may begin there.',
  hidden: 'Not all of it is here: the agent left out some of the text. Unfold it in the pane.',
  size: 'Not all of it is here: the text is too long.',
};
const ANSWERED = 'It has its answer. If it goes on waiting, answer in the pane.';
const LOW = 'Its pane is too low to show all of the question. Make it higher, or answer there.';

// The card of a pane that waits. `show` brings a newer row of the list into it, without touching what
// somebody typed, and says whether anything in it moved.
function askCard(r) {
  const name = r.label || r.title || r.pane;
  const li = el('li', 'card');
  const head = el('div', 'head');
  const h = el('h3', '', name);
  h.tabIndex = -1;
  head.append(el('i', 'dot waiting'), h);
  if (r.agent) head.append(el('span', 'dim', r.agent));
  const age = el('span', 'age dim');
  head.append(age, button('small', tr('Show'), () => showPane(r.pane)));
  head.lastChild.setAttribute('aria-label', `${tr('Show')}: ${name}`);
  const state = el('p', 'dim');
  li.append(head, state);
  const ask = r.ask;
  // `open`: it can be answered. `sent`: when it was, from here.
  const c = { el: li, made: S.role + lang, form: ask && askForm(ask), id: null, wording: null, open: false, sent: 0 };
  if (!ask) {
    c.show = (r) => {
      age.textContent = ago(r.elapsed_s);
      const text = tr(r.answered ? ANSWERED : r.low ? LOW : r.drawing ? 'It waits, but its screen is still changing.' : 'It rang the bell.');
      if (state.textContent === text) return false;
      state.textContent = text;
      return true;
    };
    return c;
  }
  state.hidden = true;
  const q = el('pre');
  // Scrolls by keyboard too.
  q.tabIndex = 0;
  q.setAttribute('role', 'group');
  q.setAttribute('aria-label', name);
  const up = button('up', '\u2191', () => { q.scrollTop = 0; q.focus(); });
  up.title = tr('Go to the start of the text');
  up.setAttribute('aria-label', up.title);
  up.hidden = true;
  q.onscroll = () => { up.hidden = q.scrollTop <= 2; };
  const box = el('div', 'q');
  box.append(q, up);
  li.append(box);
  // Next to the buttons, and part of what a screen reader says for each of them.
  const cut = el('p', 'note'), why = el('span');
  why.id = 'cut-' + r.pane;
  cut.append(why, button('small', tr('Open the pane'), () => showPane(r.pane)));
  let input = null;
  const acts = () => li.querySelectorAll('.act button, .act input');
  // Whoever types goes on typing when somebody else has answered: the same may be asked again.
  const enable = () => {
    for (const e of acts()) {
      const off = !!c.sent || (!c.open && e !== input);
      if (off && e === document.activeElement) h.focus();
      e.disabled = off;
    }
  };
  c.show = (r) => {
    age.textContent = ago(r.elapsed_s);
    // Nobody knows yet what comes of it.
    if (!r.ask && !r.answered && !r.low) return false;
    let moved = false;
    if (r.ask) {
      moved = showQuestion(li, r.ask.lines.join('\n'));
      const text = r.ask.cut ? tr(CUT[r.ask.cut] || CUT.above) : '';
      if (why.textContent !== text) {
        why.textContent = text;
        if (text) box.after(cut); else cut.remove();
        for (const e of acts()) if (text) e.setAttribute('aria-describedby', why.id); else e.removeAttribute('aria-describedby');
        moved = true;
      }
      // A server from before 1.0 does not send it.
      c.wording = r.ask.wording || r.ask.id;
      // It is asked again, or another choice is marked: a tap on its way was not meant for this.
      if (r.ask.id !== c.id) { c.id = r.ask.id; c.sent = 0; moved = true; }
    }
    c.open = !!r.ask;
    enable();
    // Most programs go on at once: nothing has to be said about an answer from here until they do not.
    const late = !(c.sent && performance.now() - c.sent < 2000);
    const told = r.low ? tr(LOW) : r.answered && late ? tr(ANSWERED) : '';
    if (state.textContent !== told) { state.textContent = told; state.hidden = !told; moved = true; }
    return moved;
  };
  if (S.role === 'viewer') { li.append(el('p', 'dim', tr('View only: this link cannot answer.'))); return c; }
  const send = async (what) => {
    if (cards.get(r.pane) !== c || c.sent) return;
    if (!c.open || performance.now() - movedAt < SETTLE_MS) {
      $('sheet-msg').textContent = c.open ? tr('Not sent: this has just changed. Press again if you mean it.')
        : tr('Not sent: {0} does not ask that just now.', name);
      return;
    }
    const at = c.sent = performance.now(), typing = !!input && document.activeElement === input;
    enable();
    h.focus();
    let msg;
    try {
      await call('attention.answer', { target: r.pane, ask: c.id, ...what });
      msg = tr('Sent to {0}.', name);
      // The same may be asked again.
      if (input) input.value = '';
    } catch (e) {
      msg = e.code === 'conflict' ? tr('Not sent: {0} does not ask that just now.', name) : tr('Not sent: {0}', e.message);
      if (c.sent === at) {
        c.sent = 0;
        enable();
        if (typing && document.activeElement === h) input.focus();
      }
    }
    $('sheet-msg').textContent = msg;
    sheetSoon(300);
  };
  if (ask.choices.length) {
    const box = el('div', 'act choices');
    for (const c of ask.choices) {
      const b = button('', '', () => send({ choice: c.key }));
      b.append(el('kbd', '', c.key), el('span', '', ask.text ? tr(c.text) : c.text));
      box.append(b);
    }
    li.append(box);
  }
  if (!ask.text && !ask.choices.length) li.append(el('p', 'dim', tr(ask.enter ? 'Ladybird does not know these choices. Enter takes the marked one.'
    : 'Answer in the pane: nobody can tell from here which button is chosen.')));
  if (ask.text) {
    const f = el('form', 'act line');
    input = el('input');
    input.type = ask.secret ? 'password' : 'text';
    input.autocomplete = 'off'; input.spellcheck = false;
    input.setAttribute('autocapitalize', 'off');
    input.placeholder = tr(ask.secret ? 'Password' : 'Your answer');
    input.setAttribute('aria-label', tr('Answer for {0}', name));
    f.append(input, el('button', '', tr('Send')));
    f.onsubmit = (e) => {
      e.preventDefault();
      // Enter alone takes a default or what is marked: only the button that says so sends it.
      if (input.value.trim()) send({ text: input.value });
      else { $('sheet-msg').textContent = tr('Type an answer first.'); input.focus(); }
    };
    li.append(f);
  }
  if (ask.enter) {
    const line = el('div', 'act');
    line.append(button('enter', '\u23ce ' + tr('Press Enter'), () => send({ enter: true })));
    li.append(line);
  }
  return c;
}

const FLEET_DOT = { queued: 'idle', starting: 'working', running: 'working', checking: 'working', done: 'done',
  failed: 'failed', timed_out: 'failed', stopped: 'idle', interrupted: 'failed' };
let fleetsShown = '';
function showFleets(fleets) {
  const list = $('sheet-list');
  // Times aside, nothing is rebuilt while nothing changed: the focus and the reading place stay.
  const now = JSON.stringify([lang, fleets.map((f) => [f, f.attempts.map((a) => a.state)])],
    (k, v) => (k === 'elapsed_s' || k === 'tail' ? undefined : v));
  if (now !== fleetsShown || !list.firstChild) {
    fleetsShown = now;
    const held = document.activeElement?.closest?.('#sheet-list [data-key]')?.dataset.key;
    const top = list.scrollTop;
    list.replaceChildren(...fleets.map(fleetCard));
    if (!fleets.length) list.append(el('li', 'none', tr('No fleets.')));
    list.scrollTop = top;
    if (held) ([...list.querySelectorAll('[data-key]')].find((e) => e.dataset.key === held) || $('sheet-title')).focus();
  }
  for (const f of fleets) for (const a of f.attempts) {
    const e = [...list.querySelectorAll('.age')].find((x) => x.dataset.of === a.id + f.id);
    if (e) e.textContent = a.elapsed_s === null ? '' : ago(a.elapsed_s);
  }
}

function fleetCard(f) {
  const li = el('li', 'card');
  const head = el('div', 'head');
  head.append(el('h3', '', f.title || f.id), el('span', 'dim', tr(f.state)));
  li.append(head, el('p', 'dim', `${f.id} · ${String(f.repo).split('/').pop()} · ${f.into || String(f.base).slice(0, 8)}`));
  for (const w of f.warnings || []) li.append(el('p', 'dim', w));
  const ul = el('ul', 'attempts');
  for (const a of f.attempts) {
    const row = el('li');
    const state = a.waiting ? 'waiting' : a.state;
    const words = [tr(state.replace('_', ' '))];
    if (a.check) words.push(tr('check {0}', tr(a.check.state.replace('_', ' '))));
    if (f.picked === a.id) words.push(tr('chosen'));
    if (a.merged) words.push(tr('merged'));
    if (a.cleaned) words.push(tr('cleaned'));
    const name = el('span', 'name', a.label || a.kind);
    if (a.reason) name.title = a.reason;
    const age = el('span', 'age dim');
    age.dataset.of = a.id + f.id;
    row.append(el('i', 'dot ' + (a.waiting ? 'waiting' : FLEET_DOT[a.state] || 'idle')), name, el('span', 'dim', words.join(' · ')), age);
    if (a.pane && S.model?.panes?.[a.pane]) {
      const b = button('small', tr('Show'), () => showPane(a.pane));
      b.dataset.key = a.id + f.id;
      b.setAttribute('aria-label', `${tr('Show')}: ${a.label || a.kind}`);
      row.append(b);
    }
    ul.append(row);
  }
  li.append(ul);
  return li;
}

// The soft keyboard: iOS shrinks only the visual viewport, so size the page to it (the key
// row then sits right above the keyboard), and drop the bottom safe-area inset meanwhile.
function fitViewport() {
  const vv = window.visualViewport;
  if (!vv) return;
  const r = document.documentElement.style;
  r.setProperty('--vvh', vv.height + 'px');
  r.setProperty('--vvt', vv.offsetTop + 'px');
  document.body.classList.toggle('kb', window.innerHeight - vv.height > 120);
}

let fitTimer = null;
function fitSoon() {
  clearTimeout(fitTimer);
  fitTimer = setTimeout(() => {
    if (!S.fit || S.role !== 'owner') return;
    for (const v of S.views.values()) {
      const m = metrics(clamp(BASE_PX * S.zoom, 4, 48));
      const cols = Math.max(20, Math.floor(((v.box.w - 2 * PAD) * m.dpr) / m.cw));
      const rows = Math.max(5, Math.floor(((v.box.h - 2 * PAD) * m.dpr) / m.ch));
      if (cols !== v.cols || rows !== v.rows) call('pane.resize', { target: v.id, cols, rows }).catch(() => {});
    }
  }, 150);
}
$('fit').addEventListener('click', () => {
  S.fit = !S.fit;
  updateChrome();
  if (S.fit) { fitSoon(); toast(tr('Panes follow this window. The desktop app may change them back.')); }
});

// Pinch (touch), ctrl+wheel (trackpad pinch) and the menu's A-/A+ change the font size.
let zoomQueued = false, zoomSave = null;
function setZoom(z) {
  S.zoom = clamp(z, ZOOM_MIN, ZOOM_MAX);
  if (zoomQueued) return;
  zoomQueued = true;
  requestAnimationFrame(() => {
    zoomQueued = false;
    for (const v of S.views.values()) if (v.box) v.size();
    placeIme();
  });
}
function zoomDone() {
  clearTimeout(zoomSave);
  zoomSave = setTimeout(() => { store('lb.zoom', String(S.zoom)); if (S.fit) fitSoon(); }, 300);
}

let toastTimer = null;
function toast(msg) {
  let t = document.querySelector('.toast');
  if (!t) { t = el('div', 'toast'); $('work').append(t); }
  t.textContent = msg;
  say(msg);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.remove(), 2200);
}

function setConn(s) {
  if (s === 'ok') { clearInterval(pillTimer); $('reconn').hidden = true; }
  const c = $('conn');
  c.className = 'dot' + (s === 'ok' ? ' ok' : s === 'bad' ? ' bad' : '');
  c.title = tr(s === 'ok' ? 'Connected' : s === 'bad' ? 'Reconnecting' : 'Connecting');
  c.setAttribute('aria-label', c.title);
  // What is on screen is old until we are back.
  document.body.classList.toggle('stale', s !== 'ok' && S.views.size > 0);
}

function showLogin(msg) {
  clearTimeout(S.retry);
  S.retry = null;
  clearInterval(pillTimer);
  $('reconn').hidden = true;
  clearTimeout(S.guard);
  if (S.ws) drop(S.ws);
  S.ws = null;
  $('bar').hidden = true;
  $('keys').hidden = true;
  $('keys2').hidden = true;
  $('tail').hidden = true;
  hideSelBar();
  toggleMenu(false);
  if (sheet) $('sheet').close();
  $('ask').hidden = true;
  for (const v of S.views.values()) v.destroy();
  S.views.clear();
  $('login').hidden = false;
  $('login-msg').textContent = msg || tr('Paste a share link or token.');
  $('token').focus();
}

$('login').addEventListener('submit', (e) => {
  e.preventDefault();
  let t = $('token').value.trim();
  const m = t.match(/#(?:.*&)?token=([^&\s]+)/);
  if (m) t = decodeURIComponent(m[1]);
  if (!validToken(t)) { $('login-msg').textContent = tr('That does not look like a Ladybird token.'); return; }
  $('token').value = '';
  S.token = t;
  tabStore('lb.token', t);
  store('lb.token', $('remember').checked ? t : null);
  S.attempt = 0; S.blocked = 0;
  connect();
});

let resizeQueued = false;
function onResize() {
  if (resizeQueued) return;
  resizeQueued = true;
  requestAnimationFrame(() => { resizeQueued = false; renderTabs(); layout(); });
}
window.addEventListener('resize', onResize);
window.visualViewport?.addEventListener('resize', () => { fitViewport(); onResize(); });
window.visualViewport?.addEventListener('scroll', fitViewport);
matchMedia('(prefers-color-scheme: light)').addEventListener?.('change', (e) => {
  if (S.role !== 'owner') applyTheme(e.matches ? THEMES.light : THEMES.dark);
});

// ------------------------------------------------------------------ start

async function main() {
  setLang(browserLang());
  fitViewport();
  // The offline app shell (static files only). Needs a secure context: https or localhost.
  if ('serviceWorker' in navigator && window.isSecureContext) {
    navigator.serviceWorker.register('sw.js').catch(() => {});
  }
  await init();
  measureFont();
  applyTheme(matchMedia('(prefers-color-scheme: light)').matches ? THEMES.light : THEMES.dark);
  // Fonts may load late: re-measure once they're ready.
  document.fonts?.ready.then(() => { measureFont(); atlases.clear(); for (const v of S.views.values()) { v.m = null; v.size(); } });
  S.token = readToken();
  if (!validToken(S.token)) { showLogin(); return; }
  connect();
}
main().catch((e) => { document.body.textContent = 'Ladybird web client failed to start: ' + e; });

// For the headless end-to-end test: read-only peek at the client.
window.__lb = {
  // Not before the first state: until then there are no views, and the role is not known.
  ready: () => S.opened && !!S.model && [...S.views.values()].every((v) => v.attached),
  role: () => S.role,
  text: (paneId) => {
    const v = [...S.views.values()].find((x) => x.id === paneId) || focusView();
    return v ? v.term.text(0, 0, v.rows - 1, v.cols) : null;
  },
  panes: () => [...S.views.values()].map((v) => v.id),
  tabs: () => [...document.querySelectorAll('#tabs .tab')].map((b) => b.textContent),
  modes: (paneId) => [...S.views.values()].find((x) => x.id === paneId)?.term.modes(),
  images: () => [...IMG.cache.values()].map((e) => ({ w: e.w, h: e.h, fmt: e.fmt, state: e.state })),
  placements: (paneId) => ([...S.views.values()].find((x) => x.id === paneId) || focusView())?.placements() ?? [],
  zoom: () => S.zoom,
  selection: () => focusView()?.selectionText() ?? '',
  size: () => { const v = focusView(); return v && [v.cols, v.rows]; },
  // Lines scrolled back into local history (0 = following the live screen).
  offset: (paneId) => ([...S.views.values()].find((x) => x.id === paneId) || focusView())?.term.display_offset() ?? 0,
  // Canvas pixel (device px) at a cell's centre, for readback checks.
  cellPixel: (paneId, row, col) => {
    const v = [...S.views.values()].find((x) => x.id === paneId) || focusView();
    if (!v?.m) return null;
    const { cw, ch } = v.m;
    return [...v.ctx.getImageData(Math.floor((col + 0.5) * cw), Math.floor((row + 0.5) * ch), 1, 1).data];
  },
  // All pixels of a cell, to compare one with another.
  cellImage: (paneId, row, col) => {
    const v = [...S.views.values()].find((x) => x.id === paneId) || focusView();
    if (!v?.m) return null;
    const { cw, ch } = v.m;
    return v.ctx.getImageData(Math.round(col * cw), Math.round(row * ch), Math.floor(cw), Math.floor(ch)).data.join();
  },
};
