//! CGRM-Sci coprocessor module wrapping `cgrm::engine::CgrmEngine`.

use cgrm::guide::{needs_data_tools, COMMANDS, DATA_COMMANDS, EXAMPLE};
use cgrm::proxy::needs_cgrm_backpack;
use serde_json::{json, Value};

use crate::backpack::Doubt;
use crate::coprocessor::{Coprocessor, TurnContext};
use crate::numbers::{is_in, scan};

/// Mistakes that small models make when they write commands.
const RULES: &str = "\
Declare each quantity of the question with assert, then write one eval with its formula for each result that it asks for.\n\
- Copy numbers and units as the question gives them. CGRM converts them, so NEVER write a conversion factor such as 1000, 60 or 3600.\n\
- \"err\" only when the question gives an uncertainty. CGRM adds the uncertainty to every result, so NEVER write a formula for it.\n\
- \"unit\" only when the question gives one. Leave it out for plain numbers, counts and money.\n\
- Write the calculation even when the units do not match. CGRM refuses it with the reason.\n\
- A name has letters, digits and _, so write T_half and not t1/2. Powers are **, and ^ is the bitwise xor.";

const LISTS: &str = "- A formula takes a whole list, as in y2 = y**2. There are no loops.";

/// Small models copy examples more than they follow rules, so each one shows a rule at work.
pub const WORKED: &[(&str, &str)] = &[
    (
        "A block of 20 +/- 0.5 g takes up 8 +/- 0.1 cm^3. Find its density in kg/m^3.",
        r#"[{"op":"assert","s":"m","r":"v","o":20,"err":0.5,"unit":"g"},{"op":"assert","s":"V","r":"v","o":8,"err":0.1,"unit":"cm^3"},{"op":"eval","code":"m/V"}]"#,
    ),
    (
        "A colony of 90 cells triples every 40 min. How many cells are there after 2 h?",
        r#"[{"op":"assert","s":"N0","r":"v","o":90},{"op":"assert","s":"step","r":"v","o":40,"unit":"min"},{"op":"assert","s":"t","r":"v","o":2,"unit":"h"},{"op":"eval","code":"N0*3**(t/step)"}]"#,
    ),
];

/// For a question that another backpack answers and that may still need a calculation.
const ONLY_IF_NEEDED: &str = "Only for a calculation that the backpack above can't make. Bind each value, and then write the formula with its names:";

/// Whether the question asks for a calculation in so many words, and not only because it has a measure in it.
pub fn asks_to_calculate(prompt: &str) -> bool {
    let no_digits: String = prompt.chars().filter(|c| !c.is_ascii_digit()).collect();
    needs_cgrm_backpack(&no_digits)
}

/// A question with a measure in it, such as "47 uF at 12 V", that the engine's own list of words lets pass.
fn asks_about_a_measure(prompt: &str) -> bool {
    const UNITS: &[&str] = &[
        "V", "mV", "kV", "A", "mA", "uA", "µA", "W", "mW", "kW", "MW", "J", "kJ", "MJ", "kWh", "Wh", "cal", "kcal", "eV", "keV", "MeV", "N", "kN",
        "Pa", "kPa", "MPa", "GPa", "bar", "atm", "psi", "F", "mF", "uF", "µF", "μF", "nF", "pF", "H", "mH", "uH", "ohm", "ohms", "Ω", "kΩ", "kohm",
        "C", "°C", "ºC", "°F", "K", "g", "mg", "kg", "ug", "µg", "L", "l", "mL", "ml", "m", "mm", "cm", "km", "nm", "um", "µm", "s", "ms", "min", "h",
        "Hz", "kHz", "MHz", "GHz", "mol", "mmol", "m/s", "km/h", "m/s²", "m²", "m³", "cm²", "cm³", "m^2", "m^3", "cm^2", "cm^3", "rpm", "T", "mT",
    ];
    const ASKS: &[&str] = &["?", "how ", "find ", "what ", "convert", "estimate", "cuánt", "cuant", "halla", "determina", "convierte", "obtén", "estima"];
    let low = prompt.to_lowercase();
    if !ASKS.iter().any(|w| low.contains(w)) {
        return false;
    }
    let words: Vec<&str> = prompt.split_whitespace().map(|w| w.trim_matches(['.', ',', ';', ':', '?', '¿', '(', ')'])).collect();
    words.iter().enumerate().any(|(i, word)| {
        let unit = word.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','));
        let starts = word.starts_with(|c: char| c.is_ascii_digit());
        starts && (UNITS.contains(&unit) || (unit.is_empty() && words.get(i + 1).is_some_and(|next| UNITS.contains(next))))
    })
}

/// A list as Python writes it, `[x*x for x in T]`, as the engine does: `(T*T)`, which takes the whole list at once.
fn whole_lists(code: &str) -> String {
    let mut out = code.to_string();
    for _ in 0..4 {
        let found = out.match_indices('[').find_map(|(open, _)| {
            let close = open + out[open..].find(']')?;
            let (formula, rest) = out[open + 1..close].split_once(" for ")?;
            let (name, list) = rest.split_once(" in ")?;
            let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
            let (name, list) = (name.trim(), list.trim());
            (is_name(name) && is_name(list)).then(|| (open, close, format!("({})", rename(formula.trim(), name, list))))
        });
        let Some((open, close, formula)) = found else { break };
        out.replace_range(open..=close, &formula);
    }
    out
}

fn rename(formula: &str, from: &str, to: &str) -> String {
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    let (mut out, mut word) = (String::new(), String::new());
    for c in formula.chars().map(Some).chain([None]) {
        if let Some(c) = c.filter(|c| in_name(*c)) {
            word.push(c);
            continue;
        }
        out.push_str(if word == from { to } else { &word });
        word.clear();
        out.extend(c);
    }
    out
}

/// `mean(m), stdev(m)` as two statements.
fn split_at_commas(code: &str) -> String {
    let mut depth = 0i32;
    code.chars()
        .map(|c| {
            depth += i32::from(matches!(c, '(' | '[')) - i32::from(matches!(c, ')' | ']'));
            if c == ',' && depth == 0 { ';' } else { c }
        })
        .collect()
}

/// The two lists of the first `fit_line(a, b)`.
fn fitted(code: &str) -> Option<(&str, &str)> {
    let args = code.split_once("fit_line(")?.1.split_once(')')?.0;
    args.split_once(',').map(|(a, b)| (a.trim(), b.trim()))
}

/// `round(x**2, 3)` without the rounding, which is for the text and not for the engine.
fn without_round(code: &str) -> String {
    let mut out = code.to_string();
    while let Some(start) = out.find("round(") {
        let (mut depth, mut end, mut comma) = (0i32, None, None);
        for (i, c) in out[start + 5..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 1 => {
                    end = Some(start + 5 + i);
                    break;
                }
                ')' => depth -= 1,
                ',' if depth == 1 => comma = comma.or(Some(start + 5 + i)),
                _ => {}
            }
        }
        let Some(end) = end else { break };
        let inner = out[start + 6..comma.unwrap_or(end)].to_string();
        out.replace_range(start..=end, &format!("({inner})"));
    }
    out
}

/// What models write as the unit of a plain number.
fn is_no_unit(unit: &str) -> bool {
    const NONE: &[&str] = &[
        "", "-", "--", "none", "null", "n/a", "na", "no unit", "no units", "unit", "units", "unitless", "dimensionless", "ninguna", "ninguno", "sin unidad", "sin unidades",
        "unidad", "unidades", "adimensional",
    ];
    NONE.contains(&unit.trim().to_lowercase().as_str())
}

/// A formula that the engine refused, as it surely was meant.
fn mended(code: &str, error: &str) -> Option<String> {
    let mut better = whole_lists(code);
    // Real numbers have no bits, so here the sign can only be a power.
    if error.contains("bit_xor") {
        better = better.replace('^', "**");
    }
    // `solve('x**2 - 2', 'x', 1)`, as another program wants it.
    if error.contains("Unexpected character ''") || error.contains("Unexpected character '\"'") {
        better = better.replace(['\'', '"'], "");
    }
    if error.contains("'round'") {
        better = without_round(&better);
    }
    if error.contains("got ','") {
        better = split_at_commas(&better);
    }
    (better != code).then_some(better)
}

/// The unit of a g that is not one of an acceleration, in a question about gravity. Small models multiply by the slope
/// of a pendulum's line, where they should divide.
fn upside_down<'a>(command: &Value, result: &'a Value, question: &str) -> Option<&'a str> {
    const ABOUT: &[&str] = &["pendul", "péndul", "gravit", "graved", "free fall", "caída", "caida", "falls", "cae "];
    let (name, _) = command["code"].as_str()?.rsplit(';').next()?.split_once('=')?;
    let is_g = is_gravity(name.trim());
    let low = question.to_lowercase();
    let unit = result["unit"].as_str()?;
    (is_g && unit != "m/s^2" && ABOUT.iter().any(|w| low.contains(w))).then_some(unit)
}

/// Whether a question with a wave in it is about sound and not about light.
fn about_sound(question: &str) -> bool {
    const SOUND: &[&str] = &["sound", "sonido", "suena", "nota", "note", "tone", "tono", "organ", "órgano", "flute", "flauta", "guitar", "whistle", "silbato", "acústic", "acoustic"];
    const LIGHT: &[&str] = &["light", "luz", "radio", "laser", "láser", "photon", "fotón", "x-ray", "rayos x", "electromagn", "antenna", "antena"];
    let low = question.to_lowercase();
    SOUND.iter().any(|w| low.contains(w)) && !LIGHT.iter().any(|w| low.contains(w))
}

/// Whether a list of data was written by the model. Asked for a curve, Coder 7B made up 13 points and fitted a line to
/// them. An even list, such as 0, 1, 2, 3, is only where to look.
fn made_up(command: &Value, question: &str) -> bool {
    let Some(values) = command["o"].as_array().filter(|o| o.len() > 2) else { return false };
    let values: Vec<f64> = values.iter().filter_map(Value::as_f64).collect();
    let even = values.windows(3).all(|w| (w[2] - 2.0 * w[1] + w[0]).abs() <= 1e-6 * (w[2] - w[0]).abs());
    let known = scan(question);
    let new = values.iter().filter(|v| !is_in(&known, **v, command["unit"].as_str())).count();
    !even && new * 2 > values.len()
}

/// What to say of a formula with a conversion factor that the question doesn't have.
pub fn by_hand(code: &str, question: &str) -> Option<String> {
    const FACTORS: &[&str] = &["1000", "3600", "60", "1000.0", "3600.0", "60.0", "1e3", "1e6", "1000000", "0.001"];
    let factor = code
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
        .find(|n| FACTORS.contains(n) && !question.contains(*n))?;
    Some(format!("The formula has {factor}, which I didn't give. CGRM converts every unit by itself, so a conversion factor makes the result wrong: write the formula without it."))
}

/// The names that a model gives to the gravity of a question, and not to its margin: g, g_calc, g_0_exp, gravity.
fn is_gravity(name: &str) -> bool {
    let margin = ["err", "unc", "inc", "sig", "delta", "std"].iter().any(|w| name.contains(w));
    matches!(name, "g" | "gravity" | "gravedad") || (name.starts_with("g_") && !margin)
}

/// A g that the line of its own data contradicts, with the law that says so. The law holds on any planet, so the data
/// say which g is theirs. A copied or misremembered formula has the right unit and the wrong constant, and nobody else
/// would tell.
fn off_the_line(results: &[Value], question: &str) -> Option<(String, f64, bool)> {
    const FALLS: &[&str] = &["free fall", "caída libre", "caida libre", "falls", "dropped", "cae ", "dejo caer", "se suelta", "se deja caer"];
    // A body that swings whole has another law, and so does one that slides or meets the air.
    const OTHER: &[&str] = &[
        "físico", "fisico", "physical", "compound", "rod", "bar", "varilla", "barra", "regla", "ruler", "disco", "disk", "hoop", "aro", "torsion", "torsión", "incline", "inclined", "inclinado",
        "ramp", "rampa", "air", "aire", "drag", "parachute", "paracaídas", "thrown", "lanzada", "lanzado",
    ];
    let low = question.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !(c.is_alphanumeric() || c == '.')).filter(|w| !w.is_empty()).collect();
    let pendulum = low.contains("pendul") || low.contains("péndul");
    if !(pendulum || FALLS.iter().any(|w| low.contains(w))) || words.iter().any(|w| OTHER.contains(w)) {
        return None;
    }
    let size = |q: &Value, unit: &str| q["value"].as_f64().filter(|v| q["unit"] == unit && *v > 0.0);
    let bound = |r: &Value| r["bound_vars"].as_object().cloned().unwrap_or_default();
    let (name, g) = bound(results.last()?).iter().find_map(|(k, q)| Some((k.clone(), size(q, "m/s^2")?)).filter(|_| is_gravity(k)))?;
    // g times this is a number that only the law says.
    let (times, straight) = results.iter().rev().filter(|r| r["ok"] == true).find_map(|r| {
        bound(r).iter().filter(|(k, _)| k.ends_with("_slope")).find_map(|(_, q)| {
            let over = size(q, "m/s^2").map(|v| (1.0 / v, true));
            size(q, "s^2/m").map(|v| (v, false)).or(over)
        })
    })?;
    let near = |got: f64, law: f64| (got / law - 1.0).abs() < 0.16;
    let fits = if pendulum {
        // One swing, or the time of several that the question counts.
        const COUNTS: &[(&str, f64)] = &[("five", 5.0), ("cinco", 5.0), ("ten", 10.0), ("diez", 10.0), ("twenty", 20.0), ("veinte", 20.0), ("thirty", 30.0), ("treinta", 30.0), ("fifty", 50.0), ("cincuenta", 50.0)];
        let count = |w: &&str| COUNTS.iter().find(|(name, _)| name == w).map(|(_, n)| *n).or_else(|| w.parse::<u32>().ok().filter(|n| *n >= 5).map(f64::from));
        std::iter::once(1.0).chain(words.iter().filter_map(count)).any(|n| near(g * times, 4.0 * std::f64::consts::PI.powi(2) * n * n))
    } else {
        // The height against the time squared, or the speed against the time
        near(g * times, 2.0) || (straight && near(g * times, 1.0))
    };
    (!fits).then_some((name, g, pendulum))
}

/// A measured g that no data of the Earth would give.
fn far_from_the_earth(results: &[Value], question: &str) -> Option<(String, f64)> {
    const ELSEWHERE: &[&str] = &["moon", "luna", "mars", "marte", "planet", "júpiter", "jupiter", "venus", "asteroid", "station", "estación", "altitude", "altura de", "invent", "made-up", "made up", "air", "aire", "ramp", "rampa", "incline", "inclin"];
    let low = question.to_lowercase();
    let fitted = results.iter().any(|r| r["kind"] == "fit");
    let asked = low.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "g" | "gravity" | "gravedad"));
    if !fitted || !asked || low.split(|c: char| !(c.is_alphanumeric() || c == '-')).any(|w| ELSEWHERE.iter().any(|e| w.starts_with(e))) {
        return None;
    }
    let last = results.last()?["bound_vars"].as_object()?;
    last.iter().find_map(|(k, q)| {
        let g = q["value"].as_f64().filter(|g| q["unit"] == "m/s^2" && is_gravity(k) && !(7.8..=11.8).contains(g))?;
        Some((k.clone(), g))
    })
}

pub struct CgrmSciModule;

impl CgrmSciModule {
    /// One line for a question that belongs to another backpack.
    pub fn brief() -> String {
        format!("{ONLY_IF_NEEDED} {EXAMPLE}")
    }
}

impl Coprocessor for CgrmSciModule {
    fn id(&self) -> &'static str {
        "sci"
    }

    fn display_name(&self) -> &'static str {
        "CGRM-Sci"
    }

    fn ops(&self) -> &'static [&'static str] {
        &["assert", "eval", "query", "state"]
    }

    fn matches_prompt(&self, prompt: &str) -> bool {
        needs_cgrm_backpack(prompt) || asks_about_a_measure(prompt)
    }

    /// The engine's own words, so a function that it adds is known here without a change.
    fn system_spec(&self, prompt: &str) -> String {
        if needs_data_tools(prompt) {
            format!("{COMMANDS}\n{DATA_COMMANDS}\n{RULES}\n{LISTS}")
        } else {
            format!("{COMMANDS}\n{RULES}")
        }
    }

    /// "distance/time*1000/3600", when the engine has converted the units already, or a g that isn't an acceleration.
    fn doubt(&self, command: &Value, results: &[Value], question: &str) -> Option<Doubt> {
        let result = results.last()?;
        if command["op"] == "assert" && made_up(command, question) {
            let name = command["s"].as_str().unwrap_or("this list");
            let text = format!("The values of {name} are not in my question. Don't make up data, and don't work it out by yourself: CGRM calculates a list from another with a formula in eval. A curve needs no data, only a figure with curve(formula, x, from, to).");
            return Some(Doubt { key: "doubt_data", text });
        }
        if let Some(unit) = upside_down(command, result, question) {
            let text = format!("g is an acceleration, in m/s^2, and this formula gives {unit}, so it is not right. The slope of fit_line(x, y) is y over x: write the law as y = (...)*x with that y and that x, solve what multiplies x for g, and use that formula.");
            return Some(Doubt { key: "doubt_gravity", text });
        }
        if let Some((name, g, pendulum)) = off_the_line(results, question) {
            let (key, law) = if pendulum { ("doubt_pendulum", "the law of a pendulum, T = 2*pi*sqrt(L/g)") } else { ("doubt_fall", "the law of a fall from rest, h = g*t**2/2") };
            let text = format!("{name} = {g:.3} m/s^2 doesn't agree with the slope of this line and {law}. The formulas of the examples belong to other laws. Solve this law for g, with all its constants, and use that formula.");
            return Some(Doubt { key, text });
        }
        // Osmium, the densest thing that there is, has 22 590.
        let dense = result["value"].as_f64().filter(|v| result["unit"] == "kg/m^3" && *v > 23_000.0 && results.iter().any(|r| r["kind"] == "fit"));
        if let Some(v) = dense {
            let text = format!("A density of {v:.0} kg/m^3 is more than any material has. The law lacks a number, such as the 4/3*pi of a ball: write it again as a book has it.");
            return Some(Doubt { key: "doubt_far_density", text });
        }
        if let Some((name, g)) = far_from_the_earth(results, question) {
            let text = format!("{name} = {g:.3} m/s^2, and on the Earth it is near 9.8. A law with another constant gives that: write the law again as a book has it.");
            return Some(Doubt { key: "doubt_far_g", text });
        }
        if command["code"].as_str().is_some_and(|c| c.contains("c_0")) && about_sound(question) {
            let text = "c_0 is the speed of light, and this question is about sound. In air at 20 °C sound goes at 343 m/s: declare that speed and use it.".to_string();
            return Some(Doubt { key: "doubt_light", text });
        }
        let code = command["code"].as_str().filter(|_| result["unit"].is_string() || result["kind"] == "fit")?;
        let text = by_hand(code, question)?;
        Some(Doubt { key: "doubt_factor", text })
    }

    fn execute_cmd(&self, ctx: &mut TurnContext, cmd: &Value) -> Option<Value> {
        let op = cmd.get("op").and_then(|v| v.as_str())?;
        if !self.ops().contains(&op) {
            return None;
        }
        let mut cmd = std::borrow::Cow::Borrowed(cmd);
        if cmd["unit"].as_str().is_some_and(is_no_unit) {
            cmd.to_mut().as_object_mut()?.remove("unit");
        }
        // The unit to show the result in is of Lab, and the engine refuses what it doesn't know.
        let shown = if cmd["in"].is_null() { None } else { cmd.to_mut().as_object_mut()?.remove("in") };
        let mut res = ctx.engine.execute_json(&cmd.to_string());
        // One slip can hide another.
        for _ in 0..3 {
            let better = match (res["ok"] == false, cmd["code"].as_str(), res["error"].as_str()) {
                (true, Some(code), Some(error)) => mended(code, error),
                _ => None,
            };
            let Some(code) = better else { break };
            cmd.to_mut()["code"] = json!(code);
            res = ctx.engine.execute_json(&cmd.to_string());
            if res["ok"] == true {
                // The sheet shows and repeats what was calculated, not what was refused.
                res["written"] = json!(code);
            }
        }
        // A fit takes the list without uncertainty as x, and the model may have them the other way round.
        if let (Some(true), Some((a, b))) = (res["error"].as_str().map(|e| e.contains("the x values have err")), cmd["code"].as_str().and_then(fitted)) {
            let exact = ctx.commands.iter().rev().find(|c| c["op"] == "assert" && c["s"] == b).is_some_and(|c| c["err"].is_null());
            res["hint"] = json!(if exact {
                format!("The exact list goes first: write fit_line({b}, {a}). Its slope is then how much {a} changes with {b}, so solve the law again for it.")
            } else {
                "Only one of the lists has the +/- of my question: the one in the same unit. Declare the other one again without err, and put it first in fit_line.".to_string()
            });
        }
        // Small models calculate the uncertainty by hand from a name that the fit doesn't have.
        if res["ok"] == false && res["error"].as_str().is_some_and(|e| e.contains("_err") && e.contains("is not defined")) {
            res["hint"] = json!("CGRM adds the uncertainty to every result by itself, and to what you calculate with it: leave this command out, and what uses its name.");
        }
        // The guide lists g_0, so models give that name to the g that they calculate, and then leave it out.
        if res["ok"] == false && res["error"].as_str().is_some_and(|e| e.contains("built-in constant and is read-only")) {
            res["hint"] = json!("That name is a constant of CGRM. Give your result another one, such as g, in this eval and in every command that uses it.");
        }
        // The engine names the bitwise operation, and a model that meant a power doesn't see why.
        if res["ok"] == false && cmd["code"].as_str().is_some_and(|c| c.contains('^')) {
            res["hint"] = json!("A power is **, as in d**2. Here ^ is the bitwise xor.");
        }
        if let Some(unit) = shown.as_ref().and_then(Value::as_str).filter(|_| op == "eval" && res["ok"] == true) {
            shown_in(&mut res, unit);
        }
        if res["ok"].as_bool().unwrap_or(false) {
            // What a figure needs to repeat the calculation.
            if matches!(op, "assert" | "eval") {
                ctx.commands.push(cmd.clone().into_owned());
            }
            if op == "assert" {
                if let (Some(s), Some(val)) = (
                    cmd.get("s").and_then(|v| v.as_str()),
                    res.get("value").and_then(|v| v.as_f64()),
                ) {
                    ctx.scalars.insert(s.to_string(), val);
                }
            } else if op == "eval" {
                if let Some(val) = res.get("value").and_then(|v| v.as_f64()) {
                    ctx.scalars.insert("ans".into(), val);
                }
                if let Some(obj) = res.get("bound_vars").and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        if let Some(f) = v
                            .as_f64()
                            .or_else(|| v.get("value").and_then(|x| x.as_f64()))
                        {
                            ctx.scalars.insert(k.clone(), f);
                        }
                    }
                }
            }
        }
        Some(res)
    }
}

/// A result in the unit of the person: a level that falls 0.5 cm/min, and not 0.0000833 m/s. One that measures something
/// else stays as it is.
fn shown_in(result: &mut Value, unit: &str) {
    if unit == "degC" {
        // A temperature, and not a change of one: its margin stays as it is.
        let degrees = |q: &mut Value| {
            if let (Some(v), Some("K")) = (q["value"].as_f64(), q["unit"].as_str()) {
                q["value"] = json!(v - 273.15);
                q["unit"] = json!(unit);
            }
        };
        if let Some(named) = result["bound_vars"].as_object_mut() {
            named.values_mut().for_each(degrees);
        }
        return degrees(result);
    }
    let mut apart = TurnContext::new();
    let mut ask = |c: Value| CgrmSciModule.execute_cmd(&mut apart, &c);
    ask(json!({"op": "assert", "s": "shown", "r": "v", "o": 1, "unit": unit}));
    let Some((one, own)) = ask(json!({"op": "eval", "code": "shown"})).and_then(|r| Some((r["value"].as_f64()?, r["unit"].as_str()?.to_string()))) else { return };
    let scale = |q: &mut Value| {
        if q["unit"].as_str() != Some(own.as_str()) {
            return;
        }
        for field in ["value", "err_rss", "err_max"] {
            if let Some(v) = q[field].as_f64() {
                q[field] = json!(v / one);
            }
        }
        q["unit"] = json!(unit);
    };
    if let Some(named) = result["bound_vars"].as_object_mut() {
        named.values_mut().for_each(scale);
    }
    scale(result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_can_have_the_unit_of_the_person() {
        let mut ctx = TurnContext::new();
        let mut run = |c: Value| CgrmSciModule.execute_cmd(&mut ctx, &c).unwrap();
        run(json!({"op": "assert", "s": "t", "r": "v", "o": [0, 5, 10, 15], "unit": "min"}));
        run(json!({"op": "assert", "s": "h", "r": "v", "o": [20, 17.4, 15.2, 12.4], "unit": "cm"}));
        run(json!({"op": "eval", "code": "f = fit_line(t, h)"}));
        let slope = run(json!({"op": "eval", "code": "slope = f_slope", "in": "cm/min"}));
        let named = &slope["bound_vars"]["slope"];
        assert!((named["value"].as_f64().unwrap() + 0.5).abs() < 1e-9 && named["unit"] == "cm/min" && slope["unit"] == "cm/min", "{slope}");
        assert!((named["err_rss"].as_f64().unwrap() - 0.0155).abs() < 1e-3, "{slope}");
        assert_eq!(run(json!({"op": "eval", "code": "slope", "in": "kg"}))["unit"], "m/s");
    }

    #[test]
    fn what_another_program_would_take_is_mended() {
        assert_eq!(without_round("round(solve(x**3 - 8, x, 1), 3) + round(2.5)"), "(solve(x**3 - 8, x, 1)) + (2.5)");
        assert_eq!(without_round("round(x"), "round(x");
        let module = CgrmSciModule;
        let mut ctx = TurnContext::new();
        let mut run = |c: Value| module.execute_cmd(&mut ctx, &c).unwrap();
        for (name, unit) in [("a", "-"), ("b", "none"), ("c", "unidades")] {
            assert_eq!(run(json!({"op": "assert", "s": name, "r": "v", "o": [1, 2, 3], "unit": unit}))["ok"], true, "{unit}");
        }
        assert_eq!(run(json!({"op": "assert", "s": "d", "r": "v", "o": 1, "unit": "zorks"}))["ok"], false);
        let root = run(json!({"op": "eval", "code": "round(solve('u**3 - 8', 'u', 1), 3)"}));
        assert!((root["value"].as_f64().unwrap_or(0.0) - 2.0).abs() < 1e-9, "{root}");
    }

    #[test]
    fn the_speed_of_light_is_not_the_one_of_sound() {
        let doubt = |question: &str| {
            let (command, result) = (json!({"op": "eval", "code": "c_0/f"}), json!({"ok": true, "value": 6.8e5, "unit": "m"}));
            CgrmSciModule.doubt(&command, &[result], question).map(|d| d.key)
        };
        assert_eq!(doubt("How long is the wave of a note of 440 Hz in air?"), Some("doubt_light"));
        assert_eq!(doubt("How long is the wave of a radio station of 100 MHz?"), None);
    }

    #[test]
    fn a_margin_that_is_not_exact_is_told_as_one() {
        let mut ctx = TurnContext::new();
        CgrmSciModule.execute_cmd(&mut ctx, &json!({"op": "assert", "s": "x", "r": "v", "o": 0, "err": 0.5, "unit": "m"}));
        let r = CgrmSciModule.execute_cmd(&mut ctx, &json!({"op": "eval", "code": "x**2"})).unwrap();
        assert!((r["nonlinear"]["mean"].as_f64().unwrap() - 0.25).abs() < 0.01, "{r}");
        assert_eq!(r["nonlinear"]["interval_95"].as_array().map(Vec::len), Some(2), "{r}");
        let unit = CgrmSciModule.execute_cmd(&mut ctx, &json!({"op": "assert", "s": "c", "r": "v", "o": 4186, "unit": "J/(kg K)"})).unwrap();
        assert_eq!(unit["ok"], true, "{unit}");
    }

    #[test]
    fn a_measure_in_a_question_is_enough() {
        for asks in ["Un condensador de 47 uF se carga a 12 V. ¿Cuánta energía guarda?", "What current goes through 220Ω at 5 V?"] {
            assert!(CgrmSciModule.matches_prompt(asks), "{asks}");
        }
        for not in ["What happened in 1492?", "Write a poem of 4 lines", "Give me 3 ideas for a logo"] {
            assert!(!CgrmSciModule.matches_prompt(not), "{not}");
        }
        assert!(asks_to_calculate("Compute the mass of a 3D part") && !asks_to_calculate("A 3D steel cylinder of 20 mm. What is its mass?"));
    }

    #[test]
    fn a_gravity_with_the_wrong_unit_is_doubted() {
        let asked = "Ajusta una recta a T**2 frente a L y calcula g. Es un péndulo.";
        let doubt = |code: &str, unit: &str, question: &str| CgrmSciModule.doubt(&json!({"op": "eval", "code": code}), &[json!({"ok": true, "unit": unit})], question).map(|d| d.key);
        assert_eq!(doubt("g = 4*pi**2*f_slope", "s^2/m", asked), Some("doubt_gravity"));
        assert_eq!(doubt("g = 4*pi**2/f_slope", "m/s^2", asked), None);
        assert_eq!(doubt("g = 2*m", "kg", "How many grams are two of them?"), None);
        assert_eq!(doubt("h = 4*f_slope", "s^2/m", asked), None);
        assert_eq!(doubt("g_0_calc = 4*pi**2*f_slope", "s^2/m", asked), Some("doubt_gravity"));
        assert_eq!(doubt("g_err = 2*f_slope", "s^2/m", asked), None);
    }

    #[test]
    fn data_that_the_question_does_not_have_is_doubted() {
        let doubt = |o: Value, question: &str| CgrmSciModule.doubt(&json!({"op": "assert", "s": "y", "o": o}), &[json!({"ok": true})], question).map(|d| d.key);
        let curve = "Plot y = x*exp(-x/2) for x from 0 to 12.";
        assert_eq!(doubt(json!([0, 0.5, 1.8, 3.7, 6.1]), curve), Some("doubt_data"));
        assert_eq!(doubt(json!([0, 1, 2, 3, 4, 5]), curve), None);
        assert_eq!(doubt(json!([2.1, 3.9, 6.2, 7.8]), "y = 2.1, 3.9, 6.2, 7.8 m"), None);
        assert_eq!(doubt(json!([0.021, 0.039, 0.062, 0.078]), "y = 2.1, 3.9, 6.2, 7.8 cm"), Some("doubt_data"), "converted by hand, with no unit");
        assert_eq!(doubt(json!(3.5), curve), None);
    }

    #[test]
    fn a_gravity_off_its_own_line_is_doubted() {
        let asked = "Medí una oscilación de un péndulo con siete longitudes. Ajusta una recta a T**2 frente a L y calcula g.";
        let with = |times: f64, fit: &str, formula: &str, question: &str| {
            let periods: Vec<f64> = [1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97].iter().map(|t| t * times).collect();
            let commands = [
                json!({"op": "assert", "s": "L", "r": "v", "o": [0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0], "unit": "m"}),
                json!({"op": "assert", "s": "T", "r": "v", "o": periods, "unit": "s"}),
                json!({"op": "eval", "code": fit}),
                json!({"op": "eval", "code": formula}),
            ];
            let mut ctx = TurnContext::new();
            let results: Vec<Value> = commands.iter().filter_map(|c| CgrmSciModule.execute_cmd(&mut ctx, c)).collect();
            assert!(results.iter().all(|r| r["ok"] == true), "{results:?}");
            CgrmSciModule.doubt(&commands[3], &results, question).map(|d| d.key)
        };
        let line = "t2 = T**2; f = fit_line(L, t2)";
        // What Jxue's own model wrote, from an example about a fall
        assert_eq!(with(1.0, line, "g = 2/f_slope", asked), Some("doubt_pendulum"));
        assert_eq!(with(1.0, line, "g = 4*pi/f_slope", asked), Some("doubt_pendulum"));
        assert_eq!(with(1.0, line, "g = 4*pi**2/f_slope", asked), None);
        assert_eq!(with(1.0, "f = fit_line(T**2, L)", "g_exp = 4*pi**2*f_slope", asked), None);
        assert_eq!(with(1.0, "f = fit_line(T**2, L)", "g_exp = 2*f_slope", asked), Some("doubt_pendulum"));
        // On the Moon a swing is slower, and the same law holds.
        assert_eq!(with(2.46, line, "g = 4*pi**2/f_slope", &asked.replace("péndulo", "péndulo en la Luna")), None);
        let ten = asked.replace("una oscilación", "diez oscilaciones");
        assert_eq!(with(10.0, line, "g = 4*pi**2*100/f_slope", &ten), None);
        assert_eq!(with(10.0, line, "g = 4*pi**2/f_slope", asked), Some("doubt_far_g"));
        assert_eq!(with(1.0, line, "g = 2/f_slope", &asked.replace("péndulo", "péndulo físico")), Some("doubt_far_g"));
        // The same numbers as if they were of a fall, which has another constant
        let fall = "Una bola cae desde el reposo. Ajusta una recta a T**2 frente a L y calcula g.";
        assert_eq!(with(1.0, line, "g = 2/f_slope", fall), Some("doubt_far_g"));
        assert_eq!(with(1.0, line, "g = 1/f_slope", fall), Some("doubt_fall"));
        assert_eq!(with(1.0, "f = fit_line(T**2, L)", "g = 2*f_slope", fall), Some("doubt_far_g"));
        assert_eq!(with(1.0, line, "g = 1/f_slope", &fall.replace("cae", "cae por una rampa")), None);
    }

    #[test]
    fn what_can_only_mean_one_thing_is_mended() {
        let mut ctx = TurnContext::new();
        let mut run = |c: Value| CgrmSciModule.execute_cmd(&mut ctx, &c).unwrap();
        run(json!({"op": "assert", "s": "d", "r": "v", "o": 20, "unit": "mm"}));
        run(json!({"op": "assert", "s": "L", "r": "v", "o": [0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0], "unit": "m"}));
        run(json!({"op": "assert", "s": "T", "r": "v", "o": [1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97], "unit": "s", "err": 0.01}));
        let area = run(json!({"op": "eval", "code": "pi*d^2/4"}));
        assert_eq!((area["ok"].as_bool(), area["written"].as_str()), (Some(true), Some("pi*d**2/4")), "{area}");
        let both = run(json!({"op": "eval", "code": "mean(T), stdev(T)"}));
        assert_eq!((both["ok"].as_bool(), both["written"].as_str()), (Some(true), Some("mean(T); stdev(T)")), "{both}");

        // What Qwen3.5 9B wrote for the first example of the window
        assert_eq!(run(json!({"op": "eval", "code": "T2 = [x*x for x in T]"}))["written"], "T2 = (T*T)");
        assert_eq!(run(json!({"op": "eval", "code": "f = fit_line(L, T2)"}))["ok"], true);
        let swapped = run(json!({"op": "eval", "code": "h = fit_line(T2, L)"}));
        assert!(swapped["hint"].as_str().unwrap().contains("fit_line(L, T2). Its slope is then how much T2 changes with L"), "{swapped}");
        run(json!({"op": "assert", "s": "h", "r": "v", "o": [0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0], "unit": "m", "err": 0.01}));
        let both = run(json!({"op": "eval", "code": "k = fit_line(h, T2)"}));
        assert!(both["hint"].as_str().unwrap().contains("Declare the other one again without err"), "{both}");
        let g = run(json!({"op": "eval", "code": "g_calc = 4*pi**2 / f_slope"}));
        assert!((g["value"].as_f64().unwrap() - 9.79).abs() < 0.1 && g["err_rss"].as_f64().unwrap() > 0.0, "{g}");
        let by_hand = run(json!({"op": "eval", "code": "g_err = (4*pi**2 / f_slope**2) * f_err"}));
        assert!(by_hand["ok"] == false && by_hand["hint"].as_str().unwrap().contains("by itself"), "{by_hand}");
        let named = run(json!({"op": "eval", "code": "g_0 = 4*pi**2 / f_slope"}));
        assert!(named["hint"].as_str().unwrap().contains("another one, such as g"), "{named}");
        assert_eq!(whole_lists("a = [max_x + x*2 for x in T] + [1, 2]"), "a = (max_x + T*2) + [1, 2]");
        assert_eq!(mended("x + 1", "Variable 'x' is not defined."), None);
    }

    #[test]
    fn the_worked_examples_give_the_right_answer() {
        for ((question, commands), (value, unit)) in WORKED.iter().zip([(2500.0, "kg/m^3"), (2430.0, "1")]) {
            let mut ctx = TurnContext::new();
            let commands: Vec<Value> = serde_json::from_str(commands).unwrap();
            let results: Vec<Value> = commands.iter().filter_map(|c| CgrmSciModule.execute_cmd(&mut ctx, c)).collect();
            assert!(results.iter().all(|r| r["ok"] == true), "{question}: {results:?}");
            let last = results.last().unwrap();
            assert!((last["value"].as_f64().unwrap() - value).abs() < 1e-6 * value, "{question}: {last}");
            assert_eq!(last["unit"].as_str().unwrap_or("1"), unit, "{question}: {last}");
        }
    }
}
