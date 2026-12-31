// 말을 고른 뒤에 화면을 만든다
import { host } from "./host.js";
import { use, page } from "./lang/index.js";
const prefs = await host.call("preferences_get").catch(() => null);
// 끈 사람에게 잠깐이라도 비치지 않게 설정을 안 뒤에 보인다.
const logo = document.getElementById("logo");
logo.hidden = prefs?.start_logo === false;
if (!logo.hidden) host.call("window_show");
await use(prefs?.language);
page(document.body);
await import("./app.js");
