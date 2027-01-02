import { known, language, modelError, setLanguage, t } from "./i18n.js";
import { explanation, h, ownCalculations, turnView } from "./sheet.js";
import { isCloud, orderModels, originOf, plain } from "./text.js";

const core = window.__TAURI__?.core;
const events = window.__TAURI__?.event;
const call = (name, args = {}) => (core ? core.invoke(name, args) : Promise.reject(new Error("The app is not running.")));
const $ = (id) => document.getElementById(id);

const state = {
  version: "",
  config: null,
  sessions: [],
  current: null,
  examples: [],
  backpacks: [],
  cloud: [], // the models of the saved server that work in the cloud
  picker: { open: false, address: "", busy: false, error: "", models: [], cloud: [], here: [] }, // the list in the settings
  typed: {}, // the keys that the person wrote in the settings, by server
  connection: "connecting",
  temporary: false, // whether this program is in a folder that will be deleted
  found: null, // programs on this computer that run models: [{ ollama, base_url, models }]
  trying: "", // the model that the person pressed, while Lab checks that it answers
  refused: null, // { model, error } of the last one that didn't
  filter: "", // what the person wrote to find a model in a long list
  download: null, // { done, all } in bytes
  proxy: { on: false, calls: 0, used: 0 },
  live: null, // { session, prompt, stage, text, off, picture }
  pictures: new Map(),
  media: new Map(), // address in the window of each sound and picture, by its id
  picture: null, // { command, url, name } that goes with the next question
};

// The only model is the saved one: the header shows what a question will use.
const hasModel = () => !!state.config?.endpoint.model.trim();
const session = () => state.sessions.find((s) => s.id === state.current);

let noticeTimer;
/** A notice with something to press stays until the person does something. */
function notice(text, bad = false, action = null) {
  const el = $("notice");
  el.replaceChildren(text, ...(action ? [h("div", h("button.link", { type: "button", onclick: () => ((el.hidden = true), action.run()) }, action.words),
    h("button.link", { type: "button", onclick: () => (el.hidden = true) }, t("close")))] : []));
  el.className = bad ? "bad" : "";
  el.hidden = false;
  clearTimeout(noticeTimer);
  if (!action) noticeTimer = setTimeout(() => (el.hidden = true), bad ? 9000 : 3000);
}
const attempt = (work) => async (...args) => {
  try {
    return await work(...args);
  } catch (e) {
    notice(String(e?.message || e), true);
  }
};

// ---------------------------------------------------------------- List of sheets

const OF_LOGIC = new Set(["entails", "sat", "tautology", "equivalent", "csp", "deduce", "graph", "theory", "hoare"]);

function kindOf(s) {
  const turn = s.turns[0];
  if (!turn) return s.calculations?.length ? "calculation" : "empty";
  if (turn.compare_off_reply !== null && turn.compare_off_reply !== undefined) return "comparison";
  const commands = turn.trace.flatMap((step) => step.commands || []);
  if (commands.some((c) => OF_LOGIC.has(c.op))) return "proof";
  if (commands.some((c) => c.op === "audio")) return "sound";
  if (commands.some((c) => c.op === "solid")) return "solid";
  const draws = turn.figure || turn.canvas_code;
  return draws && !commands.some((c) => Array.isArray(c.o)) ? "figure" : "answer";
}

function drawList() {
  const items = state.sessions.map((s) => {
    const kind = t(`kind_${kindOf(s)}`);
    const more = s.turns.length > 1 ? t("questions", kind, s.turns.length) : kind;
    const open = h("button.open", { type: "button", "aria-current": s.id === state.current, onclick: () => show(s.id) },
      s.title || t("newSheet"), h("small", more));
    const empty = kindOf(s) === "empty";
    const remove = empty ? null : h("button.remove", { type: "button", title: t("deleteSheet"), "aria-label": t("deleteSheet"),
      onclick: attempt(async (e) => {
        const b = e.currentTarget;
        if (!b.classList.contains("sure")) {
          b.classList.add("sure");
          b.textContent = t("deleteSure");
          b.onblur = () => {
            b.classList.remove("sure");
            b.textContent = "×";
          };
          return;
        }
        state.sessions = await call("delete_session_cmd", { id: s.id });
        if (!session()) state.current = state.sessions[0].id;
        drawAll();
      }) }, "×");
    return h("li", open, remove);
  });
  $("sheets").replaceChildren(...items);
}

// ---------------------------------------------------------------- The open sheet

let drawing = 0;

// What the window keeps in its place while plots, sounds and words come in above and below: the end of the text that is
// being written, or the top of a question. Only the sheet scrolls, never the page, and never against the person.
let held = null; // "end", or { at, offset }
let lastTop = 0;

const EDGE = 26; // the space over the first question

const atEnd = (main) => main.scrollHeight - main.scrollTop - main.clientHeight < 40;

function place() {
  const main = $("main");
  if (held === "end") main.scrollTop = main.scrollHeight;
  else if (held && main.children[held.at]) {
    main.scrollTop += main.children[held.at].getBoundingClientRect().top - main.getBoundingClientRect().top - held.offset;
  }
  lastTop = main.scrollTop;
}

/** The question at the top of the window, and where it is. */
function whereNow() {
  const main = $("main");
  const top = main.getBoundingClientRect().top;
  const at = [...main.children].findIndex((e) => e.getBoundingClientRect().bottom > top + EDGE);
  return at < 0 ? null : { at, offset: main.children[at].getBoundingClientRect().top - top };
}

const grown = new ResizeObserver(place);

function holdSheet() {
  const main = $("main");
  const free = () => {
    if (held !== "end") held = null;
  };
  for (const kind of ["wheel", "touchstart", "pointerdown", "keydown"]) main.addEventListener(kind, free, { passive: true });
  main.addEventListener("scroll", () => {
    const up = main.scrollTop < lastTop - 2;
    lastTop = main.scrollTop;
    if (!state.live) return;
    // Whoever goes up to read stays there, and whoever comes back down follows the text again.
    if (atEnd(main)) held = "end";
    else if (up && held === "end") held = null;
  }, { passive: true });
}

/** `go`: "stay", "end", the place of a question, or nothing for the last one. */
async function drawSheet(go) {
  const mine = ++drawing;
  const s = session();
  const main = $("main");
  const live = state.live?.session === s?.id ? state.live : null;
  $("question").placeholder = t(s?.turns.length || s?.calculations?.length ? "placeholderMore" : "placeholder");

  if (!s || (!s.turns.length && !s.calculations?.length && !live)) {
    main.replaceChildren(start());
    drawSetup();
    return;
  }
  const opened = await Promise.all(s.turns.map((_, i) => call("open_turn_cmd", { sessionId: s.id, turnIndex: i }).catch((e) => ({ error: String(e) }))));
  if (mine !== drawing) return;
  const views = s.turns.map((turn, i) => (opened[i].error ? h("p.no", opened[i].error) : turnView(turn, opened[i], actionsOf(s, i))));
  const own = ownCalculations(s.calculations || []);
  // An answer that is being checked stays in its place.
  const there = live?.checking && live.turn < views.length ? live.turn : -1;
  if (there >= 0) views[there] = liveView();
  held = there >= 0 ? { at: there, offset: EDGE } : go === "end" || live ? (go === "stay" && held !== "end" ? whereNow() : "end") : go === "stay" ? whereNow() : { at: go ?? Math.max(0, views.length - 1), offset: EDGE };
  grown.disconnect();
  grown.observe(main);
  main.replaceChildren(...views, ...(own ? [own] : []), ...(live && there < 0 ? [liveView()] : []));
  for (const part of main.children) grown.observe(part);
  place();
}

function start() {
  const lang = language();
  const groups = ["answer", "proof", "figure"].map((kind) => h("section", h("h2", t(`kind_${kind}`)),
    state.examples.filter((e) => e.kind === kind).map((e) => h("button.example", { type: "button", onclick: () => ask(e.prompt[lang]) },
      e.title[lang], h("small", e.prompt[lang].replace(/\s+/g, " "))))));
  return h("div.start", h("h1", t("startTitle")), h("p", t("startText")), h("div", { id: "setup" }), h("div.examples", groups));
}

// ---------------------------------------------------------------- The first model

const OFFERED = { name: "Qwen3.5 4B", size: "4.0 GB" };
const gigas = (bytes) => (bytes / 1e9).toFixed(1);

const address = (url) => url.replace(/^https?:\/\//, "").replace(/\/v1\/?$/, "");

const takenOff = (base_url) => state.config.hidden?.[originOf(base_url)] || [];

/** The models of some servers as a list to press. `pick` gets the server and the model, and so does `takeOff` if there is one. */
function modelList(servers, pick, takeOff, current) {
  const shown = (s) => s.models.filter((m) => m === current || !takenOff(s.base_url).includes(m));
  const many = servers.reduce((n, s) => n + shown(s).length, 0) > 8;
  const marks = (s, m) => [m.tried && t("tried"), s.cloud?.includes(m.id) && !isCloud(s.base_url) && t("inCloud"), s.here?.includes(m.id) && t("inHere")].filter(Boolean).join(", ");
  const row = (s, m) => {
    const off = takeOff && m.id !== current && h("button.link", { type: "button", title: t("takeOffWhat", m.id), onclick: attempt(() => takeOff(s, m.id)) }, t("takeOff"));
    if (off) off.setAttribute("aria-label", t("takeOffWhat", m.id));
    const choose = h("button.choose", { type: "button", onclick: attempt(() => pick(s, m.id)) }, m.id, marks(s, m) ? h("small", marks(s, m)) : null);
    choose.setAttribute("aria-current", m.id === current);
    return h("div.row", choose, off);
  };
  const list = h("div.scroll.models");
  const draw = () => {
    const word = many ? state.filter.trim().toLowerCase() : "";
    const groups = servers.map((s) => [s, orderModels(shown(s)).filter((m) => m.id.toLowerCase().includes(word))]).filter(([, models]) => models.length);
    list.replaceChildren(...groups.flatMap(([s, models]) => [
      ...(servers.length > 1 ? [h("h3", s.ollama ? `Ollama, ${address(s.base_url)}` : address(s.base_url))] : []),
      ...models.map((m) => row(s, m)),
    ]), ...(groups.length ? [] : [h("p.note", t("noSuchModel"))]));
  };
  draw();
  const search = many && h("input", { type: "search", value: state.filter, placeholder: t("findModel"), spellcheck: false, oninput: (e) => ((state.filter = e.target.value), draw()) });
  if (search) search.setAttribute("aria-label", t("findModel"));
  return [search, list];
}

// What to do when no model answers. The window looks again by itself, so it draws only what changed.
function drawSetup() {
  const place = $("setup");
  if (!place) return;
  const { connection, found, download, temporary, trying, refused } = state;
  const ready = (found || []).filter((s) => s.models.length);
  const waits = !hasModel() || connection === "offline";
  const now = JSON.stringify([language(), temporary, download ? "download" : waits ? [found, hasModel() && state.config.endpoint.base_url, trying, refused] : ""]);
  if (place.dataset.now !== now) {
    place.dataset.now = now;
    const button = (words, onclick, kind = "link") => h(`button.${kind}`, { type: "button", onclick: attempt(onclick) }, words);
    const block = (title, ...content) => h("section.setup", h("h2", title), ...content);
    const parts = [];
    if (temporary) parts.push(block(t("temporary"), h("p", t("temporaryText")), h("div.buttons", button(t("saveProgram"), saveProgram, "main"))));
    if (download) {
      parts.push(block(t("downloading", OFFERED.name), h("progress", { id: "progress", max: 1 }), h("p.note", { id: "progressText" }), h("div.buttons", button(t("stop"), () => call("stop_download_cmd")))));
    } else if (waits && found) {
      const own = h("p.note", t("ownServer"));
      if (ready.length) {
        const count = ready.reduce((n, s) => n + s.models.length, 0);
        const words = hasModel() ? [t("otherModel"), t("otherModelText", address(state.config.endpoint.base_url))]
          : [t("chooseModel"), t("chooseModelText", count === 1 ? t("models_1") : t("models_n", count))];
        const said = trying ? h("p", { role: "status" }, t("trying", trying)) : refused ? h("p.no", { role: "status" }, t("refused", refused.model, modelError(refused.error))) : null;
        parts.push(block(words[0], h("p", words[1]), said, ...modelList(ready, tryModel), own));
      } else if (found.length) {
        parts.push(block(t("oneDownload"), h("p", t("oneDownloadText", OFFERED.name, OFFERED.size)), h("div.buttons", button(t("download", OFFERED.size), startDownload, "main")), own));
      } else {
        parts.push(block(t("needsModel"), h("p", t("needsModelText")),
          h("ol", h("li", t("installOllama")), h("li", t("comeBack", OFFERED.size))),
          h("div.buttons", button(t("openOllama"), () => call("open_ollama_page_cmd"), "main"), button(t("calculateNow"), () => calculate("m_e*c_0**2"))), own));
      }
    }
    place.replaceChildren(...parts);
  }
  if (download && $("progress")) {
    if (download.all) $("progress").value = download.done / download.all;
    $("progressText").textContent = download.all ? t("downloaded", gigas(download.done), gigas(download.all)) : t("downloadStarts");
  }
}

// A server also lists models that are not running, so the one that the person presses has to answer first.
async function tryModel({ base_url }, model) {
  if (state.trying) return;
  Object.assign(state, { trying: model, refused: null });
  drawSetup();
  const error = await call("try_model_cmd", { endpoint: { ...state.config.endpoint, base_url, model, api_key: keyOf(base_url) } }).then(() => null, String);
  state.trying = "";
  if (error) state.refused = { model, error };
  else await useModel(base_url, model);
  drawSetup();
}

async function useModel(base_url, model) {
  Object.assign(state.config.endpoint, { base_url, model, api_key: keyOf(base_url) });
  state.refused = null;
  await call("save_app_config", { config: state.config });
  await connect();
}

/** The key that the person gave for this server, and never the one of another. */
function keyOf(base_url) {
  const { endpoint, keys } = state.config;
  const server = originOf(base_url);
  return state.typed[server] ?? keys?.[server] ?? (server === originOf(endpoint.base_url) ? endpoint.api_key : "");
}

async function saveProgram() {
  const r = await call("save_program_cmd");
  if (!r.cancelled) notice(t("programSaved", r.path));
}

async function startDownload() {
  state.download = { done: 0, all: 0 };
  drawSetup();
  await call("download_model_cmd");
}

async function lookForModels() {
  state.found = await call("find_servers_cmd").catch(() => []);
  const all = state.found.flatMap((s) => s.models.map((m) => [s.base_url, m, s.cloud.includes(m)]));
  // With one there is nothing to choose. With more, only the person knows which are running, and which cost money.
  if (!hasModel() && all.length === 1 && !all[0][2]) return useModel(...all[0]);
  drawSetup();
}

// While nothing answers, the person may be installing or starting a program in another window.
async function keepLooking() {
  for (;;) {
    await new Promise((done) => setTimeout(done, 4000));
    if (document.hidden || state.live || state.download || state.trying || $("settings").open) continue;
    if (hasModel() ? state.connection === "online" : state.found?.some((s) => s.models.length)) continue;
    if (hasModel()) await connect(true);
    if (!hasModel() || state.connection !== "online") await attempt(lookForModels)();
  }
}

function actionsOf(s, i) {
  const at = { sessionId: s.id, turnIndex: i };
  const remember = async (key, make) => {
    if (!state.pictures.has(key)) state.pictures.set(key, await make());
    if (state.pictures.size > 60) state.pictures.delete(state.pictures.keys().next().value);
    return state.pictures.get(key);
  };
  const saved = (r) => r && !r.cancelled && notice(t("saved"));
  const canvas = (d, width, height) => ({ code: d.code, scalars: d.scalars, labels: d.labels, width, height });
  return {
    edit: attempt(async (commands) => {
      const sheet = await call("edit_turn_cmd", { ...at, commands });
      s.turns[i].edited = commands;
      return sheet;
    }),
    reset: attempt(async () => {
      await call("edit_turn_cmd", { ...at, commands: null });
      const turn = s.turns[i];
      turn.edited = null;
      if (turn.first_reply) [turn.assistant_reply, turn.number_check] = turn.first_reply;
      turn.first_reply = null;
      await drawSheet("stay");
    }),
    rewrite: () => run({ session: s.id, prompt: s.turns[i].user_prompt, turn: i }, () => call("rewrite_turn_cmd", at)),
    check: () => run({ session: s.id, prompt: s.turns[i].user_prompt, turn: i, text: s.turns[i].assistant_reply }, () => call("check_turn_cmd", at)),
    askAgain: () => ask(s.turns[i].user_prompt, false, s.turns[i].trace.flatMap((step) => step.commands || []).find((c) => c.op === "picture")),
    media: async (id, kind) => {
      if (!state.media.has(id)) {
        const bytes = await call("media_cmd", { id });
        state.media.set(id, URL.createObjectURL(new Blob([bytes], { type: kind === "sound" ? "audio/wav" : "image/png" })));
        if (state.media.size > 40) {
          const [oldest, url] = state.media.entries().next().value;
          URL.revokeObjectURL(url);
          state.media.delete(oldest);
        }
      }
      return state.media.get(id);
    },
    saveMedia: attempt(async ({ id, name }) => saved(await call("save_media_cmd", { id, name }))),
    remove: attempt(async () => {
      replaceSession(await call("delete_turn_cmd", at));
      drawAll();
    }),
    useOff: attempt(async (useOff) => {
      await call("toggle_compare_context_cmd", { ...at, useOff });
      s.turns[i].compare_use_off_in_context = useOff;
      await drawSheet("stay");
    }),
    figure: (payload, width) => remember(JSON.stringify([payload, width]), () => call("render_figure_cmd", { payload, width })),
    picture: (d) => remember(JSON.stringify(d), () => call("render_canvas_preview", canvas(d, 960, 540))),
    saveFigure: attempt(async (payload) => saved(await call("export_figure_svg_cmd", { payload, width: 960 }))),
    saveDrawing: attempt(async (d, width) => saved(await call("export_canvas_png_cmd", canvas(d, width, (width * 9) / 16)))),
  };
}

function replaceSession(next) {
  const at = state.sessions.findIndex((s) => s.id === next.id);
  if (at >= 0) state.sessions[at] = next;
  else state.sessions.unshift(next);
}

const show = (id) => {
  state.current = id;
  drawAll();
};

function drawAll() {
  drawList();
  return drawSheet();
}

async function newSheet() {
  // An empty sheet is as good as a new one.
  const empty = state.sessions.find((s) => kindOf(s) === "empty" && s.id !== state.live?.session);
  if (empty) state.current = empty.id;
  else {
    const s = await call("create_session_cmd");
    state.sessions.unshift(s);
    state.current = s.id;
  }
  await drawAll();
  $("question").focus();
}

// ---------------------------------------------------------------- Asking

function liveView() {
  const { prompt, stage, text, thought, off, picture, checking } = state.live;
  const words = thought.split(/\s+/).length;
  // Once CGRM checks the answer, the person can already read it as it stays.
  const tail = (x) => (checking && !off ? explanation(x) : h("p.writing", plain(x)));
  const now = h("p.stage", { role: "status" }, known(`stage_${stage}`) ? t(`stage_${stage}`) : t("stage_asking"));
  return h("div.sheet.plain.live", { id: "live" }, h("header", h("h1", { className: prompt.length > 140 ? "long" : "" }, prompt)),
    h("div.col",
      checking ? null : now,
      // Commands are short: more than this is a model that thinks, and the person sees that it goes on.
      words > 80 && !text ? h("p.note", t("thinkingNow", words)) : null,
      picture ? h("div.picture", h("img", { src: picture, alt: "" })) : null,
      off ? h("div.pair", h("div", h("h2", t("withoutCgrm")), tail(off)), h("div", h("h2", t("withCgrm")), tail(text))) : text ? tail(text) : null,
      checking ? h("div.check", h("p", t("checkingNow")), now) : null));
}

let liveFrame = 0;
function drawLive() {
  cancelAnimationFrame(liveFrame);
  liveFrame = requestAnimationFrame(() => {
    const old = $("live");
    if (!old || !state.live) return;
    const now = liveView();
    grown.unobserve(old);
    old.replaceWith(now);
    grown.observe(now);
    place();
  });
}

async function run({ session: id, prompt, asked = false, turn, compare = false, text = "" }, send) {
  if (state.live) return;
  state.live = { session: id, prompt, asked, turn, compare, stage: text ? "comparing" : "asking", checking: !!text, text, thought: "", off: "", picture: null };
  drawBusy();
  await drawSheet("end");
  // Somebody can stop it before it starts, and then nothing is sent.
  if (state.live?.stopped) {
    state.live = null;
    if (asked && !$("question").value) {
      $("question").value = prompt;
      grow();
    }
    drawBusy();
    return drawSheet("stay");
  }
  try {
    await send();
    if (state.live?.stopped) await call("cancel_turn_cmd");
  } catch (e) {
    finish({ ok: false, error: String(e) });
  }
}

function ask(prompt, compare = false, picture = null) {
  const id = state.current;
  if (!hasModel()) {
    if (!$("question").value) $("question").value = prompt;
    grow();
    notice(t("chooseFirst"), true);
    if ($("setup")) $("setup").scrollIntoView({ block: "nearest" });
    else openSettings();
    return;
  }
  return run({ session: id, prompt, asked: true, compare }, () => call("send_turn_cmd", { sessionId: id, prompt, compare, picture }));
}

// ---------------------------------------------------------------- The picture of a question

const base64 = (blob) => new Promise((done, fail) => {
  const reader = new FileReader();
  reader.onload = () => done(reader.result.slice(reader.result.indexOf(",") + 1));
  reader.onerror = () => fail(reader.error);
  reader.readAsDataURL(blob);
});

/** The engine reads PNG, so any other picture becomes one here. */
async function asPng(file) {
  if (file.type === "image/png" && file.size < 8e6) return file;
  const image = await createImageBitmap(file);
  const scale = Math.min(1, 1600 / Math.max(image.width, image.height));
  const canvas = new OffscreenCanvas(Math.round(image.width * scale), Math.round(image.height * scale));
  canvas.getContext("2d").drawImage(image, 0, 0, canvas.width, canvas.height);
  return canvas.convertToBlob({ type: "image/png" });
}

const addPicture = attempt(async (file) => {
  if (!file) return;
  const png = await asPng(file);
  const command = await call("add_picture_cmd", { png: await base64(png) });
  removePicture();
  state.picture = { command, url: URL.createObjectURL(png), name: file.name };
  drawPicture();
  $("question").focus();
});

function removePicture() {
  if (state.picture) URL.revokeObjectURL(state.picture.url);
  state.picture = null;
  drawPicture();
}

function drawPicture() {
  const p = state.picture;
  $("picture").hidden = !p;
  $("picture").replaceChildren(...(p ? [h("img", { src: p.url, alt: "" }), h("span", t("pictureReady")),
    h("button.link", { type: "button", onclick: removePicture }, t("removePicture"))] : []));
}

const calculate = attempt(async (code) => {
  replaceSession(await call("calculate_cmd", { sessionId: state.current, code }));
  drawList();
  await drawSheet("end");
});

function finish(result) {
  const { session: id, prompt, asked, turn } = state.live || {};
  // Whoever went up to read while the model wrote isn't taken away from there.
  const reading = held !== "end";
  state.live = null;
  drawBusy();
  $("notice").hidden = true;
  if (result.ok) replaceSession(result.session);
  else {
    // The question comes back, so that nobody has to write it again.
    if (asked && !$("question").value) {
      $("question").value = prompt;
      grow();
    }
    const words = modelError(result.error);
    notice(words, true, words === result.error ? null : { words: t("changeModel"), run: openSettings });
  }
  drawList();
  if (id === state.current) drawSheet(reading ? "stay" : turn);
}

function drawBusy() {
  $("ask").textContent = t(state.live?.checking ? "skipCheck" : state.live ? "stop" : "ask");
  $("compare").disabled = !!state.live;
}

function submit(compare = false) {
  if (state.live) {
    state.live.stopped = true;
    return call("cancel_turn_cmd");
  }
  const box = $("question");
  const text = box.value.trim();
  if (!text) return box.focus();
  box.value = "";
  grow();
  if (text.startsWith("=")) return calculate(text.slice(1).trim());
  const picture = state.picture?.command;
  removePicture();
  return ask(text, compare, picture);
}

function grow() {
  const box = $("question");
  box.style.height = "auto";
  box.style.height = `${Math.min(160, box.scrollHeight + 4)}px`;
}

async function listen() {
  const on = (name, work) => events?.listen(name, ({ payload }) => (state.live || !name.startsWith("turn") ? work(payload) : null));
  const set = (change) => (Object.assign(state.live, change), drawLive());
  await Promise.all([
    on("turn:stage", ({ key }) => {
      // Only an answer that is already on the screen gets compared or revised. A stop in a comparison stops both sides.
      const checking = !state.live.compare && (state.live.checking || key === "comparing");
      set({ stage: key, checking, text: key === "writing" ? "" : key === "revising" ? `${state.live.text}\n\n` : state.live.text });
      drawBusy();
    }),
    // While CGRM checks, nothing shows the thoughts, and drawing again would take away what the person selects.
    on("turn:thinking", ({ text }) => (state.live.checking ? null : set({ thought: state.live.thought + text }))),
    on("turn:delta", ({ text }) => set({ text: state.live.text + text })),
    on("turn:compare_delta", ({ is_on, text }) => set(is_on ? { text: state.live.text + text } : { off: state.live.off + text })),
    on("turn:live_picture", ({ data_url }) => set({ picture: data_url })),
    on("turn:done", finish),
    on("model:progress", (now) => {
      state.download = now;
      drawSetup();
    }),
    on("model:done", attempt(async ({ error, endpoint }) => {
      state.download = null;
      if (error && error !== "cancelled") notice(error, true);
      if (!error) await useModel(endpoint.base_url, endpoint.model);
      drawSetup();
    })),
    on("proxy:telemetry", ({ cgrm_used }) => {
      state.proxy.calls += 1;
      state.proxy.used += cgrm_used ? 1 : 0;
      drawProxy();
    }),
  ]);
}

// ---------------------------------------------------------------- Model and settings

function drawModel() {
  $("model").className = hasModel() ? state.connection : "connecting";
  const { base_url, model } = state.config.endpoint;
  const cloud = isCloud(base_url) || state.cloud.includes(model);
  $("modelText").textContent = !hasModel() ? t("noModel") : state.connection === "offline" ? t("offline") : cloud ? `${model}, ${t("inCloud")}` : model;
}

const probe = (endpoint) => call("probe_llm", { endpoint }).catch((e) => ({ ok: false, error: String(e) }));

async function connect(quiet = false) {
  if (!quiet) state.connection = "connecting";
  drawModel();
  const r = await probe(state.config.endpoint);
  state.connection = r.ok ? "online" : "offline";
  state.cloud = r.ok ? r.cloud : [];
  drawModel();
  drawSetup();
}

const SERVERS = {
  Ollama: "http://127.0.0.1:11434/v1",
  "LM Studio": "http://127.0.0.1:1234/v1",
  "Atomic Chat, Jan": "http://127.0.0.1:1337/v1",
  "llama.cpp": "http://127.0.0.1:8080/v1",
  Gemini: "https://generativelanguage.googleapis.com/v1beta/openai",
  OpenRouter: "https://openrouter.ai/api/v1",
  OpenAI: "https://api.openai.com/v1",
  "OpenCode Zen": "https://opencode.ai/zen/v1",
};

const save = attempt(() => call("save_app_config", { config: state.config }));
const endpointOf = () => ({
  base_url: $("address").value.trim(),
  api_key: $("key").value,
  model: $("modelName").value.trim(),
  temperature: Number($("temperature").value) || 0,
});

// The list of models opens under the name, and closes when the person chooses one.
function drawPicker() {
  const { open, address: base_url, busy, error, models } = state.picker;
  const place = $("modelList");
  const at = place.querySelector(".models")?.scrollTop || 0;
  place.hidden = !open;
  $("showModels").textContent = t(open ? "hideModels" : "showModels");
  $("showModels").setAttribute("aria-expanded", open);
  if (!open) return;
  const host = address(originOf(base_url));
  const off = takenOff(base_url).filter((m) => models.includes(m)).length;
  const parts = models.length ? modelList([state.picker], choose, takeOff, $("modelName").value.trim())
    : [busy ? h("p.note", { role: "status" }, t("lookingForModels"))
      : error ? h("p.no", { role: "status" }, isCloud(base_url) && !$("key").value.trim() ? t("needsKey", host) : modelError(error))
        : h("p.note", { role: "status" }, t("noModelsThere", host))];
  if (off) parts.push(h("p.note", off === 1 ? t("takenOff_1") : t("takenOff_n", off), " ", h("button.link", { type: "button", onclick: attempt(putBack) }, t("putBack"))));
  place.replaceChildren(...parts.filter(Boolean));
  const list = place.querySelector(".models");
  if (list) list.scrollTop = at;
}

async function openModels() {
  const { picker } = state;
  const endpoint = endpointOf();
  const same = picker.address === endpoint.base_url && !picker.error;
  Object.assign(picker, { open: true, address: endpoint.base_url, base_url: endpoint.base_url, busy: true, error: "" }, same ? {} : { models: [], cloud: [], here: [] });
  if (!same) state.filter = "";
  drawPicker();
  const found = await probe(endpoint);
  // The person may have written another address in the meantime.
  if (picker.address !== endpoint.base_url) return;
  const before = JSON.stringify(picker.models);
  Object.assign(picker, { busy: false, error: found.error || "", models: found.models || [], cloud: found.cloud || [], here: found.here || [] });
  if (!same || !picker.models.length || before !== JSON.stringify(picker.models)) drawPicker();
}

function closeModels() {
  state.picker.open = false;
  drawPicker();
}

function choose(_, model) {
  $("modelName").value = model;
  closeModels();
  Object.assign($("testResult"), { textContent: t("pressSave", model), className: "note" });
  $("showModels").focus();
}

async function takeOff({ base_url }, model) {
  const server = originOf(base_url);
  state.config.hidden = { ...state.config.hidden, [server]: [...new Set([...takenOff(base_url), model])] };
  drawPicker();
  await save();
}

async function putBack() {
  delete state.config.hidden[originOf(state.picker.address)];
  drawPicker();
  await save();
}

/** Another server has other models and another key, and never gets the key of this one. */
function addressChanged() {
  const { endpoint } = state.config;
  const server = originOf($("address").value);
  $("cloudNote").hidden = !isCloud(server);
  $("cloudNote").textContent = t("cloudNote", address(server));
  if (server === state.server) return;
  state.server = server;
  $("key").value = keyOf(server);
  $("modelName").value = server === originOf(endpoint.base_url) ? endpoint.model : "";
  $("testResult").textContent = "";
  closeModels();
}

function openSettings() {
  drawSettings();
  if (!$("settings").open) $("settings").showModal();
}

function drawSettings() {
  const { endpoint, toggles } = state.config;
  const group = (words, cloud) => h("div", h("span.note", t(words)), Object.entries(SERVERS).filter(([, url]) => isCloud(url) === cloud).map(([name, url]) => h("button.link", { type: "button", onclick: attempt(() => {
    $("address").value = url;
    addressChanged();
    return openModels();
  }) }, name)));
  $("servers").replaceChildren(group("onThisComputer", false), group("onTheInternet", true));
  $("address").value = endpoint.base_url;
  state.typed = {};
  state.server = null;
  addressChanged();
  $("remember").checked = state.config.remember_api_key;
  $("temperature").value = endpoint.temperature;
  $("temperatureText").textContent = Number(endpoint.temperature).toFixed(2);

  const isOn = (id) => (id === "sci" || id === "canvas" ? toggles[id] : toggles.packs?.[id] ?? true);
  $("packs").replaceChildren(...state.backpacks.map(({ id, name }) => h("label.option",
    h("input", { type: "checkbox", id: `pack-${id}`, checked: isOn(id), onchange: (e) => {
      if (id === "sci" || id === "canvas") toggles[id] = e.target.checked;
      else toggles.packs = { ...toggles.packs, [id]: e.target.checked };
      save();
    } }), h("span", h("b", name), known(`pack_${id}`) ? h("small", t(`pack_${id}`)) : null))));
  $("modes").replaceChildren(...["Auto", "Always", "Off"].map((mode) => h("label.option",
    h("input", { type: "radio", name: "mode", checked: toggles.mode === mode, onchange: () => {
      toggles.mode = mode;
      save();
    } }), h("span", t(`mode_${mode}`)))));
  $("port").value = state.config.proxy_port;
  $("version").textContent = t("version", state.version);
  drawProxy();
}

function drawProxy() {
  $("proxyUrl").textContent = `http://127.0.0.1:${state.config.proxy_port}/v1`;
  $("proxyState").textContent = state.proxy.on ? t("proxyOn", state.proxy.calls, state.proxy.used) : t("proxyOff");
  $("proxyToggle").textContent = t(state.proxy.on ? "stop" : "start");
  $("port").disabled = state.proxy.on;
}

function setTheme(choice) {
  if (choice === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = choice;
}

function setWords() {
  setLanguage(localStorage.getItem("lab_language") || "system");
  document.querySelectorAll("[data-t]").forEach((el) => (el.textContent = t(el.dataset.t)));
  document.querySelectorAll("[data-t-label]").forEach((el) => {
    el.setAttribute("aria-label", t(el.dataset.tLabel));
    el.title = t(el.dataset.tLabel);
  });
}

function wire() {
  $("new").onclick = attempt(newSheet);
  $("form").onsubmit = (e) => {
    e.preventDefault();
    submit();
  };
  $("compare").onclick = () => submit(true);
  $("addPicture").onclick = () => $("file").click();
  $("file").onchange = () => {
    addPicture($("file").files[0]);
    $("file").value = "";
  };
  $("question").onpaste = (e) => {
    const file = [...e.clipboardData.files].find((f) => f.type.startsWith("image/"));
    if (!file) return;
    e.preventDefault();
    addPicture(file);
  };
  $("question").oninput = grow;
  $("question").onkeydown = (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      if (!state.live) submit();
    }
  };
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "n") {
      e.preventDefault();
      attempt(newSheet)();
    }
  });
  $("model").onclick = openSettings;
  $("openSettings").onclick = openSettings;
  $("licenses").ontoggle = attempt(async () => ($("licensesText").textContent ||= await call("licenses_cmd")));
  $("closeSettings").onclick = () => $("settings").close();
  $("temperature").oninput = (e) => ($("temperatureText").textContent = Number(e.target.value).toFixed(2));
  $("test").onclick = attempt(async () => {
    const say = (text, bad) => Object.assign($("testResult"), { textContent: text, className: bad ? "no" : "note" });
    const endpoint = endpointOf();
    if (!endpoint.model) {
      await openModels();
      return say(state.picker.models.length ? t("testChoose") : "");
    }
    say(t("trying", endpoint.model));
    const error = await call("try_model_cmd", { endpoint }).then(() => null, String);
    say(error ? t("refused", endpoint.model, modelError(error)) : t("testOk", endpoint.model), !!error);
  });
  // A press on the button of the list also leaves the address, which opens the list: what counts is how it was before.
  let wasOpen = null;
  $("showModels").onpointerdown = () => (wasOpen = state.picker.open);
  $("address").onchange = attempt(() => {
    addressChanged();
    return openModels();
  });
  $("key").oninput = () => (state.typed[state.server] = $("key").value);
  $("modelName").onclick = attempt(() => (state.picker.open ? null : openModels()));
  $("showModels").onclick = attempt(() => {
    const close = wasOpen ?? state.picker.open;
    wasOpen = null;
    return close ? closeModels() : openModels();
  });
  // Escape and a press outside close the list, and not the settings.
  $("settings").oncancel = (e) => {
    if (!state.picker.open) return;
    e.preventDefault();
    closeModels();
  };
  // It goes before the button that was pressed, which may open the list of another server.
  $("settings").addEventListener("click", (e) => {
    if (state.picker.open && !e.composedPath().includes($("modelPicker"))) closeModels();
  }, true);
  $("saveModel").onclick = attempt(async () => {
    state.config.endpoint = endpointOf();
    const server = originOf(state.config.endpoint.base_url);
    state.config.keys = { ...state.config.keys, [server]: state.config.endpoint.api_key };
    if (!state.config.endpoint.api_key) delete state.config.keys[server];
    state.config.remember_api_key = $("remember").checked;
    await call("save_app_config", { config: state.config });
    $("settings").close();
    await connect();
  });
  $("proxyToggle").onclick = attempt(async () => {
    const port = Math.min(65535, Math.max(1024, Number($("port").value) || 8765));
    state.config.proxy_port = port;
    await save();
    const r = await call("toggle_proxy_cmd", { enable: !state.proxy.on, port });
    state.proxy = { on: !!r.running, calls: 0, used: 0 };
    if (r.port) state.config.proxy_port = r.port;
    drawProxy();
  });
  $("copyUrl").onclick = attempt(async () => {
    await navigator.clipboard.writeText($("proxyUrl").textContent);
    notice(t("copied"));
  });
  $("theme").value = localStorage.getItem("lab_theme") || "system";
  $("theme").onchange = (e) => {
    localStorage.setItem("lab_theme", e.target.value);
    setTheme(e.target.value);
  };
  $("language").value = localStorage.getItem("lab_language") || "system";
  $("language").onchange = (e) => {
    localStorage.setItem("lab_language", e.target.value);
    setWords();
    drawBusy();
    drawPicture();
    drawModel();
    drawSettings();
    drawAll();
  };
}

async function init() {
  setTheme(localStorage.getItem("lab_theme") || "system");
  setWords();
  wire();
  holdSheet();
  const boot = await call("get_bootstrap");
  Object.assign(state, { version: boot.version, config: boot.config, sessions: boot.sessions, examples: boot.examples, backpacks: boot.backpacks, temporary: boot.temporary });
  state.proxy.on = !!boot.proxy_running;
  state.current = state.sessions[0]?.id;
  await listen();
  drawBusy();
  await drawAll();
  $("question").focus();
  drawModel();
  if (hasModel()) await connect();
  if (!hasModel() || state.connection !== "online") await attempt(lookForModels)();
  keepLooking();
}

init().catch((e) => notice(String(e?.message || e), true));
