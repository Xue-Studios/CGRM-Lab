//! Finds a model on this computer, and downloads one with Ollama when there is none.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::llm_client::{chat_completion, endpoint_url, list_models, ChatMsg, EndpointConfig, Listed};

pub const OLLAMA: &str = "http://127.0.0.1:11434";
/// What the window gets when nobody chose a model.
pub const NO_MODEL: &str = "No model is chosen.";
pub const OLLAMA_PAGE: &str = "https://ollama.com/download";
/// The one that Lab offers. Of 26 questions that Lab had never seen, it got 23 alone, and Coder 7B got 15.
pub const MODEL: &str = "qwen3.5:4b";

/// Where Ollama, LM Studio, Jan (and Atomic Chat) and llama.cpp answer unless the person changes it. Any other program can be there instead.
const SERVERS: [&str; 4] = [OLLAMA, "http://127.0.0.1:1234", "http://127.0.0.1:1337", "http://127.0.0.1:8080"];

#[derive(Debug, Serialize)]
pub struct Found {
    /// Whether it said that it is Ollama, which can download a model.
    pub ollama: bool,
    pub base_url: String,
    #[serde(flatten)]
    pub models: Models,
}

/// The models of a server that write text. Each one is in `cloud` or in `here` only when the server says so, because one
/// in the cloud can cost money.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Models {
    pub models: Vec<String>,
    pub cloud: Vec<String>,
    pub here: Vec<String>,
}

/// Whether an address is on this computer or in the same house, and not on the internet.
fn is_near(base_url: &str) -> bool {
    let host = endpoint_url(base_url, "").split('/').nth(2).unwrap_or("").to_ascii_lowercase();
    if host.starts_with('[') {
        return host.starts_with("[::1]");
    }
    let name = host.split(':').next().unwrap_or("");
    match name.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => ip.is_loopback() || ip.is_private(),
        Err(_) => !name.contains('.') || name.ends_with(".local") || name.ends_with(".localhost"),
    }
}

/// What Ollama says of each of its models, by its name. Another program has no such page.
fn told_by_ollama(base_url: &str) -> HashMap<String, bool> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
    let root = endpoint_url(base_url, "");
    let page = format!("{}/api/tags", root.strip_suffix("/v1").unwrap_or(&root));
    let told: Value = agent.get(&page).call().ok().and_then(|r| r.into_json().ok()).unwrap_or_default();
    let of = |m: &Value| {
        let name = m["name"].as_str()?;
        let cloud = m["remote_host"].as_str().is_some_and(|h| !h.is_empty()) || name.ends_with(":cloud") || name.ends_with("-cloud");
        Some((name.to_string(), cloud))
    };
    told["models"].as_array().map(|models| models.iter().filter_map(of).collect()).unwrap_or_default()
}

/// The models of an address, and where each one works.
pub fn models_of(endpoint: &EndpointConfig) -> Result<Models, String> {
    let listed: Vec<Listed> = list_models(endpoint)?.into_iter().filter(|m| can_answer(&m.id)).collect();
    let near = is_near(&endpoint.base_url);
    let told = if near && !listed.is_empty() { told_by_ollama(&endpoint.base_url) } else { HashMap::new() };
    let place = |m: &Listed| if near { m.cloud.or(told.get(&m.id).copied()) } else { Some(true) };
    let those = |cloud: bool| listed.iter().filter(|m| place(m) == Some(cloud)).map(|m| m.id.clone()).collect();
    Ok(Models { cloud: those(true), here: those(false), models: listed.into_iter().map(|m| m.id).collect() })
}

pub fn find() -> Vec<Found> {
    find_at(&SERVERS)
}

/// Whether a model writes text, by its name: a server also lists the ones for search, voice and pictures.
pub fn can_answer(model: &str) -> bool {
    const OTHERS: [&str; 13] = ["embed", "rerank", "whisper", "transcribe", "tts", "dall-e", "-image", "imagen", "moderation", "sora", "veo-", "lyria", "native-audio"];
    let low = model.to_ascii_lowercase();
    !OTHERS.iter().any(|o| low.contains(o))
}

/// Asks for one word, because a model that a server lists may not be running.
pub fn try_model(endpoint: &EndpointConfig) -> Result<(), String> {
    if endpoint.model.trim().is_empty() {
        return Err(NO_MODEL.into());
    }
    let hello = [ChatMsg { role: "user".into(), content: "Say ok.".into() }];
    match chat_completion(endpoint, &hello, 16, &Arc::new(AtomicBool::new(false))) {
        // A model that thinks first has no room for it here, but it answers.
        Err(e) if e.contains("output limit was reached") => Ok(()),
        answer => answer.map(drop),
    }
}

fn is_ollama(address: &str) -> bool {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
    let home = agent.get(address).call().ok().and_then(|r| r.into_string().ok());
    home.is_some_and(|text| text.contains("Ollama is running"))
}

fn find_at(servers: &[&str]) -> Vec<Found> {
    let ask = |address: &str| {
        let endpoint = EndpointConfig { base_url: format!("{address}/v1"), ..Default::default() };
        let models = models_of(&endpoint).ok()?;
        let ollama = is_ollama(address);
        // Only Ollama is of use with no model yet.
        (!models.models.is_empty() || ollama).then_some(Found { ollama, base_url: endpoint.base_url, models })
    };
    thread::scope(|s| {
        let asked: Vec<_> = servers.iter().map(|&address| s.spawn(move || ask(address))).collect();
        asked.into_iter().filter_map(|a| a.join().ok().flatten()).collect()
    })
}

/// Downloads `model`, and tells the bytes that are done and the bytes in all. Ollama keeps what it has, so another try goes on from there.
pub fn pull(ollama: &str, model: &str, cancel: &AtomicBool, mut tell: impl FnMut(u64, u64)) -> Result<(), String> {
    // Ollama is silent while it checks what it downloaded.
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(900)).build();
    let answer = agent.post(&format!("{ollama}/api/pull")).send_json(json!({ "model": model })).map_err(|e| match e {
        ureq::Error::Status(_, r) => reason(&r.into_string().unwrap_or_default()),
        e => format!("Ollama doesn't answer: {e}"),
    })?;
    let mut parts: HashMap<String, (u64, u64)> = HashMap::new();
    for line in BufReader::new(answer.into_reader()).lines() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let line = line.map_err(|e| format!("The download stopped: {e}"))?;
        let Ok(now) = serde_json::from_str::<Value>(&line) else { continue };
        if now.get("error").is_some() {
            return Err(reason(&line));
        }
        if now["status"] == "success" {
            return Ok(());
        }
        if let (Some(part), Some(total)) = (now["digest"].as_str(), now["total"].as_u64()) {
            parts.insert(part.into(), (now["completed"].as_u64().unwrap_or(0), total));
            let (done, all) = parts.values().fold((0, 0), |sum, p| (sum.0 + p.0, sum.1 + p.1));
            tell(done, all);
        }
    }
    Err("The download stopped before the end. Try again: it goes on from where it was.".into())
}

fn reason(answer: &str) -> String {
    let told = serde_json::from_str::<Value>(answer).ok().and_then(|v| v["error"].as_str().map(str::to_string));
    format!("Ollama couldn't download the model: {}", told.unwrap_or_else(|| answer.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A server that gives one answer to everything.
    fn server(status: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answer = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut asked = BufReader::new(stream.try_clone().unwrap());
                let (mut line, mut length) = (String::new(), 0);
                while asked.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let _ = asked.read_exact(&mut vec![0; length]);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        address
    }

    #[test]
    fn servers_with_a_model_are_found_and_others_are_not() {
        let good = server("200 OK", r#"{"object":"list","data":[{"id":"nomic-embed-text:latest"},{"id":"qwen2.5-coder:7b"}]}"#);
        let empty = server("200 OK", r#"{"object":"list","data":null}"#);
        let ollama = server("200 OK", r#"{"data":null,"home":"Ollama is running"}"#);
        let other = server("200 OK", "<html>another program</html>");
        let found = find_at(&[&good, &ollama, &empty, &other, "http://127.0.0.1:9"]);
        let told: Vec<_> = found.iter().map(|f| (f.ollama, f.models.models.clone())).collect();
        assert_eq!(told, [(false, vec!["qwen2.5-coder:7b".to_string()]), (true, vec![])]);
        assert_eq!(found[0].base_url, format!("{good}/v1"));
    }

    #[test]
    fn a_model_in_the_cloud_is_told_only_when_it_is_known() {
        let of = |body: &str| models_of(&EndpointConfig { base_url: format!("{}/v1", server("200 OK", body)), ..Default::default() }).unwrap();
        // The test server gives the same answer to both pages, as if it were Ollama.
        let ollama = of(r#"{"data":[{"id":"qwen3.5:4b"},{"id":"gemma4:cloud"},{"id":"mine:latest"},{"id":"nomic-embed-text"}],"models":[{"name":"qwen3.5:4b"},{"name":"gemma4:cloud"},{"name":"mine:latest","remote_host":"https://ollama.com:443"}]}"#);
        assert_eq!(ollama.models, ["qwen3.5:4b", "gemma4:cloud", "mine:latest"]);
        assert_eq!((ollama.here, ollama.cloud), (vec!["qwen3.5:4b".to_string()], vec!["gemma4:cloud".to_string(), "mine:latest".to_string()]));
        let jan = of(r#"{"data":[{"id":"a","owned_by":"remote"},{"id":"b","owned_by":"somebody"}]}"#);
        assert_eq!((jan.cloud, jan.here), (vec!["a".to_string()], vec![]));

        for near in ["http://127.0.0.1:11434/v1", "localhost:1234", "http://192.168.1.20:8080", "http://my-pc:8080/v1", "http://[::1]:8080", "http://nas.local/v1"] {
            assert!(is_near(near), "{near}");
        }
        for far in ["https://openrouter.ai/api/v1", "generativelanguage.googleapis.com/v1beta/openai", "http://8.8.8.8:8080", "https://localhost.example.com"] {
            assert!(!is_near(far), "{far}");
        }
    }

    #[test]
    fn a_model_that_is_listed_and_not_running_is_told() {
        let refusal = r#"{"error":{"code":"model_not_found","message":"No running session found for model 'a'"}}"#;
        let with = |base_url: String, model: &str| EndpointConfig { base_url, model: model.into(), ..Default::default() };
        assert!(try_model(&with(server("404 Not Found", refusal), "a")).unwrap_err().contains("No running session"));
        assert_eq!(try_model(&with(server("200 OK", r#"{"choices":[{"message":{"content":"ok"}}]}"#), "a")), Ok(()));
        assert_eq!(try_model(&with("http://127.0.0.1:9".into(), " ")).unwrap_err(), NO_MODEL);
        assert!(can_answer("qwen3.5-9b-generic-gpu") && !can_answer("text-embedding-3-small") && !can_answer("whisper-large"));
    }

    #[test]
    fn a_download_tells_how_far_it_is() {
        let lines = [
            r#"{"status":"pulling manifest"}"#,
            r#"{"status":"pulling a","digest":"a","total":100}"#,
            r#"{"status":"pulling a","digest":"a","total":100,"completed":40}"#,
            r#"{"status":"pulling b","digest":"b","total":10,"completed":10}"#,
            r#"{"status":"verifying sha256 digest"}"#,
            r#"{"status":"success"}"#,
        ];
        let (never, mut told) = (AtomicBool::new(false), Vec::new());
        assert_eq!(pull(&server("200 OK", &lines.join("\n")), MODEL, &never, |done, all| told.push((done, all))), Ok(()));
        assert_eq!(told, [(0, 100), (40, 100), (50, 110)]);

        assert!(pull(&server("200 OK", lines[0]), MODEL, &never, |_, _| ()).unwrap_err().contains("goes on from where it was"));
        let full = server("200 OK", r#"{"error":"no space left on device"}"#);
        assert!(pull(&full, MODEL, &never, |_, _| ()).unwrap_err().contains("no space left"));
        let refused = server("400 Bad Request", r#"{"error":"invalid model name"}"#);
        assert!(pull(&refused, MODEL, &never, |_, _| ()).unwrap_err().contains("invalid model name"));
        assert_eq!(pull(&server("200 OK", lines[1]), MODEL, &AtomicBool::new(true), |_, _| ()).unwrap_err(), "cancelled");
    }
}
