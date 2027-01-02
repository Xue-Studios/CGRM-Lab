//! Local JSON persistence for CGRM-Lab config, chat sessions, and deterministic PNG renders.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canvas_dsl::{encode_png_rgba, CanvasLabel};
use crate::coprocessor::ModuleToggles;
use crate::llm_client::{EndpointConfig, TokenUsage};
use crate::numbers::NumberCheck;
use crate::orchestrator::{Answered, TraceStep, TurnOutcome, TurnStatus};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub endpoint: EndpointConfig,
    pub remember_api_key: bool,
    /// The key of each server, by its address, so that no server gets the key of another one.
    #[serde(default)]
    pub keys: HashMap<String, String>,
    /// The models that the person took off the list of each server. They are still in that server.
    #[serde(default)]
    pub hidden: HashMap<String, Vec<String>>,
    pub toggles: ModuleToggles,
    pub proxy_port: u16,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            endpoint: EndpointConfig::default(),
            remember_api_key: false,
            keys: HashMap::new(),
            hidden: HashMap::new(),
            toggles: ModuleToggles::default(),
            proxy_port: 8765,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTurn {
    pub user_prompt: String,
    pub assistant_reply: String,
    pub status: TurnStatus,
    pub usage: TokenUsage,
    pub llm_ms: f64,
    pub kernel_ms: f64,
    pub canvas_ms: f64,
    pub rounds: usize,
    pub trace: Vec<TraceStep>,
    pub verified_math: Option<Value>,
    pub canvas_code: Option<String>,
    pub canvas_sha256: Option<String>,
    #[serde(default)]
    pub canvas_scalars: HashMap<String, f64>,
    #[serde(default)]
    pub canvas_labels: Vec<CanvasLabel>,
    /// The payload that draws the plot of this turn again.
    #[serde(default)]
    pub figure: Option<Value>,
    #[serde(default)]
    pub number_check: Option<NumberCheck>,
    #[serde(default)]
    pub thinking: String,
    #[serde(default)]
    pub process_log: Vec<String>,
    pub compare_off_reply: Option<String>,
    pub compare_off_usage: Option<TokenUsage>,
    pub compare_total_delta_pct: Option<f64>,
    pub compare_out_delta_pct: Option<f64>,
    pub compare_use_off_in_context: bool,
    #[serde(default)]
    pub compare_off_check: Option<NumberCheck>,
    /// The commands as the person left them, when they changed any.
    #[serde(default)]
    pub edited: Option<Vec<Value>>,
    /// The first explanation and its check, when the model wrote another for the changes.
    #[serde(default)]
    pub first_reply: Option<(String, Option<NumberCheck>)>,
    /// What the model said before CGRM ran, when it answered first.
    #[serde(default)]
    pub answered: Option<Answered>,
}

impl StoredTurn {
    pub fn new(user_prompt: String, out: TurnOutcome) -> Self {
        Self {
            user_prompt,
            assistant_reply: out.reply,
            status: out.status,
            usage: out.usage,
            llm_ms: out.llm_ms,
            kernel_ms: out.kernel_ms,
            canvas_ms: out.canvas_ms,
            rounds: out.rounds,
            trace: out.trace,
            verified_math: out.verified_math,
            canvas_code: out.canvas_code,
            canvas_sha256: out.canvas_render.map(|r| r.sha256),
            canvas_scalars: out.canvas_scalars,
            canvas_labels: out.canvas_labels,
            figure: out.figure.map(|f| f.payload),
            number_check: out.number_check,
            thinking: out.thinking,
            process_log: out.process_log,
            compare_off_reply: None,
            compare_off_usage: None,
            compare_total_delta_pct: None,
            compare_out_delta_pct: None,
            compare_use_off_in_context: false,
            compare_off_check: None,
            edited: None,
            first_reply: None,
            answered: out.answered,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub turns: Vec<StoredTurn>,
    /// Calculations typed by the person: `{code, result}`.
    #[serde(default)]
    pub calculations: Vec<Value>,
}

pub fn app_data_dir() -> PathBuf {
    if let Ok(appdata) = env::var("APPDATA") {
        let p = PathBuf::from(appdata).join("cgrm-lab");
        let _ = fs::create_dir_all(&p);
        return p;
    }
    if let Ok(home) = env::var("HOME") {
        let p = PathBuf::from(home).join(".config").join("cgrm-lab");
        let _ = fs::create_dir_all(&p);
        return p;
    }
    let p = PathBuf::from(".cgrm-lab");
    let _ = fs::create_dir_all(&p);
    p
}

pub fn load_config_from(dir: &Path) -> AppConfig {
    let path = dir.join("config.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_config_to(dir: &Path, cfg: &AppConfig) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Cannot create config dir: {e}"))?;
    let mut sanitized = cfg.clone();
    if !sanitized.remember_api_key {
        sanitized.endpoint.api_key.clear();
        sanitized.keys.clear();
    }
    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    fs::write(dir.join("config.json"), json).map_err(|e| format!("Failed to write config: {e}"))
}

/// Programs that open a ZIP put its files in the temporary folder, and delete them afterwards.
pub fn is_temporary(program: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    real(program).starts_with(real(&env::temp_dir()))
}

pub fn load_config() -> AppConfig {
    load_config_from(&app_data_dir())
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    save_config_to(&app_data_dir(), cfg)
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

pub fn load_sessions_from(dir: &Path) -> Vec<ChatSession> {
    let sdir = dir.join("sessions");
    let Ok(entries) = fs::read_dir(sdir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(txt) = fs::read_to_string(&p) {
                if let Ok(sess) = serde_json::from_str::<ChatSession>(&txt) {
                    out.push(sess);
                }
            }
        }
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

pub fn save_session_to(dir: &Path, session: &ChatSession) -> Result<(), String> {
    let sdir = dir.join("sessions");
    fs::create_dir_all(&sdir).map_err(|e| format!("Cannot create sessions dir: {e}"))?;
    let safe = sanitize_id(&session.id);
    if safe.is_empty() {
        return Err("Invalid session id.".into());
    }
    let json = serde_json::to_string_pretty(session)
        .map_err(|e| format!("Failed to serialize session: {e}"))?;
    fs::write(sdir.join(format!("{safe}.json")), json)
        .map_err(|e| format!("Failed to write session: {e}"))
}

pub fn delete_session_in(dir: &Path, id: &str) {
    let safe = sanitize_id(id);
    if !safe.is_empty() {
        let _ = fs::remove_file(dir.join("sessions").join(format!("{safe}.json")));
    }
}

pub fn load_sessions() -> Vec<ChatSession> {
    load_sessions_from(&app_data_dir())
}

pub fn save_session(session: &ChatSession) -> Result<(), String> {
    save_session_to(&app_data_dir(), session)
}

pub fn delete_session(id: &str) {
    delete_session_in(&app_data_dir(), id);
}

pub fn save_deterministic_render_in(
    dir: &Path,
    sha256: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<PathBuf, String> {
    let rdir = dir.join("renders");
    fs::create_dir_all(&rdir).map_err(|e| format!("Cannot create renders dir: {e}"))?;
    let prefix: String = sha256
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(16)
        .collect();
    let name = if prefix.is_empty() {
        format!("render_{width}x{height}.png")
    } else {
        format!("{prefix}_{width}x{height}.png")
    };
    let path = rdir.join(name);
    let png_bytes = encode_png_rgba(width, height, rgba)?;
    fs::write(&path, png_bytes).map_err(|e| format!("Failed to write PNG: {e}"))?;
    Ok(path)
}

/// Saves a plot next to the PNG renders and returns its path.
pub fn save_figure(sha256: &str, svg: &str) -> Result<PathBuf, String> {
    let rdir = app_data_dir().join("renders");
    fs::create_dir_all(&rdir).map_err(|e| format!("Cannot create renders dir: {e}"))?;
    let path = rdir.join(format!("{}.svg", sha256.get(..16).unwrap_or(sha256)));
    fs::write(&path, svg).map_err(|e| format!("Failed to write SVG: {e}"))?;
    Ok(path)
}

pub fn save_deterministic_render(
    sha256: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<PathBuf, String> {
    save_deterministic_render_in(&app_data_dir(), sha256, width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("cgrm_lab_test_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn test_config_strips_api_key_when_not_remembered() {
        let dir = temp_dir("cfg");
        let mut cfg = AppConfig::default();
        cfg.endpoint.api_key = "sk-secret-123".into();
        cfg.remember_api_key = false;
        cfg.keys.insert("https://openrouter.ai".into(), "sk-secret-456".into());
        save_config_to(&dir, &cfg).expect("save cfg");
        assert!(!fs::read_to_string(dir.join("config.json")).unwrap().contains("sk-secret"));
        let loaded = load_config_from(&dir);
        assert_eq!(loaded.endpoint.api_key, "");

        cfg.remember_api_key = true;
        save_config_to(&dir, &cfg).expect("save cfg remembered");
        let loaded2 = load_config_from(&dir);
        assert_eq!(loaded2.endpoint.api_key, "sk-secret-123");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_session_roundtrip_tempdir() {
        let dir = temp_dir("sess");
        let s = ChatSession {
            id: "s1".into(),
            title: "Pendulum test".into(),
            turns: vec![StoredTurn {
                user_prompt: "L = 145 cm".into(),
                assistant_reply: "T = 2.416 s".into(),
                status: TurnStatus::CgrmUsed(vec!["sci".into()]),
                usage: TokenUsage {
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                    estimated: false,
                },
                llm_ms: 120.0,
                kernel_ms: 0.2,
                canvas_ms: 0.0,
                rounds: 2,
                trace: Vec::new(),
                verified_math: None,
                canvas_code: None,
                canvas_sha256: None,
                canvas_scalars: HashMap::new(),
                canvas_labels: Vec::new(),
                figure: None,
                number_check: None,
                thinking: String::new(),
                process_log: Vec::new(),
                compare_off_reply: None,
                compare_off_usage: None,
                compare_total_delta_pct: None,
                compare_out_delta_pct: None,
                compare_use_off_in_context: false,
                compare_off_check: None,
                edited: None,
                first_reply: None,
                answered: None,
            }],
            calculations: Vec::new(),
        };
        save_session_to(&dir, &s).expect("save session");
        let list = load_sessions_from(&dir);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Pendulum test");

        // Sessions of 0.2 have none of the newer fields.
        let path = dir.join("sessions").join("s1.json");
        let mut old: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let turn = old["turns"][0].as_object_mut().unwrap();
        for key in ["figure", "number_check", "compare_off_check", "edited", "first_reply"] {
            assert!(turn.remove(key).is_some());
        }
        old.as_object_mut().unwrap().remove("calculations");
        let turn = old["turns"][0].as_object_mut().unwrap();
        turn["trace"] = serde_json::json!([{"round": 1, "raw_block": "[]", "results": [], "kernel_ms": 0.1}]);
        fs::write(&path, old.to_string()).unwrap();
        assert_eq!(load_sessions_from(&dir).len(), 1);

        delete_session_in(&dir, "s1");
        assert!(load_sessions_from(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
