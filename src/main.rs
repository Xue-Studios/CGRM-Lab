//! CGRM-Lab: a desktop app to work on sheets where CGRM calculates and the model explains.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_pack;
mod backpack;
mod canvas_dsl;
mod check;
mod commands;
mod coprocessor;
mod curve;
mod figure;
mod formulas;
mod law;
mod format;
#[cfg(test)]
mod live;
mod llm_client;
mod local_models;
mod logic_pack;
mod media;
mod numbers;
mod orchestrator;
mod picture_pack;
mod proxy_bridge;
mod sci_module;
mod sheet;
mod solid_pack;
mod storage;
mod table;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::canvas_dsl::{encode_png_rgba, render_canvas_with_labels, CanvasLabel};
use crate::coprocessor::{ModuleRegistry, RoutingMode};
use crate::llm_client::EndpointConfig;
use crate::orchestrator::{check_answer, explain_again, run_compare, run_turn_with, ProgressEvent, TurnStatus};
use crate::proxy_bridge::{ProxyHandle, ProxyTelemetryEvent, SharedProxyState};
use crate::sheet::Sheet;
use crate::storage::{
    delete_session, is_temporary, load_config, load_sessions, save_config, save_session, AppConfig, ChatSession,
    StoredTurn,
};

/// A question of the start screen, in English and Spanish.
#[derive(Serialize)]
struct Example {
    kind: &'static str,
    title: [&'static str; 2],
    prompt: [&'static str; 2],
}

const EXAMPLES: &[Example] = &[
    Example {
        kind: "answer",
        title: ["Gravity from a pendulum", "La gravedad con un péndulo"],
        prompt: [
            "I timed one swing of a pendulum at seven lengths.\nL = 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0 m\nT = 1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97 s, each ± 0.01 s\nFit a line to T**2 against L, find g with its uncertainty, and plot the data with the fit and its residuals.",
            "Medí una oscilación de un péndulo con siete longitudes.\nL = 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0 m\nT = 1.20, 1.35, 1.47, 1.63, 1.74, 1.86, 1.97 s, cada uno ± 0.01 s\nAjusta una recta a T**2 frente a L, calcula g con su incertidumbre y dibuja la gráfica con los datos, la recta y sus residuos.",
        ],
    },
    Example {
        kind: "answer",
        title: ["Speed of the molecules of nitrogen", "Velocidad de las moléculas de nitrógeno"],
        prompt: [
            "What is the RMS speed of N2 gas at 25 degC? Use its molar mass, and explain the steps.",
            "¿Cuál es la velocidad cuadrática media del gas N2 a 25 degC? Usa su masa molar y explica los pasos.",
        ],
    },
    Example {
        kind: "proof",
        title: ["Did it rain?", "¿Llovió?"],
        prompt: [
            "If it rains, the street gets wet. The street is wet. Is it a valid argument to conclude that it rained?",
            "Si llueve, la calle se moja. La calle está mojada. ¿Es un argumento válido concluir que llovió?",
        ],
    },
    Example {
        kind: "proof",
        title: ["Five talks in five hours", "Cinco charlas en cinco horas"],
        prompt: [
            "Schedule five talks in hours 1 to 5, one in each hour. Math goes first. Physics is right before Audio. Rust is after Audio. Design is in hour 2. Is there only one order?",
            "Haz el horario de cinco charlas en las horas 1 a 5, una en cada hora. Mates va primero. Física va justo antes de Audio. Rust va después de Audio. Diseño va en la hora 2. ¿Hay un solo orden?",
        ],
    },
    Example {
        kind: "proof",
        title: ["The sum of the odd numbers", "La suma de los impares"],
        prompt: [
            "Prove by induction that the sum of the first n odd numbers is n squared. Calculate the first case, and test the step n**2 + (2*n + 1) == (n + 1)**2 with n = 1, 2, 3, 4, 5, 6, 7, 8.",
            "Demuestra por inducción que la suma de los n primeros impares es n al cuadrado. Calcula el primer caso y prueba el paso n**2 + (2*n + 1) == (n + 1)**2 con n = 1, 2, 3, 4, 5, 6, 7, 8.",
        ],
    },
    Example {
        kind: "figure",
        title: ["Two tuning forks", "Dos diapasones"],
        prompt: [
            "Two tuning forks of 440 Hz and 444 Hz sound together for 4 s. Make the sound, and say how many beats per second I will hear and why.",
            "Dos diapasones de 440 Hz y 444 Hz suenan juntos durante 4 s. Haz el sonido y di cuántas pulsaciones por segundo oiré y por qué.",
        ],
    },
    Example {
        kind: "figure",
        title: ["A plate to machine", "Una placa para mecanizar"],
        prompt: [
            "Make in 3D an aluminium plate of 60 x 40 mm, 8 mm thick, with a through hole of 10 mm in the middle and four of 4 mm, 5 mm in from the edges. How much does it weigh?",
            "Haz en 3D una placa de aluminio de 60 x 40 mm y 8 mm de grosor, con un agujero pasante de 10 mm en el centro y cuatro de 4 mm a 5 mm de los bordes. ¿Cuánto pesa?",
        ],
    },
    Example {
        kind: "figure",
        title: ["Charge of an RC filter", "Carga de un filtro RC"],
        prompt: [
            "A filter has R = 4.7 kohm and C = 100 uF. Calculate its time constant and plot the curve of its charge, 1 - exp(-t/tau), for five time constants.",
            "Un filtro tiene R = 4.7 kohm y C = 100 uF. Calcula su constante de tiempo y dibuja la curva de su carga, 1 - exp(-t/tau), durante cinco constantes de tiempo.",
        ],
    },
];

struct AppState {
    config: Mutex<AppConfig>,
    sessions: Mutex<Vec<ChatSession>>,
    registry: Arc<ModuleRegistry>,
    cancel_flag: Mutex<Arc<AtomicBool>>,
    proxy_state: Arc<RwLock<SharedProxyState>>,
    proxy_handle: Mutex<Option<ProxyHandle>>,
    /// Stops the download of a model, while there is one.
    download: Mutex<Option<Arc<AtomicBool>>>,
}

fn new_session() -> ChatSession {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    ChatSession {
        id: format!("s_{ts}"),
        title: String::new(),
        turns: Vec::new(),
        calculations: Vec::new(),
    }
}

fn png_to_data_url(width: u32, height: u32, rgba: &[u8]) -> Result<String, String> {
    let bytes = encode_png_rgba(width, height, rgba)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:image/png;base64,{b64}"))
}

fn svg_to_data_url(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

#[tauri::command]
fn get_bootstrap(state: State<'_, AppState>) -> Value {
    let cfg = state.config.lock().unwrap().clone();
    let sessions = state.sessions.lock().unwrap().clone();
    let proxy_running = state.proxy_handle.lock().unwrap().is_some();
    let backpacks: Vec<Value> = state.registry.list().into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "config": cfg,
        "sessions": sessions,
        "examples": EXAMPLES,
        "backpacks": backpacks,
        "proxy_running": proxy_running,
        "temporary": std::env::current_exe().is_ok_and(|p| is_temporary(&p)),
    })
}

/// The programs on this computer that can answer, with their models.
#[tauri::command]
async fn find_servers_cmd() -> Vec<local_models::Found> {
    tauri::async_runtime::spawn_blocking(local_models::find).await.unwrap_or_default()
}

/// Whether this model really answers.
#[tauri::command]
async fn try_model_cmd(endpoint: EndpointConfig) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || local_models::try_model(&endpoint)).await.map_err(|e| e.to_string())?
}

/// Downloads the model that Lab offers. Only a button of the person does it.
#[tauri::command]
fn download_model_cmd(app: AppHandle, state: State<'_, AppState>) {
    let mut download = state.download.lock().unwrap();
    if download.is_some() {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *download = Some(Arc::clone(&cancel));
    thread::spawn(move || {
        let mut told = SystemTime::UNIX_EPOCH;
        let result = local_models::pull(local_models::OLLAMA, local_models::MODEL, &cancel, |done, all| {
            if done == all || told.elapsed().is_ok_and(|t| t.as_millis() > 250) {
                told = SystemTime::now();
                let _ = app.emit("model:progress", json!({"done": done, "all": all}));
            }
        });
        *app.state::<AppState>().download.lock().unwrap() = None;
        let endpoint = json!({"base_url": format!("{}/v1", local_models::OLLAMA), "model": local_models::MODEL});
        let _ = app.emit("model:done", json!({"error": result.err(), "endpoint": endpoint}));
    });
}

#[tauri::command]
fn stop_download_cmd(state: State<'_, AppState>) {
    if let Some(cancel) = &*state.download.lock().unwrap() {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// Opens the page of Ollama in the browser. The address is fixed: nothing can ask for another one.
#[tauri::command]
fn open_ollama_page_cmd() -> Result<(), String> {
    let (program, first) = if cfg!(windows) {
        ("rundll32", Some("url.dll,FileProtocolHandler"))
    } else if cfg!(target_os = "macos") {
        ("open", None)
    } else {
        ("xdg-open", None)
    };
    let page = local_models::OLLAMA_PAGE;
    std::process::Command::new(program).args(first).arg(page).spawn().map(drop).map_err(|e| format!("The browser didn't open. The address is {page}: {e}"))
}

/// The program is one file, so its licenses go inside.
#[tauri::command]
fn licenses_cmd() -> String {
    [
        include_str!("../NOTICE"),
        include_str!("../LICENSE"),
        include_str!("../licenses/MIT-KaTeX.txt"),
        include_str!("../licenses/OFL-HostGrotesk.txt"),
        include_str!("../licenses/OFL-GFSNeohellenic.txt"),
    ]
    .join("\n\n----------------------------------------\n\n")
}

/// Saves this program where the person says, for when it was opened from inside a ZIP.
#[tauri::command]
async fn save_program_cmd() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        let name = program.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let Some(path) = rfd::FileDialog::new().set_file_name(&name).save_file() else {
            return Ok(json!({"cancelled": true}));
        };
        std::fs::copy(&program, &path).map_err(|e| format!("Write error: {e}"))?;
        Ok(json!({"cancelled": false, "path": path.display().to_string()}))
    })
    .await
    .map_err(|e| format!("The program could not be saved: {e}"))?
}

#[tauri::command]
async fn probe_llm(endpoint: EndpointConfig) -> Value {
    match tauri::async_runtime::spawn_blocking(move || local_models::models_of(&endpoint)).await.map_err(|e| e.to_string()).and_then(|r| r) {
        Ok(found) => {
            let mut told = json!(found);
            told["ok"] = json!(true);
            told
        }
        Err(error) => json!({"ok": false, "error": error}),
    }
}

#[tauri::command]
fn save_app_config(state: State<'_, AppState>, config: AppConfig) -> Result<(), String> {
    {
        let mut g = state.config.lock().unwrap();
        *g = config.clone();
    }
    if let Ok(mut pg) = state.proxy_state.write() {
        pg.endpoint = config.endpoint.clone();
        pg.toggles = config.toggles.clone();
    }
    save_config(&config)
}

#[tauri::command]
fn create_session_cmd(state: State<'_, AppState>) -> ChatSession {
    let s = new_session();
    let mut list = state.sessions.lock().unwrap();
    list.insert(0, s.clone());
    s
}

#[tauri::command]
fn delete_session_cmd(state: State<'_, AppState>, id: String) -> Vec<ChatSession> {
    delete_session(&id);
    let mut list = state.sessions.lock().unwrap();
    list.retain(|s| s.id != id);
    if list.is_empty() {
        list.push(new_session());
    }
    list.clone()
}

fn with_session<T>(state: &AppState, id: &str, work: impl FnOnce(&mut ChatSession) -> Result<T, String>) -> Result<T, String> {
    let mut list = state.sessions.lock().unwrap();
    work(list.iter_mut().find(|s| s.id == id).ok_or("This sheet no longer exists.")?)
}

fn session_copy(state: &AppState, id: &str) -> Result<ChatSession, String> {
    with_session(state, id, |s| Ok(s.clone()))
}

#[tauri::command]
fn delete_turn_cmd(state: State<'_, AppState>, session_id: String, turn_index: usize) -> Result<ChatSession, String> {
    with_session(&state, &session_id, |sess| {
        if turn_index >= sess.turns.len() {
            return Err("This question is no longer in the sheet.".into());
        }
        sess.turns.remove(turn_index);
        if sess.turns.is_empty() && sess.calculations.is_empty() {
            sess.title.clear();
            delete_session(&sess.id);
        } else {
            save_session(sess)?;
        }
        Ok(sess.clone())
    })
}

#[tauri::command]
fn toggle_compare_context_cmd(
    state: State<'_, AppState>,
    session_id: String,
    turn_index: usize,
    use_off: bool,
) -> Result<(), String> {
    with_session(&state, &session_id, |sess| {
        if let Some(t) = sess.turns.get_mut(turn_index) {
            t.compare_use_off_in_context = use_off;
            save_session(sess)?;
        }
        Ok(())
    })
}

/// Everything that the sheet shows for one question.
#[tauri::command]
async fn open_turn_cmd(state: State<'_, AppState>, session_id: String, turn_index: usize) -> Result<Sheet, String> {
    let session = session_copy(&state, &session_id)?;
    let registry = Arc::clone(&state.registry);
    let toggles = state.config.lock().unwrap().toggles.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut sheet = sheet::open(&registry, &session, turn_index)?;
        let turn = &session.turns[turn_index];
        sheet.can_check = turn.status == TurnStatus::PassiveBypassed && toggles.mode != RoutingMode::Off && !turn.assistant_reply.trim().is_empty() && turn.compare_off_reply.is_none();
        Ok(sheet)
    })
        .await
        .map_err(|e| format!("The sheet could not be calculated: {e}"))?
}

/// Runs the question again with commands that the person changed. Without any, the original ones come back, with
/// their explanation.
#[tauri::command]
async fn edit_turn_cmd(
    state: State<'_, AppState>,
    session_id: String,
    turn_index: usize,
    commands: Option<Vec<Value>>,
) -> Result<Sheet, String> {
    with_session(&state, &session_id, |sess| {
        let turn = sess.turns.get_mut(turn_index).ok_or("This question is no longer in the sheet.")?;
        turn.edited = commands;
        if turn.edited.is_none() {
            if let Some((reply, check)) = turn.first_reply.take() {
                turn.assistant_reply = reply;
                turn.number_check = check;
            }
        }
        save_session(sess)
    })?;
    open_turn_cmd(state, session_id, turn_index).await
}

/// Calculates what the person typed after `=`, and keeps it in the sheet.
#[tauri::command]
async fn calculate_cmd(state: State<'_, AppState>, session_id: String, code: String) -> Result<ChatSession, String> {
    let session = session_copy(&state, &session_id)?;
    let registry = Arc::clone(&state.registry);
    let (code, result) = tauri::async_runtime::spawn_blocking(move || {
        let result = sheet::calculate(&registry, &session, &code);
        (code, result)
    })
    .await
    .map_err(|e| format!("The calculation stopped: {e}"))?;
    with_session(&state, &session_id, |sess| {
        if sess.title.is_empty() {
            sess.title = short_title(&code);
        }
        sess.calculations.push(json!({"code": code, "result": result}));
        save_session(sess)?;
        Ok(sess.clone())
    })
}

fn short_title(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let short: String = line.chars().take(60).collect();
    if line.chars().count() > 60 { format!("{}…", short.trim_end()) } else { short }
}

#[tauri::command]
async fn render_canvas_preview(
    code: String,
    scalars: HashMap<String, f64>,
    labels: Vec<CanvasLabel>,
    width: u32,
    height: u32,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let r = render_canvas_with_labels(&code, width, height, &scalars, &labels)?;
        let data_url = png_to_data_url(r.width, r.height, &r.rgba)?;
        Ok(json!({
            "data_url": data_url,
            "sha256": r.sha256,
            "render_ms": r.render_ms,
            "width": r.width,
            "height": r.height,
        }))
    })
    .await
    .map_err(|e| format!("Render thread failed: {e}"))?
}

#[tauri::command]
async fn export_canvas_png_cmd(
    code: String,
    scalars: HashMap<String, f64>,
    labels: Vec<CanvasLabel>,
    width: u32,
    height: u32,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("PNG Image", &["png"])
            .set_file_name(&format!("cgrm-canvas-{width}x{height}.png"))
            .save_file()
        else {
            return Ok(json!({"cancelled": true}));
        };
        let r = render_canvas_with_labels(&code, width, height, &scalars, &labels)?;
        let bytes = encode_png_rgba(r.width, r.height, &r.rgba)?;
        std::fs::write(&path, bytes).map_err(|e| format!("Write error: {e}"))?;
        Ok(json!({
            "cancelled": false,
            "path": path.display().to_string(),
            "width": r.width,
            "height": r.height,
            "render_ms": r.render_ms,
            "sha256": r.sha256,
        }))
    })
    .await
    .map_err(|e| format!("Export thread failed: {e}"))?
}

#[tauri::command]
async fn render_figure_cmd(payload: Value, width: f64) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let drawn = figure::render(&payload, width).map_err(|e| e.to_string())?;
        let mut out = drawn.summary();
        out["data_url"] = json!(svg_to_data_url(&drawn.svg));
        Ok(out)
    })
    .await
    .map_err(|e| format!("Figure thread failed: {e}"))?
}

#[tauri::command]
async fn export_figure_svg_cmd(payload: Value, width: f64) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let drawn = figure::render(&payload, width).map_err(|e| e.to_string())?;
        let Some(path) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).set_file_name("cgrm-figure.svg").save_file()
        else {
            return Ok(json!({"cancelled": true}));
        };
        std::fs::write(&path, &drawn.svg).map_err(|e| format!("Write error: {e}"))?;
        Ok(json!({"cancelled": false, "path": path.display().to_string()}))
    })
    .await
    .map_err(|e| format!("Export thread failed: {e}"))?
}

/// The bytes of a sound or a picture of a sheet.
#[tauri::command]
fn media_cmd(id: String) -> Result<tauri::ipc::Response, String> {
    Ok(tauri::ipc::Response::new(media::get(&id)?.to_vec()))
}

#[tauri::command]
async fn save_media_cmd(id: String, name: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = media::get(&id)?;
        let extension = name.rsplit('.').next().unwrap_or("").to_string();
        let Some(path) = rfd::FileDialog::new().add_filter(extension.to_uppercase(), &[extension.as_str()]).set_file_name(&name).save_file()
        else {
            return Ok(json!({"cancelled": true}));
        };
        std::fs::write(&path, bytes.as_slice()).map_err(|e| format!("Write error: {e}"))?;
        Ok(json!({"cancelled": false, "path": path.display().to_string()}))
    })
    .await
    .map_err(|e| format!("The file could not be saved: {e}"))?
}

/// Keeps the picture that comes with the next question, a PNG in base64, and gives the command that reads it.
#[tauri::command]
async fn add_picture_cmd(png: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = base64::engine::general_purpose::STANDARD.decode(png).map_err(|e| format!("The picture can't be read: {e}"))?;
        picture_pack::store(&bytes)
    })
    .await
    .map_err(|e| format!("The picture can't be read: {e}"))?
}

#[tauri::command]
fn cancel_turn_cmd(state: State<'_, AppState>) {
    if let Ok(g) = state.cancel_flag.lock() {
        g.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn toggle_proxy_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    enable: bool,
    port: u16,
) -> Result<Value, String> {
    let mut handle_guard = state.proxy_handle.lock().unwrap();
    if !enable {
        if let Some(mut h) = handle_guard.take() {
            h.stop();
        }
        return Ok(json!({"running": false}));
    }
    if let Some(ref h) = *handle_guard {
        return Ok(json!({"running": true, "port": h.port}));
    }
    let (tx, rx) = mpsc::channel::<ProxyTelemetryEvent>();
    let app_ev = app.clone();
    thread::spawn(move || {
        for ev in rx {
            let _ = app_ev.emit(
                "proxy:telemetry",
                json!({
                    "cgrm_used": ev.cgrm_used,
                    "ops": ev.ops,
                    "prompt_tokens": ev.prompt_tokens,
                    "completion_tokens": ev.completion_tokens,
                    "total_tokens": ev.total_tokens,
                    "kernel_ms": ev.kernel_ms,
                    "canvas_ms": ev.canvas_ms,
                }),
            );
        }
    });
    let h = ProxyHandle::start(
        port,
        Arc::clone(&state.proxy_state),
        Arc::clone(&state.registry),
        tx,
        None,
    )?;
    let bound = h.port;
    *handle_guard = Some(h);
    Ok(json!({"running": true, "port": bound}))
}

fn emit_progress(app: &AppHandle, event: ProgressEvent) {
    let (name, payload) = match event {
        ProgressEvent::Stage(key) => ("turn:stage", json!({"key": key})),
        ProgressEvent::ProcessStep(s) => ("turn:step", json!({"text": s})),
        ProgressEvent::ThinkingDelta(d) => ("turn:thinking", json!({"text": d})),
        ProgressEvent::StreamDelta(d) => ("turn:delta", json!({"text": d})),
        ProgressEvent::CompareDelta { is_on, text } => ("turn:compare_delta", json!({"is_on": is_on, "text": text})),
        ProgressEvent::LiveMath(v) => ("turn:live_math", v),
        ProgressEvent::LiveFigure(figure) => ("turn:live_picture", json!({"data_url": svg_to_data_url(&figure.svg)})),
        ProgressEvent::LiveCanvas { render } => match png_to_data_url(render.width, render.height, &render.rgba) {
            Ok(url) => ("turn:live_picture", json!({"data_url": url})),
            Err(_) => return,
        },
        ProgressEvent::CompareDone(_) => return,
    };
    let _ = app.emit(name, payload);
}

fn emit_done(app: &AppHandle, session: Result<ChatSession, String>) {
    let payload = match session {
        Ok(session) => json!({"ok": true, "session": session}),
        Err(error) => json!({"ok": false, "error": error}),
    };
    let _ = app.emit("turn:done", payload);
}

/// Stops what is running, and gives the flag that stops the next.
fn next_cancel_flag(state: &AppState) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut current = state.cancel_flag.lock().unwrap();
    current.store(true, Ordering::Relaxed);
    *current = Arc::clone(&cancel);
    cancel
}

#[tauri::command]
fn send_turn_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
    prompt: String,
    compare: bool,
    picture: Option<Value>,
) -> Result<(), String> {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("The question is empty.".into());
    }
    let session = session_copy(&state, &session_id)?;
    let cfg = state.config.lock().unwrap().clone();
    if cfg.endpoint.model.trim().is_empty() {
        return Err(local_models::NO_MODEL.into());
    }
    let cancel = next_cancel_flag(&state);
    let registry = Arc::clone(&state.registry);
    let given: Vec<Value> = picture.into_iter().collect();

    thread::spawn(move || {
        let history = sheet::history(&registry, &session.turns);
        let turn = if compare {
            let (tx, rx) = mpsc::channel::<ProgressEvent>();
            let app_fwd = app.clone();
            let forward = thread::spawn(move || {
                let mut done = Err("The comparison stopped.".to_string());
                for event in rx {
                    match event {
                        ProgressEvent::CompareDone(result) => done = result,
                        event => emit_progress(&app_fwd, event),
                    }
                }
                done
            });
            run_compare(&cfg.endpoint, &history, &prompt, &given, &cfg.toggles, &registry, &cancel, tx);
            forward.join().unwrap_or_else(|_| Err("The comparison stopped.".into())).map(|cmp| {
                let mut turn = StoredTurn::new(prompt.clone(), cmp.on);
                turn.compare_off_reply = Some(cmp.off.reply);
                turn.compare_off_usage = Some(cmp.off.usage);
                turn.compare_total_delta_pct = cmp.total_token_delta_pct;
                turn.compare_out_delta_pct = cmp.out_token_delta_pct;
                turn.compare_off_check = cmp.off_check;
                turn
            })
        } else {
            run_turn_with(&cfg.endpoint, &history, &prompt, &given, &cfg.toggles, &registry, &cancel, |ev| emit_progress(&app, ev))
                .map(|out| StoredTurn::new(prompt.clone(), out))
        };
        let state = app.state::<AppState>();
        let saved = turn.and_then(|turn| {
            with_session(&state, &session_id, |sess| {
                if sess.title.is_empty() {
                    sess.title = short_title(&turn.user_prompt);
                }
                sess.turns.push(turn);
                let _ = save_session(sess);
                Ok(sess.clone())
            })
        });
        emit_done(&app, saved);
    });
    Ok(())
}

/// Asks the model to explain the results as they are now, after the person changed something.
#[tauri::command]
fn rewrite_turn_cmd(app: AppHandle, state: State<'_, AppState>, session_id: String, turn_index: usize) -> Result<(), String> {
    let session = session_copy(&state, &session_id)?;
    let cfg = state.config.lock().unwrap().clone();
    if cfg.endpoint.model.trim().is_empty() {
        return Err(local_models::NO_MODEL.into());
    }
    let cancel = next_cancel_flag(&state);
    let registry = Arc::clone(&state.registry);

    thread::spawn(move || {
        let rewritten = sheet::open(&registry, &session, turn_index).and_then(|now| {
            let history = sheet::history(&registry, &session.turns[..turn_index]);
            let prompt = &session.turns[turn_index].user_prompt;
            let changed = now.edited || !session.turns[turn_index].assistant_reply.trim().is_empty();
            explain_again(&cfg.endpoint, &history, prompt, &now.commands, &now.results, changed, &cancel, |ev| emit_progress(&app, ev))
        });
        let state = app.state::<AppState>();
        let saved = rewritten.and_then(|done| {
            let mut session = session;
            session.turns[turn_index].assistant_reply = done.content.clone();
            let check = sheet::open(&registry, &session, turn_index)?.check;
            with_session(&state, &session_id, |sess| {
                let turn = sess.turns.get_mut(turn_index).ok_or("This question is no longer in the sheet.")?;
                let old = (std::mem::replace(&mut turn.assistant_reply, done.content), std::mem::replace(&mut turn.number_check, check));
                // The first explanation takes the place of none.
                if !old.0.trim().is_empty() {
                    turn.first_reply.get_or_insert(old);
                }
                turn.usage.add(&done.usage);
                turn.llm_ms += done.latency_ms;
                turn.rounds += 1;
                let _ = save_session(sess);
                Ok(sess.clone())
            })
        });
        emit_done(&app, saved);
    });
    Ok(())
}

/// Checks with CGRM an answer that the model gave alone. Only a button of the person does it.
#[tauri::command]
fn check_turn_cmd(app: AppHandle, state: State<'_, AppState>, session_id: String, turn_index: usize) -> Result<(), String> {
    let session = session_copy(&state, &session_id)?;
    let cfg = state.config.lock().unwrap().clone();
    if cfg.endpoint.model.trim().is_empty() {
        return Err(local_models::NO_MODEL.into());
    }
    let old = session.turns.get(turn_index).cloned().ok_or("This question is no longer in the sheet.")?;
    let cancel = next_cancel_flag(&state);
    let registry = Arc::clone(&state.registry);

    thread::spawn(move || {
        let history = sheet::history(&registry, &session.turns[..turn_index]);
        let checked = check_answer(&cfg.endpoint, &history, &old.user_prompt, &old.assistant_reply, &cfg.toggles, &registry, &cancel, |ev| emit_progress(&app, ev));
        let state = app.state::<AppState>();
        let saved = checked.and_then(|out| {
            let mut turn = StoredTurn::new(old.user_prompt.clone(), out);
            turn.usage.add(&old.usage);
            turn.llm_ms += old.llm_ms;
            turn.rounds += old.rounds;
            turn.process_log.splice(0..0, old.process_log);
            turn.thinking = [old.thinking, turn.thinking].iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
            with_session(&state, &session_id, |sess| {
                *sess.turns.get_mut(turn_index).ok_or("This question is no longer in the sheet.")? = turn;
                let _ = save_session(sess);
                Ok(sess.clone())
            })
        });
        emit_done(&app, saved);
    });
    Ok(())
}

fn main() {
    let config = load_config();
    let mut sessions = load_sessions();
    // A new sheet to start from, without piling up empty ones.
    sessions.retain(|s| !s.turns.is_empty() || !s.calculations.is_empty());
    sessions.insert(0, new_session());
    let proxy_state = Arc::new(RwLock::new(SharedProxyState {
        endpoint: config.endpoint.clone(),
        toggles: config.toggles.clone(),
    }));
    let app_state = AppState {
        config: Mutex::new(config),
        sessions: Mutex::new(sessions),
        registry: Arc::new(ModuleRegistry::default_scientific()),
        cancel_flag: Mutex::new(Arc::new(AtomicBool::new(false))),
        proxy_state,
        proxy_handle: Mutex::new(None),
        download: Mutex::new(None),
    };

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            probe_llm,
            find_servers_cmd,
            try_model_cmd,
            download_model_cmd,
            stop_download_cmd,
            open_ollama_page_cmd,
            save_program_cmd,
            licenses_cmd,
            save_app_config,
            create_session_cmd,
            delete_session_cmd,
            delete_turn_cmd,
            toggle_compare_context_cmd,
            open_turn_cmd,
            edit_turn_cmd,
            calculate_cmd,
            rewrite_turn_cmd,
            check_turn_cmd,
            render_canvas_preview,
            export_canvas_png_cmd,
            render_figure_cmd,
            export_figure_svg_cmd,
            media_cmd,
            save_media_cmd,
            add_picture_cmd,
            cancel_turn_cmd,
            toggle_proxy_cmd,
            send_turn_cmd,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CGRM-Lab Tauri application");
}
