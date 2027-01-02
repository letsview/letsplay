// 아이콘(24×24, 직접 그린 것). "s:" 로 시작하면 선, 아니면 면
const gear = () => {
  const p = [];
  for (let i = 0; i < 8; i++) for (const [r, a] of [[7, -0.3], [9.6, -0.17], [9.6, 0.17], [7, 0.3]]) {
    const t = (i * Math.PI) / 4 + a;
    p.push(`${(12 + r * Math.sin(t)).toFixed(2)} ${(12 - r * Math.cos(t)).toFixed(2)}`);
  }
  return `M${p.join("L")}zM12 8.8a3.2 3.2 0 1 0 0 6.4 3.2 3.2 0 0 0 0-6.4z`;
};
const speaker = "M3 9.5v5h3.5L11 19V5L6.5 9.5z";
const PATHS = {
  play: "M7 4.5l12.5 7.5L7 19.5z",
  pause: "M6.5 5h3.8v14H6.5zM13.7 5h3.8v14h-3.8z",
  next: "M5 5l10 7-10 7zM16.5 5H19v14h-2.5z",
  prev: "M19 5L9 12l10 7zM5 5h2.5v14H5z",
  volume: `${speaker}M13.5 8v8a4.4 4.4 0 0 0 0-8zM13.5 4.2v2.1a6 6 0 0 1 0 11.4v2.1a8 8 0 0 0 0-15.6z`,
  "volume-low": `${speaker}M13.5 8v8a4.4 4.4 0 0 0 0-8z`,
  mute: `${speaker}M14 9.4L15.4 8l2.6 2.6L20.6 8 22 9.4 19.4 12l2.6 2.6-1.4 1.4-2.6-2.6-2.6 2.6-1.4-1.4 2.6-2.6z`,
  captions: "M4.5 5h15A1.5 1.5 0 0 1 21 6.5v11a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5v-11A1.5 1.5 0 0 1 4.5 5zM6 11.2h4v1.8H6zM12 11.2h6v1.8h-6zM6 14.6h7v1.8H6zM15 14.6h3v1.8h-3z",
  gear: gear(),
  full: "M4 9.5V5h5.5v2H6v2.5zM14.5 5H20v4.5h-2V7h-3.5zM4 14.5h2V17h3.5v2H4zM18 14.5h2V19h-5.5v-2H18z",
  "full-exit": "M7.5 5h2v4.5H4v-2h3.5zM14.5 5h2v2.5H20v2h-5.5zM4 14.5h5.5V19h-2v-2.5H4zM14.5 14.5H20v2h-3.5V19h-2z",
  list: "M3 6h12v2H3zM3 11h12v2H3zM3 16h8v2H3zM15 14l6 3.5-6 3.5z",
  folder: "M3 6.5A1.5 1.5 0 0 1 4.5 5h5l2 2h8A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z",
  more: "M6 10.2a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6zM12 10.2a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6zM18 10.2a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6z",
  film: "M4.5 5h15A1.5 1.5 0 0 1 21 6.5v11a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5v-11A1.5 1.5 0 0 1 4.5 5zM10 8.5v7l6-3.5z",
  server: "s:M4 5h16v6H4zM4 13h16v6H4zM7 8h.01M7 16h.01",
  network: "s:M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM3.5 12h17M12 3.5c4.6 4.8 4.6 12.2 0 17M12 3.5c-4.6 4.8-4.6 12.2 0 17",
  camera: "s:M3.5 7h11v10h-11zM14.5 11l6-3v8l-6-3",
  tune: "s:M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4",
  back: "s:M19 12H5M11 6l-6 6 6 6",
  close: "s:M7 7l10 10M17 7L7 17",
  min: "s:M6 12h12",
  max: "s:M6.5 6.5h11v11h-11z",
  restore: "s:M6.5 9.5h8v8h-8zM9.5 9.5v-3h8v8h-3",
  history: "s:M4 5v4h4M4.6 9a8 8 0 1 1-.6 3M12 8v4l3 2",
  info: "s:M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM12 11v5M12 8h.01",
  fit: "s:M3.5 6h17v12h-17zM7 12.5V9.5h3M17 11.5v3h-3",
  keys: "s:M4.5 6h15A1.5 1.5 0 0 1 21 7.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 16.5v-9A1.5 1.5 0 0 1 4.5 6zM6.5 10h1M10 10h1M13.5 10h1M17 10h1M8 14h8",
  flask: "s:M9.5 3.5h5M10.5 3.5v6L5 18.5a1.4 1.4 0 0 0 1.2 2h11.6a1.4 1.4 0 0 0 1.2-2L13.5 9.5v-6M7.8 14.5h8.4",
  refresh: "s:M19.5 12a7.5 7.5 0 1 1-2.2-5.3L19.5 9M19.5 4.5V9H15",
  edit: "s:M5 19l1-4L16 5l3 3L9 18z",
  trash: "s:M5 7h14M9.5 7V4.5h5V7M7 7l.8 12.5h8.4L17 7",
  up: "s:M12 19V5M6 11l6-6 6 6",
  plus: "s:M12 5v14M5 12h14",
  minus: "s:M5 12h14",
  check: "s:M5 12.5l4.5 4.5L19 7.5",
  right: "s:M9.5 6l6 6-6 6",
  left: "s:M14.5 6l-6 6 6 6",
  down: "s:M6 9.5l6 6 6-6",
  speed: "s:M5.6 18a9 9 0 1 1 12.8 0M12 13l4-4.5",
  sound: "s:M9 17.5V6l10-2v11.5M9 17.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM19 15.5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0z",
  shuffle: "s:M3.5 7h3.2c5 0 5.6 10 10.6 10h3M3.5 17h3.2c1.7 0 2.9-1.2 3.9-2.8M13.4 9.8C14.4 8.2 15.6 7 17.3 7h3M18 4.5L20.5 7 18 9.5M18 14.5l2.5 2.5-2.5 2.5",
  repeat: "s:M4.5 11V9.5a3 3 0 0 1 3-3H19M16.5 4L19 6.5 16.5 9M19.5 13v1.5a3 3 0 0 1-3 3H5M7.5 20L5 17.5 7.5 15",
  "repeat-one": "s:M4.5 11V9.5a3 3 0 0 1 3-3H19M16.5 4L19 6.5 16.5 9M19.5 13v1.5a3 3 0 0 1-3 3H5M7.5 20L5 17.5 7.5 15M10.8 10.7l1.5-1v4.8",
  sync: "s:M12 7v5l3.5 2M20 12a8 8 0 1 1-2.5-5.8M20 4v4h-4",
};
export function icon(name) {
  const ns = "http://www.w3.org/2000/svg", s = document.createElementNS(ns, "svg"), p = document.createElementNS(ns, "path");
  const d = PATHS[name] ?? "", line = d.startsWith("s:");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("aria-hidden", "true");
  s.classList.toggle("line", line);
  p.setAttribute("d", line ? d.slice(2) : d);
  p.setAttribute("fill-rule", "evenodd");
  s.append(p);
  return s;
}
