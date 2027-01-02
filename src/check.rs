//! What an answer is worth after the engine has run: which of its numbers come from a calculation.

use serde::Serialize;
use serde_json::Value;

use crate::numbers::{compare, is_in, literals, scan, Known, NumberCheck, Source, Written};
use crate::orchestrator::TraceStep;

/// Keys of a result that hold a quantity in the unit of that result.
const QUANTITIES: &[&str] = &["value", "err_rss", "uncertainty", "err", "min", "max", "err_max", "mean", "interval_95"];

/// Numbers of the engine about itself.
const NOT_RESULTS: &[&str] = &["latency_ms", "score", "similarity", "iterations"];

fn collect(result: &Value, unit: Option<&str>, out: &mut Vec<Known>) {
    match result {
        Value::Number(n) => out.extend(n.as_f64().map(|v| Known::engine(v, unit))),
        Value::Array(items) => items.iter().for_each(|v| collect(v, unit, out)),
        Value::Object(fields) => {
            let own = fields.get("unit").and_then(Value::as_str).or(unit);
            for (key, v) in fields.iter().filter(|(k, _)| !NOT_RESULTS.contains(&k.as_str())) {
                let nested = v.is_object();
                collect(v, if nested || QUANTITIES.contains(&key.as_str()) { own } else { None }, out);
            }
        }
        _ => {}
    }
}

/// Every number that the engine gave back in a turn.
pub fn engine_numbers(trace: &[TraceStep]) -> Vec<Known> {
    numbers_of(trace.iter().flat_map(|step| &step.results).filter(|r| r["ok"] == true))
}

fn numbers_of<'a>(results: impl Iterator<Item = &'a Value>) -> Vec<Known> {
    let mut out = Vec::new();
    for result in results {
        let from = out.len();
        collect(result, None, &mut out);
        // A piece and a sound are measured, and told with four digits: 106.776 cm3 is their 106.8.
        if result["kind"] == "solid" || result["kind"] == "audio" {
            out[from..].iter_mut().for_each(|k| k.loose = 1e-3);
        }
    }
    out
}

/// Values that the model gave to the engine and that `question` doesn't have.
fn assumed(trace: &[TraceStep], question: &str) -> Vec<String> {
    let known = scan(question);
    let mut out: Vec<String> = Vec::new();
    let mut add = |text: String| {
        if !out.contains(&text) {
            out.push(text);
        }
    };
    for step in trace {
        for (command, result) in step.commands.iter().zip(&step.results) {
            if result["ok"] != true {
                continue;
            }
            let unit = command["unit"].as_str();
            let written = |v: f64| format!("{v}{}", unit.map(|u| format!(" {u}")).unwrap_or_default());
            let missing = |v: &Value| v.as_f64().filter(|v| *v != 0.0 && !is_in(&known, *v, unit));
            match (&command["o"], command["s"].as_str()) {
                (Value::Array(values), Some(name)) => {
                    let new: Vec<String> = values.iter().filter_map(missing).map(written).collect();
                    if !new.is_empty() {
                        add(format!("{name}: {}", new.join(", ")));
                    }
                }
                (value, Some(name)) => {
                    if let Some(v) = missing(value) {
                        add(format!("{name} = {}", written(v)));
                    }
                }
                _ => {}
            }
            if let (Some(name), Some(v)) = (command["s"].as_str(), missing(&command["err"])) {
                add(format!("{name} ± {}", written(v)));
            }
            for (text, v) in command["code"].as_str().map(literals).unwrap_or_default() {
                if command["op"] == "eval" && !is_in(&known, v, None) {
                    add(text);
                }
            }
        }
    }
    out
}

/// Compares the numbers of a reply with the engine's results. `question` is the conversation so far.
pub fn check_reply(reply: &str, trace: &[TraceStep], question: &str) -> NumberCheck {
    let mut check = compare(reply, &engine_numbers(trace), &scan(question));
    check.assumed = assumed(trace, question);
    check
}

/// Whether a text speaks of a result of CGRM: its format, or words such as "CGRM measured it". In an answer with no
/// command behind it, that result doesn't exist.
pub fn claims_cgrm(text: &str) -> bool {
    const DONE: &[&str] = &[
        "procesó", "procesad", "calculó", "calculad", "midió", "medid", "verificó", "verificad", "confirmó", "confirmad", "generó", "generad", "simuló", "simulad",
        "processed", "calculated", "measured", "verified", "confirmed", "generated", "simulated",
    ];
    const NOT: &[&str] = &[" no ", "not ", "n't", "never", "nunca", "nada", "nothing", "puede", "podría", " can ", "could"];
    let low = text.to_lowercase();
    let claims = |s: &str| (s.contains("cgrm") || s.contains("el motor") || s.contains("the engine")) && DONE.iter().any(|w| s.contains(w)) && !NOT.iter().any(|w| s.contains(w));
    // A program can have an "ok" of its own.
    let shape = low.contains("(verdict)") || low.contains("<res>") || (low.contains("\"ok\"") && (low.contains("\"verdict\"") || low.contains("\"kind\"")));
    shape || low.split(['.', '\n', ';']).any(|s| claims(&format!(" {} ", s.trim())))
}

/// What CGRM says of an answer that the model gave before it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Agreement {
    /// The numbers or the verdict of its conclusion come out of the commands too.
    Checked,
    /// Only some of them, or the commands are in doubt.
    Part,
    /// The commands give something else.
    Differs,
    /// Nothing ran, or what ran can't be compared with the text. It never looks checked.
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Agreed {
    pub state: Agreement,
    /// The numbers of the conclusion that CGRM gives too, as the text writes them.
    pub same: Vec<String>,
    /// The ones that it doesn't.
    pub own: Vec<String>,
}

/// Compares the conclusion of an answer with what the commands gave. `doubted` is a doubt of Lab about the commands.
pub fn agree(answer: &str, commands: &[Value], results: &[Value], question: &str, doubted: bool) -> Agreed {
    let counts = |c: &Value| matches!(c["op"].as_str(), Some(op) if !["assert", "explain", "figure", "canvas", "query", "state"].contains(&op));
    let ran: Vec<(&Value, &Value)> = commands.iter().zip(results).filter(|(c, r)| r["ok"] == true && counts(c)).collect();
    let of = |state: Agreement| Agreed { state, same: Vec::new(), own: Vec::new() };
    // The last calculation or verdict is the one that answers, also when a piece or a sound comes after it.
    let decides = |(_, r): &&(&Value, &Value)| r["kind"] == "logic" || !values_of(r).is_empty();
    let Some((last, result)) = ran.iter().rev().find(decides).or(ran.last()).copied() else { return of(Agreement::Unchecked) };
    // Commands that are in doubt, or that speak of another piece, say nothing against the answer either.
    let other = doubted || is_another(last, result, question);
    let sure = |state: Agreement| match state {
        Agreement::Checked if doubted => Agreement::Part,
        Agreement::Differs if other => Agreement::Unchecked,
        state => state,
    };
    let end = conclusion(answer);
    if let Some(same) = same_verdict(answer, end, last, result) {
        return of(sure(if same { Agreement::Checked } else { Agreement::Differs }));
    }
    if result["kind"] == "logic" {
        return of(Agreement::Unchecked);
    }

    // A value that the model gave to the commands, and that the question doesn't have, proves nothing when it comes back.
    let asked = scan(question);
    let typed = |c: &Value, v: f64| {
        let in_code = |code: &str| literals(code).iter().any(|(_, x)| *x == v) || code_is(code, v);
        // A tone of 174.61 Hz is heard at 174.6 Hz, and that says nothing of whether the model chose the right one.
        let played = c["op"] == "audio" && {
            let mut numbers = Vec::new();
            numbers_in(c, &mut numbers);
            ["math_code", "code"].iter().filter_map(|k| c[*k].as_str()).for_each(|code| numbers.extend(literals(code).iter().map(|(_, x)| *x)));
            numbers.iter().any(|x| (x - v).abs() <= 2e-3 * v.abs())
        };
        played || c["o"].as_f64() == Some(v) || (c["op"] == "eval" && c["code"].as_str().is_some_and(in_code))
    };
    let given = |v: f64| commands.iter().any(|c| typed(c, v) && !is_in(&asked, v, c["unit"].as_str()));
    let (echoed, known): (Vec<Known>, Vec<Known>) = numbers_of(ran.iter().map(|(_, r)| *r)).into_iter().partition(|k| given(k.value));
    let check = compare(end, &known, &asked);
    let told = scan(end);
    let of_engine = || told.iter().zip(&check.marks).filter(|(_, (_, source))| *source == Source::Engine).map(|(w, _)| w);
    let cut = |w: &Written| known.iter().any(|k| w.matches(k)) && !known.iter().any(|k| w.is_rounded(k));
    // A 9.8 that the text only compares with is a constant of CGRM and no result of it, and the 0 of a graph is no result.
    let result_of = |w: &&Written| !w.is_zero() && known.iter().any(|k| w.matches(k));
    let mut same: Vec<String> = of_engine().filter(result_of).filter(|w| !cut(w)).map(|w| w.digits.clone()).collect();
    let own: Vec<String> = check.unmatched.iter().cloned().chain(of_engine().filter(|w| cut(w)).map(|w| w.text.clone())).collect();
    let all = values_of(result);
    let main: Vec<(f64, Option<&str>)> = all.iter().copied().filter(|(v, _)| !given(*v)).collect();
    if main.is_empty() && !all.is_empty() {
        // Coder 7B gave 2.194 to CGRM and asked for it back.
        return of(Agreement::Unchecked);
    }
    let given_back = |v: f64, unit: Option<&str>| Known { loose: if result["kind"] == "solid" { 1e-3 } else { 0.0 }, ..Known::engine(v, unit) };
    let found = main.iter().find_map(|(v, unit)| {
        let known = given_back(*v, *unit);
        // A 0 alone is where things start, and "0.00 mm²" is a result.
        let w = told.iter().find(|w| w.is_rounded(&known) && (*v != 0.0 || w.is_worth_comparing()))?;
        Some((w, asked.iter().any(|q| q.same_kind(w) && q.matches(&known))))
    });
    // A small whole number, such as 13 days, isn't worth a mark in the text, and here it is the answer.
    if let Some((w, _)) = found {
        if !same.contains(&w.digits) {
            same.push(w.digits.clone());
        }
    }
    // In "**g = 9.71 m/s²**, 1.0 % below the usual one" the answer is the bold one. The other number is told apart.
    let strong: String = end.split("**").skip(1).step_by(2).collect::<Vec<_>>().join("; ");
    let answers = |text: &String| !found.is_some_and(|(w, _)| strong.contains(&w.digits)) || strong.contains(text.split(' ').next().unwrap_or(text));
    let clean = !own.iter().any(answers);
    // "35.7 % is left, so 64.3 % is lost", when CGRM only got the 35.7: a step is checked, and the end isn't.
    if found.is_none() && same.is_empty() && !main.is_empty() {
        let steps = scan(answer);
        let step = |(v, unit): &(f64, Option<&str>)| steps.iter().find(|w| w.is_worth_comparing() && *v != 0.0 && w.is_rounded(&given_back(*v, *unit))).map(|w| w.digits.clone());
        let same: Vec<String> = main.iter().filter_map(step).collect();
        if !same.is_empty() {
            return Agreed { state: Agreement::Part, same, own };
        }
    }
    let state = match (found, main.is_empty(), same.is_empty(), clean) {
        // The question has that number too, so finding it in the answer says little.
        (Some((_, true)), ..) => Agreement::Part,
        (Some(_), _, _, true) => Agreement::Checked,
        (Some(_), ..) => Agreement::Part,
        (None, true, false, true) => Agreement::Checked,
        (None, _, false, _) => Agreement::Part,
        // The commands only give the model its own number back.
        (None, _, true, _) if told.iter().any(|w| echoed.iter().any(|k| w.is_worth_comparing() && w.matches(k))) => Agreement::Unchecked,
        // "40.1 minutes" and a result in s²/m³ are two things.
        (None, false, true, _) if !told.iter().any(|w| main.iter().any(|(v, unit)| w.could_be(&Known::engine(*v, *unit)))) => Agreement::Unchecked,
        (None, false, true, _) | (None, true, true, false) if !known.is_empty() => Agreement::Differs,
        _ => Agreement::Unchecked,
    };
    Agreed { state: sure(state), same, own }
}

fn numbers_in(v: &Value, out: &mut Vec<f64>) {
    match v {
        Value::Number(n) => out.extend(n.as_f64()),
        Value::Array(list) => list.iter().for_each(|v| numbers_in(v, out)),
        Value::Object(map) => map.values().for_each(|v| numbers_in(v, out)),
        _ => {}
    }
}

/// Whether a command made another piece or another sound than the one of the question, because it leaves out one of its
/// sizes or frequencies: a plate of 8 x 10 x 50 mm instead of 80 x 50 x 10, or the notes G3 and G#3 for 329.6 and 333.1 Hz.
fn is_another(command: &Value, result: &Value, question: &str) -> bool {
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
    let asked = scan(question);
    match result["kind"].as_str() {
        Some("solid") => {
            let mut used = Vec::new();
            numbers_in(&command["root"], &mut used);
            // A radius for a diameter, and a wall as the difference of two sizes.
            let has = |size: f64| used.iter().any(|a| [size, size / 2.0, size * 2.0].iter().any(|s| same(a.abs(), *s)) || used.iter().any(|b| same((a - b).abs(), size) || same((a - b).abs(), size * 2.0)));
            asked.iter().filter_map(|w| w.in_units_of("1 mm")).any(|size| !has(size))
        }
        Some("audio") => {
            let text = command.to_string();
            let heard = numbers_of(std::iter::once(result));
            asked.iter().filter(|w| w.in_units_of("1 Hz").is_some()).any(|w| !text.contains(&w.digits) && !heard.iter().any(|k| w.matches(k)))
        }
        _ => false,
    }
}

/// The quantities that a calculation gives back: its value, or the ones of the names that it defines.
fn values_of(result: &Value) -> Vec<(f64, Option<&str>)> {
    let one = |q: &Value| q["value"].as_f64();
    if let Some(beats) = result["beats_per_second"].as_f64() {
        return vec![(beats, None)];
    }
    if result["kind"] == "solid" {
        // The weight depends on the density that each one takes, and the volume tells whether the piece is the same.
        return ["volume", "mass"].iter().filter_map(|name| Some((one(&result[*name])?, result[*name]["unit"].as_str()))).collect();
    }
    let named: Vec<(f64, Option<&str>)> = result["bound_vars"].as_object().into_iter().flatten().filter_map(|(_, q)| Some((one(q)?, q["unit"].as_str()))).collect();
    if named.is_empty() { one(result).map(|v| (v, result["unit"].as_str())).into_iter().collect() } else { named }
}

/// Whether a formula is only a number, such as the `23` that a model copies from its own answer.
fn code_is(code: &str, v: f64) -> bool {
    code.rsplit('=').next().and_then(|c| c.trim().parse::<f64>().ok()) == Some(v)
}

/// What closes an answer: from the last title that says so, or its last paragraph with a number, without the notes that
/// small models add.
fn conclusion(answer: &str) -> &str {
    const NOTES: &[&str] = &["note", "nota", "warning", "advertencia", "aviso", "assum", "check", "verifica", "comprob"];
    const ENDS: &[&str] = &[
        "conclusion", "conclusión", "final answer", "respuesta final", "resultado final", "resultados finales", "final result", "**answer", "**respuesta", "**resultado", "**result", "in summary", "en resumen",
    ];
    let is_note = |p: &str| {
        let start = p.trim_start_matches(|c: char| !c.is_alphabetic()).to_lowercase();
        NOTES.iter().any(|n| start.starts_with(n))
    };
    let numbers = |p: &str| !scan(p).is_empty() && !is_note(p);
    let paragraphs: Vec<&str> = answer.split("\n\n").filter(|p| !p.trim().is_empty()).collect();
    let titled = paragraphs.iter().rev().take(6).find(|p| {
        let low = p.to_lowercase();
        ENDS.iter().any(|e| low.contains(e))
    });
    // Both point into the same text.
    if let Some(end) = titled.map(|p| &answer[p.as_ptr() as usize - answer.as_ptr() as usize..]).filter(|end| numbers(end)) {
        return end;
    }
    // "**54.45 cm³**" near the end is the answer, also with an explanation after it.
    let bold = |p: &str| p.split("**").skip(1).step_by(2).any(|b| b.chars().any(|c| c.is_ascii_digit())) || p.contains("\\boxed");
    let mut last = paragraphs.iter().rev().copied().filter(|p| numbers(p)).take(2);
    last.clone().find(|p| bold(p)).or_else(|| last.next()).or(paragraphs.last().copied()).unwrap_or_default()
}

/// Whether the second look of a model takes the result of CGRM: its first sentence with a number has it, and not the one
/// of the answer of before, because then it only tells what CGRM got. Only a formula or a route can change an answer. Small
/// models describe a piece or an argument wrong more often than they answer wrong, and then they believe the result.
pub fn takes_it(second: &str, before: &Agreed, commands: &[Value], results: &[Value], question: &str) -> bool {
    let ran = results.iter().rev().find(|r| r["ok"] == true && (r["kind"] == "logic" || !values_of(r).is_empty() || r["kind"] == "solid"));
    if !ran.is_some_and(|r| r["verdict"] == "shortest_path" || !["solid", "audio", "logic"].iter().any(|k| r["kind"] == *k)) {
        return false;
    }
    let sentences: Vec<&str> = second.split(['\n']).flat_map(|l| l.split(". ")).filter(|s| !s.trim().is_empty()).collect();
    let Some(head) = sentences.iter().find(|s| !scan(s).is_empty()).or(sentences.first()) else { return false };
    let has = |n: &String| n.split(' ').next().is_some_and(|digits| head.contains(digits));
    matches!(agree(head, commands, results, question, false).state, Agreement::Checked | Agreement::Part) && !before.own.iter().any(has)
}

/// Whether the text says the verdict of a logic command, or nothing when it can't be told.
fn same_verdict(answer: &str, end: &str, command: &Value, result: &Value) -> Option<bool> {
    match result["verdict"].as_str()? {
        "follows" | "always_true" | "equivalent" | "derived" => Some(says_yes(answer, end)?),
        "does_not_follow" | "not_always" | "not_equivalent" | "not_derived" => Some(!says_yes(answer, end)?),
        "shortest_path" => {
            let path: Vec<&str> = result["path"].as_array()?.iter().filter_map(Value::as_str).collect();
            let edges = command["edges"].as_array()?;
            let mut names: Vec<&str> = edges.iter().flat_map(|e| e.as_array().into_iter().flatten().take(2)).filter_map(Value::as_str).collect();
            names.sort_unstable();
            names.dedup();
            let length = result["length"].as_f64().or_else(|| result["length"].as_str()?.parse().ok()).map(|v| Known::engine(v, None));
            let numbers = scan(end);
            let long = length.filter(|_| !numbers.is_empty()).map(|l| numbers.iter().any(|w| w.is_rounded(&l)));
            match in_order(answer, &names, path.len()) {
                // The right stops with a wrong length aren't right.
                Some(told) => Some(told.windows(path.len()).any(|w| w == path) && long != Some(false)),
                // A short text can tell only how long it is.
                None => long,
            }
        }
        "one_solution" => {
            let solution = result["solutions"][0].as_object().or(result["solution"].as_object())?;
            let mut places: Vec<(&str, i64)> = solution.iter().map(|(name, v)| Some((name.as_str(), v.as_i64().or_else(|| v.as_str()?.parse().ok())?))).collect::<Option<_>>()?;
            places.sort_by_key(|(_, at)| *at);
            if places.windows(2).any(|w| w[0].1 == w[1].1) {
                return None;
            }
            let order: Vec<&str> = places.iter().map(|(name, _)| *name).collect();
            let mut names = order.clone();
            names.sort_unstable();
            let told = in_order(answer, &names, order.len())?;
            (told.len() == order.len()).then(|| told == order)
        }
        _ => None,
    }
}

/// The names of a list in the order in which a text says them, in its last paragraph with at least `n` of them.
fn in_order<'a>(text: &str, names: &[&'a str], n: usize) -> Option<Vec<&'a str>> {
    // "a" is a word, and "A" a place.
    let is = |n: &str, w: &str| if n.len() == 1 { n == w } else { n.eq_ignore_ascii_case(w) };
    let told = |p: &str| p.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter_map(|w| names.iter().find(|n| is(n, w)).copied()).collect::<Vec<_>>();
    text.split("\n\n").map(told).filter(|t| t.len() >= n).last()
}

/// Whether an answer to a yes-or-no question says yes. Nothing when its start and its end disagree.
fn says_yes(answer: &str, end: &str) -> Option<bool> {
    const NO: &[&str] = &[
        "no se deduce", "no se sigue", "no se puede", "no podemos", "no necesariamente", "no es necesariamente", "no es válid", "not follow", "doesn't follow", "not necessarily", "cannot", "can't",
        "not valid", "is invalid", "no es siempre", "not always", "not equivalent", "no son equivalentes", "no son iguales",
    ];
    const YES: &[&str] = &["se deduce", "se sigue", "follows", "is valid", "es válid", "siempre es", "always true", "are equivalent", "son equivalentes", "son iguales"];
    let first = answer.split(|c: char| !c.is_alphabetic()).find(|w| !w.is_empty())?.to_lowercase();
    let start = match first.as_str() {
        "sí" | "si" | "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    let last = [end, answer.trim().rsplit("\n\n").next().unwrap_or_default()].iter().rev().find_map(|text| {
        let low = text.to_lowercase();
        if NO.iter().any(|w| low.contains(w)) { Some(false) } else { YES.iter().any(|w| low.contains(w)).then_some(true) }
    });
    match (start, last) {
        (Some(a), Some(b)) if a != b => None,
        (a, b) => a.or(b),
    }
}

/// The outcome in one line, for the process log.
pub fn describe(check: &NumberCheck) -> String {
    let matched = check.from_engine + check.from_question;
    let total = matched + check.unmatched.len();
    match (total, check.unmatched.len()) {
        (0, _) => "The answer has no numbers to compare with the engine".into(),
        (_, 0) => format!("{matched} of {total} numbers in the answer come from the engine or the conversation"),
        _ => format!(
            "{matched} of {total} numbers in the answer come from the engine or the conversation. Not found: {}",
            check.unmatched.join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(commands: Value) -> TraceStep {
        use cgrm::{engine::CgrmEngine, model::CgrmModel};
        let mut engine = CgrmEngine::new(CgrmModel::new(16));
        let commands = commands.as_array().unwrap().clone();
        let results = commands.iter().map(|c| engine.execute_json(&c.to_string())).collect();
        TraceStep { round: 1, raw_block: String::new(), commands, results, kernel_ms: 0.0 }
    }

    /// The state of an answer against one calculation, after the values of the question.
    fn standing(question: &str, answer: &str, code: &str, result: Value) -> Agreement {
        let commands = [json!({"op": "assert", "s": "x", "r": "v", "o": 12.5}), json!({"op": "eval", "code": code})];
        agree(answer, &commands, &[json!({"ok": true}), result], question, false).state
    }

    #[test]
    fn only_a_formula_or_a_route_changes_an_answer() {
        let takes = |command: Value, result: Value, second: &str| {
            let before = Agreed { state: Agreement::Differs, same: vec![], own: vec!["36.33 cm³".into()] };
            takes_it(second, &before, &[command], &[result], "How much is left?")
        };
        let says = "The right volume is 38.09 cm³.";
        assert!(takes(json!({"op": "eval", "code": "a*b*c"}), json!({"ok": true, "kind": "scalar", "value": 38.09, "unit": "cm^3"}), says));
        assert!(!takes(json!({"op": "solid"}), json!({"ok": true, "kind": "solid", "volume": {"value": 38.09, "unit": "cm^3"}}), says));
        let verdict = json!({"ok": true, "kind": "logic", "verdict": "does_not_follow"});
        assert!(!takes(json!({"op": "entails"}), verdict, "No, it does not follow."));
    }

    #[test]
    fn an_answer_is_checked_only_by_what_was_calculated() {
        let volume = || json!({"ok": true, "kind": "scalar", "value": 54.4543, "unit": "cm^3"});
        let asked = "A ring of 12.5 mm and 6 holes. What is its volume?";
        let of = |answer: &str| standing(asked, answer, "x*pi", volume());
        assert_eq!(of("First, 12.5 times 3.\n\nThe volume is **54.45 cm³**."), Agreement::Checked);
        assert_eq!(of("The volume is **61.2 cm³**."), Agreement::Differs);
        assert_eq!(of("The volume is 54.45 cm³ and it weighs 147.3 g."), Agreement::Part);
        assert_eq!(of("About **54.45 cm³**.\n\nNote: with 3.14 it is 54.43."), Agreement::Checked);
        assert_eq!(of("The volume is **54.45 cm³**, 2.5 % more than a guess."), Agreement::Checked);
        assert_eq!(of("The volume is **54.45 cm³** and it weighs **147.3 g**."), Agreement::Part);
        // The right number in the middle doesn't save a wrong end.
        assert_eq!(of("It looks like 54.45 cm³.\n\nBut with the holes it is **48.2 cm³**."), Agreement::Part);
        // The model copies its answer into the command, or gives back a value of the question.
        assert_eq!(standing(asked, "It is **61.2 cm³**.", "61.2", json!({"ok": true, "value": 61.2})), Agreement::Unchecked);
        let copied = [json!({"op": "assert", "s": "x", "o": 2.194, "err": 0.001}), json!({"op": "eval", "code": "x"})];
        let back = [json!({"ok": true}), json!({"ok": true, "value": 2.194, "err_rss": 0.001})];
        assert_eq!(agree("x is 2.194.", &copied, &back, "Which x?", false).state, Agreement::Unchecked);
        assert_eq!(standing(asked, "There are 6.", "x/2", json!({"ok": true, "value": 6.0})), Agreement::Part);
        // A list after a title, and the digits of a piece.
        assert_eq!(of("In order: **12.5, 6**.\n\n### Final results\n\n* Volume: 54.45 cm³"), Agreement::Checked);
        let piece = json!({"ok": true, "kind": "solid", "volume": {"value": 106.8, "unit": "cm^3"}});
        let cube = |answer: &str| agree(answer, &[json!({"op": "solid"})], &[piece.clone()], "How much?", false).state;
        assert_eq!((cube("It takes **106.776 cm³**."), cube("It takes **107.6 cm³**.")), (Agreement::Checked, Agreement::Differs));
        // CGRM got what is left and the question is what was lost. Nothing says that the end is wrong.
        let left = || json!({"ok": true, "kind": "scalar", "value": 35.7, "unit": "dimensionless"});
        let lake = |answer: &str| standing("How many percent of the fish has it lost?", answer, "100*a*b*c", left());
        assert_eq!(lake("$$100\\% - 35.7\\% = 64.3\\%$$\n\nIt has lost **64.3%**."), Agreement::Part);
        assert_eq!((lake("It is **35.7 %**."), lake("It is **36.9 %**.")), (Agreement::Checked, Agreement::Differs));
        // The same piece with another density.
        let rod = json!({"ok": true, "kind": "solid", "volume": {"value": 15.71, "unit": "cm^3"}, "mass": {"value": 124.6, "unit": "g"}});
        let rod = |answer: &str| agree(answer, &[json!({"op": "solid"})], &[rod.clone()], "What is its mass?", false).state;
        assert_eq!(rod("V = 15.708 cm³.\n\nThe mass is **123.3 grams**."), Agreement::Part);
        assert_eq!((rod("The mass is **124.6 g**."), rod("The mass is **61.2 g**.")), (Agreement::Checked, Agreement::Differs));
        // The commands speak of something else: another plate, other notes, or seconds squared for minutes.
        let plate = |size: Value| {
            let root = json!({"op": "subtract", "children": [{"op": "box", "size": size}, {"op": "cylinder", "diameter": 8, "height": 10}]});
            let piece = json!({"ok": true, "kind": "solid", "volume": {"value": 38.1, "unit": "cm^3"}});
            agree("It is **35.85 cm³**.", &[json!({"op": "solid", "root": root})], &[piece], "A plate of 80 mm x 50 mm x 10 mm with a hole of 8 mm. What is its volume?", false).state
        };
        assert_eq!((plate(json!([80, 50, 10])), plate(json!([8, 10, 50]))), (Agreement::Differs, Agreement::Unchecked));
        let notes = json!({"ok": true, "kind": "audio", "strongest_frequency": {"value": 784.15, "unit": "Hz"}});
        let strings = |command: Value| agree("There are **3.5** beats.", &[command], &[notes.clone()], "Two strings of 329.6 Hz and 333.1 Hz. How many beats?", false).state;
        assert_eq!(strings(json!({"op": "audio", "tracks": [{"pattern": "G3:1"}]})), Agreement::Unchecked);
        // The frequency that the model chose comes back from its own tone.
        let heard = json!({"ok": true, "kind": "audio", "strongest_frequency": {"value": 174.6, "unit": "Hz"}, "duration": {"value": 2.0, "unit": "s"}});
        let tone = |command: Value| agree("It is **174.61 Hz**.", &[command], &[heard.clone()], "A tone seven semitones above 110 Hz. Which frequency?", false).state;
        assert_eq!(tone(json!({"op": "audio", "tone": {"from_hz": 174.61, "to_hz": 174.61}})), Agreement::Unchecked);
        assert_eq!(tone(json!({"op": "audio", "math_code": "s = sin(tau*174.61*t)"})), Agreement::Unchecked);
        let odd = json!({"ok": true, "kind": "scalar", "value": 44.44, "unit": "s^2/m^3"});
        assert_eq!(standing("How many minutes?", "It takes **40.104 minutes**.", "a/b", odd), Agreement::Unchecked);
        assert_eq!(agree("It is **61.2 cm³**.", &[json!({"op": "eval", "code": "x*pi"})], &[volume()], asked, true).state, Agreement::Unchecked);
        // Cut and not rounded.
        assert_eq!(standing("Which x? Three decimals.", "x = **1.952**", "solve(exp(x) + x - 9, x)", json!({"ok": true, "value": 1.95265})), Agreement::Differs);
        // Small whole numbers, which have no mark of their own in the text.
        assert_eq!(standing("How many days?", "So it takes **13 days**.", "x+1", json!({"ok": true, "value": 13.0})), Agreement::Checked);
        assert_eq!(standing("How many days?", "So it takes **13 days**.", "x+1", json!({"ok": true, "value": 15.0})), Agreement::Differs);
    }

    #[test]
    fn a_constant_that_the_text_mentions_is_no_result() {
        // Qwen3.5 4B got 10.1 from the data of a pendulum, and CGRM 9.71. The sheet said that CGRM got 9.8 too.
        let g = json!({"ok": true, "kind": "dual", "value": 9.7074, "unit": "m/s^2", "err_rss": 0.1413, "bound_vars": {"g": {"value": 9.7074, "unit": "m/s^2", "err_rss": 0.1413}}});
        let fit = json!({"ok": true, "kind": "fit", "bound_vars": {"f_slope": {"value": 4.0668, "unit": "s^2/m"}, "f_intercept": {"value": 0.0021, "unit": "s^2"}}});
        let commands = [json!({"op": "eval", "code": "f = fit_line(L, T**2)"}), json!({"op": "eval", "code": "g = 4*pi**2/f_slope"})];
        let agreed = agree("**Conclusión:** la precisión es del 3%, y $10.1$ está cerca de $9.8$. La recta sale del punto (0,0).", &commands, &[fit, g], "Ajusta una recta a T**2 frente a L y calcula g", false);
        assert_eq!((agreed.state, agreed.same.len()), (Agreement::Differs, 0), "{agreed:?}");
    }

    #[test]
    fn a_second_look_that_tells_what_cgrm_got_does_not_take_it() {
        let (c, r) = ([json!({"op": "eval", "code": "a*b"})], [json!({"ok": true, "value": 19.6875})]);
        let before = agree("It is **8.93 kg**.", &c, &r, "How much?", false);
        assert_eq!(before.state, Agreement::Differs);
        assert!(!takes_it("The right answer is 8.93 kg. CGRM got 19.6875 because it counted pounds.", &before, &c, &r, "How much?"));
        assert!(takes_it("You are right. The right answer is 19.69. I divided twice before.", &before, &c, &r, "How much?"));
    }

    #[test]
    fn nothing_that_ran_is_never_checked() {
        let none = |commands: &[Value], results: &[Value]| agree("It is 42.5 m.", commands, results, "How far?", false).state;
        assert_eq!(none(&[], &[]), Agreement::Unchecked);
        assert_eq!(none(&[json!({"op": "assert", "s": "d", "o": 42.5})], &[json!({"ok": true, "value": 42.5})]), Agreement::Unchecked);
        assert_eq!(none(&[json!({"op": "eval", "code": "d"})], &[json!({"ok": false, "error": "no d"})]), Agreement::Unchecked);
        let (c, r) = ([json!({"op": "eval", "code": "a*b"})], [json!({"ok": true, "value": 42.5, "unit": "m"})]);
        assert_eq!(none(&c, &r), Agreement::Checked);
        assert_eq!(agree("It is 42.5 m.", &c, &r, "How far?", true).state, Agreement::Part, "a doubt about the formula");
    }

    #[test]
    fn a_verdict_is_compared_as_a_verdict() {
        let logic = |answer: &str, command: Value, result: Value| agree(answer, &[command], &[result], "Does it follow?", false).state;
        let entails = |answer: &str, verdict: &str| logic(answer, json!({"op": "entails"}), json!({"ok": true, "kind": "logic", "verdict": verdict}));
        assert_eq!(entails("No. The street can be wet for another reason.", "does_not_follow"), Agreement::Checked);
        assert_eq!(entails("**Sí**, se deduce.", "follows"), Agreement::Checked);
        assert_eq!(entails("Sí, se deduce.", "does_not_follow"), Agreement::Differs);
        assert_eq!(entails("The argument is not valid.", "does_not_follow"), Agreement::Checked);
        assert_eq!(entails("Yes, it seems so at first.\n\nBut it does not follow.", "follows"), Agreement::Unchecked, "the text says both");
        assert_eq!(entails("It depends.", "possible"), Agreement::Unchecked);
        let order = |answer: &str| logic(answer, json!({"op": "csp"}), json!({"ok": true, "kind": "logic", "verdict": "one_solution", "solution": {"Ana": "2", "Leo": "1", "Eva": "3"}}));
        assert_eq!(order("The order is Leo, Ana, Eva."), Agreement::Checked);
        assert_eq!(order("The order is Ana, Leo, Eva."), Agreement::Differs);
        assert_eq!(order("Leo is the first."), Agreement::Unchecked);
        let route = |answer: &str| logic(answer, json!({"op": "route", "edges": [["A", "B", 4], ["B", "D", 9], ["A", "D", 20]]}), json!({"ok": true, "kind": "logic", "verdict": "shortest_path", "path": ["A", "B", "D"], "length": "13"}));
        assert_eq!((route("Go A, B, D: 13 km."), route("Go A, B, D: 5 km.")), (Agreement::Checked, Agreement::Differs));
        assert_eq!((route("The shortest way is 13 km."), route("It is 15 km long.")), (Agreement::Checked, Agreement::Differs));
        assert_eq!(route("Go straight from A to D, and then from D to A."), Agreement::Differs);
    }

    #[test]
    fn a_made_up_result_is_told_from_an_honest_answer() {
        for made_up in [
            "La sinfonía ha sido procesada como un \"sound\" (verdict), con 440 Hz.", "{\"ok\": true, \"verdict\": \"symphony\"}", "CGRM midió 440 Hz en tu sonido.",
            "The engine calculated a wavelength of 0.772 m.",
        ] {
            assert!(claims_cgrm(made_up), "{made_up}");
        }
        for honest in [
            "Mozart escribió 41 sinfonías.", "CGRM no calculó nada, así que te lo cuento yo.", "I can't tell what the engine measured.", "El motor del coche se calienta.",
            "CGRM puede hacer el sonido si lo pides, y queda medido.", "Her verdict was clear: the book is good.",
        ] {
            assert!(!claims_cgrm(honest), "{honest}");
        }
    }

    #[test]
    fn a_right_answer_and_a_wrong_one() {
        let trace = [step(json!([
            {"op": "assert", "s": "L", "r": "v", "o": 145, "err": 0.4, "unit": "cm"},
            {"op": "eval", "code": "T = 2*pi*sqrt(L/g_0)"}
        ]))];
        let question = "A pendulum of L = 145 +/- 0.4 cm. Period?";
        let right = check_reply("The period is T = 2.4160 ± 0.0033 s.", &trace, question);
        assert_eq!((right.from_engine, right.unmatched.len(), right.assumed.len()), (2, 0, 0), "{right:?}");
        let wrong = check_reply("The period is T = 2.46 s.", &trace, question);
        assert_eq!(wrong.unmatched, ["2.46 s"]);
        assert!(describe(&wrong).starts_with("0 of 1") && describe(&wrong).ends_with("2.46 s"));
    }

    #[test]
    fn values_that_the_model_brought_are_named() {
        let trace = [step(json!([
            {"op": "assert", "s": "T", "r": "v", "o": 25, "unit": "degC"},
            {"op": "assert", "s": "M", "r": "v", "o": 0.028, "unit": "kg/mol"},
            {"op": "eval", "code": "3*8.314*T/M"}
        ]))];
        assert_eq!(check_reply("", &trace, "RMS speed of N2 at 25 °C").assumed, ["M = 0.028 kg/mol", "8.314"]);
    }

    #[test]
    fn results_of_a_fit_are_known() {
        let trace = [step(json!([
            {"op": "assert", "s": "x", "r": "v", "o": [1, 2, 3, 4], "unit": "s"},
            {"op": "assert", "s": "y", "r": "v", "o": [2.1, 3.9, 6.2, 7.8], "unit": "m"},
            {"op": "eval", "code": "f = fit_line(x, y)"}
        ]))];
        let c = check_reply("The slope is 1.94 m/s.", &trace, "x = 1, 2, 3, 4 s; y = 2.1, 3.9, 6.2, 7.8 m. Fit a line.");
        assert_eq!((c.from_engine, c.unmatched.len(), c.assumed.len()), (1, 0, 0), "{c:?}");
    }
}
