//! OpenAI-compatible HTTP client supporting SSE streaming, `stream_options` fallback, and socket cancel.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434/v1".into(),
            api_key: String::new(),
            model: String::new(),
            temperature: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMsg {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated: bool,
}

impl TokenUsage {
    pub fn add(&mut self, other: &TokenUsage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
        self.estimated = self.estimated || other.estimated;
    }
}

#[derive(Debug, Clone)]
pub struct CompletionResult {
    pub content: String,
    pub reasoning: String,
    pub usage: TokenUsage,
    pub latency_ms: f64,
    /// It ran out of tokens, so something is missing at the end.
    pub cut: bool,
    /// It was asked twice, because the first time it only thought.
    pub retried: bool,
}

/// How much a model may write, and whether it should go straight to the answer.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The thinking counts here too.
    pub max_tokens: u32,
    /// Letters of the answer itself. A model that repeats itself stops here.
    pub max_visible: usize,
    /// Asks the server to turn the thinking off. Many servers ignore it.
    pub no_thinking: bool,
}

/// Whether a text ends in the same piece again and again, such as a drawing of `|` that never ends. The rule of a table and
/// a long list of zeros are shorter.
pub fn goes_round(text: &str) -> bool {
    const TAIL: usize = 800;
    let bytes = text.trim_end().as_bytes();
    let Some(from) = bytes.len().checked_sub(TAIL) else { return false };
    let tail = &bytes[from..];
    // A drawing that grows, such as a slope of spaces and a `\`, has few signs and no period.
    let few = bytes.len().checked_sub(2 * TAIL).is_some_and(|from| {
        let mut seen: Vec<u8> = bytes[from..].to_vec();
        seen.sort_unstable();
        seen.dedup();
        seen.len() <= 5
    });
    // A tube of eight lines drawn over and over took Qwen3.5 4B twenty minutes.
    let long = bytes.len().checked_sub(2 * TAIL).is_some_and(|from| (81..=400).any(|period| bytes[from + period..] == bytes[from..bytes.len() - period]));
    few || long || (1..=80).any(|period| tail[period..] == tail[..TAIL - period])
}

/// What every server took before the limit grew, for the ones whose models hold less.
const SMALL_MAX_TOKENS: u32 = 2048;

fn build_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(120))
        .build()
}

fn build_probe_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5))
        .build()
}

pub fn endpoint_url(base_url: &str, path: &str) -> String {
    // People paste an address as a program shows it: without http://, or with the whole route.
    let mut base = base_url.trim().trim_end_matches('/');
    for route in ["/chat/completions", "/models"] {
        base = base.strip_suffix(route).unwrap_or(base);
    }
    let base = if base.contains("://") {
        base.to_string()
    } else {
        // A server at home has a port, and one on the internet gets the key only over https.
        let host = base.split('/').next().unwrap_or("");
        let scheme = if host.contains(':') || host.eq_ignore_ascii_case("localhost") { "http" } else { "https" };
        format!("{scheme}://{base}")
    };
    // Gemini has its version in the middle: /v1beta/openai
    let version = |part: &str| part.strip_prefix('v').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    let rel = if base.split('/').skip(3).any(version) && path.starts_with("/v1/") { &path[3..] } else { path };
    format!("{base}{rel}")
}

fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    ((text.len() as u64) + 3) / 4
}

fn estimate_usage(messages: &[ChatMsg], reply: &str) -> TokenUsage {
    let prompt_chars: usize = messages.iter().map(|m| m.content.len() + m.role.len() + 4).sum();
    let p = ((prompt_chars as u64) + 3) / 4;
    let c = estimate_tokens(reply).max(1);
    TokenUsage {
        prompt_tokens: p,
        completion_tokens: c,
        total_tokens: p + c,
        estimated: true,
    }
}

fn parse_usage_obj(v: &Value) -> Option<TokenUsage> {
    let u = v.get("usage")?.as_object()?;
    let comp = u.get("completion_tokens").and_then(|x| x.as_u64())?;
    let prompt = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let total = u.get("total_tokens").and_then(|x| x.as_u64()).unwrap_or(prompt + comp);
    Some(TokenUsage {
        prompt_tokens: prompt,
        completion_tokens: comp,
        total_tokens: total,
        estimated: false,
    })
}

/// A model of a server, and whether it works in the cloud, when the server says so.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    pub cloud: Option<bool>,
}

pub fn fetch_models(cfg: &EndpointConfig) -> Result<Vec<String>, String> {
    Ok(list_models(cfg)?.into_iter().map(|m| m.id).collect())
}

pub fn list_models(cfg: &EndpointConfig) -> Result<Vec<Listed>, String> {
    let agent = build_probe_agent();
    let url = endpoint_url(&cfg.base_url, "/v1/models");
    let mut req = agent.get(&url).set("Accept-Encoding", "identity");
    if !cfg.api_key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(code, r) => format!("HTTP {code} from {url}: {}", r.into_string().unwrap_or_default()),
        e => format!("Network error calling {url}: {e}"),
    })?;
    let val: Value = resp.into_json().map_err(|e| format!("Invalid /models JSON: {e}"))?;
    let listed = |item: &Value| {
        let id = item["id"].as_str()?;
        // Jan and Atomic Chat say "remote", and llama.cpp puts its own name. Gemini writes models/ before each one.
        let cloud = match item["owned_by"].as_str() {
            Some("remote") => Some(true),
            Some("llamacpp") => Some(false),
            _ => None,
        };
        Some(Listed { id: id.strip_prefix("models/").unwrap_or(id).to_string(), cloud })
    };
    Ok(val["data"].as_array().map(|items| items.iter().filter_map(listed).collect()).unwrap_or_default())
}

pub fn chat_completion(
    cfg: &EndpointConfig,
    messages: &[ChatMsg],
    max_tokens: u32,
    cancel: &Arc<AtomicBool>,
) -> Result<CompletionResult, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled by user.".into());
    }
    let t0 = Instant::now();
    let agent = build_agent();
    let url = endpoint_url(&cfg.base_url, "/v1/chat/completions");
    let (resp, _) = send(&agent, cfg, &url, messages, &[(max_tokens, Thinking::Free, false)], false, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled by user.".into());
    }
    let val: Value = resp.into_json().map_err(|e| format!("Invalid completion JSON: {e}"))?;
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let reasoning = val
        .pointer("/choices/0/message/reasoning_content")
        .or_else(|| val.pointer("/choices/0/message/reasoning"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let usage = parse_usage_obj(&val).unwrap_or_else(|| estimate_usage(messages, &content));
    Ok(CompletionResult {
        content,
        reasoning,
        cut: val.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("length"),
        retried: false,
        usage,
        latency_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

/// How much the model should think before it answers. Servers know different fields for it, and some refuse them.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Thinking {
    Off,
    Low,
    Free,
}

/// The tokens, the thinking, and whether to ask for the count of tokens.
type Way = (u32, Thinking, bool);

/// What a model accepted, so that the next question doesn't try again what it refuses.
#[derive(Debug, Clone, Copy)]
struct Manners {
    way: usize,
    /// The newer models of OpenAI take the limit under another name, and some take no temperature.
    new_limit: bool,
    temperature: bool,
}

static MANNERS: Mutex<BTreeMap<String, Manners>> = Mutex::new(BTreeMap::new());

fn payload(cfg: &EndpointConfig, messages: &[ChatMsg], (most, thinking, usage): Way, manners: Manners, stream: bool) -> Value {
    let mut asked = json!({ "model": cfg.model, "messages": messages, "stream": stream });
    asked[if manners.new_limit { "max_completion_tokens" } else { "max_tokens" }] = json!(most);
    if manners.temperature {
        asked["temperature"] = json!(cfg.temperature);
    }
    if usage {
        asked["stream_options"] = json!({"include_usage": true});
    }
    match thinking {
        // llama.cpp, vLLM, SGLang and Jan read the first one, and Ollama the second.
        Thinking::Off => {
            asked["chat_template_kwargs"] = json!({"enable_thinking": false});
            asked["reasoning_effort"] = json!("none");
        }
        // The thinking of some models in the cloud can't be turned off.
        Thinking::Low => asked["reasoning_effort"] = json!("low"),
        Thinking::Free => {}
    }
    asked
}

/// Asks in the first way that the server takes. It gives the answer and the tokens that it allowed.
fn send(
    agent: &ureq::Agent,
    cfg: &EndpointConfig,
    url: &str,
    messages: &[ChatMsg],
    ways: &[Way],
    stream: bool,
    cancel: &AtomicBool,
) -> Result<(ureq::Response, u32), String> {
    let who = format!("{url} {} {stream}", cfg.model);
    let known = MANNERS.lock().ok().and_then(|m| m.get(&who).copied());
    let mut manners = known.unwrap_or(Manners { way: 0, new_limit: false, temperature: true });
    manners.way = manners.way.min(ways.len() - 1);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled by user.".into());
        }
        let mut req = agent.post(url).set("Content-Type", "application/json").set("Accept-Encoding", "identity");
        if !cfg.api_key.trim().is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
        }
        let (code, said) = match req.send_json(payload(cfg, messages, ways[manners.way], manners, stream)) {
            Ok(r) => {
                // One long question can need the small way, and the next one not.
                if ways[manners.way].0 == ways[0].0 {
                    MANNERS.lock().map(|mut m| m.insert(who, manners)).ok();
                }
                return Ok((r, ways[manners.way].0));
            }
            Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
            Err(e) => return Err(format!("Network error calling {url}: {e}")),
        };
        if code == 400 && !manners.new_limit && said.contains("max_completion_tokens") {
            manners.new_limit = true;
        } else if code == 400 && manners.temperature && said.to_ascii_lowercase().contains("temperature") {
            manners.temperature = false;
        } else if matches!(code, 400 | 422 | 500) && manners.way + 1 < ways.len() {
            manners.way += 1;
        } else {
            return Err(format!("HTTP {code} from {url}: {said}"));
        }
    }
}

#[allow(dead_code)]
pub fn chat_completion_stream<F: FnMut(&str)>(
    cfg: &EndpointConfig,
    messages: &[ChatMsg],
    max_tokens: u32,
    cancel: &Arc<AtomicBool>,
    mut on_delta: F,
) -> Result<CompletionResult, String> {
    let limits = Limits { max_tokens, max_visible: usize::MAX, no_thinking: false };
    chat_completion_stream_ex(cfg, messages, limits, None, cancel, |txt, is_reasoning| {
        if !is_reasoning {
            on_delta(txt);
        }
    })
}

/// Streams OpenAI-compatible SSE chunks, separating `reasoning_content` / `<think>...</think>`
/// (`is_reasoning = true`) from visible `content` (`is_reasoning = false`).
///
/// `content_stop` stops reading ONLY when the marker appears in visible `content`
/// (never inside `reasoning_content` or `<think>`), preventing thinking models from
/// stopping early when quoting instructions.
pub fn chat_completion_stream_ex<F: FnMut(&str, bool)>(
    cfg: &EndpointConfig,
    messages: &[ChatMsg],
    limits: Limits,
    content_stop: Option<&str>,
    cancel: &Arc<AtomicBool>,
    mut on_delta: F,
) -> Result<CompletionResult, String> {
    enum Part {
        Delta(String, bool),
        Done(Result<CompletionResult, String>),
    }
    // A model can take a minute to read a question before its first word. The one who waits for it is another thread, so
    // that a stop is a stop at once. That thread hangs up with the next word, and the model stops too.
    let (tx, rx) = mpsc::channel();
    let (cfg, messages, stop, flag) = (cfg.clone(), messages.to_vec(), content_stop.map(str::to_string), Arc::clone(cancel));
    thread::spawn(move || {
        let done = stream_here(&cfg, &messages, limits, stop.as_deref(), &flag, |text, thinks| {
            let _ = tx.send(Part::Delta(text.to_string(), thinks));
        });
        let _ = tx.send(Part::Done(done));
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Part::Delta(text, thinks)) => on_delta(&text, thinks),
            Ok(Part::Done(done)) => return done,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("The answer of the model was lost.".into()),
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled by user.".into());
        }
    }
}

fn stream_here<F: FnMut(&str, bool)>(
    cfg: &EndpointConfig,
    messages: &[ChatMsg],
    limits: Limits,
    content_stop: Option<&str>,
    cancel: &Arc<AtomicBool>,
    mut on_delta: F,
) -> Result<CompletionResult, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled by user.".into());
    }
    let t0 = Instant::now();
    let agent = build_agent();
    let url = endpoint_url(&cfg.base_url, "/v1/chat/completions");

    // Never send `stop` to upstream so reasoning_content quoting tags cannot prematurely abort
    let (all, small) = (limits.max_tokens, limits.max_tokens.min(SMALL_MAX_TOKENS));
    // A server that doesn't know a field, or whose model holds less text, refuses the whole question: ask for less each time.
    let mut ways = vec![(all, Thinking::Free, true), (small, Thinking::Free, true), (small, Thinking::Free, false)];
    if limits.no_thinking {
        ways = vec![(all, Thinking::Off, true), (all, Thinking::Low, true), (all, Thinking::Free, true), (small, Thinking::Off, true), (small, Thinking::Free, true), (small, Thinking::Free, false)];
    }
    ways.dedup();
    let (resp, max_tokens) = send(&agent, cfg, &url, messages, &ways, true, cancel)?;
    let ran_out = |reason: Option<&str>, usage: &TokenUsage| reason == Some("length") || (!usage.estimated && usage.completion_tokens >= u64::from(max_tokens));

    let content_type = resp.content_type().to_ascii_lowercase();
    if content_type.contains("application/json") {
        let val: Value = resp.into_json().map_err(|e| format!("Invalid JSON response: {e}"))?;
        let raw_content = val
            .pointer("/choices/0/message/content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        let mut reasoning = val
            .pointer("/choices/0/message/reasoning_content")
            .or_else(|| val.pointer("/choices/0/message/reasoning"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        let (clean_content, inline_think) = split_inline_think(&raw_content);
        if !inline_think.is_empty() {
            if !reasoning.is_empty() {
                reasoning.push('\n');
            }
            reasoning.push_str(&inline_think);
        }
        if !reasoning.is_empty() {
            on_delta(&reasoning, true);
        }
        if !clean_content.is_empty() {
            on_delta(&clean_content, false);
        }
        let usage = parse_usage_obj(&val).unwrap_or_else(|| estimate_usage(messages, &raw_content));
        return Ok(CompletionResult {
            content: clean_content,
            reasoning,
            cut: ran_out(val.pointer("/choices/0/finish_reason").and_then(Value::as_str), &usage),
            retried: false,
            usage,
            latency_ms: t0.elapsed().as_secs_f64() * 1000.0,
        });
    }

    let mut reader = BufReader::new(resp.into_reader());
    let mut full = String::new();
    let mut full_reasoning = String::new();
    let mut usage: Option<TokenUsage> = None;
    let mut line = String::new();
    let mut in_think_tag = false;
    let mut tag_buf = String::new();
    let mut finish: Option<String> = None;
    let mut too_long = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(reader);
            return Err("Cancelled by user.".into());
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled by user.".into());
                }
                return Err(format!("Stream read error: {e}"));
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        let Some(data) = trimmed.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        if let Ok(val) = serde_json::from_str::<Value>(data) {
            if let Some(u) = parse_usage_obj(&val) {
                usage = Some(u);
            }
            // A server in the cloud can fail when it has already said that all is well.
            if val["error"].is_object() && full.is_empty() && tag_buf.is_empty() {
                return Err(format!("HTTP {} from {url}: {data}", val["error"]["code"].as_u64().unwrap_or(500)));
            }
            if let Some(reason) = val.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
                finish = Some(reason.to_string());
            }
            if let Some(rdelta) = val
                .pointer("/choices/0/delta/reasoning_content")
                .or_else(|| val.pointer("/choices/0/delta/reasoning"))
                .and_then(|c| c.as_str())
            {
                if !rdelta.is_empty() {
                    full_reasoning.push_str(rdelta);
                    on_delta(rdelta, true);
                }
            }
            if let Some(delta) = val.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                if !delta.is_empty() {
                    tag_buf.push_str(delta);
                    loop {
                        if !in_think_tag {
                            if let Some(pos) = tag_buf.find("<think>") {
                                let before = &tag_buf[..pos];
                                if !before.is_empty() {
                                    full.push_str(before);
                                    on_delta(before, false);
                                }
                                tag_buf.drain(..pos + 7);
                                in_think_tag = true;
                            } else if let Some(lt_pos) = tag_buf.rfind('<') {
                                let tail = &tag_buf[lt_pos..];
                                if "<think>".starts_with(tail) {
                                    if lt_pos > 0 {
                                        let emit = tag_buf[..lt_pos].to_string();
                                        full.push_str(&emit);
                                        on_delta(&emit, false);
                                        tag_buf.drain(..lt_pos);
                                    }
                                    break;
                                } else {
                                    let emit = std::mem::take(&mut tag_buf);
                                    full.push_str(&emit);
                                    on_delta(&emit, false);
                                    break;
                                }
                            } else {
                                let emit = std::mem::take(&mut tag_buf);
                                full.push_str(&emit);
                                on_delta(&emit, false);
                                break;
                            }
                        } else if let Some(pos) = tag_buf.find("</think>") {
                            let think_part = &tag_buf[..pos];
                            if !think_part.is_empty() {
                                full_reasoning.push_str(think_part);
                                on_delta(think_part, true);
                            }
                            tag_buf.drain(..pos + 8);
                            in_think_tag = false;
                        } else if let Some(lt_pos) = tag_buf.rfind('<') {
                            let tail = &tag_buf[lt_pos..];
                            if "</think>".starts_with(tail) {
                                if lt_pos > 0 {
                                    let emit = tag_buf[..lt_pos].to_string();
                                    full_reasoning.push_str(&emit);
                                    on_delta(&emit, true);
                                    tag_buf.drain(..lt_pos);
                                }
                                break;
                            } else {
                                let emit = std::mem::take(&mut tag_buf);
                                full_reasoning.push_str(&emit);
                                on_delta(&emit, true);
                                break;
                            }
                        } else {
                            let emit = std::mem::take(&mut tag_buf);
                            full_reasoning.push_str(&emit);
                            on_delta(&emit, true);
                            break;
                        }
                    }
                    if cancel.load(Ordering::Relaxed) {
                        drop(reader);
                        return Err("Cancelled by user.".into());
                    }
                    if full.len() > limits.max_visible || goes_round(&full) {
                        too_long = true;
                        drop(reader);
                        break;
                    }
                    if let Some(marker) = content_stop {
                        if full.contains(marker) {
                            drop(reader);
                            break;
                        }
                    }
                }
            }
        }
    }

    if !tag_buf.is_empty() {
        if in_think_tag {
            full_reasoning.push_str(&tag_buf);
            on_delta(&tag_buf, true);
        } else {
            full.push_str(&tag_buf);
            on_delta(&tag_buf, false);
        }
    }

    let combined_for_est = format!("{full_reasoning}{full}");
    if full.contains("</think>") {
        let (visible, thought) = split_inline_think(&full);
        full_reasoning.push_str(&thought);
        full = visible;
    }
    let final_usage = usage.unwrap_or_else(|| estimate_usage(messages, &combined_for_est));
    Ok(CompletionResult {
        content: full,
        reasoning: full_reasoning,
        cut: too_long || ran_out(finish.as_deref(), &final_usage),
        retried: false,
        usage: final_usage,
        latency_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

fn split_inline_think(raw: &str) -> (String, String) {
    let mut visible = String::new();
    let mut think = String::new();
    let mut rest = raw;
    // Some servers put the opening tag in the prompt, so only the closing one arrives.
    if let Some(end) = rest.find("</think>").filter(|end| rest.find("<think>").is_none_or(|start| start > *end)) {
        think.push_str(&rest[..end]);
        rest = &rest[end + 8..];
    }
    while let Some(s) = rest.find("<think>") {
        visible.push_str(&rest[..s]);
        let after = &rest[s + 7..];
        if let Some(e) = after.find("</think>") {
            think.push_str(&after[..e]);
            rest = &after[e + 8..];
        } else {
            think.push_str(after);
            rest = "";
            break;
        }
    }
    visible.push_str(rest);
    (visible.trim().to_string(), think.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_text_that_goes_round_is_told_from_a_long_one() {
        assert!(goes_round(&("The stairs:\n".to_string() + &"       |\n".repeat(120))));
        assert!(goes_round(&"and so on, ".repeat(90)));
        let tube = "      |              |\n       \\____________/ \n       |__________|\n      /            \\\n     |              |\n    ( )            ( )\n";
        assert!(goes_round(&tube.repeat(14)) && !goes_round(&tube.repeat(6)));
        let slope: String = (0..60).map(|i| format!("{}\\\n", " ".repeat(i))).collect();
        assert!(goes_round(&slope));
        let table: String = (0..60).map(|i| format!("| {i} | {} |\n", i * i)).collect();
        assert!(!goes_round(&table) && !goes_round(&"|".repeat(200)));
    }

    #[test]
    fn an_address_works_as_people_write_it() {
        for written in ["http://localhost:11434", "http://localhost:11434/", "http://localhost:11434/v1", "http://localhost:11434/v1/", "localhost:11434", " http://localhost:11434/v1/chat/completions"] {
            assert_eq!(endpoint_url(written, "/v1/models"), "http://localhost:11434/v1/models", "{written}");
        }
        assert_eq!(endpoint_url("api.openai.com/v1", "/v1/models"), "https://api.openai.com/v1/models");
        assert_eq!(endpoint_url("https://opencode.ai/zen/v1", "/v1/chat/completions"), "https://opencode.ai/zen/v1/chat/completions");
        assert_eq!(endpoint_url("https://openrouter.ai/api/v1", "/v1/models"), "https://openrouter.ai/api/v1/models");
        for gemini in ["https://generativelanguage.googleapis.com/v1beta/openai/", "generativelanguage.googleapis.com/v1beta/openai/chat/completions"] {
            assert_eq!(endpoint_url(gemini, "/v1/chat/completions"), "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions");
        }
        assert_eq!(endpoint_url("http://v2.local:8080", "/v1/models"), "http://v2.local:8080/v1/models");
    }

    fn spawn_mock_server<H: Fn(String) -> String + Send + 'static>(handler: H) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if expected_total.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdr = String::from_utf8_lossy(&raw[..pos]);
                            let cl = hdr
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + cl);
                        }
                    }
                    if let Some(tot) = expected_total {
                        if raw.len() >= tot {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&raw).to_string();
                let resp = handler(req);
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
                let _ = s.shutdown(std::net::Shutdown::Write);
            }
        });
        format!("http://{addr}/v1")
    }

    #[test]
    fn a_closing_tag_alone_ends_the_thinking() {
        let split = |s| split_inline_think(s);
        assert_eq!(split("so it is 4\n</think>\n\nFour."), ("Four.".into(), "so it is 4".into()));
        assert_eq!(split("<think>a</think>b"), ("b".into(), "a".into()));
        assert_eq!(split("plain"), ("plain".into(), String::new()));
    }

    #[test]
    fn test_sse_streaming_and_usage() {
        let base = spawn_mock_server(|_| {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"exact \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"science\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3,\"total_tokens\":15}}\n\n",
                "data: [DONE]\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut chunks = Vec::new();
        let res = chat_completion_stream(
            &cfg,
            &[ChatMsg { role: "user".into(), content: "hi".into() }],
            128,
            &cancel,
            |d| chunks.push(d.to_string()),
        )
        .expect("stream");
        assert_eq!(chunks, vec!["Hello ", "exact ", "science"]);
        assert_eq!(res.content, "Hello exact science");
        assert_eq!(res.usage.prompt_tokens, 12);
        assert_eq!(res.usage.completion_tokens, 3);
        assert_eq!(res.usage.total_tokens, 15);
        assert!(!res.usage.estimated);
    }

    #[test]
    fn test_stream_options_400_fallback() {
        let base = spawn_mock_server(|req| {
            if req.contains("stream_options") {
                let err = "{\"error\":\"unknown field stream_options\"}";
                return format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    err.len(),
                    err
                );
            }
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Fallback ok\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let res = chat_completion_stream(
            &cfg,
            &[ChatMsg { role: "user".into(), content: "test prompt".into() }],
            128,
            &cancel,
            |_| {},
        )
        .expect("fallback");
        assert_eq!(res.content, "Fallback ok");
        assert!(res.usage.estimated);
        assert!(res.usage.completion_tokens >= 1);
    }

    #[test]
    fn a_model_in_the_cloud_is_asked_as_it_wants_and_only_learns_once() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        // A model like the newer ones of OpenAI and Gemini: another name for the limit, no temperature, and thinking that can't be turned off
        let base = spawn_mock_server(move |req| {
            heard.lock().unwrap().push(req.clone());
            let refused = [("\"max_tokens\"", "Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead."), ("\"temperature\"", "Unsupported value: 'temperature'."), ("\"none\"", "This model can't stop thinking."), ("chat_template_kwargs", "Unknown name.")];
            let (status, body) = match refused.iter().find(|(field, _)| req.contains(field)) {
                Some((_, why)) => ("400 Bad Request", json!({"error": {"message": why}}).to_string()),
                None => ("200 OK", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n".to_string()),
            };
            format!("HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        });
        let cfg = EndpointConfig { base_url: base, model: "cloudy".into(), ..Default::default() };
        let limits = Limits { max_tokens: 6144, max_visible: 8000, no_thinking: true };
        let hi = [ChatMsg { role: "user".into(), content: "hi".into() }];
        for requests in [4, 5] {
            let res = chat_completion_stream_ex(&cfg, &hi, limits, None, &Arc::new(AtomicBool::new(false)), |_, _| {}).expect("cloud");
            assert_eq!(res.content, "ok");
            assert_eq!(asked.lock().unwrap().len(), requests);
        }
        let last = asked.lock().unwrap().last().unwrap().clone();
        assert!(last.contains("\"max_completion_tokens\":6144") && last.contains("\"reasoning_effort\":\"low\""), "{last}");
    }

    #[test]
    fn an_error_in_the_middle_of_the_stream_is_told() {
        let base = spawn_mock_server(|_| {
            let body = "data: {\"error\":{\"code\":402,\"message\":\"Insufficient credits\"}}\n\n";
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let hi = [ChatMsg { role: "user".into(), content: "hi".into() }];
        let err = chat_completion_stream(&cfg, &hi, 64, &Arc::new(AtomicBool::new(false)), |_| {}).unwrap_err();
        assert!(err.starts_with("HTTP 402 from http") && err.contains("Insufficient credits"), "{err}");
    }

    #[test]
    fn a_server_with_less_room_is_asked_for_less() {
        let base = spawn_mock_server(|req| {
            let (status, body) = if req.contains("enable_thinking") && req.contains("\"max_tokens\":2048") {
                ("200 OK", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n")
            } else {
                ("400 Bad Request", "{\"error\":\"max_tokens is larger than the context\"}")
            };
            format!("HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let limits = Limits { max_tokens: 6144, max_visible: 8000, no_thinking: true };
        let hi = [ChatMsg { role: "user".into(), content: "hi".into() }];
        let res = chat_completion_stream_ex(&cfg, &hi, limits, None, &Arc::new(AtomicBool::new(false)), |_, _| {}).expect("less room");
        assert_eq!((res.content.as_str(), res.cut), ("ok", true));
    }

    #[test]
    fn test_cancel_aborts_mid_stream() {
        let base = spawn_mock_server(|_| {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel);
        let res = chat_completion_stream(
            &cfg,
            &[ChatMsg { role: "user".into(), content: "hi".into() }],
            128,
            &cancel,
            move |_| {
                cancel_clone.store(true, Ordering::Relaxed);
            },
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().to_ascii_lowercase().contains("cancel"));
    }

    #[test]
    fn a_stop_does_not_wait_for_a_model_that_says_nothing() {
        let base = spawn_mock_server(|_| {
            thread::sleep(Duration::from_secs(20));
            String::new()
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let later = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            later.store(true, Ordering::Relaxed);
        });
        let t0 = Instant::now();
        let limits = Limits { max_tokens: 100, max_visible: 1000, no_thinking: false };
        let said = chat_completion_stream_ex(&cfg, &[ChatMsg { role: "user".into(), content: "hi".into() }], limits, None, &cancel, |_, _| {});
        assert!(said.unwrap_err().contains("Cancelled") && t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn test_fetch_models_parses_openai_list() {
        let base = spawn_mock_server(|_| {
            let body = r#"{"data":[{"id":"qwen3.5-9b","owned_by":"llamacpp"},{"id":"llama-3.1-8b"},{"id":"models/gemini-x","owned_by":"remote"}]}"#;
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        assert_eq!(fetch_models(&cfg).expect("models"), ["qwen3.5-9b", "llama-3.1-8b", "gemini-x"]);
        assert_eq!(list_models(&cfg).unwrap().iter().map(|m| m.cloud).collect::<Vec<_>>(), [Some(false), None, Some(true)]);
    }

    #[test]
    fn test_sse_streaming_reasoning_and_inline_think() {
        let base = spawn_mock_server(|_| {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Step 1: plan\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"<think>inner</think>Final answer\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut r_out = String::new();
        let mut c_out = String::new();
        let res = chat_completion_stream_ex(
            &cfg,
            &[ChatMsg { role: "user".into(), content: "hi".into() }],
            Limits { max_tokens: 128, max_visible: usize::MAX, no_thinking: false },
            None,
            &cancel,
            |txt, is_r| if is_r { r_out.push_str(txt) } else { c_out.push_str(txt) },
        )
        .expect("stream ex");
        assert_eq!(c_out, "Final answer");
        assert!(r_out.contains("Step 1: plan") && r_out.contains("inner"));
        assert_eq!(res.content, "Final answer");
    }

    #[test]
    fn test_content_stop_ignores_reasoning_and_stops_on_visible_tag() {
        let base = spawn_mock_server(|_| {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Must wrap JSON in <cgrm>...</cgrm>\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"<cgrm>[{\\\"op\\\":\\\"eval\\\",\\\"code\\\":\\\"2+2\\\"}]</cgrm>\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"trailing text ignored\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        });
        let cfg = EndpointConfig { base_url: base, ..Default::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let res = chat_completion_stream_ex(
            &cfg,
            &[ChatMsg { role: "user".into(), content: "2+2".into() }],
            Limits { max_tokens: 256, max_visible: usize::MAX, no_thinking: false },
            Some("</cgrm>"),
            &cancel,
            |_, _| {},
        )
        .expect("content stop");
        assert!(res.reasoning.contains("</cgrm>"));
        assert!(res.content.contains("2+2"));
        assert!(!res.content.contains("trailing text ignored"));
    }
}
