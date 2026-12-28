const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const win = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

let caps = {}, state = "idle", pos = 0, dur = null, dragging = false, hideAt, toastAt;

const call = (cmd, args) => invoke(cmd, args).catch((e) => toast(e?.message ?? String(e)));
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

async function open(input) {
  const name = await call("player_open", { input });
  if (name == null) return;
  $("title").textContent = name;
  win.setTitle(`${name} — LetsPlay`).catch(() => {});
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
  if (state === "playing") hideAt = setTimeout(() => !dragging && document.body.classList.add("hide"), 2500);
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
    if (v === "idle") win.setTitle("LetsPlay").catch(() => {});
  },
  position(v) { pos = v; },
  duration(v) { dur = v; },
  tracks,
  video(v) { $("info").textContent = `${v.width}×${v.height}${v.hardware ? ` · ${v.hardware}` : ""}`; },
  error(e) { toast(WHY[e.kind] ?? e.message); },
};

const seekTo = (s) => { if (caps.seek && dur) { pos = Math.min(Math.max(s, 0), dur); call("player_seek", { seconds: pos }); draw(); } };
const toggle = () => state === "ended" ? (seekTo(0), call("player_pause", { paused: false })) : call("player_pause", { paused: state !== "paused" });
const volume = (v) => { if (!caps.audio) return; $("vol").value = v; call("player_volume", { volume: $("vol").value / 100 }); };
const full = async () => win.setFullscreen(!(await win.isFullscreen()));

$("pick").onclick = async () => { const f = await call("pick_file"); if (f) open(f); };
$("url").onsubmit = (e) => { e.preventDefault(); open($("addr").value); };
$("play").onclick = toggle;
$("stop").onclick = () => call("player_stop");
$("full").onclick = full;
$("seek").oninput = () => { dragging = true; pos = ($("seek").value / 1000) * dur; draw(); };
$("seek").onchange = () => { dragging = false; seekTo(($("seek").value / 1000) * dur); };
$("vol").oninput = () => volume($("vol").value);
$("speed").onchange = () => call("player_speed", { speed: Number($("speed").value) });
for (const kind of ["audio", "subtitle"]) $(kind).onchange = () => call("player_track", { kind, id: $(kind).value ? Number($(kind).value) : null });
addEventListener("mousemove", show);
addEventListener("dblclick", (e) => { if (state !== "idle" && !e.target.closest("footer")) full(); });
addEventListener("keydown", (e) => {
  if (state === "idle" || e.ctrlKey || e.altKey || e.metaKey || e.target.matches("select,#addr")) return;
  const keys = { " ": toggle, ArrowLeft: () => seekTo(pos - 5), ArrowRight: () => seekTo(pos + 5), ArrowUp: () => volume(+$("vol").value + 5), ArrowDown: () => volume(+$("vol").value - 5), f: full, F: full, ㄹ: full, Escape: () => win.setFullscreen(false) };
  if (keys[e.key]) { e.preventDefault(); show(); keys[e.key](); }
});
window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(({ payload: p }) => { if (p.type === "drop" && p.paths[0]) open(p.paths[0]); });

await listen("player", ({ payload }) => { on[payload.type]?.(payload.value); draw(); });
const info = await call("player_info");
if (info) {
  caps = info.capabilities;
  if (info.initial) open(info.initial);
}
draw();
