// 分頁：把一章的 HTML 交給瀏覽器的多欄排版，一欄就是一頁，翻頁只是平移。
//
// 直排時欄是往下疊的，所以往下平移；橫排則往右。
// 位置一律用「這一章的第幾個字」表示，改字級、轉方向都不會跑掉。

const GAP = 48;

/** 依序列出一段內容裡的文字與插圖（插圖算一個字），注音的讀音不算。 */
export class TextMap {
  constructor(root) {
    this.items = [];
    this.total = 0;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, {
      acceptNode: (n) => {
        if (n.nodeType === Node.TEXT_NODE) return n.data.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
        if (n.nodeName === 'RT') return NodeFilter.FILTER_REJECT;
        return n.nodeName === 'IMG' ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
      },
    });
    for (let n; (n = walker.nextNode()); ) {
      const len = n.nodeType === Node.TEXT_NODE ? n.data.length : 1;
      this.items.push({ node: n, start: this.total, len });
      this.total += len;
    }
  }

  /** 第 `offset` 個字在畫面上的位置；排不出來的空白就往後找。 */
  rect(offset) {
    if (!this.items.length) return null;
    offset = Math.max(0, Math.min(offset, this.total - 1));
    let lo = 0;
    let hi = this.items.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.items[mid].start <= offset) lo = mid;
      else hi = mid - 1;
    }
    for (let i = lo; i < this.items.length; i++) {
      const { node, start, len } = this.items[i];
      if (node.nodeType !== Node.TEXT_NODE) return node.getBoundingClientRect();
      for (let at = i === lo ? offset - start : 0; at < len; at++) {
        const range = document.createRange();
        range.setStart(node, at);
        range.setEnd(node, at + 1);
        const r = range.getClientRects()[0];
        if (r && (r.width || r.height)) return r;
      }
    }
    return null;
  }

  /** 第一個讓 `test(rect)` 成立的字（`test` 必須由 false 變 true 後就不再變回）。 */
  first(test) {
    let lo = 0;
    let hi = this.total;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      const r = this.rect(mid);
      if (!r || test(r)) hi = mid;
      else lo = mid + 1;
    }
    return Math.min(lo, Math.max(0, this.total - 1));
  }
}

/** 依畫面大小與設定算出版面。 */
export function geometry(stage, s) {
  const W = stage.clientWidth;
  const H = stage.clientHeight;
  const vertical = s.mode === 'v';
  const spread = s.spread && W >= 860 && W > H * 1.1;
  const pageW = Math.floor(spread ? Math.min(W / 2, H * 0.85) : Math.min(W, Math.max(H * 0.85, 560)));
  const fs = s.size;
  const pitch = Math.round(fs * s.lh);
  const mx = Math.max(18, Math.round(pageW * 0.07));
  const my = Math.max(34, Math.round(H * 0.06));
  const [aw, ah] = [pageW - 2 * mx, H - 2 * my];
  // 內文區取整數行、整數字：邊緣才不會有切到一半的行，也不會留下不齊的空白
  const cw = Math.max(1, Math.floor(aw / (vertical ? pitch : fs))) * (vertical ? pitch : fs);
  const ch = Math.max(1, Math.floor(ah / (vertical ? fs : pitch))) * (vertical ? fs : pitch);
  return { W, H, vertical, spread, pageW, fs, pitch, cw, ch, step: (vertical ? ch : cw) + GAP, per: spread ? 2 : 1 };
}

/** 攤開的一面（單頁或左右兩頁）。畫面上固定有兩層：現在這一面，和翻頁時要出現的那一面。 */
export class Layer {
  constructor(stage) {
    this.el = document.createElement('div');
    this.el.className = 'layer';
    stage.append(this.el);
    this.key = null;
    this.page = 0;
  }

  /** 排好一章。版面和內容都沒變就沿用。 */
  load(chapter, geo, key) {
    if (this.key === key) return;
    this.key = key;
    this.chapter = chapter;
    this.geo = geo;
    this.el.replaceChildren();
    this.sheets = [];
    for (let i = 0; i < geo.per; i++) {
      const sheet = document.createElement('div');
      sheet.className = 'sheet';
      sheet.style.width = `${geo.pageW}px`;
      const page = document.createElement('div');
      // 靠書脊的那一邊有陰影；直排時第一頁在右邊
      page.className = `page ${geo.per === 1 ? '' : (i === 0) === geo.vertical ? 'right' : 'left'}`;
      const clip = document.createElement('div');
      clip.className = 'clip';
      clip.style.width = `${geo.cw}px`;
      clip.style.height = `${geo.ch}px`;
      const flow = document.createElement('div');
      flow.className = `flow prose ${geo.vertical ? 'vertical' : 'horizontal'}`;
      flow.style.cssText =
        `width:${geo.cw}px;height:${geo.ch}px;column-width:${geo.vertical ? geo.ch : geo.cw}px;column-gap:${GAP}px;` +
        `font-size:${geo.fs}px;line-height:${geo.pitch}px;--cw:${geo.cw}px;--ch:${geo.ch}px`;
      flow.innerHTML = chapter.html;
      clip.append(flow);
      const [head, foot] = [document.createElement('div'), document.createElement('div')];
      head.className = 'sheet-head';
      foot.className = 'sheet-foot';
      page.append(head, clip, foot);
      sheet.append(page);
      this.el.append(sheet);
      this.sheets.push({ sheet, page, flow, head, foot });
    }
    // 直排是右邊那頁在前
    this.el.style.flexDirection = geo.vertical ? 'row-reverse' : 'row';
    const flow = this.sheets[0].flow;
    this.map = new TextMap(flow);
    const size = geo.vertical ? flow.scrollHeight : flow.scrollWidth;
    this.count = Math.max(1, Math.round((size + GAP) / geo.step));
  }

  show(page) {
    const { geo } = this;
    page = Math.max(0, Math.min(page, this.count - 1));
    page -= page % geo.per;
    if (this.shown === this.key && this.page === page) return;
    this.shown = this.key;
    this.page = page;
    this.at = null;
    this.sheets.forEach((s, i) => {
      const p = this.page + i;
      const blank = p >= this.count;
      s.flow.style.visibility = blank ? 'hidden' : '';
      const d = -p * geo.step;
      s.flow.style.transform = geo.vertical ? `translateY(${d}px)` : `translateX(${d}px)`;
      s.head.textContent = i === 0 ? this.chapter.title : this.chapter.book;
      s.foot.textContent = blank ? '' : `${p + 1}`;
    });
  }

  pageOfRect(r) {
    const { geo } = this;
    const flow = this.sheets[0].flow.getBoundingClientRect();
    const d = geo.vertical ? r.top + r.height / 2 - flow.top : r.left + r.width / 2 - flow.left;
    return Math.max(0, Math.min(this.count - 1, Math.floor(d / geo.step)));
  }

  pageOf(offset) {
    const r = this.map.rect(offset);
    return r ? this.pageOfRect(r) : 0;
  }

  /** 這一面第一個字的位置。算過就記著：量文字位置會讓瀏覽器重新排版，翻頁時不要做。 */
  offset() {
    return (this.at ??= this.map.first((r) => this.pageOfRect(r) >= this.page));
  }

  get last() {
    return this.page + this.geo.per >= this.count;
  }
}

/**
 * 翻頁特效：翻動的那張紙沿著一條直線對摺過去（和桌面版相同）。
 *
 * 摺線從書口往裝訂邊移動：摺線後方露出底下的新頁，摺過去的那一段蓋在對面，露出紙的背面。
 * 雙頁時背面就是新的一面的第一頁，單頁時留白。
 * 每一塊都只是「平移」：外層往一邊移、內層往回移，露出來的就是一部分。
 * 動畫中只改 transform 與 opacity（影子的寬度用縮放），文字事先畫好，每一格都不必重畫：
 * 平板的畫面大、又是雙頁，每格重畫會明顯卡頓。
 */
export class Fold {
  constructor(stage) {
    const make = (name, parent) => {
      const e = document.createElement('div');
      e.className = name;
      parent.append(e);
      return e;
    };
    this.el = make('fold', stage);
    this.el.hidden = true;
    this.back = make('fold-back', this.el);
    this.under = make('fold-shade under', this.el);
    this.curve = make('fold-shade', this.el);
    this.cast = make('fold-shade', this.el);
    this.anims = [];
  }

  /** `a` 翻到 `b`，`tau` 是翻過去多少（0 = 還是 a，1 = 已經是 b）。往回翻就是倒著播。 */
  draw(a, b, tau) {
    this.setup(a, b);
    for (const [e, transform, opacity] of this.pose(b, tau)) {
      e.style.transform = transform;
      if (opacity !== undefined) e.style.opacity = opacity;
    }
  }

  /**
   * 依序播過 `taus` 的每個位置，共 `ms` 毫秒。整段先算好交給瀏覽器的合成器去播，
   * 途中不必每一格都回來跑程式：平板在手指離開後會降速，逐格算會掉到每秒 30 格。
   */
  play(a, b, taus, ms) {
    this.setup(a, b);
    const poses = taus.map((tau) => this.pose(b, tau));
    this.anims = poses[0].map(([e, , fade], i) =>
      e.animate(
        poses.map((p) => (fade === undefined ? { transform: p[i][1] } : { transform: p[i][1], opacity: p[i][2] })),
        { duration: ms, fill: 'forwards' },
      ),
    );
    return Promise.all(this.anims.map((x) => x.finished));
  }

  /** 每次翻頁只需要做一次的準備。 */
  setup(a, b) {
    if (this.top === b) return;
    const { pageW: w, per, vertical } = b.geo;
    this.top = b;
    a.el.style.zIndex = 0;
    b.el.style.zIndex = 1;
    a.el.classList.remove('over');
    b.el.classList.add('over');
    this.el.hidden = false;
    this.el.style.width = `${w * per}px`;
    this.el.classList.toggle('rtl', vertical);
    this.back.hidden = per === 2;
    this.back.style.width = `${w}px`;
  }

  /** 翻到 `tau` 時每個元素的位置：`[元素, transform, opacity]`。 */
  pose(b, tau) {
    const { geo } = b;
    const { pageW: w, per, vertical } = geo;
    const dir = vertical ? 1 : -1;
    // 以整本書的左緣為 0。edge：書口，hinge：裝訂邊
    const edge = vertical ? 0 : w * per;
    const hinge = edge + dir * w;
    // 對齊實體像素，字才不會在動畫中抖動
    const px = (x) => Math.round(x * devicePixelRatio) / devicePixelRatio;
    const fold = px(edge + dir * w * Math.max(0, Math.min(1, tau)));
    const tip = 2 * fold - edge;
    const d = fold - hinge;
    const out = [];
    const move = (e, x) => out.push([e, `translateX(${x}px)`]);

    const leaf = b.sheets[per - 1];
    move(leaf.sheet, d);
    move(leaf.page, -d);
    if (per === 2) {
      move(b.sheets[0].sheet, d);
      move(b.sheets[0].page, d);
    }

    // 紙翻得越高影子越深；頭尾是 0，開始和結束時才不會跳一下
    const rise = Math.sin(Math.PI * Math.max(0, Math.min(1, tau)));
    const strip = (e, from, toward, width, alpha) => {
      out.push([e, `translateX(${toward > 0 ? from : from - width}px) scaleX(${width / 100})`, alpha * rise]);
    };
    const reach = Math.abs(tip - fold);
    // 單頁的背面是素色，從摺線拉到自由邊就好
    if (per === 1) out.push([this.back, `translateX(${Math.min(fold, tip)}px) scaleX(${reach / w})`]);
    strip(this.under, fold, -dir, 40, 0.2);
    strip(this.curve, fold, dir, Math.min(70, reach / 2), 0.13);
    strip(this.cast, tip, dir, 28, 0.22);
    return out;
  }

  clear(layers) {
    for (const x of this.anims) x.cancel();
    this.anims = [];
    this.el.hidden = true;
    this.top = null;
    for (const l of layers) {
      l.el.classList.remove('over');
      for (const s of l.sheets ?? []) s.sheet.style.transform = s.page.style.transform = '';
    }
  }
}
