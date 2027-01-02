// Opens the app and works with its window from outside, as a person would.
import { spawn, spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const DEBUG_PORT = 9333;
export const pause = (ms) => new Promise((done) => setTimeout(done, ms));

// Windows ignores the variable below when the app runs as administrator, as it does in CI, which sets the same
// flag in the registry.
export function open(exe, home, more = {}) {
  const app = spawn(exe, {
    env: { ...process.env, APPDATA: home, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${DEBUG_PORT}`, ...more },
    stdio: "inherit",
  });
  app.on("exit", (code) => console.log(`The app ended with code ${code}.`));
  return app;
}

async function connect() {
  for (let i = 0; i < 60; i++) {
    const pages = await fetch(`http://127.0.0.1:${DEBUG_PORT}/json`).then((r) => r.json(), () => []);
    const page = pages.find((p) => p.type === "page" && p.url.includes("tauri"));
    if (page) {
      const socket = new WebSocket(page.webSocketDebuggerUrl);
      await new Promise((done, fail) => ((socket.onopen = done), (socket.onerror = fail)));
      return socket;
    }
    await pause(1000);
  }
  const list = "Get-CimInstance Win32_Process | ? Name -match 'cgrm|webview' | % { $_.Name + ' ' + $_.CommandLine }";
  console.log(spawnSync("powershell", ["-NoProfile", "-Command", list], { encoding: "utf8" }).stdout);
  throw new Error("The window did not open, or it doesn't accept the test's connection.");
}

// `broken` gets what looks wrong in each picture.
export async function drive(shots, broken) {
  const socket = await connect();
  const waiting = new Map();
  const problems = [];
  let id = 0;
  socket.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    if (m.id) waiting.get(m.id)(m);
    if (m.method === "Runtime.exceptionThrown") problems.push(m.params.exceptionDetails.exception?.description);
    if (m.method === "Log.entryAdded" && m.params.entry.level === "error") problems.push(m.params.entry.text);
  };
  const send = (method, params = {}) =>
    new Promise((done) => {
      waiting.set(++id, done);
      socket.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async (expression) => {
    const { result } = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description);
    return result.result.value;
  };
  const until = async (what, expression) => {
    for (let i = 0; i < 100; i++) {
      if (await evaluate(expression)) return;
      await pause(200);
    }
    await shot("failed");
    throw new Error(`Waited too long for ${what}. The page says:\n${await evaluate("document.body.innerText")}`);
  };
  const shot = async (name) => {
    const { result } = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(shots, `${name}.png`), Buffer.from(result.data, "base64"));
  };
  await send("Runtime.enable");
  await send("Log.enable");
  await send("Emulation.setFocusEmulationEnabled", { enabled: true }); // copying needs a window that has the focus

  const audit = readFileSync(new URL("audit.js", import.meta.url), "utf8");
  // Where each part is, for whoever can only read the log.
  const OUTLINE = `[...document.querySelectorAll("dialog[open] section, #main h1, #main .result, #main .col, #main section, #main .text, #main .check, #main .picture, #main .pair")]
    .filter((e) => e.checkVisibility()).map((e) => { const r = e.getBoundingClientRect(); return "  " + [r.x, r.y, r.width, r.height].map(Math.round).join(" ") + " " + e.tagName.toLowerCase() + "." + e.className + " " + e.innerText.slice(0, 40).replaceAll("\\n", " / "); }).join("\\n")`;
  // Looks at the window as it is, wide and narrow, light and dark.
  const look = async (name) => {
    for (const [width, height, theme] of [[2560, 1380, "dark"], [2048, 1104, "dark"], [1920, 1000, "light"], [1280, 720, "light"], [1380, 860, "light"], [1380, 860, "dark"], [900, 860, "light"], [500, 860, "light"]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
      await pause(width > 1900 ? 900 : 400);
      await shot(`${name}-${width}-${theme}`);
      if (width > 1900 || (width === 1380 && theme === "light")) console.log(`${name} ${width}\n${await evaluate(OUTLINE)}`);
      broken.push(...(await evaluate(audit)).map((p) => `${name}, ${width} ${theme}: ${p}`));
    }
    await send("Emulation.clearDeviceMetricsOverride");
    await send("Emulation.setEmulatedMedia", { features: [] });
    await pause(200);
  };
  const click = (selector, text) =>
    evaluate(`[...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.textContent.includes(${JSON.stringify(text)})).click()`);
  const type = (selector, value) =>
    evaluate(`(() => { const e = document.querySelector(${JSON.stringify(selector)}); e.value = ${JSON.stringify(value)}; e.dispatchEvent(new Event("input", { bubbles: true })); })()`);
  // The mouse over the middle of the sheet: its wheel, or a press
  const middle = async (event) => {
    const [x, y] = await evaluate("(() => { const r = document.querySelector('#main').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()");
    await send("Input.dispatchMouseEvent", { x, y, ...event });
  };
  const wheel = (deltaY) => middle({ type: "mouseWheel", deltaX: 0, deltaY });
  const press = async () => {
    for (const type of ["mousePressed", "mouseReleased"]) await middle({ type, button: "left", clickCount: 1 });
  };
  return { evaluate, until, shot, look, click, type, wheel, press, problems, close: () => send("Browser.close") };
}
