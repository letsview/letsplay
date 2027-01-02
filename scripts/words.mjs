// 화면의 말이 언어마다 다 있는지 본다. 빠진 것과 쓰지 않는 것, {0} 이 어긋난 것을 알린다
import { readFileSync, readdirSync } from "node:fs";
const read = (f) => readFileSync(f, "utf8"), korean = /[가-힣]/, need = new Map(), bad = [];
const add = (k, at) => korean.test(k) && need.set(k, at);
const literals = (line) => line.match(/"(?:[^"\\]|\\.)*"/g) ?? [];
const code = (s) => s.split("\n").map((l) => l.replace(/(^|\s)\/\/.*$/, ""));

for (const f of ["ui/app.js", "ui/kit/kit.js"]) code(read(f)).forEach((l, i) => {
  if (!korean.test(l) || l.startsWith("const HANGUL")) return;
  for (const s of literals(l)) add(JSON.parse(s), `${f}:${i + 1}`);
  const rest = l.replace(/\b(tr|said)\("(?:[^"\\]|\\.)*"/g, "");
  if (korean.test(rest)) bad.push(`${f}:${i + 1}: tr("…") 로 감싸지 않은 말: ${rest.trim().slice(0, 100)}`);
});
const html = read("ui/index.html");
for (const m of html.matchAll(/="([^"]*)"|>([^<>]+)</g)) add((m[1] ?? m[2]).trim(), "ui/index.html");
// 앱이 화면에 보내는 까닭. 플랫폼 계층의 것은 시작하지 못할 때 터미널에만 나온다
for (const c of ["core", "session", "webdav", "remote", "engine-mpv", "engine-ffmpeg", "audio-cpal"]) for (const f of readdirSync(`crates/${c}/src`)) {
  if (!f.endsWith(".rs") || f === "render.rs") continue;
  code(read(`crates/${c}/src/${f}`).split(/#\[cfg\(test\)\]\n(?:pub(?:\(crate\))? )?mod /)[0]).forEach((l, i) => {
    if (!korean.test(l) || !/PlayError|\b(bad|failed|refused|unreachable|unsupported|engine|Err)\(|format!|let why/.test(l) || /println!|\.expect\(|log\(/.test(l)) return;
    for (const s of literals(l)) { let n = 0; add(JSON.parse(s).replace(/\{[^}]*\}/g, () => `{${n++}}`), `${c}/${f}:${i + 1}`); }
  });
}
// 엔진 이름이 틀렸을 때(app)
add("이 빌드에 없는 재생 엔진: {0}", "app");

if (process.argv[2] === "list") { for (const [k, at] of need) console.log(`${JSON.stringify(k)}\t${at}`); process.exit(); }
const holes = (s) => (s.match(/\{\d\}/g) ?? []).sort().join();
for (const f of readdirSync("ui/lang").filter((f) => f !== "index.js")) {
  const table = (await import(`../ui/lang/${f}`)).default;
  for (const [k, at] of need) if (!table[k]) bad.push(`${f}: 빠짐 ${JSON.stringify(k)} (${at})`);
  for (const [k, v] of Object.entries(table)) {
    if (!need.has(k)) bad.push(`${f}: 쓰지 않음 ${JSON.stringify(k)}`);
    if (holes(k) !== holes(v)) bad.push(`${f}: 채울 자리가 다름 ${JSON.stringify(k)}`);
    if (korean.test(v) && k !== "한국어@이름") bad.push(`${f}: 한국어가 남음 ${JSON.stringify(v)}`);
  }
}
if (bad.length) { console.error(bad.join("\n")); process.exit(1); }
