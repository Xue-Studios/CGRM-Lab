//! CGRM-3D as a backpack: solid pieces and assemblies, what they weigh, whether they collide, and the files to make them.

use std::collections::HashMap;
use std::time::Duration;

use cgrm_3d::{build_scene, GeometryDiagnostics, Scene3DSpec};
use serde_json::{json, Map, Value};

use crate::backpack::{four, with_numbers, Answer, Backpack, Doubt, Field, Refusal, Table, Tone, Values, View, Warning};
use crate::media::{file_name, keep, Kind};
use crate::numbers::{lengths_in_mm, scan};

const WORDS: &[&str] = &[
    "3d", "stl", "glb", "bracket", "flange", "brida", "spur gear", "engranaje", "heatsink", "heat sink", "disipador",
    "mm thick", "mm de grosor", "mm de espesor", "with a hole", "with holes", "through hole", "through-hole", "con un agujero",
    "con agujeros", "con un taladro", "con taladros", "bolt hole", "screw hole", "machined", "mecanizad", "assembly of", "ensamblaje",
    "bearing", "rodamiento", "center of mass of", "centro de masa de",
];

const GUIDE: &str = r##"Builds a solid in millimeters and measures its volume, mass, balance and collisions. The mass and the volume of a solid come from here, NEVER from eval or from a density of yours. One command:
- one piece: "material" and "root", which is a shape or an operation
- several that touch, fit or collide: all in the "parts" of ONE command, each with name, material and root. Solids in separate commands never meet.
Shapes: box size [x,y,z] | sphere diameter | cylinder diameter, height | cone radius_bottom, radius_top, height | torus major_radius, minor_radius | capsule radius, height (its round ends add a radius at each side) | hex_prism radius (from the center to a flat side), height | strut from, to, radius
y is up: the thickness of a plate is the y of its box, and a cylinder stands along y.
Every shape has its middle at 0,0,0 until it takes translate [x,y,z] or rotate_deg [x,y,z]. A box 60 wide goes from x = -30 to x = 30, so a hole 12 from its edge is at x = 18 or -18.
Operations, with children: union | subtract (the first minus the rest: make each hole longer than the piece, and for a hollow piece take a smaller one from inside it) | intersect | polar_array count, array_radius, axis | linear_array count, step [x,y,z] | mirror axis
Materials: pla petg abs aluminum_6061 (aluminio) steel_304 (acero) titanium_ti64 (titanio) copper (cobre) brass (latón) carbon_fiber oak_wood (roble) glass (vidrio) water (agua) silicon"##;

const PLATE: (&str, &str) = (
    "A PLA plate measures 60 x 40 mm and is 8 mm thick. It has a hole of 10 mm, 12 mm from one of its short edges. What does it weigh?",
    r#"{"op":"solid","title":"Plate","material":"pla","root":{"op":"subtract","children":[{"op":"box","size":[60,8,40]},{"op":"cylinder","diameter":10,"height":20,"translate":[18,0,0]}]}}"#,
);
const PIN: (&str, &str) = (
    "Does an aluminum pin of 8 mm and 30 mm long fit in a copper ring of 16 mm outside, 9 mm inside and 5 mm long?",
    r#"{"op":"solid","title":"Pin in a ring","parts":[{"name":"ring","material":"copper","root":{"op":"subtract","children":[{"op":"cylinder","diameter":16,"height":5},{"op":"cylinder","diameter":9,"height":20}]}},{"name":"pin","material":"aluminum_6061","root":{"op":"cylinder","diameter":8,"height":30}}]}"#,
);

const USAGE: &str = r#"{"op":"solid","material":"pla","root":{"op":"subtract","children":[{"op":"box","size":[60,8,40]},{"op":"cylinder","diameter":10,"height":20}]}}"#;

/// An assembly on a finer grid takes longer than anyone waits.
const FINEST_ASSEMBLY: u64 = 128;
/// A sheet with more boxes to change is not easier to use.
const MAX_FIELDS: usize = 24;

pub struct SolidPack;

impl Backpack for SolidPack {
    fn id(&self) -> &'static str {
        "solid"
    }

    fn name(&self) -> &'static str {
        "CGRM-3D"
    }

    fn ops(&self) -> &'static [&'static str] {
        &["solid"]
    }

    fn matches(&self, prompt: &str) -> bool {
        let low = prompt.to_lowercase();
        WORDS.iter().any(|w| low.contains(w))
    }

    fn guide(&self, _: &str) -> String {
        GUIDE.to_string()
    }

    fn examples(&self, prompt: &str) -> Vec<(&'static str, &'static str)> {
        const SEVERAL: &[&str] = &[
            "assembl", "ensambl", "fit", "encaja", "cabe", "collid", "choca", "colision", "touch", "toca", "inside", "dentro", "part", "pieza", "both", "ambas",
            "ambos", "two ", "dos ", "stack", "apila",
        ];
        let low = prompt.to_lowercase();
        // One example too many, and a small model mixes the two forms.
        if SEVERAL.iter().any(|w| low.contains(w)) { vec![PLATE, PIN] } else { vec![PLATE] }
    }

    fn time_limit(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn doubt(&self, command: &Value, result: &Value, question: &str) -> Option<Doubt> {
        nothing_out(&command["root"], result)
            .or_else(|| off_center(&command["root"], question))
            .or_else(|| walls(&command["root"], question))
            .or_else(|| doubt(command, question))
            .or_else(|| through(&command["root"], question))
            .or_else(|| wrong_size(&command["root"], result, question))
            .or_else(|| assembly_contact(command, result, question))
    }

    fn run(&self, command: &Value) -> Result<Answer, Refusal> {
        let mut whole = with_numbers(command, TEXTS);
        long_form(&mut whole);
        let is_assembly = whole.get("parts").is_some();
        let refuse = |error: String| Refusal { error, usage: Some(if is_assembly { PIN.1 } else { USAGE }) };
        let mut fields = whole.as_object().cloned().ok_or_else(|| refuse("The command is not an object.".into()))?;
        fields.remove("op");
        let mut warnings = Vec::new();
        if fields.contains_key("parts") && fields.get("resolution").and_then(Value::as_u64).is_some_and(|r| r > FINEST_ASSEMBLY) {
            fields.insert("resolution".into(), json!(FINEST_ASSEMBLY));
            warnings.push(Warning { key: "solid_grid", text: format!("The grid was lowered to {FINEST_ASSEMBLY}, the finest for several parts.") });
        }
        let mut spec: Scene3DSpec = serde_json::from_value(Value::Object(fields)).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("unknown field `material`") || msg.contains("unknown field `root`") {
                refuse("A shape inside \"root\" cannot have \"material\" or \"root\". Put \"material\" and \"root\" on each part directly inside top-level \"parts\": [{\"name\":...,\"material\":...,\"root\":{...}}, {\"name\":...,\"material\":...,\"root\":{...}}].".into())
            } else {
                refuse(msg)
            }
        })?;
        // The engine says which grid a thin plate needs, and a model only gets lost with it.
        let mut built = build_scene(&spec, true);
        while let Some(resolution) = built.as_ref().err().and_then(|e| finer(e)).filter(|r| *r > spec.resolution) {
            if !spec.parts.is_empty() && resolution as u64 > FINEST_ASSEMBLY {
                break;
            }
            spec.resolution = resolution;
            built = build_scene(&spec, true);
        }
        let built = built.map_err(refuse)?;
        let d = &built.mesh.diagnostics;
        for text in &d.warnings {
            if warnings.iter().all(|w| w.text != *text) {
                warnings.push(Warning { key: if text.contains("The files ") { "solid_files" } else { "" }, text: text.clone() });
            }
        }

        let mut media: Vec<_> = built
            .studio_png
            .map(|png| keep(Kind::Picture, "solid_views", file_name(&spec.title, "png"), png))
            .into_iter()
            .collect();
        media.push(keep(Kind::File, "stl", file_name(&spec.title, "stl"), built.mesh.stl_bytes));
        media.push(keep(Kind::File, "glb", file_name(&spec.title, "glb"), built.mesh.glb_bytes));

        let collides = d.assembly.as_ref().is_some_and(|a| a.any_collision);
        let (verdict, says) = if collides {
            ("solid_collides", "The parts collide: two of them take up the same place.")
        } else {
            ("solid", "The solid was built, and these numbers were measured on its exact shape.")
        };
        let mut result = result_of(d);
        result["verdict"] = json!(verdict);
        result["means"] = json!(says);
        // A model that only got the measures of the whole said that its piece had no hole.
        let fields = fields_of(command);
        let holes: Vec<String> = fields.iter().filter(|f| f.of.contains("hole ")).map(|f| format!("{} {}: {}", f.of, f.label.replace('_', " "), f.value)).collect();
        if !holes.is_empty() {
            result["taken_out_in_mm"] = json!(holes);
        }
        result["warnings"] = warnings.iter().map(|w| w.text.as_str()).collect();
        let view = View {
            pack: "solid",
            verdict,
            says,
            detail: None,
            // A rough file to print doesn't change the numbers, which are the ones of the shape.
            tone: match (collides, warnings.iter().all(|w| w.key == "solid_files")) {
                (true, _) => Tone::Fails,
                (_, true) => Tone::Holds,
                _ => Tone::Unknown,
            },
            fields,
            values: vec![measured(d)],
            steps: Vec::new(),
            table: d.assembly.as_ref().map(|a| Table {
                label: "contacts",
                head: ["part", "part", "contact", "gap_mm"].map(String::from).to_vec(),
                rows: a
                    .interactions
                    .iter()
                    .map(|p| vec![p.part_a.clone(), p.part_b.clone(), p.status.to_lowercase(), p.min_signed_gap_mm.to_string()])
                    .collect(),
                total: a.interactions.len(),
            }),
            warnings,
            media,
            sha256: d.stl_sha256.clone(),
        };
        Ok(Answer { result, view })
    }
}

/// Extracts sibling part objects (`{name/material, root}`) that were accidentally pulled into a shape's `children`
/// when a small model dropped a closing `]` before the next part in `"parts"`.
fn pull_nested_parts(node: &mut Value, lifted: &mut Vec<Value>) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(|n| pull_nested_parts(n, lifted)),
        Value::Object(fields) => {
            if let Some(Value::Array(kids)) = fields.get_mut("children") {
                let mut keep = Vec::with_capacity(kids.len());
                for mut k in std::mem::take(kids) {
                    if k.get("root").is_some() && (k.get("material").is_some() || k.get("name").is_some()) {
                        pull_nested_parts(&mut k, lifted);
                        lifted.push(k);
                    } else {
                        pull_nested_parts(&mut k, lifted);
                        keep.push(k);
                    }
                }
                *kids = keep;
            }
            for (key, val) in fields.iter_mut() {
                if key != "children" {
                    pull_nested_parts(val, lifted);
                }
            }
        }
        _ => {}
    }
}

/// Pure geometric contact check for stacked or joined multi-part assemblies using CGRM-3D's exact `contacts` gaps.
fn assembly_contact(_command: &Value, result: &Value, question: &str) -> Option<Doubt> {
    if result["parts"].as_array().is_none_or(|p| p.len() < 2) {
        return None;
    }
    let low = question.to_lowercase();
    const FIT_CHECK: &[&str] = &["fit", "encaja", "cabe", "collid", "choca", "colision", "clearance", "holgura"];
    if FIT_CHECK.iter().any(|w| low.contains(w)) {
        return None;
    }
    const JOINED: &[&str] = &["on top", "resting on", "stacked", "mounted on", "welded on", "encima", "apilad", "sobre", "montad", "soldad"];
    if !JOINED.iter().any(|w| low.contains(w)) {
        return None;
    }
    let contacts = result["contacts"].as_array()?;
    if let Some(hit) = contacts.iter().find(|c| c["contact"] == "collision") {
        let a = hit["parts"][0].as_str().unwrap_or("part 1");
        let b = hit["parts"][1].as_str().unwrap_or("part 2");
        let gap = hit["gap"]["value"].as_f64().unwrap_or(0.0);
        return Some(Doubt {
            key: "doubt_through",
            text: format!("The parts '{a}' and '{b}' collide (overlap {gap:.2} mm). Every shape is centered at y = 0, so a base of height H1 at y = H1/2 spans [0, H1], and a part of height H2 resting on top of it has its center at y = H1 + H2/2."),
        });
    }
    if !contacts.is_empty() && contacts.iter().all(|c| c["contact"] == "clearance" && c["gap"]["value"].as_f64().is_some_and(|g| g > 0.5)) {
        let gap = contacts.iter().filter_map(|c| c["gap"]["value"].as_f64()).fold(f64::INFINITY, f64::min);
        return Some(Doubt {
            key: "doubt_gap",
            text: format!("The parts do not touch: they are separated by a {gap:.2} mm gap. Every shape is centered at y = 0, so a base of height H1 at y = H1/2 spans [0, H1], and a part of height H2 resting on top of it has its center at y = H1 + H2/2."),
        });
    }
    None
}

/// The grid that the engine asks for: "... Use resolution 92."
fn finer(error: &str) -> Option<usize> {
    let (_, after) = error.split_once("Use resolution ")?;
    after.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

const TEXTS: &[&str] = &["op", "title", "name", "material", "axis", "color"];

/// The engine measures any solid well, also one that isn't what the question describes.
fn doubt(command: &Value, question: &str) -> Option<Doubt> {
    const HOLLOW: &[&str] = &[
        "hole", "inner", "hollow", "wall", "tube", "ring", "bushing", "agujero", "taladro", "interior", "hueco", "hueca", "pared", "paredes", "tubo", "anillo", "casquillo",
    ];
    let low = question.to_lowercase();
    let word = |w: &str| low.split(|c: char| !c.is_alphanumeric()).any(|q| q.trim_end_matches('s') == w || q == w);
    let mut command = command.clone();
    long_form(&mut command);
    let (mut materials, mut takes_out, mut through) = (Vec::new(), false, None);
    let edge = ["slot", "notch", "groove", "ranura", "muesca"].into_iter().any(word);
    look(&command, &mut materials, &mut takes_out, &mut through, edge);

    if let Some(hollow) = HOLLOW.iter().find(|w| word(w)).filter(|_| !takes_out) {
        let text = format!("The question has something hollow (\"{hollow}\"), and no \"subtract\" takes anything out: take the hole or the inside out of its piece.");
        return Some(Doubt { key: "doubt_hollow", text });
    }
    let named: Vec<&str> = NAMES.iter().filter(|(alias, _)| word(alias)).map(|(_, name)| *name).collect();
    if let Some(wrong) = materials.iter().find(|m| !named.is_empty() && !named.contains(&m.as_str())) {
        let text = format!("The material {wrong} is not in the question, which says {}.", named.join(", "));
        return Some(Doubt { key: "doubt_material", text });
    }
    // What an open box holds stops at its bottom, and so does a pocket — unless the question explicitly asks for a through-hole.
    const STOPS: &[&str] = &["open", "abierta", "abierto", "pocket", "cavity", "cavidad", "blind", "ciego", "deep", "hondo", "profundo", "profundidad", "depth", "fondo", "bottom", "cup", "taza", "vaso", "bowl", "cuenco"];
    let explicit_through = low.contains("through") || low.contains("pasante") || low.contains("atraviesa");
    through.filter(|text| !(text.starts_with("A hole goes") && !explicit_through && STOPS.iter().any(|w| word(w)))).map(|text| {
        // Coder 7B and Qwen3.5 4B moved the inside of a closed box by its wall, as if a piece started in its corner.
        if ["closed", "cerrada", "cerrado"].into_iter().any(word) {
            let text = "My question says closed, and the inside comes out on one side. Every box and cylinder is already centered in 0, so a closed piece takes its inside out with no translate: the same center, and two walls less in each size.".to_string();
            return Doubt { key: "doubt_closed", text };
        }
        Doubt { key: "doubt_halfway", text }
    })
}

/// The sizes that a question gives together, "80 x 50 mm" or "100 x 70 x 8 mm", in mm.
fn sizes(question: &str) -> Vec<f64> {
    let low = question.to_lowercase().replace('×', "x").replace(" by ", " x ").replace(" por ", " x ");
    let words: Vec<&str> = low.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ':' | ';')).filter(|w| !w.is_empty()).collect();
    for i in 0..words.len() {
        let mut out = Vec::new();
        let mut j = i;
        while let Some(n) = words.get(j).and_then(|w| w.trim_end_matches(',').parse::<f64>().ok()) {
            out.push(n);
            if words.get(j + 1) != Some(&"x") {
                j += 1;
                break;
            }
            j += 2;
        }
        let unit = match words.get(j).map(|w| w.trim_end_matches([',', '.', '?'])) {
            Some("mm") => 1.0,
            Some("cm") => 10.0,
            Some("m") => 1000.0,
            _ => continue,
        };
        if out.len() > 1 {
            return out.into_iter().map(|n| n * unit).collect();
        }
    }
    Vec::new()
}

/// A table whose legs stick out isn't the one of the question: the first sizes of a question are the ones of the whole.
fn wrong_size(root: &Value, result: &Value, question: &str) -> Option<Doubt> {
    // A table has the sizes of its top, and legs besides.
    let mut asked = sizes(question);
    asked.sort_by(f64::total_cmp);
    let has_them = |n: &Value| {
        let mut own = extent(n).map_or(Vec::new(), |(_, size)| size.to_vec());
        own.sort_by(f64::total_cmp);
        own.len() == asked.len() && own.iter().zip(&asked).all(|(a, b)| (a - b).abs() <= 0.01 * b)
    };
    if root["op"] == "union" && root["children"].as_array().is_some_and(|c| c.len() > 1 && c.iter().any(has_them)) {
        return None;
    }
    let mut whole: Vec<f64> = result["size_xyz"]["value"].as_array()?.iter().filter_map(Value::as_f64).collect();
    let said = whole.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" x ");
    for size in sizes(question) {
        let Some(i) = whole.iter().position(|w| (w - size).abs() <= 0.01 * size) else {
            let text = format!("My question says {size} mm, and the whole piece measures {said} mm. The translate of a part moves its center, so a part at the edge of a piece goes half of its own size inside.");
            return Some(Doubt { key: "doubt_size", text });
        };
        whole.remove(i);
    }
    None
}

/// The middle and the size of an upright part.
fn extent(n: &Value) -> Option<([f64; 3], [f64; 3])> {
    if n["rotate_deg"].as_array().is_some_and(|r| r.iter().any(|v| v.as_f64() != Some(0.0))) {
        return None;
    }
    let wide = n["diameter"].as_f64().or(n["radius"].as_f64().map(|r| 2.0 * r));
    let size = match n["op"].as_str()? {
        "box" => [n["size"][0].as_f64()?, n["size"][1].as_f64()?, n["size"][2].as_f64()?],
        "cylinder" => [wide?, n["height"].as_f64()?, wide?],
        _ => return None,
    };
    Some(([0, 1, 2].map(|i| n["translate"][i].as_f64().unwrap_or(0.0)), size))
}

/// A frame or a tube whose inside isn't in its middle.
fn off_center(root: &Value, question: &str) -> Option<Doubt> {
    let low = question.to_lowercase();
    let said = |words: &[&str]| words.iter().any(|w| low.contains(w));
    if !said(&["inside", "inner", "por dentro", "interior"]) || !said(&["outside", "outer", "por fuera", "exterior"]) {
        return None;
    }
    let [piece, hole] = root["children"].as_array().filter(|_| root["op"] == "subtract")?.as_slice() else { return None };
    let ((a, _), (b, _)) = (extent(piece)?, extent(hole)?);
    let off = [0, 2].iter().any(|k| (a[*k] - b[*k]).abs() > 1e-6);
    off.then(|| Doubt { key: "doubt_off_center", text: "The inside is not in the middle of the piece. Every shape is already centered in 0, so take the inside out with no translate.".to_string() })
}

/// Holes that miss their piece: four of them on a circle of 34 mm, with its diameter where the radius goes.
fn nothing_out(root: &Value, result: &Value) -> Option<Doubt> {
    let first = root["children"].as_array().filter(|c| root["op"] == "subtract" && c.len() > 1)?.first()?;
    let (_, size) = extent(first)?;
    let round = if first["op"] == "cylinder" { std::f64::consts::FRAC_PI_4 } else { 1.0 };
    let whole = round * size.iter().product::<f64>() / 1000.0;
    let left = result["volume"]["value"].as_f64().filter(|_| result["volume"]["unit"] == "cm^3")?;
    ((left / whole - 1.0).abs() < 1e-3).then(|| Doubt {
        key: "doubt_nothing_out",
        text: format!("The holes take nothing out: the piece still has all of its {left:.3} cm^3. They are outside of it or lie along another axis. In a polar_array, array_radius is half of the diameter of the circle, and holes that go down have \"axis\":\"y\"."),
    })
}

/// A hollow box whose walls don't measure what the question says. Lab works out the inner one.
fn walls(root: &Value, question: &str) -> Option<Doubt> {
    let low = question.to_lowercase();
    let [long, deep, tall] = sizes(question)[..] else { return None };
    let at = ["pared", "wall"].iter().find_map(|w| low.find(w))?;
    // "con paredes y fondo de 3 mm", or "with 3 mm walls"
    let number = |words: Vec<&str>| words.windows(2).find(|w| w[1].trim_end_matches([',', '.', '?']) == "mm").and_then(|w| w[0].parse::<f64>().ok());
    let wall = number(low[at..].split_whitespace().take(8).collect()).or_else(|| {
        let before: Vec<&str> = low[..at].split_whitespace().collect();
        number(before[before.len().saturating_sub(2)..].to_vec())
    })?;
    if wall <= 0.0 || 2.0 * wall >= long.min(deep).min(tall) || !["box", "caja", "tray", "bandeja", "cajón", "cajon", "drawer"].iter().any(|w| low.contains(w)) {
        return None;
    }
    let open = ["abierta", "sin tapa", "open", "no lid", "without a lid"].iter().any(|w| low.contains(w));
    let inner = if open { [long - 2.0 * wall, tall, deep - 2.0 * wall] } else { [long - 2.0 * wall, tall - 2.0 * wall, deep - 2.0 * wall] };
    let up = if open { wall } else { 0.0 };
    // What is left of the outer box, whichever way round the model has it.
    let want = long * deep * tall - if open { inner[0] * (tall - wall) * inner[2] } else { inner.iter().product::<f64>() };
    let left = || {
        let [outer, hole] = root["children"].as_array()?.as_slice() else { return None };
        let ((a, big), (b, small)) = (extent(outer)?, extent(hole)?);
        let cut: f64 = (0..3).map(|k| ((a[k] + big[k] / 2.0).min(b[k] + small[k] / 2.0) - (a[k] - big[k] / 2.0).max(b[k] - small[k] / 2.0)).max(0.0)).product();
        let even = (0..3).filter(|k| (a[*k] - b[*k]).abs() < 1e-6).count() >= 2;
        (root["op"] == "subtract" && even).then(|| big.iter().product::<f64>() - cut)
    };
    if root["op"] == "shell" || left().is_some_and(|v: f64| (v - want).abs() < 0.005 * want) {
        return None;
    }
    let text = format!(
        "The walls of this box don't measure {wall} mm. I worked it out, so write this root: {{\"op\":\"subtract\",\"children\":[{{\"op\":\"box\",\"size\":[{long},{tall},{deep}]}},{{\"op\":\"box\",\"size\":[{},{},{}],\"translate\":[0,{up},0]}}]}}",
        inner[0], inner[1], inner[2]
    );
    Some(Doubt { key: "doubt_walls", text })
}

/// Parts that go through each other where one should stand on the other. Small models put the middle of a part where
/// its end goes, and with the right place written out they copy it.
fn through(root: &Value, question: &str) -> Option<Doubt> {
    const CROSSED: &[&str] = &["cruz", "cross", "plus", "atravies", "through", "dentro", "inside", "pierc"];
    let low = question.to_lowercase();
    if root["op"] != "union" || CROSSED.iter().any(|w| low.contains(w)) {
        return None;
    }
    let (first, rest) = root["children"].as_array()?.split_first()?;
    let (at, size) = extent(first)?;
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    let mut places = Vec::new();
    for (i, part) in rest.iter().enumerate() {
        let Some((mut p, s)) = extent(part) else { continue };
        let meets = (0..3).all(|k| (p[k] - at[k]).abs() + 1e-6 < (size[k] + s[k]) / 2.0);
        // A leg in the corner of a top has its middle half of its own width inside.
        let mut out = false;
        for k in [0, 2] {
            let most = (size[k] - s[k]) / 2.0;
            let off = p[k] - at[k];
            if most > 0.0 && off.abs() > most + 1e-6 && off.abs() <= size[k] / 2.0 + 1e-6 {
                p[k] = at[k] + most * off.signum();
                out = true;
            }
        }
        let n = i + 2;
        let [x, y, z] = p.map(round);
        if !meets {
            if out {
                places.push(format!("part {n} at the edge of part 1 and not beyond has \"translate\":[{x},{y},{z}]"));
            }
            continue;
        }
        let (up, down) = (round(at[1] + (size[1] + s[1]) / 2.0), round(at[1] - (size[1] + s[1]) / 2.0));
        if (s[1] - size[1]).abs() < 1e-6 && (y - at[1]).abs() < 1e-6 {
            let (side, front) = (round((size[0] + s[0]) / 2.0), round((size[2] + s[2]) / 2.0));
            places.push(format!("part {n} beside part 1 has x = {side} or -{side}, or z = {front} or -{front}"));
        } else if y > at[1] + 1e-6 {
            places.push(format!("part {n} on part 1 has \"translate\":[{x},{up},{z}]"));
        } else if y < at[1] - 1e-6 {
            places.push(format!("part {n} under part 1 has \"translate\":[{x},{down},{z}]"));
        } else {
            // Two places to choose from, and a small model put two legs under the table and two on it.
            let (place, h) = if ["leg", "pata", "feet"].iter().any(|w| low.contains(w)) { ("under", down) } else { ("on", up) };
            places.push(format!("part {n} {place} part 1 has \"translate\":[{x},{h},{z}]"));
        }
    }
    (!places.is_empty()).then(|| Doubt { key: "doubt_through", text: format!("The parts go through each other or stick out. I worked out their places: {}.", places.join("; ")) })
}

/// Goes through a command: its materials, whether it takes something out, and the first hole that stops halfway.
fn look(node: &Value, materials: &mut Vec<String>, takes_out: &mut bool, halfway: &mut Option<String>, edge: bool) {
    match node {
        Value::Array(items) => items.iter().for_each(|n| look(n, materials, takes_out, halfway, edge)),
        Value::Object(fields) => {
            materials.extend(node["material"].as_str().map(str::to_string));
            *takes_out |= matches!(node["op"].as_str(), Some("subtract" | "shell"));
            if node["op"] == "subtract" && halfway.is_none() {
                *halfway = stops_halfway(&node["children"], edge);
            }
            fields.values().for_each(|n| look(n, materials, takes_out, halfway, edge));
        }
        _ => {}
    }
}

/// Only for upright pieces and holes, which is how small models write them.
fn stops_halfway(children: &Value, edge: bool) -> Option<String> {
    let turned = |n: &Value| n["rotate_deg"].as_array().is_some_and(|r| r.iter().any(|v| v.as_f64() != Some(0.0)));
    let ends = |n: &Value| {
        let tall = n["height"].as_f64().or(n["size"][1].as_f64())?;
        let middle = n["translate"][1].as_f64().unwrap_or(0.0);
        (!turned(n)).then_some((middle - tall / 2.0, middle + tall / 2.0))
    };
    let (piece, holes) = children.as_array()?.split_first()?;
    let (bottom, top) = ends(piece)?;
    // A piece that starts in a corner has its center at half of its size, and here every part is centered in 0.
    let half = |n: &Value, axis: usize| n["size"][axis].as_f64().or(n["diameter"].as_f64()).or(n["radius"].as_f64().map(|r| 2.0 * r)).map(|s| s / 2.0);
    let at = |n: &Value, axis: usize| n["translate"][axis].as_f64().unwrap_or(0.0);
    let corner = holes.iter().filter(|h| !turned(h) && !turned(piece)).any(|h| {
        [0, 2].iter().any(|axis| half(piece, *axis).is_some_and(|s| at(h, *axis) != 0.0 && (at(h, *axis) - at(piece, *axis)).abs() > s - 1e-6))
    });
    if corner && !edge {
        return Some("The center of a hole is on the edge of its piece or beyond, so it comes out of its side. Every part is already centered in 0: a hole in the middle has no translate, and one near an edge goes inside by its own half.".to_string());
    }
    holes.iter().filter(|h| h["op"] == "cylinder" || h["op"] == "box").find_map(|h| {
        let (from, to) = ends(h)?;
        let inside = |y: f64| y > bottom + 1e-6 && y < top - 1e-6;
        (inside(from) != inside(to)).then(|| {
            format!("A hole goes from y = {from} to y = {to} and its piece from y = {bottom} to y = {top}, so it doesn't go through. For a through hole make it longer than the piece, with 0 in the y of its translate.")
        })
    })
}

/// The everyday names of the materials, in English and Spanish. The sheet shows the one that it became.
const NAMES: &[(&str, &str)] = &[
    ("steel", "steel_304"), ("stainless steel", "steel_304"), ("stainless_steel", "steel_304"), ("acero", "steel_304"), ("acero inoxidable", "steel_304"),
    ("aluminum", "aluminum_6061"), ("aluminium", "aluminum_6061"), ("aluminio", "aluminum_6061"), ("titanium", "titanium_ti64"), ("titanio", "titanium_ti64"),
    ("copper", "copper"), ("cobre", "copper"), ("brass", "brass"), ("latón", "brass"), ("laton", "brass"), ("wood", "oak_wood"), ("oak", "oak_wood"),
    ("madera", "oak_wood"), ("roble", "oak_wood"), ("glass", "glass"), ("vidrio", "glass"), ("cristal", "glass"), ("agua", "water"), ("silicon", "silicon"),
    ("silicio", "silicon"), ("pla", "pla"), ("petg", "petg"), ("abs", "abs"),
];

fn known_as(material: &str) -> Option<&'static str> {
    let low = material.trim().to_lowercase();
    NAMES.iter().find(|(alias, _)| *alias == low).map(|(_, name)| *name)
}

/// Turns what models write into the engine's own form: a diameter, one child, or a move as an operation.
fn long_form(node: &mut Value) {
    if let Some(parts) = node.get_mut("parts").and_then(Value::as_array_mut) {
        let mut lifted = Vec::new();
        for part in parts.iter_mut() {
            pull_nested_parts(part, &mut lifted);
        }
        parts.extend(lifted);
    }
    match node {
        Value::Array(items) => items.iter_mut().for_each(long_form),
        Value::Object(fields) => {
            if let Some(d) = fields.get("diameter").and_then(Value::as_f64).filter(|_| !fields.contains_key("radius")) {
                fields.remove("diameter");
                fields.insert("radius".into(), json!(d / 2.0));
            }
            if let Some(name) = fields.get("material").and_then(Value::as_str).and_then(known_as) {
                fields.insert("material".into(), json!(name));
            }
            if let Some(child) = fields.remove("child") {
                fields.entry("children").or_insert(json!([child]));
            }
            if matches!(fields.get("op").and_then(Value::as_str), Some("translate" | "rotate")) && fields.contains_key("children") {
                fields.insert("op".into(), json!("union"));
            }
            fields.values_mut().for_each(long_form);
        }
        _ => {}
    }
}

/// In kg m², a small piece has a tiny inertia, which is not zero.
fn inertia(value: f64) -> f64 {
    four(value * 1e9) / 1e9
}

fn result_of(d: &GeometryDiagnostics) -> Value {
    let mut out = json!({
        "ok": true,
        "kind": "solid",
        "volume": {"value": four(d.volume_cm3), "unit": "cm^3"},
        "mass": {"value": four(d.estimated_mass_g), "unit": "g"},
        "surface": {"value": four(d.surface_area_mm2), "unit": "mm^2"},
        "size_xyz": {"value": d.dimensions_mm.map(four), "unit": "mm"},
        "center_of_mass_xyz": {"value": d.center_of_mass_mm.map(four), "unit": "mm"},
        "inertia_xyz": {"value": d.inertia_diagonal_kg_m2.map(inertia), "unit": "kg*m^2"},
        "density_g_cm3": d.density_g_cm3,
        "closed": d.watertight,
        "pieces": d.connected_components,
        "volume_uncertainty_pct": d.volume_uncertainty_pct,
    });
    match &d.assembly {
        None => out["material"] = json!(d.material_name),
        Some(a) => {
            out["stands_without_falling"] = json!(a.tipping_stable);
            out["parts"] = a
                .parts
                .iter()
                .map(|p| json!({"name": p.name, "material": p.material.name, "mass": {"value": four(p.mass_g), "unit": "g"}, "volume": {"value": four(p.volume_cm3), "unit": "cm^3"}}))
                .collect();
            // Every pair of a large assembly would fill the memory of the model: the ones that matter are close.
            let near = a.interactions.iter().filter(|p| p.status != "CLEARANCE" || a.interactions.len() <= 6);
            out["contacts"] = near
                .take(12)
                .map(|p| json!({"parts": [p.part_a, p.part_b], "contact": p.status.to_lowercase(), "gap": {"value": p.min_signed_gap_mm, "unit": "mm"}}))
                .collect();
        }
    }
    out
}

fn measured(d: &GeometryDiagnostics) -> Values {
    let three = |v: [f64; 3], by: &str| v.map(|x| four(x).to_string()).join(by);
    let mut items = vec![
        ("mass".to_string(), format!("{} g", four(d.estimated_mass_g))),
        ("volume".into(), format!("{} cm³", four(d.volume_cm3))),
        ("size_xyz".into(), format!("{} mm", three(d.dimensions_mm, " × "))),
        ("center_of_mass".into(), format!("({}) mm", three(d.center_of_mass_mm, ", "))),
    ];
    match &d.assembly {
        None => items.push(("material".into(), d.material_name.replace('_', " "))),
        Some(a) => items.push(("stands".into(), a.tipping_stable.to_string())),
    }
    Values { label: "measured", items }
}

/// The measures of each shape, which the person can change to build the solid again.
/// The measures and the material of a command that the question doesn't say, as paths in it. `before` has the solids of
/// the questions before, whose measures a question such as "and in copper?" keeps.
pub fn supposed(command: &Value, question: &str, earlier: &str, before: &[Value]) -> Vec<String> {
    let said = lengths_in_mm(&scan(&question.replace("3D", " ").replace("3d", " ")));
    let said_before = lengths_in_mm(&scan(earlier));
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
    let whole = with_numbers(command, TEXTS);
    let kept = |path: &str| before.iter().any(|c| with_numbers(c, TEXTS).pointer(path).is_some_and(|v| Some(v) == whole.pointer(path)));
    let given = |v: f64| {
        let halves = || said.iter().flat_map(|a| [*a, a / 2.0, a * 2.0]);
        halves().any(|a| same(a, v)) || said_before.iter().any(|a| same(*a, v)) || halves().any(|a| halves().any(|b| same(a + b, v) || same(a - b, v)))
    };
    let mut out: Vec<String> = fields_of(command)
        .into_iter()
        .filter(|f| f.number && !matches!(f.label, "count" | "array_radius"))
        // How far a hole goes out of its piece is nobody's measure.
        .filter(|f| said.is_empty() || !(f.of.contains("hole ") && matches!(f.label, "height" | "size_x" | "size_y" | "size_z")))
        .filter(|f| f.value.parse().is_ok_and(|v: f64| !given(v)) && !kept(&f.path))
        .map(|f| f.path)
        .collect();
    let names_one = |text: &str| {
        let low = text.to_lowercase();
        NAMES.iter().any(|(alias, _)| low.split(|c: char| !c.is_alphanumeric()).any(|w| w == *alias))
    };
    if !names_one(question) && (!out.is_empty() || !names_one(earlier)) {
        out.push("/material".into());
    }
    out
}

fn fields_of(command: &Value) -> Vec<Field> {
    let mut out = Vec::new();
    match command["parts"].as_array() {
        Some(parts) => {
            for (i, part) in parts.iter().enumerate() {
                shape(&part["root"], format!("/parts/{i}/root"), part["name"].as_str().unwrap_or(""), false, &mut HashMap::new(), &mut out);
            }
        }
        None => shape(&command["root"], "/root".into(), "", false, &mut HashMap::new(), &mut out),
    }
    out.truncate(MAX_FIELDS);
    out
}

fn shape(node: &Value, path: String, part: &str, taken: bool, seen: &mut HashMap<String, usize>, out: &mut Vec<Field>) {
    const MEASURES: &[&str] = &[
        "diameter", "radius", "radius_bottom", "radius_top", "major_radius", "minor_radius", "height", "thickness", "count", "array_radius",
    ];
    let Some(op) = node["op"].as_str() else { return };
    let measures = || node.as_object().into_iter().flat_map(Map::keys).any(|k| k == "size" || MEASURES.contains(&k.as_str()));
    if measures() {
        let name = if taken { "hole" } else { op };
        let n = seen.entry(name.to_string()).or_insert(0);
        *n += 1;
        let kind = op.replace('_', " ");
        let of = if taken { format!("{part} hole {n} ({kind})") } else { format!("{part} {kind} {n}") }.trim().to_string();
        let mut add = |key: &str, label, v: &Value| {
            if let Some(n) = v.as_number() {
                out.push(Field { path: format!("{path}/{key}"), label, of: of.clone(), value: n.to_string(), number: true, tone: None });
            }
        };
        for (i, label) in ["size_x", "size_y", "size_z"].into_iter().enumerate() {
            add(&format!("size/{i}"), label, &node["size"][i]);
        }
        for key in MEASURES {
            add(key, *key, &node[*key]);
        }
    }
    for (i, child) in node["children"].as_array().into_iter().flatten().enumerate() {
        shape(child, format!("{path}/children/{i}"), part, taken || (op == "subtract" && i > 0), seen, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plate() -> Value {
        json!({"op": "solid", "title": "Plate", "material": "aluminum_6061", "root": {"op": "subtract", "children": [
            {"op": "box", "size": [60, 8, 40]}, {"op": "cylinder", "radius": 5, "height": 20}
        ]}})
    }

    #[test]
    fn a_plate_weighs_what_its_formula_says() {
        let a = SolidPack.run(&plate()).unwrap_or_else(|r| panic!("{}", r.error));
        let volume = (60.0 * 8.0 * 40.0 - std::f64::consts::PI * 25.0 * 8.0) / 1000.0;
        let got = a.result["volume"]["value"].as_f64().unwrap();
        assert!((got / volume - 1.0).abs() < 0.001, "{got}, expected {volume}");
        assert_eq!(a.view.tone, Tone::Holds, "{:?}", a.view.warnings);
        assert_eq!(a.view.media.iter().map(|m| m.label).collect::<Vec<_>>(), ["solid_views", "stl", "glb"]);
        let fields: Vec<_> = a.view.fields.iter().map(|f| (f.of.as_str(), f.path.as_str())).collect();
        assert_eq!(fields[0], ("box 1", "/root/children/0/size/0"));
        assert_eq!(fields[3], ("hole 1 (cylinder)", "/root/children/1/radius"));
        assert!(a.view.fields.iter().all(|f| plate().pointer(&f.path).is_some()));
    }

    #[test]
    fn a_measure_that_nobody_gave_is_told() {
        let of = |command: &Value, question: &str| supposed(command, question, "", &[]);
        assert_eq!(of(&plate(), "A PLA plate of 60 x 40 mm and 8 mm thick, with a hole of 10 mm."), Vec::<String>::new());
        assert_eq!(of(&plate(), "A plate of 6 x 4 cm and 8 mm thick, with a hole of 10 mm."), ["/material"]);
        let stool = json!({"op": "solid", "material": "steel_304", "root": {"op": "subtract", "children": [{"op": "cylinder", "diameter": 350, "height": 30}, {"op": "box", "size": [20, 40, 20]}]}});
        let all = of(&stool, "Hazme un taburete normal en 3D");
        assert!(all.contains(&"/root/children/0/diameter".to_string()) && all.contains(&"/root/children/1/size/0".to_string()) && all.contains(&"/material".to_string()), "{all:?}");
        // The question before it gave them.
        assert!(supposed(&plate(), "¿Y en cobre?", "Una placa de PLA de 60 x 40 x 8 mm con un agujero de 10 mm", &[plate()]).is_empty());
        let a = SolidPack.run(&plate()).unwrap_or_else(|r| panic!("{}", r.error));
        assert_eq!(a.result["taken_out_in_mm"], json!(["hole 1 (cylinder) radius: 5", "hole 1 (cylinder) height: 20"]));
    }

    #[test]
    fn parts_in_the_same_place_are_a_collision() {
        let part = |name: &str, x: f64| json!({"name": name, "material": "brass", "root": {"op": "sphere", "radius": 10, "translate": [x, 0, 0]}});
        let a = SolidPack.run(&json!({"op": "solid", "resolution": 200, "parts": [part("a", 0.0), part("b", 12.0)]})).unwrap_or_else(|r| panic!("{}", r.error));
        assert_eq!((a.view.verdict, a.view.tone), ("solid_collides", Tone::Fails));
        assert_eq!(a.view.table.unwrap().rows.len(), 1);
        assert!(a.view.warnings.iter().any(|w| w.key == "solid_grid"), "the lowered grid is told");
    }

    #[test]
    fn the_examples_answer_their_question() {
        let built = |(_, command): (&str, &str)| SolidPack.run(&serde_json::from_str(command).unwrap()).unwrap_or_else(|r| panic!("{}", r.error));
        let plate = built(PLATE);
        let mass = (60.0 * 8.0 * 40.0 - std::f64::consts::PI * 25.0 * 8.0) / 1000.0 * 1.24;
        let got = plate.result["mass"]["value"].as_f64().unwrap();
        assert!((got / mass - 1.0).abs() < 0.001, "{got}, expected {mass}");
        assert_eq!(plate.view.fields[3].path, "/root/children/1/diameter");
        assert_eq!(built(PIN).view.verdict, "solid");
    }

    #[test]
    fn a_thin_frame_gets_the_grid_that_it_needs() {
        let frame = json!({"op": "solid", "material": "aluminio", "root": {"op": "subtract", "children": [
            {"op": "box", "size": [100, 5, 80]}, {"op": "box", "size": [80, 5, 60]}]}});
        let a = SolidPack.run(&frame).unwrap_or_else(|r| panic!("{}", r.error));
        let got = a.result["volume"]["value"].as_f64().unwrap();
        assert!((got / 16.0 - 1.0).abs() < 0.001, "{got}");
    }

    #[test]
    fn a_hole_that_misses_the_piece_is_told() {
        let missed = json!({"op": "solid", "material": "pla", "root": {"op": "subtract", "children": [
            {"op": "box", "size": [60, 8, 40]}, {"op": "cylinder", "diameter": 10, "height": 20, "translate": [48, 0, 0]}]}});
        let a = SolidPack.run(&missed).unwrap_or_else(|r| panic!("{}", r.error));
        assert!(a.result["warnings"].to_string().contains("removes nothing"), "{}", a.result);
        assert_eq!(a.view.tone, Tone::Unknown);
    }

    #[test]
    fn what_small_models_write_is_understood() {
        let odd = json!({"op": "solid", "material": "Latón", "root": {"op": "subtract", "children": [{"op": "box", "size": ["60", 8, 40]},
            {"op": "translate", "translate": [18, 0, 0], "child": {"op": "cylinder", "diameter": "10", "height": 20}}]}});
        let a = SolidPack.run(&odd).unwrap_or_else(|r| panic!("{}", r.error));
        let x = a.result["center_of_mass_xyz"]["value"][0].as_f64().unwrap();
        assert_eq!(a.result["material"], "brass");
        assert!(x < -0.3, "the hole is on the right: {x}");
    }

    #[test]
    fn a_solid_that_is_not_the_one_of_the_question_is_doubted() {
        let of = |root: Value, material: &str, question: &str| doubt(&json!({"op": "solid", "material": material, "root": root}), question);
        let tube = "A brass tube of 30 mm outside, 20 mm inside and 40 mm long. What does it weigh?";
        let cylinder = |d: f64, h: f64, y: f64| json!({"op": "cylinder", "diameter": d, "height": h, "translate": [0, y, 0]});
        let minus = |hole: Value| json!({"op": "subtract", "children": [cylinder(30.0, 40.0, 0.0), hole]});
        assert!(of(cylinder(30.0, 40.0, 0.0), "brass", tube).unwrap().text.contains("hollow"));
        assert!(of(minus(cylinder(20.0, 40.0, 0.0)), "aluminum_6061", tube).unwrap().text.contains("says brass"));
        assert!(of(minus(cylinder(20.0, 40.0, 20.0)), "brass", tube).unwrap().text.contains("doesn't go through"));
        assert_eq!(of(minus(cylinder(20.0, 40.0, 0.0)), "brass", tube), None);
        assert_eq!(of(minus(cylinder(20.0, 50.0, 0.0)), "latón", tube), None);
        assert_eq!(of(minus(cylinder(20.0, 30.0, 0.0)), "brass", tube), None, "an inside closed on both ends is hollow too");
        assert_eq!(of(cylinder(20.0, 50.0, 0.0), "steel", "A steel cylinder of 20 mm and 50 mm. What is its mass?"), None);
        for (question, command) in [PLATE, PIN] {
            assert_eq!(doubt(&serde_json::from_str(command).unwrap(), question), None);
        }
    }

    #[test]
    fn a_mistake_comes_back_with_the_right_form() {
        for wrong in [json!({"op": "solid"}), json!({"op": "solid", "root": {"op": "sphere", "width": 10}}), json!({"op": "solid", "root": {"op": "box", "size": [60, 0.01, 40]}})] {
            assert!(SolidPack.run(&wrong).unwrap_err().usage.is_some(), "{wrong}");
        }
        let stray_mat = json!({
            "op": "solid",
            "parts": [{"name": "base", "material": "steel_304", "root": {"op": "box", "size": [60, 20, 40], "material": "aluminum_6061"}}]
        });
        let err = SolidPack.run(&stray_mat).unwrap_err();
        assert!(err.error.contains("cannot have \"material\" or \"root\""), "{}", err.error);
        assert!(err.usage.unwrap().contains("\"parts\""), "multi-part mistake should return a parts usage example");
        // A sibling part pulled into `children` by a dropped `]` is cleanly hoisted back into `parts`.
        let nested = json!({
            "op": "solid",
            "parts": [{
                "name": "base",
                "material": "steel_304",
                "root": {
                    "op": "subtract",
                    "children": [
                        {"op": "box", "size": [60, 20, 40]},
                        {"op": "cylinder", "diameter": 10, "height": 30},
                        {"name": "top", "material": "aluminum_6061", "root": {"op": "cylinder", "diameter": 20, "height": 20, "translate": [0, 20, 0]}}
                    ]
                }
            }]
        });
        let built = SolidPack.run(&nested).unwrap_or_else(|r| panic!("{}", r.error));
        assert_eq!(built.result["parts"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn stacked_assembly_gap_and_collision_are_doubted() {
        let q = "Build a steel base flange 20 mm thick and an aluminum cylinder resting on top of the flange. What is the total mass?";
        let cmd = json!({"op": "solid", "parts": [{"name": "base", "material": "steel_304", "root": {"op": "box", "size": [200, 20, 100]}}, {"name": "cyl", "material": "aluminum_6061", "root": {"op": "cylinder", "diameter": 60, "height": 80}}]});
        let parts = json!([{"name": "base"}, {"name": "cyl"}]);
        let floating = json!({"parts": parts, "contacts": [{"parts": ["base", "cyl"], "contact": "clearance", "gap": {"value": 50.0, "unit": "mm"}}]});
        let colliding = json!({"parts": parts, "contacts": [{"parts": ["base", "cyl"], "contact": "collision", "gap": {"value": -10.0, "unit": "mm"}}]});
        let touching = json!({"parts": parts, "contacts": [{"parts": ["base", "cyl"], "contact": "touching", "gap": {"value": 0.0, "unit": "mm"}}]});
        assert_eq!(assembly_contact(&cmd, &floating, q).map(|d| d.key), Some("doubt_gap"));
        assert_eq!(assembly_contact(&cmd, &colliding, q).map(|d| d.key), Some("doubt_through"));
        assert_eq!(assembly_contact(&cmd, &touching, q), None);
        // Fit/clearance questions must not be doubted.
        assert_eq!(assembly_contact(&cmd, &floating, "Does the cylinder fit on top with clearance?"), None);
    }

    #[test]
    fn only_a_question_about_pieces_needs_it() {
        assert!(SolidPack.matches("An aluminium plate, 8 mm thick, with a hole") && SolidPack.matches("Dibuja en 3D un engranaje"));
        assert!(!SolidPack.matches("A block of 20 g takes up 8 cm^3. Find its density."));
    }
}
