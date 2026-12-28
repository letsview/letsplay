// 화면 부품. 브라우저의 기본 요소(button·input·svg …)는 여기서만 쓴다 — 앱은 ui-* 만 안다.
// 모양은 kit.css(뼈대)와 theme/*.css(색·글꼴·모서리)에 있다. 앱의 사정(재생·서버)은 모른다.
import { icon } from "./icons.js";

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
    this.update();
  }
  connectedCallback() { this.init(); }
  attributeChangedCallback() { if (this.made) this.update(); }
  update() {}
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
  set icon(v) { if (this.getAttribute("icon") !== v) this.setAttribute("icon", v); }
  focus() { this.b.focus(); }
}

/// 누를 수 있는 한 줄 <ui-item icon name note current> — press
class Item extends Part {
  build() {
    const [i, name, note] = ["icon", "name", "note"].map((k) => this.getAttribute(k));
    this.setAttribute("hint", name);
    this.append(h("button", { type: "button", "aria-current": this.hasAttribute("current") && "true", onclick: () => tell(this, "press") }, ...(i ? [icon(i)] : []), h("span", {}, name), h("small", {}, note ?? "")));
  }
}

/// 영상 한 칸 <ui-card icon name note badge progress="0..1"> — press
class Card extends Part {
  build() {
    const a = (k) => this.getAttribute(k), part = Number(a("progress"));
    const face = h("div", { class: "face" }, icon(a("icon") ?? "film"));
    if (a("badge")) face.append(h("small", {}, a("badge")));
    if (part > 0) face.append(h("i", { style: `width:${Math.min(part, 1) * 100}%` }));
    this.setAttribute("hint", a("name"));
    this.append(h("button", { type: "button", onclick: () => tell(this, "press") }, face, h("span", {}, a("name")), h("small", {}, a("note") ?? "")));
  }
}

/// <ui-slider min max step value label> — slide(끄는 동안), commit(놓았을 때). words(v) 를 주면 가리킨 자리의 값을 보인다
class Slider extends Part {
  static observedAttributes = ["min", "max", "value", "disabled"];
  build() {
    this.tabIndex = 0;
    this.setAttribute("role", "slider");
    this.setAttribute("aria-label", this.getAttribute("label") ?? "");
    this.append(h("div", { class: "track" }, h("div", { class: "fill" })), h("div", { class: "knob" }));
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
      if (e.type === "pointerup") tell(this, "commit", this.v);
    };
    this.addEventListener("pointerup", end);
    this.addEventListener("pointercancel", end);
    this.addEventListener("pointerleave", () => this.words && hint.hide());
    this.addEventListener("keydown", (e) => {
      const by = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[e.key];
      if (!by) return;
      e.preventDefault();
      this.move(this.v + by * this.num("step", 1));
      tell(this, "commit", this.v);
    });
  }
  num(k, d) { return this.hasAttribute(k) ? Number(this.getAttribute(k)) : d; }
  at(e) {
    const r = this.getBoundingClientRect(), lo = this.num("min", 0), hi = this.num("max", 100);
    return lo + Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1) * (hi - lo);
  }
  move(v) { this.put(v); tell(this, "slide", this.v); }
  put(v) {
    const lo = this.num("min", 0), hi = this.num("max", 100);
    this.v = Math.min(Math.max(v, lo), hi);
    this.style.setProperty("--at", hi > lo ? (this.v - lo) / (hi - lo) : 0);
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
    this.b = h("button", { type: "button", role: "switch", "aria-checked": "false", "aria-label": this.getAttribute("label"), onclick: () => { this.checked = !this.checked; tell(this, "change"); } }, h("i"));
    this.append(this.b);
  }
  get name() { return this.getAttribute("name"); }
  get checked() { return this.b.getAttribute("aria-checked") === "true"; }
  set checked(v) { this.b.setAttribute("aria-checked", String(!!v)); }
  get value() { return this.checked; }
  set value(v) { this.checked = v; }
}

/// <ui-select name label><ui-option value>글자</ui-option>…</ui-select> — change. options = [{ value, label }] 로도 바꾼다
class Select extends Part {
  build() {
    this.list = [...this.querySelectorAll("ui-option")].map((o) => ({ value: o.getAttribute("value"), label: o.textContent }));
    this.face = h("span");
    this.b = h("button", { type: "button", "aria-haspopup": "listbox", "aria-expanded": "false", "aria-label": this.getAttribute("label"), onclick: () => (this.box.hidden ? this.open() : this.close()) }, this.face, icon("down"));
    this.box = h("div", { class: "ui-pop", role: "listbox", hidden: true });
    this.replaceChildren(this.b, this.box);
    this.addEventListener("keydown", (e) => {
      if (this.box.hidden) return;
      if (e.key === "Escape") { this.close(); this.b.focus(); }
      else if (!walk(this.box, e)) return;
      e.preventDefault();
      e.stopPropagation();
    });
    outside(this, () => this.close());
    this.value = this.list[0]?.value;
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
    const r = this.b.getBoundingClientRect(), H = this.box.offsetHeight;
    this.box.style.minWidth = `${r.width}px`;
    this.box.style.left = `${Math.max(8, Math.min(r.left, innerWidth - this.box.offsetWidth - 8))}px`;
    this.box.style.top = `${Math.max(8, r.bottom + 4 + H < innerHeight ? r.bottom + 4 : r.top - H - 4)}px`;
    (this.box.querySelector("[aria-selected=true]") ?? this.box.firstChild)?.focus();
  }
  close() { this.box.hidden = true; this.b.setAttribute("aria-expanded", "false"); }
}

/// <ui-field name label type placeholder required> — input
class Field extends Part {
  build() {
    const a = (k) => this.getAttribute(k);
    this.i = h("input", { type: a("type") ?? "text", placeholder: a("placeholder"), "aria-label": a("label"), spellcheck: "false", autocomplete: "off" });
    this.i.addEventListener("input", () => this.removeAttribute("invalid"));
    this.i.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); this.closest("ui-form")?.submit(); } });
    this.append(...(this.hasAttribute("bare") ? [] : [h("span", { onclick: () => this.i.focus() }, a("label") ?? "")]), this.i);
  }
  get name() { return this.getAttribute("name"); }
  get value() { return this.i.value; }
  set value(v) { this.i.value = v; }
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

/// 설정 한 줄 <ui-row label note> 부품 </ui-row>. 스위치가 있으면 줄 어디를 눌러도 바뀐다
class Row extends Part {
  build() {
    const label = this.getAttribute("label"), note = this.getAttribute("note"), s = this.querySelector("ui-switch");
    for (const p of this.querySelectorAll("ui-switch,ui-select")) { p.init(); p.b.setAttribute("aria-label", label); }
    this.prepend(h("div", {}, label, ...(note ? [h("small", {}, note)] : [])));
    if (s) this.addEventListener("click", (e) => { if (!s.contains(e.target)) s.b.click(); });
  }
}

/// <ui-dialog heading>. 뒤의 화면은 막되 data-over 인 것(제목 줄·알림)은 쓸 수 있다 — 창을 옮기고 닫을 수 있어야 한다
let shown = null;
class Dialog extends Part {
  build() {
    this.setAttribute("role", "dialog");
    this.setAttribute("aria-label", this.getAttribute("heading"));
    this.hidden = true;
    const x = this.hasAttribute("closable") ? [h("ui-button", { variant: "icon", icon: "close", label: "닫기", onpress: () => this.close() })] : [];
    this.prepend(h("header", {}, h("h2", {}, this.getAttribute("heading")), ...x));
  }
  open() {
    shown?.close();
    this.from = document.activeElement;
    shown = this;
    this.hidden = false;
    for (const e of document.body.children) if (e !== this && !e.hasAttribute("data-over")) e.inert = true;
    this.scrollTop = 0;
    (this.querySelector("ui-field") ?? this.querySelector("ui-button"))?.focus();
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
///   { label, value, less, more }  줄이고 늘리기    { label, press } 누르기    { text } 설명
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
    outside(this, (e) => { if (!this.from?.contains(e.target)) this.close(); });
  }
  toggle(from, page) {
    if (!this.hidden) return this.close();
    this.from = from;
    this.path = [page];
    this.hidden = false;
    from.setAttribute("aria-expanded", "true");
    this.draw();
    this.focus();
  }
  close() { if (!this.hidden) { this.hidden = true; this.from?.setAttribute("aria-expanded", "false"); } }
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
      if (m.text) return h("p", {}, m.text);
      if (m.less) return h("div", {}, h("span", {}, m.label), h("ui-button", { variant: "icon", icon: "minus", label: `${m.label} ${m.words[0]}`, hint: m.words[0], onpress: m.less }), h("output", {}, m.value), h("ui-button", { variant: "icon", icon: "plus", label: `${m.label} ${m.words[1]}`, hint: m.words[1], onpress: m.more }));
      const pick = m.checked != null;
      return h("button", {
        type: "button", role: pick ? "menuitemradio" : "menuitem", "aria-checked": pick && String(m.checked), "data-more": !!m.page,
        onclick: () => { if (m.page) { this.path.push(m.page); this.draw(); this.focus(); } else { m.press(); if (pick) this.back(); } },
      }, ...(pick ? [m.checked ? icon("check") : h("i")] : m.icon ? [icon(m.icon)] : []), h("span", {}, m.label), ...(m.page ? [h("small", {}, m.value ?? ""), icon("right")] : []));
    }));
  }
}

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

/// 위아래 화살표로 옮기기
function walk(box, e) {
  const by = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!by) return false;
  const all = [...box.querySelectorAll("button")], i = all.indexOf(document.activeElement);
  all[i < 0 ? (by > 0 ? 0 : all.length - 1) : (i + by + all.length) % all.length]?.focus();
  return true;
}
const outside = (el, f) => addEventListener("pointerdown", (e) => { if (!el.contains(e.target)) f(e); }, true);
/// 글자를 쓰는 중인지 — 앱의 단축키를 멈춘다
export const typing = (e) => !!e.target.closest?.("ui-field");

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
addEventListener("mouseover", (e) => {
  const on = e.target.closest?.("[hint]");
  if (on === hint.on) return;
  hint.on = on;
  hint.hide();
  if (on) hint.at = setTimeout(() => on.isConnected && on.getClientRects().length && hint.show(on, on.getAttribute("hint")), 400);
});
document.documentElement.addEventListener("mouseleave", () => { hint.on = null; hint.hide(); });
addEventListener("pointerdown", () => { hint.hide(); delete document.documentElement.dataset.keys; }, true);
addEventListener("keydown", (e) => { hint.hide(); if (e.key === "Tab") document.documentElement.dataset.keys = ""; }, true);

for (const [name, part] of Object.entries({ button: Button, item: Item, card: Card, slider: Slider, switch: Switch, select: Select, field: Field, form: Form, row: Row, dialog: Dialog, menu: Menu, toast: Toast, spinner: Spinner })) customElements.define(`ui-${name}`, part);
