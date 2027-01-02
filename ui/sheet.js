// One question of a sheet: what CGRM gave, what the model wrote and the values that the person can change.
// The text of a model never goes into innerHTML: only createElement and textContent, and KaTeX without trust.

import { engineText, known, stepText, t } from "./i18n.js";
import { askedMeasure, blocks, inline, markNumbers, numberText, readNumber, resultLines, unitText } from "./text.js";

/** h("p.check", {title}, "text", node) */
export function h(tag, ...rest) {
  const [name, ...classes] = tag.split(".");
  const el = document.createElement(name);
  if (classes.length) el.className = classes.join(" ");
  for (const item of rest.flat()) {
    if (item === null || item === undefined || item === false) continue;
    if (typeof item === "object" && !(item instanceof Node)) {
      for (const [k, v] of Object.entries(item)) {
        if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
        else if (k in el && k !== "list") el[k] = v;
        else if (v !== false) el.setAttribute(k, v);
      }
    } else {
      el.append(item);
    }
  }
  return el;
}

function formula(tex, display) {
  const el = h(display ? "div.formula" : "span");
  try {
    window.katex.render(tex, el, { displayMode: display, throwOnError: false, trust: false });
  } catch {
    el.textContent = tex;
  }
  return el;
}

function rich(text) {
  return inline(text).map((part) => {
    if (part.bold) return h("strong", rich(part.bold.map(mark).join("")));
    if (part.code) return h("code", part.code);
    if (part.math) return formula(part.math, false);
    if (part.number) return h(`span.n-${part.source}`, { title: t(`source_${part.source}`) }, part.number);
    return part.text;
  });
}

// Back to text with its marks, for the inside of a bold.
const mark = (p) =>
  p.number ? String.fromCharCode(0xe000 + ["engine", "question", "model", "stale"].indexOf(p.source)) + p.number + "\ue00f"
  : p.code ? `\`${p.code}\`` : p.math ? `\\(${p.math}\\)` : p.text ?? "";

/** Copies a text, or what a function gives at that moment, and says so on the button for a while. */
function copyButton(text, words = "copy") {
  let timer;
  const button = h("button.link", { type: "button", onclick: async () => {
    const done = await navigator.clipboard.writeText(typeof text === "function" ? text() : text).then(() => "copied", () => "copyFailed");
    button.textContent = t(done);
    clearTimeout(timer);
    timer = setTimeout(() => (button.textContent = t(words)), done === "copied" ? 2000 : 6000);
  } }, t(words));
  button.setAttribute("aria-live", "polite");
  return button;
}

export function explanation(reply, marks, before) {
  const root = h("div.text");
  for (const b of blocks(markNumbers(reply, marks || [], before || []))) {
    if (b.p) root.append(h("p", rich(b.p)));
    else if (b.h) root.append(h("h3", b.h));
    else if (b.math) root.append(formula(b.math, true));
    else if (b.ul) root.append(h("ul", b.ul.map((i) => h("li", rich(i)))));
    else if (b.ol) root.append(h("ol", { start: b.start }, b.ol.map((i) => h("li", rich(i)))));
    else if (b.table) {
      root.append(h("div.scroll", h("table",
        h("thead", h("tr", b.table.head.map((c) => h("th", rich(c))))),
        h("tbody", b.table.rows.map((r) => h("tr", r.map((c) => h("td", rich(c)))))))));
    } else if (b.code !== undefined) root.append(h("div.code", copyButton(b.code), h("pre", b.code)));
  }
  return root;
}

/** Which numbers of the text are of the engine. It says nothing of the reasoning. */
export function numberCheck(check, before, onRewrite, otherVerdict = false, inDoubt = false) {
  if (!check) return h("p.check", { hidden: true });
  const good = check.from_engine + check.from_question;
  const total = good + check.unmatched.length;
  const stale = otherVerdict || (check.marks || []).some(([, s], i) => s === "model" && before?.[i]?.[1] === "engine");
  const el = h("div.check");
  if (stale) {
    el.append(h("p", h("b", t("checkStale")), " ", t("checkStaleWhy")));
    if (onRewrite) el.append(h("button.link", { type: "button", onclick: onRewrite }, t("rewrite")));
    return el;
  }
  // Numbers that match say nothing of a formula that is in doubt, so that goes first.
  const strong = inDoubt ? "span" : "b";
  if (inDoubt) el.append(h("p", h("b", t("checkDoubt"))));
  if (!total) el.append(h("p", t("checkNone"), " ", t("checkReasoning")));
  else if (check.unmatched.length) {
    el.append(h("p", h(strong, t("checkSome", good, total)), " ", t("checkOwn", check.unmatched.join(", ")), " ", t("checkReasoning")));
  } else el.append(h("p", h(strong, total === 1 ? t("checkOne") : t("checkAll", total)), " ", t("checkReasoning")));
  if (check.assumed?.length) el.append(h("p", t("checkAssumed", check.assumed.join("; "))));
  return el;
}

/** For an answer with no command behind it: its numbers are only the model's. */
function aloneCheck(check, onCheck) {
  const own = check?.unmatched || [];
  const button = onCheck ? h("button.link", { type: "button", onclick: onCheck }, t("checkIt")) : null;
  if (!own.length) return button ? h("div.check", h("p", button)) : h("p.check", { hidden: true });
  const shown = own.slice(0, 8).join(", ") + (own.length > 8 ? ` ${t("andMore", own.length - 8)}` : "");
  return h("div.check", h("p", h("b", t("checkAlone")), " ", t(own.length === 1 ? "checkAloneOne" : "checkAloneMany", shown)), button);
}

/** "hole 1 (hex prism)" in the language of the person. The name that the model gave to a part goes before, as it is. */
const pieceName = (of) => of.replace(/(hole|box|sphere|cylinder|cone|torus|capsule|hex prism|strut|polar array|linear array|shell)( \d+)?(?: \((.+)\))?$/, (_, what, n = "", kind) =>
  t(`shape_${what.replace(" ", "_")}`) + n + (kind ? ` (${known(`shape_${kind.replace(" ", "_")}`) ? t(`shape_${kind.replace(" ", "_")}`) : kind})` : ""));

const stepOf = (step) =>
  step.commands?.length ? step.commands.map((c, i) => `${JSON.stringify(c)}\n  ${JSON.stringify(step.results[i])}`).join("\n") : step.raw_block;

const measureOf = (view, question) => askedMeasure(question, view.pack, view.values.find((v) => v.label === "measured")?.items || []);

/** What a backpack answered, in a line. */
function resultText(sheet, i, question) {
  const view = sheet.views[i];
  if (!view) return "";
  const title = known(`v_${view.verdict}`) ? t(`v_${view.verdict}`) : view.says;
  const asked = measureOf(view, question);
  return asked ? `${t(`m_${asked[0]}`)}: ${[asked[1], asked[2]].filter(Boolean).join(" ")}` : title;
}

/** A name without the ending that a model gives to what it calculates. */
const shortName = (name) => {
  const line = name?.match(/^(?:\w+_)?(slope|intercept)$/)?.[1];
  return line ? t(`n_${line}`) : name?.replace(/_(calc|calculated|calculada|result|value|val)$/, "");
};

const isList = (c) => c.op === "assert" && Array.isArray(c.o);
const isScalar = (c) => c.op === "assert" && typeof c.o === "number";
const reason = (r) => String(r.error || "").replace(/^ERR_\w+: /, "").split(" | HINT")[0];

function lineText({ name, text, count, unit }) {
  const value = count ? t("valuesCount", count) : text === "true" || text === "false" ? t(text) : text;
  return `${name ? `${name} = ` : ""}${value}${unit ? ` ${unit}` : ""}`;
}

/** Notes of the engine that take trust away from a result. They start with WARNING. */
const warningsOf = (r) => (r.notes || []).filter((n) => /\bWARNING\b/.test(n));

const bendText = ({ bends, unit }) => t(bends.mean === null ? "bendsWild" : "bends", bends.range[0], bends.range[1], unit ? ` ${unit}` : "", bends.mean);

function resultBlock(tone, title, note, small) {
  return h(`div.result.${tone}`, h("strong", title, small ? h("small", ` ${small}`) : null), note ? h("span", note) : null);
}

// Where a result comes from, as the log has it: a wrong law gives a wrong result, so the sheet names it.
const SOURCES = { "The formula of the question: ": "ofQuestion", "The law that the model wrote: ": "ofLaw", "The formula that the model wrote: ": "ofFormula" };
const PART = "The whole curve changes too fast for one plot, so this is its first part: ";
function sourceOf(log = []) {
  const [start, words] = Object.entries(SOURCES).find(([start]) => log.some((l) => l.startsWith(start))) || [];
  const part = log.findLast((l) => l.startsWith(PART));
  return words && [t(words, log.findLast((l) => l.startsWith(start)).slice(start.length)), part && t("onlyPart", part.slice(PART.length))].filter(Boolean).join(" ");
}
const doubtOf = (sheet, i) => sheet.doubts?.find(([at]) => at === i)?.[1];

/** The answer in one block: the last calculation, or the verdict of a backpack. */
function headline(sheet, question) {
  if (sheet.invented) return resultBlock("fails.words", t("invented"), t("inventedWhy"));
  let at = -1;
  sheet.commands.forEach((c, i) => {
    if ((c.op === "eval" && sheet.results[i].ok) || sheet.views[i]) at = i;
  });
  const failed = sheet.commands.findIndex((c, i) => sheet.results[i].ok === false && c.op !== "figure" && c.op !== "canvas");
  if (failed >= 0 && sheet.edited) return resultBlock("fails.words", reason(sheet.results[failed]));
  if (at < 0) return null;
  const view = sheet.views[at];
  if (view) {
    const title = known(`v_${view.verdict}`) ? t(`v_${view.verdict}`) : view.says;
    const why = known(`w_${view.verdict}`) ? t(`w_${view.verdict}`) : "";
    const detail = view.detail ? t(`d_${view.detail[0]}`, view.detail[1]) : "";
    const asked = view.tone === "holds" && measureOf(view, question);
    const guessed = (sheet.supposed || []).filter(([i]) => i === at).map(([, path]) => path);
    const sizes = view.fields.filter((f) => guessed.includes(f.path)).map((f) => f.value);
    if (view.tone === "holds" && sizes.length) {
      const all = [...new Set(sizes)];
      const list = all.slice(0, 6).join(", ") + (all.length > 6 ? ` ${t("andMore", all.length - 6)}` : "");
      const told = t(guessed.includes("/material") ? "supposedAll" : "supposedSizes", list);
      return asked ? resultBlock("unknown", asked[1], `${t(`m_${asked[0]}`)}. ${told}`, asked[2]) : resultBlock("unknown.words", t("supposedTitle"), told);
    }
    if (asked) {
      const [label, value, unit] = asked;
      return resultBlock("holds", value, `${t(`m_${label}`)}. ${label === "beats" ? t("w_beats") : why}`, unit);
    }
    return resultBlock(`${view.tone}.words`, title, [why, detail].filter(Boolean).join(" "));
  }
  const result = sheet.results[at];
  const values = result.kind === "list" && Array.isArray(result.value) ? result.value : null;
  if (values?.length && values.every((v) => typeof v === "boolean")) {
    const bad = values.filter((v) => !v).length;
    return bad
      ? resultBlock("fails.words", t("someFalse", bad, values.length))
      : resultBlock("holds.words", t("allTrue", values.length), t("triedNotProved"));
  }
  const line = resultLines(result).at(-1);
  const warned = warningsOf(result).map(engineText);
  if (line.text === "true" || line.text === "false") {
    const tone = warned.length ? "unknown.words" : line.text === "true" ? "holds.words" : "fails.words";
    return resultBlock(tone, t(line.text), [t("calculated"), ...warned].join(" "));
  }
  if (line.count || line.text.length > 24) return null;
  const by = line.name ? t("calculatedBy", shortName(line.name)) : t("calculated");
  const doubt = doubtOf(sheet, at);
  if (doubt) return resultBlock("unknown", line.text, [h("b", t("inDoubt", shortName(line.name) || t("theResult"))), " ", t(doubt)], line.unit);
  return resultBlock(warned.length ? "unknown" : "holds", line.text, [by, line.bends && bendText(line), ...warned].filter(Boolean).join(" "), line.unit);
}

const madeByPack = (view) => ["solid", "audio", "picture"].includes(view?.pack);

/**
 * The answer that the model gave before CGRM ran, in one of three ways: checked, not the same, or not checked. What
 * CGRM gives goes in the large block only when both agree, because its commands can be wrong too.
 */
function standing(sheet, turn, top) {
  const a = sheet.agreement;
  if (!a || sheet.edited || sheet.invented) return top ? [top] : [];
  // The verdict of a route says little without its stops.
  const told = sheet.views.findLast((v) => v && v.values.some((x) => ["path", "length", "solution"].includes(x.label)))?.values
    .filter((x) => ["path", "length", "solution"].includes(x.label)).map((x) => x.items.map(([k, v]) => (x.label === "solution" ? `${k} ${v}` : v)).join(", ")).join("; ");
  const gives = [top?.querySelector("strong")?.textContent, told].filter(Boolean).join(": ");
  const made = sheet.views.some(madeByPack);
  // A piece or a sound is a result of its own, whatever the numbers of the text.
  const piece = made ? [top] : [];
  const alone = a.own.length ? t("partOwn", a.own.join(", ")) : "";
  if (a.state === "checked") {
    // What the engine marks as approximate, or made with sizes that the model chose, says so in its own block.
    if (!top || top.classList.contains("unknown")) return [resultBlock("holds.words", t("isChecked"), [t("isCheckedWhy"), alone].filter(Boolean).join(" ")), ...(top ? [top] : [])];
    const note = top.querySelector("span") || top.appendChild(h("span"));
    note.prepend(h("b", `${t("isChecked")}.`), " ", [t("isCheckedWhy"), alone].filter(Boolean).join(" "), " ");
    top.classList.replace("fails", "holds");
    return [top];
  }
  if (a.state === "differs") {
    const { revision, corrected } = turn.answered || {};
    const then = revision ? t(corrected ? "differsChanged" : "differsKept") : "";
    // A route is only a list of roads. A piece and an argument are easy to describe wrong, and the person can look at them.
    const last = sheet.results.findLast((r) => r?.ok && ["solid", "logic", "scalar"].includes(r.kind));
    const why = last?.kind === "solid" ? [t("differsPiece")]
      : last?.kind === "logic" && last.verdict !== "shortest_path" && gives ? [t("differsLogic", gives)]
      : [gives && !made ? t("differsGives", gives) : t("differsSome"), t(last ? "differsFormula" : "differsWhy")];
    return [resultBlock("fails.words", t("differs"), [...why, then].filter(Boolean).join(" ")), ...piece];
  }
  if (a.state === "part") {
    if (sheet.doubts?.length && top?.classList.contains("unknown")) return [top];
    const words = [a.same.length ? t("partSame", a.same.join(", ")) : "", alone, sheet.doubts?.length ? t("partDoubt") : ""];
    return [resultBlock("unknown.words", t("isPart"), words.filter(Boolean).join(" ")), ...piece];
  }
  return [resultBlock("unknown.words", t("isUnchecked"), gives && !made ? t("isUncheckedGives", gives) : t("isUncheckedWhy")), ...piece];
}

const section = (title, button, ...rest) => h("section", h("h2", title, button), rest);

/**
 * Draws one question. `actions`: edit(commands|null) -> sheet, rewrite(), check(), remove(), askAgain(), saveFigure(payload),
 * saveDrawing(drawing, width), figure(payload, width) -> {data_url, description}, picture(drawing) -> {data_url}, useOff(bool).
 */
export function turnView(turn, sheet, actions) {
  const before = turn.number_check?.marks;
  let commands = structuredClone(sheet.commands);
  let now = sheet; // as it is after the last change
  const slots = {};
  const slot = (name) => (slots[name] = h("div.slot"));
  const outputs = []; // functions that show a new sheet in the parts that hold inputs
  const compared = turn.compare_off_reply !== null && turn.compare_off_reply !== undefined;
  const packs = sheet.commands.map((_, i) => i).filter((i) => sheet.views[i]);

  // The verdicts that the explanation speaks of. One written again speaks of the sheet as it was opened.
  const verdicts = (results) => results.map((r) => r.verdict).filter(Boolean).join();
  const first = new Map(); // a model that corrects itself repeats the commands that were right
  for (const { commands: asked = [], results } of turn.trace || []) results.forEach((r, i) => r.ok && first.set(JSON.stringify(asked[i]), r));
  const explained = verdicts(turn.first_reply ? sheet.results : [...first.values()]);

  let timer;
  let latest = 0;
  const changed = () => {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      const turnOf = ++latest;
      const next = await actions.edit(commands);
      if (next && turnOf === latest) show(next);
    }, 250);
  };

  const left = h("div.col", slot("headline"));
  // The drawing, and the tables beside it: on a wide window they are two columns.
  const right = h("div.col", slot("figure"), slot("drawing"));
  const tables = h("div.col");
  packs.filter((i) => sheet.views[i].fields.length).forEach((i) => left.append(packFields(i)));
  if (!compared) left.append(slot("text"), slot("check"));
  const calculations = commands.map((c, i) => i).filter((i) => commands[i].op === "eval");
  if (calculations.length) left.append(calculationList());
  if (packs.length) {
    right.append(slot("logic"));
    tables.append(slot("measures"));
  }
  if (commands.some(isList)) tables.append(dataTable());
  if (commands.some(isScalar)) tables.append(scalarTable());

  const plain = !commands.length;
  const original = h("button.link", { type: "button", hidden: !sheet.edited, onclick: () => actions.reset() }, t("original"));
  const body = h(plain ? "div.sheet.plain" : "div.sheet",
    h("header", h("h1", { className: turn.user_prompt.length > 140 ? "long" : "" }, turn.user_prompt),
      h("div.tools",
        original,
        copyButton(() => sheetText(), "copySheet"),
        h("button.link", { type: "button", onclick: () => actions.askAgain() }, t("askAgain")),
        h("button.link", { type: "button", onclick: () => actions.remove() }, t("removeQuestion")))),
    left, plain ? null : h("div.side", right, tables),
    compared ? comparison() : null,
    howMade());

  /** What the person can change of a command: statements, notes, formulas and measures. */
  function packFields(i) {
    const { pack, fields } = sheet.views[i];
    const box = section(t(known(`title_${pack}`) ? `title_${pack}` : "logicTitle"), null);
    for (const f of fields) {
      const label = [pieceName(f.of), t(`l_${f.label}`)].filter(Boolean).join(", ");
      const set = (value) => {
        const keys = f.path.split("/").slice(1);
        let at = commands[i];
        for (const k of keys.slice(0, -1)) at = at[k];
        at[keys.at(-1)] = value;
      };
      const input = f.number ? cell(f.value, label, set) : h(f.value.length > 44 || ["program", "sound_formula", "notes"].includes(f.label) ? "textarea" : "input", {
        value: f.value, spellcheck: false, autocomplete: "off", "aria-label": label,
        oninput: () => (set(input.value), changed()),
      });
      const chip = h("span.state");
      box.append(h(f.number ? "label.step.short" : "label.step", h("span.what", label), input, chip));
      outputs.push((s) => {
        const tone = s.views[i]?.fields.find((x) => x.path === f.path)?.tone;
        chip.className = `state ${tone || ""}`;
        chip.textContent = tone ? t(`tone_${tone}`) : "";
        if ((s.supposed || []).some(([c, path]) => c === i && path === f.path)) {
          chip.className = "state unknown";
          chip.textContent = t("supposed");
        }
        chip.hidden = !tone;
      });
    }
    box.append(h("p.note", t(known(`note_${pack}`) ? `note_${pack}` : "logicNote")));
    return box;
  }

  const word = (x) => (known(`m_${x}`) ? t(`m_${x}`) : x === "true" || x === "false" ? t(x) : x);

  /** Sounds and pictures, which come apart from the sheet, and the files to save. */
  function mediaOf(v) {
    const save = (m) => h("button.link", { type: "button", onclick: () => actions.saveMedia(m) }, t(`save_${m.label}`));
    const load = async (el, m) => {
      try {
        el.src = await actions.media(m.id, m.kind);
      } catch (e) {
        el.replaceWith(h("p.no", String(e)));
      }
    };
    const files = v.media.filter((m) => m.kind === "file");
    return [
      ...v.media.filter((m) => m.kind !== "file").map((m) => {
        const el = m.kind === "sound" ? h("audio", { controls: true }) : h("img", { alt: t(`l_${m.label}`) });
        load(el, m);
        return section(t(`l_${m.label}`), known(`save_${m.label}`) ? save(m) : null, m.kind === "sound" ? el : h("div.picture", el));
      }),
      files.length ? section(t("files"), null, h("div.tools", files.map(save))) : null,
    ];
  }

  const isChain = (g) => ["path", "order", "cycle", "found"].includes(g.label);

  /** What goes beside a sound or a picture: its measures. The rest of a backpack's answer is the answer itself. */
  const besides = (v, g) => v.media.length > 0 && !isChain(g);

  const valuesOf = (v, where) => v.values.filter((g) => g.items.length && besides(v, g) === where).map((g) => section(t(`l_${g.label}`), null,
    isChain(g)
      ? h("p.chain", g.items.map(([, x], k) => [k && g.label !== "found" ? h("span.arrow", " → ") : k ? ", " : "", x]).flat())
      : h(g.label === "measured" ? "table.pairs.measured" : "table.pairs", h("tbody", g.items.map(([k, x]) => h("tr", k ? h("th", word(k)) : null, h("td", x === "true" || x === "false" ? t(x) : engineText(x))))))));

  const measures = (s) => packs.map((i) => s.views[i]).filter((v) => v?.media.length)
    .flatMap((v) => [...valuesOf(v, true), v.table?.rows.length ? caseTable(v.table) : null]).filter(Boolean);

  function logicResult(s) {
    return packs.map((i) => s.views[i]).filter(Boolean).flatMap((v) => [
      v.warnings.length ? section(t("warnings"), null, h("ul.warnings", v.warnings.map((w) => h("li", known(w.key) ? t(w.key) : engineText(w.text))))) : null,
      ...mediaOf(v),
      ...valuesOf(v, false),
      v.steps.length ? section(t("l_steps"), null, h("ol.steps", v.steps.map((x) => h("li", x.text, x.from.length ? h("small", t("stepFrom", x.from.join(", "))) : null)))) : null,
      v.table?.rows.length && !v.media.length ? caseTable(v.table) : null,
    ]).filter(Boolean);
  }

  function caseTable(table) {
    const title = (x) => (["premises", "conclusion", "first", "second", "formula"].includes(x) ? t(`l_${x}`) : word(x));
    const n = table.head.length;
    // The rows that decide: premises hold and the conclusion doesn't, or both sides differ.
    const breaks = (r) => (table.label === "contacts" ? r[2] === "collision" : table.head.includes("premises") ? r[n - 2] === "true" && r[n - 1] === "false" : table.head[n - 1] === "second" && r[n - 2] !== r[n - 1]);
    return section(t(`l_${table.label}`), null, h("div.scroll", h("table.cases",
      h("thead", h("tr", table.head.map((c) => h("th", title(c))))),
      h("tbody", table.rows.map((r) => h(breaks(r) ? "tr.breaks" : "tr", r.map((c) => h(`td${c === "false" ? ".no" : ""}`, table.label === "truth_table" || table.label === "solutions" ? (c === "true" || c === "false" ? t(c) : c) : word(c)))))))));
  }

  function calculationList() {
    const box = section(t("calculations"), null);
    for (const i of calculations) {
      const input = h("input", { value: commands[i].code, spellcheck: false, autocomplete: "off", "aria-label": t("calculations"),
        oninput: () => ((commands[i].code = input.value), changed()) });
      const out = h("div.lines");
      // Lab wrote the search for a point of the curve, and nobody would change it.
      box.append(h("div.calc", commands[i].code.includes("u_") ? h("div.note", t("searched")) : input, out));
      outputs.push((s) => {
        const r = s.results[i];
        const all = r.ok ? resultLines(r) : [];
        // A fit has a dozen numbers, and a person reads the ones of the curve.
        const main = all.filter((l) => r.kind === "fit" && /_(slope|intercept|r2|c\d)$/.test(l.name));
        const lines = main.length ? main : all;
        // A fit has a dozen numbers: the ones that the person named come last and matter most.
        out.replaceChildren(...(r.ok ? lines.map((l) => h("div", lineText(l))) : [h("div.no", reason(r))]),
          ...lines.filter((l) => l.bends).map((l) => h("div.note", l.name && lines.length > 1 ? `${l.name}: ` : "", bendText(l))),
          ...(r.notes || []).filter((n) => !(n.startsWith("The formula bends within") && lines.some((l) => l.bends))).map((n) => h("div.note", engineText(n))));
      });
    }
    return box;
  }

  function cell(value, label, set) {
    const input = h("input", { value: value ?? "", inputMode: "decimal", autocomplete: "off", "aria-label": label,
      oninput: () => {
        const v = readNumber(input.value);
        input.setAttribute("aria-invalid", Number.isNaN(v));
        if (!Number.isNaN(v)) {
          set(v);
          changed();
        }
      } });
    return input;
  }

  function dataTable() {
    const box = h("section");
    const draw = () => {
      const lists = commands.filter(isList);
      const long = Math.max(...lists.map((c) => c.o.length));
      const title = (c) => (c.unit ? t("inName", c.s, unitText(c.unit)) : c.s) + (c.err ? ` ± ${Array.isArray(c.err) ? "…" : numberText(c.err)}` : "");
      const rows = Array.from({ length: long }, (_, r) => h("tr",
        lists.map((c, k) => {
          const input = cell(c.o[r], t("rowLabel", c.s, r + 1), (v) => (c.o[r] = v));
          input.addEventListener("paste", (e) => paste(e, lists, r, k));
          return h("td", input);
        }),
        h("td.tool", h("button", { type: "button", "aria-label": t("removeRow", r + 1), title: t("removeRow", r + 1),
          onclick: () => {
            lists.forEach((c) => {
              c.o.splice(r, 1);
              if (Array.isArray(c.err)) c.err.splice(r, 1);
            });
            draw();
            changed();
          } }, "×"))));
      box.replaceChildren(h("h2", t("data")),
        h("div.scroll", h("table.data", h("thead", h("tr", lists.map((c) => h("th", title(c))), h("th"))), h("tbody", rows))),
        h("button.link", { type: "button", onclick: () => {
          lists.forEach((c) => {
            c.o.push(c.o.at(-1) ?? 0);
            if (Array.isArray(c.err)) c.err.push(c.err.at(-1) ?? 0);
          });
          draw();
          changed();
          box.querySelector("tbody tr:last-child input").select();
        } }, t("addRow")),
        h("p.note", t("editHint")));
    };
    const paste = (e, lists, r, k) => {
      const text = e.clipboardData.getData("text").trim();
      if (!/[\t\n]/.test(text)) return;
      e.preventDefault();
      text.split(/\r?\n/).forEach((line, dr) => line.split(/\t|;|\s+/).forEach((x, dk) => {
        const v = readNumber(x);
        if (lists[k + dk] && !Number.isNaN(v)) lists[k + dk].o[r + dr] = v;
      }));
      draw();
      changed();
    };
    draw();
    return box;
  }

  function scalarTable() {
    const drawn = commands.some((c) => c.op === "figure" || c.op === "canvas");
    const rows = commands.filter(isScalar).map((c) => {
      const top = Math.abs(c.o) * 2 || 1;
      const value = cell(c.o, c.s, (v) => ((c.o = v), slider && (slider.value = v)));
      const slider = drawn && h("input", { type: "range", min: c.o < 0 ? -top : 0, max: top, step: top / 200, value: c.o, "aria-label": c.s,
        oninput: () => {
          c.o = Number(Number(slider.value).toPrecision(3));
          value.value = c.o;
          changed();
        } });
      const err = cell(c.err, `${c.s} ±`, (v) => (c.err = v));
      const unit = h("input", { value: c.unit || "", spellcheck: false, autocomplete: "off", "aria-label": `${c.s}, ${t("unit")}`,
        oninput: () => {
          if (unit.value.trim()) c.unit = unit.value.trim();
          else delete c.unit;
          changed();
        } });
      return [h("tr", h("th", c.s), h("td", value), h("td", err), h("td", unit)), slider ? h("tr.slide", h("th"), h("td", { colSpan: 3 }, slider)) : null];
    });
    return section(t("values"), null, h("div.scroll", h("table.data.scalars",
      h("thead", h("tr", h("th"), h("th", t("value")), h("th", t("uncertainty")), h("th", t("unit")))), h("tbody", rows.flat()))));
  }

  function comparison() {
    const side = (title, reply, check, usage, off) => h("div",
      h("h2", title, h("span.count", t("tokens", usage?.total_tokens ?? "?"))),
      reply?.trim() ? [explanation(reply, check?.marks), copyButton(reply, "copyAnswer"), numberCheck(check)] : h("p.note", t(off || !commands.length ? "noExplanation" : "byCommand")),
      turn.compare_use_off_in_context === off
        ? h("p.note", t("usedForNext"))
        : h("button.link", { type: "button", onclick: () => actions.useOff(off) }, t("useForNext")));
    return h("div.pair", side(t("withoutCgrm"), turn.compare_off_reply, turn.compare_off_check, turn.compare_off_usage, true),
      side(t("withCgrm"), turn.assistant_reply, turn.number_check, turn.usage, false));
  }

  /** What the model said of a result that isn't the one of its answer, or the answer that it gave before changing it. */
  function otherAnswer(s) {
    const { first: alone, revision, corrected } = turn.answered || {};
    if (!revision || turn.first_reply || s.edited) return [];
    return corrected
      ? [h("details", h("summary", t("firstAnswer")), explanation(alone))]
      : [section(t("secondLook"), null, explanation(revision))];
  }

  function statusOf() {
    const s = turn.status;
    // Sheets of before kept one word for three different things.
    if (s === "OnlyThought" || (s === "PassiveBypassed" && !turn.assistant_reply?.trim() && turn.thinking?.trim())) return "status_thought";
    if (s === "NotUsed" || (s === "PassiveBypassed" && turn.process_log?.some((l) => l.startsWith("Backpacks for this question")))) return "status_unused";
    return s === "OffUnassisted" ? "status_off" : s === "PassiveBypassed" ? "status_none" : s?.CompilerTruncated ? "status_cut" : null;
  }

  /** The whole question as text, for a note or a message. */
  function sheetText() {
    const results = calculations.flatMap((i) => (now.results[i].ok ? resultLines(now.results[i]).map(lineText) : []));
    const lists = commands.filter((c) => isList(c) || isScalar(c)).map((c) => {
      const err = Array.isArray(c.err) ? ` ± (${c.err.join("; ")})` : c.err ? ` ± ${c.err}` : "";
      return `${c.s} = ${isList(c) ? c.o.join("; ") : c.o}${err}${c.unit ? ` ${unitText(c.unit)}` : ""}`;
    });
    const verdict = packs.map((i) => resultText(now, i, turn.user_prompt)).filter(Boolean);
    const part = (title, lines) => (lines.length ? `${title}\n${lines.join("\n")}` : "");
    return [turn.user_prompt, part(t("data"), lists), part(t("calculated"), [...verdict, ...results]),
      part(t("doubts"), (now.doubts || []).map(([, d]) => t(d))),
      compared ? part(t("withoutCgrm"), [turn.compare_off_reply]) : "", compared ? part(t("withCgrm"), [turn.assistant_reply]) : turn.assistant_reply,
      slots.check?.innerText].map((x) => x?.trim()).filter(Boolean).join("\n\n");
  }

  function howMade() {
    const status = statusOf();
    const usage = turn.usage;
    return h("div.wide", status ? h("p.note", t(status)) : null, h("details", h("summary", t("howMade")),
      h("p.note", t("usage", usage.prompt_tokens, usage.completion_tokens, (turn.llm_ms / 1000).toFixed(1))),
      h("ul.log", (turn.process_log || []).map((l) => h("li", stepText(l)))),
      turn.trace?.length ? h("details", h("summary", t("commands")), copyButton(turn.trace.map(stepOf).join("\n\n"), "copyCommands"),
        turn.trace.map((step) => h("pre", stepOf(step)))) : null,
      turn.thinking?.trim() ? h("details", h("summary", t("thinking")), copyButton(turn.thinking.trim(), "copyThinking"), h("pre", turn.thinking)) : null));
  }

  // A plot drawn for a small window has huge words in a large one.
  const resized = new ResizeObserver(() => {
    clearTimeout(resized.timer);
    resized.timer = setTimeout(() => {
      const { payload, drawnFor, clientWidth } = slots.figure;
      if (payload && clientWidth && Math.abs(Math.min(900, clientWidth) - drawnFor) > 40) figure(payload);
    }, 200);
  });
  resized.observe(slots.figure);

  async function figure(payload) {
    if (!payload) {
      slots.figure.payload = null;
      return slots.figure.replaceChildren();
    }
    const img = slots.figure.querySelector("img") || h("img");
    const width = Math.round(slots.figure.clientWidth || 460);
    try {
      slots.figure.drawnFor = Math.min(900, Math.max(320, width));
      const drawn = await actions.figure(payload, slots.figure.drawnFor);
      img.src = drawn.data_url;
      img.alt = drawn.description;
      if (!img.isConnected) {
        const save = h("button.link", { type: "button", onclick: () => actions.saveFigure(slots.figure.payload) }, t("saveSvg"));
        slots.figure.replaceChildren(section(t("plot"), save, h("div.picture", img)));
      }
      slots.figure.payload = payload;
    } catch (e) {
      slots.figure.replaceChildren(section(t("plot"), null, h("p.no", String(e))));
    }
  }

  async function drawing(d) {
    if (!d) return slots.drawing.replaceChildren();
    const picture = await actions.picture(d).catch((e) => ({ error: String(e) }));
    if (picture.error) return slots.drawing.replaceChildren(section(t("drawing"), null, h("p.no", picture.error)));
    const save = h("span", h("button.link", { type: "button", onclick: () => actions.saveDrawing(d, 1920) }, t("savePng")), " ",
      h("button.link", { type: "button", onclick: () => actions.saveDrawing(d, 3840) }, t("savePng4k")));
    slots.drawing.replaceChildren(section(t("drawing"), save, h("div.picture", h("img", { src: picture.data_url, alt: turn.user_prompt })),
      d.warnings?.length ? h("ul.warnings", d.warnings.map((w) => h("li", engineText(w)))) : null));
  }

  function show(s) {
    now = s;
    const tops = standing(s, turn, headline(s, turn.user_prompt));
    const rest = (s.doubts || []).filter(([, d]) => !tops.some((top) => top.textContent.includes(t(d))));
    slots.headline.replaceChildren(...tops, rest.length
      ? section(t("doubts"), null, h("ul.warnings", rest.map(([, d]) => h("li", t(d))))) : "");
    if (!compared) {
      const reply = turn.assistant_reply?.trim();
      slots.text.replaceChildren(...(reply ? [explanation(reply, s.check?.marks, before), copyButton(reply, "copyAnswer"), ...otherAnswer(s)]
        : [h("p.note", sourceOf(turn.process_log) || t(statusOf() === "status_thought" ? "noAnswer" : commands.length ? "byCommand" : "noExplanation")),
          commands.length ? h("button.link", { type: "button", onclick: () => actions.rewrite() }, t("writeIt")) : ""]));
      slots.check.replaceChildren(!s.commands.length ? aloneCheck(s.check, s.can_check && (() => actions.check())) : numberCheck(reply && s.check, before, () => actions.rewrite(), s.edited && verdicts(s.results) !== explained, s.doubts?.length > 0));
    }
    if (packs.length) {
      slots.logic.replaceChildren(...logicResult(s));
      slots.measures.replaceChildren(...measures(s));
    }
    outputs.forEach((f) => f(s));
    original.hidden = !s.edited;
    // The columns go first, so that the plot is drawn for the width that it gets.
    right.hidden = !s.figure && !s.drawing && !slots.logic?.childElementCount;
    tables.hidden = !tables.querySelector("section");
    body.classList.toggle("plain", right.hidden && tables.hidden);
    body.classList.toggle("three", !right.hidden && !tables.hidden);
    figure(s.figure);
    drawing(s.drawing);
  }

  requestAnimationFrame(() => show(sheet));
  return body;
}

/** The calculations that the person typed. */
export function ownCalculations(list) {
  if (!list.length) return null;
  return h("div.sheet.plain", h("div.col", section(t("yourCalculations"), null, h("div.own", list.map(({ code, result }) => h("div.calc", h("div.typed", code),
    h("div.lines", result.ok ? resultLines(result).map((l) => h("div", lineText(l))) : h("div.no", reason(result)))))))));
}

