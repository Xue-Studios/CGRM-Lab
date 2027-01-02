//! What a CGRM backpack is to Lab: a few operations that the model can ask for, a short guide, and an answer in a
//! shape that the window shows without knowing which backpack it came from.

use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::coprocessor::{Coprocessor, TurnContext};
use crate::media::Media;

/// A model writes the command, so it can be of any size and as nested as it likes.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(8);
/// The engines read formulas by recursion. With the limit above, this is enough for the deepest one.
const STACK_BYTES: usize = 256 * 1024 * 1024;

/// How an answer reads: yes, no, or not decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Holds,
    Fails,
    Unknown,
}

/// A part of the command that the person can change in the sheet, to run it again without the model.
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    /// JSON pointer in the command.
    pub path: String,
    /// What it is, as a key that the window translates: `premise`, `conclusion`, `formula`...
    pub label: &'static str,
    /// What it belongs to, when the label alone could be of several: `box 1`, `strings`...
    pub of: String,
    pub value: String,
    /// The command has a number here and not a text.
    pub number: bool,
    /// The answer for this part alone, when the engine gives one.
    pub tone: Option<Tone>,
}

/// Named values, such as the ones of a counterexample.
#[derive(Debug, Clone, Serialize)]
pub struct Values {
    pub label: &'static str,
    pub items: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Table {
    pub label: &'static str,
    pub head: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Rows of the whole table, which can be more than the ones here.
    pub total: usize,
}

/// One step of a derivation or of a run, and the earlier ones that it comes from.
#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub text: String,
    pub from: Vec<String>,
}

/// Something that the reader must know before using the answer.
#[derive(Debug, Clone, Serialize)]
pub struct Warning {
    /// A key that the window translates, or nothing when the words are the engine's.
    pub key: &'static str,
    pub text: String,
}

/// What the sheet shows for a command.
#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub pack: &'static str,
    /// A key that the window translates. `says` is the same in English, for one that it doesn't know.
    pub verdict: &'static str,
    pub says: &'static str,
    /// Another key, and what it holds: `broken`, `clash`...
    pub detail: Option<(&'static str, String)>,
    pub tone: Tone,
    pub fields: Vec<Field>,
    pub values: Vec<Values>,
    pub steps: Vec<Step>,
    pub table: Option<Table>,
    pub warnings: Vec<Warning>,
    /// Sounds, pictures and files to save.
    pub media: Vec<Media>,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Answer {
    /// What the model gets: short, and without anything that only a person can see.
    pub result: Value,
    pub view: View,
}

#[derive(Debug, Clone)]
pub struct Refusal {
    pub error: String,
    /// The right form of the operation. The model gets it only after a mistake, so it costs nothing before.
    pub usage: Option<&'static str>,
}

/// Why a command that worked may not be what the question asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Doubt {
    /// A key that the window translates.
    pub key: &'static str,
    /// The same for the model, with what to do about it.
    pub text: String,
}

pub trait Backpack: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn ops(&self) -> &'static [&'static str];
    fn matches(&self, prompt: &str) -> bool;
    /// Only the operations that this question may need.
    fn guide(&self, prompt: &str) -> String;
    /// A question like this one and the commands that answer it, once or twice.
    fn examples(&self, _: &str) -> Vec<(&'static str, &'static str)> {
        Vec::new()
    }
    fn run(&self, command: &Value) -> Result<Answer, Refusal>;
    /// The engine is right about the command, so nobody else would tell that it isn't the question.
    fn doubt(&self, _command: &Value, _result: &Value, _question: &str) -> Option<Doubt> {
        None
    }
    fn time_limit(&self) -> Duration {
        TIME_LIMIT
    }
}

/// Four significant figures: more would promise what a mesh or a spectrum can't measure.
pub fn four(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let shown: f64 = format!("{value:.3e}").parse().unwrap_or(value);
    // A place next to zero is zero, and never -0.
    if shown.abs() < 1e-9 { 0.0 } else { shown }
}

/// Small models write `"duration_s":"3"`. The fields in `texts` are the ones that can hold a text made of digits.
pub fn with_numbers(value: &Value, texts: &[&str]) -> Value {
    match value {
        Value::String(s) => match s.trim().parse::<i64>() {
            Ok(n) => json!(n),
            Err(_) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map_or_else(|| value.clone(), |n| json!(n)),
        },
        Value::Array(items) => items.iter().map(|v| with_numbers(v, texts)).collect(),
        Value::Object(fields) => {
            let field = |(k, v): (&String, &Value)| (k.clone(), if texts.contains(&k.as_str()) { v.clone() } else { with_numbers(v, texts) });
            Value::Object(fields.iter().map(field).collect())
        }
        _ => value.clone(),
    }
}

/// An error for the model. An engine can repeat a long command in it.
pub fn short(error: String) -> String {
    match error.char_indices().nth(300) {
        Some((end, _)) => format!("{}…", &error[..end]),
        None => error,
    }
}

/// Runs a command away from the app, so that a fault or endless work in an engine doesn't close the window.
fn run_apart(pack: &Arc<dyn Backpack>, command: &Value) -> Result<Answer, Refusal> {
    let refuse = |error: String| Refusal { error, usage: None };
    if command.to_string().len() > MAX_COMMAND_BYTES {
        return Err(refuse(format!("The command is longer than {} KB.", MAX_COMMAND_BYTES / 1024)));
    }
    let (send, receive) = mpsc::channel();
    let limit = pack.time_limit();
    let (pack, command) = (Arc::clone(pack), command.clone());
    thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let _ = send.send(pack.run(&command));
        })
        .map_err(|e| refuse(format!("The engine could not start: {e}")))?;
    receive.recv_timeout(limit).unwrap_or_else(|e| {
        Err(refuse(match e {
            mpsc::RecvTimeoutError::Timeout => format!("Not decided in {} seconds. Make it smaller.", limit.as_secs()),
            mpsc::RecvTimeoutError::Disconnected => "The engine failed on this command.".into(),
        }))
    })
}

/// A backpack among Lab's own modules.
pub struct PackModule(pub Arc<dyn Backpack>);

impl Coprocessor for PackModule {
    fn id(&self) -> &'static str {
        self.0.id()
    }

    fn display_name(&self) -> &'static str {
        self.0.name()
    }

    fn ops(&self) -> &'static [&'static str] {
        self.0.ops()
    }

    fn matches_prompt(&self, prompt: &str) -> bool {
        self.0.matches(prompt)
    }

    fn system_spec(&self, prompt: &str) -> String {
        self.0.guide(prompt)
    }

    fn examples(&self, prompt: &str) -> Vec<(&'static str, &'static str)> {
        self.0.examples(prompt)
    }

    fn doubt(&self, command: &Value, results: &[Value], question: &str) -> Option<Doubt> {
        self.0.doubt(command, results.last()?, question)
    }

    fn execute_cmd(&self, ctx: &mut TurnContext, cmd: &Value) -> Option<Value> {
        if !cmd["op"].as_str().is_some_and(|op| self.ops().contains(&op)) {
            return None;
        }
        Some(match run_apart(&self.0, cmd) {
            Ok(answer) => {
                ctx.view = Some(answer.view);
                answer.result
            }
            Err(refusal) => {
                let mut out = json!({"ok": false, "code": "ERR_BACKPACK", "error": short(refusal.error)});
                if let Some(usage) = refusal.usage {
                    out["usage"] = json!(usage);
                }
                out
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_measure_keeps_four_figures() {
        assert_eq!([48.90346, 1234567.0, -0.0, 0.77951].map(four), [48.9, 1235000.0, 0.0, 0.7795]);
        assert_eq!(four(-0.0).to_string(), "0");
    }

    #[test]
    fn a_number_between_quotes_is_a_number() {
        let read = with_numbers(&json!({"title": "2", "duration_s": "3", "size": ["60", "1.5", "x"], "root": {"height": " 4 "}}), &["title"]);
        assert_eq!(read, json!({"title": "2", "duration_s": 3, "size": [60, 1.5, "x"], "root": {"height": 4}}));
    }

    struct Broken;

    impl Backpack for Broken {
        fn id(&self) -> &'static str {
            "broken"
        }
        fn name(&self) -> &'static str {
            "Broken"
        }
        fn ops(&self) -> &'static [&'static str] {
            &["break"]
        }
        fn matches(&self, _: &str) -> bool {
            false
        }
        fn guide(&self, _: &str) -> String {
            String::new()
        }
        fn run(&self, _: &Value) -> Result<Answer, Refusal> {
            panic!("a fault in an engine")
        }
    }

    #[test]
    fn a_fault_in_an_engine_is_an_error_and_not_a_crash() {
        let module = PackModule(Arc::new(Broken));
        let mut ctx = TurnContext::new();
        let r = module.execute_cmd(&mut ctx, &json!({"op": "break"})).unwrap();
        assert_eq!((r["ok"].as_bool(), r["code"].as_str()), (Some(false), Some("ERR_BACKPACK")));
        let long = module.execute_cmd(&mut ctx, &json!({"op": "break", "x": "a".repeat(MAX_COMMAND_BYTES)})).unwrap();
        assert!(long["error"].as_str().unwrap().contains("16 KB"));
        assert!(module.execute_cmd(&mut ctx, &json!({"op": "eval"})).is_none());
    }
}
