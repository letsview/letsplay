import { host } from "./host.js";
import { tr, said, use, repage } from "./lang/index.js";
import { h, dialog, typing, editMenu, unhint, retell } from "./kit/kit.js";
const $ = (id) => document.getElementById(id);
/// 미리 옮겨 두는 말. 말을 바꾸면 다시 옮긴다
const spokenFor = [], inWords = (f) => { spokenFor.push(f); f(); };
const when = (id, type, f) => $(id).addEventListener(type, f);

let caps = {}, state = "idle", pos = 0, dur = null, list = [], current = null, net = false, at = null, live = false, speed = 1, fit = 0, seen = false, loud = 100, hideAt, prefs = { skip_seconds: 5 };
let around = {}; // 이전·다음을 누르면 갈 곳
let own = { audio: [], subtitle: [] }, lastSubtitle = null;

const call = (cmd, args) => host.call(cmd, args).catch((e) => toast(e?.kind === "subtitle" ? why(e) : said(e?.message ?? String(e))));
let FILES; // 파일 고르는 창에 보일 이름
inWords(() => { FILES = [tr("영상·음악"), tr("모든 파일")]; });
const why = (e) => e?.kind === "subtitle" ? `${WHY.subtitle} — ${said(e.message)}` : WHY[e?.kind] ?? said(e?.message ?? String(e));
const toast = (m) => $("toast").say(m, 5);
const clock = (s) => {
  s = Math.max(0, Math.floor(s));
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, p = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(s % 60)}` : `${m}:${p(s % 60)}`;
};

function playlist(v) {
  ({ items: list, current, live } = v);
  around = { prev: v.prev, next: v.next };
  Object.assign(delay, { subtitle: v.subtitle_delay, audio: v.audio_delay });
  retry(null);
  $("vol").value = v.volume * 100;
  const name = list[current]?.name;
  $("title").textContent = name ?? "LetsPlay";
  host.title(name ? `${name} — LetsPlay` : "LetsPlay");
  $("count").textContent = list.length > 1 ? `${current + 1}/${list.length}` : "";
  $("prev").hidden = $("next").hidden = live && list.length < 2;
  labels();
  $("items").replaceChildren(...list.map((it, i) => h("ui-item", { icon: i === current ? "play" : "film", name: it.name, current: i === current, onpress: () => call("player_play", { index: i }) })));
}
let retryAt;
/// 실시간이 끊겨 기다리는 동안 남은 시간을 보인다
function retry(v) {
  clearInterval(retryAt);
  if (!v) $("retry").clear();
  if (!v) return draw();
  let left = Math.round(v.seconds);
  const say = () => { $("retry").say(left > 0 ? tr("연결이 끊겼습니다 — {0}초 뒤 다시 연결", left) : tr("다시 연결하는 중…")); left--; };
  say();
  draw();
  retryAt = setInterval(say, 1000);
}
async function recent() {
  const r = (await call("recent_list")) ?? [];
  $("recent-clear").hidden = !r.length;
  $("no-recent").hidden = !!r.length;
  $("recents").replaceChildren(...r.slice(0, 5).map((x) => {
    const open = (more) => call("recent_open", { index: x.index, ...more }), on = () => x.position && prefs.resume; // 설정은 목록보다 늦게 온다
    const item = h("ui-item", { icon: "film", name: x.name, thumb: true, onpress: () => open() });
    if (x.still) call("recent_still", { id: x.still }).then((jpeg) => jpeg && item.picture(jpeg));
    const row = offer(h("div", { class: "reg" }, item, h("ui-button", { variant: "icon", icon: "more", label: tr("더 보기"), onpress: ({ currentTarget: b }) => {
      if (dismissed) return; // 펴져 있던 것을 닫으려고 누른 것
      const r = b.getBoundingClientRect();
      $("options").at(r.right, r.bottom, row.offers);
    } })), () => [
      act("play", on() ? tr("이어서 재생") : tr("재생"), null, () => open()),
      on() && act("history", tr("처음부터 재생"), null, () => open({ anew: true })),
      { line: true },
      act("close", tr("목록에서 지우기"), null, async () => { await call("recent_hide", { index: x.index }); recent(); }),
      drop(tidy, tr("모두 비우기"), tr("정말 비우기")),
    ]);
    return row;
  }));
}

function draw() {
  document.body.classList.toggle("empty", state === "idle");
  document.body.classList.toggle("networking", state === "idle" && net && at == null);
  document.body.classList.toggle("browsing", state === "idle" && at != null);
  $("busy").hidden = !$("retry").hidden || (state !== "opening" && state !== "buffering"); // 재연결 안내와 겹치지 않게
  $("live").hidden = !live;
  $("time").hidden = live;
  const going = state === "playing" || state === "buffering";
  $("play").icon = going ? "pause" : "play";
  $("play").setAttribute("label", going ? tr("일시정지") : tr("재생"));
  $("seek").hidden = !caps.seek || !dur;
  $("seek").value = dur ? pos / dur : 0;
  $("seek").ahead = dur && ready > pos ? Math.min(ready / dur, 1) : 0;
  $("sound").hidden = !caps.audio;
  $("mute").icon = $("vol").value === 0 ? "mute" : $("vol").value < 50 ? "volume-low" : "volume";
  $("mute").setAttribute("label", $("vol").value === 0 ? tr("소리 켜기") : tr("음소거"));
  $("time").textContent = dur ? `${clock(pos)} / ${clock(dur)}` : clock(pos);
  $("cc").hidden = !caps.tracks || !has("subtitle");
  $("cc").setAttribute("aria-pressed", String(!!picked("subtitle")));
  $("gear").hidden = !options().items.length;
  $("menu").setAttribute("aria-expanded", String(!$("list").hidden));
  lift();
}
/// 조작줄은 이만큼 가만히 두거나 영상을 누르면 숨는다. 마우스를 움직이거나 다시 누르면 나온다
const QUIET = 2500;
let ready = 0; // 네트워크에서 받아 둔 자리
const hidden = () => document.body.classList.contains("hide");
function show() {
  document.body.classList.remove("hide");
  lift();
  clearTimeout(hideAt);
  if (["playing", "paused", "buffering"].includes(state)) hideAt = setTimeout(rest, QUIET);
}
/// 쓰는 중이면 다 쓸 때까지 기다린다
const rest = () => ($("seek").held || $("vol").held || !$("list").hidden || !$("options").hidden || dialog() ? show() : hide());
let still = null, mouse = [0, 0]; // 숨길 때의 마우스 자리
function hide() {
  clearTimeout(hideAt);
  still = mouse;
  document.body.classList.add("hide");
  unhint();
  lift();
}
/// 조작줄이 보이는 동안 자막을 그 위로 올린다
let lifted = 0;
function lift() {
  const over = state !== "idle" && picked("subtitle") && !document.body.classList.contains("hide");
  const top = $("seek").hidden ? $("play").getBoundingClientRect().top : $("seek").getBoundingClientRect().top;
  const f = over ? Math.ceil(((innerHeight - top) / innerHeight) * 100) / 100 : 0;
  if (f !== lifted) call("player_subtitle_inset", { fraction: (lifted = f) });
}
addEventListener("resize", lift);

// ── 소리·자막
const has = (k) => own[k].length > 0;
const picked = (k) => own[k].find((t) => t.selected);
const called = (t) => [t.title, t.language].filter(Boolean).join(" · ") || tr("{0}번", t.id);
function tracks(all) {
  own = { audio: all.filter((t) => t.kind === "audio"), subtitle: all.filter((t) => t.kind === "subtitle") };
  lastSubtitle = picked("subtitle")?.id ?? (own.subtitle.some((t) => t.id === lastSubtitle) ? lastSubtitle : null);
  $("options").refresh();
}
function pick(kind, id) {
  for (const t of own[kind]) t.selected = t.id === id; // 엔진의 답을 기다리지 않고 먼저 보인다
  if (kind === "subtitle" && id != null) lastSubtitle = id;
  call("player_track", { kind, id });
  draw();
}
function captions() {
  if (!caps.tracks || !has("subtitle")) return;
  pick("subtitle", picked("subtitle") ? null : lastSubtitle ?? own.subtitle[0].id);
  note1(picked("subtitle") ? tr("자막 {0}", called(picked("subtitle"))) : tr("자막 끔"));
}
/// 톱니바퀴 메뉴. 없는 기능은 줄도 없다
const trackPage = (kind) => () => ({ title: NAME[kind], items: [...(has(kind) ? [{ label: tr("끔"), checked: !picked(kind), press: () => pick(kind, null) }] : []), ...own[kind].map((t) => ({ label: called(t), checked: t.selected, press: () => pick(kind, t.id) })),
  ...(kind === "subtitle" && caps.external_subtitles && list[current]?.server ? [{ icon: "server", label: tr("서버에서 자막 고르기…"), press: () => { $("options").close(); subtitles(null); } }] : []),
  ...(kind === "subtitle" && caps.external_subtitles ? [{ icon: "folder", label: tr("자막 파일 열기…"), press: () => { $("options").close(); call("player_pick_subtitle", { names: [tr("자막"), tr("모든 파일")] }); } }] : [])] });
/// 보고 있는 영상의 서버에서 자막을 고르는 창. folder 가 없으면 영상이 든 폴더
let looking = 0;
async function subtitles(folder) {
  const mine = ++looking, dlg = $("sub-dlg"), say = (m) => { $("sub-msg").textContent = m; };
  if (folder == null) { $("sub-list").replaceChildren(); $("sub-at").textContent = ""; dlg.open(); show(); }
  say(tr("찾는 중…"));
  const ask = async (f, done) => { try { const r = await f; if (mine === looking && !dlg.hidden) done(r); } catch (e) { if (mine === looking) say(why(e)); } };
  await ask(host.call("subtitle_browse", { folder }), ({ folder: at, entries }) => {
    const up = at.includes("/") ? at.slice(0, at.lastIndexOf("/")) : "";
    $("sub-at").textContent = `/${plain(at)}`;
    $("sub-list").replaceChildren(...(at ? [h("ui-item", { icon: "back", name: tr("위 폴더"), onpress: () => subtitles(up) })] : []), ...entries.map((e) => h("ui-item", {
      icon: e.folder ? "folder" : "captions", name: e.name, note: e.folder ? "" : size(e.size),
      onpress: () => e.folder ? subtitles(e.path) : (say(tr("여는 중…")), ask(host.call("subtitle_add", { path: e.path }), () => { dlg.close(); note1(tr("자막 {0}", e.name)); })),
    })));
    say(entries.some((e) => !e.folder) ? "" : tr("이 폴더에는 자막이 없습니다"));
  });
}
// ── 미디어 정보
let card = null; // 풀고 있는 그래픽 카드
const FORMATS = { matroska: "Matroska (MKV·WebM)", mkv: "Matroska (MKV·WebM)", mov: "MP4·MOV", mpegts: "MPEG-TS", mpeg: "MPEG-PS", asf: "ASF (WMV)", flv: "FLV", rtsp: "RTSP", hls: "HLS" };
const CODECS = { h264: "H.264 (AVC)", hevc: "H.265 (HEVC)", av1: "AV1", vp9: "VP9", vp8: "VP8", mpeg4: "MPEG-4", mpeg2video: "MPEG-2", aac: "AAC", ac3: "Dolby Digital (AC-3)", eac3: "Dolby Digital Plus (E-AC-3)", truehd: "Dolby TrueHD", dts: "DTS", opus: "Opus", vorbis: "Vorbis", flac: "FLAC", mp3: "MP3" };
let TAGS;
inWords(() => { TAGS = [["title", tr("제목")], ["artist", tr("만든이")], ["album", tr("앨범")], ["show", tr("프로그램")], ["genre", tr("장르")], ["date", tr("날짜")], ["creation_time", tr("만든 때")], ["comment", tr("설명")], ["description", tr("설명")], ["copyright", tr("저작권")], ["encoder", tr("만든 프로그램")]]; });
const speedOf = (b) => !b ? null : b >= 1e6 ? `${(b / 1e6).toFixed(1)} Mbps` : `${Math.round(b / 1e3)} kbps`;
async function facts() {
  const d = await call("media_details");
  if (state === "idle") return;
  if (!d) return note1(tr("아직 정보를 읽지 못했습니다"));
  const part = (name, rows) => (rows = rows.filter(([, v]) => v), rows.length ? [h("section", {}, h("h3", {}, name), ...rows.flat().map((x) => h("span", {}, String(x))))] : []);
  const codec = (t) => [CODECS[t.codec] ?? t.codec?.toUpperCase(), t.profile].filter(Boolean).join(" · ");
  const shape = { mono: tr("모노"), stereo: tr("스테레오") }, form = d.format?.split(",")[0];
  const of = (kind) => d.tracks.filter((t) => t.kind === kind), all = (kind) => of(kind).map((t, i, l) => {
    const mine = own[kind]?.find((x) => x.id === t.id), more = l.length > 1;
    return part(`${kind === "video" ? tr("영상") : tr("소리")}${more ? ` ${i + 1}` : ""}${more && mine?.selected ? ` (${tr("재생 중")})` : ""}`, [
      [tr("이름"), mine && [mine.title, mine.language].filter(Boolean).join(" · ")],
      [tr("코덱"), codec(t)],
      [tr("해상도"), t.width && t.height && `${t.width}×${t.height}`],
      [tr("프레임"), t.fps && tr("초당 {0}장", Number(t.fps.toFixed(3)))],
      [tr("색"), t.depth && `${tr("{0}비트", t.depth)}${t.hdr ? ` · HDR (${t.hdr})` : ""}`],
      [tr("채널"), shape[t.channels] ?? t.channels],
      [tr("샘플 레이트"), t.rate && `${t.rate / 1000} kHz`],
      [tr("비트레이트"), speedOf(t.bitrate)],
      [tr("디코딩"), kind === "video" && !more && (card ? tr("그래픽 카드 ({0})", card) : "CPU")],
    ]);
  });
  const said = new Set([d.name]);
  $("facts").lastElementChild.replaceChildren(...[
    part(tr("파일"), [
      [tr("이름"), d.name], [tr("위치"), d.place !== d.name && d.place], [tr("형식"), form && (FORMATS[form] ?? form.toUpperCase())], [tr("크기"), d.bytes && size(d.bytes)],
      [tr("길이"), dur && clock(dur)], [tr("비트레이트"), speedOf(d.bitrate ?? (d.bytes && dur ? (d.bytes * 8) / dur : null))],
    ]),
    part(tr("내용"), TAGS.map(([k, name]) => [name, d.tags[k]?.trim().slice(0, 500)]).filter(([, v]) => v && !said.has(v) && said.add(v))),
    ...all("video"), ...all("audio"),
    part(tr("자막"), own.subtitle.map((t, i) => [`${i + 1}${t.selected ? ` (${tr("고름")})` : ""}`, [called(t), t.codec?.toUpperCase()].filter(Boolean).join(" · ")])),
  ].flat());
  if (dialog() !== $("facts")) $("facts").open();
  show();
}
const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2], pace = (v) => v === 1 ? tr("보통") : tr("{0}배", v);
const speedPage = () => ({ title: tr("재생 속도"), items: SPEEDS.map((v) => ({ label: pace(v), checked: v === speed, press: () => { speed = v; call("player_speed", { speed: v }); } })) });
// ── 재생 모드: 섞기와 되풀이는 따로 정한다
let AGAIN;
inWords(() => { AGAIN = { off: tr("반복 안 함"), all: tr("목록 전체 반복"), one: tr("한 영상 반복") }; });
async function mode(change, say) {
  prefs = (await call("preferences_set", { value: { ...prefs, ...change } })) ?? prefs;
  modes();
  $("options").refresh();
  if (say) note1("shuffle" in change ? prefs.shuffle ? tr("무작위 재생 켬") : tr("무작위 재생 끔") : AGAIN[prefs.repeat]);
}
const shuffle = () => mode({ shuffle: !prefs.shuffle }, true);
const repeat = () => mode({ repeat: { off: "all", all: "one" }[prefs.repeat] ?? "off" }, true);
function modes() {
  $("shuffle").setAttribute("aria-pressed", String(!!prefs.shuffle));
  $("repeat").setAttribute("aria-pressed", String(["all", "one"].includes(prefs.repeat)));
  $("repeat").icon = prefs.repeat === "one" ? "repeat-one" : "repeat";
  $("repeat").setAttribute("label", AGAIN[prefs.repeat] ?? AGAIN.off);
  labels();
}
const modePage = () => ({ title: tr("재생 모드"), items: [
  { label: tr("무작위 재생"), checked: !!prefs.shuffle, press: () => mode({ shuffle: !prefs.shuffle }) }, { line: true },
  ...Object.entries(AGAIN).map(([k, label]) => ({ label, checked: prefs.repeat === k, press: () => mode({ repeat: k }) })),
] });
/// 화면 비율. 앱을 끌 때까지 남는다
let FITS;
inWords(() => { FITS = [[tr("원본"), "original"], ["16:9", { ratio: 16 / 9 }], ["4:3", { ratio: 4 / 3 }], ["1.85:1", { ratio: 1.85 }], ["2.35:1", { ratio: 2.35 }], [tr("잘라서 채우기"), "crop"], [tr("늘려서 채우기"), "stretch"]]; });
function reshape(i) {
  if (!caps.fit || !seen) return;
  fit = i % FITS.length;
  call("player_fit", { fit: FITS[fit][1] });
  if ($("options").hidden) note1(tr("화면 비율 {0}", FITS[fit][0]));
}
const fitPage = () => ({ title: tr("화면 비율"), items: FITS.map(([label], i) => ({ label, checked: i === fit, press: () => reshape(i) })) });
const syncPage = () => ({ title: tr("싱크"), items: [
  ...["subtitle", "audio"].filter(has).map((k) => ({ label: NAME[k], value: late(k), words: [tr("빨리"), tr("늦게")], less: () => shift(k, delay[k] - STEP[k]), more: () => shift(k, delay[k] + STEP[k]) })),
  { label: tr("모두 처음으로"), press: () => { shift("subtitle", 0); shift("audio", 0); } },
  { text: tr("자막은 이 영상에만, 소리는 모든 영상에 적용됩니다.") },
] });
const options = () => ({ items: [
  (caps.external_subtitles || (caps.tracks && has("subtitle"))) && { icon: "captions", label: tr("자막"), value: picked("subtitle") ? called(picked("subtitle")) : tr("끔"), page: trackPage("subtitle") },
  caps.tracks && own.audio.length > 1 && { icon: "sound", label: tr("소리"), value: picked("audio") ? called(picked("audio")) : tr("끔"), page: trackPage("audio") }, // 고를 것이 있을 때만
  caps.speed && dur && { icon: "speed", label: tr("재생 속도"), value: pace(speed), page: speedPage },
  state !== "idle" && !live && { icon: prefs.repeat === "one" ? "repeat-one" : prefs.repeat === "all" || !prefs.shuffle ? "repeat" : "shuffle", label: tr("재생 모드"), value: [prefs.shuffle && tr("무작위"), prefs.repeat !== "off" && AGAIN[prefs.repeat]].filter(Boolean).join(" · ") || tr("차례로"), page: modePage },
  caps.fit && seen && { icon: "fit", label: tr("화면 비율"), value: FITS[fit][0], page: fitPage },
  caps.delay && (has("subtitle") || has("audio")) && { icon: "sync", label: tr("자막·소리 싱크"), value: delay.subtitle || delay.audio ? tr("맞춤") : tr("그대로"), page: syncPage },
  state !== "idle" && { icon: "info", label: tr("미디어 정보"), key: keyName("facts"), press: () => { $("options").close(); facts(); } },
].filter(Boolean) });
/// 오른쪽 버튼 메뉴의 한 줄
const act = (icon, label, key, f, more) => ({ icon, label, key, press: () => { $("options").close(); f(); }, ...more });
/// 한 번 더 물어보고 지운다
const drop = (f, label = tr("지우기"), sure = tr("정말 지우기")) => ({ icon: "trash", label, page: () => ({ title: label, items: [act("trash", sure, null, f)] }) });
/// 그것의 오른쪽 버튼 메뉴를 붙인다. items 는 줄들을 주는 것
const offer = (el, items) => Object.assign(el, { offers: () => ({ items: items().filter(Boolean) }) });
/// 오른쪽 버튼 메뉴. 제 메뉴가 없는 곳에 쓴다
const quick = () => {
  const on = state !== "idle", going = state === "playing" || state === "buffering", many = on && !$("next").hidden, own = on ? options().items : [];
  return { items: [
    on && act(going ? "pause" : "play", going ? tr("일시정지") : tr("재생"), keyName("toggle"), toggle),
    many && act("prev", tr("이전 영상"), keyName("prev"), () => step(-1)),
    many && act("next", tr("다음 영상"), keyName("next"), () => step(1)),
    on && caps.audio && act($("vol").value ? "mute" : "volume", $("vol").value ? tr("음소거") : tr("소리 켜기"), keyName("mute"), mute),
    own.length && { line: true }, ...own,
    on && { line: true },
    act($("full").icon, $("full").icon === "full" ? tr("전체 화면") : tr("전체 화면 끝내기"), on ? keyName("full") : null, full),
    on && act("list", $("list").hidden ? tr("재생 목록 보기") : tr("재생 목록 닫기"), keyName("list"), panel),
    { line: true },
    act("folder", tr("파일 열기…"), null, () => call("player_pick", { add: false, names: FILES })),
    act("tune", tr("설정"), keyName("settings"), settings),
    on && act("back", tr("그만 보기"), null, () => call("player_stop")),
  ].filter(Boolean) };
};
addEventListener("contextmenu", (e) => {
  e.preventDefault(); // 웹뷰의 메뉴(새로 고침 등)는 쓰지 않는다
  if (holdAt) return; // 손가락으로 길게 누르기
  if (e.target.closest?.("ui-menu")) return;
  const edit = editMenu(e, () => $("options").close());
  if (!edit && dialog()) return;
  show();
  let own = dialog() ? null : e.target;
  while (own && !own.offers) own = own.parentElement;
  unhint();
  $("options").at(e.clientX, e.clientY, edit ? () => ({ items: edit }) : own?.offers ?? quick);
});

let WHY;
inWords(() => { WHY = { auth: tr("계정이나 비밀번호가 맞지 않습니다"), open: tr("열지 못했습니다 — 파일이 없거나 서버에 연결할 수 없습니다"), format: tr("재생할 수 없는 형식입니다"), no_seek: tr("이 서버에서는 볼 수 없는 영상입니다 — 서버가 파일 중간부터 읽기(Range)를 지원하지 않습니다. 내려받아서 여세요"), subtitle: tr("자막을 열지 못했습니다") }; });
// ── 서버 — at = { id, folder, server }. folder 는 서버가 준 자리(퍼센트 인코딩)를 그대로 쓴다
const SCHEMES = {
  https: { name: "WebDAV", port: 443, dav: true }, http: { name: "WebDAV", port: 80, dav: true, open: true },
  smb: { name: "SMB", port: 445, smb: true }, sftp: { name: "SFTP", port: 22, home: true, ssh: true },
  ftps: { name: "FTP", port: 21, home: true }, ftp: { name: "FTP", port: 21, home: true, open: true },
};
const size = (n) => n == null ? "" : n < 1e6 ? `${Math.ceil(n / 1e3)} KB` : n < 1e9 ? `${(n / 1e6).toFixed(0)} MB` : `${(n / 1e9).toFixed(1)} GB`;
/// 등록한 것의 목록(서버·카메라)
async function registered(kind, box, note, onpress, edit) {
  const l = (await call(`${kind}_list`)) ?? [];
  $(box).replaceChildren(...l.map((s) => {
    // 한 번 더 눌러야 지운다
    const remove = async () => { await call(`${kind}_remove`, { id: s.id }); registered(kind, box, note, onpress, edit); };
    const x = h("ui-button", { variant: "link", onpress: () => {
      if (x.sure) return remove();
      x.sure = true;
      x.text = tr("정말 지우기");
      setTimeout(() => { x.sure = false; x.text = tr("지우기"); }, 3000);
    } }, tr("지우기"));
    return offer(h("div", { class: "reg" }, h("ui-item", { icon: kind, name: s.name, note: note(s), onpress: () => onpress(s) }), ...(edit ? [h("ui-button", { variant: "link", onpress: () => edit(s) }, tr("수정"))] : []), x), () => [
      act(kind === "camera" ? "play" : "folder", kind === "camera" ? tr("재생") : tr("열기"), null, () => onpress(s)),
      edit && act("edit", tr("수정"), null, () => edit(s)),
      { line: true },
      drop(remove),
    ]);
  }));
}
const servers = () => registered("server", "srv-list", (s) => [SCHEMES[split(s.url)[1]?.toLowerCase()]?.name, s.user].filter(Boolean).join(" · "), (s) => browse(s, "", []), server);
const cameras = () => registered("camera", "cam-list", (c) => c.transport === "udp" ? "UDP" : "", (c) => call("camera_play", { id: c.id }));
const camera = () => { $("cam-form").reset(); $("cam-msg").textContent = ""; $("cam-dlg").open(); };
when("cam-new", "press", camera);
offer($("net"), () => [act("server", tr("서버 추가"), null, () => server()), act("camera", tr("카메라 추가"), null, camera)]);
when("cam-cancel", "press", () => $("cam-dlg").close());
when("cam-form", "send", async (e) => {
  try {
    const warn = await host.call("camera_add", e.detail);
    $("cam-form").reset();
    $("cam-dlg").close();
    if (warn) toast(said(warn));
    cameras();
  } catch (x) {
    $("cam-msg").textContent = said(x?.message ?? String(x));
  }
});
function folderItem(s, e, trail) {
  const open = () => browse(s, e.path, [...trail, e]);
  return offer(h("ui-item", { icon: "folder", name: e.name, onpress: open }), () => [
    act("folder", tr("열기"), null, open),
    act("play", tr("이 폴더 재생"), null, async () => {
      const l = await call("server_browse", { id: s.id, folder: e.path }), film = l?.find((x) => !x.folder);
      if (film) call("server_play", { id: s.id, path: film.path });
      else if (l) toast(tr("이 폴더에는 바로 재생할 영상이 없습니다"));
    }),
    { line: true }, ...here(),
  ]);
}
function filmItem(s, e) {
  const play = (more) => call("server_play", { id: s.id, path: e.path, ...more });
  return offer(h("ui-item", { icon: "film", name: e.name, note: size(e.size), onpress: () => play() }), () => [
    act("play", tr("여기부터 이어서 재생"), null, () => play()),
    act("film", tr("이것만 재생"), null, () => play({ only: true })),
    prefs.resume && act("history", tr("처음부터 재생"), null, () => play({ anew: true })),
    { line: true }, ...here(),
  ]);
}
/// 보고 있는 폴더에 하는 일
const here = () => [
  at.trail.length && act("up", tr("상위 폴더로"), null, () => browse(at.server, at.trail.at(-2)?.path ?? "", at.trail.slice(0, -1))),
  act("refresh", tr("새로 고침"), null, () => browse(at.server, at.folder, at.trail)),
  act("edit", tr("서버 수정"), null, () => server(at.server)),
];
offer($("browse"), () => here());
let asked = 0;
async function browse(s, folder, trail) {
  const mine = ++asked;
  $("busy").hidden = false;
  const l = await call("server_browse", { id: s.id, folder });
  if (mine !== asked) return; // 그 사이 다른 곳을 눌렀다
  $("busy").hidden = true;
  if (!l) return;
  unhint();
  const moved = at?.id !== s.id || at.folder !== folder; // 새로 고침이면 보던 자리에 둔다
  at = { id: s.id, folder, server: s, trail };
  const steps = [{ name: s.name, path: "" }, ...trail];
  $("crumbs").replaceChildren(...steps.flatMap((p, i) => {
    const b = h("ui-button", { variant: "link", disabled: i === steps.length - 1, onpress: () => browse(s, p.path, trail.slice(0, i)) }, p.name);
    return i ? ["/", b] : [b];
  }));
  $("entries").replaceChildren(...l.map((e) => e.folder
    ? folderItem(s, e, trail)
    : filmItem(s, e)));
  if (!l.length) $("entries").textContent = tr("영상이나 폴더가 없습니다");
  draw();
  if (moved) $("browse").scrollTop = $("entries").scrollTop = 0; // 휴대폰은 화면이, PC 는 목록이 움직인다
}
/// 처음 ← 네트워크 ← 서버의 폴더
function back() {
  asked++; // 여는 중이던 것은 버린다
  at ? (at = null) : (net = false);
  $("busy").hidden = true;
  unhint();
  draw();
}
when("net-b", "press", () => { net = true; draw(); });
when("net-back", "press", back);
when("br-back", "press", back);
const srv = Object.fromEntries(["url", "name", "user", "password", "scheme", "port", "path", "hidden"].map((n) => [n, $("srv-form").querySelector(`[name=${n}]`)]));
const note = (m) => { $("srv-msg").textContent = m ?? (SCHEMES[srv.scheme.value].open ? tr("이 방식은 비밀번호가 암호화되지 않은 채 오갑니다. 집 안 서버가 아니면 암호화하는 방식을 쓰세요.") : ""); };
// 주소가 정본이고 고급 옵션은 그것을 나누어 보인 것이다. 어느 쪽을 고쳐도 다른 쪽이 따라온다
const plain = (p) => { try { return decodeURIComponent(p); } catch { return p; } };
// Windows 에서 쓰는 \\\\서버\\공유 꼴도 받는다
const slashed = (u) => /^\\\\[^\\]/.test(u.trim()) ? `smb:${u.trim().replaceAll("\\", "/")}` : u.trim();
const split = (u) => /^(?:(https?|smb|sftp|ftps?):\/\/)?(\[[^\]]*\]|[^/:?#]*)(?::([^/?#]*))?(\/[^?#]*)?/i.exec(slashed(u)) ?? [];
/// 비밀번호 대신 쓸 개인 열쇠 { name, text }. 등록된 것을 고칠 때는 text 가 비어 있다
let pk = null, saved = null;
const keyed = () => SCHEMES[srv.scheme.value].ssh ? pk : null;
/// 고른 방식에 맞는 안내
function guide() {
  const { port, dav, smb, ssh } = SCHEMES[srv.scheme.value], had = saved && !!saved.login_key === !!keyed() && !keyed()?.text;
  $("srv-pk").hidden = !ssh;
  $("srv-pk-drop").hidden = !pk;
  $("srv-pk-pick").text = pk?.name ?? tr("파일 고르기…");
  srv.password.label = keyed() ? tr("열쇠 암호") : tr("비밀번호");
  srv.password.placeholder = had && saved.user ? tr("비우면 그대로") : keyed() ? tr("없으면 비워 둠") : "";
  srv.port.placeholder = tr("비우면 기본({0})", port);
  srv.path.placeholder = dav ? tr("예: /webdav/영상. 비우면 맨 위") : smb ? tr("예: /공유 이름/영상") : tr("예: /home/me/영상");
  $("srv-hint").textContent = dav ? tr("흔한 값 — 시놀로지: 포트 5006(https)·5005(http), Nextcloud: 경로 /remote.php/dav/files/계정") : smb ? tr("경로를 비우면 공유 목록부터 보입니다. 도메인이 있으면 계정 칸에 도메인\\계정 으로 넣습니다.") : tr("경로를 비우면 로그인한 폴더에서, / 만 쓰면 맨 위에서 시작합니다.");
  note();
}
function spread() {
  const [, scheme, , port, path] = split(srv.url.value);
  if (scheme) srv.scheme.value = scheme.toLowerCase();
  srv.port.value = port ?? "";
  const top = plain(path ?? "");
  srv.path.value = top === "/" && !SCHEMES[srv.scheme.value].home ? "" : top;
  guide();
}
/// `changed` 는 고친 칸. 고치지 않은 경로는 글자로 바꾸지 않고 그대로 둔다(UTF-8 이 아닐 수 있다)
function gather(changed) {
  const [, , host = "", , old = ""] = split(srv.url.value), port = srv.port.value.trim();
  const path = changed === "path" ? srv.path.value.trim().replace(/%(?![0-9a-f]{2})/gi, "%25").replace(/\?/g, "%3F").replace(/#/g, "%23").replace(/^(?=[^/])/, "/") : old;
  srv.url.value = `${srv.scheme.value}://${host}${port && `:${port}`}${path}`;
  guide();
}
srv.url.addEventListener("input", spread);
srv.scheme.addEventListener("change", () => {
  const before = split(srv.url.value)[1]?.toLowerCase(), now = srv.scheme.value;
  if (before && SCHEMES[before].name !== SCHEMES[now].name) srv.port.value = ""; // 다른 방식의 포트
  gather();
});
for (const k of ["port", "path"]) srv[k].addEventListener("input", () => gather(k));
let editing = null;
when("srv-pk-pick", "press", async () => {
  try {
    const k = await host.call("server_pick_key");
    if (!k) return;
    pk = k;
    srv.password.value = "";
    guide();
  } catch (x) { note(said(x?.message ?? String(x))); }
});
when("srv-pk-drop", "press", () => { pk = null; srv.password.value = ""; guide(); });
/// 새로 등록하거나(s 없음) 고친다
function server(s) {
  editing = s?.id ?? null;
  saved = s;
  pk = s?.login_key ? { name: s.login_key, text: "" } : null;
  $("srv-form").reset();
  for (const k of ["url", "name", "user", "hidden"]) if (s) srv[k].value = s[k];
  spread();
  $("srv-dlg").heading = s ? tr("서버 수정") : tr("서버 추가");
  $("srv-ok").text = s ? tr("저장") : tr("연결");
  $("srv-more").open = !!s;
  $("srv-key").textContent = s?.key ? tr("서버 열쇠: {0}", s.key) : "";
  $("srv-dlg").open();
}
when("srv-new", "press", () => server());
when("br-edit", "press", () => server(at.server));
when("srv-cancel", "press", () => $("srv-dlg").close());
when("srv-form", "send", async (e) => {
  if ($("srv-ok").disabled) return; // Enter 를 여러 번
  $("srv-ok").disabled = true;
  note(tr("연결하는 중…"));
  try {
    if (!/^\w+:\/\//.test(srv.url.value.trim())) gather(); // 방식을 안 쓴 주소
    const { url: _, scheme: _s, port: _p, path: _q, ...rest } = e.detail;
    const r = await host.call("server_save", { id: editing, form: { ...rest, url: srv.url.value, login_key: keyed()?.name ?? "", key_text: keyed()?.text ?? "" } });
    srv.password.value = "";
    pk = null;
    $("srv-dlg").close();
    if (r.warning) toast(said(r.warning));
    servers();
    browse(r.server, "", []);
  } catch (x) {
    note(said(x?.message ?? String(x)));
    $("srv-ok").scrollIntoView({ block: "nearest" }); // 고급 옵션을 펴면 까닭이 아래로 가려진다
  }
  $("srv-ok").disabled = false;
});

const on = {
  state(v) {
    state = v;
    if (v === "playing" || v === "paused" || v === "idle") retry(null);
    show(); // 재생을 시작하면 숨기는 시계도 다시 돈다
    if (v === "opening" || v === "idle") on.subtitle("");
    if (v === "opening") { seen = false; pos = ready = 0; dur = null; $("info").textContent = ""; tracks([]); }
    if (v === "idle") { recent(); $("title").textContent = "LetsPlay"; host.title("LetsPlay"); $("list").hidden = true; $("options").close(); $("sub-dlg").close(); $("facts").close(); }
    if (v === "playing" && dialog() === $("facts")) facts(); // 다음 영상으로 넘어갔다
    $("options").refresh();
  },
  position(v) { pos = v; },
  buffered(v) { ready = v; },
  subtitle(v) { spoken = v.trim(); upright(); },
  duration(v) { dur = v; },
  tracks,
  playlist,
  retry,
  video(v) { seen = true; card = v.hardware; $("info").textContent = `${v.width}×${v.height}${v.hardware ? ` · ${v.hardware}` : ""}`; },
  error(e) { toast(why(e)); },
};

const seekTo = (s) => { if (caps.seek && dur) { ready = 0; pos = Math.min(Math.max(s, 0), dur); call("player_seek", { seconds: pos }); draw(); } };
const toggle = () => state === "ended" ? (seekTo(0), call("player_pause", { paused: false })) : call("player_pause", { paused: state !== "paused" });
function volume(v, say) {
  if (!caps.audio) return;
  $("vol").value = v;
  if ($("vol").value > 0) loud = $("vol").value;
  call("player_volume", { volume: $("vol").value / 100 });
  draw();
  if (say) note1(tr("음량 {0}%", Math.round($("vol").value)));
}
const mute = () => volume($("vol").value > 0 ? 0 : loud, true);
/// 싱크: + 는 영상보다 늦게, - 는 빨리
const delay = { subtitle: 0, audio: 0 }, STEP = { subtitle: 0.1, audio: 0.05 };
let NAME;
inWords(() => { NAME = { subtitle: tr("자막"), audio: tr("소리") }; });
const late = (k) => { const d = delay[k]; const by = Math.abs(d).toFixed(k === "audio" ? 2 : 1); return d > 0 ? tr("{0}초 늦게", by) : d ? tr("{0}초 빨리", by) : tr("그대로"); };
async function shift(k, to) {
  if (!caps.delay || !has(k)) return;
  const sent = (delay[k] = Math.round(to * 1000) / 1000); // 빨리 여러 번 눌러도 쌓이게 먼저 바꾼다
  const r = await call("player_delay", { kind: k, seconds: sent });
  if (typeof r === "number" && delay[k] === sent) delay[k] = r; // 끝까지 갔으면 r 이 더 작다. 그 사이 또 눌렀으면 그쪽을 따른다
  draw();
  $("options").refresh();
  if ($("options").hidden) note1(`${NAME[k]} ${late(k)}`);
}
const note1 = (m) => $("note").say(m, 1.5);
// ── 단축키: 하는 일 → [이름, 처음의 키, 할 일]. Esc 는 늘 닫기·전체 화면 끝내기다
let ACTS;
inWords(() => { ACTS = {
  toggle: [tr("재생 / 일시정지"), "Space", () => toggle()],
  back: [tr("뒤로 이동"), "ArrowLeft", () => seekTo(pos - prefs.skip_seconds)],
  forward: [tr("앞으로 이동"), "ArrowRight", () => seekTo(pos + prefs.skip_seconds)],
  prev: [tr("이전 영상"), "PageUp", () => step(-1)],
  next: [tr("다음 영상"), "PageDown", () => step(1)],
  shuffle: [tr("무작위 재생 켜기 / 끄기"), "S", () => shuffle()],
  repeat: [tr("반복 바꾸기"), "R", () => repeat()],
  louder: [tr("소리 크게"), "ArrowUp", () => volume($("vol").value + 5, true)],
  quieter: [tr("소리 작게"), "ArrowDown", () => volume($("vol").value - 5, true)],
  mute: [tr("음소거"), "M", () => mute()],
  captions: [tr("자막 켜기 / 끄기"), "C", () => captions()],
  sub_early: [tr("자막 0.1초 빠르게"), "Z", () => shift("subtitle", delay.subtitle - 0.1)],
  sub_late: [tr("자막 0.1초 느리게"), "X", () => shift("subtitle", delay.subtitle + 0.1)],
  full: [tr("전체 화면"), "F", () => full()],
  fit: [tr("화면 비율 바꾸기"), "A", () => reshape(fit + 1)],
  list: [tr("재생 목록"), "L", () => panel()],
  facts: [tr("미디어 정보"), "I", () => facts()],
  settings: [tr("설정"), ",", () => settings()],
}; });
const keyOf = (act) => prefs.keys?.[act] ?? ACTS[act][1];
let MARKS;
inWords(() => { MARKS = { ",": tr("쉼표"), ".": tr("마침표"), ArrowLeft: "←", ArrowRight: "→", ArrowUp: "↑", ArrowDown: "↓", PageUp: "Page Up", PageDown: "Page Down" }; });
/// 화면에 보일 키의 이름. 없으면 빈 글자
const keyName = (act) => { const k = keyOf(act), at = k.lastIndexOf("+", k.length - 2) + 1; return k.slice(0, at) + (MARKS[k.slice(at)] ?? k.slice(at)); };
const HANGUL = "ㅁㅠㅊㅇㄷㄹㅎㅗㅑㅓㅏㅣㅡㅜㅐㅔㅂㄱㄴㅅㅕㅍㅈㅌㅛㅋ"; // A..Z 자리의 한글
/// 누른 키의 이름. "F", "Ctrl+Shift+ArrowLeft". 조합키만 눌렀으면 null.
/// 한글 상태에서도 같은 자리의 영문으로 읽는다
function pressed(e) {
  const spot = /^(?:Key|Digit)(.)$/.exec(e.code)?.[1] ?? { Comma: ",", Period: ".", Slash: "/", Space: " " }[e.code];
  let k = e.key;
  if (spot && (k === "Process" || k === "Unidentified" || (k.length === 1 && k > "~"))) k = spot;
  if (HANGUL.includes(k)) k = String.fromCharCode(65 + HANGUL.indexOf(k));
  if (e.metaKey || ["Control", "Shift", "Alt", "AltGraph", "Meta", "CapsLock", "Process", "Unidentified", "Dead", "HangulMode", "HanjaMode"].includes(k)) return null;
  const letter = /^[a-z]$/i.test(k);
  k = k === " " ? "Space" : letter ? k.toUpperCase() : k;
  return `${e.ctrlKey ? "Ctrl+" : ""}${e.altKey ? "Alt+" : ""}${e.shiftKey && (letter || k.length > 1) ? "Shift+" : ""}${k}`; // 부호는 Shift 까지 누른 글자가 이름이다
}
/// 그 키로 하는 일. Shift 를 함께 누른 것에 정한 일이 없으면 빼고 찾는다
const bound = (k) => {
  const find = (x) => Object.keys(ACTS).find((a) => keyOf(a) === x);
  return k ? find(k) ?? (k.includes("Shift+") ? find(k.replace("Shift+", "")) : undefined) : undefined;
};
/// 단추에 마우스를 올리면 나오는 말. 키를 바꾸면 따라 바뀐다
function labels() {
  const say = (id, act, name) => $(id).setAttribute("hint", keyName(act) ? `${name} (${keyName(act)})` : name);
  // 목록의 끝에서는 반대쪽으로 돈다. 하나뿐이면 처음부터
  const near = (i, name) => list.length < 2 ? tr("처음부터") : list[i] ? `${name}: ${list[i].name}` : name;
  say("prev", "prev", near(around.prev, tr("이전")));
  say("next", "next", near(around.next, tr("다음")));
  say("shuffle", "shuffle", tr("무작위 재생"));
  say("repeat", "repeat", AGAIN[prefs.repeat] ?? AGAIN.off);
  for (const [id, act, name] of [["play", "toggle", tr("재생/일시정지")], ["mute", "mute", tr("음소거")], ["cc", "captions", tr("자막 켜기/끄기")], ["menu", "list", tr("재생 목록")], ["full", "full", tr("전체 화면")], ["set-b", "settings", tr("설정")]]) say(id, act, name);
}
let waiting = null; // 새 키를 기다리는 일
const tellKeys = (m) => { $("keys-msg").textContent = m; };
let HOW;
inWords(() => { HOW = tr("바꿀 것을 누른 뒤 새 키를 누르세요. Ctrl·Alt·Shift 와 함께 눌러도 됩니다."); });
function shortcuts() {
  labels();
  if (!$("keys").children.length) {
    $("keys").replaceChildren(...Object.entries(ACTS).map(([act, [name]]) => h("ui-row", { label: name }, h("ui-button", { "data-act": act, onpress: () => listenFor(waiting === act ? null : act) }))));
    tellKeys(HOW);
  }
  for (const b of $("keys").querySelectorAll("ui-button")) {
    const act = b.dataset.act, now = waiting === act ? tr("키를 누르세요") : keyName(act) || tr("없음");
    b.setAttribute("aria-pressed", String(waiting === act));
    b.setAttribute("label", `${ACTS[act][0]}: ${now}`);
    b.text = now;
  }
}
function listenFor(act) {
  waiting = act;
  tellKeys(act ? tr("Esc 는 그만두기, Backspace 는 단축키 없애기입니다.") : HOW);
  shortcuts();
}
async function assign(act, key) {
  const keys = { ...prefs.keys }, put = (a, k) => { if (k === ACTS[a][1]) delete keys[a]; else keys[a] = k; };
  const other = key && Object.keys(ACTS).find((a) => a !== act && keyOf(a) === key);
  if (other) put(other, "");
  put(act, key);
  prefs = (await call("preferences_set", { value: { ...prefs, keys } })) ?? prefs;
  listenFor(null);
  if (other) tellKeys(tr("{0}에 쓰던 키라서 그쪽은 없앴습니다.", ACTS[other][0]));
}
addEventListener("keydown", (e) => {
  if (!waiting) return;
  e.preventDefault();
  e.stopImmediatePropagation();
  const k = pressed(e);
  if (!k || e.repeat) return;
  if (k === "Escape") return listenFor(null);
  if (/(^|\+)(Tab|Enter|Escape)$/.test(k)) return tellKeys(tr("Tab·Enter·Esc 는 단축키로 쓸 수 없습니다. 다른 키를 누르세요."));
  assign(waiting, k === "Backspace" ? "" : k);
}, true);
addEventListener("pointerdown", (e) => { if (waiting && e.target.closest?.("ui-button")?.dataset.act !== waiting) listenFor(null); }, true);
addEventListener("blur", () => waiting && listenFor(null));
when("keys-reset", "press", async () => {
  prefs = (await call("preferences_set", { value: { ...prefs, keys: {} } })) ?? prefs;
  listenFor(null);
});
// ── 설정: 바꾸면 바로 적용한다
const field = (k) => $("set").querySelector(`[name=${k}]`);
function fill() {
  for (const [k, v] of Object.entries(prefs)) {
    const el = field(k);
    if (!el) continue; // 단축키는 따로 그린다
    // 파일을 손으로 고쳤거나 지운 글꼴이라 목록에 없는 값이면 그 값을 넣어 보인다
    if (el.options && !el.options.some((o) => o.value === String(v))) el.options = [...el.options, { value: String(v), label: k === "skip_seconds" ? tr("{0}초", v) : k === "subtitle_background" ? `${v * 100}%` : k === "audio_device" ? tr("연결되지 않은 장치") : v }];
    el.value = v;
  }
  $("set-target").hidden = !caps.match_loudness || !prefs.match_loudness || prefs.level_sound; // 쓰일 때만
  boost();
  sample();
  shortcuts();
}
/// 음량 막대의 끝. 늘리거나 줄여도 음량은 그대로 두되, 증폭을 끄면 앱과 같이 100 으로 줄인다
function boost() {
  const v = $("vol").value;
  $("vol").setAttribute("max", prefs.volume_boost ? 125 : 100);
  $("vol").value = v;
  loud = Math.min(loud, prefs.volume_boost ? 125 : 100);
}
/// 자막 미리보기. 실제 크기의 절반쯤으로 보인다
function sample() {
  const v = (k) => field(`subtitle_${k}`).value, el = $("sample").firstElementChild, tall = v("place") !== "bottom";
  $("sample").className = v("place");
  el.textContent = tall ? wide(tr("자막 A1")) : tr("자막 Aa 12");
  paint(el.style, (tall ? 16 : 22) * v("scale"), v);
}
/// 자막의 모양을 입힌다. v 는 설정 값을 주는 것
function paint(s, px, v) {
  s.fontFamily = v("font") ? `"${v("font").replace(/["\\]/g, "")}", sans-serif` : "sans-serif";
  s.fontSize = `${px}px`;
  s.fontWeight = v("bold") ? 700 : 400;
  s.color = v("color");
  s.webkitTextStroke = `${(v("outline") * 2 * px) / 46}px ${v("outline_color")}`;
  s.background = `rgb(0 0 0 / ${v("background")})`;
}
/// 세로로 쓸 때 숫자·영문·부호를 한글과 같은 너비로. 그래야 눕지 않고, 쉼표와 괄호가 세로쓰기의 자리에 놓인다
const wide = (t) => t.replace(/[!-~]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 0xfee0));
/// 세로 자막. 아래에 놓는 것은 엔진이 그린다
let spoken = "";
function upright() {
  const box = $("upright"), el = box.firstElementChild, place = prefs.subtitle_place;
  box.hidden = !spoken || !["left", "right"].includes(place);
  if (box.hidden) return;
  box.className = place;
  paint(el.style, (34 * prefs.subtitle_scale * innerHeight) / 720, (k) => prefs[`subtitle_${k}`]);
  el.textContent = wide(spoken);
}
addEventListener("resize", upright);
field("subtitle_scale").words = (v) => `${Math.round(v * 100)}%`;
field("loudness_target").words = (v) => `${v} LUFS`;
field("subtitle_outline").words = (v) => v ? String(v) : tr("없음");
for (const k of ["subtitle_scale", "subtitle_outline"]) field(k).addEventListener("slide", sample);
/// 지금 엔진이 못 하는 것은 설정에서도 감춘다
function allowed() {
  $("set-hw").hidden = !caps.hardware_decoding;
  $("set-hold").hidden = !caps.speed;
  $("set-boost").hidden = !caps.audio;
  $("set-level").hidden = !caps.level_sound;
  $("set-match").hidden = !caps.match_loudness;
  $("set").querySelector("ui-tabs").allow($("set-audio"), ["set-out", "set-boost", "set-level", "set-match"].some((id) => !$(id).hidden));
  $("set").querySelector("ui-tabs").allow($("set-sub"), caps.tracks);
  $("set").querySelector("ui-tabs").allow($("set-lab"), caps.tracks); // 지금은 세로 자막뿐이다
}
/// 소리 장치. 꽂고 뽑으므로 설정을 열 때마다 새로 읽는다
async function outputs() {
  const l = (await call("audio_devices")) ?? [];
  $("set-out").hidden = !l.length && !prefs.audio_device;
  field("audio_device").options = [{ value: "", label: tr("시스템 기본") }, ...l.map((d) => ({ value: d.id, label: d.name }))];
}
let families;
async function settings() {
  if (dialog() === $("set")) return $("set").close();
  await outputs();
  fill();
  allowed();
  host.call("engine_list").then((l) => { $("set-engine").hidden = l.length < 2; });
  $("options").close();
  if (!families && caps.tracks) {
    families = (await call("fonts")) ?? [];
    field("subtitle_font").options = [...field("subtitle_font").options.slice(0, 1), ...families.map((f) => ({ value: f, label: f }))];
    fill();
  }
  $("set").open();
  show();
  about();
}
async function about() {
  const a = await call("about");
  if (a) $("about").replaceChildren(...[tr("버전"), a.version, tr("재생 엔진"), a.engine, tr("설정 위치"), a.config, tr("라이선스"), tr("MIT 또는 Apache-2.0")].map((x) => h("span", {}, x)));
}
/// 엔진을 바꾼다. 보던 것은 앱이 이어 열고, 엔진이 모르는 화면 쪽 값은 다시 알려 준다
async function engine(name) {
  const r = await call("engine_set", { name });
  prefs = (await call("preferences_get")) ?? prefs;
  await outputs();
  fill(); // 못 바꿨으면 쓰던 것으로 되돌아간다
  if (!r) return;
  caps = r.capabilities;
  lifted = 0;
  if (caps.speed) call("player_speed", { speed });
  if (caps.fit) call("player_fit", { fit: FITS[fit][1] });
  allowed();
  draw();
}
/// 말을 바꾼다. 화면을 다시 만들면 깜빡이므로 적힌 말만 한꺼번에 갈아 끼운다
async function speak() {
  if (!(await use(prefs.language))) return;
  repage();
  for (const f of spokenFor) f();
  retell();
  field("skip_seconds").options = field("skip_seconds").options.slice(0, 3); // 목록에 없던 값은 fill 이 다시 넣는다
  $("keys").replaceChildren();
  fill();
  sized();
  modes();
  unsure();
  if ($("entries").textContent && !$("entries").children.length) $("entries").textContent = tr("영상이나 폴더가 없습니다");
  draw();
  about();
  outputs().then(fill);
  for (const f of [servers, cameras, recent]) f();
}
when("set", "change", async ({ target: el }) => {
  if (el.name === "engine") return engine(el.value);
  const spoke = prefs.language;
  prefs = (await call("preferences_set", { value: { ...prefs, [el.name]: typeof prefs[el.name] === "number" ? Number(el.value) : el.value } })) ?? prefs;
  if (prefs.language !== spoke) return speak();
  fill();
  upright();
});
// 빠진 값은 앱이 기본값으로 채운다
when("set-sub-reset", "press", async () => {
  prefs = (await call("preferences_set", { value: Object.fromEntries(Object.entries(prefs).filter(([k]) => !k.startsWith("subtitle_") || k === "subtitle_place")) })) ?? prefs;
  fill();
  upright();
});
when("set-b", "press", settings);
/// 보던 자리까지 모두 잊는다
const forget = async () => { await call("history_clear"); recent(); note1(tr("기록을 지웠습니다")); };
/// 첫 화면의 목록만 비운다
const tidy = async () => { await call("recent_hide"); recent(); note1(tr("목록을 비웠습니다")); };
when("set-clear", "press", forget);
// 한 번 더 눌러야 비운다
let emptying = 0;
const unsure = () => { clearTimeout(emptying); emptying = 0; $("recent-clear").text = tr("비우기"); };
when("recent-clear", "press", () => {
  if (emptying) { unsure(); unhint(); return tidy(); }
  $("recent-clear").text = tr("정말 비우기");
  emptying = setTimeout(unsure, 3000);
});

// 제목 줄 끌기. 누르자마자 시작하면 창 관리자가 마우스를 가져가 두 번 누르기를 알 수 없다 — 움직인 뒤에 시작한다
let grab = null;
$("top").onmousedown = (e) => { grab = e.button === 0 && !whole() && !e.target.closest("ui-button") ? [e.screenX, e.screenY] : null; };
addEventListener("mouseup", () => { grab = null; });
addEventListener("mousemove", (e) => { if (grab && Math.hypot(e.screenX - grab[0], e.screenY - grab[1]) > 3) { grab = null; host.drag(); } });
/// 최대화하거나 되돌린다. 전체 화면이면 끝낸다
const whole = () => $("full").icon !== "full", grow = () => turn(() => whole() ? host.fullscreen(false) : host.maximize());
/// 창 크기가 크게 바뀌면 웹 화면은 몇 장 늦게 따라온다. 그 사이 조작줄이 옛 자리에 보이지 않게 감췄다가, 크기가 가라앉으면 보인다
let turning;
async function turn(change) {
  if (state === "idle") return change(); // 영상이 없으면 감출 때 더 깜박인다
  const settle = (ms) => { clearTimeout(turning); turning = setTimeout(() => { removeEventListener("resize", again); document.body.classList.remove("turn"); }, ms); };
  const again = () => settle(120);
  document.body.classList.add("turn");
  settle(1000); // 크기가 바뀌지 않아도 돌아온다
  await new Promise((f) => { requestAnimationFrame(() => requestAnimationFrame(f)); setTimeout(f, 100); }); // 감춘 것이 화면에 나간 뒤에
  addEventListener("resize", again);
  await change();
}
$("top").ondblclick = (e) => { if (!e.target.closest("ui-button")) grow(); };
when("w-min", "press", host.minimize);
when("w-max", "press", grow);
when("w-close", "press", host.close);
let frame = {};
function sized({ maximized, fullscreen } = frame) {
  frame = { maximized, fullscreen };
  document.body.classList.toggle("max", maximized || fullscreen);
  $("w-max").icon = maximized || fullscreen ? "restore" : "max";
  $("w-max").setAttribute("label", fullscreen ? tr("전체 화면 끝내기") : maximized ? tr("이전 크기로") : tr("최대화"));
  $("full").icon = fullscreen ? "full-exit" : "full";
}
host.onWindow(sized);

const full = () => turn(() => host.fullscreen());
const step = (by) => call("player_step", { by });
const panel = () => {
  $("list").hidden = !$("list").hidden;
  $("items").querySelector("[current]")?.scrollIntoView({ block: "nearest" }); // 폴더가 크면 지금 것이 한참 아래에 있다
  draw();
};

when("pick", "press", () => call("player_pick", { add: false, names: FILES }));
when("add", "press", () => call("player_pick", { add: true, names: FILES }));
when("url", "send", (e) => call("player_open_address", e.detail));
when("prev", "press", () => step(-1));
when("next", "press", () => step(1));
when("play", "press", toggle);
when("stop", "press", () => call("player_stop"));
when("full", "press", full);
when("menu", "press", panel);
when("shuffle", "press", shuffle);
when("repeat", "press", repeat);
when("cc", "press", captions);
when("gear", "press", () => $("options").toggle($("gear"), options));
when("mute", "press", mute);
/// 음량 위에서 휠. 마우스는 한 칸에 5, 잘게 오는 터치패드는 모아서
let rolled = 0;
$("sound").addEventListener("wheel", (e) => {
  e.preventDefault(); // Ctrl 과 함께면 화면이 커진다
  if (!e.deltaY || $("vol").held) return;
  show(); // 마우스를 가만히 두고 굴려도 막대가 숨지 않게
  if (rolled * e.deltaY < 0) rolled = 0;
  rolled += e.deltaMode ? Math.sign(e.deltaY) * 40 : e.deltaY;
  if (Math.abs(rolled) < 40) return;
  volume($("vol").value - Math.sign(rolled) * 5, true);
  rolled = 0;
}, { passive: false });
when("vol", "slide", (e) => volume(e.detail, prefs.volume_boost)); // 100% 를 넘는지 알 수 있게 숫자도 보인다
$("seek").words = (v) => clock(v * (dur ?? 0));
when("seek", "slide", (e) => { pos = e.detail * dur; draw(); });
when("seek", "commit", (e) => seekTo(e.detail * dur));
addEventListener("pointermove", (e) => {
  if (e.pointerType === "touch") return; // 손가락은 누르기로만
  mouse = [e.screenX, e.screenY];
  // 누르면서 생긴 흔들림이나, 움직이지 않았는데 오는 알림에 다시 나오지 않게
  if (!hidden() || Math.hypot(mouse[0] - still[0], mouse[1] - still[1]) > 8) show();
});
/// 누른 단추가 그사이 다시 그려져 화면에서 빠졌을 수 있어 target 대신 누른 순간의 길을 본다
const onVideo = (e) => state !== "idle" && !dialog() && !e.composedPath().some((n) => n.matches?.("header,footer,#list,ui-menu,ui-dialog,ui-toast"));
let dismissed = false;
addEventListener("pointerdown", (e) => { dismissed = !!e.dismissed; }, true);
/// 영상을 누르고 있는 동안만 빨리 본다. 떼면 고른 속도로 돌아간다
const HOLD = 500, FAST = 2;
let holdAt = null, fast = false, rushed = false; // rushed: 이번 누름이 빨리 보기였다 — 뗄 때 오는 click·dblclick 은 버린다
function release() {
  clearTimeout(holdAt);
  holdAt = null;
  if (!fast) return;
  fast = false;
  $("fast").clear();
  call("player_speed", { speed });
}
addEventListener("pointerdown", (e) => {
  release();
  rushed = false;
  if (e.button !== 0 || dismissed || !prefs.hold_fast || !onVideo(e) || state !== "playing" || !caps.speed || !dur || live) return;
  holdAt = setTimeout(() => {
    if (state !== "playing") return release();
    fast = rushed = true;
    call("player_speed", { speed: FAST });
    $("fast").say(tr("{0}배속", FAST));
    if ($("list").hidden) hide();
  }, HOLD);
});
for (const type of ["pointerup", "pointercancel", "blur"]) addEventListener(type, release);
addEventListener("pointermove", (e) => { if (holdAt && !e.buttons) release(); }); // 창 밖에서 떼어 알림을 놓쳤을 때
addEventListener("click", (e) => {
  if (!onVideo(e) || dismissed || rushed) return; // 메뉴를 닫으려고 누른 것
  if (!$("list").hidden) return panel();
  hidden() ? show() : hide();
});
addEventListener("dblclick", (e) => { if (onVideo(e) && !rushed) full(); });
addEventListener("keydown", (e) => {
  if (e.defaultPrevented) return;
  if (e.key === "Escape" && dialog()) return dialog().close();
  if (typing(e)) return;
  if (e.key === "Tab") show(); // 숨은 단추로 옮겨 가지 않게
  if (bound(pressed(e)) === "settings") { e.preventDefault(); return settings(); }
  if (e.key === "Escape" && state === "idle" && net) return back();
  if (dialog() || state === "idle") return;
  const go = e.key === "Escape" ? () => whole() && turn(() => host.fullscreen(false)) : ACTS[bound(pressed(e))]?.[2];
  if (go) { e.preventDefault(); show(); go(); }
});
/// 처음 보일 것이 다 놓이면 화면을 연다. 늦어지면 기다리지 않는다
const wait = (ms) => new Promise((f) => { setTimeout(f, ms); });
let started;
const first = new Promise((f) => { started = f; });
const lists = Promise.all([servers(), cameras(), recent()]);
await host.onPlayer((u) => {
  on[u.type]?.(u.value);
  if (u.type === "error" || (u.type === "state" && ["playing", "paused"].includes(u.value))) started();
  draw();
});
prefs = (await call("preferences_get")) ?? prefs;
boost();
modes();
const info = await call("player_ready");
caps = info?.capabilities ?? {};
draw();
if (info?.opening) call("window_show"); // 창이 없으면 영상이 시작하지 못하는 엔진이 있다
await Promise.race([info?.opening ? first : lists, wait(700)]);
// 로고는 다 움직인 뒤에 걷는다. 영상을 바로 틀거나 로고가 없으면 기다리지 않는다
const logo = $("logo");
if (!info?.opening && !logo.hidden) {
  await Promise.race([Promise.all(logo.getAnimations({ subtree: true }).map((a) => a.finished)), wait(1500)]);
  logo.classList.add("off");
  await wait(150);
}
document.body.classList.remove("boot");
call("window_show"); // 로고를 껐으면 다 만든 첫 화면부터 보인다
setTimeout(() => { logo.hidden = true; }, 300);
