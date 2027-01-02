//! A sheet: the question, what the engines gave, and what the person changed afterwards.
//!
//! Only commands are stored, never drawings or proofs. The engines always answer the same, so opening a sheet runs its
//! commands again, and editing one runs them with the new values. Neither needs the model.

use serde::Serialize;
use serde_json::{json, Value};

use crate::backpack::View;
use crate::canvas_dsl::CanvasLabel;
use crate::check::{agree, check_reply, claims_cgrm, Agreed};
use crate::coprocessor::{ModuleRegistry, TurnContext};
use crate::llm_client::ChatMsg;
use crate::numbers::NumberCheck;
use crate::orchestrator::{TraceStep, TurnStatus};
use crate::solid_pack::supposed;
use crate::storage::{ChatSession, StoredTurn};

#[derive(Debug, Serialize)]
pub struct Drawing {
    pub code: String,
    pub labels: Vec<CanvasLabel>,
    pub scalars: std::collections::HashMap<String, f64>,
    /// In the engine's words.
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Sheet {
    pub commands: Vec<Value>,
    /// One for each command.
    pub results: Vec<Value>,
    pub views: Vec<Option<View>>,
    /// The payload that draws the plot.
    pub figure: Option<Value>,
    pub drawing: Option<Drawing>,
    /// The numbers of the explanation against the results as they are now.
    pub check: Option<NumberCheck>,
    /// What CGRM says of the answer that the model gave before it ran. Nothing in a sheet where it ran first.
    pub agreement: Option<Agreed>,
    /// Why some command may not be what the question asks for: its place, and a key that the window translates.
    pub doubts: Vec<(usize, &'static str)>,
    pub edited: bool,
    /// The model answered alone, and the person can have CGRM check it.
    pub can_check: bool,
    /// The text tells results of CGRM, and there is no command behind it.
    pub invented: bool,
    /// What the model chose in a solid and the question doesn't say: the place of the command, and the path in it.
    pub supposed: Vec<(usize, String)>,
}

/// Runs the commands in a new engine and compares `reply` with what comes out.
pub fn run(registry: &ModuleRegistry, commands: &[Value], reply: &str, question: &str) -> Sheet {
    let ids = registry.ids();
    let mut ctx = TurnContext::new();
    let mut results = Vec::with_capacity(commands.len());
    let mut views = Vec::with_capacity(commands.len());
    let mut commands = commands.to_vec();
    for command in &mut commands {
        let mut result = registry.dispatch_command(&mut ctx, &ids, command);
        // A sheet of before can have a name that Lab now writes in another way.
        if let Some(code) = result.as_object_mut().and_then(|r| r.remove("written")) {
            command["code"] = code;
        }
        results.push(result);
        views.push(ctx.view.take());
    }
    let mut doubts: Vec<(usize, &'static str)> = Vec::new();
    for (i, doubt) in registry.doubts(&commands, &results, question) {
        doubts.retain(|(_, key)| *key != doubt.key);
        doubts.push((i, doubt.key));
    }
    let calculated = commands.iter().any(|c| c["op"].as_str().and_then(|op| registry.owner(op)).is_some_and(|id| id != "canvas"));
    let step = TraceStep { round: 1, raw_block: String::new(), commands, results, kernel_ms: 0.0 };
    let steps = [step];
    // An answer with no command behind it has numbers that nobody checked, and the sheet says so too.
    let alone = steps[0].commands.is_empty() && !reply.trim().is_empty();
    let check = (calculated || alone).then(|| check_reply(reply, &steps, question));
    let [step] = steps;
    Sheet {
        commands: step.commands,
        results: step.results,
        views,
        figure: ctx.latest_figure.map(|(payload, _)| payload),
        drawing: ctx.latest_canvas.map(|(code, labels, render)| Drawing { code, labels, scalars: ctx.scalars, warnings: render.warnings }),
        check,
        agreement: None,
        doubts,
        edited: false,
        can_check: false,
        invented: alone && claims_cgrm(reply),
        supposed: Vec::new(),
    }
}

/// The commands that the engines accepted, or the ones that the person left in their place.
///
/// A model that corrects itself repeats the commands that were right, so an exact repetition counts once.
pub fn commands_of(turn: &StoredTurn) -> Vec<Value> {
    if let Some(edited) = &turn.edited {
        return edited.clone();
    }
    let mut out: Vec<Value> = Vec::new();
    for step in &turn.trace {
        for (command, result) in written(step).into_iter().zip(&step.results) {
            if result["ok"] == true && !out.contains(&command) {
                out.push(command);
            }
        }
    }
    out
}

/// Sessions saved before 0.3 have their commands only as text.
fn written(step: &TraceStep) -> Vec<Value> {
    if !step.commands.is_empty() {
        return step.commands.clone();
    }
    let text = step.raw_block.trim();
    let array = || text.get(text.find('[')?..=text.rfind(']')?);
    serde_json::from_str(text).ok().or_else(|| serde_json::from_str(array()?).ok()).unwrap_or_default()
}

fn question_of(session: &ChatSession, turn: usize) -> String {
    let before = session.turns[..turn].iter().flat_map(|t| [&t.user_prompt, &t.assistant_reply]);
    before.chain([&session.turns[turn].user_prompt]).map(String::as_str).collect::<Vec<_>>().join("\n")
}

pub fn open(registry: &ModuleRegistry, session: &ChatSession, turn: usize) -> Result<Sheet, String> {
    let t = session.turns.get(turn).ok_or("This question is no longer in the sheet.")?;
    let mut sheet = run(registry, &commands_of(t), &t.assistant_reply, &question_of(session, turn));
    sheet.edited = t.edited.is_some();
    // An explanation written again speaks of the results, so it can't be checked against them.
    let first = t.answered.as_ref().filter(|_| t.first_reply.is_none());
    sheet.agreement = first.map(|a| agree(&a.first, &sheet.commands, &sheet.results, &question_of(session, turn), !sheet.doubts.is_empty()));
    let solids = |t: &StoredTurn| commands_of(t).into_iter().filter(|c| c["op"] == "solid").collect::<Vec<_>>();
    let before: Vec<Value> = session.turns[..turn].iter().flat_map(solids).collect();
    let earlier = session.turns[..turn].iter().map(|t| t.user_prompt.as_str()).collect::<Vec<_>>().join("\n");
    // A measure that the person changed is theirs.
    let written: Vec<&Value> = t.trace.iter().flat_map(|s| &s.commands).filter(|c| c["op"] == "solid").collect();
    for (i, command) in sheet.commands.iter().enumerate().filter(|(_, c)| c["op"] == "solid") {
        let mine = |path: &String| !sheet.edited || written.iter().any(|w| w.pointer(path) == command.pointer(path));
        sheet.supposed.extend(supposed(command, &t.user_prompt, &earlier, &before).into_iter().filter(mine).map(|path| (i, path)));
    }
    Ok(sheet)
}

/// What the model has to know of the sheet before the next question.
pub fn history(registry: &ModuleRegistry, turns: &[StoredTurn]) -> Vec<ChatMsg> {
    let mut out = Vec::new();
    for t in turns {
        // A question with no answer teaches nothing, and some servers refuse an empty message.
        let silent = t.assistant_reply.trim().is_empty() && t.compare_off_reply.is_none();
        if silent && !matches!(t.status, TurnStatus::CgrmUsed(_)) {
            continue;
        }
        out.push(ChatMsg { role: "user".into(), content: t.user_prompt.clone() });
        let off = t.compare_off_reply.as_ref().filter(|_| t.compare_use_off_in_context);
        let mut content = off.unwrap_or(&t.assistant_reply).clone();
        if content.trim().is_empty() {
            content = format!("(CGRM gave the answer: {}.)", in_words(&run(registry, &commands_of(t), "", "")));
        }
        if commands_of(t).is_empty() && claims_cgrm(&content) {
            content = "(I answered this alone, and CGRM made nothing for it.)".into();
        }
        if let Some(edited) = &t.edited {
            content.push_str(&format!("\n\n[The user changed the data afterwards, and now it gives: {}.]", in_words(&run(registry, edited, "", ""))));
        }
        out.push(ChatMsg { role: "assistant".into(), content });
    }
    out
}

/// The results of a turn in words, for whoever has no sheet to see them in.
pub fn told(registry: &ModuleRegistry, trace: &[TraceStep]) -> String {
    let commands: Vec<Value> = trace.iter().flat_map(|s| s.commands.iter().zip(&s.results)).filter(|(_, r)| r["ok"] == true).map(|(c, _)| c.clone()).collect();
    in_words(&run(registry, &commands, "", ""))
}

/// A value with the digits that its margin leaves, or with six.
fn tidy(v: f64, err: f64) -> String {
    let size = if err > 0.0 { err } else { v.abs() * 1e-4 };
    let places = if size > 0.0 { 1 - size.log10().floor() as i32 } else { 0 };
    if !(-4..=12).contains(&places) {
        return format!("{v:.4e}");
    }
    let text = format!("{v:.*}", places.max(0) as usize);
    if err > 0.0 || !text.contains('.') { text } else { text.trim_end_matches('0').trim_end_matches('.').to_string() }
}

/// The results of a sheet as a person would say them. A model that got the JSON of a sound wrote the JSON of a symphony
/// that nobody had made.
fn in_words(sheet: &Sheet) -> String {
    let number = |q: &Value| {
        // A number with no unit and no margin comes bare.
        if let Some(v) = q.as_f64() {
            return Some(tidy(v, 0.0));
        }
        let margin = q["err_rss"].as_f64().filter(|e| *e > 0.0).unwrap_or(0.0);
        let err = if margin > 0.0 { format!(" ± {}", tidy(margin, margin)) } else { String::new() };
        q["value"].as_f64().map(|v| format!("{}{err}{}", tidy(v, margin), q["unit"].as_str().map_or(String::new(), |u| format!(" {u}"))))
    };
    let mut out = Vec::new();
    // A fit has a dozen numbers, and what the person asked for comes after it.
    let more = sheet.commands.iter().zip(&sheet.results).any(|(c, r)| c["op"] == "eval" && r["ok"] == true && r["kind"] != "fit");
    for ((command, result), view) in sheet.commands.iter().zip(&sheet.results).zip(&sheet.views) {
        if let Some(view) = view {
            out.push(view.says.trim_end_matches('.').to_string());
            out.extend(view.values.iter().flat_map(|v| &v.items).map(|(name, text)| format!("{} {text}", name.replace('_', " ")).trim().to_string()));
        } else if command["op"] == "eval" && result["ok"] == true && !(more && result["kind"] == "fit") {
            match result["bound_vars"].as_object() {
                Some(named) => out.extend(named.iter().filter_map(|(name, q)| Some(format!("{name} = {}", number(q)?)))),
                None => out.extend(number(result)),
            }
        }
    }
    out.join("; ")
}

/// A calculation typed by the person, with the names that the sheet and the earlier ones defined.
pub fn calculate(registry: &ModuleRegistry, session: &ChatSession, code: &str) -> Value {
    let ids = registry.ids();
    let mut ctx = TurnContext::new();
    let mine = session.calculations.iter().map(|c| json!({"op": "eval", "code": c["code"]}));
    let is_input = |c: &Value| c["op"] == "assert" || c["op"] == "eval";
    for command in session.turns.iter().flat_map(commands_of).filter(is_input).chain(mine) {
        registry.dispatch_command(&mut ctx, &ids, &command);
    }
    registry.dispatch_command(&mut ctx, &ids, &json!({"op": "eval", "code": code}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::numbers::Source;
    use crate::orchestrator::TurnOutcome;

    fn turn(commands: Value, reply: &str) -> StoredTurn {
        let registry = ModuleRegistry::default_scientific();
        let commands = commands.as_array().unwrap().clone();
        let results = run(&registry, &commands, "", "").results;
        let mut out = TurnOutcome::empty();
        out.reply = reply.into();
        out.trace = vec![TraceStep { round: 1, raw_block: String::new(), commands, results, kernel_ms: 0.1 }];
        StoredTurn::new("How far is 3 m/s for 12.5 s?".into(), out)
    }

    fn walk() -> StoredTurn {
        let commands = json!([
            {"op": "assert", "s": "v", "r": "v", "o": 3, "unit": "m/s"},
            {"op": "assert", "s": "t", "r": "v", "o": 12.5, "unit": "s"},
            {"op": "eval", "code": "v + t"},
            {"op": "eval", "code": "d = v*t"},
            {"op": "entails", "premises": ["a -> b", "a"], "conclusion": "b"}
        ]);
        turn(commands, "It is 37.5 m.")
    }

    fn session(turns: Vec<StoredTurn>) -> ChatSession {
        ChatSession { id: "s1".into(), title: "Walk".into(), turns, calculations: Vec::new() }
    }

    #[test]
    fn a_sheet_opens_with_what_the_engines_gave() {
        let registry = ModuleRegistry::default_scientific();
        let sheet = open(&registry, &session(vec![walk()]), 0).unwrap();
        assert_eq!(sheet.commands.len(), 4, "the refused command is left out");
        assert_eq!(sheet.views.iter().flatten().count(), 1);
        assert_eq!(sheet.check.unwrap().marks, [("37.5".to_string(), Source::Engine)]);
        assert!(!sheet.edited);
    }

    #[test]
    fn an_edit_shows_that_the_text_is_out_of_date() {
        let registry = ModuleRegistry::default_scientific();
        let mut t = walk();
        let mut commands = commands_of(&t);
        commands[1]["o"] = json!(20);
        t.edited = Some(commands);
        let s = session(vec![t]);
        let sheet = open(&registry, &s, 0).unwrap();
        assert_eq!(sheet.results[2]["bound_vars"]["d"]["value"], 60.0);
        assert_eq!(sheet.check.unwrap().marks[0].1, Source::Model);
        let told = history(&registry, &s.turns);
        assert!(told[1].content.contains("changed the data") && told[1].content.contains("d = 60 m"), "{}", told[1].content);
    }

    #[test]
    fn the_next_question_gets_no_json_and_no_made_up_result() {
        let registry = ModuleRegistry::default_scientific();
        let tone = json!([{"op": "audio", "duration_s": 1, "math_code": "s = 0.5*sin(tau*440*t); l = s; r = s"}]);
        let mut sound = turn(tone.clone(), "You hear an A.");
        sound.edited = Some(tone.as_array().unwrap().clone());
        let made_up = turn(json!([]), "The symphony was processed as a sound (verdict). {\"ok\": true, \"verdict\": \"symphony\"}");
        let s = session(vec![sound, made_up]);
        let told = history(&registry, &s.turns);
        assert!(told[1].content.contains("strongest frequency 440") && told.iter().all(|m| !m.content.contains(['{', '"']) && !m.content.contains("verdict")), "{told:?}");
        let sheet = open(&registry, &s, 1).unwrap();
        assert!(sheet.invented && sheet.check.is_some());
        assert!(!open(&registry, &s, 0).unwrap().invented);
    }

    #[test]
    fn a_calculation_knows_the_names_of_the_sheet() {
        let registry = ModuleRegistry::default_scientific();
        let mut s = session(vec![walk()]);
        assert_eq!(calculate(&registry, &s, "half = d/2")["bound_vars"]["half"]["value"], 18.75);
        s.calculations.push(json!({"code": "half = d/2"}));
        assert_eq!(calculate(&registry, &s, "half*2")["value"], 37.5);
        assert_eq!(calculate(&registry, &session(vec![]), "6*7")["value"], 42.0);
    }

    #[test]
    fn a_sheet_of_the_old_version_still_opens() {
        let registry = ModuleRegistry::default_scientific();
        let mut t = walk();
        t.trace = vec![TraceStep {
            round: 1,
            raw_block: r#"<cgrm>[{"op":"eval","code":"6*7"}]</cgrm>"#.into(),
            commands: vec![],
            results: vec![json!({"ok": true, "value": 42})],
            kernel_ms: 0.1,
        }];
        assert_eq!(open(&registry, &session(vec![t]), 0).unwrap().results[0]["value"], 42.0);
        assert!(open(&registry, &session(vec![]), 0).is_err());
    }
}
