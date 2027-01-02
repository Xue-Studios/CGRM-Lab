//! Asks a real model the questions of `tests/live.json`, with the same words and engines as the app, and says where it
//! fails to use a backpack. It needs a model, so it only runs when it is asked for:
//!
//! `tests/unseen.json` is apart: things that no guide or example names, with answers written before any model was asked.
//! Its score is told by itself, and a guide is never changed because of it. CGRM_LIVE_SET=unseen asks those.
//! `tests/fresh.json` is the exam. Each question has one answer that the model can give with backpacks or without them
//! (CGRM_LIVE_BACKPACKS=off), so a person marks the replies. Once Lab is changed because of it, it is no exam any more,
//! and another set takes its place: `tests/fresh2.json` was written after the first one was marked, before the change was measured.
//! `tests/fresh3.json` is for the version where the model answers first, and `tests/fresh4.json` for what was mended after it.
//! `tests/fresh6.json` is for the same version once Lab read the curve of a question by itself, and
//! `tests/fresh7.json` and `tests/fresh8.json` for what came after.
//! `tests/fresh5.json` is for the version where the model writes a short command for measurements, plots, pieces and sounds.
//!
//! CGRM_LIVE_URL=http://127.0.0.1:8080/v1 cargo test --release -- --ignored --nocapture real_model

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::canvas_dsl::encode_png_rgba;
use crate::check::agree;
use crate::coprocessor::{ModuleRegistry, ModuleToggles, RoutingMode};
use crate::llm_client::EndpointConfig;
use crate::orchestrator::run_turn_with;
use crate::picture_pack;

/// A small blue bar on the left and a large red disc on the right.
fn drawing() -> Value {
    let (w, h) = (320u32, 200u32);
    let mut rgba = Vec::new();
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let disc = (x - 220) * (x - 220) + (y - 100) * (y - 100) < 70 * 70;
            let bar = (30..90).contains(&x) && (80..120).contains(&y);
            rgba.extend(if disc { [200, 50, 30, 255] } else if bar { [30, 70, 180, 255] } else { [255u8; 4] });
        }
    }
    picture_pack::store(&encode_png_rgba(w, h, &rgba).unwrap()).unwrap()
}

fn is_right(q: &Value, command: &Value, result: &Value) -> bool {
    // For what the result can't show, such as notes that sound together.
    let written = command.to_string();
    if q["writes"].as_array().is_some_and(|w| w.iter().all(|w| !written.contains(w.as_str().unwrap_or("")))) {
        return false;
    }
    // A drawing can be accepted and lack half of what was asked.
    if q["op"] == "canvas" && !result["warnings"].is_null() {
        return false;
    }
    // A result with many numbers, such as a fit, where the question doesn't say how to call the one that it asks for.
    if q["where"] == "*" {
        let (want, within) = (q["near"].as_f64().unwrap_or(f64::NAN), q["within"].as_f64().unwrap_or(0.01));
        return numbers_in(result).iter().any(|n| (n / want - 1.0).abs() <= within);
    }
    let Some(got) = q["where"].as_str().and_then(|p| result.pointer(p)) else { return false };
    match (q["near"].as_f64(), got.as_f64()) {
        (Some(want), Some(got)) => (got / want - 1.0).abs() <= q["within"].as_f64().unwrap_or(0.01),
        (Some(_), None) => false,
        _ => *got == q["is"] || got.to_string() == q["is"].as_str().unwrap_or(""),
    }
}

fn numbers_in(value: &Value) -> Vec<f64> {
    match value {
        Value::Number(n) => n.as_f64().into_iter().collect(),
        Value::Array(items) => items.iter().flat_map(numbers_in).collect(),
        Value::Object(fields) => fields.values().flat_map(numbers_in).collect(),
        _ => Vec::new(),
    }
}

/// Everything that a person does with Ollama, against a real one that has no models yet.
#[test]
#[ignore]
fn real_ollama() {
    use crate::local_models::{find, pull, MODEL, OLLAMA};
    use crate::proxy_bridge::{ProxyHandle, SharedProxyState};
    use std::sync::RwLock;

    let models = || find().into_iter().find(|f| f.ollama).map(|f| f.models.models);
    assert_eq!(models(), Some(vec![]), "Ollama answers, and has no models");
    let mut told = Vec::new();
    pull(OLLAMA, MODEL, &AtomicBool::new(false), |done, all| told.push((done, all))).unwrap();
    println!("PULL {} notes, the last one {:?}", told.len(), told.last());
    assert_eq!(models(), Some(vec![MODEL.to_string()]));

    // Another app, which speaks to Lab with an address of Ollama behind it
    for address in ["http://localhost:11434", "127.0.0.1:11434/v1"] {
        let endpoint = EndpointConfig { base_url: address.into(), model: MODEL.into(), ..Default::default() };
        let state = Arc::new(RwLock::new(SharedProxyState { endpoint, toggles: ModuleToggles::default() }));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut lab = ProxyHandle::start(0, state, Arc::new(ModuleRegistry::default_scientific()), tx, None).unwrap();
        let curl = |route: &str, more: &[&str]| {
            let out = std::process::Command::new("curl").args(["-sS", "-i", "--max-time", "600"]).args(more).arg(format!("http://localhost:{}{route}", lab.port)).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
            println!("PROXY {address} {route} {more:?}\n{text}\n");
            text
        };
        assert!(curl("/v1/models?limit=20", &[]).contains(MODEL));
        assert!(curl("/models", &[]).contains(MODEL));
        let ask = |stream: bool| json!({"model": MODEL, "stream": stream, "messages": [{"role": "user", "content": "Three stones weigh 2.31, 2.35 and 2.29 g. What is their mean?"}]}).to_string();
        let whole = curl("/v1/chat/completions", &["-H", "Content-Type: application/json", "-d", &ask(false)]);
        assert!(whole.contains("\"cgrm_used\":true") && whole.contains("2.316"), "2.3167 g, from the engine");
        let pieces = curl("/chat/completions", &["-H", "Content-Type: application/json", "-H", "Transfer-Encoding: chunked", "-H", "Expect: 100-continue", "-d", &ask(true)]);
        assert!(pieces.contains("text/event-stream") && pieces.contains("data: [DONE]") && pieces.contains("2.316"));
        lab.stop();
    }
}

#[test]
#[ignore]
fn real_model() {
    let get = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into());
    let cfg = EndpointConfig { base_url: get("CGRM_LIVE_URL", "http://127.0.0.1:8080/v1"), model: get("CGRM_LIVE_MODEL", "local"), ..Default::default() };
    let part: usize = get("CGRM_LIVE_PART", "0").parse().unwrap();
    let parts: usize = get("CGRM_LIVE_PARTS", "1").parse().unwrap();
    let file_contents = std::env::var("CGRM_LIVE_FILE").ok().map(|p| std::fs::read_to_string(p).unwrap());
    let questions: Vec<Value> = serde_json::from_str(match file_contents.as_deref() {
        Some(raw) => raw,
        None => match get("CGRM_LIVE_SET", "").as_str() {
            "unseen" => include_str!("../tests/unseen.json"),
            "fresh" => include_str!("../tests/fresh.json"),
            "fresh2" => include_str!("../tests/fresh2.json"),
            "fresh3" => include_str!("../tests/fresh3.json"),
            "fresh4" => include_str!("../tests/fresh4.json"),
            "fresh5" => include_str!("../tests/fresh5.json"),
            "fresh6" => include_str!("../tests/fresh6.json"),
            "fresh7" => include_str!("../tests/fresh7.json"),
            "fresh8" => include_str!("../tests/fresh8.json"),
            _ => include_str!("../tests/live.json"),
        },
    })
    .unwrap();
    let registry = ModuleRegistry::default_scientific();
    let mut toggles = ModuleToggles::default();
    if get("CGRM_LIVE_BACKPACKS", "") == "off" {
        toggles.mode = RoutingMode::Off;
    }

    // Operations or questions, joined by commas. Nothing means all.
    let only = get("CGRM_LIVE_ONLY", "");
    for q in questions.iter().filter(|q| only.is_empty() || only.split(',').any(|o| q["op"] == o || q["id"] == o)).skip(part).step_by(parts) {
        let (text, op) = (q["question"].as_str().unwrap(), q["op"].as_str().unwrap());
        let offered = registry.active_ids_for_prompt(text, &toggles);
        let given: Vec<Value> = if q["picture"] == true { vec![drawing()] } else { Vec::new() };
        let cancel = Arc::new(AtomicBool::new(false));
        let out = run_turn_with(&cfg, &[], text, &given, &toggles, &registry, &cancel, |_| {});
        let line = match out {
            Err(e) => json!({"id": q["id"], "right": false, "error": e}),
            Ok(out) => {
                let ran: Vec<(Value, Value)> =
                    out.trace.iter().flat_map(|s| s.commands.iter().cloned().zip(s.results.iter().cloned())).collect();
                let (commands, results): (Vec<Value>, Vec<Value>) = ran.iter().filter(|(_, r)| r["ok"] == true).cloned().unzip();
                let doubted = !registry.doubts(&commands, &results, text).is_empty();
                let agreement = out.answered.as_ref().map(|a| agree(&a.first, &commands, &results, text, doubted));
                let used = ran.iter().any(|(c, r)| c["op"] == op && is_right(q, c, r));
                let low = out.reply.to_lowercase();
                let says = q["reply"].as_array().is_none_or(|w| w.iter().any(|w| low.contains(w.as_str().unwrap_or(""))));
                let right = says && if op == "none" { ran.is_empty() } else { used };
                json!({
                    "id": q["id"], "right": right, "offered": offered, "rounds": out.rounds, "seconds": (out.llm_ms / 1000.0).round(),
                    "tokens": [out.usage.prompt_tokens, out.usage.completion_tokens],
                    "ran": ran.iter().map(|(c, r)| json!([c, r])).collect::<Vec<_>>(),
                    "raw": out.trace.iter().map(|s| s.raw_block.as_str()).collect::<Vec<_>>(), "log": out.process_log, "unreadable": out.trace.iter().filter(|s| s.commands.is_empty()).map(|s| json!([s.raw_block, s.results])).collect::<Vec<_>>(),
                    "reply": out.reply, "told": crate::sheet::told(&registry, &out.trace), "figure": out.figure.is_some(), "doubted": doubted, "status": out.status, "answered": out.answered, "agreement": agreement, "own_numbers": out.number_check.map(|c| c.unmatched),
                })
            }
        };
        println!("LIVE {line}");
    }
}
