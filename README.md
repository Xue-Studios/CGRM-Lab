<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="icons/cgrm-lab-dark.svg" />
    <img src="icons/cgrm-lab.svg" alt="CGRM-Lab" width="72" height="72" />
  </picture>
</p>

# CGRM-Lab: try CGRM with your own model

A desktop app where your model writes a short command, and CGRM does the exact work: fits, units, uncertainties, plots, 3D pieces and sounds.

![Period squared against the length of a pendulum, with its fitted line and residuals](https://raw.githubusercontent.com/Xue-Studios/CGRM-Canvas/main/figure/examples/pendulum-wide.svg)

*Seven lengths and seven periods, pasted in the question. The model writes only the law, `T = 2*pi*sqrt(L/g)`. CGRM fits the line, solves the law for g with its uncertainty and draws the plot. It is the first example on the start screen.*

**[Download CGRM-Lab for Windows](https://github.com/Xue-Studios/CGRM-Lab/releases/latest/download/CGRM-Lab.exe)** | **[What is new](https://github.com/Xue-Studios/CGRM-Lab/releases/latest)** | [Apache License 2.0](LICENSE)

This is the CGRM to open and use. [CGRM](https://github.com/Xue-Studios/CGRM) is the engine inside, for agents and other programs.

---

## Start

1. **Download** `CGRM-Lab.exe` and open it. It is one file, with nothing to unpack or install.
2. **The first time**, Windows may say that it protected your PC, because the program isn't signed yet. Press **More info** and then **Run anyway**.
3. **Your model.** Lab looks for the ones on your computer. If there are several, you press the one to use, and Lab checks that it answers. If there is none, it tells you what to install, and a button downloads a good one of 4.0 GB.

Then press one of the eight examples. There are two ways, and Lab chooses without asking the model:

- **Measurements, fits, plots, pieces and sounds.** The model writes one short command and CGRM gives the result. A curve whose formula is in your question needs no model. A button asks for an explanation.
- **Everything else.** The model answers alone, as it does anywhere. The sheet says so, and a button has CGRM check it.

You need Windows 10 or 11, and about 8 GB of memory for the model. With no model, you can still calculate: type `=` and an expression.

<details>
<summary><strong>If something doesn't go as it says here</strong></summary>

- **No model answers.** Open the program that runs it, such as Ollama, and start its server there. Lab looks again by itself. For a server with another address, use **Settings**.
- **You want a model of the cloud.** In **Settings**, press Gemini, OpenRouter, OpenAI or OpenCode Zen, paste your own key and open the list. Your questions then go to that company, which may charge you. Each server keeps its own key, and if you keep it on your computer it is text that can be read, in `config.json`.
- **The list has models that you don't want.** **Take off** hides one in Lab and deletes nothing.
- **A model is in the list and doesn't answer.** Some programs list models that are not running, or that are in the cloud. Start yours in that program, or press another one.
- **The model thinks for minutes.** Lab asks it to go straight to the answer, and some programs ignore that. Turn its reasoning off in the program where you have it, if it lets you.
- **The model forgets the start of a long sheet.** Ollama keeps 4,096 tokens on most computers. Raise **Context length** in the settings of Ollama, or start a new sheet.
- **You opened it from inside a ZIP.** It works, and your sheets are kept, but that folder gets deleted. Lab offers to save the program in another place.
- **Another app has to use CGRM.** In **Settings**, start the address for other apps, and put it where that app asks for an OpenAI address.

Your sheets and settings are in `%APPDATA%\cgrm-lab`, on your computer.

</details>

It works with any server that speaks the OpenAI API: Ollama, LM Studio, Jan, Atomic Chat, `llama.cpp`, vLLM, Gemini, OpenRouter, OpenAI and others. The window is in English or Spanish, and needs no internet with a local model.

---

## What you can do with it

| Task | What the app does |
| :--- | :--- |
| **Work with measurements** | Reads the table of your question by itself. The model writes the law as a book has it, and CGRM fits it, solves it and gives the result with its uncertainty and its plot. Also means, medians, deviations and tests. |
| **Check an answer** | With a button. CGRM works it out apart, and the sheet says **checked**, **it doesn't match** or **not checked**. If it doesn't match, the sheet shows both, because either of the two can be wrong. It also says how many of its numbers match a calculation, a constant or the conversation, and names the ones that don't. When a formula looks wrong, such as a pendulum's g that its own line contradicts, it asks the model again and, if the doubt stays, says so in the result. |
| **Change it** | A new number, premise or formula recalculates the sheet without the model, and marks what the explanation got out of date. |
| **Test an argument** | Says whether a conclusion follows from its premises, with the case that breaks it. Also puzzles, rules, routes and small programs, with [CGRM-Logic](https://github.com/Xue-Studios/CGRM-Logic). |
| **Hear a sound** | Makes it from notes or a formula with [CGRM-Audio](https://github.com/Xue-Studios/CGRM-Audio), plays it and measures its frequencies. |
| **Build a piece** | Makes it from its measures with [CGRM-3D](https://github.com/Xue-Studios/CGRM-3D), weighs it, says whether its parts collide and saves the STL to print. |
| **Ask about a drawing** | Measures the shapes and colors of a picture with [CGRM-Inverse](https://github.com/Xue-Studios/CGRM-Inverse), for a model that only reads text. With a photo it is only a rough reading, and says so. |
| **Calculate without the model** | Type `=` and an expression, such as `= 2*pi*sqrt(1.45/g_0)`. It knows the names of the open sheet. |
| **Draw a plot** | Takes every number from the engine, refuses units that don't match, and exports to SVG. |
| **Compare** | Asks the same question with and without CGRM, side by side, with the tokens of each. |
| **Use CGRM in another app** | Starts a local proxy at `127.0.0.1:8765/v1` for any other chat client. |

**What it can't tell you.** CGRM checks numbers, units and the statements that the model wrote for it. It doesn't check that those statements say what you asked, so the sheet shows them for you to read. It doesn't prove theorems of algebra or calculus: it can try an equality on many values, which finds a mistake but proves nothing.

---

## Build and run

You need Rust and the WebView of your system, which Windows 10 and 11 already have. There is no `npm` step.

```bash
cargo test
cargo build --release
./target/release/cgrm-lab   # target\release\cgrm-lab.exe on Windows
```

Every pull request builds the Windows app and opens it twice: as somebody new, from inside a ZIP and with no model, and as somebody who works with it. The run keeps `CGRM-Lab.exe` and pictures of its window (`screenshots`). Set `STATIC_VCRUNTIME=true` to build a program that runs on any PC, as those runs do.

---

## More detail

<details>
<summary><strong>1. Which rules a calculation follows</strong></summary>

- The model writes short commands and the engine runs them. Shell commands and `eval()` are blocked, and the app writes only your settings, your sheets and the files that you export. It downloads a model only with your button. **Settings** lists the limits.
- `CGRM-Sci` has the units, the CODATA 2022 constants, the 118 elements, error propagation, `solve` and `integrate`. `CGRM-Canvas` has the drawings, `CGRM-Logic` the true/false statements, `CGRM-Audio` the sounds, `CGRM-3D` the solids, and `CGRM-Inverse` reads pictures.
- Each of these backpacks can be off. Lab reads the question and offers the model only the operations that it may need, so a small model keeps its memory for the question. If a command is wrong, the model gets the error and its right form. If it works but doesn't look like the question, such as a tube with no hole or a unit converted twice, Lab asks the model again.
- Each reply says whether CGRM was used, skipped or cut off, with the tokens of every round.

</details>

<details>
<summary><strong>2. Pictures written as formulas</strong></summary>

A frontier model wrote these three scenes as formulas, with no image model. The renderer in [`src/canvas_dsl.rs`](src/canvas_dsl.rs) draws them at 1920×1080.

| RC Low-Pass Filter + Exact `τ = 0.47 s` Curve (`1,556 BPE tok` · `677.6 ms`) |
| :---: |
| ![RC Low-Pass Filter 1080p](https://raw.githubusercontent.com/Xue-Studios/CGRM-Canvas/main/assets/level2_rc_circuit_1080p.png) |

| Solar System + Kepler 3rd Law (`1,029 BPE tok` · `499.8 ms`) | Procedural `fbm` Mountain & Ocean Horizon (`924 BPE tok` · `602.3 ms`) |
| :---: | :---: |
| ![Solar System Kepler 1080p](https://raw.githubusercontent.com/Xue-Studios/CGRM-Canvas/main/assets/level2_solar_kepler_1080p.png) | ![Procedural fbm Horizon 1080p](https://raw.githubusercontent.com/Xue-Studios/CGRM-Canvas/main/assets/level2_procedural_fbm_1080p.png) |

| Scene (`1920×1080`) | Compiler | Shader DSL (`Qwen2.5 BPE`) | Full `<cgrm>` JSON (incl. `labels` + `Sci`) | CPU `1080p` Time | Compression vs `1080p` / `4K` | `SHA-256` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **1. RC Filter + `τ = 0.47 s`** | AGY (Frontier LLM) | `1,043 tok` (`1,519 B`) | **`1,556 tok`** (`2,538 B`) | `677.6 ms` | `2,451×` / `9,804×` | `016e14ddf24bbd3a` |
| **2. Solar System + Kepler** | AGY (Frontier LLM) | `730 tok` (`1,010 B`) | **`1,029 tok`** (`1,591 B`) | `499.8 ms` | `3,910×` / `15,640×` | `d98d80412e32e01f` |
| **3. Procedural `fbm` Horizon** | AGY (Frontier LLM) | `810 tok` (`1,190 B`) | **`924 tok`** (`1,426 B`) | `602.3 ms` | `4,362×` / `17,450×` | `1f645fc0ac2fbf1e` |

[CGRM-Sci-LoRA](https://github.com/Xue-Studios/CGRM-Sci-LoRA) trains small models to write these commands.

</details>

<details>
<summary><strong>3. Repository layout</strong></summary>

| Module | What it does |
| :--- | :--- |
| `src/backpack.rs` | What a backpack is to Lab: its operations, a short guide, and an answer in one common view. Runs each command in its own thread, with limits |
| `src/logic_pack.rs` | CGRM-Logic as a backpack. Start here to connect another one |
| `src/audio_pack.rs`, `src/solid_pack.rs` & `src/picture_pack.rs` | CGRM-Audio, CGRM-3D and CGRM-Inverse as backpacks |
| `src/media.rs` | The sounds, pictures and files of the open sheets, made again from the commands and never stored |
| `src/coprocessor.rs` & `src/sci_module.rs` | The list of modules, which ones a question needs, and the calculation and drawing modules |
| `src/table.rs`, `src/curve.rs`, `src/formulas.rs` & `src/law.rs` | The short way of measurements and curves: reads the data and the formula of a question, tells the model what to write, and solves the law for what the line gives |
| `src/orchestrator.rs` | The conversation with the model: commands, results, corrections and explanation, and the comparison with and without CGRM |
| `src/commands.rs` | Reads the commands that a model wrote, and mends the brackets that small models miss |
| `src/sheet.rs` | Runs the stored commands of a sheet again when it is opened or edited |
| `src/numbers.rs` & `src/check.rs` | Finds the numbers of a reply, in either decimal style and any SI unit, and compares them with the results |
| `src/figure.rs` & `src/canvas_dsl.rs` | Data plots in SVG, and pictures written as formulas |
| `src/llm_client.rs` | Client of the OpenAI API, with streaming, models that reason, and cancel |
| `src/local_models.rs` | Finds the models of this computer, and downloads one with Ollama |
| `src/proxy_bridge.rs` | The local proxy, only on `127.0.0.1` |
| `src/storage.rs` | Settings and sheets, in JSON on your computer |
| `ui/` | The window, in plain HTML, CSS and JavaScript |
| `tests/window.mjs` & `tests/first.mjs` | Open the real app on Windows and work with it, with a scripted model |
| `src/live.rs` & `tests/live.json` | Questions for a real model, with the words and engines of the app. Start your model and run `CGRM_LIVE_URL=http://127.0.0.1:8080/v1 cargo test --release -- --ignored --nocapture real_model` |

The older `egui` version (`v0.1.0`) is on the branch [`legacy/egui`](https://github.com/Xue-Studios/CGRM-Lab/tree/legacy/egui).

</details>

---

## License

[Apache License 2.0](LICENSE), with a [notice](NOTICE). Versions 0.1.0 and 0.2.0 were published under the MIT License, and stay under it.

The periods of the plot are from Manop et al. (2025), [Research Square preprint rs-5981143](https://doi.org/10.21203/rs.3.rs-5981143/v1), table 3, CC BY 4.0. The fonts and KaTeX have [their own licenses](licenses/).
