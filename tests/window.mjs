// Opens the real app on Windows, answers it as a model would, and looks at what the window shows.
//   node tests/window.mjs path/to/cgrm-lab.exe folder-for-screenshots
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { drive, open, pause } from "./driver.mjs";

const [exe, shots] = process.argv.slice(2).map((p) => resolve(p));

// What a model writes for each question: the commands, and then the explanation.
const SCRIPT = [
  {
    about: "pendulum",
    formulas: "T = 2*pi*sqrt(L/g)",
    reply: `For small swings the period follows
\\[ T = 2\\pi\\sqrt{\\frac{L}{g}} \\quad\\Rightarrow\\quad T^2 = \\frac{4\\pi^2}{g}\\,L \\]
so the slope of the line gives gravity.

1. Square each period.
2. Fit a line to T² against L.
3. Divide 4π² by the slope.

The result is **g = 9.71 ± 0.14 m/s²**, which is 1.0 % below the standard 9.81 m/s².`,
  },
  {
    about: "rains",
    commands: [{ op: "entails", premises: ["rains -> wet", "wet"], conclusion: "rains" }],
    reply: "The argument is not valid. The rain is enough to wet the street, but it isn't the only way: someone may have cleaned it.\n\n- **What is given:** if it rains, the street gets wet.\n- **What is missing:** that nothing else wets it.",
  },
  {
    about: "talks",
    commands: [
      {
        op: "csp",
        variables: Object.fromEntries(["Math", "Design", "Physics", "Audio", "Rust"].map((v) => [v, [1, 2, 3, 4, 5]])),
        all_different: [["Math", "Design", "Physics", "Audio", "Rust"]],
        constraints: ["Math == 1", "Physics + 1 == Audio", "Rust > Audio", "Design == 2"],
      },
    ],
    reply: "Yes, there is only one order: Math, Design, Physics, Audio and Rust.",
  },
  {
    about: "filter",
    formulas: "R = 4.7 kohm; C = 100 uF; tau = R*C; curve(1 - exp(-t/tau), t, 0, 5*tau)",
    reply: "The time constant is \\(\\tau = RC\\) = **0.47 s**. After five of them, 2.35 s, the filter is full.",
  },
];

// It goes first, because its question speaks of a pendulum too.
SCRIPT.unshift(
  {
    // The formula of another law, which a model copied from an example. It has the right unit.
    about: "seven strings",
    formulas: "g = 2/f_slope",
    reply: "The slope gives **g = 0.492 m/s²**.",
  }
);
SCRIPT.push(
  {
    // g_0 is a constant of CGRM, and the plot showed it beside the calculated gravity.
    about: "three strings",
    formulas: "L = [0.4, 0.7, 1] m; f = fit_line(L, T**2); g_0 = 4*pi**2/f_slope",
    reply: "The slope gives the gravity: **g = 9.8 m/s²**.",
  },
  { about: "Huygens", commands: [], reply: "He was a Dutch scientist who made the first good clock with a pendulum, in 1656." },
  {
    // Word by word, as a model on a slow computer, and with formulas.
    about: "slowly",
    commands: [],
    slow: true,
    reply: Array.from({ length: 14 }, (_, i) => `Paragraph ${i + 1}. A pendulum keeps its time because \\(T = 2\\pi\\sqrt{L/g}\\) has no mass in it, and a small swing takes as long as a smaller one.`).join("\n\n"),
  },
  {
    // What a small model wrote after a sheet with a sound. Nothing had run.
    about: "symphony",
    commands: [],
    reply: 'The symphony was processed as a "sound" (verdict), with 440 Hz and 0.772 m. {"ok": true, "verdict": "symphony"}',
  },
  {
    about: "forks",
    commands: [{ op: "audio", title: "Two forks", duration_s: 4, math_code: "s = 0.4*sin(tau*440*t) + 0.4*sin(tau*444*t); l = s; r = s" }],
    reply: "You will hear **4 beats per second**, the difference between 444 Hz and 440 Hz. The two waves add up when they go together and cancel when they don't.",
  },
  {
    about: "plate",
    commands: [
      {
        op: "solid",
        title: "Plate with holes",
        material: "aluminum_6061",
        root: {
          op: "subtract",
          children: [
            { op: "box", size: [60, 8, 40] },
            { op: "cylinder", radius: 5, height: 20 },
            ...[[25, 15], [25, -15], [-25, 15], [-25, -15]].map(([x, z]) => ({ op: "cylinder", radius: 2, height: 20, translate: [x, 0, z] })),
          ],
        },
      },
    ],
    reply: "It weighs about **49 g**. The five holes go through it, so what they take out is their area by the 8 mm of thickness.",
  },
  {
    about: "tile",
    commands: [{ op: "assert", s: "x", r: "v", o: 0, err: 0.5, unit: "mm" }, { op: "eval", code: "x**2" }],
    reply: "The square of the gap is **0.00 mm²**, and its margin is not an exact one.",
  },
  {
    // An answer that is on the screen while CGRM checks it, and that doesn't match.
    about: "crate",
    commands: [{ op: "assert", s: "m", r: "v", o: 12, unit: "kg" }, { op: "assert", s: "n", r: "v", o: 6 }, { op: "eval", code: "total = n*m" }],
    wait: 4000,
    reply: "Six bags are **90 kg**.",
    second: "They are **72 kg**. I added the bags wrong before.",
  },
  { about: "lighthouse", commands: [], wait: 60000, reply: "It is about **40 m** tall." },
  { about: "disc", commands: [], reply: "There is one red disc in the center of a white ground." }
);

const requests = [];
const model = createServer((req, res) => {
  if (req.url.endsWith("/models")) {
    res.setHeader("Content-Type", "application/json");
    return res.end(JSON.stringify({ data: [{ id: "scripted-model" }] }));
  }
  if (req.method === "GET") return res.writeHead(404).end("{}");
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    const { messages } = JSON.parse(body);
    requests.push(messages);
    const own = ["CGRM ran nothing", "Nobody has checked", "To check that answer", "Here you don't answer"]; // what Lab says by itself
    const asked = messages.findLast((m) => m.role === "user" && (!m.content.includes("<res>") || m.content.includes("CGRM already calculated it")) && !m.content.includes("Write all the formulas again") && !own.some((x) => m.content.startsWith(x)))?.content || "";
    const script = SCRIPT.find((s) => asked.includes(s.about));
    const last = messages.at(-1).content;
    const alone = messages[0].role !== "system" && !last.includes("<res>") && !last.includes("<picture>");
    const text = last.includes("I changed the data")
      ? "With the new data the slope is different, so g changes too."
      : last.startsWith("To check that answer")
        ? script.second
      : alone
        ? script?.reply ?? "I think it is about 0.5 s."
        : last.includes("CGRM already calculated it")
          ? script.reply
        : script.formulas
          ? `<cgrm>${script.formulas}</cgrm>`
        : last.includes("<res>") || last.includes("write the answer now") || !script.commands.length
          ? script.reply
          : `<cgrm>${JSON.stringify(script.commands)}</cgrm>`;
    res.setHeader("Content-Type", "text/event-stream");
    const say = (content) => res.write(`data: ${JSON.stringify({ choices: [{ delta: { content } }] })}\n\n`);
    const usage = { prompt_tokens: 700, completion_tokens: 200, total_tokens: 900 };
    const end = () => res.end(`data: ${JSON.stringify({ choices: [], usage })}\n\ndata: [DONE]\n\n`);
    if (!alone && script.wait && !last.startsWith("To check")) return setTimeout(() => (say(text), end()), script.wait);
    if (!script?.slow) return say(text), end();
    const words = text.split(/(?<= )/);
    const more = setInterval(() => (words.length ? say(words.splice(0, 4).join("")) : (clearInterval(more), end())), 60);
  });
});
await new Promise((done) => model.listen(0, "127.0.0.1", done));

const home = mkdtempSync(join(tmpdir(), "cgrm-lab-"));
mkdirSync(join(home, "cgrm-lab"));
mkdirSync(shots, { recursive: true });
writeFileSync(
  join(home, "cgrm-lab", "config.json"),
  JSON.stringify({
    endpoint: { base_url: `http://127.0.0.1:${model.address().port}/v1`, api_key: "", model: "scripted-model", temperature: 0 },
    remember_api_key: false,
    toggles: { sci: true, canvas: true, mode: "Auto" },
    proxy_port: 8765,
  })
);
const app = open(exe, home);

const broken = []; // what looks wrong in each picture
try {
  const { evaluate, until, shot, look, click, type, wheel, press, problems } = await drive(shots, broken);
  const sheet = () => evaluate("document.querySelector('#main').innerText");
  const answered = (what) => until(what, "!document.querySelector('#live') && !!document.querySelector('#main .result')");

  await until("the examples", "document.querySelectorAll('.example').length === 8");
  await until("the connection", "document.querySelector('#model').className === 'online'");
  await evaluate("document.fonts.ready.then(() => 1)");
  assert.ok(await evaluate("document.fonts.check('16px \"Host Grotesk\"') && document.fonts.check('16px \"GFS Neohellenic\"')"), "the fonts are in the app");
  await look("1-start");

  // What the model answered alone, which CGRM checks when the person asks for it
  const said = (what) => until(what, "!document.querySelector('#live') && !!document.querySelector('#main > .sheet:last-child .text .katex, #main > .sheet:last-child .text p')");
  const check = async (what) => {
    assert.equal(requests.at(-1)[0].role, "user", "a model alone gets nothing of Lab");
    assert.equal(await evaluate("document.querySelectorAll('#main > .sheet:last-child .result').length"), 0, "nothing looks checked");
    await click("#main > .sheet:last-child .check button", "Have CGRM check it");
    await until(what, "!document.querySelector('#live') && !!document.querySelector('#main > .sheet:last-child .result')");
  };

  // Measurements with a plot: the model writes one formula, and nothing else is asked
  await click(".example", "Gravity");
  await answered("the answer");
  await until("the plot", "document.querySelector('.picture img')?.naturalWidth > 0");
  let text = await sheet();
  assert.match(text, /9\.7\d ± 0\.14\s*m\/s²/, "the engine's result");
  assert.match(text, /CGRM solved it with the law that the model wrote: T = .*With another law/);
  assert.equal(requests.length, 1);
  assert.ok(requests[0].length === 2 && requests[0][0].content.length < 2400, `the guide has ${requests[0][0].content.length} letters`);
  await look("2-formula");
  await click("#main .text button, #main .col button", "Ask the model to explain it");
  await until("the explanation", "!document.querySelector('#live') && document.querySelector('.text')?.innerText.includes('so the slope')");
  text = await sheet();
  assert.match(text, /3 of 4 numbers match CGRM/, "the check of the text");
  assert.match(text, /on its own: 1\.0 %/);
  assert.doesNotMatch(text, /in doubt/, "a right g is not doubted");
  assert.equal(await evaluate("document.querySelectorAll('.data tbody tr').length"), 7, "the data of the question");
  assert.ok(await evaluate("!!document.querySelector('.formula .katex')"), "the formula");
  await look("2-answer");

  // A changed number is calculated again without the model
  const before = requests.length;
  const picture = await evaluate("document.querySelector('.picture img').src");
  await type("input[aria-label='T, row 7']", "2,10");
  await until("the new result", "document.querySelector('.n-stale')");
  await until("the new plot", `document.querySelector('.picture img').src !== ${JSON.stringify(picture)}`);
  assert.doesNotMatch(await evaluate("document.querySelector('.result').innerText"), /9\.7/);
  assert.match(await sheet(), /out of date/);
  assert.equal(requests.length, before, "the model isn't asked");
  await look("3-changed");
  await click(".check button", "rewrite");
  await until("the new explanation", "document.querySelector('.text')?.innerText.includes('With the new data')");
  assert.match(requests.at(-1).at(-1).content, /2\.1\b/, "the model gets the new data");
  await click(".tools button", "original");
  await until("the original data", "document.querySelector(\"input[aria-label='T, row 7']\").value === '1.97'");
  assert.match(await sheet(), /so the slope of the line gives gravity/, "the first explanation comes back too");

  // A calculation of the person, with the names of the sheet
  await type("#question", "= g/2");
  await click("#ask", "Ask");
  await until("the calculation", "document.querySelector('.own')");
  assert.match(await evaluate("document.querySelector('.own').innerText"), /4\.8\d+ ± 0\.07\d* m\/s²/);

  // A question that writes its own curve needs no model
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  const asked = requests.length;
  await type("#question", "Plot y = x**3 - 6*x + 1 for x from -3 to 3. How low does it get at its local minimum?");
  await click("#ask", "Ask");
  await answered("the lowest point");
  await until("the curve", "document.querySelector('.picture img')?.naturalWidth > 0");
  text = await sheet();
  assert.match(await evaluate("document.querySelector('.result').innerText"), /-4\.65\d/);
  assert.match(text, /CGRM used the formula of your question, y = x\*\*3 - 6\*x \+ 1, and no model/);
  assert.equal(requests.length, asked, "the model isn't asked");
  await look("20-curve");

  // An argument
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await click(".example", "Did it rain?");
  await said("the answer of the model alone");
  await look("4-alone");
  await check("the verdict");
  text = await sheet();
  assert.match(text, /It doesn't follow/);
  assert.match(text, /The case that breaks it/);
  const guide = requests.at(-1)[0].content;
  assert.ok(guide.includes("entails") && !guide.includes("fit_line") && guide.length < 2600, `the model is told only about this backpack, in ${guide.length} letters`);
  await look("4-argument");
  await type(".step textarea, .step input", "rains <-> wet");
  await until("the new verdict", "document.querySelector('.result').innerText.includes('It follows')");
  assert.match(await sheet(), /out of date/, "the explanation speaks of the other verdict");
  await shot("5-argument-changed");
  await click(".tools button", "original");
  await until("the first verdict", "document.querySelector('.result').innerText.includes(\"It doesn't follow\")");
  assert.doesNotMatch(await sheet(), /out of date/);

  // A puzzle
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await click(".example", "Five talks");
  await said("the answer about the talks");
  await check("the order");
  assert.match(await sheet(), /There is only one solution/);
  await look("6-puzzle");

  // A sound, which plays and is made again with other numbers
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await click(".example", "Two tuning forks");
  await answered("the sound");
  await until("the player", "document.querySelector('audio')?.duration > 3.9 && document.querySelector('.picture img')?.naturalWidth > 0");
  text = await sheet();
  assert.match(await evaluate("document.querySelector('.result').innerText"), /^4\s+Beats per second\. It is the difference/, "what was asked, and not the strongest frequency");
  assert.match(text, /44[04][\d.]* Hz/);
  await look("10-sound");
  await type(".step input[inputmode=decimal]", "2");
  await until("the shorter sound", "document.querySelector('audio')?.duration < 2.1");

  // A solid, with its weight
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await click(".example", "A plate to machine");
  await answered("the piece");
  await until("the views", "document.querySelector('.picture img')?.naturalWidth > 0");
  text = await sheet();
  assert.match(text, /Mass\. Measured on its exact shape/);
  assert.match(text, /The model only wrote the command/);
  const grams = async () => Number((await sheet()).match(/Mass\s+([\d.]+) g/)[1]);
  const heavy = await grams();
  const expected = (60 * 40 - Math.PI * (25 + 4 * 4)) * 8 * 2.7e-3;
  assert.ok(Math.abs(heavy / expected - 1) < 0.002, `${heavy} g, and the formula says ${expected}`);
  await look("11-solid");
  await type(".step.short input", "30");
  await until("the lighter piece", `Number(document.querySelector('#main').innerText.match(/Mass\\s+([\\d.]+) g/)?.[1]) < ${heavy * 0.6}`);

  // A picture that comes with the question
  await click("#new", "New sheet");
  await evaluate(`(async () => {
    const canvas = new OffscreenCanvas(300, 200);
    const c = canvas.getContext("2d");
    c.fillStyle = "#fff"; c.fillRect(0, 0, 300, 200);
    c.fillStyle = "#c4311d"; c.beginPath(); c.arc(150, 100, 60, 0, 7); c.fill();
    const files = new DataTransfer();
    files.items.add(new File([await canvas.convertToBlob({ type: "image/png" })], "disc.png", { type: "image/png" }));
    const input = document.querySelector("#file");
    input.files = files.files;
    input.dispatchEvent(new Event("change"));
  })()`);
  await until("the picture", "!document.querySelector('#picture').hidden");
  await type("#question", "What is in this picture of a disc?");
  await look("12-picture-added");
  await click("#ask", "Ask");
  await answered("the reading of the picture");
  assert.match(await sheet(), /The drawing was measured|Only a rough reading/);
  assert.match(await sheet(), /Circle/);
  assert.match(requests.at(-1).at(-1).content, /<picture>.*circle_disc/s, "the model gets the reading");
  await look("13-picture");

  // A margin that is not exact, because the formula bends inside it
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await type("#question", "A tile is out of place by x = 0 +/- 0.5 mm. Calculate the square of x.");
  await click("#ask", "Ask");
  await said("the square of the model");
  await check("the square");
  assert.match(await evaluate("document.querySelector('.result').innerText"), /±[^]*The margin is approximate[^]*95 % of the cases/);
  await look("14-approximate");

  // A g with the right unit that its own line contradicts
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await type("#question", "A pendulum with seven strings: L = 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1 m and T = 1.2, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97 s, each +/- 0.01 s. Fit a line to T**2 against L and find g.");
  await click("#ask", "Ask");
  await answered("the doubtful g");
  assert.ok(requests.some((m) => /Write only the law that joins L and T/.test(m.at(-1).content)), "the model is asked again");
  assert.match(await evaluate("document.querySelector('.result.unknown').innerText"), /^0\.49\d* ± [^]*g is in doubt\. With the slope of your line/);
  await look("15-doubt");

  // One gravity on the sheet, and not the constant too
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await type("#question", "I timed three strings of 0.4, 0.7 and 1 m: T = 1.27, 1.68, 2.01 s, each +/- 0.01 s. Fit T**2 against L, find g and plot the line.");
  await click("#ask", "Ask");
  await answered("the named gravity");
  await until("its plot", "document.querySelector('.picture img')?.naturalWidth > 0");
  assert.match(await evaluate("document.querySelector('.result').innerText"), /^9\.\d* ± [^]*\bg, calculated by CGRM/);
  const told = await evaluate("document.querySelector('.picture img').alt");
  console.log("RECORD plot", told);
  assert.doesNotMatch(told, /9\.80?[67]/);

  // A question of only words in the same sheet keeps its left edge
  await type("#question", "And who was Huygens?");
  await click("#ask", "Ask");
  await until("the answer in words", "!document.querySelector('#live') && document.querySelectorAll('#main > .sheet').length === 2");
  await look("16-mixed");

  // A long sheet and a slow answer: only the sheet moves, to the new text, and never against the person
  const now = () => evaluate(`(() => {
    const main = document.querySelector("#main"), page = document.scrollingElement, last = main.lastElementChild.getBoundingClientRect(), top = main.getBoundingClientRect().top;
    return { top: main.scrollTop, left: main.scrollHeight - main.scrollTop - main.clientHeight, page: page.scrollTop + page.scrollHeight - innerHeight, last: Math.round(last.top - top), bar: Math.round(innerHeight - document.querySelector("#form").getBoundingClientRect().bottom), live: !!document.querySelector("#live") };
  })()`);
  const still = (x) => assert.ok(x.page === 0 && x.bar === 0, `the page moved: ${JSON.stringify(x)}`);
  const write = async (words) => {
    await type("#question", words);
    await click("#ask", "Ask");
    await until("the first words", "document.querySelector('#live .writing')?.innerText.length > 200");
  };
  await write("Tell me slowly about old clocks.");
  for (let i = 0; i < 4; i++) {
    const x = await now();
    still(x);
    assert.ok(x.live && x.left < 60, `the new words are in sight: ${JSON.stringify(x)}`);
    await pause(250);
  }
  await wheel(-900);
  await pause(400);
  await press();
  await pause(100);
  const reading = await now();
  still(reading);
  await pause(900);
  const later = await now();
  assert.ok(reading.left > 300 && Math.abs(later.top - reading.top) < 3 && later.live, `whoever reads above stays there: ${JSON.stringify([reading, later])}`);
  await until("the end of it", "!document.querySelector('#live')");
  await pause(900);
  const after = await now();
  still(after);
  assert.ok(Math.abs(after.top - reading.top) < 30, `and also when the answer ends: ${JSON.stringify([reading, after])}`);
  await write("Once more, slowly, please.");
  await until("the end of the second", "!document.querySelector('#live')");
  await pause(900);
  const done = await now();
  still(done);
  assert.ok(Math.abs(done.last - 26) < 4 || (done.left < 2 && done.last >= 0), `the answer starts at the top: ${JSON.stringify(done)}`);
  await look("17-long");

  // A result of CGRM that nobody calculated
  await type("#question", "Can you play a symphony of his?");
  await click("#ask", "Ask");
  await until("the warning", "!document.querySelector('#live') && document.querySelector('#main > .sheet:last-child .result')?.innerText.includes(\"CGRM didn't do this\")");
  assert.ok(requests.at(-1).at(-1).content.includes("CGRM ran nothing for this question"), "the model is asked again");
  assert.match(await evaluate("document.querySelector('#main > .sheet:last-child .check').innerText"), /^CGRM calculated nothing in this answer\. These numbers are the model's/);
  await look("18-invented");

  // An answer that the person reads while CGRM checks it, and that doesn't match
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await type("#question", "A crate holds 6 bags of 12 kg. How much do they weigh in all?");
  await click("#ask", "Ask");
  await said("the answer of the crate");
  await click("#main .check button", "Have CGRM check it");
  await until("the answer while it is checked", "document.querySelector('#live .text')?.innerText.includes('90 kg') && document.querySelector('#live .stage')");
  assert.equal(await evaluate("document.querySelectorAll('#main > .sheet').length"), 1, "the answer stays in its place while it is checked");
  assert.match(await evaluate("document.querySelector('#live .check').innerText"), /nothing in it is confirmed yet/);
  await look("19-checking");
  await answered("the difference");
  assert.match(await evaluate("document.querySelector('.result').innerText"), /^It doesn't match\s+CGRM gets this: 72 kg\.[^]*the model changed its answer/);
  assert.match(await evaluate("document.querySelector('.text').innerText"), /^They are 72 kg/);
  assert.match(await sheet(), /The first answer of the model/);
  await look("19-differs");

  // A check that the person skips leaves the answer, and says that nobody checked it
  await type("#question", "A lighthouse has 200 steps of 20 cm. How tall is it?");
  await click("#ask", "Ask");
  await until("the answer of the lighthouse", "!document.querySelector('#live') && document.querySelectorAll('#main > .sheet').length === 2");
  const sent = requests.length;
  await click("#main > .sheet:last-child .check button", "Have CGRM check it");
  for (let i = 0; requests.length === sent && i < 150; i++) await pause(100);
  await until("the way to skip it", "document.querySelector('#ask').textContent === 'Skip the check'");
  await click("#ask", "Skip the check");
  await until("the answer alone", "!document.querySelector('#live') && document.querySelectorAll('#main > .sheet').length === 2");
  assert.match(await evaluate("document.querySelector('#main > .sheet:last-child .result').innerText"), /^Not checked/);
  assert.match(await evaluate("document.querySelector('#main > .sheet:last-child .text').innerText"), /40 m/);
  await look("19-skipped");

  // With and without CGRM
  await click("#new", "New sheet");
  await until("the examples again", "document.querySelector('.example')");
  await type("#question", "A filter has R = 4.7 kohm and C = 100 uF. Calculate its time constant and plot its charge, 1 - exp(-t/tau), for five of them.");
  await click("#compare", "Compare");
  await answered("the comparison");
  text = await sheet();
  assert.match(text, /Without CGRM/);
  assert.match(text, /0\.47\s*s/);
  await look("7-comparison");

  // The list, a sheet of before, and the settings
  assert.equal(await evaluate("document.querySelectorAll('#sheets li').length"), 12);
  await click("#sheets .open", "I timed one swing");
  await until("the first sheet", "document.querySelector('.own')");
  await evaluate("document.querySelector('#openSettings').click()");
  assert.ok(await evaluate("document.querySelector('#pack-logic').checked"));
  await evaluate("document.querySelector('#licenses').open = true");
  await until("the licenses", "/Apache License[^]*SIL OPEN FONT LICENSE/i.test(document.querySelector('#licensesText').textContent)");
  await look("8-settings");
  await evaluate("document.querySelector('#pack-logic').click()");
  await pause(300);
  assert.equal(JSON.parse(readFileSync(join(home, "cgrm-lab", "config.json"), "utf8")).toggles.packs.logic, false);
  await evaluate("(() => { const l = document.querySelector('#language'); l.value = 'es'; l.dispatchEvent(new Event('change')); document.querySelector('#closeSettings').click(); })()");
  await until("the window in Spanish", "document.querySelector('.check')?.innerText.includes('El razonamiento es del modelo')");
  await look("9-spanish");

  // What the engines answered, as text in the log, to draw the same sheets in a page for whoever can't open the app.
  // For a sound and a solid it uses two examples of the engines, whose pictures are in their repositories.
  const SHOWN = [
    { op: "audio", title: "ACOUSTIC BEATS (440+444HZ) & FOURIER HARMONIC SERIES", duration_s: 8, reverb: 0.08, tracks: [{ name: "waves", gain: 0.95, math_code: "g_beat = smoothstep(0.0, 0.15, t) * (1.0 - smoothstep(3.75, 4.0, t)); b_sig = 0.45 * (sin(tau * 440.0 * t) + sin(tau * 444.0 * t)); u = max(0.0, t - 4.0); g_f = smoothstep(3.95, 4.1, t) * (1.0 - smoothstep(7.75, 8.0, t)); h1 = sin(tau * 220.0 * t); h2 = 0.65 * sin(tau * 440.0 * t) * smoothstep(0.45, 0.6, u); h3 = 0.50 * sin(tau * 660.0 * t) * smoothstep(1.0, 1.15, u); h4 = 0.40 * sin(tau * 880.0 * t) * smoothstep(1.55, 1.7, u); h5 = 0.32 * sin(tau * 1100.0 * t) * smoothstep(2.1, 2.25, u); h6 = 0.25 * sin(tau * 1320.0 * t) * smoothstep(2.65, 2.8, u); h7 = 0.20 * sin(tau * 1540.0 * t) * smoothstep(3.15, 3.3, u); f_sig = 0.42 * (h1 + h2 + h3 + h4 + h5 + h6 + h7); l = g_beat * b_sig + g_f * f_sig; r = g_beat * (0.45 * (sin(tau * 440.0 * t) + sin(tau * 444.0 * t + 0.15))) + g_f * f_sig" }] },
    {
      op: "solid",
      title: "BI-MATERIAL HOUSING + SHAFT CLEARANCE ASSEMBLY",
      parts: [
        { name: "housing", material: "aluminum_6061", root: { op: "subtract", children: [{ op: "box", size: [44, 24, 44], round: 2, color: "#38BDF8" }, { op: "cylinder", radius: 8.5, height: 34, color: "#0EA5E9" }] } },
        { name: "shaft", material: "steel_304", root: { op: "cylinder", radius: 8, height: 48, round: 0.8, translate: [0, 6, 0], color: "#F59E0B" } },
      ],
    },
  ];
  const record = await evaluate(`(async () => {
    const { invoke } = window.__TAURI__.core;
    const { version, sessions, examples, backpacks } = await invoke("get_bootstrap");
    const sheets = {}, figures = [];
    for (const s of sessions) {
      sheets[s.id] = await Promise.all(s.turns.map((_, turnIndex) => invoke("open_turn_cmd", { sessionId: s.id, turnIndex })));
      for (const { figure } of sheets[s.id].filter((x) => x.figure)) {
        for (const width of [340, 460, 560]) figures.push({ width, ...(await invoke("render_figure_cmd", { payload: figure, width })) });
      }
    }
    const at = { sessionId: sessions.find((s) => s.turns.length).id, turnIndex: 0 };
    const shown = [];
    for (const command of ${JSON.stringify(SHOWN)}) shown.push(await invoke("edit_turn_cmd", { ...at, commands: [command] }));
    await invoke("edit_turn_cmd", { ...at, commands: null });
    return JSON.stringify({ version, sessions, examples, backpacks, sheets, figures, shown });
  })()`);
  for (let i = 0; i < record.length; i += 4000) console.log(`RECORD ${record.slice(i, i + 4000)}`);

  const { shown } = JSON.parse(record);
  assert.ok(shown.every((s) => s.results[0].ok), JSON.stringify(shown.map((s) => s.results)));
  assert.equal(shown[1].views[0].table.rows[0][2], "clearance", "the shaft fits in its hole");

  assert.ok(requests.every((messages) => messages.every((m) => !m.content.includes("<svg"))), "the model doesn't get the drawing");
  assert.deepEqual(problems, []);
  assert.deepEqual(broken, [], "something looks broken");
  console.log("The window works.\n" + (await sheet()));
} finally {
  if (broken.length) console.log(`Looks broken:\n${broken.join("\n")}`);
  app.kill();
  model.close();
}
