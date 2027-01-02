//! The short way for measurements and plots: Lab reads the data of the question, the model writes only the formula, and
//! CGRM calculates and draws. A model that did the sums itself wrote 2500 tokens for a pendulum and slipped in two.

use cgrm::science::parse_unit;

use crate::curve;
use crate::law;
use crate::table::{line_of, unit_of, Column};

/// What a question with a short way asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asks {
    /// Measurements: a fit, a mean, a spread, or only their plot.
    Data,
    /// The plot of a formula.
    Curve,
}

/// One statement of a model.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    Value(Column),
    Formula(String),
    /// A part of a plot, such as `curve(3*sin(2*x), x, 0, 5)`.
    Draw(String),
}

const DRAWS: &[&str] = &["at(", "reaches(", "minimum(", "maximum(", "curve(", "mark(", "plot(", "residuals(", "show(", "title(", "label("];

/// Words that ask for something that CGRM works out of a list.
const OF_DATA: &[&str] = &[
    "ajust", "recta", "pendiente", "tendencia", "regres", "mínimos cuadrados", "minimos cuadrados", "media", "promedio", "mediana", "desviación", "desviacion", "varianza", "dispersión", "dispersion",
    "correlación", "correlacion", "error estándar", "error estandar",
    "fit", "line", "slope", "trend", "regression", "least squares", "mean", "average", "median", "deviation", "variance", "spread", "correlation", "standard error",
];

pub const OF_PLOT: &[&str] = &["gráfica", "grafica", "gráfico", "grafico", "dibuja", "representa", "plot", "graph", "chart", "draw"];

/// Words that ask for a number, whatever it is.
const OF_NUMBER: &[&str] = &["calcula", "halla", "encuentra", "determina", "estima", "obtén", "obten", "deduce", "cuánt", "cuant", "qué", "cuál", "calculate", "find", "determine", "estimate", "obtain", "how", "what", "which", "get"];

/// Whether one of the words starts somewhere in the text. "Recta" is in "rectangular" too.
pub fn has(text: &str, words: &[&str]) -> bool {
    let low = text.to_lowercase();
    words.iter().any(|w| low.match_indices(w).any(|(i, _)| !low[..i].ends_with(char::is_alphanumeric) && !low[i..].starts_with("rectang")))
}

/// Whether a question that goes on from a table still speaks of it. "And who was Huygens?" doesn't.
pub fn goes_on(text: &str) -> bool {
    text.contains(|c: char| c.is_ascii_digit()) || has(text, OF_DATA) || has(text, OF_PLOT)
}

/// Whether the line itself is what a question wants.
pub fn asks_for_the_line(question: &str) -> bool {
    has(question, &["pendiente", "ordenada", "slope", "intercept"])
}

/// Whether a question wants its data drawn and no number, which needs no model.
pub fn only_plot(question: &str) -> bool {
    has(question, OF_PLOT) && !has(question, OF_DATA) && !has(question, OF_NUMBER) && !question.contains('?')
}

/// Which short way a question has, if any. `plots` is whether its words ask for a plot.
pub fn asks(question: &str, columns: &[Column], plots: bool) -> Option<Asks> {
    // Two lists of the same measurements and a question about them: "how much is g?"
    let pairs = matches!(columns, [x, _] if x.values.len() > 2) && pair(question, columns, None).is_some() && (has(question, OF_NUMBER) || question.contains('?'));
    if !columns.is_empty() && (has(question, OF_DATA) || has(question, OF_PLOT) || pairs) {
        return Some(Asks::Data);
    }
    plots.then_some(Asks::Curve)
}

/// The line that the question names, or the one of an x and a y.
pub fn known_line(question: &str, columns: &[Column]) -> Option<(String, String)> {
    if !wants_a_line(question) {
        return None;
    }
    line_of(question, columns)
}

/// The line of two lists when the question doesn't name it. The list with a margin is what was measured, and it goes up.
pub fn guessed_line(question: &str, columns: &[Column]) -> Option<(String, String)> {
    match columns {
        [x, y] if x.values.len() == y.values.len() && x.values.len() > 2 && wants_a_line(question) => {
            let (x, y) = if !x.err.is_empty() && y.err.is_empty() { (y, x) } else { (x, y) };
            Some((x.name.clone(), y.name.clone()))
        }
        _ => None,
    }
}

/// What can be asked for, with its unit. A law that is wrong nearly always gives another one.
const KINDS: &[(&[&str], &str)] = &[
    (&["resistividad", "resistivity"], "ohm*m"),
    (&["resistencia", "resistance"], "ohm"),
    (&["aceler", "deceler", "acceler", "gravedad", "gravity"], "m/s^2"),
    (&["velocidad", "rapidez", "speed", "velocity"], "m/s"),
    (&["fuerza", "force"], "N"),
    (&["densidad", "density"], "kg/m^3"),
    (&["constante del muelle", "constante elástica", "constante elastica", "constante del resorte", "spring constant", "stiffness", "rigidez"], "N/m"),
    (&["capacitancia", "capacitance"], "F"),
    (&["inductancia", "inductance"], "H"),
    (&["radio", "radius", "distancia focal", "focal length", "focal distance"], "m"),
    (&["semidesintegración", "semidesintegracion", "half-life", "half life", "periodo", "período", "constante de tiempo", "time constant", "vida media"], "s"),
    (&["calor específico", "calor especifico", "specific heat"], "J/(kg*K)"),
    (&["planck"], "J*s"),
    (&["moles"], "mol"),
    (&["capacidad calorífica", "capacidad calorifica", "heat capacity"], "J/K"),
    (&["potencia", "power"], "W"),
    (&["frecuencia", "frequency"], "Hz"),
];

/// The units of what a question asks for, from its first words that ask on.
pub fn wanted_units(question: &str) -> Vec<String> {
    let low = question.to_lowercase();
    let starts = |w: &str| low.match_indices(w).find(|(i, _)| !low[..*i].ends_with(char::is_alphanumeric)).map(|(i, _)| i);
    let Some(from) = OF_NUMBER.iter().filter_map(|w| starts(w)).min() else { return Vec::new() };
    // "What is h, in J*s?" says it itself.
    let words: Vec<&str> = question.get(from..).unwrap_or_default().split_whitespace().collect();
    let said = words.windows(2).filter(|w| ["in", "en"].contains(&w[0]) && w[1].ends_with(['?', '.', ','])).find_map(|w| {
        let unit = w[1].trim_end_matches(['?', '.', ',']);
        (unit != "a" && parse_unit(unit).is_ok()).then(|| unit.to_string())
    });
    if let Some(unit) = said {
        return vec![unit];
    }
    // The density of a string is in kg/m.
    let other = has(question, &["lineal", "linear", "superficial", "por metro", "per metre", "per meter", "térmica", "termica", "thermal", "angular"]);
    KINDS.iter().filter(|(words, _)| !other && has(&low[from..], words)).map(|(_, unit)| unit.to_string()).collect()
}

/// What a model is told when it draws a curve and forgets the number.
pub const NUMBER_TOO: &str = "My question asks for a number too. After curve(...) add what I ask for: at(value), reaches(height), minimum(), maximum(), or a formula with its name.";

/// Whether a question asks for a number, and not only for a plot.
pub fn asks_a_number(question: &str) -> bool {
    question.contains('?') || has(question, OF_NUMBER)
}

/// What a model would write, for a question that says it: its own law for two lists, or its own curve with its two ends.
/// A number that Lab can't read in the question needs the model.
pub fn own_formula(question: &str, asks: Asks, columns: &[Column], line: Option<&(String, String)>) -> Option<String> {
    if asks == Asks::Data {
        let (a, b) = pair(question, columns, line)?;
        let (name, right) = curve::equation(question, &[&a, &b])?;
        return Some(format!("<cgrm>{name} = {right}</cgrm>"));
    }
    let (name, right) = curve::equation(question, &[])?;
    let ends = curve::ends(question)?;
    let var = ends.var.clone().or_else(|| curve::free_name(&right, &|n| n == "pi"))?;
    let only = curve::free_name(&right, &|n| n == "pi").is_some_and(|n| n == var);
    (only && (!asks_a_number(question) || !curve::points(question, &var, curve::unit_at(&ends.to).as_deref()).is_empty())).then(|| format!("<cgrm>{name} = {right}; curve({right}, {var}, {}, {})</cgrm>", ends.from, ends.to))
}

fn wants_a_line(question: &str) -> bool {
    let low = question.to_lowercase();
    let fits = ["ajust", "recta", "regres", "pendiente", "fit", "line", "slope", "regression", "least squares"].iter().any(|w| low.contains(w));
    // A parabola or an exponential is not a line.
    let other = ["paráb", "parab", "exponen", "cuadrátic", "cuadratic", "quadratic", "polin", "polyn", "cubic", "cúbic", "logar", "potencia", "power law"].iter().any(|w| low.contains(w));
    fits && !other
}

const OF_STATISTICS: &[&str] = &[
    "media", "promedio", "mediana", "desviación", "desviacion", "varianza", "dispersión", "dispersion", "correlación", "correlacion", "mean", "average", "median", "deviation", "variance", "correlation", "spread",
];

/// The two lists that a law joins. What the model knows of them is the law, and the rest is exact work.
pub fn pair(question: &str, columns: &[Column], line: Option<&(String, String)>) -> Option<(String, String)> {
    let of = |side: &str| law::names_in(side).into_iter().find(|n| columns.iter().any(|c| c.name == *n));
    match (line, columns) {
        (Some((x, y)), _) => Some((of(x)?, of(y)?)),
        (None, [x, y]) if x.values.len() == y.values.len() && x.unit.is_some() && y.unit.is_some() && !has(question, OF_STATISTICS) => Some((x.name.clone(), y.name.clone())),
        _ => None,
    }
}

/// What the model gets, and nothing else of Lab.
pub fn guide(asks: Asks, question: &str, columns: &[Column], line: Option<&(String, String)>) -> String {
    const START: &str = "CGRM calculates exactly, with units and uncertainties. You don't calculate: you write the formulas for my question, and CGRM gives me the numbers.";
    const RULES: &str = "Inside <cgrm></cgrm> go only formulas, separated by ; and each one with a name. Powers are **. A value of my question goes in as it is: d = 0.6 m. Write no conversion factor, no uncertainty and no words.";
    if asks == Asks::Curve {
        return format!(
            "{START}\n{RULES}\ncurve(formula, variable, from, to) draws it. After it goes what I ask of it: at(value) is how high it is there, reaches(height) is where it gets to that height, and minimum() and maximum() are its turns. CGRM finds them, so don't work them out.\n\
             Example: \"Plot 3 sin(2x) for x from 0 to 5. Where is its first 1.5?\"\n<cgrm>curve(3*sin(2*x), x, 0, 5); reaches(1.5)</cgrm>\n\
             Example: \"A coil of 30 mH and 6 ohm is connected to 9 V. Find its time constant and plot the current for five of them.\"\n\
             <cgrm>L = 30 mH; R = 6 ohm; V0 = 9 V; tau = L/R; curve(V0/R*(1 - exp(-t/tau)), t, 0, 5*tau)</cgrm>"
        );
    }
    let loaded: Vec<String> = columns
        .iter()
        .map(|c| {
            let err = match c.err.as_slice() {
                [] => String::new(),
                [e] => format!(", each ± {e}"),
                _ => ", each with its ±".to_string(),
            };
            format!("{} ({} values{}{err})", c.name, c.values.len(), c.unit.as_ref().map_or(String::new(), |u| format!(" in {u}")))
        })
        .collect();
    if let Some((a, b)) = pair(question, columns, line) {
        return format!(
            "I measured {}. Which law joins {a} and {b}? Write only that law inside <cgrm></cgrm>, as a book has it and with these names. CGRM fits it to my data, solves it for what I ask, and gives the numbers, their uncertainty and the plot. So don't solve the law, and don't write a fit, a slope, an uncertainty or any words.\n\
             A value that my question gives goes first, as it is: d = 0.6 m. Powers are **. If I also ask for something that comes from the result, its formula goes after the law.\n\
             Example: \"In 90 s a resistor gives a heat W when a current J goes through it. Fit a line to W against J**2 and find its resistance Rx.\"\n\
             <cgrm>dt = 90 s; W = Rx*J**2*dt</cgrm>\n\
             Only if there is no law and I ask for nothing but the line:\n\
             <cgrm>slope = f_slope; intercept = f_intercept</cgrm>",
            loaded.join(" and ")
        );
    }
    format!(
        "{START}\nMy data are ready, so don't copy them: {}.\n{RULES}\n\
         Functions: mean(x), median(x), stdev(x), pstdev(x), sem(x), sum(x), len(x), min(x), max(x), sqrt, exp, log, pi. f = fit_line(x, y) gives f_slope and f_intercept. \
         f = fit_poly(x, y, 2) gives f_c0, f_c1 and f_c2. f = fit_curve(y, A*exp(-k*x), A=1, k=0.1) gives f_A and f_k. CGRM draws the plot by itself.\n\
         Example: \"I weighed a coin four times: 7.1, 7.3, 7.2, 7.2 g. What are the mean and its standard error?\"\n\
         <cgrm>m = mean(data); error = sem(data)</cgrm>",
        loaded.join(", ")
    )
}

/// Whether a text has a comma outside its brackets.
fn lists(text: &str) -> bool {
    let mut depth = 0;
    text.chars().any(|c| {
        depth += i32::from(matches!(c, '(' | '[')) - i32::from(matches!(c, ')' | ']'));
        c == ',' && depth == 0
    })
}

/// Splits where no bracket is open.
fn statements(text: &str) -> Vec<String> {
    let (mut out, mut depth) = (vec![String::new()], 0i32);
    for c in text.chars() {
        depth += i32::from(matches!(c, '(' | '[')) - i32::from(matches!(c, ')' | ']'));
        if matches!(c, ';' | '\n') && depth <= 0 {
            depth = 0;
            out.push(String::new());
        } else if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out.iter().map(|s| s.trim().trim_matches('`').trim_end_matches(['.', ',']).trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `d = 0.6 m`, `k = 3 ± 0.1 N/m` or `t = [0, 5, 10] min`, and nothing when it is a formula.
pub fn value(statement: &str) -> Option<Column> {
    let (name, rest) = statement.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let rest = rest.trim();
    let list = rest.strip_prefix('[').and_then(|r| r.split_once(']'));
    let (digits, rest) = match list {
        Some((digits, rest)) => (digits.to_string(), rest),
        None => split_number(rest)?,
    };
    let values: Vec<f64> = digits.split(',').map(|d| d.trim().parse().ok()).collect::<Option<_>>()?;
    let mut rest = rest.trim();
    let mut err = Vec::new();
    if let Some(after) = ["±", "+/-", "+-"].iter().find_map(|s| rest.strip_prefix(s)) {
        let (digits, left) = split_number(after.trim())?;
        err.push(digits.parse().ok()?);
        rest = left.trim();
    }
    // `0.6*m`, where there is no m
    let unit = rest.trim_start_matches('*').trim();
    let unit = if unit.is_empty() { None } else { Some(unit_of(unit.trim_matches(['[', ']', '(', ')', '"']))?) };
    Some(Column { name: name.to_string(), values, err, unit })
}

/// The number at the start of a text, and what comes after it.
fn split_number(text: &str) -> Option<(String, &str)> {
    let c: Vec<(usize, char)> = text.char_indices().collect();
    let digit = |i: usize| c.get(i).is_some_and(|(_, ch)| ch.is_ascii_digit());
    let mut i = usize::from(matches!(c.first(), Some((_, '-' | '+'))));
    let start = i;
    while digit(i) || (matches!(c.get(i), Some((_, '.'))) && digit(i + 1)) {
        i += 1;
    }
    if i == start {
        return None;
    }
    if matches!(c.get(i), Some((_, 'e' | 'E'))) && (digit(i + 1) || (matches!(c.get(i + 1), Some((_, '-' | '+'))) && digit(i + 2))) {
        i += 2;
        while digit(i) {
            i += 1;
        }
    }
    let at = c.get(i).map_or(text.len(), |(at, _)| *at);
    Some((text[..at].to_string(), &text[at..]))
}

/// A formula as people and models write it, with the signs of CGRM.
pub fn plain(text: &str) -> String {
    let code = if text.contains('\\') { from_latex(text) } else { text.to_string() };
    // A change of T is called dT in a table.
    let code = code.replace(['Δ', '∆'], "d");
    let code = code.replace("T1/2", "T_half").replace("t1/2", "t_half").replace("T_1/2", "T_half").replace("t_1/2", "t_half");
    let code = code.replace("```", "\n").replace('−', "-").replace('×', "*").replace('·', "*").replace('²', "**2").replace('³', "**3").replace('^', "**").replace("ln(", "log(");
    with_times(&code)
}

/// What a model wrote, statement by statement. The law in words before the tag is for its own reasoning.
pub fn read(text: &str) -> Vec<Said> {
    let all = said(text);
    let taken: Vec<String> = all.iter().filter_map(|s| match s {
        Said::Value(c) => Some(c.name.clone()),
        Said::Formula(f) => f.split_once('=').map(|(left, _)| left.trim().to_string()),
        Said::Draw(_) => None,
    }).collect();
    let (mut out, mut given) = (Vec::new(), Vec::new());
    for s in all {
        match s {
            Said::Formula(f) => match f.split_once('=') {
                Some((left, right)) => {
                    let right = lifted(right, &taken, &mut given);
                    out.push(Said::Formula(with_products(&format!("{left}={right}"))));
                }
                None => out.push(Said::Formula(with_products(&f))),
            },
            // The ends of a plot have units of their own.
            Said::Draw(d) if d.starts_with("curve(") => {
                let first = d["curve(".len()..].split_once(',').map(|(first, rest)| (first.to_string(), rest.to_string()));
                out.push(Said::Draw(match first {
                    Some((first, rest)) => format!("curve({},{rest}", lifted(&first, &taken, &mut given)),
                    None => d,
                }));
            }
            other => out.push(other),
        }
    }
    given.into_iter().map(Said::Value).chain(out).collect()
}

/// A formula with a name for each value that it has with a unit: `v = 25 m/s - a*t` is `v = n_1 - a*t`.
fn lifted(formula: &str, taken: &[String], given: &mut Vec<Column>) -> String {
    let c: Vec<char> = formula.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < c.len() {
        let starts = c[i].is_ascii_digit() && (i == 0 || !(c[i - 1].is_alphanumeric() || matches!(c[i - 1], '_' | '.')));
        if !starts {
            out.push(c[i]);
            i += 1;
            continue;
        }
        let mut end = i;
        while end < c.len() && (c[end].is_ascii_digit() || c[end] == '.') {
            end += 1;
        }
        let gap = c[end..].iter().take_while(|c| **c == ' ').count();
        let from = end + gap;
        let mut to = from;
        // m/s**2 and not the product that comes after it
        while to < c.len() && (c[to].is_alphabetic() || matches!(c[to], '/' | '°') || (to > from && (c[to].is_ascii_digit() || (c[to] == '*' && (c.get(to + 1) == Some(&'*') || c[to - 1] == '*'))))) {
            to += 1;
        }
        let number: String = c[i..end].iter().collect();
        let unit: String = c[from..to].iter().collect();
        let after = c[to..].iter().find(|c| !c.is_whitespace());
        let ends = after.is_none_or(|c| matches!(c, '*' | '/' | '+' | '-' | ')' | ','));
        let value = (gap > 0 && ends && unit != "g" && !taken.contains(&unit)).then(|| value(&format!("n_{} = {number} {unit}", given.len() + 1))).flatten().filter(|c| c.unit.is_some());
        match value {
            Some(v) => {
                out.push_str(&v.name);
                given.push(v);
                i = to;
            }
            None => {
                out.push_str(&number);
                i = end;
            }
        }
    }
    out
}

/// The statements as they come.
fn said(text: &str) -> Vec<Said> {
    let inside: Vec<&str> = text.split("<cgrm>").skip(1).map(|t| t.split("</cgrm>").next().unwrap_or_default()).collect();
    let tagged = !inside.is_empty();
    let code = plain(&if tagged { inside.join(";") } else { text.to_string() });
    let is_formula = |s: &str| {
        let name = s.split('=').next().unwrap_or_default().trim();
        let named = s.contains('=') && !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        // Without the tags, a line of prose is no formula.
        // "Boyle's law" is the name of one.
        if tagged { named || (!s.contains("  ") && (!s.contains(' ') || s.contains(['=', '(', '*', '/']))) } else { named }
    };
    statements(&code)
        .into_iter()
        .map(|s| match s.rsplit_once(": ") {
            // "Boyle's law: P*V = k"
            Some((words, law)) if law.contains('=') && !words.contains(['=', '(']) => law.to_string(),
            _ => s,
        })
        .filter_map(|s| match s.strip_prefix("assert(").and_then(|s| s.strip_suffix(')')) {
            Some(inside) => inside.contains('=').then(|| inside.to_string()),
            None => Some(s),
        })
        .map(|s| s.strip_prefix("assert ").map(|s| s.trim().to_string()).unwrap_or(s))
        .filter(|s| !is_margin(s))
        .flat_map(|s| parts_of_a_fit(&s))
        .filter_map(|s| {
            if DRAWS.iter().any(|d| s.starts_with(d)) {
                return Some(Said::Draw(s));
            }
            let s = of_the_fit(&s);
            // A list written loose: "0.5" on its own, or "L = 0.4, 0.5 m". The data are loaded already.
            let loose = s.parse::<f64>().is_ok() || lists(&s);
            value(&s).map(Said::Value).or_else(|| (is_formula(&s) && !loose).then(|| Said::Formula(s.clone())))
        })
        .collect()
}

/// `T = 2\pi\sqrt{\frac{L}{g}}` as a formula.
fn from_latex(text: &str) -> String {
    let mut s = text.to_string();
    for (from, to) in [("\\left", ""), ("\\right", ""), ("\\dfrac", "\\frac"), ("\\tfrac", "\\frac"), ("\\cdot", "*"), ("\\times", "*"), ("\\,", " "), ("\\;", " "), ("\\(", ""), ("\\)", ""), ("\\[", ""), ("\\]", ""), ("$", "")] {
        s = s.replace(from, to);
    }
    // Where the braces that open at `from` close
    let group = |s: &str, from: usize| -> Option<(usize, usize)> {
        let start = from + s[from..].find(|c: char| !c.is_whitespace())?;
        let mut depth = 0;
        let end = s[start..].char_indices().find(|(_, c)| {
            depth += i32::from(*c == '{') - i32::from(*c == '}');
            depth == 0
        })?;
        s[start..].starts_with('{').then_some((start + 1, start + end.0))
    };
    while let Some(i) = s.find("\\frac") {
        let Some((a, b)) = group(&s, i + 5) else { break };
        let Some((c, d)) = group(&s, b + 1) else { break };
        s = format!("{}(({})/({})){}", &s[..i], &s[a..b], &s[c..d], &s[d + 1..]);
    }
    s.replace("\\pi", " pi ").replace('{', "(").replace('}', ")").replace('\\', " ")
}

/// `(1/2) C V**2`, as a book has it, with its signs.
fn with_products(formula: &str) -> String {
    let c: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    for (i, &ch) in c.iter().enumerate() {
        if ch == ' ' {
            let after = c[i..].iter().find(|c| **c != ' ');
            let operand = |c: &char| c.is_alphanumeric() || *c == '_';
            if out.ends_with(|c: char| operand(&c) || c == ')') && after.is_some_and(|c| operand(c) || *c == '(') {
                out.push('*');
            } else if !out.ends_with([' ', '*']) {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// `4π²` and `2 pi √(L/g)` with the signs that CGRM needs.
fn with_times(code: &str) -> String {
    let c: Vec<char> = code.chars().collect();
    let word = |i: usize| c.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_');
    let (mut out, mut i) = (String::with_capacity(code.len()), 0);
    while i < c.len() {
        let pi = c[i] == 'π' || (c[i] == 'p' && c.get(i + 1) == Some(&'i') && !word(i + 2) && (i == 0 || !word(i - 1)));
        if !pi && c[i] != '√' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        // "4 π", and not "x = π" or "4*π"
        if out.trim_end_matches(' ').ends_with(|c: char| c.is_alphanumeric() || c == ')') {
            out.truncate(out.trim_end_matches(' ').len());
            out.push('*');
        }
        out.push_str(if pi { "pi" } else { "sqrt" });
        i += if pi && c[i] == 'p' { 2 } else { 1 };
        let next = c[i..].iter().find(|c| **c != ' ');
        if pi && next.is_some_and(|c| c.is_alphanumeric() && *c != 'π' || *c == '(') {
            out.push('*');
        }
    }
    out
}

/// `f.slope` and `f[0]`, as another program would call the slope of a line, and `f_slope = f_slope`.
fn of_the_fit(statement: &str) -> String {
    let mut s = statement.to_string();
    for (from, to) in [("f.f_", "f_"), ("f.slope", "f_slope"), ("f.intercept", "f_intercept"), ("f[0]", "f_slope"), ("f[1]", "f_intercept")] {
        s = s.replace(from, to);
    }
    match s.split_once('=') {
        Some((a, b)) if a.trim() == b.trim() => format!("{} = {}", a.trim().trim_start_matches("f_"), b.trim()),
        _ => s,
    }
}

/// An uncertainty worked out by hand, which CGRM gives by itself with every result.
fn is_margin(statement: &str) -> bool {
    let name = statement.split_once('=').map_or("", |(name, _)| name.trim()).to_lowercase();
    ["unc", "err", "error", "uncertainty", "incertidumbre"].iter().any(|w| name.starts_with(&format!("{w}_")) || name.ends_with(&format!("_{w}")))
}

/// `slope = fit_line(x, y).slope` is a fit and what is read from it.
fn parts_of_a_fit(statement: &str) -> Vec<String> {
    let whole = || vec![statement.to_string()];
    let Some((name, call)) = statement.split_once('=') else { return whole() };
    let (name, call) = (name.trim(), call.trim());
    if !call.starts_with("fit_line(") {
        return whole();
    }
    let mut depth = 0;
    let end = call.char_indices().find(|(_, c)| {
        depth += i32::from(*c == '(') - i32::from(*c == ')');
        *c == ')' && depth == 0
    });
    let Some((end, _)) = end else { return whole() };
    let (call, rest) = call.split_at(end + 1);
    let part = match rest.trim() {
        ".slope" | ".f_slope" | "[0]" => "slope",
        ".intercept" | ".f_intercept" | "[1]" => "intercept",
        "" if name.ends_with("slope") => "slope",
        "" if name.ends_with("intercept") => "intercept",
        _ => return whole(),
    };
    let name = if name.starts_with("f_") { part } else { name };
    vec![format!("f = {call}"), format!("{name} = f_{part}")]
}

/// Whether one of the words is in the text by itself. "g" is in "grade" too.
fn has_word(text: &str, words: &[&str]) -> bool {
    let low = text.to_lowercase();
    low.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| words.contains(&w))
}

/// A formula with what it can only mean here: `IR` is I*R when I is a list, and the deviation is the one that the question
/// names.
pub fn meant(formula: &str, question: &str, columns: &[Column], given: &[&str]) -> String {
    let mut out = formula.to_string();
    let named = |n: &str| columns.iter().any(|l| l.name == n);
    // The gravity of a law about something else is the one of the Earth.
    if !has_word(question, &["g", "gravedad", "gravity", "gravitational"]) {
        for g in ["g", "gravity", "gravedad"].iter().filter(|g| !named(g)) {
            if formula.split_once('=').is_some_and(|(left, _)| left.trim() != *g) {
                out = law::renamed(&out, g, "g_0");
            }
        }
    }
    // The letters that a book has for two constants
    for (letter, name, about) in [("R", "R_gas", &["gas", "moles", "mol"][..]), ("e", "e_charge", &["electrons", "electrones", "photoelectric", "fotoeléctrico", "planck"][..])] {
        let other = question.contains(&format!("{letter} =")) || given.contains(&letter);
        if !named(letter) && !other && has_word(question, about) && formula.split_once('=').is_some_and(|(left, _)| left.trim() != letter) {
            out = law::renamed(&out, letter, name);
        }
    }
    // One list with no name of its own is the data of the example.
    if let [only] = columns {
        for name in ["data", "datos", "x"].iter().filter(|n| !named(n)) {
            out = law::renamed(&out, name, &only.name);
        }
    }
    for name in law::names_in(formula) {
        let c: Vec<char> = name.chars().collect();
        if let [a, b] = c.as_slice() {
            let list = |c: &char| columns.iter().any(|l| l.name == c.to_string());
            if (list(a) || list(b)) && a.is_alphabetic() && b.is_alphabetic() && !columns.iter().any(|l| l.name == name) && !["pi", "nu", "mu", "xi"].contains(&name.as_str()) && !given.contains(&name.as_str()) {
                out = law::renamed(&out, &name, &format!("{a}*{b}"));
            }
        }
    }
    let (sample, population) = (has(question, &["muestra", "muestral", "sample"]), has(question, &["población", "poblacion", "population"]));
    match (sample, population) {
        (true, false) => out.replace("pstdev(", "stdev("),
        (false, true) => out.replace("pstdev(", "stdev(").replace("stdev(", "pstdev("),
        _ => out,
    }
}

/// The two lists and the name of the last fit of some formulas.
pub fn fit_of(formulas: &[String]) -> Option<(String, String, String)> {
    formulas.iter().rev().flat_map(|f| f.split(';')).find_map(|s| {
        let (name, call) = s.split_once('=')?;
        let inside = ["fit_line(", "fit_poly("].iter().find_map(|w| call.trim().strip_prefix(w))?;
        let (mut depth, mut args) = (0, vec![String::new()]);
        for c in inside.chars() {
            if c == ')' && depth == 0 {
                break;
            }
            depth += i32::from(c == '(') - i32::from(c == ')');
            if c == ',' && depth == 0 {
                args.push(String::new());
            } else if let Some(last) = args.last_mut() {
                last.push(c);
            }
        }
        let [x, y, ..] = args.as_slice() else { return None };
        Some((x.trim().to_string(), y.trim().to_string(), name.trim().to_string()))
    })
}

/// The unit of the person for the slope or the intercept of a line: cm/min and not m/s.
pub fn own_unit(formula: &str, before: &[String], columns: &[Column]) -> Option<String> {
    let (x, y, f) = fit_of(before)?;
    let wanted = formula.split_once('=').map_or(formula, |(_, right)| right).trim().strip_prefix(f.as_str())?;
    let unit = |name: &str| columns.iter().find(|c| c.name == name).and_then(|c| c.unit.clone());
    let bare = columns.iter().all(|c| c.unit.is_none() || !x.contains(&c.name));
    match wanted {
        "_intercept" => unit(&y),
        "_slope" if bare => unit(&y),
        "_slope" => Some(format!("{}/{}", unit(&y)?, unit(&x).filter(|x| !x.contains(['/', '*']))?)),
        _ => None,
    }
}

/// The plot of some measurements, which needs no model: the data, their line, and what is left if the question asks for it.
/// `results` are the names of what was calculated from the fit.
pub fn plot(question: &str, columns: &[Column], formulas: &[String], results: &[String]) -> Vec<String> {
    let low = question.to_lowercase();
    let rest = if low.contains("resid") { "; residuals({f})" } else { "" };
    let Some((x, y, f)) = fit_of(formulas) else {
        if let Some((x, y)) = line_of(question, columns) {
            return vec![format!("plot({x}, {y})")];
        }
        let [x, y, ..] = columns else { return Vec::new() };
        return if x.values.len() == y.values.len() { vec![format!("plot({}, {})", x.name, y.name)] } else { Vec::new() };
    };
    let base = format!("plot({x}, {y}, {f}){}", rest.replace("{f}", &f));
    // The slope in the units of the person: cm/min and not m/s
    let unit = |name: &str| columns.iter().find(|c| c.name == name).and_then(|c| c.unit.clone());
    let slope = match (unit(&x), unit(&y)) {
        (Some(x), Some(y)) if !x.contains(['/', '*']) => format!("{f}_slope in {y}/{x}"),
        _ => format!("{f}_slope"),
    };
    let mut ways = Vec::new();
    if !results.is_empty() {
        ways.push(format!("{base}; show({})", results.join(", ")));
    }
    ways.extend([format!("{base}; show({slope})"), format!("{base}; show({f}_slope)"), base]);
    ways
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::columns;

    fn col(name: &str, values: &[f64], err: &[f64], unit: &str) -> Said {
        Said::Value(Column { name: name.into(), values: values.to_vec(), err: err.to_vec(), unit: (!unit.is_empty()).then(|| unit.into()) })
    }

    #[test]
    fn a_value_with_its_unit_inside_a_formula_gets_a_name() {
        let show = |text: &str| read(text).iter().map(|s| match s {
            Said::Value(c) => format!("{} = {:?} {}", c.name, c.values, c.unit.as_deref().unwrap_or("")),
            Said::Formula(f) | Said::Draw(f) => f.replace(' ', ""),
        }).collect::<Vec<_>>();
        assert_eq!(show("<cgrm>En = 0.25 kg * c * dT</cgrm>"), ["n_1 = [0.25] kg", "En=n_1*c*dT"]);
        assert_eq!(show("<cgrm>Q = 0.25 kg*c*ΔT</cgrm>"), ["n_1 = [0.25] kg", "Q=n_1*c*dT"]);
        assert_eq!(show("<cgrm>v(t) = 25 m/s - 5 m/s^2 * t; curve(v(t), t, 0, 5 s)</cgrm>"), ["n_1 = [25.0] m/s", "n_2 = [5.0] m/s^2", "v(t)=n_1-n_2*t", "curve(v(t),t,0,5s)"]);
        assert_eq!(show("<cgrm>Boyle's Law; P = n*R*T/V</cgrm>"), ["P=n*R*T/V"]);
        assert_eq!(show("<cgrm>h = 0.5 g*t**2; y = 2*x + 1</cgrm>"), ["h=0.5*g*t**2", "y=2*x+1"]);
    }

    #[test]
    fn a_question_says_its_unit() {
        let of = |q: &str| wanted_units(q).join(" ");
        assert_eq!(of("Fit a line to Vs against f. What value of Planck's constant does it give, in J*s?"), "J*s");
        assert_eq!(of("Ajusta una recta y calcula la velocidad del sonido."), "m/s");
        assert_eq!(of("What specific heat does the water have?"), "J/(kg*K)");
        assert_eq!(of("Fit a line. What is it, in a word?"), "");
    }

    #[test]
    fn what_a_model_writes_is_read() {
        let formula = |s: &str| Said::Formula(s.into());
        assert_eq!(read("T**2 = (4*pi**2/g)*L, so f_slope = 4*pi**2/g\n<cgrm>g = 4*pi**2/f_slope"), [formula("g = 4*pi**2/f_slope")]);
        assert_eq!(
            read("<cgrm>d = 0.6 m; k = 3 ± 0.1 N/m; t = [0, 5, 10] ± 0.5 min\nmu = 1/(4*d**2*f_slope)</cgrm>"),
            [col("d", &[0.6], &[], "m"), col("k", &[3.0], &[0.1], "N/m"), col("t", &[0.0, 5.0, 10.0], &[0.5], "min"), formula("mu = 1/(4*d**2*f_slope)")]
        );
        assert_eq!(read("<cgrm>C = 2*f_slope; E0 = 2e-3*J</cgrm>"), [formula("C = 2*f_slope"), col("E0", &[2e-3], &[], "J")]);
        assert_eq!(read("<cgrm>curve(3*sin(2*x), x, 0, 5)</cgrm>"), [Said::Draw("curve(3*sin(2*x), x, 0, 5)".into())]);
        assert_eq!(read("The law is easy to see.\n```\ng = 4π²/f_slope\n```"), [formula("g = 4*pi**2/f_slope")]);
        assert_eq!(read("<cgrm>T = 2π√(L/g); S = 4 π r²; A = pi*r**2; c = 3 pi (a + b); pico = 2</cgrm>")[..4], ["T = 2*pi*sqrt(L/g)", "S = 4*pi*r**2", "A = pi*r**2", "c = 3*pi*(a + b)"].map(formula));
        assert_eq!(read("I can't do that."), []);
        for (written, meant) in [
            (r"E = \frac{1}{2} C V^2", "E = ((1)/(2))*C*V**2"),
            (r"T = 2\pi\sqrt{\frac{L}{g}}", "T = 2*pi*sqrt(((L)/(g)))"),
            (r"\( T^{2} = \frac{4 \pi^2}{g} \cdot L \)", "T**(2) = ((4*pi **2)/(g)) *L"),
            ("h = (1/2) g t**2", "h = (1/2)*g*t**2"),
            ("V = I R", "V = I*R"),
        ] {
            assert_eq!(read(&format!("<cgrm>{written}</cgrm>")), [formula(meant)]);
        }
        assert_eq!(read("<cgrm>T^2 = (4*pi^2/g)*L</cgrm>"), [formula("T**2 = (4*pi**2/g)*L")]);
        assert_eq!(read("<cgrm>assert(T2); assert(t2 = t**2); g_unc = sem(f_slope)/4; unc_g = 2</cgrm>"), [formula("t2 = t**2")]);
        assert_eq!(read("<cgrm>f_slope = fit_line(1/x, y).slope; m = fit_line(x, y)[0]; f = fit_line(x, y)</cgrm>"), ["f = fit_line(1/x, y)", "slope = f_slope", "f = fit_line(x, y)", "m = f_slope", "f = fit_line(x, y)"].map(formula));
        assert_eq!(read("<cgrm>L = 0.4, 0.5, 0.6 m; f_slope = f.slope; b = f[1]; 0.5; f_slope = f_slope</cgrm>"), ["slope = f_slope", "b = f_intercept", "slope = f_slope"].map(formula));
        assert_eq!(read("<cgrm>f_slope; f_intercept</cgrm>"), [formula("f_slope"), formula("f_intercept")]);
    }

    #[test]
    fn only_measurements_and_plots_take_the_short_way() {
        let two = |q: &str| pair(q, &columns(q), None).is_some();
        assert!(two("h = 1, 2, 3 m; t = 0.45, 0.64, 0.78 s. ¿Cuánto vale g?") && !two("A = 5, 6, 7 and B = 6, 7, 9. How much is it in total?"));
        assert!(!two("A = 5, 6, 7 m and B = 6, 7, 9 m. Which has the higher mean?"));
        let way = |q: &str, plots: bool| asks(q, &columns(q), plots);
        assert_eq!(way("Ajusta una recta a T**2 frente a L: L = 1, 2, 3 m; T = 2, 2.8, 3.5 s", true), Some(Asks::Data));
        assert_eq!(way("I measured 2.31, 2.35, 2.29 g. What is the mean?", false), Some(Asks::Data));
        assert_eq!(way("Plot y = x*exp(-x) for x from 0 to 8.", true), Some(Asks::Curve));
        assert_eq!(way("¿Qué número sigue? 2, 4, 8, 16", false), None);
        assert_eq!(way("h = 1, 2, 3 m; t = 0.45, 0.64, 0.78 s. ¿Cuánto vale g?", false), Some(Asks::Data));
        assert_eq!(way("Two dice with the faces 1, 2, 3, 4, 5, 6. How likely is a 7?", false), None);
        assert_eq!(way("A box has a rectangular base. Its sides are 10, 20, 30 mm. What is its volume?", false), None);
    }

    #[test]
    fn a_plot_of_the_data_alone_is_told_apart() {
        assert!(only_plot("L = 1, 2, 3 m; T = 2, 2.8, 3.5 s. Dibuja T**2 frente a L.") && only_plot("Plot these points: x = 1, 2; y = 3, 4"));
        assert!(!only_plot("Dibuja T frente a L y calcula g") && !only_plot("Plot the data with their line") && !only_plot("Plot T against L. Is it straight?"));
        assert!(goes_on("¿Y con 450 Hz?") && goes_on("And now plot it") && !goes_on("And who was Huygens?"));
        let q = "L = 1, 2, 3 m; T = 2, 2.8, 3.5 s. Dibuja L frente a T**2.";
        assert_eq!(plot(q, &columns(q), &[], &[]), ["plot(T**2, L)"]);
    }

    #[test]
    fn a_slope_has_the_units_of_the_person() {
        let cols = columns("t = 0, 5, 10, 15 min; h = 20, 17.4, 15.2, 12.4 cm");
        let fit = ["f = fit_line(t, h)".to_string()];
        assert_eq!(own_unit("slope = f_slope", &fit, &cols).as_deref(), Some("cm/min"));
        assert_eq!(own_unit("f_intercept", &fit, &cols).as_deref(), Some("cm"));
        assert_eq!(own_unit("v = 2*f_slope", &fit, &cols), None);
        let counted = columns("n = 4, 9, 16; S = 6.1, 8.9, 12.2 mV");
        assert_eq!(own_unit("f_slope", &["f = fit_line(sqrt(n), S)".to_string()], &counted).as_deref(), Some("mV"));
        assert_eq!(own_unit("slope = f_slope", &["f = fit_line(t, h**2)".to_string()], &cols), None);
    }

    #[test]
    fn the_plot_is_drawn_from_the_fit() {
        let q = "L = 0.4, 0.5, 0.6 m; T = 1.20, 1.35, 1.47 s. Ajusta una recta a T**2 frente a L y dibuja los residuos";
        let cols = columns(q);
        assert_eq!(known_line(q, &cols), Some(("L".into(), "T**2".into())));
        let made = plot(q, &cols, &["f = fit_line(L, T**2)".into(), "g = 4*pi**2/f_slope".into()], &["g".into()]);
        assert_eq!(made[0], "plot(L, T**2, f); residuals(f); show(g)");
        assert_eq!(made[1], "plot(L, T**2, f); residuals(f); show(f_slope)");
        let q = "tiempo (min) 0, 5, 10; nivel (cm) 20, 17.4, 15.2, con su recta";
        assert_eq!(plot(q, &columns(q), &["f = fit_line(tiempo, nivel)".into()], &[])[0], "plot(tiempo, nivel, f); show(f_slope in cm/min)");
        assert_eq!(plot("x = 1, 2, 3; y = 3, 5, 8", &columns("x = 1, 2, 3; y = 3, 5, 8"), &[], &[]), ["plot(x, y)"]);
        assert_eq!(fit_of(&["p = fit_poly(x, log(y, 2), 2)".into()]), Some(("x".into(), "log(y, 2)".into(), "p".into())));
        let level = "Dibuja estos datos con su recta: tiempo (min) 0, 5, 10, 15; nivel (cm) 20, 17.4, 15.2, 12.4";
        assert_eq!((known_line(level, &columns(level)), guessed_line(level, &columns(level))), (None, Some(("tiempo".into(), "nivel".into()))));
        let measured = "T = 1.2, 1.4, 1.5 s, each ± 0.1 s; L = 0.4, 0.5, 0.6 m. Fit a line.";
        assert_eq!(guessed_line(measured, &columns(measured)), Some(("L".into(), "T".into())));
        assert_eq!(guessed_line("Fit a parabola", &columns("x = 1, 2, 3; y = 3, 5, 8")), None);
        assert_eq!(known_line("Fit a parabola to y against x", &columns("x = 1, 2, 3; y = 3, 5, 8")), None);
    }

    #[test]
    fn the_guide_is_short() {
        let q = "L = 0.4, 0.5, 0.6 m; T = 1.20, 1.35, 1.47 s, each ± 0.01 s. Fit a line to T**2 against L";
        let cols = columns(q);
        let text = guide(Asks::Data, q, &cols, known_line(q, &cols).as_ref());
        assert!(text.contains("L (3 values in m) and T (3 values in s, each ± 0.01)") && text.contains("Which law joins L and T?"), "{text}");
        // Some 480 tokens, where the guide of every command is 1500
        assert!(text.len() < 1500, "{}", text.len());
        let one = columns("I measured 2.31, 2.35, 2.29 g");
        let text = guide(Asks::Data, "I measured 2.31, 2.35, 2.29 g", &one, None);
        assert!(text.contains("data (3 values in g)") && text.contains("sem(x)") && text.len() < 1500, "{}", text.len());
        assert!(guide(Asks::Curve, "", &[], None).len() < 1100);
    }
}
