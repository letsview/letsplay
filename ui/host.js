// 화면이 앱(Tauri)과 창을 부르는 유일한 곳. 다른 파일에서 __TAURI__ 를 쓰지 않는다
const T = window.__TAURI__, win = T.window.getCurrentWindow();
export const host = {
  call: (cmd, args) => T.core.invoke(cmd, args),
  onPlayer: (f) => T.event.listen("player", (e) => f(e.payload)),
  title: (s) => win.setTitle(s).catch(() => {}),
  fullscreen: async (on) => win.setFullscreen(on ?? !(await win.isFullscreen())),
  drag: () => win.startDragging(),
  minimize: () => win.minimize(),
  maximize: () => win.toggleMaximize(),
  close: () => win.close(),
  /// 창이 최대화·전체 화면이 되거나 풀릴 때
  onWindow: async (f) => {
    const tell = async () => f({ maximized: await win.isMaximized(), fullscreen: await win.isFullscreen() });
    await win.onResized(tell);
    tell();
  },
};
