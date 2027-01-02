//! The algebra of a law: a model writes it as a book has it, T = 2*pi*sqrt(L/g), and Lab solves it for what the line
//! gives. Small models know the law and slip when they turn it around: one wrote g = f_slope/4 three times in a row.

use std::collections::BTreeMap;

/// A product: a number and its names, each one with its power. `sin(i)` counts as a name.
#[derive(Debug, Clone, PartialEq)]
struct Term {
    number: f64,
    names: BTreeMap<String, f64>,
}

type Sum = Vec<Term>;

const POWER: f64 = 1e-9;

impl Term {
    fn number(number: f64) -> Self {
        Self { number, names: BTreeMap::new() }
    }

    fn name(name: &str) -> Self {
        Self { number: 1.0, names: [(name.to_string(), 1.0)].into() }
    }

    fn times(&self, other: &Term) -> Term {
        let mut out = self.clone();
        out.number *= other.number;
        for (name, power) in &other.names {
            *out.names.entry(name.clone()).or_default() += power;
        }
        out.names.retain(|_, p| p.abs() > POWER);
        out
    }

    fn to(&self, power: f64) -> Option<Term> {
        let number = self.number.powf(power);
        number.is_finite().then(|| Term { number, names: self.names.iter().map(|(n, p)| (n.clone(), p * power)).collect() })
    }

    /// The logarithm of a number, as text: -log(2) for a half.
    fn log(&self) -> String {
        let n = self.number;
        if n < 1.0 { format!("(-log({}))", 1.0 / n) } else { format!("log({n})") }
    }

    fn power_of(&self, name: &str) -> f64 {
        self.names.get(name).copied().unwrap_or(0.0)
    }

    /// As CGRM reads it: `4*pi**2/f_slope`.
    fn written(&self) -> String {
        let part = |name: &str, p: f64| {
            let p = (p * 1e9).round() / 1e9;
            if p == 1.0 {
                name.to_string()
            } else if p == 0.5 {
                format!("sqrt({name})")
            } else if p.fract() == 0.0 {
                format!("{name}**{p}")
            } else {
                // A third has no exact decimal.
                (2..=12).map(f64::from).find(|d| (p * d - (p * d).round()).abs() < 1e-6).map_or(format!("{name}**{p}"), |d| format!("{name}**({}/{d})", (p * d).round()))
            }
        };
        let side = |up: bool| self.names.iter().filter(|(_, p)| (**p > 0.0) == up).map(|(n, p)| part(n, p.abs())).collect::<Vec<_>>();
        let (up, down) = (side(true), side(false));
        let sign = if self.number < 0.0 { "-" } else { "" };
        let size = self.number.abs();
        // 1/4 and not 0.25
        let (times, over) = if size < 1.0 && (1.0 / size - (1.0 / size).round()).abs() < 1e-9 { (1.0, (1.0 / size).round()) } else { (size, 1.0) };
        let list = |n: f64, names: Vec<String>| if n == 1.0 { names } else { [vec![n.to_string()], names].concat() };
        let (up, down) = (list(times, up), list(over, down));
        let top = if up.is_empty() { "1".to_string() } else { up.join("*") };
        match down.as_slice() {
            [] => format!("{sign}{top}"),
            [one] => format!("{sign}{top}/{one}"),
            many => format!("{sign}{top}/({})", many.join("*")),
        }
    }
}

fn plus(a: Sum, b: Sum, sign: f64) -> Sum {
    let mut out = a;
    for mut t in b {
        t.number *= sign;
        match out.iter_mut().find(|o| o.names.len() == t.names.len() && o.names.iter().all(|(n, p)| (t.power_of(n) - p).abs() < POWER)) {
            Some(same) => same.number += t.number,
            None => out.push(t),
        }
    }
    out.retain(|t| t.number != 0.0);
    out
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn next(&mut self) -> u8 {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        self.text.get(self.at).copied().unwrap_or(0)
    }

    fn sum(&mut self) -> Option<Sum> {
        let mut out = self.product()?;
        while matches!(self.next(), b'+' | b'-') {
            let sign = if self.text[self.at] == b'+' { 1.0 } else { -1.0 };
            self.at += 1;
            let more = self.product()?;
            out = plus(out, more, sign);
        }
        Some(out)
    }

    fn product(&mut self) -> Option<Sum> {
        let mut out = self.signed()?;
        while matches!(self.next(), b'*' | b'/') {
            let over = self.text[self.at] == b'/';
            self.at += 1;
            let by = self.signed()?;
            let by = if over { vec![single(&by)?.to(-1.0)?] } else { by };
            let mut all = Sum::new();
            for a in &out {
                all = plus(all, by.iter().map(|b| a.times(b)).collect(), 1.0);
            }
            out = all;
        }
        Some(out)
    }

    fn signed(&mut self) -> Option<Sum> {
        if self.next() == b'-' {
            self.at += 1;
            let inside = self.signed()?;
            return Some(plus(Vec::new(), inside, -1.0));
        }
        let base = self.atom()?;
        if self.next() == b'*' && self.text.get(self.at + 1) == Some(&b'*') {
            self.at += 2;
            self.next();
            let from = self.at;
            let power = self.signed()?;
            let power = match (power.as_slice(), base.as_slice()) {
                ([t], _) if t.names.is_empty() => t.number,
                // (1/2)**(t/T), which is the same as exp(t/T*log(1/2))
                (_, [b]) if b.names.is_empty() && b.number > 0.0 => {
                    let text = std::str::from_utf8(&self.text[from..self.at]).ok()?;
                    return Some(vec![Term::name(&format!("exp(({text})*{})", Term::number(b.number).log()))]);
                }
                _ => return None,
            };
            return match base.as_slice() {
                [t] => Some(vec![t.to(power)?]),
                // (a + b)**2
                _ if power == 2.0 => {
                    let mut all = Sum::new();
                    for a in &base {
                        all = plus(all, base.iter().map(|b| a.times(b)).collect(), 1.0);
                    }
                    Some(all)
                }
                _ => None,
            };
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<Sum> {
        let first = self.next();
        let start = self.at;
        if first == b'(' {
            self.at += 1;
            let inside = self.sum()?;
            return (self.next() == b')').then(|| {
                self.at += 1;
                inside
            });
        }
        if first.is_ascii_digit() || first == b'.' {
            let exponent = |t: &[u8], i: usize| matches!(t[i], b'e' | b'E') && t.get(i + 1).is_some_and(|c| c.is_ascii_digit() || (matches!(c, b'-' | b'+') && t.get(i + 2).is_some_and(u8::is_ascii_digit)));
            while self.at < self.text.len() && (self.text[self.at].is_ascii_digit() || self.text[self.at] == b'.') {
                self.at += 1;
            }
            if self.at < self.text.len() && exponent(self.text, self.at) {
                self.at += 2;
                while self.at < self.text.len() && self.text[self.at].is_ascii_digit() {
                    self.at += 1;
                }
            }
            return Some(vec![Term::number(std::str::from_utf8(&self.text[start..self.at]).ok()?.parse().ok()?)]);
        }
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || !c.is_ascii()) {
            self.at += 1;
        }
        let name = std::str::from_utf8(&self.text[start..self.at]).ok()?.to_string();
        if name.is_empty() {
            return None;
        }
        if self.next() != b'(' {
            return Some(vec![Term::name(&name)]);
        }
        self.at += 1;
        let from = self.at;
        let inside = self.sum()?;
        if self.next() != b')' {
            return None;
        }
        let text: String = std::str::from_utf8(&self.text[from..self.at]).ok()?.chars().filter(|c| !c.is_whitespace()).collect();
        self.at += 1;
        if name == "sqrt" {
            return Some(vec![single(&inside)?.to(0.5)?]);
        }
        Some(vec![Term::name(&format!("{name}({text})"))])
    }
}

fn single(sum: &Sum) -> Option<Term> {
    match sum.as_slice() {
        [t] => Some(t.clone()),
        _ => None,
    }
}

fn read(text: &str) -> Option<Sum> {
    let mut r = Reader { text: text.as_bytes(), at: 0 };
    let out = r.sum()?;
    (r.next() == 0).then_some(out)
}

/// N = N0*exp(-t/tau) as log(N) = log(N0) - t/tau, for a line of log(N).
fn in_logs(all: &Sum, v: &str) -> Option<Sum> {
    let [a, b] = all.as_slice() else { return None };
    let mut one = a.times(&b.to(-1.0)?);
    one.number = -one.number;
    let p = one.power_of(v);
    one = one.to(1.0 / p).filter(|t| t.number > 0.0)?;
    let mut out = vec![Term::name(&format!("log({v})"))];
    if one.number != 1.0 {
        out = plus(out, read(&Term::number(one.number).log())?, 1.0);
    }
    for (name, p) in one.names.iter().filter(|(n, _)| *n != v) {
        let mut part = match name.strip_prefix("exp(") {
            Some(inside) => read(inside.strip_suffix(')')?)?,
            None => vec![Term::name(&format!("log({name})"))],
        };
        part.iter_mut().for_each(|t| t.number *= p);
        out = plus(out, part, 1.0);
    }
    Some(out)
}

/// The line that a law makes of two lists, for a question that names none: T**2 against L.
pub fn line(law: &str, x: &str, y: &str) -> Option<(String, String)> {
    let (left, right) = law.split_once('=')?;
    let all = plus(read(left)?, read(right)?, -1.0);
    let side = |name: &str, p: f64| Term { number: 1.0, names: [(name.to_string(), p)].into() }.written();
    // z = u*sqrt(s) + k: each list has one power, and they are never in the same part.
    let power = |v: &str, other: &str| {
        let mut with = all.iter().filter(|t| t.power_of(v) != 0.0);
        let first = with.next()?.power_of(v);
        (with.all(|t| t.power_of(v) == first) && all.iter().all(|t| t.power_of(v) == 0.0 || t.power_of(other) == 0.0)).then_some(first)
    };
    if all.len() > 2 {
        return Some((side(x, power(x, y)?), side(y, power(y, x)?)));
    }
    let [a, b] = all.as_slice() else { return None };
    let one = a.times(&b.to(-1.0)?);
    let (a, b) = (one.power_of(y), one.power_of(x));
    if a == 0.0 || b == 0.0 {
        return None;
    }
    let power = -b / a;
    let q = (1..=3).map(f64::from).find(|q| (power * q - (power * q).round()).abs() < 1e-6)?;
    Some((side(x, (power * q).round()), side(y, q)))
}

/// The names in a text, without the ones of functions.
pub fn names_in(text: &str) -> Vec<String> {
    let c: Vec<char> = text.chars().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < c.len() {
        let start = i;
        while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
            i += 1;
        }
        let function = c[i..].iter().find(|c| !c.is_whitespace()) == Some(&'(');
        if i > start && !c[start].is_ascii_digit() && !function {
            out.push(c[start..i].iter().collect());
        }
        i = i.max(start + 1);
    }
    out
}

/// A law with another name for one of the lists, such as t = sqrt(2*d/g) where the heights are h. The line says which
/// name it is: with g in the place of h there would be no line.
pub fn with_names(law: &str, (a, b): (&str, &str), fit: Option<(&str, &str)>, known: &dyn Fn(&str) -> bool) -> Option<Result<String, String>> {
    let names = names_in(law);
    let has = |n: &str| names.iter().any(|m| m == n);
    let missing = match (has(a), has(b)) {
        (true, false) => b,
        (false, true) => a,
        (false, false) if !law.contains("f_") && names.iter().filter(|n| *n != "pi").count() > 2 && !names.iter().any(|n| !["pi", "g_0"].contains(&n.as_str()) && known(n)) => {
            // P and d of a book are the pressure and the depth of the table.
            let letter = |list: &str| {
                let first = list.chars().next().filter(|_| list.chars().count() > 1)?.to_lowercase().to_string();
                let mut same: Vec<&String> = names.iter().filter(|n| n.to_lowercase() == first).collect();
                same.dedup();
                if let [one] = same[..] { Some(one.clone()) } else { None }
            };
            let named = letter(a).zip(letter(b)).map(|(p, q)| renamed(&renamed(law, &p, a), &q, b));
            let fits = |law: &String| fit.is_none_or(|(x, y)| matches!(solve(law, x, y, "f", known), Some(Ok(_))));
            return Some(named.filter(fits).ok_or(format!("My lists are called {a} and {b}. Write the law again with those names.")));
        }
        _ => return None,
    };
    let mut strange: Vec<&String> = names.iter().filter(|n| !known(n) && !n.starts_with("f_")).collect();
    strange.dedup();
    if strange.len() < 2 {
        return None;
    }
    // With no line, more than one of them can be the list.
    let solves = |law: &String| fit.is_some_and(|(x, y)| matches!(solve(law, x, y, "f", known), Some(Ok(_))));
    let fits: Vec<String> = strange.iter().map(|n| renamed(law, n, missing)).filter(solves).collect();
    Some(match fits.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(format!("The lists are {a} and {b}, and that law has no {missing}. Write it again with my names.")),
    })
}

pub fn renamed(text: &str, from: &str, to: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find(from) {
        let end = i + from.len();
        let whole = !rest[..i].ends_with(word) && !rest[end..].starts_with(word) && (i > 0 || !out.ends_with(word));
        out.push_str(&rest[..i]);
        out.push_str(if whole { to } else { from });
        rest = &rest[end..];
    }
    out + rest
}

/// What a law and the line of `y` against `x` say of the names that nobody knows: `g = 4*pi**2/f_slope`.
/// `Err` is what the model has to hear, and nothing at all comes of a formula that is no law of these data.
pub fn solve(law: &str, x: &str, y: &str, fit: &str, known: &dyn Fn(&str) -> bool) -> Option<Result<Vec<String>, String>> {
    let (left, right) = law.split_once('=')?;
    let (ex, ey) = (single(&read(x)?)?, single(&read(y)?)?);
    // The one name of each side of the line: T of T**2, or sin(i).
    let of = |t: &Term| if t.names.len() == 1 && t.number == 1.0 { t.names.iter().next().map(|(n, p)| (n.clone(), *p)) } else { None };
    let ((vx, px), (vy, py)) = (of(&ex)?, of(&ey)?);
    let mut all = plus(read(left)?, read(right)?, -1.0);
    if let Some(v) = vy.strip_prefix("log(").and_then(|v| v.strip_suffix(')')) {
        if all.iter().any(|t| t.power_of(v) != 0.0) {
            all = in_logs(&all, v)?;
        }
    }
    let has = |v: &str| all.iter().any(|t| t.power_of(v) != 0.0);
    if !has(&vx) || !has(&vy) {
        return None;
    }
    let unknown = |t: &Term| t.names.keys().filter(|n| !known(n) && !n.contains('(')).cloned().collect::<Vec<_>>();
    let from = |t: Term, given: &str| {
        // t is the same as `given`.
        let names = unknown(&t);
        match names.as_slice() {
            [] => None,
            [one] => {
                let p = t.power_of(one);
                let mut rest = t.clone();
                rest.names.remove(one);
                let value = Term::name(given).times(&rest.to(-1.0)?).to(1.0 / p)?;
                Some(Ok(format!("{one} = {}", value.written())))
            }
            many => Some(Err(format!("In {} nobody gave {}: write the value of what my question gives, and leave only one name to find.", law.trim(), many.join(" nor ")))),
        }
    };
    let (slope, cut) = (format!("{fit}_slope"), format!("{fit}_intercept"));
    let no_line = || Some(Err(format!("{} is not a line of {y} against {x}: write the law again as a book has it.", law.trim())));
    // y**a times x**b times the rest is the same as 1.
    if let [a, b] = all.as_slice() {
        let one = a.times(&b.to(-1.0)?);
        let (a, b) = (one.power_of(&vy) / py, one.power_of(&vx) / px);
        if a != 0.0 && b != 0.0 {
            if (a + b).abs() > 1e-6 {
                return no_line();
            }
            let mut rest = Term { number: -one.number, names: one.names.clone() };
            rest.names.remove(&vx);
            rest.names.remove(&vy);
            // (y/x)**a * rest = 1
            return from(rest.to(-1.0 / a)?, &slope).map(|r| r.map(|f| vec![f]));
        }
    }
    // cy*y + cx*x + c = 0
    let without = |t: &Term, v: &str| {
        let mut t = t.clone();
        t.names.remove(v);
        t
    };
    let (mut cy, mut cx, mut c) = (Vec::new(), Vec::new(), Vec::new());
    for t in &all {
        let (a, b) = (t.power_of(&vy), t.power_of(&vx));
        match ((a - py).abs() < POWER, (b - px).abs() < POWER) {
            (true, false) if b == 0.0 => cy.push(without(t, &vy)),
            (false, true) if a == 0.0 => cx.push(without(t, &vx)),
            _ if a == 0.0 && b == 0.0 => c.push(t.clone()),
            _ => return no_line(),
        }
    }
    let (Some(cy), Some(cx)) = (single(&cy), single(&cx)) else { return no_line() };
    let over = |t: &Term| {
        let mut out = t.times(&cy.to(-1.0)?);
        out.number = -out.number;
        Some(out)
    };
    let mut found = vec![from(over(&cx)?, &slope)];
    if let Some(c) = single(&c) {
        found.push(from(over(&c)?, &cut));
    }
    let found: Vec<Result<String, String>> = found.into_iter().flatten().collect();
    (!found.is_empty()).then(|| found.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(law: &str, x: &str, y: &str, given: &[&str]) -> Option<Result<Vec<String>, String>> {
        let known = |n: &str| given.contains(&n) || n == "pi" || n.starts_with("f_");
        solve(law, x, y, "f", &known)
    }

    fn one(law: &str, x: &str, y: &str, given: &[&str]) -> String {
        with(law, x, y, given).unwrap().unwrap().join("; ")
    }

    #[test]
    fn a_law_of_a_book_is_solved_for_what_nobody_knows() {
        for law in ["T = 2*pi*sqrt(L/g)", "T**2 = (4*pi**2/g)*L", "g = 4*pi**2*L/T**2", "T = 2*pi*(L/g)**0.5"] {
            assert_eq!(one(law, "L", "T**2", &[]), "g = 4*pi**2/f_slope", "{law}");
        }
        assert_eq!(one("T = 2*pi*sqrt(m/k)", "m", "T**2", &[]), "k = 4*pi**2/f_slope");
        assert_eq!(one("h = g*t**2/2", "h", "t**2", &[]), "g = 2/f_slope");
        assert_eq!(one("h = (1/2)*g*t**2", "t**2", "h", &[]), "g = 2*f_slope");
        assert_eq!(one("E = C*V**2/2", "V**2", "E", &[]), "C = 2*f_slope");
        assert_eq!(one("V = I*R", "V", "I", &[]), "R = 1/f_slope");
        assert_eq!(one("E = ((1)/(2))*C*V**2", "V**2", "E", &[]), "C = 2*f_slope");
        assert_eq!(one("T**(2) = ((4*pi**2)/(g)) * L", "L", "T**2", &[]), "g = 4*pi**2/f_slope");
        assert_eq!(one("nu = sqrt(F/mu)/(2*d)", "F", "nu**2", &["d"]), "mu = 1/(4*d**2*f_slope)");
        assert_eq!(one("sin(i) = n*sin(r)", "sin(r)", "sin(i)", &[]), "n = f_slope");
        assert_eq!(one("P**2 = K*a**3", "a**3", "P**2", &[]), "K = f_slope");
        assert_eq!(one("v = (Q*r)**(1/3)", "r", "v**3", &[]), "Q = f_slope");
    }

    #[test]
    fn a_law_with_a_part_that_stays_uses_the_intercept_too() {
        assert_eq!(one("1/f = 1/p + 1/q", "1/p", "1/q", &[]), "f = 1/f_intercept");
        assert_eq!(one("z = u*sqrt(s) + k", "sqrt(s)", "z", &[]), "u = f_slope; k = f_intercept");
        assert_eq!(one("V = E - I*r", "I", "V", &[]), "r = -f_slope; E = f_intercept");
        assert_eq!(one("h = h0 - v*t", "t", "h", &["h0"]), "v = -f_slope");
        assert_eq!(one("log(N) = log(N0) - k*t", "t", "log(N)", &[]), "k = -f_slope");
        assert_eq!(one("N = N0*exp(-k*t)", "t", "log(N)", &[]), "k = -f_slope");
        assert_eq!(one("N = N0*exp(-t/tau)", "t", "log(N)", &[]), "tau = -1/f_slope");
        assert_eq!(one("N = N0*2**(-t/T)", "t", "log(N)", &[]), "T = -log(2)/f_slope");
        assert_eq!(one("N = N0 * (1/2) ** (t/T)", "t", "log(N)", &[]), "T = -log(2)/f_slope");
    }

    #[test]
    fn a_law_says_which_line_to_fit() {
        let of = |law: &str, x: &str, y: &str| line(law, x, y).map(|(x, y)| format!("{y} against {x}"));
        assert_eq!(of("T = 2*pi*sqrt(L/g)", "L", "T").as_deref(), Some("T**2 against L"));
        assert_eq!(of("s = a*t**2/2", "t", "s").as_deref(), Some("s against t**2"));
        assert_eq!(of("P*V = C", "V", "P").as_deref(), Some("P against 1/V"));
        assert_eq!(of("z = u*sqrt(s) + k", "s", "z").as_deref(), Some("z against sqrt(s)"));
        assert_eq!(of("1/f = 1/p + 1/q", "p", "q").as_deref(), Some("1/q against 1/p"));
        assert_eq!(of("z = u*s + k*s**2", "s", "z"), None);
    }

    #[test]
    fn a_law_with_another_name_for_a_list_is_understood() {
        let known = |n: &str| ["h", "t", "pi", "m"].contains(&n);
        let of = |law: &str| with_names(law, ("h", "t"), Some(("h", "t**2")), &known);
        assert_eq!(of("t = sqrt(2*d/g)"), Some(Ok("t = sqrt(2*h/g)".into())));
        assert_eq!(of("y = g*t**2/2"), Some(Ok("h = g*t**2/2".into())));
        assert_eq!(of("h = g*t**2/2"), None);
        assert_eq!(of("v = g*t"), Some(Err("The lists are h and t, and that law has no h. Write it again with my names.".into())));
        assert_eq!(of("g = 2/f_slope"), None);
        let book = with_names("P = rho*g_0*d + P0", ("depth", "pressure"), Some(("depth", "pressure")), &|n| ["depth", "pressure"].contains(&n));
        assert!(matches!(book, Some(Err(_))), "nobody gave g_0 here");
        let book = with_names("P = rho*9.81*d + P0", ("depth", "pressure"), Some(("depth", "pressure")), &|n| ["depth", "pressure"].contains(&n));
        assert_eq!(book, Some(Ok("pressure = rho*9.81*depth + P0".into())));
        assert_eq!(of("C = Q/dT"), Some(Err("My lists are called h and t. Write the law again with those names.".into())));
        let why = "The lists are h and t, and that law has no h. Write it again with my names.";
        assert_eq!(with_names("t = sqrt(2*d/g)", ("h", "t"), None, &known), Some(Err(why.into())));
    }

    #[test]
    fn what_is_no_law_of_the_line_is_told() {
        assert!(with("T = 2*pi*sqrt(g/L)", "L", "T**2", &[]).unwrap().unwrap_err().contains("is not a line of T**2 against L"));
        assert!(with("T = 2*pi*L/g", "L", "T**2", &[]).unwrap().is_err());
        assert!(with("nu = sqrt(F/mu)/(2*d)", "F", "nu**2", &[]).unwrap().unwrap_err().contains("nobody gave d nor mu"));
        // Formulas that don't speak of both lists are left as they are.
        for other in ["g = 4*pi**2/f_slope", "a = mean(T)", "T2 = T**2", "x", "g = ", "q = 1/(1/f - 1/p)"] {
            assert_eq!(with(other, "L", "T**2", &[]), None, "{other}");
        }
        assert_eq!(names_in("2*pi*sqrt(L/g) + 3e5*ñu_1"), ["pi", "L", "g", "ñu_1"]);
    }
}
