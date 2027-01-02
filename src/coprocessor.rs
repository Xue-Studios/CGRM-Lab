//! Modular Coprocessor trait, TurnContext, CgrmCanvasModule, and Auto/Always/Off routing registry.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use cgrm::engine::CgrmEngine;
use cgrm::guide::{needs_data_tools, DATA_EXAMPLE, EXAMPLE};
use cgrm_figure::Figure;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audio_pack::AudioPack;
use crate::backpack::{Doubt, PackModule, View};
use crate::canvas_dsl::{render_canvas_with_labels, CanvasLabel, CanvasRender};
use crate::figure;
use crate::llm_client::ChatMsg;
use crate::logic_pack::LogicPack;
use crate::picture_pack::PicturePack;
use crate::sci_module::{asks_to_calculate, CgrmSciModule, WORKED};
use crate::solid_pack::SolidPack;

pub const PREVIEW_WIDTH: u32 = 480;
pub const PREVIEW_HEIGHT: u32 = 270;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutingMode {
    Auto,
    Always,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleToggles {
    pub sci: bool,
    pub canvas: bool,
    pub mode: RoutingMode,
    /// The other backpacks, by id. One that isn't here is on, as in the settings saved before it existed.
    #[serde(default)]
    pub packs: BTreeMap<String, bool>,
}

impl Default for ModuleToggles {
    fn default() -> Self {
        Self {
            sci: true,
            canvas: true,
            mode: RoutingMode::Auto,
            packs: BTreeMap::new(),
        }
    }
}

pub struct TurnContext {
    pub engine: CgrmEngine,
    pub scalars: HashMap<String, f64>,
    pub latest_canvas: Option<(String, Vec<CanvasLabel>, CanvasRender)>,
    /// The commands that the engine accepted, in order.
    pub commands: Vec<Value>,
    /// Where the current round starts in `commands`.
    pub round_start: usize,
    /// A figure with the payload that draws it again.
    pub latest_figure: Option<(Value, Figure)>,
    /// What the sheet shows for the last command of a backpack.
    pub view: Option<View>,
    /// The names that the model gave to the gravity that it calculates, which here is g.
    pub own_gravity: Vec<String>,
}

impl TurnContext {
    pub fn new() -> Self {
        Self {
            engine: figure::new_engine(),
            scalars: HashMap::new(),
            latest_canvas: None,
            commands: Vec::new(),
            round_start: 0,
            latest_figure: None,
            view: None,
            own_gravity: Vec::new(),
        }
    }

    pub fn start_round(&mut self) {
        self.round_start = self.commands.len();
    }
}

pub trait Coprocessor: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn ops(&self) -> &'static [&'static str];
    fn matches_prompt(&self, prompt: &str) -> bool;
    fn system_spec(&self, prompt: &str) -> String;
    /// Questions like this one, each with the commands that answer it.
    fn examples(&self, _: &str) -> Vec<(&'static str, &'static str)> {
        Vec::new()
    }
    fn execute_cmd(&self, ctx: &mut TurnContext, cmd: &Value) -> Option<Value>;
    /// Why a command that worked may not be what the question asks for. Its result is the last one of `results`, after
    /// those of the commands before it.
    fn doubt(&self, _command: &Value, _results: &[Value], _question: &str) -> Option<Doubt> {
        None
    }
}

const CANVAS_SPEC: &str = "\
- Render deterministic 16:9 float64 technical diagram or math plot: {\"op\":\"canvas\",\"code\":\"<shader DSL>\",\"labels\":[{\"text\":\"L=1.45m\",\"x\":0.2,\"y\":-0.1,\"color\":\"#5EEAD4\",\"scale\":1.0}]}\n\
  Coords: x in [-aspect, +aspect] (aspect~1.78), y in [-1, 1]; constants pi, tau, e; any scalar asserted via CGRM-Sci is also in scope.\n\
  Level-2 Vector/SDF primitives (return [0,1] masks): circle(x,y,cx,cy,r), ring(x,y,cx,cy,r,w), rect(x,y,cx,cy,hw,hh), ellipse(x,y,cx,cy,rx,ry), line(x,y,x1,y1,x2,y2,w), arrow(x,y,x1,y1,x2,y2,w), tri(x,y,x1,y1,x2,y2,x3,y3), grid(x,y,step,w), axes(x,y,w).\n\
  Math & procedural helpers: noise(x,y), fbm(x,y), sqrt, sin, cos, tan, exp, log, abs, min, max, atan2, hypot, mod, fract, clamp, smoothstep, mix.\n\
  Optional 'labels' array stamps crisp deterministic text/scientific symbols (±, π, °, µ, Ω, τ, Δ, λ, →, ², ³, √) at normalized (x,y) coordinates.\n\
  Give every name its value before you use it, and end with the color: r = ...; g = ...; b = ... all three, in [0,1], separated by ';'. A radius is rad, never r. Keep code concise (<= 36 statements).";

pub struct CgrmCanvasModule;

impl Coprocessor for CgrmCanvasModule {
    fn id(&self) -> &'static str {
        "canvas"
    }

    fn display_name(&self) -> &'static str {
        "CGRM-Canvas"
    }

    fn ops(&self) -> &'static [&'static str] {
        &["canvas", "figure"]
    }

    fn matches_prompt(&self, prompt: &str) -> bool {
        // A wavelength is a number, and "onda" alone is a drawing.
        let low = prompt.to_lowercase().replace("longitud de onda", "");
        const VISUAL_KEYWORDS: &[&str] = &[
            "draw", "plot", "visualize", "render", "diagram", "schematic", "illustrate",
            "canvas", "figure", "graph", "field plot", "interference pattern", "dipole field",
            "fractal", "mandala", "solar system", "orbit", "circuit diagram",
            "dibuja", "grafica", "gráfica", "visualiza", "representa", "representacion",
            "representación", "esquema", "diagrama", "imagen", "sistema solar", "orbita",
            "órbita", "campo electrico", "campo eléctrico", "onda", "interferencia",
        ];
        VISUAL_KEYWORDS.iter().any(|kw| low.contains(kw))
    }

    fn system_spec(&self, _prompt: &str) -> String {
        CANVAS_SPEC.to_string()
    }

    fn doubt(&self, _: &Value, results: &[Value], _: &str) -> Option<Doubt> {
        let missing = |w: &&str| w.contains("can't be seen") || w.contains("nothing can be seen") || w.contains("has one color");
        let text = results.last()?["warnings"].as_array()?.iter().filter_map(Value::as_str).find(missing)?;
        Some(Doubt { key: "doubt_unseen", text: format!("The drawing lacks something. {text}") })
    }

    fn execute_cmd(&self, ctx: &mut TurnContext, cmd: &Value) -> Option<Value> {
        let op = cmd.get("op").and_then(|v| v.as_str())?;
        if op == "figure" {
            return Some(draw_figure(ctx, cmd));
        }
        if op != "canvas" {
            return None;
        }
        // The two drawings are easy to mix up, and only a figure has these.
        if cmd["code"].as_str().is_some_and(|c| c.contains("curve(") || c.contains("plot(")) {
            let mut figure = cmd.clone();
            figure["op"] = json!("figure");
            if let Some(fields) = figure.as_object_mut() {
                fields.remove("labels");
            }
            return Some(draw_figure(ctx, &figure));
        }
        let Some(code) = cmd.get("code").and_then(|v| v.as_str()).map(str::trim) else {
            return Some(json!({"ok": false, "code": "ERR_SYNTAX", "error": "canvas requires string 'code'."}));
        };
        let labels: Vec<CanvasLabel> = cmd
            .get("labels")
            .and_then(|v| serde_json::from_value::<Vec<CanvasLabel>>(v.clone()).ok())
            .unwrap_or_default();
        match render_canvas_with_labels(code, PREVIEW_WIDTH, PREVIEW_HEIGHT, &ctx.scalars, &labels) {
            Ok(rendered) => {
                let mut meta = json!({
                    "ok": true,
                    "kind": "canvas",
                    "width": rendered.width,
                    "height": rendered.height,
                    "sha256": rendered.sha256,
                    "render_ms": rendered.render_ms,
                    "bytes": rendered.code_bytes,
                    "labels": labels.len(),
                });
                if !rendered.warnings.is_empty() {
                    meta["warnings"] = json!(rendered.warnings);
                }
                ctx.latest_canvas = Some((code.to_string(), labels, rendered));
                Some(meta)
            }
            Err(err) => Some(json!({
                "ok": false,
                "code": "ERR_CANVAS_DSL",
                "error": err,
            })),
        }
    }
}

/// A figure refuses a number in its words, because nobody calculated it. The 2 of "T^2 (s^2)" is part of a name: T² (s²).
fn powers_in_words(code: &str) -> String {
    const SMALL: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    let (mut out, mut in_words) = (String::with_capacity(code.len()), false);
    let mut rest = code;
    while let Some(c) = rest.chars().next() {
        in_words ^= c == '"';
        let power = rest.strip_prefix("**").or(rest.strip_prefix('^')).filter(|_| in_words && out.ends_with(char::is_alphabetic));
        let digit = power.and_then(|p| p.chars().next()?.to_digit(10)).filter(|_| !power.is_some_and(|p| p[1..].starts_with(|c: char| c.is_ascii_digit())));
        if let (Some(power), Some(digit)) = (power, digit) {
            out.push(SMALL[digit as usize]);
            rest = &power[1..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn with_code(cmd: &Value, code: String) -> Value {
    let mut better = cmd.clone();
    better["code"] = json!(code);
    better
}

/// The code of a figure without the results of `show` that use a name, or nothing when the name isn't there.
fn without_shown(code: &str, name: &str) -> Option<String> {
    let start = code.find("show(")?;
    let end = start + code[start..].find(')')?;
    let uses = |arg: &&str| arg.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name);
    let args: Vec<&str> = code[start + 5..end].split(',').map(str::trim).collect();
    let left: Vec<&str> = args.iter().copied().filter(|a| !uses(a)).collect();
    if left.len() == args.len() {
        return None;
    }
    let shown = if left.is_empty() { String::new() } else { format!("show({})", left.join(", ")) };
    let code = format!("{}{shown}{}", &code[..start], &code[end + 1..]);
    Some(code.split(';').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("; "))
}

/// What a formula gives a name to: `f` and `g` in `f = fit_line(x, y); g = 2*f_slope`.
fn named(code: &str) -> impl Iterator<Item = &str> {
    code.split(';').filter_map(|s| s.split_once('=')).map(|(name, _)| name.trim())
}

fn has_word(code: &str, word: &str) -> bool {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == word)
}

fn with_word(code: &str, word: &str, other: &str) -> String {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(at) = rest.find(word) {
        let end = at + word.len();
        let whole = !rest[..at].ends_with(in_word) && !rest[end..].starts_with(in_word);
        out.push_str(&rest[..at]);
        out.push_str(if whole { other } else { word });
        rest = &rest[end..];
    }
    out + rest
}

/// g_0, g_calc, g_0_exp and the like.
fn is_own_gravity(name: &str) -> bool {
    const ENDS: &[&str] = &["calc", "calculated", "calculada", "exp", "experimental", "est", "fit", "measured", "medida", "result", "value", "val"];
    let rest = ["g_0", "g0", "g"].iter().find_map(|start| name.strip_prefix(start));
    name != "g" && rest.is_some_and(|r| r.is_empty() || r.strip_prefix('_').is_some_and(|end| ENDS.contains(&end)))
}

/// A command with its calculated gravity called g. Small models call it g_0, which is a constant of CGRM: the
/// calculation was refused, the plot showed 9.81, and after the correction the sheet had two values of g.
fn own_names(ctx: &mut TurnContext, cmd: &Value) -> Option<Value> {
    let code = cmd["code"].as_str().filter(|_| cmd["op"] == "eval" || cmd["op"] == "figure")?;
    let gives_g = |from: usize| ctx.commands[from..].iter().any(|c| c["op"] == "eval" && c["code"].as_str().is_some_and(|c| named(c).any(|n| n == "g")));
    // A g that the question gives, or that the model already has, is another one.
    let taken = has_word(code, "g")
        || ctx.commands.iter().any(|c| c["op"] == "assert" && c["s"] == "g")
        || gives_g(if ctx.own_gravity.is_empty() { 0 } else { ctx.round_start });
    let new = named(code).find(|n| is_own_gravity(n)).filter(|n| cmd["op"] == "eval" && !taken && !ctx.own_gravity.iter().any(|o| o == n));
    if let Some(name) = new {
        ctx.own_gravity.push(name.to_string());
    }
    let better = ctx.own_gravity.iter().fold(code.to_string(), |code, name| with_word(&code, name, "g"));
    (better != code).then(|| with_code(cmd, better))
}

/// A plot of a fit that shows CGRM's constant g_0 where the gravity of those data should be.
fn shows_a_constant(ctx: &TurnContext, cmd: &Value) -> Option<Value> {
    let code = cmd["code"].as_str().filter(|_| cmd["op"] == "figure")?;
    let shown = code.split_once("show(")?.1.split(')').next()?;
    let calculated = |c: &Value| c["op"] == "eval" && c["code"].as_str().is_some_and(|c| c.contains("fit_line("));
    if !has_word(shown, "g_0") || has_word(shown, "g") || !ctx.commands.iter().any(calculated) {
        return None;
    }
    Some(json!({
        "ok": false,
        "code": "ERR_FIGURE_DATA",
        "error": "g_0 is a constant of CGRM, 9.80665 m/s^2, so the plot would not show the gravity of these data.",
        "hint": "Show the name of the gravity that you calculated from the fit, as in show(g in m/s^2)."
    }))
}

/// `show(g, "m/s^2")` as `show(g in m/s^2)`, if there is one.
fn units_in_show(code: &str) -> Option<String> {
    let start = code.find("show(")? + 5;
    let end = start + code[start..].find(')')?;
    let mut args: Vec<String> = Vec::new();
    for arg in code[start..end].split(',').map(str::trim) {
        let unit = arg.trim_matches('"').replace('²', "^2").replace('³', "^3");
        match args.last_mut().filter(|last| (arg.starts_with('"') || arg.contains('/')) && !arg.contains(" in ") && !last.contains(" in ")) {
            Some(last) => *last = format!("{last} in {unit}"),
            None => args.push(arg.to_string()),
        }
    }
    let better = format!("{}{}{}", &code[..start], args.join(", "), &code[end..]);
    (better != code).then_some(better)
}

/// A model that corrects itself sends all its commands again, so the round comes first. If it sent only the
/// figure, the whole turn has what it needs.
fn draw_figure(ctx: &mut TurnContext, cmd: &Value) -> Value {
    let mut cmd = cmd.clone();
    if let Some(code) = cmd["code"].as_str().map(powers_in_words) {
        cmd["code"] = json!(code);
    }
    let cmd = &cmd;
    let payload = |from: usize| Value::Array(ctx.commands[from..].iter().chain([cmd]).cloned().collect());
    let round = payload(ctx.round_start);
    let drawn = figure::render(&round, figure::CARD_WIDTH).map(|f| (round, f)).or_else(|first| {
        let turn = payload(0);
        figure::render(&turn, figure::CARD_WIDTH).map(|f| (turn, f)).map_err(|last| (first, last))
    });
    let (first, last) = match drawn {
        Ok((payload, figure)) => {
            let mut summary = figure.summary();
            summary["kind"] = json!("figure");
            ctx.latest_figure = Some((payload, figure));
            return summary;
        }
        Err((first, last)) => (first.to_json(), last.to_json()),
    };
    let (code, error) = (cmd["code"].as_str().unwrap_or_default(), last["error"].as_str().unwrap_or_default());
    // show(g, "m/s^2") has one meaning only, and the engine writes it show(g in m/s^2).
    if let Some(better) = units_in_show(code).filter(|_| error.starts_with("show takes")) {
        return draw_figure(ctx, &with_code(cmd, better));
    }
    // A plot with one result less is still the plot, if it says so.
    let unknown = error.strip_prefix("Variable '").and_then(|e| e.split_once("' is not defined")).map(|(name, _)| name);
    if let Some((name, better)) = unknown.and_then(|name| Some((name, without_shown(code, name)?))) {
        let mut drawn = draw_figure(ctx, &with_code(cmd, better));
        if let Some(notes) = drawn["notes"].as_array_mut() {
            notes.push(json!(format!("The plot leaves out {name}, because nothing calculated it.")));
        }
        return drawn;
    }
    // With only the figure in the round, its own error would say that the data don't exist.
    let mut refused = if ctx.round_start == ctx.commands.len() { last.clone() } else { first };
    // Small models then ask for the unit that came out, and keep the formula that is wrong.
    if refused["hint"].is_null() && refused["error"].as_str().is_some_and(|e| e.contains("which can't be shown in")) {
        refused["hint"] = json!("If the unit you asked for is the right one, the formula of that result is wrong. If it uses a fit, the slope of fit_line(x, y) is y over x: write the law as y = (...)*x with that y and that x, and solve what multiplies x for the result. Send the corrected eval before the figure.");
    }
    if refused["hint"].is_null() && code.contains('\'') {
        refused["hint"] = json!("Write formulas and names without quotes: curve(x*exp(-x), x, 0, 8). Only words go between double quotes.");
    }
    refused
}

/// Plots as a model should write them, for data and for a formula.
const PLOT_DATA: (&str, &str) = (
    "Draw these points with their best line: t = 0, 1, 2, 3 s and h = 5.1, 7, 8.8, 11.2 cm.",
    r#"[{"op":"assert","s":"t","r":"v","o":[0,1,2,3],"unit":"s"},{"op":"assert","s":"h","r":"v","o":[5.1,7,8.8,11.2],"unit":"cm"},{"op":"eval","code":"f = fit_line(t, h)"},{"op":"figure","code":"title(\"Height\"); plot(t, h, f); show(f_slope)"}]"#,
);
/// For a line through a power of the data, which is how a law becomes a line. Without the step in words, small models
/// multiply by the slope where they should divide. They also copy the formula, so its result is nothing that they are
/// often asked for: with a fall here, one gave the g of a pendulum as 2/slope, with the right unit.
const PLOT_LAW: (&str, &str) = (
    "A string d = 0.6 m long sounds at nu = 83, 118, 144, 167 Hz, each +/- 1 Hz, when a force F = 20, 40, 60, 80 N stretches it. Fit a line to nu**2 against F, find its linear density mu, and plot it with its residuals.",
    r#"[{"op":"explain","text":"nu**2 against F: nu**2 = (1/(4*d**2*mu))*F, so slope = 1/(4*d**2*mu), and mu = 1/(4*d**2*slope)"},{"op":"assert","s":"d","r":"v","o":0.6,"unit":"m"},{"op":"assert","s":"F","r":"v","o":[20,40,60,80],"unit":"N"},{"op":"assert","s":"nu","r":"v","o":[83,118,144,167],"unit":"Hz","err":1},{"op":"eval","code":"nu2 = nu**2; f = fit_line(F, nu2)"},{"op":"eval","code":"mu = 1/(4*d**2*f_slope)"},{"op":"figure","code":"title(\"Force and frequency\"); plot(F, nu2, f); residuals(f); show(mu in g/m)"}]"#,
);
const OWN_LAW: &str = "- A line to y against x, in Spanish \"y frente a x\", is fit_line(x, y).\n- What a slope is equal to depends on the law. Before the fit, write in an explain step the law of MY question as y = (...)*x, with the y and the x of the fit and all its constants. What multiplies x is the slope: solve it for what I ask. The formula of an example is only for its own law.\n- g_0 is a constant of CGRM, so a gravity that you calculate is g.";
const PLOT_CURVE: (&str, &str) = (
    "Plot y = 3 sin(2x) for x from 0 to 5.",
    r#"[{"op":"figure","code":"title(\"A sine\"); curve(3*sin(2*x), x, 0, 5)"}]"#,
);

/// Whether a drawing is a plot of data or of a formula, which needs the engine too.
pub fn asks_for_plot(prompt: &str) -> bool {
    const WORDS: &[&str] = &[
        "plot", "graph", "chart", "curve", "histogram", "scatter", "best fit", "gráfica", "grafica", "gráfico",
        "grafico", "curva", "ajuste", "dispersión", "dispersion",
        "la función", "la funcion", "the function",
    ];
    let low = prompt.to_lowercase();
    WORDS.iter().any(|w| low.contains(w)) || needs_data_tools(prompt)
}

/// The same, for a question that asks to draw it. "The function of the heart" has those words and wants no plot.
pub fn asks_for_plot_of(prompt: &str) -> bool {
    CgrmCanvasModule.matches_prompt(prompt) && asks_for_plot(prompt)
}

pub struct ModuleRegistry {
    modules: Vec<Box<dyn Coprocessor>>,
}

impl ModuleRegistry {
    pub fn default_scientific() -> Self {
        Self {
            modules: vec![
                Box::new(CgrmSciModule),
                Box::new(CgrmCanvasModule),
                Box::new(PackModule(Arc::new(LogicPack))),
                Box::new(PackModule(Arc::new(AudioPack))),
                Box::new(PackModule(Arc::new(SolidPack))),
                Box::new(PackModule(Arc::new(PicturePack))),
            ],
        }
    }

    pub fn is_enabled(id: &str, toggles: &ModuleToggles) -> bool {
        match id {
            "sci" => toggles.sci,
            "canvas" => toggles.canvas,
            _ => toggles.packs.get(id).copied().unwrap_or(true),
        }
    }

    /// Id and name of each module, in order.
    pub fn list(&self) -> Vec<(&'static str, &'static str)> {
        self.modules.iter().map(|m| (m.id(), m.display_name())).collect()
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.modules.iter().map(|m| m.id()).collect()
    }

    /// The module that an operation belongs to.
    pub fn owner(&self, op: &str) -> Option<&'static str> {
        self.modules.iter().find(|m| m.ops().contains(&op)).map(|m| m.id())
    }

    /// Whether a question starts from the one before, as "and with 450 Hz?" does.
    pub fn goes_on(prompt: &str) -> bool {
        const STARTS: &[&str] = &["y ", "¿y ", "ahora ", "con ", "pero ", "más ", "mas ", "and ", "now ", "with ", "but ", "what if ", "¿qué pasa si ", "que pasa si ", "qué pasa si "];
        const AGAIN: &[&str] = &["hazlo ", "hazla ", "cámbia", "cambia ", "otra vez", "make it ", "change it", "again"];
        const TALKS: &[&str] = &["por qué", "por que", "porque", "why", "gracias", "thank"];
        let low = prompt.trim().to_lowercase().replace("against", "");
        low.chars().count() < 160 && !TALKS.iter().any(|w| low.contains(w)) && (STARTS.iter().any(|w| low.starts_with(w)) || AGAIN.iter().any(|w| low.contains(w)))
    }

    /// The text that says which backpacks a question needs. "And with 450 Hz?" needs the ones of the question before.
    pub fn routed(&self, history: &[ChatMsg], prompt: &str, toggles: &ModuleToggles) -> String {
        if toggles.mode == RoutingMode::Auto && Self::goes_on(prompt) && self.active_ids_for_prompt(prompt, toggles).is_empty() {
            let asked = |m: &&ChatMsg| m.role == "user" && !self.active_ids_for_prompt(&m.content, toggles).is_empty();
            if let Some(before) = history.iter().rev().find(asked) {
                return format!("{}\n{prompt}", before.content);
            }
        }
        prompt.to_string()
    }

    pub fn active_ids_for_prompt(&self, prompt: &str, toggles: &ModuleToggles) -> Vec<&'static str> {
        if toggles.mode == RoutingMode::Off {
            return Vec::new();
        }
        let always = toggles.mode == RoutingMode::Always;
        let draws = toggles.canvas && CgrmCanvasModule.matches_prompt(prompt);
        self.modules
            .iter()
            .filter(|m| Self::is_enabled(m.id(), toggles))
            .filter(|m| always || m.matches_prompt(prompt) || (m.id() == "sci" && draws && asks_for_plot(prompt)))
            .map(|m| m.id())
            .collect()
    }

    pub fn build_system_prompt(&self, active_ids: &[&'static str], prompt: &str) -> String {
        let mut specs = Vec::new();
        let mut examples = Vec::new();
        let worked = |(q, c): &(&str, &str)| format!("Question: {q}\n<cgrm>[{c}]</cgrm>");
        // A backpack made for the question goes first, and the general one is then a single line.
        let special = |id: &str| active_ids.contains(&id) && !matches!(id, "sci" | "canvas");
        let brief = self.modules.iter().any(|m| special(m.id())) && !asks_to_calculate(prompt) && !active_ids.contains(&"canvas");
        for m in self.modules.iter().filter(|m| special(m.id())) {
            specs.push(format!("[{}]\n{}", m.display_name(), m.system_spec(prompt)));
            examples.extend(m.examples(prompt).iter().map(worked));
        }
        for m in self.modules.iter().filter(|m| active_ids.contains(&m.id()) && !special(m.id())) {
            let spec = if brief { CgrmSciModule::brief() } else { m.system_spec(prompt) };
            specs.push(format!("[{}]\n{spec}", m.display_name()));
        }
        let data = needs_data_tools(prompt);
        let plots = active_ids.contains(&"sci") && active_ids.contains(&"canvas") && asks_for_plot(prompt);
        if plots {
            specs.push(format!("[Data plots and curves: use this and not canvas]\n{}", cgrm_figure::GUIDE.trim()));
            let power = ["**2", "^2", "²", "square", "cuadrado"].iter().any(|w| prompt.to_lowercase().contains(w));
            let shown = if power && data { PLOT_LAW } else { PLOT_DATA };
            if power && data {
                specs.push(OWN_LAW.to_string());
            }
            examples.push(format!("Question: {}\n<cgrm>{}</cgrm>", shown.0, shown.1));
            examples.push(format!("Question: {}\n<cgrm>{}</cgrm>", PLOT_CURVE.0, PLOT_CURVE.1));
        } else if active_ids.contains(&"sci") && !brief {
            examples.push(format!("Example (math): <cgrm>{EXAMPLE}</cgrm>"));
            if data {
                examples.push(format!("Example (data): <cgrm>{DATA_EXAMPLE}</cgrm>"));
            } else {
                examples.extend(WORKED.iter().map(|(q, c)| format!("Question: {q}\n<cgrm>{c}</cgrm>")));
            }
        }
        if active_ids.contains(&"canvas") && !plots {
            examples.push(
                "Example (canvas): <cgrm>[{\"op\":\"canvas\",\"code\":\"rad=hypot(x,y); sun=circle(x,y,0,0,0.16); o1=ring(x,y,0,0,0.38,0.008); p1=circle(x,y,0.38,0,0.05); r=clamp(sun+0.25*o1+0.9*p1,0,1); g=clamp(0.78*sun+0.35*o1+0.55*p1,0,1); b=clamp(0.18*sun+0.6*o1+0.95*p1,0,1)\",\"labels\":[{\"text\":\"Sun\",\"x\":0,\"y\":-0.25,\"color\":\"#FDE047\",\"scale\":1.0}]}]</cgrm>".to_string(),
            );
        }
        let canvas_rules = if active_ids.contains(&"canvas") {
            "- NEVER substitute ASCII art for CGRM-Canvas. 'labels' is a separate top-level JSON field on the canvas command object, NEVER inside the 'code' string.\n"
        } else {
            ""
        };
        format!(
            "You have deterministic CGRM scientific coprocessors attached.\n\
             STRICT TURN-1 PROTOCOL:\n\
             - NEVER do mental arithmetic, and NEVER output <res> or </res> tags (the runtime injects <res> automatically).\n\
             - Start your Turn-1 visible output IMMEDIATELY with <cgrm>[ and end with ]</cgrm>. No prose or markdown fences before/after.\n\
             - Between the tags goes only a JSON array of commands, each one an object with \"op\". Numbers are plain digits, never a formula. NEVER write there the reasoning or the answer.\n\
             - Take every value from the question, not from the examples.\n\
             {canvas_rules}\
             - Keep any internal thinking brief so you emit <cgrm>[...]</cgrm> quickly.\n\
             Available commands:\n{}\n{}\n\
             After the runtime replies with <res>...</res>, write your clear, well-structured scientific answer \
             in the SAME language as the user's prompt (e.g., Spanish if asked in Spanish, English if asked in English) \
             using ONLY the numbers and verdicts of the results, with their units. Say what \"notes\" says the result assumes, and pass on every WARNING.",
            specs.join("\n"),
            examples.join("\n")
        )
    }

    /// The commands that may not be what the question asks for, each with its place.
    pub fn doubts(&self, commands: &[Value], results: &[Value], question: &str) -> Vec<(usize, Doubt)> {
        let doubt = |(i, command): (usize, &Value)| {
            let op = command["op"].as_str().filter(|_| results[i]["ok"] == true)?;
            let found = self.modules.iter().find(|m| m.ops().contains(&op))?.doubt(command, &results[..=i], question)?;
            Some((i, found))
        };
        commands.iter().take(results.len()).enumerate().filter_map(doubt).collect()
    }

    pub fn dispatch_command(
        &self,
        ctx: &mut TurnContext,
        enabled_ids: &[&'static str],
        cmd: &Value,
    ) -> Value {
        let Some(own) = own_names(ctx, cmd) else {
            return shows_a_constant(ctx, cmd).unwrap_or_else(|| self.run(ctx, enabled_ids, cmd));
        };
        let mut res = self.run(ctx, enabled_ids, &own);
        if res["written"].is_null() {
            res["written"] = own["code"].clone();
        }
        res
    }

    fn run(&self, ctx: &mut TurnContext, enabled_ids: &[&'static str], cmd: &Value) -> Value {
        let op = cmd.get("op").and_then(|v| v.as_str()).unwrap_or("");
        if op == "explain" {
            let txt = cmd.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
            return json!({"ok": true, "kind": "explain", "text": txt});
        }
        ctx.view = None;
        for m in &self.modules {
            if !enabled_ids.contains(&m.id()) {
                continue;
            }
            if let Some(res) = m.execute_cmd(ctx, cmd) {
                return res;
            }
        }
        let ops: Vec<&str> = self.modules.iter().filter(|m| enabled_ids.contains(&m.id())).flat_map(|m| m.ops()).copied().collect();
        let mut refused = json!({
            "ok": false,
            "code": "ERR_UNSUPPORTED_OP",
            "error": format!("There is no operation '{op}' here. The operations are: {}.", ops.join(", "))
        });
        if ops.contains(&"eval") {
            refused["hint"] = json!("A function such as mean or sqrt goes in the code of an eval: {\"op\":\"eval\",\"code\":\"mean(m)\"}.");
        }
        refused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_to_the_question_before_keeps_its_backpack() {
        let reg = ModuleRegistry::default_scientific();
        let auto = ModuleToggles::default();
        let said = |content: &str| [ChatMsg { role: "user".into(), content: content.into() }, ChatMsg { role: "assistant".into(), content: "Done.".into() }];
        let ids = |before: &str, prompt: &str| reg.active_ids_for_prompt(&reg.routed(&said(before), prompt, &auto), &auto);
        assert!(ids("Haz el sonido de un diapasón de 440 Hz", "¿Y más grave?").contains(&"audio"));
        assert!(ids("Make in 3D a steel cylinder", "Make it twice as long").contains(&"solid"));
        assert!(ids("Haz el sonido de un diapasón de 440 Hz", "¿Y por qué se oye así?").is_empty());
        assert!(ids("Haz el sonido de un diapasón de 440 Hz", "¿Qué libro me recomiendas?").is_empty());
        assert!(ids("¿Qué libro me recomiendas?", "¿Y otro más corto?").is_empty());
    }

    #[test]
    fn a_calculated_gravity_is_g_whatever_the_model_calls_it() {
        let reg = ModuleRegistry::default_scientific();
        let data = [json!({"op":"assert","s":"L","r":"v","o":[0.4,0.7,1.0],"unit":"m"}), json!({"op":"assert","s":"T","r":"v","o":[1.27,1.68,2.01],"unit":"s"})];
        let run = |ctx: &mut TurnContext, op: &str, code: &str| reg.dispatch_command(ctx, &["sci", "canvas"], &json!({"op": op, "code": code}));
        let fresh = || {
            let mut ctx = TurnContext::new();
            data.iter().for_each(|d| assert_eq!(reg.dispatch_command(&mut ctx, &["sci"], d)["ok"], true));
            assert_eq!(run(&mut ctx, "eval", "T2 = T**2; f = fit_line(L, T2)")["ok"], true);
            ctx
        };
        for name in ["g_0", "g_0_calc", "g_calc", "g0"] {
            let mut ctx = fresh();
            let g = run(&mut ctx, "eval", &format!("{name} = 4*pi**2/f_slope"));
            assert_eq!((g["ok"].as_bool(), g["written"].as_str()), (Some(true), Some("g = 4*pi**2/f_slope")), "{g}");
            let plot = run(&mut ctx, "figure", &format!("plot(L, T2, f); show({name} in m/s^2)"));
            assert_eq!((plot["ok"].as_bool(), plot["written"].as_str()), (Some(true), Some("plot(L, T2, f); show(g in m/s^2)")), "{plot}");
        }
        // With the constant as such, nothing changes.
        let mut ctx = fresh();
        assert!(run(&mut ctx, "eval", "T_1 = 2*pi*sqrt(L/g_0)")["written"].is_null());
        let constant = run(&mut ctx, "figure", "plot(L, T2, f); show(g_0 in m/s^2)");
        assert!(constant["error"].as_str().is_some_and(|e| e.contains("constant of CGRM")), "{constant}");
        run(&mut ctx, "eval", "g = 4*pi**2/f_slope");
        assert!(run(&mut ctx, "eval", "g_exp = 2*f_slope")["written"].is_null(), "two gravities stay two");
        assert_eq!(run(&mut ctx, "figure", "plot(L, T2, f); show(g in m/s^2, g_0 in m/s^2)")["ok"], true, "a comparison");
    }

    #[test]
    fn test_auto_router_passive_vs_math_vs_visual() {
        let reg = ModuleRegistry::default_scientific();
        let toggles = ModuleToggles::default();

        assert!(reg.active_ids_for_prompt("Explain what entropy is in one sentence", &toggles).is_empty());
        assert_eq!(reg.active_ids_for_prompt("Pendulum L = 145 +/- 0.4 cm", &toggles), vec!["sci"]);
        assert_eq!(reg.active_ids_for_prompt("dibuja el sistema solar con orbitas", &toggles), vec!["canvas"]);
        let both = reg.active_ids_for_prompt("Compute electric dipole potential at (0.2, 0.3) and draw the field", &toggles);
        assert!(both.contains(&"sci") && both.contains(&"canvas"));
        assert_eq!(reg.active_ids_for_prompt("Dibuja la curva de la exponencial", &toggles), vec!["sci", "canvas"]);
        assert_eq!(reg.active_ids_for_prompt("1.2 1.4 1.3 1.5 how scattered are they?", &toggles), vec!["sci"]);
    }

    #[test]
    fn a_backpack_can_be_switched_off() {
        let reg = ModuleRegistry::default_scientific();
        let prompt = "Is this argument valid? If it rains the street is wet. The street is wet. So it rained.";
        // Settings saved before the backpack existed.
        let mut toggles: ModuleToggles = serde_json::from_value(json!({"sci": true, "canvas": true, "mode": "Auto"})).unwrap();
        assert_eq!(reg.active_ids_for_prompt(prompt, &toggles), vec!["logic"]);
        toggles.packs.insert("logic".into(), false);
        assert!(reg.active_ids_for_prompt(prompt, &toggles).is_empty());

        let command = json!({"op": "sat", "formula": "a"});
        let mut ctx = TurnContext::new();
        assert_eq!(reg.dispatch_command(&mut ctx, &["sci"], &command)["code"], "ERR_UNSUPPORTED_OP");
        assert_eq!(reg.dispatch_command(&mut ctx, &["logic"], &command)["verdict"], "possible");
        assert_eq!(ctx.view.unwrap().pack, "logic");
        assert_eq!(reg.owner("sat"), Some("logic"));
    }

    #[test]
    fn test_prompt_has_only_what_the_question_needs() {
        let reg = ModuleRegistry::default_scientific();
        let ids = ["sci", "canvas"];
        let plain = reg.build_system_prompt(&["sci"], "Compute 2+2");
        assert!(plain.contains("case-sensitive") && plain.contains(WORKED[0].1) && !plain.contains("fit_line") && !plain.contains("figure"));
        let data = reg.build_system_prompt(&ids, "Fit a line to these measurements and plot them");
        assert!(data.contains("fit_line") && data.contains("residuals(f)") && data.contains(PLOT_DATA.1));
        let alone = reg.build_system_prompt(&["logic"], "Does it follow that Ana passed?");
        assert!(alone.contains("<cgrm>[{\"op\":\"entails\"") && !alone.contains("CODATA"));
        // A measure in a question for another backpack doesn't fill the prompt with the general one.
        let steel = "Make in 3D a steel cylinder of 20 mm. What is its mass?";
        let solid = reg.build_system_prompt(&reg.active_ids_for_prompt(steel, &ModuleToggles::default()), steel);
        assert!(solid.contains("NEVER from eval") && solid.contains(EXAMPLE) && !solid.contains("Built-in SI constants"), "{solid}");
    }

    #[test]
    fn the_plots_of_the_prompt_are_drawn() {
        let reg = ModuleRegistry::default_scientific();
        let mixed_up = PLOT_CURVE.1.replace("\"figure\"", "\"canvas\"");
        for (question, commands) in [PLOT_DATA, PLOT_LAW, PLOT_CURVE, ("the wrong operation", mixed_up.as_str())] {
            let mut ctx = TurnContext::new();
            for c in serde_json::from_str::<Vec<Value>>(commands).unwrap() {
                let r = reg.dispatch_command(&mut ctx, &["sci", "canvas"], &c);
                assert_eq!(r["ok"], true, "{question}: {r}");
            }
            assert!(ctx.latest_figure.is_some());
            if question == PLOT_LAW.0 {
                assert!((ctx.scalars["mu"] / 0.002 - 1.0).abs() < 0.02, "{}", ctx.scalars["mu"]);
            }
        }
    }

    #[test]
    fn a_power_in_the_words_of_a_figure_is_not_a_typed_number() {
        assert_eq!(powers_in_words(r#"title("T^2 in s**2 and x^12"); plot(L, T**2)"#), r#"title("T² in s² and x^12"); plot(L, T**2)"#);
        assert_eq!(units_in_show("plot(x); show(a, g, m/s²)").as_deref(), Some("plot(x); show(a, g in m/s^2)"));
        assert_eq!(units_in_show("show(a, b)"), None);
        assert_eq!(without_shown("plot(x); show(y_max, a); mark(1)", "y_max").as_deref(), Some("plot(x); show(a); mark(1)"));
        assert_eq!(without_shown("plot(y_max); show(a)", "y_max"), None);
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        for c in [
            json!({"op":"assert","s":"L","r":"v","o":[1,2,3],"unit":"m"}),
            json!({"op":"assert","s":"T","r":"v","o":[2.0,2.8,3.5],"unit":"s"}),
            json!({"op":"eval","code":"T_sq = T**2; f = fit_line(L, T_sq)"}),
            json!({"op":"figure","code":"title(\"T^2 vs L\"); plot(L, T_sq, f); label(T_sq, \"T^2\")"}),
            json!({"op":"eval","code":"g = 4*pi**2/f_slope"}),
            json!({"op":"figure","code":"plot(L, T_sq, f); residuals(f); show(f_slope, g, \"m/s^2\")"}),
        ] {
            let r = reg.dispatch_command(&mut ctx, &["sci", "canvas"], &c);
            assert_eq!(r["ok"], true, "{r}");
        }
    }

    #[test]
    fn a_plot_is_drawn_without_what_nobody_calculated() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let mut run = |code: &str| reg.dispatch_command(&mut ctx, &["sci", "canvas"], &json!({"op":"figure","code":code}));
        let drawn = run("title(\"A curve\"); curve(x*exp(-x), x, 0, 8); show(y_max, x_max)");
        assert_eq!(drawn["ok"], true, "{drawn}");
        assert!(drawn["notes"].to_string().contains("leaves out y_max") && drawn["notes"].to_string().contains("leaves out x_max"), "{drawn}");
        assert_eq!(run("curve(k*x, x, 0, 8); show(y_max)")["ok"], false);
        for c in [json!({"op":"assert","s":"h","r":"v","o":[1,2,3],"unit":"m"}), json!({"op":"assert","s":"t2","r":"v","o":[0.2,0.41,0.6],"unit":"s^2"}), json!({"op":"eval","code":"f = fit_line(h, t2); g = 2*f_slope"})] {
            assert_eq!(reg.dispatch_command(&mut ctx, &["sci", "canvas"], &c)["ok"], true);
        }
        let upside_down = reg.dispatch_command(&mut ctx, &["sci", "canvas"], &json!({"op":"figure","code":"plot(h, t2, f); show(g in m/s^2)"}));
        assert!(upside_down["hint"].as_str().unwrap_or("").contains("the formula of that result is wrong"), "{upside_down}");
    }

    #[test]
    fn test_figure_uses_the_round_or_the_whole_turn() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let enabled = ["sci", "canvas"];
        let run = |ctx: &mut TurnContext, c: Value| reg.dispatch_command(ctx, &enabled, &c);
        let x = json!({"op":"assert","s":"x","r":"v","o":[1,2,3,4],"unit":"s"});
        let y = json!({"op":"assert","s":"y","r":"v","o":[2.1,3.9,6.2,7.8],"unit":"m"});
        let fit = json!({"op":"eval","code":"f = fit_line(x, y)"});
        let plot = json!({"op":"figure","code":"title(\"Walk\"); plot(x, y, f); show(f_slope)"});
        for c in [&x, &y, &fit] {
            assert_eq!(run(&mut ctx, c.clone())["ok"], true);
        }
        let bad = run(&mut ctx, json!({"op":"figure","code":"title(\"Walk\"); plot(x, z)"}));
        assert_eq!(bad["ok"], false);
        assert!(ctx.latest_figure.is_none());

        // Only the figure again, and then everything again.
        ctx.start_round();
        let drawn = run(&mut ctx, plot.clone());
        assert_eq!((drawn["ok"].as_bool(), drawn["kind"].as_str()), (Some(true), Some("figure")), "{drawn}");
        assert!(drawn.get("svg").is_none());
        let missing = run(&mut ctx, json!({"op":"figure","code":"plot(x*c, y)"}));
        assert!(missing["error"].as_str().unwrap().contains("'c'"), "x is there, and c is what nobody gave: {missing}");
        ctx.start_round();
        for c in [&x, &y, &fit, &plot] {
            assert_eq!(run(&mut ctx, c.clone())["ok"], true);
        }
        assert_eq!(ctx.latest_figure.unwrap().0.as_array().unwrap().len(), 4);
    }

    #[test]
    fn test_names_keep_their_case_on_the_canvas() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let enabled = ["sci", "canvas"];
        for (name, value) in [("M", 0.25), ("m", 0.75)] {
            reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"assert","s":name,"r":"v","o":value}));
        }
        let r = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"canvas","code":"r=M; g=m; b=0"}));
        assert_eq!(r["ok"], true);
        assert_eq!(&ctx.latest_canvas.unwrap().2.rgb[..3], &[64, 191, 0]);
    }

    #[test]
    fn test_mode_off_and_always() {
        let reg = ModuleRegistry::default_scientific();
        let off = ModuleToggles { sci: true, canvas: true, mode: RoutingMode::Off, ..Default::default() };
        assert!(reg.active_ids_for_prompt("Calculate 2 + 2 and draw a circle", &off).is_empty());

        let always = ModuleToggles { sci: true, canvas: true, mode: RoutingMode::Always, ..Default::default() };
        let ids = reg.active_ids_for_prompt("hello", &always);
        assert_eq!(ids, vec!["sci", "canvas", "logic", "audio", "solid", "picture"]);
    }

    #[test]
    fn test_sci_to_canvas_scalar_handoff() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let enabled = ["sci", "canvas"];
        let r1 = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"assert","s":"rad","r":"v","o":0.4}));
        assert_eq!(r1["ok"], true);
        assert!((ctx.scalars["rad"] - 0.4).abs() < 1e-12);

        let r2 = reg.dispatch_command(
            &mut ctx,
            &enabled,
            &json!({"op":"canvas","code":"c=circle(x,y,0,0,rad); r=c; g=c; b=c"}),
        );
        assert_eq!(r2["ok"], true);
        assert_eq!(r2["kind"], "canvas");
        assert!(ctx.latest_canvas.is_some());
    }

    #[test]
    fn test_explain_and_unknown_ops() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let enabled = ["sci", "canvas"];

        let ex = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"explain","text":"Brief theory."}));
        assert_eq!(ex["ok"], true);
        assert_eq!(ex["kind"], "explain");

        let unk = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"teleport"}));
        assert_eq!(unk["ok"], false);
    }

    #[test]
    fn test_sci_dual_bound_vars_exported_to_canvas_scalars() {
        let reg = ModuleRegistry::default_scientific();
        let mut ctx = TurnContext::new();
        let enabled = ["sci", "canvas"];
        let r1 = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"assert","s":"L","r":"v","o":40,"err":0.5,"unit":"cm"}));
        assert_eq!(r1["ok"], true);
        let r2 = reg.dispatch_command(&mut ctx, &enabled, &json!({"op":"eval","code":"rad = L * 1"}));
        assert_eq!(r2["ok"], true);
        assert!(
            ctx.scalars.get("rad").map(|v| (*v - 0.4).abs() < 1e-12).unwrap_or(false),
            "expected dimensional/dual bound var 'rad' in ctx.scalars, got {:?}",
            ctx.scalars
        );
    }

    /// Commands that three small models wrote in answer to `tests/live.json`, with what the engines gave them. An
    /// engine that gets stricter shows here which habits of a model it refuses.
    #[test]
    fn what_real_models_wrote_gives_the_same() {
        let turns: Vec<Value> = serde_json::from_str(include_str!("../tests/written.json")).unwrap();
        let reg = ModuleRegistry::default_scientific();
        let mut changed = Vec::new();
        for turn in &turns {
            let mut ctx = TurnContext::new();
            for step in turn["ran"].as_array().unwrap() {
                let command = &step["command"];
                let r = reg.dispatch_command(&mut ctx, &reg.ids(), command);
                let number = |key: &str| r[key]["value"].as_f64().or(r[key].as_f64());
                let same = |key: &str, within: f64| match (step[key].as_f64(), number(key)) {
                    (Some(was), Some(now)) => (now - was).abs() <= within * was.abs().max(1e-12),
                    (Some(_), None) => false,
                    (None, _) => step[key].is_null() || step[key] == r[key],
                };
                // Two tones can be as strong as each other.
                let heard = |hz: f64| r["other_frequencies"]["value"].as_array().is_some_and(|l| l.iter().filter_map(Value::as_f64).any(|f| (f / hz - 1.0).abs() < 0.03));
                let tone = same("strongest_frequency", 0.03) || step["strongest_frequency"].as_f64().is_some_and(heard);
                // What was refused before and works now is no loss.
                let kept = step["ok"] == false || (r["ok"] == true && same("value", 1e-9) && same("verdict", 0.0) && same("mass", 0.03) && tone);
                let refused = turn["refused"].as_array().is_some_and(|l| l.contains(&command["op"])) && r["ok"] == false;
                if !kept && !refused {
                    changed.push(format!("{}: {command}\n    was {step}\n    is {r}", turn["id"]));
                }
            }
        }
        assert!(changed.is_empty(), "{} commands changed:\n{}", changed.len(), changed.join("\n"));
    }
}
