import { host } from "./host.js";
const $ = (id) => document.getElementById(id);

let caps = {}, state = "idle", pos = 0, dur = null, dragging = false, list = [], current = null, at = null, live = false, hideAt, noteAt, toastAt, prefs = { skip_seconds: 5 };

const call = (cmd, args) => host.call(cmd, args).catch((e) => toast(e?.message ?? String(e)));
function toast(m) {
  $("toast").textContent = m;
  $("toast").hidden = false;
  clearTimeout(toastAt);
  toastAt = setTimeout(() => ($("toast").hidden = true), 5000);
}
/// 대화 상자. showModal 은 제목 줄까지 막아 창을 옮기거나 닫을 수 없어 쓰지 않는다
function modal(id) {
  shut();
  for (const e of ["start", "browse", "bar", "list", "sync"]) $(e).inert = true;
  $(id).show();
}
function shut() {
  const d = document.querySelector("dialog[open]");
  for (const e of ["start", "browse", "bar", "list", "sync"]) $(e).inert = false;
  d?.close();
  return !!d;
}
const clock = (s) => {
  s = Math.max(0, Math.floor(s));
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, p = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(s % 60)}` : `${m}:${p(s % 60)}`;
};

function playlist(v) {
  ({ items: list, current, live } = v);
  Object.assign(delay, { subtitle: v.subtitle_delay, audio: v.audio_delay });
  retry(null);
  if (document.activeElement !== $("vol")) $("vol").value = v.volume * 100;
  const name = list[current]?.name;
  $("title").textContent = name ?? "LetsPlay";
  host.title(name ? `${name} — LetsPlay` : "LetsPlay");
  $("count").textContent = list.length > 1 ? `${current + 1}/${list.length}` : "";
  $("prev").disabled = !(current > 0);
  $("next").disabled = !(current != null && current < list.length - 1);
  $("items").replaceChildren(...list.map((it, i) => {
    const b = document.createElement("button");
    b.textContent = it.name;
    b.title = it.name;
    if (i === current) b.setAttribute("aria-current", "true");
    b.onclick = () => call("player_play", { index: i });
    return b;
  }));
}
let retryAt;
/// 실시간이 끊겨 기다리는 동안 남은 시간을 보인다
function retry(v) {
  clearInterval(retryAt);
  $("retry").hidden = !v;
  draw();
  if (!v) return;
  let left = Math.round(v.seconds);
  const say = () => { $("retry").textContent = left > 0 ? `연결이 끊겼습니다 — ${left}초 뒤 다시 연결` : "다시 연결하는 중…"; left--; };
  say();
  retryAt = setInterval(say, 1000);
}
async function recent() {
  const r = (await call("recent_list")) ?? [];
  $("recent").hidden = !r.length;
  $("recents").replaceChildren(...r.map((x) => row(x.name, x.position ? `${clock(x.position)} 부터` : x.duration ? clock(x.duration) : "", () => call("recent_open", { index: x.index }))));
}

function draw() {
  document.body.classList.toggle("empty", state === "idle");
  document.body.classList.toggle("browsing", state === "idle" && at != null);
  $("busy").hidden = !$("retry").hidden || (state !== "opening" && state !== "buffering"); // 재연결 안내와 겹치지 않게
  $("live").hidden = !live;
  $("time").hidden = live;
  $("play-i").setAttribute("d", state === "playing" || state === "buffering" ? "M6 4h4v16H6zM14 4h4v16h-4z" : "M7 4l13 8-13 8z");
  $("seek").hidden = !caps.seek || !dur;
  $("vol").hidden = !caps.audio;
  $("speed").hidden = !caps.speed || !dur;
  $("time").textContent = dur ? `${clock(pos)} / ${clock(dur)}` : clock(pos);
  $("sync-b").hidden = !caps.delay || !(has("subtitle") || has("audio"));
  for (const k of ["subtitle", "audio"]) {
    $(`sy-${k}`).hidden = !has(k);
    $(`sy-${k}`).querySelector("output").textContent = late(k);
  }
  if (!dragging && dur) $("seek").value = (pos / dur) * 1000;
}
function show() {
  document.body.classList.remove("hide");
  clearTimeout(hideAt);
  if (state === "playing") hideAt = setTimeout(() => !dragging && $("list").hidden && $("sync").hidden && !document.querySelector("dialog[open]") && document.body.classList.add("hide"), 2500);
}

function tracks(list) {
  for (const kind of ["audio", "subtitle"]) {
    const el = $(kind), own = list.filter((t) => t.kind === kind);
    el.replaceChildren(new Option("끔", ""), ...own.map((t) => new Option([t.title, t.language].filter(Boolean).join(" · ") || `${t.id}번`, t.id, false, t.selected)));
    if (!own.some((t) => t.selected)) el.value = "";
    // 소리는 고를 것이 있을 때만, 자막은 하나라도 있으면
    el.parentElement.hidden = !caps.tracks || own.length < (kind === "audio" ? 2 : 1);
  }
}

const WHY = { auth: "계정이나 비밀번호가 맞지 않습니다", open: "열지 못했습니다 — 파일이 없거나 서버에 연결할 수 없습니다", format: "재생할 수 없는 형식입니다" };
// ── 서버(WebDAV) — at = { id, name, folder }. folder 는 서버가 준 자리(퍼센트 인코딩)를 그대로 쓴다
const size = (n) => n == null ? "" : n < 1e6 ? `${Math.ceil(n / 1e3)} KB` : n < 1e9 ? `${(n / 1e6).toFixed(0)} MB` : `${(n / 1e9).toFixed(1)} GB`;
function row(name, note, onclick) {
  const b = document.createElement("button"), n = document.createElement("span"), t = document.createElement("small");
  n.textContent = b.title = name;
  t.textContent = note;
  b.append(n, t);
  b.onclick = onclick;
  return b;
}
/// 등록한 것의 목록(서버·카메라)
async function registered(kind, box, note, onclick) {
  const l = (await call(`${kind}_list`)) ?? [];
  $(box).replaceChildren(...l.map((s) => {
    const d = document.createElement("div"), x = document.createElement("button");
    d.className = "srv";
    x.textContent = "지우기";
    x.className = "link";
    // 한 번 더 눌러야 지운다
    x.onclick = async () => { if (x.dataset.sure) { await call(`${kind}_remove`, { id: s.id }); registered(kind, box, note, onclick); } else { x.dataset.sure = 1; x.textContent = "정말 지우기"; setTimeout(() => { delete x.dataset.sure; x.textContent = "지우기"; }, 3000); } };
    d.append(row(s.name, note(s), () => onclick(s)), x);
    return d;
  }));
}
const servers = () => registered("server", "srv-list", (s) => s.user, (s) => browse(s, "", []));
const cameras = () => registered("camera", "cam-list", (c) => c.transport === "udp" ? "UDP" : "", (c) => call("camera_play", { id: c.id }));
$("cam-new").onclick = () => { $("cam-form").reset(); $("cam-msg").textContent = ""; modal("cam-dlg"); };
$("cam-cancel").onclick = () => shut();
$("cam-form").onsubmit = async (e) => {
  e.preventDefault();
  try {
    const warn = await host.call("camera_add", { name: $("cam-name").value, url: $("cam-url").value, user: $("cam-user").value, password: $("cam-pass").value, transport: $("cam-net").value });
    $("cam-form").reset();
    shut();
    if (warn) toast(warn);
    cameras();
  } catch (x) {
    $("cam-msg").textContent = x?.message ?? String(x);
  }
};
let asked = 0;
async function browse(s, folder, trail) {
  const mine = ++asked;
  $("busy").hidden = false;
  const l = await call("server_browse", { id: s.id, folder });
  if (mine !== asked) return; // 그 사이 다른 곳을 눌렀다
  $("busy").hidden = true;
  if (!l) return;
  at = { id: s.id, folder };
  $("browse").hidden = false;
  const steps = [{ name: s.name, path: "" }, ...trail];
  $("crumbs").replaceChildren(...steps.flatMap((p, i) => {
    const b = document.createElement("button");
    b.className = "link";
    b.textContent = p.name;
    b.disabled = i === steps.length - 1;
    b.onclick = () => browse(s, p.path, trail.slice(0, i));
    return i ? [" / ", b] : [b];
  }));
  $("entries").replaceChildren(...l.map((e) => e.folder
    ? row(`📁 ${e.name}`, "", () => browse(s, e.path, [...trail, e]))
    : row(e.name, size(e.size), () => call("server_play", { id: s.id, path: e.path }))));
  if (!l.length) $("entries").textContent = "볼 수 있는 영상이 없습니다";
  draw();
}
$("br-back").onclick = () => { asked++; at = null; $("browse").hidden = true; $("busy").hidden = true; draw(); };
$("srv-new").onclick = () => { $("srv-form").reset(); note(); modal("srv-dlg"); };
$("srv-cancel").onclick = () => shut();
const note = (m) => { $("srv-msg").textContent = m ?? (/^http:/i.test($("srv-url").value.trim()) ? "http:// 는 비밀번호가 암호화되지 않은 채 오갑니다. 집 안 서버가 아니면 https:// 를 쓰세요." : ""); };
$("srv-url").oninput = () => note();
$("srv-form").onsubmit = async (e) => {
  e.preventDefault();
  $("srv-ok").disabled = true;
  note("연결하는 중…");
  try {
    const r = await host.call("server_add", { name: $("srv-name").value, url: $("srv-url").value, user: $("srv-user").value, password: $("srv-pass").value });
    $("srv-pass").value = "";
    shut();
    if (r.warning) toast(r.warning);
    servers();
    browse(r.server, "", []);
  } catch (x) {
    note(x?.message ?? String(x));
  }
  $("srv-ok").disabled = false;
};

const on = {
  state(v) {
    state = v;
    if (v === "playing" || v === "idle") retry(null);
    show(); // 재생을 시작하면 숨기는 시계도 다시 돈다
    if (v === "opening") { pos = 0; dur = null; $("info").textContent = ""; tracks([]); }
    if (v === "idle") { recent(); $("list").hidden = $("sync").hidden = true; }
  },
  position(v) { pos = v; },
  duration(v) { dur = v; },
  tracks,
  playlist,
  retry,
  video(v) { $("info").textContent = `${v.width}×${v.height}${v.hardware ? ` · ${v.hardware}` : ""}`; },
  error(e) { toast(WHY[e.kind] ?? e.message); },
};

const seekTo = (s) => { if (caps.seek && dur) { pos = Math.min(Math.max(s, 0), dur); call("player_seek", { seconds: pos }); draw(); } };
const toggle = () => state === "ended" ? (seekTo(0), call("player_pause", { paused: false })) : call("player_pause", { paused: state !== "paused" });
const volume = (v) => { if (!caps.audio) return; $("vol").value = v; call("player_volume", { volume: $("vol").value / 100 }); };
/// 싱크: + 는 영상보다 늦게, - 는 빨리
const delay = { subtitle: 0, audio: 0 }, STEP = { subtitle: 0.1, audio: 0.05 }, NAME = { subtitle: "자막", audio: "소리" };
const late = (k) => { const d = delay[k]; return d ? `${Math.abs(d).toFixed(k === "audio" ? 2 : 1)}초 ${d > 0 ? "늦게" : "빨리"}` : "그대로"; };
const has = (k) => $(k).options.length > 1; // 첫 칸은 "끔"
async function shift(k, to) {
  if (!caps.delay || !has(k)) return;
  delay[k] = Math.round(to * 1000) / 1000; // 빨리 여러 번 눌러도 쌓이게 먼저 바꾼다
  const r = await call("player_delay", { kind: k, seconds: delay[k] });
  if (typeof r === "number" && Math.abs(r) < Math.abs(delay[k])) delay[k] = r; // 끝까지 갔다
  draw();
  if ($("sync").hidden) note1(`${NAME[k]} ${late(k)}`);
}
function note1(m) {
  $("note").textContent = m;
  $("note").hidden = false;
  clearTimeout(noteAt);
  noteAt = setTimeout(() => { $("note").hidden = true; }, 1500);
}
// ── 설정: 바꾸면 바로 적용한다
const field = (k) => $("set").querySelector(`[name=${k}]`);
function fill() {
  for (const [k, v] of Object.entries(prefs)) {
    const el = field(k);
    if (el.type === "checkbox") { el.checked = v; continue; }
    // 파일을 손으로 고쳐 목록에 없는 값이면 그 값을 넣어 보인다
    if (![...el.options].some((o) => Number(o.value) === v)) el.append(new Option(k === "skip_seconds" ? `${v}초` : `${v}배`, v));
    el.value = String(v);
  }
}
async function settings() {
  if ($("set").open) return shut();
  fill();
  $("set-hw").hidden = !caps.hardware_decoding;
  $("set-sub").hidden = !caps.tracks;
  modal("set");
  show();
  const a = await call("about");
  if (a) $("about").replaceChildren(...[["버전", a.version], ["재생 엔진", a.engine], ["설정 위치", a.config], ["라이선스", "MIT 또는 Apache-2.0"]].flatMap(([k, v]) => {
    const t = document.createElement("dt"), d = document.createElement("dd");
    t.textContent = k;
    d.textContent = v;
    return [t, d];
  }));
}
$("set").onchange = async (e) => {
  const el = e.target, k = el.name;
  prefs = (await call("preferences_set", { value: { ...prefs, [k]: el.type === "checkbox" ? el.checked : Number(el.value) } })) ?? prefs;
  fill();
};
$("set-b").onclick = settings;
$("set-x").onclick = shut;
$("set-clear").onclick = async () => { await call("recent_clear"); recent(); note1("기록을 지웠습니다"); };

// 제목 줄 끌기. 누르자마자 시작하면 창 관리자가 마우스를 가져가 두 번 누르기를 알 수 없다 — 움직인 뒤에 시작한다
let grab = null;
$("top").onmousedown = (e) => { grab = e.button === 0 && !e.target.closest("button") ? [e.screenX, e.screenY] : null; };
addEventListener("mouseup", () => { grab = null; });
addEventListener("mousemove", (e) => { if (grab && Math.hypot(e.screenX - grab[0], e.screenY - grab[1]) > 3) { grab = null; host.drag(); } });
$("top").ondblclick = (e) => { if (!e.target.closest("button")) host.maximize(); };
$("w-min").onclick = host.minimize;
$("w-max").onclick = host.maximize;
$("w-close").onclick = host.close;
host.onWindow(({ maximized, fullscreen }) => {
  document.body.classList.toggle("max", maximized || fullscreen);
  $("win").hidden = fullscreen;
  $("w-max").title = maximized ? "이전 크기로" : "최대화";
  $("w-max").ariaLabel = $("w-max").title;
  $("w-max-i").setAttribute("d", maximized ? "M6.5 9.5h8v8h-8zM9.5 9.5v-3h8v8h-3" : "M6.5 6.5h11v11h-11z");
});

const full = () => host.fullscreen();
const step = (by) => call("player_step", { by });
const panel = () => { $("list").hidden = !$("list").hidden; };

$("pick").onclick = () => call("player_pick", { add: false });
$("add").onclick = () => call("player_pick", { add: true });
$("url").onsubmit = (e) => { e.preventDefault(); call("player_open_address", { input: $("addr").value }); };
$("clear").onclick = async () => { await call("recent_clear"); recent(); };
$("prev").onclick = () => step(-1);
$("next").onclick = () => step(1);
$("menu").onclick = panel;
$("sync-b").onclick = () => { $("sync").hidden = !$("sync").hidden; };
for (const k of ["subtitle", "audio"]) {
  const [less, more] = $(`sy-${k}`).querySelectorAll("button");
  less.onclick = () => shift(k, delay[k] - STEP[k]);
  more.onclick = () => shift(k, delay[k] + STEP[k]);
}
$("sy-reset").onclick = () => { shift("subtitle", 0); shift("audio", 0); };
$("play").onclick = toggle;
$("stop").onclick = () => call("player_stop");
$("full").onclick = full;
$("seek").oninput = () => { dragging = true; pos = ($("seek").value / 1000) * dur; draw(); };
$("seek").onchange = () => { dragging = false; seekTo(($("seek").value / 1000) * dur); };
$("vol").oninput = () => volume($("vol").value);
$("speed").onchange = () => call("player_speed", { speed: Number($("speed").value) });
for (const kind of ["audio", "subtitle"]) $(kind).onchange = () => call("player_track", { kind, id: $(kind).value ? Number($(kind).value) : null });
addEventListener("mousemove", show);
addEventListener("dblclick", (e) => { if (state !== "idle" && !e.target.closest("header,footer,#list,#sync,dialog")) full(); });
addEventListener("keydown", (e) => {
  if (e.key === "Escape" && shut()) return;
  if (e.key === "," && !e.target.matches("input:not([type=range]):not([type=checkbox])")) return settings();
  if (document.querySelector("dialog[open]")) return;
  if (state === "idle" || e.ctrlKey || e.altKey || e.metaKey || e.target.matches("select,input:not([type=range])")) return;
  const keys = { " ": toggle, ArrowLeft: () => seekTo(pos - prefs.skip_seconds), ArrowRight: () => seekTo(pos + prefs.skip_seconds), ArrowUp: () => volume(+$("vol").value + 5), ArrowDown: () => volume(+$("vol").value - 5), f: full, F: full, ㄹ: full, PageUp: () => step(-1), PageDown: () => step(1), z: () => shift("subtitle", delay.subtitle - 0.1), x: () => shift("subtitle", delay.subtitle + 0.1), ㅋ: () => keys.z(), ㅌ: () => keys.x(), Z: () => keys.z(), X: () => keys.x(), l: panel, L: panel, ㅣ: panel, Escape: () => host.fullscreen(false) };
  if (keys[e.key]) { e.preventDefault(); show(); keys[e.key](); }
});
servers();
cameras();
await host.onPlayer((u) => { on[u.type]?.(u.value); draw(); });
recent();
prefs = (await call("preferences_get")) ?? prefs;
caps = (await call("player_ready"))?.capabilities ?? {};
draw();
