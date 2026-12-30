// 말을 고른 뒤에 화면을 만든다
import { host } from "./host.js";
import { use, page } from "./lang/index.js";
const prefs = await host.call("preferences_get").catch(() => null);
await use(prefs?.language);
page(document.body);
await import("./app.js");
