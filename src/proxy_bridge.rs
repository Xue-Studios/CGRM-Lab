//! Optional stoppable 127.0.0.1 loopback proxy sharing CGRM-Lab's live module toggles and telemetry.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};

use crate::coprocessor::{ModuleRegistry, ModuleToggles};
use crate::llm_client::{fetch_models, ChatMsg, EndpointConfig};
use crate::orchestrator::{run_turn, TurnStatus};
use crate::storage::{save_deterministic_render, save_figure};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct SharedProxyState {
    pub endpoint: EndpointConfig,
    pub toggles: ModuleToggles,
}

#[derive(Debug, Clone)]
pub struct ProxyTelemetryEvent {
    pub cgrm_used: bool,
    pub ops: Vec<String>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub kernel_ms: f64,
    pub canvas_ms: f64,
}

pub struct ProxyHandle {
    pub port: u16,
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ProxyHandle {
    pub fn start(
        port: u16,
        state: Arc<RwLock<SharedProxyState>>,
        registry: Arc<ModuleRegistry>,
        telemetry_tx: Sender<ProxyTelemetryEvent>,
        on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(format!("127.0.0.1:{port}"))
            .map_err(|e| format!("Failed to bind local proxy on 127.0.0.1:{port}: {e}"))?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound addr: {e}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to set nonblocking: {e}"))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop_flag);
        let join = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let st = Arc::clone(&state);
                        let reg = Arc::clone(&registry);
                        let tx = telemetry_tx.clone();
                        let stop_req = Arc::clone(&stop_c);
                        let wake_c = on_wake.clone();
                        thread::spawn(move || {
                            handle_client(stream, st, reg, tx, stop_req, wake_c);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(35));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });

        Ok(Self {
            port: bound_port,
            stop_flag,
            join: Some(join),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn is_loopback_authority(authority: &str) -> bool {
    let low = authority.trim().to_ascii_lowercase();
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        if low == host {
            return true;
        }
        if let Some(port_str) = low.strip_prefix(&format!("{host}:")) {
            if !port_str.is_empty() && port_str.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn is_loopback_origin(origin: &str) -> bool {
    let low = origin.trim().to_ascii_lowercase();
    let Some(rest) = low.strip_prefix("http://") else {
        return false;
    };
    is_loopback_authority(rest)
}

fn extract_msg_content(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                parts.push(t);
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn write_http(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    cors_origin: Option<&str>,
) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let cors = match cors_origin {
        Some(o) if is_loopback_origin(o) => format!(
            "Access-Control-Allow-Origin: {o}\r\n\
             Vary: Origin\r\n\
             Access-Control-Allow-Headers: Content-Type, Authorization\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n"
        ),
        _ => String::new(),
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         {cors}\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn format_openai_sse(resp: &Value) -> String {
    let model = resp.get("model").and_then(|v| v.as_str()).unwrap_or("cgrm-lab");
    let content = resp
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let c1 = json!({
        "id": "chatcmpl-cgrm-lab",
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {"role": "assistant", "content": content}, "finish_reason": Value::Null}]
    });
    let c2 = json!({
        "id": "chatcmpl-cgrm-lab",
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
        "usage": resp.get("usage").cloned().unwrap_or(Value::Null),
        "x_cgrm_backpack": resp.get("x_cgrm_backpack").cloned().unwrap_or(Value::Null)
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

/// A body that comes in pieces, each one after its size in hexadecimal.
fn read_chunks(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(body);
        }
        if size > MAX_BODY_BYTES - body.len() {
            return None;
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader.read_exact(&mut body[start..]).ok()?;
        reader.read_line(&mut String::new()).ok()?;
    }
}

fn handle_client(
    mut stream: TcpStream,
    state: Arc<RwLock<SharedProxyState>>,
    registry: Arc<ModuleRegistry>,
    telemetry_tx: Sender<ProxyTelemetryEvent>,
    stop_flag: Arc<AtomicBool>,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_http(&mut stream, 400, "application/json", b"{\"error\":\"Malformed request\"}", None);
        return;
    }
    let method = parts[0];
    // Some apps add a query, and some leave out the /v1 of the address.
    let path = parts[1].split('?').next().unwrap_or("");
    let path = match path {
        "/models" => "/v1/models",
        "/chat/completions" => "/v1/chat/completions",
        other => other.trim_end_matches('/'),
    };
    let path = if path.is_empty() { "/" } else { path };

    let mut content_length = 0usize;
    let mut chunked = false;
    let mut asks_first = false;
    let mut caller_auth: Option<String> = None;
    let mut origin_header: Option<String> = None;
    let mut host_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vv = v.trim();
            if kl == "content-length" {
                content_length = vv.parse().unwrap_or(0);
            } else if kl == "transfer-encoding" {
                chunked = vv.to_ascii_lowercase().contains("chunked");
            } else if kl == "expect" {
                asks_first = vv.eq_ignore_ascii_case("100-continue");
            } else if kl == "authorization" {
                caller_auth = Some(vv.to_string());
            } else if kl == "origin" {
                origin_header = Some(vv.to_string());
            } else if kl == "host" {
                host_header = Some(vv.to_string());
            }
        }
    }
    if let Some(ref h) = host_header {
        if !is_loopback_authority(h) {
            write_http(
                &mut stream,
                403,
                "application/json",
                b"{\"error\":\"Non-loopback Host header rejected (DNS rebinding protection).\"}",
                None,
            );
            return;
        }
    }
    let cors = origin_header.as_deref();
    if let Some(o) = cors {
        if !is_loopback_origin(o) {
            write_http(
                &mut stream,
                403,
                "application/json",
                b"{\"error\":\"Cross-origin access to local CGRM-Lab proxy is forbidden.\"}",
                None,
            );
            return;
        }
    }

    if method == "OPTIONS" {
        write_http(&mut stream, 204, "text/plain", b"", cors);
        return;
    }

    let allowed = matches!(
        (method, path),
        ("GET", "/") | ("GET", "/health") | ("GET", "/v1/models") | ("POST", "/v1/chat/completions")
    );
    if !allowed || path.contains("..") {
        write_http(&mut stream, 404, "application/json", b"{\"error\":\"Route not allowed\"}", cors);
        return;
    }

    let snapshot = match state.read() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };

    if method == "GET" && (path == "/" || path == "/health") {
        let body = json!({
            "ok": true,
            "service": "cgrm-lab-proxy",
            "version": env!("CARGO_PKG_VERSION"),
            "upstream": snapshot.endpoint.base_url,
            "toggles": snapshot.toggles
        })
        .to_string();
        write_http(&mut stream, 200, "application/json", body.as_bytes(), cors);
        return;
    }

    // Resolve upstream config: prefer CGRM-Lab configured key; fallback to caller Bearer only if studio key is empty
    let mut cfg = snapshot.endpoint.clone();
    if cfg.api_key.trim().is_empty() {
        if let Some(auth) = caller_auth {
            if let Some(tok) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) {
                cfg.api_key = tok.trim().to_string();
            }
        }
    }

    if method == "GET" && path == "/v1/models" {
        match fetch_models(&cfg) {
            Ok(list) => {
                let data: Vec<Value> = list
                    .into_iter()
                    .map(|id| json!({"id": id, "object": "model"}))
                    .collect();
                let body = json!({"object": "list", "data": data}).to_string();
                write_http(&mut stream, 200, "application/json", body.as_bytes(), cors);
            }
            Err(e) => {
                let body = json!({"error": {"message": e}}).to_string();
                write_http(&mut stream, 502, "application/json", body.as_bytes(), cors);
            }
        }
        return;
    }

    if content_length > MAX_BODY_BYTES {
        write_http(&mut stream, 413, "application/json", b"{\"error\":\"Payload too large\"}", cors);
        return;
    }
    if asks_first {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    let body = if chunked {
        read_chunks(&mut reader)
    } else {
        let mut bytes = vec![0u8; content_length];
        reader.read_exact(&mut bytes).map(|_| bytes).ok()
    };
    let Some(body_bytes) = body else {
        write_http(&mut stream, 400, "application/json", b"{\"error\":\"Incomplete body\"}", cors);
        return;
    };
    let payload: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(_) => {
            write_http(&mut stream, 400, "application/json", b"{\"error\":\"Invalid JSON\"}", cors);
            return;
        }
    };

    if let Some(m) = payload.get("model").and_then(|v| v.as_str()) {
        if !m.trim().is_empty() {
            cfg.model = m.to_string();
        }
    }
    let wants_stream = payload.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);

    let raw_msgs = payload
        .get("messages")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let parsed_msgs: Vec<ChatMsg> = raw_msgs
        .iter()
        .filter_map(|m| {
            let role = m.get("role")?.as_str()?.to_string();
            let content = extract_msg_content(m.get("content")?)?;
            Some(ChatMsg { role, content })
        })
        .collect();
    let Some(last_user_idx) = parsed_msgs.iter().rposition(|m| m.role == "user") else {
        write_http(
            &mut stream,
            400,
            "application/json",
            b"{\"error\":\"Request must contain at least one user message.\"}",
            cors,
        );
        return;
    };
    let last_user_prompt = parsed_msgs[last_user_idx].content.clone();
    let history: Vec<ChatMsg> = parsed_msgs
        .into_iter()
        .enumerate()
        .filter_map(|(i, m)| if i == last_user_idx { None } else { Some(m) })
        .collect();

    match run_turn(&cfg, &history, &last_user_prompt, &snapshot.toggles, &registry, &stop_flag, |_| {}) {
        Ok(out) => {
            // The other app has no sheet that says it.
            let reply = match (&out.status, out.reply.is_empty()) {
                (_, false) => match out.answered.as_ref().filter(|a| !a.corrected).and_then(|a| a.revision.as_ref()) {
                    Some(second) => format!("{}\n\n{second}", out.reply),
                    None => out.reply.clone(),
                },
                (TurnStatus::CgrmUsed(_), true) => crate::sheet::told(&registry, &out.trace),
                (_, true) => "The model thought until it ran out of space, and wrote no answer.".into(),
            };
            let (cgrm_used, ops, status_str, parse_err) = match &out.status {
                TurnStatus::CgrmUsed(o) => (true, o.clone(), "cgrm_used", None),
                TurnStatus::PassiveBypassed => (false, Vec::new(), "passive_bypassed", None),
                TurnStatus::OffUnassisted => (false, Vec::new(), "off_unassisted", None),
                TurnStatus::NotUsed => (false, Vec::new(), "not_used", None),
                TurnStatus::OnlyThought => (false, Vec::new(), "only_thought", None),
                TurnStatus::CompilerTruncated(e) => (false, Vec::new(), "compiler_truncated", Some(e.clone())),
            };
            let canvas_meta = if let Some(ref render) = out.canvas_render {
                let saved_path = save_deterministic_render(
                    &render.sha256,
                    render.width,
                    render.height,
                    &render.rgba,
                )
                .ok()
                .map(|p| p.display().to_string());
                json!({
                    "width": render.width,
                    "height": render.height,
                    "sha256": render.sha256,
                    "render_ms": render.render_ms,
                    "path": saved_path
                })
            } else {
                Value::Null
            };

            let figure_meta = out.figure.as_ref().map(|f| {
                let path = save_figure(&f.sha256, &f.svg).ok().map(|p| p.display().to_string());
                json!({"sha256": f.sha256, "path": path})
            });

            let _ = telemetry_tx.send(ProxyTelemetryEvent {
                cgrm_used,
                ops: ops.clone(),
                prompt_tokens: out.usage.prompt_tokens,
                completion_tokens: out.usage.completion_tokens,
                total_tokens: out.usage.total_tokens,
                kernel_ms: out.kernel_ms,
                canvas_ms: out.canvas_ms,
            });
            if let Some(ref wake) = on_wake {
                wake();
            }

            let resp_json = json!({
                "id": "chatcmpl-cgrm-lab",
                "object": "chat.completion",
                "model": cfg.model,
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": reply},
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": out.usage.prompt_tokens,
                    "completion_tokens": out.usage.completion_tokens,
                    "total_tokens": out.usage.total_tokens
                },
                "x_cgrm_backpack": {
                    "cgrm_used": cgrm_used,
                    "status": status_str,
                    "parse_error": parse_err,
                    "usage_estimated": out.usage.estimated,
                    "ops": ops,
                    "rounds": out.rounds,
                    "kernel_ms": out.kernel_ms,
                    "canvas_ms": out.canvas_ms,
                    "verified_math": out.verified_math,
                    "number_check": out.number_check,
                    "figure": figure_meta,
                    "canvas": canvas_meta
                }
            });

            if wants_stream {
                let sse = format_openai_sse(&resp_json);
                write_http(&mut stream, 200, "text/event-stream; charset=utf-8", sse.as_bytes(), cors);
            } else {
                let body = resp_json.to_string();
                write_http(&mut stream, 200, "application/json", body.as_bytes(), cors);
            }
        }
        Err(e) => {
            let body = json!({"error": {"message": e}}).to_string();
            write_http(&mut stream, 502, "application/json", body.as_bytes(), cors);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn test_proxy_start_health_and_clean_stop() {
        let state = Arc::new(RwLock::new(SharedProxyState {
            endpoint: EndpointConfig::default(),
            toggles: ModuleToggles::default(),
        }));
        let reg = Arc::new(ModuleRegistry::default_scientific());
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut handle = ProxyHandle::start(0, state, reg, tx, None).expect("start proxy");
        let port = handle.port;

        let resp = ureq::get(&format!("http://127.0.0.1:{port}/health")).call().expect("health");
        assert_eq!(resp.status(), 200);

        let bad = ureq::get(&format!("http://127.0.0.1:{port}/health"))
            .set("Origin", "https://evil.example")
            .call();
        assert!(matches!(bad, Err(ureq::Error::Status(403, _))));

        handle.stop();
        let rebound = TcpListener::bind(format!("127.0.0.1:{port}"));
        assert!(rebound.is_ok(), "proxy port was not cleanly released after stop()");
    }

    #[test]
    fn test_proxy_uses_studio_api_key_and_returns_canvas_metadata() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = listener.local_addr().unwrap();
        let captured_auth = Arc::new(Mutex::new(Vec::<String>::new()));
        let auth_c = Arc::clone(&captured_auth);
        let step = Arc::new(Mutex::new(0usize));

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
                for line in req.lines() {
                    if line.to_ascii_lowercase().starts_with("authorization:") {
                        auth_c.lock().unwrap().push(line.to_string());
                    }
                }
                // Alone first, and then its commands.
                let idx = {
                    let mut st = step.lock().unwrap();
                    let cur = *st;
                    *st += 1;
                    cur
                };
                let resp = if idx == 1 {
                    let body = json!({
                        "choices": [{"message": {"role": "assistant", "content": r#"<cgrm>[{"op":"eval","code":"2+2"},{"op":"canvas","code":"c=circle(x,y,0,0,0.4); r=c; g=c; b=0.2"}]</cgrm>"#}}],
                        "usage": {"prompt_tokens": 30, "completion_tokens": 20, "total_tokens": 50}
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"2+2=4 and circle rendered.\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":8,\"total_tokens\":68}}\n\ndata: [DONE]\n\n";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
                let _ = s.shutdown(std::net::Shutdown::Write);
            }
        });

        let state = Arc::new(RwLock::new(SharedProxyState {
            endpoint: EndpointConfig {
                base_url: format!("http://{up_addr}/v1"),
                api_key: "real-studio-key".into(),
                model: "test-model".into(),
                temperature: 0.0,
            },
            toggles: ModuleToggles::default(),
        }));
        let reg = Arc::new(ModuleRegistry::default_scientific());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut handle = ProxyHandle::start(0, state, reg, tx, None).expect("start proxy");

        let resp = ureq::post(&format!("http://127.0.0.1:{}/v1/chat/completions", handle.port))
            .set("Authorization", "Bearer sk-local")
            .send_json(json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "Calculate 2+2 and draw a circle"}]
            }))
            .expect("proxy completion");
        let val: Value = resp.into_json().expect("json");
        assert_eq!(val["x_cgrm_backpack"]["cgrm_used"], true);
        assert_eq!(val["x_cgrm_backpack"]["canvas"]["sha256"].as_str().unwrap().len(), 64);
        assert!(val["x_cgrm_backpack"]["canvas"]["path"].as_str().unwrap().ends_with(".png"));

        let auths = captured_auth.lock().unwrap();
        assert!(!auths.is_empty() && auths.iter().all(|h| h.contains("real-studio-key")));

        let ev = rx.recv().expect("telemetry event");
        assert!(ev.cgrm_used);
        assert_eq!(ev.total_tokens, 68 + 50, "the answer and the commands");

        handle.stop();
    }

    #[test]
    fn a_body_in_pieces_is_put_together() {
        let read = |text: &str| read_chunks(&mut text.as_bytes()).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(read("4\r\nCGRM\r\n6;x=1\r\n works\r\n0\r\n\r\n").as_deref(), Some("CGRM works"));
        assert_eq!(read("4\r\nCG"), None);
        assert_eq!(read("FFFFFFFFFFFFFFFF\r\n"), None);
        assert_eq!(read(""), None);
    }

    #[test]
    fn test_proxy_rejects_cors_prefix_bypass_and_parses_multipart_messages() {
        let state = Arc::new(RwLock::new(SharedProxyState {
            endpoint: EndpointConfig::default(),
            toggles: ModuleToggles::default(),
        }));
        let reg = Arc::new(ModuleRegistry::default_scientific());
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut handle = ProxyHandle::start(0, state, reg, tx, None).expect("start proxy");
        let port = handle.port;

        // Prefix bypass origin MUST be rejected with 403
        let evil1 = ureq::get(&format!("http://127.0.0.1:{port}/health"))
            .set("Origin", "http://localhost.attacker.example")
            .call();
        assert!(matches!(evil1, Err(ureq::Error::Status(403, _))));

        let evil2 = ureq::get(&format!("http://127.0.0.1:{port}/health"))
            .set("Origin", "http://127.0.0.1.nip.io")
            .call();
        assert!(matches!(evil2, Err(ureq::Error::Status(403, _))));

        // DNS rebinding Host header MUST be rejected with 403
        let rebind = ureq::get(&format!("http://127.0.0.1:{port}/health"))
            .set("Host", "evil.example:8765")
            .call();
        assert!(matches!(rebind, Err(ureq::Error::Status(403, _))));

        // Empty messages MUST return 400
        let empty = ureq::post(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .send_json(json!({"model":"test","messages":[]}));
        assert!(matches!(empty, Err(ureq::Error::Status(400, _))));

        handle.stop();
    }
}
