import { Fold, Layer, TextMap, geometry } from '/pager.js';

const $ = (id) => document.getElementById(id);
const ui = Object.fromEntries(
  ['shelf', 'crumbs', 'shelf-body', 'reader', 'topbar', 'bar-title', 'stage', 'scroller', 'article', 'status',
    'st-left', 'st-right', 'scrim', 'toc', 'settings', 'lightbox', 'toast', 'chapter-nav'].map((id) => [id, $(id)]),
);

// ---------------------------------------------------------------------------
// 小工具

const store = {
  get(key, fallback) {
    try {
      return JSON.parse(localStorage.getItem(`shosai:${key}`)) ?? fallback;
    } catch {
      return fallback;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(`shosai:${key}`, JSON.stringify(value));
    } catch { /* 無痕模式等：這次用得了就好 */ }
  },
};

const enc = (p) => p.split('/').map(encodeURIComponent).join('/');
const fileUrl = (p) => `/api/file?p=${enc(p)}`;

function el(tag, props = {}, ...children) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
}

async function api(path, params = {}) {
  const q = Object.entries(params).map(([k, v]) => `${k}=${enc(v)}`).join('&');
  const r = await fetch(`${path}?${q}`);
  if (!r.ok) throw new Error((await r.text()) || `伺服器回應 ${r.status}`);
  return r.json();
}

const device = store.get('device') ?? Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16).padStart(2, '0')).join('');
store.set('device', device);

const settings = {
  size: 19, lh: 1.8, indent: 2, font: 'serif', spread: 1, theme: 'auto', bookMode: 'v', noteMode: 'scroll', toc: 1,
  // 系統要求減少動態效果時預設關掉，但設定裡可以自己打開
  anim: matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 1,
  ...store.get('settings', {}),
};

function applyTheme() {
  const root = document.documentElement;
  if (settings.theme === 'auto') delete root.dataset.theme;
  else root.dataset.theme = settings.theme;
  root.dataset.font = settings.font;
  root.style.setProperty('--indent', `${settings.indent}em`);
  document.querySelector('meta[name=theme-color]').content = getComputedStyle(root).getPropertyValue('--desk').trim();
}
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', applyTheme);

// ---------------------------------------------------------------------------
// 書櫃

let route = 0; // 換頁時加一：慢回來的舊請求不能蓋掉新畫面

function openPath(item) {
  if (item.kind === 'dir') location.hash = `#/dir/${enc(item.path)}`;
  else if (item.kind === 'pdf') window.open(fileUrl(item.path), '_blank', 'noopener');
  else location.hash = `#/read/${enc(item.path)}`;
}

function card(item, sub) {
  const cover = el('div', { className: `cover ${item.kind}` });
  if (item.cover) cover.append(el('img', { src: fileUrl(item.cover), alt: '', loading: 'lazy' }));
  else cover.append(el('span', { textContent: item.name }));
  const c = el('button', { className: 'card', onclick: () => openPath(item) }, cover,
    el('span', { className: 'card-name', textContent: item.name }),
    el('span', { className: 'card-sub', textContent: sub }));
  return c;
}

async function showShelf(path) {
  const mine = ++route;
  ui.reader.hidden = true;
  ui.shelf.hidden = false;
  document.title = '書齋';
  const [list, progress] = await Promise.all([api('/api/list', { p: path }), api('/api/progress')]);
  if (mine !== route) return;

  const parts = path ? path.split('/') : [];
  ui.crumbs.replaceChildren(el('a', { href: '#/', textContent: '書櫃' }));
  parts.forEach((name, i) => {
    ui.crumbs.append(' › ', el('a', { href: `#/dir/${enc(parts.slice(0, i + 1).join('/'))}`, textContent: name }));
  });

  const body = document.createDocumentFragment();
  const percent = (p) => `${Math.round(p.percent * 100)}%`;
  if (!path) {
    const recent = Object.entries(progress).sort((a, b) => b[1].updated - a[1].updated).slice(0, 4);
    if (recent.length) {
      body.append(el('h2', { textContent: '繼續閱讀' }));
      body.append(el('div', { className: 'recent' }, ...recent.map(([book, p]) =>
        el('button', { className: 'resume', onclick: () => (location.hash = `#/read/${enc(book)}`) },
          el('strong', { textContent: p.book_title }),
          el('span', { textContent: `${p.chapter_title}　${percent(p)}` }),
          Object.assign(el('progress', { max: 1, value: p.percent }), { ariaLabel: '進度' })))));
    }
  }
  const groups = [['書', ['book']], ['資料夾', ['dir']], ['文章', ['note']], ['PDF', ['pdf']]];
  for (const [title, kinds] of groups) {
    const items = list.items.filter((i) => kinds.includes(i.kind));
    if (!items.length) continue;
    body.append(el('h2', { textContent: title }));
    const small = title !== '書';
    body.append(el('div', { className: small ? 'rows' : 'cards' }, ...items.map((i) => {
      const read = progress[i.path];
      const sub = [i.count ? `${i.count} 篇` : '', read ? percent(read) : ''].filter(Boolean).join(' · ');
      if (!small) return card(i, sub);
      return el('button', { className: `item ${i.kind}`, onclick: () => openPath(i) },
        el('span', { textContent: i.name }), el('span', { className: 'card-sub', textContent: sub }));
    })));
  }
  if (!list.items.length) body.append(el('p', { className: 'empty', textContent: '這裡沒有可以讀的東西。' }));
  if (path && list.readable) {
    body.append(el('button', {
      className: 'btn whole', textContent: '把整個資料夾當成一本書讀',
      onclick: () => (location.hash = `#/read/${enc(path)}`),
    }));
  }
  ui['shelf-body'].replaceChildren(body);
}

// ---------------------------------------------------------------------------
// 閱讀

/** 開著的書。`pos` 是最後確定的位置：{ chapter（第幾章）, offset, total } */
let book = null;
let layers = null;
let fold = null;
let geo = null;
let articleMap = null;
let turning = null;

const mode = () => (book?.single ? settings.noteMode : settings.bookMode);
const paged = () => mode() !== 'scroll';
const view = () => (paged() ? 'novel' : 'rich');

async function openBook(path) {
  const mine = ++route;
  const [info, progress] = await Promise.all([api('/api/book', { p: path }), api('/api/progress')]);
  if (mine !== route) return;
  if (!info.chapters.length) throw new Error('這本書裡沒有文章');
  const single = info.chapters.length === 1 && info.chapters[0].path === path;
  const sum = info.chapters.reduce((n, c) => n + c.words, 0);
  // 封面與目錄當成最前面的一章，路徑是空的
  if (!single) info.chapters.unshift({ path: '', title: '封面與目錄', volume: null, words: 0, front: true });
  book = { ...info, single, html: new Map(), mine, sum };

  // 上次離線時沒送出去的進度比伺服器新，就用這台的
  const remote = progress[path];
  const local = store.get(`pos:${path}`);
  const useLocal = local?.dirty && (!remote || remote.device === device || remote.updated <= local.base);
  const at = useLocal ? local.position : remote;
  book.base = remote?.updated ?? 0;
  book.pos = { chapter: 0, offset: 0, total: 0, ...(at && locate(at)) };
  book.moved = !!useLocal;

  ui.shelf.hidden = true;
  ui.reader.hidden = false;
  document.title = `${info.title}｜書齋`;
  ui['bar-title'].textContent = info.title;
  buildToc();
  showBars(false);
  closePanels();
  await layout();
  if (useLocal) save();
}

/** 存下來的位置對應到第幾章；那一章不見了就從頭。 */
function locate(p) {
  const chapter = book.chapters.findIndex((c) => c.path === p.chapter);
  return chapter < 0 ? null : { chapter, offset: p.offset, total: p.total };
}

/** 章節的 HTML（留著前後幾章，翻頁才不用等）。 */
function fetchChapter(i, kind = view()) {
  const key = `${kind}:${i}`;
  let hit = book.html.get(key);
  if (!hit) {
    const c = book.chapters[i];
    hit = { ready: null };
    const owner = book;
    hit.promise = (c.front ? Promise.resolve({ html: frontHtml() }) : api('/api/chapter', { p: c.path, view: kind })).then(
      (r) => (hit.ready = { html: r.html, title: c.title, book: book?.title ?? '' }),
      (e) => {
        owner.html.delete(key);
        throw e;
      },
    );
    book.html.set(key, hit);
    if (book.html.size > 12) book.html.delete(book.html.keys().next().value);
  }
  return hit;
}

/** 直排時一兩位數字橫著並排（縱中橫）。 */
const upright = (text) => text.split(/(?<![\w.])(\d{1,2})(?![\w.])/).map((s, i) => (i % 2 ? el('span', { className: 'tcy', textContent: s }) : s));

/** 封面與目錄頁。 */
function frontHtml() {
  const page = el('div');
  if (book.cover) page.append(el('figure', { className: 'plate' }, el('img', { src: fileUrl(book.cover), alt: '封面' })));
  else page.append(el('div', { className: 'title-page' }, el('h1', { textContent: book.title }), el('p', { textContent: book.author })));
  page.append(el('h1', { textContent: '目　錄' }));
  let volume = null;
  book.chapters.forEach((c, i) => {
    if (c.front) return;
    if (c.volume && c.volume !== volume) page.append(el('p', { className: 'toc-volume' }, ...upright(c.volume)));
    volume = c.volume;
    const a = el('a', {}, ...upright(c.title));
    a.dataset.goto = i;
    page.append(el('p', { className: 'toc-line' }, a));
  });
  return page.innerHTML;
}

/** 依目前的設定與畫面大小重新排版，停在同一個地方。 */
async function layout() {
  if (!book) return;
  const owner = book;
  stopTurn();
  const isPaged = paged();
  ui.stage.hidden = !isPaged;
  ui.scroller.hidden = isPaged;
  const want = { ...book.pos };
  const ch = await fetchChapter(want.chapter).promise;
  if (book !== owner || want.chapter !== book.pos.chapter || paged() !== isPaged) return;
  if (isPaged) {
    if (!layers) {
      layers = [new Layer(ui.stage), new Layer(ui.stage)];
      fold = new Fold(ui.stage);
      resetLayers();
    }
    geo = geometry(ui.stage, { ...settings, mode: mode() });
    const cur = layers[0];
    cur.load(ch, geo, layerKey(want.chapter));
    cur.show(want.end ? cur.count - 1 : cur.pageOf(scaled(want, cur.map.total)));
    book.pos = { ...want, end: false, total: cur.map.total, offset: want.end ? cur.offset() : scaled(want, cur.map.total) };
    ui.stage.focus({ preventScroll: true });
  } else {
    showArticle(ch, want);
    ui.scroller.focus({ preventScroll: true });
  }
  refreshStatus();
  prefetch();
}

/** 內容改過或換了模式，總字數不同時依比例換算。 */
const scaled = (p, total) => (!p.total || p.total === total ? p.offset : Math.round((p.offset / p.total) * total));

const layerKey = (i) =>
  [book.mine, i, geo.W, geo.H, geo.vertical, geo.per, geo.fs, geo.pitch, settings.indent, settings.font].join('|');

function prefetch() {
  const i = book.pos.chapter;
  for (const n of [i + 1, i - 1]) if (book.chapters[n]) fetchChapter(n).promise.catch(() => {});
  if (!paged()) return;
  // 閒下來時先把下一面排好，滑動時才跟手
  const run = window.requestIdleCallback ?? ((f) => setTimeout(f, 120));
  const owner = book;
  run(() => {
    if (book === owner && paged() && !turning && layers && prepare(true)) layers[1].offset();
  });
}

/** 在備用的那一層排好下一面（或上一面）。沒有了、或那一章還沒下載好就回傳 null。 */
function prepare(forward) {
  const [cur, spare] = layers;
  if (!cur.key) return null;
  let chapter = book.pos.chapter;
  let page = cur.page + (forward ? geo.per : -geo.per);
  if (forward ? cur.last : cur.page === 0) {
    chapter += forward ? 1 : -1;
    if (!book.chapters[chapter]) return null;
    page = forward ? 0 : Infinity;
  }
  const ch = fetchChapter(chapter).ready;
  if (!ch) return null;
  spare.load(ch, geo, layerKey(chapter));
  spare.show(page);
  return { chapter, forward };
}

/** 手機寬度的翻頁長度（毫秒）：平常、最快；兩次近到 SNAP 以內就直接換頁。 */
const TURN = 700;
const TURN_FAST = 300;
const SNAP = 60;
/** 紙越寬翻得越久：同樣的時間走更遠，每一格跳得太大，看起來就像卡頓。 */
const pace = (ms) => ms * Math.min(1.5, Math.max(1, Math.sqrt(geo.pageW / 360)));

/** 畫出翻到一半的樣子。`p`：往目的地翻了多少（0–1）。 */
function place(p, t) {
  const [cur, spare] = layers;
  if (t.forward) fold.draw(cur, spare, p);
  else fold.draw(spare, cur, 1 - p);
  t.p = p;
}

/** 從現在的位置翻到 `to`（1 = 翻過去，0 = 放回來）。 */
function animate(t, to, ms, done) {
  const from = t.p ?? 0;
  const span = Math.max(120, ms * Math.abs(to - from));
  // 從頭翻：慢慢起步、慢慢收尾。手指放開後接著翻：紙本來就在動，只要收尾
  const ease = from ? (k) => 1 - (1 - k) ** 2 : (k) => k * k * (3 - 2 * k);
  const steps = Array.from({ length: 33 }, (_, i) => from + (to - from) * ease(i / 32));
  const [cur, spare] = layers;
  const end = () => turning === t && done();
  const played = t.forward ? fold.play(cur, spare, steps, span) : fold.play(spare, cur, steps.map((p) => 1 - p), span);
  // 中途被打斷時動畫會取消，不必理會
  played.then(end, () => {});
  // 分頁在背景時動畫可能不會走：時間到了照樣翻完
  setTimeout(end, span + 1000);
}

/** 翻頁。`ready`：手指已經拖到一半的那一次；`hurry`：按住按鍵連續翻，不播動畫。 */
async function turn(forward, ready = null, hurry = false) {
  if (turning) finishTurn();
  const owner = book;
  let t = ready ?? prepare(forward);
  if (!t) {
    const next = book.pos.chapter + (forward ? 1 : -1);
    if (!book.chapters[next]) {
      resetLayers();
      note(forward ? '已經是最後一頁' : '已經是第一頁');
      return;
    }
    const at = layers[0].page;
    await fetchChapter(next).promise;
    // 等下載的時候又翻了頁或離開了
    if (book !== owner || turning || layers[0].page !== at || !paged()) return;
    t = prepare(forward);
    if (!t) return;
  }
  turning = t;
  const since = performance.now() - (turn.last ?? -Infinity);
  turn.last = performance.now();
  if (!settings.anim || hurry || since < SNAP) return finishTurn();
  // 連續翻：在下一次點下去之前剛好翻完
  animate(t, 1, Math.max(TURN_FAST, Math.min(pace(TURN), since * 0.85)), finishTurn);
}

/** 拖得不夠遠就放手：紙落回原位。 */
function release(t) {
  if (!t || !settings.anim) return resetLayers();
  t.undo = true;
  turning = t;
  animate(t, 0, pace(TURN_FAST), finishTurn);
}

function finishTurn() {
  const t = turning;
  turning = null;
  if (t.undo) return resetLayers();
  layers.reverse();
  resetLayers();
  const cur = layers[0];
  book.pos = { chapter: t.chapter, offset: cur.offset(), total: cur.map.total };
  moved();
  prefetch();
}

function stopTurn() {
  if (turning) finishTurn();
  else if (layers) resetLayers();
}

function resetLayers() {
  fold.clear(layers);
  // 備用的那一面墊在下面、不藏起來：瀏覽器才會先把它畫好，翻頁的第一格就不用等
  layers.forEach((l, i) => {
    l.el.style.transform = '';
    l.el.style.visibility = '';
    l.el.style.zIndex = i ? 0 : 1;
    l.el.ariaHidden = i > 0 ? 'true' : null;
  });
}

/** 跳到某一章的某個位置。 */
async function go(chapter, offset = 0, total = 0, end = false) {
  if (!book.chapters[chapter]) return;
  if (turning) finishTurn();
  book.pos = { chapter, offset, total, end };
  await layout();
  moved();
}

// 捲動模式 -------------------------------------------------------------------

function showArticle(ch, want) {
  const a = ui.article;
  a.className = 'prose rich';
  a.style.fontSize = `${settings.size}px`;
  a.style.lineHeight = settings.lh;
  const key = `${book.mine}|${want.chapter}`;
  if (a.dataset.key !== key) {
    a.dataset.key = key;
    a.innerHTML = ch.html;
    // 原稿自己打的段首空白拿掉，縮排統一由設定決定
    for (const p of a.querySelectorAll('p')) {
      const t = p.firstChild;
      if (t?.nodeType === Node.TEXT_NODE) t.data = t.data.replace(/^[\s\u3000]+/, '');
    }
    // 插圖載入後會把下面的文字推開：還沒捲動之前補回原本的位置
    for (const img of a.querySelectorAll('img')) {
      if (!img.complete) img.addEventListener('load', () => a.dataset.key === key && !book.touched && scrollTo(book.pos), { once: true });
    }
    articleMap = new TextMap(a);
  }
  const offset = scaled(want, articleMap.total);
  book.pos = { chapter: want.chapter, offset, total: articleMap.total };
  book.touched = false;
  scrollTo(book.pos);
  const [prev, next] = ui['chapter-nav'].children;
  prev.disabled = !book.chapters[want.chapter - 1];
  next.disabled = !book.chapters[want.chapter + 1];
  ui['chapter-nav'].hidden = book.chapters.length < 2;
}

function scrollTo(pos) {
  const box = ui.scroller;
  if (!pos.offset) return void (box.scrollTop = 0);
  const r = articleMap.rect(pos.offset);
  if (r) box.scrollTop += r.top - box.getBoundingClientRect().top - 24;
}

let scrollTimer = 0;
ui.scroller.addEventListener('scroll', () => {
  if (!book?.touched) return;
  clearTimeout(scrollTimer);
  scrollTimer = setTimeout(() => {
    if (!book || paged() || ui.reader.hidden) return;
    const box = ui.scroller;
    const top = box.getBoundingClientRect().top + 4;
    const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
    const offset = box.scrollTop < 4 ? 0 : atEnd ? articleMap.total : articleMap.first((r) => r.bottom > top);
    if (offset === book.pos.offset) return;
    book.pos = { ...book.pos, offset, total: articleMap.total };
    moved();
  }, 120);
}, { passive: true });
for (const e of ['wheel', 'touchmove', 'keydown', 'pointerdown']) {
  ui.scroller.addEventListener(e, () => book && (book.touched = true), { passive: true });
}

// 狀態與進度 -----------------------------------------------------------------

function percent() {
  const { chapter, offset, total } = book.pos;
  // 翻到全書最後一面就是讀完了
  const box = ui.scroller;
  const atEnd = paged() ? layers?.[0].key && layers[0].last : box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
  if (chapter === book.chapters.length - 1 && atEnd) return 1;
  const words = (i) => (book.sum ? book.chapters[i].words : 1);
  let done = total ? (offset / total) * words(chapter) : 0;
  for (let i = 0; i < chapter; i++) done += words(i);
  return Math.min(1, done / (book.sum || book.chapters.length));
}

function refreshStatus() {
  const c = book.chapters[book.pos.chapter];
  const cur = paged() && layers[0];
  ui['st-left'].hidden = book.single;
  ui['st-left'].textContent = `☰　${[c.volume, c.title].filter(Boolean).join('　')}`;
  ui['st-right'].textContent = [cur && `${cur.page + 1} / ${cur.count} 頁`, `${Math.round(percent() * 100)}%`].filter(Boolean).join('　');
  if (ui.toc.dataset.at !== String(book.pos.chapter)) {
    ui.toc.dataset.at = book.pos.chapter;
    for (const a of ui.toc.querySelectorAll('[data-i]')) a.toggleAttribute('aria-current', +a.dataset.i === book.pos.chapter);
    revealCurrent('nearest');
  }
}

let saveTimer = 0;
function moved() {
  book.moved = true;
  refreshStatus();
  clearTimeout(saveTimer);
  saveTimer = setTimeout(save, 700);
}

let saving = Promise.resolve();
/** 送出進度。一次只送一個，免得先後顛倒。 */
function save() {
  clearTimeout(saveTimer);
  const b = book;
  if (!b?.moved) return saving;
  b.moved = false;
  const c = b.chapters[b.pos.chapter];
  const position = {
    chapter: c.path, offset: b.pos.offset, total: b.pos.total, percent: percent(),
    book_title: b.title, chapter_title: c.title, device,
  };
  store.set(`pos:${b.path}`, { position, base: b.base, dirty: true });
  const job = async () => {
    try {
      const r = await fetch('/api/progress', {
        method: 'PUT', keepalive: true, headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ book: b.path, base: b.base, position }),
      });
      if (r.status === 409) {
        const other = await r.json();
        offer(b, other);
      } else if (r.ok) {
        b.base = (await r.json()).updated;
      } else return;
      const now = store.get(`pos:${b.path}`);
      if (now?.position.offset === position.offset && now.position.chapter === position.chapter) {
        store.set(`pos:${b.path}`, { position, base: b.base, dirty: false });
      }
    } catch { /* 沒有網路：留在這台，下次開書時再送 */ }
  };
  return (saving = saving.then(job));
}

/** 別的裝置讀到別的地方：問要不要跳過去，不自動移動。 */
function offer(b, other) {
  b.base = other.updated;
  if (book !== b) return;
  const at = locate(other);
  if (!at || (at.chapter === b.pos.chapter && at.offset === b.pos.offset)) return;
  note(`另一台裝置讀到「${other.chapter_title}」${Math.round(other.percent * 100)}%`, () => go(at.chapter, at.offset, at.total));
}

document.addEventListener('visibilitychange', async () => {
  if (!book) return;
  if (document.hidden) return void save();
  const b = book;
  try {
    const other = (await api('/api/progress'))[b.path];
    if (other && other.device !== device && other.updated > b.base) offer(b, other);
  } catch { /* 沒有網路 */ }
});
window.addEventListener('pagehide', save);

let toastTimer = 0;
function note(text, action) {
  const [span, jump, close] = ui.toast.children;
  span.textContent = text;
  jump.hidden = close.hidden = !action;
  jump.onclick = () => {
    ui.toast.hidden = true;
    action();
  };
  close.onclick = () => (ui.toast.hidden = true);
  ui.toast.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (ui.toast.hidden = true), action ? 15000 : 2000);
}

const fail = (e) => note(e instanceof TypeError ? '連不到書齋伺服器' : e.message);
window.addEventListener('unhandledrejection', (e) => fail(e.reason));

// ---------------------------------------------------------------------------
// 目錄、設定

const num = (n) => n.toLocaleString('en-US');

function buildToc() {
  const chapters = book.chapters;
  const row = (c, i) => {
    const b = el('button', { className: 'toc-item', onclick: () => {
      closePanels();
      go(i).catch(fail);
    } }, el('span', { textContent: c.title }), el('small', { textContent: c.front ? '' : num(c.words) }));
    b.dataset.i = i;
    return b;
  };
  const n = chapters.filter((c) => !c.front).length;
  const out = [el('h2', { textContent: book.title })];
  if (book.author) out.push(el('p', { textContent: book.author }));
  out.push(el('p', { textContent: `共 ${num(n)} 章　·　${num(book.sum)} 字` }));
  for (let i = 0; i < chapters.length; ) {
    // 一卷一組，可以收合
    const { volume } = chapters[i];
    let end = i;
    while (end < chapters.length && chapters[end].volume === volume) end++;
    const rows = chapters.slice(i, end).map((c, k) => row(c, i + k));
    if (volume) {
      const words = chapters.slice(i, end).reduce((s, c) => s + c.words, 0);
      out.push(el('details', { open: true }, el('summary', {}, el('span', { textContent: volume }), el('small', { textContent: `${num(words)} 字` })), ...rows));
    } else out.push(...rows);
    i = end;
  }
  ui.toc.replaceChildren(...out);
}

function openPanel(p) {
  closePanels();
  p.hidden = ui.scrim.hidden = false;
  if (p === ui.toc) revealCurrent('center');
}
function closePanels() {
  ui.settings.hidden = ui.scrim.hidden = true;
  dockToc();
}
ui.scrim.onclick = closePanels;

/** 畫面夠寬時目錄固定在左邊（像桌面版），窄的畫面才蓋在書頁上。 */
const wide = matchMedia('(min-width: 1000px)');
function dockToc() {
  const dock = !!book && !book.single && wide.matches && !!settings.toc;
  const was = ui.toc.classList.contains('docked');
  ui.toc.classList.toggle('docked', dock);
  document.body.classList.toggle('toc-docked', dock);
  ui.toc.hidden = !dock;
  if (dock && !was) revealCurrent('center');
}
wide.addEventListener('change', closePanels);
function toggleToc() {
  if (!book || book.single) return;
  if (!wide.matches) return openPanel(ui.toc);
  settings.toc = settings.toc ? 0 : 1;
  store.set('settings', settings);
  closePanels();
}
function revealCurrent(block) {
  const cur = ui.toc.querySelector('[aria-current]');
  if (!cur || ui.toc.hidden) return;
  if (block === 'center') cur.closest('details')?.setAttribute('open', '');
  cur.scrollIntoView({ block });
}

const setting = (key) => (key === 'mode' ? (book ? mode() : settings.bookMode) : settings[key]);
function refreshSettings() {
  for (const seg of ui.settings.querySelectorAll('.seg')) {
    for (const b of seg.children) b.setAttribute('aria-pressed', String(setting(seg.dataset.set)) === b.value);
  }
  for (const s of ui.settings.querySelectorAll('.step')) s.querySelector('output').textContent = settings[s.dataset.step];
}
function change(key, value) {
  if (key === 'mode') key = book?.single ? 'noteMode' : 'bookMode';
  settings[key] = value;
  store.set('settings', settings);
  applyTheme();
  refreshSettings();
  if (book && key !== 'theme' && key !== 'anim') layout().catch(fail);
}
ui.settings.addEventListener('click', (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  const box = b.parentElement;
  if (box.dataset.set) change(box.dataset.set, ['indent', 'spread', 'anim'].includes(box.dataset.set) ? +b.value : b.value);
  else {
    const [min, max] = { size: [12, 40], lh: [1.3, 2.6] }[box.dataset.step];
    const v = settings[box.dataset.step] + +b.value;
    change(box.dataset.step, Math.round(Math.min(max, Math.max(min, v)) * 10) / 10);
  }
});

function showBars(on) {
  ui.reader.classList.toggle('bars', on);
}
// 電腦上工具列一直都在，點中間就開關目錄（和桌面版一樣）
const fixedBar = matchMedia('(min-width: 1000px) and (hover: hover)');
const toggleBars = () => fixedBar.matches ? toggleToc() : showBars(!ui.reader.classList.contains('bars'));

const actions = {
  home: () => (location.hash = `#/dir/${enc(book.path.split('/').slice(0, -1).join('/'))}`),
  toc: toggleToc,
  settings: () => { refreshSettings(); openPanel(ui.settings); },
  full: () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()),
  prev: () => go(book.pos.chapter - 1),
  next: () => go(book.pos.chapter + 1),
};
document.addEventListener('click', (e) => {
  const act = e.target.closest('[data-act]')?.dataset.act;
  if (act) Promise.resolve(actions[act]()).catch(fail);
});

// ---------------------------------------------------------------------------
// 操作

/** 手指點到的東西。只看現在這一面：備用的那一面就墊在下面。 */
const onPage = (e, what) =>
  document.elementsFromPoint(e.clientX, e.clientY).find((n) => n.matches(what) && layers[0].el.contains(n));
const onImage = (e) => onPage(e, '.prose img:not(.math)');
function zoom(img) {
  const big = ui.lightbox.firstElementChild;
  big.src = img.src;
  ui.lightbox.classList.remove('big');
  ui.lightbox.hidden = false;
}
ui.lightbox.onclick = (e) => {
  // 點圖片放大／還原，點旁邊關掉
  if (e.target.nodeName === 'IMG') ui.lightbox.classList.toggle('big');
  else ui.lightbox.hidden = true;
};

let drag = null;
ui.stage.addEventListener('pointerdown', (e) => {
  if (e.button || !layers?.[0].key) return;
  if (!e.isPrimary) {
    // 第二根手指：不是翻頁
    if (drag) cancelDrag();
    return;
  }
  drag = { id: e.pointerId, x: e.clientX, y: e.clientY, at: performance.now(), dx: 0, t: null };
});
ui.stage.addEventListener('pointermove', (e) => {
  if (drag?.id !== e.pointerId) return;
  const [dx, dy] = [e.clientX - drag.x, e.clientY - drag.y];
  if (!drag.on) {
    if (Math.hypot(dx, dy) < 10) return;
    if (Math.abs(dy) > Math.abs(dx)) return void (drag = null);
    if (turning) finishTurn();
    drag.on = true;
    ui.stage.setPointerCapture(e.pointerId);
  }
  const forward = dx > 0 === geo.vertical;
  if (forward !== drag.forward) {
    drag.forward = forward;
    resetLayers();
    drag.t = prepare(forward);
  }
  drag.dx = dx;
  // 手指滑過大半個畫面就是翻完一頁
  if (drag.t && settings.anim) place(Math.min(1, Math.abs(dx) / (geo.W * 0.9)), drag.t);
  else if (!drag.t) {
    fold.clear(layers);
    // 沒有下一頁了：底下那一面是舊的，不能露出來
    layers[1].el.style.visibility = 'hidden';
    layers[0].el.style.transform = `translateX(${dx / 4}px)`;
  }
});
function cancelDrag() {
  drag = null;
  if (layers) resetLayers();
}
ui.stage.addEventListener('pointercancel', cancelDrag);
ui.stage.addEventListener('pointerup', (e) => {
  if (drag?.id !== e.pointerId) return;
  const d = drag;
  drag = null;
  if (d.on) {
    const speed = Math.abs(d.dx) / (performance.now() - d.at);
    if (Math.abs(d.dx) > geo.W * 0.25 || (Math.abs(d.dx) > 24 && speed > 0.35)) turn(d.forward, d.t).catch(fail);
    else release(d.t);
    return;
  }
  const link = onPage(e, '[data-goto]');
  if (link) return void go(+link.dataset.goto).catch(fail);
  const x = (e.clientX - ui.stage.getBoundingClientRect().left) / geo.W;
  if (x > 0.3 && x < 0.7) {
    // 插圖頁的上下兩端留給工具列，中間才是放大
    const y = (e.clientY - ui.stage.getBoundingClientRect().top) / geo.H;
    const img = y > 0.2 && y < 0.8 && onImage(e);
    if (img) zoom(img);
    else toggleBars();
  } else turn(x > 0.7 !== geo.vertical).catch(fail);
});

let wheel = 0;
let wheelAt = 0;
ui.stage.addEventListener('wheel', (e) => {
  if (e.ctrlKey) return;
  e.preventDefault();
  if (!layers?.[0].key) return;
  const now = performance.now();
  if (now - wheelAt > 300) wheel = 0;
  wheelAt = now;
  const d = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX * (geo.vertical ? -1 : 1);
  wheel += e.deltaMode ? d * 40 : d;
  if (Math.abs(wheel) < 90) return;
  turn(wheel > 0).catch(fail);
  wheel = 0;
}, { passive: false });

ui.scroller.addEventListener('click', (e) => {
  const to = e.target.closest('[data-goto]');
  if (to) return void go(+to.dataset.goto).catch(fail);
  const link = e.target.closest('a[href]');
  if (link) return followLink(e, link);
  if (e.target.closest('button, summary, input')) return;
  if (e.target.matches('img:not(.math)')) return zoom(e.target);
  if (getSelection().isCollapsed) toggleBars();
});

/** 文章裡的連結：錨點就地捲過去，連到書庫裡的文章就在書齋裡打開，其他開新分頁。 */
function followLink(e, link) {
  e.preventDefault();
  const href = link.getAttribute('href');
  if (href.startsWith('#')) {
    let id = href.slice(1);
    try {
      id = decodeURIComponent(id);
    } catch { /* 就用原本的 */ }
    book.touched = true;
    return ui.article.querySelector(`[id="${CSS.escape(id)}"]`)?.scrollIntoView();
  }
  if (/^[a-z][a-z0-9+.-]*:|^\/\//i.test(href)) {
    if (/^(https?|mailto):|^\/\//i.test(href)) window.open(href, '_blank', 'noopener');
    return;
  }
  const base = `http://x/${enc(book.chapters[book.pos.chapter].path)}`;
  const path = decodeURIComponent(new URL(href, base).pathname.slice(1));
  const i = book.chapters.findIndex((c) => c.path === path);
  if (i >= 0) go(i).catch(fail);
  else if (/\.pdf$/i.test(path)) window.open(fileUrl(path), '_blank', 'noopener');
  else location.hash = `#/read/${enc(path)}`;
}

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    if (!ui.lightbox.hidden) ui.lightbox.hidden = true;
    else if (!ui.scrim.hidden) closePanels();
    else if (book) actions.home();
    return;
  }
  if (!book || e.ctrlKey || e.altKey || e.metaKey || !ui.scrim.hidden || !ui.lightbox.hidden) return;
  if (e.key === 't' || e.key === 'T') return toggleToc();
  if (!paged() || !layers?.[0].key || e.target.closest?.('button')) return;
  const v = geo.vertical;
  const n = book.pos.chapter;
  const flip = (forward) => turn(forward, null, e.repeat);
  const act = {
    ArrowLeft: () => flip(v), ArrowRight: () => flip(!v), ArrowDown: () => flip(true), ArrowUp: () => flip(false),
    PageDown: () => flip(true), PageUp: () => flip(false), ' ': () => flip(!e.shiftKey),
    Home: () => go(n), End: () => go(n, 0, 0, true),
  }[e.key];
  if (!act) return;
  e.preventDefault();
  act().catch(fail);
});

let resizeTimer = 0;
new ResizeObserver(() => {
  if (!book || !paged() || !geo) return;
  if (ui.stage.clientWidth === geo.W && ui.stage.clientHeight === geo.H) return;
  if (!ui.stage.clientWidth) return;
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => layout().catch(fail), 80);
}).observe(ui.stage);

// ---------------------------------------------------------------------------

async function navigate() {
  await save();
  if (layers && turning) finishTurn();
  book = null;
  delete ui.toc.dataset.at;
  closePanels();
  ui.lightbox.hidden = ui.toast.hidden = true;
  const m = location.hash.match(/^#\/(dir|read)\/(.*)$/);
  const path = m ? decodeURIComponent(m[2]) : '';
  if (m?.[1] === 'read') await openBook(path);
  else await showShelf(path);
}
window.addEventListener('hashchange', () => navigate().catch(fail));
applyTheme();
navigate().catch(fail);
