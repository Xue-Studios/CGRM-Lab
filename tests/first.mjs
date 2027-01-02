// The first time of a person: the program opened from inside a ZIP, with no model on the computer.
//   node tests/first.mjs path/to/CGRM-Lab.exe folder-for-screenshots
import assert from "node:assert/strict";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { drive, open, pause } from "./driver.mjs";

const [exe, shots] = process.argv.slice(2).map((p) => resolve(p));
mkdirSync(shots, { recursive: true });

// Ollama as it answers: first with no model, then downloading one, then with it.
let models = null;
const asked = [];
const ollama = createServer((req, res) => {
  asked.push(req.url);
  if (req.url === "/") return res.end("Ollama is running");
  if (req.url === "/v1/models") return res.end(JSON.stringify({ object: "list", data: models }));
  if (req.url === "/api/tags") return res.end(JSON.stringify({ models: (models || []).map((m) => ({ name: m.id })) }));
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", async () => {
    if (req.url === "/api/pull") {
      const { model } = JSON.parse(body);
      const line = (o) => res.write(JSON.stringify(o) + "\n");
      line({ status: "pulling manifest" });
      for (let i = 0; i <= 20; i++) {
        line({ status: "pulling 60e05f210007", digest: "sha256:60e05f210007", total: 4e9, completed: i * 2e8 });
        await pause(200);
        if (res.destroyed) return;
      }
      line({ status: "verifying sha256 digest" });
      models = [{ id: model }];
      line({ status: "success" });
      return res.end();
    }
    const { messages } = JSON.parse(body);
    const text = messages[0].role === "system" ? '<cgrm>[{"op":"entails","premises":["rains -> wet","wet"],"conclusion":"rains"}]</cgrm>' : "No. The street can be wet for another reason.";
    res.setHeader("Content-Type", "text/event-stream");
    res.end(`data: ${JSON.stringify({ choices: [{ delta: { content: text } }] })}\n\ndata: [DONE]\n\n`);
  });
});

// A program that lists a hundred models, those of the cloud among them, and answers only with the one that is running.
let listed = [];
const running = "qwen3.5-9b-generic-gpu";
const sent = [];
let thinks = 0; // how many times it only thinks, until it runs out of space, whatever Lab asks
const room = [];
const catalogue = createServer((req, res) => {
  res.setHeader("Content-Type", "application/json");
  if (req.url === "/v1/models") return res.end(JSON.stringify({ object: "list", data: listed.map((id) => ({ id, object: "model", owned_by: id === "vendor/last-model" ? "remote" : "somebody" })) }));
  let body = "";
  req.on("data", (d) => (body += d));
  req.on("end", () => {
    if (req.url !== "/v1/chat/completions") return res.writeHead(404).end("{}");
    const { model, messages, stream, max_tokens } = JSON.parse(body);
    sent.push(model);
    room.push(max_tokens);
    if (model !== running) {
      const error = { code: "model_not_found", message: `No running session found for model '${model}'`, param: "model", type: "invalid_request_error" };
      return res.writeHead(404).end(JSON.stringify({ error }));
    }
    if (!stream) return res.end(JSON.stringify({ choices: [{ message: { content: "ok" } }] }));
    res.setHeader("Content-Type", "text/event-stream");
    const line = (choice) => res.write(`data: ${JSON.stringify({ choices: [choice] })}\n\n`);
    if (thinks) {
      thinks--;
      line({ delta: { reasoning_content: "The user says that it rains. ".repeat(40) + "So I need the command entails." } });
      line({ delta: {}, finish_reason: "length" });
      return res.end("data: [DONE]\n\n");
    }
    const text = messages[0].role === "system" ? '<cgrm>[{"op":"entails","premises":["rains -> wet","wet"],"conclusion":"rains"}]</cgrm>' : "No. The street can be wet for another reason.";
    line({ delta: { content: text }, finish_reason: "stop" });
    res.end("data: [DONE]\n\n");
  });
});

// WinRAR puts a program in a folder like this one, and deletes it when WinRAR closes.
const unpacked = mkdtempSync(join(tmpdir(), "Rar$EXa"));
const program = join(unpacked, basename(exe));
copyFileSync(exe, program);
const home = mkdtempSync(join(tmpdir(), "home-"));
const ended = (app) => new Promise((done) => (app.exitCode === null ? app.once("exit", done) : done()));

const broken = [];
let app = open(program, home);
try {
  let { evaluate, until, look, click, type, problems } = await drive(shots, broken);
  const page = () => evaluate("document.querySelector('#main').innerText");

  await until("what to do without a model", "document.querySelector('#setup')?.innerText.includes('Lab needs a model')");
  assert.match(await page(), /Save this program first/, "Lab says that this folder gets deleted");
  await look("20-first-time");
  const speak = (language) => evaluate(`(() => { const l = document.querySelector('#language'); l.value = '${language}'; l.dispatchEvent(new Event('change')); })()`);
  await speak("es");
  await until("the same in Spanish", "document.querySelector('#setup').innerText.includes('Lab necesita un modelo')");
  console.log(await evaluate("document.querySelector('#setup').innerText"));
  await look("20-first-time-spanish");
  await speak("en");
  await click("#setup button", "Calculate something");
  await until("a calculation with no model", "document.querySelector('.own')?.innerText.includes('10⁻¹⁴')");
  console.log(await evaluate("document.querySelector('.own').innerText"));
  await click("#new", "New sheet");

  // The person installs Ollama, and comes back
  await new Promise((done) => ollama.listen(11434, "127.0.0.1", done));
  await until("the offer of a model", "document.querySelector('#setup')?.innerText.includes('One download is left')");
  await look("21-offer");
  assert.ok(!asked.includes("/api/pull"), "nothing is downloaded without the button");
  await click("#setup button", "Download it");
  await until("how far it is", "/[1-9][\\d.]* of 4\\.0 GB/.test(document.querySelector('#progressText')?.textContent)");
  await look("22-download");
  await until("the model", "document.querySelector('#model').className === 'online' && document.querySelector('#modelText').textContent === 'qwen3.5:4b'");
  assert.doesNotMatch(await page(), /Lab needs a model|One download|Downloading/);

  await click(".example", "Did it rain?");
  await until("the answer of the model", "!document.querySelector('#live') && !!document.querySelector('#main .check button')");
  await click("#main .check button", "Have CGRM check it");
  await until("the answer", "document.querySelector('#main .result')?.innerText.includes(\"It doesn't follow\") && !document.querySelector('#live')");
  assert.deepEqual(problems, []);

  // The person closes everything, and the folder goes away
  app.kill();
  await ended(app);
  for (let i = 0; i < 20 && existsSync(unpacked); i++) {
    try {
      rmSync(unpacked, { recursive: true });
    } catch {
      await pause(500);
    }
  }
  assert.ok(!existsSync(unpacked));
  console.log(`Kept: ${readdirSync(join(home, "cgrm-lab"))}`);
  assert.equal(JSON.parse(readFileSync(join(home, "cgrm-lab", "config.json"), "utf8")).endpoint.model, "qwen3.5:4b");
  await pause(2000);

  app = open(exe, home);
  ({ evaluate, until, look, click, problems } = await drive(shots, broken));
  await until("the sheet of before", "[...document.querySelectorAll('#sheets .open')].some((e) => e.innerText.includes('street'))");
  await until("the same model", "document.querySelector('#model').className === 'online'");
  assert.doesNotMatch(await page(), /Save this program first/, "this copy is in a place of its own");
  assert.deepEqual(problems, []);
  app.kill();
  await ended(app);
  await new Promise((done) => (ollama.close(done), ollama.closeAllConnections()));
  await pause(2000);

  // Another person, with one model in a program on another port, and nothing saved
  const answered = "document.querySelector('#main .result')?.innerText.includes(\"It doesn't follow\") && !document.querySelector('#live')";
  const online = `document.querySelector('#model').className === 'online' && document.querySelector('#modelText').textContent === '${running}'`;
  listed = ["text-embedding-3-small", running];
  await new Promise((done) => catalogue.listen(1337, "127.0.0.1", done));
  app = open(exe, mkdtempSync(join(tmpdir(), "home-")));
  ({ evaluate, until, look, click, problems } = await drive(shots, broken));
  await until("the only model", online);
  await click(".example", "Did it rain?");
  await until("the answer of the model", "!document.querySelector('#live') && !!document.querySelector('#main .check button')");
  await click("#main .check button", "Have CGRM check it");
  await until("the answer of the only model", answered);
  assert.deepEqual([...new Set(sent)], [running], "the question goes to the model that the window shows");
  assert.deepEqual(problems, []);
  app.kill();
  await ended(app);
  await pause(2000);

  // And another one, with a hundred and three
  listed = [...Array.from({ length: 101 }, (_, i) => `vendor-${i}/some-model-${i}`), running, "vendor/last-model"];
  sent.length = 0;
  const third = mkdtempSync(join(tmpdir(), "home-"));
  app = open(exe, third);
  ({ evaluate, until, look, click, type, problems } = await drive(shots, broken));
  await until("the choice", "document.querySelector('#setup')?.innerText.includes('Choose your model')");
  assert.equal(await evaluate("document.querySelector('#modelText').textContent"), "Choose a model", "no name that nobody chose");
  assert.match(await page(), /103 models/);
  assert.equal(await evaluate("document.querySelector('.models .choose').innerText.split('\\n')[0]"), running, "a model that was tried goes first");
  await look("23-choose");
  await click(".example", "Did it rain?");
  await until("what is missing", "document.querySelector('#notice').innerText.includes('Choose a model first')");
  assert.deepEqual(sent, [], "nothing is asked without a model");
  assert.match(await evaluate("document.querySelector('#question').value"), /it rains/, "the question is not lost");

  await type("#setup input[type=search]", "last");
  assert.equal(await evaluate("document.querySelectorAll('.models .choose').length"), 1);
  await click(".models .choose", "vendor/last-model");
  await until("that it isn't running", "document.querySelector('#setup .no')?.innerText.includes(\"it isn't running\")");
  assert.doesNotMatch(await evaluate("document.body.innerText"), /model_not_found|HTTP|\{/, "no code for the person to read");
  await look("24-not-running");
  await type("#setup input[type=search]", "");
  await click(".models .choose", running);
  await until("the model that runs", online);
  assert.equal(JSON.parse(readFileSync(join(third, "cgrm-lab", "config.json"), "utf8")).endpoint.model, running);
  await click("#ask", "Ask");
  await until("the answer of the model", "!document.querySelector('#live') && !!document.querySelector('#main .check button')");
  await click("#main .check button", "Have CGRM check it");
  await until("the answer", answered);
  assert.deepEqual(sent.slice(0, 2), ["vendor/last-model", running]);

  // A model that thinks until it runs out of space, for somebody who reads Spanish
  const clipboard = () => spawnSync("powershell", ["-NoProfile", "-Command", "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Raw"], { encoding: "utf8" }).stdout.replaceAll("\r\n", "\n").trim();
  const copied = async (button) => {
    await click("#main button", button);
    await until(`that it was copied: ${button}`, "[...document.querySelectorAll('#main button')].some((b) => b.textContent === 'Copiado')");
    await pause(2200); // the button says again what it does
    return clipboard();
  };
  const rain = "Si llueve, la calle se moja. La calle está mojada. ¿Se deduce que llovió?";
  await speak("es");
  const sheets = "document.querySelectorAll('#sheets .open').length";
  for (const [times, done] of [[4, "document.querySelector('#main .note')?.innerText.includes('gastó todo su espacio en pensar')"], [1, "document.querySelector('#main .text')?.innerText.includes('another reason')"]]) {
    thinks = times;
    room.length = 0;
    const before = await evaluate(sheets);
    await click("#new", "Hoja nueva");
    await until("the start", "document.querySelector('.example')");
    await type("#question", rain);
    await click("#ask", "Preguntar");
    await until("the end of the thinking", `${done} && !document.querySelector('#live') && ${sheets} > ${before}`);
    if (times === 1) {
      await click("#main .check button", "Que CGRM lo compruebe");
      await until("the check", "!document.querySelector('#live') && document.querySelector('#main .result')?.innerText.includes('No se deduce')");
    }
    assert.ok(room.every((n) => n >= 1500) && room.length === (times === 4 ? 2 : 3), `${room}`);
    await evaluate("document.querySelectorAll('#main details').forEach((d) => (d.open = true))");
    const steps = await evaluate("[...document.querySelectorAll('.log li')].map((l) => l.innerText)");
    assert.ok(steps.length >= (times === 4 ? 2 : 3) && steps.every((s) => !/\b(the|model|round|question|backpacks?)\b/i.test(s)), steps.join("\n"));
    assert.match(steps.join("\n"), /se quedó sin espacio mientras pensaba/);
    assert.doesNotMatch(await page(), /no necesitó ninguna mochila/);
    assert.match(await copied("Copiar el razonamiento"), /^The user says that it rains\.[^]*the command entails\./);
    const whole = await copied("Copiar la hoja");
    assert.ok(whole.startsWith(rain), whole);
    if (times === 1) {
      assert.equal(await copied("Copiar la respuesta"), "No. The street can be wet for another reason.");
      assert.match(await copied("Copiar las órdenes"), /^\{.*"op":"entails".*\}\n/);
      assert.match(whole, /No se deduce[^]*another reason/);
    }
    await look(times === 4 ? "27-only-thought" : "28-second-chance");
  }
  await speak("en");

  // The model stops while the person works
  await evaluate("document.querySelector('#openSettings').click()");
  const names = "[...document.querySelectorAll('#modelList .choose')].map((b) => b.firstChild.textContent)";
  const isOpen = "!document.querySelector('#modelList').hidden";
  assert.equal(await evaluate(isOpen), false, "the list waits until the person opens it");
  await click("#showModels", "Show the models");
  await until("the list in the settings", `${names}.length === 103`);
  await look("25-settings-models");
  assert.match(await evaluate("[...document.querySelectorAll('#modelList .row')].find((r) => r.innerText.includes('last-model')).innerText"), /in the cloud/, "the server says so");
  assert.equal(await evaluate("[...document.querySelectorAll('#modelList .row')].filter((r) => /in the cloud|on your computer/.test(r.innerText)).length"), 1, "and nothing is said of the others");

  // One that the person takes off the list, which stays in the server
  await evaluate("[...document.querySelectorAll('#modelList .row')].find((r) => r.innerText.includes('last-model')).querySelector('.link').click()");
  await until("the list without it", `${names}.length === 102 && ${isOpen}`);
  assert.deepEqual(JSON.parse(readFileSync(join(third, "cgrm-lab", "config.json"), "utf8")).hidden, { "http://127.0.0.1:1337": ["vendor/last-model"] });
  assert.match(await evaluate("document.querySelector('#modelList').innerText"), /You took one model off this list\. Nothing was deleted/);
  await look("29-taken-off");
  await click("#modelList .link", "Show them again");
  await until("all of them again", `${names}.length === 103`);

  // A press outside closes it, and so does choosing one
  await evaluate("document.querySelector('#temperature').click()");
  assert.equal(await evaluate(isOpen), false);
  await click("#showModels", "Show the models");
  await click("#modelList .choose", "vendor-7/some-model-7");
  assert.equal(await evaluate(isOpen), false, "choosing closes the list");
  assert.equal(await evaluate("document.querySelector('#modelName').value"), "vendor-7/some-model-7");

  // A server in the cloud, which never gets the key of another one
  await type("#key", "a-key-of-this-server");
  await click("#servers button", "Gemini");
  assert.equal(await evaluate("document.querySelector('#key').value"), "");
  assert.equal(await evaluate("document.querySelector('#modelName').value"), "");
  assert.match(await evaluate("document.querySelector('#cloudNote').innerText"), /go to generativelanguage\.googleapis\.com, which may charge you/);
  await until("what Gemini needs", "document.querySelector('#modelList').innerText.includes('needs your API key')");
  await look("30-gemini");
  await click("#servers button", "Atomic Chat");
  await until("the models of before", `${names}.length === 103`);
  assert.equal(await evaluate("document.querySelector('#key').value"), "a-key-of-this-server");
  assert.ok(await evaluate("document.querySelector('#cloudNote').hidden"));
  await type("#key", "");

  // An address that is written loads its list by itself. One that answers late never takes the place of the one of now.
  const write = (url) => evaluate(`(() => { const a = document.querySelector("#address"); a.value = ${JSON.stringify(url)}; a.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  const slow = createServer((_, res) => setTimeout(() => res.end(JSON.stringify({ data: [{ id: "late-model" }] })), 1500));
  await new Promise((done) => slow.listen(8099, "127.0.0.1", done));
  await write("http://127.0.0.1:8099/v1");
  await until("that it is looking", "document.querySelector('#modelList').innerText.includes('Asking which models there are')");
  await click("#servers button", "Atomic Chat");
  await until("the models of now", `${names}.length === 103`);
  await pause(2500);
  assert.equal(await evaluate(`${names}.length`), 103, "the late list doesn't replace it");
  await write("http://127.0.0.1:8099/v1");
  await until("the late model, when it is its turn", `${names}.join() === "late-model"`);
  slow.close();
  slow.closeAllConnections();
  await write("http://127.0.0.1:8098/v1");
  await until("why there is none", "document.querySelector('#modelList').innerText.includes('Nothing answers at 127.0.0.1:8098')");
  await click("#servers button", "Atomic Chat");
  await until("the models again", `${names}.length === 103`);
  await click("#modelList .choose", "vendor-7/some-model-7");
  await click("#test", "Test");
  await until("the test of that model", "document.querySelector('#testResult').innerText.includes(\"it isn't running\")");
  await click("#saveModel", "Save");
  await pause(500);
  await type("#question", "Does it follow that it rained?");
  await click("#ask", "Ask");
  await until("the way out", "!document.querySelector('#notice').hidden && document.querySelector('#notice').innerText.includes('Choose another model')");
  console.log(await evaluate("document.querySelector('#notice').innerText"));
  assert.match(await evaluate("document.querySelector('#question').value"), /Does it follow/);
  await look("26-error");
  await click("#notice button", "Choose another model");
  assert.ok(await evaluate("document.querySelector('#settings').open"));
  assert.deepEqual(problems, []);
  assert.deepEqual(broken, [], "something looks broken");
  console.log("The first time works.");
} finally {
  if (broken.length) console.log(`Looks broken:\n${broken.join("\n")}`);
  app.kill();
  ollama.close();
  catalogue.close();
}
