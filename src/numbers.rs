//! Finds the numbers written in a text and compares them with the ones the engine calculated.
//!
//! It says where a number comes from. It can't say whether the model chose the right formula, or whether its
//! reasoning holds.

use cgrm::science::{lookup_codata, parse_unit, Dims, CODATA_NAMES, ZERO_DIMS};
use serde::{Deserialize, Serialize};

/// Slack for the last bits of a float64, well below any digit that a text shows.
const EPS: f64 = 1e-9;

/// A number that the text may repeat. `dims` is `None` when its unit is unknown.
#[derive(Debug, Clone, Copy)]
pub struct Known {
    pub value: f64,
    pub dims: Option<Dims>,
    /// How far from `value` the true one can be, as a part of it. The backpacks that measure round what they give.
    pub loose: f64,
}

impl Known {
    /// A value of an engine. CGRM writes SI units, and the backpacks the ones of their trade, such as mm and g.
    pub fn engine(value: f64, unit: Option<&str>) -> Self {
        let spec = unit.and_then(|u| parse_unit(u).ok());
        Self { value: value * spec.as_ref().map_or(1.0, |s| s.scale), dims: spec.map(|s| s.dims), loose: 0.0 }
    }
}

/// Where one number comes from. The window paints it with this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Engine,
    Question,
    /// Neither the engine nor the conversation has it.
    Model,
    /// Too small to tell, such as the 2 of a square.
    Skipped,
}

/// Where the numbers of an answer come from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NumberCheck {
    /// Equal to a result of the engine or to one of its constants.
    pub from_engine: usize,
    /// Already in the conversation.
    pub from_question: usize,
    /// As written in the text. Neither the engine nor the conversation has them.
    pub unmatched: Vec<String>,
    /// Numbers that the model gave to the engine and that are not in the conversation.
    #[serde(default)]
    pub assumed: Vec<String>,
    /// Every number of the text in order, with its digits as they are written.
    #[serde(default)]
    pub marks: Vec<(String, Source)>,
}

#[derive(Debug, Clone, Copy)]
struct Unit {
    scale: f64,
    offset: f64,
    dims: Dims,
}

/// One number as written. `readings` has two entries when a comma may be a decimal or a thousands separator.
#[derive(Debug, Clone)]
pub struct Written {
    pub text: String,
    /// The digits alone, without sign, exponent or unit.
    pub digits: String,
    readings: Vec<(f64, f64)>,
    /// The values between the commas, in case they are a list.
    parts: Vec<f64>,
    negative: bool,
    unit: Option<Unit>,
    precise: bool,
    long: bool,
}

impl Written {
    /// Small whole numbers count steps, exponents and factors, so only the rest is compared.
    pub fn is_worth_comparing(&self) -> bool {
        let year = self.unit.is_none() && !self.precise && (1500.0..2100.0).contains(&self.readings[0].0);
        !year && (self.precise || self.long || self.unit.is_some())
    }

    /// Whether these digits are `value`, rounded or cut at the last digit shown.
    fn shows(&self, value: f64) -> bool {
        if !value.is_finite() || (self.negative && value > 0.0) {
            return false;
        }
        let value = value.abs();
        self.readings.iter().any(|&(shown, step)| {
            let slack = EPS * value.max(shown);
            let short = value - shown;
            short.abs() <= step / 2.0 + slack || (short >= -slack && short < step)
        })
    }

    /// Whether both are written with a unit of the same quantity, or both with none.
    pub fn same_kind(&self, other: &Written) -> bool {
        self.unit.as_ref().map(|u| u.dims) == other.unit.as_ref().map(|u| u.dims)
    }

    /// Whether both can be the same quantity: 40 minutes is never so many s²/m³.
    pub fn could_be(&self, known: &Known) -> bool {
        let Some(unit) = &self.unit else { return true };
        known.dims.is_none_or(|d| d == ZERO_DIMS || d == unit.dims)
    }

    /// Its value in the unit of `like`, such as `1 mm`, when it is one of those.
    pub fn in_units_of(&self, like: &str) -> Option<f64> {
        let like = scan(like).into_iter().next()?;
        let (mine, unit) = (self.unit.as_ref()?, like.unit.as_ref()?);
        (mine.dims == unit.dims).then(|| self.readings[0].0 * mine.scale / unit.scale)
    }

    pub fn is_zero(&self) -> bool {
        self.readings.iter().all(|(v, _)| *v == 0.0)
    }

    pub fn has_unit(&self) -> bool {
        self.unit.is_some()
    }

    pub fn matches(&self, known: &Known) -> bool {
        self.fits(known, |value| self.shows(value))
    }

    /// Like `matches`, with the last digit rounded as it should: 1.9526 is 1.953 and not 1.952.
    pub fn is_rounded(&self, known: &Known) -> bool {
        let close = |value: f64| self.readings.iter().any(|&(shown, step)| (value.abs() - shown).abs() <= step / 2.0 + EPS * value.abs().max(shown));
        self.fits(known, |value| self.shows(value) && close(value))
    }

    fn fits(&self, known: &Known, exact: impl Fn(f64) -> bool) -> bool {
        let shows = |value: f64| exact(value) || self.readings.iter().any(|(shown, _)| known.loose > 0.0 && (shown - value.abs()).abs() <= known.loose * value.abs());
        let converted = |u: &Unit| shows((known.value - u.offset) / u.scale);
        match (&self.unit, known.dims) {
            (None, _) => shows(known.value),
            // A formula can give the percent or the degrees themselves, as in `100*0.357`. A small one may be a fraction or
            // the radians, where the same digits would be another quantity.
            (Some(u), None | Some(ZERO_DIMS)) if u.dims == ZERO_DIMS => {
                let from = if u.scale == 0.01 { 1.0 } else { std::f64::consts::TAU };
                converted(u) || (known.value.abs() > from && shows(known.value))
            }
            (Some(u), Some(d)) if u.dims == d => converted(u),
            // The calculation was written without units, and the text adds them. A whole number may be a count, such
            // as the degrees of freedom of a fit, so it isn't converted.
            (Some(u), None | Some(ZERO_DIMS)) => {
                shows(known.value) || (known.value.fract() != 0.0 && converted(u))
            }
            _ => false,
        }
    }

    /// The values it can stand for, in SI when it has a unit.
    fn si(&self) -> impl Iterator<Item = (f64, Option<Dims>)> + '_ {
        let sign = if self.negative { -1.0 } else { 1.0 };
        self.readings.iter().map(move |(v, _)| match &self.unit {
            Some(u) => (sign * v * u.scale + u.offset, Some(u.dims)),
            None => (sign * v, None),
        })
    }
}

/// Whether the question already has this value, in the same unit or in another one.
pub fn is_in(question: &[Written], value: f64, unit: Option<&str>) -> bool {
    let same = |a: f64, b: f64| (a - b).abs() <= EPS * a.abs().max(b.abs());
    let spec = unit.and_then(|u| parse_unit(u).ok());
    let as_typed = question.iter().flat_map(|w| w.readings.iter().map(|r| r.0).chain(w.parts.iter().copied()));
    if as_typed.into_iter().any(|v| same(v, value.abs())) {
        return true;
    }
    let Some(spec) = spec else { return false };
    question
        .iter()
        .flat_map(Written::si)
        .any(|(v, dims)| dims == Some(spec.dims) && [spec.offset, 0.0].iter().any(|o| same(v, value * spec.scale + o)))
}

/// The lengths of a question in mm, with the ones that share a unit written only once, as in "60 x 40 mm".
pub fn lengths_in_mm(question: &[Written]) -> Vec<f64> {
    let length = parse_unit("mm").map(|u| (u.dims, u.scale)).ok();
    let units: Vec<f64> = question.iter().filter_map(|w| w.unit.filter(|u| length.is_some_and(|(dims, _)| u.dims == dims)).map(|u| u.scale)).collect();
    let mut out = Vec::new();
    for w in question {
        for v in w.readings.iter().map(|r| r.0).chain(w.parts.iter().copied()) {
            out.push(v);
            out.extend(units.iter().filter_map(|scale| length.map(|(_, mm)| v * scale / mm)));
        }
    }
    out
}

/// Compares the numbers of `text` with the results of the engine, its constants and the numbers of the question.
pub fn compare(text: &str, results: &[Known], question: &[Written]) -> NumberCheck {
    let constants: Vec<Known> = CODATA_NAMES
        .iter()
        .filter_map(|name| lookup_codata(name))
        .map(|c| Known { value: c.value, dims: Some(c.dims), loose: 0.0 })
        .collect();
    let mut check = NumberCheck::default();
    for number in &scan(text) {
        let copied = || {
            question.iter().flat_map(Written::si).any(|(value, dims)| match dims {
                Some(_) => number.matches(&Known { value, dims, loose: 0.0 }),
                None => number.shows(value),
            })
        };
        // 3.1 % isn't pi.
        let is_part = number.unit.as_ref().is_some_and(|u| u.dims == ZERO_DIMS);
        let own = constants.iter().filter(|_| !is_part);
        let source = if !number.is_worth_comparing() {
            Source::Skipped
        } else if copied() {
            check.from_question += 1;
            Source::Question
        } else if results.iter().chain(own).any(|k| number.matches(k)) {
            check.from_engine += 1;
            Source::Engine
        } else {
            if !check.unmatched.contains(&number.text) {
                check.unmatched.push(number.text.clone());
            }
            Source::Model
        };
        check.marks.push((number.digits.clone(), source));
    }
    check
}

/// Numbers with decimals or many digits in a formula, such as the 9.81 of `sqrt(L/9.81)`.
pub fn literals(code: &str) -> Vec<(String, f64)> {
    let is_conversion = |v: f64| [60.0, 3600.0, 86400.0, 273.15].contains(&v) || (v.log10().fract() == 0.0);
    scan(code)
        .into_iter()
        .filter(|n| n.precise || n.long)
        .map(|n| (n.text.clone(), n.readings[0].0))
        .filter(|(_, v)| *v > 0.0 && !is_conversion(*v))
        .collect()
}

/// LaTeX and typographic forms of the same thing, in one way of writing them.
fn normalize(text: &str) -> Vec<char> {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code || line.trim_start().starts_with('#') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    for (from, to) in [
        ("{,}", ","),
        ("{.}", "."),
        ("\\times", "×"),
        ("\\cdot", "·"),
        ("\\pm", "±"),
        ("\\mathrm", ""),
        ("\\text", ""),
        ("\\mathbf", ""),
        ("\\operatorname", ""),
        ("\\left", ""),
        ("\\right", ""),
        ("\\Omega", "Ω"),
        ("\\mu", "µ"),
        ("\\circ", "°"),
        ("\\degree", "°"),
        ("\\%", "%"),
        ("\\,", "\u{202f}"),
        ("\\;", " "),
        ("\\:", " "),
        ("\\ ", " "),
        ("~", " "),
        ("−", "-"),
        ("μ", "µ"),
        ("Ω", "Ω"),
        ("^{°}", "°"),
        ("^°", "°"),
        ("º", "°"),
        ("℃", "°C"),
        ("**", ""),
    ] {
        out = out.replace(from, to);
    }
    out.chars().collect()
}

fn superscript(c: char) -> Option<char> {
    "⁰¹²³⁴⁵⁶⁷⁸⁹".chars().position(|s| s == c).and_then(|d| char::from_digit(d as u32, 10)).or(match c {
        '⁻' => Some('-'),
        '⁺' => Some('+'),
        _ => None,
    })
}

/// Units that an answer writes in words and the engine only by their symbol.
const WORDS: &[(&[&str], &str)] = &[
    (&["gramo", "gramos", "gram", "grams"], "g"),
    (&["kilo", "kilos", "kilogramo", "kilogramos", "kilogram", "kilograms"], "kg"),
    (&["metro", "metros", "meter", "meters", "metre", "metres"], "m"),
    (&["centímetro", "centímetros", "centimeter", "centimeters", "centimetre", "centimetres"], "cm"),
    (&["milímetro", "milímetros", "millimeter", "millimeters", "millimetre", "millimetres"], "mm"),
    (&["kilómetro", "kilómetros", "kilometer", "kilometers", "kilometre", "kilometres"], "km"),
    (&["litro", "litros", "liter", "liters", "litre", "litres"], "L"),
    (&["segundo", "segundos", "second", "seconds"], "s"),
    (&["minuto", "minutos"], "min"),
    (&["hora", "horas"], "h"),
    (&["día", "días"], "days"),
    (&["julio", "julios", "joule", "joules"], "J"),
    (&["vatio", "vatios", "watt", "watts"], "W"),
    (&["hercio", "hercios", "hertz"], "Hz"),
];

struct Scanner<'a> {
    c: &'a [char],
    i: usize,
}

impl Scanner<'_> {
    fn at(&self, i: usize) -> char {
        self.c.get(i).copied().unwrap_or('\0')
    }

    fn skip(&mut self, set: &[char]) {
        while set.contains(&self.at(self.i)) {
            self.i += 1;
        }
    }

    /// Digits with their separators, as typed.
    fn digits(&mut self) -> String {
        let start = self.i;
        let mut s = String::new();
        loop {
            let c = self.at(self.i);
            let next_is_digit = self.at(self.i + 1).is_ascii_digit();
            let group = (1..=3).all(|k| self.at(self.i + k).is_ascii_digit()) && !self.at(self.i + 4).is_ascii_digit();
            if c.is_ascii_digit() {
                s.push(c);
            } else if matches!(c, '.' | ',') && next_is_digit {
                s.push(c);
            } else if !matches!(c, '\u{202f}' | '\u{2009}' | '\u{a0}') || !group {
                break;
            }
            self.i += 1;
        }
        let in_list = start > 1 && self.c[start - 1] == ',' && self.c[start - 2].is_ascii_digit();
        if in_list || !is_one_number(&s) {
            // A list without spaces, such as `2.1,3.9,6.2`.
            s.truncate(s.find(',').unwrap_or(s.len()));
            self.i = start + s.len();
        }
        s
    }

    /// `×10^-3`, `·10⁻³` or `e-3` after the digits.
    fn exponent(&mut self) -> Option<i32> {
        let start = self.i;
        if matches!(self.at(self.i), 'e' | 'E') {
            self.i += 1;
        } else {
            self.skip(&[' ', '\u{202f}']);
            if !matches!(self.at(self.i), '×' | '·' | 'x' | '*') {
                self.i = start;
                return None;
            }
            self.i += 1;
            self.skip(&[' ', '\u{202f}']);
            if !(self.at(self.i) == '1' && self.at(self.i + 1) == '0') {
                self.i = start;
                return None;
            }
            self.i += 2;
            if self.at(self.i) == '^' {
                self.i += 1;
            } else if self.at(self.i) == '*' && self.at(self.i + 1) == '*' {
                self.i += 2;
            } else if superscript(self.at(self.i)).is_none() {
                self.i = start;
                return None;
            }
        }
        let braced = matches!(self.at(self.i), '{' | '(');
        self.i += usize::from(braced);
        let mut digits = String::new();
        loop {
            let c = self.at(self.i);
            let c = superscript(c).unwrap_or(c);
            if !(c.is_ascii_digit() || (digits.is_empty() && matches!(c, '-' | '+'))) {
                break;
            }
            digits.push(c);
            self.i += 1;
        }
        self.i += usize::from(braced && matches!(self.at(self.i), '}' | ')'));
        let value = digits.parse().ok();
        if value.is_none() {
            self.i = start;
        }
        value
    }

    /// A unit in words, such as `kilogramos`. The ones with two words, such as `metros por segundo`, are left alone.
    fn unit_in_words(&mut self) -> Option<(String, Unit)> {
        let word = |from: usize| -> String { self.c[from.min(self.c.len())..].iter().take(16).take_while(|c| c.is_alphabetic()).flat_map(|c| c.to_lowercase()).collect() };
        let name = word(self.i);
        let end = self.i + name.chars().count();
        let (_, symbol) = WORDS.iter().find(|(words, _)| words.contains(&name.as_str()))?;
        let next = if self.at(end) == ' ' { word(end + 1) } else { String::new() };
        if ["por", "per", "cuadrado", "cuadrados", "cúbico", "cúbicos", "squared", "cubed"].contains(&next.as_str()) {
            return None;
        }
        let spec = parse_unit(symbol).ok()?;
        self.i = end;
        Some((name, Unit { scale: spec.scale, offset: 0.0, dims: spec.dims }))
    }

    /// The unit that follows, in the words of the engine.
    fn unit(&mut self) -> Option<(String, Unit)> {
        let start = self.i;
        self.skip(&[' ', '\u{202f}', '\u{a0}', '{', '\\', '}', ')']);
        let from = self.i;
        if let Some(found) = self.unit_in_words() {
            return Some(found);
        }
        let mut name = String::new();
        while self.i < from + 24 {
            let c = self.at(self.i);
            match c {
                'Ω' => name.push_str("ohm"),
                '°' if self.at(self.i + 1) == 'C' => {
                    name.push_str("degC");
                    self.i += 1;
                }
                '°' => name.push_str("deg"),
                '·' | '*' => name.push('*'),
                '{' | '}' => {}
                '/' | '^' | '(' | ')' | '%' | 'µ' | '_' => name.push(c),
                '-' if name.ends_with('^') => name.push('-'),
                _ if c.is_ascii_alphabetic() => name.push(c),
                _ if c.is_ascii_digit() && name.ends_with(['^', '-']) => name.push(c),
                _ => match superscript(c) {
                    Some(d) => {
                        if !name.ends_with(['^', '-']) {
                            name.push('^');
                        }
                        name.push(d);
                    }
                    None => break,
                },
            }
            self.i += 1;
        }
        // The text can close a bracket or a formula right after the unit.
        while !name.is_empty() {
            if name == "%" {
                return Some((name, Unit { scale: 0.01, offset: 0.0, dims: ZERO_DIMS }));
            }
            if let Ok(spec) = parse_unit(&name) {
                let offset = if name == "degC" { spec.offset } else { 0.0 };
                return Some((name, Unit { scale: spec.scale, offset, dims: spec.dims }));
            }
            if name.pop().is_some_and(|c| c.is_ascii_alphanumeric()) {
                break;
            }
        }
        self.i = start;
        None
    }
}

/// Whether the separators can belong to a single number, such as `1,234,567.8` or `3,14`.
fn is_one_number(digits: &str) -> bool {
    let grouped = |s: &str, sep: char| {
        let mut parts = s.split(sep);
        parts.next().is_some_and(|p| (1..=3).contains(&p.len())) && parts.all(|p| p.len() == 3)
    };
    let one = |sep: char, other: char| match digits.matches(sep).count() {
        0 => true,
        1 => !digits.contains(other),
        _ => grouped(digits, sep) && !digits.contains(other),
    };
    let both = |decimal: char, sep: char| {
        digits.split_once(decimal).is_some_and(|(whole, rest)| grouped(whole, sep) && rest.chars().all(|c| c.is_ascii_digit()))
    };
    let mixed = digits.contains('.') && digits.contains(',');
    if mixed { both('.', ',') || both(',', '.') } else { one('.', ',') && one(',', '.') }
}

/// `1.234,5` and friends: every value the digits can stand for, with the size of the last digit.
fn read(digits: &str) -> Vec<(f64, f64)> {
    let parse = |decimal: Option<char>| -> Option<(f64, f64)> {
        let plain: String =
            digits.chars().filter_map(|c| if Some(c) == decimal { Some('.') } else { c.is_ascii_digit().then_some(c) }).collect();
        let places = plain.split_once('.').map_or(0, |(_, d)| d.len());
        Some((plain.parse().ok()?, 10f64.powi(-(places as i32))))
    };
    let count = |c: char| digits.matches(c).count();
    let last = digits.rfind(['.', ',']).map(|at| (digits.as_bytes()[at] as char, digits.len() - at - 1));
    let readings = match last {
        None => vec![parse(None)],
        Some((sep, _)) if count('.') > 0 && count(',') > 0 => vec![parse(Some(sep))],
        Some((sep, _)) if count(sep) > 1 => vec![parse(None)],
        Some((',', 3)) if !digits.starts_with('0') => vec![parse(Some(',')), parse(None)],
        // In Spanish 102.000 g are a hundred and two kilos. With one digit before, as in 2.416 s, it is a decimal.
        Some(('.', 3)) if !digits.starts_with('0') && (digits.len() > 5 || digits.ends_with('0')) => vec![parse(Some('.')), parse(None)],
        Some((sep, _)) => vec![parse(Some(sep))],
    };
    readings.into_iter().flatten().collect()
}

/// Every number of a text, without the ones that belong to a name, an exponent or an index.
pub fn scan(text: &str) -> Vec<Written> {
    let c = normalize(text);
    let mut s = Scanner { c: &c, i: 0 };
    let mut out: Vec<Written> = Vec::new();
    // How many numbers of a list, such as `1, 2, 3 s`, wait for the unit of the last one.
    let mut in_list = 0;
    let mut last_end = 0;
    // Set after `±`, when the first number takes the unit written after the second.
    let mut waits_for_unit = false;
    while s.i < c.len() {
        if !c[s.i].is_ascii_digit() {
            s.i += 1;
            continue;
        }
        let start = s.i;
        let before = if start > 0 { c[start - 1] } else { ' ' };
        let two_before = if start > 1 { c[start - 2] } else { ' ' };
        let in_name = before.is_ascii_alphabetic() || before == '_' || (before == '{' && two_before == '_');
        let raised = before == '^'
            || (matches!(before, '{' | '-' | '(') && two_before == '^')
            || (before == '*' && two_before == '*')
            || (before == '-' && two_before == '{' && start > 2 && c[start - 3] == '^');
        let digits = s.digits();
        let written: String = c[start..s.i].iter().collect();
        if in_name || raised {
            while s.at(s.i).is_ascii_alphanumeric() || s.at(s.i) == '_' {
                s.i += 1;
            }
            continue;
        }
        let exponent = s.exponent();
        let end = s.i;
        let mut shown: String = c[start..end].iter().collect();
        let unit = s.unit();
        let negative = before == '-' && !(two_before.is_alphanumeric() || matches!(two_before, ')' | '}'));
        let factor = 10f64.powi(exponent.unwrap_or(0));
        let readings: Vec<(f64, f64)> = read(&digits).into_iter().map(|(v, step)| (v * factor, step * factor)).collect();
        if readings.is_empty() {
            continue;
        }
        if waits_for_unit {
            if let (Some(first), Some((name, u))) = (out.last_mut(), &unit) {
                if first.unit.is_none() {
                    first.unit = Some(*u);
                    first.text = format!("{} {}", first.text, pretty(name));
                }
            }
        }
        if let Some((name, _)) = &unit {
            shown = format!("{shown} {}", pretty(name));
        }
        if negative {
            shown.insert(0, '-');
        }
        let between = &c[last_end..start];
        let goes_on = between.contains(&',') && between.iter().all(|c| matches!(c, ',' | ' ' | '\u{202f}'));
        in_list = if goes_on { in_list } else { 0 };
        if let Some((_, u)) = &unit {
            let n = out.len();
            out[n - in_list.min(n)..].iter_mut().for_each(|w| w.unit = Some(*u));
            in_list = 0;
        } else {
            in_list += 1;
        }
        last_end = s.i;
        let mut ahead = s.i;
        while matches!(s.at(ahead), ' ' | '\u{202f}') {
            ahead += 1;
        }
        waits_for_unit = s.at(ahead) == '±' || (s.at(ahead) == '+' && s.at(ahead + 1) == '/');
        out.push(Written {
            text: shown,
            digits: written,
            negative,
            unit: unit.map(|u| u.1),
            precise: exponent.is_some() || digits.contains(['.', ',']),
            long: digits.chars().filter(char::is_ascii_digit).count() >= 3,
            parts: digits.split(',').filter_map(|p| p.parse().ok()).collect(),
            readings,
        });
    }
    out
}

/// The unit as a person writes it.
fn pretty(name: &str) -> String {
    name.replace("degC", "°C").replace("ohm", "Ω").replace("deg", "°").replace("^2", "²").replace("^3", "³").replace('*', "·")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pendulum of the examples: L = 145 ± 0.4 cm.
    fn pendulum() -> Vec<Known> {
        vec![
            Known::engine(1.45, Some("m")),
            Known::engine(0.004, Some("m")),
            Known::engine(2.4160358418, Some("s")),
            Known::engine(0.0033324632, Some("s")),
            Known::engine(0.0013793103, None),
        ]
    }

    fn check(text: &str) -> NumberCheck {
        compare(text, &pendulum(), &scan("A pendulum has L = 145 +/- 0.4 cm. Find T."))
    }

    #[test]
    fn results_match_when_rounded_cut_or_converted() {
        for text in [
            "T = 2.416 s",
            "T = 2.4160 ± 0.0033 s",
            "T = (2.416 ± 0.003) s",
            r"\[ T = 2.4160\,\text{s} \pm 3.3 \times 10^{-3}\,\text{s} \]",
            "el periodo es 2,416 s, o sea 2416,04 ms",
            "una incertidumbre relativa del 0,138 %",
            "With **2.416 s** the period, in minutes 0.04027 min",
        ] {
            let c = check(text);
            assert!(c.unmatched.is_empty() && c.from_engine > 0, "{text}: {c:?}");
        }
    }

    #[test]
    fn wrong_numbers_are_named() {
        for (text, wrong) in [
            ("T = 2.42 m", "2.42 m"),
            ("T = 2.461 s", "2.461 s"),
            ("T = 24.16 s", "24.16 s"),
            ("T = 2.416 ms", "2.416 ms"),
            ("T = -2.416 s", "-2.416 s"),
            ("la frecuencia es 0,414 Hz", "0,414 Hz"),
            ("145.0 % more", "145.0 %"),
        ] {
            assert_eq!(check(text).unmatched, [wrong], "{text}");
        }
    }

    #[test]
    fn a_count_is_not_a_speed() {
        // 2 m/s is 7.2 km/h, but these are 2 degrees of freedom.
        let results = [Known::engine(1.94, Some("m/s")), Known::engine(2.0, None), Known::engine(0.0024, None)];
        assert_eq!(compare("about 7.2 km/h", &results, &[]).unmatched, ["7.2 km/h"]);
        assert_eq!(compare("2.4 ms", &results, &[]).from_engine, 1);
        // Nor are 1.05 radians 1.05 degrees, and a formula can give the degrees.
        let turns = [Known::engine(1.05, Some("dimensionless")), Known::engine(36.9, Some("dimensionless"))];
        assert_eq!(compare("1.05°, 60.2° and 36.9°", &turns, &[]).unmatched, ["1.05 °"]);
    }

    #[test]
    fn numbers_of_the_question_and_constants_are_known() {
        let c = check("With L = 145 cm (1.45 m) and g = 9.80665 m/s², or 9.81 m/s^2, T = 2.416 s.");
        assert_eq!((c.from_question, c.from_engine, c.unmatched.len()), (2, 3, 0), "{c:?}");
        assert_eq!(compare("Rise: 7,5 km", &[], &scan("sube 7.5 km")).from_question, 1);
    }

    #[test]
    fn structure_is_not_a_number_to_compare() {
        let c = check("1. H2O and T_1, x^2, 10^{-3}, 2π, CODATA 2022, v0.\n2. Measure 3 times.\n```\n4.56 V\n```\n### 2.1 Data");
        assert_eq!((c.from_engine, c.from_question, c.unmatched.len()), (0, 0, 0), "{c:?}");
        assert!(c.marks.iter().all(|(_, source)| *source == Source::Skipped), "{c:?}");
    }

    #[test]
    fn thousands_and_powers() {
        let known = [Known::engine(299792458.0, Some("m/s")), Known::engine(515.0, Some("m/s"))];
        for text in ["299,792,458 m/s", "299\u{202f}792\u{202f}458 m/s", "2.998·10⁸ m/s", "2.998e8 m/s", "299.792.458 m/s", "515 m/s", "0.515 km/s"] {
            assert!(compare(text, &known, &[]).unmatched.is_empty(), "{text}");
        }
        let solid = [Known::engine(102_000.0, Some("g")), Known::engine(37_770.0, Some("cm^3"))];
        assert_eq!(compare("La pieza pesa **102.000 g** y su volumen es de 37.770 cm³.", &solid, &[]).from_engine, 2);
        assert_eq!(compare("Pesa 103.000 g", &solid, &[]).unmatched, ["103.000 g"]);
    }

    #[test]
    fn a_unit_can_be_a_word() {
        let known = [Known::engine(1.4687, Some("kg")), Known::engine(763.41, Some("s"))];
        for text in ["pesa 1469 gramos", "**1.47 kilogramos**", "tarda 12.72 minutos", "about 763.4 seconds"] {
            assert_eq!(compare(text, &known, &[]).from_engine, 1, "{text}");
        }
        for (text, wrong) in [("pesa 1.47 gramos", "1.47 gramos"), ("va a 1.47 metros por segundo", "1.47")] {
            assert_eq!(compare(text, &known[1..], &[]).unmatched, [wrong], "{text}");
        }
    }

    #[test]
    fn a_list_shares_its_unit() {
        let question = scan("t = 1, 2, 3, 4 s and d = 2.1, 3.9 m");
        assert_eq!(compare("7.2 km/h", &[], &question).unmatched, ["7.2 km/h"]);
        assert_eq!(compare("2.0 s, 210 cm and 3.9 m", &[], &question).from_question, 3);
        assert_eq!(compare("4.0 m", &[], &question).unmatched, ["4.0 m"]);
    }

    #[test]
    fn lists_without_spaces() {
        let question = scan("x = 1,2,3,4 s; y = 2.1,3.9,6.2 m; z = [120,140,160]; w=1.234,56");
        for v in [1.0, 2.0, 4.0, 2.1, 3.9, 6.2, 1234.56] {
            assert!(is_in(&question, v, None), "{v}");
        }
        assert!(!is_in(&question, 1234.0, None));
    }

    #[test]
    fn temperatures_keep_their_zero() {
        let known = [Known::engine(298.15, Some("K"))];
        assert!(compare("25.0 °C, that is 298.15 K", &known, &[]).unmatched.is_empty());
        assert_eq!(compare("26.0 °C", &known, &[]).unmatched, ["26.0 °C"]);
    }

    #[test]
    fn inputs_are_found_in_the_question_in_any_unit() {
        let question = scan("R = 4.7 kΩ, C = 100 µF, T = 25 °C, L = 145 cm");
        assert!(is_in(&question, 4700.0, Some("ohm")));
        assert!(is_in(&question, 0.0001, Some("F")));
        assert!(is_in(&question, 25.0, Some("degC")));
        assert!(is_in(&question, 1.45, Some("m")));
        assert!(!is_in(&question, 0.0289, Some("kg/mol")));
    }

    #[test]
    fn literals_of_a_formula() {
        let names = |code| literals(code).into_iter().map(|l| l.0).collect::<Vec<_>>();
        assert_eq!(names("2*pi*sqrt(L/9.81)"), ["9.81"]);
        assert!(names("t2 = L*1e-3 + T**2/2 + molar_mass(N2)*1000").is_empty());
    }

    #[test]
    fn every_number_of_the_text_has_its_source() {
        let check = compare("T² = 4π²/g·L gives **2.416 s** for 145 cm, 3.1 % more.", &pendulum(), &scan("L = 145 cm"));
        let marks: Vec<(&str, Source)> = check.marks.iter().map(|(t, s)| (t.as_str(), *s)).collect();
        assert_eq!(marks, [("4", Source::Skipped), ("2.416", Source::Engine), ("145", Source::Question), ("3.1", Source::Model)]);
    }
}
