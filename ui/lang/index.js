// 화면의 말. 한국어 문구가 열쇠이고, 다른 말은 lang/<말>.js 의 표에 있다. {0} 은 채워 넣을 자리.
// 같은 한국어를 다르게 옮겨야 하면 뒤에 @구분 을 붙인다(화면에는 나오지 않는다)
const TABLES = { en: () => import("./en.js"), ja: () => import("./ja.js"), zh: () => import("./zh.js") };
let table = {}, forms = [], turn = 0;

/// 쓸 말을 고른다. 비었으면 시스템의 말, 없는 말이면 영어. 읽는 사이에 또 골랐으면 false
export async function use(name) {
  const known = (l) => (l = l.toLowerCase().split(/[-_]/)[0]) === "ko" || TABLES[l] ? l : null;
  const lang = known(name || "") ?? navigator.languages.map(known).find(Boolean) ?? "en";
  const mine = ++turn, got = lang === "ko" ? {} : (await TABLES[lang]()).default;
  if (mine !== turn) return false;
  table = got;
  document.documentElement.lang = lang === "zh" ? "zh-Hans" : lang;
  forms = Object.keys(table).filter((k) => k.includes("{0}")).map((k) => [new RegExp(`^${k.split(/\{\d\}/).map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("(.*)")}$`, "s"), k]);
  return true;
}
const fill = (s, args) => s.replace(/\{(\d)\}/g, (_, i) => args[i]);
export const tr = (key, ...args) => fill(table[key] ?? key.replace(/@.*$/, ""), args);
/// 앱(Rust)이 준 말. 표의 문구와 같거나 꼴이 맞으면 옮기고, 모르는 것은 그대로 둔다
export function said(m) {
  if (!/[가-힣]/.test(m)) return m;
  if (table[m]) return table[m];
  for (const [form, key] of forms) {
    const r = form.exec(m);
    if (r) return fill(table[key], r.slice(1).map(said));
  }
  return m;
}
const marks = []; // index.html 의 [마디, 속성 이름, 한국어]
/// index.html 에 적힌 말을 옮긴다. 부품이 만들어지기 전에 부른다
export function page(root) {
  const korean = /[가-힣]/, all = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  for (let n = all.currentNode; n; n = all.nextNode()) {
    if (n.nodeType === Node.TEXT_NODE) { if (korean.test(n.data)) marks.push([n, null, n.data.trim()]); } else for (const a of n.attributes) if (korean.test(a.value)) marks.push([n, a.name, a.value]);
  }
  repage();
}
/// 말을 바꾼 뒤 그것들을 다시 옮긴다
export function repage() {
  for (const [n, a, key] of marks) a ? n.setAttribute(a, tr(key)) : n.data = tr(key);
}
