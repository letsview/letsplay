import { host } from "./host.js";
const $ = (id) => document.getElementById(id);

let caps = {}, state = "idle", pos = 0, dur = null, dragging = false, list = [], current = null, hideAt, toastAt;

const call = (cmd, args) => host.call(cmd, args).catch((e) => toast(e?.message ?? String(e)));
function toast(m) {
  $("toast").textContent = m;
  $("toast").hidden = false;
  clearTimeout(toastAt);
  toastAt = setTimeout(() => ($("toast").hidden = true), 5000);
}
const clock = (s) => {
  s = Math.max(0, Math.floor(s));
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, p = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(s % 60)}` : `${m}:${p(s % 60)}`;
};

function playlist(v) {
  ({ items: list, current } = v);
  if (document.activeElement !== $("vol")) $("vol").value = v.volume * 100;
  const name = list[current]?.name;
  $("title").textContent = name ?? "";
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
async function recent() {
  const r = (await call("recent_list")) ?? [];
  $("recent").hidden = !r.length;
  $("recents").replaceChildren(...r.map((x) => {
    const b = document.createElement("button"), n = document.createElement("span"), t = document.createElement("small");
    n.textContent = b.title = x.name;
    t.textContent = x.position ? `${clock(x.position)} 부터` : x.duration ? clock(x.duration) : "";
    b.append(n, t);
    b.onclick = () => call("recent_open", { index: x.index });
    return b;
  }));
}

function draw() {
  document.body.classList.toggle("empty", state === "idle");
  $("busy").hidden = state !== "opening" && state !== "buffering";
  $("play-i").setAttribute("d", state === "playing" || state === "buffering" ? "M6 4h4v16H6zM14 4h4v16h-4z" : "M7 4l13 8-13 8z");
  $("seek").hidden = !caps.seek || !dur;
  $("vol").hidden = !caps.audio;
  $("speed").hidden = !caps.speed || !dur;
  $("time").textContent = dur ? `${clock(pos)} / ${clock(dur)}` : clock(pos);
  if (!dragging && dur) $("seek").value = (pos / dur) * 1000;
}
function show() {
  document.body.classList.remove("hide");
  clearTimeout(hideAt);
  if (state === "playing") hideAt = setTimeout(() => !dragging && $("list").hidden && document.body.classList.add("hide"), 2500);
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

const WHY = { open: "열지 못했습니다 — 파일이 없거나 서버에 연결할 수 없습니다", format: "재생할 수 없는 형식입니다" };
const on = {
  state(v) {
    state = v;
    show(); // 재생을 시작하면 숨기는 시계도 다시 돈다
    if (v === "opening") { pos = 0; dur = null; $("info").textContent = ""; tracks([]); }
    if (v === "idle") { recent(); $("list").hidden = true; }
  },
  position(v) { pos = v; },
  duration(v) { dur = v; },
  tracks,
  playlist,
  video(v) { $("info").textContent = `${v.width}×${v.height}${v.hardware ? ` · ${v.hardware}` : ""}`; },
  error(e) { toast(WHY[e.kind] ?? e.message); },
};

const seekTo = (s) => { if (caps.seek && dur) { pos = Math.min(Math.max(s, 0), dur); call("player_seek", { seconds: pos }); draw(); } };
const toggle = () => state === "ended" ? (seekTo(0), call("player_pause", { paused: false })) : call("player_pause", { paused: state !== "paused" });
const volume = (v) => { if (!caps.audio) return; $("vol").value = v; call("player_volume", { volume: $("vol").value / 100 }); };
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
$("play").onclick = toggle;
$("stop").onclick = () => call("player_stop");
$("full").onclick = full;
$("seek").oninput = () => { dragging = true; pos = ($("seek").value / 1000) * dur; draw(); };
$("seek").onchange = () => { dragging = false; seekTo(($("seek").value / 1000) * dur); };
$("vol").oninput = () => volume($("vol").value);
$("speed").onchange = () => call("player_speed", { speed: Number($("speed").value) });
for (const kind of ["audio", "subtitle"]) $(kind).onchange = () => call("player_track", { kind, id: $(kind).value ? Number($(kind).value) : null });
addEventListener("mousemove", show);
addEventListener("dblclick", (e) => { if (state !== "idle" && !e.target.closest("footer,#list")) full(); });
addEventListener("keydown", (e) => {
  if (state === "idle" || e.ctrlKey || e.altKey || e.metaKey || e.target.matches("select,#addr")) return;
  const keys = { " ": toggle, ArrowLeft: () => seekTo(pos - 5), ArrowRight: () => seekTo(pos + 5), ArrowUp: () => volume(+$("vol").value + 5), ArrowDown: () => volume(+$("vol").value - 5), f: full, F: full, ㄹ: full, PageUp: () => step(-1), PageDown: () => step(1), l: panel, L: panel, ㅣ: panel, Escape: () => host.fullscreen(false) };
  if (keys[e.key]) { e.preventDefault(); show(); keys[e.key](); }
});
await host.onPlayer((u) => { on[u.type]?.(u.value); draw(); });
recent();
caps = (await call("player_ready"))?.capabilities ?? {};
draw();
