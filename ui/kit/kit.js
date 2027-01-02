// 화면 부품. 브라우저의 기본 요소(button·input·svg …)는 여기서만 쓴다 — 앱은 ui-* 만 안다.
// 모양은 kit.css(뼈대)와 theme/*.css(색·글꼴·모서리)에 있다. 앱의 사정(재생·서버)은 모른다.
import { icon } from "./icons.js";
import { tr } from "../lang/index.js";

/// 요소 만들기. on* 은 이벤트, 함수·객체는 속성(property), 나머지는 HTML 속성
export function h(tag, props = {}, ...kids) {
  const el = document.createElement(tag), later = [];
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (typeof v === "object" || typeof v === "function") later.push([k, v]);
    else el.setAttribute(k, v === true ? "" : v);
  }
  el.append(...kids);
  el.init?.();
  for (const [k, v] of later) el[k] = v;
  return el;
}
const tell = (el, type, detail) => el.dispatchEvent(new CustomEvent(type, { detail, bubbles: type === "change" }));

class Part extends HTMLElement {
  init() {
    if (this.made) return;
    this.made = true;
    this.build();
    this.tongue();
    this.update();
  }
  connectedCallback() { this.init(); }
  build() {}
  /// 같은 값을 다시 넣는 것으로는 그리지 않는다. 누르는 사이에 속이 새것으로 바뀌면 누름이 사라진다
  attributeChangedCallback(_, was, now) { if (this.made && was !== now) this.update(); }
  update() {}
  /// 속성에 적힌 말을 화면에 옮긴다. 만들 때와 말을 바꿨을 때 부른다
  tongue() {}
  get disabled() { return this.hasAttribute("disabled"); }
  set disabled(v) { this.toggleAttribute("disabled", !!v); }
}

/// <ui-button icon label hint variant="icon|primary|quiet|link" submit> 글자 — press
class Button extends Part {
  static observedAttributes = ["icon", "label", "disabled", "aria-pressed", "aria-expanded"];
  build() {
    this.words = h("span", {}, ...this.childNodes);
    this.b = h("button", { type: "button", onclick: () => { tell(this, "press"); if (this.hasAttribute("submit")) this.closest("ui-form")?.submit(); } });
    this.append(this.b);
  }
  update() {
    const i = this.getAttribute("icon");
    this.b.replaceChildren(...(i ? [icon(i)] : []), ...(this.words.textContent ? [this.words] : []));
    this.b.disabled = this.disabled;
    for (const [to, from] of [["aria-label", "label"], ["aria-pressed", "aria-pressed"], ["aria-expanded", "aria-expanded"]]) {
      const v = this.getAttribute(from);
      v == null ? this.b.removeAttribute(to) : this.b.setAttribute(to, v);
    }
  }
  set text(v) { this.words.textContent = v; this.update(); }
  get icon() { return this.getAttribute("icon"); }
  set icon(v) { if (this.getAttribute("icon") !== v) this.setAttribute("icon", v); }
  focus() { this.b.focus(); }
}

/// 누를 수 있는 한 줄 <ui-item icon name note current thumb> — press. thumb 면 앞에 그림 자리를 두고, picture(JPEG) 를 받을 때까지 아이콘을 보인다
class Item extends Part {
  build() {
    const i = this.getAttribute("icon");
    this.append(h("button", { type: "button", "aria-current": this.hasAttribute("current") && "true", onclick: () => tell(this, "press") }, ...(this.hasAttribute("thumb") ? [(this.thumb = h("div", { class: "thumb" }, icon(i)))] : i ? [icon(i)] : []), (this.name = h("span")), (this.note = h("small"))));
  }
  tongue() {
    this.name.textContent = this.getAttribute("name");
    this.note.textContent = this.getAttribute("note") ?? "";
    this.setAttribute("hint", this.getAttribute("name"));
  }
  async picture(jpeg) {
    const p = await createImageBitmap(new Blob([new Uint8Array(jpeg)], { type: "image/jpeg" })).catch(() => null);
    if (!p) return;
    const c = h("canvas", { width: p.width, height: p.height });
    c.getContext("2d").drawImage(p, 0, 0);
    p.close();
    this.thumb.replaceChildren(c);
  }
}

/// <ui-slider min max step value label name snap mark> — slide(끄는 동안), commit·change(놓았을 때). snap 이면 step 단위로만 움직인다. mark 는 눈금을 둘 값이고, 끌 때 그 근처에서는 거기에 붙는다. words(v) 를 주면 가리킨 자리의 값을 보인다
class Slider extends Part {
  static observedAttributes = ["min", "max", "value", "disabled"];
  build() {
    this.tabIndex = 0;
    this.setAttribute("role", "slider");
    this.notch = this.hasAttribute("mark") && h("div", { class: "notch" });
    this.append(h("div", { class: "track" }, (this.far = h("div", { class: "far" })), (this.fill = h("div", { class: "fill" })), ...(this.notch ? [this.notch] : [])), (this.knob = h("div", { class: "knob" })));
    this.v = this.num("value", 0);
    this.held = false;
    // 마우스로 쓴 뒤에 초점이 남으면 앱의 화살표 키를 가로챈다
    this.addEventListener("mousedown", (e) => e.preventDefault());
    this.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || this.disabled) return;
      this.setPointerCapture(e.pointerId);
      this.held = true;
      this.classList.add("held");
      this.move(this.at(e));
    });
    this.addEventListener("pointermove", (e) => {
      if (this.held) this.move(this.at(e));
      if (this.words) hint.show(this, this.words(this.at(e)), e.clientX);
    });
    const end = (e) => {
      if (!this.held) return;
      this.held = false;
      this.classList.remove("held");
      if (e.type === "pointerup") this.done();
    };
    this.addEventListener("pointerup", end);
    this.addEventListener("pointercancel", end);
    this.addEventListener("pointerleave", () => this.words && hint.hide());
    this.addEventListener("keydown", (e) => {
      const by = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[e.key];
      if (!by) return;
      e.preventDefault();
      this.move(this.v + by * this.num("step", 1));
      this.done();
    });
  }
  tongue() {
    this.setAttribute("aria-label", this.getAttribute("label") ?? "");
    this.put(this.v); // words 의 말이 바뀌었을 수 있다
  }
  num(k, d) { return this.hasAttribute(k) ? Number(this.getAttribute(k)) : d; }
  at(e) {
    const r = this.getBoundingClientRect(), lo = this.num("min", 0), hi = this.num("max", 100);
    const v = lo + Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1) * (hi - lo), s = this.num("step", 1), mark = this.num("mark", hi);
    if (mark < hi && Math.abs(v - mark) < (hi - lo) * 0.04) return mark;
    return this.hasAttribute("snap") ? Math.round((lo + Math.round((v - lo) / s) * s) * 1000) / 1000 : v;
  }
  /// 옅게 칠할 데까지(0~1). 받아 둔 만큼
  set ahead(v) { this.far.style.width = `${v * 100}%`; }
  done() { tell(this, "commit", this.v); tell(this, "change"); }
  get name() { return this.getAttribute("name"); }
  move(v) { this.put(v); tell(this, "slide", this.v); }
  put(v) {
    const lo = this.num("min", 0), hi = this.num("max", 100);
    this.v = Math.min(Math.max(v, lo), hi);
    // CSS 변수로 넘기면 WebKit 이 값이 바뀔 때마다 메모리를 남긴다(재생 한 시간에 수백 MB)
    this.fill.style.width = this.knob.style.left = `${hi > lo ? ((this.v - lo) / (hi - lo)) * 100 : 0}%`;
    if (this.notch) {
      const mark = this.num("mark", hi);
      this.notch.hidden = mark >= hi;
      this.notch.style.left = `${((mark - lo) / (hi - lo)) * 100}%`;
    }
    if (this.out) this.out.textContent = this.words ? this.words(this.v) : this.v;
    this.setAttribute("aria-valuemin", lo);
    this.setAttribute("aria-valuemax", hi);
    this.setAttribute("aria-valuenow", Math.round(this.v));
    if (this.words) this.setAttribute("aria-valuetext", this.words(this.v));
  }
  update() { this.put(this.held ? this.v : this.num("value", 0)); }
  get value() { return this.v; }
  /// 끄는 동안에는 손이 이긴다
  set value(v) { if (!this.held) this.put(v); }
}

/// <ui-switch name label> — change
class Switch extends Part {
  build() {
    this.b = h("button", { type: "button", role: "switch", "aria-checked": "false", onclick: () => { this.checked = !this.checked; tell(this, "change"); } }, h("i"));
    this.append(this.b);
  }
  tongue() { this.b.setAttribute("aria-label", this.getAttribute("label") ?? ""); }
  get name() { return this.getAttribute("name"); }
  get checked() { return this.b.getAttribute("aria-checked") === "true"; }
  set checked(v) { this.b.setAttribute("aria-checked", String(!!v)); }
  get value() { return this.checked; }
  set value(v) { this.checked = v; }
}

/// <ui-select name label><ui-option value>글자</ui-option>…</ui-select> — change. options = [{ value, label }] 로도 바꾼다
class Select extends Part {
  build() {
    this.given = [...this.querySelectorAll("ui-option")]; // 떼어 내도 적힌 말은 옮겨진다
    this.list = this.given.map((o) => ({ value: o.getAttribute("value"), label: o.textContent }));
    this.face = h("span");
    this.b = h("button", { type: "button", "aria-haspopup": "listbox", "aria-expanded": "false", onclick: () => (this.box.hidden ? this.open() : this.close()) }, this.face, icon("down"));
    this.box = h("div", { class: "ui-pop", role: "listbox", hidden: true });
    this.replaceChildren(this.b, this.box);
    this.addEventListener("keydown", (e) => {
      if (this.box.hidden) return;
      if (e.key === "Escape") { this.close(); this.b.focus(); }
      else if (e.key.length === 1 && e.key !== " ") {
        // 글자를 누르면 그 글자로 시작하는 다음 것으로
        const all = [...this.box.children], from = all.indexOf(document.activeElement), k = e.key.toLowerCase();
        all.slice(from + 1).concat(all.slice(0, from + 1)).find((b) => b.textContent.toLowerCase().startsWith(k))?.focus();
      } else if (!walk(this.box, e)) return;
      e.preventDefault();
      e.stopPropagation();
    });
    outside(this, () => this.close());
    addEventListener("scroll", (e) => { if (!this.box.contains(e.target)) this.close(); }, true);
    this.value = this.list[0]?.value;
  }
  tongue() {
    this.b.setAttribute("aria-label", this.getAttribute("label") ?? "");
    this.options = this.list.map((o) => ({ ...o, label: this.given.find((g) => g.getAttribute("value") === o.value)?.textContent ?? o.label }));
  }
  get name() { return this.getAttribute("name"); }
  get options() { return this.list; }
  set options(l) { this.list = l; this.value = this.v; }
  get value() { return this.v; }
  set value(v) { this.v = v == null ? v : String(v); this.face.textContent = this.list.find((o) => o.value === this.v)?.label ?? ""; }
  open() {
    this.box.replaceChildren(...this.list.map((o) => h("button", { type: "button", role: "option", "aria-selected": String(o.value === this.v), onclick: () => { this.value = o.value; this.close(); this.b.focus(); tell(this, "change"); } }, o.label)));
    this.box.hidden = false;
    this.b.setAttribute("aria-expanded", "true");
    this.box.style.minWidth = `${this.b.offsetWidth}px`;
    place(this.box, this.b);
    (this.box.querySelector("[aria-selected=true]") ?? this.box.firstChild)?.focus();
  }
  close() { this.box.hidden = true; this.b.setAttribute("aria-expanded", "false"); }
}

/// 색 고르기 <ui-color name label colors="#FFFFFF,…"> — change. 견본에서 고르거나 #RRGGBB 를 쓴다
class Color extends Part {
  build() {
    this.face = h("i");
    this.b = h("button", { type: "button", "aria-haspopup": "dialog", "aria-expanded": "false", onclick: () => (this.box.hidden ? this.open() : this.close()) }, this.face, icon("down"));
    this.i = h("input", { type: "text", maxlength: 7, spellcheck: "false", autocomplete: "off" });
    this.i.addEventListener("change", (e) => { e.stopPropagation(); this.typed(); });
    this.box = h("div", { class: "ui-pop", hidden: true }, h("div", {}, ...(this.getAttribute("colors") ?? "").split(",").map((c) => h("button", { type: "button", "aria-label": c, "data-color": c, style: `background:${c}`, onclick: () => { this.pick(c); this.close(); this.b.focus(); } }))), this.i);
    this.append(this.b, this.box);
    this.addEventListener("keydown", (e) => {
      if (this.box.hidden || (e.key !== "Escape" && e.key !== "Enter")) return;
      if (e.key === "Enter" && e.target !== this.i) return;
      if (e.key === "Enter") this.typed();
      this.close();
      this.b.focus();
      e.preventDefault();
      e.stopPropagation();
    });
    outside(this, () => this.close());
    addEventListener("scroll", () => this.close(), true);
  }
  tongue() {
    this.b.setAttribute("aria-label", this.getAttribute("label") ?? "");
    this.i.setAttribute("aria-label", tr("색 번호"));
  }
  get name() { return this.getAttribute("name"); }
  get value() { return this.v; }
  set value(v) { this.v = v; this.i.value = v; this.face.style.background = v; for (const b of this.box.querySelectorAll("button")) b.toggleAttribute("aria-current", b.dataset.color === v); }
  pick(v) { if (v !== this.v) { this.value = v; tell(this, "change"); } }
  typed() {
    const m = /^#?([0-9a-f]{6})$/i.exec(this.i.value.trim());
    m ? this.pick(`#${m[1].toUpperCase()}`) : (this.i.value = this.v);
  }
  open() { this.box.hidden = false; this.b.setAttribute("aria-expanded", "true"); place(this.box, this.b); }
  close() { this.box.hidden = true; this.b.setAttribute("aria-expanded", "false"); }
}
/// 펼친 것을 단추 아래(자리가 없으면 위)에
function place(box, b) {
  const r = b.getBoundingClientRect(), H = box.offsetHeight;
  box.style.left = `${Math.max(8, Math.min(r.right - box.offsetWidth, innerWidth - box.offsetWidth - 8))}px`;
  box.style.top = `${Math.max(8, r.bottom + 4 + H < innerHeight ? r.bottom + 4 : r.top - H - 4)}px`;
}

/// <ui-field name label type placeholder required> — input
class Field extends Part {
  build() {
    const a = (k) => this.getAttribute(k);
    this.i = h("input", { type: a("type") ?? "text", spellcheck: "false", autocomplete: "off" });
    this.i.addEventListener("input", () => this.removeAttribute("invalid"));
    this.i.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); this.closest("ui-form")?.submit(); } });
    this.append(...(this.hasAttribute("bare") ? [] : [(this.top = h("span", { onclick: () => this.i.focus() }))]), this.i);
  }
  tongue() {
    const label = this.getAttribute("label") ?? "";
    if (this.top) this.top.textContent = label;
    this.i.setAttribute("aria-label", label);
    this.i.placeholder = this.getAttribute("placeholder") ?? "";
  }
  get name() { return this.getAttribute("name"); }
  get value() { return this.i.value; }
  set value(v) { this.i.value = v; }
  set placeholder(v) { this.i.placeholder = v; }
  set label(v) { if (this.top) this.top.textContent = v; this.i.setAttribute("aria-label", v); }
  focus() { this.i.focus(); }
}

/// 입력 묶음 — send. 꼭 써야 할 칸(required)이 비면 그 칸으로 간다
class Form extends Part {
  get parts() { return [...this.querySelectorAll("ui-field,ui-select,ui-switch")]; }
  get values() { return Object.fromEntries(this.parts.map((p) => [p.name, p.value])); }
  submit() {
    const bad = this.parts.find((p) => p.hasAttribute("required") && !p.value.trim());
    if (!bad) return tell(this, "send", this.values);
    bad.setAttribute("invalid", "");
    bad.focus();
  }
  reset() { for (const p of this.parts) { p.removeAttribute("invalid"); p.value = p instanceof Select ? p.options[0]?.value : ""; } }
}

/// 접어 두는 것 <ui-fold label> 내용 </ui-fold>. open = true 로 편다
class Fold extends Part {
  build() {
    this.body = h("div", {}, ...this.childNodes);
    this.b = h("button", { type: "button", onclick: () => { this.open = !this.open; } }, icon("down"), (this.name = new Text()));
    this.append(this.b, this.body);
    this.open = false;
  }
  tongue() { this.name.data = this.getAttribute("label") ?? ""; }
  get open() { return !this.body.hidden; }
  set open(v) { this.body.hidden = !v; this.b.setAttribute("aria-expanded", String(!!v)); }
}

/// 설정 한 줄 <ui-row label note> 부품 </ui-row>. 스위치가 있으면 줄 어디를 눌러도 바뀐다
class Row extends Part {
  build() {
    const s = this.querySelector("ui-switch");
    for (const p of this.parts) p.init();
    const bar = this.querySelector("ui-slider");
    if (bar) { bar.before(bar.out = h("output")); bar.put(bar.v); }
    this.prepend((this.head = h("div")));
    if (s) this.addEventListener("click", (e) => { if (!s.contains(e.target)) s.b.click(); });
  }
  get parts() { return this.querySelectorAll("ui-switch,ui-select,ui-color,ui-slider"); }
  tongue() {
    const label = this.getAttribute("label"), note = this.getAttribute("note");
    this.head.replaceChildren(label, ...(note ? [h("small", {}, note)] : []));
    for (const p of this.parts) (p.b ?? p).setAttribute("aria-label", label);
  }
}

/// <ui-dialog heading closable wide>. 뒤의 화면은 막되 data-over 인 것(제목 줄·알림)은 쓸 수 있다 — 창을 옮기고 닫을 수 있어야 한다
let shown = null;
class Dialog extends Part {
  build() {
    this.setAttribute("role", "dialog");
    this.hidden = true;
    this.x = this.hasAttribute("closable") && h("ui-button", { variant: "icon", icon: "close", onpress: () => this.close() });
    this.head = h("h2");
    this.prepend(h("header", {}, this.head, ...(this.x ? [this.x] : [])));
  }
  tongue() {
    this.heading = this.getAttribute("heading");
    if (this.x) this.x.setAttribute("label", tr("닫기"));
  }
  set heading(v) { this.head.textContent = v; this.setAttribute("aria-label", v); }
  open() {
    shown?.close();
    this.from = document.activeElement;
    shown = this;
    this.hidden = false;
    for (const e of document.body.children) if (e !== this && !e.hasAttribute("data-over")) e.inert = true;
    this.scrollTop = 0;
    (this.querySelector("ui-tabs") ?? this.querySelector("ui-field") ?? this.querySelector("ui-button"))?.focus();
  }
  close() {
    if (shown !== this) return;
    shown = null;
    this.hidden = true;
    for (const e of document.body.children) e.inert = false;
    if (this.from?.isConnected) this.from.focus();
  }
}
/// 열려 있는 대화 상자
export const dialog = () => shown;

/// 단추에서 여는 메뉴. page = () => ({ title?, items: [...] })
///   { icon, label, value, page }  다음 쪽으로      { label, checked, press }  고르기
///   { label, value, less, more }  줄이고 늘리기    { label, press } 누르기    { text } 설명    { line } 가름선
///   누르기에는 key(단축키 이름)·disabled 를 붙일 수 있다
class Menu extends Part {
  build() {
    this.classList.add("ui-pop");
    this.setAttribute("role", "menu");
    this.tabIndex = -1;
    this.hidden = true;
    this.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { this.close(); this.from?.focus(); }
      else if (e.key === "ArrowLeft" && this.path.length > 1) this.back();
      else if (e.key === "ArrowRight" && document.activeElement.dataset.more != null) document.activeElement.click();
      else if (!walk(this, e)) { if (e.key === "Enter" || e.key === " ") e.stopPropagation(); return; }
      e.preventDefault();
      e.stopPropagation();
    });
    outside(this, (e) => !this.hidden && (this.spot || !this.from.contains(e.target)) && this.close());
  }
  toggle(from, page) {
    if (!this.hidden) return this.close();
    from.setAttribute("aria-expanded", "true");
    this.open(from, page, null);
  }
  /// 오른쪽 버튼 메뉴 — 누른 자리에 편다. 대화 상자 위에서도 쓴다
  at(x, y, page) {
    this.close();
    this.inert = false;
    this.open(document.activeElement, page, [x, y]);
  }
  open(from, page, spot) {
    Object.assign(this, { from, spot, path: [page], hidden: false });
    this.draw();
    this.focus();
  }
  /// 자리가 모자라면 누른 자리의 왼쪽·위로
  put() {
    const s = this.style, [x, y] = this.spot ?? [];
    s.cssText = "";
    if (!this.spot) return;
    s.cssText = "left:0;top:0;right:auto;bottom:auto;max-height:calc(100vh - 16px)";
    const w = this.offsetWidth, t = this.offsetHeight;
    s.left = `${Math.max(8, x + w + 8 < innerWidth ? x : x - w)}px`;
    s.top = `${Math.max(8, Math.min(y, innerHeight - t - 8))}px`;
  }
  /// 열려 있던 것을 닫았으면 true
  close() {
    if (this.hidden) return false;
    this.hidden = true;
    this.from?.setAttribute("aria-expanded", "false");
    return true;
  }
  back() { this.path.pop(); this.draw(); this.focus(); }
  /// 값이 바뀌었을 때. 초점은 있던 줄에 둔다
  refresh() {
    if (this.hidden) return;
    const all = () => [...this.querySelectorAll("button")], i = all().indexOf(document.activeElement);
    this.draw();
    if (i >= 0) all()[i]?.focus();
  }
  draw() {
    const { title, items } = this.path.at(-1)();
    this.replaceChildren(...(title ? [h("button", { type: "button", class: "head", onclick: () => this.back() }, icon("left"), h("span", {}, title))] : []), ...items.map((m) => {
      if (m.line) return h("hr");
      if (m.text) return h("p", {}, m.text);
      if (m.less) return h("div", {}, h("span", {}, m.label), h("ui-button", { variant: "icon", icon: "minus", label: `${m.label} ${m.words[0]}`, hint: m.words[0], onpress: m.less }), h("output", {}, m.value), h("ui-button", { variant: "icon", icon: "plus", label: `${m.label} ${m.words[1]}`, hint: m.words[1], onpress: m.more }));
      const pick = m.checked != null;
      return h("button", {
        type: "button", role: pick ? "menuitemradio" : "menuitem", "aria-checked": pick && String(m.checked), "data-more": !!m.page, disabled: !!m.disabled,
        onclick: () => { if (m.page) { this.path.push(m.page); this.draw(); this.focus(); } else { m.press(); if (pick) this.back(); } },
      }, ...(pick ? [m.checked ? icon("check") : h("i")] : m.icon ? [icon(m.icon)] : []), h("span", {}, m.label), ...(m.page ? [h("small", {}, m.value ?? ""), icon("right")] : m.key ? [h("small", {}, m.key)] : []));
    }));
    this.put();
  }
}

/// 왼쪽에서 쪽을 고른다 <ui-tabs label> <ui-tab name icon> 내용 </ui-tab> … </ui-tabs>. 좁은 창에서는 위에 가로로 놓인다
class Tabs extends Part {
  build() {
    this.pages = [...this.children];
    this.nav = h("nav", { role: "tablist", "aria-orientation": "vertical" });
    for (const p of this.pages) {
      p.tab = h("button", { type: "button", role: "tab", onclick: () => this.pick(p) }, icon(p.getAttribute("icon")), h("span"));
      p.setAttribute("role", "tabpanel");
      this.nav.append(p.tab);
    }
    this.nav.addEventListener("keydown", (e) => {
      const by = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key], on = this.pages.filter((p) => !p.tab.hidden);
      if (!by) return;
      e.preventDefault();
      this.pick(on[(on.indexOf(this.page) + by + on.length) % on.length]);
      this.focus();
    });
    this.prepend(this.nav);
    this.pick(this.pages[0]);
  }
  tongue() {
    this.nav.setAttribute("aria-label", this.getAttribute("label") ?? "");
    for (const p of this.pages) {
      const name = p.getAttribute("name");
      p.tab.lastChild.textContent = name;
      p.setAttribute("aria-label", name);
    }
  }
  pick(page) {
    this.page = page;
    for (const p of this.pages) {
      p.hidden = p !== page;
      p.tab.setAttribute("aria-selected", String(p === page));
      p.tab.tabIndex = p === page ? 0 : -1; // Tab 키로는 고른 것에만. 나머지는 화살표로
    }
    page.scrollTop = 0;
  }
  /// 지금 쓸 수 없는 쪽을 감춘다
  allow(page, yes) {
    page.tab.hidden = !yes;
    if (!yes && this.page === page) this.pick(this.pages.find((p) => !p.tab.hidden));
  }
  focus() { this.page.tab.focus(); }
}
class Tab extends Part {}

/// 잠깐 보이는 말 <ui-toast>. say(말, 초) — 초가 없으면 clear() 할 때까지
class Toast extends Part {
  build() { this.setAttribute("role", this.getAttribute("role") ?? "status"); this.hidden = true; }
  say(m, seconds) {
    clearTimeout(this.timer);
    this.textContent = m;
    this.hidden = false;
    if (seconds) this.timer = setTimeout(() => this.clear(), seconds * 1000);
  }
  clear() { this.hidden = true; }
}
class Spinner extends Part {}

/// 말을 바꾼 뒤 부품들이 적힌 말을 다시 읽게 한다. 속의 것부터 — 설정 한 줄은 속 부품에 제 이름을 붙인다
export const retell = () => { for (const p of [...document.body.querySelectorAll("*")].reverse()) if (p instanceof Part && p.made) p.tongue(); };

/// 위아래 화살표로 옮기기
function walk(box, e) {
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!by) return false;
  const all = [...box.querySelectorAll("button:not(:disabled)")], i = all.indexOf(document.activeElement);
  all[i < 0 ? (by > 0 ? 0 : all.length - 1) : (i + by + all.length) % all.length]?.focus();
  return true;
}
/// 바깥을 누르면 닫는다. 닫느라 쓴 누르기에는 dismissed 를 달아 앱이 다른 일까지 하지 않게 한다
const outside = (el, f) => addEventListener("pointerdown", (e) => { if (!el.contains(e.target) && f(e)) e.dismissed = true; }, true);
/// 글자를 쓰는 중인지 — 앱의 단축키를 멈춘다
export const typing = (e) => !!e.target.closest?.("ui-field,ui-color input");
/// 글자를 쓰거나 골라 둔 곳의 메뉴 줄. 그런 곳이 아니면 null. close 는 메뉴를 닫는 일
export function editMenu(e, close) {
  const i = e.target.closest?.("input"), all = getSelection(), on = i ? i.selectionStart !== i.selectionEnd : !all.isCollapsed;
  if (!i && !on) return null;
  const range = i ? [i.selectionStart, i.selectionEnd] : all.getRangeAt(0).cloneRange();
  const run = (label, key, cmd, can) => ({ label, key, disabled: !can, press: () => {
    close();
    // 메뉴로 옮겨 간 초점과 고른 자리를 되돌린 뒤에
    if (i) { i.focus(); i.setSelectionRange(...range); } else { all.removeAllRanges(); all.addRange(range); }
    document.execCommand(cmd);
  } });
  const open = on && i?.type !== "password"; // 비밀번호는 밖으로 내보내지 않는다
  return i ? [run(tr("잘라내기"), "Ctrl+X", "cut", open), run(tr("복사"), "Ctrl+C", "copy", open), run(tr("붙여넣기"), "Ctrl+V", "paste", true), { line: true }, run(tr("모두 선택"), "Ctrl+A", "selectAll", i.value)] : [run(tr("복사"), "Ctrl+C", "copy", true)];
}

// 도움말. hint 속성이 있는 것에 마우스를 올리면 나온다
const hint = {
  el: null, at: 0,
  show(on, text, x) {
    this.el ??= document.body.appendChild(h("div", { class: "ui-hint", role: "tooltip", "data-over": true }));
    this.el.textContent = text;
    this.el.hidden = !text;
    const r = on.getBoundingClientRect(), w = this.el.offsetWidth, tall = this.el.offsetHeight;
    this.el.style.left = `${Math.max(6, Math.min((x ?? r.left + r.width / 2) - w / 2, innerWidth - w - 6))}px`;
    this.el.style.top = `${r.top - tall - 8 > 6 ? r.top - tall - 8 : r.bottom + 6}px`;
  },
  hide() { clearTimeout(this.at); if (this.el) this.el.hidden = true; },
};
/// 도움말을 거둔다 — 가리키던 것을 앱이 숨길 때. 다시 가리키면 나온다
export const unhint = () => { hint.on = null; hint.hide(); };
addEventListener("mouseover", (e) => {
  const on = e.target.closest?.("[hint]");
  if (on === hint.on) return;
  hint.on = on;
  hint.hide();
  if (on) hint.at = setTimeout(() => on.isConnected && on.getClientRects().length && hint.show(on, on.getAttribute("hint")), 400);
});
document.documentElement.addEventListener("mouseleave", unhint);
addEventListener("pointerdown", () => { hint.hide(); delete document.documentElement.dataset.keys; }, true);
addEventListener("keydown", (e) => { hint.hide(); if (e.key === "Tab") document.documentElement.dataset.keys = ""; }, true);

for (const [name, part] of Object.entries({ button: Button, item: Item, slider: Slider, switch: Switch, select: Select, color: Color, field: Field, form: Form, fold: Fold, row: Row, dialog: Dialog, menu: Menu, tabs: Tabs, tab: Tab, toast: Toast, spinner: Spinner })) customElements.define(`ui-${name}`, part);
