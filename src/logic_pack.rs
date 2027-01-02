//! CGRM-Logic as a backpack: true/false arguments, puzzles, rules, paths and small programs.
//!
//! The model writes short commands. Here they become the engine's request, and its report becomes one verdict that
//! means a single thing: the engine's `is_proved` is true for a formula with a solution and false for one that has
//! none, though both are settled.

use std::collections::BTreeMap;

use cgrm_logic::{solve_logic, LogicOutcome, LogicReport, LogicSpec};
use serde_json::{json, Map, Value};

use crate::backpack::{with_numbers, Answer, Backpack, Doubt, Field, Refusal, Step, Table, Tone, Values, View};

struct Form {
    op: &'static str,
    /// The fields that it takes. Any other is a mistake that would change the question without a word.
    keys: &'static [&'static str],
    /// The object of the engine's request that holds the fields. Empty for the ones at its top.
    inside: &'static str,
    when: &'static str,
    /// A question and its command. A small model copies an example more than it follows a rule.
    question: &'static str,
    usage: &'static str,
    /// Words of a question that may need it, in English and Spanish.
    words: &'static [&'static str],
}

const FORMS: &[Form] = &[
    Form {
        op: "entails",
        keys: &["premises", "conclusion"],
        inside: "",
        when: "does a conclusion follow from what is given",
        question: "Every pilot has a licence. Omar has no licence. Does it follow that Omar is not a pilot?",
        usage: r#"{"op":"entails","premises":["pilot -> licence","!licence"],"conclusion":"!pilot"}"#,
        words: &[
            "premise", "premisa", "does it follow", "follows from", "follow that", "se deduce", "se sigue", "valid argument",
            "argument valid", "argumento", "syllogism", "silogismo", "fallacy", "falacia", "implies", "implica", "logically",
            "lógicamente", "logicamente", "contradict", "contradic", "modus",
            "can we conclude", "can i conclude", "we conclude that", "podemos concluir", "puedo concluir", "se concluye",
        ],
    },
    Form {
        op: "sat",
        keys: &["formula"],
        inside: "",
        when: "find who is lying, or a case where everything holds. X says S is (X <-> (S)), one for each that speaks, joined with &&",
        question: "Knights tell the truth and knaves lie. P says: at least one of us is a knave. Q says: P is not a knight. What are P and Q?",
        usage: r#"{"op":"sat","formula":"(P <-> (!P || !Q)) && (Q <-> !P)"}"#,
        words: &[
            "knight", "knave", "caballero", "truth-teller", "liar", "mentiroso", "miente", "dice la verdad", "satisfiable",
            "satisfacible", "boolean", "booleana", "truth table", "tabla de verdad",
        ],
    },
    Form {
        op: "tautology",
        keys: &["formula"],
        inside: "",
        when: "is a formula always true",
        question: "Is it always true that p gives q or q gives p?",
        usage: r#"{"op":"tautology","formula":"(p -> q) || (q -> p)"}"#,
        words: &["tautolog", "always true", "siempre verdadera", "siempre cierta", "truth table", "tabla de verdad"],
    },
    Form {
        op: "equivalent",
        keys: &["lhs", "rhs"],
        inside: "",
        when: "are two conditions the same. Copy each one as the question writes it, even if it looks wrong",
        question: "Is `(a && b) || (a && c)` the same condition as `a && (b || c)`?",
        usage: r#"{"op":"equivalent","lhs":"(a && b) || (a && c)","rhs":"a && (b || c)"}"#,
        words: &[
            "logically equivalent", "lógicamente equivalente", "equivalent condition", "condiciones equivalentes",
            "equivalent expression", "expresiones equivalentes", "same condition", "misma condición", "refactor", "de morgan",
            "if and only if", "si y solo si",
        ],
    },
    Form {
        op: "csp",
        keys: &["variables", "all_different", "constraints", "max_solutions"],
        inside: "csp",
        when: "place whole numbers under conditions, with the possible values of each variable. The variables are the people or things, and the values are their places. Use == != < <= > >= + - * abs()",
        question: "Rosa, Tom and Ivo speak on different days, from 1 to 4. Tom speaks before Rosa, and Ivo two days after Rosa. When does each one speak?",
        usage: r#"{"op":"csp","variables":{"Rosa":[1,2,3,4],"Tom":[1,2,3,4],"Ivo":[1,2,3,4]},"all_different":[["Rosa","Tom","Ivo"]],"constraints":["Tom < Rosa","Ivo == Rosa + 2"]}"#,
        words: &[
            "puzzle", "acertijo", "rompecabezas", "schedule", "horario", "turnos", "calendario", "seat", "sentar", "sienta",
            "constraint", "restriccion", "restricción", "all different", "sudoku", "queens", "reinas", "assign", "asigna",
            "in what order", "en qué orden", "en que orden", "reparte",
        ],
    },
    Form {
        op: "deduce",
        keys: &["facts", "rules", "query"],
        inside: "datalog",
        when: "what follows from facts and rules. Names in lower case, variables X, Y, ? for the unknown. No negation or comparisons, and one rule for each case",
        question: "Bruno manages Carla, and Carla manages Diego. Whoever manages someone is above them and above everyone below them. Who is above Diego?",
        usage: r#"{"op":"deduce","facts":["manages(bruno, carla)","manages(carla, diego)"],"rules":["above(X, Y) :- manages(X, Y)","above(X, Z) :- manages(X, Y), above(Y, Z)"],"query":"above(?, diego)"}"#,
        words: &[
            "permission", "permiso", "ancestor", "antepasado", "ancestro", "descendant", "descendiente",
            "grandparent", "abuel", "facts and rules", "hechos y reglas", "datalog", "transitiv",
        ],
    },
    Form {
        op: "graph",
        keys: &["nodes", "edges", "directed", "start", "end"],
        inside: "graph",
        when: "shortest route, with start and end. An edge is [from, to, length]",
        question: "P-Q is 3 km, Q-R is 2 km and P-R is 7 km. What is the shortest route from P to R?",
        usage: r#"{"op":"graph","edges":[["P","Q",3],["Q","R",2],["P","R",7]],"directed":false,"start":"P","end":"R"}"#,
        words: &[
            "shortest path", "shortest route", "camino más corto", "camino mas corto", "ruta más corta", "ruta mas corta",
        ],
    },
    // The same operation for another question. A refused command gets the form above.
    Form {
        op: "graph",
        keys: &["nodes", "edges", "directed", "start", "end"],
        inside: "graph",
        when: "an order, or the cycle that makes it impossible. An edge is [what comes first, what comes after], with no start or end",
        question: "The roof needs the walls and the walls need the base. In what order are they built?",
        usage: r#"{"op":"graph","edges":[["walls","roof"],["base","walls"]],"directed":true}"#,
        words: &[
            "dependenc", "depends on", "depende de", "topological", "topológic", "deadlock", "cycle in the graph", "ciclo en el grafo",
        ],
    },
    Form {
        op: "theory",
        keys: &["axioms", "lemmas", "theorems"],
        inside: "theory",
        when: "axioms, and the theorems that should follow from them, in order",
        question: "Take as axioms that a gives b and that b gives c. Prove the lemma that a gives c, and the theorem that without c there is no a.",
        usage: r#"{"op":"theory","axioms":["a -> b","b -> c"],"lemmas":["a -> c"],"theorems":["!c -> !a"]}"#,
        words: &["axiom", "lemma", "lema ", "lemas", "consistent theory", "teoría consistente"],
    },
    Form {
        op: "hoare",
        keys: &["inputs", "requires", "program", "ensures", "max_loop_iters", "max_states"],
        inside: "hoare",
        when: "does a small whole-number program keep its promises for every input in a range. Use old_x and result in ensures. Even is result % 2 == 0",
        question: "For every whole n from 1 to 20, does this give at most 9 and less than n? let k = n - 1; if (k > 9) { k = 9; } return k;",
        usage: r#"{"op":"hoare","inputs":{"n":[1,20]},"program":"let k = n - 1; if (k > 9) { k = 9; } return k;","ensures":["result <= 9","result < old_n"]}"#,
        words: &[
            "precondition", "precondición", "postcondition", "postcondición", "this function", "esta función", "this code",
            "este código", "este codigo", "this program", "este programa", "loop invariant", "invariante del bucle",
        ],
    },
];

const OPS: &[&str] = &["entails", "sat", "tautology", "equivalent", "csp", "deduce", "graph", "theory", "hoare"];

/// Operations that come with a question and its command. The others only have their form.
const EXAMPLES: usize = 2;

const RULES: &str = "\
Checks true/false statements exactly. Not for algebra or calculus.\n\
- Name each statement with letters and _ taken from the question, always written the same way. Operators: ! && || ^ -> <->\n\
- A statement and its opposite are ONE name: if down is that it is down, then that it is up is !down.\n\
- Write only what the question gives. NEVER add the answer as a premise, and NEVER write the verdict yourself.";

const NOTE: &str = "Checked as written in the command. Whether the command says the same as the question is not checked.";

fn asked(prompt: &str) -> Vec<&'static Form> {
    let low = prompt.to_lowercase();
    FORMS.iter().filter(|f| f.words.iter().any(|w| low.contains(w))).collect()
}

pub struct LogicPack;

/// How a small model can tell a "some", which has no sign of its own. Without this, one wrote `some_glims -> green`.
const ONE_OF_THEM: &str = r#"For one "some", take one of those things and write what is true of it. Some cats are black and every cat purrs: premises ["cat","black","cat -> purrs"], conclusion "purrs && black". With two different "some" it can't be told this way."#;

/// How many times a question says "some".
fn somes(question: &str) -> usize {
    let low = question.to_lowercase();
    low.split(|c: char| !c.is_alphanumeric()).filter(|w| matches!(*w, "some" | "algún" | "algun" | "alguno" | "alguna" | "algunos" | "algunas")).count()
}

impl Backpack for LogicPack {
    fn id(&self) -> &'static str {
        "logic"
    }

    fn name(&self) -> &'static str {
        "CGRM-Logic"
    }

    fn ops(&self) -> &'static [&'static str] {
        OPS
    }

    fn matches(&self, prompt: &str) -> bool {
        !asked(prompt).is_empty()
    }

    fn guide(&self, prompt: &str) -> String {
        let mut forms = asked(prompt);
        if forms.is_empty() {
            forms = FORMS.iter().collect();
        }
        let lines: Vec<String> = forms
            .iter()
            .enumerate()
            .map(|(i, f)| match i < EXAMPLES {
                true => format!("- {}: {}", f.op, f.when),
                false => format!("- {}: {}", f.when, f.usage),
            })
            .collect();
        let one = if somes(prompt) > 0 { format!("\n- {ONE_OF_THEM}") } else { String::new() };
        format!("{RULES}\n{}{one}", lines.join("\n"))
    }

    fn examples(&self, prompt: &str) -> Vec<(&'static str, &'static str)> {
        let forms = asked(prompt);
        let forms = if forms.is_empty() { FORMS.iter().collect() } else { forms };
        forms.iter().take(EXAMPLES).map(|f| (f.question, f.usage)).collect()
    }

    fn doubt(&self, command: &Value, result: &Value, question: &str) -> Option<Doubt> {
        if command["op"] == "entails" {
            let text = json!([command["premises"], command["conclusion"]]).to_string().to_lowercase();
            let named = ["some_", "all_", "algun_", "alguno_", "algunos_", "algunas_", "todos_", "todas_"].iter().any(|w| text.contains(w));
            // Two "some" can be two different things, and here both would be the same one.
            if named || (somes(question) > 2 && result["verdict"] == "follows") {
                return Some(Doubt { key: "doubt_some", text: format!("A statement here is true or false of one thing, and has no \"some\" or \"all\" in its name. {ONE_OF_THEM}") });
            }
        }
        let names = result["check_the_names"].as_str()?;
        let text = format!("A rule or the query uses something that no fact or rule gives, so nothing can follow from it: {names} Add the rule that is missing.");
        Some(Doubt { key: "doubt_names", text })
    }

    fn run(&self, command: &Value) -> Result<Answer, Refusal> {
        let op = command["op"].as_str().unwrap_or("");
        let form = FORMS.iter().find(|f| f.op == op).ok_or(Refusal { error: format!("Unknown operation '{op}'."), usage: None })?;
        let refuse = |error: String| Refusal { error, usage: Some(form.usage) };
        let spec = request(form, command).map_err(refuse)?;
        let report = solve_logic(&spec).map_err(refuse)?;
        read(op, command, report).map_err(refuse)
    }
}

/// The engine's request. It also takes the short forms of the guide, which cost a model fewer tokens.
fn request(form: &Form, command: &Value) -> Result<LogicSpec, String> {
    let fields = command.as_object().ok_or("The command is not an object.")?;
    only(fields, &[form.keys, &["op", "title"]].concat(), "the command")?;
    let mut body = Map::new();
    for key in form.keys {
        if let Some(v) = fields.get(*key).filter(|v| !v.is_null()) {
            body.insert(key.to_string(), long_form(key, v)?);
        }
    }
    if form.op == "graph" && !body.contains_key("nodes") {
        body.insert("nodes".into(), nodes_of(body.get("edges").unwrap_or(&Value::Null)));
    }
    if form.op == "graph" && body.contains_key("start") != body.contains_key("end") {
        return Err("A route needs both 'start' and 'end'.".into());
    }
    if form.op == "graph" && body.get("start").is_some_and(|s| body.get("end") == Some(s)) {
        return Err("'start' and 'end' are the same place. To find an order or a cycle, leave both out.".into());
    }
    let mut spec = if form.inside.is_empty() { body } else { Map::from_iter([(form.inside.to_string(), Value::Object(body))]) };
    spec.insert("kind".into(), json!(form.op));
    serde_json::from_value(Value::Object(spec)).map_err(|e| e.to_string())
}

fn only(fields: &Map<String, Value>, known: &[&str], place: &str) -> Result<(), String> {
    match fields.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("Unknown field '{k}' in {place}. It takes: {}.", known.join(", "))),
        None => Ok(()),
    }
}

fn long_form(key: &str, value: &Value) -> Result<Value, String> {
    let objects = |known: &[&str]| -> Result<(), String> {
        value.as_array().into_iter().flatten().filter_map(Value::as_object).try_for_each(|o| only(o, known, &format!("'{key}'")))
    };
    Ok(match (key, value) {
        ("variables", Value::Object(named)) => {
            named.iter().map(|(n, d)| Ok(json!({"name": n, "domain": places(n, d)?}))).collect::<Result<Value, String>>()?
        }
        ("variables", _) => {
            objects(&["name", "domain"])?;
            value.clone()
        }
        ("max_solutions" | "max_loop_iters" | "max_states", _) => with_numbers(value, &[]),
        ("start" | "end", _) => as_text(value),
        ("rules", Value::Array(rules)) => rules.iter().flat_map(one_for_each_case).collect(),
        ("nodes", Value::Array(nodes)) => nodes.iter().map(as_text).collect(),
        ("inputs", Value::Object(_)) => with_numbers(value, &[])
            .as_object()
            .into_iter()
            .flatten()
            .map(|(n, range)| match range.as_array().map(Vec::as_slice) {
                Some([min, max]) => Ok(json!({"name": n, "min": min, "max": max})),
                _ => Err(format!("'{n}' needs its range as [min, max].")),
            })
            .collect::<Result<Value, String>>()?,
        ("inputs", _) => {
            objects(&["name", "values", "min", "max"])?;
            value.clone()
        }
        ("edges", Value::Array(edges)) => {
            objects(&["from", "to", "weight"])?;
            let edge = |e: &Value| match e.as_array().map(Vec::as_slice) {
                Some([from, to]) => json!({"from": as_text(from), "to": as_text(to)}),
                Some([from, to, weight]) => json!({"from": as_text(from), "to": as_text(to), "weight": with_numbers(weight, &[])}),
                _ => e.clone(),
            };
            edges.iter().map(edge).collect()
        }
        ("axioms" | "lemmas" | "theorems", Value::Array(items)) => {
            objects(&["id", "statement"])?;
            let letter = key[..1].to_uppercase();
            let named = |(i, s): (usize, &Value)| match s {
                Value::String(s) => json!({"id": format!("{letter}{}", i + 1), "statement": s}),
                _ => s.clone(),
            };
            items.iter().enumerate().map(named).collect()
        }
        _ => value.clone(),
    })
}

/// A place can be called 1, and the engine takes its name as a text.
fn as_text(name: &Value) -> Value {
    if name.is_number() { json!(name.to_string()) } else { name.clone() }
}

/// The engine has no "or" in a rule: `a :- b || c` is the two rules `a :- b` and `a :- c`.
fn one_for_each_case(rule: &Value) -> Vec<Value> {
    match rule.as_str().and_then(|r| r.split_once(":-")).filter(|(_, body)| body.contains("||")) {
        Some((head, body)) => body.split("||").map(|case| json!(format!("{} :- {}", head.trim(), case.trim()))).collect(),
        None => vec![rule.clone()],
    }
}

/// The possible values of a variable. Models also write names here, which is the puzzle turned around.
fn places(variable: &str, domain: &Value) -> Result<Value, String> {
    let domain = with_numbers(domain, &[]);
    match domain.as_array().is_some_and(|d| d.iter().any(Value::is_string)) {
        true => Err(format!(
            "The values of '{variable}' have to be whole numbers. Make each person or thing a variable, and number the places where it can go: \"Ana\":[1,2,3]."
        )),
        false => Ok(domain),
    }
}

fn nodes_of(edges: &Value) -> Value {
    let mut nodes: Vec<Value> = Vec::new();
    for edge in edges.as_array().into_iter().flatten() {
        for end in [&edge["from"], &edge["to"]] {
            if !end.is_null() && !nodes.contains(end) {
                nodes.push(end.clone());
            }
        }
    }
    Value::Array(nodes)
}

/// The parts of a command that the sheet lets the person change.
fn fields_of(op: &str, command: &Value) -> Vec<Field> {
    let label = |key: &str| match key {
        "premises" => "premise",
        "conclusion" => "conclusion",
        "lhs" => "first",
        "rhs" => "second",
        "constraints" => "condition",
        "facts" => "fact",
        "rules" => "rule",
        "query" => "query",
        "axioms" => "axiom",
        "lemmas" => "lemma",
        "theorems" => "theorem",
        "requires" => "requires",
        "program" => "program",
        "ensures" => "ensures",
        _ => "formula",
    };
    let keys = FORMS.iter().find(|f| f.op == op).map_or(&[][..], |f| f.keys);
    let mut out = Vec::new();
    for key in keys {
        let mut add = |path: String, value: &Value| {
            if let Some(text) = value.as_str() {
                out.push(Field { path, label: label(key), of: String::new(), value: text.into(), number: false, tone: None });
            }
        };
        match &command[*key] {
            Value::Array(items) if !matches!(*key, "nodes" | "edges") => {
                for (i, item) in items.iter().enumerate() {
                    if item.is_object() {
                        add(format!("/{key}/{i}/statement"), &item["statement"]);
                    } else {
                        add(format!("/{key}/{i}"), item);
                    }
                }
            }
            value if !matches!(*key, "start" | "end") => add(format!("/{key}"), value),
            _ => {}
        }
    }
    out
}

fn named<T: ToString>(label: &'static str, values: &BTreeMap<String, T>) -> Values {
    Values { label, items: values.iter().map(|(k, v)| (k.clone(), v.to_string())).collect() }
}

fn in_order(label: &'static str, items: &[String]) -> Values {
    Values { label, items: items.iter().enumerate().map(|(i, v)| ((i + 1).to_string(), v.clone())).collect() }
}

/// What was tried of a program: nothing outside these ranges.
fn ranges(inputs: &Value) -> Values {
    let long = long_form("inputs", inputs).unwrap_or_default();
    let shown = |v: &Value| match (&v["values"], &v["min"], &v["max"]) {
        (Value::Array(some), ..) => some.iter().map(Value::to_string).collect::<Vec<_>>().join(", "),
        (_, min, max) => format!("{min} … {max}"),
    };
    let items = long.as_array().into_iter().flatten().map(|v| (v["name"].as_str().unwrap_or("").to_string(), shown(v)));
    Values { label: "range", items: items.collect() }
}

const UNDECIDED: (&str, Tone, &str) = ("unknown", Tone::Unknown, "Not decided: the search reached its limit.");

fn read(op: &str, command: &Value, report: LogicReport) -> Result<Answer, String> {
    use Tone::{Fails, Holds, Unknown};
    let mut fields = fields_of(op, command);
    let mut values: Vec<Values> = Vec::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut table = None;
    let mut detail: Option<(&'static str, String)> = None;
    let raw = report.verdict.as_str();

    let (verdict, tone, says) = match &report.outcome {
        LogicOutcome::Prop(r) => {
            let case = |label| r.witness_or_counterexample.as_ref().map(|m| named(label, m));
            table = truth_table(op, r);
            match (op, raw) {
                ("sat", "SAT") => {
                    values.extend(case("example"));
                    ("possible", Holds, "There is a case where all of it holds.")
                }
                ("sat", "UNSAT") => ("impossible", Fails, "No case makes it true: it contradicts itself."),
                ("tautology", "PROVED") => ("always_true", Holds, "It is true in every case."),
                ("tautology", "REFUTED") => {
                    values.extend(case("counterexample"));
                    ("not_always", Fails, "It is not always true: there is a case where it is false.")
                }
                ("equivalent", "EQUIVALENT") => ("equivalent", Holds, "Both say the same in every case."),
                ("equivalent", "NOT_EQUIVALENT") => {
                    values.extend(case("counterexample"));
                    ("not_equivalent", Fails, "They are not the same: there is a case where they differ.")
                }
                ("entails", v) if v.starts_with("VALID") => ("follows", Holds, "The conclusion follows from the premises."),
                ("entails", v) if v.starts_with("INVALID") => {
                    values.extend(case("counterexample"));
                    ("does_not_follow", Fails, "The conclusion does not follow: there is a case where the premises hold and it doesn't.")
                }
                ("entails", "VACUOUS_EXPLOSION") => {
                    ("premises_contradict", Fails, "The premises contradict each other, so they prove nothing.")
                }
                _ => UNDECIDED,
            }
        }
        LogicOutcome::Csp(r) => {
            values.extend(r.first_solution.as_ref().map(|s| named("solution", s)));
            table = solutions(&r.all_solutions_preview, r.solutions_found);
            match raw {
                "UNIQUE_SOLUTION" => ("one_solution", Holds, "There is exactly one solution."),
                "UNSAT" => ("no_solution", Fails, "No assignment meets every condition."),
                v if v.starts_with("SAT") => ("a_solution", Holds, "This is one solution. There can be others."),
                _ => UNDECIDED,
            }
        }
        LogicOutcome::Datalog(r) => {
            steps.extend(r.proof_trace.iter().take(40).map(|s| Step { text: s.fact.clone(), from: s.from_facts.clone() }));
            if r.is_proved {
                values.push(in_order("found", &r.matches));
                ("derived", Holds, "The facts and rules give it.")
            } else if raw.starts_with("UNKNOWN") {
                UNDECIDED
            } else {
                ("not_derived", Unknown, "These facts and rules don't give it. That doesn't make it false.")
            }
        }
        LogicOutcome::Graph(r) => {
            let route = !command["start"].is_null();
            if let (true, Some(path), Some(length)) = (route, &r.shortest_path, r.shortest_distance) {
                values.push(in_order("path", path));
                values.push(Values { label: "length", items: vec![("".into(), length.to_string())] });
                ("shortest_path", Holds, "This is the shortest route.")
            } else if route {
                ("no_path", Fails, "There is no route between them.")
            } else if let Some(cycle) = &r.cycle_detected {
                values.push(in_order("cycle", cycle));
                ("cycle", Fails, "It goes round in a circle, so there is no valid order.")
            } else if let Some(order) = &r.topological_order {
                values.push(in_order("order", order));
                ("no_cycles", Holds, "There are no cycles, and this order respects every link.")
            } else {
                return Err("Without a direction there is only a route to look for. Give 'start' and 'end'.".into());
            }
        }
        LogicOutcome::Theory(r) => {
            let mut goals = r.steps.iter();
            for field in fields.iter_mut().filter(|f| matches!(f.label, "lemma" | "theorem")) {
                field.tone = goals.next().map(|s| match s.status.as_str() {
                    "PROVED" => Holds,
                    "REFUTED" => Fails,
                    _ => Unknown,
                });
            }
            if let Some(failed) = r.steps.iter().find(|s| s.counterexample.is_some()) {
                values.extend(failed.counterexample.as_ref().map(|m| named("counterexample", m)));
                detail = Some(("fails_first", format!("{}: {}", failed.id, failed.statement)));
            }
            match raw {
                "THEORY_VERIFIED" if r.total_goals == 0 => ("axioms_agree", Holds, "The axioms don't contradict each other."),
                "THEORY_VERIFIED" => ("all_follow", Holds, "Every lemma and theorem follows from the axioms."),
                "THEOREM_REFUTED" => ("some_fail", Fails, "At least one doesn't follow from the axioms."),
                "INCONSISTENT_AXIOMS" => {
                    detail = Some(("clash", r.minimal_unsat_core.join(", ")));
                    ("axioms_contradict", Fails, "The axioms contradict each other.")
                }
                _ => UNDECIDED,
            }
        }
        LogicOutcome::Hoare(r) => {
            if let Some(case) = &r.counterexample {
                values.push(named("inputs", &case.inputs));
                if let Some(v) = case.return_value {
                    values.push(Values { label: "returns", items: vec![("result".into(), v.to_string())] });
                }
                steps.extend(case.trace.iter().take(40).map(|s| Step { text: s.clone(), from: Vec::new() }));
                detail = Some(("broken", case.violated_contract.clone()));
            } else {
                detail = Some(("tried", format!("{} / {}", r.states_checked, r.total_domain_size)));
                values.push(ranges(&command["inputs"]));
            }
            match raw {
                "VERIFIED" => ("holds_in_range", Holds, "It holds for every input in the range."),
                "BUG_FOUND" => ("breaks", Fails, "It fails for these inputs."),
                // With a range that was only sampled, an input that nobody tried can still be allowed.
                "VACUOUS_PRECONDITION" if r.exhaustive => ("no_inputs", Fails, "No input meets the conditions, so nothing was tried."),
                _ => ("unknown", Unknown, "Not decided: the range is too large to try it all."),
            }
        }
    };

    let mut result = json!({"ok": true, "kind": "logic", "verdict": verdict, "means": says, "notes": [NOTE]});
    if let Some((key, text)) = &detail {
        result[*key] = json!(text);
    }
    for v in &values {
        result[v.label] = match v.label {
            "path" | "cycle" | "order" | "found" => v.items.iter().map(|(_, x)| x.clone()).collect(),
            _ if v.items.len() == 1 && v.items[0].0.is_empty() => json!(v.items[0].1),
            _ => v.items.iter().map(|(k, x)| (k.clone(), json!(x))).collect::<Map<String, Value>>().into(),
        };
    }
    if let LogicOutcome::Datalog(r) = &report.outcome {
        if let Some((_, names)) = r.summary.split_once("No fact or rule gives: ") {
            result["check_the_names"] = json!(names);
        }
    }
    if !steps.is_empty() {
        let line = |s: &Step| if s.from.is_empty() { s.text.clone() } else { format!("{}, from {}", s.text, s.from.join(" and ")) };
        result["steps"] = steps.iter().take(12).map(line).collect();
    }
    let view = View { pack: "logic", verdict, says, detail, tone, fields, values, steps, table, warnings: Vec::new(), media: Vec::new(), sha256: report.proof_sha256 };
    Ok(Answer { result, view })
}

fn truth_table(op: &str, r: &cgrm_logic::prop::PropResult) -> Option<Table> {
    let first = r.truth_table_preview.first()?;
    let two_sides = first.lhs.is_some();
    let mut head: Vec<String> = first.assignment.keys().cloned().collect();
    head.extend(match op {
        "entails" => vec!["premises".to_string(), "conclusion".into()],
        "equivalent" => vec!["first".to_string(), "second".into()],
        _ => vec!["formula".to_string()],
    });
    let rows = r.truth_table_preview.iter().map(|row| {
        let sides = if two_sides { vec![row.lhs, row.rhs] } else { vec![Some(row.result)] };
        row.assignment.values().copied().chain(sides.into_iter().flatten()).map(|b| b.to_string()).collect()
    });
    Some(Table { label: "truth_table", head, rows: rows.collect(), total: r.total_rows.unwrap_or(r.truth_table_preview.len()) })
}

fn solutions(found: &[BTreeMap<String, i64>], total: usize) -> Option<Table> {
    let first = found.first().filter(|_| found.len() > 1)?;
    let rows = found.iter().map(|s| s.values().map(i64::to_string).collect()).collect();
    Some(Table { label: "solutions", head: first.keys().cloned().collect(), rows, total })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: Value) -> Answer {
        LogicPack.run(&command).unwrap_or_else(|e| panic!("{command}: {}", e.error))
    }

    fn verdict(command: Value) -> (&'static str, Tone) {
        let view = run(command).view;
        (view.verdict, view.tone)
    }

    #[test]
    fn every_example_of_the_guide_runs() {
        let mut ops: Vec<_> = FORMS.iter().map(|f| f.op).collect();
        ops.dedup();
        assert_eq!(ops, OPS);
        let expected = [
            "follows", "possible", "always_true", "equivalent", "one_solution", "derived", "shortest_path", "no_cycles", "all_follow",
            "holds_in_range",
        ];
        for (form, expected) in FORMS.iter().zip(expected) {
            let answer = run(serde_json::from_str(form.usage).unwrap());
            assert_eq!(answer.view.verdict, expected, "{}", form.op);
            assert!(answer.result.to_string().len() < 900, "{}", answer.result);
        }
    }

    #[test]
    fn a_some_is_told_of_one_thing() {
        let asked = "Some cats are black. Every cat purrs. Does it follow that some black things purr?";
        assert!(LogicPack.guide(asked).contains(ONE_OF_THEM) && !LogicPack.guide("Does it follow that it rained?").contains(ONE_OF_THEM));
        let doubt = |command: Value, question: &str| LogicPack.doubt(&command, &run(command.clone()).result, question).map(|d| d.key);
        let right = json!({"op":"entails","premises":["cat","black","cat -> purrs"],"conclusion":"purrs && black"});
        assert_eq!(verdict(right.clone()).0, "follows");
        assert_eq!(doubt(right, asked), None);
        assert_eq!(doubt(json!({"op":"entails","premises":["all_cats -> purr","some_cats -> black"],"conclusion":"some_black -> purr"}), asked), Some("doubt_some"));
        let two = json!({"op":"entails","premises":["cat","black","black","coal"],"conclusion":"cat && coal"});
        assert_eq!(doubt(two, "Some cats are black. Some black things are coal. Does it follow that some cats are coal?"), Some("doubt_some"));
    }

    #[test]
    fn a_verdict_means_one_thing() {
        assert_eq!(verdict(json!({"op":"entails","premises":["rain -> wet","wet"],"conclusion":"rain"})), ("does_not_follow", Tone::Fails));
        assert_eq!(verdict(json!({"op":"entails","premises":["a","!a"],"conclusion":"b"})), ("premises_contradict", Tone::Fails));
        assert_eq!(verdict(json!({"op":"sat","formula":"a && !a"})), ("impossible", Tone::Fails));
        assert_eq!(verdict(json!({"op":"csp","variables":{"A":[1,2]},"constraints":["A > 5"]})), ("no_solution", Tone::Fails));
        let unknown = json!({"op":"deduce","facts":["p(a)"],"rules":["q(X) :- p(X)"],"query":"q(b)"});
        assert_eq!(verdict(unknown), ("not_derived", Tone::Unknown));
        let too_much = json!({"op":"deduce","facts":(0..40).map(|i| format!("p(a{i})")).collect::<Vec<_>>(),
            "rules":["q(X, Y, Z, W) :- p(X), p(Y), p(Z), p(W)"],"query":"r(a1)"});
        assert_eq!(verdict(too_much), ("unknown", Tone::Unknown));
    }

    #[test]
    fn a_program_shows_the_range_that_was_tried() {
        let view = run(serde_json::from_str(FORMS.last().unwrap().usage).unwrap()).view;
        assert_eq!((view.values[0].label, view.values[0].items[0].1.as_str()), ("range", "1 … 20"));
    }

    #[test]
    fn a_misspelt_relation_is_named() {
        let with = |rule: &str| json!({"op":"deduce","facts":["parent(ana, luis)"],"rules":[rule],"query":"older(ana, luis)"});
        let slip = LogicPack.run(&with("older(X, Y) :- parnet(X, Y)")).unwrap_err();
        assert!(slip.error.contains("Did you mean 'parent'"), "{}", slip.error);
        let unknown = run(with("older(X, Y) :- mother(X, Y)")).result;
        assert!(unknown["check_the_names"].as_str().unwrap().contains("mother"), "{unknown}");
    }

    #[test]
    fn a_route_is_answered_even_if_the_map_has_circles() {
        let round = json!([["A","B"],["B","A"],["B","C"]]);
        assert_eq!(verdict(json!({"op":"graph","edges":round,"start":"A","end":"C"})).0, "shortest_path");
        assert_eq!(verdict(json!({"op":"graph","edges":round,"start":"C","end":"A"})).0, "no_path");
        assert_eq!(verdict(json!({"op":"graph","edges":round})).0, "cycle");
        assert!(LogicPack.run(&json!({"op":"graph","edges":round,"start":"A"})).is_err());
    }

    #[test]
    fn a_wrong_field_is_refused_with_the_right_form() {
        for command in [
            json!({"op":"csp","variables":{"A":[1,2]},"constraint":["A == 2"]}),
            json!({"op":"graph","edges":[{"from":"A","to":"B","cost":3}]}),
            json!({"op":"entails","premises":["a"]}),
        ] {
            let refusal = LogicPack.run(&command).expect_err("refused");
            assert!(refusal.usage.is_some(), "{}", refusal.error);
        }
    }

    #[test]
    fn the_sheet_can_change_each_part() {
        let command = json!({"op":"theory","axioms":["a -> b"],"theorems":["!b -> !a","b -> a"]});
        let view = run(command.clone()).view;
        assert_eq!((view.verdict, view.fields.len()), ("some_fail", 3));
        assert_eq!(view.fields.iter().map(|f| f.tone).collect::<Vec<_>>(), [None, Some(Tone::Holds), Some(Tone::Fails)]);
        for field in &view.fields {
            assert_eq!(command.pointer(&field.path).unwrap(), &json!(field.value));
        }
    }

    #[test]
    fn what_small_models_write_is_understood() {
        assert_eq!(verdict(json!({"op":"csp","variables":{"A":["1","2"],"B":["1"]},"all_different":[["A","B"]]})).0, "one_solution");
        assert_eq!(verdict(json!({"op":"graph","edges":[[1,2,"4"],[2,3,1]],"start":1,"end":3})).0, "shortest_path");
        assert_eq!(verdict(json!({"op":"hoare","inputs":{"x":["0","9"]},"program":"return x;","ensures":["result >= 0"]})).0, "holds_in_range");
        let or = json!({"op":"deduce","facts":["mother(ana, luis)","father(luis, eva)"],
            "rules":["parent(X, Y) :- mother(X, Y) || father(X, Y)","grandparent(X, Z) :- parent(X, Y), parent(Y, Z)"],"query":"grandparent(ana, eva)"});
        assert_eq!(verdict(or).0, "derived");
        let turned = LogicPack.run(&json!({"op":"csp","variables":{"A":["Ana","Luis"]}})).unwrap_err();
        assert!(turned.error.contains("each person or thing a variable"), "{}", turned.error);
        let circle = LogicPack.run(&json!({"op":"graph","edges":[["a","b"],["b","a"]],"start":"a","end":"a"})).unwrap_err();
        assert!(circle.error.contains("leave both out"), "{}", circle.error);
    }

    #[test]
    fn a_question_gets_only_the_operations_that_it_needs() {
        let guide = LogicPack.guide("It rained, so the street is wet. Is that argument valid?");
        assert!(guide.contains("entails") && !guide.contains("hoare") && guide.len() < 700, "{guide}");
        assert!(LogicPack.matches("¿Cuál es el camino más corto de A a C?"));
        for other in ["What is entropy?", "Compute the period of a 1.45 m pendulum", "Dibuja el sistema solar", "Find the equivalent resistance", "A circular orbit"] {
            assert!(!LogicPack.matches(other), "{other}");
        }
    }

    #[test]
    fn deep_formulas_do_not_close_the_app() {
        use crate::backpack::PackModule;
        use crate::coprocessor::{Coprocessor, TurnContext};
        let module = PackModule(std::sync::Arc::new(LogicPack));
        let deep = format!("{}A{} > 0", "(".repeat(8000), ")".repeat(8000));
        let mut ctx = TurnContext::new();
        let r = module.execute_cmd(&mut ctx, &json!({"op":"csp","variables":{"A":[1]},"constraints":[deep]})).unwrap();
        assert!(r["ok"].is_boolean());
    }
}
