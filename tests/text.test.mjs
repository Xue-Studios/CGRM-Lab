import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { engineText, modelError, setLanguage, stepText } from "../ui/i18n.js";
import { askedMeasure, blocks, inline, isCloud, markNumbers, orderModels, originOf, plain, quantity, readNumber, resultLines, unitText } from "../ui/text.js";

const sources = (text) => inline(text).filter((t) => t.number).map((t) => [t.number, t.source]);

test("each number of the text is painted by its source", () => {
  const reply = "# Case 9.71\nx2 = 2 and g = 9.71 m/s², 1.0 % less than 9.81.";
  const marks = [["2", "skipped"], ["9.71", "engine"], ["1.0", "model"], ["9.81", "question"]];
  const marked = markNumbers(reply, marks);
  assert.equal(plain(marked), reply);
  assert.equal(marked.split("\n")[0], "# Case 9.71");
  assert.deepEqual(sources(marked.split("\n")[1]), [["9.71", "engine"], ["1.0", "model"], ["9.81", "question"]]);
});

test("a number that the engine no longer gives is out of date", () => {
  const marked = markNumbers("It is 37.5 m, or 5 %.", [["37.5", "model"], ["5", "model"]], [["37.5", "engine"], ["5", "model"]]);
  assert.deepEqual(sources(marked), [["37.5", "stale"], ["5", "model"]]);
});

test("marks don't break bold, code or formulas", () => {
  const reply = "**g = 9.71** and `x = 9.71` and \\(g = 9.71\\)";
  const parts = inline(markNumbers(reply, [["9.71", "engine"], ["9.71", "engine"], ["9.71", "engine"]]));
  assert.deepEqual(parts[0].bold[1], { number: "9.71", source: "engine" });
  assert.equal(parts[2].code, "x = 9.71");
  assert.equal(parts[4].math, "g = 9.71");
});

test("money is not a formula", () => {
  assert.deepEqual(inline("from $5 to $10"), [{ text: "from $5 to $10" }]);
  assert.equal(inline("the angle $\\theta$ grows")[1].math, "\\theta");
});

test("a reply is read into blocks", () => {
  const reply = "### Steps\nOne\nparagraph.\n\\[\nT^2 = L\n\\]\n1. First\n2. Second\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n```text\nVin --- R\n```";
  assert.deepEqual(blocks(reply), [
    { h: "Steps" },
    { p: "One paragraph." },
    { math: "T^2 = L" },
    { ol: ["First", "Second"], start: 1 },
    { ul: ["a", "b"] },
    { table: { head: ["x", "y"], rows: [["1", "2"]] } },
    { code: "Vin --- R", lang: "text" },
  ]);
  assert.equal(blocks("\\[ a = b \\]")[0].math, "a = b");
});

test("quantities have the digits that their uncertainty allows", () => {
  assert.deepEqual(quantity({ value: 9.7068, err_rss: 0.1386, unit: "m/s^2" }), ["9.71 ± 0.14", "m/s²"]);
  assert.deepEqual(quantity({ value: 0.47, unit: "s" }), ["0.47", "s"]);
  assert.deepEqual(quantity({ value: true }), ["true", ""]);
  assert.equal(quantity({ value: 6.02214076e23, unit: "1" })[0], "6.02214 × 10²³");
  assert.equal(unitText("kg*m^2/s^-1"), "kg·m²/s⁻¹");
  assert.deepEqual(resultLines({ kind: "scalar", bound_vars: { d: { value: 60, unit: "m" } } }), [{ name: "d", text: "60", unit: "m" }]);
  assert.equal(resultLines({ kind: "list", value: [1, 2], unit: "s", n: 2 })[0].text, "1, 2");
});

test("numbers are read as people type them", () => {
  assert.equal(readNumber("1,5"), 1.5);
  assert.equal(readNumber(" −2e-3 "), -0.002);
  assert.ok(Number.isNaN(readNumber("1.5 m")) && Number.isNaN(readNumber("")));
});

test("what an engine says is told in Spanish, with its numbers", () => {
  setLanguage("es");
  const said = {
    "Track 'main': the formula divides by zero in 3 of 44100 samples, and a made-up value was used there.": "Pista «main»: la fórmula divide por cero en 3 de 44100 muestras, y ahí se puso un valor inventado.",
    "harmonic 2 of the note of 261.6 Hz": "el armónico 2 de la nota de 261.6 Hz",
    "Colors go from 0 to 1, and this program goes up to 220.000. All above 1 is drawn as 1.": "Los colores van de 0 a 1 y este dibujo llega a 220.000: lo que pasa de 1 se pinta como 1.",
    "'subtract' removes nothing with its piece 2 ('cylinder', centred at 48.0, 0.0, 0.0): it does not reach the 'box'. Check its translate and size.": "Un corte no quita nada: su pieza 2 (cylinder, con el centro en 48.0, 0.0, 0.0) no llega a la pieza. Mira su sitio y su tamaño.",
    "Something new.": "Something new.",
  };
  for (const [english, spanish] of Object.entries(said)) assert.equal(engineText(english), spanish);
  setLanguage("en");
  assert.equal(engineText("harmonic 2 of the note of 261.6 Hz"), "harmonic 2 of the note of 261.6 Hz");
});

test("every warning of a drawing has its Spanish words", () => {
  setLanguage("es");
  const source = readFileSync(new URL("../src/canvas_dsl.rs", import.meta.url), "utf8");
  const warnings = source.slice(source.indexOf("fn warnings_of"), source.indexOf("pub fn render_canvas_with_labels"));
  const texts = [...warnings.matchAll(/out\.push\((?:format!\()?"([^"]+)"/g)].map((m) => m[1].replace("#{:02X}{:02X}{:02X}", "#0A0B0C").replace(/\{[^}]*\}/g, "12"));
  assert.equal(texts.length, 10);
  for (const text of texts) {
    const real = text.replace("in 12 of the picture", "in 12% of the picture");
    assert.notEqual(engineText(real), real, real);
  }
  setLanguage("en");
});

test("a margin that isn't exact comes with its range", () => {
  const bent = resultLines({ kind: "scalar", value: 0, err_rss: 0.3533, err_max: null, unit: "m^2", nonlinear: { mean: 0.25, interval_95: [0.0002, 1.2555] } })[0];
  assert.equal(bent.text, "0.00 ± 0.35");
  assert.deepEqual(bent.bends, { range: ["0.0002", "1.26"], mean: "0.25" });
  const wild = resultLines({ kind: "scalar", value: 1, err_rss: 0.33, unit: "1", nonlinear: { interval_95: [0.63, 2.4] } })[0];
  assert.equal(wild.bends.mean, null);
  assert.ok(!("bends" in resultLines({ kind: "scalar", value: 1, err_rss: 0.1 })[0]));
});

test("models that were tried go first, and the others keep their order", () => {
  const list = ["b/x", "qwen2.5-coder:7b-base", "qwen3:4b", "a/y", "qwen2.5-coder:7b", "qwen3.5:4b", "qwen3.5-9b-generic-gpu"];
  assert.deepEqual(orderModels(list).map((m) => m.id), ["qwen3.5-9b-generic-gpu", "qwen3.5:4b", "qwen2.5-coder:7b", "qwen3:4b", "b/x", "qwen2.5-coder:7b-base", "a/y"]);
  assert.deepEqual(orderModels(list).filter((m) => m.tried).length, 4);
});

test("an address says whether the questions leave the house", () => {
  for (const near of ["http://127.0.0.1:11434/v1", "localhost:1234", "http://192.168.1.20:8080", "http://my-pc:8080/v1", "http://[::1]:8080", "http://nas.local/v1", ""]) assert.equal(isCloud(near), false, near);
  for (const far of ["https://openrouter.ai/api/v1", "generativelanguage.googleapis.com/v1beta/openai", "http://8.8.8.8:8080", "https://localhost.example.com"]) assert.equal(isCloud(far), true, far);
  assert.equal(originOf("OpenRouter.ai/api/v1"), "https://openrouter.ai");
  assert.equal(originOf("localhost:11434"), originOf("http://localhost:11434/v1/"));
});

test("what a server answers is told in plain words", () => {
  const url = "http://127.0.0.1:1337/v1/chat/completions";
  const jan = `HTTP 404 from ${url}: {"error":{"code":"model_not_found","message":"No running session found for model ''","param":"model","type":"invalid_request_error"}}`;
  const cases = [
    [jan, /no está en marcha/],
    [`HTTP 404 from ${url}: {"error":{"message":"model \\"a\\" not found, try pulling it first"}}`, /no está en marcha/],
    [`HTTP 401 from ${url}: {"error":{"message":"Invalid API key"}}`, /clave de API/],
    [`HTTP 400 from ${url}: [{"error":{"code":400,"message":"Please pass a valid API key","status":"INVALID_ARGUMENT"}}]`, /clave de API/],
    [`HTTP 429 from ${url}: {"error":{"message":"Rate limit"}}`, /límite\. Rate limit$/],
    [`HTTP 400 from ${url}: {"error":{"message":"the request exceeds the available context size"}}`, /demasiado larga/],
    [`HTTP 502 from ${url}: <html>Bad gateway</html>`, /^127\.0\.0\.1:1337 contestó con el error 502\.$/],
    [`Network error calling ${url}: ${url}: Connection Failed: Connect error: refused`, /Nada contesta en 127\.0\.0\.1:1337/],
    [`Network error calling ${url}: timed out reading response`, /más de dos minutos/],
    ["No model is chosen.", /elige un modelo/],
  ];
  setLanguage("es");
  for (const [text, plainWords] of cases) {
    assert.match(modelError(text), plainWords, text);
    assert.doesNotMatch(modelError(text), /[{}]|HTTP|undefined/);
  }
  setLanguage("en");
  assert.match(modelError(jan), /isn't running/);
  assert.equal(modelError("The comparison stopped."), "The comparison stopped.");
});

test("the steps of a sheet are told in Spanish", () => {
  setLanguage("es");
  const steps = {
    "Backpacks for this question: sci, canvas": "Mochilas para esta pregunta: cálculo, gráficas y dibujos",
    "Round 1 of 3: the model writes its commands": "Ronda 1 de 3: el modelo escribe sus órdenes",
    "The law that the model wrote: T = 2*pi*sqrt(L/g)": "La ley que escribió el modelo: T = 2*pi*sqrt(L/g)",
    "Finished · Direct response (no <cgrm> commands emitted).": "El modelo no escribió ninguna orden",
    'No command made the plot, with "op":"figure", so Lab asks the model for it': "Faltaba la gráfica, así que Lab se lo pidió al modelo",
    "No command made the 3D solid, so Lab asks the model for it": "Faltaba la pieza, así que Lab se lo pidió al modelo",
    "CGRM logic answered: follows": "CGRM contestó en lógica: Se deduce",
    "CGRM solid answered: solid": null,
    "3 of 4 numbers in the answer come from the engine or the conversation. Not found: 1.0 %.": "3 de 4 números de la respuesta salen del motor o de la conversación. No encontrados: 1.0 %.",
  };
  for (const [step, words] of Object.entries(steps)) if (words) assert.equal(stepText(step), words);
  // Every step that Lab writes, as it is in the source
  const source = ["orchestrator", "check"].map((f) => readFileSync(new URL(`../src/${f}.rs`, import.meta.url), "utf8").split("#[cfg(test)]\nmod tests")[0]).join("\n");
  const starts = ["Backpacks for", "Round {", "The model ", "The check ", "CGRM gives", "CGRM could", "CGRM is off", "The question needs", "The commands could not", "Lab corrected", "Lab mended", "Lab doubts", "No command made", "The engine refused", "CGRM-Canvas drew", "CGRM-Sci calc", "CGRM {id}", "CGRM read"];
  const code = source.split("\n").filter((l) => !/^\s*\/\//.test(l)).join("\n");
  const written = [...code.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => m[1].replaceAll('\\"', '"')).filter((x) => starts.some((s) => x.startsWith(s)) && !["The model wrote no explanation.", "The model wrote this command again."].includes(x));
  assert.ok(written.length >= 17, `${written.length} steps`);
  for (const step of written) {
    const real = step.replace("{kind} in", "figure in").replace(/\{[^}]*\}/g, "3");
    assert.notEqual(stepText(real), real, real);
  }
  setLanguage("en");
  assert.equal(stepText("CGRM logic answered: follows"), "CGRM logic answered: follows");
});

test("the large number is the one that the question asks for", () => {
  const forks = [["duration", "4 s"], ["strongest_frequency", "440 Hz"], ["other_frequencies", "444 Hz"], ["wavelength_in_air", "0.7795 m"]];
  assert.deepEqual(askedMeasure("Dos diapasones de 440 Hz y 444 Hz. ¿Cuántas pulsaciones por segundo oiré?", "audio", forks), ["beats", "4", ""]);
  assert.deepEqual(askedMeasure("¿Cuál es la frecuencia más fuerte?", "audio", forks), ["strongest_frequency", "440", "Hz"]);
  assert.equal(askedMeasure("Haz el sonido de dos diapasones de 440 Hz y 444 Hz", "audio", forks), null);
  assert.equal(askedMeasure("How many beats per second do I hear?", "audio", forks.slice(0, 2)), null, "with one frequency there are none");
  assert.equal(askedMeasure("Play it at 90 beats per minute", "audio", forks), null);
  assert.equal(askedMeasure("An ambulance passes by. What frequency do I hear?", "audio", forks), null);
  const plate = [["mass", "186.2 g"], ["volume", "50.29 cm³"], ["size_xyz", "44 × 48 × 44 mm"]];
  assert.deepEqual(askedMeasure("How much does it weigh?", "solid", plate), ["mass", "186.2", "g"]);
  assert.deepEqual(askedMeasure("¿Qué volumen tiene?", "solid", plate), ["volume", "50.29", "cm³"]);
  assert.equal(askedMeasure("Haz una taza en 3D", "solid", plate), null);
});
