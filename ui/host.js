// 화면이 앱(Tauri)과 창을 부르는 유일한 곳. 다른 파일에서 __TAURI__ 를 쓰지 않는다
const T = window.__TAURI__, win = T.window.getCurrentWindow();
export const host = {
  call: (cmd, args) => T.core.invoke(cmd, args),
  onPlayer: (f) => T.event.listen("player", (e) => f(e.payload)),
  title: (s) => win.setTitle(s).catch(() => {}),
  fullscreen: async (on) => win.setFullscreen(on ?? !(await win.isFullscreen())),
};
