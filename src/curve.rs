//! The plot of a formula: what a question says of it, read without a model. "Plot y = x**3 - 6*x + 1 for x from -3 to 3.
//! How low does it get?" has the formula, the ends and what to look for. Small models forgot to draw it, or looked for
//! the lowest point by hand and slipped.

use crate::formulas::{has, plain, value, OF_PLOT};
use crate::law::{names_in, renamed};
use crate::table::{same_kind, unit_of};

/// What is drawn: `y = code`, with `var` between two ends.
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub name: String,
    pub code: String,
    pub var: String,
    pub from: String,
    pub to: String,
}

/// A number of the curve that a question asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Point {
    /// How high it is there.
    At(String),
    /// Where it has that height.
    Reaches(String),
    Lowest,
    Highest,
}

/// The two ends that a question gives, each a number with its unit or without it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ends {
    pub var: Option<String>,
    pub from: String,
    pub to: String,
}

/// What a plot can be against.
const QUANTITIES: &[&str] = &[
    "tiempo", "distancia", "altura", "temperatura", "presión", "presion", "volumen", "ángulo", "angulo", "frecuencia", "corriente", "intensidad", "tensión", "tension", "voltaje", "velocidad", "posición",
    "posicion", "masa", "longitud", "energía", "energia", "potencia", "fuerza", "resistencia", "radio", "profundidad", "concentración", "concentracion", "carga",
    "time", "distance", "height", "temperature", "pressure", "volume", "angle", "frequency", "current", "voltage", "speed", "velocity", "position", "mass", "length", "energy", "power", "force",
    "resistance", "radius", "depth", "concentration", "charge", "population", "población", "poblacion",
];

const AGAINST: &[&str] = &["frente a ", "frente al ", "contra ", "en función de ", "en funcion de ", "según ", "segun ", "against ", "versus ", "vs ", "vs. ", "as a function of ", "with ", "con el ", "con la "];

/// Whether a question wants the plot of a formula, and not of data: a formula, two ends, or one quantity against another.
pub fn wants(question: &str) -> bool {
    if !has(question, OF_PLOT) && !has(question, &["traza", "esboza", "sketch"]) {
        return false;
    }
    let low = question.to_lowercase();
    let quantity = |text: &str| {
        let word: String = text.trim_start_matches("the ").trim_start_matches("el ").trim_start_matches("la ").chars().take_while(|c| c.is_alphanumeric()).collect();
        word.chars().count() == 1 && !["a", "y", "o", "e", "u"].contains(&word.as_str()) || QUANTITIES.contains(&word.as_str())
    };
    let against = AGAINST.iter().any(|w| low.match_indices(w).any(|(i, _)| (i == 0 || low[..i].ends_with(' ')) && quantity(&low[i + w.len()..])));
    against || equation(question, &[]).is_some() || ends(question).is_some_and(|e| e.var.is_some() || has(question, QUANTITIES) || (question.contains('?') && has(question, &["durante", "during", "for"])))
}

/// The words and numbers of a text, with the place where each one starts. A sign goes with its number.
fn words(text: &str) -> Vec<(usize, &str)> {
    let cut = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '¿' | '?' | '¡' | '!' | ';' | ':');
    text.split(cut).filter(|w| !w.is_empty()).map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w.trim_end_matches([',', '.']))).filter(|(_, w)| !w.is_empty()).collect()
}

/// A number with the unit that follows it: "4", "4 s", "4s" or "6.37e6 m".
fn amount(words: &[(usize, &str)], at: usize) -> Option<(String, Option<String>, usize)> {
    let word = words.get(at)?.1.replace('−', "-");
    let bytes = word.as_bytes();
    let mut digits = 0;
    if matches!(bytes.first(), Some(b'-' | b'+')) {
        digits += 1;
    }
    while digits < bytes.len() && (bytes[digits].is_ascii_digit() || bytes[digits] == b'.') {
        digits += 1;
    }
    // Scientific notation (e.g. 6.37e6, 1.5E-3), without swallowing units like "eV".
    if digits > 0 && matches!(bytes.get(digits), Some(b'e' | b'E')) {
        let mut exp = digits + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            digits = exp;
            while digits < bytes.len() && bytes[digits].is_ascii_digit() {
                digits += 1;
            }
        }
    }
    let (number, stuck) = word.split_at(digits);
    let number = number.trim_start_matches('+').to_string();
    number.parse::<f64>().ok()?;
    if !stuck.is_empty() {
        return if stuck == "°" { Some((number, Some("deg".into()), at + 1)) } else { Some((number, Some(unit_of(stuck)?), at + 1)) };
    }
    let unit = words.get(at + 1).and_then(|(_, w)| match *w {
        "grados" | "degrees" | "°" | "deg" => Some("deg".to_string()),
        w => unit_of(w),
    });
    let next = at + 1 + usize::from(unit.is_some());
    Some((number, unit, next))
}

fn written(number: &str, unit: &Option<String>) -> String {
    unit.as_ref().map_or(number.to_string(), |u| format!("{number} {u}"))
}

/// The ends of the plot: "for x from -3 to 3", "para t de 0 a 15 s" or "durante 10 s".
pub fn ends(question: &str) -> Option<Ends> {
    let w = words(question);
    let low: Vec<String> = w.iter().map(|(_, w)| w.to_lowercase()).collect();
    let is = |i: usize, options: &[&str]| low.get(i).is_some_and(|w| options.contains(&w.as_str()));
    for i in 0..w.len() {
        if !is(i, &["from", "between", "de", "desde", "entre"]) {
            continue;
        }
        let Some((a, unit_a, next)) = amount(&w, i + 1) else { continue };
        // "de 3 uF y 9 V" gives two values, and not two ends.
        if !is(next, if is(i, &["between", "entre"]) { &["and", "y"] } else { &["to", "a", "hasta", "up"] }) {
            continue;
        }
        let next = next + usize::from(is(next, &["up"]));
        let Some((b, unit_b, _)) = amount(&w, next + 1) else { continue };
        if unit_a.is_some() && unit_a != unit_b {
            continue;
        }
        let var = i.checked_sub(1).map(|i| w[i].1).filter(|v| v.chars().count() <= 3 && v.chars().all(|c| c.is_alphanumeric() || c == '_') && v.starts_with(char::is_alphabetic));
        let var = var.filter(|_| i < 2 || is(i - 2, &["for", "para", "with", "con", "when", "donde", "where", "cuando", "if", "si"])).map(str::to_string);
        let unit = unit_a.or(unit_b.clone()).filter(|_| unit_b.is_some());
        return Some(Ends { var, from: if a.parse() == Ok(0.0) { "0".into() } else { written(&a, &unit) }, to: written(&b, &unit_b) });
    }
    // "for 10 s", "durante los primeros 10 s"
    for i in 0..w.len() {
        if !is(i, &["durante", "for", "during", "over", "first", "primeros", "primeras"]) {
            continue;
        }
        let skip = (i + 1..w.len()).take_while(|j| is(*j, &["the", "first", "los", "las", "primeros", "primeras", "unos", "unas", "about"])).count();
        if let Some((b, Some(unit), _)) = amount(&w, i + 1 + skip) {
            return Some(Ends { var: None, from: "0".into(), to: format!("{b} {unit}") });
        }
    }
    None
}

const FUNCTIONS: &[&str] = &["sin", "cos", "tan", "exp", "log", "ln", "sqrt", "abs", "asin", "acos", "atan", "sinh", "cosh", "tanh", "sen", "pi"];

/// The formula that a question writes itself, as its name, its variable if it says one, and its right side. With `joins`,
/// it has to have those names.
pub fn equation(question: &str, joins: &[&str]) -> Option<(String, String)> {
    let text = plain(&question.replace("sen(", "sin("));
    let c: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    (0..c.len()).filter(|i| c[*i] == '=' && c.get(i + 1) != Some(&'=')).find_map(|at| {
        let mut j = at;
        while j > 0 && c[j - 1].is_whitespace() {
            j -= 1;
        }
        // f(x) = ...
        if j > 0 && c[j - 1] == ')' {
            j = (0..j).rev().find(|k| c[*k] == '(')?;
        }
        let end = j;
        while j > 0 && word(c[j - 1]) {
            j -= 1;
        }
        let name: String = c[j..end].iter().collect();
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        let right = right_side(&c[at + 1..], joins);
        let ids = names_in(&right);
        let all: Vec<&str> = ids.iter().map(String::as_str).chain([name.as_str()]).collect();
        let fits = if joins.is_empty() { ids.iter().any(|n| n != "pi") } else { joins.iter().all(|n| all.contains(n)) };
        (fits && value(&format!("{name} = {right}")).is_none()).then_some((name, right))
    })
}

/// A formula up to where the words go on: `4*exp(-x/5)` of "4*exp(-x/5) for x from 0 to 10".
fn right_side(c: &[char], names: &[&str]) -> String {
    let (mut out, mut depth, mut i) = (String::new(), 0i32, 0);
    let operand = |s: &str| s.trim_end().ends_with(|c: char| c.is_alphanumeric() || matches!(c, ')' | '_' | '.'));
    // The last place where the brackets were closed and an operand ended
    let mut whole = 0;
    while i < c.len() {
        let ch = c[i];
        let next_digit = c.get(i + 1).is_some_and(char::is_ascii_digit);
        if ch.is_whitespace() {
            out.push(' ');
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '.' && next_digit) {
            if operand(&out) {
                break;
            }
            while i < c.len() && (c[i].is_ascii_digit() || (c[i] == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit))) {
                out.push(c[i]);
                i += 1;
            }
        } else if ch.is_alphabetic() || ch == '_' {
            let mut j = i;
            while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
                j += 1;
            }
            let name: String = c[i..j].iter().collect();
            let short = name.chars().count() == 1 || name.contains(|c: char| c.is_ascii_digit() || c == '_') || names.contains(&name.as_str()) || FUNCTIONS.contains(&name.as_str());
            // "3 x" is a product, and "5 a los 3 s" is not.
            let after_number = out.ends_with(|c: char| c.is_ascii_digit()) || (out.trim_end().ends_with(|c: char| c.is_ascii_digit()) && !["a", "y", "e", "o", "u"].contains(&name.as_str()));
            if !short || (operand(&out) && !after_number) {
                break;
            }
            if operand(&out) {
                out.truncate(out.trim_end().len());
                out.push('*');
            }
            out.push_str(&name);
            i = j;
        } else if matches!(ch, '+' | '-' | '*' | '/' | '(') {
            out.push(ch);
            depth += i32::from(ch == '(');
            i += 1;
        } else if ch == ')' && depth > 0 {
            out.push(ch);
            depth -= 1;
            i += 1;
        } else {
            break;
        }
        if depth == 0 && operand(&out) {
            whole = out.trim_end().len();
        }
    }
    out.truncate(whole);
    out.trim().to_string()
}

/// What a question asks of the curve, in the order of its words. `unit` is the one of its ends: a stone thrown at 11 m/s
/// is no place of a plot against time.
pub fn points(question: &str, var: &str, unit: Option<&str>) -> Vec<Point> {
    let w = words(question);
    let low: Vec<String> = w.iter().map(|(_, w)| w.to_lowercase()).collect();
    let is = |i: usize, options: &[&str]| low.get(i).is_some_and(|w| options.contains(&w.as_str()));
    let mut out = Vec::new();
    let mut add = |p: Point| if !out.contains(&p) { out.push(p) };
    for i in 0..w.len() {
        // "x = 3", with "at", "en" or "when" before it
        if w[i].1 == var && is(i + 1, &["="]) && i > 0 && is(i - 1, &["at", "en", "when", "cuando", "if", "si", "para", "for", "con", "with"]) {
            if let Some((n, unit, _)) = amount(&w, i + 2) {
                add(Point::At(written(&n, &unit)));
            }
        }
        if let Some(n) = w[i].1.strip_prefix(&format!("{var}=")).filter(|n| n.parse::<f64>().is_ok()) {
            add(Point::At(n.to_string()));
        }
        // "a los 4 s", "after 4 s"
        let skip = usize::from(is(i, &["a"]) && is(i + 1, &["los", "las"])) + usize::from(is(i, &["después", "despues"]) && is(i + 1, &["de"]));
        if skip > 0 || is(i, &["after", "tras", "at"]) {
            if let Some((n, Some(own), _)) = amount(&w, i + 1 + skip) {
                if unit.is_some_and(|u| same_kind(u, &own)) {
                    add(Point::At(format!("{n} {own}")));
                }
            }
        }
        let reaches = is(i, &["reach", "reaches", "reached", "alcanza", "alcance", "alcanzará", "alcanzan"])
            || (is(i, &["llega", "llegue", "llegará", "baja", "baje", "bajará", "sube", "suba", "subirá", "cae", "caiga"]) && is(i + 1, &["a", "hasta"]))
            || (is(i, &["fall", "falls", "drop", "drops", "rise", "rises", "get", "gets", "go", "goes"]) && is(i + 1, &["to"]));
        let skip = usize::from(is(i + 1, &["a", "hasta", "to", "los", "las", "the"]));
        if let Some((n, unit, _)) = amount(&w, i + 1 + skip).filter(|_| reaches) {
            add(Point::Reaches(written(&n, &unit)));
        }
        if is(i, &["minimum", "mínimo", "minimo", "mínima", "minima", "lowest", "low", "menor"]) || (is(i, &["más", "mas"]) && is(i + 1, &["bajo", "baja"])) {
            add(Point::Lowest);
        }
        let how_high = (is(i, &["qué", "que"]) && is(i + 1, &["altura"]) && is(i + 2, &["llega", "alcanza", "sube"])) || (is(i, &["cuánto", "cuanto"]) && is(i + 1, &["sube"]));
        if is(i, &["maximum", "máximo", "maximo", "máxima", "maxima", "highest", "high", "peak", "pico", "mayor"]) || (is(i, &["más", "mas"]) && is(i + 1, &["alto", "alta"])) || how_high {
            add(Point::Highest);
        }
    }
    out
}

/// Whether the place is what a question wants, and not the height: "when", "dónde".
pub fn asks_where(question: &str) -> bool {
    has(question, &["when", "where", "at what", "at which", "for what", "for which", "which", "con qué", "qué resistencia", "cuándo", "cuando", "dónde", "donde", "en qué", "en que", "para qué", "para que"]) && !has(question, &["how low", "how high", "qué altura", "que altura"])
}

/// What the model wants to know of its curve: `at(3)`, `reaches(250)`, `minimum()` or `maximum()`.
pub fn point(statement: &str) -> Option<Point> {
    let (name, rest) = statement.split_once('(')?;
    let inside = rest.trim().strip_suffix(')')?.trim();
    match name.trim() {
        "at" if !inside.is_empty() => Some(Point::At(inside.to_string())),
        "reaches" if !inside.is_empty() => Some(Point::Reaches(inside.to_string())),
        "minimum" => Some(Point::Lowest),
        "maximum" => Some(Point::Highest),
        _ => None,
    }
}

/// The curve that a model wrote as `curve(formula, variable, from, to)`.
pub fn drawn(statement: &str, name: &str) -> Option<Curve> {
    let inside = statement.trim().strip_prefix("curve(")?.strip_suffix(')')?;
    let (mut depth, mut args) = (0, vec![String::new()]);
    for c in inside.chars() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        if c == ',' && depth == 0 {
            args.push(String::new());
        } else if let Some(last) = args.last_mut() {
            last.push(c);
        }
    }
    let [code, var, from, to, ..] = args.as_slice() else { return None };
    let trim = |s: &String| s.trim().to_string();
    Some(Curve { name: name.to_string(), code: trim(code), var: trim(var), from: trim(from), to: trim(to) })
}

/// The name in a formula that nobody gave, when it is only one: that is what the curve is against.
pub fn free_name(code: &str, known: &dyn Fn(&str) -> bool) -> Option<String> {
    let mut names: Vec<String> = names_in(code).into_iter().filter(|n| !known(n)).collect();
    names.sort();
    names.dedup();
    match names.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// The unit that the far end of a plot is written with.
pub fn unit_at(end: &str) -> Option<String> {
    value(&format!("a = {end}")).and_then(|c| c.unit)
}

impl Curve {
    /// The formula with something else in the place of its variable.
    pub fn with(&self, value: &str) -> String {
        renamed(&self.code, &self.var, &format!("({value})"))
    }

    /// Where the curve has a height, from a place near it, which is a part of the far end: `solve` takes no units.
    pub fn place(&self, height: &str, part: f64) -> String {
        format!("({})*solve({} - ({height}), u_, {part:.6})", self.far(), self.with(&format!("u_*({})", self.far())))
    }

    /// Where the curve turns, which is where it is as high a little before as a little after.
    pub fn turn(&self, part: f64) -> String {
        let at = |sign: char| self.with(&format!("(u_ {sign} 1e-5)*({})", self.far()));
        format!("({})*solve({} - ({}), u_, {part:.6})", self.far(), at('+'), at('-'))
    }

    /// The end that isn't 0, to measure the other places with.
    pub fn far(&self) -> &str {
        if self.to.parse() == Ok(0.0) { &self.from } else { &self.to }
    }

    pub fn code_of_plot(&self) -> String {
        format!("curve({}, {}, {}, {}, {})", self.code, self.var, self.from, self.to, self.name)
    }
}

/// The places between the two ends where a list of heights passes one, as a part of the way.
pub fn crossings(heights: &[f64], level: f64) -> Vec<f64> {
    let n = heights.len().saturating_sub(1).max(1) as f64;
    let mut out = Vec::new();
    for (i, pair) in heights.windows(2).enumerate() {
        let (a, b) = (pair[0] - level, pair[1] - level);
        if a == 0.0 {
            out.push(i as f64 / n);
        } else if a * b < 0.0 {
            out.push((i as f64 + a / (a - b)) / n);
        }
    }
    if heights.last() == Some(&level) {
        out.push(1.0);
    }
    out
}

/// The lowest place where a curve turns up, and whether it is inside. With `up` false, the highest where it turns down.
/// With no turn, it is one of the ends.
pub fn turning(heights: &[f64], lowest: bool) -> Option<(f64, bool)> {
    let sign = if lowest { 1.0 } else { -1.0 };
    let h = |i: usize| heights[i] * sign;
    let n = heights.len();
    if n < 3 || heights.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let part = |i: usize| i as f64 / (n - 1) as f64;
    let inside = (1..n - 1).filter(|i| h(*i) <= h(i - 1) && h(*i) <= h(i + 1) && (h(*i) < h(i - 1) || h(*i) < h(i + 1))).min_by(|a, b| h(*a).total_cmp(&h(*b)));
    Some(match inside {
        Some(i) => (part(i), true),
        None => (part(if h(0) <= h(n - 1) { 0 } else { n - 1 }), false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_has_its_formula() {
        for (question, name, right) in [
            ("Plot y = 4*exp(-x/5)*cos(2*x) for x from 0 to 10. What is y at x = 3?", "y", "4*exp(-x/5)*cos(2*x)"),
            ("Plot y = x**3 - 6*x + 1 for x from -3 to 3.", "y", "x**3 - 6*x + 1"),
            ("A population follows P = 500/(1 + 24*exp(-0.6*t)), with t in years. Plot it.", "P", "500/(1 + 24*exp(-0.6*t))"),
            ("Dibuja y = sin(x) + sin(1.2*x) para x de 0 a 60.", "y", "sin(x) + sin(1.2*x)"),
            ("Dibuja f(x) = 3 sen(2x) y di su máximo.", "f", "3*sin(2*x)"),
            ("Plot y = x² - 2x.", "y", "x**2 - 2*x"),
        ] {
            assert_eq!(equation(question, &[]), Some((name.to_string(), right.to_string())), "{question}");
            assert!(wants(question), "{question}");
        }
        for none in ["v0 = 14 m/s and d = 0.6 m.", "n = 1, 2, 3 and q = 5.2, 8.9 N", "Plot it with d = 3 cm."] {
            assert_eq!(equation(none, &[]), None, "{none}");
        }
        let law = equation("An invented law says q = a*n**3 + b. My data: n = 1, 2, 3 and q = 5, 9, 19.", &["n", "q"]);
        assert_eq!(law, Some(("q".into(), "a*n**3 + b".into())));
    }

    #[test]
    fn a_question_has_its_ends() {
        let of = |q: &str| ends(q).map(|e| (e.var.unwrap_or_default(), e.from, e.to));
        let some = |a: &str, b: &str, c: &str| Some((a.to_string(), b.to_string(), c.to_string()));
        assert_eq!(of("for x from -3 to 3."), some("x", "-3", "3"));
        assert_eq!(of("para t de 0 a 15 s"), some("t", "0", "15 s"));
        assert_eq!(of("Plot it for t from 0 to 15. When?"), some("t", "0", "15"));
        assert_eq!(of("Dibuja su tensión durante 10 s. ¿Cuánto queda?"), some("", "0", "10 s"));
        assert_eq!(of("Plot its speed for the first 20 seconds"), some("", "0", "20 s"));
        assert_eq!(of("entre 2 y 8 cm"), some("", "2 cm", "8 cm"));
        assert_eq!(of("Un barco de 3 palos"), None);
        assert_eq!(of("Dibuja la tensión de un condensador de 3 uF y 9 V durante 20 ms."), some("", "0", "20 ms"));
        assert_eq!(of("dibuja la velocidad de escape desde 6.37e6 m hasta 3.0e7 m."), some("", "6.37e6 m", "3.0e7 m"));
        assert_eq!(of("for t from 1.5e-3 to 4.5e-3 s"), some("t", "1.5e-3 s", "4.5e-3 s"));
        assert_eq!(of("from 2.0eV to 5.0eV"), some("", "2.0 eV", "5.0 eV"));
    }

    #[test]
    fn what_a_question_asks_of_a_curve() {
        use Point::*;
        for (question, var, wants) in [
            ("What is y at x = 3?", "x", vec![At("3".into())]),
            ("¿Cuánto queda a los 4 s?", "t", vec![At("4 s".into())]),
            ("When does it reach 250?", "t", vec![Reaches("250".into())]),
            ("¿Cuándo baja a 2 V?", "t", vec![Reaches("2 V".into())]),
            ("How low does it get at its local minimum?", "x", vec![Lowest]),
            ("Dibuja su altura y di a qué altura llega, sin aire.", "x", vec![Highest]),
            ("Plot it for x from 0 to 10.", "x", vec![]),
            ("A stone goes up at 11 m/s. Plot its height for 2 s. How high does it get?", "t", vec![Highest]),
            ("A cup of tea at 88 °C. How hot is it after 30 minutes?", "t", vec![At("30 min".into())]),
        ] {
            assert_eq!(points(question, var, Some("s")), wants, "{question}");
        }
    }

    #[test]
    fn a_drawing_is_no_plot() {
        assert!(wants("Una pelota sale a 14 m/s. Dibuja su altura frente a la distancia hasta que cae."));
        assert!(wants("Un condensador de 220 uF se descarga por 15 kohm. Dibuja su tensión durante 10 s."));
        assert!(wants("Draw the height of the ball against time."));
        for none in ["Dibuja una casa frente al mar.", "Dibuja un barco de 0 a 100.", "Draw a cat with a hat.", "Draw a sunset over the sea.", "What is the height after 3 s?"] {
            assert!(!wants(none), "{none}");
        }
    }

    #[test]
    fn places_are_found_on_a_list_of_heights() {
        assert_eq!(crossings(&[0.0, 1.0, 2.0, 1.0, 0.0], 1.5), [0.375, 0.625]);
        assert_eq!(turning(&[3.0, 1.0, 0.0, 1.0, -2.0], true), Some((0.5, true)));
        assert_eq!(turning(&[3.0, 2.0, 1.0], true), Some((1.0, false)));
        assert_eq!(turning(&[3.0, 2.0, 1.0], false), Some((0.0, false)));
        let c = drawn("curve(V0*exp(-t/(R*C)), t, 0, 5*tau)", "V").unwrap();
        assert_eq!((c.var.as_str(), c.to.as_str(), c.far()), ("t", "5*tau", "5*tau"));
        assert_eq!(c.place("2", 0.3), "(5*tau)*solve(V0*exp(-(u_*(5*tau))/(R*C)) - (2), u_, 0.300000)");
        assert_eq!(free_name("V0*exp(-t/tau)", &|n| ["V0", "tau"].contains(&n)), Some("t".into()));
    }
}
