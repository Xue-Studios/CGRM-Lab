// The answer of a model, read into blocks. No DOM here, so it can be tested without a window.

const OPEN = 0xe000; // one private character for each source, before a number
const CLOSE = "\ue00f";
export const SOURCES = ["engine", "question", "model", "stale"];

const headingOrFence = /^\s*(#|```)/;

/**
 * Puts invisible marks around the numbers of a reply.
 * `marks` is what the engine side read, in order: [digits, source].
 */
export function markNumbers(reply, marks, before = []) {
  const spans = [];
  let from = 0;
  const lines = [];
  let inFence = false;
  let start = 0;
  for (const line of reply.split("\n")) {
    const fence = /^\s*```/.test(line);
    lines.push({ start, end: start + line.length, skip: inFence || headingOrFence.test(line) });
    if (fence) inFence = !inFence;
    start += line.length + 1;
  }
  const skipped = (at) => lines.find((l) => at >= l.start && at <= l.end)?.skip;
  marks.forEach(([digits, source], i) => {
    for (let at = reply.indexOf(digits, from); at >= 0; at = reply.indexOf(digits, at + 1)) {
      const inName = /[\p{L}\d_^]$/u.test(reply.slice(Math.max(0, at - 1), at)) || /[_^]\{$/.test(reply.slice(Math.max(0, at - 2), at));
      if (inName || /\d/.test(reply[at + digits.length] || "") || skipped(at)) continue;
      from = at + digits.length;
      const was = before[i]?.[1];
      const now = source === "model" && was === "engine" ? "stale" : source;
      const kind = SOURCES.indexOf(now);
      if (kind >= 0) spans.push([at, from, kind]);
      return;
    }
  });
  let out = "";
  let last = 0;
  for (const [a, b, kind] of spans) {
    out += reply.slice(last, a) + String.fromCharCode(OPEN + kind) + reply.slice(a, b) + CLOSE;
    last = b;
  }
  return out + reply.slice(last);
}

export const plain = (text) => text.replace(/[\ue000-\ue00f]/g, "");

const INLINE = /(\*\*.+?\*\*|`[^`]+`|\\\(.+?\\\)|\$(?=[^\s$])[^$\n]*?[^\s$\\]\$(?!\d)|[\ue000-\ue00e][^\ue00f]*\ue00f)/g;

/** [{text}|{bold:[...]}|{code}|{math}|{number, source}] */
export function inline(text) {
  const out = [];
  let last = 0;
  const add = (t) => t && out.push({ text: t });
  for (const m of text.matchAll(INLINE)) {
    add(plain(text.slice(last, m.index)));
    const tok = m[0];
    if (tok.startsWith("**")) out.push({ bold: inline(tok.slice(2, -2)) });
    else if (tok.startsWith("`")) out.push({ code: plain(tok.slice(1, -1)) });
    else if (tok.startsWith("\\(")) out.push({ math: plain(tok.slice(2, -2)).trim() });
    else if (tok.startsWith("$")) out.push({ math: plain(tok.slice(1, -1)).trim() });
    else out.push({ number: tok.slice(1, -1), source: SOURCES[tok.charCodeAt(0) - OPEN] });
    last = m.index + tok.length;
  }
  add(plain(text.slice(last)));
  return out;
}

const cells = (line) => line.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());

/** Blocks: {p}, {h}, {ul:[...]}, {ol:[...], start}, {math}, {code, lang}, {table:{head, rows}}. Texts keep their marks. */
export function blocks(reply) {
  const out = [];
  const lines = reply.split("\n");
  let para = [];
  const flush = () => {
    if (para.length) out.push({ p: para.join(" ") });
    para = [];
  };
  const last = () => out[out.length - 1];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    const math = [["\\[", "\\]"], ["$$", "$$"]].find(([a]) => line.startsWith(a));
    if (line.startsWith("```")) {
      flush();
      const code = [];
      while (++i < lines.length && !lines[i].trim().startsWith("```")) code.push(lines[i]);
      out.push({ code: plain(code.join("\n")), lang: line.slice(3).trim() });
    } else if (math) {
      flush();
      let text = line.slice(2);
      while (!text.includes(math[1]) && i + 1 < lines.length) text += "\n" + lines[++i];
      const [inside, rest] = text.includes(math[1]) ? [text.slice(0, text.indexOf(math[1])), text.slice(text.indexOf(math[1]) + 2)] : [text, ""];
      out.push({ math: plain(inside).trim() });
      if (rest.trim() && !/^[.,;]$/.test(rest.trim())) para.push(rest.trim());
    } else if (!line) {
      flush();
    } else if (/^#+\s/.test(line)) {
      flush();
      out.push({ h: line.replace(/^#+\s*/, "").replace(/\*\*/g, "") });
    } else if (/^(-{3,}|\*{3,})$/.test(line)) {
      flush();
    } else if (/^[-*•]\s/.test(line)) {
      flush();
      const item = line.replace(/^[-*•]\s+/, "");
      if (last()?.ul && lines[i - 1]?.trim()) last().ul.push(item);
      else out.push({ ul: [item] });
    } else if (/^[\ue000-\ue00f]*\d{1,3}[\ue00f]?[.)]\s/.test(line)) {
      flush();
      const n = parseInt(plain(line), 10);
      const item = line.replace(/^[\ue000-\ue00f]*\d{1,3}[\ue00f]?[.)]\s+/, "");
      const list = out.findLast((b) => b.ol);
      const follows = list && list.start + list.ol.length === n && out.length - out.indexOf(list) <= 1;
      if (follows) list.ol.push(item);
      else out.push({ ol: [item], start: n });
    } else if (line.startsWith("|") && /^\|?[\s:|-]+$/.test(lines[i + 1]?.trim() || "x")) {
      flush();
      const table = { head: cells(line), rows: [] };
      i++;
      while (lines[i + 1]?.trim().startsWith("|")) table.rows.push(cells(lines[++i]));
      out.push({ table });
    } else {
      para.push(line);
    }
  }
  flush();
  return out;
}

const SUPER = { "-": "⁻", 0: "⁰", 1: "¹", 2: "²", 3: "³", 4: "⁴", 5: "⁵", 6: "⁶", 7: "⁷", 8: "⁸", 9: "⁹" };
const raise = (n) => [...String(n)].map((c) => SUPER[c] || c).join("");

/** "kg*m/s^2" as a person writes it. */
export function unitText(unit) {
  if (!unit || unit === "1") return "";
  return unit
    .replace(/\*\*|\^/g, "^")
    .replace(/\^\(?(-?\d+)\)?/g, (_, n) => raise(n))
    .replace(/\*/g, "·")
    .replace(/\bohm\b/g, "Ω")
    .replace(/\bdegC\b/g, "°C");
}

/** A number with the digits that it deserves. */
export function numberText(v, digits = 6) {
  if (typeof v !== "number" || !Number.isFinite(v)) return String(v ?? "");
  const a = Math.abs(v);
  if (a !== 0 && (a < 1e-4 || a >= 1e7)) {
    const [m, e] = v.toExponential(digits - 1).split("e");
    return `${Number(m)} × 10${raise(Number(e))}`;
  }
  return String(Number(v.toPrecision(digits)));
}

/** {value, err_rss, unit}, a bare number or a yes/no: ["9.71 ± 0.14", "m/s²"] */
export function quantity(q) {
  if (typeof q === "boolean") return [String(q), ""];
  if (typeof q !== "object" || q === null) return [numberText(q), ""];
  if (typeof q.value === "boolean") return [String(q.value), ""];
  const unit = unitText(q.unit);
  const err = q.err_rss ?? q.uncertainty ?? 0;
  if (!(err > 0) || typeof q.value !== "number") return [numberText(q.value), unit];
  // Two digits of the uncertainty say how many of the value mean something.
  const places = 1 - Math.floor(Math.log10(err));
  if (places < 0 || places > 6 || Math.abs(q.value) >= 1e7) return [`${numberText(q.value)} ± ${numberText(err, 2)}`, unit];
  return [`${q.value.toFixed(places)} ± ${err.toFixed(places)}`, unit];
}

/** The margin that isn't exact because the formula bends: "95 % of the cases", in the unit of the value. */
const spread = (q) => {
  const range = q?.nonlinear?.interval_95;
  return Array.isArray(range) ? { range: range.map((v) => numberText(v, 3)), mean: q.nonlinear.mean === undefined ? null : numberText(q.nonlinear.mean, 3) } : null;
};

const META = new Set(["ok", "kind", "latency_ms", "notes", "bound_vars", "iterations", "trace"]);

/** What a calculation gave: [{name, text, unit}], with `count` in place of the text of a long list. */
export function resultLines(result) {
  const line = (name, q) => {
    if (q && typeof q === "object" && !("value" in q)) return { name, text: "", count: q.n, unit: unitText(q.unit) };
    const [text, unit] = quantity(q);
    const bends = spread(q);
    return bends ? { name, text, unit, bends } : { name, text, unit };
  };
  const bound = Object.entries(result.bound_vars || {});
  if (bound.length) return bound.map(([name, q]) => line(name, q));
  if (result.kind === "fit" || result.kind === "test") {
    return Object.entries(result).filter(([k]) => !META.has(k)).map(([k, q]) => line(k, q));
  }
  const many = result.kind === "list" ? result.value : result.kind === "vector" ? result.values : null;
  if (Array.isArray(many)) {
    const shown = many.slice(0, 12).map((v) => (typeof v === "boolean" ? String(v) : numberText(v)));
    return [{ name: "", text: shown.join(", ") + (many.length > 12 ? "…" : ""), unit: unitText(result.unit) }];
  }
  return [result.kind === "list" ? { name: "", text: "", count: result.n, unit: unitText(result.unit) } : line("", result)];
}

/** What a person types: 1.5, 1,5 or 1.5e-3. NaN when it isn't a number. */
// The models that were tried with all the backpacks, the best first. A list can have a hundred names.
const TRIED = [/(^|\/)qwen3\.5[-:]9b/i, /(^|\/)qwen3\.5[-:]4b/i, /(^|\/)qwen2\.5-coder[-:]7b/i, /(^|\/)qwen3[-:]4b/i];

/** The server of an address as a person writes it, such as https://openrouter.ai. Each one keeps its own key. */
export function originOf(address) {
  let url = address.trim();
  if (!url) return "";
  const host = url.split("/")[0].toLowerCase();
  if (!url.includes("://")) url = `${host.includes(":") || host === "localhost" ? "http" : "https"}://${url}`;
  try {
    return new URL(url).origin;
  } catch {
    return url.toLowerCase();
  }
}

/** Whether what is sent to an address leaves the house. */
export function isCloud(address) {
  const host = originOf(address).replace(/^\w+:\/\//, "").replace(/:\d+$/, "");
  if (!host || host.startsWith("[") || !host.includes(".")) return false;
  if (/^\d+\.\d+\.\d+\.\d+$/.test(host)) return !/^(127|10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(host);
  return !/\.(local|localhost)$/.test(host);
}

export function orderModels(models) {
  const place = (id) => (/base/i.test(id) ? -1 : TRIED.findIndex((p) => p.test(id)));
  return models.map((id) => ({ id, place: place(id) })).sort((a, b) => (a.place < 0 ? 9 : a.place) - (b.place < 0 ? 9 : b.place))
    .map((m) => ({ id: m.id, tried: m.place >= 0 }));
}

export function readNumber(text) {
  const t = text.trim().replace(/−/g, "-").replace(/^([^.,]*),([^.,]*)$/, "$1.$2");
  return /^[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?$/i.test(t) ? Number(t) : NaN;
}

// What a question asks of a sound or a solid, and the words that ask for it.
const MEASURES = {
  audio: [
    ["strongest_frequency", /frecuencia|frequency|\bpitch\b/],
    ["wavelength_in_air", /longitud de onda|wavelength/],
  ],
  solid: [
    ["mass", /\bmasa\b|\bpesa|\bpeso\b|gramos|\bmass\b|weigh|\bgrams\b/],
    ["volume", /volumen|volume|\bcm3\b|cm³/],
    ["size_xyz", /tamaño|qué medidas|how big|what size/],
  ],
};
const BEATS = /pulsaciones|batidos?\b|batimiento|\bbeats?\b/;
const IN_NOTES = /por minuto|per minute|\bbpm\b/;
// What passes by has a pitch that changes, so its strongest one answers nothing.
const PASSES = /doppler|siren|ambulanc/;

/** The measure that the question asks for: [name, value, unit]. Nothing, when it asks for another thing. */
export function askedMeasure(question, pack, items) {
  const low = question.toLowerCase();
  const all = new Map(items);
  const first = (x) => x.match(/^(.*\d\)?) (\D+)$/);
  if (pack === "audio") {
    const hertz = [all.get("strongest_frequency"), ...(all.get("other_frequencies")?.split(", ") || [])].map(parseFloat);
    const beats = Math.round(Math.abs(hertz[0] - hertz[1]) * 10) / 10;
    if (BEATS.test(low) && !IN_NOTES.test(low)) return hertz.length === 2 && beats > 0 && beats <= 30 ? ["beats", String(beats), ""] : null;
    if (PASSES.test(low)) return null;
  }
  const name = MEASURES[pack]?.find(([key, words]) => all.has(key) && words.test(low))?.[0];
  const found = name && first(all.get(name));
  return found ? [name, found[1], found[2]] : null;
}
