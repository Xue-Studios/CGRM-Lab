//! Multi-round CGRM backpack orchestrator and parallel A/B Compare runner.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use cgrm::proxy::extract_cgrm_blocks;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::backpack::Doubt;
use crate::canvas_dsl::{CanvasLabel, CanvasRender};
use crate::check::{agree, check_reply, claims_cgrm, describe, takes_it, Agreement};
use crate::commands;
use crate::coprocessor::{asks_for_plot, asks_for_plot_of, ModuleRegistry, ModuleToggles, RoutingMode, TurnContext};
use crate::curve::{self, Curve, Point};
use crate::formulas::{self, Asks, Said};
use crate::law;
use crate::llm_client::{chat_completion_stream_ex, goes_round, ChatMsg, CompletionResult, EndpointConfig, Limits, TokenUsage};
use crate::numbers::{scan, NumberCheck};
use crate::sci_module::by_hand;
use crate::table::{columns, same_kind, Column};

const MAX_TOOL_ROUNDS: usize = 3;
// The thinking of a model counts in its tokens. Half of these were not enough for one that can't stop thinking.
/// Commands are short, so they need no thinking, and a long text is a model that repeats itself.
const COMMANDS: Limits = Limits { max_tokens: 6144, max_visible: 8000, no_thinking: true };
/// A few formulas. A model that writes more than this is calculating by itself.
const FORMULAS: Limits = Limits { max_tokens: 4096, max_visible: 2000, no_thinking: true };
/// Which of two results reads the question right.
const REVISION: Limits = Limits { max_tokens: 1500, max_visible: 4000, no_thinking: true };
/// The engine already did the work.
const EXPLANATION: Limits = Limits { max_tokens: 6144, max_visible: 12000, no_thinking: true };
/// With no engine behind it. Qwen3.5 thought for minutes before it told who wrote a symphony.
const ALONE: Limits = Limits { max_tokens: 8192, max_visible: 20000, no_thinking: true };
/// How much of its own thinking a model gets back when it ran out of space.
const NOTES: usize = 3000;
/// At zero, a model repeats its mistake word for word.
const RETRY_TEMPERATURE: f32 = 0.5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnStatus {
    CgrmUsed(Vec<String>),
    PassiveBypassed,
    OffUnassisted,
    CompilerTruncated(String),
    /// The model had the backpacks and answered without them.
    NotUsed,
    /// The model spent all its space on thinking, twice.
    OnlyThought,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    pub round: usize,
    pub raw_block: String,
    /// The command that each result answers. Empty in sessions saved before 0.3.
    #[serde(default)]
    pub commands: Vec<Value>,
    pub results: Vec<Value>,
    pub kernel_ms: f64,
}

/// A figure and the payload that draws it again at any width.
#[derive(Debug, Clone)]
pub struct FigureOutcome {
    pub payload: Value,
    pub svg: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct TurnOutcome {
    pub reply: String,
    pub status: TurnStatus,
    pub usage: TokenUsage,
    pub llm_ms: f64,
    pub kernel_ms: f64,
    pub canvas_ms: f64,
    pub rounds: usize,
    pub trace: Vec<TraceStep>,
    /// The last calculation of the engine, without the values that it was given.
    pub verified_math: Option<Value>,
    /// Where the numbers of the reply come from. `None` when the engine wasn't used.
    pub number_check: Option<NumberCheck>,
    /// What the model said before CGRM ran, when it answered first.
    pub answered: Option<Answered>,
    pub figure: Option<FigureOutcome>,
    pub canvas_code: Option<String>,
    pub canvas_labels: Vec<CanvasLabel>,
    pub canvas_render: Option<CanvasRender>,
    pub canvas_scalars: HashMap<String, f64>,
    pub thinking: String,
    pub process_log: Vec<String>,
}

/// The answer that a model gave alone, and what it said afterwards if CGRM gave something else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    pub first: String,
    pub revision: Option<String>,
    /// Whether the revision takes the result of CGRM. It is then the answer that the sheet shows first.
    pub corrected: bool,
}

impl Answered {
    fn alone(answer: &str) -> Self {
        Self { first: answer.into(), revision: None, corrected: false }
    }
}

#[cfg(test)]
impl TurnOutcome {
    pub fn empty() -> Self {
        Turn::new().finish(String::new(), TurnStatus::PassiveBypassed, "")
    }
}

#[derive(Debug, Clone)]
pub struct CompareOutcome {
    pub off: TurnOutcome,
    pub on: TurnOutcome,
    /// The numbers of the unassisted reply against the engine's results of the other one.
    pub off_check: Option<NumberCheck>,
    pub total_token_delta_pct: Option<f64>,
    pub out_token_delta_pct: Option<f64>,
}

#[derive(Debug)]
pub enum ProgressEvent {
    /// What is going on, as a key that the window translates.
    Stage(&'static str),
    ProcessStep(String),
    ThinkingDelta(String),
    StreamDelta(String),
    LiveMath(Value),
    LiveCanvas {
        render: CanvasRender,
    },
    LiveFigure(FigureOutcome),
    CompareDelta { is_on: bool, text: String },
    CompareDone(Result<CompareOutcome, String>),
}

/// What the person reads. A model that wants to correct itself can write commands here, where nobody runs them.
fn sanitize_visible_reply(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<cgrm>") {
        out.push_str(&rest[..start]);
        rest = rest[start..].find("</cgrm>").map_or("", |end| &rest[start + end + 7..]);
    }
    out.push_str(rest);
    let text = out.replace("<res>", "").replace("</res>", "").replace("```json\n\n```", "").trim().to_string();
    // Coder 7B gave the results back as they came, or an empty list, as its answer.
    let is_data = text == "[]" || (text.contains("\"ok\":") && matches!(serde_json::from_str::<Value>(&text), Ok(Value::Array(_) | Value::Object(_))));
    if is_data { String::new() } else { text }
}

/// Commands that a model wrote without the `<cgrm>` tags. A program that it only shows is not one.
fn untagged(content: &str, registry: &ModuleRegistry) -> Option<Vec<Value>> {
    let written = commands::read(content, true).ok()?.commands;
    let known = |c: &Value| c["op"].as_str().is_some_and(|op| op == "explain" || registry.owner(op).is_some());
    (!written.is_empty() && written.iter().all(known)).then_some(written)
}

/// The results without what a model repeats and nobody asked for: hashes, sizes and times.
fn for_the_model(results: &[Value]) -> String {
    let mut results = results.to_vec();
    for fields in results.iter_mut().filter_map(Value::as_object_mut) {
        for key in ["sha256", "bytes", "width", "height", "render_ms", "latency_ms", "labels"] {
            fields.remove(key);
        }
        // A sound or a solid has no verdict, and a model told that "the sound is a sound (verdict)".
        if fields.get("kind").is_some_and(|k| k == "audio") || fields.get("verdict").is_some_and(|v| v == "solid") {
            fields.remove("verdict");
        }
        if let Some(level) = fields.remove("peak_dbfs") {
            fields.insert("loudest_level".into(), json!({"value": level, "unit": "dB, where 0 is the maximum"}));
        }
    }
    // The word that commands use. A model that reads "rss" explains it as the error of the residuals.
    json!(results).to_string().replace("err_rss comes", "the err of a result comes").replace("err_rss", "err")
}

/// The doubts about the last commands, which can use what the ones before them calculated.
fn doubts_of_last(registry: &ModuleRegistry, trace: &[TraceStep], question: &str) -> Vec<(usize, Doubt)> {
    let Some((_, before)) = trace.split_last() else { return Vec::new() };
    let first: usize = before.iter().map(|s| s.commands.len().min(s.results.len())).sum();
    let (commands, results): (Vec<Value>, Vec<Value>) = trace.iter().flat_map(|s| s.commands.iter().cloned().zip(s.results.iter().cloned())).unzip();
    registry.doubts(&commands, &results, question).into_iter().filter(|(i, _)| *i >= first).map(|(i, d)| (i - first, d)).collect()
}

/// A plot is drawn without a result that nobody calculated. It may be what the question asks for.
fn left_out(results: &[Value]) -> Option<String> {
    let note = results.iter().filter_map(|r| r["notes"].as_array()).flatten().filter_map(Value::as_str).find(|n| n.contains("because nothing calculated it"))?;
    Some(format!("{note} If my question asks for it, add the eval that calculates it."))
}

/// For the explanation of a result that Lab still doubts.
fn still_doubtful(why: Option<&str>) -> String {
    why.map_or(String::new(), |why| format!(" One doubt is left: {why} Unless it is mistaken, start by telling me that the result may not be what I asked for, and why."))
}

fn said(role: &str, content: impl Into<String>) -> ChatMsg {
    ChatMsg { role: role.into(), content: content.into() }
}

/// Whether a question gives some unit. To `x = 1, 2, 3; y = 3.1, 5.2, 6.8` two models added the s and the cm of an example
/// of Lab, and the slope of 2.01 came out as 0.0201 m/s.
fn gives_unit(question: &str, unit: &str) -> bool {
    unit.is_empty() || scan(question).iter().any(|w| w.has_unit()) || question.split(|c: char| !c.is_alphanumeric() && c != '/' && c != '^').any(|w| w == unit)
}

const INVENTED: &str = "The model told a result that CGRM never gave, so Lab asked it again";

/// For an answer that speaks of results when nothing ran.
fn made_nothing() -> &'static str {
    "CGRM ran nothing for this question, so what you say that it processed, measured or calculated doesn't exist. If you need it, write only <cgrm>need NAME</cgrm> with the name of a backpack, or its commands if you know them, and STOP. If not, answer again from the start, in the SAME language as my question and in your own words: with no JSON, no measured values, and nothing that CGRM would have done."
}

/// The backpacks that are on and not open for this question, each with what it does.
fn closed(registry: &ModuleRegistry, toggles: &ModuleToggles, open: &[&'static str]) -> Vec<(&'static str, &'static str)> {
    const DO: &[(&str, &str)] = &[
        ("sci", "calculates with units and uncertainties, and fits data"), ("canvas", "draws plots and diagrams"), ("audio", "makes a sound that I can hear, and measures it"),
        ("solid", "builds a 3D solid, weighs it and gives the file to print"), ("logic", "checks an argument, a schedule, a puzzle or a route"),
    ];
    let free = registry.ids().into_iter().filter(|id| ModuleRegistry::is_enabled(id, toggles) && !open.contains(id));
    free.filter_map(|id| DO.iter().find(|(known, _)| *known == id)).copied().collect()
}

/// For a question whose words call no backpack: the model may still see that it needs one.
fn may_ask(closed: &[(&str, &str)]) -> Option<String> {
    let list: String = closed.iter().map(|(id, does)| format!("- {id}: {does}\n")).collect();
    (!closed.is_empty()).then(|| format!(
        "You answer inside CGRM-Lab. These backpacks do for you what a text can't:\n{list}If my question needs one, write only <cgrm>need NAME</cgrm>, with its name, and STOP: I will tell you how to use it. So never say that you can't make a sound, a drawing or a 3D piece. For anything else, answer as you usually do, and don't speak of the backpacks."
    ))
}

fn is_bare_need(content: &str) -> bool {
    content.trim_start().starts_with("need ") && content.split_whitespace().count() <= 4
}

/// The backpacks that a model asks for, by their name or by writing one of their commands.
fn wanted(content: &str, registry: &ModuleRegistry, closed: &[(&'static str, &str)]) -> Vec<&'static str> {
    // Coder 7B writes "need solid" and nothing else, with no tags.
    let asked = match content.split_once("<cgrm>") {
        Some((_, asked)) => asked.split("</cgrm>").next().unwrap_or_default(),
        None if is_bare_need(content) => content,
        None => return Vec::new(),
    };
    let ops: Vec<&str> = match commands::read(asked, true) {
        Ok(written) if !written.commands.is_empty() => written.commands.iter().filter_map(|c| registry.owner(c["op"].as_str()?)).collect(),
        _ => asked.split(|c: char| !c.is_alphanumeric()).collect(),
    };
    closed.iter().map(|(id, _)| *id).filter(|id| ops.contains(id)).collect()
}

/// The backpacks that make what a model alone can't.
const MAKERS: &[&str] = &["canvas", "audio", "solid"];

fn thing_of(id: &str, prompt: &str) -> Option<&'static str> {
    match id {
        "canvas" if asks_for_plot(prompt) => Some("plot, with \"op\":\"figure\""),
        "canvas" => Some("drawing"),
        "audio" => Some("sound"),
        "solid" => Some("3D solid"),
        _ => None,
    }
}

/// What a question asked to make and no command made. Small models calculate and forget the drawing.
fn not_made(active: &[&'static str], used: &[&'static str], prompt: &str) -> Option<&'static str> {
    MAKERS.iter().filter(|id| active.contains(id) && !used.contains(id)).find_map(|id| thing_of(id, prompt))
}

/// "Haz", "make" and the like, at the start of a sentence or after an "and".
fn asks_to_make(prompt: &str) -> bool {
    const VERBS: &[&str] = &[
        "haz", "hazme", "házmelo", "hazlo", "crea", "créame", "creame", "genera", "génerame", "dibuja", "dibújame", "dibujame", "dibújalo", "grafica", "construye", "diseña", "fabrica", "toca",
        "make", "create", "build", "generate", "draw", "design", "plot", "sketch", "play", "render", "model", "modela", "imprime", "print",
    ];
    const BEFORE: &[&str] = &["and", "y", "then", "luego", "después", "please", "favor", "also", "también", "ahora", "now", "can you", "could you"];
    let low = prompt.to_lowercase();
    low.split(['.', '?', '!', '¿', '¡', '\n', ',', ';', ':']).any(|s| {
        let words: Vec<&str> = s.split_whitespace().collect();
        let joined = |i: usize| i == 0 || BEFORE.iter().any(|b| words[..i].ends_with(&b.split(' ').collect::<Vec<_>>()));
        // "Design is in hour 2"
        let name = |i: usize| words.get(i + 1).is_some_and(|w| ["is", "was", "goes", "has", "comes", "va", "es", "está"].contains(w));
        words.iter().enumerate().any(|(i, w)| VERBS.contains(w) && joined(i) && !name(i))
    })
}

/// Whether a question wants words about the result, and not only the result.
fn wants_words(prompt: &str) -> bool {
    const WORDS: &[&str] = &[
        "por qué", "por que ", "explica", "explíca", "interpreta", "compara", "qué significa", "que significa", "qué quiere decir", "describe", "comenta", "justifica", "demuestra", "paso a paso", "pasos", "razona",
        "es razonable", "why", "explain", "interpret", "compare", "what does it mean", "discuss", "justify", "prove", "step by step", "the steps", "reasonable",
    ];
    let low = prompt.to_lowercase();
    WORDS.iter().any(|w| low.contains(w))
}

/// Whether a question that has a backpack for making something wants that thing, and not only a number about it.
fn wants_the_thing(prompt: &str) -> bool {
    let low = prompt.to_lowercase();
    asks_to_make(prompt) || asks_for_plot(prompt) || ["suena", "sound like", "let me hear", "oír", "oir ", "show me", "muéstrame", "enséñame"].iter().any(|w| low.contains(w))
}

/// Whether a question asks for a number that a sound or a piece doesn't have in its measures.
fn asks_what_nobody_measured(prompt: &str, used: &[&'static str]) -> bool {
    // A frequency can be the one of any part of the sound, or of none of it.
    const OF_SOUND: &[&str] = &["batido", "pulsaci", "beat", "longitud de onda", "wavelength", "cuánto dura", "cuanto dura", "how long does", "how long is", "más fuerte", "loudest", "strongest"];
    const OF_SOLID: &[&str] = &["volum", "cm3", "cm³", "mm3", "mm³", "masa", "mass", "pesa", "peso", "weigh", "gram", "kg", "heavy", "material", "tamaño", "size", "mide", "centro", "center", "choca", "collid", "touch", "toca", "superficie", "surface"];
    let low = prompt.to_lowercase();
    let mut asked = low.split_inclusive(['.', '?', '\n']).filter(|s| s.ends_with('?')).map(|s| s.rsplit('¿').next().unwrap_or(s));
    let measures: Vec<&str> = [("audio", OF_SOUND), ("solid", OF_SOLID)].iter().filter(|(id, _)| used.contains(id)).flat_map(|(_, words)| words.iter().copied()).collect();
    // "Can you make the sound of a bell?" asks for no number.
    !measures.is_empty() && asked.any(|s| formulas::asks_a_number(s.trim_end_matches('?')) && !measures.iter().any(|w| s.contains(w)))
}

/// What a turn has gathered so far.
struct Turn {
    ctx: TurnContext,
    usage: TokenUsage,
    llm_ms: f64,
    kernel_ms: f64,
    canvas_ms: f64,
    rounds: usize,
    trace: Vec<TraceStep>,
    verified_math: Option<Value>,
    /// The modules that answered, in the order of the registry.
    used: Vec<&'static str>,
    /// Why the last commands could not be read.
    unread: Option<String>,
    thinking: String,
    process_log: Vec<String>,
}

impl Turn {
    fn new() -> Self {
        Self {
            ctx: TurnContext::new(),
            usage: TokenUsage::default(),
            llm_ms: 0.0,
            kernel_ms: 0.0,
            canvas_ms: 0.0,
            rounds: 0,
            trace: Vec::new(),
            verified_math: None,
            used: Vec::new(),
            unread: None,
            thinking: String::new(),
            process_log: Vec::new(),
        }
    }

    fn add_completion(&mut self, comp: &CompletionResult) {
        self.rounds += 1;
        if comp.retried {
            self.process_log.push(ONLY_THOUGHT.into());
        }
        self.usage.add(&comp.usage);
        self.llm_ms += comp.latency_ms;
        if !comp.reasoning.is_empty() {
            if !self.thinking.is_empty() {
                self.thinking.push('\n');
            }
            self.thinking.push_str(&comp.reasoning);
        }
    }

    fn uses(&mut self, id: &'static str) {
        if !self.used.contains(&id) {
            self.used.push(id);
        }
    }

    /// Whether no command gave a result. A value that the engine only took is none.
    fn made_nothing(&self) -> bool {
        self.trace.iter().flat_map(|s| s.commands.iter().zip(&s.results)).all(|(c, r)| r["ok"] != true || c["op"] == "assert" || c["op"] == "explain")
    }

    /// What the engines accepted, each command once: one that corrects itself repeats the ones that were right.
    fn ran(&self) -> (Vec<Value>, Vec<Value>) {
        let mut out: (Vec<Value>, Vec<Value>) = Default::default();
        for (command, result) in self.trace.iter().flat_map(|s| s.commands.iter().zip(&s.results)) {
            if result["ok"] == true && !out.0.contains(command) {
                out.0.push(command.clone());
                out.1.push(result.clone());
            }
        }
        out
    }

    /// What the model has cost until now, without the commands.
    fn so_far(&self) -> Self {
        let (usage, thinking, process_log) = (self.usage.clone(), self.thinking.clone(), self.process_log.clone());
        Self { usage, llm_ms: self.llm_ms, rounds: self.rounds, thinking, process_log, ..Self::new() }
    }

    fn end_with(mut self, answered: Answered, question: &str) -> TurnOutcome {
        if self.made_nothing() {
            // Values that the engine only took are no use of it.
            self.used.clear();
        }
        let status = self.used_status();
        let reply = answered.revision.clone().filter(|_| answered.corrected).unwrap_or_else(|| answered.first.clone());
        let mut out = self.finish(reply, status, question);
        out.answered = Some(answered);
        out
    }

    fn used_status(&self) -> TurnStatus {
        match &self.unread {
            _ if !self.used.is_empty() => TurnStatus::CgrmUsed(self.used.iter().map(|id| id.to_string()).collect()),
            Some(error) => TurnStatus::CompilerTruncated(error.clone()),
            None => TurnStatus::NotUsed,
        }
    }

    /// Ends the turn. `question` is the conversation so far, whose numbers the reply may repeat.
    fn finish(mut self, reply: String, status: TurnStatus, question: &str) -> TurnOutcome {
        let calculated = self.used.iter().any(|id| *id != "canvas");
        let number_check = calculated.then(|| check_reply(&reply, &self.trace, question));
        if let Some(check) = &number_check {
            self.process_log.push(format!("{}.", describe(check)));
        }
        let (canvas_code, canvas_labels, canvas_render) = match self.ctx.latest_canvas {
            Some((code, labels, render)) => (Some(code), labels, Some(render)),
            None => (None, Vec::new(), None),
        };
        TurnOutcome {
            reply,
            status,
            usage: self.usage,
            llm_ms: self.llm_ms,
            kernel_ms: self.kernel_ms,
            canvas_ms: self.canvas_ms,
            rounds: self.rounds,
            trace: self.trace,
            verified_math: self.verified_math,
            number_check,
            answered: None,
            figure: self.ctx.latest_figure.map(figure_outcome),
            canvas_code,
            canvas_labels,
            canvas_render,
            canvas_scalars: self.ctx.scalars,
            thinking: self.thinking,
            process_log: self.process_log,
        }
    }

    fn unreadable(&mut self, round: usize, raw_block: String, err: &str) {
        self.process_log.push(format!("The commands could not be read: {err}"));
        self.unread = Some(err.to_string());
        self.trace.push(TraceStep {
            round,
            raw_block,
            commands: Vec::new(),
            results: vec![json!({"ok": false, "code": "ERR_PARSE", "error": err})],
            kernel_ms: 0.0,
        });
    }
}

fn figure_outcome((payload, figure): (Value, cgrm_figure::Figure)) -> FigureOutcome {
    FigureOutcome { payload, sha256: figure.sha256(), svg: figure.svg }
}

/// Commands that Lab runs before asking the model, such as the reading of a picture. Gives what the model has to know.
fn run_given(turn: &mut Turn, registry: &ModuleRegistry, given: &[Value]) -> String {
    if given.is_empty() {
        return String::new();
    }
    let started = Instant::now();
    let mut results = Vec::with_capacity(given.len());
    for command in given {
        let Some(id) = command["op"].as_str().and_then(|op| registry.owner(op)) else { continue };
        let result = registry.dispatch_command(&mut turn.ctx, &[id], command);
        if result["ok"] == true {
            turn.uses(id);
        }
        turn.process_log.push(format!("CGRM read the {id}: {}", result["means"].as_str().or(result["error"].as_str()).unwrap_or("done")));
        results.push(result);
    }
    let kernel_ms = started.elapsed().as_secs_f64() * 1000.0;
    turn.kernel_ms += kernel_ms;
    let told = format!("\n\n<picture>{}</picture>\nYou can't see the picture. This is what CGRM measured in it. If its warnings say that it is a rough reading, say so.", json!(results));
    turn.trace.push(TraceStep { round: 0, raw_block: String::new(), commands: given.to_vec(), results, kernel_ms });
    told
}

const ONLY_THOUGHT: &str = "The model ran out of space while it was thinking, so Lab asks again with its notes";

/// Whether a model wrote nothing that serves, because it was still thinking.
fn only_thought(comp: &CompletionResult, commands: bool) -> bool {
    let thinking_aloud = commands && comp.cut && !comp.content.contains("<cgrm>") && !comp.content.contains("\"op\"");
    let empty = !comp.content.contains("<cgrm>") && sanitize_visible_reply(&comp.content).is_empty();
    thinking_aloud || (empty && (comp.cut || !comp.reasoning.trim().is_empty()))
}

/// The last `most` bytes of a text, from the start of a letter.
fn tail(text: &str, most: usize) -> &str {
    let from = text.len().saturating_sub(most);
    (from..=text.len()).find_map(|i| text.get(i..)).unwrap_or_default()
}

/// Asks the model. One that only thinks gets its notes back and a second chance.
fn ask(
    cfg: &EndpointConfig,
    conv: &[ChatMsg],
    limits: Limits,
    stop: Option<&str>,
    cancel: &Arc<AtomicBool>,
    on_event: &mut dyn FnMut(ProgressEvent),
) -> Result<CompletionResult, String> {
    // What a model writes before its commands is not an answer yet.
    let commands = stop.is_some();
    let once = |conv: &[ChatMsg], on_event: &mut dyn FnMut(ProgressEvent)| {
        chat_completion_stream_ex(cfg, conv, limits, stop, cancel, |delta, is_r| {
            let delta = delta.to_string();
            on_event(if is_r || commands { ProgressEvent::ThinkingDelta(delta) } else { ProgressEvent::StreamDelta(delta) });
        })
    };
    let first = once(conv, on_event)?;
    if !only_thought(&first, commands) {
        return Ok(first);
    }
    let thought = [first.reasoning.trim(), first.content.trim()].join("\n").trim().to_string();
    let mut conv = conv.to_vec();
    if let Some(last) = conv.last_mut() {
        let what = if commands { "only what goes in <cgrm></cgrm>" } else { "the answer" };
        last.content.push_str(&format!(
            "\n\n(You already thought about this until you ran out of space, and wrote nothing. Your notes end like this:\n{}\n\nDon't think about it again. Write {what} now.)",
            tail(&thought, NOTES)
        ));
    }
    on_event(ProgressEvent::Stage("again"));
    let mut second = once(&conv, on_event)?;
    second.reasoning = [thought.as_str(), second.reasoning.trim()].join("\n\n").trim().to_string();
    second.usage.add(&first.usage);
    second.latency_ms += first.latency_ms;
    second.retried = true;
    Ok(second)
}

fn conversation(history: &[ChatMsg], prompt: &str) -> String {
    history.iter().map(|m| m.content.as_str()).chain([prompt]).collect::<Vec<_>>().join("\n")
}

pub fn run_turn<F: FnMut(ProgressEvent)>(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    toggles: &ModuleToggles,
    registry: &ModuleRegistry,
    cancel: &Arc<AtomicBool>,
    on_event: F,
) -> Result<TurnOutcome, String> {
    run_turn_with(cfg, history, prompt, &[], toggles, registry, cancel, on_event)
}

/// `given` are commands that come with the question and that the model didn't write.
#[allow(clippy::too_many_arguments)]
pub fn run_turn_with<F: FnMut(ProgressEvent)>(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    given: &[Value],
    toggles: &ModuleToggles,
    registry: &ModuleRegistry,
    cancel: &Arc<AtomicBool>,
    mut on_event: F,
) -> Result<TurnOutcome, String> {
    let mut routed = registry.routed(history, prompt, toggles);
    // "And who was Huygens?" after a plot wants no plot.
    if routed.len() > prompt.len() && !formulas::goes_on(prompt) && (asks_for_plot_of(&routed) || !columns(&routed).is_empty()) {
        routed = prompt.to_string();
    }
    let question = conversation(history, prompt);
    let mut turn = Turn::new();
    let auto = toggles.mode == RoutingMode::Auto && given.is_empty();
    let explain = !auto || wants_words(prompt);

    // The model writes the formula, and Lab and CGRM do the rest. Nothing of this asks the model which way to take.
    if auto && toggles.sci {
        // A question that goes on from a table keeps its data, and the lists of its own take their place.
        let asks_more = ModuleRegistry::goes_on(prompt) && formulas::goes_on(prompt);
        let before = history.iter().rev().find(|m| m.role == "user" && !columns(&m.content).is_empty()).filter(|_| asks_more && columns(prompt).len() < 2);
        let routed = match before {
            Some(m) => format!("{}\n{prompt}", m.content),
            None if asks_more => routed.clone(),
            None => prompt.to_string(),
        };
        let mut data = before.map_or(Vec::new(), |m| columns(&m.content));
        for c in columns(prompt) {
            data.retain(|d| d.name != c.name);
            data.push(c);
        }
        if let Some(asks) = formulas::asks(&routed, &data, toggles.canvas && (asks_for_plot_of(&routed) || curve::wants(&routed))) {
            let work = Work { cfg, history, prompt, routed: &routed, question: &question, asked: prompt.to_string(), registry, toggles, cancel, itself: false, explain };
            return run_formulas(work, asks, &data, turn, &mut on_event);
        }
    }

    let mut active_ids = registry.active_ids_for_prompt(&routed, toggles);
    // What a model alone can't make is made with a command. For the rest it answers alone: on questions that Lab had never
    // seen, Qwen3.5 4B was right in 23 of 26 by itself and in 17 when it had to write commands for everything.
    let known = !active_ids.is_empty();
    if auto && !active_ids.iter().any(|id| MAKERS.contains(id) && wants_the_thing(&routed)) {
        active_ids.clear();
    }
    // A sound or a piece needs only its own guide, and a drawing only when the words ask for one.
    if auto && active_ids.iter().any(|id| matches!(*id, "audio" | "solid")) {
        active_ids.retain(|id| matches!(*id, "audio" | "solid") || (*id == "canvas" && formulas::has(&routed, formulas::OF_PLOT)));
    }
    // Whether the model asked for the backpack by its name.
    let mut itself = false;
    if !given.is_empty() {
        on_event(ProgressEvent::Stage("reading"));
    }
    let mut asked = format!("{prompt}{}", run_given(&mut turn, registry, given));
    if !explain && active_ids.iter().any(|id| matches!(*id, "audio" | "solid")) {
        // Coder 7B answered the octaves in words, and made no sound.
        asked.push_str("\n\n(Write only the command that makes it, in <cgrm>[...]</cgrm>, and no answer.)");
    }

    // No commands to teach: the model answers as it would alone, and off, without a word of Lab.
    if active_ids.is_empty() {
        let mut msgs = Vec::with_capacity(history.len() + 2);
        // The list of what it can ask for goes only where the question wants something made, and its words don't say what.
        let free = if auto && !known && asks_to_make(prompt) { closed(registry, toggles, &[]) } else { Vec::new() };
        msgs.extend(may_ask(&free).map(|text| said("system", text)));
        msgs.extend_from_slice(history);
        msgs.push(said("user", asked.clone()));
        let (status, step_msg) = if !given.is_empty() {
            (turn.used_status(), "The model answers with what CGRM read in the picture".to_string())
        } else if toggles.mode == RoutingMode::Off {
            (
                TurnStatus::OffUnassisted,
                "CGRM is off, so the model answers alone".to_string(),
            )
        } else {
            (
                TurnStatus::PassiveBypassed,
                "The model answers alone".to_string(),
            )
        };
        on_event(ProgressEvent::Stage("writing"));
        // A model that asks for a backpack writes that and nothing else, and it isn't an answer to show.
        let mut once = |msgs: &[ChatMsg]| {
            let mut held = String::new();
            let mut shows = free.is_empty();
            ask(cfg, msgs, ALONE, None, cancel, &mut |event| match event {
                ProgressEvent::StreamDelta(text) if !shows => {
                    held.push_str(&text);
                    let start = held.trim_start();
                    shows = !start.starts_with("<cgrm>") && !"<cgrm>".starts_with(start) && !"need ".starts_with(start) && !is_bare_need(start);
                    if shows {
                        on_event(ProgressEvent::StreamDelta(std::mem::take(&mut held)));
                    }
                }
                event => on_event(event),
            })
        };
        let mut comp = once(&msgs)?;
        turn.add_completion(&comp);
        if !free.is_empty() && wanted(&comp.content, registry, &free).is_empty() && claims_cgrm(&comp.content) {
            turn.process_log.push(INVENTED.into());
            msgs.push(said("assistant", comp.content));
            msgs.push(said("user", made_nothing()));
            comp = once(&msgs)?;
            turn.add_completion(&comp);
        }
        active_ids = wanted(&comp.content, registry, &free);
        if active_ids.is_empty() {
            on_event(ProgressEvent::ProcessStep(step_msg.clone()));
            turn.process_log.push(step_msg);
            let reply = if free.is_empty() { comp.content.trim().to_string() } else { sanitize_visible_reply(&comp.content) };
            let status = if reply.is_empty() && turn.used.is_empty() { TurnStatus::OnlyThought } else { status };
            return Ok(turn.finish(reply, status, prompt));
        }
        itself = true;
        let note = format!("The model asked for a backpack: {}", active_ids.join(", "));
        on_event(ProgressEvent::ProcessStep(note.clone()));
        turn.process_log.push(note);
        // A plot takes its numbers from the calculations.
        if active_ids.contains(&"canvas") && free.iter().any(|(id, _)| *id == "sci") {
            active_ids = registry.ids().into_iter().filter(|id| active_ids.contains(id) || *id == "sci").collect();
        }
    }

    let work = Work { cfg, history, prompt, routed: &routed, question: &question, asked, registry, toggles, cancel, itself, explain };
    run_commands(work, active_ids, None, turn, &mut on_event)
}

/// Checks an answer that the model gave alone, when the person asks for it: the model writes the commands of its sums, CGRM
/// runs them, and the sheet says whether both agree. It costs about as much as the answer, so nothing else starts it.
#[allow(clippy::too_many_arguments)]
pub fn check_answer<F: FnMut(ProgressEvent)>(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    answer: &str,
    toggles: &ModuleToggles,
    registry: &ModuleRegistry,
    cancel: &Arc<AtomicBool>,
    mut on_event: F,
) -> Result<TurnOutcome, String> {
    let routed = registry.routed(history, prompt, toggles);
    let question = conversation(history, prompt);
    let mut active_ids = registry.active_ids_for_prompt(&routed, toggles);
    // "If 45 of them eat 3.5 pounds in 8 days..." calls no backpack by its words, and its sum can be checked.
    if active_ids.is_empty() {
        active_ids.push("sci");
    }
    let work = Work { cfg, history, prompt, routed: &routed, question: &question, asked: prompt.to_string(), registry, toggles, cancel, itself: false, explain: true };
    on_event(ProgressEvent::Stage("comparing"));
    // Whatever stops the check, the answer stays, and the sheet says that nobody checked it.
    run_commands(work, active_ids, Some(answer.to_string()), Turn::new(), &mut on_event).or_else(|why| {
        let mut turn = Turn::new();
        turn.process_log.push(format!("The check stopped: {why}"));
        Ok(turn.end_with(Answered::alone(answer), &question))
    })
}

/// A question on its way through the commands.
struct Work<'a> {
    cfg: &'a EndpointConfig,
    history: &'a [ChatMsg],
    prompt: &'a str,
    /// The text that says which backpacks it needs.
    routed: &'a str,
    /// The conversation so far, whose numbers aren't the model's.
    question: &'a str,
    /// The question as the model gets it.
    asked: String,
    registry: &'a ModuleRegistry,
    toggles: &'a ModuleToggles,
    cancel: &'a Arc<AtomicBool>,
    /// Whether the model asked for its backpack by its name.
    itself: bool,
    /// Whether the person wants words about the result. Without them, what CGRM gives is the answer.
    explain: bool,
}

/// What came of some formulas.
#[derive(Default)]
struct Tried {
    /// What the model has to mend.
    error: Option<String>,
    doubt: Option<String>,
    /// The law of the model. The result is exact for that law, and a wrong law gives a wrong result.
    law: Option<String>,
    /// A highest point that is only where the plot ends, which a wrong formula gives.
    at_end: Option<String>,
    /// How much of a curve is drawn, when it isn't all of it.
    part: Option<String>,
}

/// The short way of measurements and plots: the formulas of the model, with the data that Lab read.
fn run_formulas(work: Work, asks: Asks, data: &[Column], mut turn: Turn, on_event: &mut dyn FnMut(ProgressEvent)) -> Result<TurnOutcome, String> {
    let Work { cfg, history, prompt, question, cancel, .. } = work;
    let known = formulas::known_line(work.routed, data).filter(|_| asks == Asks::Data);
    let named = known.is_some();
    let line = known.or_else(|| formulas::guessed_line(work.routed, data).filter(|_| asks == Asks::Data));
    let mut conv = vec![said("system", formulas::guide(asks, work.routed, data, line.as_ref()))];
    conv.extend_from_slice(history);
    conv.push(said("user", prompt));
    let sound = conv.len();
    if !data.is_empty() {
        turn.process_log.push(format!("Lab read the data of the question: {}", data.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if asks == Asks::Data && !work.explain && formulas::only_plot(work.routed) {
        calculate(&work, &mut turn, data, (None, false), "", 1, on_event);
        if turn.used.contains(&"canvas") {
            let status = turn.used_status();
            return Ok(turn.finish(String::new(), status, question));
        }
    }
    let attempt = |turn: &mut Turn, text: &str, round: usize, on_event: &mut dyn FnMut(ProgressEvent)| match asks {
        Asks::Data => calculate(&work, turn, data, (line.as_ref(), named), text, round, on_event),
        Asks::Curve => draw_curve(&work, turn, text, round, on_event),
    };
    // A question that writes its own law or its own curve needs no model for it.
    if let Some(own) = formulas::own_formula(work.routed, asks, data, line.as_ref()) {
        let tried = attempt(&mut turn, &own, 1, on_event);
        if tried.error.is_none() && tried.doubt.is_none() {
            turn.process_log.extend(tried.law.map(|law| format!("The formula of the question: {law}")));
            turn.process_log.extend(tried.part);
            return shown(&work, turn, on_event);
        }
        start_again(&mut turn);
        turn.trace.clear();
    }
    let mut again = cfg.clone();
    let mut doubted = None;
    let mut before = String::new();
    for round in 1..=MAX_TOOL_ROUNDS {
        on_event(ProgressEvent::Stage(if round > 1 { "correcting" } else { "asking" }));
        let comp = ask(&again, &conv, FORMULAS, Some("</cgrm>"), cancel, on_event)?;
        turn.add_completion(&comp);
        let tried = attempt(&mut turn, &comp.content, round, on_event);
        let uneasy = tried.doubt.is_some() || tried.at_end.is_some();
        let doubt = tried.doubt.or(tried.at_end).filter(|d| doubted.as_ref() != Some(d) && round < MAX_TOOL_ROUNDS);
        let Some(why) = tried.error.or(doubt.clone()) else {
            let what = if asks == Asks::Data { "law" } else { "formula" };
            turn.process_log.extend(tried.law.map(|law| format!("The {what} that the model wrote: {law}")));
            turn.process_log.extend(tried.part);
            if uneasy && !work.explain && formulas::asks_a_number(work.routed) {
                // The plot is here, and the model insists on a formula that Lab doubts.
                turn.process_log.push("The formula is in doubt, so the model answers alone too".into());
                return answered_alone(&work, turn, on_event);
            }
            return shown(&work, turn, on_event);
        };
        doubted = doubt.or(doubted);
        let note = format!("The formula isn't right yet, so the model corrects it: {why}");
        turn.process_log.push(note.clone());
        on_event(ProgressEvent::ProcessStep(note));
        // One copy of a mistake is enough to correct it, and two teach it.
        conv.truncate(sound);
        if comp.content == before {
            again.temperature = again.temperature.max(RETRY_TEMPERATURE);
        }
        before = comp.content.clone();
        conv.push(said("assistant", format!("{}</cgrm>", comp.content.trim_end().trim_end_matches("</cgrm>"))));
        conv.push(said("user", format!("{why}\nWrite all the formulas again, corrected, in <cgrm></cgrm>.")));
    }
    // The line of the question needs no model, so at least that is here. The rest is the model's, and the sheet says so.
    if asks == Asks::Data {
        calculate(&work, &mut turn, data, (line.as_ref(), named), "", MAX_TOOL_ROUNDS + 1, on_event);
    }
    turn.process_log.push("No formula of the model worked, so it answers alone".into());
    answered_alone(&work, turn, on_event)
}

/// The answer of the model alone, beside what CGRM has.
fn answered_alone(work: &Work, mut turn: Turn, on_event: &mut dyn FnMut(ProgressEvent)) -> Result<TurnOutcome, String> {
    on_event(ProgressEvent::Stage("writing"));
    let mut msgs = work.history.to_vec();
    msgs.push(said("user", work.prompt));
    let alone = ask(work.cfg, &msgs, ALONE, None, work.cancel, on_event)?;
    turn.add_completion(&alone);
    Ok(turn.end_with(Answered::alone(&sanitize_visible_reply(&alone.content)), work.question))
}

/// Ends the short way: with what CGRM gives, and with words only for who asked for them.
fn shown(work: &Work, mut turn: Turn, on_event: &mut dyn FnMut(ProgressEvent)) -> Result<TurnOutcome, String> {
    let mut reply = String::new();
    if work.explain {
        let (commands, results) = turn.ran();
        let comp = explain_again(work.cfg, work.history, work.prompt, &commands, &results, false, work.cancel, |event| on_event(event))?;
        turn.add_completion(&comp);
        reply = comp.content;
    }
    let status = turn.used_status();
    Ok(turn.finish(reply, status, work.question))
}

/// Runs the data, the line and the formulas of one try from nothing, and draws the plot.
#[allow(clippy::too_many_arguments)]
fn calculate(work: &Work, turn: &mut Turn, data: &[Column], (line, named): (Option<&(String, String)>, bool), text: &str, round: usize, on_event: &mut dyn FnMut(ProgressEvent)) -> Tried {
    let Work { question, registry, toggles, .. } = *work;
    start_again(turn);
    on_event(ProgressEvent::Stage("calculating"));
    let started = Instant::now();
    let assert = assert_of;
    let eval = |code: &str| json!({"op": "eval", "code": code});
    let mut plan: Vec<(Value, bool)> = data.iter().map(|c| (assert(c), false)).collect();
    plan.extend(line.map(|(x, y)| (eval(&format!("f = fit_line({x}, {y})")), false)));
    let mut again = false;
    let mut tried = Tried::default();
    let parts = formulas::read(text);
    let code_of = |plan: &[(Value, bool)]| plan.iter().filter_map(|(c, _)| c["code"].as_str().map(str::to_string)).collect::<Vec<_>>();
    let left = |f: &str| f.split_once('=').map(|(name, _)| name.trim().to_string()).unwrap_or_default();
    // What needs no solving: the lists, the values of the question, the constants, and what another formula gives.
    let known = |n: &str| {
        data.iter().any(|c| c.name == n) || n.starts_with("f_") || cgrm::science::lookup_codata(n).is_some() || parts.iter().any(|p| matches!(p, Said::Value(c) if c.name == n))
    };
    // What is loaded already, copied with a slip or without, is left out.
    plan.extend(parts.iter().filter_map(|p| match p {
        Said::Value(c) if data.iter().all(|d| d.name != c.name) => Some((assert(c), true)),
        _ => None,
    }));
    let given: Vec<&str> = parts.iter().filter_map(|p| if let Said::Value(c) = p { Some(c.name.as_str()) } else { None }).collect();
    let meant: Vec<String> = parts.iter().filter_map(|p| if let Said::Formula(f) = p { Some(formulas::meant(f, work.routed, data, &given)) } else { None }).collect();
    let written: Vec<&String> = meant.iter().collect();
    let is_fit = |f: &str| formulas::fit_of(&[f.to_string()]).is_some();
    // A law is solved with the last line that is fitted, and it knows its line better than a guess.
    let guess = line.filter(|_| !named).map(|(x, y)| format!("f = fit_line({x}, {y})"));
    let mut fit = written.iter().rev().find_map(|f| formulas::fit_of(&[f.to_string()])).filter(|(x, y, _)| guess.as_ref() != Some(&format!("f = fit_line({x}, {y})")));
    if fit.is_none() && named {
        fit = formulas::fit_of(&code_of(&plan));
    }
    let (mut solved, mut laws): (Vec<String>, Vec<&String>) = Default::default();
    let joined = formulas::pair(work.routed, data, line);
    for f in written.iter().filter(|_| joined.is_some()) {
        let names = law::names_in(f);
        if let (None, [x, y]) = (&fit, data.iter().filter(|c| names.contains(&c.name) && c.values.len() > 2).collect::<Vec<_>>().as_slice()) {
            // The list with a margin is what was measured.
            let (x, y) = if !x.err.is_empty() && y.err.is_empty() { (y, x) } else { (x, y) };
            // With a part that stays, only one way round can be solved: U = E - r*I is U against I.
            let solves = |(x, y): &(String, String)| matches!(law::solve(f, x, y, "f", &known), Some(Ok(_)));
            let line = law::line(f, &x.name, &y.name);
            if let Some((x, y)) = line.clone().filter(solves).or_else(|| law::line(f, &y.name, &x.name).filter(solves)).or(line) {
                plan.retain(|(c, _)| guess.as_ref().is_none_or(|g| c["code"] != g.as_str()));
                plan.push((eval(&format!("f = fit_line({x}, {y})")), false));
                fit = Some((x, y, "f".to_string()));
            }
        }
        let pair = joined.as_ref().map_or(("", ""), |(a, b)| (a.as_str(), b.as_str()));
        let named = law::with_names(f, pair, fit.as_ref().map(|(x, y, _)| (x.as_str(), y.as_str())), &known);
        if let Some(Err(why)) = &named {
            laws.push(f);
            tried.error.get_or_insert(why.clone());
            continue;
        }
        let Some((x, y, name)) = &fit else { continue };
        // "slope = rho/A" says the law too: what multiplies x is the slope.
        let of_slope = f.split_once('=').filter(|(l, r)| ["slope", "pendiente"].contains(&l.trim()) && !r.contains("f_") && !law::names_in(r).is_empty()).map(|(_, r)| format!("{y} = ({})*({x})", r.trim()));
        let own = named.and_then(Result::ok).or(of_slope);
        match law::solve(own.as_ref().unwrap_or(f), x, y, name, &known) {
            Some(Ok(found)) => {
                laws.push(f);
                // The focal length of a lens is an f too, and the plot needs the line.
                let apart = |code: String| if left(&code) == *name { code.replacen(" =", "_value =", 1) } else { code };
                for code in found.into_iter().map(apart) {
                    let twice = solved.iter().position(|s| left(s) == left(&code));
                    if let Some(i) = twice.filter(|i| solved[*i] != code) {
                        if round < MAX_TOOL_ROUNDS {
                            tried.error.get_or_insert(format!("Two laws give {} in two ways. Write only the one that holds here.", left(&code)));
                        }
                        solved[i] = code;
                    } else if twice.is_none() {
                        solved.push(code);
                    }
                }
            }
            Some(Err(why)) => {
                laws.push(f);
                tried.error.get_or_insert(why);
            }
            None => {}
        }
    }
    tried.law = laws.last().map(|law| law.to_string());
    let found: Vec<String> = solved.iter().map(|c| left(c)).collect();
    let fitted = written.iter().rposition(|f| is_fit(f)).map_or(0, |i| i + 1);
    let mut add = |plan: &mut Vec<(Value, bool)>, f: &str| {
        if plan.iter().any(|(c, _)| c["code"] == f) {
            again = true;
            return;
        }
        let mut command = eval(f);
        if let Some(unit) = formulas::own_unit(f, &code_of(plan), data) {
            command["in"] = json!(unit);
        }
        plan.push((command, true));
    };
    let rest = |f: &&&String| !laws.contains(*f) && !found.contains(&left(f));
    written[..fitted].iter().filter(rest).for_each(|f| add(&mut plan, f));
    solved.iter().for_each(|f| add(&mut plan, f));
    written[fitted..].iter().filter(rest).for_each(|f| add(&mut plan, f));
    let (mut commands, mut results): (Vec<Value>, Vec<Value>) = Default::default();
    let run = |turn: &mut Turn, mut command: Value| {
        let mut result = registry.dispatch_command(&mut turn.ctx, &["sci", "canvas"], &command);
        if let Some(code) = result.as_object_mut().and_then(|r| r.remove("written")) {
            command["code"] = code;
        }
        (command, result)
    };
    // With a line, the algebra of a small model is right half of the times, so the law is asked for once more.
    let plain = |f: &str| {
        f.split_once('=').is_some_and(|(name, right)| right.trim().strip_prefix("f_").is_some_and(|part| matches!(part, "slope" | "intercept") && (name.trim().ends_with(part) || formulas::asks_for_the_line(work.routed))))
    };
    if let (Some((x, y)), true, true) = (&joined, laws.is_empty(), round < MAX_TOOL_ROUNDS && tried.error.is_none()) {
        if written.iter().any(|f| f.contains("f_") && !plain(f) && !is_fit(f)) {
            tried.error = Some(format!("That is solved already, and I need the law itself. Write only the law that joins {x} and {y}, as a book has it."));
        }
    }
    let wrote = again || (line.is_some() && laws.is_empty() && formulas::asks_for_the_line(work.routed)) || plan.iter().any(|(c, of_model)| *of_model && c["op"] == "eval");
    // A model that only gives the line, or forgets it, leaves the rest to CGRM.
    let fits = code_of(&plan);
    let fitted = formulas::fit_of(&fits);
    let unused = |f: &str| !fits.iter().any(|c| c.contains(&format!("{f}_")));
    if let Some((_, _, f)) = fitted.filter(|(_, _, f)| (wrote || text.is_empty()) && (line.is_some() || fits.iter().all(|c| c.contains("fit_line("))) && unused(f)) {
        for name in ["intercept", "slope"] {
            let code = format!("{name} = {f}_{name}");
            let mut command = eval(&code);
            if let Some(unit) = formulas::own_unit(&code, &fits, data) {
                command["in"] = json!(unit);
            }
            plan.push((command, false));
        }
    }
    let units = formulas::wanted_units(work.routed);
    for (command, of_model) in plan {
        let (mut command, mut result) = run(&mut *turn, command);
        // The unit that a person knows: ohm*m and not m^3*kg/(s^3*A^2)
        let known = result["unit"].as_str().filter(|u| of_model && command["op"] == "eval" && command["in"].is_null() && u.contains(['^', '*', '/'])).and_then(|u| units.iter().find(|w| *w != u && same_kind(w, u)));
        if let Some(unit) = known {
            command["in"] = json!(unit);
            (command, result) = run(&mut *turn, command);
        }
        // The mean of a list in cm is in cm.
        let listed = result["unit"].as_str().filter(|u| of_model && command["op"] == "eval" && command["in"].is_null() && !u.contains(['^', '*', '/'])).and_then(|u| data.iter().filter_map(|c| c.unit.as_ref()).find(|w| same_kind(w, u)).filter(|w| *w != u && *w != "degC").cloned());
        if let Some(unit) = listed {
            command["in"] = json!(unit);
            (command, result) = run(&mut *turn, command);
        }
        if result["ok"] == true {
            if command["op"] == "eval" {
                turn.uses("sci");
                turn.verified_math = Some(result.clone());
                on_event(ProgressEvent::LiveMath(result.clone()));
            }
        } else if of_model && tried.error.is_none() {
            let hint = result["hint"].as_str().map_or(String::new(), |h| format!(" {h}"));
            tried.error = Some(format!("CGRM refused `{}`: {}{hint}", command["code"].as_str().or(command["s"].as_str()).unwrap_or_default(), result["error"].as_str().unwrap_or("it is not right")));
        } else if !of_model {
            turn.process_log.push(format!("CGRM refused what Lab read: {}", result["error"].as_str().unwrap_or_default()));
            continue;
        }
        commands.push(command);
        results.push(result);
    }
    let codes: Vec<String> = commands.iter().zip(&results).filter(|(c, r)| c["op"] == "eval" && r["ok"] == true).filter_map(|(c, _)| Some(c["code"].as_str()?.to_string())).collect();
    if tried.error.is_none() && !text.is_empty() {
        tried.error = Some("There is no formula for CGRM in that.".to_string()).filter(|_| !wrote);
    }
    // A deceleration in s^2/m is of another law, however well the line fits.
    if tried.error.is_none() && !solved.is_empty() && !units.is_empty() && data.iter().any(|c| c.unit.is_some()) && data.iter().all(|c| c.unit.is_some() || c.values.iter().all(|v| v.fract() == 0.0)) {
        let mut given = results.iter().zip(&commands).filter(|(r, c)| c["op"] == "eval" && r["ok"] == true && r["kind"] != "fit").filter_map(|(r, _)| r["unit"].as_str());
        if !given.any(|u| units.iter().any(|w| same_kind(w, u))) {
            tried.error = Some(format!("I ask for something in {}, and nothing of that law has this unit. Write the right law for it, as a book has it.", units.join(" or ")));
        }
    }
    if toggles.canvas && tried.error.is_none() {
        let named = |r: &Value| r["bound_vars"].as_object().into_iter().flatten().filter(|(_, q)| q["value"].is_number()).map(|(name, _)| name.clone()).collect::<Vec<_>>();
        let mut shown: Vec<String> = commands.iter().zip(&results).filter(|(c, r)| c["op"] == "eval" && r["ok"] == true && r["kind"] != "fit").flat_map(|(_, r)| named(r)).collect();
        shown.dedup();
        shown.truncate(3);
        for code in formulas::plot(work.routed, data, &codes, &shown) {
            let (command, result) = run(&mut *turn, json!({"op": "figure", "code": code}));
            if result["ok"] == true {
                turn.uses("canvas");
                if let Some(drawn) = &turn.ctx.latest_figure {
                    on_event(ProgressEvent::LiveFigure(figure_outcome(drawn.clone())));
                }
            } else {
                // A plot with fewer results is still the plot, and without one the numbers stay.
                continue;
            }
            commands.push(command);
            results.push(result);
            break;
        }
    }
    match registry.doubts(&commands, &results, question).into_iter().next() {
        // A g of 38 is of another law, and no answer.
        Some((_, d)) if d.key.starts_with("doubt_far_") && tried.error.is_none() => tried.error = Some(d.text),
        doubt => tried.doubt = doubt.map(|(_, d)| d.text),
    }
    let kernel_ms = started.elapsed().as_secs_f64() * 1000.0;
    turn.kernel_ms += kernel_ms;
    turn.trace.push(TraceStep { round, raw_block: text.trim().to_string(), commands, results, kernel_ms });
    tried
}

/// The plot of a formula, with what the question asks of it. The model gives the formula if the question has none, and CGRM
/// finds the heights, the places and the turns.
fn draw_curve(work: &Work, turn: &mut Turn, text: &str, round: usize, on_event: &mut dyn FnMut(ProgressEvent)) -> Tried {
    let Work { question, registry, .. } = *work;
    start_again(turn);
    on_event(ProgressEvent::Stage("calculating"));
    let started = Instant::now();
    let mut tried = Tried::default();
    let parts = without_calls(formulas::read(text));
    let ends = curve::ends(work.routed);
    let values: Vec<&Column> = parts.iter().filter_map(|p| if let Said::Value(c) = p { Some(c) } else { None }).collect();
    let draws: Vec<&String> = parts.iter().filter_map(|p| if let Said::Draw(d) = p { Some(d) } else { None }).collect();
    let mut defined: Vec<String> = values.iter().map(|c| c.name.clone()).collect();
    // A formula with a name that nobody gave is the curve, and the others are steps.
    let (mut steps, mut free): (Vec<&String>, Vec<(String, String)>) = Default::default();
    let against = ends.as_ref().and_then(|e| e.var.clone()).or_else(|| draws.iter().find_map(|d| curve::drawn(d, "")).map(|c| c.var));
    for f in parts.iter().filter_map(|p| if let Said::Formula(f) = p { Some(f) } else { None }) {
        let Some((name, right)) = f.split_once('=').map(|(l, r)| (l.trim().to_string(), r.trim().to_string())) else {
            steps.push(f);
            continue;
        };
        let names = law::names_in(&right);
        let moves = against.as_ref().is_some_and(|v| names.contains(v) && !defined.contains(v)) || free.iter().any(|(n, _)| names.contains(n));
        let loose = against.is_none() && curve::free_name(&right, &|n| n == "pi" || defined.iter().any(|d| d == n) || cgrm::science::lookup_codata(n).is_some()).is_some();
        if moves || loose {
            free.push((name, right));
        } else {
            defined.push(name);
            steps.push(f);
        }
    }
    let named = curve::equation(work.routed, &[]).map(|(name, _)| name);
    let mut shape = draws.iter().find_map(|d| curve::drawn(d, named.as_deref().unwrap_or("y"))).or_else(|| {
        let (name, code) = free.last()?;
        let var = against.clone().or_else(|| curve::free_name(code, &|n| n == "pi" || defined.iter().any(|d| d == n) || free.iter().any(|(f, _)| f == n)))?;
        let e = ends.as_ref()?;
        Some(Curve { name: name.clone(), code: code.clone(), var, from: e.from.clone(), to: e.to.clone() })
    });
    if let Some(shape) = &mut shape {
        if let Some((name, _)) = free.iter().find(|(name, right)| *name == shape.code || *right == shape.code) {
            shape.name = name.clone();
        }
        // y = v*t, where v goes with t too
        for _ in 0..free.len() {
            for (name, right) in &free {
                shape.code = law::renamed(&shape.code, name, &format!("({right})"));
            }
        }
        // When the curve variable was also asserted as a point value (e.g. R = 6.37e6 m; v = sqrt(2*G*M/R); curve(v, R, ...)),
        // expand the scalar step formula into the curve so `heights()` sweeps `shape.var` instead of a constant.
        let step_defs: Vec<(String, String)> = steps
            .iter()
            .filter_map(|f| f.split_once('=').map(|(l, r)| (l.trim().to_string(), r.trim().to_string())))
            .collect();
        for _ in 0..step_defs.len() {
            if law::names_in(&shape.code).iter().any(|n| n == &shape.var) {
                break;
            }
            for (name, right) in &step_defs {
                if law::names_in(&shape.code).iter().any(|n| n == name) && (law::names_in(right).iter().any(|n| n == &shape.var) || step_defs.iter().any(|(d, _)| law::names_in(right).iter().any(|n| n == d))) {
                    if shape.code.trim() == name {
                        shape.name = name.clone();
                    }
                    shape.code = law::renamed(&shape.code, name, &format!("({right})"));
                }
            }
        }
        // The ends of the question are right, and a model forgets their unit.
        if let Some(e) = ends.as_ref().filter(|e| e.var.as_ref().is_none_or(|v| *v == shape.var)) {
            (shape.from, shape.to) = (e.from.clone(), e.to.clone());
        }
    }
    let Some(mut shape) = shape else {
        tried.error = Some("Nothing is drawn yet: write curve(formula, variable, from, to), with the two ends of the plot.".to_string());
        turn.trace.push(TraceStep { round, raw_block: text.trim().to_string(), commands: Vec::new(), results: Vec::new(), kernel_ms: 0.0 });
        return tried;
    };
    tried.law = Some(format!("{} = {}", shape.name, shape.code));
    let unit = curve::unit_at(&shape.to);
    let asked = curve::points(work.routed, &shape.var, unit.as_deref());
    // What Lab reads in the question is right, and what the model works out of its own formula often isn't.
    let mut points = asked.clone();
    if asked.is_empty() {
        points.extend(draws.iter().filter_map(|d| curve::point(d)));
    } else {
        let mut needed = law::names_in(&format!("{} {} {}", shape.code, shape.from, shape.to));
        steps.reverse();
        steps.retain(|f| {
            let Some((name, right)) = f.split_once('=') else { return false };
            let used = needed.iter().any(|n| n == name.trim());
            if used {
                needed.extend(law::names_in(right));
            }
            used
        });
        steps.reverse();
    }
    let marks: Vec<String> = draws.iter().filter(|d| d.starts_with("mark(") && asked.is_empty()).map(|d| d.to_string()).collect();

    let eval = |code: &str| json!({"op": "eval", "code": code});
    let mut plan: Vec<Value> = values.iter().map(|c| assert_of(c)).collect();
    plan.extend(steps.iter().map(|f| eval(f)));
    // "10 s" is a value with a unit, and a formula only takes its name.
    let by_name = |text: &str, name: &str, plan: &mut Vec<Value>| match formulas::value(&format!("{name} = {text}")) {
        Some(c) if c.unit.is_some() => {
            plan.push(assert_of(&c));
            name.to_string()
        }
        _ => text.to_string(),
    };
    shape.from = by_name(&shape.from.clone(), &format!("{}_start", shape.var), &mut plan);
    shape.to = by_name(&shape.to.clone(), &format!("{}_end", shape.var), &mut plan);
    let (mut commands, mut results): (Vec<Value>, Vec<Value>) = Default::default();
    for command in plan {
        let (command, result) = calculated(registry, turn, command, on_event);
        if result["ok"] != true && tried.error.is_none() {
            tried.error = Some(refused(&command, &result));
        }
        commands.push(command);
        results.push(result);
    }

    // The heights between the two ends, to see where it passes a level or turns.
    if tried.error.is_none() {
        match heights(registry, turn, &shape) {
            Err(why) => tried.error = Some(if why.contains("DIMENSION") { format!("{why} Give every value of my question with its unit: R = 15 kohm.") } else { why }),
            Ok((lo, far, ys)) => {
                let part = |p: f64| (lo + p * (far.1 - lo)) / far.0;
                let mut more = Vec::new();
                let mut wanted = Vec::new();
                let (x, y) = (shape.var.clone(), shape.name.clone());
                let place_last = curve::asks_where(work.routed);
                for (i, point) in points.iter().enumerate() {
                    let n = i + 1;
                    match point {
                        Point::At(v) => {
                            let text = if v.parse::<f64>().is_ok() { unit.as_ref().map_or(v.clone(), |u| format!("{v} {u}")) } else { v.clone() };
                            let v = by_name(&text, &format!("{x}_{n}"), &mut more);
                            more.push(eval(&format!("{y}_{n} = {}", shape.with(&v))));
                            wanted.push(format!("mark({v})"));
                        }
                        Point::Reaches(level) => {
                            let level = by_name(level, &format!("{y}_{n}"), &mut more);
                            let height = match level_of(registry, turn, &more, &level) {
                                Ok(height) => height,
                                Err(why) => {
                                    tried.error.get_or_insert(why);
                                    continue;
                                }
                            };
                            let at = curve::crossings(&ys, height);
                            if at.is_empty() {
                                tried.error.get_or_insert(format!("Between its two ends this curve never gets to {level}. Check the formula and the ends."));
                            }
                            for (k, p) in at.iter().take(3).enumerate() {
                                let name = if at.len() == 1 { format!("{x}_{n}") } else { format!("{x}_{n}{}", ["a", "b", "c"][k]) };
                                more.push(eval(&format!("{name} = {}", shape.place(&level, part(*p)))));
                                wanted.push(format!("mark({name})"));
                            }
                        }
                        Point::Lowest | Point::Highest => {
                            let lowest = *point == Point::Lowest;
                            let Some((p, inside)) = curve::turning(&ys, lowest) else { continue };
                            let end = if lowest { "min" } else { "max" };
                            if !inside {
                                let side = if p == 0.0 { "start" } else { "end" };
                                tried.at_end.get_or_insert(format!("The {end}imum of this formula is only where the plot has its {side}, and I ask for a turn of the curve. Check that the formula has every value of my question."));
                            }
                            let place = if inside { shape.turn(part(p)) } else if p == 0.0 { shape.from.clone() } else { shape.to.clone() };
                            if place_last {
                                more.push(eval(&format!("{y}_{end} = {}", shape.with(&place))));
                                more.push(eval(&format!("{x}_{end} = {place}")));
                            } else {
                                more.push(eval(&format!("{x}_{end} = {place}")));
                                more.push(eval(&format!("{y}_{end} = {}", shape.with(&format!("{x}_{end}")))));
                            }
                            wanted.push(format!("mark({x}_{end})"));
                        }
                    }
                }
                let celsius = ["°C", "ºC", "degC", "℃"].iter().any(|u| work.routed.contains(u));
                for command in more {
                    let (mut command, mut result) = calculated(registry, turn, command, on_event);
                    // 25.2 mg and not 0.0000252 kg, and a time in the ms of the plot
                    if let Some(u) = result["unit"].as_str().filter(|u| command["op"] == "eval" && *u != "K" && *u != "degC") {
                        let own = unit.iter().chain(values.iter().filter_map(|c| c.unit.as_ref())).find(|own| same_kind(own, u));
                        if let Some(own) = own.filter(|own| *own != u) {
                            command["in"] = json!(own);
                            (command, result) = calculated(registry, turn, command, on_event);
                        }
                    }
                    // A question in °C wants its temperatures so. Under 200 K it is a difference.
                    if celsius && command["op"] == "eval" && result["unit"] == "K" && result["value"].as_f64().is_some_and(|v| v > 200.0) {
                        command["in"] = json!("degC");
                        (command, result) = calculated(registry, turn, command, on_event);
                    }
                    if result["ok"] != true && tried.error.is_none() {
                        tried.error = Some(refused(&command, &result));
                    }
                    commands.push(command);
                    results.push(result);
                }
                let marks = if wanted.is_empty() { marks } else { wanted };
                let base = shape.code_of_plot();
                let mut ways = if marks.is_empty() { vec![base.clone()] } else { vec![format!("{base}; {}", marks.join("; ")), base] };
                // A curve that changes too fast for one plot is drawn in a part, and the sheet says so.
                let whole = ways.len();
                let part = |n: i32| if shape.from == "0" { format!("({})/{n}", shape.to) } else { format!("{0} + ({1} - ({0}))/{n}", shape.from, shape.to) };
                ways.extend([2, 4, 8].map(|n| Curve { to: part(n), ..shape.clone() }.code_of_plot()));
                for (i, code) in ways.iter().enumerate() {
                    let result = registry.dispatch_command(&mut turn.ctx, &["sci", "canvas"], &json!({"op": "figure", "code": code}));
                    if result["ok"] == true {
                        turn.uses("canvas");
                        if let Some(drawn) = &turn.ctx.latest_figure {
                            on_event(ProgressEvent::LiveFigure(figure_outcome(drawn.clone())));
                        }
                        if i >= whole {
                            tried.part = Some(format!("The whole curve changes too fast for one plot, so this is its first part: 1/{}", 2 << (i - whole)));
                        }
                    } else if i + 1 < ways.len() && (i + 1 < whole || result["error"].as_str().is_some_and(|e| e.contains("too fast"))) {
                        continue;
                    } else {
                        let hint = result["hint"].as_str().map_or(String::new(), |h| format!(" {h}"));
                        tried.error.get_or_insert(format!("CGRM couldn't draw it: {}{hint}", result["error"].as_str().unwrap_or_default()));
                    }
                    commands.push(json!({"op": "figure", "code": code}));
                    results.push(result);
                    break;
                }
            }
        }
    }
    let gave = commands.iter().zip(&results).any(|(c, r)| c["op"] == "eval" && r["ok"] == true);
    if tried.error.is_none() && !gave && formulas::asks_a_number(work.routed) {
        tried.error = Some(formulas::NUMBER_TOO.to_string());
    }
    tried.doubt = registry.doubts(&commands, &results, question).into_iter().next().map(|(_, d)| d.text);
    let kernel_ms = started.elapsed().as_secs_f64() * 1000.0;
    turn.kernel_ms += kernel_ms;
    turn.trace.push(TraceStep { round, raw_block: text.trim().to_string(), commands, results, kernel_ms });
    tried
}

/// `T(t) = 21 + 67*exp(-k*t)`, and `T(t)` in what follows, with only the name.
fn without_calls(parts: Vec<Said>) -> Vec<Said> {
    let calls: Vec<(String, String)> = parts
        .iter()
        .filter_map(|p| if let Said::Formula(f) = p { f.split_once('=') } else { None })
        .filter_map(|(left, _)| {
            let (name, inside) = left.trim().strip_suffix(')')?.split_once('(')?;
            let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
            (word(name) && word(inside)).then(|| (left.trim().to_string(), name.to_string()))
        })
        .collect();
    let plain = |text: &str| calls.iter().fold(text.to_string(), |t, (call, name)| t.replace(call, name));
    parts
        .into_iter()
        .map(|p| match p {
            // v_2 = v(2) asks for a height of the curve.
            Said::Formula(f) => {
                let asks = f.split_once('=').and_then(|(_, right)| {
                    let (name, at) = plain(right).trim().strip_suffix(')')?.split_once('(').map(|(n, a)| (n.to_string(), a.to_string()))?;
                    (calls.iter().any(|(_, n)| *n == name) && !at.contains('(')).then(|| format!("at({at})"))
                });
                asks.map_or(Said::Formula(f), Said::Draw)
            }
            other => other,
        })
        .map(|p| match p {
            Said::Formula(f) => Said::Formula(plain(&f)),
            Said::Draw(d) => Said::Draw(plain(&d)),
            value => value,
        })
        .collect()
}

/// The sheet runs every command that worked, and a new try takes the place of the one before.
fn start_again(turn: &mut Turn) {
    for result in turn.trace.iter_mut().flat_map(|step| &mut step.results).filter(|r| r["ok"] == true) {
        *result = json!({"ok": false, "code": "REPLACED", "error": "The model wrote this command again."});
    }
    turn.ctx = TurnContext::new();
    turn.used.clear();
    turn.verified_math = None;
}

/// Runs one command of a calculation, as it was written in the end.
fn calculated(registry: &ModuleRegistry, turn: &mut Turn, mut command: Value, on_event: &mut dyn FnMut(ProgressEvent)) -> (Value, Value) {
    let mut result = registry.dispatch_command(&mut turn.ctx, &["sci"], &command);
    if let Some(code) = result.as_object_mut().and_then(|r| r.remove("written")) {
        command["code"] = code;
    }
    if result["ok"] == true && command["op"] == "eval" {
        turn.uses("sci");
        turn.verified_math = Some(result.clone());
        on_event(ProgressEvent::LiveMath(result.clone()));
    }
    (command, result)
}

fn assert_of(c: &Column) -> Value {
    let single = |v: &[f64]| if v.len() == 1 { json!(v[0]) } else { json!(v) };
    let mut command = json!({"op": "assert", "s": c.name, "r": "v", "o": single(&c.values)});
    if !c.err.is_empty() {
        command["err"] = single(&c.err);
    }
    if let Some(unit) = &c.unit {
        command["unit"] = json!(unit);
    }
    command
}

fn refused(command: &Value, result: &Value) -> String {
    let hint = result["hint"].as_str().map_or(String::new(), |h| format!(" {h}"));
    format!("CGRM refused `{}`: {}{hint}", command["code"].as_str().or(command["s"].as_str()).unwrap_or_default(), result["error"].as_str().unwrap_or("it is not right"))
}

/// A second engine with what was calculated so far, to try things that the sheet doesn't show.
fn beside(registry: &ModuleRegistry, turn: &Turn, more: &[Value]) -> TurnContext {
    let mut ctx = TurnContext::new();
    for command in turn.ctx.commands.iter().chain(more) {
        registry.dispatch_command(&mut ctx, &["sci"], command);
    }
    ctx
}

/// The height of a level in the units of CGRM.
fn level_of(registry: &ModuleRegistry, turn: &Turn, more: &[Value], level: &str) -> Result<f64, String> {
    let command = json!({"op": "eval", "code": level});
    let result = registry.dispatch_command(&mut beside(registry, turn, more), &["sci"], &command);
    result["value"].as_f64().ok_or_else(|| refused(&command, &result))
}

/// Where a curve starts, its far end with the last one, and its heights at 401 places between them.
type Heights = (f64, (f64, f64), Vec<f64>);

fn heights(registry: &ModuleRegistry, turn: &Turn, shape: &Curve) -> Result<Heights, String> {
    let mut ctx = beside(registry, turn, &[]);
    let mut number = |code: &str| {
        let command = json!({"op": "eval", "code": code});
        let result = registry.dispatch_command(&mut ctx, &["sci"], &command);
        match result["value"].as_f64() {
            Some(v) => Ok((v, result["unit"].as_str().map(str::to_string))),
            None => Err(refused(&command, &result)),
        }
    };
    let ((lo, _), (hi, unit)) = (number(&shape.from)?, number(&shape.to)?);
    if lo.partial_cmp(&hi) != Some(std::cmp::Ordering::Less) {
        return Err("A curve goes from a smaller value to a larger one.".to_string());
    }
    let (far, unit) = if shape.far() == shape.to { (hi, unit) } else { (lo, number(&shape.from)?.1) };
    let places: Vec<f64> = (0..=400).map(|i| lo + (hi - lo) * f64::from(i) / 400.0).collect();
    let mut list = json!({"op": "assert", "s": "u_", "r": "v", "o": places});
    if let Some(unit) = unit.filter(|u| u != "1") {
        list["unit"] = json!(unit);
    }
    registry.dispatch_command(&mut ctx, &["sci"], &list);
    let command = json!({"op": "eval", "code": shape.with("u_")});
    let result = registry.dispatch_command(&mut ctx, &["sci"], &command);
    let ys: Option<Vec<f64>> = result["value"].as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect());
    let told = json!({"op": "eval", "code": shape.code});
    ys.map(|ys| (lo, (far, hi), ys)).ok_or_else(|| if result["ok"] == true { format!("`{}` doesn't change with {}.", shape.code, shape.var) } else { refused(&told, &result) })
}

/// The commands, their results and what is said of them. `before` is what the model answered alone.
fn run_commands(
    work: Work,
    mut active_ids: Vec<&'static str>,
    before: Option<String>,
    mut turn: Turn,
    on_event: &mut dyn FnMut(ProgressEvent),
) -> Result<TurnOutcome, String> {
    let Work { cfg, history, prompt, routed, question, ref asked, registry, toggles, cancel, itself, explain } = work;
    let mut makes: Vec<&'static str> = active_ids.iter().copied().filter(|id| MAKERS.contains(id)).collect();
    makes.retain(|_| before.is_none() || wants_the_thing(routed));

    // The list of the others is here only when nothing that is open can make what the question asks for: with it always,
    // Coder 7B had the guide of a sound and asked for the drawings. The words of "haz una alarma que pita a 1000 Hz" call the calculations and not the sounds, so the model chooses.
    let makers: Vec<(&str, &str)> = closed(registry, toggles, &active_ids).into_iter().filter(|(id, _)| MAKERS.contains(id)).collect();
    let others = may_ask(&makers).filter(|_| before.is_none() && makes.is_empty() && asks_to_make(routed));
    let guide = |open: &[&'static str]| {
        let more = others.as_ref().filter(|_| !open.iter().any(|id| MAKERS.contains(id))).map_or(String::new(), |text| format!("\n\n{text}"));
        registry.build_system_prompt(open, routed) + &more
    };
    let mut conv = Vec::with_capacity(history.len() + 6);
    conv.push(ChatMsg {
        role: "system".into(),
        content: guide(&active_ids),
    });
    conv.extend_from_slice(history);
    conv.push(ChatMsg {
        role: "user".into(),
        content: asked.clone(),
    });
    if let Some(answer) = &before {
        conv.push(said("assistant", answer.as_str()));
        let thing = makes.iter().filter_map(|id| thing_of(id, routed)).collect::<Vec<_>>().join(" and the ");
        let make = if thing.is_empty() { String::new() } else { format!(" They must also make the {thing} that I asked for, because nothing has made it yet.") };
        conv.push(said("user", format!(
            "Nobody has checked that answer. Write the commands that work out its numbers and verdicts again from the data of my question, not from your answer.{make} Write them in <cgrm>[...]</cgrm>, and STOP."
        )));
    }

    let route_step = format!("Backpacks for this question: {}", active_ids.join(", "));
    turn.process_log.push(route_step.clone());
    on_event(ProgressEvent::ProcessStep(route_step));

    let mut failed: Vec<Value> = Vec::new();
    // How much of the conversation holds before the first commands that failed.
    let mut sound = conv.len();
    let mut reminded = false;
    // The doubt about the last commands, and the one that the model was already asked about.
    let mut doubt: Option<String> = None;
    let mut doubted: Option<String> = None;
    let mut again = cfg.clone();
    for round in 1..=MAX_TOOL_ROUNDS {
        let step_lbl = format!("Round {round} of {MAX_TOOL_ROUNDS}: the model writes its commands");
        turn.process_log.push(step_lbl.clone());
        on_event(ProgressEvent::Stage(if round > 1 { "correcting" } else if before.is_some() { "comparing" } else { "asking" }));
        on_event(ProgressEvent::ProcessStep(step_lbl));

        let comp = ask(&again, &conv, COMMANDS, Some("</cgrm>"), cancel, on_event)?;
        turn.add_completion(&comp);

        let more = wanted(&comp.content, registry, &closed(registry, toggles, &active_ids));
        if !more.is_empty() {
            let note = format!("The model asked for a backpack: {}", more.join(", "));
            on_event(ProgressEvent::ProcessStep(note.clone()));
            turn.process_log.push(note);
            active_ids.extend(more);
            // With its commands already written, there is nothing to teach.
            if !comp.content.contains("\"op\"") && round < MAX_TOOL_ROUNDS {
                conv[0].content = guide(&active_ids);
                conv.push(said("assistant", comp.content));
                conv.push(said("user", "It is open, and its guide is now with the others. Write all the commands for my question in <cgrm>[...]</cgrm> and STOP."));
                sound = conv.len();
                continue;
            }
        }

        let blocks = extract_cgrm_blocks(&comp.content);
        let tagged = comp.content.contains("<cgrm>");
        let whole = !comp.cut;
        let read = if tagged {
            blocks.iter().map(|b| commands::read(b, whole)).collect::<Result<Vec<_>, _>>().and_then(|w| match w.is_empty() {
                true => Err("The <cgrm> tag is empty.".to_string()),
                false => Ok(w),
            })
        } else if let Some(commands) = untagged(&comp.content, registry) {
            let note = "The model wrote its commands without the <cgrm> tags".to_string();
            turn.process_log.push(note.clone());
            on_event(ProgressEvent::ProcessStep(note));
            Ok(vec![commands::Written { commands, mended: false }])
        } else {
            let silent = only_thought(&comp, true) || sanitize_visible_reply(&comp.content).is_empty();
            if let Some(answer) = before.as_ref().filter(|_| silent) {
                return settle(&work, answer, turn, on_event);
            }
            if silent && !turn.used.is_empty() {
                // What it was asked to correct stays as it was, and what it calculated still needs its explanation.
                if let Some(last) = conv.last_mut() {
                    last.content.push_str("\n\n(Send no more commands. Answer my question now with the results that you already have, in its SAME language.)");
                }
                break;
            }
            if silent {
                turn.process_log.push("The model wrote no commands and no answer".into());
                return Ok(turn.finish(String::new(), TurnStatus::OnlyThought, question));
            }
            let clean = sanitize_visible_reply(&comp.content);
            if turn.used.is_empty() && claims_cgrm(&clean) && round < MAX_TOOL_ROUNDS {
                turn.process_log.push(INVENTED.into());
                conv.push(said("assistant", comp.content));
                conv.push(said("user", made_nothing()));
                sound = conv.len();
                continue;
            }
            if (itself || before.is_some() || !makes.is_empty()) && turn.used.is_empty() && !reminded && round < MAX_TOOL_ROUNDS {
                // Coder 7B asked for the sounds, got their guide, and said that it can't make sounds.
                reminded = true;
                turn.process_log.push("The model had its backpack and didn't use it, so Lab asked it again".into());
                conv.push(said("assistant", comp.content));
                conv.push(said("user", "Here you don't answer in words: CGRM does the work, and you only write its commands. Write the ones for my question in <cgrm>[...]</cgrm>, as in the examples, and STOP."));
                sound = conv.len();
                continue;
            }
            turn.process_log.push("The model answered without writing commands".into());
            if let Some(answer) = &before {
                return settle(&work, answer, turn, on_event);
            }
            on_event(ProgressEvent::StreamDelta(clean.clone()));
            let status = turn.used_status();
            return Ok(turn.finish(clean, status, question));
        };
        let written = match read {
            Ok(written) => written,
            Err(err) => {
                turn.unreadable(round, comp.content.clone(), &err);
                on_event(ProgressEvent::ProcessStep(format!("The commands could not be read: {err}")));
                if round < MAX_TOOL_ROUNDS {
                    // Without the text that failed: a small model that sees it copies it again.
                    if let Some(last) = conv.last_mut() {
                        last.content = format!(
                            "{}\n\n(Your last commands could not be read. {err} Write only <cgrm>[{{\"op\":...}}]</cgrm>, a JSON array of commands as in the examples.)",
                            last.content.split("\n\n(Your last commands").next().unwrap_or_default()
                        );
                    }
                    again.temperature = again.temperature.max(RETRY_TEMPERATURE);
                    continue;
                }
                if let Some(answer) = &before {
                    return settle(&work, answer, turn, on_event);
                }
                if turn.made_nothing() {
                    return answer_alone(cfg, history, prompt, turn, cancel, on_event);
                }
                conv.push(said("assistant", comp.content));
                conv.push(said("user", "I couldn't read that. Answer my question with the results that you already have, in its SAME language. Do NOT emit tags or commands."));
                break;
            }
        };
        if written.iter().any(|w| w.mended) {
            let note = "Lab mended the brackets or quotes that the model missed in its commands".to_string();
            turn.process_log.push(note.clone());
            on_event(ProgressEvent::ProcessStep(note));
        }
        let mut all_cmds: Vec<Value> = written.into_iter().flat_map(|w| w.commands).collect();

        if let Some(answer) = before.as_ref().filter(|_| all_cmds.is_empty()) {
            return settle(&work, answer, turn, on_event);
        }
        if all_cmds.is_empty() {
            let s = "The model needs no more commands".to_string();
            turn.process_log.push(s.clone());
            on_event(ProgressEvent::ProcessStep(s));
            conv.push(ChatMsg {
                role: "assistant".into(),
                content: comp.content,
            });
            conv.push(ChatMsg {
                role: "user".into(),
                content: "Then write the answer now, in the SAME language as my question, with the results above if there are any. Do NOT emit tags or commands.".to_string() + &still_doubtful(doubt.as_deref()),
            });
            break;
        }

        // The sheet runs every command that worked, and a corrected one takes the place of the doubtful one.
        if doubted.is_some() {
            for (i, _) in doubts_of_last(registry, &turn.trace, question) {
                turn.trace.last_mut().unwrap().results[i] = json!({"ok": false, "code": "REPLACED", "error": "The model wrote this command again."});
            }
        }

        let t_exec = Instant::now();
        let mut step_results = Vec::with_capacity(all_cmds.len());
        let mut had_error = false;
        let mut round_canvas_ms = 0.0;
        turn.ctx.start_round();
        let solids = all_cmds.iter().filter(|c| c["op"] == "solid").count();
        let asked_for = all_cmds.clone();
        for cmd in &mut all_cmds {
            if cmd["op"] == "assert" && cmd["o"].is_array() && !gives_unit(question, cmd["unit"].as_str().unwrap_or_default()) {
                cmd.as_object_mut().unwrap().remove("unit");
            }
            let op_name = cmd.get("op").and_then(|o| o.as_str()).unwrap_or("");
            let owner = registry.owner(op_name).filter(|id| active_ids.contains(id));
            on_event(ProgressEvent::Stage(match owner {
                Some("canvas") => "drawing",
                Some("sci") | None => "calculating",
                Some("logic") => "checking",
                Some(_) => "making",
            }));
            let t_cmd = Instant::now();
            let mut res = registry.dispatch_command(&mut turn.ctx, &active_ids, cmd);
            let better = res.as_object_mut().and_then(|r| r.remove("written"));
            let ok = res["ok"].as_bool().unwrap_or(false);
            let kind = res.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            if !ok {
                had_error = true;
            } else if matches!(kind, "canvas" | "figure") {
                turn.uses("canvas");
                let ms = t_cmd.elapsed().as_secs_f64() * 1000.0;
                round_canvas_ms += ms;
                turn.canvas_ms += ms;
                let done_msg = format!("CGRM-Canvas drew the {kind} in {ms:.1} ms");
                turn.process_log.push(done_msg.clone());
                on_event(ProgressEvent::ProcessStep(done_msg));
                match (kind, &turn.ctx.latest_canvas, &turn.ctx.latest_figure) {
                    ("canvas", Some((_, _, render)), _) => {
                        on_event(ProgressEvent::LiveCanvas { render: render.clone() });
                    }
                    ("figure", _, Some(drawn)) => {
                        on_event(ProgressEvent::LiveFigure(figure_outcome(drawn.clone())));
                    }
                    _ => {}
                }
            } else if matches!(op_name, "assert" | "eval" | "query" | "state") {
                turn.uses("sci");
                if op_name == "eval" {
                    turn.verified_math = Some(res.clone());
                    on_event(ProgressEvent::LiveMath(res.clone()));
                    let m_msg = format!("CGRM-Sci calculated a {kind} result");
                    turn.process_log.push(m_msg.clone());
                    on_event(ProgressEvent::ProcessStep(m_msg));
                }
            } else if let Some(id) = owner {
                turn.uses(id);
                let msg = format!("CGRM {id} answered: {}", res["verdict"].as_str().unwrap_or(kind));
                turn.process_log.push(msg.clone());
                on_event(ProgressEvent::ProcessStep(msg));
            }
            if ok && op_name == "solid" && cmd.get("parts").is_none() && solids > 1 {
                res["note"] = json!("Built apart from the other solids, so whether they fit or collide was NOT checked. For that, send one command with \"parts\".");
            }
            if let Some(code) = better {
                let note = "Lab corrected how a command was written".to_string();
                turn.process_log.push(note.clone());
                on_event(ProgressEvent::ProcessStep(note));
                cmd["code"] = code;
            }
            step_results.push(res);
        }
        let step_ms = t_exec.elapsed().as_secs_f64() * 1000.0;
        turn.kernel_ms += (step_ms - round_canvas_ms).max(0.0);
        let res_json = for_the_model(&step_results);
        let same_mistake = had_error && asked_for == failed;
        failed = asked_for;
        turn.trace.push(TraceStep {
            round,
            raw_block: blocks.join("\n"),
            commands: all_cmds,
            results: step_results,
            kernel_ms: (step_ms * 1000.0).round() / 1000.0,
        });

        if same_mistake {
            // One copy of a mistake is enough to correct it, and two teach it.
            conv.truncate(sound);
        }
        conv.push(ChatMsg {
            role: "assistant".into(),
            content: comp.content,
        });
        doubt = turn.trace.last().and_then(|step| {
            if !had_error && step.commands.iter().all(|c| c["op"] == "assert") {
                return Some("These commands only declare the values, and nothing is calculated: add an eval with the formula of what I ask for.".to_string());
            }
            doubts_of_last(registry, &turn.trace, question).into_iter().next().map(|(_, d)| d.text).or_else(|| left_out(&step.results))
        });
        if had_error && round < MAX_TOOL_ROUNDS {
            let retry_msg = format!("The engine refused a command in round {round}, so the model corrects it");
            turn.process_log.push(retry_msg.clone());
            on_event(ProgressEvent::ProcessStep(retry_msg));
            // A wrong formula that the engine accepts goes in the same message, or the model would only mend the rest.
            // A name that a refused command gave is still there, so its factor would go on in the next one.
            let refused = turn.trace.last().into_iter().flat_map(|s| s.commands.iter().zip(&s.results)).filter(|(_, r)| r["ok"] == false);
            let factor = refused.filter_map(|(c, _)| by_hand(c["code"].as_str().filter(|_| c["op"] == "eval")?, question)).next();
            let also = doubt.clone().or(factor).map_or(String::new(), |why| format!(" Besides, {why}"));
            doubted = doubt.clone().or(doubted);
            conv.push(ChatMsg {
                role: "user".into(),
                content: format!(
                    "<res>{res_json}</res>\nOne or more commands returned ok=false.{}{also} Emit a corrected <cgrm>[...]</cgrm> JSON array with all the commands, and STOP.",
                    if same_mistake { " These are the SAME commands as before, and they fail in the same way: change what \"error\" says." } else { "" }
                ),
            });
            if same_mistake {
                again.temperature = again.temperature.max(RETRY_TEMPERATURE);
            }
            continue;
        } else if let Some(answer) = before.as_ref().filter(|_| had_error) {
            return settle(&work, answer, turn, on_event);
        } else if round == MAX_TOOL_ROUNDS && turn.made_nothing() {
            return answer_alone(cfg, history, prompt, turn, cancel, on_event);
        } else if had_error {
            conv.push(ChatMsg {
                role: "user".into(),
                content: format!(
                    "<res>{res_json}</res>\nThe last round returned an error (ok=false). In the SAME language as my question, answer with the results that you have, and say in plain words what CGRM could not do. What is missing you can work out yourself, step by step, if you say that CGRM didn't check it. Do NOT emit tags or commands.{}",
                    still_doubtful(doubt.as_deref())
                ),
            });
            break;
        }
        if let Some(why) = doubt.clone().filter(|_| doubt != doubted && round < MAX_TOOL_ROUNDS) {
            doubted = Some(why.clone());
            let note = format!("Lab doubts a command and asks the model again: {why}");
            turn.process_log.push(note.clone());
            on_event(ProgressEvent::ProcessStep(note));
            conv.push(said("user", format!(
                "<res>{res_json}</res>\n{why} Send all the commands again, corrected, in <cgrm>[...]</cgrm> and STOP. If they were right as they are, write only <cgrm>[]</cgrm>."
            )));
            sound = conv.len();
            continue;
        }
        let missing = not_made(&makes, &turn.used, routed).filter(|_| !reminded && round < MAX_TOOL_ROUNDS);
        if let Some(thing) = missing {
            reminded = true;
            let note = format!("No command made the {thing}, so Lab asks the model for it");
            turn.process_log.push(note.clone());
            on_event(ProgressEvent::ProcessStep(note));
            conv.push(said("user", format!(
                "<res>{res_json}</res>\nIf my question also asks for a {thing}, no command has made it yet: send it now in <cgrm>[...]</cgrm> and STOP. If it doesn't, write only <cgrm>[]</cgrm>."
            )));
            sound = conv.len();
        } else if let Some(answer) = &before {
            return settle(&work, answer, turn, on_event);
        } else if !explain {
            break;
        } else {
            conv.push(ChatMsg {
                role: "user".into(),
                content: format!(
                    "Results of the CGRM engine:\n<res>{res_json}</res>\nNow answer me in the SAME language as my question. Start with the answer itself, without repeating my question, and then add what helps to understand it (theory, equations or steps if I asked for them). Use ONLY the numbers, units and verdicts above, and don't list the ones that I didn't ask for. The results are only about the commands as you wrote them: if they left out a part of my question, work that part out yourself and say that CGRM didn't check it. Do NOT emit <cgrm> or <res> tags.{}{}{}",
                    // Small models speak of the letters of their own formula, and of the question of an example.
                    if turn.used.contains(&"audio") { " For the sound, tell me in everyday words what I hear and why it sounds like that, with no names of fields and no letters of your formula." } else { "" },
                    if prompt.chars().count() < 200 { format!(" My question was: {prompt}") } else { String::new() },
                    still_doubtful(doubt.as_deref())
                ),
            });
            break;
        }
    }

    // The thing is here, with its measures or with what Lab doubts of it, and nobody asked for words.
    if !explain && makes.iter().any(|id| turn.used.contains(id)) {
        // The number of a piece in doubt is in doubt too.
        let (commands, results) = turn.ran();
        let doubted = formulas::asks_a_number(prompt) && turn.used.contains(&"solid") && !registry.doubts(&commands, &results, prompt).is_empty();
        if doubted || asks_what_nobody_measured(prompt, &turn.used) {
            // The octaves that a sound goes up, or what the piece costs: the number is the model's.
            let why = if doubted { "The piece is in doubt, so the model answers the number alone" } else { "CGRM made it, and doesn't measure what the question asks, so the model answers that alone" };
            turn.process_log.push(why.into());
            on_event(ProgressEvent::Stage("writing"));
            let mut msgs = history.to_vec();
            msgs.push(said("user", prompt));
            let alone = ask(cfg, &msgs, ALONE, None, cancel, on_event)?;
            turn.add_completion(&alone);
            return Ok(turn.end_with(Answered::alone(&sanitize_visible_reply(&alone.content)), question));
        }
        let status = turn.used_status();
        return Ok(turn.finish(String::new(), status, question));
    }

    // Stream final synthesis turn
    let synth_msg = "The model writes the explanation".to_string();
    turn.process_log.push(synth_msg.clone());
    on_event(ProgressEvent::Stage("writing"));
    on_event(ProgressEvent::ProcessStep(synth_msg));
    let final_comp = ask(cfg, &conv, EXPLANATION, None, cancel, on_event)?;
    turn.add_completion(&final_comp);

    let reply = sanitize_visible_reply(&final_comp.content);
    let status = match turn.used_status() {
        TurnStatus::NotUsed if reply.is_empty() => TurnStatus::OnlyThought,
        status => status,
    };
    Ok(turn.finish(reply, status, question))
}

/// Ends a question that the model answered alone first. If CGRM gives something else, the model says which of the two
/// reads the question right: its commands can be as wrong as its answer, so the sheet shows both.
fn settle(work: &Work, answer: &str, mut turn: Turn, on_event: &mut dyn FnMut(ProgressEvent)) -> Result<TurnOutcome, String> {
    let (commands, results) = turn.ran();
    let doubts = work.registry.doubts(&commands, &results, work.question);
    let agreed = agree(answer, &commands, &results, work.question, !doubts.is_empty());
    turn.process_log.push(match agreed.state {
        Agreement::Checked => "CGRM gives the same as the answer".into(),
        Agreement::Part => "CGRM gives the same as a part of the answer".into(),
        Agreement::Differs => "CGRM gives something else, so the model looks at both".into(),
        Agreement::Unchecked => "CGRM could not check the answer".into(),
    });
    let mut answered = Answered::alone(answer);
    if agreed.state == Agreement::Differs {
        on_event(ProgressEvent::Stage("revising"));
        let doubt = doubts.first().map_or(String::new(), |(_, d)| format!(" Lab has a doubt about the commands: {}", d.text));
        let mut msgs = work.history.to_vec();
        msgs.push(said("user", work.prompt));
        msgs.push(said("assistant", answer));
        msgs.push(said("user", format!(
            "To check that answer, these commands ran in CGRM:\n<cgrm>{}</cgrm>\n<res>{}</res>\nThe result isn't in your answer. CGRM calculates well, but the commands can be wrong, and so can your answer: read my question again and find which of the two does what it asks.{doubt} Tell me in six lines at most, in the SAME language as my question: first the right answer, with its number and its unit, and then what was wrong in the other one, in everyday words. Do NOT emit tags, commands or JSON.",
            json!(commands), for_the_model(&results)
        )));
        match ask(work.cfg, &msgs, REVISION, None, work.cancel, on_event) {
            Ok(comp) => {
                turn.add_completion(&comp);
                let text = sanitize_visible_reply(&comp.content);
                if !text.is_empty() {
                    answered.corrected = takes_it(&text, &agreed, &commands, &results, work.question);
                    answered.revision = Some(text);
                }
            }
            Err(why) => turn.process_log.push(format!("The check stopped: {why}")),
        }
    }
    Ok(turn.end_with(answered, work.question))
}

/// When no command gave a result, the person still has a question. The model answers it as it would with no backpack,
/// without the guides and the errors in front, and the sheet says that nobody checked it.
fn answer_alone(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    mut turn: Turn,
    cancel: &Arc<AtomicBool>,
    on_event: &mut dyn FnMut(ProgressEvent),
) -> Result<TurnOutcome, String> {
    let note = "CGRM gave no result for it, so the model answers alone".to_string();
    turn.process_log.push(note.clone());
    on_event(ProgressEvent::Stage("writing"));
    on_event(ProgressEvent::ProcessStep(note));
    let mut msgs = history.to_vec();
    msgs.push(said("user", prompt));
    let comp = ask(cfg, &msgs, ALONE, None, cancel, on_event)?;
    turn.add_completion(&comp);
    let reply = sanitize_visible_reply(&comp.content);
    // Values that the engine only took are no use of it.
    turn.used.clear();
    let status = if reply.is_empty() { TurnStatus::OnlyThought } else { turn.used_status() };
    Ok(turn.finish(reply, status, &conversation(history, prompt)))
}

fn pct_delta(baseline: u64, with_cgrm: u64) -> Option<f64> {
    if baseline == 0 {
        return None;
    }
    let diff = (with_cgrm as f64 - baseline as f64) / (baseline as f64) * 100.0;
    Some((diff * 10.0).round() / 10.0)
}

/// Writes the explanation of some results: the first one, or another if the person `changed` them in the sheet.
/// The model asks for nothing here.
#[allow(clippy::too_many_arguments)]
pub fn explain_again<F: FnMut(ProgressEvent)>(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    commands: &[Value],
    results: &[Value],
    changed: bool,
    cancel: &Arc<AtomicBool>,
    mut on_event: F,
) -> Result<CompletionResult, String> {
    let mut conv = history.to_vec();
    let json = |v: &[Value]| serde_json::to_string(v).unwrap_or_default();
    let user = |content: String| ChatMsg { role: "user".into(), content };
    conv.push(user(prompt.to_string()));
    if !changed {
        conv[history.len()].content = format!(
            "{prompt}\n\nCGRM already calculated it. Its commands and results:\n<cgrm>{}</cgrm>\n<res>{}</res>\nExplain the result to me in the SAME language as my question, and briefly: start with the answer, then how it comes out and what else I asked. Use ONLY the numbers and units above. Do NOT emit <cgrm> or <res> tags.",
            json(commands), for_the_model(results)
        );
    } else {
        conv.push(ChatMsg { role: "assistant".into(), content: format!("<cgrm>{}</cgrm>", json(commands)) });
        conv.push(user(format!(
        "I changed the data or the statements, so these commands and results replace the ones of the question:\n<cgrm>{}</cgrm>\n<res>{}</res>\nWrite the explanation for them, in the SAME language as my question, using ONLY the numbers, units and verdicts above. Do NOT emit <cgrm> or <res> tags.",
        json(commands),
        json(results)
        )));
    }
    on_event(ProgressEvent::Stage("writing"));
    let mut done = ask(cfg, &conv, EXPLANATION, None, cancel, &mut on_event)?;
    done.content = sanitize_visible_reply(&done.content);
    // An empty text would take the place of the explanation that is there.
    if done.content.is_empty() {
        return Err("The model wrote no explanation.".into());
    }
    Ok(done)
}

#[allow(clippy::too_many_arguments)]
pub fn run_compare(
    cfg: &EndpointConfig,
    history: &[ChatMsg],
    prompt: &str,
    given: &[Value],
    toggles: &ModuleToggles,
    registry: &Arc<ModuleRegistry>,
    cancel: &Arc<AtomicBool>,
    tx: Sender<ProgressEvent>,
) {
    let cfg_off = cfg.clone();
    let hist_off = history.to_vec();
    let prompt_off = prompt.to_string();
    let reg_off = Arc::clone(registry);
    let cancel_off = Arc::clone(cancel);
    let tx_off = tx.clone();

    let t_off = thread::spawn(move || {
        let off_toggles = ModuleToggles {
            sci: false,
            canvas: false,
            mode: RoutingMode::Off,
            ..Default::default()
        };
        let res = run_turn(&cfg_off, &hist_off, &prompt_off, &off_toggles, &reg_off, &cancel_off, |ev| {
            if let ProgressEvent::StreamDelta(d) = ev {
                let _ = tx_off.send(ProgressEvent::CompareDelta { is_on: false, text: d });
            }
        });
        if res.is_err() {
            cancel_off.store(true, Ordering::Relaxed);
        }
        res
    });

    let cfg_on = cfg.clone();
    let hist_on = history.to_vec();
    let prompt_on = prompt.to_string();
    let given_on = given.to_vec();
    let mut on_toggles = toggles.clone();
    if on_toggles.mode == RoutingMode::Off {
        on_toggles.mode = RoutingMode::Auto;
    }
    let reg_on = Arc::clone(registry);
    let cancel_on = Arc::clone(cancel);
    let tx_on = tx.clone();

    let t_on = thread::spawn(move || {
        let res = run_turn_with(&cfg_on, &hist_on, &prompt_on, &given_on, &on_toggles, &reg_on, &cancel_on, |ev| {
            if let ProgressEvent::StreamDelta(d) = ev {
                let _ = tx_on.send(ProgressEvent::CompareDelta { is_on: true, text: d });
            }
        });
        if res.is_err() {
            cancel_on.store(true, Ordering::Relaxed);
        }
        res
    });

    let res_off = t_off.join().unwrap_or_else(|_| Err("Baseline thread panicked.".into()));
    let res_on = t_on.join().unwrap_or_else(|_| Err("Backpack thread panicked.".into()));

    let outcome = match (res_off, res_on) {
        (Ok(off), Ok(on)) => {
            let cgrm_used = matches!(on.status, TurnStatus::CgrmUsed(_));
            let total_delta = if cgrm_used {
                pct_delta(off.usage.total_tokens, on.usage.total_tokens)
            } else {
                None
            };
            let out_delta = if cgrm_used {
                pct_delta(off.usage.completion_tokens, on.usage.completion_tokens)
            } else {
                None
            };
            let off_check = on.number_check.is_some().then(|| check_reply(&off.reply, &on.trace, &conversation(history, prompt)));
            Ok(CompareOutcome {
                off,
                on,
                off_check,
                total_token_delta_pct: total_delta,
                out_token_delta_pct: out_delta,
            })
        }
        (Err(e), _) | (_, Err(e)) => Err(e),
    };
    let _ = tx.send(ProgressEvent::CompareDone(outcome));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn spawn_scripted_server(responses: Vec<(bool, String, u64, u64)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let reqs_c = Arc::clone(&reqs);
        let queue = Arc::new(Mutex::new(responses));
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if expected_total.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdr = String::from_utf8_lossy(&raw[..pos]);
                            let cl = hdr
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + cl);
                        }
                    }
                    if let Some(tot) = expected_total {
                        if raw.len() >= tot {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&raw).to_string();
                reqs_c.lock().unwrap().push(req);
                let next = {
                    let mut q = queue.lock().unwrap();
                    if q.is_empty() {
                        (false, "done".to_string(), 10, 5)
                    } else {
                        q.remove(0)
                    }
                };
                let (as_sse, text, pt, ct) = next;
                let resp = if as_sse {
                    let c_json = serde_json::to_string(&text).unwrap();
                    let body = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":{c_json}}}}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{pt},\"completion_tokens\":{ct},\"total_tokens\":{}}}}}\n\ndata: [DONE]\n\n",
                        pt + ct
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = json!({
                        "choices": [{"message": {"role": "assistant", "content": text}}],
                        "usage": {"prompt_tokens": pt, "completion_tokens": ct, "total_tokens": pt + ct}
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        });
        (format!("http://{addr}/v1"), reqs)
    }

    /// A server whose model thinks whatever it is asked. Each answer is its thinking, its text and why it ended.
    fn thinking_server(answers: Vec<(&'static str, &'static str, &'static str)>) -> (EndpointConfig, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked_c = Arc::clone(&asked);
        thread::spawn(move || {
            let mut answers = answers.into_iter();
            for mut s in listener.incoming().flatten() {
                let (mut raw, mut piece) = (Vec::new(), [0u8; 4096]);
                let body = loop {
                    let n = s.read(&mut piece).unwrap_or(0);
                    raw.extend_from_slice(&piece[..n]);
                    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    if let Some(body) = at.and_then(|at| serde_json::from_slice::<Value>(&raw[at..]).ok()) {
                        break body;
                    }
                    if n == 0 {
                        break Value::Null;
                    }
                };
                let (thinks, says, ends) = answers.next().unwrap_or(("", "done", "stop"));
                asked_c.lock().unwrap().push(body);
                let sse = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"reasoning_content": thinks}}]}),
                    json!({"choices": [{"delta": {"content": says}, "finish_reason": ends}]})
                );
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len());
            }
        });
        (EndpointConfig { base_url: format!("http://{addr}/v1"), ..Default::default() }, asked)
    }

    /// A question that goes through the commands, whatever its words say, and whose result the model explains.
    fn with_commands(cfg: &EndpointConfig, prompt: &str, registry: &ModuleRegistry, cancel: &Arc<AtomicBool>, mut on_event: impl FnMut(ProgressEvent)) -> Result<TurnOutcome, String> {
        let toggles = ModuleToggles::default();
        let ids = registry.active_ids_for_prompt(prompt, &toggles);
        let work = Work { cfg, history: &[], prompt, routed: prompt, question: prompt, asked: prompt.to_string(), registry, toggles: &toggles, cancel, itself: false, explain: true };
        run_commands(work, ids, None, Turn::new(), &mut on_event)
    }

    fn turn_of(cfg: &EndpointConfig, prompt: &str) -> TurnOutcome {
        let (reg, cancel) = (ModuleRegistry::default_scientific(), Arc::new(AtomicBool::new(false)));
        with_commands(cfg, prompt, &reg, &cancel, |_| {}).expect("a turn")
    }

    #[test]
    fn a_model_that_runs_out_of_space_thinking_gets_a_second_chance() {
        let commands = r#"<cgrm>[{"op":"eval","code":"6 * 7"}]</cgrm>"#;
        let (cfg, asked) = thinking_server(vec![("First I assert, then ñ I evaluate 6 * 7.", "", "length"), ("Ok.", commands, "stop"), ("It is 42.", "42.", "stop")]);
        let out = turn_of(&cfg, "Compute 6 * 7");
        assert_eq!((out.status, out.reply.as_str()), (TurnStatus::CgrmUsed(vec!["sci".into()]), "42."));
        assert!(out.thinking.contains("First I assert") && out.process_log.iter().any(|l| l == ONLY_THOUGHT));
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0]["chat_template_kwargs"]["enable_thinking"], false);
        assert!(asked[0]["max_tokens"].as_u64().unwrap() > 4096, "room for a model that thinks anyway");
        let last = |i: usize| asked[i]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
        assert!(last(1).starts_with("Compute 6 * 7") && last(1).contains("I evaluate 6 * 7."));
        assert!(!last(2).contains("Your notes"), "the notes are for that time only");
    }

    #[test]
    fn a_model_that_only_thinks_is_told_as_it_is() {
        for answers in [vec![("Let me think.", "", "length"), ("Let me think more.", "", "length")], vec![("", "I need to assert the values first", "length"), ("", "and then I need to", "length")]] {
            let (cfg, asked) = thinking_server(answers);
            let out = turn_of(&cfg, "Compute 6 * 7");
            assert_eq!((out.status, out.reply.as_str()), (TurnStatus::OnlyThought, ""));
            assert_eq!(asked.lock().unwrap().len(), 2);
        }
        let (cfg, _) = thinking_server(vec![("Easy.", "It is 42.", "stop")]);
        let out = turn_of(&cfg, "Compute 6 * 7");
        assert_eq!((out.status, out.reply.as_str()), (TurnStatus::NotUsed, "It is 42."));
        assert_eq!(tail("añb", 2), "b");
    }

    #[test]
    fn what_was_calculated_is_explained_when_a_correction_never_comes() {
        let fit = r#"<cgrm>[{"op":"assert","s":"x","r":"v","o":[1,2,3,4]},{"op":"assert","s":"y","r":"v","o":[2.1,3.9,6.2,7.8]},{"op":"eval","code":"f = fit_line(x, y)"}]</cgrm>"#;
        let (cfg, _) = thinking_server(vec![("", fit, "stop"), ("Hmm.", "", "length"), ("Hmm.", "", "length"), ("", "The slope is 1.94.", "stop")]);
        let out = turn_of(&cfg, "Plot x = 1, 2, 3, 4; y = 2.1, 3.9, 6.2, 7.8 with its line");
        assert_eq!((out.status, out.reply.as_str()), (TurnStatus::CgrmUsed(vec!["sci".into()]), "The slope is 1.94."));
    }

    #[test]
    fn test_passive_bypass_zero_system_injection() {
        let (base, reqs) = spawn_scripted_server(vec![(true, "Entropy measures disorder.".into(), 20, 6)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = run_turn(&cfg, &[], "What is entropy in one sentence?", &ModuleToggles::default(), &reg, &cancel, |_| {}).expect("passive");
        assert_eq!(out.status, TurnStatus::PassiveBypassed);
        assert_eq!(out.usage.total_tokens, 26);
        let captured = reqs.lock().unwrap();
        assert!(!captured[0].contains("CGRM") && !captured[0].contains("system"), "alone is alone, and Lab's words cost nothing");
        let (base, reqs) = spawn_scripted_server(vec![(true, "Entropy measures disorder.".into(), 20, 6)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let off = ModuleToggles { mode: RoutingMode::Off, ..Default::default() };
        run_turn(&cfg, &[], "What is entropy in one sentence?", &off, &reg, &cancel, |_| {}).expect("off");
        assert!(!reqs.lock().unwrap()[0].contains("CGRM"), "alone is alone");
    }

    #[test]
    fn a_question_that_no_command_solves_still_gets_an_answer() {
        let bad = r#"<cgrm>[{"op":"assert","s":"x","r":"v","o":3},{"op":"eval","code":"wobble(x)"}]</cgrm>"#;
        let (base, reqs) = spawn_scripted_server(vec![
            (false, bad.into(), 400, 60), (false, bad.replace("wobble", "wibble"), 400, 60), (false, bad.into(), 400, 60), (true, "Step by step, it is 12.".into(), 30, 20),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let out = with_commands(&cfg, "Calculate the wobble of 3.", &ModuleRegistry::default_scientific(), &Arc::new(AtomicBool::new(false)), |_| {}).expect("an answer");
        assert_eq!((out.reply.as_str(), &out.status), ("Step by step, it is 12.", &TurnStatus::NotUsed), "{:?}", out.process_log);
        assert!(out.number_check.is_none());
        let asked = reqs.lock().unwrap();
        assert!(!asked[3].contains("<cgrm>") && !asked[3].contains("wobble(x)"), "the last one goes with no guide and no errors");
    }

    #[test]
    fn a_model_that_has_its_backpack_and_refuses_is_asked_again() {
        let tone = r#"<cgrm>[{"op":"audio","duration_s":1,"math_code":"s = 0.5*exp(-5*t)*sin(tau*900*t); l = s; r = s"}]</cgrm>"#;
        let (base, reqs) = spawn_scripted_server(vec![
            (true, "need audio".into(), 90, 6), (false, "I'm a text assistant and I can't make sounds.".into(), 400, 60), (false, tone.into(), 500, 60),
            (true, "A short high note that fades.".into(), 600, 12),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let out = run_turn(&cfg, &[], "Imagine a drop that falls in a cave. Make it, and explain it.", &ModuleToggles::default(), &ModuleRegistry::default_scientific(), &Arc::new(AtomicBool::new(false)), |_| {}).expect("asked again");
        assert_eq!((out.reply.as_str(), &out.status), ("A short high note that fades.", &TurnStatus::CgrmUsed(vec!["audio".into()])), "{:?}", out.process_log);
        assert!(reqs.lock().unwrap()[2].contains("you only write its commands"));
    }

    #[test]
    fn a_model_can_ask_for_a_backpack_that_the_words_did_not_call() {
        let tone = r#"<cgrm>[{"op":"audio","duration_s":1,"math_code":"s = 0.5*exp(-5*t)*sin(tau*900*t); l = s; r = s"}]</cgrm>"#;
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        for first in ["<cgrm>need audio</cgrm>", "need audio", tone] {
            let (base, reqs) = spawn_scripted_server(vec![(true, first.into(), 90, 6), (false, tone.into(), 400, 60), (true, "A short high note that fades.".into(), 500, 12)]);
            let cfg = EndpointConfig { base_url: base, ..Default::default() };
            let mut shown = String::new();
            let out = run_turn(&cfg, &[], "Imagine a drop that falls in a cave. Make it, and explain it.", &ModuleToggles::default(), &reg, &cancel, |e| {
                if let ProgressEvent::StreamDelta(text) = e {
                    shown.push_str(&text);
                }
            })
            .expect("asked for");
            assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["audio".into()]), "{:?}", out.process_log);
            assert_eq!((out.reply.as_str(), shown.as_str()), ("A short high note that fades.", "A short high note that fades."));
            assert!(out.process_log.iter().any(|l| l == "The model asked for a backpack: audio"));
            let captured = reqs.lock().unwrap();
            assert!(captured[1].contains("Makes a sound and measures it") && !captured[0].contains("Makes a sound and measures it"), "only then it gets the guide");
        }
    }

    #[test]
    fn test_multi_round_self_correction_and_token_sum() {
        let (base, _) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"assert","s":"d","r":"v","o":10,"unit":"m"},{"op":"assert","s":"t","r":"v","o":2,"unit":"s"},{"op":"eval","code":"d+t"}]</cgrm>"#.into(), 50, 30),
            (false, r#"<cgrm>[{"op":"assert","s":"d","r":"v","o":10,"unit":"m"},{"op":"assert","s":"t","r":"v","o":2,"unit":"s"},{"op":"eval","code":"d/t"}]</cgrm>"#.into(), 90, 28),
            (true, "Verified velocity is 5 m/s.".into(), 130, 10),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "Compute d = 10 m, t = 2 s velocity", &reg, &cancel, |_| {}).expect("self-correct");
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["sci".into()]));
        assert_eq!(out.usage.prompt_tokens, 270);
        assert_eq!(out.usage.completion_tokens, 68);
        assert_eq!(out.usage.total_tokens, 338);
        assert_eq!(out.verified_math.as_ref().unwrap()["unit"], "m/s");
    }

    #[test]
    fn test_combined_sci_and_canvas_turn() {
        let (base, _) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"assert","s":"rad","r":"v","o":0.35},{"op":"eval","code":"2*pi*rad"},{"op":"canvas","code":"c=circle(x,y,0,0,rad); r=c; g=c*0.8; b=0.2"}]</cgrm>"#.into(), 60, 40),
            (true, "Circumference computed and circle drawn.".into(), 110, 12),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "Compute 2*pi*0.35 and draw the circle", &reg, &cancel, |_| {}).expect("combined");
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["sci".into(), "canvas".into()]));
        assert!(out.verified_math.is_some());
        assert!(out.canvas_render.is_some());
    }

    #[test]
    fn test_truncated_cgrm_json_surfaces_error() {
        let (base, _) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"canvas","code":"r=x"#.into(), 60, 450),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "Draw the solar system", &reg, &cancel, |_| {}).expect("trunc");
        assert!(matches!(out.status, TurnStatus::CompilerTruncated(_)));
        assert!(!out.trace.is_empty());
    }

    #[test]
    fn commands_that_cannot_be_read_get_a_second_chance() {
        let (base, reqs) = spawn_scripted_server(vec![
            (false, "<cgrm>[A is a knave and B is a knight.]</cgrm>".into(), 40, 12),
            (false, r#"<cgrm>[{"op":"sat","formula":"(A <-> !B) && (B <-> (A && B))"]</cgrm>"#.into(), 90, 30),
            (true, "A is a knight and B a knave.\n<cgrm>[{\"op\":\"sat\"}]</cgrm>".into(), 110, 12),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let prompt = "Knights tell the truth and knaves lie. A says: B is a knave. B says: we are both knights. What are they?";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("second chance");
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["logic".into()]));
        assert_eq!((out.rounds, out.reply.as_str()), (3, "A is a knight and B a knave."));
        assert!(out.process_log.iter().any(|l| l.contains("mended the brackets")));
        let sent = reqs.lock().unwrap();
        assert!(sent[1].contains("There is no command in it") && !sent[1].contains("A is a knave and B is a knight") && sent[1].contains("\"temperature\":0.5"));
    }

    #[test]
    fn a_doubtful_command_is_asked_again_and_replaced() {
        let car = |code: &str| format!(r#"<cgrm>[{{"op":"assert","s":"d","r":"v","o":120,"unit":"km"}},{{"op":"assert","s":"t","r":"v","o":100,"unit":"min"}},{{"op":"eval","code":"{code}"}}]</cgrm>"#);
        let (base, reqs) = spawn_scripted_server(vec![(false, car("d*1000/(t*60)"), 60, 40), (false, car("d/t"), 90, 40), (true, "20 m/s.".into(), 110, 12)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "A car goes 120 km in 100 min. What is its speed in m/s?", &reg, &cancel, |_| {}).expect("car");
        assert_eq!(out.verified_math.unwrap()["value"].as_f64().unwrap().round(), 20.0);
        assert_eq!((out.trace[0].results[2]["code"].as_str(), out.trace[1].results[2]["ok"].as_bool()), (Some("REPLACED"), Some(true)));
        assert!(reqs.lock().unwrap()[1].contains("The formula has 1000"));
    }

    #[test]
    fn a_formula_of_another_law_is_asked_again() {
        let pendulum = |formula: &str| format!(r#"<cgrm>[{{"op":"assert","s":"L","r":"v","o":[0.4,0.7,1.0],"unit":"m"}},{{"op":"assert","s":"T","r":"v","o":[1.27,1.68,2.01],"unit":"s"}},{{"op":"eval","code":"f = fit_line(L, T**2)"}},{{"op":"eval","code":"{formula}"}}]</cgrm>"#);
        let prompt = "A pendulum: L = 0.4, 0.7, 1.0 m and T = 1.27, 1.68, 2.01 s. Fit a line to T**2 against L and find g.";
        let ask = |second: String| {
            let (base, reqs) = spawn_scripted_server(vec![(false, pendulum("g = 2/f_slope"), 60, 40), (false, second, 90, 40), (true, "Done.".into(), 110, 12)]);
            let cfg = EndpointConfig { base_url: base, ..Default::default() };
            let reg = ModuleRegistry::default_scientific();
            let cancel = Arc::new(AtomicBool::new(false));
            let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("pendulum");
            assert!(reqs.lock().unwrap()[1].contains("the law of a pendulum"));
            let commands: Vec<Value> = out.trace.iter().flat_map(|s| s.commands.iter().zip(&s.results)).filter(|(_, r)| r["ok"] == true).map(|(c, _)| c.clone()).collect();
            (out, crate::sheet::run(&reg, &commands, "", prompt).doubts)
        };
        let (right, doubts) = ask(pendulum("g = 4*pi**2/f_slope"));
        assert!((right.verified_math.unwrap()["value"].as_f64().unwrap() - 9.8).abs() < 0.3);
        assert!(doubts.is_empty(), "{doubts:?}");
        // A model that insists leaves the doubt on the sheet.
        let (_, doubts) = ask("<cgrm>[]</cgrm>".into());
        assert_eq!(doubts, [(3, "doubt_pendulum")]);
    }

    #[test]
    fn a_result_that_nobody_calculated_is_asked_for() {
        let commands = |g: &str| format!(r#"<cgrm>[{{"op":"assert","s":"L","r":"v","o":[0.4,0.7,1.0],"unit":"m"}},{{"op":"assert","s":"T","r":"v","o":[1.27,1.68,2.01],"unit":"s"}},{{"op":"eval","code":"T2 = T**2; f = fit_line(L, T2)"}},{g}{{"op":"figure","code":"plot(L, T2, f); show(g in m/s^2)"}}]</cgrm>"#);
        let (base, reqs) = spawn_scripted_server(vec![(false, commands(""), 60, 40), (false, commands(r#"{"op":"eval","code":"g = 4*pi**2/f_slope"},"#), 90, 40), (true, "Done.".into(), 110, 12)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let prompt = "A pendulum: L = 0.4, 0.7, 1.0 m and T = 1.27, 1.68, 2.01 s. Fit a line to T**2 against L, find g and plot it.";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("pendulum");
        assert!(reqs.lock().unwrap()[1].contains("leaves out g, because nothing calculated it. If my question asks for it"));
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 9.8).abs() < 0.3);
    }

    #[test]
    fn a_wrong_formula_is_told_along_with_an_error() {
        let commands = |g: &str| format!(r#"<cgrm>[{{"op":"assert","s":"L","r":"v","o":[0.4,0.7,1.0],"unit":"m"}},{{"op":"assert","s":"T","r":"v","o":[1.27,1.68,2.01],"unit":"s"}},{{"op":"eval","code":"T2 = T**2; f = fit_line(L, T2)"}},{{"op":"eval","code":"{g}"}},{{"op":"figure","code":"plot(L, T2, f); show(g in m/s^2)"}}]</cgrm>"#);
        let (base, reqs) = spawn_scripted_server(vec![(false, commands("g = 4*pi**2*f_slope"), 60, 40), (false, commands("g = 4*pi**2/f_slope"), 90, 40), (true, "Done.".into(), 110, 12)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let prompt = "A pendulum: L = 0.4, 0.7, 1.0 m and T = 1.27, 1.68, 2.01 s. Fit a line to T**2 against L, find g and plot it.";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("pendulum");
        let second = reqs.lock().unwrap()[1].clone();
        assert!(second.contains("returned ok=false. Besides, g is an acceleration"), "{second}");
        assert_eq!(out.trace[0].results[3]["code"], "REPLACED");
        assert!(out.figure.is_some() && out.reply == "Done.");
    }

    #[test]
    fn a_doubt_that_the_model_leaves_reaches_the_person() {
        let box_only = r#"<cgrm>[{"op":"solid","material":"pla","root":{"op":"box","size":[50,20,30]}}]</cgrm>"#;
        let (base, reqs) = spawn_scripted_server(vec![(false, box_only.into(), 60, 40), (false, "<cgrm>[]</cgrm>".into(), 90, 4), (true, "30 cm3.".into(), 110, 12)]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let prompt = "A closed 3D printed PLA box of 50 x 30 x 20 mm has walls of 2 mm. How much plastic does it need?";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("box");
        assert!(reqs.lock().unwrap()[2].contains("One doubt is left"));
        let sheet = crate::sheet::run(&reg, &out.trace[0].commands, &out.reply, prompt);
        assert_eq!(sheet.doubts, [(0, "doubt_walls")]);
    }

    #[test]
    fn units_that_nobody_gave_are_told_apart() {
        let bare = "Fit a line to x = 1, 2, 3 and y = 3.1, 5.2, 6.8.";
        assert!(!gives_unit(bare, "s") && !gives_unit(bare, "cm") && gives_unit(bare, ""));
        assert!(gives_unit("t = 1, 2, 3 s and d = 2.1, 3.9, 6.2 m", "cm"));
        assert!(gives_unit("pressures of 1.1, 1.3 and 1.9 atm", "atm"));
    }

    /// An answer of a model alone, checked with what it writes afterwards.
    fn checked(prompt: &str, answer: &str, replies: Vec<&str>) -> (TurnOutcome, Agreement, Vec<String>) {
        let (base, reqs) = spawn_scripted_server(replies.into_iter().map(|r| (true, r.to_string(), 20, 10)).collect());
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let out = check_answer(&cfg, &[], prompt, answer, &ModuleToggles::default(), &reg, &Arc::new(AtomicBool::new(false)), |_| {}).expect("an answer");
        let session = crate::storage::ChatSession { id: "s".into(), title: String::new(), turns: vec![crate::storage::StoredTurn::new(prompt.into(), out.clone())], calculations: Vec::new() };
        let agreed = crate::sheet::open(&reg, &session, 0).unwrap().agreement.expect("an answer that went first");
        let reqs = reqs.lock().unwrap().clone();
        (out, agreed.state, reqs)
    }

    #[test]
    fn a_checked_answer_stays_and_the_sheet_says_what_it_is_worth() {
        let works = r#"<cgrm>[{"op":"assert","s":"C","r":"v","o":47,"unit":"uF"},{"op":"assert","s":"U","r":"v","o":12,"unit":"V"},{"op":"eval","code":"W = C*U**2/2"}]</cgrm>"#;
        let prompt = "A capacitor of 47 uF is charged to 12 V. How much energy does it store?";
        let (out, state, asked) = checked(prompt, "It is 3.4 mJ.", vec![works]);
        assert_eq!((out.reply.as_str(), state, asked.len()), ("It is 3.4 mJ.", Agreement::Checked, 1), "{:?}", out.process_log);
        assert!(asked[0].contains("It is 3.4 mJ.") && asked[0].contains("Nobody has checked that answer"), "with its answer in front");

        // The result of CGRM is the answer only if the model says so, and the sheet keeps the other one.
        let (out, state, asked) = checked(prompt, "It is 6.8 mJ.", vec![works, "It is 3.384 mJ. I forgot the half."]);
        assert_eq!((out.reply.as_str(), state), ("It is 3.384 mJ. I forgot the half.", Agreement::Differs));
        assert!(asked[1].contains("The result isn't in your answer") && !asked[1].contains("Nobody has checked"));
        assert_eq!(out.answered.map(|a| (a.first, a.corrected)), Some(("It is 6.8 mJ.".into(), true)));
        let (out, state, _) = checked(prompt, "It is 6.8 mJ.", vec![works, "It is 6.8 mJ. The commands halve it twice."]);
        assert_eq!((out.reply.as_str(), state), ("It is 6.8 mJ.", Agreement::Differs));
        assert_eq!(out.answered.map(|a| (a.revision.is_some(), a.corrected)), Some((true, false)));

        for nothing in [vec!["<cgrm>[]</cgrm>"], vec!["I can't.", "I can't."]] {
            let (out, state, _) = checked(prompt, "It is 3.4 mJ.", nothing);
            assert_eq!((out.reply.as_str(), state, out.status), ("It is 3.4 mJ.", Agreement::Unchecked, TurnStatus::NotUsed));
        }
    }

    #[test]
    fn stopping_the_check_keeps_the_answer() {
        let (base, _) = spawn_scripted_server(vec![]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let prompt = "A capacitor of 47 uF is charged to 12 V. How much energy does it store?";
        let out = check_answer(&cfg, &[], prompt, "It is 3.4 mJ.", &ModuleToggles::default(), &ModuleRegistry::default_scientific(), &cancel, |e| {
            stop.fetch_or(matches!(e, ProgressEvent::Stage("comparing")), Ordering::Relaxed);
        })
        .expect("the answer stays");
        assert_eq!((out.reply.as_str(), out.status), ("It is 3.4 mJ.", TurnStatus::NotUsed));
    }

    fn planned(prompt: &str, replies: Vec<&str>) -> (TurnOutcome, Vec<String>) {
        let (base, reqs) = spawn_scripted_server(replies.into_iter().map(|r| (true, r.to_string(), 20, 10)).collect());
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let out = run_turn(&cfg, &[], prompt, &ModuleToggles::default(), &ModuleRegistry::default_scientific(), &Arc::new(AtomicBool::new(false)), |_| {}).expect("a turn");
        let reqs = reqs.lock().unwrap().clone();
        (out, reqs)
    }

    const PENDULUM: &str = "Medí una oscilación de un péndulo con siete longitudes.\nL = 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0 m\nT = 1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97 s, cada uno ± 0.01 s\nAjusta una recta a T**2 frente a L, calcula g con su incertidumbre y dibuja la gráfica con los datos, la recta y sus residuos.";

    #[test]
    fn a_table_needs_only_a_formula_of_the_model() {
        let (out, asked) = planned(PENDULUM, vec!["<cgrm>T = 2*pi*sqrt(L/g)"]);
        let g = out.verified_math.as_ref().unwrap();
        assert!((g["value"].as_f64().unwrap() - 9.7074).abs() < 1e-3 && (g["err_rss"].as_f64().unwrap() - 0.1413).abs() < 1e-3, "{g}");
        assert_eq!((asked.len(), out.reply.as_str(), &out.status), (1, "", &TurnStatus::CgrmUsed(vec!["sci".into(), "canvas".into()])), "{:?}", out.process_log);
        let drawn = out.figure.as_ref().expect("the plot").payload.as_array().unwrap().last().unwrap()["code"].to_string();
        assert!(drawn.contains("plot(L, T**2, f); residuals(f); show(g)"), "{drawn}");
        assert!(asked[0].contains("Which law joins L and T?"));
        assert_eq!(crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace).split("; ").last(), Some("g = 9.71 ± 0.14 m/s^2"));
    }

    #[test]
    fn a_law_is_solved_by_cgrm() {
        for law in ["<cgrm>T = 2*pi*sqrt(L/g)", "<cgrm>T = 2π√(L/g)\n", "<cgrm>T = 2*pi*sqrt(L/g); g = f_slope/4"] {
            let (out, asked) = planned(PENDULUM, vec![law]);
            let g = out.verified_math.as_ref().unwrap();
            assert!((g["value"].as_f64().unwrap() - 9.7074).abs() < 1e-3 && g["unit"] == "m/s^2" && asked.len() == 1, "{law} {g} {:?}", out.process_log);
            assert!(out.figure.is_some());
        }
        let lens = "I put a candle at p = 20, 25, 30, 40 cm from a lens, and its picture was sharp at q = 60.5, 37.3, 30.2, 23.9 cm. Fit a line to 1/q against 1/p and get the focal length.";
        let (out, _) = planned(lens, vec!["<cgrm>1/f = 1/p + 1/q"]);
        let f = out.verified_math.as_ref().unwrap();
        assert!((f["value"].as_f64().unwrap() - 15.0).abs() < 0.2 && f["unit"] == "cm" && out.figure.is_some(), "{f} {:?}", out.process_log);
        // No line is named, so the law says which one.
        let fall = "h = 0.5, 1, 1.5, 2, 2.5 m; t = 0.32, 0.45, 0.55, 0.64, 0.71 s, each ± 0.01 s. Plot these falls and find g.";
        let (out, _) = planned(fall, vec!["<cgrm>h = g*t**2/2"]);
        assert!((out.verified_math.as_ref().unwrap()["value"].as_f64().unwrap() - 9.9).abs() < 0.1 && out.figure.is_some(), "{:?}", out.process_log);
        let (_, asked) = planned(fall, vec!["<cgrm>d = g*t**2/2", "<cgrm>h = g*t**2/2"]);
        assert!(asked[1].contains("that law has no h"), "{}", asked[1]);
        let line = fall.replace("Plot these falls", "Fit a line to t**2 against h");
        let (out, _) = planned(&line, vec!["<cgrm>d = g*t**2/2"]);
        assert!(out.process_log.contains(&"The law that the model wrote: d = g*t**2/2".to_string()), "{:?}", out.process_log);
        assert!(out.verified_math.is_some_and(|g| (g["value"].as_f64().unwrap() - 9.9).abs() < 0.1), "{:?}", out.process_log);
        let (_, asked) = planned(PENDULUM, vec!["<cgrm>T = 2*pi*sqrt(g/L)", "<cgrm>T = 2*pi*sqrt(L/g)"]);
        assert!(asked[1].contains("is not a line of T**2 against L"));
    }

    #[test]
    fn a_line_that_is_asked_for_needs_no_formula() {
        let (out, asked) = planned("x = 1, 2, 3, 4, 5; y = 3.1, 5.2, 6.8, 9.1, 11.2. Fit a straight line. What is its slope?", vec!["I can't."]);
        assert!((out.verified_math.as_ref().unwrap()["value"].as_f64().unwrap() - 2.01).abs() < 1e-9 && asked.len() == 1, "{:?}", out.process_log);
    }

    #[test]
    fn data_that_only_want_a_plot_need_no_model() {
        let table = "L = 0.4, 0.5, 0.6, 0.7 m\nT = 1.20, 1.35, 1.47, 1.63 s";
        let (out, asked) = planned(&format!("{table}\nDibuja T frente a L."), vec![]);
        assert_eq!((asked.len(), out.reply.as_str(), out.figure.is_some(), &out.status), (0, "", true, &TurnStatus::CgrmUsed(vec!["canvas".into()])), "{:?}", out.process_log);
    }

    #[test]
    fn a_question_that_goes_on_from_a_table_keeps_its_data() {
        let (base, reqs) = spawn_scripted_server(["<cgrm>T = 2*pi*sqrt(L/g)", "A Dutch scientist."].map(|r| (true, r.to_string(), 20, 10)).to_vec());
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let history = [said("user", PENDULUM), said("assistant", "g = 9.71 ± 0.14 m/s^2")];
        let go = |prompt: &str| run_turn(&cfg, &history, prompt, &ModuleToggles::default(), &ModuleRegistry::default_scientific(), &Arc::new(AtomicBool::new(false)), |_| {}).expect("a turn");
        let out = go("Y ahora con T = 1.30, 1.45, 1.57, 1.73, 1.84, 1.96, 2.07 s, ajusta la recta otra vez.");
        let g = out.verified_math.unwrap()["value"].as_f64().unwrap();
        assert!(g > 9.0 && g < 9.6, "{g}");
        let out = go("And who was Huygens?");
        assert_eq!((out.reply.as_str(), out.status), ("A Dutch scientist.", TurnStatus::PassiveBypassed));
        assert_eq!(reqs.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_wrong_formula_is_mended_and_a_hopeless_one_leaves_the_line() {
        let (out, asked) = planned(PENDULUM, vec!["<cgrm>g = 2/f_slope", "<cgrm>T = 2*pi*sqrt(L/g)"]);
        assert!(asked[1].contains("Write only the law that joins L and T") && asked.len() == 2);
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 9.7074).abs() < 1e-3);
        let (out, asked) = planned(PENDULUM, vec!["<cgrm>g = wobble(f_slope)", "<cgrm>g = wobble(f_slope)", "I can't.", "g is **10.1 m/s²**."]);
        assert!(asked[1].contains("Write only the law that joins L and T") && !asked[3].contains("CGRM"));
        assert_eq!((out.reply.as_str(), out.figure.is_some()), ("g is **10.1 m/s²**.", true), "{:?}", out.process_log);
        assert_eq!(out.answered.map(|a| a.first), Some("g is **10.1 m/s²**.".into()));
    }

    #[test]
    fn a_curve_and_a_piece_need_no_explanation_unless_it_is_asked_for() {
        let prompt = "Un filtro tiene R = 4.7 kohm y C = 100 uF. Calcula su constante de tiempo y dibuja la curva de su carga, 1 - exp(-t/tau), durante cinco constantes de tiempo.";
        let (out, asked) = planned(prompt, vec!["<cgrm>R = 4.7 kohm; C = 100 uF; tau = R*C; curve(1 - exp(-t/tau), t, 0, 5*tau)"]);
        assert_eq!((asked.len(), out.reply.as_str(), out.figure.is_some()), (1, "", true), "{:?}", out.process_log);
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 0.47).abs() < 1e-9);
        let (out, asked) = planned("Plot y = x*exp(-x) for x from 0 to 8, and explain its shape.", vec!["It rises and then it fades."]);
        assert_eq!((asked.len(), out.reply.as_str(), out.figure.is_some()), (1, "It rises and then it fades.", true), "the question has the formula");
        let cube = r#"<cgrm>[{"op":"solid","material":"pla","root":{"op":"box","size":[20,20,20]}}]</cgrm>"#;
        let (out, asked) = planned("Haz en 3D un cubo de 20 mm de lado. ¿Qué volumen tiene, en cm3?", vec![cube]);
        assert_eq!((asked.len(), out.reply.as_str(), out.status), (1, "", TurnStatus::CgrmUsed(vec!["solid".into()])), "{:?}", out.process_log);
    }

    #[test]
    fn a_question_with_its_formula_needs_no_model() {
        for (prompt, wanted) in [
            ("Plot y = 4*exp(-x/5)*cos(2*x) for x from 0 to 10. What is y at x = 3?", 2.107811),
            ("Plot y = x**3 - 6*x + 1 for x from -3 to 3. How low does it get at its local minimum?", -4.656854),
            ("Plot y = x**3 - 6*x + 1 for x from -3 to 3. At what x is its local minimum?", 1.414214),
            ("A population follows P = 500/(1 + 24*exp(-0.6*t)), with t in years. Plot it for t from 0 to 15. When does it reach 250?", 5.296757),
        ] {
            let (out, asked) = planned(prompt, vec![]);
            let got = out.verified_math.as_ref().and_then(|m| m["value"].as_f64()).unwrap_or(f64::NAN);
            assert!((got - wanted).abs() < 1e-5 && out.figure.is_some() && asked.is_empty(), "{prompt} {got} {:?}", out.process_log);
        }
        let (out, asked) = planned("Dibuja y = sin(x) + sin(1.2*x) para x de 0 a 60.", vec![]);
        assert!(out.figure.is_some() && asked.is_empty(), "{:?}", out.process_log);
        let (out, asked) = planned("An invented law says q = a*n**3 + b. My data, without units: n = 1, 2, 3, 4, 5 and q = 5.2, 8.9, 18.7, 37.9, 69.4. Get a and b from a straight line, and draw it.", vec![]);
        let told = crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace);
        assert!(told.contains("a = 0.51756") && told.contains("b = 4.730") && asked.is_empty(), "{told} {:?}", out.process_log);
    }

    #[test]
    fn cgrm_looks_for_what_is_asked_of_a_curve() {
        let value = |out: &TurnOutcome| out.verified_math.as_ref().and_then(|m| m["value"].as_f64()).unwrap_or(f64::NAN);
        let ball = "Una pelota sale del suelo a 14 m/s con un ángulo de 35 grados. Dibuja su altura frente a la distancia hasta que cae y di a qué altura llega, sin aire.";
        let (out, asked) = planned(ball, vec!["<cgrm>v0 = 14 m/s; a = 35 deg; R = v0**2*sin(2*a)/g_0; y = x*tan(a) - g_0*x**2/(2*v0**2*cos(a)**2); curve(y, x, 0, R)"]);
        assert!((value(&out) - 3.28777).abs() < 2e-3 && out.figure.is_some() && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
        let capacitor = "Un condensador de 220 uF cargado a 9 V se descarga por 15 kohm. Dibuja su tensión durante 10 s. ¿Cuánto queda a los 4 s?";
        // The ends and the place are in the question, with their unit, and what the model works out by hand doesn't count.
        for formulas in [
            "<cgrm>C = 220 uF; V0 = 9 V; R = 15 kohm; V = V0*exp(-t/(R*C)); V4 = 1.2 V",
            "<cgrm>C = 220 uF; V0 = 9 V; R = 15 kohm; tau = R*C; curve(V0*exp(-t/tau), t, 0, 10); mark(3)",
        ] {
            let (out, asked) = planned(capacitor, vec![formulas]);
            assert!((value(&out) - 2.67808).abs() < 1e-4 && out.figure.is_some() && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
        }
        let (_, asked) = planned(&capacitor.replace("¿Cuánto queda a los 4 s?", "¿Cuándo baja a 2 V?"), vec!["<cgrm>V = 9*exp(-t/3.3)", "<cgrm>C = 220 uF; V0 = 9 V; R = 15 kohm; V = V0*exp(-t/(R*C))"]);
        assert!(asked[1].contains("with its unit"), "{}", asked[1]);
        let (out, _) = planned(&capacitor.replace("¿Cuánto queda a los 4 s?", "¿Cuándo baja a 2 V?"), vec!["<cgrm>C = 220 uF; V0 = 9 V; R = 15 kohm; V = V0*exp(-t/(R*C))"]);
        assert!((value(&out) - 3.3 * 4.5f64.ln()).abs() < 1e-6, "{} {:?}", value(&out), out.process_log);
        let (_, asked) = planned("Dibuja la curva de la tensión de un condensador de 3 uF y 9 V en 2 kohm durante 20 ms. ¿Cuánta carga perdió?", vec!["<cgrm>C = 3 uF; R = 2 kohm; V0 = 9 V; V = V0*exp(-t/(R*C))", "<cgrm>C = 3 uF; R = 2 kohm; V0 = 9 V; V = V0*exp(-t/(R*C)); Q = C*V0"]);
        assert!(asked[1].contains("asks for a number too"));
    }

    #[test]
    fn what_a_small_model_means_is_understood() {
        let battery = "Una pila da U = 8.71, 8.44, 8.12, 7.86, 7.55 V cuando la corriente es I = 0.2, 0.4, 0.6, 0.8, 1.0 A. Con una recta, ¿cuánto vale su resistencia interna y qué tensión tiene sin corriente?";
        for law in ["<cgrm>U = E - r*I; E = U + r*I", "<cgrm>U = E - Ir"] {
            let (out, asked) = planned(battery, vec![law]);
            let told = crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace);
            assert!(told.contains("r = 1.450") && told.contains("E = 9.006") && asked.len() == 1, "{told} {:?}", out.process_log);
        }
        let times = "Mi tiempo de reacción en seis intentos: 312, 298, 305, 321, 309 y 301 ms. Calcula la media y la desviación estándar de la muestra.";
        let (out, _) = planned(times, vec!["<cgrm>media = mean(intentos); s = pstdev(intentos)"]);
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 8.2865).abs() < 1e-3);
        let (_, asked) = planned(PENDULUM, vec!["<cgrm>g = f_slope", "<cgrm>T = 2*pi*sqrt(L/g)"]);
        assert!(asked[1].contains("I need the law itself"));
    }

    #[test]
    fn what_goes_wrong_in_a_curve_is_told_or_understood() {
        let value = |out: &TurnOutcome| out.verified_math.as_ref().and_then(|m| m["value"].as_f64()).unwrap_or(f64::NAN);
        let (out, asked) = planned("Plot y = cos(5*x) + cos(5.5*x) for x from 0 to 30.", vec![]);
        assert!(out.figure.is_some() && asked.is_empty() && out.process_log.iter().any(|l| l.contains("its first part: 1/")), "{:?}", out.process_log);
        // The speed of the start and the heat of the tea are no places of the plot.
        let stone = "A stone is thrown straight up at 11 m/s from a height of 2 m. Plot its height against time for 2 s. How high does it get, without air?";
        let (out, asked) = planned(stone, vec!["<cgrm>g = 9.81 m/s^2; v0 = 11 m/s; h0 = 2 m; h(t) = h0 + v0*t - 0.5*g*t^2; curve(h(t), t, 0, 2); reaches(maximum())"]);
        assert!((value(&out) - 8.16718).abs() < 1e-3 && out.figure.is_some() && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
        let tea = "A cup of tea at 88 °C cools in a room at 21 °C, and the difference halves every 14 minutes. Plot its temperature for 60 minutes. How hot is it after 30 minutes?";
        let (out, asked) = planned(tea, vec!["<cgrm>T0 = 88 °C; Tr = 21 °C; th = 14 min; k = ln(2)/th; T(t) = Tr + (T0 - Tr)*exp(-k*t); curve(T(t), t, 0, 60); at(30)"]);
        assert!((value(&out) - 36.171).abs() < 0.01 && out.verified_math.as_ref().unwrap()["unit"] == "degC" && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
    }

    #[test]
    fn a_law_with_another_unit_is_asked_for_again() {
        let brake = "Un carrito frena siempre igual. Lanzado a v = 3, 5, 7, 9, 11 m/s recorre D = 0.71, 1.93, 3.82, 6.25, 9.41 m hasta pararse. ¿Cuánto vale su deceleración, según una recta de D frente a v**2?";
        let (out, asked) = planned(brake, vec!["<cgrm>D = (1/2)*a*v**2", "<cgrm>D = v**2/(2*a)"]);
        assert!(asked.len() == 2 && asked[1].contains("I ask for something in m/s^2"), "{:?}", out.process_log);
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 6.443).abs() < 1e-3);
        let water = "depth (m)\tpressure (kPa)\n1\t111.4\n2\t121.0\n3\t131.1\n4\t140.6\n5\t150.7\n\nI measured the pressure under water at five depths. Fit a line to pressure against depth. What are the density of the water and the pressure at the surface?";
        let (out, asked) = planned(water, vec!["<cgrm>pressure = density*gravity*depth + P0"]);
        let told = crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace);
        assert!(told.contains("density = 1001") && asked.len() == 1, "{told} {:?}", out.process_log);
        let (out, asked) = planned(water, vec!["<cgrm>P = rho*g*d + P0"]);
        let told = crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace);
        assert!(told.contains("rho = 1001") && told.contains("P0 = 101.5") && asked.len() == 1, "{told} {:?}", out.process_log);
        let wire = "s = 0.25, 0.5, 0.75, 1.0, 1.25 m; Rh = 1.38, 2.71, 4.11, 5.42, 6.80 ohm. Es un hilo de 0.1 mm^2. Ajusta una recta a Rh frente a s y calcula la resistividad.";
        for law in ["<cgrm>A = 0.1 mm^2; Rh = rho*s/A", "<cgrm>A = 0.1 mm^2; slope = rho/A"] {
            let (out, _) = planned(wire, vec![law]);
            let told = crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace);
            assert!(told.contains("ohm*m") && (out.verified_math.unwrap()["value"].as_f64().unwrap() - 5.42e-7).abs() < 1e-9, "{told} {:?}", out.process_log);
        }
        let count = "t = 0, 20, 40, 60, 80 s y N = 1210, 905, 668, 502, 371. Ajusta una recta a ln(N) frente a t. ¿Cuál es el periodo de semidesintegración?";
        let (out, _) = planned(count, vec!["<cgrm>ln(N) = -λ*t + ln(N0); T1/2 = ln(2)/λ"]);
        assert!((out.verified_math.as_ref().unwrap()["value"].as_f64().unwrap() - 46.93).abs() < 0.01, "{:?}", out.process_log);
        let rod = "I measured a rod seven times: 5.02, 4.97, 5.05, 5.01, 4.94, 5.03 and 4.99 cm. What are the mean and its standard error?";
        let (out, asked) = planned(rod, vec!["<cgrm>m = mean(data); error = sem(data)"]);
        assert!((out.verified_math.unwrap()["value"].as_f64().unwrap() - 1.4214e-2).abs() < 1e-5 && asked.len() == 1, "{:?}", out.process_log);
    }

    #[test]
    fn what_the_seventh_exam_showed() {
        let value = |out: &TurnOutcome| out.verified_math.as_ref().and_then(|m| m["value"].as_f64()).unwrap_or(f64::NAN);
        let heat = "I warm 0.25 kg of water with a small heater. Rise in temperature: dT = 5, 10, 15, 20, 25 K. Energy used: En = 5.3, 10.4, 15.8, 20.9, 26.2 kJ. Fit a line to En against dT. What specific heat does the water have?";
        let (out, asked) = planned(heat, vec!["<cgrm>En = 0.25 kg * c * dT"]);
        assert!((value(&out) - 4184.0).abs() < 0.5 && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
        let gas = "I press the air in a syringe at 295 K. V = 10, 15, 20, 30, 40 mL and P = 245.1, 163.6, 122.4, 81.9, 61.2 kPa. Fit a line to P against 1/V. How many moles of gas are in the syringe?";
        let (out, asked) = planned(gas, vec!["<cgrm>Boyle's Law; P = n*R*T/V", "<cgrm>T = 295 K; P = n*R*T/V"]);
        assert!((value(&out) - 9.9939e-4).abs() < 1e-7 && asked.len() == 2, "{} {:?}", value(&out), out.process_log);
        let tube = "Un tubo cerrado por un extremo resuena con un diapasón de 500 Hz cuando su largo es un número impar de cuartos de onda:\nn\tLt (cm)\n1\t17.1\n3\t51.6\n5\t86.0\n7\t120.4\nAjusta una recta a Lt frente a n y calcula la velocidad del sonido.";
        let (out, asked) = planned(tube, vec!["<cgrm>v = 2*Lt/n", "<cgrm>nu = 500 Hz; Lt = n*v/(4*nu)"]);
        assert!((value(&out) - 344.3).abs() < 0.1 && asked.len() == 2 && asked[1].contains("in m/s"), "{} {:?}", value(&out), out.process_log);
        let jet = "Water leaves a hole at the bottom of a tank. Depth of water over the hole: d = 0.1, 0.2, 0.3, 0.4, 0.5 m. Speed of the jet: v = 1.38, 1.96, 2.41, 2.78, 3.11 m/s. Fit a line to v**2 against d. What value of g does it give?";
        let (out, asked) = planned(jet, vec!["<cgrm>g = 2*v**2/d", "<cgrm>v = sqrt(2*g*d)"]);
        assert!((value(&out) - 9.711).abs() < 1e-3 && asked.len() == 2, "{} {:?}", value(&out), out.process_log);
        let car = "A car going at 25 m/s brakes at 5 m/s^2. Plot its speed for 5 s. How fast is it going after 2 s?";
        let (out, asked) = planned(car, vec!["<cgrm> v(t) = 25 m/s - 5 m/s^2 * t; curve(v(t), t, 0, 5 s); v_2s = v(2 s) "]);
        assert!((value(&out) - 15.0).abs() < 1e-9 && out.figure.is_some() && asked.len() == 1, "{} {:?}", value(&out), out.process_log);
        let dose = "Tomo 80 mg de una medicina, y cada 6 horas queda la mitad en la sangre. Dibuja la cantidad durante 24 horas. ¿Cuánta queda a las 10 horas?";
        let (out, asked) = planned(dose, vec!["<cgrm>m0 = 80 mg; th = 6 h; curve(m0*0.5**(t/th), t, 0, 24 h); at(10 h)"]);
        assert!(out.figure.is_some() && asked.len() == 1 && crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace).contains("25.198"), "{} {:?}", value(&out), out.process_log);
    }

    #[test]
    fn a_highest_point_at_the_end_is_asked_about() {
        let value = |out: &TurnOutcome| out.verified_math.as_ref().and_then(|m| m["value"].as_f64()).unwrap_or(f64::NAN);
        let power = "A 12 V battery has 2 ohm inside. Plot the power that it gives to a resistor, for resistors from 0.5 ohm to 10 ohm. Which resistor gets the most power?";
        let (out, asked) = planned(power, vec!["<cgrm>V = 12 V; curve(V**2/R, R, 0.5, 10); maximum()", "<cgrm>V = 12 V; r = 2 ohm; curve(V**2*R/(R + r)**2, R, 0.5, 10); maximum()"]);
        assert!((value(&out) - 2.0).abs() < 1e-3 && asked.len() == 2, "{} {:?}", value(&out), out.process_log);
    }

    #[test]
    fn a_doubt_that_stays_gets_the_answer_of_the_model_alone() {
        let power = "A 12 V battery has 2 ohm inside. Plot the power that it gives to a resistor, for resistors from 0.5 ohm to 10 ohm. Which resistor gets the most power?";
        let wrong = "<cgrm>V = 12 V; curve(V**2/R, R, 0.5, 10); maximum()";
        let (out, asked) = planned(power, vec![wrong, wrong, "The one of 2 ohm."]);
        assert_eq!((asked.len(), out.reply.as_str(), out.figure.is_some()), (3, "The one of 2 ohm.", true), "{:?}", out.process_log);
        let jet = "Depth of water: d = 0.1, 0.2, 0.3, 0.4, 0.5 m. Speed of the jet: v = 1.38, 1.96, 2.41, 2.78, 3.11 m/s. Fit a line to v**2 against d. What value of g does it give?";
        let wrong = "<cgrm>g = 2*v**2/d";
        let (out, asked) = planned(jet, vec![wrong, wrong, wrong, "9.7 m/s2"]);
        assert_eq!((asked.len(), out.reply.as_str()), (4, "9.7 m/s2"), "{:?}", out.process_log);
        assert!(!crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace).contains("38.8"));
        let balls = "Peso cinco bolas macizas del mismo metal. Radio: r = 1.0, 1.5, 2.0, 2.5, 3.0 cm. Masa: m = 36, 121, 287, 562, 969 g. Ajusta una recta a m frente a r**3. ¿Qué densidad tiene el metal?";
        let (out, asked) = planned(balls, vec!["<cgrm>m = rho*r**3", "<cgrm>m = rho*4/3*pi*r**3"]);
        assert!(asked.len() == 2 && (out.verified_math.unwrap()["value"].as_f64().unwrap() - 8571.0).abs() < 1.0, "{:?}", out.process_log);
        let frame = |at: &str| format!(r#"<cgrm>[{{"op":"solid","material":"oak_wood","root":{{"op":"subtract","children":[{{"op":"box","size":[120,10,120]}},{{"op":"box","size":[90,20,90],"translate":{at}}}]}}}}]</cgrm>"#);
        let (out, asked) = planned("Make in 3D a square frame of oak: 120 x 120 mm outside, 90 x 90 mm inside and 10 mm thick. How many cm3 of wood is it?", vec![&frame("[37.5,0,37.5]"), &frame("[0,0,0]")]);
        assert!(asked.len() == 2 && crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace).contains("volume 63 cm"), "{:?}", out.process_log);
        let disc = "Make in 3D a disc 50 mm across and 4 mm thick with four holes of 6 mm on a circle of 34 mm. What is its volume?";
        let of = |r: f64, axis: &str| format!(r#"<cgrm>[{{"op":"solid","material":"pla","root":{{"op":"subtract","children":[{{"op":"cylinder","diameter":50,"height":4}},{{"op":"polar_array","count":4,"array_radius":{r},"axis":"{axis}","children":[{{"op":"cylinder","diameter":6,"height":20}}]}}]}}}}]</cgrm>"#);
        let (out, asked) = planned(disc, vec![&of(34.0, "y"), &of(17.0, "y")]);
        assert!(asked.len() == 2 && out.process_log.join(" ").contains("The holes take nothing out"), "{:?}", out.process_log);
    }

    #[test]
    fn a_hollow_box_has_the_walls_of_its_question() {
        let bx = |root: &str| format!(r#"<cgrm>[{{"op":"solid","material":"pla","root":{root}}}]</cgrm>"#);
        let asks = "Haz en 3D una caja abierta por arriba, de 80 x 50 x 40 mm por fuera, con paredes y fondo de 3 mm. ¿Cuántos cm3 de material lleva?";
        let good = r#"{"op":"subtract","children":[{"op":"box","size":[80,40,50]},{"op":"box","size":[74,40,44],"translate":[0,3,0]}]}"#;
        let (out, asked) = planned(asks, vec![&bx(r#"{"op":"subtract","children":[{"op":"box","size":[80,50,40]},{"op":"box","size":[74,44,36],"translate":[2,2,2]}]}"#), &bx(good)]);
        assert!(asked.len() == 2 && out.process_log.join(" ").contains(good) && crate::sheet::told(&ModuleRegistry::default_scientific(), &out.trace).contains("volume 39.5"), "{:?}", out.process_log);
    }

    #[test]
    fn a_sound_has_the_frequencies_of_its_question() {
        let hum = "Haz dos segundos de un zumbido de 50 Hz con su tercer armónico a la mitad de volumen. ¿Qué frecuencia tiene ese armónico?";
        let bad = r#"<cgrm>[{"op":"audio","duration_s":2,"tone":{"from_hz":50,"to_hz":150}}]</cgrm>"#;
        let good = r#"<cgrm>[{"op":"audio","duration_s":2,"math_code":"s = 0.5*sin(tau*50*t) + 0.25*sin(tau*150*t); l = s; r = s"}]</cgrm>"#;
        let (out, asked) = planned(hum, vec![bad, good, "150 Hz"]);
        assert_eq!((asked.len(), out.reply.as_str()), (3, "150 Hz"), "{:?}", out.process_log);
    }

    #[test]
    fn a_chord_has_them_all() {
        let chord = "Haz el sonido de un acorde de 262, 330 y 392 Hz durante 2 s.";
        let (out, asked) = planned(chord, vec![r#"<cgrm>[{"op":"audio","duration_s":2,"engine":"fm","pattern":"[C4,D4,E4]:2"}]</cgrm>"#, r#"<cgrm>[{"op":"audio","duration_s":2,"tone":[{"from_hz":262},{"from_hz":330},{"from_hz":392}]}]</cgrm>"#]);
        assert!(asked.len() == 2 && asked[1].contains("I ask for 392 Hz"), "{:?}", out.process_log);
    }

    #[test]
    fn a_hole_on_the_edge_is_doubted() {
        let slab = |x: f64| format!(r#"<cgrm>[{{"op":"solid","material":"pla","root":{{"op":"subtract","children":[{{"op":"box","size":[90,6,60]}},{{"op":"box","size":[20,20,20],"translate":[{x},0,0]}}]}}}}]</cgrm>"#);
        let (out, asked) = planned("Haz en 3D una losa de 90 x 60 x 6 mm con un agujero cuadrado de 20 mm de lado que la atraviesa en el centro. ¿Qué volumen tiene en cm3?", vec![&slab(45.0), &slab(0.0)]);
        assert!(asked.len() == 2 && out.reply.is_empty() && asked[1].contains("on the edge of its piece or beyond"), "{:?}", out.process_log);
    }

    #[test]
    fn a_number_that_nobody_measures_is_the_models() {
        let glide = r#"<cgrm>[{"op":"audio","title":"Rise","duration_s":1,"tone":{"from_hz":250,"to_hz":900}}]</cgrm>"#;
        let (out, asked) = planned("Haz un sonido que suba de 250 Hz a 900 Hz en 1 segundo. ¿Cuántas octavas sube?", vec![glide, "Sube 1.85 octavas."]);
        assert_eq!((asked.len(), out.reply.as_str(), &out.status), (2, "Sube 1.85 octavas.", &TurnStatus::CgrmUsed(vec!["audio".into()])), "{:?}", out.process_log);
        assert!(!asked[1].contains("CGRM") && !asked[0].contains("curve("));
        let (out, asked) = planned("Haz un sonido que suba de 250 Hz a 900 Hz en 1 segundo. ¿Cuánto dura?", vec![glide]);
        assert_eq!((asked.len(), out.reply.as_str()), (1, ""));
    }

    #[test]
    fn a_piece_with_other_sizes_is_asked_for_again() {
        let table = |x: f64| format!(r#"<cgrm>[{{"op":"solid","material":"pla","root":{{"op":"union","children":[{{"op":"box","size":[80,5,50]}},{{"op":"box","size":[5,40,5],"translate":[{x},-22.5,22.5]}},{{"op":"box","size":[5,40,5],"translate":[-{x},-22.5,-22.5]}}]}}}}]</cgrm>"#);
        let (out, asked) = planned("Haz en 3D una mesa: un tablero de 80 x 50 mm y 5 mm de grueso, con dos patas de 5 x 5 mm y 40 mm de alto en las esquinas. ¿Cuántos cm3 lleva?", vec![&table(40.0), &table(37.5)]);
        assert!(asked.len() == 2 && out.process_log.join(" ").contains(r#"part 2 at the edge of part 1 and not beyond has "translate":[37.5,-22.5,22.5]"#), "{:?}", out.process_log);
        // A post whose middle is where its end goes. The model copies the place that Lab worked out.
        let post = |y: f64| format!(r#"<cgrm>[{{"op":"solid","material":"pla","root":{{"op":"union","children":[{{"op":"box","size":[60,5,60]}},{{"op":"cylinder","diameter":20,"height":50,"translate":[0,{y},0]}}]}}}}]</cgrm>"#);
        let question = "Make in 3D a round post 20 mm wide and 50 mm tall standing on the middle of a square plate of 60 x 60 x 5 mm. What is the volume of the whole thing in cm3?";
        let (out, asked) = planned(question, vec![&post(25.0), &post(27.5)]);
        assert!(asked.len() == 2 && out.process_log.join(" ").contains(r#"part 2 on part 1 has "translate":[0,27.5,0]"#) && out.reply.is_empty(), "{:?}", out.process_log);
        // If it insists, the number is the one of the model alone, and the piece stays in doubt.
        let (out, asked) = planned(question, vec![&post(25.0), &post(25.0), "33.71 cm3"]);
        assert_eq!((asked.len(), out.reply.as_str()), (3, "33.71 cm3"), "{:?}", out.process_log);
        assert!(!asked[2].contains("CGRM"));
    }

    #[test]
    fn the_rest_is_answered_by_the_model_alone() {
        for prompt in ["A capacitor of 47 uF is charged to 12 V. How much energy does it store?", "If it rains the street is wet. The street is wet. Does it follow that it rained?", "¿Cuánto pesa un cubo de acero de 16 mm?"] {
            let (out, asked) = planned(prompt, vec!["This is the answer."]);
            assert_eq!((asked.len(), out.reply.as_str(), out.status), (1, "This is the answer.", TurnStatus::PassiveBypassed), "{prompt}");
            assert!(!asked[0].contains("CGRM"), "{prompt}");
        }
        assert!(asks_to_make("Haz una alarma que pita a 1000 Hz") && !asks_to_make("How do you make bread rise?") && !asks_to_make("Math goes first. Design is in hour 2."));
    }

    #[test]
    fn a_forgotten_plot_is_asked_for_once() {
        let fit = r#"<cgrm>[{"op":"assert","s":"x","r":"v","o":[1,2,3,4]},{"op":"assert","s":"y","r":"v","o":[2.1,3.9,6.2,7.8]},{"op":"eval","code":"f = fit_line(x, y)"}]</cgrm>"#;
        let prompt = "Dibuja la gráfica de x = 1, 2, 3, 4; y = 2.1, 3.9, 6.2, 7.8 con su recta";
        for (second, drawn) in [(r#"<cgrm>[{"op":"figure","code":"plot(x, y, f)"}]</cgrm>"#, true), ("<cgrm>[]</cgrm>", false)] {
            let (base, _) = spawn_scripted_server(vec![(false, fit.into(), 60, 40), (false, second.into(), 90, 20), (true, "Listo.".into(), 110, 12)]);
            let cfg = EndpointConfig { base_url: base, ..Default::default() };
            let reg = ModuleRegistry::default_scientific();
            let cancel = Arc::new(AtomicBool::new(false));
            let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("plot");
            assert_eq!((out.figure.is_some(), out.rounds, out.reply.as_str()), (drawn, 3, "Listo."));
        }
    }

    #[test]
    fn test_compare_honest_token_deltas() {
        let (base, _) = spawn_scripted_server(vec![
            (true, "Passive reply 1".into(), 20, 40),
            (true, "Passive reply 2".into(), 20, 40),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = Arc::new(ModuleRegistry::default_scientific());
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let toggles = ModuleToggles { sci: true, canvas: true, mode: RoutingMode::Auto, ..Default::default() };
        run_compare(&cfg, &[], "What is entropy?", &[], &toggles, &reg, &cancel, tx);
        let done = rx
            .into_iter()
            .find_map(|e| match e {
                ProgressEvent::CompareDone(r) => Some(r),
                _ => None,
            })
            .unwrap()
            .expect("compare");
        assert_eq!(done.on.status, TurnStatus::PassiveBypassed);
        assert!(done.total_token_delta_pct.is_none());
        assert!(done.out_token_delta_pct.is_none());
    }

    #[test]
    fn test_empty_cgrm_tag_is_truncated_and_canvas_scalars_returned() {
        // 1. Empty / unclosed <cgrm> tag must surface CompilerTruncated, not PassiveBypassed
        let (base1, _) = spawn_scripted_server(vec![(false, "<cgrm>".into(), 20, 5)]);
        let cfg1 = EndpointConfig { base_url: base1, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out1 = with_commands(&cfg1, "Calculate 2+2", &reg, &cancel, |_| {}).expect("empty tag");
        assert!(matches!(out1.status, TurnStatus::CompilerTruncated(_)));

        // 2. Combined turn must return canvas_scalars so export/reload reproduces exact SHA-256
        let (base2, _) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"assert","s":"rad","r":"v","o":0.35},{"op":"canvas","code":"c=circle(x,y,0,0,rad); r=c; g=c; b=0.2"}]</cgrm>"#.into(), 40, 30),
            (true, "Done.".into(), 70, 5),
        ]);
        let cfg2 = EndpointConfig { base_url: base2, ..Default::default() };
        let out2 = with_commands(&cfg2, "Compute 0.35 and draw circle", &reg, &cancel, |_| {}).expect("scalars");
        assert!((out2.canvas_scalars["rad"] - 0.35).abs() < 1e-12);
    }

    #[test]
    fn test_sanitize_res_tags_and_fallback_bare_json_recovery() {
        assert_eq!(sanitize_visible_reply("\n<res>\nHello\n</res>\n"), "Hello");

        // Bare fenced JSON without <cgrm> tags should still execute deterministically
        let (base, _) = spawn_scripted_server(vec![
            (false, "```json\n[{\"op\":\"eval\",\"code\":\"6 * 7\"}]\n```".into(), 30, 15),
            (true, "<res>The exact verified answer is 42.</res>".into(), 50, 10),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "Compute 6 * 7", &reg, &cancel, |_| {}).expect("fallback");
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["sci".into()]));
        assert_eq!(out.reply, "The exact verified answer is 42.");
        assert_eq!(out.verified_math.unwrap()["value"].as_f64().unwrap(), 42.0);
    }

    #[test]
    fn test_data_turn_draws_a_figure_and_checks_the_reply() {
        let (base, reqs) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"assert","s":"x","r":"v","o":[1,2,3,4],"unit":"s"},{"op":"assert","s":"y","r":"v","o":[2.1,3.9,6.2,7.8],"unit":"m"},{"op":"eval","code":"f = fit_line(x, y)"},{"op":"figure","code":"title(\"Walk\"); plot(x, y, f); show(f_slope)"}]</cgrm>"#.into(), 60, 40),
            (true, "The speed is 1.94 m/s, about 7.2 km/h.".into(), 110, 12),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut live = 0;
        let prompt = "Fit a line and plot it: x = 1, 2, 3, 4 s; y = 2.1, 3.9, 6.2, 7.8 m";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |ev| {
            live += usize::from(matches!(ev, ProgressEvent::LiveFigure(_)));
        })
        .expect("figure turn");
        assert_eq!(live, 1);
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["sci".into(), "canvas".into()]));
        let figure = out.figure.expect("figure");
        assert!(figure.svg.starts_with("<svg"));
        assert_eq!(figure.payload.as_array().unwrap().len(), 4);
        let check = out.number_check.expect("check");
        assert_eq!((check.from_engine, check.unmatched), (1, vec!["7.2 km/h".to_string()]));
        assert!(check.assumed.is_empty());
        assert_eq!(out.trace[0].commands.len(), out.trace[0].results.len());

        // The model gets the summary of the figure, not the drawing.
        let sent = reqs.lock().unwrap();
        assert!(sent[0].contains("residuals(f)") && !sent[1].contains("<svg"));
    }

    #[test]
    fn a_backpack_corrects_the_model_and_answers() {
        let (base, reqs) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"entails","premise":["rain -> wet","wet"],"conclusion":"rain"}]</cgrm>"#.into(), 40, 30),
            (false, r#"<cgrm>[{"op":"entails","premises":["rain -> wet","wet"],"conclusion":"rain"}]</cgrm>"#.into(), 90, 30),
            (true, "It doesn't follow: something else can wet the street.".into(), 110, 12),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let prompt = "Is this argument valid? If it rains the street is wet. The street is wet. So it rained.";
        let out = with_commands(&cfg, prompt, &reg, &cancel, |_| {}).expect("logic turn");
        assert_eq!(out.status, TurnStatus::CgrmUsed(vec!["logic".into()]));
        assert_eq!(out.trace.len(), 2);
        assert_eq!(out.trace[1].results[0]["verdict"], "does_not_follow");
        let sent = reqs.lock().unwrap();
        assert!(!sent[0].contains("CGRM-Canvas") && !sent[0].contains("CODATA"), "only this backpack is offered");
        assert!(sent[1].contains("Unknown field 'premise'") && sent[1].contains("usage"));
        assert!(!sent[2].contains("truth_table"), "the model doesn't get what only the sheet shows");
    }

    #[test]
    fn test_inputs_alone_are_not_a_result() {
        let (base, _) = spawn_scripted_server(vec![
            (false, r#"<cgrm>[{"op":"assert","s":"d","r":"v","o":10,"unit":"m"}]</cgrm>"#.into(), 50, 30),
            (true, "The distance is 10 m.".into(), 130, 10),
        ]);
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let out = with_commands(&cfg, "Compute d = 10 m", &reg, &cancel, |_| {}).expect("assert only");
        assert!(out.verified_math.is_none());
        assert_eq!(out.number_check.unwrap().from_question, 1);
    }

    #[test]
    #[ignore]
    fn live_e2e_smoke_test() {
        let base_url = std::env::var("CGRM_LIVE_URL").unwrap_or_else(|_| "http://127.0.0.1:1337/v1".into());
        let model = std::env::var("CGRM_LIVE_MODEL").unwrap_or_else(|_| "qwen3.5-9b-generic-gpu".into());
        let prompt = std::env::var("CGRM_LIVE_PROMPT").unwrap_or_else(|_| {
            "Un péndulo simple tiene longitud L = 145 +/- 0.4 cm bajo gravedad estándar g_0. Calcula su periodo exacto T en segundos SI con incertidumbre RSS y dibuja el péndulo en CGRM canvas con etiquetas.".into()
        });
        let out_png = std::env::var("CGRM_LIVE_PNG").ok();
        let cfg = EndpointConfig { base_url, api_key: String::new(), model: model.clone(), temperature: 0.0 };
        let reg = ModuleRegistry::default_scientific();
        let cancel = Arc::new(AtomicBool::new(false));
        let toggles = ModuleToggles::default();
        let out = run_turn(&cfg, &[], &prompt, &toggles, &reg, &cancel, |ev| {
            if let ProgressEvent::ProcessStep(s) = ev {
                println!("  [STEP] {s}");
            }
        }).expect("live run_turn");
        println!("=== MODEL: {model} ===");
        println!("STATUS: {:?}", out.status);
        println!("USAGE: in={} out={} tot={} est={}", out.usage.prompt_tokens, out.usage.completion_tokens, out.usage.total_tokens, out.usage.estimated);
        println!("TIMING: llm={:.1}ms kernel={:.2}ms canvas={:.1}ms rounds={}", out.llm_ms, out.kernel_ms, out.canvas_ms, out.rounds);
        println!("VERIFIED_MATH: {:?}", out.verified_math);
        println!("CANVAS_CODE: {:?}", out.canvas_code);
        println!("CANVAS_LABELS: {:?}", out.canvas_labels);
        if let (Some(path), Some(ref r)) = (out_png, &out.canvas_render) {
            let png = crate::canvas_dsl::encode_png_rgba(r.width, r.height, &r.rgba).expect("encode png");
            std::fs::write(&path, png).expect("write png");
            println!("SAVED_PNG: {path} ({}x{}, sha256={})", r.width, r.height, &r.sha256[..12]);
        }
        println!("NUMBER_CHECK: {:?}", out.number_check);
        println!("FIGURE: {:?}", out.figure.as_ref().map(|f| &f.payload));
        let (reply, thinking) = (out.reply.clone(), out.thinking.clone());
        let stored = crate::storage::StoredTurn::new(prompt, out);
        println!("COMMANDS: {:?}", crate::sheet::commands_of(&stored));
        println!("THINKING_LEN: {}", thinking.len());
        println!("THINKING_TAIL:\n{}", thinking.chars().rev().take(400).collect::<String>().chars().rev().collect::<String>());
        println!("REPLY_PREVIEW:\n{}", reply.chars().take(600).collect::<String>());
    }
}
