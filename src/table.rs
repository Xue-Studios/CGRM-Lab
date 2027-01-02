//! The measurements that a question brings, read without a model: `T = 1.20, 1.35, 1.47 s, each ± 0.01 s`, a list with
//! its unit in front, or the columns of a spreadsheet. A model that copies them spends its time on it, and can slip.

use cgrm::science::{lookup_codata, parse_unit};

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub values: Vec<f64>,
    /// One margin for each value, or one for all of them.
    pub err: Vec<f64>,
    pub unit: Option<String>,
}

/// Fewer numbers than these in a row are not a list of measurements.
const LEAST: usize = 3;

/// Names that a formula already has.
const TAKEN: &[&str] = &[
    "pi", "e", "mean", "median", "stdev", "pstdev", "sem", "sum", "len", "min", "max", "abs", "sqrt", "exp", "log", "log10", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh",
    "tanh", "gamma", "erf", "solve", "integrate", "fit_line", "fit_poly", "fit_curve", "t_test", "anova", "in", "and", "or", "not", "if", "else",
];

/// Words that parse as a unit and are words: 1, 2, 3 a la vez.
const WORDS: &[&str] = &["a", "y", "e", "o", "u", "en", "de", "con", "and", "in", "at", "is", "as", "to", "each", "cada", "con", "para", "the", "for", "are", "d"];

pub fn unit_of(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches(['.', ',', ';', ':']).replace('²', "^2").replace('³', "^3").replace("**", "^").replace('·', "*").replace('μ', "µ");
    let text = match text.as_str() {
        "°C" | "ºC" | "℃" => "degC".to_string(),
        "°F" | "ºF" => "degF".to_string(),
        "Ω" | "ohmios" | "ohms" => "ohm".to_string(),
        _ => text.replace('Ω', "ohm"),
    };
    let text = match text.to_lowercase().as_str() {
        "segundos" | "segundo" | "seconds" | "second" => "s".to_string(),
        "minutos" | "minuto" | "minutes" | "minute" => "min".to_string(),
        "horas" | "hora" | "hours" | "hour" => "h".to_string(),
        "días" | "dias" | "día" | "dia" | "days" => "day".to_string(),
        "metros" | "metro" | "metres" | "meters" => "m".to_string(),
        "centímetros" | "centimetros" | "centimetres" | "centimeters" => "cm".to_string(),
        "milímetros" | "milimetros" | "millimetres" | "millimeters" => "mm".to_string(),
        "kilómetros" | "kilometros" | "kilometres" | "kilometers" => "km".to_string(),
        "gramos" | "grams" => "g".to_string(),
        "kilos" | "kilogramos" | "kilograms" => "kg".to_string(),
        "voltios" | "volts" => "V".to_string(),
        "amperios" | "amps" | "amperes" => "A".to_string(),
        "julios" | "joules" => "J".to_string(),
        "hercios" | "hertz" => "Hz".to_string(),
        _ => text,
    };
    // cm3, as people type it
    let c: Vec<char> = text.chars().collect();
    let text: String = (0..c.len())
        .flat_map(|i| {
            let power = matches!(c[i], '2' | '3') && i > 0 && c[i - 1].is_alphabetic() && c.get(i + 1).is_none_or(|n| matches!(n, '/' | '*'));
            power.then_some('^').into_iter().chain([c[i]])
        })
        .collect();
    (!text.is_empty() && !WORDS.contains(&text.as_str()) && !text.starts_with(|c: char| c.is_ascii_digit()) && parse_unit(&text).is_ok()).then_some(text)
}

/// Whether two units measure the same thing: kg/s^2 and N/m.
pub fn same_kind(a: &str, b: &str) -> bool {
    matches!((parse_unit(a), parse_unit(b)), (Ok(a), Ok(b)) if a.dims == b.dims)
}

/// A name that a formula can use: `tiempo` for "Tiempo", and `T_2` for "T 2".
fn name_of(text: &str, taken: &[Column]) -> String {
    let plain = |c: char| match c {
        'á' | 'à' => 'a',
        'é' | 'è' => 'e',
        'í' => 'i',
        'ó' | 'ò' => 'o',
        'ú' | 'ü' => 'u',
        'ñ' => 'n',
        'Á' => 'A',
        'É' => 'E',
        'Í' => 'I',
        'Ó' => 'O',
        'Ú' => 'U',
        c => c,
    };
    let name: String = text.trim().chars().map(plain).filter(|c| !matches!(c, '$' | '*' | '\\' | '{' | '}' | '`' | '"')).map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let name = name.trim_matches('_').to_string();
    let free = |n: &str| !n.is_empty() && !n.starts_with(|c: char| c.is_ascii_digit()) && !TAKEN.contains(&n) && lookup_codata(n).is_none() && !taken.iter().any(|t| t.name == n);
    if free(&name) {
        return name;
    }
    let base = if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) { "data".to_string() } else { name };
    std::iter::once(base.clone()).chain((2..).map(|i| format!("{base}_{i}"))).find(|n| free(n)).unwrap_or(base)
}

/// A number with a point or a decimal comma, and nothing else around it.
fn number(text: &str) -> Option<f64> {
    let text = text.trim().replace('−', "-");
    let digits = text.trim_start_matches(['-', '+']);
    if !digits.starts_with(|c: char| c.is_ascii_digit()) || digits.matches(',').count() > 1 {
        return None;
    }
    text.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The numbers of a list, whatever separates them: `1, 2, 3`, `1,2; 1,5; 1,7`, `1,2,3` or `1 2 3`.
fn listed(text: &str) -> Option<Vec<f64>> {
    let text = text.replace(" and ", ", ").replace(" y ", ", ").replace(",,", ",").replace(", ,", ",");
    let text = text.trim().trim_matches([',', ';', ' ']);
    let all = |parts: Vec<&str>| (parts.len() >= LEAST).then(|| parts.into_iter().map(number).collect::<Option<Vec<f64>>>()).flatten();
    if text.contains(';') {
        return all(text.split(';').collect());
    }
    if text.contains(", ") {
        return all(text.split(", ").collect());
    }
    if text.contains(' ') {
        return all(text.split_whitespace().map(|p| p.trim_end_matches(',')).collect());
    }
    all(text.split(',').collect())
}

/// Where a list that starts at `at` stops, and its numbers.
fn list_at(c: &[char], at: usize) -> Option<(usize, Vec<f64>)> {
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let (mut i, mut end) = (at, at);
    while i < c.len() {
        let here: String = c[i..(i + 5).min(c.len())].iter().collect();
        let joins = [" and ", " y "].iter().find(|w| here.starts_with(**w)).map(|w| w.len()).filter(|n| digit(i + n));
        if digit(i) {
            i += 1;
            end = i;
        } else if let Some(n) = joins {
            i += n;
        } else if matches!(c[i], '.' | ',' | ';' | ' ' | '-' | '−' | '+') {
            i += 1;
        } else if matches!(c[i], 'e' | 'E') && digit(i.wrapping_sub(1)) && (digit(i + 1) || (matches!(c.get(i + 1), Some('-' | '+')) && digit(i + 2))) {
            i += 2;
        } else {
            break;
        }
    }
    let text: String = c[at..end].iter().collect();
    // "1, 2, 3; 4, 5, 6" are two lists, and only the first one has the name.
    let first = text.split(';').next().unwrap_or_default();
    let several = text.contains(';') && first.contains(", ");
    let text = if several { first } else { &text };
    Some((at + text.chars().count(), listed(text)?))
}

/// The name in front of a list, and its unit when it is there: `L =`, `Tiempo (min):`, `nivel (cm)`.
fn named_before(c: &[char], at: usize) -> (String, Option<String>) {
    let before: String = c[at.saturating_sub(60)..at].iter().collect();
    let line = before.rsplit('\n').next().unwrap_or_default();
    let text = line.trim_end().trim_end_matches(['[', '{', '(']).trim_end();
    let marked = text.ends_with(['=', ':']);
    let mut text = text.trim_end_matches(['=', ':']).trim_end();
    let mut unit = None;
    if let Some(open) = text.rfind(['(', '[']).filter(|_| text.ends_with([')', ']'])) {
        unit = unit_of(text[open + 1..].trim_end_matches([')', ']']));
        text = if unit.is_some() { text[..open].trim_end() } else { text };
    }
    let word = text.rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_')).next().unwrap_or_default();
    (if marked || unit.is_some() { word.to_string() } else { String::new() }, unit)
}

/// `, each ± 0.01 s` after a list: the margin of every value.
fn margin_after(rest: &str, unit: Option<&str>, values: &[f64]) -> Vec<f64> {
    const BETWEEN: &[&str] = &[
        "cada", "uno", "una", "valor", "medida", "each", "one", "value", "all", "todos", "todas", "con", "with", "un", "an", "a", "error", "margen", "margin", "incertidumbre", "uncertainty", "de", "of",
        "every", "both", "ambos", "y", "and",
    ];
    let Some((before, sign)) = ["±", "+/-", "+-"].iter().filter_map(|s| Some((rest.find(s)?, s.len()))).min() else { return Vec::new() };
    let words = rest[..before].split(|ch: char| !ch.is_alphanumeric()).filter(|w| !w.is_empty());
    if before > 60 || !words.into_iter().all(|w| BETWEEN.contains(&w.to_lowercase().as_str()) || unit_of(w).is_some()) {
        return Vec::new();
    }
    let after = rest[before + sign..].trim_start();
    let digits: String = after.chars().take_while(|ch| ch.is_ascii_digit() || matches!(ch, '.' | ',')).collect();
    let Some(err) = number(digits.trim_end_matches(['.', ','])).filter(|e| *e > 0.0) else { return Vec::new() };
    let next = after[digits.trim_end_matches(['.', ',']).len()..].trim_start();
    if next.starts_with('%') {
        return values.iter().map(|v| (v * err / 100.0).abs()).collect();
    }
    let own = next.split([' ', ',', ';', '\n', ')']).next().and_then(unit_of);
    let scale = match (own, unit) {
        (Some(own), Some(unit)) if own != unit => match (parse_unit(&own), parse_unit(unit)) {
            (Ok(a), Ok(b)) if a.dims == b.dims => a.scale / b.scale,
            _ => return Vec::new(),
        },
        _ => 1.0,
    };
    vec![err * scale]
}

/// The columns of something pasted from a spreadsheet, with their names in the line above.
fn pasted(text: &str) -> Vec<Column> {
    let cells = |line: &str| -> Vec<String> {
        let line = line.trim().trim_matches('|');
        let by = if line.contains('\t') { "\t" } else if line.contains('|') { "|" } else if line.contains(';') { ";" } else if line.contains("  ") { "  " } else { " " };
        line.split(by).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
    };
    let rule = |line: &str| !line.trim().is_empty() && line.chars().all(|ch| matches!(ch, '|' | '-' | ':' | ' '));
    let lines: Vec<&str> = text.lines().filter(|l| !rule(l)).collect();
    let rows: Vec<Option<Vec<f64>>> = lines.iter().map(|l| cells(l).iter().map(|s| number(s)).collect::<Option<Vec<f64>>>().filter(|r| r.len() > 1)).collect();
    let width = |i: usize| rows.get(i).and_then(|r| r.as_ref().map(Vec::len));
    let Some((start, end)) = (0..rows.len()).find_map(|i| {
        let w = width(i)?;
        let end = (i..rows.len()).find(|k| width(*k) != Some(w)).unwrap_or(rows.len());
        (end - i >= LEAST).then_some((i, end))
    }) else {
        return Vec::new();
    };
    let w = width(start).unwrap_or(0);
    let head = start.checked_sub(1).map(|i| lines[i]).unwrap_or_default();
    // "L (m) T (s)" with only spaces between
    let mut names = cells(head);
    if names.len() != w {
        names = head.replace(" (", "(").split_whitespace().map(String::from).collect();
    }
    if names.len() != w {
        names = (0..w).map(|i| if w == 2 { ["x", "y"][i].to_string() } else { format!("x{}", i + 1) }).collect();
    }
    let mut out: Vec<Column> = Vec::new();
    for (i, head) in names.iter().enumerate() {
        let values = rows[start..end].iter().flatten().map(|r| r[i]).collect();
        let (name, unit) = match head.split_once(['(', '[']) {
            Some((name, unit)) => (name, unit_of(unit.trim_end_matches([')', ']']))),
            None => (head.as_str(), None),
        };
        let name = name_of(name, &out);
        out.push(Column { name, values, err: Vec::new(), unit });
    }
    out
}

/// The lists of measurements of a question, in order.
pub fn columns(text: &str) -> Vec<Column> {
    let sheet = pasted(text);
    if !sheet.is_empty() {
        return sheet;
    }
    let c: Vec<char> = text.chars().collect();
    let mut out: Vec<Column> = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let before = if i > 0 { c[i - 1] } else { ' ' };
        let signed = matches!(c[i], '-' | '−') && c.get(i + 1).is_some_and(char::is_ascii_digit) && !before.is_alphanumeric();
        let starts = (c[i].is_ascii_digit() || signed) && !(before.is_alphanumeric() || matches!(before, '_' | '.' | ',' | '^' | '*'));
        let Some((end, values)) = starts.then(|| list_at(&c, i)).flatten() else {
            // Not the middle of a number that isn't in a list
            i += 1;
            while starts && i < c.len() && (c[i].is_ascii_digit() || matches!(c[i], '.' | ',')) {
                i += 1;
            }
            continue;
        };
        let (name, unit) = named_before(&c, i);
        let rest: String = c[end..(end + 120).min(c.len())].iter().collect();
        let rest = rest.trim_start_matches([']', ')', '}']);
        let after = rest.trim_start_matches(' ').split([' ', ',', ';', '\n', ')']).next().unwrap_or_default();
        let unit = unit.or_else(|| unit_of(after));
        // The margin belongs to this list only if the next one hasn't started.
        let own = rest.split('=').next().unwrap_or_default();
        let err = margin_after(own, unit.as_deref(), &values);
        let name = name_of(&name, &out);
        out.push(Column { name, values, err, unit });
        i = end;
    }
    out
}

/// The line that a question asks for in so many words: "T**2 frente a L" is `("L", "T**2")`.
pub fn line_of(text: &str, columns: &[Column]) -> Option<(String, String)> {
    let plain = text.replace('²', "**2").replace('³', "**3").replace('^', "**").replace("ln(", "log(").replace(['$', '`'], "");
    let side = |s: &str| {
        let s = s.trim_matches([' ', ',', '.', ';', ':', '?', '(', ')']);
        let s = if s.contains('(') && !s.ends_with(')') { format!("{s})") } else { s.to_string() };
        let mut names = s.split(|ch: char| !(ch.is_alphanumeric() || ch == '_')).filter(|w| w.starts_with(char::is_alphabetic));
        let uses = names.clone().filter(|w| columns.iter().any(|col| col.name == *w)).count();
        (uses == 1 && names.all(|w| TAKEN.contains(&w) || columns.iter().any(|col| col.name == w))).then_some(s)
    };
    [" frente a ", " en función de ", " en funcion de ", " contra ", " against ", " versus ", " vs ", " vs. "].iter().find_map(|word| {
        let at = plain.find(word)?;
        let y = side(plain[..at].split_whitespace().last()?)?;
        let x = side(plain[at + word.len()..].split_whitespace().next()?)?;
        (x != y).then_some((x, y))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<(String, usize, f64, Vec<f64>, Option<String>)> {
        columns(text).into_iter().map(|c| (c.name, c.values.len(), *c.values.last().unwrap(), c.err, c.unit)).collect()
    }

    fn col(name: &str, n: usize, last: f64, err: &[f64], unit: &str) -> (String, usize, f64, Vec<f64>, Option<String>) {
        (name.into(), n, last, err.to_vec(), (!unit.is_empty()).then(|| unit.into()))
    }

    #[test]
    fn units_are_read_as_people_write_them() {
        for (text, unit) in [("cm3", "cm^3"), ("m2", "m^2"), ("g/cm3", "g/cm^3"), ("m/s2", "m/s^2"), ("segundos", "s"), ("días", "day"), ("Ω", "ohm"), ("m^2", "m^2"), ("s²", "s^2")] {
            assert_eq!(unit_of(text).as_deref(), Some(unit), "{text}");
        }
    }

    #[test]
    fn measurements_are_read_as_people_write_them() {
        let pendulum = "Medí una oscilación de un péndulo con siete longitudes.\nL = 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0 m\nT = 1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97 s, cada uno ± 0.01 s\nAjusta una recta a T**2 frente a L";
        assert_eq!(read(pendulum), [col("L", 7, 1.0, &[], "m"), col("T", 7, 1.97, &[0.01], "s")]);
        assert_eq!(line_of(pendulum, &columns(pendulum)), Some(("L".into(), "T**2".into())));
        let fall = "A ball falls from rest. h = 0.5, 1, 1.5, 2, 2.5 m and t = 0.32, 0.45, 0.55, 0.64, 0.71 s, each +/- 0.01 s. Fit a line to t**2 against h, find g.";
        assert_eq!(read(fall), [col("h", 5, 2.5, &[], "m"), col("t", 5, 0.71, &[0.01], "s")]);
        assert_eq!(line_of(fall, &columns(fall)), Some(("h".into(), "t**2".into())));
        assert_eq!(read("x = 1, 2, 3, 4, 5; y = 2.1, 3.9, 6.2, 7.8, 10.1"), [col("x", 5, 5.0, &[], ""), col("y", 5, 10.1, &[], "")]);
        assert_eq!(read("tiempo (min) 0, 5, 10, 15; nivel (cm) 20, 17.4, 15.2, 12.4"), [col("tiempo", 4, 15.0, &[], "min"), col("nivel", 4, 12.4, &[], "cm")]);
        assert_eq!(read("Time (s): 0, 10, 20, 30. Temperature (K): 350, 341, 333, 324."), [col("Time", 4, 30.0, &[], "s"), col("Temperature", 4, 324.0, &[], "K")]);
        assert_eq!(read("I measured 2.31, 2.35, 2.29, 2.33 and 2.34 g. What is the mean?"), [col("data", 5, 2.34, &[], "g")]);
        assert_eq!(read("Masas: 1,2; 1,5; 1,7 kg ± 20 g"), [col("Masas", 3, 1.7, &[0.02], "kg")]);
        assert_eq!(read("V = [1, 2, 4] V, ± 5 %"), [col("V", 3, 4.0, &[0.05, 0.1, 0.2], "V")]);
        assert_eq!(read("a = -2, -1, 0, 1 °C"), [col("a", 4, 1.0, &[], "degC")]);
    }

    #[test]
    fn columns_of_a_spreadsheet_are_read() {
        for text in ["Ajusta:\nL (m)\tT (s)\n0.4\t1.20\n0.5\t1.35\n0.6\t1.47", "L (m) T (s)\n0,4 1,20\n0,5 1,35\n0,6 1,47\nAjusta una recta", "| L (m) | T (s) |\n| --- | --- |\n| 0.4 | 1.20 |\n| 0.5 | 1.35 |\n| 0.6 | 1.47 |"] {
            assert_eq!(read(text), [col("L", 3, 0.6, &[], "m"), col("T", 3, 1.47, &[], "s")], "{text}");
        }
    }

    #[test]
    fn what_is_no_list_is_left_alone() {
        for text in ["A box of 50 x 30 x 20 mm", "En 2024, 3 de 5", "Mido 12.0 ± 0.1 cm y 5.0 ± 0.1 cm", "x**2 - 4*x + 3 entre -1 y 5", "1.5 h"] {
            assert_eq!(read(text), [], "{text}");
        }
        let cols = columns("x = 1, 2, 3 and y = 3, 5, 8");
        assert_eq!(line_of("Fit y vs x.", &cols), Some(("x".into(), "y".into())));
        assert_eq!(line_of("Fit y against 1/x.", &cols), Some(("1/x".into(), "y".into())));
        assert_eq!(line_of("Fit y against the time.", &cols), None);
        assert_eq!(name_of("e", &[]), "e_2");
        assert_eq!(name_of("Tensión", &[]), "Tension");
    }
}
